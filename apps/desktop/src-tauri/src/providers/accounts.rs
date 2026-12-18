//! Account folders and probe state stay on this Mac. Settings receives local
//! names, slot numbers, connection status, and sanitized quota readings. The
//! panel receives one selected quota and a bounded set of connected names.

use std::{
    env,
    path::{Path, PathBuf},
    thread,
    time::Duration,
};

use rusqlite::{
    Connection, OpenFlags, OptionalExtension, TransactionBehavior, params,
    types::{FromSql, FromSqlError, FromSqlResult, ValueRef},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

use super::{CodingProvider, login};
use crate::{
    lifecycle::provider_storage_key,
    sanitized::{ProviderSnapshot, RefreshAttempt, RefreshFailure},
};

const PAGE_SIZE: usize = 8;

#[derive(Serialize, schemars::JsonSchema)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "status"
)]
pub(crate) enum AccountPage {
    Available {
        #[schemars(length(max = PAGE_SIZE))]
        accounts: Vec<AccountSummary>,
        has_more: bool,
    },
    Unavailable,
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) enum AccountChange {
    Saved,
    Cancelled,
    Busy,
    MissingCli,
    TimedOut,
    Unavailable,
}

#[derive(Debug, PartialEq, Eq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
enum AccountReading {
    Complete,
    Partial,
    Failed,
}

impl AccountReading {
    fn storage_key(&self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Partial => "partial",
            Self::Failed => "failed",
        }
    }
}

impl FromSql for AccountReading {
    fn column_result(value: ValueRef<'_>) -> FromSqlResult<Self> {
        match value.as_str()? {
            "complete" => Ok(Self::Complete),
            "partial" => Ok(Self::Partial),
            "failed" => Ok(Self::Failed),
            _ => Err(FromSqlError::InvalidType),
        }
    }
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct AccountSummary {
    #[schemars(range(min = 1))]
    slot: u32,
    #[schemars(length(min = 1, max = 32))]
    name: Option<String>,
    selected: bool,
    managed: bool,
    connected: bool,
    reading: AccountReading,
    quota: Option<ProviderSnapshot>,
}

const PANEL_DOTS: u32 = 7;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, schemars::JsonSchema)]
struct PanelAccountDot {
    #[schemars(range(min = 1))]
    slot: u32,
    #[schemars(length(min = 1, max = 32))]
    name: Option<String>,
}

/// Connected slots are stable when Settings pages change. Position counts
/// only the connected accounts, including those outside the visible dots.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PanelProviderAccount {
    #[schemars(range(min = 1))]
    pub(crate) slot: u32,
    #[schemars(length(min = 1, max = 32))]
    name: Option<String>,
    #[schemars(range(min = 1))]
    position: u32,
    #[schemars(range(min = 1))]
    total: u32,
    #[schemars(range(min = 1))]
    previous_slot: u32,
    #[schemars(range(min = 1))]
    next_slot: u32,
    #[schemars(length(min = 1, max = PANEL_DOTS))]
    dots: Vec<PanelAccountDot>,
}

pub(crate) struct PanelSelection {
    pub(crate) account: PanelProviderAccount,
    pub(crate) quota: Option<ProviderSnapshot>,
    pub(crate) original_only: bool,
}

fn panel_dots(
    connection: &Connection,
    provider: CodingProvider,
    position: u32,
    total: u32,
) -> rusqlite::Result<Vec<PanelAccountDot>> {
    let offset = position
        .saturating_sub(1 + PANEL_DOTS / 2)
        .min(total.saturating_sub(PANEL_DOTS));
    connection
        .prepare(
            "SELECT slot, name FROM provider_accounts
             WHERE provider = ?1 AND connected = 1 ORDER BY slot LIMIT ?2 OFFSET ?3",
        )?
        .query_map(
            params![provider_storage_key(provider), PANEL_DOTS, offset],
            |row| {
                Ok(PanelAccountDot {
                    slot: row.get(0)?,
                    name: row.get(1)?,
                })
            },
        )?
        .collect()
}

