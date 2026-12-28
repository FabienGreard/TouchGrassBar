pub(crate) mod accounts;
mod claude;
mod codex;
pub(crate) mod contributions;
pub(crate) mod failure_capture;
pub(crate) mod login;
mod process;
mod registry;

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
};

use serde::{
    Deserialize, Deserializer,
    de::{IgnoredAny, MapAccess, Visitor},
};

use crate::sanitized::{
    Clock, ProviderPresentation, ProviderSnapshot, RefreshAttempt, RefreshFailure, RefreshTrigger,
    SanitizedDesktopStateV3, SnapshotRefreshAdapter, SnapshotRefreshOutcome,
    SnapshotRefreshProgress, TopModelUsage, UsagePeriods, UsageTotal,
};
use crate::usage_history::ProviderHistoryDetail;
use time::{Date, OffsetDateTime};

pub use registry::{CodingProvider, ProviderPresenceStatus};
pub(crate) use registry::{PROVIDER_REGISTRY, detect_provider_presence, provider_descriptor};

pub(crate) const CODEX_USAGE_SCHEMA_MODULE: &str = codex::USAGE_INDEX_SCHEMA_MODULE;
pub(crate) const CODEX_USAGE_SCHEMA_VERSION: i64 = codex::USAGE_INDEX_SCHEMA_VERSION;
pub(crate) const CLAUDE_USAGE_SCHEMA_MODULE: &str = claude::USAGE_INDEX_SCHEMA_MODULE;
pub(crate) const CLAUDE_USAGE_SCHEMA_VERSION: i64 = claude::USAGE_INDEX_SCHEMA_VERSION;

// These prior bases can still occur in the retained 60-day Usage history.
// The current bases come from the bundled provider pricing catalogs below.
const RETAINED_CODEX_PRICING_BASES: &[&str] = &[
    "openai-api-2026-08-09-v3",
    "openai-standard-2026-08-06-v1",
    "openai-standard-2026-08-26-v2",
    "openai-standard-2026-09-05-v1",
    "openai-standard-2026-09-24-v1",
    "openai-standard-2026-09-30-v1",
    "openai-standard-2026-11-18-v1",
];
const RETAINED_CLAUDE_PRICING_BASES: &[&str] = &[
    "anthropic-standard-2026-08-07-v1",
    "anthropic-standard-2026-08-26-v1",
    "anthropic-standard-2026-09-02-v1",
    "anthropic-standard-2026-09-23-v1",
    "anthropic-standard-2026-09-23-v2",
    "anthropic-standard-2026-09-30-v1",
    "anthropic-standard-2026-10-09-v1",
    "anthropic-standard-2026-11-13-v1",
];

pub(crate) fn current_pricing_basis(provider: CodingProvider) -> Option<&'static str> {
    match provider {
        CodingProvider::Codex => codex::current_pricing_basis(),
        CodingProvider::Claude => claude::current_pricing_basis(),
    }
}

fn retained_pricing_bases(provider: CodingProvider) -> &'static [&'static str] {
    match provider {
        CodingProvider::Codex => RETAINED_CODEX_PRICING_BASES,
        CodingProvider::Claude => RETAINED_CLAUDE_PRICING_BASES,
    }
}

pub(crate) fn approved_pricing_bases(provider: CodingProvider) -> Vec<&'static str> {
    let mut bases = retained_pricing_bases(provider)
        .iter()
        .copied()
        .collect::<BTreeSet<_>>();
    if let Some(current) = current_pricing_basis(provider) {
        bases.insert(current);
    }
    bases.into_iter().collect()
}

pub(crate) fn approved_pricing_basis(provider: CodingProvider, value: &str) -> bool {
    current_pricing_basis(provider) == Some(value)
        || retained_pricing_bases(provider).contains(&value)
}

pub(crate) fn approved_pricing_bases_by_provider() -> BTreeMap<&'static str, Vec<&'static str>> {
    BTreeMap::from([
        ("claude", approved_pricing_bases(CodingProvider::Claude)),
        ("codex", approved_pricing_bases(CodingProvider::Codex)),
    ])
}

pub(crate) fn prepare_usage_databases(path: &Path) -> Result<(), ()> {
    codex::prepare_usage_database(path)?;
    claude::prepare_usage_database(path)
}

pub(crate) fn validate_codex_response_cursors(connection: &rusqlite::Connection) -> Result<(), ()> {
    codex::validate_response_cursors(connection)
}

pub(crate) fn codex_usage_schema_version(connection: &rusqlite::Connection) -> Result<i64, ()> {
    codex::usage_index_schema_version(connection)
}

pub(crate) fn claude_usage_schema_version(connection: &rusqlite::Connection) -> Result<i64, ()> {
    claude::usage_index_schema_version(connection)
}

const MAX_UNKNOWN_FIELDS: usize = 64;
const MAX_UNKNOWN_KEY_BYTES: usize = 128;

/// Bounded record of the keys a provider payload carried that this parser does
/// not know.
///
/// Provider payloads gain fields between releases. Rejecting the whole payload
/// for an added sibling turns every upstream release into an outage, so the
/// adapters flatten this collector into a struct instead of using
/// `deny_unknown_fields` wherever an added field cannot change the meaning of
/// the fields already read. It keeps at most a bounded number of bounded keys
/// and discards every value, so an oversized or hostile payload cannot grow
/// native memory. Keep `deny_unknown_fields` on anything that feeds Observed
/// Tokens, where an unknown field may be a subset that would double-count.
#[derive(Debug, Default)]
pub(crate) struct BoundedUnknownFields {
    fields: BTreeMap<String, IgnoredAny>,
    overflowed: bool,
}

impl BoundedUnknownFields {
    pub(crate) fn is_empty(&self) -> bool {
        self.fields.is_empty() && !self.overflowed
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.fields.len()
    }
}

impl<'de> Deserialize<'de> for BoundedUnknownFields {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_map(BoundedUnknownFieldsVisitor)
    }
}

struct BoundedUnknownFieldsVisitor;

impl<'de> Visitor<'de> for BoundedUnknownFieldsVisitor {
    type Value = BoundedUnknownFields;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a bounded map of unknown provider metadata")
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut unknown = BoundedUnknownFields::default();
        while let Some(key) = map.next_key::<String>()? {
            let value = map.next_value::<IgnoredAny>()?;
            if key.len() > MAX_UNKNOWN_KEY_BYTES || unknown.fields.len() >= MAX_UNKNOWN_FIELDS {
                unknown.overflowed = true;
                continue;
            }
            if unknown.fields.insert(key, value).is_some() {
                unknown.overflowed = true;
            }
        }
        Ok(unknown)
    }
}

fn mark_incomplete_accounts(
    path: Option<&Path>,
    provider: CodingProvider,
    usage: &mut UsagePeriods,
) {
    if path.is_some_and(|path| accounts::incomplete(path, provider)) {
        for total in [
            &mut usage.today,
            &mut usage.seven_days,
            &mut usage.thirty_days,
        ] {
            if let UsageTotal::Current { coverage, .. } | UsageTotal::Stale { coverage, .. } = total
            {
                *coverage = crate::sanitized::UsageCoverage::Partial;
            }
        }
    }
}

pub(crate) trait ProviderEnablementPolicy: Send + Sync {
    fn is_provider_enabled(&self, provider: CodingProvider) -> bool;
}

struct AllProvidersEnabled;

impl ProviderEnablementPolicy for AllProvidersEnabled {
    fn is_provider_enabled(&self, _provider: CodingProvider) -> bool {
        true
    }
}

pub(crate) fn all_providers_enabled_policy() -> Arc<dyn ProviderEnablementPolicy> {
    Arc::new(AllProvidersEnabled)
}

/// A correction is fixed, content-free proof tied to the local aggregate
/// revision that created it. Later aggregate revisions can retain the proof.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ProviderCorrection {
    ParserCorrection { source_revision: u64 },
}

/// One sanitized provider-day fact that is safe to copy into the sync ledger.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ProviderDailyUsage {
    pub(crate) provider: CodingProvider,
    pub(crate) day: Date,
    pub(crate) total: UsageTotal,
    pub(crate) correction: Option<ProviderCorrection>,
}

/// Load sparse daily facts from the provider-owned local indexes.
///
/// This function does not expose paths, sessions, messages, models, or raw
/// provider responses. The returned rows contain only the public daily
/// aggregate contract.
pub(crate) fn load_daily_usage_history(
    connection: &rusqlite::Connection,
    now: OffsetDateTime,
    anchor_day: Date,
    length: i64,
) -> Result<Vec<ProviderDailyUsage>, ()> {
    load_history(connection, now, anchor_day, length, None)
}

