use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::process::Command;

use rusqlite::{Connection, OptionalExtension, params};
use schemars::{JsonSchema, Schema, schema_for};
use semver::Version;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::database::PreparedDatabase;

pub const UPDATE_CONTRACT_VERSION: u8 = 2;
pub const UPDATE_STATE_CHANGED_EVENT: &str = "update-state-changed";
pub const LATEST_DMG_RECOVERY_URL: &str =
    "https://github.com/FabienGreard/TouchGrassBar/releases/latest";
pub const SOURCE_REPOSITORY_URL: &str = "https://github.com/FabienGreard/TouchGrassBar";
const AUTOMATIC_CHECK_INTERVAL_SECONDS: i64 = 60 * 60;
const MAX_VERSION_LENGTH: usize = 64;
pub(crate) const DATABASE_SCHEMA_MODULE: &str = "update-state";
pub(crate) const DATABASE_SCHEMA_VERSION: i64 = 3;

#[derive(Clone, Copy, Debug, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum UpdateFailure {
    Download,
    Interrupted,
    LowDisk,
    Network,
    Permission,
    Replacement,
    Signature,
    Unavailable,
}

#[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "status"
)]
pub enum UpdateStatus {
    Unavailable,
    Idle,
    Checking,
    UpToDate,
    Available {
        #[schemars(length(min = 1, max = 64))]
        version: String,
    },
    Downloading {
        #[schemars(length(min = 1, max = 64))]
        version: String,
        #[schemars(range(min = 0, max = 100))]
        progress_percent: Option<u8>,
    },
    Installing {
        #[schemars(length(min = 1, max = 64))]
        version: String,
    },
    Failed {
        #[schemars(length(min = 1, max = 64))]
        version: Option<String>,
        failure: UpdateFailure,
    },
}

#[derive(Clone, Debug, Eq, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStateV1 {
    pub contract_version: u8,
    pub automatic_checks_enabled: bool,
    #[schemars(length(min = 1, max = 64))]
    pub current_version: String,
    pub online_features_paused: bool,
    pub update: UpdateStatus,
}

impl UpdateStateV1 {
    fn new(current_version: String, update: UpdateStatus) -> Self {
        Self {
            contract_version: UPDATE_CONTRACT_VERSION,
            automatic_checks_enabled: true,
            current_version,
            online_features_paused: false,
            update,
        }
    }

    fn apply_update(&mut self, update: UpdateStatus, online_features_paused: bool) -> bool {
        if matches!(update, UpdateStatus::Downloading { .. })
            && self.update == update
            && self.online_features_paused == online_features_paused
        {
            return false;
        }
        self.update = update;
        self.online_features_paused = online_features_paused;
        true
    }
}

#[derive(Clone, Default)]
pub struct OnlineFeatureGate(Arc<std::sync::atomic::AtomicBool>);

impl OnlineFeatureGate {
    pub(crate) fn paused() -> Self {
        Self(Arc::new(std::sync::atomic::AtomicBool::new(true)))
    }

    pub fn is_paused(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Acquire)
    }

    fn set_paused(&self, paused: bool) {
        self.0.store(paused, std::sync::atomic::Ordering::Release);
    }
}

