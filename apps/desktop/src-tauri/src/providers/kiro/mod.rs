//! Kiro quota observation through the installed Kiro CLI.
//!
//! Kiro reports monthly credits, not tokens. The adapter runs `/usage` once in
//! a private probe directory, reduces the reply to one credits Quota Lane, and
//! discards the output. Kiro stays out of Observed Usage and the Doomerboard.

use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration as StdDuration, Instant, SystemTime},
};

use time::{Date, Month, OffsetDateTime, Time, format_description::well_known::Rfc3339};
use zeroize::Zeroizing;

use super::process::{
    ProviderCommand, ProviderOutputMode, ProviderProcessError, ProviderProcessSupervisor,
};
use super::registry::resolve_provider_executable;
use super::{ProviderObservation, ProviderObservationAdapter};
use crate::sanitized::{
    Clock, CodingProvider, ProviderPresentation, ProviderSnapshot, QuotaLane, RefreshAttempt,
    RefreshFailure, unavailable_periods,
};

const PROBE_TIMEOUT: StdDuration = StdDuration::from_secs(20);
const MAX_OUTPUT_BYTES: usize = 64 * 1024;
const OUTPUT_CHUNK_BYTES: usize = 4 * 1024;
/// A probe session is about one kilobyte. Larger files are real sessions and
/// are never read.
const MAX_PROBE_SESSION_BYTES: u64 = 1024 * 1024;
const MAX_SESSION_ENTRIES: usize = 4_096;
/// Kiro resets plan credits once a month.
const MAX_RESET_DISTANCE_DAYS: i64 = 32;
pub(crate) const QUOTA_LANE_LABEL: &str = "Monthly credits";

#[cfg(debug_assertions)]
fn debug_event(event: &str) {
    eprintln!("[TouchGrassBar][kiro-quota] {event}");
}

#[cfg(not(debug_assertions))]
fn debug_event(_event: &str) {}

/// The plan credits one `/usage` reply reports.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct KiroCredits {
    used: f64,
    allowance: f64,
    reset_on: Date,
}

impl KiroCredits {
    fn sanitized_snapshot(
        self,
        observed_at: OffsetDateTime,
    ) -> Result<ProviderSnapshot, RefreshFailure> {
        let reset_at = self.reset_on.with_time(Time::MIDNIGHT).assume_utc();
        let distance = reset_at - observed_at;
        if distance.is_negative()
            || distance.is_zero()
            || distance.whole_days() > MAX_RESET_DISTANCE_DAYS
        {
            return Err(RefreshFailure::SourceUnavailable);
        }
        let format = |value: OffsetDateTime| {
            value
                .format(&Rfc3339)
                .map_err(|_| RefreshFailure::SourceUnavailable)
        };
        Ok(ProviderSnapshot::Current {
            provider: CodingProvider::Kiro,
            observed_at: format(observed_at)?,
            quota_lanes: vec![QuotaLane {
                label: QUOTA_LANE_LABEL.to_owned(),
                unit: "credits".to_owned(),
                allowance: Some(self.allowance),
                // Overage credits can take usage past the plan allowance.
                remaining: Some((self.allowance - self.used).max(0.0)),
                reset_at: Some(format(reset_at)?),
            }],
        })
    }
}

/// Read the plan credits from a `/usage` reply.
///
/// The reply is presentation and can gain lines between releases. Only two
/// lines are read: `... resets on YYYY-MM-DD ...` and `Credits (X of Y ...)`.
/// Every other line is ignored. A reply without both lines is unreadable.
pub(super) fn parse_usage_output(output: &[u8]) -> Option<KiroCredits> {
    let stripped = strip_ansi_escapes::strip(output);
    let text = String::from_utf8_lossy(&stripped);
    let mut reset_on = None;
    let mut credits = None;
    for line in text.lines() {
        let line = line.trim();
        if reset_on.is_none() {
            reset_on = parse_reset_line(line);
        }
        if credits.is_none() {
            credits = parse_credits_line(line);
        }
    }
    let (used, allowance) = credits?;
    Some(KiroCredits {
        used,
        allowance,
        reset_on: reset_on?,
    })
}