#[cfg(test)]
fn load_chart_history(
    connection: &rusqlite::Connection,
    now: OffsetDateTime,
    today: Date,
) -> Result<(Vec<ProviderDailyUsage>, ProviderHistoryDetail), ()> {
    let enabled = BTreeSet::from(PROVIDER_REGISTRY.map(|descriptor| descriptor.provider));
    load_enabled_chart_history(connection, now, today, &enabled)
}

pub(crate) fn load_enabled_chart_history(
    connection: &rusqlite::Connection,
    now: OffsetDateTime,
    today: Date,
    enabled: &BTreeSet<CodingProvider>,
) -> Result<(Vec<ProviderDailyUsage>, ProviderHistoryDetail), ()> {
    let mut detail = ProviderHistoryDetail::default();
    let daily = load_history(connection, now, today, 30, Some((enabled, &mut detail)))?;
    Ok((daily, detail))
}

fn load_history(
    connection: &rusqlite::Connection,
    now: OffsetDateTime,
    anchor_day: Date,
    length: i64,
    chart: Option<(&BTreeSet<CodingProvider>, &mut ProviderHistoryDetail)>,
) -> Result<Vec<ProviderDailyUsage>, ()> {
    // Sync still needs retained usage for every provider, including disabled ones.
    let (enabled, mut detail) = chart.unzip();
    let include = |provider| enabled.is_none_or(|set| set.contains(&provider));
    let mut daily = Vec::new();
    if include(CodingProvider::Codex) {
        match codex::usage_index_schema_version(connection)? {
            0 => {}
            CODEX_USAGE_SCHEMA_VERSION => {
                daily.extend(
                    codex::load_daily_usage_history(
                        connection,
                        now,
                        anchor_day,
                        length,
                        detail.as_deref_mut(),
                    )?
                    .into_iter()
                    .map(|(day, total)| ProviderDailyUsage {
                        provider: CodingProvider::Codex,
                        day,
                        correction: codex::parser_correction(&total),
                        total,
                    }),
                );
            }
            _ => return Err(()),
        }
    }
    if include(CodingProvider::Claude) {
        match claude::usage_index_schema_version(connection)? {
            0 => {}
            CLAUDE_USAGE_SCHEMA_VERSION => daily.extend(
                claude::load_daily_usage_history(connection, now, anchor_day, length, detail)?
                    .into_iter()
                    .map(|(day, total, correction)| ProviderDailyUsage {
                        provider: CodingProvider::Claude,
                        day,
                        total,
                        correction,
                    }),
            ),
            _ => return Err(()),
        }
    }
    daily.sort_by_key(|aggregate| (aggregate.day, aggregate.provider));
    Ok(daily)
}

/// Sanitized output from one deep provider adapter.
/// Provider-native models, token categories, paths, and parser data must stay
/// behind the adapter boundary.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ProviderObservation {
    pub(crate) quota: ProviderSnapshot,
    pub(crate) usage: UsagePeriods,
    pub(crate) top_model_usage: Option<TopModelUsage>,
    pub(crate) correction: Option<ProviderCorrection>,
}

pub(crate) fn normalized_model_display_name(canonical: &str) -> Option<String> {
    let mut parts = canonical.split('-').collect::<Vec<_>>();
    if parts.last().is_some_and(|part| {
        part.len() == 8 && part.bytes().all(|character| character.is_ascii_digit())
    }) {
        parts.pop();
    }
    let display = match parts.as_slice() {
        ["gpt", version, variants @ ..] => {
            let mut display = format!("GPT {version}");
            for variant in variants {
                display.push(' ');
                display.push_str(&title_ascii_word(variant)?);
            }
            display
        }
        ["claude", first, rest @ ..] if first.bytes().all(|value| value.is_ascii_digit()) => {
            let family_index = rest
                .iter()
                .position(|part| !part.bytes().all(|value| value.is_ascii_digit()))?;
            let mut version = vec![*first];
            version.extend_from_slice(&rest[..family_index]);
            let family = title_ascii_word(rest[family_index])?;
            format!("Claude {family} {}", version.join("."))
        }
        ["claude", family, version @ ..] if !version.is_empty() => {
            let family = title_ascii_word(family)?;
            if !version
                .iter()
                .all(|part| part.bytes().all(|value| value.is_ascii_digit()))
            {
                return None;
            }
            format!("Claude {family} {}", version.join("."))
        }
        _ => return None,
    };
    (display.len() <= 48).then_some(display)
}

fn title_ascii_word(value: &str) -> Option<String> {
    if value.is_empty()
        || !value
            .bytes()
            .all(|character| character.is_ascii_lowercase())
    {
        return None;
    }
    let mut characters = value.chars();
    let mut titled = characters.next()?.to_uppercase().to_string();
    titled.extend(characters);
    Some(titled)
}

pub(crate) fn select_top_model_usage<K: Ord, M: Clone + Eq + Into<String>>(
    entries: impl IntoIterator<Item = (K, Option<M>, u64)>,
) -> Option<TopModelUsage> {
    let mut totals = BTreeMap::new();
    for (grouping_key, model, tokens) in entries {
        let (stored_model, total) = totals
            .entry(grouping_key)
            .or_insert_with(|| (model.clone(), 0_u64));
        if *stored_model != model {
            return None;
        }
        *total = total.checked_add(tokens)?;
    }
    totals
        .into_iter()
        .filter(|(_, (_, tokens))| *tokens > 0)
        .map(|(_, (model, observed_tokens))| TopModelUsage {
            model: model.map(Into::into),
            observed_tokens,
        })
        .reduce(crate::sanitized::preferred_top_model)
}

/// A deep adapter for one coding provider.
///
/// An adapter can read private provider data. It can return only the sanitized
/// quota and usage contract.
pub(crate) trait ProviderObservationAdapter: Send + Sync {
    fn provider(&self) -> CodingProvider;

    fn install_refresh_trigger(&self, _trigger: RefreshTrigger) {}

    fn reset_after_cancellation(&self) {}

    fn refresh(
        &self,
        cached: &ProviderPresentation,
        attempt: &RefreshAttempt,
    ) -> Result<Option<ProviderObservation>, RefreshFailure>;
}

pub(crate) struct ProviderObservationCoordinator {
    adapters: Vec<Arc<dyn ProviderObservationAdapter>>,
    processes: BTreeMap<CodingProvider, process::ProviderProcessSupervisor>,
    cancellation_generations: BTreeMap<CodingProvider, Arc<AtomicU64>>,
    enablement: Arc<dyn ProviderEnablementPolicy>,
}

impl ProviderObservationCoordinator {
    #[cfg(test)]
    pub(crate) fn new(adapters: Vec<Arc<dyn ProviderObservationAdapter>>) -> Self {
        Self::with_shared_processes_and_enablement(
            adapters,
            process::ProviderProcessSupervisor::default(),
            all_providers_enabled_policy(),
        )
    }

    #[cfg(test)]
    fn with_processes(
        adapters: Vec<Arc<dyn ProviderObservationAdapter>>,
        processes: process::ProviderProcessSupervisor,
    ) -> Self {
        Self::with_shared_processes_and_enablement(
            adapters,
            processes,
            all_providers_enabled_policy(),
        )
    }

    #[cfg(test)]
    pub(crate) fn with_enablement(
        adapters: Vec<Arc<dyn ProviderObservationAdapter>>,
        enablement: Arc<dyn ProviderEnablementPolicy>,
    ) -> Self {
        Self::with_shared_processes_and_enablement(
            adapters,
            process::ProviderProcessSupervisor::default(),
            enablement,
        )
    }

    #[cfg(test)]
    fn with_shared_processes_and_enablement(
        adapters: Vec<Arc<dyn ProviderObservationAdapter>>,
        processes: process::ProviderProcessSupervisor,
        enablement: Arc<dyn ProviderEnablementPolicy>,
    ) -> Self {
        let processes = adapters
            .iter()
            .map(|adapter| (adapter.provider(), processes.clone()))
            .collect();
        Self::with_processes_and_enablement(adapters, processes, enablement)
    }

    fn with_processes_and_enablement(
        adapters: Vec<Arc<dyn ProviderObservationAdapter>>,
        processes: BTreeMap<CodingProvider, process::ProviderProcessSupervisor>,
        enablement: Arc<dyn ProviderEnablementPolicy>,
    ) -> Self {
        debug_assert_eq!(
            adapters
                .iter()
                .map(|adapter| adapter.provider())
                .collect::<BTreeSet<_>>()
                .len(),
            adapters.len(),
            "each provider can have only one observation adapter"
        );
        let cancellation_generations = adapters
            .iter()
            .map(|adapter| (adapter.provider(), Arc::new(AtomicU64::new(0))))
            .collect();
        Self {
            adapters,
            processes,
            cancellation_generations,
            enablement,
        }
    }

