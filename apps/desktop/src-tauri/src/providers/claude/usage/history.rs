//! Claude daily totals, model counts, and hourly chart detail from the local index.
use super::super::{current_pricing_basis, pricing};
use super::{
    StoredMessage, TOKEN_HISTORY_RETENTION_DAYS, load_active_provider_messages,
    price_stored_message, provider_usage_evidence, read_indexed_daily,
};
use crate::daily_usage_aggregate::calculate_daily_usage_aggregates;
use crate::providers::{
    CodingProvider, ProviderCorrection, normalized_model_display_name, select_top_model_usage,
};
use crate::sanitized::{TopModelUsage, UsageScanStatus, UsageTotal};
use crate::usage_history::{HourPart, ModelDay, ProviderHistoryDetail};
use rusqlite::Connection;
use std::collections::BTreeMap;
use time::{Date, Duration, OffsetDateTime, UtcOffset};

pub(crate) fn load_daily_usage_history(
    connection: &Connection,
    now: OffsetDateTime,
    anchor_day: Date,
    length: i64,
    detail: Option<&mut ProviderHistoryDetail>,
) -> Result<Vec<(Date, UsageTotal, Option<ProviderCorrection>)>, ()> {
    if !(1..=60).contains(&length) {
        return Err(());
    }
    let cutoff = anchor_day
        .checked_sub(Duration::days(length - 1))
        .ok_or(())?;
    let local = read_indexed_daily(
        connection,
        cutoff,
        anchor_day,
        UsageScanStatus::Complete,
        true,
        true,
        false,
    )?;
    // Validate all retained messages for sync. The chart uses the same validated
    // messages to resolve copies that span the start of its 30-day window.
    let messages = load_retained_messages(connection, anchor_day)?;
    if let Some(detail) = detail {
        append_history_detail(detail, messages, anchor_day);
    }
    let evidence = provider_usage_evidence(Some(&local), now);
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

fn load_retained_messages(connection: &Connection, today: Date) -> Result<Vec<StoredMessage>, ()> {
    load_active_provider_messages(
        connection,
        today - Duration::days(TOKEN_HISTORY_RETENTION_DAYS - 1),
        today,
    )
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

pub(super) fn read_top_model_usage(
    connection: &Connection,
    today: Date,
) -> Result<Option<TopModelUsage>, ()> {
    let catalog = pricing::catalog();
    let entries = load_retained_messages(connection, today)?
        .into_iter()
        .filter(|message| message.day == today)
        .map(|message| {
            let display_name = model_display_name(&message, catalog);
            let grouping_key = display_name.clone().unwrap_or(message.model);
            (grouping_key, display_name, message.observed_tokens)
        });
    Ok(select_top_model_usage(entries))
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
