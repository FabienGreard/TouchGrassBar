//! Claude quota observation through the installed Claude Code CLI.
//!
//! The provider runs `/usage` in a private terminal, reduces the response to
//! the two supported quota lanes, and discards the terminal output.

mod cli_probe;
mod pricing;
mod usage;

pub(crate) use usage::{
    USAGE_INDEX_SCHEMA_MODULE, USAGE_INDEX_SCHEMA_VERSION, load_daily_usage_history,
    prepare_database as prepare_usage_database, usage_index_schema_version,
};

pub(super) fn current_pricing_basis() -> Option<&'static str> {
    pricing::catalog().map(pricing::PricingCatalog::basis)
}

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration as StdDuration,
};

use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use super::accounts::{self, Reading};
use super::registry::resolve_provider_executable;
use super::{ProviderCorrection, ProviderObservation, ProviderObservationAdapter};
use crate::daily_usage_aggregate::preserve_best_known_costs;
use crate::providers::process::ProviderProcessSupervisor;
use crate::sanitized::{
    Clock, CodingProvider, ProviderPresentation, ProviderSnapshot, QuotaLane, RefreshAttempt,
    RefreshFailure, TopModelUsage, UsagePeriods,
};

#[cfg(debug_assertions)]
fn debug_event(event: &str) {
    eprintln!("[TouchGrassBar][claude-quota] {event}");
}

#[cfg(not(debug_assertions))]
fn debug_event(_event: &str) {}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ClaudeRateLimitWindow {
    resets_at: i64,
    used_percentage: f64,
}

impl ClaudeRateLimitWindow {
    fn validate(self, now: OffsetDateTime) -> Result<Self, ()> {
        let reset_at = OffsetDateTime::from_unix_timestamp(self.resets_at).map_err(|_| ())?;
        (self.used_percentage.is_finite()
            && (0.0..=100.0).contains(&self.used_percentage)
            && reset_at > now)
            .then_some(self)
            .ok_or(())
    }

    fn sanitized_lane(self, label: &str) -> Result<QuotaLane, ()> {
        let reset_at = OffsetDateTime::from_unix_timestamp(self.resets_at).map_err(|_| ())?;
        Ok(QuotaLane {
            label: label.to_owned(),
            unit: "percent".to_owned(),
            allowance: Some(100.0),
            remaining: Some(100.0 - self.used_percentage),
            reset_at: Some(reset_at.format(&Rfc3339).map_err(|_| ())?),
        })
    }
}

/// The quota windows one `/usage` reading could resolve.
///
/// A window is absent when the screen did not show it or this parser could not
/// read it. An absent window leaves its Quota Lane out instead of discarding
/// the window that was read, so one changed section cannot blank the provider.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct ClaudeQuotaObservation {
    observed_at: OffsetDateTime,
    five_hour: Option<ClaudeRateLimitWindow>,
    seven_day: Option<ClaudeRateLimitWindow>,
}

impl ClaudeQuotaObservation {
    /// Whether both supported windows were read. The probe waits for a complete
    /// reading and settles for a partial one only when it runs out of time.
    pub(super) fn is_complete(&self) -> bool {
        self.five_hour.is_some() && self.seven_day.is_some()
    }

    fn sanitized_snapshot(&self, now: OffsetDateTime) -> Result<ProviderSnapshot, ()> {
        if self.observed_at > now {
            return Err(());
        }
        let mut quota_lanes = Vec::new();
        for (window, label) in [
            (self.five_hour, "5-hour limit"),
            (self.seven_day, "Weekly limit"),
        ] {
            let Some(window) = window else {
                continue;
            };
            quota_lanes.push(window.validate(now)?.sanitized_lane(label)?);
        }
        if quota_lanes.is_empty() {
            return Err(());
        }
        Ok(ProviderSnapshot::Current {
            provider: CodingProvider::Claude,
            observed_at: self.observed_at.format(&Rfc3339).map_err(|_| ())?,
            quota_lanes,
        })
    }
}