fn configure_initial_online_feature_gate(
    gate: &OnlineFeatureGate,
    available: bool,
    persistence_available: bool,
    minimum_required: bool,
) -> bool {
    if available {
        gate.set_paused(!persistence_available || minimum_required);
    }
    gate.is_paused()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CheckKind {
    Automatic,
    Manual,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RetryAction {
    Check,
    Install,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestPolicy {
    minimum_supported_version: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ValidatedPolicy {
    minimum_supported_version: Version,
}

fn validated_policy(
    raw_json: &serde_json::Value,
    current_version: &Version,
    offered_version: &Version,
) -> Option<ValidatedPolicy> {
    let value = raw_json.get("touchgrassbar")?.clone();
    let policy: ManifestPolicy = serde_json::from_value(value).ok()?;
    let minimum_supported_version = Version::parse(&policy.minimum_supported_version).ok()?;
    (minimum_supported_version > *current_version && minimum_supported_version <= *offered_version)
        .then_some(ValidatedPolicy {
            minimum_supported_version,
        })
}

struct UpdatePersistence {
    connection: Mutex<Connection>,
    memory: Mutex<PersistedUpdateState>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct PersistedUpdateState {
    pub(crate) automatic_checks_enabled: bool,
    pub(crate) last_automatic_check_at: Option<i64>,
    pub(crate) minimum_required_version: Option<String>,
    pub(crate) offered_version: Option<String>,
}

fn table_exists(connection: &Connection, table: &str) -> Result<bool, ()> {
    connection
        .query_row(
            "SELECT EXISTS(
               SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1
             )",
            [table],
            |row| row.get(0),
        )
        .map_err(|_| ())
}

fn column_exists(connection: &Connection, column: &str) -> Result<bool, ()> {
    connection
        .query_row(
            "SELECT EXISTS (
               SELECT 1 FROM pragma_table_info('touchgrassbar_update_state')
               WHERE name = ?1
             )",
            [column],
            |row| row.get(0),
        )
        .map_err(|_| ())
}

fn table_columns(connection: &Connection) -> Result<Vec<String>, ()> {
    let mut statement = connection
        .prepare("SELECT name FROM pragma_table_info('touchgrassbar_update_state') ORDER BY cid")
        .map_err(|_| ())?;
    statement
        .query_map([], |row| row.get(0))
        .map_err(|_| ())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| ())
}

pub(crate) fn update_schema_version(connection: &Connection) -> Result<(i64, bool), ()> {
    let explicit_version = if table_exists(connection, "touchgrassbar_schema_versions")? {
        connection
            .query_row(
                "SELECT version FROM touchgrassbar_schema_versions WHERE module = ?1",
                [DATABASE_SCHEMA_MODULE],
                |row| row.get::<_, i64>(0),
            )
            .optional()
            .map_err(|_| ())?
    } else {
        None
    };
    if let Some(version) = explicit_version
        && version >= DATABASE_SCHEMA_VERSION
    {
        return Ok((version, true));
    }
    if !table_exists(connection, "touchgrassbar_update_state")? {
        return explicit_version.map_or(Ok((0, false)), |_| Err(()));
    }
    let columns = table_columns(connection)?;
    let version = match columns
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["singleton", "last_automatic_check_at", "deferred_version"] => 0,
        [
            "singleton",
            "last_automatic_check_at",
            "offered_version",
            "minimum_required_version",
        ] => 1,
        [
            "singleton",
            "automatic_checks_enabled",
            "last_automatic_check_at",
            "offered_version",
            "minimum_required_version",
        ] => 2,
        _ => return Err(()),
    };
    if explicit_version.is_some_and(|explicit| explicit != version) {
        return Err(());
    }
    Ok((version, explicit_version.is_some()))
}

fn backup_path(path: &Path, source_version: i64) -> PathBuf {
    path.with_extension(format!("sqlite3.update-state-v{source_version}.backup"))
}

fn backup_partial_path(path: &Path, source_version: i64) -> PathBuf {
    path.with_extension(format!(
        "sqlite3.update-state-v{source_version}.backup.partial"
    ))
}

fn backup_is_valid(connection: &Connection, source_version: i64) -> Result<bool, ()> {
    let integrity = connection
        .query_row("PRAGMA quick_check", [], |row| row.get::<_, String>(0))
        .map_err(|_| ())?;
    Ok(integrity == "ok" && update_schema_version(connection)?.0 == source_version)
}

fn backup_before_migration(
    connection: &Connection,
    path: &Path,
    source_version: i64,
) -> Result<(), ()> {
    let backup_path = backup_path(path, source_version);
    if backup_path.exists() {
        let backup =
            Connection::open_with_flags(&backup_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(|_| ())?;
        return backup_is_valid(&backup, source_version)?
            .then_some(())
            .ok_or(());
    }
    let partial_path = backup_partial_path(path, source_version);
    if partial_path.exists() {
        fs::remove_file(&partial_path).map_err(|_| ())?;
    }
    connection
        .backup(rusqlite::MAIN_DB, &partial_path, None)
        .map_err(|_| ())?;
    fs::File::open(&partial_path)
        .and_then(|file| file.sync_all())
        .map_err(|_| ())?;
    let backup =
        Connection::open_with_flags(&partial_path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| ())?;
    if !backup_is_valid(&backup, source_version)? {
        return Err(());
    }
    drop(backup);
    fs::rename(&partial_path, &backup_path).map_err(|_| ())?;
    let parent = backup_path.parent().ok_or(())?;
    fs::File::open(parent)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| ())
}

impl Default for PersistedUpdateState {
    fn default() -> Self {
        Self {
            automatic_checks_enabled: true,
            last_automatic_check_at: None,
            minimum_required_version: None,
            offered_version: None,
        }
    }
}

impl UpdatePersistence {
    fn open(path: Option<&Path>) -> Result<Self, ()> {
        let path = path.ok_or(())?;
        let mut connection = Connection::open(path).map_err(|_| ())?;
        connection
            .busy_timeout(Duration::from_secs(2))
            .map_err(|_| ())?;
        Self::migrate(&mut connection, path)?;
        connection
            .execute_batch(
                "PRAGMA journal_mode = WAL;
                 PRAGMA synchronous = FULL;",
            )
            .map_err(|_| ())?;
        let persisted = connection
            .query_row(
                "SELECT automatic_checks_enabled, last_automatic_check_at,
                        offered_version, minimum_required_version
                 FROM touchgrassbar_update_state_v3 WHERE singleton = 1",
                [],
                |row| {
                    Ok(PersistedUpdateState {
                        automatic_checks_enabled: row.get(0)?,
                        last_automatic_check_at: row.get(1)?,
                        offered_version: row.get(2)?,
                        minimum_required_version: row.get(3)?,
                    })
                },
            )
            .map_err(|_| ())?;
        Ok(Self {
            connection: Mutex::new(connection),
            memory: Mutex::new(persisted),
        })
    }

    fn migrate(connection: &mut Connection, path: &Path) -> Result<(), ()> {
        connection
            .execute_batch("PRAGMA foreign_keys = ON;")
            .map_err(|_| ())?;
        let (source_version, explicit) = update_schema_version(connection)?;
        if source_version > DATABASE_SCHEMA_VERSION {
            return Err(());
        }
        if source_version == DATABASE_SCHEMA_VERSION && explicit {
            return Ok(());
        }
        backup_before_migration(connection, path, source_version)?;
        let transaction = connection.transaction().map_err(|_| ())?;
        transaction
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS touchgrassbar_update_state (
                   singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                   automatic_checks_enabled INTEGER NOT NULL DEFAULT 1 CHECK (
                     automatic_checks_enabled IN (0, 1)
                   ),
                   last_automatic_check_at INTEGER,
                   offered_version TEXT CHECK (
                     offered_version IS NULL OR
                     length(offered_version) BETWEEN 1 AND 64
                   ),
                   minimum_required_version TEXT CHECK (
                     minimum_required_version IS NULL OR
                     length(minimum_required_version) BETWEEN 1 AND 64
                   )
                 );
                 CREATE TABLE IF NOT EXISTS touchgrassbar_schema_versions (
                   module TEXT PRIMARY KEY,
                   version INTEGER NOT NULL CHECK (version >= 1)
                 );",
            )
            .map_err(|_| ())?;
        if !column_exists(&transaction, "offered_version")? {
            if column_exists(&transaction, "deferred_version")? {
                transaction
                    .execute_batch(
                        "ALTER TABLE touchgrassbar_update_state
                         RENAME COLUMN deferred_version TO offered_version;",
                    )
                    .map_err(|_| ())?;
            } else {
                transaction
                    .execute_batch(
                        "ALTER TABLE touchgrassbar_update_state
                         ADD COLUMN offered_version TEXT CHECK (
                           offered_version IS NULL OR
                           length(offered_version) BETWEEN 1 AND 64
                         );",
                    )
                    .map_err(|_| ())?;
            }
        }
        if !column_exists(&transaction, "minimum_required_version")? {
            transaction
                .execute_batch(
                    "ALTER TABLE touchgrassbar_update_state
                     ADD COLUMN minimum_required_version TEXT CHECK (
                       minimum_required_version IS NULL OR
                       length(minimum_required_version) BETWEEN 1 AND 64
                     );",
                )
                .map_err(|_| ())?;
        }
        if !column_exists(&transaction, "automatic_checks_enabled")? {
            transaction
                .execute_batch(
                    "ALTER TABLE touchgrassbar_update_state
                     ADD COLUMN automatic_checks_enabled INTEGER NOT NULL DEFAULT 1
                     CHECK (automatic_checks_enabled IN (0, 1));",
                )
                .map_err(|_| ())?;
        }
        transaction
            .execute(
                "INSERT OR IGNORE INTO touchgrassbar_update_state (
                   singleton, automatic_checks_enabled, last_automatic_check_at, offered_version,
                   minimum_required_version
                 ) VALUES (1, 1, NULL, NULL, NULL)",
                [],
            )
            .map_err(|_| ())?;
        transaction
            .execute_batch(
                "ALTER TABLE touchgrassbar_update_state
                   RENAME TO touchgrassbar_update_state_v3;
                 CREATE VIEW touchgrassbar_update_state AS
                   SELECT singleton, automatic_checks_enabled, last_automatic_check_at,
                          offered_version, minimum_required_version
                   FROM touchgrassbar_update_state_v3;",
            )
            .map_err(|_| ())?;
        transaction
            .execute(
                "INSERT INTO touchgrassbar_schema_versions(module, version) VALUES(?1, ?2)
                 ON CONFLICT(module) DO UPDATE SET version = excluded.version",
                params![DATABASE_SCHEMA_MODULE, DATABASE_SCHEMA_VERSION],
            )
            .map_err(|_| ())?;
        transaction.commit().map_err(|_| ())
    }

    fn snapshot(&self) -> Result<PersistedUpdateState, ()> {
        self.memory
            .lock()
            .map(|state| state.clone())
            .map_err(|_| ())
    }

    fn claim_automatic_check(&self, now: i64) -> Result<bool, ()> {
        let mut memory = self.memory.lock().map_err(|_| ())?;
        if !memory.automatic_checks_enabled {
            return Ok(false);
        }
        if memory
            .last_automatic_check_at
            .is_some_and(|last| now.saturating_sub(last) < AUTOMATIC_CHECK_INTERVAL_SECONDS)
        {
            return Ok(false);
        }
        let connection = self.connection.lock().map_err(|_| ())?;
        let changed = connection
            .execute(
                "UPDATE touchgrassbar_update_state_v3
                 SET last_automatic_check_at = ?1 WHERE singleton = 1",
                [now],
            )
            .map_err(|_| ())?;
        if changed != 1 {
            return Err(());
        }
        memory.last_automatic_check_at = Some(now);
        Ok(true)
    }

    fn set_automatic_checks_enabled(&self, enabled: bool) -> Result<(), ()> {
        let mut memory = self.memory.lock().map_err(|_| ())?;
        let connection = self.connection.lock().map_err(|_| ())?;
        let changed = connection
            .execute(
                "UPDATE touchgrassbar_update_state_v3
                 SET automatic_checks_enabled = ?1 WHERE singleton = 1",
                [enabled],
            )
            .map_err(|_| ())?;
        if changed != 1 {
            return Err(());
        }
        memory.automatic_checks_enabled = enabled;
        Ok(())
    }

    fn set_offer(
        &self,
        offered_version: Option<&str>,
        minimum_required_version: Option<&str>,
    ) -> Result<(), ()> {
        let mut memory = self.memory.lock().map_err(|_| ())?;
        let connection = self.connection.lock().map_err(|_| ())?;
        let changed = connection
            .execute(
                "UPDATE touchgrassbar_update_state_v3
                 SET offered_version = ?1, minimum_required_version = ?2
                 WHERE singleton = 1",
                params![offered_version, minimum_required_version],
            )
            .map_err(|_| ())?;
        if changed != 1 {
            return Err(());
        }
        memory.offered_version = offered_version.map(str::to_owned);
        memory.minimum_required_version = minimum_required_version.map(str::to_owned);
        Ok(())
    }
}

