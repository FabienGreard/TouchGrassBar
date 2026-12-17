mod fast_pricing;
mod usage;

use crate::diagnostics::{AccessOperation, AccessReason, Provider};
use crate::providers::failure_capture;
pub(crate) use usage::{
    USAGE_INDEX_SCHEMA_MODULE, USAGE_INDEX_SCHEMA_VERSION, load_daily_usage_history,
    parser_correction, prepare_database as prepare_usage_database, usage_index_schema_version,
    validate_response_cursors,
};

pub(super) fn current_pricing_basis() -> Option<&'static str> {
    usage::current_pricing_basis()
}

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::Read,
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::Duration as StdDuration,
};

use serde::Deserialize;
use zeroize::Zeroizing;

#[cfg(test)]
use self::usage::merge_cached_account_usage;
use super::accounts::{self, Account, Reading};
use serde_json::{Value, json};
use time::{Duration, OffsetDateTime, format_description::well_known::Rfc3339};

use self::usage::{
    AccountUsageObservation, CachedAccountUsageObservation, load_cached_account_usage,
    parse_account_usage, project_usage_periods_with_account_time, scan_local_usage,
    store_account_usage,
};
use super::{BoundedUnknownFields, ProviderObservation, ProviderObservationAdapter};
use crate::daily_usage_aggregate::preserve_best_known_costs;
use crate::providers::process::{
    ProviderCommand, ProviderOutputMode, ProviderProcess, ProviderProcessError,
    ProviderProcessSupervisor,
};
use crate::sanitized::{
    Clock, CodingProvider, ProviderPresentation, ProviderSnapshot, QuotaLane, RefreshAttempt,
    RefreshFailure, RefreshTrigger, TopModelUsage, UsagePeriods,
};

const INITIALIZE_REQUEST_ID: i64 = 1;
const DEFAULT_LIMIT_ID: &str = "codex";
const IGNORED_CODEX_LIMIT_NAMES: [&str; 2] = ["GPT-5.3-Codex-Spark", "gpt-reserve"];
const ACCOUNT_USAGE_REFRESH_MINUTES: i64 = 30;
const MAX_APP_SERVER_MESSAGE_BYTES: usize = 1024 * 1024;
const MAX_APP_SERVER_BUFFERED_BYTES: usize = 4 * MAX_APP_SERVER_MESSAGE_BYTES;
const PROCESS_POLL_INTERVAL: StdDuration = StdDuration::from_millis(100);