// Keep the outer query open while reading the dots. Both reads then share
// the same SQLite snapshot, even if Settings disconnects an account.
pub(crate) fn panel_selection(
    connection: &Connection,
    provider: CodingProvider,
) -> rusqlite::Result<Option<PanelSelection>> {
    connection
        .query_row(
            "SELECT slot, name, ROW_NUMBER() OVER slots, COUNT(*) OVER (),
                    COALESCE(LAG(slot) OVER slots, MAX(slot) OVER ()),
                    COALESCE(LEAD(slot) OVER slots, MIN(slot) OVER ()), reading, quota_json,
                    slot = 1 AND generation = 1 AND NOT EXISTS (
                       SELECT 1 FROM provider_accounts WHERE provider = ?1 AND slot > 1
                    )
             FROM provider_accounts WHERE provider = ?1 AND connected = 1
             WINDOW slots AS (ORDER BY slot)
             ORDER BY selected DESC, slot LIMIT 1",
            [provider_storage_key(provider)],
            |row| {
                let position = row.get(2)?;
                let total = row.get(3)?;
                Ok(PanelSelection {
                    account: PanelProviderAccount {
                        slot: row.get(0)?,
                        name: row.get(1)?,
                        position,
                        total,
                        previous_slot: row.get(4)?,
                        next_slot: row.get(5)?,
                        dots: panel_dots(connection, provider, position, total)?,
                    },
                    quota: cached_quota(
                        provider,
                        &row.get(6)?,
                        row.get(7)?,
                        OffsetDateTime::now_utc(),
                    ),
                    original_only: row.get(8)?,
                })
            },
        )
        .optional()
}

pub(super) struct Account {
    pub(super) slot: u32,
    pub(super) root: PathBuf,
    pub(super) generation: i64,
    managed: bool,
}

impl Account {
    fn can_read(&self, path: &Path, provider: CodingProvider) -> bool {
        !self.managed || login::is_managed_root(path, provider, &self.root)
    }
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
    let mut accounts = connected(path, provider)?;
    accounts.retain(|account| account.can_read(path, provider));
    Ok(accounts)
}

fn connected(path: &Path, provider: CodingProvider) -> Result<Vec<Account>, ()> {
    let connection = open(path)?;
    connected_accounts(&connection, provider).map_err(|_| ())
}

fn connected_accounts(
    connection: &Connection,
    provider: CodingProvider,
) -> rusqlite::Result<Vec<Account>> {
    let mut statement = connection.prepare(
        "SELECT slot, root, generation, managed FROM provider_accounts
             WHERE provider = ?1 AND connected = 1 ORDER BY slot",
    )?;
    let rows = statement.query_map([provider_storage_key(provider)], |row| {
        let root = row.get::<_, String>(1)?;
        Ok(Account {
            slot: row.get(0)?,
            root: PathBuf::from(root),
            generation: row.get(2)?,
            managed: row.get(3)?,
        })
    })?;
    let mut accounts = Vec::new();
    for row in rows {
        let mut account = row?;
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

/// A missing filter means the retained index covers the connected set.
/// An empty filter means that the user disconnected every account.
pub(crate) fn connected_chart_roots(
    connection: &Connection,
    provider: CodingProvider,
) -> rusqlite::Result<Option<Vec<(u32, PathBuf)>>> {
    if !connection.table_exists(None, "provider_accounts")?
        || !connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM provider_accounts WHERE provider=?1 AND connected=0)",
            [provider_storage_key(provider)],
            |row| row.get::<_, bool>(0),
        )?
    {
        return Ok(None);
    }
    Ok(Some(
        connected_accounts(connection, provider)?
            .into_iter()
            .map(|account| (account.slot, account.root))
            .collect(),
    ))
}

