//! Select chart sources on the existing SQLite snapshot. The sync path keeps
//! all retained files, even when their account is no longer connected.
use super::{AccountUsageObservation, CachedAccountUsageObservation, parse_ranking_day};
use rusqlite::{CachedStatement, Connection, ToSql, params};
use std::collections::BTreeMap;
use std::path::PathBuf;
use time::{Date, OffsetDateTime, format_description::well_known::Rfc3339};

pub(super) fn prune_sources(connection: &Connection, cutoff: Date, today: Date) -> Result<(), ()> {
    connection
        .execute(
            "DELETE FROM codex_usage_account_sources WHERE day < ?1 OR day > ?2",
            params![cutoff.to_string(), today.to_string()],
        )
        .map(|_| ())
        .map_err(|_| ())
}

pub(super) fn account_usage(
    connection: &Connection,
    roots: &[(u32, PathBuf)],
    cutoff: Date,
    today: Date,
) -> Result<Option<CachedAccountUsageObservation>, ()> {
    // Two connected folders can name the same account. Sum each proved
    // account key once. Older unassigned daily totals stay in sync history.
    let slots = roots.iter().map(|(slot, _)| *slot).collect::<Vec<_>>();
    let mut statement = connection.prepare_cached(
        "WITH sources AS (
           SELECT DISTINCT day, key FROM codex_usage_account_sources
           WHERE slot IN (SELECT value FROM json_each(?1)) AND day BETWEEN ?2 AND ?3
         )
         SELECT s.day, SUM(c.tokens), d.observed_at FROM sources s
         JOIN usage_contributions c ON c.provider='codex' AND c.day=s.day AND c.key=s.key AND c.account=1
         JOIN codex_account_usage_days d ON d.day=s.day
         GROUP BY s.day, d.observed_at"
    ).map_err(|_| ())?;
    let mut rows = statement
        .query(params![
            serde_json::to_string(&slots).map_err(|_| ())?,
            cutoff.to_string(),
            today.to_string()
        ])
        .map_err(|_| ())?;
    let mut daily_tokens = BTreeMap::new();
    let mut observed_at_by_day = BTreeMap::new();
    while let Some(row) = rows.next().map_err(|_| ())? {
        let day = parse_ranking_day(&row.get::<_, String>(0).map_err(|_| ())?)?;
        daily_tokens.insert(day, row.get::<_, u64>(1).map_err(|_| ())?);
        let timestamp = row.get::<_, String>(2).map_err(|_| ())?;
        observed_at_by_day.insert(
            day,
            OffsetDateTime::parse(&timestamp, &Rfc3339).map_err(|_| ())?,
        );
    }
    Ok(observed_at_by_day
        .values()
        .max()
        .copied()
        .map(|observed_at| CachedAccountUsageObservation {
            observation: AccountUsageObservation { daily_tokens },
            observed_at_by_day,
            observed_at,
        }))
}

pub(super) struct IndexedFiles<'db> {
    pub connection: &'db Connection,
    prefixes: Option<String>,
}

impl<'db> IndexedFiles<'db> {
    pub fn all(connection: &'db Connection) -> Self {
        Self {
            connection,
            prefixes: None,
        }
    }

    pub fn connected(connection: &'db Connection, roots: &[(u32, PathBuf)]) -> Result<Self, ()> {
        let prefixes = roots
            .iter()
            .flat_map(|(_, home)| {
                ["sessions", "archived_sessions"].map(|folder| home.join(folder).join(""))
            })
            .collect::<Vec<_>>();
        let prefixes = Some(serde_json::to_string(&prefixes).map_err(|_| ())?);
        Ok(Self {
            connection,
            prefixes,
        })
    }

    // One scoped file relation for every aggregate, cursor, and copy rank.
    // Bind prefixes literally, including the trailing directory separator.
    // Statements for unrestricted reads keep their original SQL and plan.
    pub fn select(&self, sql: &str, args: &[&dyn ToSql]) -> Result<CachedStatement<'db>, ()> {
        let mut statement = if let Some(prefixes) = &self.prefixes {
            let (separator, query) = sql
                .strip_prefix("WITH ")
                .map_or(("", sql), |query| (",", query));
            let index = args.len() + 1;
            let filtered = format!(
                "WITH codex_usage_files AS (
                    SELECT * FROM main.codex_usage_files file
                    WHERE EXISTS (SELECT 1 FROM json_each(?{index}) root
                        WHERE substr(file.path, 1, length(root.value)) = root.value)
                 ) {separator} {query}"
            );
            let mut statement = self.connection.prepare_cached(&filtered).map_err(|_| ())?;
            statement
                .raw_bind_parameter(index, prefixes)
                .map_err(|_| ())?;
            statement
        } else {
            self.connection.prepare_cached(sql).map_err(|_| ())?
        };
        for (index, value) in args.iter().enumerate() {
            statement
                .raw_bind_parameter(index + 1, value)
                .map_err(|_| ())?;
        }
        Ok(statement)
    }
}