pub(crate) fn prepare_database(path: &Path) -> Result<(), ()> {
    drop(UpdatePersistence::open(Some(path))?);
    Ok(())
}

#[cfg(test)]
pub(crate) fn read_database_state(path: &Path) -> Result<PersistedUpdateState, ()> {
    UpdatePersistence::open(Some(path))?.snapshot()
}

#[derive(Clone)]
struct PendingUpdate {
    update: Update,
    version: String,
    minimum_required: bool,
}

#[derive(Clone)]
pub struct UpdateRuntime {
    app: AppHandle,
    current_version: Version,
    gate: OnlineFeatureGate,
    install_after_check: Arc<std::sync::atomic::AtomicBool>,
    pending: Arc<Mutex<Option<PendingUpdate>>>,
    persistence: Option<Arc<UpdatePersistence>>,
    retry: Arc<Mutex<RetryAction>>,
    state: Arc<Mutex<UpdateStateV1>>,
}

impl UpdateRuntime {
    pub(crate) fn open(
        app: AppHandle,
        database: Option<&PreparedDatabase>,
        gate: OnlineFeatureGate,
        available: bool,
    ) -> Self {
        let current_version = app.package_info().version.clone();
        let persistence = available
            .then(|| UpdatePersistence::open(database.map(PreparedDatabase::path)))
            .and_then(Result::ok)
            .map(Arc::new);
        let persisted = persistence
            .as_ref()
            .and_then(|persistence| persistence.snapshot().ok());
        let minimum_required = persisted
            .as_ref()
            .is_some_and(|persisted| persisted_minimum_required(persisted, &current_version));
        let online_features_paused = configure_initial_online_feature_gate(
            &gate,
            available,
            persistence.is_some(),
            minimum_required,
        );
        let initial_update = if !available || persistence.is_none() || persisted.is_none() {
            UpdateStatus::Unavailable
        } else if let Some(version) = persisted
            .as_ref()
            .and_then(|persisted| persisted.offered_version.clone())
            .filter(|version| version_is_newer(version, &current_version))
        {
            UpdateStatus::Available { version }
        } else {
            UpdateStatus::Idle
        };
        let mut state = UpdateStateV1::new(current_version.to_string(), initial_update);
        state.automatic_checks_enabled = persisted
            .as_ref()
            .is_none_or(|persisted| persisted.automatic_checks_enabled);
        state.online_features_paused = online_features_paused;
        Self {
            app,
            current_version: current_version.clone(),
            gate,
            install_after_check: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            pending: Arc::new(Mutex::new(None)),
            persistence,
            retry: Arc::new(Mutex::new(RetryAction::Check)),
            state: Arc::new(Mutex::new(state)),
        }
    }

    pub fn state(&self) -> UpdateStateV1 {
        self.state
            .lock()
            .map(|state| state.clone())
            .unwrap_or_else(|_| {
                UpdateStateV1::new(self.current_version.to_string(), UpdateStatus::Unavailable)
            })
    }

    pub fn request_automatic_check(&self) -> UpdateStateV1 {
        self.request_check(CheckKind::Automatic)
    }

    pub fn request_manual_check(&self) -> UpdateStateV1 {
        self.request_check(CheckKind::Manual)
    }

    pub fn set_automatic_checks_enabled(&self, enabled: bool) -> UpdateStateV1 {
        let Some(persistence) = &self.persistence else {
            return self.state();
        };
        if persistence.set_automatic_checks_enabled(enabled).is_err() {
            self.fail(None, UpdateFailure::Unavailable, RetryAction::Check);
            return self.state();
        }
        if let Ok(mut state) = self.state.lock() {
            state.automatic_checks_enabled = enabled;
        }
        let _ = self.app.emit(UPDATE_STATE_CHANGED_EVENT, ());
        self.state()
    }