pub(crate) struct ClaudeProviderObservationAdapter {
    clock: Arc<dyn Clock>,
    database_path: Option<PathBuf>,
    processes: ProviderProcessSupervisor,
    #[cfg(test)]
    fixture: Option<ClaudeQuotaObservation>,
    #[cfg(test)]
    fixture_failure: Option<RefreshFailure>,
    #[cfg(test)]
    fixture_usage: Option<crate::sanitized::UsagePeriods>,
    #[cfg(test)]
    fixture_correction: Option<ProviderCorrection>,
}

impl ClaudeProviderObservationAdapter {
    pub(crate) fn production(
        clock: Arc<dyn Clock>,
        database_path: Option<PathBuf>,
        processes: ProviderProcessSupervisor,
    ) -> Self {
        Self {
            clock,
            database_path,
            processes,
            #[cfg(test)]
            fixture: None,
            #[cfg(test)]
            fixture_failure: None,
            #[cfg(test)]
            fixture_usage: None,
            #[cfg(test)]
            fixture_correction: None,
        }
    }

    #[cfg(test)]
    pub(super) fn fixture(
        clock: Arc<dyn Clock>,
        observation: ClaudeQuotaObservation,
        processes: ProviderProcessSupervisor,
    ) -> Self {
        Self {
            clock,
            database_path: None,
            processes,
            fixture: Some(observation),
            fixture_failure: None,
            fixture_usage: None,
            fixture_correction: None,
        }
    }

    #[cfg(test)]
    fn fixture_with_usage(
        clock: Arc<dyn Clock>,
        observation: Result<ClaudeQuotaObservation, RefreshFailure>,
        fixture_usage: crate::sanitized::UsagePeriods,
    ) -> Self {
        let (fixture, fixture_failure) = match observation {
            Ok(observation) => (Some(observation), None),
            Err(failure) => (None, Some(failure)),
        };
        Self {
            clock,
            database_path: None,
            processes: ProviderProcessSupervisor::default(),
            fixture,
            fixture_failure,
            fixture_usage: Some(fixture_usage),
            fixture_correction: None,
        }
    }

    fn observe(
        &self,
        now: OffsetDateTime,
        attempt: &RefreshAttempt,
    ) -> Result<ProviderSnapshot, RefreshFailure> {
        #[cfg(test)]
        if let Some(failure) = self.fixture_failure {
            return Err(failure);
        }
        #[cfg(test)]
        if let Some(observation) = &self.fixture {
            return observation
                .sanitized_snapshot(now)
                .map_err(|_| RefreshFailure::SourceUnavailable);
        }
        let path = self
            .database_path
            .as_deref()
            .ok_or(RefreshFailure::SourceUnavailable)?;
        let executable = resolve_provider_executable(CodingProvider::Claude);
        accounts::refresh(path, CodingProvider::Claude, attempt, |account, bounded| {
            let executable = executable
                .as_deref()
                .ok_or(RefreshFailure::SourceUnavailable)?;
            let probe_directory = accounts::probe_directory(path, &account.root);
            if account.slot != 1 && !account.root.is_dir() {
                return Err(RefreshFailure::SourceUnavailable);
            }
            let observation = cli_probe::probe_usage(
                &self.processes,
                executable,
                &probe_directory,
                (account.slot != 1).then_some(account.root.as_path()),
                now,
                bounded.remaining()?,
                &|| bounded.is_cancelled(),
            )
            .map_err(|failure| match failure {
                cli_probe::ProbeFailure::Cancelled => RefreshFailure::Cancelled,
                cli_probe::ProbeFailure::Unavailable => RefreshFailure::SourceUnavailable,
            })?;
            let quota = observation
                .sanitized_snapshot(now)
                .map_err(|_| RefreshFailure::SourceUnavailable)?;
            Ok(Reading {
                quota,
                partial: !observation.is_complete(),
            })
        })?
        .ok_or(RefreshFailure::SourceUnavailable)
    }