    fn normalize_registry(&self, state: &mut SanitizedDesktopStateV3) {
        state.providers = PROVIDER_REGISTRY
            .iter()
            .filter(|descriptor| self.enablement.is_provider_enabled(descriptor.provider))
            .map(|descriptor| {
                let mut presentation = state
                    .provider(descriptor.provider)
                    .cloned()
                    .unwrap_or_else(|| ProviderPresentation::unavailable(descriptor.provider));
                presentation.display_name = descriptor.display_name.to_owned();
                presentation.presence = detect_provider_presence(descriptor.provider);
                presentation
            })
            .collect();
    }

    fn refresh_observations(
        &self,
        mut cached: SanitizedDesktopStateV3,
        attempt: &RefreshAttempt,
        progress: Option<&dyn SnapshotRefreshProgress>,
    ) -> Result<SnapshotRefreshOutcome, RefreshFailure> {
        attempt.remaining()?;
        let cancellation_generations = self
            .cancellation_generations
            .iter()
            .map(|(provider, generation)| {
                (
                    *provider,
                    (Arc::clone(generation), generation.load(Ordering::Acquire)),
                )
            })
            .collect::<BTreeMap<_, _>>();
        let diagnostic_epoch = crate::diagnostics::capture_epoch();
        let previous = cached.clone();
        self.normalize_registry(&mut cached);
        let mut completed_providers = BTreeSet::new();
        let mut corrections = BTreeMap::new();
        let defer_progress = attempt.includes_local_usage_catch_up();
        let mut deferred_progress = Vec::new();
        let mut last_report_included_snapshot = false;

        thread::scope(|scope| -> Result<(), RefreshFailure> {
            let (result_sender, result_receiver) = mpsc::channel();
            let mut worker_count = 0;
            for adapter in &self.adapters {
                let provider = adapter.provider();
                if !self.enablement.is_provider_enabled(provider) {
                    debug_refresh_event(provider, "disabled");
                    continue;
                }
                let Some(presentation) = cached.provider(provider).cloned() else {
                    continue;
                };
                // A catch-up timer is shared by all providers. Other refresh
                // sources that join this attempt still need a full refresh.
                if attempt.is_local_usage_only() && !presentation.needs_local_usage_catch_up() {
                    continue;
                }
                let Some((generation, expected_generation)) =
                    cancellation_generations.get(&provider).cloned()
                else {
                    continue;
                };
                let provider_attempt =
                    attempt.with_provider_cancellation(generation, expected_generation);
                let worker_attempt = provider_attempt.clone();
                let result_sender = result_sender.clone();
                worker_count += 1;
                debug_refresh_event(provider, "started");
                scope.spawn(move || {
                    let result = catch_unwind(AssertUnwindSafe(|| {
                        adapter.refresh(&presentation, &worker_attempt)
                    }));
                    let _ = result_sender.send((provider, provider_attempt, result));
                });
            }
            drop(result_sender);

            for _ in 0..worker_count {
                let (provider, provider_attempt, result) = result_receiver
                    .recv()
                    .map_err(|_| RefreshFailure::SourceUnavailable)?;
                if attempt.is_cancelled() {
                    return Err(RefreshFailure::Cancelled);
                }
                if provider_attempt.is_cancelled() {
                    debug_refresh_event(provider, "cancelled");
                    continue;
                }
                let provider_completed = !matches!(&result, Ok(Err(RefreshFailure::Cancelled)));
                if provider_completed {
                    completed_providers.insert(provider);
                }

                let mut provider_changed = false;
                let mut provider_correction = None;
                match result {
                    Ok(Ok(Some(observation))) => {
                        if observation.quota.provider() != provider {
                            report_refresh_failure(
                                provider,
                                crate::diagnostics::AccessReason::InvalidResponse,
                                diagnostic_epoch,
                            );
                        } else if let Some(presentation) = cached.provider_mut(provider) {
                            provider_correction = observation.correction;
                            let previous_presentation = presentation.clone();
                            presentation.quota = observation.quota;
                            presentation.usage = observation.usage;
                            presentation.top_model_usage = observation.top_model_usage;
                            provider_changed = *presentation != previous_presentation;
                            if let Some(correction) = provider_correction {
                                corrections.insert(provider, correction);
                            }
                            debug_refresh_event(provider, "completed");
                        }
                    }
                    Ok(Ok(None)) => {
                        debug_refresh_event(provider, "unchanged");
                    }
                    Ok(Err(RefreshFailure::Cancelled)) => {
                        return Err(RefreshFailure::Cancelled);
                    }
                    Ok(Err(RefreshFailure::DeadlineExceeded)) => {
                        report_refresh_failure(
                            provider,
                            crate::diagnostics::AccessReason::DeadlineExceeded,
                            diagnostic_epoch,
                        );
                    }
                    Ok(Err(RefreshFailure::SourceUnavailable)) => {
                        debug_source_unavailable(provider);
                    }
                    Err(_) => {
                        report_refresh_failure(
                            provider,
                            crate::diagnostics::AccessReason::AdapterPanicked,
                            diagnostic_epoch,
                        );
                    }
                }

                if provider_changed {
                    cached.refresh_combined_usage();
                }
                if let Some(progress) = progress
                    && (provider_changed || provider_completed || provider_correction.is_some())
                {
                    last_report_included_snapshot = provider_changed;
                    let outcome = SnapshotRefreshOutcome {
                        snapshot: provider_changed.then(|| cached.clone()),
                        completed_providers: if provider_completed {
                            BTreeSet::from([provider])
                        } else {
                            BTreeSet::new()
                        },
                        corrections: provider_correction
                            .map(|correction| BTreeMap::from([(provider, correction)]))
                            .unwrap_or_default(),
                    };
                    if defer_progress {
                        deferred_progress.push(outcome);
                    } else {
                        progress.report(outcome)?;
                    }
                }
            }
            Ok(())
        })?;

        // Both local usage adapters write to the same SQLite database. Report
        // their results only after both workers release their transactions.
        if let Some(progress) = progress {
            for outcome in deferred_progress {
                progress.report(outcome)?;
            }
        }

        attempt.remaining()?;
        // A changed provider already sent the combined snapshot. Repeating it
        // would load the same chart history again. Keep the final refresh for
        // registry changes and for callers that do not receive progress.
        if !last_report_included_snapshot {
            cached.refresh_combined_usage();
        }
        Ok(SnapshotRefreshOutcome {
            snapshot: (!last_report_included_snapshot && cached != previous).then_some(cached),
            completed_providers,
            corrections,
        })
    }
}

pub(crate) fn production_observation_coordinator(
    clock: Arc<dyn Clock>,
    database_path: Option<std::path::PathBuf>,
    enablement: Arc<dyn ProviderEnablementPolicy>,
) -> ProviderObservationCoordinator {
    let codex_processes = process::ProviderProcessSupervisor::default();
    let claude_processes = process::ProviderProcessSupervisor::default();
    let codex: Arc<dyn ProviderObservationAdapter> =
        Arc::new(codex::CodexProviderObservationAdapter::production(
            Arc::clone(&clock),
            database_path.clone(),
            codex_processes.clone(),
        ));
    let claude: Arc<dyn ProviderObservationAdapter> =
        Arc::new(claude::ClaudeProviderObservationAdapter::production(
            clock,
            database_path,
            claude_processes.clone(),
        ));
    ProviderObservationCoordinator::with_processes_and_enablement(
        vec![codex, claude],
        BTreeMap::from([
            (CodingProvider::Codex, codex_processes),
            (CodingProvider::Claude, claude_processes),
        ]),
        enablement,
    )
}

pub(crate) fn debug_codex_usage_pass(
    database_path: &Path,
    codex_home: &Path,
    now: OffsetDateTime,
) -> Result<String, ()> {
    codex::debug_usage_pass(database_path, codex_home, now)
}

pub(crate) fn debug_claude_usage_pass(
    database_path: &Path,
    config_root: &Path,
    probe_directory: &Path,
    now: OffsetDateTime,
) -> Result<String, ()> {
    claude::debug_usage_report(database_path, config_root, probe_directory, now)
}

pub(crate) fn debug_live_claude_quota_pass(
    probe_directory: &Path,
    now: OffsetDateTime,
) -> Result<String, ()> {
    claude::debug_live_quota_report(probe_directory, now)
}