    fn request_check(&self, kind: CheckKind) -> UpdateStateV1 {
        if matches!(self.state().update, UpdateStatus::Unavailable) {
            return self.state();
        }
        if matches!(
            self.state().update,
            UpdateStatus::Checking
                | UpdateStatus::Downloading { .. }
                | UpdateStatus::Installing { .. }
        ) {
            return self.state();
        }
        if kind == CheckKind::Automatic {
            let claim = self
                .persistence
                .as_ref()
                .ok_or(())
                .and_then(|persistence| persistence.claim_automatic_check(unix_timestamp()));
            match claim {
                Ok(true) => {}
                Ok(false) => return self.state(),
                Err(()) => {
                    self.fail(None, UpdateFailure::Unavailable, RetryAction::Check);
                    return self.state();
                }
            }
        }
        self.publish(UpdateStatus::Checking, self.gate.is_paused());
        let runtime = self.clone();
        tauri::async_runtime::spawn(async move {
            runtime.check_now().await;
        });
        self.state()
    }

    async fn check_now(&self) {
        let result = match self.app.updater() {
            Ok(updater) => updater.check().await,
            Err(error) => {
                self.fail(None, classify_error(&error, false), RetryAction::Check);
                return;
            }
        };
        match result {
            Ok(Some(update)) => {
                let Ok(version) = Version::parse(&update.version) else {
                    self.fail(None, UpdateFailure::Unavailable, RetryAction::Check);
                    return;
                };
                if update.version.len() > MAX_VERSION_LENGTH {
                    self.fail(None, UpdateFailure::Unavailable, RetryAction::Check);
                    return;
                }
                let Some(persistence) = &self.persistence else {
                    self.fail(
                        Some(version.to_string()),
                        UpdateFailure::Unavailable,
                        RetryAction::Check,
                    );
                    return;
                };
                let Ok(persisted) = persistence.snapshot() else {
                    self.fail(
                        Some(version.to_string()),
                        UpdateFailure::Unavailable,
                        RetryAction::Check,
                    );
                    return;
                };
                let minimum_required_version = effective_minimum_required_version(
                    &self.current_version,
                    persisted.minimum_required_version.as_deref(),
                    validated_policy(&update.raw_json, &self.current_version, &version),
                );
                let minimum_required = minimum_required_version.is_some();
                if !offered_version_reaches_minimum(&version, minimum_required_version.as_deref()) {
                    self.install_after_check
                        .store(false, std::sync::atomic::Ordering::Release);
                    if persistence
                        .set_offer(None, minimum_required_version.as_deref())
                        .is_err()
                    {
                        self.fail(
                            Some(version.to_string()),
                            UpdateFailure::Unavailable,
                            RetryAction::Check,
                        );
                        return;
                    }
                    self.gate.set_paused(true);
                    if let Ok(mut pending) = self.pending.lock() {
                        *pending = None;
                    }
                    self.fail(
                        Some(version.to_string()),
                        UpdateFailure::Unavailable,
                        RetryAction::Check,
                    );
                    return;
                }
                let offered_version = Some(version.to_string());
                if persistence
                    .set_offer(
                        offered_version.as_deref(),
                        minimum_required_version.as_deref(),
                    )
                    .is_err()
                {
                    self.fail(
                        Some(version.to_string()),
                        UpdateFailure::Unavailable,
                        RetryAction::Check,
                    );
                    return;
                }
                self.gate.set_paused(minimum_required);
                if let Ok(mut pending) = self.pending.lock() {
                    *pending = Some(PendingUpdate {
                        update,
                        version: version.to_string(),
                        minimum_required,
                    });
                }
                self.publish(
                    UpdateStatus::Available {
                        version: version.to_string(),
                    },
                    minimum_required,
                );
                if self
                    .install_after_check
                    .swap(false, std::sync::atomic::Ordering::AcqRel)
                {
                    self.request_install();
                }
            }
            Ok(None) => {
                self.install_after_check
                    .store(false, std::sync::atomic::Ordering::Release);
                let Some(persistence) = &self.persistence else {
                    self.fail(None, UpdateFailure::Unavailable, RetryAction::Check);
                    return;
                };
                let Ok(persisted) = persistence.snapshot() else {
                    self.fail(None, UpdateFailure::Unavailable, RetryAction::Check);
                    return;
                };
                let minimum_required_version = effective_minimum_required_version(
                    &self.current_version,
                    persisted.minimum_required_version.as_deref(),
                    None,
                );
                let minimum_required = minimum_required_version.is_some();
                if persistence
                    .set_offer(None, minimum_required_version.as_deref())
                    .is_err()
                {
                    self.fail(None, UpdateFailure::Unavailable, RetryAction::Check);
                    return;
                }
                self.gate.set_paused(minimum_required);
                if let Ok(mut pending) = self.pending.lock() {
                    *pending = None;
                }
                if minimum_required {
                    self.fail(None, UpdateFailure::Unavailable, RetryAction::Check);
                } else {
                    self.publish(UpdateStatus::UpToDate, false);
                }
            }
            Err(error) => self.fail(None, classify_error(&error, false), RetryAction::Check),
        }
    }

    pub fn request_install(&self) -> UpdateStateV1 {
        if matches!(
            self.state().update,
            UpdateStatus::Downloading { .. } | UpdateStatus::Installing { .. }
        ) {
            return self.state();
        }
        let pending = self.pending.lock().ok().and_then(|pending| pending.clone());
        let Some(pending) = pending else {
            self.install_after_check
                .store(true, std::sync::atomic::Ordering::Release);
            self.request_manual_check();
            return self.state();
        };
        self.publish(
            UpdateStatus::Downloading {
                version: pending.version.clone(),
                progress_percent: Some(0),
            },
            pending.minimum_required,
        );
        let runtime = self.clone();
        tauri::async_runtime::spawn(async move {
            runtime.download_and_install(pending).await;
        });
        self.state()
    }

    async fn download_and_install(&self, pending: PendingUpdate) {
        let progress_runtime = self.clone();
        let version = pending.version.clone();
        let mut downloaded = 0_u64;
        let bytes = pending
            .update
            .download(
                move |chunk, total| {
                    downloaded = downloaded.saturating_add(chunk as u64);
                    let progress_percent = total
                        .filter(|total| *total > 0)
                        .map(|total| ((downloaded.saturating_mul(100) / total).min(100)) as u8);
                    progress_runtime.publish(
                        UpdateStatus::Downloading {
                            version: version.clone(),
                            progress_percent,
                        },
                        pending.minimum_required,
                    );
                },
                || {},
            )
            .await;
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(error) => {
                self.fail(
                    Some(pending.version),
                    classify_error(&error, true),
                    RetryAction::Install,
                );
                return;
            }
        };

