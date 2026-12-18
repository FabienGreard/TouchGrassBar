//! Bounded chart projections from the same daily evidence used by the usage totals.
//! No provider content, private model names, paths, or inferred hourly distribution crosses IPC.
use crate::daily_usage_aggregate::{align_window_price, combine_total};
use crate::providers::{self, CodingProvider, ProviderDailyUsage};
use crate::sanitized::{ProviderPresentation, TopModelUsage, UsagePeriods, UsageTotal};
use rusqlite::Connection;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use time::{Date, Duration, OffsetDateTime, UtcOffset};

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageHistory {
    #[schemars(length(min = 10, max = 10))]
    pub today: String,
    #[schemars(length(max = 3))]
    pub scopes: Vec<UsageHistoryScope>,
    // Only the panel uses these values. Rebuild them from the account registry
    // on open. The cached provider totals still cover all recorded work for sync.
    #[serde(skip)]
    pub(crate) connected_periods: BTreeMap<CodingProvider, UsagePeriods>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageHistoryScope {
    /// None is the combined projection of visible, enabled providers.
    pub provider: Option<CodingProvider>,
    #[schemars(length(max = 30))]
    pub days: Vec<UsageHistoryDay>,
    pub top_models: UsageHistoryModels,
    #[schemars(length(max = 24))]
    pub hours: Vec<UsageHistoryHour>,
    pub hourly_matches_total: bool,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageHistoryDay {
    #[schemars(length(min = 10, max = 10))]
    pub day: String,
    pub total: UsageTotal,
    pub top_model_usage: Option<TopModelUsage>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageHistoryModels {
    pub today: Option<TopModelUsage>,
    pub seven_days: Option<TopModelUsage>,
    pub thirty_days: Option<TopModelUsage>,
}

#[derive(Clone, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageHistoryHour {
    #[schemars(range(min = 0, max = 23))]
    pub hour: u8,
    pub total: UsageTotal,
    pub top_model_usage: Option<TopModelUsage>,
}

#[derive(Default)]
pub(crate) struct ProviderHistoryDetail {
    pub connected_periods: BTreeMap<CodingProvider, UsagePeriods>,
    pub models: Vec<ModelDay>,
    pub hours: Vec<HourPart>,
}

pub(crate) struct HourPart {
    pub provider: CodingProvider,
    pub hour: u8,
    pub key: String,
    pub display: Option<String>,
    pub tokens: u64,
    pub cost: Option<f64>,
    pub priced_tokens: u64,
    pub modeled: bool,
    pub complete: bool,
    pub observed_at: OffsetDateTime,
    pub basis: Option<String>,
}

/// Internal only: preserve separate unknown models while finding the winner.
pub(crate) struct ModelDay {
    pub provider: CodingProvider,
    pub day: Date,
    pub key: String,
    pub display: Option<String>,
    pub tokens: u64,
}

pub(crate) fn load(
    connection: &Connection,
    now: OffsetDateTime,
    providers: &[ProviderPresentation],
    enabled: &BTreeSet<CodingProvider>,
) -> Result<UsageHistory, ()> {
    let today = now.to_offset(UtcOffset::UTC).date();
    // Resolve both providers, their account selections and the chart data on
    // one read snapshot. Settings may change while this query runs.
    let _snapshot = connection
        .is_autocommit()
        .then(|| connection.unchecked_transaction())
        .transpose()
        .map_err(|_| ())?;
    let (mut daily, detail) = providers::load_chart_history(connection, now, today)?;
    // The retained ledger covers all accounts. Even equal token counts cannot
    // establish the same scope after a folder disconnects.
    if enabled.contains(&CodingProvider::Codex)
        && !detail
            .connected_periods
            .contains_key(&CodingProvider::Codex)
    {
        crate::usage_sync::restore_codex_chart_estimates(connection, now, &mut daily);
    }
    Ok(project_chart(now, providers, enabled, &daily, detail))
}

pub(crate) fn load_for_panel(
    connection: &Connection,
    now: OffsetDateTime,
    providers: &[ProviderPresentation],
    enabled: &BTreeSet<CodingProvider>,
) -> Option<UsageHistory> {
    match load(connection, now, providers, enabled) {
        Ok(history) => (!history.connected_periods.is_empty()
            || history.scopes.iter().any(|scope| {
                scope
                    .days
                    .iter()
                    .any(|day| observed_tokens(&day.total).is_some())
            }))
        .then_some(history),
        Err(()) => {
            // When the index cannot be read, never substitute all-account totals
            // for a filtered chart. Unaffected providers can keep their cache.
            let connected_periods: BTreeMap<_, _> = enabled
                .iter()
                .copied()
                .filter(|&provider| {
                    !providers::accounts::connected_chart_roots(connection, provider)
                        .is_ok_and(|roots| roots.is_none())
                })
                .map(|provider| (provider, crate::sanitized::unavailable_periods()))
                .collect();
            (!connected_periods.is_empty()).then(|| UsageHistory {
                today: now.to_offset(UtcOffset::UTC).date().to_string(),
                scopes: vec![],
                connected_periods,
            })
        }
    }
}

impl UsageHistory {
    pub(crate) fn align_window_prices(&mut self, providers: &mut [ProviderPresentation]) {
        for p in providers {
            let Some(scope) = self
                .scopes
                .iter()
                .find(|scope| scope.provider == Some(p.provider))
            else {
                continue;
            };
            let usage = self
                .connected_periods
                .get_mut(&p.provider)
                .unwrap_or(&mut p.usage);
            let days = scope.days.iter().rev().map(|day| &day.total);
            align_window_price(&mut usage.seven_days, days.clone().take(7));
            align_window_price(&mut usage.thirty_days, days.take(30));
        }
    }

    pub(crate) fn apply_to_panel(&self, providers: &mut [ProviderPresentation]) {
        for p in providers {
            if let Some(periods) = self.connected_periods.get(&p.provider) {
                apply_connected_periods(&mut p.usage, periods);
                p.top_model_usage = self
                    .scopes
                    .iter()
                    .find(|scope| scope.provider == Some(p.provider))
                    .and_then(|scope| scope.top_models.today.clone());
            }
        }
    }
}

// Indexed rows cannot show files that the scanner has yet to discover.
// Keep live indexing flags for both the panel and the hourly zero check.
fn apply_connected_periods(usage: &mut UsagePeriods, connected: &UsagePeriods) {
    use crate::sanitized::UsageScanStatus::{Complete, Indexing};
    let mut filtered = connected.clone();
    for (status, live) in [
        (&mut filtered.scan_status, usage.scan_status),
        (&mut filtered.today_scan_status, usage.today_scan_status),
        (
            &mut filtered.seven_day_scan_status,
            usage.seven_day_scan_status,
        ),
        (
            &mut filtered.thirty_day_scan_status,
            usage.thirty_day_scan_status,
        ),
    ] {
        if *status == Complete && live == Indexing {
            *status = Indexing;
        }
    }
    *usage = filtered;
}

fn project_chart(
    now: OffsetDateTime,
    providers: &[ProviderPresentation],
    enabled: &BTreeSet<CodingProvider>,
    daily: &[ProviderDailyUsage],
    detail: ProviderHistoryDetail,
) -> UsageHistory {
    let today = now.to_offset(UtcOffset::UTC).date();
    let mut visible = std::borrow::Cow::Borrowed(providers);
    if !detail.connected_periods.is_empty() {
        for p in visible.to_mut() {
            if let Some(periods) = detail.connected_periods.get(&p.provider) {
                apply_connected_periods(&mut p.usage, periods);
            }
        }
    }
    let mut history = project(today, &visible, enabled, daily, &detail.models);
    project_hours(&mut history, now, &visible, &detail.hours);
    history.connected_periods = detail.connected_periods;
    history
}

fn project(
    today: Date,
    providers: &[ProviderPresentation],
    enabled: &BTreeSet<CodingProvider>,
    daily: &[ProviderDailyUsage],
    models: &[ModelDay],
) -> UsageHistory {
    let visible: Vec<_> = providers
        .iter()
        .filter(|p| p.provider.tracks_tokens() && enabled.contains(&p.provider) && p.is_visible())
        .collect();
    // A cached total for today takes priority over persisted daily evidence.
    let mut by_day = BTreeMap::<_, Vec<&ModelDay>>::new();
    for row in daily {
        if row.day != today && observed_tokens(&row.total).is_some() {
            by_day.entry((row.provider, row.day)).or_default();
        }
    }
    for p in &visible {
        if observed_tokens(&p.usage.today).is_some() {
            by_day.entry((p.provider, today)).or_default();
        }
    }
    for model in models {
        if let Some(bucket) = by_day.get_mut(&(model.provider, model.day)) {
            bucket.push(model);
        }
    }
    let mut scopes = Vec::new();
    for provider in std::iter::once(None).chain(visible.iter().map(|p| Some(p.provider))) {
        let included: Vec<_> = visible
            .iter()
            .copied()
            .filter(|p| provider.is_none_or(|id| id == p.provider))
            .collect();
        let top = |start: Date, end: Date| {
            let rows = included.iter().flat_map(|p| {
                by_day
                    .range((p.provider, start)..=(p.provider, end))
                    .flat_map(|(_, rows)| rows)
            });
            providers::select_top_model_usage(
                rows.map(|m| ((m.provider, m.key.as_str()), m.display.as_deref(), m.tokens)),
            )
        };
        let days: Vec<_> = (0..30)
            .rev()
            .map(|ago| {
                let day = today - Duration::days(ago);
                let totals: Vec<_> = included
                    .iter()
                    .map(|p| {
                        // Use the published current-day total, including retained evidence.
                        if day == today {
                            &p.usage.today
                        } else {
                            daily
                                .iter()
                                .find(|d| d.day == day && d.provider == p.provider)
                                .map_or(&UsageTotal::Unavailable, |d| &d.total)
                        }
                    })
                    .collect();
                UsageHistoryDay {
                    day: day.to_string(),
                    total: combine_total(&totals),
                    top_model_usage: top(day, day),
                }
            })
            .collect();
        scopes.push(UsageHistoryScope {
            provider,
            hours: Vec::new(),
            hourly_matches_total: false,
            top_models: UsageHistoryModels {
                today: days.last().and_then(|day| day.top_model_usage.clone()),
                seven_days: top(today - Duration::days(6), today),
                thirty_days: top(today - Duration::days(29), today),
            },
            days,
        });
    }
    UsageHistory {
        today: today.to_string(),
        scopes,
        connected_periods: BTreeMap::new(),
    }
}

pub(crate) fn validate(history: &UsageHistory) -> Result<(), &'static str> {
    let parse_day = |day: &str| {
        Date::parse(
            day,
            &time::macros::format_description!("[year]-[month]-[day]"),
        )
        .map_err(|_| "native history unavailable")
    };
    let today = parse_day(&history.today)?;
    if history.scopes.len() > 3 {
        return Err("native history unavailable");
    }
    let mut seen = BTreeSet::new();
    for scope in &history.scopes {
        if !seen.insert(scope.provider) || scope.days.len() != 30 {
            return Err("native history unavailable");
        }
        if scope.hours.len() > 24 {
            return Err("native history unavailable");
        }
        for (index, hour) in scope.hours.iter().enumerate() {
            if hour.hour as usize != index {
                return Err("native history unavailable");
            }
            crate::sanitized::validate_usage_total(&hour.total)?;
            crate::sanitized::validate_top_model_usage(hour.top_model_usage.as_ref())?;
        }
        for (index, day) in scope.days.iter().enumerate() {
            if parse_day(&day.day)? != today - Duration::days(29 - index as i64) {
                return Err("native history unavailable");
            }
            crate::sanitized::validate_usage_total(&day.total)?;
            crate::sanitized::validate_top_model_usage(day.top_model_usage.as_ref())?;
        }
        for model in [
            &scope.top_models.today,
            &scope.top_models.seven_days,
            &scope.top_models.thirty_days,
        ] {
            crate::sanitized::validate_top_model_usage(model.as_ref())?;
        }
    }
    Ok(())
}

fn observed_tokens(total: &UsageTotal) -> Option<u64> {
    match total {
        UsageTotal::Current {
            observed_tokens, ..
        }
        | UsageTotal::Stale {
            observed_tokens, ..
        } => Some(*observed_tokens),
        UsageTotal::Unavailable => None,
    }
}

fn project_hours(
    history: &mut UsageHistory,
    now: OffsetDateTime,
    providers: &[ProviderPresentation],
    rows: &[HourPart],
) {
    use crate::sanitized::{
        ApiEquivalentCostQuality, UsageCoverage, UsageEvidenceBasis, UsageScanStatus,
    };
    let now = now.to_offset(UtcOffset::UTC);
    let visible: BTreeSet<_> = history.scopes.iter().filter_map(|s| s.provider).collect();
    for scope in &mut history.scopes {
        let included: Vec<_> = providers
            .iter()
            .filter(|p| {
                visible.contains(&p.provider) && scope.provider.is_none_or(|id| id == p.provider)
            })
            .collect();
        let mut by_hour = vec![Vec::new(); usize::from(now.hour()) + 1];
        for row in rows {
            if row.hour <= now.hour()
                && row.observed_at <= now
                && included.iter().any(|p| {
                    p.provider == row.provider && observed_tokens(&p.usage.today).is_some()
                })
            {
                by_hour[usize::from(row.hour)].push(row);
            }
        }
        let all_tokens = by_hour
            .iter()
            .flatten()
            .try_fold(0u64, |sum, r| sum.checked_add(r.tokens));
        let daily_tokens = scope.days.last().and_then(|d| observed_tokens(&d.total));
        scope.hourly_matches_total = daily_tokens.is_some() && all_tokens == daily_tokens;
        // Absence proves zero only after the local scan is complete and its hourly total reconciles.
        let zero_known = scope.hourly_matches_total
            && included
                .iter()
                .all(|p| p.usage.today_scan_status == UsageScanStatus::Complete);
        scope.hours = (0..=now.hour())
            .map(|hour| {
                let parts = &by_hour[usize::from(hour)];
                let top_model_usage = providers::select_top_model_usage(
                    parts
                        .iter()
                        .map(|r| ((r.provider, r.key.as_str()), r.display.as_deref(), r.tokens)),
                );
                let tokens = parts
                    .iter()
                    .try_fold(0u64, |sum, r| sum.checked_add(r.tokens));
                let priced = parts
                    .iter()
                    .try_fold(0u64, |sum, r| sum.checked_add(r.priced_tokens));
                let total = match (tokens, priced) {
                    (Some(observed_tokens), Some(priced)) if !parts.is_empty() || zero_known => {
                        let modeled = priced < observed_tokens || parts.iter().any(|r| r.modeled);
                        let has_price = parts.iter().any(|r| r.cost.is_some())
                            || (zero_known && observed_tokens == 0);
                        let cost = parts.iter().filter_map(|r| r.cost).sum::<f64>();
                        let basis = parts
                            .iter()
                            .filter_map(|r| r.basis.as_deref())
                            .collect::<BTreeSet<_>>()
                            .into_iter()
                            .collect::<Vec<_>>()
                            .join(" + ");
                        let basis = if basis.is_empty() && zero_known {
                            included
                                .iter()
                                .filter_map(|p| providers::current_pricing_basis(p.provider))
                                .collect::<BTreeSet<_>>()
                                .into_iter()
                                .collect::<Vec<_>>()
                                .join(" + ")
                        } else {
                            basis
                        };
                        let has_price = has_price && !basis.is_empty();
                        let latest = parts
                            .iter()
                            .map(|r| r.observed_at)
                            .max()
                            .or_else(|| {
                                included
                                    .iter()
                                    .filter_map(|p| match &p.usage.today {
                                        UsageTotal::Current { observed_at, .. }
                                        | UsageTotal::Stale { observed_at, .. } => {
                                            OffsetDateTime::parse(
                                                observed_at,
                                                &time::format_description::well_known::Rfc3339,
                                            )
                                            .ok()
                                        }
                                        UsageTotal::Unavailable => None,
                                    })
                                    .max()
                            })
                            .unwrap_or(now.date().midnight().assume_utc());
                        let total = UsageTotal::Current {
                            evidence_basis: UsageEvidenceBasis::LocallyDerived,
                            coverage: if zero_known && parts.iter().all(|r| r.complete) {
                                UsageCoverage::Complete
                            } else {
                                UsageCoverage::Partial
                            },
                            observed_at: latest
                                .format(&time::format_description::well_known::Rfc3339)
                                .unwrap_or_default(),
                            observed_tokens,
                            api_equivalent_cost_usd: (has_price && cost.is_finite())
                                .then_some(cost),
                            api_equivalent_cost_basis: has_price.then_some(basis),
                            api_equivalent_cost_quality: has_price.then_some(if modeled {
                                ApiEquivalentCostQuality::Modeled
                            } else {
                                ApiEquivalentCostQuality::LocalOnly
                            }),
                            api_equivalent_cost_coverage_percent: (has_price && modeled).then_some(
                                if observed_tokens == 0 {
                                    100.0
                                } else {
                                    (priced as f64 / observed_tokens as f64 * 100.0)
                                        .clamp(0.0, 100.0)
                                },
                            ),
                            trend_percent: None,
                            trend_previous_tokens: None,
                        };
                        total.transition_at(now).0
                    }
                    _ => UsageTotal::Unavailable,
                };
                UsageHistoryHour {
                    hour,
                    total,
                    top_model_usage,
                }
            })
            .collect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sanitized::UsageScanStatus;
    use time::macros::datetime;

    fn total(tokens: u64) -> UsageTotal {
        serde_json::from_value(serde_json::json!({"availability":"current","evidenceBasis":"locally-derived","coverage":"complete","observedAt":"2026-09-11T12:00:00Z","observedTokens":tokens,"apiEquivalentCostUsd":null})).unwrap()
    }
    fn provider(id: CodingProvider, tokens: u64) -> ProviderPresentation {
        let mut p = ProviderPresentation::unavailable(id);
        p.usage.today = total(tokens);
        p.usage.today_scan_status = UsageScanStatus::Complete;
        p
    }
    fn part(provider: CodingProvider, hour: u8, tokens: u64) -> HourPart {
        HourPart {
            provider,
            hour,
            tokens,
            key: "known".into(),
            display: Some("Model".into()),
            cost: Some(tokens as f64 / 100.0),
            priced_tokens: tokens,
            modeled: false,
            complete: true,
            observed_at: datetime!(2026-09-11 12:00 UTC),
            basis: providers::current_pricing_basis(provider).map(str::to_owned),
        }
    }
    #[test]
    fn chart_windows_sum_daily_prices_without_repricing_unpriced_days_or_losing_trends() {
        let now = datetime!(2026-09-11 12:00 UTC);
        let id = CodingProvider::Codex;
        let priced = |n, usd: f64| {
            let mut t = total(n);
            if let UsageTotal::Current {
                api_equivalent_cost_usd,
                api_equivalent_cost_basis,
                api_equivalent_cost_quality,
                trend_percent,
                ..
            } = &mut t
            {
                *api_equivalent_cost_usd = Some(usd);
                *api_equivalent_cost_basis = Some("catalog".into());
                *api_equivalent_cost_quality =
                    Some(crate::sanitized::ApiEquivalentCostQuality::LocalOnly);
                *trend_percent = Some(15.);
            }
            t
        };
        let mut p = provider(id, 100);
        p.usage.today = priced(100, 1.0000006);
        p.usage.seven_days = priced(200, 8.);
        p.usage.thirty_days = priced(400, 16.);
        let daily =
            [(1, priced(100, 2.0000006)), (9, total(200))].map(|(ago, total)| ProviderDailyUsage {
                provider: id,
                day: now.date() - Duration::days(ago),
                total,
                correction: None,
            });
        let mut providers = [p];
        let mut history = project_chart(
            now,
            &providers,
            &BTreeSet::from([id]),
            &daily,
            ProviderHistoryDetail::default(),
        );
        history.align_window_prices(&mut providers);
        let usage = &providers[0].usage;
        assert_eq!(usage.seven_days, priced(200, 3.000002));
        assert!(matches!(
            usage.thirty_days,
            UsageTotal::Current {
                observed_tokens: 400,
                api_equivalent_cost_usd: Some(3.000002),
                api_equivalent_cost_coverage_percent: Some(50.),
                trend_percent: Some(15.),
                ..
            }
        ));
        // The last activity can be older than the refresh interval.
        // Price matching daily totals without changing their freshness.
        let later = now + Duration::days(1);
        providers[0].usage.seven_days = priced(200, 8.).transition_at(later).0;
        history.align_window_prices(&mut providers);
        assert_eq!(
            providers[0].usage.seven_days,
            priced(200, 3.000002).transition_at(later).0
        );
        assert!(matches!(
            providers[0].usage.seven_days,
            UsageTotal::Stale { .. }
        ));
        // A disconnected view cannot replace the retained, all-account price.
        providers[0].usage.thirty_days = priced(500, 20.);
        history
            .connected_periods
            .insert(id, providers[0].usage.clone());
        history.align_window_prices(&mut providers);
        assert_eq!(providers[0].usage.thirty_days, priced(500, 20.));
        assert_eq!(history.connected_periods[&id].thirty_days, priced(500, 20.));
    }

    #[test]
    fn connected_chart_uses_the_same_totals_for_hours_days_and_both_providers() {
        let now = datetime!(2026-09-11 12:00 UTC);
        let codex = CodingProvider::Codex;
        let claude = CodingProvider::Claude;
        let uploads = [provider(codex, 160), provider(claude, 170)];
        let enabled = BTreeSet::from([codex, claude]);
        let detail = ProviderHistoryDetail {
            connected_periods: BTreeMap::from([
                (codex, provider(codex, 140).usage),
                (claude, provider(claude, 130).usage),
            ]),
            hours: vec![part(codex, 1, 140), part(claude, 1, 130)],
            ..Default::default()
        };
        let history = project_chart(now, &uploads, &enabled, &[], detail);
        for (scope, tokens) in history.scopes.iter().zip([270, 140, 130]) {
            assert_eq!(
                observed_tokens(&scope.days.last().unwrap().total),
                Some(tokens)
            );
            assert_eq!(observed_tokens(&scope.hours[1].total), Some(tokens));
            assert!(scope.hourly_matches_total);
        }
        assert_eq!(uploads[0].usage.today, total(160));
        assert_eq!(uploads[1].usage.today, total(170));
    }

    #[test]
    fn connected_chart_keeps_active_scan_status_and_unknown_hours() {
        use UsageScanStatus::{Complete, Indexing};
        let now = datetime!(2026-09-11 12:00 UTC);
        for id in [CodingProvider::Codex, CodingProvider::Claude] {
            let mut uploads = [provider(id, 160)];
            let live = &mut uploads[0].usage;
            live.scan_status = Indexing;
            live.today_scan_status = Indexing;
            live.seven_day_scan_status = Complete;
            live.thirty_day_scan_status = Indexing;
            let filtered = UsagePeriods {
                scan_status: Complete,
                seven_day_scan_status: Complete,
                thirty_day_scan_status: Complete,
                ..provider(id, 140).usage
            };
            for connected in [true, false] {
                let periods = if connected {
                    filtered.clone()
                } else {
                    crate::sanitized::unavailable_periods()
                };
                let detail = ProviderHistoryDetail {
                    connected_periods: BTreeMap::from([(id, periods)]),
                    hours: vec![part(id, 1, 140)],
                    ..Default::default()
                };
                let history = project_chart(now, &uploads, &BTreeSet::from([id]), &[], detail);
                let mut panel = uploads.clone();
                history.apply_to_panel(&mut panel);
                let usage = &panel[0].usage;
                if connected {
                    assert_eq!(usage.scan_status, Indexing);
                    assert_eq!(usage.today_scan_status, Indexing);
                    assert_eq!(usage.seven_day_scan_status, Complete);
                    assert_eq!(usage.thirty_day_scan_status, Indexing);
                    assert_eq!(usage.today, total(140));
                    assert_eq!(history.scopes[0].hours[0].total, UsageTotal::Unavailable);
                } else {
                    assert_eq!(*usage, crate::sanitized::unavailable_periods());
                }
            }
        }
    }

    #[test]
    fn hourly_projection_keeps_missing_detail_unknown_and_reconciles_known_zeros() {
        let now = datetime!(2026-09-11 12:00 UTC);
        let providers = vec![
            provider(CodingProvider::Codex, 200),
            provider(CodingProvider::Claude, 100),
        ];
        let enabled = BTreeSet::from([CodingProvider::Codex, CodingProvider::Claude]);
        let mut history = project(now.date(), &providers, &enabled, &[], &[]);
        let mut rows = vec![
            part(CodingProvider::Codex, 9, 150),
            part(CodingProvider::Claude, 10, 100),
        ];
        project_hours(&mut history, now, &providers, &rows);
        assert_eq!(history.scopes[0].hours.len(), 13);
        assert!(!history.scopes[0].hourly_matches_total);
        assert!(matches!(
            history.scopes[0].hours[0].total,
            UsageTotal::Unavailable
        ));
        assert_eq!(
            observed_tokens(&history.scopes[0].hours[9].total),
            Some(150)
        );
        rows.push(part(CodingProvider::Codex, 10, 50));
        project_hours(&mut history, now, &providers, &rows);
        assert!(history.scopes[0].hourly_matches_total);
        assert_eq!(observed_tokens(&history.scopes[0].hours[0].total), Some(0));
        assert_eq!(
            observed_tokens(&history.scopes[0].hours[10].total),
            Some(150)
        );
        validate(&history).unwrap();
        let previous = history.clone();
        project_hours(&mut history, now + Duration::seconds(1), &providers, &rows);
        assert_eq!(
            previous, history,
            "status-only commits must not change zero-bucket timestamps"
        );
        let serialized = serde_json::to_string(&history).unwrap();
        assert!(!serialized.contains("known"));
        assert!(!serialized.contains("path"));
    }
    #[test]
    fn model_winners_use_the_full_period_and_disabled_providers_are_excluded() {
        let now = datetime!(2026-09-11 12:00 UTC);
        let providers = vec![
            provider(CodingProvider::Codex, 200),
            provider(CodingProvider::Claude, 1000),
        ];
        let enabled = BTreeSet::from([CodingProvider::Codex]);
        let daily = vec![ProviderDailyUsage {
            provider: CodingProvider::Codex,
            day: now.date() - Duration::days(1),
            total: total(300),
            correction: None,
        }];
        let models = vec![
            ModelDay {
                provider: CodingProvider::Codex,
                day: now.date(),
                key: "new".into(),
                display: Some("New model".into()),
                tokens: 200,
            },
            ModelDay {
                provider: CodingProvider::Codex,
                day: now.date() - Duration::days(1),
                key: "old".into(),
                display: Some("Old model".into()),
                tokens: 300,
            },
            ModelDay {
                provider: CodingProvider::Claude,
                day: now.date(),
                key: "private unrecognized model".into(),
                display: None,
                tokens: 1000,
            },
        ];
        let history = project(now.date(), &providers, &enabled, &daily, &models);
        assert_eq!(history.scopes.len(), 2);
        let combined = &history.scopes[0];
        assert_eq!(
            combined.top_models.today.as_ref().unwrap().model.as_deref(),
            Some("New model")
        );
        assert_eq!(
            combined
                .top_models
                .seven_days
                .as_ref()
                .unwrap()
                .model
                .as_deref(),
            Some("Old model")
        );
        assert_eq!(observed_tokens(&combined.days[29].total), Some(200));
        assert!(!serde_json::to_string(&history).unwrap().contains("private"));
    }
    #[test]
    fn model_totals_keep_period_boundaries_provider_keys_and_unknown_ties() {
        use CodingProvider::{Claude, Codex};
        let today = datetime!(2026-09-11 12:00 UTC).date();
        let providers = [provider(Codex, 100), provider(Claude, 60)];
        let enabled = BTreeSet::from([Codex, Claude]);
        let daily = [6, 7, 29, 30].map(|ago| ProviderDailyUsage {
            provider: Codex,
            day: today - Duration::days(ago),
            total: total(100),
            correction: None,
        });
        let model = |provider, ago, key: &str, display: Option<&str>, tokens| ModelDay {
            provider,
            day: today - Duration::days(ago),
            key: key.to_owned(),
            display: display.map(str::to_owned),
            tokens,
        };
        let models = [
            model(Codex, 0, "a", Some("Alpha"), 60),
            model(Codex, 0, "b", Some("Beta"), 40),
            model(Claude, 0, "a", None, 60),
            model(Codex, 6, "b", Some("Beta"), 30),
            model(Codex, 7, "a", Some("Alpha"), 40),
            model(Codex, 29, "b", Some("Beta"), 30),
            model(Codex, 30, "b", Some("Beta"), 500),
            model(Codex, 1, "b", Some("Beta"), 500),
        ];
        let history = project(today, &providers, &enabled, &daily, &models);
        let combined = &history.scopes[0];
        let winner = |name: Option<&str>, observed_tokens| {
            Some(TopModelUsage {
                model: name.map(str::to_owned),
                observed_tokens,
            })
        };
        assert_eq!(combined.top_models.today, winner(None, 60));
        assert_eq!(combined.days[29].top_model_usage, combined.top_models.today);
        assert_eq!(combined.days[28].top_model_usage, None);
        assert_eq!(combined.top_models.seven_days, winner(Some("Beta"), 70));
        assert_eq!(combined.top_models.thirty_days, winner(Some("Alpha"), 100));
        assert_eq!(
            history.scopes[1].top_models.today,
            winner(Some("Alpha"), 60)
        );
        assert_eq!(history.scopes[2].top_models.today, winner(None, 60));
    }

    #[test]
    fn model_overflow_or_conflicting_names_only_invalidate_the_affected_period() {
        let today = datetime!(2026-09-11 12:00 UTC).date();
        let id = CodingProvider::Codex;
        let providers = [provider(id, 1)];
        let enabled = BTreeSet::from([id]);
        let daily = [ProviderDailyUsage {
            provider: id,
            day: today - Duration::days(7),
            total: total(100),
            correction: None,
        }];
        for (name, tokens) in [("Alpha", u64::MAX), ("Beta", 20)] {
            let models = [
                ModelDay {
                    provider: id,
                    day: today,
                    key: "same".into(),
                    display: Some("Alpha".into()),
                    tokens: 1,
                },
                ModelDay {
                    provider: id,
                    day: daily[0].day,
                    key: "same".into(),
                    display: Some(name.into()),
                    tokens,
                },
            ];
            let history = project(today, &providers, &enabled, &daily, &models);
            let top = &history.scopes[0].top_models;
            assert_eq!(top.today.as_ref().unwrap().observed_tokens, 1);
            assert_eq!(top.seven_days, top.today);
            assert_eq!(top.thirty_days, None);
        }
    }

    #[test]
    fn hourly_projection_excludes_future_records_and_unknown_models_stay_unknown() {
        let now = datetime!(2026-09-11 12:00 UTC);
        let providers = vec![provider(CodingProvider::Codex, 200)];
        let mut history = project(
            now.date(),
            &providers,
            &BTreeSet::from([CodingProvider::Codex]),
            &[],
            &[],
        );
        let mut unknown = part(CodingProvider::Codex, 11, 100);
        unknown.display = None;
        unknown.key = "private model".into();
        unknown.cost = None;
        unknown.priced_tokens = 0;
        unknown.basis = None;
        project_hours(
            &mut history,
            now,
            &providers,
            &[unknown, part(CodingProvider::Codex, 13, 100)],
        );
        assert_eq!(
            history.scopes[0].hours[11]
                .top_model_usage
                .as_ref()
                .unwrap()
                .model,
            None
        );
        assert_eq!(history.scopes[0].hours.len(), 13);
        assert!(!history.scopes[0].hourly_matches_total);
        validate(&history).unwrap();
    }
}