    fn observe_usage(
        &self,
        now: OffsetDateTime,
    ) -> Option<(
        UsagePeriods,
        Option<TopModelUsage>,
        Option<ProviderCorrection>,
    )> {
        #[cfg(test)]
        if let Some(usage) = &self.fixture_usage {
            return Some((usage.clone(), None, self.fixture_correction));
        }

        usage::scan_local_usage(self.database_path.as_deref(), now)
            .as_ref()
            .map(|local| {
                (
                    usage::project_usage_periods(Some(local), now),
                    local.top_model_usage.clone(),
                    local.correction,
                )
            })
    }
}

impl ProviderObservationAdapter for ClaudeProviderObservationAdapter {
    fn provider(&self) -> CodingProvider {
        CodingProvider::Claude
    }

    fn refresh(
        &self,
        cached: &ProviderPresentation,
        attempt: &RefreshAttempt,
    ) -> Result<Option<ProviderObservation>, RefreshFailure> {
        let skip_quota = attempt.should_skip_claude_quota_probe();
        let scan_usage = !skip_quota || attempt.includes_local_usage_catch_up();
        if skip_quota && !scan_usage {
            debug_event("refresh_skipped reason=claude_irrelevant_sources");
            return Ok(None);
        }
        let now = self.clock.now();
        let projected_usage = if scan_usage {
            attempt.remaining()?;
            self.observe_usage(now)
        } else {
            None
        };
        let (mut usage, top_model_usage, correction) = projected_usage
            .map(|(usage, top_model_usage, correction)| {
                (
                    preserve_best_known_costs(usage, &cached.usage),
                    top_model_usage,
                    correction,
                )
            })
            .unwrap_or_else(|| (cached.usage.clone(), cached.top_model_usage.clone(), None));
        let mut quota_failed = false;
        let quota = if skip_quota {
            cached.quota.clone()
        } else {
            attempt.remaining()?;
            debug_event("cli_probe_started");
            match self.observe(now, attempt) {
                Ok(snapshot) => snapshot,
                Err(RefreshFailure::SourceUnavailable) => {
                    quota_failed = true;
                    cached.quota.clone()
                }
                Err(failure) => return Err(failure),
            }
        };
        super::mark_incomplete_accounts(
            self.database_path.as_deref(),
            CodingProvider::Claude,
            &mut usage,
        );
        if cached.quota == quota
            && cached.usage == usage
            && cached.top_model_usage == top_model_usage
            && correction.is_none()
        {
            if quota_failed {
                return Err(RefreshFailure::SourceUnavailable);
            }
            debug_event("refresh_unchanged");
            return Ok(None);
        }
        debug_event("refresh_loaded");
        Ok(Some(ProviderObservation {
            quota,
            usage,
            top_model_usage,
            correction,
        }))
    }
}

pub(super) fn debug_live_quota_report(
    probe_directory: &Path,
    now: OffsetDateTime,
) -> Result<String, ()> {
    let executable = resolve_provider_executable(CodingProvider::Claude).ok_or(())?;
    let processes = ProviderProcessSupervisor::default();
    let observation = cli_probe::probe_usage(
        &processes,
        &executable,
        probe_directory,
        None,
        now,
        StdDuration::from_secs(30),
        &|| false,
    )
    .map_err(|_| ())?;
    format_debug_quota_report(&observation, now)
}

pub(super) fn debug_usage_report(
    database_path: &Path,
    config_root: &Path,
    probe_directory: &Path,
    now: OffsetDateTime,
) -> Result<String, ()> {
    usage::debug_usage_report(database_path, config_root, probe_directory, now)
}