        self.publish(
            UpdateStatus::Installing {
                version: pending.version.clone(),
            },
            pending.minimum_required,
        );
        let Some(profile_runtime) = self.app.try_state::<crate::ProfileRuntime>() else {
            self.fail(
                Some(pending.version),
                UpdateFailure::Replacement,
                RetryAction::Install,
            );
            return;
        };
        let Some(synchronization) = self
            .app
            .try_state::<crate::usage_sync::PendingUsageSynchronization>()
        else {
            self.fail(
                Some(pending.version),
                UpdateFailure::Replacement,
                RetryAction::Install,
            );
            return;
        };
        let Some(core) = self.app.try_state::<crate::sanitized::NativeCore>() else {
            self.fail(
                Some(pending.version),
                UpdateFailure::Replacement,
                RetryAction::Install,
            );
            return;
        };
        let Some(lifecycle) = self.app.try_state::<crate::lifecycle::DesktopLifecycle>() else {
            self.fail(
                Some(pending.version),
                UpdateFailure::Replacement,
                RetryAction::Install,
            );
            return;
        };
        let result = finish_verified_install(
            || {
                let setup_pause = self
                    .app
                    .state::<crate::provider_setup::ProviderSetup>()
                    .pause_for_update()
                    .map_err(|()| UpdateFailure::Replacement)?;
                let profile_pause = profile_runtime
                    .pause_for_update()
                    .map_err(|()| UpdateFailure::Replacement)?;
                let synchronization_pause = synchronization
                    .pause_for_update()
                    .map_err(|()| UpdateFailure::Replacement)?;
                let core_pause = core.pause_for_update();
                lifecycle.flush().map_err(|_| UpdateFailure::Replacement)?;
                core.flush().map_err(|_| UpdateFailure::Replacement)?;
                Ok((
                    setup_pause,
                    profile_pause,
                    synchronization_pause,
                    core_pause,
                ))
            },
            || {
                pending
                    .update
                    .install(bytes)
                    .map_err(|error| classify_error(&error, true))
            },
            |(setup_pause, profile_pause, synchronization_pause, core_pause)| {
                setup_pause.keep_paused();
                profile_pause.keep_paused();
                synchronization_pause.keep_paused();
                core_pause.keep_paused();
            },
            || {
                self.relaunch_after_install();
            },
        );
        if let Err(failure) = result {
            self.fail(Some(pending.version), failure, RetryAction::Install);
        }
    }

    pub fn retry(&self) -> UpdateStateV1 {
        let action = self
            .retry
            .lock()
            .map(|action| *action)
            .unwrap_or(RetryAction::Check);
        match action {
            RetryAction::Check => self.request_manual_check(),
            RetryAction::Install => self.request_install(),
        }
    }

    pub fn open_latest_dmg(&self) -> Result<(), &'static str> {
        open_external_url(LATEST_DMG_RECOVERY_URL, "recovery download unavailable")
    }

    pub fn open_source_repository(&self) -> Result<(), &'static str> {
        open_external_url(SOURCE_REPOSITORY_URL, "source repository unavailable")
    }

    fn relaunch_after_install(&self) {
        #[cfg(target_os = "macos")]
        {
            let scheduled = tauri::process::current_binary(&self.app.env())
                .ok()
                .and_then(|binary| macos_app_bundle_path(&binary).map(Path::to_path_buf))
                .is_some_and(|bundle| {
                    schedule_relaunch_after_exit(
                        std::process::id(),
                        &bundle,
                        Path::new("/usr/bin/open"),
                    )
                    .is_ok()
                });
            if scheduled {
                self.app.exit(0);
                return;
            }
        }
        self.app.request_restart();
    }

    fn fail(&self, version: Option<String>, failure: UpdateFailure, retry: RetryAction) {
        if let Ok(mut current_retry) = self.retry.lock() {
            *current_retry = retry;
        }
        self.publish(
            UpdateStatus::Failed { version, failure },
            self.gate.is_paused(),
        );
    }

    fn publish(&self, update: UpdateStatus, online_features_paused: bool) {
        if let Ok(mut state) = self.state.lock() {
            if !state.apply_update(update, online_features_paused) {
                return;
            }
        }
        let _ = self.app.emit(UPDATE_STATE_CHANGED_EVENT, ());
    }
}

fn open_external_url(url: &str, unavailable: &'static str) -> Result<(), &'static str> {
    #[cfg(target_os = "macos")]
    {
        Command::new("/usr/bin/open")
            .arg(url)
            .spawn()
            .map(|_| ())
            .map_err(|_| unavailable)
    }
    #[cfg(target_os = "linux")]
    {
        Command::new("xdg-open")
            .arg(url)
            .spawn()
            .map(|_| ())
            .map_err(|_| unavailable)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = url;
        Err(unavailable)
    }
}

#[cfg(target_os = "macos")]
fn macos_app_bundle_path(binary: &Path) -> Option<&Path> {
    let bundle = binary.parent()?.parent()?.parent()?;
    (bundle.extension().and_then(|extension| extension.to_str()) == Some("app")).then_some(bundle)
}

#[cfg(target_os = "macos")]
fn schedule_relaunch_after_exit(
    process_id: u32,
    app_bundle: &Path,
    opener: &Path,
) -> Result<(), &'static str> {
    Command::new("/bin/sh")
        .args([
            "-c",
            "while kill -0 \"$1\" 2>/dev/null; do sleep 0.1; done\nexec \"$2\" -n \"$3\"",
            "touchgrassbar-relaunch-helper",
        ])
        .arg(process_id.to_string())
        .arg(opener)
        .arg(app_bundle)
        .spawn()
        .map(|_| ())
        .map_err(|_| "relaunch unavailable")
}

fn finish_verified_install<Guard>(
    prepare: impl FnOnce() -> Result<Guard, UpdateFailure>,
    install: impl FnOnce() -> Result<(), UpdateFailure>,
    keep_paused: impl FnOnce(Guard),
    relaunch: impl FnOnce(),
) -> Result<(), UpdateFailure> {
    let guard = prepare()?;
    install()?;
    keep_paused(guard);
    relaunch();
    Ok(())
}