pub(super) fn active_roots(path: &Path, provider: CodingProvider) -> Vec<PathBuf> {
    active(path, provider)
        .unwrap_or_default()
        .into_iter()
        .map(|account| account.root)
        .collect()
}

pub(super) fn has_additional_folders(
    connection: &Connection,
    provider: CodingProvider,
) -> rusqlite::Result<bool> {
    // A provider index can be prepared before the account registry.
    if !connection.table_exists(None, "provider_accounts")? {
        return Ok(false);
    }
    connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM provider_accounts WHERE provider=?1 AND slot>1)",
        [provider_storage_key(provider)],
        |row| row.get(0),
    )
}

pub(super) fn incomplete(path: &Path, provider: CodingProvider) -> bool {
    open(path)
        .and_then(|connection| {
            connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM provider_accounts
             WHERE provider = ?1 AND connected = 1 AND reading != 'complete')",
                    [provider_storage_key(provider)],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(|_| ())
        })
        .unwrap_or(true)
}

pub(crate) fn list(path: &Path, provider: CodingProvider, page: u32) -> AccountPage {
    let offset = i64::from(page) * PAGE_SIZE as i64;
    let Ok(mut accounts) =
        open(path).and_then(|db| read_summaries(&db, provider, PAGE_SIZE + 1, offset))
    else {
        return AccountPage::Unavailable;
    };
    let has_more = accounts.len() > PAGE_SIZE;
    accounts.truncate(PAGE_SIZE);
    AccountPage::Available { accounts, has_more }
}

fn cached_quota(
    provider: CodingProvider,
    reading: &AccountReading,
    raw: Option<String>,
    now: OffsetDateTime,
) -> Option<ProviderSnapshot> {
    let quota = serde_json::from_str::<ProviderSnapshot>(&raw?).ok()?;
    if quota.provider() != provider {
        return None;
    }
    Some(
        if *reading == AccountReading::Failed || quota.needs_refresh(now) {
            quota.transition_on_restore().0
        } else {
            quota
        },
    )
}