#[cfg(test)]
pub(crate) fn test_claude_observation_coordinator(
    clock: Arc<dyn Clock>,
) -> ProviderObservationCoordinator {
    let observation = claude::fixture_observation(clock.now());
    let processes = process::ProviderProcessSupervisor::default();
    let claude: Arc<dyn ProviderObservationAdapter> = Arc::new(
        claude::ClaudeProviderObservationAdapter::fixture(clock, observation, processes.clone()),
    );
    ProviderObservationCoordinator::with_processes(vec![claude], processes)
}

#[cfg(test)]
struct SignallingProviderObservationAdapter {
    inner: Arc<dyn ProviderObservationAdapter>,
    finished: std::sync::mpsc::Sender<()>,
}

#[cfg(test)]
impl ProviderObservationAdapter for SignallingProviderObservationAdapter {
    fn provider(&self) -> CodingProvider {
        self.inner.provider()
    }

    fn refresh(
        &self,
        cached: &ProviderPresentation,
        attempt: &RefreshAttempt,
    ) -> Result<Option<ProviderObservation>, RefreshFailure> {
        let result = self.inner.refresh(cached, attempt);
        let _ = self.finished.send(());
        result
    }
}

#[cfg(test)]
struct ReleasedProviderObservationAdapter {
    release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

#[cfg(test)]
impl ProviderObservationAdapter for ReleasedProviderObservationAdapter {
    fn provider(&self) -> CodingProvider {
        CodingProvider::Codex
    }