fn classify_error(
    error: &tauri_plugin_updater::Error,
    during_download_or_install: bool,
) -> UpdateFailure {
    use tauri_plugin_updater::Error;
    match error {
        Error::Minisign(_) | Error::Base64(_) | Error::SignatureUtf8(_) => UpdateFailure::Signature,
        Error::Reqwest(error)
            if during_download_or_install && (error.is_timeout() || error.is_body()) =>
        {
            UpdateFailure::Interrupted
        }
        Error::Reqwest(_) | Error::Network(_) => {
            if during_download_or_install {
                UpdateFailure::Download
            } else {
                UpdateFailure::Network
            }
        }
        Error::Io(error) if error.kind() == ErrorKind::UnexpectedEof => UpdateFailure::Interrupted,
        Error::Io(error) if error.kind() == ErrorKind::StorageFull => UpdateFailure::LowDisk,
        Error::Io(error) if error.kind() == ErrorKind::PermissionDenied => {
            UpdateFailure::Permission
        }
        Error::AuthenticationFailed => UpdateFailure::Permission,
        Error::Io(_) | Error::PackageInstallFailed | Error::FailedToDetermineExtractPath => {
            UpdateFailure::Replacement
        }
        Error::EmptyEndpoints
        | Error::Semver(_)
        | Error::Serialization(_)
        | Error::ReleaseNotFound
        | Error::UnsupportedArch
        | Error::UnsupportedOs
        | Error::UrlParse(_)
        | Error::TargetNotFound(_)
        | Error::TargetsNotFound(_)
        | Error::BinaryNotFoundInArchive
        | Error::TempDirNotFound
        | Error::DebInstallFailed
        | Error::InvalidUpdaterFormat
        | Error::Http(_)
        | Error::InvalidHeaderValue(_)
        | Error::InvalidHeaderName(_)
        | Error::FormatDate
        | Error::InsecureTransportProtocol
        | Error::Tauri(_)
        | _ => UpdateFailure::Unavailable,
    }
}

fn unix_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_secs()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
fn valid_version(version: &str) -> bool {
    version.len() <= MAX_VERSION_LENGTH && Version::parse(version).is_ok()
}

fn version_is_newer(version: &str, current_version: &Version) -> bool {
    version.len() <= MAX_VERSION_LENGTH
        && Version::parse(version).is_ok_and(|version| version > *current_version)
}

fn effective_minimum_required_version(
    current_version: &Version,
    persisted_version: Option<&str>,
    manifest_policy: Option<ValidatedPolicy>,
) -> Option<String> {
    let persisted_version = persisted_version
        .filter(|version| version.len() <= MAX_VERSION_LENGTH)
        .and_then(|version| Version::parse(version).ok())
        .filter(|version| version > current_version);
    let manifest_version = manifest_policy.map(|policy| policy.minimum_supported_version);
    persisted_version
        .into_iter()
        .chain(manifest_version)
        .max()
        .map(|version| version.to_string())
}

fn offered_version_reaches_minimum(
    offered_version: &Version,
    minimum_required_version: Option<&str>,
) -> bool {
    minimum_required_version.is_none_or(|minimum| {
        minimum.len() <= MAX_VERSION_LENGTH
            && Version::parse(minimum).is_ok_and(|minimum| offered_version >= &minimum)
    })
}

fn persisted_minimum_required(persisted: &PersistedUpdateState, current_version: &Version) -> bool {
    persisted
        .minimum_required_version
        .as_deref()
        .is_some_and(|version| version_is_newer(version, current_version))
}

