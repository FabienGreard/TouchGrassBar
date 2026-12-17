//! Claude daily totals, model counts, and hourly chart detail from the local index.
use super::super::{current_pricing_basis, pricing};
use super::{
    COST_DETAIL_RETENTION_DAYS, LocalUsageObservation, ScanSummary, StoredMessage,
    TOKEN_HISTORY_RETENTION_DAYS, accumulate_message, chart_root_key, load_provider_messages,
    price_stored_message, provider_usage_evidence, read_indexed_daily,
};
use crate::daily_usage_aggregate::{
    DailyCostEvidence, DailyUsageEvidence, calculate_daily_usage_aggregates,
    calculate_usage_periods,
};
use crate::providers::{
    CodingProvider, ProviderCorrection, accounts, normalized_model_display_name,
    select_top_model_usage,
};
use crate::sanitized::{TopModelUsage, UsageCoverage, UsageTotal, unavailable_periods};
use crate::usage_history::{HourPart, ModelDay, ProviderHistoryDetail};
use rusqlite::Connection;
use std::collections::BTreeMap;
use time::{Date, Duration, OffsetDateTime, UtcOffset};

pub(crate) fn load_daily_usage_history(
    connection: &Connection,
    now: OffsetDateTime,
    anchor_day: Date,
    length: i64,
    mut detail: Option<&mut ProviderHistoryDetail>,
) -> Result<Vec<(Date, UsageTotal, Option<ProviderCorrection>)>, ()> {
    if !(1..=60).contains(&length) {
        return Err(());
    }
    let roots = if detail.is_some() {
        accounts::connected_chart_roots(connection, CodingProvider::Claude).map_err(|_| ())?
    } else {
        None
    };
    if let (Some(roots), Some(detail)) = (&roots, detail.as_deref_mut())
        && roots.is_empty()
    {
        detail
            .connected_periods
            .insert(CodingProvider::Claude, unavailable_periods());
        return Ok(Vec::new());
    }
    let sources = roots
        .map(|roots| {
            let keys = roots
                .iter()
                .map(|(_, root)| chart_root_key(root))
                .collect::<Vec<_>>();
            serde_json::to_string(&keys)
        })
        .transpose()
        .map_err(|_| ())?;
    let cutoff = anchor_day
        .checked_sub(Duration::days(length - 1))
        .ok_or(())?;
    // Resolve copies across 60 days for corrections and the prior 30-day trend.
    let retained = anchor_day - Duration::days(TOKEN_HISTORY_RETENTION_DAYS - 1);
    let mut local = read_indexed_daily(
        connection,
        if sources.is_some() { retained } else { cutoff },
        anchor_day,
        ScanSummary::COMPLETE_UNCHANGED,
    )?;
    let messages = load_provider_messages(connection, retained, anchor_day, sources.as_deref())?;
    if sources.is_some() {
        project_connected_days(&mut local, &messages, anchor_day)?;
    }
    let evidence = provider_usage_evidence(Some(&local), now);
    if let Some(detail) = detail {
        if sources.is_some() {
            detail.connected_periods.insert(
                CodingProvider::Claude,
                calculate_usage_periods(&evidence, now),
            );
        }
        append_history_detail(detail, messages, anchor_day);
    }
    Ok(calculate_daily_usage_aggregates(
        &evidence,
        anchor_day.midnight().assume_utc(),
        anchor_day,
        length,
    )
    .into_iter()
    .map(|(day, total)| {
        let correction = local.daily_corrections.get(&day).copied();
        (day, total, correction)
    })
    .collect())
}