fn read_summaries(
    connection: &Connection,
    provider: CodingProvider,
    limit: usize,
    offset: i64,
) -> Result<Vec<AccountSummary>, ()> {
    let now = OffsetDateTime::now_utc();
    connection
        .prepare(
            "SELECT slot, connected, reading, quota_json, name, managed,
                    slot IS (SELECT slot FROM provider_accounts
                             WHERE provider = ?1 AND connected = 1
                             ORDER BY selected DESC, slot LIMIT 1) AS in_menu
             FROM provider_accounts
             WHERE provider = ?1 ORDER BY slot LIMIT ?2 OFFSET ?3",
        )
        .map_err(|_| ())?
        .query_map(
            params![provider_storage_key(provider), limit, offset],
            |row| {
                let reading = row.get::<_, AccountReading>(2)?;
                let quota = cached_quota(provider, &reading, row.get(3)?, now);
                Ok(AccountSummary {
                    slot: row.get(0)?,
                    connected: row.get(1)?,
                    name: row.get(4)?,
                    managed: row.get(5)?,
                    selected: row.get(6)?,
                    reading,
                    quota,
                })
            },
        )
        .map_err(|_| ())?
        .collect::<Result<_, _>>()
        .map_err(|_| ())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn folder_prompt(provider: CodingProvider) -> &'static str {
    match provider {
        CodingProvider::Codex => {
            "Select the CODEX_HOME folder for the other signed-in Codex account."
        }
        CodingProvider::Claude => {
            "Select the CLAUDE_CONFIG_DIR folder for the other signed-in Claude account."
        }
    }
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
    panel.setMessage(Some(&NSString::from_str(folder_prompt(provider))));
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

/// Runs on the GTK main thread. KDE and GNOME show their own dialog through the
/// XDG desktop portal.
#[cfg(target_os = "linux")]
pub(crate) fn choose_folder(provider: CodingProvider) -> Result<Option<PathBuf>, ()> {
    use gtk::prelude::{FileChooserExt, NativeDialogExt};
    let dialog = gtk::FileChooserNative::new(
        Some(folder_prompt(provider)),
        None::<&gtk::Window>,
        gtk::FileChooserAction::SelectFolder,
        Some("Connect"),
        None,
    );
    dialog.set_create_folders(false);
    dialog.set_show_hidden(true);
    let response = dialog.run();
    let folder = dialog.filename();
    dialog.destroy();
    match response {
        gtk::ResponseType::Accept => folder.map(Some).ok_or(()),
        gtk::ResponseType::Cancel | gtk::ResponseType::DeleteEvent => Ok(None),
        _ => Err(()),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn choose_folder(_: CodingProvider) -> Result<Option<PathBuf>, ()> {
    Err(())
}

#[cfg(test)]
pub(crate) fn add(path: &Path, provider: CodingProvider, folder: Option<&Path>) -> Result<(), ()> {
    let Some(folder) = folder else { return Ok(()) };
    connect_folder(path, provider, folder, None, false)
}

pub(crate) fn valid_name(name: &str) -> bool {
    // The Settings input and the generated JS contract count UTF-16 code units.
    !name.chars().any(char::is_control) && (1..=32).contains(&name.trim().encode_utf16().count())
}

pub(crate) fn add_named(
    path: &Path,
    provider: CodingProvider,
    folder: &Path,
    name: &str,
    managed: bool,
) -> Result<(), ()> {
    if !valid_name(name) || (managed && !login::is_managed_root(path, provider, folder)) {
        return Err(());
    }
    connect_folder(path, provider, folder, Some(name.trim()), managed)
}

fn connect_folder(
    path: &Path,
    provider: CodingProvider,
    folder: &Path,
    name: Option<&str>,
    managed: bool,
) -> Result<(), ()> {
    let folder = folder.canonicalize().map_err(|_| ())?;
    // A verified, freshly signed-in profile can have neither history nor an
    // on-disk auth file when the provider uses Keychain.
    let valid = managed
        || match provider {
            CodingProvider::Codex => {
                folder.join("sessions").is_dir() || folder.join("auth.json").is_file()
            }
            CodingProvider::Claude => {
                folder.join("projects").is_dir() || folder.join(".claude.json").is_file()
            }
        };
    if !folder.is_dir() || !valid {
        return Err(());
    }
    let is_default = default_root(provider)
        .and_then(|root| root.canonicalize().ok())
        .as_ref()
        == Some(&folder);
    if managed && is_default {
        return Err(());
    }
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
    let existing = transaction
        .query_row(
            "SELECT connected FROM provider_accounts WHERE provider = ?1 AND root = ?2",
            params![provider, root],
            |row| row.get::<_, bool>(0),
        )
        .optional()
        .map_err(|_| ())?;
    if let Some(connected) = existing {
        if connected && name.is_some() {
            return Err(());
        }
        transaction.execute(
            "UPDATE provider_accounts SET connected = 1, generation = generation + (connected = 0),
                    name = COALESCE(?3, name)
             WHERE provider = ?1 AND root = ?2",
            params![provider, root, name],
        ).map_err(|_| ())?;
    } else {
        transaction.execute(
            "INSERT INTO provider_accounts (provider, slot, root, connected, generation, reading, name, managed)
             SELECT ?1, MAX(slot) + 1, ?2, 1, 1, 'complete', ?3, ?4
             FROM provider_accounts WHERE provider = ?1",
            params![provider, root, name, managed],
        ).map_err(|_| ())?;
    }
    transaction.commit().map_err(|_| ())
}

pub(crate) fn rename(
    path: &Path,
    provider: CodingProvider,
    slot: u32,
    name: &str,
) -> Result<(), ()> {
    if !valid_name(name) {
        return Err(());
    }
    let updated = open(path)?
        .execute(
            "UPDATE provider_accounts SET name = ?3 WHERE provider = ?1 AND slot = ?2",
            params![provider_storage_key(provider), slot, name.trim()],
        )
        .map_err(|_| ())?;
    (updated == 1).then_some(()).ok_or(())
}

pub(crate) fn select(path: &Path, provider: CodingProvider, slot: u32) -> Result<(), ()> {
    // Change the old and new rows atomically. A stale selection must not
    // clear the current choice if the target has since disconnected.
    let updated = open(path)?
        .execute(
            "UPDATE provider_accounts SET selected = (slot = ?2)
             WHERE provider = ?1 AND (selected = 1 OR slot = ?2)
               AND EXISTS (SELECT 1 FROM provider_accounts
                           WHERE provider = ?1 AND slot = ?2 AND connected = 1)",
            params![provider_storage_key(provider), slot],
        )
        .map_err(|_| ())?;
    (updated > 0).then_some(()).ok_or(())
}

pub(crate) fn managed_root(
    path: &Path,
    provider: CodingProvider,
    slot: u32,
) -> Result<PathBuf, ()> {
    open(path)?
        .query_row(
            "SELECT root FROM provider_accounts WHERE provider = ?1 AND slot = ?2
             AND managed = 1 AND connected = 1",
            params![provider_storage_key(provider), slot],
            |row| row.get::<_, String>(0).map(PathBuf::from),
        )
        .map_err(|_| ())
}

pub(crate) fn set_connected(
    path: &Path,
    provider: CodingProvider,
    slot: u32,
    connected: bool,
) -> Result<(), ()> {
    let updated = open(path)?.execute(
        "UPDATE provider_accounts SET connected = ?3, generation = generation + (connected != ?3),
                selected = selected AND ?3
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
    let state = match &reading {
        None => AccountReading::Failed,
        Some(value) if value.partial => AccountReading::Partial,
        Some(_) => AccountReading::Complete,
    };
    let quota = reading
        .map(|value| serde_json::to_string(&value.quota))
        .transpose()
        .map_err(|_| ())?;
    open(path)?
        .execute(
            "UPDATE provider_accounts SET quota_json = COALESCE(?4, quota_json), reading = ?5
         WHERE provider = ?1 AND slot = ?2 AND generation = ?3 AND connected = 1",
            params![
                provider_storage_key(provider),
                account.slot,
                account.generation,
                quota,
                state.storage_key()
            ],
        )
        .map_err(|_| ())?;
    Ok(())
}

// Refresh every connected account. Only the selected account supplies the panel quota.
pub(super) fn refresh(
    path: &Path,
    provider: CodingProvider,
    attempt: &RefreshAttempt,
    observe: impl Fn(&Account, &RefreshAttempt) -> Result<Reading, RefreshFailure> + Sync,
) -> Result<Option<ProviderSnapshot>, RefreshFailure> {
    let accounts = connected(path, provider).map_err(|_| RefreshFailure::SourceUnavailable)?;
    let probe = |account: &Account| {
        let bounded = attempt.bounded_to(Duration::from_secs(30));
        let reading = account
            .can_read(path, provider)
            .then(|| observe(account, &bounded).ok())
            .flatten();
        attempt.remaining()?;
        record(path, provider, account, reading).map_err(|_| RefreshFailure::SourceUnavailable)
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
    let connection = open(path).map_err(|_| RefreshFailure::SourceUnavailable)?;
    let selection =
        panel_selection(&connection, provider).map_err(|_| RefreshFailure::SourceUnavailable)?;
    let unavailable = Some(ProviderSnapshot::Unavailable {
        provider,
        quota_lanes: [],
    });
    let Some(primary) = selection else {
        return Ok(unavailable);
    };
    if primary.quota.is_none() {
        // Once another slot exists, the cached panel quota may belong to a
        // disconnected profile. Only the original account can inherit it.
        let original_only = primary.original_only && accounts.len() == 1;
        return Ok(if original_only { None } else { unavailable });
    }
    Ok(primary.quota)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::DirBuilderExt};

    fn managed_folder(base: &Path, provider: CodingProvider) -> PathBuf {
        let folder = base
            .join("provider-profiles")
            .join(provider_storage_key(provider))
            .join("profile-0123456789abcdef0123456789abcdef");
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&folder)
            .unwrap();
        folder.canonicalize().unwrap()
    }

    #[test]
    fn redirected_profiles_are_not_used_for_history_or_quota() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("accounts.sqlite3");
        crate::database::prepare(&db).unwrap();
        for provider in [CodingProvider::Codex, CodingProvider::Claude] {
            let folder = managed_folder(temp.path(), provider);
            add_named(&db, provider, &folder, "Studio", true).unwrap();
            assert!(active_roots(&db, provider).contains(&folder));
            let other = folder.with_file_name("other");
            fs::rename(&folder, &other).unwrap();
            std::os::unix::fs::symlink(&other, &folder).unwrap();
            assert!(!active_roots(&db, provider).contains(&folder));
            refresh(&db, provider, &RefreshAttempt::test(), |account, _| {
                assert_eq!(account.slot, 1);
                Err(RefreshFailure::SourceUnavailable)
            })
            .unwrap();
            let AccountPage::Available { accounts, .. } = list(&db, provider, 0) else {
                panic!("accounts unavailable")
            };
            assert_eq!(accounts[1].reading, AccountReading::Failed);
        }
    }

    #[test]
    fn existing_accounts_keep_the_first_connected_quota_after_upgrade() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("accounts.sqlite3");
        fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/releases/v0.3.1/touchgrassbar.sqlite3"
            ),
            &db,
        )
        .unwrap();
        crate::database::prepare(&db).unwrap();
        for provider in [CodingProvider::Codex, CodingProvider::Claude] {
            let page = serde_json::to_value(list(&db, provider, 0)).unwrap();
            let first = &page["accounts"][0];
            assert_eq!(first["slot"], 1);
            assert_eq!(first["selected"], true);
            assert_eq!(first["managed"], false);
            assert!(first["name"].is_null());
        }
    }

    #[test]
    fn setup_and_reconnect_preserve_named_profiles_without_exposing_their_folders() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("accounts.sqlite3");
        crate::database::prepare(&db).unwrap();
        for provider in [CodingProvider::Codex, CodingProvider::Claude] {
            let folder = managed_folder(temp.path(), provider);
            rename(&db, provider, 1, " Personal ").unwrap();
            assert!(add_named(&db, provider, temp.path(), "Other", true).is_err());
            assert!(add_named(&db, provider, &folder, "Work", false).is_err());
            add_named(&db, provider, &folder, "  Work  ", true).unwrap();
            let resolved = folder.canonicalize().unwrap();
            assert_eq!(managed_root(&db, provider, 2).unwrap(), resolved);
            assert!(managed_root(&db, provider, 1).is_err());
            set_connected(&db, provider, 2, false).unwrap();
            assert!(managed_root(&db, provider, 2).is_err());
            fs::create_dir_all(folder.join("sessions")).unwrap();
            fs::create_dir_all(folder.join("projects")).unwrap();
            add(&db, provider, Some(&folder)).unwrap();
            crate::database::prepare(&db).unwrap();
            let AccountPage::Available { accounts, .. } = list(&db, provider, 0) else {
                panic!("accounts unavailable")
            };
            assert_eq!(accounts.len(), 2);
            assert_eq!(accounts[0].name.as_deref(), Some("Personal"));
            assert_eq!(accounts[1].name.as_deref(), Some("Work"));
            assert!(accounts[1].connected && accounts[1].managed);
            assert!(
                !serde_json::to_string(&accounts)
                    .unwrap()
                    .contains("provider-profiles")
            );
        }
    }

    #[test]
    fn existing_folder_setup_never_renames_a_connected_account_or_adds_it_twice() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("accounts.sqlite3");
        crate::database::prepare(&db).unwrap();
        let provider = CodingProvider::Codex;
        let folder = temp.path().join("work");
        fs::create_dir_all(folder.join("sessions")).unwrap();
        add_named(&db, provider, &folder, "Studio", false).unwrap();
        assert!(add_named(&db, provider, &folder.join("."), "Other", false).is_err());
        for invalid in [
            " ",
            "Office\t",
            "line\nbreak",
            &"X".repeat(33),
            &"🌱".repeat(17),
        ] {
            assert!(rename(&db, provider, 2, invalid).is_err());
        }
        let AccountPage::Available { accounts, .. } = list(&db, provider, 0) else {
            panic!("accounts unavailable")
        };
        assert_eq!(accounts.len(), 2);
        assert_eq!(accounts[1].name.as_deref(), Some("Studio"));
        set_connected(&db, provider, 2, false).unwrap();
        add_named(&db, provider, &folder, "Office", false).unwrap();
        let AccountPage::Available { accounts, .. } = list(&db, provider, 0) else {
            panic!("accounts unavailable")
        };
        assert_eq!(accounts.len(), 2);
        assert!(accounts[1].connected);
        assert_eq!(accounts[1].name.as_deref(), Some("Office"));
    }

    #[test]
    fn panel_uses_the_selected_connected_account_across_pages_and_restarts() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("accounts.sqlite3");
        crate::database::prepare(&db).unwrap();
        let provider = CodingProvider::Claude;
        for index in 0..8 {
            let folder = temp.path().join(format!("config-{index}"));
            fs::create_dir_all(folder.join("projects")).unwrap();
            add_named(&db, provider, &folder, &format!("Account {index}"), false).unwrap();
        }
        let selected = |provider, page| {
            let AccountPage::Available { accounts, .. } = list(&db, provider, page) else {
                panic!("accounts unavailable")
            };
            accounts
                .into_iter()
                .filter(|a| a.selected)
                .map(|a| a.slot)
                .collect::<Vec<_>>()
        };
        select(&db, provider, 2).unwrap();
        select(&db, provider, 9).unwrap();
        assert!(select(&db, provider, 10).is_err());
        crate::database::prepare(&db).unwrap();
        assert!(selected(provider, 0).is_empty());
        assert_eq!(selected(provider, 1), [9]);
        assert_eq!(selected(CodingProvider::Codex, 0), [1]);
        let now = OffsetDateTime::now_utc();
        let quota = |slot: u32| ProviderSnapshot::Current {
            provider,
            observed_at: now
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap(),
            quota_lanes: vec![crate::sanitized::QuotaLane {
                label: "Weekly limit".into(),
                unit: "percent".into(),
                allowance: Some(100.0),
                remaining: Some(f64::from(slot)),
                reset_at: Some(
                    (now + time::Duration::days(1))
                        .format(&time::format_description::well_known::Rfc3339)
                        .unwrap(),
                ),
            }],
        };
        let panel = refresh(&db, provider, &RefreshAttempt::test(), |account, _| {
            Ok(Reading {
                quota: quota(account.slot),
                partial: false,
            })
        })
        .unwrap();
        assert_eq!(panel, Some(quota(9)));
        set_connected(&db, provider, 9, false).unwrap();
        assert!(select(&db, provider, 9).is_err());
        assert_eq!(selected(provider, 0), [1]);
        set_connected(&db, provider, 9, true).unwrap();
        assert_eq!(selected(provider, 0), [1]);
        assert!(selected(provider, 1).is_empty());
    }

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
            let connection = open(&db).unwrap();
            let chart = || connected_chart_roots(&connection, provider).unwrap();
            assert!(chart().is_none());
            let both = active_roots(&db, provider);
            assert_eq!(both.len(), 2);
            assert!(both.contains(&folder.canonicalize().unwrap()));
            let AccountPage::Available {
                accounts: summaries,
                ..
            } = list(&db, provider, 0)
            else {
                panic!("accounts unavailable")
            };
            assert_eq!(summaries.len(), 2);
            assert!(
                !serde_json::to_string(&summaries)
                    .unwrap()
                    .contains("private-work")
            );

            set_connected(&db, provider, 2, false).unwrap();
            crate::database::prepare(&db).unwrap();
            assert_eq!(active_roots(&db, provider), default);
            assert_eq!(chart(), Some(vec![(1, default[0].clone())]));
            set_connected(&db, provider, 2, true).unwrap();
            assert_eq!(active_roots(&db, provider), both);
            assert!(chart().is_none());
            set_connected(&db, provider, 1, false).unwrap();
            assert_eq!(
                active_roots(&db, provider),
                [folder.canonicalize().unwrap()]
            );
            assert_eq!(chart(), Some(vec![(2, folder.canonicalize().unwrap())]));
            set_connected(&db, provider, 2, false).unwrap();
            assert_eq!(chart(), Some(Vec::new()));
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
        let panel = refresh(&db, provider, &attempt, |account, _| {
            Ok(Reading {
                quota: quota(if account.slot == 1 { 80.0 } else { 40.0 }),
                partial: account.slot == 1,
            })
        })
        .unwrap();
        assert_eq!(panel, Some(quota(80.0)));
        assert!(incomplete(&db, provider));
        let AccountPage::Available { accounts, .. } = list(&db, provider, 0) else {
            panic!("accounts unavailable")
        };
        assert_eq!(accounts[0].reading, AccountReading::Partial);
        assert_eq!(accounts[0].quota, Some(quota(80.0)));
        let panel = refresh(&db, provider, &attempt, |account, _| {
            if account.slot == 1 {
                return Err(RefreshFailure::SourceUnavailable);
            }
            Ok(Reading {
                quota: quota(30.0),
                partial: false,
            })
        })
        .unwrap();
        let AccountPage::Available {
            accounts: summaries,
            ..
        } = list(&db, provider, 0)
        else {
            panic!("accounts unavailable")
        };
        assert_eq!(summaries[0].reading, AccountReading::Failed);
        assert_eq!(panel, Some(quota(80.0).transition_on_restore().0));
        assert_eq!(summaries[0].quota, panel);
        assert_eq!(summaries[1].reading, AccountReading::Complete);
        assert_eq!(summaries[1].quota, Some(quota(30.0)));
    }

    #[test]
    fn disconnecting_the_selected_profile_cannot_lend_its_quota_to_the_default() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("accounts.sqlite3");
        crate::database::prepare(&db).unwrap();
        let provider = CodingProvider::Claude;
        let folder = managed_folder(temp.path(), provider);
        add_named(&db, provider, &folder, "Studio", true).unwrap();
        select(&db, provider, 2).unwrap();
        set_connected(&db, provider, 2, false).unwrap();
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

    #[test]
    fn settings_pages_keep_disconnected_accounts_and_read_failures_private() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("accounts.sqlite3");
        let provider = CodingProvider::Codex;
        assert!(matches!(list(&db, provider, 0), AccountPage::Unavailable));
        crate::database::prepare(&db).unwrap();
        for index in 0..8 {
            let folder = temp.path().join(format!("config-{index}"));
            fs::create_dir_all(folder.join("sessions")).unwrap();
            add(&db, provider, Some(&folder)).unwrap();
        }
        set_connected(&db, provider, 9, false).unwrap();
        let AccountPage::Available {
            accounts,
            has_more: true,
        } = list(&db, provider, 0)
        else {
            panic!("first page")
        };
        assert_eq!(accounts.len(), 8);
        assert_eq!(accounts[7].slot, 8);
        let AccountPage::Available {
            accounts,
            has_more: false,
        } = list(&db, provider, 1)
        else {
            panic!("second page")
        };
        assert_eq!(accounts.len(), 1);
        assert_eq!(accounts[0].slot, 9);
        assert!(!accounts[0].connected);
    }
}