fn format_debug_quota_report(
    observation: &ClaudeQuotaObservation,
    now: OffsetDateTime,
) -> Result<String, ()> {
    let ProviderSnapshot::Current { quota_lanes, .. } = observation.sanitized_snapshot(now)? else {
        return Err(());
    };
    let mut report = format!(
        "[TouchGrassBar][claude-quota-report] availability={} observed_age_seconds={} lane_count={}",
        if observation.is_complete() {
            "current"
        } else {
            "current-partial"
        },
        (now - observation.observed_at).whole_seconds().max(0),
        quota_lanes.len()
    );
    for lane in &quota_lanes {
        let lane_name = match lane.label.as_str() {
            "5-hour limit" => "five_hour",
            "Weekly limit" => "seven_day",
            _ => return Err(()),
        };
        let remaining = lane.remaining.ok_or(())?;
        let reset_at = lane.reset_at.as_deref().ok_or(())?;
        let reset_at = OffsetDateTime::parse(reset_at, &Rfc3339).map_err(|_| ())?;
        report.push_str(&format!(
            "\n[TouchGrassBar][claude-quota-report] lane={lane_name} remaining_percent={remaining:.2} reset_in_seconds={}",
            (reset_at - now).whole_seconds().max(0)
        ));
    }
    Ok(report)
}

