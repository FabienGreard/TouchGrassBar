//! Private, idempotent evidence for each provider and UTC day.
use super::CodingProvider;
use rusqlite::{Connection, params};
use sha2::{Digest, Sha256};
use time::Date;

pub(crate) fn install_schema(connection: &Connection) -> rusqlite::Result<()> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS usage_contributions (
            provider TEXT NOT NULL CHECK(provider IN ('codex', 'claude')),
            day TEXT NOT NULL,
            key TEXT NOT NULL CHECK(length(key) = 64),
            tokens INTEGER NOT NULL CHECK(tokens >= 0),
            account INTEGER NOT NULL CHECK(account IN (0, 1)),
            pending INTEGER NOT NULL DEFAULT 1 CHECK(pending IN (0, 1)),
            PRIMARY KEY(provider, day, key)
         ) STRICT;
         CREATE INDEX IF NOT EXISTS usage_contributions_pending
            ON usage_contributions(pending, day, provider, key);",
    )
}

/// Never use a file path or a connection number as the identity of work.
pub(super) fn key(domain: &str, day: Date, identifier: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(b"touchgrassbar/usage/v1\0");
    hash.update(domain);
    hash.update([0]);
    hash.update(day.to_string());
    hash.update([0]);
    hash.update(identifier);
    format!("{:x}", hash.finalize())
}

pub(super) enum Source {
    Account,
    LocalWork,
}

pub(super) fn record(
    connection: &Connection,
    provider: CodingProvider,
    day: Date,
    key: &str,
    tokens: u64,
    source: Source,
) -> Result<(), ()> {
    let provider = match provider {
        CodingProvider::Claude => "claude",
        CodingProvider::Codex => "codex",
        CodingProvider::Kiro => return Err(()),
    };
    let account = matches!(source, Source::Account);
    connection
        .prepare_cached(
            "INSERT INTO usage_contributions(provider, day, key, tokens, account)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(provider, day, key) DO UPDATE SET tokens=excluded.tokens, pending=1
         WHERE excluded.tokens > usage_contributions.tokens
           AND (excluded.provider != 'claude' OR usage_contributions.tokens > 0)",
        )
        .and_then(|mut statement| {
            statement.execute(params![provider, day.to_string(), key, tokens, account])
        })
        .map(|_| ())
        .map_err(|_| ())
}

// A paired Mac can report work from its first UTC day. Recovery clears
// history authorization and uses a partial snapshot for that day instead.
// The provider index can open before the lifecycle store is available.
pub(crate) fn later_generation_start(connection: &Connection) -> rusqlite::Result<&'static str> {
    let paired = connection.table_exists(None, "lifecycle_state")?
        && connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM lifecycle_state
             WHERE singleton=1 AND profile_provisioning='ready'
               AND public_participation_authorized=1 AND backfill_window_days=30)",
            [],
            |row| row.get::<_, bool>(0),
        )?;
    Ok(if paired { "+0 days" } else { "+1 day" })
}

pub(super) fn prune_expired(
    connection: &Connection,
    provider: &str,
    cutoff: Date,
) -> Result<(), ()> {
    // Before Profile activation, there is no safe lower bound for pending work.
    // The provider index can also open before the sync schema exists.
    let has_sync = connection
        .query_row(
            "SELECT COUNT(*) = 2 FROM sqlite_schema WHERE type='table'
         AND name IN ('usage_sync_generations', 'usage_sync_generation_activations')",
            [],
            |row| row.get::<_, bool>(0),
        )
        .map_err(|_| ())?;
    let earliest_eligible: Option<String> = if has_sync {
        connection
            .query_row(
                "SELECT MIN(date(a.ranking_day,
                 CASE WHEN a.active_generation = 1 THEN '-29 days' ELSE ?1 END))
             FROM usage_sync_generation_activations a JOIN usage_sync_generations g
             USING (active_generation) WHERE g.queue_state IN ('active', 'blocked')",
                [later_generation_start(connection).map_err(|_| ())?],
                |row| row.get(0),
            )
            .map_err(|_| ())?
    } else {
        None
    };
    connection
        .execute(
            "DELETE FROM usage_contributions
         WHERE provider=?1 AND day < ?2 AND (pending=0 OR day < ?3)",
            params![provider, cutoff.to_string(), earliest_eligible],
        )
        .map(|_| ())
        .map_err(|_| ())
}

#[cfg(test)]
pub(super) fn pending_upload(
    path: &std::path::Path,
    activated_at: time::OffsetDateTime,
    now: time::OffsetDateTime,
    provider: super::CodingProvider,
) -> Vec<serde_json::Value> {
    use crate::{sanitized::unavailable_state, usage_sync};
    let mut connection = Connection::open(path).unwrap();
    usage_sync::install_usage_sync_schema(&connection).unwrap();
    let tx = connection.transaction().unwrap();
    usage_sync::activate_generation(&tx, 2).unwrap();
    usage_sync::capture_generation_baselines(
        &tx,
        2,
        &unavailable_state(1),
        activated_at,
        activated_at,
    )
    .unwrap();
    tx.commit().unwrap();
    let Some(mut pending) = usage_sync::load_next_pending_usage_batch(
        &connection,
        2,
        now,
        &std::collections::BTreeSet::from([provider]),
    )
    .unwrap() else {
        return Vec::new();
    };
    pending.scope_to_profile("TG-ABC234");
    let payload =
        serde_json::to_value(pending.mutation_args(&"A".repeat(52), now).unwrap()).unwrap();
    payload["contributions"]["entries"]
        .as_array()
        .unwrap()
        .clone()
}