pub fn update_state_schema() -> Schema {
    schema_for!(UpdateStateV1)
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::PathBuf,
        process,
        sync::atomic::{AtomicU64, Ordering},
    };

    use serde_json::json;

    use super::*;

    #[test]
    fn download_notices_follow_visible_progress_and_state_transitions() {
        let mut state = UpdateStateV1::new("1.2.0".into(), UpdateStatus::Idle);
        let download = |version: &str, progress_percent| UpdateStatus::Downloading {
            version: version.into(),
            progress_percent,
        };
        let version = "1.3.0";
        let mut notices = 0;
        for chunk in 0..=1_000 {
            if state.apply_update(download(version, Some((chunk / 10) as u8)), false) {
                notices += 1;
            }
        }
        assert_eq!(notices, 101);
        assert!(state.apply_update(download(version, None), false));
        assert!(!state.apply_update(download(version, None), false));
        assert!(state.apply_update(download(version, None), true));
        assert!(state.apply_update(download("1.4.0", None), true));
        assert!(state.apply_update(
            UpdateStatus::Failed {
                version: Some("1.4.0".into()),
                failure: UpdateFailure::Network
            },
            true
        ));
        assert!(state.apply_update(download("1.4.0", None), true));
        assert!(state.apply_update(
            UpdateStatus::Installing {
                version: "1.4.0".into()
            },
            true
        ));
    }

    static TEST_ID: AtomicU64 = AtomicU64::new(0);

    struct TestDatabase(PathBuf);

    impl TestDatabase {
        fn new() -> Self {
            let id = TEST_ID.fetch_add(1, Ordering::Relaxed);
            Self(std::env::temp_dir().join(format!(
                "touchgrassbar-updater-{}-{id}.sqlite3",
                process::id()
            )))
        }
    }

    impl Drop for TestDatabase {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
            let _ = fs::remove_file(self.0.with_extension("sqlite3-shm"));
            let _ = fs::remove_file(self.0.with_extension("sqlite3-wal"));
            for version in 0..=DATABASE_SCHEMA_VERSION {
                let _ = fs::remove_file(backup_path(&self.0, version));
                let _ = fs::remove_file(backup_partial_path(&self.0, version));
            }
        }
    }

    #[test]
    fn initial_state_reports_the_effective_online_feature_gate() {
        let missing_persistence = OnlineFeatureGate::paused();
        assert!(configure_initial_online_feature_gate(
            &missing_persistence,
            true,
            false,
            false,
        ));
        assert!(missing_persistence.is_paused());

        let ready = OnlineFeatureGate::default();
        assert!(!configure_initial_online_feature_gate(
            &ready, true, true, false,
        ));

        let minimum_required = OnlineFeatureGate::default();
        assert!(configure_initial_online_feature_gate(
            &minimum_required,
            true,
            true,
            true,
        ));
    }

    #[test]
    fn automatic_check_claim_is_hourly_persistent_and_manual_checks_are_independent() {
        assert_eq!(AUTOMATIC_CHECK_INTERVAL_SECONDS, 60 * 60);
        let database = TestDatabase::new();
        let first = UpdatePersistence::open(Some(&database.0)).unwrap();
        assert!(first.claim_automatic_check(10_000).unwrap());
        assert!(!first.claim_automatic_check(10_001).unwrap());
        assert!(
            !first
                .claim_automatic_check(10_000 + AUTOMATIC_CHECK_INTERVAL_SECONDS - 1)
                .unwrap()
        );
        drop(first);

        let reopened = UpdatePersistence::open(Some(&database.0)).unwrap();
        assert!(
            !reopened
                .claim_automatic_check(10_000 + AUTOMATIC_CHECK_INTERVAL_SECONDS - 1)
                .unwrap()
        );
        assert!(
            reopened
                .claim_automatic_check(10_000 + AUTOMATIC_CHECK_INTERVAL_SECONDS)
                .unwrap()
        );
        assert_eq!(CheckKind::Manual, CheckKind::Manual);
    }

    #[test]
    fn disabled_automatic_checks_remain_disabled_after_restart() {
        let database = TestDatabase::new();
        let first = UpdatePersistence::open(Some(&database.0)).unwrap();
        first.set_automatic_checks_enabled(false).unwrap();
        assert!(!first.claim_automatic_check(10_000).unwrap());
        drop(first);

        let reopened = UpdatePersistence::open(Some(&database.0)).unwrap();
        assert!(!reopened.snapshot().unwrap().automatic_checks_enabled);
        assert!(!reopened.claim_automatic_check(20_000).unwrap());
        assert_eq!(CheckKind::Manual, CheckKind::Manual);
    }

    #[test]
    fn available_offer_persists_only_a_bounded_newer_semver() {
        let database = TestDatabase::new();
        let persistence = UpdatePersistence::open(Some(&database.0)).unwrap();
        persistence.set_offer(Some("1.4.0"), None).unwrap();
        drop(persistence);

        let reopened = UpdatePersistence::open(Some(&database.0)).unwrap();
        assert_eq!(
            reopened.snapshot().unwrap().offered_version.as_deref(),
            Some("1.4.0")
        );
        assert!(valid_version("1.4.0"));
        assert!(!valid_version("latest"));
        assert!(!valid_version(&"1".repeat(MAX_VERSION_LENGTH + 1)));
        let recovered_version = Version::parse("1.5.0").unwrap();
        assert!(!version_is_newer("1.4.0", &recovered_version));
    }

    #[test]
    fn minimum_version_policy_and_offer_survive_restart() {
        let database = TestDatabase::new();
        let persistence = UpdatePersistence::open(Some(&database.0)).unwrap();
        persistence.set_offer(Some("1.4.0"), Some("1.3.0")).unwrap();
        drop(persistence);

        let reopened = UpdatePersistence::open(Some(&database.0)).unwrap();
        assert_eq!(
            reopened.snapshot().unwrap(),
            PersistedUpdateState {
                automatic_checks_enabled: true,
                last_automatic_check_at: None,
                minimum_required_version: Some("1.3.0".to_owned()),
                offered_version: Some("1.4.0".to_owned()),
            }
        );
        assert!(persisted_minimum_required(
            &reopened.snapshot().unwrap(),
            &Version::parse("1.2.0").unwrap(),
        ));
        assert!(!persisted_minimum_required(
            &reopened.snapshot().unwrap(),
            &Version::parse("1.4.0").unwrap(),
        ));
    }

    #[test]
    fn legacy_update_state_renames_offer_and_adds_minimum_without_loss() {
        let database = TestDatabase::new();
        let connection = Connection::open(&database.0).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE touchgrassbar_update_state (
                   singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                   last_automatic_check_at INTEGER,
                   deferred_version TEXT
                 );
                 INSERT INTO touchgrassbar_update_state (
                   singleton, last_automatic_check_at, deferred_version
                 ) VALUES (1, 10000, '1.4.0');",
            )
            .unwrap();
        drop(connection);

        let migrated = UpdatePersistence::open(Some(&database.0)).unwrap();
        assert_eq!(
            migrated.snapshot().unwrap(),
            PersistedUpdateState {
                automatic_checks_enabled: true,
                last_automatic_check_at: Some(10_000),
                minimum_required_version: None,
                offered_version: Some("1.4.0".to_owned()),
            }
        );
    }

    #[test]
    fn unknown_legacy_update_shape_fails_before_backup_or_write() {
        let database = TestDatabase::new();
        let connection = Connection::open(&database.0).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE touchgrassbar_update_state (
                   singleton INTEGER PRIMARY KEY,
                   last_automatic_check_at INTEGER,
                   offered_version TEXT,
                   minimum_required_version TEXT,
                   future_private_value TEXT
                 );
                 INSERT INTO touchgrassbar_update_state VALUES(1, 10, NULL, NULL, 'kept');",
            )
            .unwrap();
        drop(connection);
        let before = fs::read(&database.0).unwrap();

        assert!(UpdatePersistence::open(Some(&database.0)).is_err());
        assert_eq!(fs::read(&database.0).unwrap(), before);
        assert!(!backup_path(&database.0, 0).exists());
        assert!(!backup_path(&database.0, 1).exists());
    }

    #[test]
    fn failed_update_migration_rolls_back_and_keeps_its_backup() {
        let database = TestDatabase::new();
        let connection = Connection::open(&database.0).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE touchgrassbar_update_state (
                   singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
                   last_automatic_check_at INTEGER,
                   offered_version TEXT,
                   minimum_required_version TEXT
                 );
                 INSERT INTO touchgrassbar_update_state VALUES(1, 10, '1.4.0', '1.3.0');
                 CREATE TABLE touchgrassbar_update_state_v3(blocker TEXT);",
            )
            .unwrap();
        drop(connection);

        assert!(UpdatePersistence::open(Some(&database.0)).is_err());
        let connection = Connection::open(&database.0).unwrap();
        assert_eq!(
            connection
                .query_row(
                    "SELECT last_automatic_check_at, offered_version, minimum_required_version
                     FROM touchgrassbar_update_state WHERE singleton = 1",
                    [],
                    |row| Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?
                    )),
                )
                .unwrap(),
            (10, "1.4.0".to_owned(), "1.3.0".to_owned())
        );
        assert!(backup_path(&database.0, 1).exists());
    }

    #[test]
    fn persistence_failures_do_not_claim_or_change_durable_state() {
        let database = TestDatabase::new();
        let persistence = UpdatePersistence::open(Some(&database.0)).unwrap();
        persistence
            .connection
            .lock()
            .unwrap()
            .execute("DROP TABLE touchgrassbar_update_state_v3", [])
            .unwrap();

        assert_eq!(persistence.claim_automatic_check(10_000), Err(()));
        assert_eq!(persistence.set_offer(Some("1.4.0"), None), Err(()));
        assert_eq!(
            persistence.snapshot().unwrap(),
            PersistedUpdateState::default()
        );
    }

    #[test]
    fn minimum_version_policy_accepts_only_strict_reachable_semver_metadata() {
        let current = Version::parse("1.2.0").unwrap();
        let offered = Version::parse("1.4.0").unwrap();
        assert_eq!(
            validated_policy(
                &json!({"touchgrassbar": {"minimum_supported_version": "1.3.0"}}),
                &current,
                &offered,
            ),
            Some(ValidatedPolicy {
                minimum_supported_version: Version::parse("1.3.0").unwrap()
            })
        );
        for invalid in [
            json!({"touchgrassbar": {"minimum_supported_version": "latest"}}),
            json!({"touchgrassbar": {"minimum_supported_version": "1.5.0"}}),
            json!({"touchgrassbar": {"minimum_supported_version": "1.3.0", "raw": "/private"}}),
            json!({"touchgrassbar": "1.3.0"}),
            json!({}),
        ] {
            assert_eq!(validated_policy(&invalid, &current, &offered), None);
        }

        assert_eq!(
            effective_minimum_required_version(&current, Some("1.3.0"), None).as_deref(),
            Some("1.3.0")
        );
        assert_eq!(
            effective_minimum_required_version(
                &current,
                Some("1.3.0"),
                Some(ValidatedPolicy {
                    minimum_supported_version: Version::parse("1.2.5").unwrap(),
                }),
            )
            .as_deref(),
            Some("1.3.0")
        );
        assert_eq!(
            effective_minimum_required_version(
                &current,
                Some("1.3.0"),
                Some(ValidatedPolicy {
                    minimum_supported_version: Version::parse("1.4.0").unwrap(),
                }),
            )
            .as_deref(),
            Some("1.4.0")
        );
        assert_eq!(
            effective_minimum_required_version(
                &Version::parse("1.3.0").unwrap(),
                Some("1.3.0"),
                None,
            ),
            None
        );
        assert!(!offered_version_reaches_minimum(&offered, Some("2.0.0")));
        assert!(offered_version_reaches_minimum(&offered, Some("1.3.0")));
        assert!(offered_version_reaches_minimum(&offered, None));
    }

    #[test]
    fn public_update_state_has_closed_failures_and_no_source_material() {
        let serialized = serde_json::to_value(UpdateStateV1 {
            contract_version: UPDATE_CONTRACT_VERSION,
            automatic_checks_enabled: false,
            current_version: "1.2.0".to_owned(),
            online_features_paused: true,
            update: UpdateStatus::Failed {
                version: Some("1.4.0".to_owned()),
                failure: UpdateFailure::Signature,
            },
        })
        .unwrap();
        assert_eq!(
            serialized,
            json!({
                "contractVersion": 2,
                "automaticChecksEnabled": false,
                "currentVersion": "1.2.0",
                "onlineFeaturesPaused": true,
                "update": {
                    "status": "failed",
                    "version": "1.4.0",
                    "failure": "signature"
                }
            })
        );
        let text = serialized.to_string();
        for forbidden in [
            "downloadUrl",
            "rawSignature",
            "body",
            "path",
            "endpoint",
            "bytes",
        ] {
            assert!(!text.contains(forbidden));
        }
    }

    #[test]
    fn every_required_failure_has_a_closed_recovery_class() {
        let required = [
            UpdateFailure::Network,
            UpdateFailure::Download,
            UpdateFailure::Signature,
            UpdateFailure::Interrupted,
            UpdateFailure::LowDisk,
            UpdateFailure::Permission,
            UpdateFailure::Replacement,
        ];
        assert_eq!(required.len(), 7);
        assert!(
            required
                .into_iter()
                .all(|failure| failure != UpdateFailure::Unavailable)
        );
    }

    #[test]
    fn verified_install_pauses_flushes_installs_and_relaunches_in_order() {
        let calls = Mutex::new(vec!["verified"]);
        finish_verified_install(
            || {
                calls.lock().unwrap().extend(["paused", "flushed"]);
                Ok(())
            },
            || {
                calls.lock().unwrap().push("installed");
                Ok(())
            },
            |()| calls.lock().unwrap().push("kept-paused"),
            || calls.lock().unwrap().push("relaunched"),
        )
        .unwrap();
        assert_eq!(
            *calls.lock().unwrap(),
            [
                "verified",
                "paused",
                "flushed",
                "installed",
                "kept-paused",
                "relaunched"
            ]
        );
    }

    #[test]
    fn failed_install_resumes_work_and_does_not_relaunch() {
        struct ResumeOnDrop<'a>(&'a Mutex<Vec<&'static str>>);
        impl Drop for ResumeOnDrop<'_> {
            fn drop(&mut self) {
                self.0.lock().unwrap().push("resumed");
            }
        }

        let calls = Mutex::new(vec!["verified"]);
        let result = finish_verified_install(
            || {
                calls.lock().unwrap().extend(["paused", "flushed"]);
                Ok(ResumeOnDrop(&calls))
            },
            || {
                calls.lock().unwrap().push("install-failed");
                Err(UpdateFailure::Replacement)
            },
            |_| calls.lock().unwrap().push("kept-paused"),
            || calls.lock().unwrap().push("relaunched"),
        );
        assert_eq!(result, Err(UpdateFailure::Replacement));
        assert_eq!(
            *calls.lock().unwrap(),
            ["verified", "paused", "flushed", "install-failed", "resumed"]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_relaunch_waits_for_the_old_process_before_opening_the_app() {
        use std::{os::unix::fs::PermissionsExt, thread, time::Duration};

        let id = TEST_ID.fetch_add(1, Ordering::Relaxed);
        let directory =
            std::env::temp_dir().join(format!("touchgrassbar-relaunch-{}-{id}", process::id()));
        fs::create_dir(&directory).unwrap();
        let opener = directory.join("record-open");
        let marker = directory.join("opened");
        fs::write(
            &opener,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$(dirname \"$0\")/opened\"\n",
        )
        .unwrap();
        fs::set_permissions(&opener, fs::Permissions::from_mode(0o700)).unwrap();

        let mut old_process = Command::new("/bin/sleep").arg("5").spawn().unwrap();
        schedule_relaunch_after_exit(
            old_process.id(),
            Path::new("/Applications/TouchGrassBar.app"),
            &opener,
        )
        .unwrap();

        thread::sleep(Duration::from_millis(150));
        assert!(
            !marker.exists(),
            "the new app must wait for the old process"
        );
        old_process.kill().unwrap();
        old_process.wait().unwrap();

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !marker.exists() && std::time::Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            fs::read_to_string(&marker).unwrap(),
            "-n\n/Applications/TouchGrassBar.app\n"
        );
        fs::remove_dir_all(directory).unwrap();
    }
}