    fn refresh(
        &self,
        _cached: &ProviderPresentation,
        attempt: &RefreshAttempt,
    ) -> Result<Option<ProviderObservation>, RefreshFailure> {
        let release = self
            .release
            .lock()
            .map_err(|_| RefreshFailure::SourceUnavailable)?;
        loop {
            match release.recv_timeout(std::time::Duration::from_millis(10)) {
                Ok(()) => return Ok(None),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    attempt.remaining()?;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(RefreshFailure::SourceUnavailable);
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn test_staggered_observation_coordinator(
    clock: Arc<dyn Clock>,
) -> (
    Arc<dyn SnapshotRefreshAdapter>,
    std::sync::mpsc::Receiver<()>,
    std::sync::mpsc::Sender<()>,
) {
    let processes = process::ProviderProcessSupervisor::default();
    let observation = claude::fixture_observation(clock.now());
    let (claude_finished, claude_finished_receiver) = std::sync::mpsc::channel();
    let claude: Arc<dyn ProviderObservationAdapter> =
        Arc::new(SignallingProviderObservationAdapter {
            inner: Arc::new(claude::ClaudeProviderObservationAdapter::fixture(
                clock,
                observation,
                processes.clone(),
            )),
            finished: claude_finished,
        });
    let (codex_release, codex_release_receiver) = std::sync::mpsc::channel();
    let codex: Arc<dyn ProviderObservationAdapter> = Arc::new(ReleasedProviderObservationAdapter {
        release: std::sync::Mutex::new(codex_release_receiver),
    });
    (
        Arc::new(ProviderObservationCoordinator::with_processes(
            vec![codex, claude],
            processes,
        )),
        claude_finished_receiver,
        codex_release,
    )
}

impl SnapshotRefreshAdapter for ProviderObservationCoordinator {
    fn install_refresh_trigger(&self, trigger: RefreshTrigger) {
        for adapter in &self.adapters {
            adapter.install_refresh_trigger(Arc::clone(&trigger));
        }
    }

    fn refresh(
        &self,
        cached: SanitizedDesktopStateV3,
        attempt: &RefreshAttempt,
    ) -> Result<SnapshotRefreshOutcome, RefreshFailure> {
        self.refresh_observations(cached, attempt, None)
    }

    fn refresh_with_progress(
        &self,
        cached: SanitizedDesktopStateV3,
        attempt: &RefreshAttempt,
        progress: &dyn SnapshotRefreshProgress,
    ) -> Result<SnapshotRefreshOutcome, RefreshFailure> {
        let outcome = self.refresh_observations(cached, attempt, Some(progress))?;
        if let Some(snapshot) = outcome.snapshot {
            progress.report(SnapshotRefreshOutcome::from(Some(snapshot)))?;
        }
        Ok(SnapshotRefreshOutcome::default())
    }

    fn cancel_provider(&self, provider: CodingProvider) {
        if let Some(generation) = self.cancellation_generations.get(&provider) {
            generation.fetch_add(1, Ordering::AcqRel);
        }
        // Stop process I/O before provider cleanup. Codex cleanup can wait for
        // a session lock that an active refresh holds.
        if let Some(processes) = self.processes.get(&provider) {
            let summary = processes.cancel_active();
            debug_process_shutdown(summary.process_count, summary.deadline_count);
        }
        if let Some(adapter) = self
            .adapters
            .iter()
            .find(|adapter| adapter.provider() == provider)
        {
            adapter.reset_after_cancellation();
        }
    }

    fn shutdown(&self) {
        let summary = self.processes.values().fold(
            process::ShutdownSummary::default(),
            |mut summary, processes| {
                let provider = processes.shutdown_all();
                summary.process_count =
                    summary.process_count.saturating_add(provider.process_count);
                summary.deadline_count = summary
                    .deadline_count
                    .saturating_add(provider.deadline_count);
                summary
            },
        );
        debug_process_shutdown(summary.process_count, summary.deadline_count);
    }
}

#[cfg(debug_assertions)]
fn debug_process_shutdown(process_count: usize, deadline_count: usize) {
    eprintln!(
        "[TouchGrassBar][provider-observation] process_shutdown process_count={process_count} deadline_count={deadline_count}"
    );
}

#[cfg(not(debug_assertions))]
fn debug_process_shutdown(_process_count: usize, _deadline_count: usize) {}

fn debug_source_unavailable(provider: CodingProvider) {
    // Missing provider installations also return SourceUnavailable. The adapters
    // capture classified request failures; this broad outcome must stay quiet.
    #[cfg(debug_assertions)]
    eprintln!(
        "[TouchGrassBar][provider-observation] refresh_failed provider={provider:?} reason=source_unavailable"
    );
    #[cfg(not(debug_assertions))]
    let _ = provider;
}

fn report_refresh_failure(
    provider: CodingProvider,
    reason: crate::diagnostics::AccessReason,
    epoch: u64,
) {
    #[cfg(debug_assertions)]
    eprintln!(
        "[TouchGrassBar][provider-observation] refresh_failed provider={provider:?} reason={reason:?}"
    );
    use crate::diagnostics::{AccessOperation, Failure, ProviderAccessCode, ProviderAccessContext};
    crate::diagnostics::capture_at_epoch(
        Failure::ProviderAccess {
            provider,
            code: ProviderAccessCode::ProviderAccessFailed,
            context: ProviderAccessContext {
                stage: None,
                duration_band: None,
                operation: AccessOperation::RefreshProvider,
                reason,
                status_code: None,
                retry_count: 0,
            },
        },
        epoch,
    );
}

#[cfg(debug_assertions)]
fn debug_refresh_event(provider: CodingProvider, status: &str) {
    let provider = provider_descriptor(provider).display_name.to_lowercase();
    eprintln!("[TouchGrassBar][provider-observation] refresh_{status} provider={provider}");
}

#[cfg(not(debug_assertions))]
fn debug_refresh_event(_provider: CodingProvider, _status: &str) {}

#[cfg(test)]
struct DescendantHeldOutputAdapter {
    processes: process::ProviderProcessSupervisor,
    ready: std::sync::mpsc::SyncSender<(libc::pid_t, libc::pid_t)>,
}

#[cfg(test)]
impl ProviderObservationAdapter for DescendantHeldOutputAdapter {
    fn provider(&self) -> CodingProvider {
        CodingProvider::Codex
    }

    fn refresh(
        &self,
        _cached: &ProviderPresentation,
        _attempt: &RefreshAttempt,
    ) -> Result<Option<ProviderObservation>, RefreshFailure> {
        let mut command = process::ProviderCommand::new("/bin/sh");
        command.args([
            "-c",
            // Linux can reparent the orphan to a session subreaper and not to PID 1.
            "/bin/sh -c 'while [ $(ps -o ppid= -p $$) -eq \"$1\" ]; do sleep 0.01; done; printf \"orphaned\\n\"; sleep 30' orphan \"$$\" & printf '%s %s\\n' \"$$\" \"$!\"; exit 0",
        ]);
        let child = self
            .processes
            .spawn_piped(
                command,
                process::ProviderOutputMode::Lines {
                    max_line_bytes: 1024,
                    max_buffered_bytes: 4096,
                },
                None,
            )
            .map_err(|_| RefreshFailure::SourceUnavailable)?;
        let pids = child
            .receive_timeout(std::time::Duration::from_secs(2))
            .map_err(|_| RefreshFailure::SourceUnavailable)?;
        let pids = std::str::from_utf8(&pids)
            .ok()
            .and_then(|pids| {
                let mut pids = pids.split_whitespace();
                Some((pids.next()?.parse().ok()?, pids.next()?.parse().ok()?))
            })
            .ok_or(RefreshFailure::SourceUnavailable)?;
        let orphaned = child
            .receive_timeout(std::time::Duration::from_secs(2))
            .map_err(|_| RefreshFailure::SourceUnavailable)?;
        if orphaned.as_slice() != b"orphaned" || self.ready.send(pids).is_err() {
            return Err(RefreshFailure::SourceUnavailable);
        }
        match child.receive_timeout(std::time::Duration::from_secs(30)) {
            Err(process::ProviderProcessError::Cancelled) => Err(RefreshFailure::Cancelled),
            _ => Err(RefreshFailure::SourceUnavailable),
        }
    }
}

#[cfg(test)]
pub(crate) fn test_descendant_held_output_refresh_adapter() -> (
    Arc<dyn SnapshotRefreshAdapter>,
    std::sync::mpsc::Receiver<(libc::pid_t, libc::pid_t)>,
) {
    let processes = process::ProviderProcessSupervisor::default();
    let (ready, receiver) = std::sync::mpsc::sync_channel(1);
    let adapter: Arc<dyn ProviderObservationAdapter> = Arc::new(DescendantHeldOutputAdapter {
        processes: processes.clone(),
        ready,
    });
    (
        Arc::new(ProviderObservationCoordinator::with_processes(
            vec![adapter],
            processes,
        )),
        receiver,
    )
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::PathBuf,
        sync::{
            Barrier,
            atomic::{AtomicBool, AtomicUsize, Ordering},
            mpsc,
        },
        time::{Duration as StdDuration, Instant},
    };

    use rusqlite::{Connection, TransactionBehavior};
    use time::{OffsetDateTime, format_description::well_known::Rfc3339};

    use super::*;
    use crate::sanitized::{
        ApiEquivalentCostQuality, UsageCoverage, UsageEvidenceBasis, UsageScanStatus, UsageTotal,
        unavailable_state,
    };

    #[test]
    fn disabled_codex_index_is_skipped_only_for_the_chart() {
        let connection = Connection::open_in_memory().unwrap();
        connection
            .execute_batch(
                "CREATE TABLE touchgrassbar_schema_versions(module TEXT PRIMARY KEY, version INTEGER);",
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO touchgrassbar_schema_versions VALUES (?1, ?2)",
                (CODEX_USAGE_SCHEMA_MODULE, CODEX_USAGE_SCHEMA_VERSION + 1),
            )
            .unwrap();
        let now = OffsetDateTime::UNIX_EPOCH;
        let enabled = BTreeSet::from([CodingProvider::Claude]);
        assert!(crate::usage_history::load(&connection, now, &[], &enabled).is_ok());
        assert!(load_chart_history(&connection, now, now.date()).is_err());
        assert!(load_daily_usage_history(&connection, now, now.date(), 30).is_err());
    }

    #[derive(Clone)]
    struct FixedAdapter {
        provider: CodingProvider,
        result: Result<Option<ProviderObservation>, RefreshFailure>,
    }

    struct PanickingAdapter(CodingProvider);
    impl ProviderObservationAdapter for PanickingAdapter {
        fn provider(&self) -> CodingProvider {
            self.0
        }
        fn refresh(
            &self,
            _cached: &ProviderPresentation,
            _attempt: &RefreshAttempt,
        ) -> Result<Option<ProviderObservation>, RefreshFailure> {
            panic!("private-path-and-credentials-must-stay-local");
        }
    }

    #[test]
    fn every_provider_automatically_reports_refresh_timeouts_panics_and_invalid_results() {
        use crate::diagnostics::{AccessOperation, AccessReason, Failure};
        for descriptor in PROVIDER_REGISTRY {
            let provider = descriptor.provider;
            let other = if provider == CodingProvider::Codex {
                CodingProvider::Claude
            } else {
                CodingProvider::Codex
            };
            let cases: Vec<(Arc<dyn ProviderObservationAdapter>, AccessReason)> = vec![
                (
                    Arc::new(FixedAdapter {
                        provider,
                        result: Err(RefreshFailure::DeadlineExceeded),
                    }),
                    AccessReason::DeadlineExceeded,
                ),
                (
                    Arc::new(PanickingAdapter(provider)),
                    AccessReason::AdapterPanicked,
                ),
                (
                    Arc::new(FixedAdapter {
                        provider,
                        result: Ok(Some(ProviderObservation {
                            quota: ProviderSnapshot::Unavailable {
                                provider: other,
                                quota_lanes: [],
                            },
                            usage: usage_with_tokens(42),
                            top_model_usage: None,
                            correction: None,
                        })),
                    }),
                    AccessReason::InvalidResponse,
                ),
            ];
            for (adapter, expected) in cases {
                let coordinator = ProviderObservationCoordinator::new(vec![adapter]);
                let failures = crate::diagnostics::collect_failures_for_test(|| {
                    coordinator
                        .refresh(unavailable_state(1), &RefreshAttempt::test())
                        .unwrap();
                });
                assert_eq!(failures.len(), 1);
                let Failure::ProviderAccess {
                    provider: reported_provider,
                    context,
                    ..
                } = &failures[0]
                else {
                    panic!("expected provider failure");
                };
                assert_eq!(*reported_provider, provider);
                assert_eq!(context.operation, AccessOperation::RefreshProvider);
                assert_eq!(context.reason, expected);
                assert!(
                    !serde_json::to_string(&failures)
                        .unwrap()
                        .contains("private-path")
                );
            }
        }
    }

    #[test]
    fn no_change_missing_source_and_cancelled_refreshes_emit_no_failure() {
        for descriptor in PROVIDER_REGISTRY {
            for result in [
                Ok(None),
                Err(RefreshFailure::Cancelled),
                Err(RefreshFailure::SourceUnavailable),
            ] {
                let coordinator =
                    ProviderObservationCoordinator::new(vec![Arc::new(FixedAdapter {
                        provider: descriptor.provider,
                        result,
                    })]);
                let failures = crate::diagnostics::collect_failures_for_test(|| {
                    let _ = coordinator.refresh(unavailable_state(1), &RefreshAttempt::test());
                });
                assert!(failures.is_empty());
            }
        }
    }

    struct MutableEnablement {
        claude_enabled: AtomicBool,
    }

    impl ProviderEnablementPolicy for MutableEnablement {
        fn is_provider_enabled(&self, provider: CodingProvider) -> bool {
            provider == CodingProvider::Codex || self.claude_enabled.load(Ordering::Acquire)
        }
    }

    struct CountingAdapter {
        inner: FixedAdapter,
        runs: AtomicUsize,
    }

    impl ProviderObservationAdapter for CountingAdapter {
        fn provider(&self) -> CodingProvider {
            self.inner.provider()
        }

        fn refresh(
            &self,
            cached: &ProviderPresentation,
            attempt: &RefreshAttempt,
        ) -> Result<Option<ProviderObservation>, RefreshFailure> {
            self.runs.fetch_add(1, Ordering::AcqRel);
            self.inner.refresh(cached, attempt)
        }
    }

    impl ProviderObservationAdapter for FixedAdapter {
        fn provider(&self) -> CodingProvider {
            self.provider
        }

        fn refresh(
            &self,
            _cached: &ProviderPresentation,
            _attempt: &RefreshAttempt,
        ) -> Result<Option<ProviderObservation>, RefreshFailure> {
            self.result.clone()
        }
    }

    struct CancellationAwareAdapter {
        provider: CodingProvider,
        started: Option<mpsc::SyncSender<()>>,
        saw_cancellation: AtomicBool,
        runs: AtomicUsize,
    }

    impl ProviderObservationAdapter for CancellationAwareAdapter {
        fn provider(&self) -> CodingProvider {
            self.provider
        }

        fn refresh(
            &self,
            _cached: &ProviderPresentation,
            attempt: &RefreshAttempt,
        ) -> Result<Option<ProviderObservation>, RefreshFailure> {
            let run = self.runs.fetch_add(1, Ordering::AcqRel);
            if self.provider == CodingProvider::Claude && run == 0 {
                self.started
                    .as_ref()
                    .expect("Claude start signal")
                    .send(())
                    .expect("Claude start receiver");
                let deadline = Instant::now() + StdDuration::from_millis(250);
                while Instant::now() < deadline {
                    if attempt.remaining() == Err(RefreshFailure::Cancelled) {
                        self.saw_cancellation.store(true, Ordering::Release);
                        break;
                    }
                    thread::yield_now();
                }
            }
            let tokens = match (self.provider, run) {
                (CodingProvider::Codex, _) => 42,
                (CodingProvider::Claude, 0) => 999,
                (CodingProvider::Claude, _) => 58,
            };
            Ok(Some(ProviderObservation {
                quota: ProviderSnapshot::Unavailable {
                    provider: self.provider,
                    quota_lanes: [],
                },
                usage: usage_with_tokens(tokens),
                top_model_usage: None,
                correction: None,
            }))
        }
    }

    fn usage_with_tokens(tokens: u64) -> UsagePeriods {
        let observed_at = OffsetDateTime::now_utc().format(&Rfc3339).unwrap();
        UsagePeriods {
            scan_status: UsageScanStatus::Complete,
            today_scan_status: UsageScanStatus::Complete,
            seven_day_scan_status: UsageScanStatus::Complete,
            thirty_day_scan_status: UsageScanStatus::Complete,
            today: UsageTotal::Current {
                evidence_basis: UsageEvidenceBasis::ProviderReported,
                coverage: UsageCoverage::Complete,
                observed_at,
                observed_tokens: tokens,
                api_equivalent_cost_usd: None,
                trend_percent: None,
                trend_previous_tokens: None,
                api_equivalent_cost_basis: None,
                api_equivalent_cost_quality: None,
                api_equivalent_cost_coverage_percent: None,
            },
            seven_days: UsageTotal::Unavailable,
            thirty_days: UsageTotal::Unavailable,
        }
    }

    #[test]
    fn model_labels_and_rankings_are_sanitized_and_deterministic() {
        assert_eq!(
            normalized_model_display_name("gpt-5.6-sol").as_deref(),
            Some("GPT 5.6 Sol")
        );
        assert_eq!(
            normalized_model_display_name("claude-sonnet-4-5-20250929").as_deref(),
            Some("Claude Sonnet 4.5")
        );
        assert_eq!(
            normalized_model_display_name("claude-3-5-haiku-20241022").as_deref(),
            Some("Claude Haiku 3.5")
        );
        assert_eq!(normalized_model_display_name("PRIVATE MODEL"), None);

        let top = select_top_model_usage([
            ("GPT 5.6 Sol".to_owned(), Some("GPT 5.6 Sol".to_owned()), 40),
            ("GPT 5.6 Sol".to_owned(), Some("GPT 5.6 Sol".to_owned()), 20),
            (
                "Claude Sonnet 4.5".to_owned(),
                Some("Claude Sonnet 4.5".to_owned()),
                50,
            ),
        ])
        .unwrap();
        assert_eq!(top.model.as_deref(), Some("GPT 5.6 Sol"));
        assert_eq!(top.observed_tokens, 60);

        let unknown_tie = select_top_model_usage([
            ("GPT 5.6 Sol".to_owned(), Some("GPT 5.6 Sol".to_owned()), 60),
            ("private-model".to_owned(), None, 60),
        ])
        .unwrap();
        assert_eq!(unknown_tie.model, None);

        let distinct_unknowns = select_top_model_usage([
            ("GPT 5.6 Sol".to_owned(), Some("GPT 5.6 Sol".to_owned()), 60),
            ("private-model-a".to_owned(), None, 40),
            ("private-model-b".to_owned(), None, 40),
        ])
        .unwrap();
        assert_eq!(distinct_unknowns.model.as_deref(), Some("GPT 5.6 Sol"));
    }

    #[test]
    fn cancelling_one_provider_attempt_preserves_the_peer_and_allows_a_fresh_attempt() {
        let (started, receiver) = mpsc::sync_channel(1);
        let codex = Arc::new(CancellationAwareAdapter {
            provider: CodingProvider::Codex,
            started: None,
            saw_cancellation: AtomicBool::new(false),
            runs: AtomicUsize::new(0),
        });
        let claude = Arc::new(CancellationAwareAdapter {
            provider: CodingProvider::Claude,
            started: Some(started),
            saw_cancellation: AtomicBool::new(false),
            runs: AtomicUsize::new(0),
        });
        let coordinator = Arc::new(ProviderObservationCoordinator::new(vec![
            codex.clone(),
            claude.clone(),
        ]));
        let worker_coordinator = Arc::clone(&coordinator);
        let worker = thread::spawn(move || {
            worker_coordinator.refresh(unavailable_state(1), &RefreshAttempt::test())
        });
        receiver
            .recv_timeout(StdDuration::from_secs(1))
            .expect("Claude refresh must start");

        coordinator.cancel_provider(CodingProvider::Claude);
        let first_outcome = worker
            .join()
            .expect("provider refresh thread")
            .expect("peer refresh must continue");
        assert_eq!(
            first_outcome.completed_providers,
            BTreeSet::from([CodingProvider::Codex])
        );
        let first = first_outcome
            .snapshot
            .expect("Codex must change the snapshot");

        assert!(claude.saw_cancellation.load(Ordering::Acquire));
        assert!(matches!(
            first
                .provider(CodingProvider::Claude)
                .expect("Claude presentation")
                .usage
                .today,
            UsageTotal::Unavailable
        ));
        assert!(matches!(
            first.combined_usage.today,
            UsageTotal::Current {
                observed_tokens: 42,
                ..
            }
        ));

        let second_outcome = coordinator
            .refresh(first, &RefreshAttempt::test())
            .expect("fresh provider attempt");
        assert_eq!(
            second_outcome.completed_providers,
            BTreeSet::from([CodingProvider::Codex, CodingProvider::Claude])
        );
        let second = second_outcome
            .snapshot
            .expect("Claude must add fresh evidence");
        assert!(matches!(
            second
                .provider(CodingProvider::Claude)
                .expect("Claude presentation")
                .usage
                .today,
            UsageTotal::Current {
                observed_tokens: 58,
                ..
            }
        ));
        assert!(matches!(
            second.combined_usage.today,
            UsageTotal::Current {
                observed_tokens: 100,
                ..
            }
        ));
        assert_eq!(codex.runs.load(Ordering::Acquire), 2);
        assert_eq!(claude.runs.load(Ordering::Acquire), 2);
    }

    #[test]
    fn one_provider_failure_does_not_discard_another_provider_result() {
        let codex = Arc::new(FixedAdapter {
            provider: CodingProvider::Codex,
            result: Ok(Some(ProviderObservation {
                quota: ProviderSnapshot::Unavailable {
                    provider: CodingProvider::Codex,
                    quota_lanes: [],
                },
                usage: usage_with_tokens(42),
                top_model_usage: None,
                correction: None,
            })),
        });
        let claude = Arc::new(FixedAdapter {
            provider: CodingProvider::Claude,
            result: Err(RefreshFailure::SourceUnavailable),
        });
        let coordinator = ProviderObservationCoordinator::new(vec![codex, claude]);

        let outcome = coordinator
            .refresh(unavailable_state(1), &RefreshAttempt::test())
            .unwrap();
        assert_eq!(
            outcome.completed_providers,
            BTreeSet::from([CodingProvider::Codex, CodingProvider::Claude])
        );
        let refreshed = outcome
            .snapshot
            .expect("Codex result must change the snapshot");

        assert!(matches!(
            &refreshed
                .provider(CodingProvider::Codex)
                .unwrap()
                .usage
                .today,
            UsageTotal::Current {
                observed_tokens: 42,
                ..
            }
        ));
        assert!(matches!(
            &refreshed
                .provider(CodingProvider::Claude)
                .unwrap()
                .usage
                .today,
            UsageTotal::Unavailable
        ));
        assert!(matches!(
            &refreshed.combined_usage.today,
            UsageTotal::Current {
                observed_tokens: 42,
                ..
            }
        ));
    }

    #[test]
    fn local_usage_catch_up_only_runs_indexing_providers_unless_another_request_joins() {
        let adapter = |provider| {
            Arc::new(CountingAdapter {
                inner: FixedAdapter {
                    provider,
                    result: Ok(None),
                },
                runs: AtomicUsize::new(0),
            })
        };
        for (indexing, complete) in [
            (CodingProvider::Codex, CodingProvider::Claude),
            (CodingProvider::Claude, CodingProvider::Codex),
        ] {
            let pending = adapter(indexing);
            let settled = adapter(complete);
            let coordinator =
                ProviderObservationCoordinator::new(vec![pending.clone(), settled.clone()]);
            let mut cached = unavailable_state(1);
            cached.provider_mut(indexing).unwrap().usage.scan_status = UsageScanStatus::Indexing;
            cached.provider_mut(complete).unwrap().usage = usage_with_tokens(42);
            cached.refresh_combined_usage();

            let outcome = coordinator
                .refresh(cached.clone(), &RefreshAttempt::test_local_usage_catch_up())
                .unwrap();
            assert_eq!(pending.runs.load(Ordering::Acquire), 1);
            assert_eq!(settled.runs.load(Ordering::Acquire), 0);
            assert_eq!(outcome.completed_providers, BTreeSet::from([indexing]));
            assert!(outcome.snapshot.is_none());

            for attempt in [
                RefreshAttempt::test(),
                RefreshAttempt::test_provider_notification_with_local_usage(),
            ] {
                let outcome = coordinator.refresh(cached.clone(), &attempt).unwrap();
                assert_eq!(
                    outcome.completed_providers,
                    BTreeSet::from([indexing, complete])
                );
            }
            assert_eq!(pending.runs.load(Ordering::Acquire), 3);
            assert_eq!(settled.runs.load(Ordering::Acquire), 2);
        }
    }

    #[test]
    fn unchanged_refresh_reports_the_provider_that_completed() {
        let claude = Arc::new(FixedAdapter {
            provider: CodingProvider::Claude,
            result: Ok(None),
        });
        let coordinator = ProviderObservationCoordinator::new(vec![claude]);

        let outcome = coordinator
            .refresh(unavailable_state(1), &RefreshAttempt::test())
            .unwrap();

        assert!(outcome.snapshot.is_none());
        assert_eq!(
            outcome.completed_providers,
            BTreeSet::from([CodingProvider::Claude])
        );
    }

    struct LocalUsageDatabaseLockAdapter {
        provider: CodingProvider,
        database: PathBuf,
        lock_ready: Arc<Barrier>,
        hold_lock: bool,
    }

    impl ProviderObservationAdapter for LocalUsageDatabaseLockAdapter {
        fn provider(&self) -> CodingProvider {
            self.provider
        }

        fn refresh(
            &self,
            _cached: &ProviderPresentation,
            attempt: &RefreshAttempt,
        ) -> Result<Option<ProviderObservation>, RefreshFailure> {
            let mut connection =
                Connection::open(&self.database).map_err(|_| RefreshFailure::SourceUnavailable)?;
            connection
                .busy_timeout(StdDuration::ZERO)
                .map_err(|_| RefreshFailure::SourceUnavailable)?;
            let transaction = self
                .hold_lock
                .then(|| connection.transaction_with_behavior(TransactionBehavior::Immediate))
                .transpose()
                .map_err(|_| RefreshFailure::SourceUnavailable)?;
            self.lock_ready.wait();
            if self.hold_lock {
                thread::sleep(StdDuration::from_millis(100));
            }
            attempt.remaining()?;
            drop(transaction);
            Ok(Some(ProviderObservation {
                quota: ProviderSnapshot::Unavailable {
                    provider: self.provider,
                    quota_lanes: [],
                },
                usage: usage_with_tokens(match self.provider {
                    CodingProvider::Codex => 42,
                    CodingProvider::Claude => 58,
                }),
                top_model_usage: None,
                correction: None,
            }))
        }
    }

    struct SqliteSnapshotProgress {
        database: PathBuf,
    }

    impl SnapshotRefreshProgress for SqliteSnapshotProgress {
        fn report(&self, _outcome: SnapshotRefreshOutcome) -> Result<(), RefreshFailure> {
            let connection =
                Connection::open(&self.database).map_err(|_| RefreshFailure::SourceUnavailable)?;
            connection
                .busy_timeout(StdDuration::ZERO)
                .map_err(|_| RefreshFailure::SourceUnavailable)?;
            connection
                .execute("INSERT INTO refresh_progress DEFAULT VALUES", [])
                .map_err(|_| RefreshFailure::SourceUnavailable)?;
            Ok(())
        }
    }

    struct LocalUsageProgressDatabase(PathBuf);

    impl LocalUsageProgressDatabase {
        fn new() -> Self {
            static NEXT_DATABASE: AtomicUsize = AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "touchgrassbar-local-usage-progress-{}-{}.sqlite3",
                std::process::id(),
                NEXT_DATABASE.fetch_add(1, Ordering::Relaxed)
            ));
            Connection::open(&path)
                .unwrap()
                .execute_batch(
                    "CREATE TABLE refresh_progress (
                       sequence INTEGER PRIMARY KEY AUTOINCREMENT
                     );",
                )
                .unwrap();
            Self(path)
        }
    }

