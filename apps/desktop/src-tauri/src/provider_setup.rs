//! Settings owns the interactive sign-in. A refresh must never start a login.
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use tauri::{State, WebviewWindow};

use crate::{
    account_database,
    providers::{
        CodingProvider,
        accounts::{self, AccountChange},
        login::{self, LoginFailure},
    },
    require_settings,
    sanitized::NativeCore,
};

struct Pending {
    id: String,
    cancelled: Arc<AtomicBool>,
}

#[derive(Default, Clone)]
pub(crate) struct ProviderSetup(Arc<Mutex<Option<Pending>>>);

struct SignIn {
    setup: ProviderSetup,
    cancelled: Arc<AtomicBool>,
}

impl ProviderSetup {
    fn begin(&self, id: &str) -> Option<SignIn> {
        let mut active = self.0.lock().ok()?;
        if active.is_some() {
            return None;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        *active = Some(Pending {
            id: id.to_owned(),
            cancelled: cancelled.clone(),
        });
        Some(SignIn {
            setup: self.clone(),
            cancelled,
        })
    }

    pub(crate) fn cancel(&self, id: Option<&str>) {
        if let Ok(active) = self.0.lock()
            && let Some(pending) = active.as_ref()
            && id.is_none_or(|value| value == pending.id)
        {
            pending.cancelled.store(true, Ordering::Release);
        }
    }
}

impl Drop for SignIn {
    fn drop(&mut self) {
        if let Ok(mut active) = self.setup.0.lock() {
            *active = None;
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
        let Ok(_active) = self.setup.0.lock() else {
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
    let Some(path) = account_database(&window) else {
        return Ok(AccountChange::Unavailable);
    };
    if !accounts::valid_name(&name) || request_id.len() != 36 {
        return Ok(AccountChange::Unavailable);
    }
    let Some(attempt) = setup.begin(&request_id) else {
        return Ok(AccountChange::Busy);
    };
    let outcome =
        tauri::async_runtime::spawn_blocking(move || attempt.connect(&path, provider, &name))
            .await
            .unwrap_or(AccountChange::Unavailable);
    if matches!(outcome, AccountChange::Saved) {
        let _ = core.request_provider_refresh();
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
    provider: CodingProvider,
    slot: u32,
    name: String,
) -> Result<AccountChange, String> {
    change_account(&window, move |path| {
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
    let outcome =
        change_account(&window, move |path| accounts::select(path, provider, slot)).await?;
    if matches!(outcome, AccountChange::Saved) {
        let _ = core.request_provider_refresh();
    }
    Ok(outcome)
}

async fn change_account(
    window: &WebviewWindow,
    action: impl FnOnce(&Path) -> Result<(), ()> + Send + 'static,
) -> Result<AccountChange, String> {
    require_settings(window)?;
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
            "-u ANTHROPIC_API_KEY -u ANTHROPIC_AUTH_TOKEN -u CLAUDE_CODE_OAUTH_TOKEN -u CLAUDE_CODE_OAUTH_TOKEN_FILE_DESCRIPTOR",
            "claude",
        ),
        CodingProvider::Codex => ("-u OPENAI_API_KEY -u CODEX_API_KEY", "codex"),
    };
    let variable = login::profile_variable(provider);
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
    change_account(&window, move |path| {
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
    fn closing_settings_cancels_setup_and_old_requests_cannot_cancel_a_new_sign_in() {
        let setup = ProviderSetup::default();
        let initial = setup.begin("first").unwrap();
        assert!(setup.begin("other").is_none());
        setup.cancel(None);
        assert!(initial.cancelled.load(Ordering::Acquire));
        drop(initial);
        let fresh = setup.begin("second").unwrap();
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
            assert!(cmd.ends_with(suffix));
            assert!(!cmd.contains('\n'));
            assert!(launch_command(provider, Path::new("/bad\npath")).is_err());
        }
    }
}
