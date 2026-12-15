//! Account folders and probe state stay on this Mac. Only slot numbers and
//! sanitized quota readings can cross the Settings boundary.

use std::{
    env,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use serde::Serialize;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

use super::CodingProvider;
use crate::{
    lifecycle::provider_storage_key,
    sanitized::{ProviderSnapshot, RefreshAttempt, RefreshFailure},
};

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct AccountSummary {
    #[schemars(range(min = 1))]
    slot: u32,
    connected: bool,
    failed: bool,
    quota: Option<ProviderSnapshot>,
}

pub(super) struct Account {
    pub(super) slot: u32,
    pub(super) root: PathBuf,
    pub(super) generation: i64,
}

fn default_root(provider: CodingProvider) -> Option<PathBuf> {
    let (variable, fallback) = match provider {
        CodingProvider::Codex => ("CODEX_HOME", ".codex"),
        CodingProvider::Claude => ("CLAUDE_CONFIG_DIR", ".claude"),
    };
    let path = env::var_os(variable)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    if let Some(path) = path.as_ref().filter(|path| path.is_absolute()) {
        return Some(path.clone());
    }
    Some(PathBuf::from(env::var_os("HOME")?).join(path.unwrap_or_else(|| fallback.into())))
}

fn open(path: &Path) -> Result<Connection, ()> {
    Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE).map_err(|_| ())
}

pub(super) fn active(path: &Path, provider: CodingProvider) -> Result<Vec<Account>, ()> {
    let connection = open(path)?;
    let mut statement = connection
        .prepare(
            "SELECT slot, root, generation FROM provider_accounts
         WHERE provider = ?1 AND connected = 1 ORDER BY slot",
        )
        .map_err(|_| ())?;
    let rows = statement
        .query_map([provider_storage_key(provider)], |row| {
            let root = row.get::<_, String>(1)?;
            Ok(Account {
                slot: row.get(0)?,
                root: PathBuf::from(root),
                generation: row.get(2)?,
            })
        })
        .map_err(|_| ())?;
    let mut accounts = Vec::new();
    for row in rows {
        let mut account = row.map_err(|_| ())?;
        if account.slot == 1 {
            let Some(root) = default_root(provider) else {
                continue;
            };
            account.root = root;
        }
        accounts.push(account);
    }
    Ok(accounts)
}

pub(super) fn active_roots(path: &Path, provider: CodingProvider) -> Vec<PathBuf> {
    active(path, provider)
        .unwrap_or_default()
        .into_iter()
        .map(|account| account.root)
        .collect()
}

pub(super) fn incomplete(path: &Path, provider: CodingProvider) -> bool {
    open(path)
        .and_then(|connection| {
            connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM provider_accounts
             WHERE provider = ?1 AND connected = 1 AND failed = 1)",
                    [provider_storage_key(provider)],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(|_| ())
        })
        .unwrap_or(true)
}

pub(crate) fn list(path: &Path, provider: CodingProvider) -> Result<Vec<AccountSummary>, ()> {
    let connection = open(path)?;
    let now = OffsetDateTime::now_utc();
    connection
        .prepare(
            "SELECT slot, connected, failed, quota_json FROM provider_accounts
         WHERE provider = ?1 ORDER BY slot",
        )
        .map_err(|_| ())?
        .query_map([provider_storage_key(provider)], |row| {
            let quota = row
                .get::<_, Option<String>>(3)?
                .and_then(|value| serde_json::from_str::<ProviderSnapshot>(&value).ok())
                .filter(|quota| quota.provider() == provider)
                .map(|quota| {
                    if quota.needs_refresh(now) {
                        quota.transition_on_restore().0
                    } else {
                        quota
                    }
                });
            Ok(AccountSummary {
                slot: row.get(0)?,
                connected: row.get(1)?,
                failed: row.get(2)?,
                quota,
            })
        })
        .map_err(|_| ())?
        .collect::<Result<_, _>>()
        .map_err(|_| ())
}

#[cfg(target_os = "macos")]
pub(crate) fn choose_folder(provider: CodingProvider) -> Result<Option<PathBuf>, ()> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSModalResponseCancel, NSModalResponseOK, NSOpenPanel};
    use objc2_foundation::NSString;
    let panel = NSOpenPanel::openPanel(MainThreadMarker::new().ok_or(())?);
    panel.setCanChooseDirectories(true);
    panel.setCanChooseFiles(false);
    panel.setCanCreateDirectories(false);
    panel.setShowsHiddenFiles(true);
    panel.setPrompt(Some(&NSString::from_str("Connect")));
    panel.setMessage(Some(&NSString::from_str(match provider {
        CodingProvider::Codex => {
            "Select the CODEX_HOME folder for the other signed-in Codex account."
        }
        CodingProvider::Claude => {
            "Select the CLAUDE_CONFIG_DIR folder for the other signed-in Claude account."
        }
    })));
    let response = panel.runModal();
    if response == NSModalResponseOK {
        panel
            .URL()
            .and_then(|url| url.to_file_path())
            .map(Some)
            .ok_or(())
    } else if response == NSModalResponseCancel {
        Ok(None)
    } else {
        Err(())
    }
}

