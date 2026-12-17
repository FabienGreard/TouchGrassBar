use rusqlite::{Connection, params};
use time::{Date, Duration};

pub(super) const TOKEN_HISTORY_RETENTION_DAYS: i64 = 60;
pub(super) const COST_DETAIL_RETENTION_DAYS: i64 = 30;
const PRUNE_ROWS_PER_PASS: usize = 1_000;

// The day and timestamp indexes both start with path. On a dense history
// seek to each distinct path and check its date bounds instead of reading
// every event. A NULL path proves we reached the end (paths are NOT NULL).
// A partial walk, an expired row or a small index uses the usual deletes.
fn all_events_retained(
    connection: &Connection,
    cutoff_day: &str,
    cutoff_ns: i64,
    end_ns: i64,
) -> rusqlite::Result<bool> {
    const PATH_LIMIT: usize = 1_024;
    // A row ID of 16,384 suggests the table is large enough to benefit.
    // Use this only to choose the query, never to prove retention.
    let dense = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM codex_usage_file_work WHERE rowid >= 16384)
            AND NOT EXISTS(SELECT 1 FROM codex_usage_files LIMIT 1 OFFSET ?1)",
        [PATH_LIMIT],
        |row| row.get::<_, bool>(0),
    )?;
    if !dense {
        return Ok(false);
    }
    let work_retained = connection.query_row(
        "WITH RECURSIVE paths(path) AS (
           SELECT min(path) FROM codex_usage_file_work
           UNION ALL
           SELECT (SELECT min(path) FROM codex_usage_file_work WHERE path > p.path)
           FROM paths p WHERE p.path IS NOT NULL LIMIT ?2
         )
         SELECT max(p.path IS NULL) AND NOT max(EXISTS(
           SELECT 1 FROM codex_usage_file_work w WHERE w.path=p.path AND w.day < ?1
         )) FROM paths p",
        params![cutoff_day, PATH_LIMIT + 1],
        |row| row.get::<_, bool>(0),
    )?;
    if !work_retained {
        return Ok(false);
    }
    connection.query_row(
        "WITH RECURSIVE paths(path) AS (
           SELECT min(path) FROM codex_usage_token_snapshots
           UNION ALL
           SELECT (SELECT min(path) FROM codex_usage_token_snapshots WHERE path > p.path)
           FROM paths p WHERE p.path IS NOT NULL LIMIT ?3
         )
         SELECT max(p.path IS NULL) AND NOT max(
           EXISTS(SELECT 1 FROM codex_usage_token_snapshots s
                  WHERE s.path=p.path AND s.timestamp_ns < ?1)
           OR EXISTS(SELECT 1 FROM codex_usage_token_snapshots s
                     WHERE s.path=p.path AND s.timestamp_ns >= ?2)
         ) FROM paths p",
        params![cutoff_ns, end_ns, PATH_LIMIT + 1],
        |row| row.get(0),
    )
}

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
    super::chart::prune_sources(&transaction, history_cutoff, today)?;
    let cutoff_day = history_cutoff.to_string();
    let events_complete = if all_events_retained(
        &transaction,
        &cutoff_day,
        cutoff_modified_ns,
        retention_end_ns,
    )
    .unwrap_or(false)
    {
        true
    } else {
        let work = transaction
            .execute(
                "DELETE FROM codex_usage_file_work WHERE rowid IN (
               SELECT rowid FROM codex_usage_file_work WHERE day < ?1 LIMIT ?2
             )",
                params![cutoff_day, PRUNE_ROWS_PER_PASS],
            )
            .map_err(|_| ())?;
        let snapshots = transaction
            .execute(
                "DELETE FROM codex_usage_token_snapshots WHERE rowid IN (
               SELECT rowid FROM codex_usage_token_snapshots
               WHERE timestamp_ns < ?1 OR timestamp_ns >= ?2 LIMIT ?3
             )",
                params![cutoff_modified_ns, retention_end_ns, PRUNE_ROWS_PER_PASS],
            )
            .map_err(|_| ())?;
        work < PRUNE_ROWS_PER_PASS && snapshots < PRUNE_ROWS_PER_PASS
    };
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
                cutoff_day,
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
                cutoff_day,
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
                cutoff_day,
                today.to_string(),
                i64::try_from(PRUNE_ROWS_PER_PASS).map_err(|_| ())?
            ],
        )
        .map_err(|_| ())?;
    let files_complete = transaction.changes() < PRUNE_ROWS_PER_PASS as u64;
    transaction.commit().map_err(|_| ())?;
    Ok(events_complete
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retention_check_requires_complete_path_walks_and_exact_boundaries() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE codex_usage_files(path TEXT PRIMARY KEY NOT NULL);
             CREATE TABLE codex_usage_file_work(path TEXT NOT NULL, day TEXT NOT NULL,
                key TEXT NOT NULL, PRIMARY KEY(path, day, key));
             CREATE TABLE codex_usage_token_snapshots(path TEXT NOT NULL, timestamp_ns INTEGER NOT NULL);
             CREATE INDEX by_path_timestamp ON codex_usage_token_snapshots(path, timestamp_ns);
             INSERT INTO codex_usage_file_work(rowid,path,day,key)
                VALUES (16384,'a','2026-01-02','first'), (16385,'z','2026-01-03','last');
             INSERT INTO codex_usage_token_snapshots VALUES ('a',10), ('z',19);",
        ).unwrap();
        // Inspect both event tables directly. Even paths without a parent
        // file must participate, and a high row ID proves nothing by itself.
        let retained = || all_events_retained(&db, "2026-01-02", 10, 20).unwrap();
        assert!(retained());
        for (table, field, value, original) in [
            ("codex_usage_file_work", "day", "2026-01-01", "2026-01-03"),
            ("codex_usage_token_snapshots", "timestamp_ns", "9", "19"),
            ("codex_usage_token_snapshots", "timestamp_ns", "20", "19"),
        ] {
            let sql = format!("UPDATE {table} SET {field}=?1 WHERE path='z'");
            db.execute(&sql, [value]).unwrap();
            assert!(!retained());
            db.execute(&sql, [original]).unwrap();
            assert!(retained());
        }
        db.execute_batch(
            "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i < 1022)
             INSERT INTO codex_usage_file_work SELECT 'b' || i,'2026-01-02','k' FROM n;",
        )
        .unwrap();
        assert!(retained());
        db.execute(
            "INSERT INTO codex_usage_file_work VALUES ('more','2026-01-03','k')",
            [],
        )
        .unwrap();
        assert!(!retained());
        db.execute_batch(
            "INSERT INTO codex_usage_token_snapshots SELECT path, 12 FROM codex_usage_file_work;
             DELETE FROM codex_usage_file_work WHERE path='more';",
        )
        .unwrap();
        assert!(!retained());
    }
}
