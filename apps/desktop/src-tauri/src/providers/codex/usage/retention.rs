use rusqlite::{Connection, params};
use time::{Date, Duration};

pub(super) const TOKEN_HISTORY_RETENTION_DAYS: i64 = 60;
pub(super) const COST_DETAIL_RETENTION_DAYS: i64 = 30;
const PRUNE_ROWS_PER_PASS: usize = 1_000;

pub(super) fn prune_expired_index(
    connection: &Connection,
    history_cutoff: Date,
    detail_cutoff: Date,
    today: Date,
    cutoff_modified_ns: i64,
) -> Result<bool, ()> {
    let retention_end_ns = i64::try_from(
        (today + Duration::days(1))
            .midnight()
            .assume_utc()
            .unix_timestamp_nanos(),
    )
    .map_err(|_| ())?;
    let transaction = connection.unchecked_transaction().map_err(|_| ())?;
    super::contributions::prune_expired(&transaction, "codex", history_cutoff)?;
    transaction
        .execute(
            "DELETE FROM codex_usage_file_work WHERE rowid IN (
             SELECT rowid FROM codex_usage_file_work WHERE day < ?1 LIMIT ?2
         )",
            params![history_cutoff.to_string(), PRUNE_ROWS_PER_PASS],
        )
        .map_err(|_| ())?;
    let work_complete = transaction.changes() < PRUNE_ROWS_PER_PASS as u64;
    transaction
        .execute(
            "DELETE FROM codex_usage_token_snapshots
             WHERE rowid IN (
               SELECT rowid FROM codex_usage_token_snapshots
               WHERE timestamp_ns < ?1 OR timestamp_ns >= ?2 LIMIT ?3
             )",
            params![
                cutoff_modified_ns,
                retention_end_ns,
                i64::try_from(PRUNE_ROWS_PER_PASS).map_err(|_| ())?
            ],
        )
        .map_err(|_| ())?;
    let snapshots_complete = transaction.changes() < PRUNE_ROWS_PER_PASS as u64;
    transaction
        .execute(
            "DELETE FROM codex_usage_file_model_days
             WHERE rowid IN (
               SELECT rowid FROM codex_usage_file_model_days
               WHERE day < ?1 OR day > ?2 LIMIT ?3
             )",
            params![
                detail_cutoff.to_string(),
                today.to_string(),
                i64::try_from(PRUNE_ROWS_PER_PASS).map_err(|_| ())?
            ],
        )
        .map_err(|_| ())?;
    let model_days_complete = transaction.changes() < PRUNE_ROWS_PER_PASS as u64;
    transaction
        .execute(
            "DELETE FROM codex_usage_file_model_hours WHERE rowid IN (SELECT rowid FROM codex_usage_file_model_hours WHERE day != ?1 LIMIT ?2)",
            params![today.to_string(), i64::try_from(PRUNE_ROWS_PER_PASS).map_err(|_| ())?],
        )
        .map_err(|_| ())?;
    let model_hours_complete = transaction.changes() < PRUNE_ROWS_PER_PASS as u64;

    transaction
        .execute(
            "UPDATE codex_usage_file_days
             SET priced_tokens = 0,
                 cost_usd = 0.0,
                 complete = 0,
                 priced_observed_through = NULL,
                 pricing_fingerprint = NULL
             WHERE rowid IN (
               SELECT rowid FROM codex_usage_file_days
               WHERE day < ?1 AND day >= ?2
                 AND (priced_tokens != 0 OR cost_usd != 0.0 OR complete != 0
                      OR priced_observed_through IS NOT NULL
                      OR pricing_fingerprint IS NOT NULL)
               LIMIT ?3
             )",
            params![
                detail_cutoff.to_string(),
                history_cutoff.to_string(),
                i64::try_from(PRUNE_ROWS_PER_PASS).map_err(|_| ())?
            ],
        )
        .map_err(|_| ())?;
    let cost_details_complete = transaction.changes() < PRUNE_ROWS_PER_PASS as u64;
    transaction
        .execute(
            "DELETE FROM codex_usage_file_days
             WHERE rowid IN (
               SELECT rowid FROM codex_usage_file_days
               WHERE day < ?1 OR day > ?2 LIMIT ?3
             )",
            params![
                history_cutoff.to_string(),
                today.to_string(),
                i64::try_from(PRUNE_ROWS_PER_PASS).map_err(|_| ())?
            ],
        )
        .map_err(|_| ())?;
    let file_days_complete = transaction.changes() < PRUNE_ROWS_PER_PASS as u64;
    // Build the set of parents once. A file before the cutoff cannot be its own
    // retained child. Missing session IDs never establish a parent relationship.
    transaction
        .execute(
            "DELETE FROM codex_usage_files
             WHERE path IN (
               SELECT f.path
               FROM codex_usage_files f
               WHERE f.modified_ns < ?1
                 AND NOT EXISTS (
                   SELECT 1 FROM codex_usage_file_model_days d
                   WHERE d.path = f.path AND d.day >= ?2 AND d.day <= ?3
                 )
                 AND (f.leaf_session_id IS NULL OR f.leaf_session_id NOT IN (
                   SELECT child.parent_session_id FROM codex_usage_files child
                   WHERE child.parent_session_id IS NOT NULL AND child.modified_ns >= ?1
                 ))
               LIMIT ?4
             )",
            params![
                cutoff_modified_ns,
                history_cutoff.to_string(),
                today.to_string(),
                i64::try_from(PRUNE_ROWS_PER_PASS).map_err(|_| ())?
            ],
        )
        .map_err(|_| ())?;
    let files_complete = transaction.changes() < PRUNE_ROWS_PER_PASS as u64;
    transaction.commit().map_err(|_| ())?;
    Ok(work_complete
        && snapshots_complete
        && model_days_complete
        && model_hours_complete
        && cost_details_complete
        && file_days_complete
        && files_complete)
}

pub(super) fn prune_stored_fast_turns_outside_detail_window(
    connection: &Connection,
    detail_cutoff: Date,
    today: Date,
) -> Result<(), ()> {
    let transaction = connection.unchecked_transaction().map_err(|_| ())?;
    transaction
        .execute(
            "DELETE FROM codex_usage_file_turns WHERE day < ?1 OR day > ?2",
            params![detail_cutoff.to_string(), today.to_string()],
        )
        .map_err(|_| ())?;
    let deleted = transaction
        .execute(
            "DELETE FROM codex_usage_fast_turns
             WHERE NOT EXISTS (
               SELECT 1 FROM codex_usage_file_turns turns
               WHERE turns.turn_id = codex_usage_fast_turns.turn_id
             )",
            [],
        )
        .map_err(|_| ())?;
    if deleted > 0 {
        transaction
            .execute(
                "DELETE FROM codex_usage_index_meta WHERE key = 'fast_turn_fingerprint'",
                [],
            )
            .map_err(|_| ())?;
    }
    transaction.commit().map_err(|_| ())
}