pub(super) fn debug_usage_pass(
    database_path: &Path,
    codex_home: &Path,
    now: OffsetDateTime,
) -> Result<String, ()> {
    usage::debug_usage_pass(database_path, codex_home, now)
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct UsedPercent(u8);

impl UsedPercent {
    fn parse(value: i32) -> Result<Self, ()> {
        u8::try_from(value)
            .ok()
            .filter(|value| *value <= 100)
            .map(Self)
            .ok_or(())
    }

    fn remaining(self) -> f64 {
        f64::from(100 - self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct UnixResetAt(i64);

impl UnixResetAt {
    fn parse(value: i64) -> Result<Self, ()> {
        (value > 0).then_some(Self(value)).ok_or(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct WindowDurationMinutes(i64);

impl WindowDurationMinutes {
    fn parse(value: i64) -> Result<Self, ()> {
        (value > 0).then_some(Self(value)).ok_or(())
    }
}

#[derive(Clone, Debug, PartialEq)]
struct RateLimitWindow {
    reset_at: UnixResetAt,
    used_percent: UsedPercent,
    duration: WindowDurationMinutes,
}

#[derive(Clone, Debug, PartialEq)]
struct RateLimitBucket {
    name: Option<String>,
    primary: Option<RateLimitWindow>,
    secondary: Option<RateLimitWindow>,
}

#[derive(Clone, Debug, PartialEq)]
struct CodexQuotaObservation {
    buckets: BTreeMap<String, RateLimitBucket>,
    ignored_limit_ids: BTreeSet<String>,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum QuotaSchemaDriftSource {
    FullRead,
    Snapshot,
    Notification,
}

impl QuotaSchemaDriftSource {
    const fn as_str(self) -> &'static str {
        match self {
            Self::FullRead => "full_read",
            Self::Snapshot => "snapshot",
            Self::Notification => "notification",
        }
    }
}

// A Quota Lane reports a provider-defined percentage against a provider-defined
// window. A field this parser has not seen cannot change what `usedPercent`
// means, so an added sibling must not blank the lane. These payloads therefore
// record unknown keys instead of rejecting the read. The usage structs that
// feed Observed Tokens keep `deny_unknown_fields`, where an unknown field may
// be a subset that would double-count.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FullRateLimitsResponse {
    rate_limits: RawRateLimitSnapshot,
    #[serde(default)]
    rate_limits_by_limit_id: Option<BTreeMap<String, RawRateLimitSnapshot>>,
    #[serde(default)]
    rate_limit_reset_credits: Option<Value>,
    #[serde(flatten)]
    unknown: BoundedUnknownFields,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SparseRateLimitsNotification {
    rate_limits: RawRateLimitSnapshot,
    #[serde(flatten)]
    unknown: BoundedUnknownFields,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRateLimitSnapshot {
    #[serde(default)]
    credits: Option<Value>,
    #[serde(default)]
    individual_limit: Option<Value>,
    #[serde(default)]
    limit_id: Option<String>,
    #[serde(default)]
    limit_name: Option<String>,
    #[serde(default)]
    plan_type: Option<Value>,
    #[serde(default)]
    primary: Option<RawRateLimitWindow>,
    #[serde(default)]
    rate_limit_reached_type: Option<Value>,
    #[serde(default)]
    secondary: Option<RawRateLimitWindow>,
    #[serde(default)]
    spend_control_reached: Option<bool>,
    #[serde(flatten)]
    unknown: BoundedUnknownFields,
}

impl RawRateLimitSnapshot {
    fn schema_drifted(&self) -> bool {
        !self.unknown.is_empty()
            || [self.primary.as_ref(), self.secondary.as_ref()]
                .into_iter()
                .flatten()
                .any(|window| !window.unknown.is_empty())
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawRateLimitWindow {
    #[serde(default)]
    resets_at: Option<i64>,
    used_percent: i32,
    #[serde(default)]
    window_duration_mins: Option<i64>,
    #[serde(flatten)]
    unknown: BoundedUnknownFields,
}

impl CodexQuotaObservation {
    fn from_full_read(payload: &str) -> Result<Self, ()> {
        let (observation, drift) = Self::parse_full_read(payload)?;
        for source in drift {
            report_quota_schema_drift(source);
        }
        Ok(observation)
    }

    fn parse_full_read(payload: &str) -> Result<(Self, BTreeSet<QuotaSchemaDriftSource>), ()> {
        let response: FullRateLimitsResponse = serde_json::from_str(payload).map_err(|_| ())?;
        let _ = response.rate_limit_reset_credits;
        let mut drift = BTreeSet::new();
        if !response.unknown.is_empty() {
            drift.insert(QuotaSchemaDriftSource::FullRead);
        }
        if response.rate_limits.schema_drifted() {
            drift.insert(QuotaSchemaDriftSource::Snapshot);
        }
        let snapshots = match response.rate_limits_by_limit_id {
            Some(snapshots) => snapshots,
            None => BTreeMap::from([(DEFAULT_LIMIT_ID.to_owned(), response.rate_limits)]),
        };
        let mut buckets = BTreeMap::new();
        let mut ignored_limit_ids = BTreeSet::new();
        for (limit_id, snapshot) in snapshots {
            if snapshot.schema_drifted() {
                drift.insert(QuotaSchemaDriftSource::Snapshot);
            }
            if snapshot
                .limit_id
                .as_deref()
                .is_some_and(|id| id != limit_id)
            {
                return Err(());
            }
            if snapshot
                .limit_name
                .as_deref()
                .is_some_and(is_ignored_codex_limit)
            {
                debug_event("quota_ignored class=unsupported_model_specific");
                ignored_limit_ids.insert(limit_id);
                continue;
            }
            if let Some(bucket) = complete_bucket(snapshot)? {
                buckets.insert(limit_id, bucket);
            }
        }
        if buckets.is_empty() && ignored_limit_ids.is_empty() {
            return Err(());
        }
        Ok((
            Self {
                buckets,
                ignored_limit_ids,
            },
            drift,
        ))
    }

    fn merge_sparse(&mut self, payload: &str) -> Result<bool, ()> {
        let notification: SparseRateLimitsNotification =
            serde_json::from_str(payload).map_err(|_| ())?;
        validate_sparse_snapshot(&notification.rate_limits)?;
        if !notification.unknown.is_empty() || notification.rate_limits.schema_drifted() {
            report_quota_schema_drift(QuotaSchemaDriftSource::Notification);
        }
        let limit_id = notification
            .rate_limits
            .limit_id
            .clone()
            .unwrap_or_else(|| DEFAULT_LIMIT_ID.to_owned());
        if notification
            .rate_limits
            .limit_name
            .as_deref()
            .is_some_and(is_ignored_codex_limit)
        {
            self.ignored_limit_ids.insert(limit_id);
            debug_event("quota_update_ignored class=unsupported_model_specific");
            return Ok(false);
        }
        if self.ignored_limit_ids.contains(&limit_id) {
            debug_event("quota_update_ignored class=unsupported_model_specific");
            return Ok(false);
        }
        let current = self.buckets.get_mut(&limit_id).ok_or(())?;
        let mut changed = false;
        if let Some(name) = notification.rate_limits.limit_name {
            current.name = nonempty_name(name)?;
            changed = true;
        }
        if let Some(primary) = notification.rate_limits.primary {
            changed |= update_window(&mut current.primary, primary)?;
        }
        if let Some(secondary) = notification.rate_limits.secondary {
            changed |= update_window(&mut current.secondary, secondary)?;
        }
        Ok(changed)
    }

    fn sanitized_snapshot(&self, observed_at: OffsetDateTime) -> Result<ProviderSnapshot, ()> {
        let mut quota_lanes = Vec::new();
        for (limit_id, bucket) in self.ordered_buckets() {
            append_bucket_lanes(&mut quota_lanes, limit_id, bucket)?;
        }
        if quota_lanes.is_empty() {
            return Ok(ProviderSnapshot::Unavailable {
                provider: CodingProvider::Codex,
                quota_lanes: [],
            });
        }
        Ok(ProviderSnapshot::Current {
            provider: CodingProvider::Codex,
            observed_at: format_time(observed_at)?,
            quota_lanes,
        })
    }

    fn ordered_buckets(&self) -> impl Iterator<Item = (&str, &RateLimitBucket)> {
        self.buckets
            .get(DEFAULT_LIMIT_ID)
            .map(|bucket| (DEFAULT_LIMIT_ID, bucket))
            .into_iter()
            .chain(
                self.buckets
                    .iter()
                    .filter(|(limit_id, _)| limit_id.as_str() != DEFAULT_LIMIT_ID)
                    .map(|(limit_id, bucket)| (limit_id.as_str(), bucket)),
            )
    }
}

fn complete_bucket(snapshot: RawRateLimitSnapshot) -> Result<Option<RateLimitBucket>, ()> {
    let primary = snapshot.primary.map(complete_window).transpose()?;
    let secondary = snapshot.secondary.map(complete_window).transpose()?;
    if primary.is_none() && secondary.is_none() {
        return Ok(None);
    }
    let name = snapshot
        .limit_name
        .map(nonempty_name)
        .transpose()?
        .flatten();
    let _ = (
        snapshot.credits,
        snapshot.individual_limit,
        snapshot.plan_type,
        snapshot.rate_limit_reached_type,
        snapshot.spend_control_reached,
    );
    Ok(Some(RateLimitBucket {
        name,
        primary,
        secondary,
    }))
}

fn validate_sparse_snapshot(snapshot: &RawRateLimitSnapshot) -> Result<(), ()> {
    if snapshot.limit_id.as_deref().is_some_and(str::is_empty) {
        return Err(());
    }
    if let Some(name) = &snapshot.limit_name {
        nonempty_name(name.clone())?;
    }
    for window in [&snapshot.primary, &snapshot.secondary]
        .into_iter()
        .flatten()
    {
        UsedPercent::parse(window.used_percent)?;
        if let Some(reset_at) = window.resets_at {
            UnixResetAt::parse(reset_at)?;
        }
        if let Some(duration) = window.window_duration_mins {
            WindowDurationMinutes::parse(duration)?;
        }
    }
    Ok(())
}

fn nonempty_name(name: String) -> Result<Option<String>, ()> {
    let name = normalized_limit_name(&name);
    let name = name.chars().take(64).collect::<String>();
    (!name.is_empty()).then_some(Some(name)).ok_or(())
}

fn normalized_limit_name(name: &str) -> String {
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Record that a quota payload carried fields this parser does not know.
///
/// The lane keeps serving its provider-native values. This is a development
/// aid: it is a debug-build event, so a release build stays silent. The
/// contract audit is what detects this drift for a maintainer, because it reads
/// the published provider schemas rather than a running installation. Reporting
/// runtime drift from a release build would need a sanitized diagnostic surface
/// that does not exist yet.
///
/// It reports each payload kind once per process so a repeating refresh cannot
/// flood the log, and it never records the unknown key names, which are
/// provider material.
fn report_quota_schema_drift(source: QuotaSchemaDriftSource) {
    static REPORTED: OnceLock<Mutex<BTreeSet<QuotaSchemaDriftSource>>> = OnceLock::new();
    let reported = REPORTED.get_or_init(|| Mutex::new(BTreeSet::new()));
    let Ok(mut reported) = reported.lock() else {
        return;
    };
    if reported.insert(source) {
        debug_event(&format!("quota_schema_drift source={}", source.as_str()));
    }
}

fn is_ignored_codex_limit(name: &str) -> bool {
    let normalized_name = normalized_limit_name(name);
    IGNORED_CODEX_LIMIT_NAMES.contains(&normalized_name.as_str())
}

fn complete_window(window: RawRateLimitWindow) -> Result<RateLimitWindow, ()> {
    Ok(RateLimitWindow {
        reset_at: UnixResetAt::parse(window.resets_at.ok_or(())?)?,
        used_percent: UsedPercent::parse(window.used_percent)?,
        duration: WindowDurationMinutes::parse(window.window_duration_mins.ok_or(())?)?,
    })
}

fn merge_window(current: &mut RateLimitWindow, update: RawRateLimitWindow) -> Result<(), ()> {
    current.used_percent = UsedPercent::parse(update.used_percent)?;
    if let Some(reset_at) = update.resets_at {
        current.reset_at = UnixResetAt::parse(reset_at)?;
    }
    if let Some(duration) = update.window_duration_mins {
        current.duration = WindowDurationMinutes::parse(duration)?;
    }
    Ok(())
}

fn update_window(
    current: &mut Option<RateLimitWindow>,
    update: RawRateLimitWindow,
) -> Result<bool, ()> {
    if let Some(current) = current {
        merge_window(current, update)?;
        return Ok(true);
    }
    if update.resets_at.is_none() || update.window_duration_mins.is_none() {
        return Ok(false);
    }
    *current = Some(complete_window(update)?);
    Ok(true)
}

fn window_label(duration: WindowDurationMinutes) -> String {
    match duration.0 {
        300 => "5-hour limit".to_owned(),
        10_080 => "Weekly limit".to_owned(),
        minutes if minutes % 1_440 == 0 => format!("{}-day limit", minutes / 1_440),
        minutes if minutes % 60 == 0 => format!("{}-hour limit", minutes / 60),
        minutes => format!("{minutes}-minute limit"),
    }
}

fn append_bucket_lanes(
    lanes: &mut Vec<QuotaLane>,
    limit_id: &str,
    bucket: &RateLimitBucket,
) -> Result<(), ()> {
    for window in [&bucket.primary, &bucket.secondary].into_iter().flatten() {
        lanes.push(sanitized_lane(
            window,
            sanitized_lane_label(limit_id, bucket, window),
        )?);
    }
    Ok(())
}

fn sanitized_lane_label(
    limit_id: &str,
    bucket: &RateLimitBucket,
    window: &RateLimitWindow,
) -> String {
    let window_label = window_label(window.duration);
    if limit_id == DEFAULT_LIMIT_ID {
        window_label
    } else {
        format!(
            "{} {window_label}",
            bucket.name.as_deref().unwrap_or("Additional")
        )
    }
}

fn sanitized_lane(window: &RateLimitWindow, label: String) -> Result<QuotaLane, ()> {
    let reset_at = OffsetDateTime::from_unix_timestamp(window.reset_at.0).map_err(|_| ())?;
    // The app-server contract supplies used percent. A percent lane therefore
    // has an allowance of 100 and the exact complement as its remaining value.
    Ok(QuotaLane {
        label,
        unit: "percent".to_owned(),
        allowance: Some(100.0),
        remaining: Some(window.used_percent.remaining()),
        reset_at: Some(format_time(reset_at)?),
    })
}

fn format_time(now: OffsetDateTime) -> Result<String, ()> {
    now.format(&Rfc3339).map_err(|_| ())
}

#[cfg(debug_assertions)]
fn debug_event(event: &str) {
    eprintln!("[TouchGrassBar][codex-quota] {event}");
}

#[cfg(not(debug_assertions))]
fn debug_event(_event: &str) {}

#[cfg(debug_assertions)]
fn debug_usage_event(event: &str) {
    eprintln!("[TouchGrassBar][codex-usage] {event}");
}

#[cfg(not(debug_assertions))]
fn debug_usage_event(_event: &str) {}

#[cfg(any(test, debug_assertions))]
fn debug_observation_summary(observation: &CodexQuotaObservation) -> String {
    let mut labels = Vec::new();
    for (limit_id, bucket) in observation.ordered_buckets() {
        append_debug_labels(&mut labels, limit_id, bucket);
    }
    let lanes = labels
        .into_iter()
        .enumerate()
        .map(|(index, label)| format!("lane-{}={label:?}", index + 1))
        .collect::<Vec<_>>();
    format!("lane_count={} {}", lanes.len(), lanes.join(" "))
}

#[cfg(any(test, debug_assertions))]
fn append_debug_labels(labels: &mut Vec<String>, limit_id: &str, bucket: &RateLimitBucket) {
    labels.extend(
        [&bucket.primary, &bucket.secondary]
            .into_iter()
            .flatten()
            .map(|window| sanitized_lane_label(limit_id, bucket, window)),
    );
}

#[cfg(debug_assertions)]
fn debug_observation(observation: &CodexQuotaObservation) {
    eprintln!(
        "[TouchGrassBar][codex-quota] full_read_received {}",
        debug_observation_summary(observation)
    );
}

#[cfg(not(debug_assertions))]
fn debug_observation(_observation: &CodexQuotaObservation) {}

// Decode only the account identifier. Credentials never enter the cache or IPC.
fn account_id(home: &Path) -> Option<String> {
    #[derive(Deserialize)]
    struct Identity {
        tokens: AccountTokens,
    }
    #[derive(Deserialize)]
    struct AccountTokens {
        account_id: String,
    }
    const LIMIT: u64 = 256 * 1024;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(home.join("auth.json"))
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut buffer = Zeroizing::new(Vec::new());
    file.take(LIMIT + 1).read_to_end(&mut buffer).ok()?;
    if buffer.len() as u64 > LIMIT {
        return None;
    }
    let id = serde_json::from_slice::<Identity>(&buffer)
        .ok()?
        .tokens
        .account_id;
    (!id.is_empty() && id.len() <= 256 && id.bytes().all(|byte| byte.is_ascii_graphic()))
        .then_some(id)
}

struct AccountSession {
    generation: i64,
    identity: Option<String>,
    last_usage: Option<OffsetDateTime>,
    server: CodexAppServerSession,
}

pub(crate) struct CodexProviderObservationAdapter {
    clock: Arc<dyn Clock>,
    database_path: Option<PathBuf>,
    processes: ProviderProcessSupervisor,
    sessions: Mutex<BTreeMap<u32, AccountSession>>,
    refresh_trigger: Mutex<Option<RefreshTrigger>>,
}

impl CodexProviderObservationAdapter {
    pub(crate) fn production(
        clock: Arc<dyn Clock>,
        database_path: Option<PathBuf>,
        processes: ProviderProcessSupervisor,
    ) -> Self {
        Self {
            clock,
            database_path,
            processes,
            sessions: Mutex::new(BTreeMap::new()),
            refresh_trigger: Mutex::new(None),
        }
    }

    fn refresh_account_usage(
        &self,
        session: &mut CodexAppServerSession,
        account: &Account,
        identity: Option<&str>,
        attempt: &RefreshAttempt,
    ) -> Result<OffsetDateTime, RefreshFailure> {
        let observation = session.read_usage_observation(attempt)?;
        attempt.remaining()?;
        let observed_at = self.clock.now();
        // A login changed during the read. The next session must attribute this bucket.
        if identity != account_id(&account.root).as_deref() {
            return Err(RefreshFailure::SourceUnavailable);
        }
        store_account_usage(
            self.database_path.as_deref(),
            Some((account.slot, account.generation)),
            identity,
            &observation,
            observed_at,
        )
        .map_err(|_| RefreshFailure::SourceUnavailable)?;
        debug_usage_event(&format!(
            "account_refresh_completed days={}",
            observation.day_count()
        ));
        Ok(observed_at)
    }

    fn observe_account(
        &self,
        account: &Account,
        attempt: &RefreshAttempt,
        executable: Option<&Path>,
    ) -> Result<Reading, RefreshFailure> {
        let _failures = failure_capture::ScanFailures::begin();
        if account.slot != 1 && !account.root.is_dir() {
            return Err(RefreshFailure::SourceUnavailable);
        }
        let identity = account_id(&account.root);
        let retained = self
            .sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&account.slot)
            .filter(|session| {
                session.generation == account.generation
                    && session.identity == identity
                    && identity.is_some()
            });
        let mut session = if let Some(session) = retained {
            session
        } else {
            let executable = executable.ok_or(RefreshFailure::SourceUnavailable)?;
            let trigger = self
                .refresh_trigger
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            let server = CodexAppServerSession::start(
                &self.processes,
                executable,
                account,
                attempt,
                trigger,
            )
            .inspect_err(|failure| {
                capture_access_request_failure(AccessOperation::ReadQuota, failure)
            })?;
            AccountSession {
                generation: account.generation,
                identity,
                last_usage: None,
                server,
            }
        };
        let quota = session.server.read_observation(attempt);
        // A failed quota request can still leave the usage endpoint available.
        let mut partial = session.identity.is_none();
        if let Some(reason) =
            account_usage_refresh_reason(session.last_usage, self.clock.now(), attempt.is_manual())
        {
            debug_usage_event(&format!("account_refresh_started reason={reason}"));
            match self.refresh_account_usage(
                &mut session.server,
                account,
                session.identity.as_deref(),
                attempt,
            ) {
                Ok(observed_at) => session.last_usage = Some(observed_at),
                Err(_) => partial = true,
            }
        }
        let quota = quota?
            .sanitized_snapshot(self.clock.now())
            .map_err(|_| access_response_failure(AccessOperation::ReadQuota))?;
        attempt.remaining()?;
        if session.identity.is_some() {
            self.sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(account.slot, session);
        }
        Ok(Reading { quota, partial })
    }

    fn update_usage_projection(
        &self,
        usage: &mut UsagePeriods,
        top_model_usage: &mut Option<TopModelUsage>,
        account: Option<&CachedAccountUsageObservation>,
        observed_at: OffsetDateTime,
    ) -> bool {
        let local_usage = scan_local_usage(self.database_path.as_deref(), observed_at);
        if account.is_none() && local_usage.is_none() {
            debug_usage_event("projection_preserved reason=no_evidence");
            return false;
        }
        let projected = project_usage_periods_with_account_time(
            account.map(|cached| &cached.observation),
            local_usage.as_ref(),
            observed_at,
            account.map_or(observed_at, |cached| cached.observed_at),
            account.map(|cached| &cached.observed_at_by_day),
        );
        let previous = usage.clone();
        if !previous.today.is_from_utc_day(observed_at) {
            *top_model_usage = None;
        }
        *usage = preserve_best_known_costs(projected, &previous);
        if let Some(local_usage) = local_usage {
            *top_model_usage = local_usage.top_model_usage;
        }
        let published = &*usage;
        let cost_available = |total: &crate::sanitized::UsageTotal| {
            matches!(
                total,
                crate::sanitized::UsageTotal::Current {
                    api_equivalent_cost_usd: Some(_),
                    ..
                } | crate::sanitized::UsageTotal::Stale {
                    api_equivalent_cost_usd: Some(_),
                    ..
                }
            )
        };
        debug_usage_event(&format!(
            "projection_updated scan={:?} today_scan={:?} seven_day_scan={:?} thirty_day_scan={:?} account_cached={} today_cost={} seven_day_cost={} thirty_day_cost={}",
            published.scan_status,
            published.today_scan_status,
            published.seven_day_scan_status,
            published.thirty_day_scan_status,
            account.is_some(),
            cost_available(&published.today),
            cost_available(&published.seven_days),
            cost_available(&published.thirty_days)
        ));
        true
    }
}

fn account_usage_refresh_reason(
    cached: Option<OffsetDateTime>,
    now: OffsetDateTime,
    manual: bool,
) -> Option<&'static str> {
    if manual {
        return Some("manual");
    }
    let Some(cached) = cached else {
        return Some("missing");
    };
    if cached > now || now - cached >= Duration::minutes(ACCOUNT_USAGE_REFRESH_MINUTES) {
        return Some("expired");
    }
    None
}

impl ProviderObservationAdapter for CodexProviderObservationAdapter {
    fn provider(&self) -> CodingProvider {
        CodingProvider::Codex
    }

    fn reset_after_cancellation(&self) {
        self.sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    fn install_refresh_trigger(&self, trigger: RefreshTrigger) {
        *self
            .refresh_trigger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(trigger);
    }

    fn refresh(
        &self,
        cached: &ProviderPresentation,
        attempt: &RefreshAttempt,
    ) -> Result<Option<ProviderObservation>, RefreshFailure> {
        let mut provider_observation = ProviderObservation {
            quota: cached.quota.clone(),
            usage: cached.usage.clone(),
            top_model_usage: cached.top_model_usage.clone(),
            correction: None,
        };
        if !attempt.is_local_usage_only() {
            if let Some(path) = self.database_path.as_deref() {
                let active = accounts::active(path, CodingProvider::Codex).unwrap_or_default();
                self.sessions
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .retain(|slot, _| active.iter().any(|account| account.slot == *slot));
                let executable = resolve_codex_executable();
                if let Ok(Some(quota)) =
                    accounts::refresh(path, CodingProvider::Codex, attempt, |account, bounded| {
                        self.observe_account(account, bounded, executable.as_deref())
                    })
                {
                    provider_observation.quota = quota;
                }
            }
        }
        // Local history remains readable offline and after a login expires.
        let account_usage = load_cached_account_usage(self.database_path.as_deref());
        let observed_at = self.clock.now();
        attempt.remaining()?;
        #[cfg(target_os = "macos")]
        if !attempt.is_manual() {
            // Each refresh has a dedicated provider thread. After quota lookup,
            // let macOS favor interactive work until this thread exits.
            // SAFETY: The call affects only the calling thread. Zero is a valid
            // relative priority. If the OS declines, keep the current priority.
            unsafe {
                libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
            }
        }
        if self.update_usage_projection(
            &mut provider_observation.usage,
            &mut provider_observation.top_model_usage,
            account_usage.as_ref(),
            observed_at,
        ) {
            super::mark_incomplete_accounts(
                self.database_path.as_deref(),
                CodingProvider::Codex,
                &mut provider_observation.usage,
            );
            provider_observation.correction = parser_correction(&provider_observation.usage.today);
            debug_event("usage_projection_completed");
        } else {
            debug_event("usage_projection_preserved");
        }
        debug_event("refresh_completed");
        Ok(Some(provider_observation))
    }
}

struct CodexAppServerSession {
    process: ProviderProcess,
    next_request_id: i64,
    observation: Option<CodexQuotaObservation>,
}

impl CodexAppServerSession {
    fn start(
        processes: &ProviderProcessSupervisor,
        executable: &Path,
        account: &Account,
        attempt: &RefreshAttempt,
        trigger: Option<RefreshTrigger>,
    ) -> Result<Self, RefreshFailure> {
        attempt.remaining()?;
        let mut command = ProviderCommand::new(executable);
        command.arg("app-server");
        if account.slot != 1 {
            super::login::configure_profile(&mut command, CodingProvider::Codex, &account.root);
        }
        if let Some(parent) = executable.parent() {
            let mut paths = vec![parent.to_path_buf()];
            if let Some(current) = env::var_os("PATH") {
                paths.extend(env::split_paths(&current));
            }
            if let Ok(path) = env::join_paths(paths) {
                command.env("PATH", path);
            }
        }
        let observer = trigger.map(|trigger| {
            Arc::new(move |line: &[u8]| {
                if serde_json::from_slice::<Value>(line)
                    .ok()
                    .and_then(|message| {
                        message
                            .get("method")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                    == Some("account/rateLimits/updated".to_owned())
                {
                    debug_event("provider_notification_received");
                    trigger();
                }
            }) as Arc<dyn Fn(&[u8]) + Send + Sync>
        });
        let process = processes
            .spawn_piped(
                command,
                ProviderOutputMode::Lines {
                    max_line_bytes: MAX_APP_SERVER_MESSAGE_BYTES,
                    max_buffered_bytes: MAX_APP_SERVER_BUFFERED_BYTES,
                },
                observer,
            )
            .map_err(|_| RefreshFailure::SourceUnavailable)?;
        let mut session = Self {
            process,
            next_request_id: INITIALIZE_REQUEST_ID + 1,
            observation: None,
        };
        session.send(
            json!({
                "method": "initialize",
                "id": INITIALIZE_REQUEST_ID,
                "params": {
                    "clientInfo": {
                        "name": "touchgrassbar",
                        "title": "TouchGrassBar",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }
            }),
            attempt,
        )?;
        session.wait_for_response(INITIALIZE_REQUEST_ID, attempt)?;
        session.send(json!({"method": "initialized", "params": {}}), attempt)?;
        debug_event("session_initialized");
        Ok(session)
    }

    fn read_observation(
        &mut self,
        attempt: &RefreshAttempt,
    ) -> Result<CodexQuotaObservation, RefreshFailure> {
        let _failures = failure_capture::ScanFailures::begin();
        let _ = self.drain_sparse_notifications().inspect_err(|failure| {
            capture_access_request_failure(AccessOperation::ReadQuota, failure)
        })?;
        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        self.send(
            json!({
                "method": "account/rateLimits/read",
                "id": request_id,
                "params": null
            }),
            attempt,
        )
        .inspect_err(|failure| {
            capture_access_request_failure(AccessOperation::ReadQuota, failure)
        })?;
        loop {
            let message = self.receive(attempt).inspect_err(|failure| {
                capture_access_request_failure(AccessOperation::ReadQuota, failure)
            })?;
            if is_sparse_notification(&message) {
                self.merge_notification(&message)?;
                continue;
            }
            if message.get("id").and_then(Value::as_i64) != Some(request_id) {
                continue;
            }
            if message.get("error").is_some() {
                capture_access_request_failure(
                    AccessOperation::ReadQuota,
                    &RefreshFailure::SourceUnavailable,
                );
                return Err(RefreshFailure::SourceUnavailable);
            }
            let payload = message
                .get("result")
                .ok_or_else(|| access_response_failure(AccessOperation::ReadQuota))?;
            let payload = serde_json::to_string(payload)
                .map_err(|_| access_response_failure(AccessOperation::ReadQuota))?;
            let observation = CodexQuotaObservation::from_full_read(&payload)
                .map_err(|_| access_response_failure(AccessOperation::ReadQuota))?;
            debug_observation(&observation);
            self.observation = Some(observation.clone());
            return Ok(observation);
        }
    }

    fn drain_sparse_notifications(&mut self) -> Result<bool, RefreshFailure> {
        let mut updated = false;
        loop {
            match self.process.try_receive() {
                Ok(Some(line)) => {
                    let message: Value = serde_json::from_slice(&line)
                        .map_err(|_| RefreshFailure::SourceUnavailable)?;
                    if is_sparse_notification(&message) {
                        updated |= self.merge_notification(&message)?;
                    }
                }
                Ok(None) => return Ok(updated),
                Err(_) => return Err(RefreshFailure::SourceUnavailable),
            }
        }
    }

    fn read_usage_observation(
        &mut self,
        attempt: &RefreshAttempt,
    ) -> Result<AccountUsageObservation, RefreshFailure> {
        let _failures = failure_capture::ScanFailures::begin();
        let request_id = self.next_request_id;
        self.next_request_id = self.next_request_id.saturating_add(1);
        self.send(
            json!({
                "method": "account/usage/read",
                "id": request_id,
                "params": null
            }),
            attempt,
        )
        .inspect_err(|failure| {
            capture_access_request_failure(AccessOperation::ReadUsage, failure)
        })?;
        loop {
            let message = self.receive(attempt).inspect_err(|failure| {
                capture_access_request_failure(AccessOperation::ReadUsage, failure)
            })?;
            if is_sparse_notification(&message) {
                self.merge_notification(&message)?;
                continue;
            }
            if message.get("id").and_then(Value::as_i64) != Some(request_id) {
                continue;
            }
            if message.get("error").is_some() {
                capture_access_request_failure(
                    AccessOperation::ReadUsage,
                    &RefreshFailure::SourceUnavailable,
                );
                return Err(RefreshFailure::SourceUnavailable);
            }
            let payload = message
                .get("result")
                .ok_or_else(|| access_response_failure(AccessOperation::ReadUsage))?;
            let payload = serde_json::to_string(payload)
                .map_err(|_| access_response_failure(AccessOperation::ReadUsage))?;
            return parse_account_usage(&payload)
                .map_err(|_| access_response_failure(AccessOperation::ReadUsage));
        }
    }

    fn merge_notification(&mut self, message: &Value) -> Result<bool, RefreshFailure> {
        let params = message
            .get("params")
            .ok_or(RefreshFailure::SourceUnavailable)?;
        let payload =
            serde_json::to_string(params).map_err(|_| RefreshFailure::SourceUnavailable)?;
        let parsed: SparseRateLimitsNotification =
            serde_json::from_str(&payload).map_err(|_| RefreshFailure::SourceUnavailable)?;
        validate_sparse_snapshot(&parsed.rate_limits)
            .map_err(|_| RefreshFailure::SourceUnavailable)?;
        let Some(observation) = self.observation.as_mut() else {
            return Ok(false);
        };
        observation
            .merge_sparse(&payload)
            .map_err(|_| RefreshFailure::SourceUnavailable)
    }

    fn wait_for_response(
        &mut self,
        request_id: i64,
        attempt: &RefreshAttempt,
    ) -> Result<(), RefreshFailure> {
        loop {
            let message = self.receive(attempt)?;
            if message.get("id").and_then(Value::as_i64) != Some(request_id) {
                continue;
            }
            return (!message.get("error").is_some())
                .then_some(())
                .ok_or(RefreshFailure::SourceUnavailable);
        }
    }

    fn send(&self, message: Value, attempt: &RefreshAttempt) -> Result<(), RefreshFailure> {
        let mut encoded =
            serde_json::to_vec(&message).map_err(|_| RefreshFailure::SourceUnavailable)?;
        encoded.push(b'\n');
        self.process
            .write_all(&encoded, attempt.remaining()?)
            .map_err(map_process_error)
    }

    fn receive(&self, attempt: &RefreshAttempt) -> Result<Value, RefreshFailure> {
        loop {
            let remaining = attempt.remaining()?;
            match self
                .process
                .receive_timeout(remaining.min(PROCESS_POLL_INTERVAL))
            {
                Ok(line) => {
                    return serde_json::from_slice(&line)
                        .map_err(|_| RefreshFailure::SourceUnavailable);
                }
                Err(ProviderProcessError::TimedOut) => continue,
                Err(error) => return Err(map_process_error(error)),
            }
        }
    }
}

fn capture_access_request_failure(operation: AccessOperation, failure: &RefreshFailure) {
    if !matches!(failure, RefreshFailure::Cancelled) {
        failure_capture::access(Provider::Codex, operation, AccessReason::RequestFailed);
    }
}

fn access_response_failure(operation: AccessOperation) -> RefreshFailure {
    failure_capture::access(Provider::Codex, operation, AccessReason::InvalidResponse);
    RefreshFailure::SourceUnavailable
}

fn map_process_error(error: ProviderProcessError) -> RefreshFailure {
    match error {
        ProviderProcessError::TimedOut => RefreshFailure::DeadlineExceeded,
        ProviderProcessError::Cancelled => RefreshFailure::Cancelled,
        ProviderProcessError::SupervisorStopping => {
            failure_capture::provider_stopping();
            RefreshFailure::SourceUnavailable
        }
        ProviderProcessError::StartFailed
        | ProviderProcessError::InputUnavailable
        | ProviderProcessError::OutputClosed
        | ProviderProcessError::OutputLimit => RefreshFailure::SourceUnavailable,
    }
}

fn is_sparse_notification(message: &Value) -> bool {
    message.get("method").and_then(Value::as_str) == Some("account/rateLimits/updated")
}

fn resolve_codex_executable() -> Option<PathBuf> {
    fn push_candidate(
        candidates: &mut Vec<PathBuf>,
        seen: &mut BTreeSet<PathBuf>,
        candidate: PathBuf,
    ) {
        if seen.insert(candidate.clone()) {
            candidates.push(candidate);
        }
    }

    let mut seen = BTreeSet::new();
    let mut candidates = Vec::new();
    if let Some(path) = env::var_os("PATH") {
        for directory in env::split_paths(&path) {
            push_candidate(&mut candidates, &mut seen, directory.join("codex"));
        }
    }
    for directory in ["/opt/homebrew/bin", "/usr/local/bin"] {
        push_candidate(
            &mut candidates,
            &mut seen,
            Path::new(directory).join("codex"),
        );
    }
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        for directory in [".local/bin", ".bun/bin", ".npm-global/bin", ".volta/bin"] {
            push_candidate(
                &mut candidates,
                &mut seen,
                home.join(directory).join("codex"),
            );
        }
        if let Ok(versions) = fs::read_dir(home.join(".nvm/versions/node")) {
            let mut versions = versions.flatten().collect::<Vec<_>>();
            versions.sort_by_key(|version| {
                version
                    .file_name()
                    .to_string_lossy()
                    .trim_start_matches('v')
                    .split('.')
                    .map(|part| part.parse::<u64>().unwrap_or(0))
                    .collect::<Vec<_>>()
            });
            for version in versions.into_iter().rev() {
                push_candidate(&mut candidates, &mut seen, version.path().join("bin/codex"));
            }
        }
    }
    candidates.into_iter().find(|candidate| candidate.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OBSERVED_AT: &str = "2026-08-06T10:00:00Z";
    const PRIMARY_RESET: i64 = 1_786_020_000;
    const SECONDARY_RESET: i64 = 1_786_572_000;

    fn full_fixture() -> String {
        format!(
            r#"{{
              "rateLimits": {{
                "credits": null,
                "individualLimit": null,
                "limitId": "codex",
                "limitName": null,
                "planType": "pro",
                "primary": {{
                  "usedPercent": 26,
                  "windowDurationMins": 300,
                  "resetsAt": {PRIMARY_RESET}
                }},
                "rateLimitReachedType": null,
                "secondary": {{
                  "usedPercent": 82,
                  "windowDurationMins": 10080,
                  "resetsAt": {SECONDARY_RESET}
                }},
                "spendControlReached": false
              }},
              "rateLimitsByLimitId": null,
              "rateLimitResetCredits": null
            }}"#,
        )
    }

    fn weekly_only_fixture() -> String {
        format!(
            r#"{{
              "rateLimits": {{
                "limitId": "codex",
                "primary": {{
                  "usedPercent": 82,
                  "windowDurationMins": 10080,
                  "resetsAt": {SECONDARY_RESET}
                }},
                "secondary": null
              }},
              "rateLimitsByLimitId": {{
                "codex": {{
                  "limitId": "codex",
                  "primary": {{
                    "usedPercent": 82,
                    "windowDurationMins": 10080,
                    "resetsAt": {SECONDARY_RESET}
                  }},
                  "secondary": null
                }}
              }},
              "rateLimitResetCredits": null
            }}"#,
        )
    }

    fn observed_at() -> OffsetDateTime {
        OffsetDateTime::parse(OBSERVED_AT, &Rfc3339).expect("valid observation time")
    }

    #[test]
    fn expected_supervisor_stop_and_cancellation_do_not_report_request_failures() {
        for source in [
            ProviderProcessError::SupervisorStopping,
            ProviderProcessError::Cancelled,
        ] {
            let failures = crate::diagnostics::collect_failures_for_test(|| {
                let _attempt = failure_capture::ScanFailures::begin();
                let failure = map_process_error(source);
                capture_access_request_failure(AccessOperation::ReadQuota, &failure);
            });
            assert!(failures.is_empty());
        }
        let failures = crate::diagnostics::collect_failures_for_test(|| {
            let _attempt = failure_capture::ScanFailures::begin();
            let failure = map_process_error(ProviderProcessError::OutputClosed);
            capture_access_request_failure(AccessOperation::ReadQuota, &failure);
        });
        assert_eq!(failures.len(), 1);
    }

    #[test]
    fn account_usage_cache_refreshes_at_thirty_minutes_and_on_manual_sync() {
        let now = observed_at();
        let fresh = now - Duration::minutes(29);
        let expired = now - Duration::minutes(30);
        assert_eq!(
            account_usage_refresh_reason(None, now, false),
            Some("missing")
        );
        assert_eq!(account_usage_refresh_reason(Some(fresh), now, false), None);
        assert_eq!(
            account_usage_refresh_reason(Some(fresh), now, true),
            Some("manual")
        );
        assert_eq!(
            account_usage_refresh_reason(Some(expired), now, false),
            Some("expired")
        );
    }

    struct FixedClock(OffsetDateTime);

    impl Clock for FixedClock {
        fn now(&self) -> OffsetDateTime {
            self.0
        }
    }

    #[test]
    fn account_only_projection_drops_previous_day_top_model() {
        let previous_time = OffsetDateTime::parse("2026-09-09T23:59:59Z", &Rfc3339).unwrap();
        let now = previous_time + Duration::seconds(2);
        let previous_account = parse_account_usage(
            r#"{"dailyUsageBuckets":[{"startDate":"2026-09-09","tokens":340}],"summary":{}}"#,
        )
        .unwrap();
        let mut usage = project_usage_periods_with_account_time(
            Some(&previous_account),
            None,
            previous_time,
            previous_time,
            None,
        );
        let mut top_model = Some(TopModelUsage {
            model: Some("GPT 5.6 Sol".to_owned()),
            observed_tokens: 340,
        });
        let account = merge_cached_account_usage(
            None,
            parse_account_usage(
                r#"{"dailyUsageBuckets":[{"startDate":"2026-09-10","tokens":25}],"summary":{}}"#,
            )
            .unwrap(),
            now,
        );
        let adapter = CodexProviderObservationAdapter::production(
            Arc::new(FixedClock(now)),
            None,
            ProviderProcessSupervisor::default(),
        );

        assert!(adapter.update_usage_projection(&mut usage, &mut top_model, Some(&account), now));

        assert!(matches!(
            usage.today,
            crate::sanitized::UsageTotal::Current {
                observed_tokens: 25,
                ..
            }
        ));
        assert_eq!(top_model, None);
    }

    #[test]
    fn account_only_projection_keeps_same_day_top_model() {
        let previous_time = OffsetDateTime::parse("2026-09-10T00:30:00+02:00", &Rfc3339).unwrap();
        let now = OffsetDateTime::parse("2026-09-09T23:00:00Z", &Rfc3339).unwrap();
        let account = merge_cached_account_usage(
            None,
            parse_account_usage(
                r#"{"dailyUsageBuckets":[{"startDate":"2026-09-09","tokens":340}],"summary":{}}"#,
            )
            .unwrap(),
            previous_time,
        );
        let mut usage = project_usage_periods_with_account_time(
            Some(&account.observation),
            None,
            previous_time,
            previous_time,
            Some(&account.observed_at_by_day),
        );
        let expected_top_model = Some(TopModelUsage {
            model: Some("GPT 5.6 Sol".to_owned()),
            observed_tokens: 340,
        });
        let mut top_model = expected_top_model.clone();
        let adapter = CodexProviderObservationAdapter::production(
            Arc::new(FixedClock(now)),
            None,
            ProviderProcessSupervisor::default(),
        );

        assert!(adapter.update_usage_projection(&mut usage, &mut top_model, Some(&account), now));

        assert_eq!(top_model, expected_top_model);
    }

    #[test]
    fn provider_cancellation_drops_the_retained_session_before_the_next_attempt() {
        let processes = ProviderProcessSupervisor::default();
        let mut command = ProviderCommand::new("/bin/sh");
        command.args(["-c", "sleep 30"]);
        let process = processes
            .spawn_piped(
                command,
                ProviderOutputMode::Lines {
                    max_line_bytes: 1024,
                    max_buffered_bytes: 2048,
                },
                None,
            )
            .expect("retained app-server process");
        let adapter = Arc::new(CodexProviderObservationAdapter::production(
            Arc::new(FixedClock(observed_at())),
            None,
            processes.clone(),
        ));
        adapter.sessions.lock().unwrap().insert(
            1,
            AccountSession {
                generation: 1,
                identity: None,
                last_usage: None,
                server: CodexAppServerSession {
                    process,
                    next_request_id: INITIALIZE_REQUEST_ID + 1,
                    observation: None,
                },
            },
        );
        let coordinator = crate::providers::ProviderObservationCoordinator::with_processes(
            vec![adapter.clone()],
            processes,
        );

        crate::sanitized::SnapshotRefreshAdapter::cancel_provider(
            &coordinator,
            CodingProvider::Codex,
        );

        assert!(
            adapter
                .sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty(),
            "the next refresh must create a new app-server session"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn account_usage_read_remains_independent_after_a_quota_failure() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("cache.sqlite3");
        crate::database::prepare(&db).unwrap();
        let provider = CodingProvider::Codex;
        accounts::set_connected(&db, provider, 1, false).unwrap();
        let executable = temp.path().join("codex");
        fs::write(
            &executable,
            br##"#!/bin/sh
[ "$1" = "app-server" ] || exit 1
IFS= read -r initialize
printf '%s\n' '{"id":1,"result":{}}'
IFS= read -r initialized
IFS= read -r quota
printf '%s\n' '{"id":2,"error":{}}'
IFS= read -r usage
case "$usage" in *account/usage/read*) cat "$CODEX_HOME/response" ;; esac
"##,
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let adapter = CodexProviderObservationAdapter::production(
            Arc::new(FixedClock(observed_at())),
            Some(db.clone()),
            ProviderProcessSupervisor::default(),
        );
        for (folder, account, tokens) in
            [("first", "a", 100), ("copy", "a", 100), ("other", "b", 40)]
        {
            let home = temp.path().join(folder);
            fs::create_dir(&home).unwrap();
            fs::write(
                home.join("auth.json"),
                json!({ "tokens": { "account_id": account } }).to_string(),
            )
            .unwrap();
            let response = json!({"id":3,"result":{"dailyUsageBuckets":[{"startDate":"2026-08-06","tokens":tokens}],"summary":{}}});
            fs::write(home.join("response"), format!("{response}\n")).unwrap();
            accounts::add(&db, provider, Some(&home)).unwrap();
        }
        let attempt = RefreshAttempt::test();
        accounts::refresh(&db, provider, &attempt, |account, bounded| {
            adapter.observe_account(account, bounded, Some(&executable))
        })
        .unwrap();
        let account = load_cached_account_usage(Some(&db)).unwrap();
        let projected = project_usage_periods_with_account_time(
            Some(&account.observation),
            None,
            observed_at(),
            account.observed_at,
            Some(&account.observed_at_by_day),
        );
        assert!(matches!(
            projected.today,
            crate::sanitized::UsageTotal::Current {
                observed_tokens: 140,
                ..
            }
        ));
        assert!(accounts::incomplete(&db, provider));
    }

    #[test]
    fn full_read_initializes_only_sanitized_five_hour_and_weekly_lanes() {
        let observation = CodexQuotaObservation::from_full_read(&full_fixture()).unwrap();
        let snapshot = observation.sanitized_snapshot(observed_at()).unwrap();

        assert_eq!(
            snapshot,
            ProviderSnapshot::Current {
                provider: CodingProvider::Codex,
                observed_at: OBSERVED_AT.to_owned(),
                quota_lanes: vec![
                    QuotaLane {
                        label: "5-hour limit".to_owned(),
                        unit: "percent".to_owned(),
                        allowance: Some(100.0),
                        remaining: Some(74.0),
                        reset_at: Some("2026-08-06T12:40:00Z".to_owned()),
                    },
                    QuotaLane {
                        label: "Weekly limit".to_owned(),
                        unit: "percent".to_owned(),
                        allowance: Some(100.0),
                        remaining: Some(18.0),
                        reset_at: Some("2026-08-12T22:00:00Z".to_owned()),
                    },
                ],
            }
        );
    }

    #[test]
    fn full_read_accepts_the_provider_returned_lane_count_and_window_identity() {
        let snapshot = CodexQuotaObservation::from_full_read(&weekly_only_fixture())
            .unwrap()
            .sanitized_snapshot(observed_at())
            .unwrap();

        let ProviderSnapshot::Current { quota_lanes, .. } = snapshot else {
            panic!("expected current snapshot");
        };
        assert_eq!(quota_lanes.len(), 1);
        assert_eq!(quota_lanes[0].label, "Weekly limit");
        assert_eq!(quota_lanes[0].remaining, Some(18.0));
    }

    #[test]
    fn full_read_keeps_each_active_limit_bucket_and_provider_name() {
        let fixture = full_fixture().replace(
            "\"rateLimitsByLimitId\": null",
            &format!(
                r#""rateLimitsByLimitId": {{
                  "codex": {{
                    "limitId": "codex",
                    "primary": {{"usedPercent": 26, "windowDurationMins": 300, "resetsAt": {PRIMARY_RESET}}},
                    "secondary": {{"usedPercent": 82, "windowDurationMins": 10080, "resetsAt": {SECONDARY_RESET}}}
                  }},
                  "spark": {{
                    "limitId": "spark",
                    "limitName": "Spark",
                    "primary": {{"usedPercent": 50, "windowDurationMins": 60, "resetsAt": {PRIMARY_RESET}}}
                  }}
                }}"#,
            ),
        );
        let snapshot = CodexQuotaObservation::from_full_read(&fixture)
            .unwrap()
            .sanitized_snapshot(observed_at())
            .unwrap();
        let ProviderSnapshot::Current { quota_lanes, .. } = snapshot else {
            panic!("expected current snapshot");
        };
        assert_eq!(quota_lanes.len(), 3);
        assert_eq!(quota_lanes[2].label, "Spark 1-hour limit");
        assert_eq!(quota_lanes[2].remaining, Some(50.0));
    }

    #[test]
    fn full_read_ignores_the_exact_codex_spark_quota() {
        let fixture = full_fixture().replace(
            "\"rateLimitsByLimitId\": null",
            &format!(
                r#""rateLimitsByLimitId": {{
                  "codex": {{
                    "limitId": "codex",
                    "primary": {{"usedPercent": 26, "windowDurationMins": 300, "resetsAt": {PRIMARY_RESET}}},
                    "secondary": {{"usedPercent": 82, "windowDurationMins": 10080, "resetsAt": {SECONDARY_RESET}}}
                  }},
                  "spark": {{
                    "limitId": "spark",
                    "limitName": "GPT-5.3-Codex-Spark",
                    "primary": {{"usedPercent": 50, "windowDurationMins": 10080, "resetsAt": {SECONDARY_RESET}}}
                  }}
                }}"#,
            ),
        );
        let snapshot = CodexQuotaObservation::from_full_read(&fixture)
            .unwrap()
            .sanitized_snapshot(observed_at())
            .unwrap();
        let ProviderSnapshot::Current { quota_lanes, .. } = snapshot else {
            panic!("expected current snapshot");
        };

        assert_eq!(quota_lanes.len(), 2);
        assert_eq!(quota_lanes[0].label, "5-hour limit");
        assert_eq!(quota_lanes[1].label, "Weekly limit");
    }

    #[test]
    fn full_read_ignores_the_gpt_reserve_quota() {
        let fixture = full_fixture().replace(
            "\"rateLimitsByLimitId\": null",
            &format!(
                r#""rateLimitsByLimitId": {{
                  "codex": {{
                    "limitId": "codex",
                    "primary": {{"usedPercent": 26, "windowDurationMins": 300, "resetsAt": {PRIMARY_RESET}}},
                    "secondary": {{"usedPercent": 82, "windowDurationMins": 10080, "resetsAt": {SECONDARY_RESET}}}
                  }},
                  "codex-base-model-inference": {{
                    "limitId": "codex-base-model-inference",
                    "limitName": "gpt-reserve",
                    "secondary": {{"usedPercent": 0, "windowDurationMins": 10080, "resetsAt": {SECONDARY_RESET}}}
                  }}
                }}"#,
            ),
        );
        let snapshot = CodexQuotaObservation::from_full_read(&fixture)
            .unwrap()
            .sanitized_snapshot(observed_at())
            .unwrap();
        let ProviderSnapshot::Current { quota_lanes, .. } = snapshot else {
            panic!("expected current snapshot");
        };

        assert_eq!(quota_lanes.len(), 2);
        assert_eq!(quota_lanes[0].label, "5-hour limit");
        assert_eq!(quota_lanes[1].label, "Weekly limit");
    }

    #[test]
    fn full_read_with_only_the_ignored_spark_quota_is_unavailable() {
        let fixture = full_fixture().replace(
            "\"rateLimitsByLimitId\": null",
            &format!(
                r#""rateLimitsByLimitId": {{
                  "spark": {{
                    "limitId": "spark",
                    "limitName": "GPT-5.3-Codex-Spark",
                    "primary": {{"usedPercent": 50, "windowDurationMins": 10080, "resetsAt": {SECONDARY_RESET}}}
                  }}
                }}"#,
            ),
        );
        let snapshot = CodexQuotaObservation::from_full_read(&fixture)
            .unwrap()
            .sanitized_snapshot(observed_at())
            .unwrap();

        assert_eq!(
            snapshot,
            ProviderSnapshot::Unavailable {
                provider: CodingProvider::Codex,
                quota_lanes: [],
            }
        );
    }

    #[test]
    fn sparse_update_for_an_ignored_spark_quota_is_also_ignored() {
        let fixture = full_fixture().replace(
            "\"rateLimitsByLimitId\": null",
            &format!(
                r#""rateLimitsByLimitId": {{
                  "codex": {{
                    "limitId": "codex",
                    "primary": {{"usedPercent": 26, "windowDurationMins": 300, "resetsAt": {PRIMARY_RESET}}},
                    "secondary": {{"usedPercent": 82, "windowDurationMins": 10080, "resetsAt": {SECONDARY_RESET}}}
                  }},
                  "spark": {{
                    "limitId": "spark",
                    "limitName": "GPT-5.3-Codex-Spark",
                    "primary": {{"usedPercent": 50, "windowDurationMins": 10080, "resetsAt": {SECONDARY_RESET}}}
                  }}
                }}"#,
            ),
        );
        let mut observation = CodexQuotaObservation::from_full_read(&fixture).unwrap();
        let update = r#"{
          "rateLimits": {
            "limitId": "spark",
            "primary": { "usedPercent": 60 }
          }
        }"#;

        assert!(!observation.merge_sparse(update).unwrap());
        assert_eq!(observation.buckets.len(), 1);
    }

    #[test]
    fn sparse_update_requires_a_full_observation_and_preserves_missing_fields() {
        let sparse = r#"{
          "rateLimits": {
            "primary": { "usedPercent": 40 },
            "secondary": null
          }
        }"#;

        let mut observation = CodexQuotaObservation::from_full_read(&full_fixture()).unwrap();
        observation.merge_sparse(sparse).unwrap();
        let bucket = observation.buckets.get(DEFAULT_LIMIT_ID).unwrap();
        let primary = bucket.primary.as_ref().unwrap();
        let secondary = bucket.secondary.as_ref().unwrap();

        assert_eq!(primary.used_percent, UsedPercent(40));
        assert_eq!(primary.reset_at, UnixResetAt(PRIMARY_RESET));
        assert_eq!(primary.duration, WindowDurationMinutes(300));
        assert_eq!(secondary.used_percent, UsedPercent(82));
    }

    #[test]
    fn complete_sparse_window_can_add_a_new_lane_to_an_initialized_snapshot() {
        let mut observation =
            CodexQuotaObservation::from_full_read(&weekly_only_fixture()).unwrap();
        let update = format!(
            r#"{{
              "rateLimits": {{
                "limitId": "codex",
                "secondary": {{
                  "usedPercent": 26,
                  "windowDurationMins": 300,
                  "resetsAt": {PRIMARY_RESET}
                }}
              }}
            }}"#,
        );

        assert!(observation.merge_sparse(&update).unwrap());
        let snapshot = observation.sanitized_snapshot(observed_at()).unwrap();
        let ProviderSnapshot::Current { quota_lanes, .. } = snapshot else {
            panic!("expected current snapshot");
        };
        assert_eq!(quota_lanes.len(), 2);
        assert_eq!(quota_lanes[0].label, "Weekly limit");
        assert_eq!(quota_lanes[1].label, "5-hour limit");
    }

    #[test]
    fn sparse_update_cannot_create_an_unknown_limit_or_incomplete_window() {
        let unknown_limit = r#"{"rateLimits":{"limitId":"new","primary":{"usedPercent":40}}}"#;
        let incomplete_window =
            r#"{"rateLimits":{"limitId":"codex","secondary":{"usedPercent":40}}}"#;
        let mut observation =
            CodexQuotaObservation::from_full_read(&weekly_only_fixture()).unwrap();

        assert!(observation.merge_sparse(unknown_limit).is_err());
        assert!(!observation.merge_sparse(incomplete_window).unwrap());
        assert!(
            observation
                .buckets
                .get(DEFAULT_LIMIT_ID)
                .unwrap()
                .secondary
                .is_none()
        );
    }

    #[test]
    fn sparse_update_keeps_applying_when_the_provider_adds_a_field() {
        let extended = r#"{"rateLimits":{"futureField":{"nested":true},"limitId":"codex","primary":{"futureWindowField":1,"resetsAt":1754000000,"usedPercent":40,"windowDurationMins":300}}}"#;
        let mut observation =
            CodexQuotaObservation::from_full_read(&weekly_only_fixture()).unwrap();

        assert!(
            observation
                .merge_sparse(extended)
                .expect("an added provider field must not fail the notification")
        );
        assert_eq!(
            observation.buckets[DEFAULT_LIMIT_ID]
                .primary
                .as_ref()
                .unwrap()
                .used_percent,
            UsedPercent(40)
        );
    }

    #[test]
    fn full_read_rejects_absent_windows_and_a_renamed_used_percent() {
        let absent = r#"{ "rateLimits": { "primary": null, "secondary": null } }"#;
        // Renaming the counter this parser reads changes the meaning of the
        // payload rather than adding to it, so the read still fails closed.
        let changed = full_fixture().replace("usedPercent", "consumedPercent");

        assert!(CodexQuotaObservation::from_full_read(absent).is_err());
        assert!(CodexQuotaObservation::from_full_read(&changed).is_err());
    }

    #[test]
    fn full_read_keeps_serving_lanes_when_the_provider_adds_a_field() {
        // An added sibling field cannot change what usedPercent means. Blanking
        // the Quota Lane over it would turn an ordinary provider release into an
        // outage, so the read keeps its lanes and discards the unknown value.
        let extended = full_fixture().replace(
            "\"limitId\": \"codex\"",
            "\"limitId\": \"codex\", \"sessionToken\": \"sentinel-secret\"",
        );

        let observation = CodexQuotaObservation::from_full_read(&extended)
            .expect("an added provider field must not blank the Quota Lanes");
        let expected = CodexQuotaObservation::from_full_read(&full_fixture()).unwrap();

        assert_eq!(observation.buckets, expected.buckets);

        let output =
            serde_json::to_string(&observation.sanitized_snapshot(observed_at()).unwrap()).unwrap();
        for prohibited in ["sessionToken", "sentinel-secret"] {
            assert!(!output.contains(prohibited), "leaked {prohibited}");
        }
        assert!(!debug_observation_summary(&observation).contains("sentinel-secret"));
    }

    #[test]
    fn full_read_records_drift_from_the_default_snapshot_when_limit_ids_are_present() {
        let extended = full_fixture()
            .replacen(
                "\"limitId\": \"codex\"",
                "\"limitId\": \"codex\", \"futureDefaultField\": true",
                1,
            )
            .replace(
                "\"rateLimitsByLimitId\": null",
                &format!(
                    r#""rateLimitsByLimitId": {{
                      "codex": {{
                        "limitId": "codex",
                        "primary": {{"usedPercent": 26, "windowDurationMins": 300, "resetsAt": {PRIMARY_RESET}}},
                        "secondary": {{"usedPercent": 82, "windowDurationMins": 10080, "resetsAt": {SECONDARY_RESET}}}
                      }}
                    }}"#,
                ),
            );

        let (_, drift) = CodexQuotaObservation::parse_full_read(&extended).unwrap();

        assert_eq!(drift, BTreeSet::from([QuotaSchemaDriftSource::Snapshot]));
    }

    #[test]
    fn full_read_records_drift_from_an_ignored_model_snapshot() {
        let extended = full_fixture().replace(
            "\"rateLimitsByLimitId\": null",
            &format!(
                r#""rateLimitsByLimitId": {{
                  "codex": {{
                    "limitId": "codex",
                    "primary": {{"usedPercent": 26, "windowDurationMins": 300, "resetsAt": {PRIMARY_RESET}}},
                    "secondary": {{"usedPercent": 82, "windowDurationMins": 10080, "resetsAt": {SECONDARY_RESET}}}
                  }},
                  "spark": {{
                    "limitId": "spark",
                    "limitName": "GPT-5.3-Codex-Spark",
                    "futureIgnoredField": true,
                    "primary": {{"usedPercent": 50, "windowDurationMins": 10080, "resetsAt": {SECONDARY_RESET}}}
                  }}
                }}"#,
            ),
        );

        let (_, drift) = CodexQuotaObservation::parse_full_read(&extended).unwrap();

        assert_eq!(drift, BTreeSet::from([QuotaSchemaDriftSource::Snapshot]));
    }

    #[test]
    fn sanitized_snapshot_does_not_serialize_provider_source_material() {
        let observation = CodexQuotaObservation::from_full_read(&full_fixture()).unwrap();
        let output =
            serde_json::to_string(&observation.sanitized_snapshot(observed_at()).unwrap()).unwrap();

        for prohibited in [
            "usedPercent",
            "windowDurationMins",
            "limitId",
            "planType",
            "sessionToken",
            "rawResponse",
            "localPath",
        ] {
            assert!(!output.contains(prohibited), "leaked {prohibited}");
        }
    }

    #[test]
    fn debug_summary_contains_only_lane_count_and_safe_lane_labels() {
        let observation = CodexQuotaObservation::from_full_read(&weekly_only_fixture()).unwrap();
        let summary = debug_observation_summary(&observation);

        assert_eq!(summary, "lane_count=1 lane-1=\"Weekly limit\"");
        for prohibited in [
            "codex",
            "usedPercent",
            "resetsAt",
            "10080",
            "82",
            OBSERVED_AT,
        ] {
            assert!(!summary.contains(prohibited), "leaked {prohibited}");
        }
    }

    #[test]
    fn time_formatter_is_rfc3339() {
        assert_eq!(format_time(observed_at()).unwrap(), OBSERVED_AT);
    }
}
