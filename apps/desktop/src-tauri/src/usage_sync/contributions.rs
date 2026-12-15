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
             WHERE pending=1 AND day BETWEEN date(?1, ?2) AND ?3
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
            enabled.contains(&CodingProvider::Claude)
        ])?;
        let mut result = None;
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
                return Ok(result);
            }
            let tokens = row.get::<_, u64>(3)?;
            validate_safe_integer(tokens)?;
            let key = row.get::<_, String>(2)?;
            if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(UsageSyncError::STORAGE_UNAVAILABLE);
            }
            batch.entries.push(Entry {
                key,
                tokens,
                account: row.get(4)?,
                superseded: (tokens == 0 && provider == CodingProvider::Claude).then_some(true),
            });
        }
        // The last batch can confirm that every message in a Claude snapshot
        // has a key. An older copy then cannot undo a replacement on another Mac.
        if let Some(batch) = &mut result
            && batch.provider == CodingProvider::Claude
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