    impl Drop for LocalUsageProgressDatabase {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    #[test]
    fn coalesced_local_usage_progress_waits_for_provider_database_writers() {
        let database = LocalUsageProgressDatabase::new();
        let lock_ready = Arc::new(Barrier::new(2));
        let coordinator = ProviderObservationCoordinator::new(vec![
            Arc::new(LocalUsageDatabaseLockAdapter {
                provider: CodingProvider::Codex,
                database: database.0.clone(),
                lock_ready: Arc::clone(&lock_ready),
                hold_lock: false,
            }),
            Arc::new(LocalUsageDatabaseLockAdapter {
                provider: CodingProvider::Claude,
                database: database.0.clone(),
                lock_ready,
                hold_lock: true,
            }),
        ]);
        let progress = SqliteSnapshotProgress {
            database: database.0.clone(),
        };

        coordinator
            .refresh_with_progress(
                unavailable_state(1),
                &RefreshAttempt::test_provider_notification_with_local_usage(),
                &progress,
            )
            .expect("local usage progress must persist after provider database writes finish");

        assert_eq!(
            Connection::open(&database.0)
                .unwrap()
                .query_row("SELECT COUNT(*) FROM refresh_progress", [], |row| {
                    row.get::<_, u64>(0)
                })
                .unwrap(),
            2,
            "each provider must report its result once"
        );
    }