// A retained day can include disconnected work or a replacement written by
// another account. Only scan status and completeness carry over to the chart.
fn project_connected_days(
    local: &mut LocalUsageObservation,
    messages: &[StoredMessage],
    today: Date,
) -> Result<(), ()> {
    let catalog = pricing::catalog();
    let cost_cutoff = today - Duration::days(COST_DETAIL_RETENTION_DAYS - 1);
    let mut daily = BTreeMap::new();
    for message in messages {
        accumulate_message(&mut daily, message, cost_cutoff, catalog)?;
    }

    let retained = std::mem::take(&mut local.daily_usage);
    local.daily_cost.clear();
    local.daily_corrections.clear();
    local.correction = None;
    local.pricing_basis = current_pricing_basis().map(str::to_owned);
    for (day, entry) in daily {
        let coverage = if entry.complete
            && retained
                .get(&day)
                .is_none_or(|day| day.coverage == UsageCoverage::Complete)
        {
            UsageCoverage::Complete
        } else {
            UsageCoverage::Partial
        };
        local.daily_usage.insert(
            day,
            DailyUsageEvidence {
                unresolved_overlap: false,
                observed_tokens: entry.observed_tokens,
                coverage,
                observed_through: entry.observed_through,
            },
        );
        if entry.priced_tokens > 0 {
            local.daily_cost.insert(
                day,
                DailyCostEvidence {
                    observed_tokens: entry.observed_tokens,
                    priced_tokens: entry.priced_tokens,
                    api_equivalent_cost_usd: Some(entry.cost_usd),
                    modeled: entry.modeled,
                    complete: entry.priced_tokens == entry.observed_tokens,
                    observed_through: entry.observed_through,
                    priced_observed_through: entry.observed_through,
                    pricing_basis: local.pricing_basis.clone(),
                },
            );
        }
    }
    Ok(())
}

fn append_history_detail(
    result: &mut ProviderHistoryDetail,
    messages: Vec<StoredMessage>,
    today: Date,
) {
    let catalog = pricing::catalog();
    let mut unknown_models = BTreeMap::new();
    let first_day = today - Duration::days(29);
    for m in messages {
        if m.day < first_day {
            continue;
        }
        let display = model_display_name(&m, catalog);
        let key = display.clone().unwrap_or_else(|| {
            let next = unknown_models.len();
            format!(
                "unknown-{}",
                unknown_models.entry(m.model.clone()).or_insert(next)
            )
        });
        result.models.push(ModelDay {
            provider: CodingProvider::Claude,
            day: m.day,
            key: key.clone(),
            display: display.clone(),
            tokens: m.observed_tokens,
        });
        if m.day != today {
            continue;
        }
        let decision = (m.complete && m.details_retained)
            .then(|| catalog.map(|c| price_stored_message(c, &m)))
            .flatten();
        let cost = decision.as_ref().and_then(|d| d.cost_usd);
        result.hours.push(HourPart {
            provider: CodingProvider::Claude,
            hour: m.observed_at.to_offset(UtcOffset::UTC).hour(),
            key,
            display,
            tokens: m.observed_tokens,
            cost,
            priced_tokens: decision.as_ref().map_or(0, |d| d.priced_tokens),
            modeled: decision.as_ref().is_some_and(|d| d.modeled),
            complete: m.complete,
            observed_at: m.observed_at,
            basis: current_pricing_basis().map(str::to_owned),
        });
    }
}

pub(super) fn top_model_usage(messages: &[StoredMessage], today: Date) -> Option<TopModelUsage> {
    let catalog = pricing::catalog();
    let entries = messages
        .iter()
        .filter(|message| message.day == today)
        .map(|message| {
            let display_name = model_display_name(message, catalog);
            let grouping_key = display_name
                .clone()
                .unwrap_or_else(|| message.model.clone());
            (grouping_key, display_name, message.observed_tokens)
        });
    select_top_model_usage(entries)
}

fn model_display_name(
    message: &StoredMessage,
    catalog: Option<&pricing::PricingCatalog>,
) -> Option<String> {
    if !message.details_retained {
        return None;
    }
    normalized_model_display_name(catalog?.canonical_model_name(&message.model)?)
}
