//! Explicit Settings sign-in. Credentials and browser handoff belong to the provider CLI.
use std::{
    env, fs,
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use super::{
    CodingProvider,
    process::{
        ProviderCommand, ProviderOutputMode, ProviderProcessError, ProviderProcessSupervisor,
    },
    registry::resolve_provider_executable,
};
use crate::lifecycle::provider_storage_key;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LoginFailure {
    Cancelled,
    Unavailable,
    TimedOut,
    MissingCli,
}

pub(crate) struct ManagedProfile {
    path: PathBuf,
    saved: bool,
}

impl ManagedProfile {
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn keep(mut self) {
        self.saved = true;
    }
}

impl Drop for ManagedProfile {
    fn drop(&mut self) {
        if !self.saved {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

pub(crate) fn profile_variable(provider: CodingProvider) -> Option<&'static str> {
    match provider {
        CodingProvider::Claude => Some("CLAUDE_CONFIG_DIR"),
        CodingProvider::Codex => Some("CODEX_HOME"),
        CodingProvider::Kiro => None,
    }
}

pub(super) fn configure_profile(
    command: &mut ProviderCommand,
    provider: CodingProvider,
    root: &Path,
) {
    // Keep HOME for the macOS Keychain. Inherited CLI tokens, config overrides,
    // and shell startup hooks must not select a different sign-in.
    for (key, _) in env::vars_os() {
        if !matches!(
            key.to_str(),
            Some(
                "HOME"
                    | "PATH"
                    | "TMPDIR"
                    | "USER"
                    | "LOGNAME"
                    | "LANG"
                    | "LC_ALL"
                    | "TERM"
                    | "SHELL"
                    | "__CF_USER_TEXT_ENCODING"
                    | "DISABLE_AUTOUPDATER"
            )
        ) {
            command.env_remove(key);
        }
    }
    if let Some(variable) = profile_variable(provider) {
        command.env(variable, root);
    }
}

fn profile_parent(path: &Path, provider: CodingProvider) -> Result<PathBuf, LoginFailure> {
    let parent = path
        .parent()
        .and_then(|dir| dir.canonicalize().ok())
        .ok_or(LoginFailure::Unavailable)?;
    Ok(parent
        .join("provider-profiles")
        .join(provider_storage_key(provider)))
}

fn private_directory(folder: &Path) -> bool {
    folder
        .symlink_metadata()
        .is_ok_and(|meta| meta.is_dir() && meta.permissions().mode() & 0o777 == 0o700)
}

pub(crate) fn is_managed_root(path: &Path, provider: CodingProvider, folder: &Path) -> bool {
    let Ok(parent) = profile_parent(path, provider) else {
        return false;
    };
    folder.parent() == Some(&parent)
        && private_directory(folder)
        && private_directory(&parent)
        && parent.parent().is_some_and(private_directory)
        && folder
            .canonicalize()
            .is_ok_and(|resolved| resolved == folder)
        && folder
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(|name| name.strip_prefix("profile-"))
            .is_some_and(|id| id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn new_profile(path: &Path, provider: CodingProvider) -> Result<ManagedProfile, LoginFailure> {
    let parent = profile_parent(path, provider)?;
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|_| LoginFailure::Unavailable)?;
    let path = parent.join(format!("profile-{:032x}", u128::from_be_bytes(random)));
    let mut builder = fs::DirBuilder::new();
    builder.mode(0o700);
    for folder in [parent.parent().ok_or(LoginFailure::Unavailable)?, &parent] {
        if let Err(error) = builder.create(folder)
            && error.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(LoginFailure::Unavailable);
        }
        if !private_directory(folder) {
            return Err(LoginFailure::Unavailable);
        }
    }
    builder
        .create(&path)
        .map_err(|_| LoginFailure::Unavailable)?;
    Ok(ManagedProfile { path, saved: false })
}

pub(crate) fn sign_in(
    path: &Path,
    provider: CodingProvider,
    cancelled: &AtomicBool,
) -> Result<ManagedProfile, LoginFailure> {
    let executable = resolve_provider_executable(provider).ok_or(LoginFailure::MissingCli)?;
    sign_in_with(
        path,
        provider,
        cancelled,
        &executable,
        Duration::from_secs(300),
    )
}

fn sign_in_with(
    path: &Path,
    provider: CodingProvider,
    cancelled: &AtomicBool,
    executable: &Path,
    timeout: Duration,
) -> Result<ManagedProfile, LoginFailure> {
    if cancelled.load(Ordering::Acquire) {
        return Err(LoginFailure::Cancelled);
    }
    let deadline = Instant::now() + timeout;
    let profile = new_profile(path, provider)?;
    // The supervisor delivers output, not exit status. Only a fixed success
    // marker may cross the pipe. Both commands keep their own output private.
    let script = match provider {
        CodingProvider::Claude => {
            r#"{ "$1" auth login --claudeai && "$1" auth status; } >/dev/null 2>&1 && echo ok"#
        }
        CodingProvider::Codex => {
            r#"{ "$1" login && "$1" login status; } >/dev/null 2>&1 && echo ok"#
        }
        CodingProvider::Kiro => return Err(LoginFailure::Unavailable),
    };
    let mut command = ProviderCommand::new("/bin/sh");
    command
        .args(["-c", script, "login"])
        .arg(executable)
        .cwd(profile.path());
    configure_profile(&mut command, provider, profile.path());
    let mut paths = vec![
        executable
            .parent()
            .ok_or(LoginFailure::MissingCli)?
            .to_owned(),
    ];
    if let Some(path) = env::var_os("PATH") {
        paths.extend(env::split_paths(&path).filter(|path| path.is_absolute()));
    }
    command.env(
        "PATH",
        env::join_paths(paths).map_err(|_| LoginFailure::Unavailable)?,
    );
    let supervisor = ProviderProcessSupervisor::default();
    let process = supervisor
        .spawn_piped(
            command,
            ProviderOutputMode::Lines {
                max_line_bytes: 16,
                max_buffered_bytes: 128,
            },
            None,
        )
        .map_err(|_| LoginFailure::Unavailable)?;
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err(LoginFailure::Cancelled);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(LoginFailure::TimedOut);
        }
        match process.receive_timeout(remaining.min(Duration::from_millis(100))) {
            Err(ProviderProcessError::TimedOut) => continue,
            _ if cancelled.load(Ordering::Acquire) => return Err(LoginFailure::Cancelled),
            Ok(message)
                if message.as_slice() == b"ok"
                    && is_managed_root(path, provider, profile.path()) =>
            {
                return Ok(profile);
            }
            _ => return Err(LoginFailure::Unavailable),
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn fake_cli(root: &Path, script: &str) -> PathBuf {
        let exe = root.join("fake provider 'cli'");
        fs::write(&exe, format!("#!/bin/sh\nset -eu\n{script}\n")).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
        exe
    }

    #[test]
    fn setup_checks_both_exit_codes_and_rejects_an_unsafe_result() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("app.sqlite3");
        for script in [
            r#"echo ok; test "$*" != "login""#,
            r#"echo ok; test "$*" != "login status""#,
            r#"chmod 755 "$PWD""#,
        ] {
            let exe = fake_cli(temp.path(), script);
            assert!(matches!(
                sign_in_with(
                    &db,
                    CodingProvider::Codex,
                    &AtomicBool::new(false),
                    &exe,
                    Duration::from_secs(5)
                ),
                Err(LoginFailure::Unavailable)
            ));
        }
    }

    #[test]
    fn setup_refuses_redirected_or_shared_directories_before_launch() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("app.sqlite3");
        let exe = fake_cli(temp.path(), "exit 0");
        let root = temp.path().join("provider-profiles");
        let other = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(other.path(), &root).unwrap();
        let attempt = || {
            sign_in_with(
                &db,
                CodingProvider::Claude,
                &AtomicBool::new(false),
                &exe,
                Duration::from_secs(5),
            )
        };
        assert!(matches!(attempt(), Err(LoginFailure::Unavailable)));
        assert!(fs::read_dir(other.path()).unwrap().next().is_none());
        fs::remove_file(&root).unwrap();
        fs::create_dir(&root).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(attempt(), Err(LoginFailure::Unavailable)));
    }

    #[test]
    fn interrupted_login_never_registers_a_profile_or_leaves_a_pending_folder() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("app.sqlite3");
        let exe = fake_cli(
            temp.path(),
            r#"
            printf %s "$PWD" > "$0.started"
            sleep 10
        "#,
        );
        let started = temp.path().join("fake provider 'cli'.started");
        let cancel = AtomicBool::new(false);
        let provider = CodingProvider::Claude;
        std::thread::scope(|scope| {
            let worker =
                scope.spawn(|| sign_in_with(&db, provider, &cancel, &exe, Duration::from_secs(3)));
            while !started.is_file() && !worker.is_finished() {
                std::thread::sleep(Duration::from_millis(10));
            }
            cancel.store(true, Ordering::Release);
            assert!(matches!(
                worker.join().unwrap(),
                Err(LoginFailure::Cancelled)
            ));
        });
        let folder = fs::read_to_string(&started).unwrap();
        assert!(!folder.is_empty());
        assert!(!Path::new(&folder).exists());
        assert!(matches!(
            sign_in_with(
                &db,
                provider,
                &AtomicBool::new(false),
                &exe,
                Duration::from_millis(100)
            ),
            Err(LoginFailure::TimedOut)
        ));
    }

    #[test]
    fn rejecting_inherited_credentials_and_provider_overrides_keeps_accounts_separate() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("app.sqlite3");
        let exe = fake_cli(
            temp.path(),
            r#"
            test -z "${OPENAI_API_KEY-}${CODEX_API_KEY-}${CODEX_ACCESS_TOKEN-}${OPENAI_BASE_URL-}"
            test -z "${ANTHROPIC_API_KEY-}${CLAUDE_CODE_OAUTH_TOKEN-}${ANTHROPIC_BASE_URL-}"
            test -z "${CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR-}"
            if [ "$1" = auth ]; then test -z "${CODEX_HOME-}"; else test -z "${CLAUDE_CONFIG_DIR-}"; fi
        "#,
        );
        for provider in [CodingProvider::Codex, CodingProvider::Claude] {
            sign_in_with(
                &db,
                provider,
                &AtomicBool::new(false),
                &exe,
                Duration::from_secs(5),
            )
            .unwrap();
        }
    }

    #[test]
    fn explicit_sign_in_opens_and_verifies_a_private_profile_for_each_provider() {
        let temp = tempfile::tempdir().unwrap();
        let db = temp.path().join("app.sqlite3");
        let exe = fake_cli(
            temp.path(),
            r#"
            case "$*" in
                "auth login --claudeai") test "$CLAUDE_CONFIG_DIR" = "$PWD"; touch signed-in-claude ;;
                "auth status") test -f "$CLAUDE_CONFIG_DIR/signed-in-claude" ;;
                "login") test "$CODEX_HOME" = "$PWD"; touch signed-in-codex ;;
                "login status") test -f "$CODEX_HOME/signed-in-codex" ;;
                *) exit 1 ;;
            esac
        "#,
        );
        for provider in [CodingProvider::Codex, CodingProvider::Claude] {
            let profile = sign_in_with(
                &db,
                provider,
                &AtomicBool::new(false),
                &exe,
                Duration::from_secs(5),
            )
            .unwrap();
            let folder = profile.path().to_owned();
            assert!(is_managed_root(&db, provider, &folder));
            assert_eq!(
                folder.metadata().unwrap().permissions().mode() & 0o777,
                0o700
            );
            profile.keep();
            assert!(folder.is_dir());
        }
    }
}