#[cfg(not(target_os = "macos"))]
pub(crate) fn choose_folder(_: CodingProvider) -> Result<Option<PathBuf>, ()> {
    Err(())
}

pub(crate) fn add(path: &Path, provider: CodingProvider, folder: Option<&Path>) -> Result<(), ()> {
    let Some(folder) = folder else { return Ok(()) };
    let folder = folder.canonicalize().map_err(|_| ())?;
    let valid = match provider {
        CodingProvider::Codex => {
            folder.join("sessions").is_dir() || folder.join("auth.json").is_file()
        }
        CodingProvider::Claude => {
            folder.join("projects").is_dir() || folder.join(".claude.json").is_file()
        }
    };
    if !valid {
        return Err(());
    }
    let is_default = default_root(provider)
        .and_then(|root| root.canonicalize().ok())
        .as_ref()
        == Some(&folder);
    let root = if is_default {
        ""
    } else {
        folder.to_str().ok_or(())?
    };
    let mut connection = open(path)?;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|_| ())?;
    let provider = provider_storage_key(provider);
    let updated = transaction
        .execute(
            "UPDATE provider_accounts SET connected = 1, generation = generation + (connected = 0)
         WHERE provider = ?1 AND root = ?2",
            params![provider, root],
        )
        .map_err(|_| ())?;
    if updated == 0 {
        transaction.execute(
            "INSERT INTO provider_accounts (provider, slot, root, connected, generation, failed)
             SELECT ?1, MAX(slot) + 1, ?2, 1, 1, 0 FROM provider_accounts WHERE provider = ?1",
            params![provider, root],
        ).map_err(|_| ())?;
    }
    transaction.commit().map_err(|_| ())
}

pub(crate) fn set_connected(
    path: &Path,
    provider: CodingProvider,
    slot: u32,
    connected: bool,
) -> Result<(), ()> {
    let updated = open(path)?.execute(
        "UPDATE provider_accounts SET connected = ?3, generation = generation + (connected != ?3)
         WHERE provider = ?1 AND slot = ?2",
        params![provider_storage_key(provider), slot, connected],
    ).map_err(|_| ())?;
    (updated == 1).then_some(()).ok_or(())
}

pub(super) fn probe_directory(database: &Path, root: &Path) -> PathBuf {
    let parent = database.parent().unwrap_or_else(|| Path::new(""));
    if default_root(CodingProvider::Claude).as_deref() == Some(root) {
        return parent.join("claude-quota-probe");
    }
    let digest = Sha256::digest(root.as_os_str().as_encoded_bytes());
    parent.join(format!("claude-quota-probe-{digest:x}"))
}

pub(super) struct Reading {
    pub(super) quota: ProviderSnapshot,
    pub(super) partial: bool,
}

fn record(
    path: &Path,
    provider: CodingProvider,
    account: &Account,
    reading: Option<Reading>,
) -> Result<(), ()> {
    let failed = reading.as_ref().is_none_or(|value| value.partial);
    let quota = reading
        .map(|value| serde_json::to_string(&value.quota))
        .transpose()
        .map_err(|_| ())?;
    open(path)?
        .execute(
            "UPDATE provider_accounts SET quota_json = COALESCE(?4, quota_json), failed = ?5
         WHERE provider = ?1 AND slot = ?2 AND generation = ?3 AND connected = 1",
            params![
                provider_storage_key(provider),
                account.slot,
                account.generation,
                quota,
                failed
            ],
        )
        .map_err(|_| ())?;
    Ok(())
}

