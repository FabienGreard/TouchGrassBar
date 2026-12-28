#![cfg_attr(
    not(any(target_os = "macos", target_os = "linux", test)),
    allow(dead_code)
)]

use std::{
    collections::BTreeMap,
    fmt,
    io::Read,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use convex::{ConvexClient, FunctionResult, Value};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use time::OffsetDateTime;
use zeroize::Zeroizing;

use crate::lifecycle::{DesktopLifecycle, ProfileActivation, SettingsProfileAuthorization};
use crate::sanitized::SanitizedProfileOutcome;

const KEYCHAIN_SERVICE: &str = "app.touchgrass.bar.profile";
const ENSURE_PROFILE_MUTATION: &str = "tokenmaxxers:ensureProfile";
const UPDATE_DISPLAY_NAME_MUTATION: &str = "tokenmaxxers:updateDisplayName";
const PREPARE_PATH: &str = "/api/auth/touchgrass/prepare";
const SIGN_UP_PATH: &str = "/api/auth/sign-up/email";
const SIGN_IN_PATH: &str = "/api/auth/sign-in/username";
const CONNECT_MAC_PATH: &str = "/api/auth/touchgrass/mac";
const MAC_UNAVAILABLE: &str = "Mac connection unavailable";
const PREPARE_RECOVERY_PATH: &str = "/api/auth/touchgrass/recovery/prepare";
const COMMIT_RECOVERY_PATH: &str = "/api/auth/touchgrass/recovery/commit";
const MAC_SESSION_PATH: &str = "/api/auth/touchgrass/mac/session";
const MAC_LIST_PATH: &str = "/api/auth/touchgrass/mac/list";
const MAC_REPLACE_KEY_PATH: &str = "/api/auth/touchgrass/mac/replace-key";
const CONVEX_TOKEN_PATH: &str = "/api/auth/convex/token";
const SIGNUP_PROOF_HEADER: &str = "x-touchgrass-signup-proof";
const PROFILE_MUTATION_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_PROFILE_AUTH_RESPONSE_BYTES: usize = 16 * 1_024;
const MAX_PROFILE_TOKEN_RESPONSE_BYTES: usize = 16 * 1_024;
const MAX_PROFILE_JWT_BYTES: usize = 8 * 1_024;
const AUTHORITY_REJECTED_MESSAGE: &str = "Active Mac authority rejected";
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
const ID_ALPHABET: &[u8] = b"23456789ABCDEFGHJKLMNPQRSTUVWXYZ";
const SECRET_ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct KeychainConfiguration {
    service: &'static str,
}

fn keychain_configuration(development_service: Option<&'static str>) -> KeychainConfiguration {
    KeychainConfiguration {
        service: development_service
            .filter(|service| !service.is_empty())
            .unwrap_or(KEYCHAIN_SERVICE),
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn build_keychain_configuration() -> KeychainConfiguration {
    keychain_configuration(option_env!("TOUCHGRASS_DEV_KEYCHAIN_SERVICE"))
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) enum SecretKind {
    RecoveryKey,
    PendingMacRecoveryKey,
    BetterAuthSession,
    InstallationCredential,
    SignupPreparation,
    RecoveryAttemptId,
    RecoveryPreparation,
    ReplacementRecoveryKey,
    ReplacementInstallationCredential,
    DiagnosticReporter,
    ConvexJwt,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Accessibility {
    WhenUnlockedThisDeviceOnly,
    AfterFirstUnlockThisDeviceOnly,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct KeychainPolicy {
    pub account: &'static str,
    pub synchronized: bool,
    pub accessibility: Accessibility,
}

pub(crate) const fn keychain_policy(kind: SecretKind) -> KeychainPolicy {
    match kind {
        SecretKind::RecoveryKey => KeychainPolicy {
            account: "recovery-key",
            synchronized: false,
            accessibility: Accessibility::WhenUnlockedThisDeviceOnly,
        },
        SecretKind::PendingMacRecoveryKey => KeychainPolicy {
            account: "pending-mac-recovery-key",
            synchronized: false,
            accessibility: Accessibility::WhenUnlockedThisDeviceOnly,
        },
        SecretKind::BetterAuthSession => KeychainPolicy {
            account: "better-auth-session",
            synchronized: false,
            accessibility: Accessibility::AfterFirstUnlockThisDeviceOnly,
        },
        SecretKind::InstallationCredential => KeychainPolicy {
            account: "installation-credential",
            synchronized: false,
            accessibility: Accessibility::AfterFirstUnlockThisDeviceOnly,
        },
        SecretKind::SignupPreparation => KeychainPolicy {
            account: "signup-preparation",
            synchronized: false,
            accessibility: Accessibility::AfterFirstUnlockThisDeviceOnly,
        },
        SecretKind::RecoveryAttemptId => KeychainPolicy {
            account: "recovery-attempt-id",
            synchronized: false,
            accessibility: Accessibility::AfterFirstUnlockThisDeviceOnly,
        },
        SecretKind::RecoveryPreparation => KeychainPolicy {
            account: "recovery-preparation",
            synchronized: false,
            accessibility: Accessibility::AfterFirstUnlockThisDeviceOnly,
        },
        SecretKind::ReplacementRecoveryKey => KeychainPolicy {
            account: "replacement-recovery-key",
            synchronized: false,
            accessibility: Accessibility::WhenUnlockedThisDeviceOnly,
        },
        SecretKind::ReplacementInstallationCredential => KeychainPolicy {
            account: "replacement-installation-credential",
            synchronized: false,
            accessibility: Accessibility::AfterFirstUnlockThisDeviceOnly,
        },
        SecretKind::DiagnosticReporter => KeychainPolicy {
            account: "diagnostic-reporter-v1",
            synchronized: false,
            accessibility: Accessibility::AfterFirstUnlockThisDeviceOnly,
        },
        SecretKind::ConvexJwt => KeychainPolicy {
            account: "convex-jwt-memory-only",
            synchronized: false,
            accessibility: Accessibility::WhenUnlockedThisDeviceOnly,
        },
    }
}

pub(crate) struct Secret(Zeroizing<String>);

impl Secret {
    pub(crate) fn new(value: String) -> Self {
        Self(Zeroizing::new(value))
    }

    #[cfg(test)]
    pub(crate) fn test_only() -> Self {
        Self::new("test-only".to_owned())
    }

    pub(crate) fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl Clone for Secret {
    fn clone(&self) -> Self {
        Self::new(self.expose().to_owned())
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Secret([REDACTED])")
    }
}

fn recovery_key_suffix(key: &Secret) -> String {
    key.expose()
        .chars()
        .rev()
        .take(3)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ProfileErrorKind {
    AuthorityRejected,
    CommitRejected,
    WalletUnavailable,
    Other,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ProfileError {
    kind: ProfileErrorKind,
    message: &'static str,
}

impl ProfileError {
    pub(crate) const fn message(message: &'static str) -> Self {
        Self {
            kind: ProfileErrorKind::Other,
            message,
        }
    }

    pub(crate) fn pairing_failure(self) -> MacResult {
        if self.kind == ProfileErrorKind::WalletUnavailable {
            MacResult::WalletUnavailable
        } else {
            MacResult::Unavailable
        }
    }

    fn authority_rejected() -> Self {
        Self {
            kind: ProfileErrorKind::AuthorityRejected,
            message: AUTHORITY_REJECTED_MESSAGE,
        }
    }

    pub(crate) fn is_authority_rejected(self) -> bool {
        self.kind == ProfileErrorKind::AuthorityRejected
    }
}

impl fmt::Display for ProfileError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.message)
    }
}

pub(crate) trait SecretCustody: Send + Sync {
    fn delete(&self, kind: SecretKind) -> Result<(), ProfileError>;
    fn read(&self, kind: SecretKind) -> Result<Option<Secret>, ProfileError>;
    fn write(&self, kind: SecretKind, value: &Secret) -> Result<(), ProfileError>;
}

#[cfg(target_os = "macos")]
pub(crate) struct MacKeychain;

#[cfg(target_os = "macos")]
impl MacKeychain {
    fn options(
        kind: SecretKind,
    ) -> Result<security_framework::passwords::PasswordOptions, ProfileError> {
        use security_framework::passwords::PasswordOptions;

        if kind == SecretKind::ConvexJwt {
            return Err(ProfileError::message(
                "memory-only credential cannot be stored",
            ));
        }
        let configuration = build_keychain_configuration();
        let policy = keychain_policy(kind);
        let mut options =
            PasswordOptions::new_generic_password(configuration.service, policy.account);
        options.set_access_synchronized(Some(policy.synchronized));
        options.use_protected_keychain();
        Ok(options)
    }

    fn write_options(
        kind: SecretKind,
    ) -> Result<security_framework::passwords::PasswordOptions, ProfileError> {
        use security_framework::{
            access_control::{ProtectionMode, SecAccessControl},
            passwords::AccessControlOptions,
        };

        let policy = keychain_policy(kind);
        let protection = match policy.accessibility {
            Accessibility::WhenUnlockedThisDeviceOnly => {
                ProtectionMode::AccessibleWhenUnlockedThisDeviceOnly
            }
            Accessibility::AfterFirstUnlockThisDeviceOnly => {
                ProtectionMode::AccessibleAfterFirstUnlockThisDeviceOnly
            }
        };
        let access_control = SecAccessControl::create_with_protection(
            Some(protection),
            AccessControlOptions::empty().bits(),
        )
        .map_err(|_| ProfileError::message("secure custody unavailable"))?;
        let mut options = Self::options(kind)?;
        options.set_access_control(access_control);
        Ok(options)
    }
}

#[cfg(target_os = "macos")]
impl SecretCustody for MacKeychain {
    fn delete(&self, kind: SecretKind) -> Result<(), ProfileError> {
        use security_framework::passwords::delete_generic_password_options;
        use security_framework_sys::base::errSecItemNotFound;

        match delete_generic_password_options(Self::options(kind)?) {
            Ok(()) => Ok(()),
            Err(error) if error.code() == errSecItemNotFound => Ok(()),
            Err(_) => Err(ProfileError::message("secure custody unavailable")),
        }
    }

    fn read(&self, kind: SecretKind) -> Result<Option<Secret>, ProfileError> {
        use security_framework::passwords::generic_password;
        use security_framework_sys::base::errSecItemNotFound;

        match generic_password(Self::options(kind)?) {
            Ok(value) => String::from_utf8(value)
                .map(Secret::new)
                .map(Some)
                .map_err(|_| ProfileError::message("secure custody unavailable")),
            Err(error) if error.code() == errSecItemNotFound => Ok(None),
            Err(_) => Err(ProfileError::message("secure custody unavailable")),
        }
    }

    fn write(&self, kind: SecretKind, value: &Secret) -> Result<(), ProfileError> {
        security_framework::passwords::set_generic_password_options(
            value.expose().as_bytes(),
            Self::write_options(kind)?,
        )
        .map_err(|_| ProfileError::message("secure custody unavailable"))
    }
}

/// Secret Service has no equivalent of the protected keychain, access groups or
/// accessibility classes. Items stay in the default collection, which the
/// session wallet locks and unlocks. A locked or unavailable collection is an
/// error and never a missing secret. A service with no stored collection holds
/// no secrets. The first write asks the wallet to create the default collection.
#[cfg(target_os = "linux")]
pub(crate) enum LinuxSecretService {
    Interactive,
    StatusOnly,
}

#[cfg(target_os = "linux")]
impl LinuxSecretService {
    const APPLICATION: &'static str = "app.touchgrass.bar";
    const UNLOCK_PROMPT_SECONDS: u64 = 120;

    fn connect() -> Result<dbus_secret_service::SecretService, dbus_secret_service::Error> {
        dbus_secret_service::SecretService::connect_with_max_prompt_timeout(
            dbus_secret_service::EncryptionType::Dh,
            Self::UNLOCK_PROMPT_SECONDS,
        )
    }

    /// GNOME Keyring always has a session collection. It is only in memory.
    fn has_stored_collection(
        service: &dbus_secret_service::SecretService,
    ) -> Result<bool, dbus_secret_service::Error> {
        let session = service
            .get_collection_by_alias("session")
            .ok()
            .map(|collection| collection.path);
        Ok(service
            .get_all_collections()?
            .iter()
            .any(|collection| Some(&collection.path) != session.as_ref()))
    }

    // Check both the collection and each item at the time of access.
    // The wallet can lock again between reads.
    fn ensure_access(
        &self,
        locked: bool,
        unlock: impl FnOnce() -> Result<(), dbus_secret_service::Error>,
    ) -> Result<(), dbus_secret_service::Error> {
        if !locked {
            return Ok(());
        }
        match self {
            Self::StatusOnly => Err(dbus_secret_service::Error::Locked),
            Self::Interactive => unlock(),
        }
    }

    fn unavailable(_: dbus_secret_service::Error) -> ProfileError {
        ProfileError {
            kind: ProfileErrorKind::WalletUnavailable,
            message: "secure custody unavailable",
        }
    }

    /// Returns `None` if the service has no stored collection and `create` is false.
    fn with_collection<T>(
        &self,
        kind: SecretKind,
        create: bool,
        operation: impl FnOnce(
            &dbus_secret_service::Collection<'_>,
            std::collections::HashMap<&str, &str>,
        ) -> Result<T, dbus_secret_service::Error>,
    ) -> Result<Option<T>, ProfileError> {
        use dbus_secret_service::Error;

        if kind == SecretKind::ConvexJwt {
            return Err(ProfileError::message(
                "memory-only credential cannot be stored",
            ));
        }
        let configuration = build_keychain_configuration();
        let policy = keychain_policy(kind);
        let attributes = std::collections::HashMap::from([
            ("application", Self::APPLICATION),
            ("service", configuration.service),
            ("account", policy.account),
        ]);
        let unavailable = Self::unavailable;
        let service = Self::connect().map_err(unavailable)?;
        let collection = match service.get_default_collection() {
            Err(Error::NoResult)
                if !Self::has_stored_collection(&service).map_err(unavailable)? =>
            {
                if !create {
                    return Ok(None);
                }
                service.create_collection("Default keyring", "default")
            }
            collection => collection,
        }
        .map_err(unavailable)?;
        // A locked collection can hide its items from a search.
        self.ensure_access(collection.is_locked().map_err(unavailable)?, || {
            collection.unlock()
        })
        .map_err(unavailable)?;
        operation(&collection, attributes)
            .map(Some)
            .map_err(unavailable)
    }
}

#[cfg(target_os = "linux")]
impl SecretCustody for LinuxSecretService {
    fn delete(&self, kind: SecretKind) -> Result<(), ProfileError> {
        self.with_collection(kind, false, |collection, attributes| {
            for item in collection.search_items(attributes)? {
                item.delete()?;
            }
            Ok(())
        })
        .map(Option::unwrap_or_default)
    }

    fn read(&self, kind: SecretKind) -> Result<Option<Secret>, ProfileError> {
        let value = self.with_collection(kind, false, |collection, attributes| match collection
            .search_items(attributes)?
            .first()
        {
            Some(item) => {
                self.ensure_access(item.is_locked()?, || item.unlock())?;
                item.get_secret().map(Some)
            }
            None => Ok(None),
        })?;
        value
            .flatten()
            .map(|bytes| {
                String::from_utf8(bytes)
                    .map(Secret::new)
                    .map_err(|_| ProfileError::message("secure custody unavailable"))
            })
            .transpose()
    }

    fn write(&self, kind: SecretKind, value: &Secret) -> Result<(), ProfileError> {
        let label = format!("TouchGrassBar {}", keychain_policy(kind).account);
        self.with_collection(kind, true, |collection, attributes| {
            collection
                .create_item(
                    &label,
                    attributes,
                    value.expose().as_bytes(),
                    true,
                    "text/plain",
                )
                .map(|_| ())
        })?
        .ok_or(ProfileError::message("secure custody unavailable"))
    }
}

#[cfg(target_os = "linux")]
pub(crate) use LinuxSecretService::Interactive as PlatformCustody;
#[cfg(target_os = "macos")]
pub(crate) use MacKeychain as PlatformCustody;

fn visible_recovery_key(custody: &dyn SecretCustody) -> Result<Option<Secret>, ProfileError> {
    if custody.read(SecretKind::PendingMacRecoveryKey)?.is_some() {
        return Ok(None);
    }
    custody.read(SecretKind::RecoveryKey)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn production_recovery_key_suffix(lifecycle: &DesktopLifecycle) -> Option<String> {
    lifecycle.ready_touch_grass_id()?;
    #[cfg(target_os = "linux")]
    let custody = LinuxSecretService::StatusOnly;
    #[cfg(target_os = "macos")]
    let custody = PlatformCustody;
    visible_recovery_key(&custody)
        .ok()
        .flatten()
        .map(|key| recovery_key_suffix(&key))
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn production_recovery_key_suffix(_lifecycle: &DesktopLifecycle) -> Option<String> {
    None
}

#[derive(Clone, Debug)]
struct PreparedProfile {
    expires_at_ms: u64,
    touch_grass_id: String,
    signup_proof: Secret,
}

#[derive(Clone, Debug)]
struct PreparedRecovery {
    state: RecoveryStage,
    expires_at_ms: u64,
    recovery_proof: Secret,
    touch_grass_id: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RecoveryStage {
    Prepared,
    CommitSent,
    ServerCommitted,
    LocalCommitted,
}

impl PreparedRecovery {
    fn matches_profile(&self, requested_id: &str) -> bool {
        requested_id.is_empty() || self.touch_grass_id == requested_id
    }

    fn encode(&self) -> Secret {
        Secret::new(format!(
            "{}\n{}\n{}\n{}",
            self.touch_grass_id,
            self.expires_at_ms,
            self.recovery_proof.expose(),
            match self.state {
                RecoveryStage::Prepared => "prepared",
                RecoveryStage::CommitSent => "commit-sent",
                RecoveryStage::ServerCommitted => "server-committed",
                RecoveryStage::LocalCommitted => "local-committed",
            },
        ))
    }

    fn decode(value: &Secret) -> Result<Self, ProfileError> {
        let mut fields = value.expose().splitn(4, '\n');
        let (Some(touch_grass_id), Some(expires_at), Some(recovery_proof)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return Err(ProfileError::message("Profile recovery unavailable"));
        };
        let expires_at_ms = expires_at
            .parse::<u64>()
            .map_err(|_| ProfileError::message("Profile recovery unavailable"))?;
        if !valid_touch_grass_id(touch_grass_id) || recovery_proof.is_empty() {
            return Err(ProfileError::message("Profile recovery unavailable"));
        }
        Ok(Self {
            state: match fields.next() {
                Some("local-committed") => RecoveryStage::LocalCommitted,
                Some("server-committed") | Some("true") => RecoveryStage::ServerCommitted,
                Some("commit-sent") => RecoveryStage::CommitSent,
                Some("prepared") | Some("false") | None => RecoveryStage::Prepared,
                Some(_) => {
                    return Err(ProfileError::message("Profile recovery unavailable"));
                }
            },
            expires_at_ms,
            recovery_proof: Secret::new(recovery_proof.to_owned()),
            touch_grass_id: touch_grass_id.to_owned(),
        })
    }
}

impl PreparedProfile {
    fn encode(&self) -> Secret {
        Secret::new(format!(
            "{}\n{}\n{}",
            self.touch_grass_id,
            self.expires_at_ms,
            self.signup_proof.expose()
        ))
    }

    fn decode(value: &Secret) -> Result<Self, ProfileError> {
        let mut fields = value.expose().splitn(3, '\n');
        let (Some(touch_grass_id), Some(expires_at), Some(signup_proof)) =
            (fields.next(), fields.next(), fields.next())
        else {
            return Err(ProfileError::message("profile preparation unavailable"));
        };
        let expires_at_ms = expires_at
            .parse::<u64>()
            .map_err(|_| ProfileError::message("profile preparation unavailable"))?;
        if !valid_touch_grass_id(touch_grass_id) || signup_proof.is_empty() {
            return Err(ProfileError::message("profile preparation unavailable"));
        }
        Ok(Self {
            expires_at_ms,
            touch_grass_id: touch_grass_id.to_owned(),
            signup_proof: Secret::new(signup_proof.to_owned()),
        })
    }
}

enum SignInOutcome {
    Authenticated(Secret),
    NoAccount,
}

struct MacCredential {
    touch_grass_id: String,
    installation_credential: Secret,
}

#[derive(Deserialize, serde::Serialize)]
struct PendingMacKey<'a> {
    touch_grass_id: &'a str,
    revoke_generation: Option<u64>,
    key: &'a str,
}

enum KeyReplacement {
    None,
    VerifyStoredKey,
    Confirmed {
        target: Option<u64>,
        macs: Vec<TrustedMac>,
    },
    RetryRevocation {
        target: u64,
        key: Secret,
        macs: Vec<TrustedMac>,
    },
}

/// The operating system of a connected computer. The server stores no computer
/// name. Older apps and servers do not report a platform.
#[derive(
    Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, serde::Serialize, schemars::JsonSchema,
)]
#[serde(rename_all = "camelCase")]
pub enum ComputerPlatform {
    Macos,
    Linux,
    #[default]
    #[serde(other)]
    Unknown,
}

impl ComputerPlatform {
    pub(crate) const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(target_os = "linux") {
            Self::Linux
        } else {
            Self::Unknown
        }
    }
}

#[derive(Debug, Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TrustedMac {
    generation: u64,
    #[serde(default)]
    #[schemars(required)]
    platform: ComputerPlatform,
    activated_at: u64,
    current: bool,
    has_current_key: bool,
    last_synced_at: Option<u64>,
    incomplete: bool,
}

impl MacCredential {
    fn payload(&self) -> serde_json::Value {
        serde_json::json!({
            "touchGrassId": self.touch_grass_id,
            "installationCredential": self.installation_credential.expose(),
            "platform": ComputerPlatform::current(),
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MacSession {
    active_mac_activated_at: u64,
    active_mac_generation: u64,
    display_name: String,
    touch_grass_id: String,
    token: String,
}

trait ProfileTransport: Send + Sync {
    fn pair_mac(
        &self,
        touch_grass_id: &str,
        installation_credential: &Secret,
        pairing_code: &Secret,
    ) -> Result<MacSession, ProfileError>;
    fn create_mac_pairing(
        &self,
        session: &Secret,
        payload: BTreeMap<String, Value>,
    ) -> Result<(), ProfileError>;
    fn prepare(&self) -> Result<PreparedProfile, ProfileError>;
    fn sign_up(
        &self,
        prepared: &PreparedProfile,
        recovery_key: &Secret,
        display_name: &str,
    ) -> Result<(), ProfileError>;
    fn sign_in(
        &self,
        touch_grass_id: &str,
        recovery_key: &Secret,
    ) -> Result<SignInOutcome, ProfileError>;
    fn mac_session(&self, mac: &MacCredential) -> Result<Secret, ProfileError>;
    fn trusted_macs(
        &self,
        mac: &MacCredential,
        recovery_key: Option<&Secret>,
    ) -> Result<Vec<TrustedMac>, ProfileError>;
    fn replace_recovery_key(
        &self,
        mac: &MacCredential,
        key: &Secret,
        revoke_generation: Option<u64>,
    ) -> Result<(), ProfileError>;
    fn prepare_recovery(
        &self,
        touch_grass_id: &str,
        recovery_key: &Secret,
        replacement_recovery_key: &Secret,
        attempt_id: &Secret,
    ) -> Result<PreparedRecovery, ProfileError>;
    fn commit_recovery(
        &self,
        prepared: &PreparedRecovery,
        current_recovery_key: &Secret,
        new_recovery_key: &Secret,
        installation_credential: &Secret,
    ) -> Result<CommittedRecovery, ProfileError>;
    fn ensure_profile(
        &self,
        session: &Secret,
        display_name: &str,
        expected_touch_grass_id: &str,
        installation_credential: &Secret,
    ) -> Result<EnsuredProfileAuthority, ProfileError>;
    fn update_display_name(&self, session: &Secret, display_name: &str)
    -> Result<(), ProfileError>;
}

struct CommittedRecovery {
    active_mac_activated_at: u64,
    active_mac_generation: u64,
    auth_finalized: bool,
    display_name: String,
    touch_grass_id: String,
}

fn profile_mutation_payload(display_name: String) -> BTreeMap<String, Value> {
    BTreeMap::from([("displayName".to_owned(), Value::String(display_name))])
}

fn ensure_profile_mutation_payload(
    display_name: String,
    expected_touch_grass_id: String,
    installation_credential: &Secret,
) -> BTreeMap<String, Value> {
    BTreeMap::from([
        ("displayName".to_owned(), Value::String(display_name)),
        (
            "expectedTouchGrassId".to_owned(),
            Value::String(expected_touch_grass_id),
        ),
        (
            "installationCredential".to_owned(),
            Value::String(installation_credential.expose().to_owned()),
        ),
    ])
}

struct EnsuredProfileAuthority {
    active_mac_activated_at: u64,
    active_mac_generation: u64,
    touch_grass_id: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ActiveMacActivation {
    pub(crate) activated_at: u64,
    pub(crate) generation: u64,
}

fn nonnegative_safe_integer(value: &Value) -> Option<u64> {
    match value {
        Value::Int64(value) => u64::try_from(*value)
            .ok()
            .filter(|value| *value <= MAX_SAFE_INTEGER),
        Value::Float64(value)
            if value.is_finite()
                && value.fract() == 0.0
                && (0.0..=MAX_SAFE_INTEGER as f64).contains(value) =>
        {
            Some(*value as u64)
        }
        _ => None,
    }
}

fn valid_active_mac_activated_at(value: &Value) -> Option<u64> {
    let milliseconds = nonnegative_safe_integer(value)?;
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(milliseconds) * 1_000_000).ok()?;
    Some(milliseconds)
}

fn ensured_profile_authority(value: &Value) -> Option<EnsuredProfileAuthority> {
    let Value::Object(object) = value else {
        return None;
    };
    let active_mac_activated_at = object
        .get("activeMacActivatedAt")
        .and_then(valid_active_mac_activated_at)?;
    let active_mac_generation = match object.get("activeMacGeneration") {
        Some(Value::Int64(value)) => u64::try_from(*value).ok().filter(|value| *value > 0),
        Some(Value::Float64(value))
            if value.is_finite()
                && value.fract() == 0.0
                && *value >= 1.0
                && *value <= 9_007_199_254_740_991.0 =>
        {
            Some(*value as u64)
        }
        _ => None,
    }?;
    let touch_grass_id = match object.get("touchGrassId") {
        Some(Value::String(value)) if valid_touch_grass_id(value) => value.clone(),
        _ => return None,
    };
    Some(EnsuredProfileAuthority {
        active_mac_activated_at,
        active_mac_generation,
        touch_grass_id,
    })
}

fn matching_active_mac_authority(
    authority: EnsuredProfileAuthority,
    expected_touch_grass_id: &str,
) -> Result<ActiveMacActivation, ProfileError> {
    (authority.touch_grass_id == expected_touch_grass_id)
        .then_some(ActiveMacActivation {
            activated_at: authority.active_mac_activated_at,
            generation: authority.active_mac_generation,
        })
        .ok_or_else(ProfileError::authority_rejected)
}

pub(crate) struct ActiveSyncCredentials {
    pub(crate) active_mac_activated_at: u64,
    pub(crate) active_mac_generation: u64,
    pub(crate) installation_credential: Secret,
    pub(crate) session: Secret,
}

#[derive(Debug)]
pub(crate) struct ProfileProvisioningOutcome {
    pub(crate) activation: ActiveMacActivation,
    pub(crate) profile: SanitizedProfileOutcome,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub(crate) enum MacOperation {
    Pair,
}

#[derive(Serialize, schemars::JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum MacResult {
    Connected,
    WalletUnavailable,
    Unavailable,
    Pair {
        #[schemars(regex(
            pattern = "^[23456789ABCDEFGHJKMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz]{24}$"
        ))]
        pairing_code: String,
    },
}

pub(crate) struct ProfileCoordinator {
    active_mac_authority: Mutex<Option<ActiveMacActivation>>,
    lifecycle: DesktopLifecycle,
    custody: Arc<dyn SecretCustody>,
    transport: Arc<dyn ProfileTransport>,
}

impl ProfileCoordinator {
    fn new(
        lifecycle: DesktopLifecycle,
        custody: Arc<dyn SecretCustody>,
        transport: Arc<dyn ProfileTransport>,
    ) -> Self {
        Self {
            active_mac_authority: Mutex::new(None),
            lifecycle,
            custody,
            transport,
        }
    }

    pub(crate) fn retry_pending(&self) -> Result<Option<ProfileProvisioningOutcome>, ProfileError> {
        let Some(request) = self.lifecycle.profile_request() else {
            return Ok(None);
        };
        self.require_stable_authority()?;

        let installation_credential = self.ensure_secret(SecretKind::InstallationCredential, 52)?;
        let recovery_key = self.ensure_secret(SecretKind::RecoveryKey, 48)?;
        let mut prepared = match self.custody.read(SecretKind::SignupPreparation)? {
            Some(value) => PreparedProfile::decode(&value)?,
            None => {
                let prepared = self.transport.prepare()?;
                if !valid_touch_grass_id(&prepared.touch_grass_id) {
                    return Err(ProfileError::message("profile preparation unavailable"));
                }
                self.custody
                    .write(SecretKind::SignupPreparation, &prepared.encode())?;
                prepared
            }
        };

        let session = match self
            .transport
            .sign_in(&prepared.touch_grass_id, &recovery_key)?
        {
            SignInOutcome::Authenticated(session) => session,
            SignInOutcome::NoAccount => {
                if prepared.expires_at_ms <= unix_time_ms()? {
                    prepared = self.transport.prepare()?;
                    self.custody
                        .write(SecretKind::SignupPreparation, &prepared.encode())?;
                }
                self.transport
                    .sign_up(&prepared, &recovery_key, &request.display_name)?;
                match self
                    .transport
                    .sign_in(&prepared.touch_grass_id, &recovery_key)?
                {
                    SignInOutcome::Authenticated(session) => session,
                    SignInOutcome::NoAccount => {
                        return Err(ProfileError::message("Profile creation pending"));
                    }
                }
            }
        };
        self.custody
            .write(SecretKind::BetterAuthSession, &session)?;
        let authority = self.transport.ensure_profile(
            &session,
            &request.display_name,
            &prepared.touch_grass_id,
            &installation_credential,
        )?;
        let activation = match matching_active_mac_authority(authority, &prepared.touch_grass_id) {
            Ok(activation) => activation,
            Err(error) => {
                let _ = self.custody.delete(SecretKind::BetterAuthSession);
                return Err(error);
            }
        };
        *self
            .active_mac_authority
            .lock()
            .map_err(|_| ProfileError::message("Active Mac authority unavailable"))? =
            Some(activation);
        self.lifecycle
            .mark_profile_ready(&prepared.touch_grass_id)
            .map_err(ProfileError::message)?;
        let _ = self.custody.delete(SecretKind::SignupPreparation);
        let profile = SanitizedProfileOutcome::Ready {
            display_name: request.display_name,
            touch_grass_id: prepared.touch_grass_id,
        };
        Ok(Some(ProfileProvisioningOutcome {
            activation,
            profile,
        }))
    }

    pub(crate) fn manage_macs(
        &self,
        authorization: SettingsProfileAuthorization,
        MacOperation::Pair: MacOperation,
    ) -> Result<MacResult, ProfileError> {
        let unavailable = ProfileError::message(MAC_UNAVAILABLE);
        if !self.lifecycle.is_current_profile_settings(authorization) {
            return Err(unavailable);
        }
        let credentials = self.active_sync_credentials()?.ok_or(unavailable)?;
        let code = Secret::new(generate_secret(24)?);
        let payload = BTreeMap::from([
            (
                "pairingCode".to_owned(),
                Value::String(code.expose().to_owned()),
            ),
            (
                "activeMacGeneration".to_owned(),
                Value::Float64(credentials.active_mac_generation as f64),
            ),
            (
                "installationCredential".to_owned(),
                Value::String(credentials.installation_credential.expose().to_owned()),
            ),
        ]);
        let request =
            |session: &Secret| self.transport.create_mac_pairing(session, payload.clone());
        match request(&credentials.session) {
            Err(error) if error.is_authority_rejected() => {
                let fresh = self
                    .refresh_active_sync_session(&credentials.session)?
                    .ok_or(unavailable)?;
                request(&fresh)?
            }
            outcome => outcome?,
        };
        if !self.lifecycle.is_current_profile_settings(authorization) {
            return Err(unavailable);
        }
        Ok(MacResult::Pair {
            pairing_code: code.expose().to_owned(),
        })
    }

    pub(crate) fn connect_mac(
        &self,
        touch_grass_id: &str,
        pairing_code: &Secret,
    ) -> Result<ProfileProvisioningOutcome, ProfileError> {
        if !self.lifecycle.can_pair_mac()
            || self
                .custody
                .read(SecretKind::RecoveryPreparation)?
                .is_some()
            || self.custody.read(SecretKind::RecoveryKey)?.is_some()
            || !valid_touch_grass_id(touch_grass_id)
            || pairing_code.expose().len() != 24
            || !pairing_code
                .expose()
                .bytes()
                .all(|byte| SECRET_ALPHABET.contains(&byte))
        {
            return Err(ProfileError::message(MAC_UNAVAILABLE));
        }
        // Keep the same credential if the connection fails after the server accepts the code.
        let installation = self.ensure_secret(SecretKind::InstallationCredential, 52)?;
        let result = self
            .transport
            .pair_mac(touch_grass_id, &installation, pairing_code)?;
        let activation = ActiveMacActivation {
            activated_at: result.active_mac_activated_at,
            generation: result.active_mac_generation,
        };
        self.custody
            .write(SecretKind::BetterAuthSession, &Secret::new(result.token))?;
        self.lifecycle
            .activate_existing_profile(
                &result.display_name,
                touch_grass_id,
                ProfileActivation::Pair,
            )
            .map_err(ProfileError::message)?;
        *self
            .active_mac_authority
            .lock()
            .map_err(|_| ProfileError::message(MAC_UNAVAILABLE))? = Some(activation);
        Ok(ProfileProvisioningOutcome {
            activation,
            profile: SanitizedProfileOutcome::Ready {
                display_name: result.display_name,
                touch_grass_id: touch_grass_id.to_owned(),
            },
        })
    }

    pub(crate) fn recover_profile(
        &self,
        touch_grass_id: &str,
        recovery_key: &Secret,
    ) -> Result<ProfileProvisioningOutcome, ProfileError> {
        if touch_grass_id.len() > 64 || recovery_key.expose().len() > 128 {
            let dummy_recovery_key = Secret::new("2".repeat(48));
            let dummy_replacement_key = Secret::new("3".repeat(48));
            let dummy_attempt_id = Secret::new("4".repeat(32));
            let _ = self.transport.prepare_recovery(
                "TG-222222",
                &dummy_recovery_key,
                &dummy_replacement_key,
                &dummy_attempt_id,
            );
            return Err(ProfileError::message("Profile recovery unavailable"));
        }
        let staged = match self.custody.read(SecretKind::RecoveryPreparation)? {
            Some(value) => {
                let prepared = PreparedRecovery::decode(&value)?;
                if prepared.matches_profile(touch_grass_id) {
                    Some(prepared)
                } else if prepared.state == RecoveryStage::Prepared {
                    self.clear_recovery_staging()?;
                    None
                } else {
                    return Err(ProfileError::message("Profile recovery unavailable"));
                }
            }
            None => None,
        };
        let replacement_recovery_key =
            self.ensure_secret(SecretKind::ReplacementRecoveryKey, 48)?;
        let replacement_installation_credential =
            self.ensure_secret(SecretKind::ReplacementInstallationCredential, 52)?;
        let server_committed = staged.as_ref().is_some_and(|prepared| {
            matches!(
                prepared.state,
                RecoveryStage::ServerCommitted | RecoveryStage::LocalCommitted
            )
        });
        let mut prepared = match staged {
            Some(prepared) if prepared.expires_at_ms > unix_time_ms()? => prepared,
            Some(prepared) if server_committed => self.prepare_recovery(
                &prepared.touch_grass_id,
                &replacement_recovery_key,
                RecoveryStage::ServerCommitted,
            )?,
            Some(prepared) if prepared.state == RecoveryStage::CommitSent => self
                .prepare_recovery(
                    &prepared.touch_grass_id,
                    recovery_key,
                    RecoveryStage::CommitSent,
                )?,
            Some(_) | None => {
                self.prepare_recovery(touch_grass_id, recovery_key, RecoveryStage::Prepared)?
            }
        };
        let current_recovery_key = if server_committed {
            &replacement_recovery_key
        } else {
            recovery_key
        };
        let first_submission = prepared.state == RecoveryStage::Prepared;
        if first_submission {
            prepared.state = RecoveryStage::CommitSent;
            self.custody
                .write(SecretKind::RecoveryPreparation, &prepared.encode())?;
        }
        crate::diagnostics::suspend_for_profile_transition();
        let _ = self.custody.delete(SecretKind::DiagnosticReporter);
        let committed = match self.transport.commit_recovery(
            &prepared,
            current_recovery_key,
            &replacement_recovery_key,
            &replacement_installation_credential,
        ) {
            // A rejected retry tells us nothing about an earlier, interrupted request.
            Err(error) if first_submission && error.kind == ProfileErrorKind::CommitRejected => {
                self.clear_recovery_staging()?;
                return Err(error);
            }
            result => result?,
        };
        prepared.state = RecoveryStage::ServerCommitted;
        self.custody
            .write(SecretKind::RecoveryPreparation, &prepared.encode())?;
        if !committed.auth_finalized {
            return Err(ProfileError::message("Profile recovery unavailable"));
        }
        let mac = MacCredential {
            touch_grass_id: committed.touch_grass_id.clone(),
            installation_credential: replacement_installation_credential,
        };
        let session = self.transport.mac_session(&mac)?;
        self.finalize_recovery(
            committed,
            &session,
            &replacement_recovery_key,
            &mac.installation_credential,
        )
    }

    fn prepare_recovery(
        &self,
        touch_grass_id: &str,
        recovery_key: &Secret,
        state: RecoveryStage,
    ) -> Result<PreparedRecovery, ProfileError> {
        let attempt_id = self.ensure_secret(SecretKind::RecoveryAttemptId, 32)?;
        let replacement_recovery_key =
            self.ensure_secret(SecretKind::ReplacementRecoveryKey, 48)?;
        let _replacement_installation_credential =
            self.ensure_secret(SecretKind::ReplacementInstallationCredential, 52)?;
        let mut prepared = self.transport.prepare_recovery(
            touch_grass_id,
            recovery_key,
            &replacement_recovery_key,
            &attempt_id,
        )?;
        if !valid_touch_grass_id(&prepared.touch_grass_id)
            || !prepared.matches_profile(touch_grass_id)
        {
            return Err(ProfileError::authority_rejected());
        }
        prepared.state = state;
        self.custody
            .write(SecretKind::RecoveryPreparation, &prepared.encode())?;
        Ok(prepared)
    }

    fn finalize_recovery(
        &self,
        committed: CommittedRecovery,
        session: &Secret,
        replacement_recovery_key: &Secret,
        replacement_installation_credential: &Secret,
    ) -> Result<ProfileProvisioningOutcome, ProfileError> {
        if !valid_touch_grass_id(&committed.touch_grass_id)
            || committed.display_name.trim().is_empty()
            || committed.display_name.chars().count() > 40
        {
            return Err(ProfileError::authority_rejected());
        }
        let authority = ActiveMacActivation {
            activated_at: committed.active_mac_activated_at,
            generation: committed.active_mac_generation,
        };
        self.store_recovery_key(replacement_recovery_key)?;
        self.custody.write(
            SecretKind::InstallationCredential,
            replacement_installation_credential,
        )?;
        self.custody.write(SecretKind::BetterAuthSession, session)?;
        self.lifecycle
            .activate_existing_profile(
                &committed.display_name,
                &committed.touch_grass_id,
                ProfileActivation::Recover,
            )
            .map_err(ProfileError::message)?;
        *self
            .active_mac_authority
            .lock()
            .map_err(|_| ProfileError::message("Active Mac authority unavailable"))? =
            Some(authority);
        Ok(ProfileProvisioningOutcome {
            activation: authority,
            profile: SanitizedProfileOutcome::Ready {
                display_name: committed.display_name,
                touch_grass_id: committed.touch_grass_id,
            },
        })
    }

    fn clear_recovery_staging(&self) -> Result<(), ProfileError> {
        for kind in [
            SecretKind::RecoveryAttemptId,
            SecretKind::ReplacementRecoveryKey,
            SecretKind::ReplacementInstallationCredential,
            SecretKind::RecoveryPreparation,
        ] {
            self.custody.delete(kind)?;
        }
        Ok(())
    }

    pub(crate) fn mark_recovery_locally_committed(&self) -> Result<(), ProfileError> {
        let prepared = self
            .custody
            .read(SecretKind::RecoveryPreparation)?
            .ok_or(ProfileError::message("Profile recovery unavailable"))?;
        let mut prepared = PreparedRecovery::decode(&prepared)?;
        if prepared.state != RecoveryStage::ServerCommitted {
            return Err(ProfileError::message("Profile recovery unavailable"));
        }
        prepared.state = RecoveryStage::LocalCommitted;
        self.custody
            .write(SecretKind::RecoveryPreparation, &prepared.encode())
    }

    pub(crate) fn complete_local_recovery_if_ready(
        &self,
        touch_grass_id: &str,
    ) -> Result<bool, ProfileError> {
        let Some(prepared) = self.custody.read(SecretKind::RecoveryPreparation)? else {
            return Ok(false);
        };
        let prepared = PreparedRecovery::decode(&prepared)?;
        if prepared.state != RecoveryStage::LocalCommitted {
            return Ok(false);
        }
        self.complete_recovery()?;
        Ok(prepared.matches_profile(touch_grass_id))
    }

    pub(crate) fn complete_recovery(&self) -> Result<(), ProfileError> {
        // Diagnostic custody cannot retain the former authority across a restart.
        // A diagnostics failure must not prevent Profile recovery.
        let _ = self.custody.delete(SecretKind::DiagnosticReporter);
        self.clear_recovery_staging()
    }

    fn require_stable_authority(&self) -> Result<(), ProfileError> {
        if self
            .custody
            .read(SecretKind::RecoveryPreparation)?
            .map(|prepared| PreparedRecovery::decode(&prepared))
            .transpose()?
            .is_some_and(|prepared| prepared.state != RecoveryStage::Prepared)
        {
            return Err(ProfileError::message("Active Mac authority unavailable"));
        }
        Ok(())
    }

    pub(crate) fn active_sync_credentials(
        &self,
    ) -> Result<Option<ActiveSyncCredentials>, ProfileError> {
        self.require_stable_authority()?;
        let SanitizedProfileOutcome::Ready {
            display_name,
            touch_grass_id,
        } = self.lifecycle.sanitized_profile_outcome()
        else {
            return Ok(None);
        };
        let installation_credential = self
            .custody
            .read(SecretKind::InstallationCredential)?
            .ok_or(ProfileError::message("Active Mac authority unavailable"))?;
        let mut session = match self.custody.read(SecretKind::BetterAuthSession)? {
            Some(session) => session,
            None => self.refresh_session_for(&touch_grass_id)?,
        };
        let cached_authority = *self
            .active_mac_authority
            .lock()
            .map_err(|_| ProfileError::message("Active Mac authority unavailable"))?;
        let active_mac_authority = if let Some(authority) = cached_authority {
            authority
        } else {
            let first_attempt = self
                .transport
                .ensure_profile(
                    &session,
                    &display_name,
                    &touch_grass_id,
                    &installation_credential,
                )
                .and_then(|authority| matching_active_mac_authority(authority, &touch_grass_id));
            let authority = match first_attempt {
                Ok(authority) => authority,
                Err(_) => {
                    let fresh_session = self.refresh_session_for(&touch_grass_id)?;
                    session = fresh_session;
                    let authority = self.transport.ensure_profile(
                        &session,
                        &display_name,
                        &touch_grass_id,
                        &installation_credential,
                    )?;
                    match matching_active_mac_authority(authority, &touch_grass_id) {
                        Ok(authority) => authority,
                        Err(error) => {
                            let _ = self.custody.delete(SecretKind::BetterAuthSession);
                            return Err(error);
                        }
                    }
                }
            };
            *self
                .active_mac_authority
                .lock()
                .map_err(|_| ProfileError::message("Active Mac authority unavailable"))? =
                Some(authority);
            authority
        };

        Ok(Some(ActiveSyncCredentials {
            active_mac_activated_at: active_mac_authority.activated_at,
            active_mac_generation: active_mac_authority.generation,
            installation_credential,
            session,
        }))
    }

    pub(crate) fn active_sync_credentials_for(
        &self,
        expected_touch_grass_id: &str,
    ) -> Result<Option<ActiveSyncCredentials>, ProfileError> {
        if self.lifecycle.ready_touch_grass_id().as_deref() != Some(expected_touch_grass_id) {
            return Ok(None);
        }
        self.active_sync_credentials()
    }

    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub(crate) fn diagnostic_authority(&self) -> Option<(String, ActiveMacActivation)> {
        let id = self.lifecycle.ready_touch_grass_id()?;
        let authority = (*self.active_mac_authority.try_lock().ok()?)?;
        Some((id, authority))
    }

    /// Read credentials only if the verified Profile needs a new registration.
    // Only the macOS diagnostics transport registers a reporter.
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    pub(crate) fn diagnostic_registration_if_needed(
        &self,
        registered: Option<(&str, u64)>,
    ) -> Option<(String, ActiveSyncCredentials)> {
        let (touch_grass_id, authority) = self.diagnostic_authority()?;
        if registered == Some((touch_grass_id.as_str(), authority.generation)) {
            return None;
        }
        if self
            .custody
            .read(SecretKind::RecoveryPreparation)
            .ok()?
            .is_some()
        {
            return None;
        }
        Some((
            touch_grass_id,
            ActiveSyncCredentials {
                active_mac_activated_at: authority.activated_at,
                active_mac_generation: authority.generation,
                installation_credential: self
                    .custody
                    .read(SecretKind::InstallationCredential)
                    .ok()??,
                session: self.custody.read(SecretKind::BetterAuthSession).ok()??,
            },
        ))
    }

    /// Reuse a newer session or request a new session for this Mac.
    pub(crate) fn refresh_active_sync_session(
        &self,
        rejected_session: &Secret,
    ) -> Result<Option<Secret>, ProfileError> {
        let SanitizedProfileOutcome::Ready { touch_grass_id, .. } =
            self.lifecycle.sanitized_profile_outcome()
        else {
            return Ok(None);
        };
        if let Some(current_session) = self.custody.read(SecretKind::BetterAuthSession)?
            && current_session.expose() != rejected_session.expose()
        {
            return Ok(Some(current_session));
        }
        self.refresh_session_for(&touch_grass_id).map(Some)
    }

    pub(crate) fn refresh_active_sync_session_for(
        &self,
        rejected_session: &Secret,
        expected_touch_grass_id: &str,
    ) -> Result<Option<Secret>, ProfileError> {
        if self.lifecycle.ready_touch_grass_id().as_deref() != Some(expected_touch_grass_id) {
            return Ok(None);
        }
        self.refresh_active_sync_session(rejected_session)
    }

    pub(crate) fn is_active_sync_session(
        &self,
        expected_session: &Secret,
    ) -> Result<bool, ProfileError> {
        Ok(self
            .custody
            .read(SecretKind::BetterAuthSession)?
            .is_some_and(|session| session.expose() == expected_session.expose()))
    }

    fn mac_credential(&self, touch_grass_id: String) -> Result<MacCredential, ProfileError> {
        let installation_credential = self
            .custody
            .read(SecretKind::InstallationCredential)?
            .ok_or(ProfileError::message("Active Mac authority unavailable"))?;
        Ok(MacCredential {
            touch_grass_id,
            installation_credential,
        })
    }

    fn refresh_session_for(&self, touch_grass_id: &str) -> Result<Secret, ProfileError> {
        let mac = self.mac_credential(touch_grass_id.to_owned())?;
        let session = self.transport.mac_session(&mac).inspect_err(|error| {
            if error.is_authority_rejected() {
                let _ = self.custody.delete(SecretKind::BetterAuthSession);
            }
        })?;
        self.custody
            .write(SecretKind::BetterAuthSession, &session)?;
        Ok(session)
    }

    fn settings_mac(
        &self,
        authorization: SettingsProfileAuthorization,
    ) -> Result<MacCredential, ProfileError> {
        let failure = ProfileError::message("Mac authorization unavailable");
        if !self.lifecycle.is_current_profile_settings(authorization) {
            return Err(failure);
        }
        self.require_stable_authority()?;
        self.mac_credential(self.lifecycle.ready_touch_grass_id().ok_or(failure)?)
    }

    pub(crate) fn trusted_macs(
        &self,
        authorization: SettingsProfileAuthorization,
    ) -> Result<Vec<TrustedMac>, ProfileError> {
        let mac = self.settings_mac(authorization)?;
        let verify_stored_key = match self.resume_key_replacement(&mac)? {
            KeyReplacement::Confirmed { macs, .. }
            | KeyReplacement::RetryRevocation { macs, .. } => return Ok(macs),
            KeyReplacement::VerifyStoredKey => true,
            KeyReplacement::None => false,
        };
        let key = self.custody.read(SecretKind::RecoveryKey)?;
        let macs = self.transport.trusted_macs(&mac, key.as_ref())?;
        if verify_stored_key && macs.iter().any(|mac| mac.current && mac.has_current_key) {
            self.custody.delete(SecretKind::PendingMacRecoveryKey)?;
        }
        Ok(macs)
    }

    pub(crate) fn replace_recovery_key(
        &self,
        authorization: SettingsProfileAuthorization,
    ) -> Result<(), ProfileError> {
        self.rotate_key(authorization, None)
    }

    pub(crate) fn revoke_mac(
        &self,
        authorization: SettingsProfileAuthorization,
        generation: u64,
    ) -> Result<(), ProfileError> {
        if !(1..=MAX_SAFE_INTEGER).contains(&generation) {
            return Err(ProfileError::message("Mac authorization unavailable"));
        }
        self.rotate_key(authorization, Some(generation))
    }

    fn rotate_key(
        &self,
        authorization: SettingsProfileAuthorization,
        revoke_generation: Option<u64>,
    ) -> Result<(), ProfileError> {
        let mac = self.settings_mac(authorization)?;
        let key = match self.resume_key_replacement(&mac)? {
            KeyReplacement::Confirmed { target, .. } if target == revoke_generation => {
                return Ok(());
            }
            KeyReplacement::RetryRevocation { target, key, .. }
                if Some(target) == revoke_generation =>
            {
                key
            }
            _ => {
                let key = Secret::new(generate_secret(48)?);
                let pending = PendingMacKey {
                    touch_grass_id: &mac.touch_grass_id,
                    revoke_generation,
                    key: key.expose(),
                };
                let encoded = serde_json::to_string(&pending)
                    .map_err(|_| ProfileError::message("Recovery Key unavailable"))?;
                self.custody
                    .write(SecretKind::PendingMacRecoveryKey, &Secret::new(encoded))?;
                key
            }
        };
        self.transport
            .replace_recovery_key(&mac, &key, revoke_generation)?;
        self.store_recovery_key(&key)
    }

    // The server can accept the replacement before this Mac receives the response.
    fn resume_key_replacement(&self, mac: &MacCredential) -> Result<KeyReplacement, ProfileError> {
        let Some(value) = self.custody.read(SecretKind::PendingMacRecoveryKey)? else {
            return Ok(KeyReplacement::None);
        };
        let pending: PendingMacKey = serde_json::from_str(value.expose())
            .map_err(|_| ProfileError::message("Recovery Key unavailable"))?;
        if pending.touch_grass_id != mac.touch_grass_id {
            self.custody.delete(SecretKind::PendingMacRecoveryKey)?;
            return Ok(KeyReplacement::None);
        }
        let key = Secret::new(pending.key.to_owned());
        let macs = self.transport.trusted_macs(mac, Some(&key))?;
        if macs.iter().any(|mac| mac.current && mac.has_current_key) {
            self.store_recovery_key(&key)?;
            return Ok(KeyReplacement::Confirmed {
                target: pending.revoke_generation,
                macs,
            });
        }
        // A forgotten generation cannot return. Another Mac may have replaced a standalone key.
        if let Some(target) = pending.revoke_generation
            && macs
                .iter()
                .any(|mac| !mac.current && mac.generation == target)
        {
            return Ok(KeyReplacement::RetryRevocation { target, key, macs });
        }
        Ok(KeyReplacement::VerifyStoredKey)
    }

    fn store_recovery_key(&self, key: &Secret) -> Result<(), ProfileError> {
        self.custody.write(SecretKind::RecoveryKey, key)?;
        self.custody.delete(SecretKind::PendingMacRecoveryKey)
    }

    pub(crate) fn recovery_key(
        &self,
        authorization: SettingsProfileAuthorization,
    ) -> Result<Secret, ProfileError> {
        if !self.lifecycle.is_current_profile_settings(authorization) {
            return Err(ProfileError::message("Recovery Key unavailable"));
        }
        self.lifecycle
            .ready_touch_grass_id()
            .ok_or(ProfileError::message("Recovery Key unavailable"))?;
        visible_recovery_key(self.custody.as_ref())?
            .ok_or(ProfileError::message("Recovery Key unavailable"))
    }

    pub(crate) fn update_display_name(
        &self,
        authorization: SettingsProfileAuthorization,
        display_name: &str,
    ) -> Result<SanitizedProfileOutcome, ProfileError> {
        if !self.lifecycle.is_current_profile_settings(authorization) {
            return Err(ProfileError::message("Display Name update unavailable"));
        }
        let display_name = display_name.trim();
        if display_name.is_empty() || display_name.chars().count() > 40 {
            return Err(ProfileError::message("Display Name invalid"));
        }
        let touch_grass_id = self
            .lifecycle
            .ready_touch_grass_id()
            .ok_or(ProfileError::message("Display Name update unavailable"))?;
        let session = self.refresh_session_for(&touch_grass_id)?;
        self.transport.update_display_name(&session, display_name)?;
        self.lifecycle
            .update_display_name(display_name)
            .map_err(ProfileError::message)?;
        Ok(SanitizedProfileOutcome::Ready {
            display_name: display_name.to_owned(),
            touch_grass_id,
        })
    }

    fn ensure_secret(&self, kind: SecretKind, length: usize) -> Result<Secret, ProfileError> {
        if let Some(value) = self.custody.read(kind)? {
            return Ok(value);
        }
        let value = Secret::new(generate_secret(length)?);
        self.custody.write(kind, &value)?;
        Ok(value)
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn production_coordinator(lifecycle: DesktopLifecycle) -> ProfileCoordinator {
    ProfileCoordinator::new(
        lifecycle,
        Arc::new(PlatformCustody),
        Arc::new(HttpProfileTransport::from_build_configuration()),
    )
}

fn generate_secret(length: usize) -> Result<String, ProfileError> {
    let mut random = vec![0_u8; length];
    getrandom::fill(&mut random).map_err(|_| ProfileError::message("secure random unavailable"))?;
    Ok(random
        .into_iter()
        .map(|byte| SECRET_ALPHABET[usize::from(byte) % SECRET_ALPHABET.len()] as char)
        .collect())
}

fn unix_time_ms() -> Result<u64, ProfileError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .map_err(|_| ProfileError::message("system clock unavailable"))
}

pub(crate) fn valid_touch_grass_id(value: &str) -> bool {
    value.strip_prefix("TG-").is_some_and(|suffix| {
        suffix.len() == 6
            && suffix
                .bytes()
                .all(|character| ID_ALPHABET.contains(&character))
    })
}

#[derive(Clone)]
pub(crate) struct HttpProfileTransport {
    auth_site_url: Option<&'static str>,
    convex_url: Option<&'static str>,
    client: reqwest::blocking::Client,
}

impl HttpProfileTransport {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(crate) fn from_build_configuration() -> Self {
        Self {
            auth_site_url: option_env!("CONVEX_SITE_URL").filter(|value| !value.is_empty()),
            convex_url: option_env!("CONVEX_URL").filter(|value| !value.is_empty()),
            client: crate::native_https_client(),
        }
    }

    fn endpoint(&self, path: &str) -> Result<String, ProfileError> {
        let base = self
            .auth_site_url
            .ok_or(ProfileError::message("profile service unavailable"))?;
        Ok(format!("{}{path}", base.trim_end_matches('/')))
    }

    fn decode_auth_response<T: DeserializeOwned>(
        response: reqwest::blocking::Response,
    ) -> Result<T, ProfileError> {
        let mut body = Zeroizing::new(Vec::with_capacity(MAX_PROFILE_AUTH_RESPONSE_BYTES));
        response
            .take((MAX_PROFILE_AUTH_RESPONSE_BYTES + 1) as u64)
            .read_to_end(&mut body)
            .map_err(|_| ProfileError::message("Profile recovery unavailable"))?;
        if body.len() > MAX_PROFILE_AUTH_RESPONSE_BYTES {
            return Err(ProfileError::message("Profile recovery unavailable"));
        }
        serde_json::from_slice(body.as_slice())
            .map_err(|_| ProfileError::message("Profile recovery unavailable"))
    }

    fn mac_request<T: DeserializeOwned>(
        &self,
        path: &str,
        payload: serde_json::Value,
    ) -> Result<T, ProfileError> {
        let failure = ProfileError::message("Mac authorization unavailable");
        let response = self
            .client
            .post(self.endpoint(path)?)
            .json(&payload)
            .send()
            .map_err(|_| failure)?;
        if response.status().as_u16() == 401 {
            return Err(ProfileError::authority_rejected());
        }
        Self::decode_auth_response(response.error_for_status().map_err(|_| failure)?)
    }

    fn fetch_convex_token(
        &self,
        session: &Secret,
        failure: &'static str,
    ) -> Result<Zeroizing<String>, ProfileError> {
        let response = self
            .client
            .get(self.endpoint(CONVEX_TOKEN_PATH)?)
            .bearer_auth(session.expose())
            .send()
            .map_err(|_| ProfileError::message(failure))?;
        if matches!(response.status().as_u16(), 401 | 403) {
            return Err(ProfileError::authority_rejected());
        }
        let response = response
            .error_for_status()
            .map_err(|_| ProfileError::message(failure))?;
        let mut body = Zeroizing::new(Vec::with_capacity(MAX_PROFILE_TOKEN_RESPONSE_BYTES));
        response
            .take((MAX_PROFILE_TOKEN_RESPONSE_BYTES + 1) as u64)
            .read_to_end(&mut body)
            .map_err(|_| ProfileError::message(failure))?;
        if body.len() > MAX_PROFILE_TOKEN_RESPONSE_BYTES {
            return Err(ProfileError::message(failure));
        }
        let response: ConvexTokenResponse =
            serde_json::from_slice(body.as_slice()).map_err(|_| ProfileError::message(failure))?;
        if response.token.is_empty() || response.token.len() > MAX_PROFILE_JWT_BYTES {
            return Err(ProfileError::message(failure));
        }
        Ok(Zeroizing::new(response.token))
    }

    pub(crate) fn mutate_profile(
        &self,
        session: &Secret,
        mutation: &'static str,
        payload: BTreeMap<String, Value>,
        failure: &'static str,
    ) -> Result<Value, ProfileError> {
        let convex_url = self
            .convex_url
            .ok_or(ProfileError::message("profile service unavailable"))?
            .to_owned();
        let jwt = self.fetch_convex_token(session, failure)?;
        let attempt = tokio::runtime::Runtime::new()
            .map_err(|_| ProfileError::message(failure))?
            .block_on(async move {
                tokio::time::timeout(PROFILE_MUTATION_TIMEOUT, async move {
                    let mut client = ConvexClient::new(&convex_url)
                        .await
                        .map_err(|_| ProfileError::message(failure))?;
                    client.set_auth(Some(jwt.as_str().to_owned())).await;
                    let result = client.mutation(mutation, payload).await;
                    client.set_auth(None).await;
                    match result.map_err(|_| ProfileError::message(failure))? {
                        FunctionResult::Value(value) => Ok(value),
                        FunctionResult::ConvexError(error)
                            if is_exact_authority_rejection(&error.data) =>
                        {
                            Err(ProfileError::authority_rejected())
                        }
                        FunctionResult::ErrorMessage(_) | FunctionResult::ConvexError(_) => {
                            Err(ProfileError::message(failure))
                        }
                    }
                })
                .await
            });
        match attempt {
            Ok(result) => result,
            Err(_) => Err(ProfileError::message(failure)),
        }
    }
}

pub(crate) fn is_exact_authority_rejection(data: &Value) -> bool {
    let Value::Object(fields) = data else {
        return false;
    };
    fields.len() == 1
        && matches!(
            fields.get("code"),
            Some(Value::String(code)) if code == "authority-rejected"
        )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrepareResponse {
    expires_at: u64,
    touch_grass_id: String,
    signup_proof: String,
}

#[derive(Deserialize)]
struct SignInResponse {
    token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrepareRecoveryResponse {
    expires_at: u64,
    recovery_proof: String,
    touch_grass_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommitRecoveryResponse {
    active_mac_activated_at: u64,
    active_mac_generation: u64,
    auth_finalized: bool,
    display_name: String,
    touch_grass_id: String,
}

#[derive(Deserialize)]
struct ConvexTokenResponse {
    token: String,
}

impl ProfileTransport for HttpProfileTransport {
    fn pair_mac(
        &self,
        touch_grass_id: &str,
        installation_credential: &Secret,
        pairing_code: &Secret,
    ) -> Result<MacSession, ProfileError> {
        let result: MacSession = self.mac_request(
            CONNECT_MAC_PATH,
            serde_json::json!({
                "touchGrassId": touch_grass_id,
                "installationCredential": installation_credential.expose(),
                "pairingCode": pairing_code.expose(),
                "platform": ComputerPlatform::current(),
            }),
        )?;
        if result.touch_grass_id != touch_grass_id
            || !valid_touch_grass_id(&result.touch_grass_id)
            || !(2..=MAX_SAFE_INTEGER).contains(&result.active_mac_generation)
            || result.active_mac_activated_at > MAX_SAFE_INTEGER
            || OffsetDateTime::from_unix_timestamp_nanos(
                i128::from(result.active_mac_activated_at) * 1_000_000,
            )
            .is_err()
            || result.display_name.trim().is_empty()
            || result.display_name.chars().count() > 40
            || result.token.is_empty()
        {
            return Err(ProfileError::authority_rejected());
        }
        Ok(result)
    }

    fn create_mac_pairing(
        &self,
        session: &Secret,
        payload: BTreeMap<String, Value>,
    ) -> Result<(), ProfileError> {
        match self.mutate_profile(
            session,
            "tokenmaxxers:createMacPairing",
            payload,
            MAC_UNAVAILABLE,
        )? {
            Value::Null => Ok(()),
            _ => Err(ProfileError::message(MAC_UNAVAILABLE)),
        }
    }

    fn prepare(&self) -> Result<PreparedProfile, ProfileError> {
        let response = self
            .client
            .post(self.endpoint(PREPARE_PATH)?)
            .json(&serde_json::json!({}))
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .map_err(|_| ProfileError::message("Profile creation pending"))?
            .json::<PrepareResponse>()
            .map_err(|_| ProfileError::message("Profile creation pending"))?;
        Ok(PreparedProfile {
            expires_at_ms: response.expires_at,
            touch_grass_id: response.touch_grass_id,
            signup_proof: Secret::new(response.signup_proof),
        })
    }

    fn sign_up(
        &self,
        prepared: &PreparedProfile,
        recovery_key: &Secret,
        display_name: &str,
    ) -> Result<(), ProfileError> {
        let email = format!(
            "{}@profile.touchgrass.invalid",
            prepared.touch_grass_id.to_lowercase()
        );
        self.client
            .post(self.endpoint(SIGN_UP_PATH)?)
            .header(SIGNUP_PROOF_HEADER, prepared.signup_proof.expose())
            .json(&serde_json::json!({
                "email": email,
                "name": display_name,
                "password": recovery_key.expose(),
                "username": prepared.touch_grass_id,
            }))
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .map_err(|_| ProfileError::message("Profile creation pending"))?;
        Ok(())
    }

    fn sign_in(
        &self,
        touch_grass_id: &str,
        recovery_key: &Secret,
    ) -> Result<SignInOutcome, ProfileError> {
        let response = self
            .client
            .post(self.endpoint(SIGN_IN_PATH)?)
            .json(&serde_json::json!({
                "password": recovery_key.expose(),
                "username": touch_grass_id,
            }))
            .send()
            .map_err(|_| ProfileError::message("Profile creation pending"))?;
        if matches!(response.status().as_u16(), 400 | 401 | 403 | 404) {
            return Ok(SignInOutcome::NoAccount);
        }
        let response = response
            .error_for_status()
            .map_err(|_| ProfileError::message("Profile creation pending"))?
            .json::<SignInResponse>()
            .map_err(|_| ProfileError::message("Profile creation pending"))?;
        Ok(SignInOutcome::Authenticated(Secret::new(response.token)))
    }

    fn mac_session(&self, mac: &MacCredential) -> Result<Secret, ProfileError> {
        let response: SignInResponse = self.mac_request(MAC_SESSION_PATH, mac.payload())?;
        if response.token.is_empty() || response.token.len() > MAX_PROFILE_TOKEN_RESPONSE_BYTES {
            return Err(ProfileError::message("Mac authorization unavailable"));
        }
        Ok(Secret::new(response.token))
    }

    fn trusted_macs(
        &self,
        mac: &MacCredential,
        recovery_key: Option<&Secret>,
    ) -> Result<Vec<TrustedMac>, ProfileError> {
        #[derive(Deserialize)]
        struct MacList {
            macs: Vec<TrustedMac>,
        }

        let mut payload = mac.payload();
        payload["recoveryKey"] = recovery_key.map_or("", Secret::expose).into();
        let MacList { mut macs } = self.mac_request(MAC_LIST_PATH, payload)?;
        if macs.iter().filter(|mac| mac.current).count() != 1
            || macs.iter().any(|mac| {
                mac.generation == 0
                    || mac.generation > MAX_SAFE_INTEGER
                    || mac.activated_at > MAX_SAFE_INTEGER
                    || mac
                        .last_synced_at
                        .is_some_and(|time| time > MAX_SAFE_INTEGER)
                    || (mac.has_current_key && !mac.current)
            })
        {
            return Err(ProfileError::message("Mac list unavailable"));
        }
        // The server can return no platform or the value from before this request.
        // This computer knows its own platform.
        if let Some(mac) = macs.iter_mut().find(|mac| mac.current) {
            mac.platform = ComputerPlatform::current();
        }
        Ok(macs)
    }

    fn replace_recovery_key(
        &self,
        mac: &MacCredential,
        key: &Secret,
        revoke_generation: Option<u64>,
    ) -> Result<(), ProfileError> {
        #[derive(Deserialize)]
        struct Replacement {
            ok: bool,
        }

        let mut payload = mac.payload();
        payload["newRecoveryKey"] = key.expose().into();
        if let Some(generation) = revoke_generation {
            payload["revokeGeneration"] = generation.into();
        }
        let response: Replacement = self.mac_request(MAC_REPLACE_KEY_PATH, payload)?;
        response
            .ok
            .then_some(())
            .ok_or(ProfileError::message("Recovery Key unavailable"))
    }

    fn prepare_recovery(
        &self,
        touch_grass_id: &str,
        recovery_key: &Secret,
        replacement_recovery_key: &Secret,
        attempt_id: &Secret,
    ) -> Result<PreparedRecovery, ProfileError> {
        let response = self
            .client
            .post(self.endpoint(PREPARE_RECOVERY_PATH)?)
            .json(&serde_json::json!({
                "attemptId": attempt_id.expose(),
                "recoveryKey": recovery_key.expose(),
                "replacementRecoveryKey": replacement_recovery_key.expose(),
                "touchGrassId": touch_grass_id,
            }))
            .send()
            .map_err(|_| ProfileError::message("Profile recovery unavailable"))?;
        if matches!(response.status().as_u16(), 400 | 401 | 403 | 404 | 429) {
            return Err(ProfileError::message("Profile recovery unavailable"));
        }
        let response = response
            .error_for_status()
            .map_err(|_| ProfileError::message("Profile recovery unavailable"))?;
        let response = Self::decode_auth_response::<PrepareRecoveryResponse>(response)?;
        if response.recovery_proof.is_empty()
            || response.recovery_proof.len() > 1_024
            || response.expires_at <= unix_time_ms()?
            || response.expires_at > MAX_SAFE_INTEGER
        {
            return Err(ProfileError::message("Profile recovery unavailable"));
        }
        Ok(PreparedRecovery {
            state: RecoveryStage::Prepared,
            expires_at_ms: response.expires_at,
            recovery_proof: Secret::new(response.recovery_proof),
            touch_grass_id: response.touch_grass_id,
        })
    }

    fn commit_recovery(
        &self,
        prepared: &PreparedRecovery,
        current_recovery_key: &Secret,
        new_recovery_key: &Secret,
        installation_credential: &Secret,
    ) -> Result<CommittedRecovery, ProfileError> {
        let response = self
            .client
            .post(self.endpoint(COMMIT_RECOVERY_PATH)?)
            .json(&serde_json::json!({
                "currentRecoveryKey": current_recovery_key.expose(),
                "installationCredential": installation_credential.expose(),
                "newRecoveryKey": new_recovery_key.expose(),
                "recoveryProof": prepared.recovery_proof.expose(),
            }))
            .send()
            .map_err(|_| ProfileError::message("Profile recovery unavailable"))?;
        if matches!(response.status().as_u16(), 401 | 429)
            && response
                .headers()
                .get("x-touchgrass-commit")
                .is_some_and(|value| value == "rejected")
        {
            return Err(ProfileError {
                kind: ProfileErrorKind::CommitRejected,
                message: "Profile recovery unavailable",
            });
        }
        let response = response
            .error_for_status()
            .map_err(|_| ProfileError::message("Profile recovery unavailable"))?;
        let response = Self::decode_auth_response::<CommitRecoveryResponse>(response)?;
        if response.touch_grass_id != prepared.touch_grass_id
            || !valid_touch_grass_id(&response.touch_grass_id)
            || response.active_mac_generation < 2
            || response.active_mac_generation > MAX_SAFE_INTEGER
            || response.active_mac_activated_at > MAX_SAFE_INTEGER
            || OffsetDateTime::from_unix_timestamp_nanos(
                i128::from(response.active_mac_activated_at) * 1_000_000,
            )
            .is_err()
            || response.display_name.trim().is_empty()
            || response.display_name.chars().count() > 40
        {
            return Err(ProfileError::message("Profile recovery unavailable"));
        }
        Ok(CommittedRecovery {
            active_mac_activated_at: response.active_mac_activated_at,
            active_mac_generation: response.active_mac_generation,
            auth_finalized: response.auth_finalized,
            display_name: response.display_name,
            touch_grass_id: response.touch_grass_id,
        })
    }

    fn ensure_profile(
        &self,
        session: &Secret,
        display_name: &str,
        expected_touch_grass_id: &str,
        installation_credential: &Secret,
    ) -> Result<EnsuredProfileAuthority, ProfileError> {
        let result = self.mutate_profile(
            session,
            ENSURE_PROFILE_MUTATION,
            ensure_profile_mutation_payload(
                display_name.to_owned(),
                expected_touch_grass_id.to_owned(),
                installation_credential,
            ),
            "Profile creation pending",
        )?;
        ensured_profile_authority(&result).ok_or(ProfileError::message("Profile creation pending"))
    }

    fn update_display_name(
        &self,
        session: &Secret,
        display_name: &str,
    ) -> Result<(), ProfileError> {
        self.mutate_profile(
            session,
            UPDATE_DISPLAY_NAME_MUTATION,
            profile_mutation_payload(display_name.to_owned()),
            "Display Name update unavailable",
        )
        .map(drop)
    }
}

#[cfg(test)]
pub(crate) fn ready_test_coordinator() -> (String, ProfileCoordinator) {
    tests::ready_coordinator()
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        io::{Read, Write},
        net::TcpListener,
        path::PathBuf,
        process,
        sync::{
            Mutex,
            atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        },
        thread,
        time::{SystemTime, UNIX_EPOCH},
    };

    use crate::{
        lifecycle::{LaunchAtLoginState, ProfileProvisioningStatus, ProviderPresenceStatus},
        sanitized::NativeCore,
    };

    use super::*;

    static NEXT_DATABASE: AtomicU64 = AtomicU64::new(1);
    const ACTIVE_MAC_ACTIVATED_AT: u64 = 1_775_908_800_000;

    #[derive(Default)]
    struct FakeCustody {
        fail_delete: Mutex<Option<SecretKind>>,
        reads: AtomicUsize,
        values: Mutex<BTreeMap<SecretKind, Secret>>,
    }

    impl FakeCustody {
        fn contains(&self, kind: SecretKind) -> bool {
            self.values.lock().unwrap().contains_key(&kind)
        }

        fn fail_next_delete(&self, kind: SecretKind) {
            *self.fail_delete.lock().unwrap() = Some(kind);
        }

        fn private_values(&self) -> Vec<String> {
            self.values
                .lock()
                .unwrap()
                .values()
                .map(|value| value.expose().to_owned())
                .collect()
        }
    }

    impl SecretCustody for FakeCustody {
        fn delete(&self, kind: SecretKind) -> Result<(), ProfileError> {
            let mut fail_delete = self.fail_delete.lock().unwrap();
            if *fail_delete == Some(kind) {
                *fail_delete = None;
                return Err(ProfileError::message("secure custody unavailable"));
            }
            self.values.lock().unwrap().remove(&kind);
            Ok(())
        }

        fn read(&self, kind: SecretKind) -> Result<Option<Secret>, ProfileError> {
            self.reads.fetch_add(1, Ordering::Relaxed);
            Ok(self.values.lock().unwrap().get(&kind).cloned())
        }

        fn write(&self, kind: SecretKind, value: &Secret) -> Result<(), ProfileError> {
            if kind == SecretKind::ConvexJwt {
                return Err(ProfileError::message(
                    "memory-only credential cannot be stored",
                ));
            }
            self.values.lock().unwrap().insert(kind, value.clone());
            Ok(())
        }
    }

    struct FakeTransport {
        delayed_revoke_key: Mutex<Option<Secret>>,
        paired: AtomicBool,
        current_key: Mutex<Option<Secret>>,
        second_mac_revoked: AtomicBool,
        lose_key_response: AtomicBool,
        touch_grass_id: String,
        signup_proof: Secret,
        account_exists: AtomicBool,
        fail_next: AtomicBool,
        sign_in_count: AtomicUsize,
        exchange_count: AtomicUsize,
        fixed_profile_mutation: AtomicBool,
        fail_recovery_commit: AtomicBool,
        recovery_auth_finalized: AtomicBool,
        recovery_prepare_count: AtomicUsize,
        last_recovery_prepare_current: Mutex<Option<String>>,
        prepared_replacement_recovery_key: Mutex<Option<String>>,
        last_jwt: Mutex<Option<String>>,
        authority_touch_grass_id: Mutex<Option<String>>,
        private_sentinels: [Secret; 3],
    }

    impl FakeTransport {
        fn new() -> Self {
            let suffix = generate_secret(6)
                .unwrap()
                .chars()
                .map(|character| {
                    let index = character as usize % ID_ALPHABET.len();
                    ID_ALPHABET[index] as char
                })
                .collect::<String>();
            Self {
                delayed_revoke_key: Mutex::new(None),
                paired: AtomicBool::new(false),
                current_key: Mutex::new(None),
                second_mac_revoked: AtomicBool::new(false),
                lose_key_response: AtomicBool::new(false),
                touch_grass_id: format!("TG-{suffix}"),
                signup_proof: Secret::new(generate_secret(36).unwrap()),
                account_exists: AtomicBool::new(false),
                fail_next: AtomicBool::new(false),
                sign_in_count: AtomicUsize::new(0),
                exchange_count: AtomicUsize::new(0),
                fixed_profile_mutation: AtomicBool::new(false),
                fail_recovery_commit: AtomicBool::new(false),
                recovery_auth_finalized: AtomicBool::new(true),
                recovery_prepare_count: AtomicUsize::new(0),
                last_recovery_prepare_current: Mutex::new(None),
                prepared_replacement_recovery_key: Mutex::new(None),
                last_jwt: Mutex::new(None),
                authority_touch_grass_id: Mutex::new(None),
                private_sentinels: [
                    Secret::new(format!("COOKIE_SENTINEL_{}", generate_secret(18).unwrap())),
                    Secret::new(format!(
                        "PRIVATE_PATH_SENTINEL_{}",
                        generate_secret(18).unwrap()
                    )),
                    Secret::new(format!(
                        "RAW_RESPONSE_SENTINEL_{}",
                        generate_secret(18).unwrap()
                    )),
                ],
            }
        }

        fn touch_grass_id(&self) -> &str {
            &self.touch_grass_id
        }

        fn fail_next_attempt(&self) {
            self.fail_next.store(true, Ordering::SeqCst);
        }

        fn fail_next_recovery_commit(&self) {
            self.fail_recovery_commit.store(true, Ordering::SeqCst);
        }

        fn keep_recovery_auth_pending(&self) {
            self.recovery_auth_finalized.store(false, Ordering::SeqCst);
        }

        fn exchange_count(&self) -> usize {
            self.exchange_count.load(Ordering::SeqCst)
        }

        fn sign_in_count(&self) -> usize {
            self.sign_in_count.load(Ordering::SeqCst)
        }

        fn recovery_prepare_count(&self) -> usize {
            self.recovery_prepare_count.load(Ordering::SeqCst)
        }

        fn last_recovery_prepare_current(&self) -> Option<String> {
            self.last_recovery_prepare_current.lock().unwrap().clone()
        }

        fn used_fixed_profile_mutation(&self) -> bool {
            self.fixed_profile_mutation.load(Ordering::SeqCst)
        }

        fn return_authority_for(&self, touch_grass_id: &str) {
            *self.authority_touch_grass_id.lock().unwrap() = Some(touch_grass_id.to_owned());
        }

        fn private_values(&self) -> Vec<String> {
            self.private_sentinels
                .iter()
                .map(|value| value.expose().to_owned())
                .collect()
        }
    }

    impl ProfileTransport for FakeTransport {
        fn pair_mac(
            &self,
            id: &str,
            credential: &Secret,
            code: &Secret,
        ) -> Result<MacSession, ProfileError> {
            if credential.expose().len() != 52
                || id != self.touch_grass_id()
                || code.expose() != "X".repeat(24)
            {
                return Err(ProfileError::authority_rejected());
            }
            self.account_exists.store(true, Ordering::SeqCst);
            self.paired.store(true, Ordering::SeqCst);
            if self.fail_next.swap(false, Ordering::SeqCst) {
                return Err(ProfileError::message("request timed out"));
            }
            Ok(MacSession {
                active_mac_activated_at: ACTIVE_MAC_ACTIVATED_AT,
                active_mac_generation: 2,
                display_name: "Fabien".to_owned(),
                touch_grass_id: id.to_owned(),
                token: generate_secret(52)?,
            })
        }

        fn create_mac_pairing(
            &self,
            _session: &Secret,
            payload: BTreeMap<String, Value>,
        ) -> Result<(), ProfileError> {
            assert_eq!(payload.len(), 3);
            assert!(
                matches!(payload.get("pairingCode"), Some(Value::String(code)) if code.len() == 24)
            );
            assert!(
                matches!(payload.get("installationCredential"), Some(Value::String(credential)) if credential.len() == 52)
            );
            assert!(matches!(
                payload.get("activeMacGeneration"),
                Some(Value::Float64(1.0))
            ));
            Ok(())
        }

        fn prepare(&self) -> Result<PreparedProfile, ProfileError> {
            if self.fail_next.swap(false, Ordering::SeqCst) {
                return Err(ProfileError::message("Profile creation pending"));
            }
            Ok(PreparedProfile {
                expires_at_ms: u64::MAX,
                touch_grass_id: self.touch_grass_id.clone(),
                signup_proof: self.signup_proof.clone(),
            })
        }

        fn sign_up(
            &self,
            _prepared: &PreparedProfile,
            recovery_key: &Secret,
            _display_name: &str,
        ) -> Result<(), ProfileError> {
            *self.current_key.lock().unwrap() = Some(recovery_key.clone());
            self.account_exists.store(true, Ordering::SeqCst);
            Ok(())
        }

        fn sign_in(
            &self,
            _touch_grass_id: &str,
            _recovery_key: &Secret,
        ) -> Result<SignInOutcome, ProfileError> {
            self.sign_in_count.fetch_add(1, Ordering::SeqCst);
            Ok(if self.account_exists.load(Ordering::SeqCst) {
                SignInOutcome::Authenticated(Secret::new(generate_secret(42)?))
            } else {
                SignInOutcome::NoAccount
            })
        }

        fn mac_session(&self, mac: &MacCredential) -> Result<Secret, ProfileError> {
            self.sign_in_count.fetch_add(1, Ordering::SeqCst);
            if self.account_exists.load(Ordering::SeqCst)
                && mac.installation_credential.expose().len() == 52
            {
                Ok(Secret::new(generate_secret(42)?))
            } else {
                Err(ProfileError::authority_rejected())
            }
        }

        fn trusted_macs(
            &self,
            _mac: &MacCredential,
            recovery_key: Option<&Secret>,
        ) -> Result<Vec<TrustedMac>, ProfileError> {
            let current = self.current_key.lock().unwrap();
            let has_key = recovery_key.is_some()
                && recovery_key.map(Secret::expose) == current.as_ref().map(Secret::expose);
            let paired = self.paired.load(Ordering::SeqCst);
            let mut macs = vec![
                TrustedMac {
                    generation: 1,
                    platform: ComputerPlatform::Macos,
                    activated_at: ACTIVE_MAC_ACTIVATED_AT,
                    current: !paired,
                    last_synced_at: Some(ACTIVE_MAC_ACTIVATED_AT),
                    incomplete: false,
                    has_current_key: !paired && has_key,
                },
                TrustedMac {
                    generation: 2,
                    platform: ComputerPlatform::Linux,
                    activated_at: ACTIVE_MAC_ACTIVATED_AT + 1000,
                    current: paired,
                    has_current_key: paired && has_key,
                    last_synced_at: None,
                    incomplete: true,
                },
            ];
            if self.second_mac_revoked.load(Ordering::SeqCst) {
                macs.pop();
            }
            Ok(macs)
        }

        fn replace_recovery_key(
            &self,
            _mac: &MacCredential,
            key: &Secret,
            revoke_generation: Option<u64>,
        ) -> Result<(), ProfileError> {
            if revoke_generation == Some(2) && self.fail_next.swap(false, Ordering::SeqCst) {
                *self.delayed_revoke_key.lock().unwrap() = Some(key.clone());
                return Err(ProfileError::message("request timed out"));
            }
            if let Some(first) = self.delayed_revoke_key.lock().unwrap().take() {
                self.second_mac_revoked.store(true, Ordering::SeqCst);
                *self.current_key.lock().unwrap() = Some(first.clone());
                if revoke_generation == Some(2) && first.expose() == key.expose() {
                    return Ok(());
                }
            }
            if let Some(generation) = revoke_generation
                && (generation != 2 || self.second_mac_revoked.swap(true, Ordering::SeqCst))
            {
                return Err(ProfileError::authority_rejected());
            }
            *self.current_key.lock().unwrap() = Some(key.clone());
            if self.lose_key_response.swap(false, Ordering::SeqCst) {
                return Err(ProfileError::message("response unavailable"));
            }
            Ok(())
        }

        fn prepare_recovery(
            &self,
            _touch_grass_id: &str,
            recovery_key: &Secret,
            replacement_recovery_key: &Secret,
            _attempt_id: &Secret,
        ) -> Result<PreparedRecovery, ProfileError> {
            self.recovery_prepare_count.fetch_add(1, Ordering::SeqCst);
            *self.last_recovery_prepare_current.lock().unwrap() =
                Some(recovery_key.expose().to_owned());
            *self.prepared_replacement_recovery_key.lock().unwrap() =
                Some(replacement_recovery_key.expose().to_owned());
            Ok(PreparedRecovery {
                state: RecoveryStage::Prepared,
                expires_at_ms: u64::MAX,
                recovery_proof: Secret::new(generate_secret(64)?),
                touch_grass_id: self.touch_grass_id.clone(),
            })
        }

        fn commit_recovery(
            &self,
            prepared: &PreparedRecovery,
            _current_recovery_key: &Secret,
            new_recovery_key: &Secret,
            _installation_credential: &Secret,
        ) -> Result<CommittedRecovery, ProfileError> {
            if self.fail_recovery_commit.swap(false, Ordering::SeqCst) {
                return Err(ProfileError::message("Profile recovery unavailable"));
            }
            if self
                .prepared_replacement_recovery_key
                .lock()
                .unwrap()
                .as_deref()
                != Some(new_recovery_key.expose())
            {
                return Err(ProfileError::message("Profile recovery unavailable"));
            }
            Ok(CommittedRecovery {
                active_mac_activated_at: ACTIVE_MAC_ACTIVATED_AT + 1_000,
                active_mac_generation: 2,
                auth_finalized: self.recovery_auth_finalized.load(Ordering::SeqCst),
                display_name: "Fabien".to_owned(),
                touch_grass_id: prepared.touch_grass_id.clone(),
            })
        }

        fn ensure_profile(
            &self,
            _session: &Secret,
            _display_name: &str,
            expected_touch_grass_id: &str,
            installation_credential: &Secret,
        ) -> Result<EnsuredProfileAuthority, ProfileError> {
            if installation_credential.expose().len() != 52 {
                return Err(ProfileError::message("Active Mac authority unavailable"));
            }
            self.exchange_count.fetch_add(1, Ordering::SeqCst);
            let jwt = Secret::new(generate_secret(44)?);
            *self.last_jwt.lock().unwrap() = Some(jwt.expose().to_owned());
            self.fixed_profile_mutation.store(true, Ordering::SeqCst);
            drop(jwt);
            let touch_grass_id = self
                .authority_touch_grass_id
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_else(|| self.touch_grass_id.clone());
            if touch_grass_id != expected_touch_grass_id {
                return Err(ProfileError::authority_rejected());
            }
            Ok(EnsuredProfileAuthority {
                active_mac_activated_at: ACTIVE_MAC_ACTIVATED_AT,
                active_mac_generation: if self.paired.load(Ordering::SeqCst) {
                    2
                } else {
                    1
                },
                touch_grass_id,
            })
        }

        fn update_display_name(
            &self,
            _session: &Secret,
            _display_name: &str,
        ) -> Result<(), ProfileError> {
            self.exchange_count.fetch_add(1, Ordering::SeqCst);
            let jwt = Secret::new(generate_secret(44)?);
            *self.last_jwt.lock().unwrap() = Some(jwt.expose().to_owned());
            drop(jwt);
            Ok(())
        }
    }

    struct TestDatabase(PathBuf);

    impl TestDatabase {
        fn new() -> Self {
            let timestamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            Self(std::env::temp_dir().join(format!(
                "touchgrassbar-profile-{}-{timestamp}-{}.sqlite3",
                process::id(),
                NEXT_DATABASE.fetch_add(1, Ordering::Relaxed)
            )))
        }
    }

    impl Drop for TestDatabase {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
            let _ = fs::remove_file(self.0.with_extension("sqlite3-shm"));
            let _ = fs::remove_file(self.0.with_extension("sqlite3-wal"));
        }
    }

    struct ProfileFixture {
        _database: TestDatabase,
        lifecycle: DesktopLifecycle,
        custody: Arc<FakeCustody>,
        transport: Arc<FakeTransport>,
        coordinator: ProfileCoordinator,
    }

    impl ProfileFixture {
        fn new() -> Self {
            let database = TestDatabase::new();
            let lifecycle = DesktopLifecycle::open(&database.0).unwrap();
            let custody = Arc::new(FakeCustody::default());
            let transport = Arc::new(FakeTransport::new());
            let coordinator =
                ProfileCoordinator::new(lifecycle.clone(), custody.clone(), transport.clone());
            Self {
                _database: database,
                lifecycle,
                custody,
                transport,
                coordinator,
            }
        }

        fn complete_bootstrap(&self) {
            self.lifecycle.complete_bootstrap("Fabien").unwrap();
        }

        fn public_boundaries(&self) -> Vec<String> {
            let core = NativeCore::no_io_unavailable();
            core.set_profile_outcome(self.lifecycle.sanitized_profile_outcome())
                .unwrap();
            vec![
                serde_json::to_string(&core.panel_state().unwrap()).unwrap(),
                serde_json::to_string(&self.lifecycle.bootstrap_state("1.2.3")).unwrap(),
                serde_json::to_string(
                    &self
                        .lifecycle
                        .settings_state(LaunchAtLoginState::Unavailable),
                )
                .unwrap(),
                serde_json::Value::from(Value::Object(profile_mutation_payload(
                    "Fabien".to_owned(),
                )))
                .to_string(),
                crate::profile_attempt_metric(&Result::<(), ProfileError>::Err(
                    ProfileError::message("cookie credential private path raw response"),
                ))
                .to_owned(),
            ]
        }

        fn assert_public_boundary_is_sanitized(&self, boundary: &str) {
            let normalized = boundary.to_lowercase();
            for prohibited in [
                "\"recoverykey\":",
                "password",
                "cookie",
                "credential",
                "session",
                "signup_proof",
                "rawresponse",
                "privatepath",
            ] {
                assert!(!normalized.contains(prohibited), "public {prohibited}");
            }
            let mut private_values = self.custody.private_values();
            private_values.push(self.transport.signup_proof.expose().to_owned());
            private_values.extend(self.transport.private_values());
            if let Some(jwt) = self.transport.last_jwt.lock().unwrap().clone() {
                private_values.push(jwt);
            }
            for value in private_values {
                assert!(!boundary.contains(&value), "public secret value");
            }
        }
    }

    pub(super) fn ready_coordinator() -> (String, ProfileCoordinator) {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        fixture
            .coordinator
            .retry_pending()
            .expect("create ready test Profile");
        (
            fixture.transport.touch_grass_id().to_owned(),
            fixture.coordinator,
        )
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn settings_never_prompts_when_the_wallet_locks_between_reads() {
        let status = LinuxSecretService::StatusOnly;
        status
            .ensure_access(false, || panic!("unexpected prompt"))
            .unwrap();
        let error = status
            .ensure_access(true, || panic!("unexpected prompt"))
            .unwrap_err();
        assert!(matches!(error, dbus_secret_service::Error::Locked));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn dismissing_the_wallet_prompt_returns_a_distinct_pairing_failure() {
        let error = LinuxSecretService::Interactive
            .ensure_access(true, || Err(dbus_secret_service::Error::Prompt))
            .unwrap_err();
        assert!(matches!(
            LinuxSecretService::unavailable(error).pairing_failure(),
            MacResult::WalletUnavailable
        ));
        assert!(matches!(
            ProfileError::message(MAC_UNAVAILABLE).pairing_failure(),
            MacResult::Unavailable
        ));
    }

    /// Run this test on a private session bus with no stored collection.
    #[test]
    #[ignore = "needs a disposable Secret Service"]
    #[cfg(target_os = "linux")]
    fn secret_service_with_no_stored_collection_has_no_secrets() {
        let custody = LinuxSecretService::Interactive;
        let kind = SecretKind::InstallationCredential;
        assert!(
            visible_recovery_key(&LinuxSecretService::StatusOnly)
                .unwrap()
                .is_none()
        );
        assert!(custody.read(kind).unwrap().is_none());
        custody.delete(kind).unwrap();
    }

    /// Run this test on a private session bus. It writes to the Secret Service.
    #[test]
    #[ignore = "needs a disposable Secret Service"]
    #[cfg(target_os = "linux")]
    fn secret_service_keeps_replaces_and_deletes_a_secret() {
        let custody = LinuxSecretService::Interactive;
        let kind = SecretKind::InstallationCredential;
        assert!(custody.read(kind).unwrap().is_none());
        custody.delete(kind).unwrap();
        for value in ["first", "second"] {
            custody.write(kind, &Secret::new(value.to_owned())).unwrap();
            assert_eq!(custody.read(kind).unwrap().unwrap().expose(), value);
        }
        custody.delete(kind).unwrap();
        assert!(custody.read(kind).unwrap().is_none());
    }

    #[test]
    fn pairing_preserves_the_existing_profile_and_refreshes_without_a_recovery_key() {
        let fixture = ProfileFixture::new();
        let id = fixture.transport.touch_grass_id();
        let code = Secret::new("X".repeat(24));
        assert!(
            fixture
                .coordinator
                .connect_mac(id, &Secret::new("Y".repeat(24)))
                .is_err()
        );
        assert!(fixture.lifecycle.should_show_bootstrap());
        let outcome = fixture.coordinator.connect_mac(id, &code).unwrap();
        assert_eq!(outcome.activation.generation, 2);
        assert!(fixture.lifecycle.bootstrap_completion_ready());
        assert_eq!(
            fixture.lifecycle.ready_touch_grass_id().as_deref(),
            Some(id)
        );
        assert!(!fixture.custody.contains(SecretKind::RecoveryKey));
        let initial = fixture
            .coordinator
            .active_sync_credentials()
            .unwrap()
            .unwrap();
        let restart = ProfileCoordinator::new(
            fixture.lifecycle.clone(),
            fixture.custody.clone(),
            fixture.transport.clone(),
        );
        let session = restart
            .refresh_active_sync_session(&initial.session)
            .unwrap()
            .unwrap();
        assert_ne!(session.expose(), initial.session.expose());
        assert_eq!(fixture.transport.sign_in_count(), 1);
        let resumed = restart.active_sync_credentials().unwrap().unwrap();
        assert_eq!(resumed.active_mac_generation, 2);
        assert_eq!(
            resumed.installation_credential.expose(),
            initial.installation_credential.expose()
        );
        assert!(restart.connect_mac("TG-ZZZZ22", &code).is_err());
        assert_eq!(
            fixture.lifecycle.ready_touch_grass_id().as_deref(),
            Some(id)
        );
        for boundary in fixture.public_boundaries() {
            fixture.assert_public_boundary_is_sanitized(&boundary);
            assert!(!boundary.contains(code.expose()));
        }
    }

    #[test]
    fn interrupted_pairing_reuses_the_installation_and_can_replace_a_lost_key() {
        let fixture = ProfileFixture::new();
        let id = fixture.transport.touch_grass_id();
        let code = Secret::new("X".repeat(24));
        fixture.transport.fail_next_attempt();
        assert!(fixture.coordinator.connect_mac(id, &code).is_err());
        assert!(fixture.lifecycle.should_show_bootstrap());
        let installation = fixture
            .custody
            .read(SecretKind::InstallationCredential)
            .unwrap()
            .unwrap();

        let restart = ProfileCoordinator::new(
            fixture.lifecycle.clone(),
            fixture.custody.clone(),
            fixture.transport.clone(),
        );
        let paired = restart.connect_mac(id, &code).unwrap();
        assert_eq!(paired.activation.generation, 2);
        let credentials = restart.active_sync_credentials().unwrap().unwrap();
        assert!(credentials.installation_credential.expose() == installation.expose());
        fixture
            .lifecycle
            .request_settings_section(crate::lifecycle::SettingsSection::Profile);
        let auth = fixture.lifecycle.authorize_profile_settings().unwrap();
        assert!(restart.recovery_key(auth).is_err());
        restart.replace_recovery_key(auth).unwrap();
        assert!(restart.recovery_key(auth).is_ok());
        let macs = restart.trusted_macs(auth).unwrap();
        assert_eq!(macs.len(), 2);
        assert!(
            macs.iter()
                .any(|mac| mac.current && mac.generation == 2 && mac.has_current_key)
        );
    }

    #[test]
    fn mac_management_requires_the_current_profile_settings_and_keeps_custody_private() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        fixture.coordinator.retry_pending().unwrap();
        fixture
            .lifecycle
            .request_settings_section(crate::lifecycle::SettingsSection::Profile);
        let auth = fixture.lifecycle.authorize_profile_settings().unwrap();
        let MacResult::Pair { pairing_code } = fixture
            .coordinator
            .manage_macs(auth, MacOperation::Pair)
            .unwrap()
        else {
            panic!("expected a pairing code");
        };
        assert_eq!(pairing_code.len(), 24);
        for boundary in fixture.public_boundaries() {
            assert!(!boundary.contains(&pairing_code));
        }
        fixture
            .lifecycle
            .request_settings_section(crate::lifecycle::SettingsSection::General);
        assert!(
            fixture
                .coordinator
                .manage_macs(auth, MacOperation::Pair)
                .is_err()
        );
    }

    #[test]
    fn recovery_key_suffix_is_limited_to_the_real_final_characters() {
        let key = Secret::new("not-a-secret".to_owned());

        let suffix = recovery_key_suffix(&key);

        assert_eq!(suffix, "ret");
        assert_eq!(suffix.chars().count(), 3);
        assert!(key.expose().ends_with(&suffix));
    }

    #[test]
    fn ensure_profile_payload_proves_the_expected_profile() {
        let installation_credential = Secret::new("A".repeat(52));

        let payload = ensure_profile_mutation_payload(
            "Fabien".to_owned(),
            "TG-234567".to_owned(),
            &installation_credential,
        );

        assert_eq!(
            payload.keys().map(String::as_str).collect::<Vec<_>>(),
            vec![
                "displayName",
                "expectedTouchGrassId",
                "installationCredential"
            ]
        );
        assert_eq!(
            payload.get("expectedTouchGrassId"),
            Some(&Value::String("TG-234567".to_owned()))
        );
    }

    #[test]
    fn ensured_profile_authority_requires_a_safe_activation_time() {
        let response = |active_mac_activated_at| {
            Value::Object(BTreeMap::from([
                ("activeMacActivatedAt".to_owned(), active_mac_activated_at),
                ("activeMacGeneration".to_owned(), Value::Float64(2.0)),
                (
                    "touchGrassId".to_owned(),
                    Value::String("TG-234567".to_owned()),
                ),
            ]))
        };

        let authority =
            ensured_profile_authority(&response(Value::Float64(ACTIVE_MAC_ACTIVATED_AT as f64)))
                .expect("valid authority");
        assert_eq!(authority.active_mac_activated_at, ACTIVE_MAC_ACTIVATED_AT);
        assert_eq!(authority.active_mac_generation, 2);

        for invalid in [
            Value::Float64(-1.0),
            Value::Float64(1.5),
            Value::Float64(MAX_SAFE_INTEGER as f64 + 2.0),
            Value::String(ACTIVE_MAC_ACTIVATED_AT.to_string()),
        ] {
            assert!(ensured_profile_authority(&response(invalid)).is_none());
        }
    }

    #[test]
    fn prepare_sends_json_to_the_better_auth_http_route() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 4096];
            let request_length = stream.read(&mut request).unwrap();
            let request = String::from_utf8_lossy(&request[..request_length]);
            let sends_json = request
                .to_ascii_lowercase()
                .contains("content-type: application/json");
            let (status, body) = if sends_json {
                (
                    "200 OK",
                    r#"{"expiresAt":4102444800000,"touchGrassId":"TG-234567","signupProof":"proof"}"#,
                )
            } else {
                ("415 Unsupported Media Type", r#"{"error":"json required"}"#)
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let auth_site_url = Box::leak(format!("http://{address}").into_boxed_str());
        let transport = HttpProfileTransport {
            auth_site_url: Some(auth_site_url),
            convex_url: None,
            client: crate::native_https_client(),
        };

        let prepared = transport.prepare().expect("prepare JSON request");
        server.join().unwrap();

        assert_eq!(prepared.touch_grass_id, "TG-234567");
    }

    #[test]
    fn only_a_new_mac_generation_can_pair_and_renew_without_a_key() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            for (path, body) in [
                (
                    "/api/auth/touchgrass/mac",
                    r#"{"touchGrassId":"TG-234567","activeMacGeneration":1,"activeMacActivatedAt":10,"displayName":"Owner","token":"first"}"#,
                ),
                (
                    "/api/auth/touchgrass/mac",
                    r#"{"touchGrassId":"TG-234567","activeMacGeneration":3,"activeMacActivatedAt":20,"displayName":"Owner","token":"paired"}"#,
                ),
                ("/api/auth/touchgrass/mac/session", r#"{"token":"renewed"}"#),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0_u8; 4096];
                let length = stream.read(&mut request).unwrap();
                let request = String::from_utf8_lossy(&request[..length]);
                assert!(request.starts_with(&format!("POST {path} ")));
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let transport = HttpProfileTransport {
            auth_site_url: Some(Box::leak(format!("http://{address}").into_boxed_str())),
            convex_url: None,
            client: crate::native_https_client(),
        };
        let mac = MacCredential {
            touch_grass_id: "TG-234567".to_owned(),
            installation_credential: Secret::new("A".repeat(52)),
        };
        let code = Secret::new("X".repeat(24));
        let pair = || transport.pair_mac(&mac.touch_grass_id, &mac.installation_credential, &code);
        assert!(pair().is_err());
        assert_eq!(pair().unwrap().active_mac_generation, 3);
        assert_eq!(transport.mac_session(&mac).unwrap().expose(), "renewed");
        server.join().unwrap();
    }

    #[test]
    fn the_computer_list_accepts_missing_and_new_platforms() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 4096];
            let length = stream.read(&mut request).unwrap();
            let request = String::from_utf8_lossy(&request[..length]);
            assert!(request.contains(&format!(r#""platform":"{}""#, std::env::consts::OS)));
            let mac = |generation: u64, current: bool, platform: &str| {
                format!(
                    r#"{{"generation":{generation},"activatedAt":10,"current":{current},"hasCurrentKey":false,"lastSyncedAt":null,"incomplete":false{platform}}}"#
                )
            };
            let body = format!(
                r#"{{"macs":[{},{},{},{}]}}"#,
                mac(1, false, ""),
                mac(2, true, ""),
                mac(3, false, r#","platform":"linux""#),
                mac(4, false, r#","platform":"new-system""#),
            );
            write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let transport = HttpProfileTransport {
            auth_site_url: Some(Box::leak(format!("http://{address}").into_boxed_str())),
            convex_url: None,
            client: crate::native_https_client(),
        };
        let mac = MacCredential {
            touch_grass_id: "TG-234567".to_owned(),
            installation_credential: Secret::new("A".repeat(52)),
        };
        let platforms = transport
            .trusted_macs(&mac, None)
            .unwrap()
            .iter()
            .map(|mac| mac.platform)
            .collect::<Vec<_>>();
        server.join().unwrap();
        assert_eq!(
            platforms,
            [
                ComputerPlatform::Unknown,
                ComputerPlatform::current(),
                ComputerPlatform::Linux,
                ComputerPlatform::Unknown,
            ]
        );
    }

    #[test]
    fn rejected_live_session_is_a_typed_authority_failure() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request).unwrap();
            write!(
                stream,
                "HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
            )
            .unwrap();
        });
        let auth_site_url = Box::leak(format!("http://{address}").into_boxed_str());
        let transport = HttpProfileTransport {
            auth_site_url: Some(auth_site_url),
            convex_url: Some("http://127.0.0.1:1"),
            client: crate::native_https_client(),
        };

        let result =
            transport.fetch_convex_token(&Secret::new("rejected-session".to_owned()), "pending");
        server.join().unwrap();
        let Err(error) = result else {
            panic!("a rejected session must not return a token");
        };

        assert!(error.is_authority_rejected());
    }

    #[test]
    fn only_exact_structured_profile_rejection_is_authoritative() {
        let exact = Value::Object(BTreeMap::from([(
            "code".to_owned(),
            Value::String("authority-rejected".to_owned()),
        )]));
        let with_detail = Value::Object(BTreeMap::from([
            (
                "code".to_owned(),
                Value::String("authority-rejected".to_owned()),
            ),
            (
                "detail".to_owned(),
                Value::String("private-response".to_owned()),
            ),
        ]));

        assert!(is_exact_authority_rejection(&exact));
        assert!(!is_exact_authority_rejection(&with_detail));
        assert!(!is_exact_authority_rejection(&Value::String(
            "authority-rejected".to_owned()
        )));
        assert!(!ProfileError::message(AUTHORITY_REJECTED_MESSAGE).is_authority_rejected());
    }

    #[test]
    fn custody_keeps_profile_secrets_in_separate_non_sync_items() {
        let policies = [
            keychain_policy(SecretKind::RecoveryKey),
            keychain_policy(SecretKind::BetterAuthSession),
            keychain_policy(SecretKind::InstallationCredential),
        ];

        assert_eq!(policies.map(|policy| policy.synchronized), [false; 3]);
        assert_ne!(policies[0].account, policies[1].account);
        assert_ne!(policies[1].account, policies[2].account);
        assert_eq!(
            policies[0].accessibility,
            Accessibility::WhenUnlockedThisDeviceOnly
        );
        assert_eq!(
            policies[1].accessibility,
            Accessibility::AfterFirstUnlockThisDeviceOnly
        );
    }

    #[test]
    fn development_custody_uses_one_isolated_data_protection_service() {
        let development = keychain_configuration(Some("app.touchgrass.bar.dev.wexample"));
        let production = keychain_configuration(None);

        assert_eq!(development.service, "app.touchgrass.bar.dev.wexample");
        assert_eq!(production.service, KEYCHAIN_SERVICE);
    }

    #[test]
    fn creation_does_not_disclose_and_settings_reveal_is_authorized() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        let outcome = fixture.coordinator.retry_pending().unwrap();
        assert!(matches!(
            outcome,
            Some(ProfileProvisioningOutcome {
                profile: SanitizedProfileOutcome::Ready { .. },
                ..
            })
        ));

        let state = fixture
            .lifecycle
            .settings_state(LaunchAtLoginState::Unavailable);
        let serialized = serde_json::to_string(&state).unwrap();
        assert_eq!(
            state.touch_grass_id.as_deref(),
            Some(fixture.transport.touch_grass_id())
        );

        fixture
            .lifecycle
            .request_settings_section(crate::lifecycle::SettingsSection::Profile);
        let authorization = fixture
            .lifecycle
            .authorize_profile_settings()
            .expect("Profile Settings authorization");

        let revealed = fixture.coordinator.recovery_key(authorization).unwrap();
        assert!(!revealed.expose().is_empty());
        assert!(!serialized.contains(revealed.expose()));

        fixture
            .lifecycle
            .request_settings_section(crate::lifecycle::SettingsSection::General);
        assert!(fixture.coordinator.recovery_key(authorization).is_err());
    }

    #[test]
    fn only_profile_settings_can_list_macs_and_check_the_saved_key() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        fixture.coordinator.retry_pending().unwrap();
        fixture
            .lifecycle
            .request_settings_section(crate::lifecycle::SettingsSection::Profile);
        let authorization = fixture.lifecycle.authorize_profile_settings().unwrap();
        let macs = fixture.coordinator.trusted_macs(authorization).unwrap();
        assert_eq!(macs.len(), 2);
        assert!(macs[0].current && macs[0].has_current_key);
        assert!(!macs[1].current && !macs[1].has_current_key);
        let response = serde_json::to_value(&macs).unwrap();
        assert_eq!(response[0]["lastSyncedAt"], ACTIVE_MAC_ACTIVATED_AT);
        assert_eq!(response[0]["incomplete"], false);
        assert_eq!(
            response[1].get("lastSyncedAt"),
            Some(&serde_json::Value::Null)
        );
        assert_eq!(response[1]["incomplete"], true);
        fixture.assert_public_boundary_is_sanitized(&serde_json::to_string(&macs).unwrap());
        fixture.custody.delete(SecretKind::RecoveryKey).unwrap();
        assert!(!fixture.coordinator.trusted_macs(authorization).unwrap()[0].has_current_key);
        fixture
            .lifecycle
            .request_settings_section(crate::lifecycle::SettingsSection::General);
        assert!(fixture.coordinator.trusted_macs(authorization).is_err());
    }

    #[test]
    fn a_restart_hides_the_previous_key_until_the_mac_list_confirms_the_replacement() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        fixture.coordinator.retry_pending().unwrap();
        fixture
            .lifecycle
            .request_settings_section(crate::lifecycle::SettingsSection::Profile);
        let authorization = fixture.lifecycle.authorize_profile_settings().unwrap();
        let previous = fixture.coordinator.recovery_key(authorization).unwrap();
        fixture
            .transport
            .lose_key_response
            .store(true, Ordering::SeqCst);
        assert!(
            fixture
                .coordinator
                .replace_recovery_key(authorization)
                .is_err()
        );
        let restarted = ProfileCoordinator::new(
            fixture.lifecycle.clone(),
            fixture.custody.clone(),
            fixture.transport.clone(),
        );
        assert!(restarted.recovery_key(authorization).is_err());
        assert!(restarted.trusted_macs(authorization).unwrap()[0].has_current_key);
        assert!(restarted.recovery_key(authorization).unwrap().expose() != previous.expose());
    }

    #[test]
    fn a_later_rotation_on_another_mac_keeps_a_superseded_key_hidden() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        fixture.coordinator.retry_pending().unwrap();
        fixture
            .lifecycle
            .request_settings_section(crate::lifecycle::SettingsSection::Profile);
        let authorization = fixture.lifecycle.authorize_profile_settings().unwrap();
        fixture
            .transport
            .lose_key_response
            .store(true, Ordering::SeqCst);
        assert!(
            fixture
                .coordinator
                .replace_recovery_key(authorization)
                .is_err()
        );
        let superseded = fixture
            .transport
            .current_key
            .lock()
            .unwrap()
            .replace(Secret::new("K".repeat(48)))
            .unwrap();
        assert!(!fixture.coordinator.trusted_macs(authorization).unwrap()[0].has_current_key);
        assert!(fixture.coordinator.recovery_key(authorization).is_err());
        fixture
            .coordinator
            .replace_recovery_key(authorization)
            .unwrap();
        let current = fixture.coordinator.recovery_key(authorization).unwrap();
        assert!(current.expose() != superseded.expose());
    }

    #[test]
    fn revocation_reuses_the_staged_key_when_the_first_request_finishes_during_a_retry() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        fixture.coordinator.retry_pending().unwrap();
        fixture
            .lifecycle
            .request_settings_section(crate::lifecycle::SettingsSection::Profile);
        let authorization = fixture.lifecycle.authorize_profile_settings().unwrap();
        fixture.transport.fail_next_attempt();
        assert!(fixture.coordinator.revoke_mac(authorization, 2).is_err());
        let restarted = ProfileCoordinator::new(
            fixture.lifecycle.clone(),
            fixture.custody.clone(),
            fixture.transport.clone(),
        );
        restarted.revoke_mac(authorization, 2).unwrap();
        let macs = restarted.trusted_macs(authorization).unwrap();
        assert_eq!(macs.len(), 1);
        assert!(macs[0].current && macs[0].has_current_key);
    }

    #[test]
    fn a_trusted_mac_can_replace_a_lost_key_and_resume_an_interrupted_revocation() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        fixture.coordinator.retry_pending().unwrap();
        fixture
            .lifecycle
            .request_settings_section(crate::lifecycle::SettingsSection::Profile);
        let authorization = fixture.lifecycle.authorize_profile_settings().unwrap();
        fixture.custody.delete(SecretKind::RecoveryKey).unwrap();
        fixture
            .coordinator
            .replace_recovery_key(authorization)
            .unwrap();
        let first = fixture.coordinator.recovery_key(authorization).unwrap();
        assert_eq!(first.expose().len(), 48);
        assert_eq!(
            fixture
                .coordinator
                .trusted_macs(authorization)
                .unwrap()
                .len(),
            2
        );

        fixture
            .transport
            .lose_key_response
            .store(true, Ordering::SeqCst);
        assert!(fixture.coordinator.revoke_mac(authorization, 2).is_err());
        let restarted = ProfileCoordinator::new(
            fixture.lifecycle.clone(),
            fixture.custody.clone(),
            fixture.transport.clone(),
        );
        restarted.revoke_mac(authorization, 2).unwrap();
        let second = restarted.recovery_key(authorization).unwrap();
        assert!(first.expose() != second.expose());
        let macs = restarted.trusted_macs(authorization).unwrap();
        assert_eq!(macs.len(), 1);
        assert!(macs[0].current && macs[0].has_current_key);
        assert!(restarted.active_sync_credentials().unwrap().is_some());
        assert!(restarted.revoke_mac(authorization, 1).is_err());
        assert!(restarted.trusted_macs(authorization).unwrap()[0].has_current_key);
        assert!(second.expose() == restarted.recovery_key(authorization).unwrap().expose());
        for boundary in fixture.public_boundaries() {
            fixture.assert_public_boundary_is_sanitized(&boundary);
            assert!(!boundary.contains(first.expose()));
        }
    }

    #[test]
    fn session_exchange_keeps_the_convex_jwt_in_memory() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        fixture.coordinator.retry_pending().unwrap();

        assert_eq!(fixture.transport.exchange_count(), 1);
        assert!(!fixture.custody.contains(SecretKind::ConvexJwt));
        assert!(fixture.transport.used_fixed_profile_mutation());
    }

    #[test]
    fn ready_profile_exposes_only_current_in_memory_sync_authority() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        fixture.coordinator.retry_pending().unwrap();

        let first = fixture
            .coordinator
            .active_sync_credentials()
            .unwrap()
            .unwrap();
        let second = fixture
            .coordinator
            .active_sync_credentials()
            .unwrap()
            .unwrap();

        assert_eq!(first.active_mac_generation, 1);
        assert_eq!(second.active_mac_generation, 1);
        assert_eq!(first.active_mac_activated_at, ACTIVE_MAC_ACTIVATED_AT);
        assert_eq!(second.active_mac_activated_at, ACTIVE_MAC_ACTIVATED_AT);
        assert_eq!(first.installation_credential.expose().len(), 52);
        assert!(!first.session.expose().is_empty());
        assert_eq!(fixture.transport.exchange_count(), 1);
        assert!(!fixture.custody.contains(SecretKind::ConvexJwt));
    }

    #[test]
    fn matching_diagnostic_reporter_skips_registration_keychain_reads() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        fixture.coordinator.retry_pending().unwrap();
        let profile = fixture.transport.touch_grass_id();
        let reads = || fixture.custody.reads.load(Ordering::Relaxed);
        let before = reads();
        for _ in 0..360 {
            assert!(
                fixture
                    .coordinator
                    .diagnostic_registration_if_needed(Some((profile, 1)))
                    .is_none()
            );
        }
        assert_eq!(reads(), before);

        for registered in [None, Some((profile, 2)), Some(("another-profile", 1))] {
            let before = reads();
            let (id, credentials) = fixture
                .coordinator
                .diagnostic_registration_if_needed(registered)
                .unwrap();
            assert_eq!(id, profile);
            assert_eq!(credentials.active_mac_generation, 1);
            assert_eq!(reads() - before, 3);
        }
    }

    #[test]
    fn diagnostic_registration_reads_verified_authority_without_network_and_pauses_for_recovery() {
        let fixture = ProfileFixture::new();
        assert!(
            fixture
                .coordinator
                .diagnostic_registration_if_needed(None)
                .is_none()
        );
        fixture.complete_bootstrap();
        fixture.coordinator.retry_pending().unwrap();
        let exchanges = fixture.transport.exchange_count();
        let sign_ins = fixture.transport.sign_in_count();
        let (profile, credentials) = fixture
            .coordinator
            .diagnostic_registration_if_needed(None)
            .unwrap();
        assert_eq!(profile, fixture.transport.touch_grass_id());
        assert_eq!(credentials.active_mac_generation, 1);
        assert_eq!(fixture.transport.exchange_count(), exchanges);
        assert_eq!(fixture.transport.sign_in_count(), sign_ins);
        fixture
            .custody
            .write(
                SecretKind::RecoveryPreparation,
                &Secret::new("pending-recovery".into()),
            )
            .unwrap();
        assert!(
            fixture
                .coordinator
                .diagnostic_registration_if_needed(None)
                .is_none()
        );
        assert_eq!(fixture.transport.exchange_count(), exchanges);
        assert_eq!(fixture.transport.sign_in_count(), sign_ins);
    }

    #[test]
    fn profile_bound_sync_authority_rejects_another_profile() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        fixture.coordinator.retry_pending().unwrap();
        let profile_key = fixture.transport.touch_grass_id();
        let other_profile_key = if profile_key == "TG-234567" {
            "TG-234568"
        } else {
            "TG-234567"
        };

        let credentials = fixture
            .coordinator
            .active_sync_credentials_for(profile_key)
            .unwrap()
            .expect("matching Profile authority");
        let sign_ins_before_mismatch = fixture.transport.sign_in_count();
        assert!(
            fixture
                .coordinator
                .active_sync_credentials_for(other_profile_key)
                .unwrap()
                .is_none()
        );
        assert!(
            fixture
                .coordinator
                .refresh_active_sync_session_for(&credentials.session, other_profile_key)
                .unwrap()
                .is_none()
        );
        assert_eq!(fixture.transport.sign_in_count(), sign_ins_before_mismatch);
        assert_eq!(fixture.transport.exchange_count(), 1);
    }

    #[test]
    fn ready_profile_refreshes_an_expired_sync_session_without_the_recovery_key() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        fixture.coordinator.retry_pending().unwrap();
        fixture.custody.delete(SecretKind::RecoveryKey).unwrap();
        let previous = fixture
            .custody
            .read(SecretKind::BetterAuthSession)
            .unwrap()
            .unwrap();
        let sign_ins_before_refresh = fixture.transport.sign_in_count();

        let refreshed = fixture
            .coordinator
            .refresh_active_sync_session(&previous)
            .unwrap()
            .unwrap();
        let stored = fixture
            .custody
            .read(SecretKind::BetterAuthSession)
            .unwrap()
            .unwrap();

        assert_eq!(
            fixture.transport.sign_in_count(),
            sign_ins_before_refresh + 1
        );
        assert!(previous.expose() != refreshed.expose());
        assert!(stored.expose() == refreshed.expose());
        assert_eq!(fixture.transport.exchange_count(), 1);

        let reused = fixture
            .coordinator
            .refresh_active_sync_session(&previous)
            .unwrap()
            .unwrap();
        assert!(reused.expose() == refreshed.expose());
        assert_eq!(
            fixture.transport.sign_in_count(),
            sign_ins_before_refresh + 1
        );
    }

    #[test]
    fn mismatched_authenticated_profile_never_caches_active_mac_authority() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        let wrong_touch_grass_id = if fixture.transport.touch_grass_id() == "TG-234567" {
            "TG-234568"
        } else {
            "TG-234567"
        };
        fixture.transport.return_authority_for(wrong_touch_grass_id);

        let error = fixture.coordinator.retry_pending().unwrap_err();
        assert!(error.is_authority_rejected());
        assert_eq!(
            fixture
                .lifecycle
                .bootstrap_state("1.2.3")
                .profile_provisioning,
            ProfileProvisioningStatus::ProfilePending
        );
        assert!(
            fixture
                .coordinator
                .active_sync_credentials()
                .unwrap()
                .is_none()
        );
        assert!(
            fixture
                .coordinator
                .active_mac_authority
                .lock()
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn restart_propagates_rejected_active_mac_authority() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        fixture.coordinator.retry_pending().unwrap();
        let restarted = ProfileCoordinator::new(
            fixture.lifecycle.clone(),
            fixture.custody.clone(),
            fixture.transport.clone(),
        );
        let wrong_touch_grass_id = if fixture.transport.touch_grass_id() == "TG-234567" {
            "TG-234568"
        } else {
            "TG-234567"
        };
        fixture.transport.return_authority_for(wrong_touch_grass_id);

        let Err(error) = restarted.active_sync_credentials() else {
            panic!("rejected Active Mac authority must fail");
        };

        assert!(error.is_authority_rejected());
        assert!(restarted.active_mac_authority.lock().unwrap().is_none());
    }

    #[test]
    fn ready_profile_treats_a_rejected_mac_session_as_authority_rejection() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        fixture.coordinator.retry_pending().unwrap();
        fixture
            .custody
            .delete(SecretKind::BetterAuthSession)
            .unwrap();
        fixture
            .transport
            .account_exists
            .store(false, Ordering::SeqCst);
        let restarted = ProfileCoordinator::new(
            fixture.lifecycle.clone(),
            fixture.custody.clone(),
            fixture.transport.clone(),
        );

        let Err(error) = restarted.active_sync_credentials() else {
            panic!("a revoked Mac must not get a new session");
        };

        assert!(error.is_authority_rejected());
        assert!(restarted.active_mac_authority.lock().unwrap().is_none());
        assert!(!fixture.custody.contains(SecretKind::BetterAuthSession));
    }

    #[test]
    fn display_name_update_requires_profile_settings_and_commits_after_transport() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        fixture.coordinator.retry_pending().unwrap();
        fixture.custody.delete(SecretKind::RecoveryKey).unwrap();
        fixture
            .lifecycle
            .request_settings_section(crate::lifecycle::SettingsSection::Profile);
        let authorization = fixture
            .lifecycle
            .authorize_profile_settings()
            .expect("Profile Settings authorization");

        let outcome = fixture
            .coordinator
            .update_display_name(authorization, "  New name  ")
            .unwrap();

        assert_eq!(
            outcome,
            SanitizedProfileOutcome::Ready {
                display_name: "New name".to_owned(),
                touch_grass_id: fixture.transport.touch_grass_id().to_owned(),
            }
        );
        assert_eq!(
            fixture
                .lifecycle
                .bootstrap_state("1.2.3")
                .display_name
                .as_deref(),
            Some("New name")
        );
        assert_eq!(fixture.transport.exchange_count(), 2);

        fixture
            .lifecycle
            .request_settings_section(crate::lifecycle::SettingsSection::General);
        assert!(
            fixture
                .coordinator
                .update_display_name(authorization, "Other name")
                .is_err()
        );
        assert_eq!(
            fixture
                .lifecycle
                .bootstrap_state("1.2.3")
                .display_name
                .as_deref(),
            Some("New name")
        );
    }

    #[test]
    fn retry_keeps_profile_pending_without_blocking_provider_utility() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        let providers_before = fixture.lifecycle.bootstrap_state("1.2.3").providers;
        fixture.transport.fail_next_attempt();

        assert!(fixture.coordinator.retry_pending().is_err());
        let pending = fixture.lifecycle.bootstrap_state("1.2.3");
        assert_eq!(
            pending.profile_provisioning,
            ProfileProvisioningStatus::ProfilePending
        );
        assert_eq!(
            pending
                .providers
                .iter()
                .map(|provider| provider.status)
                .collect::<Vec<_>>(),
            providers_before
                .iter()
                .map(|provider| provider.status)
                .collect::<Vec<_>>()
        );
        assert!(pending.providers.iter().all(|provider| matches!(
            provider.status,
            ProviderPresenceStatus::Detected
                | ProviderPresenceStatus::NotDetected
                | ProviderPresenceStatus::Unavailable
        )));

        fixture.coordinator.retry_pending().unwrap();
        assert_eq!(
            fixture
                .lifecycle
                .bootstrap_state("1.2.3")
                .profile_provisioning,
            ProfileProvisioningStatus::Ready
        );
    }

    #[test]
    fn secret_sentinel_rejects_private_material_from_public_boundaries() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        fixture.coordinator.retry_pending().unwrap();

        for boundary in fixture.public_boundaries() {
            fixture.assert_public_boundary_is_sanitized(&boundary);
        }
    }

    #[test]
    fn a_saved_key_recovers_the_canonical_id_after_an_interruption_without_an_id() {
        let fixture = ProfileFixture::new();
        fixture
            .transport
            .account_exists
            .store(true, Ordering::SeqCst);
        fixture.transport.fail_next_recovery_commit();
        let key = Secret::new("R".repeat(48));
        assert!(fixture.coordinator.recover_profile("", &key).is_err());
        let restarted = ProfileCoordinator::new(
            fixture.lifecycle.clone(),
            fixture.custody.clone(),
            fixture.transport.clone(),
        );
        let recovered = restarted.recover_profile("", &key).unwrap();
        assert_eq!(fixture.transport.recovery_prepare_count(), 1);
        assert_eq!(
            recovered.profile,
            SanitizedProfileOutcome::Ready {
                display_name: "Fabien".to_owned(),
                touch_grass_id: fixture.transport.touch_grass_id().to_owned(),
            }
        );
        restarted.mark_recovery_locally_committed().unwrap();
        assert!(restarted.complete_local_recovery_if_ready("").unwrap());
        for boundary in fixture.public_boundaries() {
            fixture.assert_public_boundary_is_sanitized(&boundary);
            assert!(!boundary.contains(key.expose()));
        }
    }

    #[test]
    fn only_a_definite_first_commit_rejection_can_resume_the_original_mac() {
        let rejected = "x-touchgrass-commit: rejected\r\n";
        for (headers, can_sync) in [(vec![rejected], true), (vec!["", rejected], false)] {
            let mut fixture = ProfileFixture::new();
            fixture.complete_bootstrap();
            fixture.coordinator.retry_pending().unwrap();
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let attempts = headers.len();
            let server = thread::spawn(move || {
                let prepared = r#"{"expiresAt":4102444800000,"touchGrassId":"TG-234567","recoveryProof":"proof"}"#;
                let responses = std::iter::once(("200 OK", "", prepared)).chain(
                    headers
                        .into_iter()
                        .map(|header| ("401 Unauthorized", header, "{}")),
                );
                for (status, header, body) in responses {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut request = [0_u8; 4096];
                    let _ = stream.read(&mut request).unwrap();
                    write!(
                        stream,
                        "HTTP/1.1 {status}\r\n{header}content-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    ).unwrap();
                }
            });
            fixture.coordinator.transport = Arc::new(HttpProfileTransport {
                auth_site_url: Some(Box::leak(format!("http://{address}").into_boxed_str())),
                convex_url: None,
                client: crate::native_https_client(),
            });
            let key = Secret::new("K".repeat(48));
            for _ in 0..attempts {
                assert!(fixture.coordinator.recover_profile("", &key).is_err());
            }
            server.join().unwrap();
            assert_eq!(
                fixture.coordinator.active_sync_credentials().is_ok(),
                can_sync
            );
            assert_eq!(
                fixture.custody.contains(SecretKind::ReplacementRecoveryKey),
                !can_sync
            );
        }
    }

    #[test]
    fn pending_setup_cannot_create_a_second_profile_while_recovery_is_uncertain() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        fixture.transport.fail_next_recovery_commit();
        let key = Secret::new("K".repeat(48));
        assert!(fixture.coordinator.recover_profile("", &key).is_err());
        assert!(fixture.coordinator.retry_pending().is_err());
        assert_eq!(fixture.transport.sign_in_count(), 0);
        assert!(fixture.lifecycle.ready_touch_grass_id().is_none());
    }

    #[test]
    fn overlong_recovery_credentials_use_the_bounded_server_failure_path() {
        let fixture = ProfileFixture::new();
        let recovery_key = Secret::new("R".repeat(129));

        assert!(
            fixture
                .coordinator
                .recover_profile(&"T".repeat(65), &recovery_key)
                .is_err()
        );
        assert_eq!(fixture.transport.recovery_prepare_count(), 1);
        assert!(!fixture.custody.contains(SecretKind::RecoveryPreparation));
        assert!(!fixture.custody.contains(SecretKind::RecoveryAttemptId));
    }

    #[test]
    fn recovery_stages_replacement_secrets_before_commit_and_preserves_old_custody_on_failure() {
        let fixture = ProfileFixture::new();
        fixture.complete_bootstrap();
        fixture.coordinator.retry_pending().unwrap();
        let old_recovery_key = fixture
            .custody
            .read(SecretKind::RecoveryKey)
            .unwrap()
            .unwrap();
        let old_installation_credential = fixture
            .custody
            .read(SecretKind::InstallationCredential)
            .unwrap()
            .unwrap();
        fixture.transport.fail_next_recovery_commit();
        let supplied_recovery_key = Secret::new("R".repeat(48));
        let touch_grass_id = fixture.transport.touch_grass_id().to_owned();

        assert!(
            fixture
                .coordinator
                .recover_profile(&touch_grass_id, &supplied_recovery_key)
                .is_err()
        );
        assert_eq!(
            fixture
                .custody
                .read(SecretKind::RecoveryKey)
                .unwrap()
                .unwrap()
                .expose(),
            old_recovery_key.expose()
        );
        assert_eq!(
            fixture
                .custody
                .read(SecretKind::InstallationCredential)
                .unwrap()
                .unwrap()
                .expose(),
            old_installation_credential.expose()
        );
        assert!(fixture.custody.contains(SecretKind::ReplacementRecoveryKey));
        assert!(
            fixture
                .custody
                .contains(SecretKind::ReplacementInstallationCredential)
        );
        assert!(fixture.custody.contains(SecretKind::RecoveryPreparation));
        let commit_sent = fixture
            .custody
            .read(SecretKind::RecoveryPreparation)
            .unwrap()
            .unwrap();
        assert_eq!(
            PreparedRecovery::decode(&commit_sent).unwrap().state,
            RecoveryStage::CommitSent
        );
        let Err(error) = fixture.coordinator.active_sync_credentials() else {
            panic!("commit-uncertain recovery must defer synchronization");
        };
        assert!(!error.is_authority_rejected());
        assert!(
            fixture
                .coordinator
                .recover_profile("TG-ZZZZ22", &supplied_recovery_key)
                .is_err()
        );
        assert!(fixture.custody.contains(SecretKind::ReplacementRecoveryKey));

        let staged_replacement = fixture
            .custody
            .read(SecretKind::ReplacementRecoveryKey)
            .unwrap()
            .unwrap();
        fixture
            .custody
            .write(
                SecretKind::RecoveryPreparation,
                &PreparedRecovery {
                    state: RecoveryStage::CommitSent,
                    expires_at_ms: 0,
                    recovery_proof: Secret::new(generate_secret(64).unwrap()),
                    touch_grass_id: touch_grass_id.clone(),
                }
                .encode(),
            )
            .unwrap();

        let recovered = fixture
            .coordinator
            .recover_profile(&touch_grass_id, &supplied_recovery_key)
            .unwrap();
        assert_eq!(recovered.activation.generation, 2);
        assert!(matches!(
            recovered.profile,
            SanitizedProfileOutcome::Ready { .. }
        ));
        assert!(fixture.custody.contains(SecretKind::ReplacementRecoveryKey));
        assert!(
            fixture
                .custody
                .contains(SecretKind::ReplacementInstallationCredential)
        );
        assert!(fixture.custody.contains(SecretKind::RecoveryPreparation));
        let Err(error) = fixture.coordinator.active_sync_credentials() else {
            panic!("server-committed recovery must defer synchronization");
        };
        assert!(!error.is_authority_rejected());
        assert!(
            fixture
                .coordinator
                .recover_profile("TG-ZZZZ22", &supplied_recovery_key)
                .is_err()
        );
        assert!(fixture.custody.contains(SecretKind::RecoveryPreparation));
        assert!(fixture.custody.contains(SecretKind::ReplacementRecoveryKey));
        assert_ne!(
            fixture
                .custody
                .read(SecretKind::RecoveryKey)
                .unwrap()
                .unwrap()
                .expose(),
            old_recovery_key.expose()
        );
        assert_eq!(
            fixture
                .custody
                .read(SecretKind::RecoveryKey)
                .unwrap()
                .unwrap()
                .expose(),
            staged_replacement.expose()
        );
        assert_ne!(
            fixture
                .custody
                .read(SecretKind::InstallationCredential)
                .unwrap()
                .unwrap()
                .expose(),
            old_installation_credential.expose()
        );
        assert_eq!(
            fixture
                .lifecycle
                .bootstrap_state("1.2.3")
                .profile_provisioning,
            ProfileProvisioningStatus::Ready
        );
        fixture
            .coordinator
            .mark_recovery_locally_committed()
            .unwrap();
        fixture
            .custody
            .fail_next_delete(SecretKind::ReplacementInstallationCredential);
        assert!(fixture.coordinator.complete_recovery().is_err());
        assert!(fixture.custody.contains(SecretKind::RecoveryPreparation));
        let Err(error) = fixture.coordinator.active_sync_credentials() else {
            panic!("local cleanup must defer synchronization");
        };
        assert!(!error.is_authority_rejected());
        assert!(
            fixture
                .coordinator
                .complete_local_recovery_if_ready(&touch_grass_id)
                .unwrap()
        );
        assert!(
            !fixture
                .coordinator
                .complete_local_recovery_if_ready(&touch_grass_id)
                .unwrap()
        );
        assert!(!fixture.custody.contains(SecretKind::ReplacementRecoveryKey));
        assert!(
            !fixture
                .custody
                .contains(SecretKind::ReplacementInstallationCredential)
        );
        assert!(!fixture.custody.contains(SecretKind::RecoveryPreparation));
        assert!(fixture.coordinator.active_sync_credentials().is_ok());
    }

    #[test]
    fn committed_recovery_keeps_replacement_custody_until_auth_cleanup_finishes() {
        let fixture = ProfileFixture::new();
        fixture.transport.keep_recovery_auth_pending();
        let supplied_recovery_key = Secret::new("R".repeat(48));
        let touch_grass_id = fixture.transport.touch_grass_id().to_owned();

        assert!(
            fixture
                .coordinator
                .recover_profile(&touch_grass_id, &supplied_recovery_key)
                .is_err()
        );
        let staged = fixture
            .custody
            .read(SecretKind::RecoveryPreparation)
            .unwrap()
            .unwrap();
        let staged = PreparedRecovery::decode(&staged).unwrap();
        assert_eq!(staged.state, RecoveryStage::ServerCommitted);
        assert_eq!(fixture.transport.sign_in_count(), 0);
        let replacement_recovery_key = fixture
            .custody
            .read(SecretKind::ReplacementRecoveryKey)
            .unwrap()
            .unwrap();

        assert!(
            fixture
                .coordinator
                .recover_profile("TG-ZZZZ22", &supplied_recovery_key)
                .is_err()
        );
        assert!(fixture.custody.contains(SecretKind::RecoveryPreparation));
        assert!(fixture.custody.contains(SecretKind::ReplacementRecoveryKey));

        fixture
            .custody
            .write(
                SecretKind::RecoveryPreparation,
                &PreparedRecovery {
                    state: RecoveryStage::ServerCommitted,
                    expires_at_ms: 0,
                    recovery_proof: staged.recovery_proof,
                    touch_grass_id: touch_grass_id.clone(),
                }
                .encode(),
            )
            .unwrap();
        assert!(
            fixture
                .coordinator
                .recover_profile(&touch_grass_id, &supplied_recovery_key)
                .is_err()
        );
        assert_eq!(
            fixture.transport.last_recovery_prepare_current().as_deref(),
            Some(replacement_recovery_key.expose())
        );
        let refreshed = fixture
            .custody
            .read(SecretKind::RecoveryPreparation)
            .unwrap()
            .unwrap();
        assert_eq!(
            PreparedRecovery::decode(&refreshed).unwrap().state,
            RecoveryStage::ServerCommitted
        );
    }
}