    #[test]
    fn correction_is_exposed_when_the_snapshot_does_not_change() {
        let cached = unavailable_state(1);
        let claude = cached
            .provider(CodingProvider::Claude)
            .expect("Claude presentation")
            .clone();
        let adapter = Arc::new(FixedAdapter {
            provider: CodingProvider::Claude,
            result: Ok(Some(ProviderObservation {
                quota: claude.quota,
                usage: claude.usage,
                top_model_usage: claude.top_model_usage,
                correction: Some(ProviderCorrection::ParserCorrection { source_revision: 2 }),
            })),
        });
        let coordinator = ProviderObservationCoordinator::new(vec![adapter]);

        let outcome = coordinator
            .refresh(cached, &RefreshAttempt::test())
            .expect("correction refresh");

        assert_eq!(outcome.snapshot, None);
        assert_eq!(
            outcome.corrections,
            BTreeMap::from([(
                CodingProvider::Claude,
                ProviderCorrection::ParserCorrection { source_revision: 2 }
            )])
        );
    }

    #[test]
    fn unchanged_refresh_preserves_real_indexing_with_cached_observed_usage() {
        let mut state = unavailable_state(1);
        let claude = state.provider_mut(CodingProvider::Claude).unwrap();
        claude.usage = usage_with_tokens(58);
        claude.usage.scan_status = UsageScanStatus::Indexing;
        state.refresh_combined_usage();
        let claude = Arc::new(FixedAdapter {
            provider: CodingProvider::Claude,
            result: Ok(None),
        });
        let coordinator = ProviderObservationCoordinator::new(vec![claude]);

        let refreshed = coordinator.refresh(state, &RefreshAttempt::test()).unwrap();

        assert!(refreshed.snapshot.is_none());
    }

    #[test]
    fn unchanged_refresh_preserves_real_indexing_for_older_pending_history() {
        let mut state = unavailable_state(1);
        let claude = state.provider_mut(CodingProvider::Claude).unwrap();
        claude.usage.scan_status = UsageScanStatus::Indexing;
        claude.usage.today_scan_status = UsageScanStatus::Complete;
        claude.usage.seven_day_scan_status = UsageScanStatus::Complete;
        claude.usage.thirty_day_scan_status = UsageScanStatus::Complete;
        state.refresh_combined_usage();
        let claude = Arc::new(FixedAdapter {
            provider: CodingProvider::Claude,
            result: Ok(None),
        });
        let coordinator = ProviderObservationCoordinator::new(vec![claude]);

        let refreshed = coordinator.refresh(state, &RefreshAttempt::test()).unwrap();

        assert!(refreshed.snapshot.is_none());
    }