// Keep the panel on the first connected account. Settings shows each reading separately.
pub(super) fn refresh(
    path: &Path,
    provider: CodingProvider,
    attempt: &RefreshAttempt,
    observe: impl Fn(&Account, &RefreshAttempt) -> Result<Reading, RefreshFailure> + Sync,
) -> Result<Option<ProviderSnapshot>, RefreshFailure> {
    let accounts = active(path, provider).map_err(|_| RefreshFailure::SourceUnavailable)?;
    let probe = |account: &Account| {
        let bounded = attempt.bounded_to(Duration::from_secs(30));
        let reading = observe(account, &bounded);
        attempt.remaining()?;
        record(path, provider, account, reading.ok()).map_err(|_| RefreshFailure::SourceUnavailable)
    };
    for batch in accounts.chunks(4) {
        attempt.remaining()?;
        if let [single] = batch {
            probe(single)?;
            continue;
        }
        thread::scope(|scope| {
            let workers = batch
                .iter()
                .map(|account| scope.spawn(|| probe(account)))
                .collect::<Vec<_>>();
            for worker in workers {
                worker
                    .join()
                    .map_err(|_| RefreshFailure::SourceUnavailable)??;
            }
            Ok(())
        })?;
    }
    attempt.remaining()?;
    let summaries = list(path, provider).map_err(|_| RefreshFailure::SourceUnavailable)?;
    let unavailable = Some(ProviderSnapshot::Unavailable {
        provider,
        quota_lanes: [],
    });
    let Some(primary) = summaries.into_iter().find(|summary| summary.connected) else {
        return Ok(unavailable);
    };
    if primary.quota.is_none() {
        // Only a single, original account can inherit a pre-upgrade panel reading.
        return Ok(
            if primary.slot == 1 && accounts.len() == 1 && accounts[0].generation == 1 {
                None
            } else {
                unavailable
            },
        );
    }
    Ok(primary.quota.map(|quota| {
        if primary.failed {
            quota.transition_on_restore().0
        } else {
            quota
        }
    }))
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn cancelled_setup_and_reconnection_leave_the_other_account_active() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("accounts.sqlite3");
        crate::database::prepare(&db).unwrap();
        for provider in [CodingProvider::Codex, CodingProvider::Claude] {
            let default = active_roots(&db, provider);
            assert_eq!(default.len(), 1);
            let folder = temp.path().join("private-work");
            fs::create_dir_all(folder.join("sessions")).unwrap();
            fs::create_dir_all(folder.join("projects")).unwrap();
            add(&db, provider, None).unwrap();
            assert_eq!(active_roots(&db, provider), default);
            add(&db, provider, Some(&folder)).unwrap();
            add(&db, provider, Some(&folder)).unwrap();
            let both = active_roots(&db, provider);
            assert_eq!(both.len(), 2);
            assert!(both.contains(&folder.canonicalize().unwrap()));
            let summaries = list(&db, provider).unwrap();
            assert_eq!(summaries.len(), 2);
            assert!(
                !serde_json::to_string(&summaries)
                    .unwrap()
                    .contains("private-work")
            );

            set_connected(&db, provider, 2, false).unwrap();
            crate::database::prepare(&db).unwrap();
            assert_eq!(active_roots(&db, provider), default);
            set_connected(&db, provider, 2, true).unwrap();
            assert_eq!(active_roots(&db, provider), both);
            set_connected(&db, provider, 1, false).unwrap();
            assert_eq!(
                active_roots(&db, provider),
                [folder.canonicalize().unwrap()]
            );
        }
    }

    #[test]
    fn expired_login_preserves_only_its_last_quota_while_another_account_updates() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("accounts.sqlite3");
        crate::database::prepare(&db).unwrap();
        let provider = CodingProvider::Claude;
        let folder = temp.path().join("private-work");
        fs::create_dir_all(folder.join("projects")).unwrap();
        add(&db, provider, Some(&folder)).unwrap();
        let now = OffsetDateTime::now_utc();
        let quota = |remaining| ProviderSnapshot::Current {
            provider,
            observed_at: now
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap(),
            quota_lanes: vec![crate::sanitized::QuotaLane {
                label: "Weekly limit".into(),
                unit: "percent".into(),
                allowance: Some(100.0),
                remaining: Some(remaining),
                reset_at: Some(
                    (now + time::Duration::days(1))
                        .format(&time::format_description::well_known::Rfc3339)
                        .unwrap(),
                ),
            }],
        };
        let attempt = RefreshAttempt::test();
        refresh(&db, provider, &attempt, |account, _| {
            Ok(Reading {
                quota: quota(if account.slot == 1 { 80.0 } else { 40.0 }),
                partial: false,
            })
        })
        .unwrap();
        refresh(&db, provider, &attempt, |account, _| {
            if account.slot == 1 {
                return Err(RefreshFailure::SourceUnavailable);
            }
            Ok(Reading {
                quota: quota(30.0),
                partial: false,
            })
        })
        .unwrap();
        let summaries = list(&db, provider).unwrap();
        assert!(summaries[0].failed);
        assert_eq!(summaries[0].quota, Some(quota(80.0)));
        assert!(!summaries[1].failed);
        assert_eq!(summaries[1].quota, Some(quota(30.0)));
    }

    #[test]
    fn disconnect_never_assigns_the_old_quota_to_an_unavailable_account() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("accounts.sqlite3");
        crate::database::prepare(&db).unwrap();
        let provider = CodingProvider::Codex;
        let folder = temp.path().join("private-work");
        fs::create_dir_all(folder.join("sessions")).unwrap();
        add(&db, provider, Some(&folder)).unwrap();
        set_connected(&db, provider, 1, false).unwrap();
        let panel = refresh(&db, provider, &RefreshAttempt::test(), |_, _| {
            Err(RefreshFailure::SourceUnavailable)
        })
        .unwrap();
        assert_eq!(
            panel,
            Some(ProviderSnapshot::Unavailable {
                provider,
                quota_lanes: []
            })
        );
    }
}
