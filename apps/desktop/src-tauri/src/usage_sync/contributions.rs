//! Deliver a bounded set of changes independently of the snapshot revision.
//! Two different sets of local records can have the same daily total.

use rusqlite::{Connection, Transaction, params};
use serde::Serialize;
use sha2::{Digest, Sha256};

use super::{
    CodingProvider, UsageSyncError, provider_database_value, provider_from_database_value,
    validate_ranking_day, validate_safe_integer,
};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct PendingContributions {
    provider: CodingProvider,
    pub(super) ranking_day: String,
    entries: Vec<Entry>,
    completed_total: Option<u64>,
    pub(super) profile: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
struct Entry {
    account: bool,
    key: String,
    tokens: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    superseded: Option<bool>,
}

fn checked_key(key: String) -> Result<String, UsageSyncError> {
    if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(UsageSyncError::STORAGE_UNAVAILABLE);
    }
    Ok(key)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ScopedContributions<'a> {
    provider: CodingProvider,
    ranking_day: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    completed_total: Option<u64>,
    entries: Vec<Entry>,
}

impl PendingContributions {
    pub(super) fn load(
        connection: &Connection,
        activation_day: &str,
        first_generation: bool,
        today: &str,
        enabled: &std::collections::BTreeSet<CodingProvider>,
        only_today: bool,
    ) -> Result<Option<Self>, UsageSyncError> {
        // The read model also opens on its own during database preparation.
        if !connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='usage_contributions')",
            [], |row| row.get::<_, bool>(0),
        )? {
            return Ok(None);
        }
        let mut query = connection.prepare_cached(
            "SELECT provider, day, key, tokens, account FROM usage_contributions
             WHERE pending=1 AND day BETWEEN max(date(?1, ?2), ?6) AND ?3
               AND ((provider='codex' AND ?4) OR (provider='claude' AND ?5))
             ORDER BY day DESC, provider DESC, key DESC LIMIT 257",
        )?;
        let mut rows = query.query(params![
            activation_day,
            if first_generation {
                "-29 days"
            } else {
                crate::providers::contributions::later_generation_start(connection)?
            },
            today,
            enabled.contains(&CodingProvider::Codex),
            enabled.contains(&CodingProvider::Claude),
            if only_today { today } else { "" }
        ])?;
        let mut result = None;
        let mut more_for_day = false;
        while let Some(row) = rows.next()? {
            let provider = provider_from_database_value(&row.get::<_, String>(0)?)?;
            let day = row.get::<_, String>(1)?;
            validate_ranking_day(&day)?;
            let batch = result.get_or_insert_with(|| Self {
                provider,
                ranking_day: day.clone(),
                entries: Vec::new(),
                completed_total: None,
                profile: None,
            });
            if batch.provider != provider || batch.ranking_day != day {
                break;
            }
            if batch.entries.len() == 256 {
                more_for_day = true;
                break;
            }
            let tokens = row.get::<_, u64>(3)?;
            validate_safe_integer(tokens)?;
            let key = checked_key(row.get(2)?)?;
            // Only local work uses zero to retire a duplicate. An account
            // can report zero before its first billable response.
            let account = row.get::<_, bool>(4)?;
            batch.entries.push(Entry {
                key,
                tokens,
                account,
                superseded: (tokens == 0 && !account).then_some(true),
            });
        }
        if let Some(batch) = &mut result
            && batch.provider == CodingProvider::Codex
        {
            batch.prioritize_retirements(connection, more_for_day)?;
        }
        // The last batch can confirm that every message in a Claude snapshot
        // has a key. An older copy then cannot undo a replacement on another Mac.
        if let Some(batch) = &mut result
            && batch.provider == CodingProvider::Claude
            && !more_for_day
        {
            let total = connection.query_row(
                "SELECT SUM(tokens) FROM usage_contributions
                 WHERE provider='claude' AND day=?1 AND account=0",
                [&batch.ranking_day],
                |row| row.get::<_, u64>(0),
            )?;
            validate_safe_integer(total)?;
            batch.completed_total = Some(total);
        }
        Ok(result)
    }

    fn prioritize_retirements(
        &mut self,
        connection: &Connection,
        more_for_day: bool,
    ) -> Result<(), UsageSyncError> {
        // A replacement sent before its old key is retired can temporarily
        // double the public total. Keep the pending index order and search
        // only the remaining keys on this Codex day, without sorting the queue.
        if more_for_day && let Some(last) = self.entries.last() {
            let slots = self
                .entries
                .iter()
                .filter(|e| e.superseded.is_none())
                .count();
            if slots == 0 {
                return Ok(());
            }
            let mut query = connection.prepare_cached(
                "SELECT key FROM usage_contributions
                 WHERE pending=1 AND day=?1 AND provider='codex' AND key<?2
                   AND tokens=0 AND account=0
                 ORDER BY key DESC LIMIT ?3",
            )?;
            let mut rows = query.query(params![self.ranking_day, last.key, slots])?;
            while let Some(row) = rows.next()? {
                self.entries.push(Entry {
                    key: checked_key(row.get(0)?)?,
                    tokens: 0,
                    account: false,
                    superseded: Some(true),
                });
            }
        }
        self.entries.sort_by_key(|entry| entry.superseded.is_none());
        self.entries.truncate(256);
        Ok(())
    }

    pub(super) fn ahead_of_snapshot(
        &self,
        connection: &Connection,
        generation: u64,
        today: &str,
    ) -> Result<bool, UsageSyncError> {
        if self.ranking_day != today || self.entries.iter().all(|entry| entry.tokens == 0) {
            return Ok(false);
        }
        let published = super::load_aggregate(connection, generation, self.provider, today)?
            .map_or(0, |stored| stored.aggregate.observed_tokens);
        // Reports and local work can overlap. Compare each sum separately.
        connection
            .query_row(
                "SELECT COALESCE(SUM(tokens) FILTER (WHERE account=0),0) > ?3
                  OR COALESCE(SUM(tokens) FILTER (WHERE account=1),0) > ?3
             FROM usage_contributions WHERE provider=?1 AND day=?2",
                params![provider_database_value(self.provider), today, published],
                |row| row.get(0),
            )
            .map_err(UsageSyncError::from)
    }

    pub(super) fn scoped(&self) -> Result<ScopedContributions<'_>, UsageSyncError> {
        let profile = self
            .profile
            .as_deref()
            .ok_or(UsageSyncError::INVALID_VALUE)?;
        let mut prefix = Sha256::new();
        prefix.update(b"touchgrassbar/profile-usage/v1\0");
        prefix.update(profile);
        prefix.update(provider_database_value(self.provider));
        prefix.update(&self.ranking_day);
        let entries = self
            .entries
            .iter()
            .map(|entry| {
                let digest = prefix.clone().chain_update(&entry.key).finalize();
                Entry {
                    key: format!("{digest:x}"),
                    ..*entry
                }
            })
            .collect();
        Ok(ScopedContributions {
            provider: self.provider,
            ranking_day: &self.ranking_day,
            completed_total: self.completed_total,
            entries,
        })
    }

    pub(super) fn acknowledge(
        &self,
        transaction: &Transaction<'_>,
    ) -> Result<usize, UsageSyncError> {
        let mut update = transaction.prepare_cached(
            "UPDATE usage_contributions SET pending=0
             WHERE provider=?1 AND day=?2 AND key=?3 AND tokens=?4 AND pending=1",
        )?;
        let mut changes = 0;
        for entry in &self.entries {
            changes += update.execute(params![
                provider_database_value(self.provider),
                self.ranking_day,
                entry.key,
                entry.tokens
            ])?;
        }
        Ok(changes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_retires_old_keys_before_replacements_across_batches() {
        let mut db = Connection::open_in_memory().unwrap();
        crate::providers::contributions::install_schema(&db).unwrap();
        // All positive keys sort ahead of the old keys in descending order.
        db.execute_batch(
            "WITH RECURSIVE seq(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM seq WHERE i<300)
             INSERT INTO usage_contributions(provider, day, key, tokens, account)
             SELECT 'codex','2026-08-08',printf('%064x',i),0,0 FROM seq
             UNION ALL
             SELECT 'codex','2026-08-08',printf('%064x',i+300),1,0 FROM seq;",
        )
        .unwrap();
        let load = |db: &Connection| {
            PendingContributions::load(
                db,
                "2026-08-08",
                true,
                "2026-08-08",
                &[CodingProvider::Codex].into(),
                false,
            )
            .unwrap()
        };
        for (size, retired) in [(256, 256), (256, 44), (88, 0)] {
            let batch = load(&db).unwrap();
            assert_eq!(batch.entries.len(), size);
            assert!(
                batch.entries[..retired]
                    .iter()
                    .all(|entry| entry.superseded == Some(true))
            );
            assert!(
                batch.entries[retired..]
                    .iter()
                    .all(|entry| entry.tokens == 1)
            );
            let tx = db.transaction().unwrap();
            assert_eq!(batch.acknowledge(&tx).unwrap(), size);
            tx.commit().unwrap();
        }
        assert!(load(&db).is_none());
    }
}