    struct BlockingProcessAdapter {
        processes: process::ProviderProcessSupervisor,
        started: Barrier,
    }

    impl ProviderObservationAdapter for BlockingProcessAdapter {
        fn provider(&self) -> CodingProvider {
            CodingProvider::Codex
        }

        fn refresh(
            &self,
            _cached: &ProviderPresentation,
            _attempt: &RefreshAttempt,
        ) -> Result<Option<ProviderObservation>, RefreshFailure> {
            let mut command = process::ProviderCommand::new("/bin/sh");
            command.args(["-c", "sleep 30"]);
            let child = self
                .processes
                .spawn_piped(
                    command,
                    process::ProviderOutputMode::Lines {
                        max_line_bytes: 1024,
                        max_buffered_bytes: 4096,
                    },
                    None,
                )
                .map_err(|_| RefreshFailure::SourceUnavailable)?;
            self.started.wait();
            match child.receive_timeout(StdDuration::from_secs(30)) {
                Err(process::ProviderProcessError::Cancelled) => Err(RefreshFailure::Cancelled),
                _ => Err(RefreshFailure::SourceUnavailable),
            }
        }
    }

    #[test]
    fn coordinator_shutdown_unblocks_a_provider_process_read() {
        let processes = process::ProviderProcessSupervisor::default();
        let adapter = Arc::new(BlockingProcessAdapter {
            processes: processes.clone(),
            started: Barrier::new(2),
        });
        let coordinator = Arc::new(ProviderObservationCoordinator::with_processes(
            vec![adapter.clone()],
            processes,
        ));
        let worker_coordinator = Arc::clone(&coordinator);
        let (complete, completed) = mpsc::channel();
        let worker = thread::spawn(move || {
            let result = worker_coordinator.refresh(unavailable_state(1), &RefreshAttempt::test());
            let _ = complete.send(result);
        });
        adapter.started.wait();

        coordinator.shutdown();
        let result = completed
            .recv_timeout(StdDuration::from_secs(2))
            .expect("provider refresh must stop within the shutdown budget");
        worker.join().unwrap();

        assert_eq!(result, Err(RefreshFailure::Cancelled));
    }

    #[test]
    fn combined_usage_adds_codex_and_claude_tokens_and_cost() {
        let mut codex_usage = usage_with_tokens(42);
        let UsageTotal::Current {
            api_equivalent_cost_usd,
            api_equivalent_cost_basis,
            api_equivalent_cost_quality,
            ..
        } = &mut codex_usage.today
        else {
            panic!("the fixture must have current usage");
        };
        *api_equivalent_cost_usd = Some(4.2);
        *api_equivalent_cost_basis = Some("openai-fixture".to_owned());
        *api_equivalent_cost_quality = Some(ApiEquivalentCostQuality::Reconciled);
        let mut claude_usage = usage_with_tokens(58);
        let UsageTotal::Current {
            evidence_basis,
            api_equivalent_cost_usd,
            api_equivalent_cost_basis,
            api_equivalent_cost_quality,
            ..
        } = &mut claude_usage.today
        else {
            panic!("the fixture must have current usage");
        };
        *evidence_basis = UsageEvidenceBasis::LocallyDerived;
        *api_equivalent_cost_usd = Some(5.8);
        *api_equivalent_cost_basis = Some("anthropic-fixture".to_owned());
        *api_equivalent_cost_quality = Some(ApiEquivalentCostQuality::LocalOnly);
        let adapter = |provider, usage| {
            Arc::new(FixedAdapter {
                provider,
                result: Ok(Some(ProviderObservation {
                    quota: ProviderSnapshot::Unavailable {
                        provider,
                        quota_lanes: [],
                    },
                    usage,
                    top_model_usage: None,
                    correction: None,
                })),
            })
        };
        let coordinator = ProviderObservationCoordinator::new(vec![
            adapter(CodingProvider::Codex, codex_usage),
            adapter(CodingProvider::Claude, claude_usage),
        ]);

        let refreshed = coordinator
            .refresh(unavailable_state(1), &RefreshAttempt::test())
            .unwrap()
            .snapshot
            .expect("both provider results must change the snapshot");

        assert!(matches!(
            &refreshed
                .provider(CodingProvider::Claude)
                .unwrap()
                .usage
                .today,
            UsageTotal::Current {
                observed_tokens: 58,
                ..
            }
        ));
        assert!(matches!(
            &refreshed.combined_usage.today,
            UsageTotal::Current {
                evidence_basis: UsageEvidenceBasis::Mixed,
                observed_tokens: 100,
                ..
            }
        ));
        let UsageTotal::Current {
            api_equivalent_cost_usd,
            api_equivalent_cost_basis,
            api_equivalent_cost_quality,
            ..
        } = &refreshed.combined_usage.today
        else {
            panic!("combined usage must be available");
        };
        assert!((api_equivalent_cost_usd.unwrap() - 10.0).abs() < f64::EPSILON);
        assert_eq!(
            *api_equivalent_cost_quality,
            Some(ApiEquivalentCostQuality::LocalOnly)
        );
        assert_eq!(
            api_equivalent_cost_basis.as_deref(),
            Some("anthropic-fixture + openai-fixture")
        );
    }

    #[test]
    fn disabled_provider_is_not_refreshed_and_enabling_restores_its_adapter() {
        let policy = Arc::new(MutableEnablement {
            claude_enabled: AtomicBool::new(false),
        });
        let adapter = |provider, tokens| {
            Arc::new(CountingAdapter {
                inner: FixedAdapter {
                    provider,
                    result: Ok(Some(ProviderObservation {
                        quota: ProviderSnapshot::Unavailable {
                            provider,
                            quota_lanes: [],
                        },
                        usage: usage_with_tokens(tokens),
                        top_model_usage: Some(TopModelUsage {
                            model: Some(match provider {
                                CodingProvider::Codex => "GPT 5.6 Sol".to_owned(),
                                CodingProvider::Claude => "Claude Sonnet 4.5".to_owned(),
                            }),
                            observed_tokens: tokens,
                        }),
                        correction: None,
                    })),
                },
                runs: AtomicUsize::new(0),
            })
        };
        let codex = adapter(CodingProvider::Codex, 42);
        let claude = adapter(CodingProvider::Claude, 58);
        let coordinator = ProviderObservationCoordinator::with_enablement(
            vec![codex.clone(), claude.clone()],
            policy.clone(),
        );

        let codex_only = coordinator
            .refresh(unavailable_state(1), &RefreshAttempt::test())
            .unwrap()
            .snapshot
            .unwrap();
        assert_eq!(codex.runs.load(Ordering::Acquire), 1);
        assert_eq!(claude.runs.load(Ordering::Acquire), 0);
        assert!(matches!(
            codex_only.combined_usage.today,
            UsageTotal::Current {
                observed_tokens: 42,
                ..
            }
        ));
        assert_eq!(
            codex_only
                .top_model_usage
                .as_ref()
                .and_then(|top| top.model.as_deref()),
            Some("GPT 5.6 Sol")
        );

        policy.claude_enabled.store(true, Ordering::Release);
        let both = coordinator
            .refresh(codex_only, &RefreshAttempt::test())
            .unwrap()
            .snapshot
            .unwrap();
        assert_eq!(claude.runs.load(Ordering::Acquire), 1);
        assert!(matches!(
            both.combined_usage.today,
            UsageTotal::Current {
                observed_tokens: 100,
                ..
            }
        ));
        assert_eq!(
            both.top_model_usage
                .as_ref()
                .and_then(|top| top.model.as_deref()),
            Some("Claude Sonnet 4.5")
        );
    }

    #[test]
    fn unknown_provider_metadata_storage_is_bounded() {
        let fields = (0..=MAX_UNKNOWN_FIELDS)
            .map(|index| format!(r#""unknown_{index}":{index}"#))
            .collect::<Vec<_>>()
            .join(",");
        let unknown: BoundedUnknownFields = serde_json::from_str(&format!("{{{fields}}}")).unwrap();

        assert_eq!(unknown.len(), MAX_UNKNOWN_FIELDS);
        assert!(unknown.overflowed);
        assert!(!unknown.is_empty());

        let long_key = "x".repeat(MAX_UNKNOWN_KEY_BYTES + 1);
        let unknown: BoundedUnknownFields =
            serde_json::from_str(&format!(r#"{{"{long_key}":1}}"#)).unwrap();

        assert_eq!(unknown.len(), 0);
        assert!(unknown.overflowed);
        assert!(!unknown.is_empty());

        let known: BoundedUnknownFields = serde_json::from_str("{}").unwrap();
        assert!(known.is_empty());
    }
}
