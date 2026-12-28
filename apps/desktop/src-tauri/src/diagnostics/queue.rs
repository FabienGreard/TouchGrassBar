use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use super::{AppContext, CollectionLoss, DiagnosticError, Failure, ParserReason, Report};

pub(super) const MAX_REPORT_BYTES: usize = 32 * 1024;
// Leave half of the 2 MiB disk budget for the atomic replacement file.
pub(super) const MAX_QUEUE_BYTES: usize = 1024 * 1024;
pub(super) const MAX_AGE_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const GROUP_INTERVAL_MS: u64 = 5 * 60_000;
const UNCHANGED_BLOCKER_INTERVAL_MS: u64 = 30 * 60_000;
const MAX_ENTRIES: usize = 32;
const MAX_ATTEMPTS_PER_HOUR: usize = 30;
const CAPTURE_CHECKPOINT_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Binding {
    pub reporter_id: String,
    pub generation: u64,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    report: Report,
    frozen: bool,
    attempts: u32,
    next_attempt_at: u64,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StoredQueue {
    version: u8,
    #[serde(default)]
    authority_suspended: bool,
    binding: Option<Binding>,
    entries: Vec<Entry>,
    groups: BTreeMap<String, u64>,
    #[serde(default)]
    blocker_states: BTreeMap<String, BlockerState>,
    #[serde(default)]
    pending_loss: CollectionLoss,
    attempt_times: Vec<u64>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BlockerState {
    fingerprint: String,
    next_unchanged_at: u64,
}

pub(super) struct Queue {
    path: Option<PathBuf>,
    app: AppContext,
    state: StoredQueue,
    capture_checkpoint_at: Option<Instant>,
}

impl Queue {
    pub fn open(directory: Option<&Path>, app: AppContext, now: u64) -> Self {
        let path = directory.and_then(|directory| {
            private_directory(directory).ok()?;
            Some(directory.join("pending-v1.json"))
        });
        let mut state = path
            .as_ref()
            .and_then(|path| read_state(path).ok())
            .unwrap_or_default();
        state.version = 1;
        state.entries.retain(|entry| {
            entry.report.valid(now)
                && serde_json::to_vec(&entry.report)
                    .is_ok_and(|bytes| bytes.len() <= MAX_REPORT_BYTES)
        });
        let mut queue = Self {
            path,
            app,
            state,
            capture_checkpoint_at: None,
        };
        queue.prune(now);
        // Remove expired or invalid stored data even if the app has no new failure.
        let _ = queue.persist();
        queue
    }

    pub fn bind(&mut self, binding: Option<Binding>) -> Result<(), DiagnosticError> {
        if self.state.binding != binding {
            // Unregistered reports and reports from a former authority stay local until discarded.
            // They must never acquire the next Profile's authority.
            self.state.entries.clear();
            self.state.groups.clear();
            self.state.blocker_states.clear();
            self.state.pending_loss = CollectionLoss::default();
            self.state.attempt_times.clear();
            self.state.binding = binding;
            self.persist()?;
        }
        Ok(())
    }

    pub fn suspended(&self) -> bool {
        self.state.authority_suspended
    }

    pub fn matches_binding(&self, binding: &Binding) -> bool {
        self.state.binding.as_ref() == Some(binding)
    }

    pub fn idle_for(&self, binding: &Binding) -> bool {
        self.state.entries.is_empty() && !self.suspended() && self.matches_binding(binding)
    }

    pub fn expire(&mut self, now: u64) -> Result<(), DiagnosticError> {
        if self.prune(now) {
            self.persist()?;
        }
        Ok(())
    }

    pub fn suspend(&mut self) -> Result<(), DiagnosticError> {
        self.state.authority_suspended = true;
        self.bind(None)?;
        self.persist()
    }

    pub fn resume(&mut self, binding: Binding) -> Result<(), DiagnosticError> {
        self.bind(Some(binding))?;
        if self.state.authority_suspended {
            self.state.authority_suspended = false;
            self.persist()?;
        }
        Ok(())
    }

    pub fn capture(&mut self, failure: Failure, now: u64) -> Result<(), DiagnosticError> {
        if !failure.valid() {
            return Err(DiagnosticError);
        }
        self.prune(now);
        let was_empty = self.state.entries.is_empty();
        let group = format!("{}:{}", self.app.version, failure.group());
        let blocker = matches!(&failure, Failure::Database { .. })
            || matches!(&failure, Failure::Parser { context, .. } if context.reason == ParserReason::ScanIncomplete);
        let fingerprint = if blocker {
            use sha2::{Digest, Sha256};
            Some(format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(&failure).map_err(|_| DiagnosticError)?)
            ))
        } else {
            None
        };
        let previous_state = self.state.blocker_states.get(&group);
        let changed = fingerprint.as_ref().is_some_and(|fingerprint| {
            previous_state.is_some_and(|state| state.fingerprint != *fingerprint)
        });
        let due = if blocker {
            previous_state
                .filter(|state| Some(&state.fingerprint) == fingerprint.as_ref())
                .map_or(now, |state| now.max(state.next_unchanged_at))
        } else {
            self.state.groups.get(&group).map_or(now, |previous| {
                now.max(previous.saturating_add(GROUP_INTERVAL_MS))
            })
        };
        let mut created = false;
        if let Some(entry) = self.state.entries.iter_mut().find(|entry| {
            !entry.frozen
                && entry.report.app == self.app
                && format!(
                    "{}:{}",
                    entry.report.app.version,
                    entry.report.failure.group()
                ) == group
                && (!blocker || entry.report.failure == failure)
        }) {
            entry.report.occurrence_count = (entry.report.occurrence_count + 1).min(10_000);
            entry.report.first_occurred_at = entry.report.first_occurred_at.min(now);
            entry.report.last_occurred_at = entry.report.last_occurred_at.max(now);
            if now >= entry.report.context_captured_at {
                entry.report.context_captured_at = now;
                entry.report.failure = failure;
            }
            if changed {
                entry.next_attempt_at = now;
            }
        } else {
            created = true;
            let report = Report {
                collection_loss: None,
                schema_version: 1,
                report_id: random_uuid()?,
                first_occurred_at: now,
                last_occurred_at: now,
                context_captured_at: now,
                occurrence_count: 1,
                app: self.app.clone(),
                failure,
            };
            if !report.valid(now)
                || serde_json::to_vec(&report)
                    .map_err(|_| DiagnosticError)?
                    .len()
                    > MAX_REPORT_BYTES
            {
                return Err(DiagnosticError);
            }
            self.state.entries.push(Entry {
                report,
                frozen: false,
                attempts: 0,
                next_attempt_at: due,
            });
            self.state.groups.insert(group.clone(), due);
        }
        if let Some(fingerprint) = fingerprint {
            // Preserve the first due time while combining unchanged repeats.
            if created || changed {
                self.state.blocker_states.insert(
                    group,
                    BlockerState {
                        fingerprint,
                        next_unchanged_at: due.saturating_add(UNCHANGED_BLOCKER_INTERVAL_MS),
                    },
                );
            }
        }
        self.prune(now);
        if was_empty {
            return self.persist();
        }
        if self.path.is_some() {
            self.capture_checkpoint_at
                .get_or_insert_with(|| Instant::now() + CAPTURE_CHECKPOINT_INTERVAL);
        }
        Ok(())
    }

    /// Combine new captures before replacing the whole file. Uploads and
    /// authority changes still persist immediately.
    pub fn checkpoint_captures(&mut self, now: Instant) -> Result<(), DiagnosticError> {
        if self
            .capture_checkpoint_at
            .is_some_and(|deadline| deadline <= now)
        {
            self.persist()?;
        }
        Ok(())
    }

    pub(super) fn record_loss(&mut self, loss: &CollectionLoss) {
        self.state.pending_loss.merge(loss);
    }

    /// Persist the immutable report and attempt counter before any network request.
    pub fn next(&mut self, binding: &Binding, now: u64) -> Result<Option<Report>, DiagnosticError> {
        let pruned = self.prune(now);
        if self.state.authority_suspended
            || self.state.binding.as_ref() != Some(binding)
            || self.state.attempt_times.len() >= MAX_ATTEMPTS_PER_HOUR
        {
            if pruned {
                self.persist()?;
            }
            return Ok(None);
        }
        let Some(index) = self
            .state
            .entries
            .iter()
            .position(|entry| entry.next_attempt_at <= now)
        else {
            if pruned {
                self.persist()?;
            }
            return Ok(None);
        };
        if !self.state.entries[index].frozen {
            let report = &self.state.entries[index].report;
            let group = format!("{}:{}", report.app.version, report.failure.group());
            if let Some(state) = self.state.blocker_states.get_mut(&group) {
                use sha2::{Digest, Sha256};
                let fingerprint = format!(
                    "{:x}",
                    Sha256::digest(
                        serde_json::to_vec(&report.failure).map_err(|_| DiagnosticError)?
                    )
                );
                if state.fingerprint == fingerprint {
                    // Registration or network delay must not shorten the interval
                    // measured from the report's first upload attempt.
                    state.next_unchanged_at = state
                        .next_unchanged_at
                        .max(now.saturating_add(UNCHANGED_BLOCKER_INTERVAL_MS));
                }
            }
            let loss = std::mem::take(&mut self.state.pending_loss);
            if !loss.is_empty() {
                self.state.entries[index]
                    .report
                    .collection_loss
                    .get_or_insert_with(CollectionLoss::default)
                    .merge(&loss);
            }
        }
        let entry = &mut self.state.entries[index];
        let was_frozen = entry.frozen;
        let persisted = self.path.is_some();
        entry.frozen = true;
        entry.attempts = entry.attempts.saturating_add(1);
        entry.next_attempt_at = now.saturating_add(backoff_ms(entry.attempts));
        let report_id = entry.report.report_id.clone();
        self.state.attempt_times.push(now);
        self.persist()?;
        let entry = self
            .state
            .entries
            .iter_mut()
            .find(|entry| entry.report.report_id == report_id)
            .ok_or(DiagnosticError)?;
        if persisted && self.path.is_none() && !was_frozen {
            // The disk may retain an older unfrozen payload under its previous ID.
            // A memory-only first attempt must use a new ID.
            entry.report.report_id = random_uuid()?;
        }
        Ok(Some(entry.report.clone()))
    }

    pub fn finish(
        &mut self,
        report_id: &str,
        outcome: super::Delivery,
        now: u64,
    ) -> Result<(), DiagnosticError> {
        match outcome {
            super::Delivery::Accepted => self
                .state
                .entries
                .retain(|entry| entry.report.report_id != report_id),
            super::Delivery::Retry(after) => {
                if let Some(entry) = self
                    .state
                    .entries
                    .iter_mut()
                    .find(|entry| entry.report.report_id == report_id)
                {
                    entry.next_attempt_at = entry
                        .next_attempt_at
                        .max(now.saturating_add(after.clamp(30_000, 60 * 60_000)));
                }
            }
            super::Delivery::Rejected => {
                if let Some(entry) = self
                    .state
                    .entries
                    .iter()
                    .find(|entry| entry.report.report_id == report_id)
                {
                    if let Some(loss) = &entry.report.collection_loss {
                        self.state.pending_loss.merge(loss);
                    }
                    self.state.pending_loss.merge(&CollectionLoss {
                        submission_rejected: 1,
                        ..CollectionLoss::default()
                    });
                }
                self.state
                    .entries
                    .retain(|entry| entry.report.report_id != report_id);
            }
            super::Delivery::Revoked => return self.bind(None),
        }
        self.persist()
    }

    fn prune(&mut self, now: u64) -> bool {
        let before = (
            self.state.entries.len(),
            self.state.attempt_times.len(),
            self.state.groups.len(),
        );
        let mut expired_loss = CollectionLoss::default();
        self.state.entries.retain(|entry| {
            if now.saturating_sub(entry.report.first_occurred_at) <= MAX_AGE_MS {
                return true;
            }
            if let Some(loss) = &entry.report.collection_loss {
                expired_loss.merge(loss);
            }
            expired_loss.merge(&CollectionLoss {
                queue_expired: 1,
                ..CollectionLoss::default()
            });
            false
        });
        self.state.pending_loss.merge(&expired_loss);
        self.state
            .attempt_times
            .retain(|time| now.saturating_sub(*time) < 60 * 60_000);
        self.state.attempt_times.truncate(MAX_ATTEMPTS_PER_HOUR);
        self.state
            .groups
            .retain(|_, time| now.saturating_sub(*time) < 60 * 60_000);
        while self.state.groups.len() > 64 {
            let Some(key) = self
                .state
                .groups
                .iter()
                .min_by_key(|(_, time)| *time)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.state.groups.remove(&key);
        }
        self.state
            .blocker_states
            .retain(|group, _| self.state.groups.contains_key(group));
        while self.state.entries.len() > MAX_ENTRIES
            || serde_json::to_vec(&self.state).map_or(true, |bytes| bytes.len() > MAX_QUEUE_BYTES)
        {
            if self.state.entries.is_empty() {
                break;
            }
            let evicted = self.state.entries.remove(0);
            if let Some(loss) = &evicted.report.collection_loss {
                self.state.pending_loss.merge(loss);
            }
            self.state.pending_loss.merge(&CollectionLoss {
                queue_evicted: 1,
                ..CollectionLoss::default()
            });
        }
        before
            != (
                self.state.entries.len(),
                self.state.attempt_times.len(),
                self.state.groups.len(),
            )
    }

    fn persist(&mut self) -> Result<(), DiagnosticError> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let bytes = serde_json::to_vec(&self.state).map_err(|_| DiagnosticError)?;
        if bytes.len() > MAX_QUEUE_BYTES {
            return Err(DiagnosticError);
        }
        if atomic_write(path, &bytes).is_err() {
            // Keep the bounded memory queue if the disk fails. The app can still report a disk error.
            self.path = None;
            self.state.pending_loss.merge(&CollectionLoss {
                storage_fallback: 1,
                ..CollectionLoss::default()
            });
            for entry in &mut self.state.entries {
                if !entry.frozen {
                    entry.report.report_id = random_uuid()?;
                }
            }
        }
        self.capture_checkpoint_at = None;
        Ok(())
    }
}