#[cfg(test)]
pub(super) fn fixture_observation(now: OffsetDateTime) -> ClaudeQuotaObservation {
    ClaudeQuotaObservation {
        observed_at: now,
        five_hour: Some(ClaudeRateLimitWindow {
            resets_at: (now + time::Duration::hours(2)).unix_timestamp(),
            used_percentage: 23.5,
        }),
        seven_day: Some(ClaudeRateLimitWindow {
            resets_at: (now + time::Duration::days(3)).unix_timestamp(),
            used_percentage: 41.25,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sanitized::{
        ApiEquivalentCostQuality, UsageCoverage, UsageEvidenceBasis, UsagePeriods, UsageScanStatus,
        UsageTotal,
    };

    struct FixedClock(OffsetDateTime);

    impl Clock for FixedClock {
        fn now(&self) -> OffsetDateTime {
            self.0
        }
    }

    fn fixture_usage(now: OffsetDateTime, observed_tokens: u64) -> UsagePeriods {
        let total = UsageTotal::Current {
            evidence_basis: UsageEvidenceBasis::LocallyDerived,
            coverage: UsageCoverage::Partial,
            observed_at: now.format(&Rfc3339).unwrap(),
            observed_tokens,
            api_equivalent_cost_usd: Some(1.25),
            trend_percent: None,
            trend_previous_tokens: None,
            api_equivalent_cost_basis: Some("anthropic-standard-test".to_owned()),
            api_equivalent_cost_quality: Some(ApiEquivalentCostQuality::LocalOnly),
            api_equivalent_cost_coverage_percent: None,
        };
        UsagePeriods {
            scan_status: UsageScanStatus::Complete,
            today_scan_status: UsageScanStatus::Complete,
            seven_day_scan_status: UsageScanStatus::Complete,
            thirty_day_scan_status: UsageScanStatus::Complete,
            today: total.clone(),
            seven_days: total.clone(),
            thirty_days: total,
        }
    }

    #[test]
    fn codex_provider_notification_does_not_refresh_claude() {
        let now = OffsetDateTime::UNIX_EPOCH + time::Duration::days(20_000);
        let adapter = ClaudeProviderObservationAdapter::fixture(
            Arc::new(FixedClock(now)),
            fixture_observation(now),
            ProviderProcessSupervisor::default(),
        );
        let cached = ProviderPresentation::unavailable(CodingProvider::Claude);

        assert_eq!(
            adapter
                .refresh(&cached, &RefreshAttempt::test_provider_notification())
                .unwrap(),
            None
        );
    }

    #[test]
    fn joined_codex_notification_and_local_usage_refresh_only_claude_usage() {
        let now = OffsetDateTime::UNIX_EPOCH + time::Duration::days(20_000);
        let expected_usage = fixture_usage(now, 321);
        let adapter = ClaudeProviderObservationAdapter::fixture_with_usage(
            Arc::new(FixedClock(now)),
            Ok(fixture_observation(now)),
            expected_usage.clone(),
        );
        let cached = ProviderPresentation::unavailable(CodingProvider::Claude);

        let observation = adapter
            .refresh(
                &cached,
                &RefreshAttempt::test_provider_notification_with_local_usage(),
            )
            .unwrap()
            .expect("local usage catch-up must publish Claude usage");

        assert_eq!(observation.quota, cached.quota);
        assert_eq!(observation.usage, expected_usage);
    }

    #[test]
    fn parser_correction_publishes_when_the_usage_snapshot_is_unchanged() {
        let now = OffsetDateTime::UNIX_EPOCH + time::Duration::days(20_000);
        let expected_usage = fixture_usage(now, 321);
        let quota_observation = fixture_observation(now);
        let mut adapter = ClaudeProviderObservationAdapter::fixture_with_usage(
            Arc::new(FixedClock(now)),
            Ok(quota_observation.clone()),
            expected_usage.clone(),
        );
        adapter.fixture_correction =
            Some(ProviderCorrection::ParserCorrection { source_revision: 2 });
        let mut cached = ProviderPresentation::unavailable(CodingProvider::Claude);
        cached.quota = quota_observation.sanitized_snapshot(now).unwrap();
        cached.usage = expected_usage;

        let observation = adapter
            .refresh(&cached, &RefreshAttempt::test())
            .unwrap()
            .expect("the correction marker must publish without a snapshot change");

        assert_eq!(observation.quota, cached.quota);
        assert_eq!(observation.usage, cached.usage);
        assert_eq!(
            observation.correction,
            Some(ProviderCorrection::ParserCorrection { source_revision: 2 })
        );
    }

    #[test]
    fn incomplete_usage_refresh_keeps_the_last_valid_cost() {
        let now = OffsetDateTime::UNIX_EPOCH + time::Duration::days(20_000);
        let mut cached = ProviderPresentation::unavailable(CodingProvider::Claude);
        cached.usage = fixture_usage(now, 321);
        let mut incomplete = fixture_usage(now, 321);
        incomplete.scan_status = UsageScanStatus::Indexing;
        incomplete.today_scan_status = UsageScanStatus::Indexing;
        incomplete.seven_day_scan_status = UsageScanStatus::Indexing;
        incomplete.thirty_day_scan_status = UsageScanStatus::Indexing;
        for total in [
            &mut incomplete.today,
            &mut incomplete.seven_days,
            &mut incomplete.thirty_days,
        ] {
            let UsageTotal::Current {
                api_equivalent_cost_usd,
                api_equivalent_cost_basis,
                api_equivalent_cost_quality,
                api_equivalent_cost_coverage_percent,
                ..
            } = total
            else {
                panic!("fixture usage must be current");
            };
            *api_equivalent_cost_usd = None;
            *api_equivalent_cost_basis = None;
            *api_equivalent_cost_quality = None;
            *api_equivalent_cost_coverage_percent = None;
        }
        let adapter = ClaudeProviderObservationAdapter::fixture_with_usage(
            Arc::new(FixedClock(now)),
            Ok(fixture_observation(now)),
            incomplete,
        );

        let observation = adapter
            .refresh(&cached, &RefreshAttempt::test())
            .unwrap()
            .expect("incomplete Claude evidence must publish");

        for total in [
            observation.usage.today,
            observation.usage.seven_days,
            observation.usage.thirty_days,
        ] {
            let UsageTotal::Current {
                api_equivalent_cost_usd,
                ..
            } = total
            else {
                panic!("fixture usage must remain current");
            };
            assert_eq!(api_equivalent_cost_usd, Some(1.25));
        }
    }

    #[test]
    fn incomplete_usage_refresh_models_a_carried_cost_when_tokens_change() {
        let now = OffsetDateTime::UNIX_EPOCH + time::Duration::days(20_000);
        let mut cached = ProviderPresentation::unavailable(CodingProvider::Claude);
        cached.usage = fixture_usage(now, 321);
        let mut incomplete = fixture_usage(now, 642);
        incomplete.scan_status = UsageScanStatus::Indexing;
        incomplete.today_scan_status = UsageScanStatus::Indexing;
        incomplete.seven_day_scan_status = UsageScanStatus::Indexing;
        incomplete.thirty_day_scan_status = UsageScanStatus::Indexing;
        for total in [
            &mut incomplete.today,
            &mut incomplete.seven_days,
            &mut incomplete.thirty_days,
        ] {
            let UsageTotal::Current {
                api_equivalent_cost_usd,
                api_equivalent_cost_basis,
                api_equivalent_cost_quality,
                api_equivalent_cost_coverage_percent,
                ..
            } = total
            else {
                panic!("fixture usage must be current");
            };
            *api_equivalent_cost_usd = None;
            *api_equivalent_cost_basis = None;
            *api_equivalent_cost_quality = None;
            *api_equivalent_cost_coverage_percent = None;
        }
        let adapter = ClaudeProviderObservationAdapter::fixture_with_usage(
            Arc::new(FixedClock(now)),
            Ok(fixture_observation(now)),
            incomplete,
        );

        let observation = adapter
            .refresh(&cached, &RefreshAttempt::test())
            .unwrap()
            .expect("incomplete Claude evidence must publish");

        for total in [
            observation.usage.today,
            observation.usage.seven_days,
            observation.usage.thirty_days,
        ] {
            let UsageTotal::Current {
                api_equivalent_cost_usd,
                api_equivalent_cost_quality,
                api_equivalent_cost_coverage_percent,
                ..
            } = total
            else {
                panic!("fixture usage must remain current");
            };
            assert_eq!(api_equivalent_cost_usd, Some(2.5));
            assert_eq!(
                api_equivalent_cost_quality,
                Some(ApiEquivalentCostQuality::Modeled)
            );
            assert_eq!(api_equivalent_cost_coverage_percent, Some(50.0));
        }
    }

    #[test]
    fn quota_failure_does_not_block_a_claude_usage_update() {
        let now = OffsetDateTime::UNIX_EPOCH + time::Duration::days(20_000);
        let expected_usage = fixture_usage(now, 654);
        let adapter = ClaudeProviderObservationAdapter::fixture_with_usage(
            Arc::new(FixedClock(now)),
            Err(RefreshFailure::SourceUnavailable),
            expected_usage.clone(),
        );
        let cached = ProviderPresentation::unavailable(CodingProvider::Claude);

        let observation = adapter
            .refresh(&cached, &RefreshAttempt::test())
            .unwrap()
            .expect("usage must publish when the independent quota probe fails");

        assert_eq!(observation.quota, cached.quota);
        assert_eq!(observation.usage, expected_usage);
    }

    #[test]
    fn invalid_quota_does_not_block_a_claude_usage_update() {
        let now = OffsetDateTime::UNIX_EPOCH + time::Duration::days(20_000);
        let expected_usage = fixture_usage(now, 777);
        let mut invalid_quota = fixture_observation(now);
        invalid_quota.five_hour.as_mut().unwrap().used_percentage = 101.0;
        let adapter = ClaudeProviderObservationAdapter::fixture_with_usage(
            Arc::new(FixedClock(now)),
            Ok(invalid_quota),
            expected_usage.clone(),
        );
        let cached = ProviderPresentation::unavailable(CodingProvider::Claude);

        let observation = adapter
            .refresh(&cached, &RefreshAttempt::test())
            .unwrap()
            .expect("usage must publish when the independent quota result is invalid");

        assert_eq!(observation.quota, cached.quota);
        assert_eq!(observation.usage, expected_usage);
    }
}
