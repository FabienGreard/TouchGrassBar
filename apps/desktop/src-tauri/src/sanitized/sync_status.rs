use std::collections::BTreeSet;

use rusqlite::Transaction;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use super::{CodingProvider, SanitizedDesktopStateV3, SyncStatus, format_time};
use crate::usage_sync::{QueueState, QueueUpdate, load_next_pending_usage_batch};

pub(super) fn normalize_legacy_sync_state(snapshot: &mut SanitizedDesktopStateV3) {
    if snapshot.sync.last_successful_at.is_none()
        && matches!(snapshot.sync.status, SyncStatus::Synced | SyncStatus::Stale)
    {
        snapshot.sync.status = SyncStatus::Unavailable;
    }
}

fn sync_status_from_last_successful_day(
    state: &SanitizedDesktopStateV3,
    now: OffsetDateTime,
) -> SyncStatus {
    let Some(last_successful_at) = state.sync.last_successful_at.as_deref() else {
        return SyncStatus::Unavailable;
    };
    if OffsetDateTime::parse(last_successful_at, &Rfc3339).is_ok_and(|last_success| {
        last_success.to_offset(time::UtcOffset::UTC).date()
            == now.to_offset(time::UtcOffset::UTC).date()
    }) {
        SyncStatus::Synced
    } else {
        SyncStatus::Stale
    }
}

pub(super) fn update_sync_status_after_acknowledgement(
    state: &mut SanitizedDesktopStateV3,
    acknowledged_current_day: bool,
    has_current_terminal_conflict: bool,
    now: OffsetDateTime,
) {
    if acknowledged_current_day {
        state.sync.last_successful_at = Some(format_time(now));
    }
    state.sync.status = if has_current_terminal_conflict {
        if state.sync.last_successful_at.is_some() {
            SyncStatus::Stale
        } else {
            SyncStatus::Unavailable
        }
    } else {
        sync_status_from_last_successful_day(state, now)
    };
}

pub(super) fn apply_queue_status(
    transaction: &Transaction<'_>,
    active_mac_generation: u64,
    state: &mut SanitizedDesktopStateV3,
    now: OffsetDateTime,
    updates: &[QueueUpdate],
    enabled_providers: &BTreeSet<CodingProvider>,
) -> Result<(), &'static str> {
    if updates.iter().any(|update| {
        matches!(
            update,
            QueueUpdate::Stored {
                state: QueueState::Blocked,
                ..
            }
        )
    }) {
        state.sync.status = SyncStatus::AuthorityRejected;
        return Ok(());
    }

    let pending =
        load_next_pending_usage_batch(transaction, active_mac_generation, now, enabled_providers)
            .map_err(|_| "native state persistence unavailable")?
            .is_some();
    if pending {
        if !matches!(
            state.sync.status,
            SyncStatus::Offline | SyncStatus::AuthorityRejected
        ) {
            state.sync.status = SyncStatus::Pending;
        }
    } else if updates
        .iter()
        .any(|update| matches!(update, QueueUpdate::Stale { .. }))
        || state.sync.status == SyncStatus::Pending
        || (state.sync.status == SyncStatus::Synced
            && !state
                .sync
                .last_successful_at
                .as_deref()
                .is_some_and(|value| {
                    OffsetDateTime::parse(value, &Rfc3339).is_ok_and(|last_success| {
                        last_success.date() == now.to_offset(time::UtcOffset::UTC).date()
                    })
                }))
    {
        state.sync.status = if state.sync.last_successful_at.is_some() {
            SyncStatus::Stale
        } else {
            SyncStatus::Unavailable
        };
    }
    Ok(())
}