fn parse_reset_line(line: &str) -> Option<Date> {
    const MARKER: &str = "resets on ";
    let start = line.to_ascii_lowercase().find(MARKER)? + MARKER.len();
    let date = line.get(start..start + 10)?;
    let mut parts = date.split('-');
    let year = parts.next()?.parse::<i32>().ok()?;
    let month = parts.next()?.parse::<u8>().ok()?;
    let day = parts.next()?.parse::<u8>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Date::from_calendar_date(year, Month::try_from(month).ok()?, day).ok()
}

fn parse_credits_line(line: &str) -> Option<(f64, f64)> {
    let rest = line.strip_prefix("Credits (")?;
    let (used, rest) = rest.split_once(" of ")?;
    let allowance = rest.split_whitespace().next()?.trim_end_matches(')');
    let used = parse_amount(used)?;
    let allowance = parse_amount(allowance)?;
    (allowance > 0.0).then_some((used, allowance))
}

fn parse_amount(value: &str) -> Option<f64> {
    let value = value.trim().replace(',', "");
    if value.is_empty()
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
    {
        return None;
    }
    value
        .parse::<f64>()
        .ok()
        .filter(|amount| amount.is_finite() && *amount >= 0.0)
}

fn sessions_directory() -> Option<PathBuf> {
    let home = env::var_os("HOME").filter(|value| !value.is_empty())?;
    Some(PathBuf::from(home).join(".kiro/sessions/cli"))
}

