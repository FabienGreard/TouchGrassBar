//! Settings owns the interactive sign-in. A refresh must never start a login.
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use tauri::{State, WebviewWindow};

use crate::{
    account_database,
    providers::{
        CodingProvider,
        accounts::{self, AccountChange},
        login::{self, LoginFailure},
    },
    require_panel_or_settings, require_settings,
    sanitized::NativeCore,
};

struct Pending {
    id: String,
    cancelled: Arc<AtomicBool>,
}

#[derive(Default)]
struct SetupState {
    active: Option<Pending>,
    cancelled_before_start: Option<String>,
    paused: bool,
}

#[derive(Default)]
struct Setup {
    state: Mutex<SetupState>,
    idle: Condvar,
}

#[derive(Default, Clone)]
pub(crate) struct ProviderSetup(Arc<Setup>);

pub(crate) struct SetupPause(Option<ProviderSetup>);

impl SetupPause {
    pub(crate) fn keep_paused(mut self) {
        self.0 = None;
    }
}

impl Drop for SetupPause {
    fn drop(&mut self) {
        if let Some(setup) = self.0.take()
            && let Ok(mut state) = setup.0.state.lock()
        {
            state.paused = false;
        }
    }
}

struct SignIn {
    setup: ProviderSetup,
    cancelled: Arc<AtomicBool>,
}