fn backoff_ms(attempt: u32) -> u64 {
    30_000_u64
        .saturating_mul(1_u64 << attempt.saturating_sub(1).min(7))
        .min(60 * 60_000)
}

fn random_uuid() -> Result<String, DiagnosticError> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| DiagnosticError)?;
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    ))
}

fn private_directory(directory: &Path) -> Result<(), DiagnosticError> {
    if let Ok(metadata) = fs::symlink_metadata(directory) {
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(DiagnosticError);
        }
    } else {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(directory).map_err(|_| DiagnosticError)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))
            .map_err(|_| DiagnosticError)?;
    }
    Ok(())
}

fn read_state(path: &Path) -> Result<StoredQueue, DiagnosticError> {
    let metadata = fs::symlink_metadata(path).map_err(|_| DiagnosticError)?;
    if !metadata.is_file()
        || metadata.file_type().is_symlink()
        || metadata.len() > MAX_QUEUE_BYTES as u64
    {
        return Err(DiagnosticError);
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut bytes = Vec::new();
    let file = options.open(path).map_err(|_| DiagnosticError)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|_| DiagnosticError)?;
    }
    file.take((MAX_QUEUE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| DiagnosticError)?;
    let state: StoredQueue = serde_json::from_slice(&bytes).map_err(|_| DiagnosticError)?;
    if state.version != 1 {
        return Err(DiagnosticError);
    }
    Ok(state)
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), DiagnosticError> {
    let temporary = path.with_extension("tmp");
    // A stale replacement contains no credentials and is never trusted or followed.
    match fs::remove_file(&temporary) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return Err(DiagnosticError),
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(&temporary).map_err(|_| DiagnosticError)?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|_| DiagnosticError)?;
    fs::rename(&temporary, path).map_err(|_| DiagnosticError)?;
    File::open(path.parent().ok_or(DiagnosticError)?)
        .and_then(|file| file.sync_all())
        .map_err(|_| DiagnosticError)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diagnostics::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    const NOW: u64 = 1_800_000_000_000;
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!(
                "touchgrass-diagnostics-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            )))
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn app() -> AppContext {
        AppContext {
            version: "0.0.34".into(),
            build: None,
            os_version: None,
            architecture: Architecture::Unknown,
        }
    }
    fn binding() -> Binding {
        Binding {
            reporter_id: "reporter-one".into(),
            generation: 1,
        }
    }

    #[test]
    fn a_burst_of_repeated_captures_does_not_rewrite_the_queue_for_each_failure() {
        let temp = Temp::new();
        let mut queue = Queue::open(Some(&temp.0), app(), NOW);
        queue.bind(Some(binding())).unwrap();
        queue.capture(failure(), NOW).unwrap();
        let path = temp.0.join("pending-v1.json");
        let before = fs::read(&path).unwrap();
        let started_at = Instant::now();

        for offset in 1..=64 {
            queue.capture(failure(), NOW + offset).unwrap();
            queue.checkpoint_captures(started_at).unwrap();
            assert_eq!(fs::read(&path).unwrap(), before);
        }

        queue
            .checkpoint_captures(Instant::now() + CAPTURE_CHECKPOINT_INTERVAL)
            .unwrap();
        let stored = read_state(&path).unwrap();
        assert_eq!(stored.entries.len(), 1);
        assert_eq!(stored.entries[0].report.occurrence_count, 65);
        assert_eq!(stored.entries[0].report.first_occurred_at, NOW);
        assert_eq!(stored.entries[0].report.last_occurred_at, NOW + 64);
    }

    fn failure() -> Failure {
        Failure::Parser {
            provider: Provider::Claude,
            code: ParserCode::ParserScanFailed,
            context: ParserContext {
                rejection: None,
                parser_version: Some(11),
                source_versions: vec![],
                review_status: ReviewStatus::Unknown,
                files_seen: None,
                records_accepted: None,
                records_rejected: None,
                ranking_day: None,
                records_affected: None,
                records_excluded: None,
                scan: None,
                reason: ParserReason::ReadFailed,
            },
        }
    }

    #[test]
    fn unchanged_blockers_wait_but_changed_context_is_delivered_without_delay() {
        let mut queue = Queue::open(None, app(), NOW);
        queue.bind(Some(binding())).unwrap();
        let mut blocker = failure();
        if let Failure::Parser { context, .. } = &mut blocker {
            context.reason = ParserReason::ScanIncomplete;
        }
        queue.capture(blocker.clone(), NOW).unwrap();
        let first = queue.next(&binding(), NOW).unwrap().unwrap();
        queue
            .finish(&first.report_id, Delivery::Accepted, NOW)
            .unwrap();
        queue.capture(blocker.clone(), NOW + 60_000).unwrap();
        queue.capture(blocker.clone(), NOW + 2 * 60_000).unwrap();
        assert!(queue.next(&binding(), NOW + 5 * 60_000).unwrap().is_none());
        if let Failure::Parser { context, .. } = &mut blocker {
            context.files_seen = Some(2);
        }
        queue.capture(blocker, NOW + 6 * 60_000).unwrap();
        let changed = queue.next(&binding(), NOW + 6 * 60_000).unwrap().unwrap();
        assert_eq!(changed.occurrence_count, 1);
        queue
            .finish(&changed.report_id, Delivery::Accepted, NOW + 6 * 60_000)
            .unwrap();
        let unchanged = queue.next(&binding(), NOW + 30 * 60_000).unwrap().unwrap();
        assert_eq!(unchanged.occurrence_count, 2);
        assert_eq!(unchanged.first_occurred_at, NOW + 60_000);
        assert_eq!(unchanged.last_occurred_at, NOW + 2 * 60_000);
    }

    #[test]
    fn a_delayed_first_upload_still_coalesces_unchanged_blockers_for_thirty_minutes() {
        let mut queue = Queue::open(None, app(), NOW);
        queue.bind(Some(binding())).unwrap();
        let mut blocker = failure();
        if let Failure::Parser { context, .. } = &mut blocker {
            context.reason = ParserReason::ScanIncomplete;
        }
        queue.capture(blocker.clone(), NOW).unwrap();
        let first = queue.next(&binding(), NOW + 10 * 60_000).unwrap().unwrap();
        queue
            .finish(&first.report_id, Delivery::Accepted, NOW + 10 * 60_000)
            .unwrap();
        queue.capture(blocker, NOW + 11 * 60_000).unwrap();
        assert!(queue.next(&binding(), NOW + 35 * 60_000).unwrap().is_none());
        assert!(queue.next(&binding(), NOW + 40 * 60_000).unwrap().is_some());
    }

    #[test]
    fn collection_loss_waits_for_a_failure_and_never_changes_a_frozen_retry() {
        let temp = Temp::new();
        let mut queue = Queue::open(Some(&temp.0), app(), NOW);
        queue.bind(Some(binding())).unwrap();
        queue.record_loss(&CollectionLoss {
            handoff_dropped: 3,
            ..CollectionLoss::default()
        });
        assert!(queue.next(&binding(), NOW).unwrap().is_none());
        queue.capture(failure(), NOW).unwrap();
        let first = queue.next(&binding(), NOW).unwrap().unwrap();
        assert_eq!(first.collection_loss.as_ref().unwrap().handoff_dropped, 3);
        queue.record_loss(&CollectionLoss {
            handoff_dropped: 4,
            ..CollectionLoss::default()
        });
        queue
            .finish(&first.report_id, Delivery::Retry(30_000), NOW)
            .unwrap();
        let mut restarted = Queue::open(Some(&temp.0), app(), NOW + 30_000);
        let retry = restarted.next(&binding(), NOW + 30_000).unwrap().unwrap();
        assert_eq!(first, retry);
        restarted
            .finish(&first.report_id, Delivery::Accepted, NOW + 30_000)
            .unwrap();
        assert!(
            restarted
                .next(&binding(), NOW + 5 * 60_000)
                .unwrap()
                .is_none()
        );
        restarted.capture(failure(), NOW + 5 * 60_000).unwrap();
        let later = restarted
            .next(&binding(), NOW + 5 * 60_000)
            .unwrap()
            .unwrap();
        assert_eq!(later.collection_loss.as_ref().unwrap().handoff_dropped, 4);
        restarted.record_loss(&CollectionLoss {
            handoff_dropped: 9,
            ..CollectionLoss::default()
        });
        let next_binding = Binding {
            reporter_id: "replacement".into(),
            generation: 2,
        };
        restarted.bind(Some(next_binding.clone())).unwrap();
        restarted.capture(failure(), NOW + 6 * 60_000).unwrap();
        assert!(
            restarted
                .next(&next_binding, NOW + 6 * 60_000)
                .unwrap()
                .unwrap()
                .collection_loss
                .is_none()
        );
    }

    #[test]
    fn capacity_loss_is_retained_across_restart_and_attached_to_a_real_failure() {
        let temp = Temp::new();
        let mut queue = Queue::open(Some(&temp.0), app(), NOW);
        queue.bind(Some(binding())).unwrap();
        for version in 1..=40 {
            let mut failure = failure();
            if let Failure::Parser { context, .. } = &mut failure {
                context.parser_version = Some(version);
            }
            queue.capture(failure, NOW).unwrap();
        }
        queue.persist().unwrap();
        let mut restarted = Queue::open(Some(&temp.0), app(), NOW);
        let report = restarted.next(&binding(), NOW).unwrap().unwrap();
        assert_eq!(report.collection_loss.as_ref().unwrap().queue_evicted, 8);
    }

    #[test]
    fn legacy_queue_load_keeps_its_frozen_report_unchanged() {
        let temp = Temp::new();
        let mut queue = Queue::open(Some(&temp.0), app(), NOW);
        queue.bind(Some(binding())).unwrap();
        queue.capture(failure(), NOW).unwrap();
        let first = queue.next(&binding(), NOW).unwrap().unwrap();
        let path = temp.0.join("pending-v1.json");
        let mut legacy: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        legacy.as_object_mut().unwrap().remove("blockerStates");
        legacy.as_object_mut().unwrap().remove("pendingLoss");
        fs::write(&path, serde_json::to_vec(&legacy).unwrap()).unwrap();
        let mut restarted = Queue::open(Some(&temp.0), app(), NOW + 30_000);
        assert_eq!(
            restarted.next(&binding(), NOW + 30_000).unwrap().unwrap(),
            first
        );
    }

    #[test]
    fn restart_retries_exact_frozen_report_and_never_uploads_without_failure() {
        let temp = Temp::new();
        let mut queue = Queue::open(Some(&temp.0), app(), NOW);
        queue.bind(Some(binding())).unwrap();
        assert!(queue.next(&binding(), NOW).unwrap().is_none());
        queue.capture(failure(), NOW).unwrap();
        let first = queue.next(&binding(), NOW).unwrap().unwrap();
        let mut restarted = Queue::open(Some(&temp.0), app(), NOW + 30_000);
        let retry = restarted.next(&binding(), NOW + 30_000).unwrap().unwrap();
        assert_eq!(
            serde_json::to_vec(&first).unwrap(),
            serde_json::to_vec(&retry).unwrap()
        );
        restarted
            .finish(&retry.report_id, Delivery::Accepted, NOW + 30_000)
            .unwrap();
        assert!(restarted.next(&binding(), NOW + 60_000).unwrap().is_none());
    }

    #[test]
    fn repeats_coalesce_locally_but_cannot_change_a_frozen_report() {
        let mut queue = Queue::open(None, app(), NOW);
        queue.bind(Some(binding())).unwrap();
        queue.capture(failure(), NOW).unwrap();
        queue.capture(failure(), NOW + 1).unwrap();
        queue.capture(failure(), NOW - 1).unwrap();
        let first = queue.next(&binding(), NOW + 1).unwrap().unwrap();
        assert_eq!(first.occurrence_count, 3);
        assert_eq!(first.first_occurred_at, NOW - 1);
        assert_eq!(first.last_occurred_at, NOW + 1);
        assert_eq!(first.context_captured_at, NOW + 1);
        queue.capture(failure(), NOW + 2).unwrap();
        queue.capture(failure(), NOW + 3).unwrap();
        let retry = queue.next(&binding(), NOW + 30_001).unwrap().unwrap();
        assert_eq!(first, retry);
        queue
            .finish(&first.report_id, Delivery::Accepted, NOW + 30_001)
            .unwrap();
        assert!(queue.next(&binding(), NOW + 60_000).unwrap().is_none());
        assert_eq!(
            queue
                .next(&binding(), NOW + GROUP_INTERVAL_MS)
                .unwrap()
                .unwrap()
                .occurrence_count,
            2
        );
    }

    #[test]
    fn reports_never_cross_profile_or_generation_boundaries() {
        let mut queue = Queue::open(None, app(), NOW);
        queue.capture(failure(), NOW).unwrap();
        queue.bind(Some(binding())).unwrap();
        assert!(queue.next(&binding(), NOW).unwrap().is_none());
        queue.capture(failure(), NOW).unwrap();
        let newer = Binding {
            generation: 2,
            ..binding()
        };
        assert!(queue.next(&newer, NOW).unwrap().is_none());
        queue.bind(Some(newer.clone())).unwrap();
        assert!(queue.next(&newer, NOW).unwrap().is_none());
    }

    #[test]
    fn local_age_and_capacity_are_bounded() {
        let mut queue = Queue::open(None, app(), NOW);
        queue.bind(Some(binding())).unwrap();
        for index in 0..100 {
            queue
                .capture(failure(), NOW + index * GROUP_INTERVAL_MS)
                .unwrap();
            if let Some(entry) = queue.state.entries.last_mut() {
                entry.frozen = true;
            }
        }
        assert!(queue.state.entries.len() <= MAX_ENTRIES);
        assert!(serde_json::to_vec(&queue.state).unwrap().len() <= MAX_QUEUE_BYTES);
        queue.prune(NOW + MAX_AGE_MS + 100 * GROUP_INTERVAL_MS);
        assert!(queue.state.entries.is_empty());
    }

    #[test]
    fn raw_content_is_rejected_before_persistence() {
        let temp = Temp::new();
        let mut queue = Queue::open(Some(&temp.0), app(), NOW);
        let mut bad = failure();
        if let Failure::Parser { context, .. } = &mut bad {
            context
                .source_versions
                .push("/Users/private/secret-token".into());
        }
        assert!(queue.capture(bad, NOW).is_err());
        let stored = fs::read_to_string(temp.0.join("pending-v1.json")).unwrap();
        assert!(!stored.contains("secret-token"));
        assert!(queue.state.entries.is_empty());
        assert!(serde_json::from_value::<Failure>(serde_json::json!({"area":"parser","code":"parser_scan_failed","provider":"claude","context":{},"rawLog":"secret"})).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn queue_is_private_and_does_not_follow_directory_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let temp = Temp::new();
        let mut queue = Queue::open(Some(&temp.0), app(), NOW);
        queue.capture(failure(), NOW).unwrap();
        assert_eq!(
            fs::metadata(&temp.0).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(temp.0.join("pending-v1.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let link = Temp::new();
        symlink(&temp.0, &link.0).unwrap();
        let linked = Queue::open(Some(&link.0), app(), NOW);
        assert!(linked.path.is_none());
        fs::remove_file(&link.0).unwrap();
    }

    #[test]
    fn an_upgrade_does_not_attach_new_context_to_the_old_app_version() {
        let temp = Temp::new();
        let mut queue = Queue::open(Some(&temp.0), app(), NOW);
        queue.bind(Some(binding())).unwrap();
        queue.capture(failure(), NOW).unwrap();
        let mut next_app = app();
        next_app.version = "0.0.35".into();
        let mut restarted = Queue::open(Some(&temp.0), next_app, NOW + 1);
        restarted.capture(failure(), NOW + 1).unwrap();
        let first = restarted.next(&binding(), NOW + 1).unwrap().unwrap();
        assert_eq!(first.app.version, "0.0.34");
        assert_eq!(first.occurrence_count, 1);
        restarted
            .finish(&first.report_id, Delivery::Accepted, NOW + 1)
            .unwrap();
        let second = restarted.next(&binding(), NOW + 1).unwrap().unwrap();
        assert_eq!(second.app.version, "0.0.35");
        assert_eq!(second.occurrence_count, 1);
    }

    #[test]
    fn a_new_parser_or_failure_reason_remains_separate() {
        let mut queue = Queue::open(None, app(), NOW);
        queue.bind(Some(binding())).unwrap();
        queue.capture(failure(), NOW).unwrap();
        let mut next_parser = failure();
        if let Failure::Parser { context, .. } = &mut next_parser {
            context.parser_version = Some(12);
        }
        queue.capture(next_parser, NOW + 1).unwrap();
        let mut next_reason = failure();
        if let Failure::Parser { context, .. } = &mut next_reason {
            context.reason = ParserReason::InvalidCounter;
        }
        queue.capture(next_reason, NOW + 1).unwrap();
        assert_eq!(queue.state.entries.len(), 3);
    }

    #[test]
    fn failed_uploads_back_off_without_creating_more_reports_and_honor_server_delay() {
        let mut queue = Queue::open(None, app(), NOW);
        queue.bind(Some(binding())).unwrap();
        queue.capture(failure(), NOW).unwrap();
        let first = queue.next(&binding(), NOW).unwrap().unwrap();
        queue
            .finish(&first.report_id, Delivery::Retry(120_000), NOW)
            .unwrap();
        assert!(queue.next(&binding(), NOW + 119_999).unwrap().is_none());
        assert_eq!(
            queue.next(&binding(), NOW + 120_000).unwrap().unwrap(),
            first
        );
        assert_eq!(queue.state.entries.len(), 1);
    }

    #[test]
    fn stale_reports_are_deleted_from_disk_on_a_healthy_restart() {
        let temp = Temp::new();
        let mut queue = Queue::open(Some(&temp.0), app(), NOW);
        queue.capture(failure(), NOW).unwrap();
        let restarted = Queue::open(Some(&temp.0), app(), NOW + MAX_AGE_MS + 1);
        assert!(restarted.state.entries.is_empty());
        assert!(
            !fs::read_to_string(temp.0.join("pending-v1.json"))
                .unwrap()
                .contains("parser_scan_failed")
        );
    }

    #[test]
    fn restart_expiry_loss_waits_for_a_failure_and_stays_with_its_binding() {
        let temp = Temp::new();
        let mut queue = Queue::open(Some(&temp.0), app(), NOW);
        queue.bind(Some(binding())).unwrap();
        queue.capture(failure(), NOW).unwrap();
        let later = NOW + MAX_AGE_MS + 1;
        let mut restarted = Queue::open(Some(&temp.0), app(), later);
        assert!(restarted.next(&binding(), later).unwrap().is_none());
        restarted.capture(failure(), later).unwrap();
        let report = restarted.next(&binding(), later).unwrap().unwrap();
        assert_eq!(report.collection_loss.as_ref().unwrap().queue_expired, 1);

        // The same restart loss must not acquire a replacement Profile's authority.
        let other_temp = Temp::new();
        let mut old = Queue::open(Some(&other_temp.0), app(), NOW);
        old.bind(Some(binding())).unwrap();
        old.capture(failure(), NOW).unwrap();
        let mut replacement = Queue::open(Some(&other_temp.0), app(), later);
        let new_binding = Binding {
            generation: binding().generation + 1,
            ..binding()
        };
        replacement.bind(Some(new_binding.clone())).unwrap();
        replacement.capture(failure(), later).unwrap();
        let report = replacement.next(&new_binding, later).unwrap().unwrap();
        assert!(report.collection_loss.is_none());
    }

    #[test]
    fn a_recovery_pause_survives_restart_and_needs_confirmed_registration() {
        let temp = Temp::new();
        let mut queue = Queue::open(Some(&temp.0), app(), NOW);
        queue.bind(Some(binding())).unwrap();
        queue.capture(failure(), NOW).unwrap();
        queue.suspend().unwrap();
        let mut restarted = Queue::open(Some(&temp.0), app(), NOW + 1);
        assert!(restarted.suspended());
        restarted.bind(Some(binding())).unwrap();
        assert!(restarted.next(&binding(), NOW + 1).unwrap().is_none());
        restarted.resume(binding()).unwrap();
        restarted.capture(failure(), NOW + 1).unwrap();
        assert!(restarted.next(&binding(), NOW + 1).unwrap().is_some());
    }

    #[test]
    fn idle_expiry_deletes_local_reports_without_registered_authority() {
        let temp = Temp::new();
        let mut queue = Queue::open(Some(&temp.0), app(), NOW);
        queue.capture(failure(), NOW).unwrap();
        assert!(queue.state.binding.is_none());
        queue.expire(NOW + MAX_AGE_MS + 1).unwrap();
        assert!(queue.state.entries.is_empty());
        assert!(
            !fs::read_to_string(temp.0.join("pending-v1.json"))
                .unwrap()
                .contains("parser_scan_failed")
        );
    }
}