/// Remove the sessions that Kiro saved for probes in `probe_directory`.
///
/// Kiro saves one small session for each non-interactive launch, also when no
/// model request is made. Only a session whose working directory is the probe
/// directory is removed. Other sessions are not read past the size bound.
fn remove_probe_sessions(sessions: &Path, probe_directory: &Path) {
    let Ok(entries) = fs::read_dir(sessions) else {
        return;
    };
    let canonical_probe = probe_directory.canonicalize().ok();
    let is_probe = |cwd: &str| {
        let cwd = Path::new(cwd);
        cwd == probe_directory || canonical_probe.as_deref() == Some(cwd)
    };
    for entry in entries.flatten().take(MAX_SESSION_ENTRIES) {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("json") {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() || metadata.len() > MAX_PROBE_SESSION_BYTES {
            continue;
        }
        #[derive(serde::Deserialize)]
        struct SessionHeader {
            cwd: String,
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let bytes = Zeroizing::new(bytes);
        let Ok(header) = serde_json::from_slice::<SessionHeader>(&bytes) else {
            continue;
        };
        if !is_probe(&header.cwd) {
            continue;
        }
        let _ = fs::remove_file(path.with_extension("jsonl"));
        let _ = fs::remove_file(&path);
    }
}

fn probe_usage(
    processes: &ProviderProcessSupervisor,
    executable: &Path,
    probe_directory: &Path,
    timeout: StdDuration,
    cancelled: &dyn Fn() -> bool,
) -> Result<KiroCredits, RefreshFailure> {
    fs::create_dir_all(probe_directory).map_err(|_| RefreshFailure::SourceUnavailable)?;
    let sessions = sessions_directory();
    // Remove sessions left by an interrupted probe before a new one starts.
    if let Some(sessions) = sessions.as_deref() {
        remove_probe_sessions(sessions, probe_directory);
    }
    let mut command = ProviderCommand::new(executable);
    command
        .args([
            "chat",
            "--no-interactive",
            "--trust-workspace",
            "--trust-tools=",
            "/usage",
        ])
        .cwd(probe_directory);
    if let Some(parent) = executable.parent() {
        let mut paths = vec![parent.to_path_buf()];
        if let Some(current) = env::var_os("PATH") {
            paths.extend(env::split_paths(&current));
        }
        if let Ok(path) = env::join_paths(paths) {
            command.env("PATH", path);
        }
    }
    let process = processes
        .spawn_piped(
            command,
            ProviderOutputMode::Chunks {
                chunk_bytes: OUTPUT_CHUNK_BYTES,
                max_buffered_bytes: MAX_OUTPUT_BYTES,
            },
            None,
        )
        .map_err(|error| match error {
            ProviderProcessError::Cancelled | ProviderProcessError::SupervisorStopping => {
                RefreshFailure::Cancelled
            }
            _ => RefreshFailure::SourceUnavailable,
        })?;
    let deadline = Instant::now() + timeout;
    let mut output = Zeroizing::new(Vec::new());
    let result = loop {
        if cancelled() {
            break Err(RefreshFailure::Cancelled);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break Err(RefreshFailure::SourceUnavailable);
        }
        match process.receive_timeout(remaining.min(StdDuration::from_millis(100))) {
            Ok(chunk) => {
                if output.len() + chunk.len() > MAX_OUTPUT_BYTES {
                    break Err(RefreshFailure::SourceUnavailable);
                }
                output.extend_from_slice(&chunk);
            }
            Err(ProviderProcessError::TimedOut) => {}
            Err(ProviderProcessError::OutputClosed) => {
                break parse_usage_output(&output).ok_or(RefreshFailure::SourceUnavailable);
            }
            Err(ProviderProcessError::Cancelled | ProviderProcessError::SupervisorStopping) => {
                break Err(RefreshFailure::Cancelled);
            }
            Err(_) => break Err(RefreshFailure::SourceUnavailable),
        }
    };
    let _ = process.shutdown();
    if let Some(sessions) = sessions.as_deref() {
        remove_probe_sessions(sessions, probe_directory);
    }
    result
}

pub(crate) struct KiroProviderObservationAdapter {
    clock: Arc<dyn Clock>,
    probe_directory: Option<PathBuf>,
    processes: ProviderProcessSupervisor,
    #[cfg(test)]
    fixture: Option<Result<KiroCredits, RefreshFailure>>,
}

impl KiroProviderObservationAdapter {
    pub(crate) fn production(
        clock: Arc<dyn Clock>,
        database_path: Option<PathBuf>,
        processes: ProviderProcessSupervisor,
    ) -> Self {
        Self {
            clock,
            probe_directory: database_path
                .as_deref()
                .and_then(Path::parent)
                .map(|parent| parent.join("kiro-quota-probe")),
            processes,
            #[cfg(test)]
            fixture: None,
        }
    }

    #[cfg(test)]
    fn fixture(clock: Arc<dyn Clock>, fixture: Result<KiroCredits, RefreshFailure>) -> Self {
        Self {
            clock,
            probe_directory: None,
            processes: ProviderProcessSupervisor::default(),
            fixture: Some(fixture),
        }
    }

    fn read_credits(&self, attempt: &RefreshAttempt) -> Result<KiroCredits, RefreshFailure> {
        #[cfg(test)]
        if let Some(fixture) = self.fixture {
            return fixture;
        }
        let probe_directory = self
            .probe_directory
            .as_deref()
            .ok_or(RefreshFailure::SourceUnavailable)?;
        let executable = resolve_provider_executable(CodingProvider::Kiro)
            .ok_or(RefreshFailure::SourceUnavailable)?;
        let timeout = attempt.remaining()?.min(PROBE_TIMEOUT);
        probe_usage(
            &self.processes,
            &executable,
            probe_directory,
            timeout,
            &|| attempt.is_cancelled(),
        )
    }
}

impl ProviderObservationAdapter for KiroProviderObservationAdapter {
    fn provider(&self) -> CodingProvider {
        CodingProvider::Kiro
    }

    fn refresh(
        &self,
        cached: &ProviderPresentation,
        attempt: &RefreshAttempt,
    ) -> Result<Option<ProviderObservation>, RefreshFailure> {
        // Provider notifications and local usage catch-up concern token
        // providers. They do not justify a CLI launch.
        if attempt.should_skip_cli_quota_probe() {
            debug_event("refresh_skipped reason=kiro_irrelevant_sources");
            return Ok(None);
        }
        attempt.remaining()?;
        let started = SystemTime::now();
        let reading = self.read_credits(attempt);
        debug_event(&format!(
            "cli_probe_finished ok={} ms={}",
            reading.is_ok(),
            started.elapsed().map_or(0, |elapsed| elapsed.as_millis())
        ));
        let quota = reading?.sanitized_snapshot(self.clock.now())?;
        let usage = unavailable_periods();
        if cached.quota == quota && cached.usage == usage && cached.top_model_usage.is_none() {
            return Ok(None);
        }
        Ok(Some(ProviderObservation {
            quota,
            usage,
            top_model_usage: None,
            correction: None,
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use time::macros::datetime;

    use super::*;

    const REPLY: &[u8] = b"\x1b[1mEstimated Usage | resets on 2027-01-01 | KIRO POWER\x1b[0m\n\
Credits (465.95 of 10000 covered in plan), 4.7%\n\
Overages: Enabled\n\
Overages credits: 0.00 credits\n\
Your plan is managed by your organization's administrator.\n";

    struct FixedClock(OffsetDateTime);
    impl Clock for FixedClock {
        fn now(&self) -> OffsetDateTime {
            self.0
        }
    }

    fn now() -> OffsetDateTime {
        datetime!(2026-12-18 14:00 UTC)
    }

    #[test]
    fn reads_the_plan_credits_and_reset_date() {
        let credits = parse_usage_output(REPLY).unwrap();
        assert_eq!(credits.used, 465.95);
        assert_eq!(credits.allowance, 10_000.0);
        assert_eq!(credits.reset_on.to_string(), "2027-01-01");

        let ProviderSnapshot::Current {
            provider,
            quota_lanes,
            ..
        } = credits.sanitized_snapshot(now()).unwrap()
        else {
            panic!("a current snapshot");
        };
        assert_eq!(provider, CodingProvider::Kiro);
        assert_eq!(
            quota_lanes,
            vec![QuotaLane {
                label: "Monthly credits".to_owned(),
                unit: "credits".to_owned(),
                allowance: Some(10_000.0),
                remaining: Some(10_000.0 - 465.95),
                reset_at: Some("2027-01-01T00:00:00Z".to_owned()),
            }]
        );
    }

    #[test]
    fn ignores_unknown_lines_and_accepts_thousand_separators() {
        let reply = b"Welcome\nBonus credits: 500 (expires 2027-06-01)\n\
Estimated Usage | resets on 2027-01-01 | KIRO PRO\n\
Credits (1,234.5 of 2,000 covered in plan), 61.7%\n";
        let credits = parse_usage_output(reply).unwrap();
        assert_eq!(credits.used, 1_234.5);
        assert_eq!(credits.allowance, 2_000.0);
    }

    #[test]
    fn overage_usage_leaves_no_remaining_credits() {
        let reply = b"Estimated Usage | resets on 2027-01-01 | KIRO PRO\n\
Credits (1100 of 1000 covered in plan), 110%\n";
        let snapshot = parse_usage_output(reply)
            .unwrap()
            .sanitized_snapshot(now())
            .unwrap();
        let ProviderSnapshot::Current { quota_lanes, .. } = snapshot else {
            panic!("a current snapshot");
        };
        assert_eq!(quota_lanes[0].remaining, Some(0.0));
    }

    #[test]
    fn rejects_unreadable_or_implausible_replies() {
        for reply in [
            &b"You are not logged in. Run kiro-cli login."[..],
            b"Estimated Usage | resets on 2027-01-01 | KIRO POWER\n",
            b"Credits (10 of 1000 covered in plan)\n",
            b"Estimated Usage | resets on 2027-13-01 | X\nCredits (10 of 1000 covered)\n",
            b"Estimated Usage | resets on 2027-01-01 | X\nCredits (-1 of 1000 covered)\n",
            b"Estimated Usage | resets on 2027-01-01 | X\nCredits (1 of 0 covered)\n",
        ] {
            assert_eq!(parse_usage_output(reply), None, "{reply:?}");
        }
        for reset in ["2026-12-18", "2026-12-01", "2027-03-01"] {
            let reply =
                format!("Estimated Usage | resets on {reset} | X\nCredits (1 of 1000 covered)\n");
            let credits = parse_usage_output(reply.as_bytes()).unwrap();
            assert!(credits.sanitized_snapshot(now()).is_err(), "{reset}");
        }
    }

    static NEXT_FIXTURE: AtomicU64 = AtomicU64::new(0);

    struct FixtureRoot(PathBuf);

    impl FixtureRoot {
        fn new() -> Self {
            let path = env::temp_dir().join(format!(
                "touchgrassbar-kiro-test-{}-{}",
                std::process::id(),
                NEXT_FIXTURE.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for FixtureRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn removes_only_sessions_saved_for_the_probe_directory() {
        let root = FixtureRoot::new();
        let sessions = root.0.join("sessions");
        let probe = root.0.join("probe");
        fs::create_dir_all(&sessions).unwrap();
        fs::create_dir_all(&probe).unwrap();
        let write = |name: &str, cwd: &Path| {
            fs::write(
                sessions.join(format!("{name}.json")),
                serde_json::json!({ "session_id": name, "cwd": cwd }).to_string(),
            )
            .unwrap();
            fs::write(sessions.join(format!("{name}.jsonl")), b"").unwrap();
        };
        write("probe", &probe);
        write("real", &root.0.join("project"));
        fs::write(sessions.join("broken.json"), b"{").unwrap();

        remove_probe_sessions(&sessions, &probe);

        assert!(!sessions.join("probe.json").exists());
        assert!(!sessions.join("probe.jsonl").exists());
        assert!(sessions.join("real.json").exists());
        assert!(sessions.join("real.jsonl").exists());
        assert!(sessions.join("broken.json").exists());
    }

    #[test]
    #[cfg(unix)]
    fn probe_reads_a_cli_reply_and_cleans_its_session() {
        use std::os::unix::fs::PermissionsExt;
        let root = FixtureRoot::new();
        let probe = root.0.join("probe");
        let executable = root.0.join("kiro-cli");
        fs::write(
            &executable,
            b"#!/bin/sh\nprintf 'Estimated Usage | resets on 2027-01-01 | KIRO PRO\\n'\nprintf 'Credits (12.5 of 1000 covered in plan), 1.2%%\\n'\n",
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();

        let credits = probe_usage(
            &ProviderProcessSupervisor::default(),
            &executable,
            &probe,
            StdDuration::from_secs(10),
            &|| false,
        )
        .unwrap();

        assert_eq!(credits.used, 12.5);
        assert_eq!(credits.allowance, 1_000.0);
    }

    #[test]
    fn adapter_keeps_the_cached_quota_out_of_usage_and_skips_notifications() {
        let clock: Arc<dyn Clock> = Arc::new(FixedClock(now()));
        let credits = parse_usage_output(REPLY).unwrap();
        let adapter = KiroProviderObservationAdapter::fixture(Arc::clone(&clock), Ok(credits));
        let cached = ProviderPresentation::unavailable(CodingProvider::Kiro);

        let observation = adapter
            .refresh(&cached, &RefreshAttempt::test())
            .unwrap()
            .unwrap();
        assert!(matches!(
            observation.quota,
            ProviderSnapshot::Current { .. }
        ));
        assert_eq!(observation.usage, unavailable_periods());
        assert_eq!(observation.top_model_usage, None);

        assert_eq!(
            adapter
                .refresh(&cached, &RefreshAttempt::test_provider_notification())
                .unwrap(),
            None
        );

        let failing =
            KiroProviderObservationAdapter::fixture(clock, Err(RefreshFailure::SourceUnavailable));
        assert_eq!(
            failing.refresh(&cached, &RefreshAttempt::test()),
            Err(RefreshFailure::SourceUnavailable)
        );
    }
}