impl ProviderSetup {
    fn begin(&self, id: &str) -> Result<SignIn, AccountChange> {
        let mut state = self
            .0
            .state
            .lock()
            .map_err(|_| AccountChange::Unavailable)?;
        if state.paused || state.cancelled_before_start.as_deref() == Some(id) {
            return Err(AccountChange::Cancelled);
        }
        if state.active.is_some() {
            return Err(AccountChange::Busy);
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        state.active = Some(Pending {
            id: id.to_owned(),
            cancelled: cancelled.clone(),
        });
        Ok(SignIn {
            setup: self.clone(),
            cancelled,
        })
    }

    pub(crate) fn cancel(&self, id: Option<&str>) {
        let Ok(mut state) = self.0.state.lock() else {
            return;
        };
        if let Some(pending) = state.active.as_ref()
            && id.is_none_or(|value| value == pending.id)
        {
            pending.cancelled.store(true, Ordering::Release);
        } else if let Some(id) = id.filter(|id| id.len() <= 36) {
            // The async command can run after the immediate Cancel action.
            state.cancelled_before_start = Some(id.to_owned());
        }
    }

    pub(crate) fn pause_for_update(&self) -> Result<SetupPause, ()> {
        let mut state = self.0.state.lock().map_err(|_| ())?;
        state.paused = true;
        if let Some(active) = &state.active {
            active.cancelled.store(true, Ordering::Release);
        }
        let (mut state, _) = self
            .0
            .idle
            .wait_timeout_while(state, Duration::from_secs(3), |s| s.active.is_some())
            .map_err(|_| ())?;
        if state.active.is_some() {
            state.paused = false;
            return Err(());
        }
        Ok(SetupPause(Some(self.clone())))
    }
}

impl Drop for SignIn {
    fn drop(&mut self) {
        if let Ok(mut state) = self.setup.0.state.lock() {
            state.active = None;
            self.setup.0.idle.notify_all();
        }
    }
}

impl SignIn {
    fn connect(&self, path: &Path, provider: CodingProvider, name: &str) -> AccountChange {
        let profile = match login::sign_in(path, provider, &self.cancelled) {
            Ok(profile) => profile,
            Err(LoginFailure::Cancelled) => return AccountChange::Cancelled,
            Err(LoginFailure::MissingCli) => return AccountChange::MissingCli,
            Err(LoginFailure::TimedOut) => return AccountChange::TimedOut,
            Err(LoginFailure::Unavailable) => return AccountChange::Unavailable,
        };
        // Serialize the final save with cancellation. The browser wait holds no lock.
        let Ok(_active) = self.setup.0.state.lock() else {
            return AccountChange::Unavailable;
        };
        if self.cancelled.load(Ordering::Acquire) {
            return AccountChange::Cancelled;
        }
        if accounts::add_named(path, provider, profile.path(), name, true).is_err() {
            return AccountChange::Unavailable;
        }
        profile.keep();
        AccountChange::Saved
    }
}

#[tauri::command]
pub(crate) async fn sign_in_provider_account(
    window: WebviewWindow,
    core: State<'_, NativeCore>,
    setup: State<'_, ProviderSetup>,
    provider: CodingProvider,
    name: String,
    request_id: String,
) -> Result<AccountChange, String> {
    require_settings(&window)?;
    if !provider.supports_accounts() {
        return Ok(AccountChange::Unavailable);
    }
    let Some(path) = account_database(&window) else {
        return Ok(AccountChange::Unavailable);
    };
    if !accounts::valid_name(&name) || request_id.len() != 36 {
        return Ok(AccountChange::Unavailable);
    }
    let attempt = match setup.begin(&request_id) {
        Ok(attempt) => attempt,
        Err(status) => return Ok(status),
    };
    if !window.is_visible().unwrap_or(false) {
        return Ok(AccountChange::Cancelled);
    }
    let outcome =
        tauri::async_runtime::spawn_blocking(move || attempt.connect(&path, provider, &name))
            .await
            .unwrap_or(AccountChange::Unavailable);
    if matches!(outcome, AccountChange::Saved) {
        refresh_accounts(&core, provider).await;
    }
    Ok(outcome)
}

#[tauri::command]
pub(crate) fn cancel_provider_sign_in(
    window: WebviewWindow,
    setup: State<'_, ProviderSetup>,
    request_id: String,
) -> Result<(), String> {
    require_settings(&window)?;
    setup.cancel(Some(&request_id));
    Ok(())
}

#[tauri::command]
pub(crate) async fn rename_provider_account(
    window: WebviewWindow,
    core: State<'_, NativeCore>,
    provider: CodingProvider,
    slot: u32,
    name: String,
) -> Result<AccountChange, String> {
    require_settings(&window)?;
    if !provider.supports_accounts() {
        return Ok(AccountChange::Unavailable);
    }
    edit_account(&window, &core, provider, move |path| {
        accounts::rename(path, provider, slot, &name)
    })
    .await
}

#[tauri::command]
pub(crate) async fn select_provider_account(
    window: WebviewWindow,
    core: State<'_, NativeCore>,
    provider: CodingProvider,
    slot: u32,
) -> Result<AccountChange, String> {
    require_panel_or_settings(&window)?;
    if !provider.supports_accounts() {
        return Ok(AccountChange::Unavailable);
    }
    edit_account(&window, &core, provider, move |path| {
        accounts::select(path, provider, slot)
    })
    .await
}

async fn edit_account(
    window: &WebviewWindow,
    core: &NativeCore,
    provider: CodingProvider,
    action: impl FnOnce(&Path) -> Result<(), ()> + Send + 'static,
) -> Result<AccountChange, String> {
    let core = core.clone();
    with_account_database(window, move |path| {
        action(path)?;
        core.provider_accounts_changed(provider).map_err(|_| ())
    })
    .await
}

// Connecting and disconnecting an account changes the set of sources to
// probe. Selecting or renaming an account uses the existing readings.
pub(crate) async fn refresh_accounts(core: &NativeCore, provider: CodingProvider) {
    let projection = core.clone();
    let _ = tauri::async_runtime::spawn_blocking(move || {
        projection.provider_accounts_changed(provider)
    })
    .await;
    let _ = core.request_provider_refresh();
}

async fn with_account_database(
    window: &WebviewWindow,
    action: impl FnOnce(&Path) -> Result<(), ()> + Send + 'static,
) -> Result<AccountChange, String> {
    let Some(path) = account_database(window) else {
        return Ok(AccountChange::Unavailable);
    };
    Ok(
        match tauri::async_runtime::spawn_blocking(move || action(&path)).await {
            Ok(Ok(())) => AccountChange::Saved,
            _ => AccountChange::Unavailable,
        },
    )
}

fn launch_command(provider: CodingProvider, root: &Path) -> Result<String, ()> {
    let path = root.to_str().ok_or(())?;
    if !root.is_absolute() || path.chars().any(char::is_control) {
        return Err(());
    }
    let (unset, cli) = match provider {
        CodingProvider::Claude => (
            concat!(
                "-u ANTHROPIC_API_KEY -u ANTHROPIC_AUTH_TOKEN -u ANTHROPIC_BASE_URL ",
                "-u CLAUDE_CODE_OAUTH_TOKEN -u CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR ",
                "-u CLAUDE_CODE_USE_BEDROCK -u CLAUDE_CODE_USE_VERTEX -u CLAUDE_CODE_USE_FOUNDRY ",
                "-u ANTHROPIC_PROFILE -u ANTHROPIC_FEDERATION_RULE_ID -u ANTHROPIC_IDENTITY_TOKEN_FILE"
            ),
            "claude",
        ),
        CodingProvider::Codex => (
            concat!(
                "-u OPENAI_API_KEY -u CODEX_API_KEY -u CODEX_ACCESS_TOKEN -u OPENAI_BASE_URL ",
                "-u OPENAI_IDENTITY_TOKEN_FILE -u OPENAI_FEDERATION_RULE_ID"
            ),
            "codex",
        ),
        CodingProvider::Kiro => return Err(()),
    };
    let variable = login::profile_variable(provider).ok_or(())?;
    let quoted = path.replace('\'', r#"'\''"#);
    Ok(format!("/usr/bin/env {unset} {variable}='{quoted}' {cli}"))
}

// Only an explicit copy can move this local path to the system clipboard.
// No account name, CLI output, or credential goes to the webview or clipboard.
#[tauri::command]
pub(crate) async fn copy_provider_launch_command(
    window: WebviewWindow,
    provider: CodingProvider,
    slot: u32,
) -> Result<AccountChange, String> {
    require_settings(&window)?;
    if !provider.supports_accounts() {
        return Ok(AccountChange::Unavailable);
    }
    with_account_database(&window, move |path| {
        let root = accounts::managed_root(path, provider, slot)?;
        if !login::is_managed_root(path, provider, &root) {
            return Err(());
        }
        let command = launch_command(provider, &root)?;
        let mut child = Command::new("/usr/bin/pbcopy")
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            .stdout(Stdio::null())
            .env("LANG", "en_US.UTF-8")
            .spawn()
            .map_err(|_| ())?;
        let wrote = child
            .stdin
            .take()
            .is_some_and(|mut pipe| pipe.write_all(command.as_bytes()).is_ok());
        let status = child.wait().map_err(|_| ())?;
        (wrote && status.success()).then_some(()).ok_or(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_before_dispatch_prevents_sign_in() {
        let setup = ProviderSetup::default();
        setup.cancel(Some("first"));
        assert!(matches!(
            setup.begin("first"),
            Err(AccountChange::Cancelled)
        ));
        assert!(setup.begin("next").is_ok());
    }

    #[test]
    fn an_update_cancels_and_drains_setup_before_replacement() {
        let setup = ProviderSetup::default();
        let current = setup.begin("login").ok().unwrap();
        let worker = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while !current.cancelled.load(Ordering::Acquire) {
                assert!(std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        });
        let pause = setup.pause_for_update().unwrap();
        assert!(setup.begin("during").is_err());
        worker.join().unwrap();
        drop(pause);
        assert!(setup.begin("resumed").is_ok());
    }

    #[test]
    fn closing_settings_cancels_setup_and_old_requests_cannot_cancel_a_new_sign_in() {
        let setup = ProviderSetup::default();
        let initial = setup.begin("first").ok().unwrap();
        assert!(matches!(setup.begin("other"), Err(AccountChange::Busy)));
        setup.cancel(None);
        assert!(initial.cancelled.load(Ordering::Acquire));
        drop(initial);
        let fresh = setup.begin("second").ok().unwrap();
        setup.cancel(Some("first"));
        assert!(!fresh.cancelled.load(Ordering::Acquire));
        setup.cancel(Some("second"));
        assert!(fresh.cancelled.load(Ordering::Acquire));
    }

    #[test]
    fn terminal_commands_use_only_a_quoted_profile_and_the_official_cli() {
        let path = Path::new("/Users/Chris's Mac/$(date)/profile");
        for (provider, suffix) in [
            (
                CodingProvider::Codex,
                r#" CODEX_HOME='/Users/Chris'\''s Mac/$(date)/profile' codex"#,
            ),
            (
                CodingProvider::Claude,
                r#" CLAUDE_CONFIG_DIR='/Users/Chris'\''s Mac/$(date)/profile' claude"#,
            ),
        ] {
            let cmd = launch_command(provider, path).unwrap();
            match provider {
                CodingProvider::Claude => {
                    for var in [
                        "ANTHROPIC_PROFILE",
                        "CLAUDE_CODE_USE_BEDROCK",
                        "CLAUDE_CODE_USE_FOUNDRY",
                        "CLAUDE_CODE_USE_VERTEX",
                    ] {
                        assert!(cmd.contains(&format!("-u {var} ")));
                    }
                }
                CodingProvider::Codex => {
                    for var in ["OPENAI_IDENTITY_TOKEN_FILE", "OPENAI_FEDERATION_RULE_ID"] {
                        assert!(cmd.contains(&format!("-u {var} ")), "{var}");
                    }
                }
                CodingProvider::Kiro => unreachable!("Kiro has no launch command"),
            }
            assert!(cmd.ends_with(suffix));
            assert!(!cmd.contains('\n'));
            assert!(launch_command(provider, Path::new("/bad\npath")).is_err());
        }
        assert!(launch_command(CodingProvider::Kiro, path).is_err());
    }
}
