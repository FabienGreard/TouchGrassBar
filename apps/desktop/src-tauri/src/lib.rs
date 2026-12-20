mod daily_usage_aggregate;
mod database;
#[cfg(debug_assertions)]
mod dev_instance;
mod diagnostics;
mod doomerboard;
pub mod lifecycle;
mod login_startup;
mod menu_bar;
mod network;
pub mod profile;
mod provider_installation;
mod provider_setup;
mod providers;
mod quota_headroom;
pub mod sanitized;
pub mod updater;
mod usage_history;
mod usage_sync;

use std::{
    env,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use lifecycle::{
    BootstrapStateV4, DesktopLifecycle, LaunchAtLoginState, SETTINGS_NAVIGATION_EVENT,
    SETTINGS_RECOVERY_CLEAR_EVENT, SettingsNavigationRequest, SettingsProfileAuthorization,
    SettingsSection, SettingsStateV5,
};
use menu_bar::{MenuBarDelivery, MenuBarPresentation, apply_to_tray};
use providers::accounts::{AccountChange, AccountPage};
use sanitized::{
    NativeCore, PANEL_ADD_TOKENMAXXER_EVENT, REVISION_NOTICE_EVENT, RefreshReceipt, RefreshSource,
    RevisionNotice, SanitizedDesktopStateV3, SanitizedProfileOutcome,
};
#[cfg(target_os = "macos")]
use tauri::ActivationPolicy;
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, Position, Rect,
    RunEvent, State, WebviewWindow,
    menu::{MenuBuilder, MenuItemBuilder, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
};
use tauri_plugin_autostart::MacosLauncher;
use tauri_plugin_autostart::ManagerExt as AutostartManagerExt;
use updater::{OnlineFeatureGate, UpdateRuntime, UpdateStateV1};
use usage_sync::{PendingUsageSynchronization, SynchronizationEnvironment};

const PANEL_LABEL: &str = "panel";
const SETTINGS_LABEL: &str = "settings";
const ONBOARDING_LABEL: &str = "onboarding";
const PANEL_WIDTH: f64 = 402.0;
const MIN_PANEL_HEIGHT: f64 = 320.0;
const MAX_PANEL_HEIGHT: f64 = 800.0;

fn production_native_core(
    database: Option<&database::PreparedDatabase>,
    enablement: Arc<dyn providers::ProviderEnablementPolicy>,
) -> NativeCore {
    database.map_or_else(
        || NativeCore::no_io_unavailable_with_provider_enablement(Arc::clone(&enablement)),
        |database| {
            NativeCore::open_with_provider_enablement(database.path(), Arc::clone(&enablement))
                .unwrap_or_else(|_| {
                    database::report_open_failure(Some(database.path()), "open-native-core");
                    NativeCore::unavailable_with_provider_enablement(Arc::clone(&enablement))
                })
        },
    )
}

const NATIVE_HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const NATIVE_HTTP_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

#[doc(hidden)]
pub fn run_codex_usage_debug_pass(
    database_path: &std::path::Path,
    codex_home: &std::path::Path,
) -> Result<String, &'static str> {
    providers::debug_codex_usage_pass(database_path, codex_home, time::OffsetDateTime::now_utc())
        .map_err(|()| "Codex usage extraction failed")
}

#[doc(hidden)]
pub fn run_claude_usage_debug_pass(
    database_path: &std::path::Path,
    config_root: &std::path::Path,
    probe_directory: &std::path::Path,
) -> Result<String, &'static str> {
    providers::debug_claude_usage_pass(
        database_path,
        config_root,
        probe_directory,
        time::OffsetDateTime::now_utc(),
    )
    .map_err(|()| "Claude usage extraction failed")
}

#[doc(hidden)]
pub fn run_claude_quota_debug_pass(
    probe_directory: &std::path::Path,
) -> Result<String, &'static str> {
    let now = time::OffsetDateTime::now_utc();
    providers::debug_live_claude_quota_pass(probe_directory, now)
        .map_err(|()| "Claude CLI quota probe failed")
}

#[derive(Default)]
struct PanelActionState {
    add_tokenmaxxer_pending: AtomicBool,
    launch_request: AtomicUsize,
}

pub(crate) fn profile_attempt_metric<T, E>(attempt: &Result<T, E>) -> &'static str {
    match attempt {
        Ok(_) => "touchgrassbar_metric profile_attempt=complete",
        Err(_) => "touchgrassbar_metric profile_attempt=pending",
    }
}

pub(crate) fn install_tls_crypto_provider() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // Another test or native worker can win this process-wide race.
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
pub(crate) fn native_https_client() -> reqwest::blocking::Client {
    install_tls_crypto_provider();
    reqwest::blocking::Client::builder()
        .connect_timeout(NATIVE_HTTP_CONNECT_TIMEOUT)
        .timeout(NATIVE_HTTP_REQUEST_TIMEOUT)
        .build()
        .expect("build the bounded native HTTPS client")
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
pub(crate) fn native_async_https_client() -> reqwest::Client {
    install_tls_crypto_provider();
    reqwest::Client::builder()
        .connect_timeout(NATIVE_HTTP_CONNECT_TIMEOUT)
        .timeout(NATIVE_HTTP_REQUEST_TIMEOUT)
        .build()
        .expect("build the bounded native async HTTPS client")
}

#[derive(Clone)]
struct ProfileRetryMailbox {
    pending: Arc<Mutex<bool>>,
    wake: mpsc::SyncSender<()>,
}

impl ProfileRetryMailbox {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn new() -> (Self, mpsc::Receiver<()>) {
        let (wake, receiver) = mpsc::sync_channel(1);
        (
            Self {
                pending: Arc::new(Mutex::new(false)),
                wake,
            },
            receiver,
        )
    }

    fn request(&self) {
        let Ok(mut pending) = self.pending.lock() else {
            return;
        };
        *pending = true;
        let _ = self.wake.try_send(());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn take(&self) -> bool {
        self.pending
            .lock()
            .is_ok_and(|mut pending| std::mem::take(&mut *pending))
    }
}

#[derive(Clone)]
struct ProfileRuntime {
    admission: Arc<ProfileWorkAdmission>,
    coordinator: Arc<std::sync::Mutex<profile::ProfileCoordinator>>,
    core: NativeCore,
    lifecycle: DesktopLifecycle,
    online_gate: OnlineFeatureGate,
    retry: ProfileRetryMailbox,
    usage_sync: PendingUsageSynchronization,
}

#[derive(Default)]
struct ProfileWorkAdmission {
    idle: Condvar,
    state: Mutex<ProfileWorkState>,
}

#[derive(Default)]
struct ProfileWorkState {
    in_flight: usize,
    paused: bool,
    rerun: Option<ProfileRetryMailbox>,
}

impl ProfileWorkAdmission {
    fn try_start(
        self: &Arc<Self>,
        retry_if_busy: Option<&ProfileRetryMailbox>,
    ) -> Option<ProfileAttemptGuard> {
        let mut state = self.state.lock().ok()?;
        if state.paused {
            if let Some(retry) = retry_if_busy {
                state.rerun = Some(retry.clone());
            }
            return None;
        }
        if state.in_flight > 0 {
            if let Some(retry) = retry_if_busy {
                state.rerun = Some(retry.clone());
            }
            return None;
        }
        state.in_flight = 1;
        state.rerun = None;
        Some(ProfileAttemptGuard(Arc::clone(self)))
    }

    fn pause(&self) -> Result<(), ()> {
        let mut state = self.state.lock().map_err(|_| ())?;
        state.paused = true;
        while state.in_flight > 0 {
            state = self.idle.wait(state).map_err(|_| ())?;
        }
        Ok(())
    }

    fn resume(&self) -> Result<(), ()> {
        let mut state = self.state.lock().map_err(|_| ())?;
        state.paused = false;
        Ok(())
    }

    #[cfg(test)]
    fn is_paused(&self) -> bool {
        self.state.lock().is_ok_and(|state| state.paused)
    }
}

struct ProfileAttemptGuard(Arc<ProfileWorkAdmission>);

impl Drop for ProfileAttemptGuard {
    fn drop(&mut self) {
        let Ok(mut state) = self.0.state.lock() else {
            return;
        };
        state.in_flight = state.in_flight.saturating_sub(1);
        let rerun = if state.in_flight == 0 && !state.paused {
            state.rerun.take()
        } else {
            None
        };
        if state.in_flight == 0 {
            self.0.idle.notify_all();
        }
        drop(state);
        if let Some(retry) = rerun {
            retry.request();
        }
    }
}

pub(crate) struct ProfilePauseGuard<'a> {
    runtime: &'a ProfileRuntime,
    resume_on_drop: bool,
}

impl ProfilePauseGuard<'_> {
    pub(crate) fn keep_paused(mut self) {
        self.resume_on_drop = false;
    }
}

impl Drop for ProfilePauseGuard<'_> {
    fn drop(&mut self) {
        if self.resume_on_drop && self.runtime.admission.resume().is_ok() {
            self.runtime.trigger();
        }
    }
}

impl ProfileRuntime {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn start(
        lifecycle: DesktopLifecycle,
        app: AppHandle,
        online_gate: OnlineFeatureGate,
        coordinator: Arc<std::sync::Mutex<profile::ProfileCoordinator>>,
        usage_sync: PendingUsageSynchronization,
    ) -> std::io::Result<Self> {
        let runtime_lifecycle = lifecycle.clone();
        let (retry, requests) = ProfileRetryMailbox::new();
        let worker_retry = retry.clone();
        let runtime = Self {
            admission: Arc::new(ProfileWorkAdmission::default()),
            coordinator,
            core: app.state::<NativeCore>().inner().clone(),
            lifecycle: runtime_lifecycle,
            online_gate,
            retry,
            usage_sync,
        };
        let worker_runtime = runtime.clone();
        std::thread::Builder::new()
            .name("profile-provisioning-retry".to_owned())
            .spawn(move || {
                loop {
                    match requests.recv_timeout(Duration::from_secs(300)) {
                        Ok(()) => {
                            if !worker_retry.take() {
                                continue;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                    let _ = worker_runtime.attempt();
                }
            })?;
        Ok(runtime)
    }

    fn trigger(&self) {
        self.retry.request();
    }

    fn attempt(&self) -> Result<Option<SanitizedProfileOutcome>, String> {
        if self.online_gate.is_paused() {
            return Ok(None);
        }
        let Some(_attempt) = self.admission.try_start(Some(&self.retry)) else {
            return Ok(None);
        };
        if self.online_gate.is_paused() {
            return Ok(None);
        }
        let attempt = self
            .coordinator
            .lock()
            .map_err(|_| "Profile Pending".to_owned())?
            .retry_pending()
            .map_err(|_| "Profile Pending".to_owned());
        eprintln!("{}", profile_attempt_metric(&attempt));
        let Some(provisioned) = attempt? else {
            return Ok(None);
        };
        self.usage_sync
            .install_authority(provisioned.activation)
            .map_err(str::to_owned)?;
        self.core
            .set_profile_outcome(provisioned.profile.clone())
            .map_err(str::to_owned)?;
        self.usage_sync.request();
        Ok(Some(provisioned.profile))
    }

    fn attempt_now(&self) -> Result<Option<SanitizedProfileOutcome>, String> {
        self.attempt()
    }

    fn recover_profile(
        &self,
        touch_grass_id: &str,
        recovery_key: &profile::Secret,
    ) -> Result<(), String> {
        if self.online_gate.is_paused() {
            return Err("Profile recovery unavailable".to_owned());
        }
        let Some(_attempt) = self.admission.try_start(None) else {
            return Err("Profile recovery unavailable".to_owned());
        };
        let _usage_pause = self
            .usage_sync
            .pause_for_update()
            .map_err(|_| "Profile recovery unavailable".to_owned())?;
        let recovered = {
            let coordinator = self
                .coordinator
                .lock()
                .map_err(|_| "Profile recovery unavailable".to_owned())?;
            if coordinator
                .complete_local_recovery_if_ready(touch_grass_id)
                .map_err(|_| "Profile recovery unavailable".to_owned())?
            {
                self.usage_sync.request();
                return Ok(());
            }
            coordinator
                .recover_profile(touch_grass_id, recovery_key)
                .map_err(|_| "Profile recovery unavailable".to_owned())?
        };
        match &recovered.profile {
            SanitizedProfileOutcome::Ready { .. } => {}
            SanitizedProfileOutcome::NotAuthorized | SanitizedProfileOutcome::ProfilePending => {
                return Err("Profile recovery unavailable".to_owned());
            }
        }
        self.usage_sync
            .recover_authority(recovered.profile, recovered.activation)
            .map_err(|_| "Profile recovery unavailable".to_owned())?;
        {
            let coordinator = self
                .coordinator
                .lock()
                .map_err(|_| "Profile recovery unavailable".to_owned())?;
            coordinator
                .mark_recovery_locally_committed()
                .map_err(|_| "Profile recovery unavailable".to_owned())?;
            coordinator
                .complete_recovery()
                .map_err(|_| "Profile recovery unavailable".to_owned())?;
        }
        self.usage_sync.request();
        Ok(())
    }

    fn manage_macs<T>(
        &self,
        operation: impl FnOnce(&profile::ProfileCoordinator) -> Result<T, profile::ProfileError>,
    ) -> Result<T, profile::ProfileError> {
        let unavailable = || profile::ProfileError::message("Connected Macs unavailable");
        if self.online_gate.is_paused() {
            return Err(unavailable());
        }
        let _attempt = self.admission.try_start(None).ok_or_else(unavailable)?;
        let coordinator = self.coordinator.lock().map_err(|_| unavailable())?;
        operation(&coordinator)
    }

    fn reveal_recovery_key(
        &self,
        authorization: SettingsProfileAuthorization,
    ) -> Result<String, String> {
        self.coordinator
            .lock()
            .map_err(|_| "Recovery Key unavailable".to_owned())?
            .recovery_key(authorization)
            .map(|key| key.expose().to_owned())
            .map_err(|_| "Recovery Key unavailable".to_owned())
    }

    fn update_display_name(
        &self,
        authorization: SettingsProfileAuthorization,
        display_name: &str,
    ) -> Result<(), String> {
        if self.online_gate.is_paused() {
            return Err("Display Name update unavailable".to_owned());
        }
        let Some(_attempt) = self.admission.try_start(None) else {
            return Err("Display Name update unavailable".to_owned());
        };
        let profile = self
            .coordinator
            .lock()
            .map_err(|_| "Display Name update unavailable".to_owned())?
            .update_display_name(authorization, display_name)
            .map_err(|_| "Display Name update unavailable".to_owned())?;
        self.core
            .set_profile_outcome(profile)
            .map_err(|_| "Display Name update unavailable".to_owned())
    }

    fn recovery_key_suffix(&self) -> Option<String> {
        profile::production_recovery_key_suffix(&self.lifecycle)
    }

    fn pause_for_update(&self) -> Result<ProfilePauseGuard<'_>, ()> {
        self.admission.pause()?;
        Ok(ProfilePauseGuard {
            runtime: self,
            resume_on_drop: true,
        })
    }
}

#[cfg(target_os = "macos")]
fn configure_macos_panel(panel: &WebviewWindow) -> tauri::Result<()> {
    use objc2_app_kit::{NSWindow, NSWindowCollectionBehavior};

    panel.with_webview(|webview| unsafe {
        let window: &NSWindow = &*webview.ns_window().cast();
        let behavior = window.collectionBehavior()
            | NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Transient
            | NSWindowCollectionBehavior::IgnoresCycle;
        window.setCollectionBehavior(behavior);
    })?;

    Ok(())
}

#[cfg(target_os = "macos")]
fn configure_macos_window_for_current_space(window: &WebviewWindow) -> tauri::Result<()> {
    use objc2_app_kit::{NSWindow, NSWindowCollectionBehavior};

    window.with_webview(|webview| unsafe {
        let window: &NSWindow = &*webview.ns_window().cast();
        let behavior = window.collectionBehavior() | NSWindowCollectionBehavior::MoveToActiveSpace;
        window.setCollectionBehavior(behavior);
    })?;

    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Frame {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

fn panel_origin(tray: Frame, panel: LogicalSize<f64>, monitor: Frame) -> LogicalPosition<f64> {
    let desired_x = tray.x + (tray.width - panel.width) / 2.0;
    let desired_y = tray.y + tray.height + 6.0;
    let inset = 8.0;
    let min_x = monitor.x + inset;
    let max_x = (monitor.x + monitor.width - panel.width - inset).max(min_x);
    let min_y = monitor.y + inset;
    let max_y = (monitor.y + monitor.height - panel.height - inset).max(min_y);

    LogicalPosition::new(desired_x.clamp(min_x, max_x), desired_y.clamp(min_y, max_y))
}

fn menu_bar_anchor(
    tray: Frame,
    click: Option<LogicalPosition<f64>>,
    monitor: Frame,
    bar_height: f64,
) -> Option<Frame> {
    let in_menu_bar = |x, y| {
        x >= monitor.x
            && x < monitor.x + monitor.width
            && y >= monitor.y
            && y < monitor.y + bar_height
    };
    let valid_tray = tray.width > 0.0
        && tray.width < monitor.width
        && tray.height > 0.0
        && tray.height <= bar_height + 1.0
        && in_menu_bar(tray.x + tray.width / 2.0, tray.y + tray.height / 2.0);
    if let Some(click) = click {
        if !in_menu_bar(click.x, click.y) {
            return None;
        }
        if !valid_tray || click.x < tray.x || click.x > tray.x + tray.width {
            return Some(Frame {
                x: click.x,
                y: monitor.y,
                width: 0.0,
                height: bar_height,
            });
        }
    }
    valid_tray.then_some(tray)
}

struct TrayAnchor {
    rect: Rect,
    click: Option<Position>,
    menu_bar_height: f64,
}

fn tray_anchor(
    tray: &TrayIcon,
    event: Option<(Rect, PhysicalPosition<f64>)>,
) -> Option<TrayAnchor> {
    #[cfg(target_os = "macos")]
    {
        use objc2::MainThreadMarker;
        use objc2_app_kit::{NSEvent, NSScreen, NSStatusBar};

        // The status item's host window can have a different frame from the button.
        let clicked = event.is_some();
        let geometry = tray.with_inner_tray_icon(move |inner| {
            let main = MainThreadMarker::new()?;
            let button = inner.ns_status_item()?.button(main)?;
            let window = button.window()?;
            let bounds =
                window.convertRectToScreen(button.convertRect_toView(button.bounds(), None));
            let desktop_top = NSScreen::screens(main).firstObject()?.frame().size.height;
            let rect = Rect {
                position: LogicalPosition::new(
                    bounds.origin.x,
                    desktop_top - (bounds.origin.y + bounds.size.height),
                )
                .into(),
                size: LogicalSize::new(bounds.size.width, bounds.size.height).into(),
            };
            let click = clicked.then(|| {
                let mouse = NSEvent::mouseLocation();
                LogicalPosition::new(mouse.x, desktop_top - mouse.y).into()
            });
            let top_inset = window
                .screen()
                .map_or(0.0, |screen| screen.safeAreaInsets().top);
            let menu_bar_height = NSStatusBar::systemStatusBar().thickness().max(top_inset);
            Some(TrayAnchor {
                rect,
                click,
                menu_bar_height,
            })
        });
        if let Ok(Some(anchor)) = geometry {
            return Some(anchor);
        }
    }
    let (rect, click) = match event {
        Some((rect, position)) => (rect, Some(position.into())),
        None => (tray.rect().ok().flatten()?, None),
    };
    Some(TrayAnchor {
        rect,
        click,
        menu_bar_height: 24.0,
    })
}

#[derive(Debug, PartialEq)]
enum PanelPlacement {
    BelowIcon(LogicalPosition<f64>),
    Retry,
    MenuBarCorner,
}

fn panel_placement(anchor: Option<LogicalPosition<f64>>, remaining_retries: u8) -> PanelPlacement {
    match anchor {
        Some(origin) => PanelPlacement::BelowIcon(origin),
        None if remaining_retries > 0 => PanelPlacement::Retry,
        None => PanelPlacement::MenuBarCorner,
    }
}

fn menu_bar_corner(
    top_left: LogicalPosition<f64>,
    work_width: f64,
    panel_width: f64,
) -> LogicalPosition<f64> {
    LogicalPosition::new(
        top_left.x + (work_width - panel_width - 8.0).max(8.0),
        top_left.y + 8.0,
    )
}

fn anchored_panel_origin(
    panel: &WebviewWindow,
    anchor: Option<TrayAnchor>,
) -> tauri::Result<Option<LogicalPosition<f64>>> {
    if let Some(anchor) = anchor {
        let mut button_origin = None;
        let size = panel.outer_size()?.to_logical(panel.scale_factor()?);
        for monitor in panel.available_monitors()? {
            let scale = monitor.scale_factor();
            let origin = monitor.position().to_logical::<f64>(scale);
            let screen = monitor.size().to_logical::<f64>(scale);
            let display = Frame {
                x: origin.x,
                y: origin.y,
                width: screen.width,
                height: screen.height,
            };
            let position = anchor.rect.position.to_logical::<f64>(scale);
            let item = anchor.rect.size.to_logical::<f64>(scale);
            let tray = Frame {
                x: position.x,
                y: position.y,
                width: item.width,
                height: item.height,
            };
            // An auto-hidden menu bar reserves no work area.
            let work_top = monitor.work_area().position.to_logical::<f64>(scale).y;
            let bar_height = (work_top - origin.y).max(anchor.menu_bar_height);
            let click = anchor.click.map(|point| point.to_logical(scale));
            if let Some(tray) = menu_bar_anchor(tray, click, display, bar_height) {
                return Ok(Some(panel_origin(tray, size, display)));
            }
            // Keyboard activation can leave the pointer outside the menu bar.
            if let Some(tray) = menu_bar_anchor(tray, None, display, bar_height) {
                button_origin = Some(panel_origin(tray, size, display));
            }
        }
        return Ok(button_origin);
    }
    Ok(None)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TrayForegroundDestination {
    Onboarding,
    Panel,
}

fn tray_foreground_destination(bootstrap_required: bool) -> TrayForegroundDestination {
    if bootstrap_required {
        TrayForegroundDestination::Onboarding
    } else {
        TrayForegroundDestination::Panel
    }
}

#[cfg(debug_assertions)]
struct DevelopmentPanelFixture;

fn panel_fixture_active(app: &AppHandle) -> bool {
    #[cfg(debug_assertions)]
    {
        app.try_state::<DevelopmentPanelFixture>().is_some()
    }
    #[cfg(not(debug_assertions))]
    {
        let _ = app;
        false
    }
}

fn show_panel(
    app: &AppHandle,
    anchor: Option<TrayAnchor>,
    remaining_retries: u8,
) -> tauri::Result<bool> {
    let destination =
        app.try_state::<DesktopLifecycle>()
            .map_or(TrayForegroundDestination::Panel, |lifecycle| {
                tray_foreground_destination(
                    lifecycle.should_show_bootstrap() && !panel_fixture_active(app),
                )
            });
    match destination {
        TrayForegroundDestination::Onboarding => {
            show_onboarding(app)?;
            return Ok(false);
        }
        TrayForegroundDestination::Panel => {}
    }

    let Some(panel) = app.get_webview_window(PANEL_LABEL) else {
        return Ok(false);
    };

    let origin = match panel_placement(anchored_panel_origin(&panel, anchor)?, remaining_retries) {
        PanelPlacement::BelowIcon(origin) => origin,
        PanelPlacement::Retry => {
            retry_manual_launch(app, remaining_retries - 1);
            return Ok(false);
        }
        PanelPlacement::MenuBarCorner => {
            let monitor = panel.current_monitor()?.or(panel.primary_monitor()?);
            // Wayland has no primary monitor, and a hidden window has no current
            // monitor. Use any monitor so that the panel can open.
            let monitor = match monitor {
                Some(monitor) => Some(monitor),
                None => panel.available_monitors()?.into_iter().next(),
            };
            let Some(monitor) = monitor else {
                return Ok(false);
            };
            let area = monitor.work_area();
            let scale = monitor.scale_factor();
            menu_bar_corner(
                area.position.to_logical(scale),
                area.size.to_logical::<f64>(scale).width,
                panel
                    .outer_size()?
                    .to_logical::<f64>(panel.scale_factor()?)
                    .width,
            )
        }
    };
    panel.set_position(origin)?;
    panel.show()?;
    panel.set_focus()?;
    if let Some(updates) = app.try_state::<UpdateRuntime>() {
        updates.request_automatic_check();
    }
    if let Some(core) = app.try_state::<NativeCore>() {
        let _ = core.request_refresh(RefreshSource::StalePanelOpen);
    }
    Ok(true)
}

fn toggle_panel(tray: &TrayIcon, rect: Rect, position: PhysicalPosition<f64>) -> tauri::Result<()> {
    let app = tray.app_handle();
    let destination =
        app.try_state::<DesktopLifecycle>()
            .map_or(TrayForegroundDestination::Panel, |lifecycle| {
                tray_foreground_destination(
                    lifecycle.should_show_bootstrap() && !panel_fixture_active(app),
                )
            });
    if destination == TrayForegroundDestination::Panel
        && let Some(panel) = app.get_webview_window(PANEL_LABEL)
        && panel.is_visible()?
    {
        panel.hide()?;
        return Ok(());
    }

    show_panel(app, tray_anchor(tray, Some((rect, position))), 0)?;
    Ok(())
}

fn show_panel_add_tokenmaxxer(app: &AppHandle) -> tauri::Result<()> {
    cancel_pending_panel_open(app);
    if show_panel(
        app,
        app.tray_by_id("touchgrassbar")
            .and_then(|tray| tray_anchor(&tray, None)),
        0,
    )? {
        let Some(actions) = app.try_state::<PanelActionState>() else {
            return Ok(());
        };
        actions
            .add_tokenmaxxer_pending
            .store(true, Ordering::Release);
        app.emit(PANEL_ADD_TOKENMAXXER_EVENT, ())?;
    }
    Ok(())
}

#[tauri::command]
fn hide_panel(window: WebviewWindow, app: AppHandle) -> Result<(), String> {
    require_panel(&window)?;
    cancel_pending_panel_open(&app);
    if let Some(panel) = app.get_webview_window(PANEL_LABEL) {
        panel.hide().map_err(|_| "panel unavailable".to_owned())?;
    }
    Ok(())
}

#[tauri::command]
fn take_panel_add_tokenmaxxer_request(
    window: WebviewWindow,
    actions: State<'_, PanelActionState>,
) -> Result<bool, String> {
    require_panel(&window)?;
    Ok(actions
        .add_tokenmaxxer_pending
        .swap(false, Ordering::AcqRel))
}

fn show_onboarding(app: &AppHandle) -> tauri::Result<()> {
    if let Some(window) = app.get_webview_window(ONBOARDING_LABEL) {
        window.show()?;
        window.set_focus()?;
    }
    Ok(())
}

fn show_settings(app: &AppHandle, section: SettingsSection) -> tauri::Result<()> {
    cancel_pending_panel_open(app);
    if let Some(lifecycle) = app.try_state::<DesktopLifecycle>() {
        lifecycle.request_settings_section(section);
    }
    if let Some(window) = app.get_webview_window(SETTINGS_LABEL) {
        window.show()?;
        window.set_focus()?;
        window.emit(
            SETTINGS_NAVIGATION_EVENT,
            SettingsNavigationRequest { section },
        )?;
    }
    Ok(())
}

#[tauri::command]
fn open_settings(window: WebviewWindow, app: AppHandle) -> Result<(), String> {
    require_panel(&window)?;
    show_settings(&app, SettingsSection::General).map_err(|_| "settings unavailable".to_owned())
}

fn require_panel(window: &WebviewWindow) -> Result<(), String> {
    (window.label() == PANEL_LABEL)
        .then_some(())
        .ok_or_else(|| "command unavailable for this window".to_owned())
}

fn bounded_panel_height(height: f64) -> Result<f64, &'static str> {
    if !height.is_finite() || height <= 0.0 {
        return Err("invalid panel height");
    }

    Ok(height.ceil().clamp(MIN_PANEL_HEIGHT, MAX_PANEL_HEIGHT))
}

fn cancel_pending_panel_open(app: &AppHandle) {
    app.state::<PanelActionState>()
        .launch_request
        .fetch_add(1, Ordering::Relaxed);
}

fn retry_manual_launch(app: &AppHandle, remaining_retries: u8) {
    let request = app
        .state::<PanelActionState>()
        .launch_request
        .load(Ordering::Relaxed);
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let app = handle.clone();
        let _ = handle.run_on_main_thread(move || {
            if app
                .state::<PanelActionState>()
                .launch_request
                .load(Ordering::Relaxed)
                == request
            {
                try_manual_launch_surface(&app, remaining_retries);
            }
        });
    });
}

fn show_manual_launch_surface(app: &AppHandle) {
    cancel_pending_panel_open(app);
    try_manual_launch_surface(app, 10);
}

fn try_manual_launch_surface(app: &AppHandle, remaining_retries: u8) {
    let anchor = app
        .tray_by_id("touchgrassbar")
        .and_then(|tray| tray_anchor(&tray, None));
    if show_panel(app, anchor, remaining_retries).is_err() {
        eprintln!("manual-launch:surface-unavailable");
    }
}

fn handle_secondary_launch(app: &AppHandle, arguments: Vec<String>, _working_directory: String) {
    if arguments.iter().any(|argument| argument == "--background") {
        return;
    }
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || show_manual_launch_surface(&handle));
}

#[tauri::command]
fn resize_panel(window: WebviewWindow, height: f64) -> Result<(), String> {
    require_panel(&window)?;
    let bounded_height = bounded_panel_height(height).map_err(str::to_owned)?;
    let available_height = window
        .current_monitor()
        .ok()
        .flatten()
        .map(|monitor| f64::from(monitor.work_area().size.height) / monitor.scale_factor() - 16.0)
        .unwrap_or(MAX_PANEL_HEIGHT);
    window
        .set_size(LogicalSize::new(
            PANEL_WIDTH,
            bounded_height.min(available_height),
        ))
        .map_err(|_| "panel unavailable".to_owned())
}

#[tauri::command]
async fn get_doomerboard(
    window: WebviewWindow,
    runtime: State<'_, doomerboard::DoomerboardRuntime>,
    profile_key: String,
    query: doomerboard::DoomerboardQueryV1,
    request_id: String,
) -> Result<doomerboard::DoomerboardViewV1, String> {
    require_panel(&window)?;
    let runtime = runtime.inner().clone();
    runtime
        .begin_read(&request_id)
        .map_err(|()| "Doomerboard unavailable".to_owned())?;
    let read_runtime = runtime.clone();
    let read_profile_key = profile_key;
    let read_request_id = request_id.clone();
    let started = Instant::now();
    let capture_epoch = diagnostics::capture_epoch();
    match tauri::async_runtime::spawn_blocking(move || {
        read_runtime.read(&read_request_id, &read_profile_key, query)
    })
    .await
    {
        Ok(view) => Ok(view),
        Err(_) => {
            runtime.abandon_failed_read(&request_id, query, started.elapsed(), capture_epoch);
            Err("Doomerboard unavailable".to_owned())
        }
    }
}

#[tauri::command]
async fn get_computer_usage(
    window: WebviewWindow,
    runtime: State<'_, doomerboard::DoomerboardRuntime>,
    profile_key: String,
) -> Result<doomerboard::ComputerUsageViewV1, String> {
    require_panel(&window)?;
    let runtime = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || runtime.computer_usage(&profile_key))
        .await
        .map_err(|_| "Usage by computer unavailable".to_owned())
}

#[tauri::command]
fn cancel_doomerboard_read(
    window: WebviewWindow,
    runtime: State<'_, doomerboard::DoomerboardRuntime>,
    request_id: String,
) -> Result<(), String> {
    require_panel(&window)?;
    runtime.cancel_read(&request_id);
    Ok(())
}

#[tauri::command]
async fn add_tokenmaxxer(
    window: WebviewWindow,
    runtime: State<'_, doomerboard::DoomerboardRuntime>,
    profile_key: String,
    touch_grass_id: String,
) -> Result<doomerboard::AddTokenmaxxerOutcomeV1, String> {
    require_panel(&window)?;
    let runtime = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || runtime.add(&profile_key, &touch_grass_id))
        .await
        .map_err(|_| "Add friend unavailable".to_owned())
}

#[tauri::command]
async fn remove_tokenmaxxer(
    window: WebviewWindow,
    runtime: State<'_, doomerboard::DoomerboardRuntime>,
    profile_key: String,
    touch_grass_id: String,
) -> Result<bool, String> {
    require_panel(&window)?;
    let runtime = runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || runtime.remove(&profile_key, &touch_grass_id))
        .await
        .map_err(|_| "Remove friend unavailable".to_owned())
}

#[tauri::command]
fn get_sanitized_state(
    window: WebviewWindow,
    core: State<'_, NativeCore>,
) -> Result<SanitizedDesktopStateV3, String> {
    require_panel(&window)?;
    core.panel_state().map_err(str::to_owned)
}

#[tauri::command]
async fn request_refresh(
    window: WebviewWindow,
    core: State<'_, NativeCore>,
    usage_sync: State<'_, PendingUsageSynchronization>,
) -> Result<RefreshReceipt, String> {
    require_panel(&window)?;
    usage_sync.request();
    let core = core.inner().clone();
    let receipt = core
        .request_refresh(RefreshSource::Manual)
        .map_err(str::to_owned)?;
    tauri::async_runtime::spawn_blocking(move || core.wait_for_refresh_completion())
        .await
        .map_err(|_| "refresh completion unavailable".to_owned())?
        .map_err(str::to_owned)?;
    Ok(receipt)
}

fn request_native_refresh(app: &AppHandle) -> Result<(), String> {
    if let Some(usage_sync) = app.try_state::<PendingUsageSynchronization>() {
        usage_sync.request();
    }
    app.state::<NativeCore>()
        .request_refresh(RefreshSource::Manual)
        .map_err(str::to_owned)?;
    Ok(())
}

fn require_settings(window: &WebviewWindow) -> Result<(), String> {
    (window.label() == SETTINGS_LABEL)
        .then_some(())
        .ok_or_else(|| "command unavailable for this window".to_owned())
}

fn require_onboarding(window: &WebviewWindow) -> Result<(), String> {
    (window.label() == ONBOARDING_LABEL)
        .then_some(())
        .ok_or_else(|| "command unavailable for this window".to_owned())
}

fn require_settings_or_onboarding(window: &WebviewWindow) -> Result<(), String> {
    matches!(window.label(), SETTINGS_LABEL | ONBOARDING_LABEL)
        .then_some(())
        .ok_or_else(|| "command unavailable for this window".to_owned())
}

fn require_panel_or_settings(window: &WebviewWindow) -> Result<(), String> {
    matches!(window.label(), PANEL_LABEL | SETTINGS_LABEL)
        .then_some(())
        .ok_or_else(|| "command unavailable for this window".to_owned())
}

#[tauri::command]
async fn open_provider_installation_guide(
    window: WebviewWindow,
    provider: providers::CodingProvider,
) -> Result<(), String> {
    require_settings_or_onboarding(&window)?;
    tauri::async_runtime::spawn_blocking(move || provider_installation::open(provider))
        .await
        .map_err(|_| "installation guide unavailable".to_owned())?
        .map_err(str::to_owned)
}

#[tauri::command]
fn get_update_state(
    window: WebviewWindow,
    runtime: State<'_, UpdateRuntime>,
) -> Result<UpdateStateV1, String> {
    require_panel_or_settings(&window)?;
    Ok(runtime.state())
}

#[tauri::command]
fn check_for_updates(
    window: WebviewWindow,
    runtime: State<'_, UpdateRuntime>,
) -> Result<UpdateStateV1, String> {
    require_panel_or_settings(&window)?;
    Ok(runtime.request_manual_check())
}

#[tauri::command]
fn install_update(
    window: WebviewWindow,
    runtime: State<'_, UpdateRuntime>,
) -> Result<UpdateStateV1, String> {
    require_panel_or_settings(&window)?;
    Ok(runtime.request_install())
}

#[tauri::command]
fn retry_update(
    window: WebviewWindow,
    runtime: State<'_, UpdateRuntime>,
) -> Result<UpdateStateV1, String> {
    require_panel_or_settings(&window)?;
    Ok(runtime.retry())
}

#[tauri::command]
fn set_automatic_update_checks(
    window: WebviewWindow,
    runtime: State<'_, UpdateRuntime>,
    enabled: bool,
) -> Result<UpdateStateV1, String> {
    require_settings(&window)?;
    Ok(runtime.set_automatic_checks_enabled(enabled))
}

#[tauri::command]
fn open_latest_dmg(window: WebviewWindow, runtime: State<'_, UpdateRuntime>) -> Result<(), String> {
    require_panel_or_settings(&window)?;
    runtime.open_latest_dmg().map_err(str::to_owned)
}

#[tauri::command]
fn open_source_repository(
    window: WebviewWindow,
    runtime: State<'_, UpdateRuntime>,
) -> Result<(), String> {
    require_settings(&window)?;
    runtime.open_source_repository().map_err(str::to_owned)
}

fn require_profile_settings(
    window: &WebviewWindow,
    lifecycle: &DesktopLifecycle,
) -> Result<SettingsProfileAuthorization, String> {
    require_settings(window)?;
    lifecycle
        .authorize_profile_settings()
        .ok_or_else(|| "command unavailable for this section".to_owned())
}

#[tauri::command]
fn get_bootstrap_state(
    window: WebviewWindow,
    lifecycle: State<'_, DesktopLifecycle>,
) -> Result<BootstrapStateV4, String> {
    require_onboarding(&window)?;
    Ok(lifecycle.bootstrap_state(&window.package_info().version.to_string()))
}

#[tauri::command]
async fn complete_bootstrap(
    window: WebviewWindow,
    app: AppHandle,
    display_name: String,
) -> Result<BootstrapStateV4, String> {
    require_onboarding(&window)?;
    let lifecycle = app.state::<DesktopLifecycle>().inner().clone();
    let version = app.package_info().version.to_string();
    let current = lifecycle.bootstrap_state(&version);
    if lifecycle.bootstrap_completion_ready() {
        return Ok(current);
    }
    if current.profile_provisioning != lifecycle::ProfileProvisioningStatus::Ready {
        lifecycle
            .complete_bootstrap(&display_name)
            .map_err(str::to_owned)?;
        app.state::<NativeCore>()
            .set_profile_outcome(SanitizedProfileOutcome::ProfilePending)
            .map_err(str::to_owned)?;
    }
    let runtime = app.state::<ProfileRuntime>().inner().clone();
    let _ = tauri::async_runtime::spawn_blocking(move || runtime.attempt_now()).await;
    let state = lifecycle.bootstrap_state(&version);
    if state.profile_provisioning == lifecycle::ProfileProvisioningStatus::Ready
        && !lifecycle.bootstrap_completion_ready()
    {
        return Err("Recovery Key pending".to_owned());
    }
    Ok(state)
}

#[tauri::command]
async fn connect_mac(
    window: WebviewWindow,
    profile_runtime: State<'_, ProfileRuntime>,
    touch_grass_id: String,
    pairing_code: String,
) -> Result<profile::MacResult, String> {
    require_onboarding(&window)?;
    let pairing_code = profile::Secret::new(pairing_code);
    let runtime = profile_runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let linked = match runtime
            .manage_macs(|coordinator| coordinator.connect_mac(&touch_grass_id, &pairing_code))
        {
            Ok(linked) => linked,
            Err(error) => return error.pairing_failure(),
        };
        if runtime
            .usage_sync
            .install_authority(linked.activation)
            .and_then(|_| runtime.core.set_profile_outcome(linked.profile))
            .is_err()
        {
            return profile::MacResult::Unavailable;
        }
        runtime.usage_sync.request();
        profile::MacResult::Connected
    })
    .await
    .map_err(|_| "Mac connection unavailable".to_owned())
}

#[tauri::command]
async fn manage_macs(
    window: WebviewWindow,
    lifecycle: State<'_, DesktopLifecycle>,
    profile_runtime: State<'_, ProfileRuntime>,
    operation: profile::MacOperation,
) -> Result<profile::MacResult, String> {
    let authorization = require_profile_settings(&window, &lifecycle)?;
    let runtime = profile_runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        runtime
            .manage_macs(|coordinator| coordinator.manage_macs(authorization, operation))
            .unwrap_or(profile::MacResult::Unavailable)
    })
    .await
    .map_err(|_| "Mac connection unavailable".to_owned())
}

#[tauri::command]
async fn recover_profile(
    window: WebviewWindow,
    profile_runtime: State<'_, ProfileRuntime>,
    touch_grass_id: String,
    recovery_key: String,
) -> Result<(), String> {
    require_settings_or_onboarding(&window)?;
    let recovery_key = profile::Secret::new(recovery_key);
    let runtime = profile_runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        runtime.recover_profile(&touch_grass_id, &recovery_key)
    })
    .await
    .map_err(|_| "Profile recovery unavailable".to_owned())?
}

fn associate_login_startup(app: &AppHandle) -> Result<(), ()> {
    #[cfg(debug_assertions)]
    if dev_instance::DevelopmentInstance::from_environment().is_some() {
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        let home = app.path().home_dir().map_err(|_| ())?;
        let executable = std::env::current_exe().map_err(|_| ())?;
        // An unpackaged development binary must not repair the installed app's entry.
        if executable.parent().and_then(|path| path.file_name())
            != Some(std::ffi::OsStr::new("MacOS"))
        {
            return Ok(());
        }
        login_startup::associate_legacy_entry(
            &home
                .join("Library/LaunchAgents")
                .join(format!("{}.plist", app.package_info().name)),
            &app.package_info().name,
            &executable,
            &app.config().identifier,
        )?;
    }
    #[cfg(not(target_os = "macos"))]
    let _ = app;
    Ok(())
}

fn launch_at_login_state(app: &AppHandle) -> LaunchAtLoginState {
    #[cfg(debug_assertions)]
    if dev_instance::DevelopmentInstance::from_environment().is_some() {
        return LaunchAtLoginState::Unavailable;
    }
    if !login_startup::supported() {
        return LaunchAtLoginState::Unavailable;
    }
    match app.autolaunch().is_enabled() {
        Ok(false) => LaunchAtLoginState::Available { enabled: false },
        Ok(true) => {
            #[cfg(target_os = "macos")]
            {
                let Ok(home) = app.path().home_dir() else {
                    return LaunchAtLoginState::Unavailable;
                };
                login_startup::legacy_state(
                    &home
                        .join("Library/LaunchAgents")
                        .join(format!("{}.plist", app.package_info().name)),
                )
            }
            #[cfg(not(target_os = "macos"))]
            {
                LaunchAtLoginState::Available { enabled: true }
            }
        }
        Err(_) => LaunchAtLoginState::Unavailable,
    }
}

#[tauri::command]
fn open_login_items_settings(window: WebviewWindow, app: AppHandle) -> Result<(), String> {
    require_settings(&window)?;
    #[cfg(target_os = "macos")]
    {
        app.run_on_main_thread(login_startup::open_system_settings)
            .map_err(|_| "Login settings unavailable".to_owned())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Err("Login settings unavailable".to_owned())
    }
}

fn settings_state_with_recovery_key_suffix(
    lifecycle: &DesktopLifecycle,
    launch_at_login: LaunchAtLoginState,
    profile_runtime: &ProfileRuntime,
) -> SettingsStateV5 {
    let mut state = lifecycle.settings_state(launch_at_login);
    if state.profile_provisioning == lifecycle::ProfileProvisioningStatus::Ready {
        state.recovery_key_suffix = profile_runtime.recovery_key_suffix();
    }
    state
}

#[cfg_attr(target_os = "linux", tauri::command(async))]
#[cfg_attr(not(target_os = "linux"), tauri::command)]
fn get_settings_state(
    window: WebviewWindow,
    app: AppHandle,
    lifecycle: State<'_, DesktopLifecycle>,
    profile_runtime: State<'_, ProfileRuntime>,
) -> Result<SettingsStateV5, String> {
    require_settings(&window)?;
    Ok(settings_state_with_recovery_key_suffix(
        &lifecycle,
        launch_at_login_state(&app),
        &profile_runtime,
    ))
}

#[cfg_attr(target_os = "linux", tauri::command(async))]
#[cfg_attr(not(target_os = "linux"), tauri::command)]
fn set_launch_at_login(
    window: WebviewWindow,
    app: AppHandle,
    lifecycle: State<'_, DesktopLifecycle>,
    profile_runtime: State<'_, ProfileRuntime>,
    enabled: bool,
) -> Result<SettingsStateV5, String> {
    require_settings(&window)?;
    #[cfg(debug_assertions)]
    if dev_instance::DevelopmentInstance::from_environment().is_some() {
        return Ok(settings_state_with_recovery_key_suffix(
            &lifecycle,
            LaunchAtLoginState::Unavailable,
            &profile_runtime,
        ));
    }
    if !login_startup::supported() {
        return Ok(settings_state_with_recovery_key_suffix(
            &lifecycle,
            LaunchAtLoginState::Unavailable,
            &profile_runtime,
        ));
    }
    let result = if enabled {
        app.autolaunch().enable()
    } else {
        app.autolaunch().disable()
    };
    let association_ok = !enabled || result.is_err() || associate_login_startup(&app).is_ok();
    let launch_at_login = if result.is_ok() && association_ok {
        launch_at_login_state(&app)
    } else {
        LaunchAtLoginState::Unavailable
    };
    Ok(settings_state_with_recovery_key_suffix(
        &lifecycle,
        launch_at_login,
        &profile_runtime,
    ))
}

fn account_database(window: &WebviewWindow) -> Option<std::path::PathBuf> {
    window
        .try_state::<database::PreparedDatabase>()
        .map(|database| database.path().to_owned())
}

#[tauri::command]
async fn get_provider_accounts(
    window: WebviewWindow,
    provider: providers::CodingProvider,
    page: u32,
) -> Result<AccountPage, String> {
    require_settings(&window)?;
    let Some(path) = account_database(&window) else {
        return Ok(AccountPage::Unavailable);
    };
    Ok(tauri::async_runtime::spawn_blocking(move || {
        providers::accounts::list(&path, provider, page)
    })
    .await
    .unwrap_or(AccountPage::Unavailable))
}

#[tauri::command]
async fn add_provider_account(
    window: WebviewWindow,
    core: State<'_, NativeCore>,
    provider: providers::CodingProvider,
    name: String,
) -> Result<AccountChange, String> {
    require_settings(&window)?;
    if !providers::accounts::valid_name(&name) {
        return Ok(AccountChange::Unavailable);
    }
    let Some(path) = account_database(&window) else {
        return Ok(AccountChange::Unavailable);
    };
    let (sender, receiver) = mpsc::sync_channel(1);
    if window
        .run_on_main_thread(move || {
            let _ = sender.send(providers::accounts::choose_folder(provider));
        })
        .is_err()
    {
        return Ok(AccountChange::Unavailable);
    }
    let outcome = tauri::async_runtime::spawn_blocking(move || match receiver.recv() {
        Ok(Ok(None)) => AccountChange::Cancelled,
        Ok(Ok(Some(folder)))
            if providers::accounts::add_named(&path, provider, &folder, &name, false).is_ok() =>
        {
            AccountChange::Saved
        }
        _ => AccountChange::Unavailable,
    })
    .await
    .unwrap_or(AccountChange::Unavailable);
    if matches!(outcome, AccountChange::Saved) {
        provider_setup::refresh_accounts(&core, provider).await;
    }
    Ok(outcome)
}

#[tauri::command]
async fn set_provider_account_connected(
    window: WebviewWindow,
    core: State<'_, NativeCore>,
    provider: providers::CodingProvider,
    slot: u32,
    connected: bool,
) -> Result<AccountChange, String> {
    require_settings(&window)?;
    let Some(path) = account_database(&window) else {
        return Ok(AccountChange::Unavailable);
    };
    let result = tauri::async_runtime::spawn_blocking(move || {
        providers::accounts::set_connected(&path, provider, slot, connected)
    })
    .await;
    if matches!(result, Ok(Ok(()))) {
        provider_setup::refresh_accounts(&core, provider).await;
        Ok(AccountChange::Saved)
    } else {
        Ok(AccountChange::Unavailable)
    }
}

#[cfg_attr(target_os = "linux", tauri::command(async))]
#[cfg_attr(not(target_os = "linux"), tauri::command)]
fn set_provider_enabled(
    window: WebviewWindow,
    app: AppHandle,
    lifecycle: State<'_, DesktopLifecycle>,
    profile_runtime: State<'_, ProfileRuntime>,
    core: State<'_, NativeCore>,
    provider: providers::CodingProvider,
    enabled: bool,
) -> Result<SettingsStateV5, String> {
    require_settings(&window)?;
    lifecycle
        .set_provider_enabled(provider, enabled)
        .map_err(str::to_owned)?;
    core.provider_enablement_changed(provider, enabled)
        .map_err(str::to_owned)?;
    core.request_provider_refresh().map_err(str::to_owned)?;
    Ok(settings_state_with_recovery_key_suffix(
        &lifecycle,
        launch_at_login_state(&app),
        &profile_runtime,
    ))
}

#[tauri::command]
fn set_menu_bar_quota_display(
    window: WebviewWindow,
    app: AppHandle,
    core: State<'_, NativeCore>,
    used: bool,
) -> Result<(), String> {
    require_panel_or_settings(&window)?;
    menu_bar::set_show_used_quota(used);
    #[cfg(debug_assertions)]
    if app
        .try_state::<menu_bar::PhysicalMenuBarFixture>()
        .is_some()
    {
        return Ok(());
    }
    // Redraw now. A later revision notice can redraw the same state again,
    // which is harmless.
    let headroom = core.menu_bar_headroom().map_err(str::to_owned)?;
    if let Some(tray) = app.tray_by_id("touchgrassbar") {
        apply_to_tray(&tray, &MenuBarPresentation::from(headroom).visible)
            .map_err(str::to_owned)?;
    }
    Ok(())
}

#[tauri::command]
fn select_settings_section(
    window: WebviewWindow,
    lifecycle: State<'_, DesktopLifecycle>,
    section: SettingsSection,
) -> Result<(), String> {
    require_settings(&window)?;
    lifecycle.request_settings_section(section);
    Ok(())
}

#[tauri::command]
async fn list_profile_macs(
    window: WebviewWindow,
    lifecycle: State<'_, DesktopLifecycle>,
    profile_runtime: State<'_, ProfileRuntime>,
) -> Result<Vec<profile::TrustedMac>, String> {
    let authorization = require_profile_settings(&window, &lifecycle)?;
    let runtime = profile_runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        runtime.manage_macs(|coordinator| coordinator.trusted_macs(authorization))
    })
    .await
    .map_err(|_| "Connected Macs unavailable".to_owned())?
    .map_err(|_| "Connected Macs unavailable".to_owned())
}

async fn rotate_recovery_key(
    window: WebviewWindow,
    app: AppHandle,
    lifecycle: State<'_, DesktopLifecycle>,
    profile_runtime: State<'_, ProfileRuntime>,
    forget_generation: Option<u64>,
) -> Result<SettingsStateV5, String> {
    let authorization = require_profile_settings(&window, &lifecycle)?;
    let runtime = profile_runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        runtime.manage_macs(|coordinator| match forget_generation {
            Some(generation) => coordinator.revoke_mac(authorization, generation),
            None => coordinator.replace_recovery_key(authorization),
        })
    })
    .await
    .map_err(|_| "Recovery Key unavailable".to_owned())?
    .map_err(|_| "Recovery Key unavailable".to_owned())?;
    Ok(settings_state_with_recovery_key_suffix(
        &lifecycle,
        launch_at_login_state(&app),
        &profile_runtime,
    ))
}

#[tauri::command]
async fn replace_recovery_key(
    window: WebviewWindow,
    app: AppHandle,
    lifecycle: State<'_, DesktopLifecycle>,
    profile_runtime: State<'_, ProfileRuntime>,
) -> Result<SettingsStateV5, String> {
    rotate_recovery_key(window, app, lifecycle, profile_runtime, None).await
}

#[tauri::command]
async fn revoke_profile_mac(
    window: WebviewWindow,
    app: AppHandle,
    lifecycle: State<'_, DesktopLifecycle>,
    profile_runtime: State<'_, ProfileRuntime>,
    generation: u64,
) -> Result<SettingsStateV5, String> {
    rotate_recovery_key(window, app, lifecycle, profile_runtime, Some(generation)).await
}

#[tauri::command]
async fn reveal_recovery_key(
    window: WebviewWindow,
    lifecycle: State<'_, DesktopLifecycle>,
    profile_runtime: State<'_, ProfileRuntime>,
) -> Result<String, String> {
    let authorization = require_profile_settings(&window, &lifecycle)?;
    let runtime = profile_runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || runtime.reveal_recovery_key(authorization))
        .await
        .map_err(|_| "Recovery Key unavailable".to_owned())?
}

#[tauri::command]
async fn update_profile_display_name(
    window: WebviewWindow,
    app: AppHandle,
    lifecycle: State<'_, DesktopLifecycle>,
    profile_runtime: State<'_, ProfileRuntime>,
    display_name: String,
) -> Result<SettingsStateV5, String> {
    let authorization = require_profile_settings(&window, &lifecycle)?;
    let runtime = profile_runtime.inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        runtime.update_display_name(authorization, &display_name)
    })
    .await
    .map_err(|_| "Display Name update unavailable".to_owned())??;
    Ok(settings_state_with_recovery_key_suffix(
        &lifecycle,
        launch_at_login_state(&app),
        &profile_runtime,
    ))
}

#[tauri::command]
fn hide_surface(window: WebviewWindow) -> Result<(), String> {
    require_settings_or_onboarding(&window)?;
    if window.label() == SETTINGS_LABEL {
        window.state::<provider_setup::ProviderSetup>().cancel(None);
    }
    window.hide().map_err(|_| "window unavailable".to_owned())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    install_tls_crypto_provider();
    let process_started_at = Instant::now();
    let launched_in_background = env::args_os().any(|argument| argument == "--background");
    #[cfg(debug_assertions)]
    let development_instance = dev_instance::DevelopmentInstance::from_environment();
    #[cfg(debug_assertions)]
    let physical_menu_bar_fixture =
        match menu_bar::PhysicalMenuBarFixture::from_environment(development_instance.is_some()) {
            Ok(fixture) => fixture,
            Err(error) => {
                eprintln!("TouchGrassBar did not start: {error}");
                return;
            }
        };
    #[cfg(debug_assertions)]
    let panel_fixture = env::var("TOUCHGRASS_PANEL_FIXTURE").unwrap_or_default();
    #[cfg(debug_assertions)]
    if !panel_fixture.is_empty()
        && (panel_fixture != "current"
            || development_instance.is_none()
            || physical_menu_bar_fixture.is_none())
    {
        eprintln!(
            "Panel fixtures require an isolated development instance and a no-I/O menu fixture."
        );
        return;
    }
    let builder = tauri::Builder::default();
    #[cfg(debug_assertions)]
    let builder = if development_instance.is_none() {
        builder
            .plugin(tauri_plugin_single_instance::init(handle_secondary_launch))
            .plugin(tauri_plugin_process::init())
            .plugin(tauri_plugin_updater::Builder::new().build())
            .plugin(tauri_plugin_autostart::init(
                MacosLauncher::LaunchAgent,
                Some(vec!["--background"]),
            ))
    } else {
        builder.plugin(tauri_plugin_process::init())
    };
    #[cfg(not(debug_assertions))]
    let builder = builder
        .plugin(tauri_plugin_single_instance::init(handle_secondary_launch))
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            Some(vec!["--background"]),
        ));
    let app = builder
        .manage(PanelActionState::default())
        .manage(provider_setup::ProviderSetup::default())
        .invoke_handler(tauri::generate_handler![
            add_tokenmaxxer,
            remove_tokenmaxxer,
            cancel_doomerboard_read,
            check_for_updates,
            complete_bootstrap,
            get_bootstrap_state,
            get_computer_usage,
            get_doomerboard,
            get_sanitized_state,
            get_settings_state,
            get_update_state,
            hide_surface,
            hide_panel,
            install_update,
            open_latest_dmg,
            open_provider_installation_guide,
            open_source_repository,
            open_settings,
            request_refresh,
            connect_mac,
            manage_macs,
            recover_profile,
            resize_panel,
            list_profile_macs,
            replace_recovery_key,
            revoke_profile_mac,
            reveal_recovery_key,
            retry_update,
            select_settings_section,
            set_automatic_update_checks,
            set_launch_at_login,
            open_login_items_settings,
            get_provider_accounts,
            add_provider_account,
            provider_setup::sign_in_provider_account,
            provider_setup::cancel_provider_sign_in,
            provider_setup::select_provider_account,
            provider_setup::rename_provider_account,
            provider_setup::copy_provider_launch_command,
            set_provider_account_connected,
            set_menu_bar_quota_display,
            set_provider_enabled,
            update_profile_display_name,
            take_panel_add_tokenmaxxer_request
        ])
        .setup(move |app| {
            if associate_login_startup(app.handle()).is_err() {
                eprintln!("login-startup:app-association-unavailable");
            }
            #[cfg(debug_assertions)]
            let database_directory = development_instance.as_ref().map_or_else(
                || app.path().app_data_dir(),
                |instance| {
                    app.path()
                        .data_dir()
                        .map(|directory| directory.join(instance.namespace()))
                },
            );
            #[cfg(not(debug_assertions))]
            let database_directory = app.path().app_data_dir();
            #[cfg(debug_assertions)]
            let diagnostics_enabled = physical_menu_bar_fixture.is_none();
            #[cfg(not(debug_assertions))]
            let diagnostics_enabled = true;
            if diagnostics_enabled {
                let version = app.package_info().version.to_string();
                match database_directory.as_ref() {
                    Ok(directory) => {
                        let _ = diagnostics::initialize(directory, &version);
                    }
                    Err(_) => {
                        let _ = diagnostics::initialize_memory(&version);
                    }
                }
            }
            let database_path = match database_directory {
                Ok(directory) if std::fs::create_dir_all(&directory).is_ok() => {
                    Some(directory.join("touchgrassbar.sqlite3"))
                }
                _ => {
                    database::report_open_failure(None, "open-database");
                    None
                }
            };
            let prepared_database =
                database_path
                    .as_deref()
                    .and_then(|path| match database::prepare(path) {
                        Ok(database) => Some(database),
                        Err(error) => {
                            eprintln!("database-open:{}:{}", error.diagnostic(), error.detail());
                            None
                        }
                    });
            let lifecycle = prepared_database
                .as_ref()
                .and_then(|database| match DesktopLifecycle::open(database.path()) {
                    Ok(lifecycle) => Some(lifecycle),
                    Err(_) => {
                        database::report_open_failure(Some(database.path()), "open-lifecycle");
                        None
                    }
                })
                .unwrap_or_else(DesktopLifecycle::unavailable);
            let provider_enablement: Arc<dyn providers::ProviderEnablementPolicy> =
                Arc::new(lifecycle.clone());
            #[cfg(debug_assertions)]
            let core = if physical_menu_bar_fixture.is_some() {
                NativeCore::no_io_unavailable()
            } else {
                production_native_core(prepared_database.as_ref(), Arc::clone(&provider_enablement))
            };
            #[cfg(not(debug_assertions))]
            let core = production_native_core(
                prepared_database.as_ref(),
                Arc::clone(&provider_enablement),
            );
            #[cfg(debug_assertions)]
            if panel_fixture == "current" {
                app.manage(DevelopmentPanelFixture);
            }
            app.manage(lifecycle.clone());
            app.manage(core.clone());
            if let Some(database) = prepared_database.clone() {
                app.manage(database);
            }
            #[cfg(debug_assertions)]
            if let Some(fixture) = physical_menu_bar_fixture.clone() {
                app.manage(fixture);
            }

            let online_gate = if prepared_database.is_some() {
                OnlineFeatureGate::default()
            } else {
                OnlineFeatureGate::paused()
            };
            // Linux packages update through the system package manager.
            #[cfg(debug_assertions)]
            let updater_available = development_instance.is_none() && cfg!(target_os = "macos");
            #[cfg(not(debug_assertions))]
            let updater_available = cfg!(target_os = "macos");
            app.manage(UpdateRuntime::open(
                app.handle().clone(),
                prepared_database.as_ref(),
                online_gate.clone(),
                updater_available,
            ));

            app.state::<NativeCore>()
                .set_profile_outcome(lifecycle.sanitized_profile_outcome())
                .map_err(std::io::Error::other)?;

            #[cfg(debug_assertions)]
            if let Some(instance) = development_instance.as_ref() {
                for (label, title) in [
                    (PANEL_LABEL, "TouchGrassBar"),
                    (SETTINGS_LABEL, "TouchGrassBar Settings"),
                    (ONBOARDING_LABEL, "Welcome to TouchGrassBar"),
                ] {
                    if let Some(window) = app.get_webview_window(label) {
                        window.set_title(&instance.window_title(title))?;
                    }
                }
            }
            let revision_notices = core.revision_notices().map_err(std::io::Error::other)?;
            let profile_coordinator = Arc::new(Mutex::new(profile::production_coordinator(
                lifecycle.clone(),
            )));
            if diagnostics_enabled {
                app.manage(diagnostics::DiagnosticRuntime::start(Arc::clone(
                    &profile_coordinator,
                )));
            }
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            app.manage(doomerboard::production_runtime(
                Arc::clone(&profile_coordinator),
                online_gate.clone(),
            ));
            #[cfg(debug_assertions)]
            let synchronization_environment = if physical_menu_bar_fixture.is_some() {
                SynchronizationEnvironment::no_io(core.clone(), online_gate.clone())
            } else {
                SynchronizationEnvironment::production(
                    core.clone(),
                    Arc::clone(&profile_coordinator),
                    online_gate.clone(),
                )
            };
            #[cfg(not(debug_assertions))]
            let synchronization_environment = SynchronizationEnvironment::production(
                core.clone(),
                Arc::clone(&profile_coordinator),
                online_gate.clone(),
            );
            let usage_sync = PendingUsageSynchronization::start(synchronization_environment)?;
            let profile_runtime = ProfileRuntime::start(
                lifecycle,
                app.handle().clone(),
                online_gate,
                Arc::clone(&profile_coordinator),
                usage_sync.clone(),
            )?;
            profile_runtime.trigger();
            usage_sync.request();
            app.manage(profile_runtime);
            app.manage(usage_sync);

            if let Some(panel) = app.get_webview_window(PANEL_LABEL) {
                panel.set_visible_on_all_workspaces(true)?;
                panel.set_always_on_top(true)?;
                #[cfg(target_os = "macos")]
                configure_macos_panel(&panel)?;
            }
            #[cfg(target_os = "macos")]
            for label in [SETTINGS_LABEL, ONBOARDING_LABEL] {
                if let Some(window) = app.get_webview_window(label) {
                    configure_macos_window_for_current_space(&window)?;
                }
            }

            let refresh = MenuItemBuilder::with_id("refresh", "Refresh now").build(app)?;
            let add_tokenmaxxer =
                MenuItemBuilder::with_id("add_tokenmaxxer", "Add a friend…").build(app)?;
            let settings = MenuItemBuilder::with_id("settings", "Settings…").build(app)?;
            #[cfg(debug_assertions)]
            let quit_label = development_instance.as_ref().map_or_else(
                || "Quit TouchGrassBar".to_owned(),
                dev_instance::DevelopmentInstance::quit_label,
            );
            #[cfg(not(debug_assertions))]
            let quit_label = "Quit TouchGrassBar";
            let quit = MenuItemBuilder::with_id("quit", quit_label).build(app)?;
            let separator = PredefinedMenuItem::separator(app)?;
            let menu = MenuBuilder::new(app);
            // Linux status indicators report no clicks, so the menu opens the panel.
            #[cfg(target_os = "linux")]
            let menu = menu
                .item(&MenuItemBuilder::with_id("open", "Open TouchGrassBar").build(app)?)
                .separator();
            let menu = menu
                .items(&[&refresh, &add_tokenmaxxer, &settings, &separator, &quit])
                .build()?;

            let initial_menu_bar =
                MenuBarPresentation::from(core.menu_bar_headroom().map_err(std::io::Error::other)?);
            #[cfg(debug_assertions)]
            let initial_menu_bar =
                physical_menu_bar_fixture
                    .as_ref()
                    .map_or(initial_menu_bar.clone(), |fixture| MenuBarPresentation {
                        revision: initial_menu_bar.revision,
                        visible: fixture.visible(),
                    });
            #[cfg(debug_assertions)]
            let physical_menu_bar_fixture_active = physical_menu_bar_fixture.is_some();
            #[cfg(not(debug_assertions))]
            let physical_menu_bar_fixture_active = false;
            let tray_builder = TrayIconBuilder::with_id("touchgrassbar")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "refresh" => {
                        #[cfg(debug_assertions)]
                        let fixture_active = app
                            .try_state::<menu_bar::PhysicalMenuBarFixture>()
                            .map(|fixture| {
                                if let Some(visible) = fixture.advance()
                                    && let Some(tray) = app.tray_by_id("touchgrassbar")
                                {
                                    let _ = apply_to_tray(&tray, &visible);
                                }
                            });
                        #[cfg(not(debug_assertions))]
                        let fixture_active: Option<()> = None;
                        if fixture_active.is_none() {
                            let _ = request_native_refresh(app);
                        }
                    }
                    "open" => {
                        cancel_pending_panel_open(app);
                        let _ = show_panel(app, None, 0);
                    }
                    "add_tokenmaxxer" => {
                        let _ = show_panel_add_tokenmaxxer(app);
                    }
                    "settings" => {
                        let _ = show_settings(app, SettingsSection::General);
                    }
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if matches!(event, TrayIconEvent::Click { .. }) {
                        cancel_pending_panel_open(tray.app_handle());
                    }
                    if let TrayIconEvent::Click {
                        rect,
                        position,
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let toggle_started_at = Instant::now();
                        if toggle_panel(tray, rect, position).is_ok() {
                            eprintln!(
                                "touchgrassbar_metric panel_toggle_ms={}",
                                toggle_started_at.elapsed().as_millis()
                            );
                        }
                    }
                });
            #[cfg(debug_assertions)]
            let tray_builder =
                if physical_menu_bar_fixture_active && !panel_fixture_active(app.handle()) {
                    tray_builder
                } else {
                    match development_instance.as_ref() {
                        Some(instance) => tray_builder.title(instance.tag()),
                        None => tray_builder,
                    }
                };
            let tray = tray_builder.build(app)?;
            let mut menu_bar_delivery =
                MenuBarDelivery::install(initial_menu_bar, |visible| apply_to_tray(&tray, visible))
                    .map_err(std::io::Error::other)?;

            let revision_notice_app = app.handle().clone();
            let revision_notice_core = core.clone();
            std::thread::Builder::new()
                .name("sanitized-state-revision-notices".to_owned())
                .spawn(move || {
                    while let Ok(notice) = revision_notices.recv() {
                        if !physical_menu_bar_fixture_active
                            && let Ok(headroom) = revision_notice_core.menu_bar_headroom()
                        {
                            let next_menu_bar = MenuBarPresentation::from(headroom);
                            let _ = menu_bar_delivery
                                .accept(next_menu_bar, |visible| apply_to_tray(&tray, visible));
                        }
                        let _ = revision_notice_app
                            .emit::<RevisionNotice>(REVISION_NOTICE_EVENT, notice);
                    }
                })?;

            if panel_fixture_active(app.handle()) {
                if let Some(panel) = app.get_webview_window(PANEL_LABEL) {
                    panel.center()?;
                    panel.show()?;
                    panel.set_focus()?;
                }
            }

            eprintln!(
                "touchgrassbar_metric native_setup_ms={}",
                process_started_at.elapsed().as_millis()
            );

            Ok(())
        })
        .on_window_event(|window, event| match event {
            tauri::WindowEvent::Focused(true) => {
                if let Some(profile_runtime) = window.app_handle().try_state::<ProfileRuntime>() {
                    profile_runtime.trigger();
                }
                if let Some(usage_sync) = window
                    .app_handle()
                    .try_state::<PendingUsageSynchronization>()
                {
                    usage_sync.request();
                }
            }
            tauri::WindowEvent::Focused(false)
                if window.label() == PANEL_LABEL && !panel_fixture_active(window.app_handle()) =>
            {
                cancel_pending_panel_open(window.app_handle());
                let _ = window.hide();
            }
            tauri::WindowEvent::Focused(false) if window.label() == SETTINGS_LABEL => {
                let _ = window.emit(SETTINGS_RECOVERY_CLEAR_EVENT, ());
            }
            tauri::WindowEvent::CloseRequested { api, .. }
                if matches!(window.label(), SETTINGS_LABEL | ONBOARDING_LABEL) =>
            {
                api.prevent_close();
                if window.label() == SETTINGS_LABEL {
                    window.state::<provider_setup::ProviderSetup>().cancel(None);
                    let _ = window.emit(SETTINGS_RECOVERY_CLEAR_EVENT, ());
                }
                let _ = window.hide();
            }
            _ => {}
        })
        .build(tauri::generate_context!())
        .expect("failed to build TouchGrassBar");

    #[cfg(target_os = "macos")]
    let mut app = app;
    #[cfg(target_os = "macos")]
    {
        app.set_activation_policy(ActivationPolicy::Accessory);
        app.set_dock_visibility(false);
    }

    app.run(move |app, event| match event {
        RunEvent::Ready if !launched_in_background && !panel_fixture_active(app) => {
            show_manual_launch_surface(app);
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen {
            has_visible_windows: false,
            ..
        } => {
            show_manual_launch_surface(app);
        }
        RunEvent::Resumed => {
            if let Some(core) = app.try_state::<NativeCore>() {
                let _ = core.request_refresh(RefreshSource::Wake);
            }
            if let Some(usage_sync) = app.try_state::<PendingUsageSynchronization>() {
                usage_sync.request();
            }
        }
        RunEvent::Exit => {
            if let Ok(pause) = app
                .state::<provider_setup::ProviderSetup>()
                .pause_for_update()
            {
                pause.keep_paused();
            }
            if let Some(diagnostics) = app.try_state::<diagnostics::DiagnosticRuntime>() {
                diagnostics.shutdown();
            }
            if let Some(usage_sync) = app.try_state::<PendingUsageSynchronization>() {
                usage_sync.shutdown();
            }
            if let Some(core) = app.try_state::<NativeCore>() {
                core.shutdown();
            }
        }
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_tls_provider_supports_https_clients() {
        let _ = native_https_client();
        let _ = rustls::ClientConfig::builder();
    }

    #[test]
    fn native_core_without_prepared_database_rejects_refresh_work() {
        let enablement: Arc<dyn providers::ProviderEnablementPolicy> =
            Arc::new(DesktopLifecycle::unavailable());
        let core = production_native_core(None, enablement);

        assert_eq!(
            core.request_refresh(RefreshSource::Launch).unwrap_err(),
            "refresh coordinator unavailable"
        );
        core.shutdown();
    }

    fn native_config() -> serde_json::Value {
        serde_json::from_str(include_str!("../tauri.conf.json"))
            .expect("native configuration should be valid JSON")
    }

    fn panel_config(config: &serde_json::Value) -> &serde_json::Value {
        config
            .pointer("/app/windows")
            .and_then(serde_json::Value::as_array)
            .and_then(|windows| {
                windows.iter().find(|window| {
                    window.get("label").and_then(serde_json::Value::as_str) == Some(PANEL_LABEL)
                })
            })
            .expect("panel window should be configured")
    }

    #[test]
    fn production_csp_allows_bundled_provider_marks() {
        let config = native_config();
        let csp = config
            .pointer("/app/security/csp")
            .and_then(serde_json::Value::as_str)
            .expect("production CSP should be configured");
        let image_sources = csp
            .split(';')
            .find_map(|directive| {
                let mut tokens = directive.split_whitespace();
                (tokens.next() == Some("img-src")).then(|| tokens.collect::<Vec<_>>())
            })
            .expect("production CSP should configure image sources");

        assert!(
            image_sources.contains(&"data:"),
            "Vite-inlined provider marks require data: images"
        );
    }

    #[test]
    fn transparent_panel_does_not_stack_a_native_shadow() {
        let config = native_config();
        let panel = panel_config(&config);

        assert_eq!(
            panel.get("shadow").and_then(serde_json::Value::as_bool),
            Some(false),
            "the clipped CSS panel owns the rounded edge and shadow treatment"
        );
    }

    #[test]
    fn macos_bundle_launches_as_a_ui_element() {
        let config = native_config();
        assert_eq!(
            config
                .pointer("/bundle/macOS/infoPlist")
                .and_then(serde_json::Value::as_str),
            Some("Info.plist")
        );

        let info_plist = include_str!("../Info.plist");
        assert!(info_plist.contains("<key>LSUIElement</key>"));
        assert!(info_plist.contains("<key>NSHighResolutionCapable</key>"));
        assert!(info_plist.contains("<true/>"));
        assert!(!info_plist.contains("LSBackgroundOnly"));
    }

    #[test]
    fn production_webviews_disable_local_file_drop() {
        let config = native_config();
        let windows = config
            .pointer("/app/windows")
            .and_then(serde_json::Value::as_array)
            .expect("native windows should be configured");

        assert!(windows.iter().all(|window| {
            window
                .get("dragDropEnabled")
                .and_then(serde_json::Value::as_bool)
                == Some(false)
        }));
    }

    #[test]
    fn webview_capability_excludes_broad_core_and_path_permissions() {
        let capability: serde_json::Value =
            serde_json::from_str(include_str!("../capabilities/default.json"))
                .expect("desktop capability should be valid JSON");
        let permissions = capability
            .get("permissions")
            .and_then(serde_json::Value::as_array)
            .expect("desktop permissions should be configured");
        let permission_names = permissions
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect::<Vec<_>>();

        assert!(!permission_names.contains(&"core:default"));
        assert!(permission_names.contains(&"core:event:allow-listen"));
        assert!(permission_names.contains(&"core:event:allow-unlisten"));
        assert!(permission_names.iter().all(|name| !name.contains("path")));
        assert!(permission_names.iter().all(|name| !name.contains("image")));
    }

    #[test]
    fn profile_work_is_single_flight_and_coalesces_a_busy_attempt() {
        let admission = Arc::new(ProfileWorkAdmission::default());
        let (retry, requests) = ProfileRetryMailbox::new();
        let first = admission
            .try_start(Some(&retry))
            .expect("first attempt admitted");
        assert!(admission.try_start(Some(&retry)).is_none());
        drop(first);
        requests
            .recv_timeout(Duration::from_secs(1))
            .expect("coalesced work did not wake");
        assert!(retry.take());
        assert!(admission.try_start(Some(&retry)).is_some());
    }

    #[test]
    fn profile_update_pause_waits_for_the_single_active_attempt() {
        let admission = Arc::new(ProfileWorkAdmission::default());
        let first = admission.try_start(None).expect("first attempt admitted");
        let waiting_admission = Arc::clone(&admission);
        let (paused, pause_result) = mpsc::sync_channel(1);
        let pause_thread = std::thread::spawn(move || {
            waiting_admission.pause().expect("pause admission");
            let _ = paused.send(());
        });
        let deadline = Instant::now() + Duration::from_secs(1);
        while !admission.is_paused() {
            assert!(Instant::now() < deadline, "pause did not close admission");
            std::thread::yield_now();
        }

        assert!(admission.try_start(None).is_none());
        drop(first);
        pause_result
            .recv_timeout(Duration::from_secs(1))
            .expect("pause did not wait for the active attempt");
        pause_thread.join().expect("pause thread failed");

        assert!(admission.try_start(None).is_none());
        admission.resume().expect("resume admission");
        assert!(admission.try_start(None).is_some());
    }

    #[test]
    fn only_incomplete_onboarding_routes_the_tray_to_onboarding() {
        assert_eq!(
            tray_foreground_destination(true),
            TrayForegroundDestination::Onboarding,
        );
        assert_eq!(
            tray_foreground_destination(false),
            TrayForegroundDestination::Panel,
        );
    }

    #[test]
    fn single_instance_plugin_is_registered_before_other_plugins() {
        let source = include_str!("lib.rs");
        let single_instance = source
            .find(".plugin(tauri_plugin_single_instance::init")
            .expect("single-instance plugin should be registered");

        for plugin in [
            ".plugin(tauri_plugin_process::init())",
            ".plugin(tauri_plugin_updater::Builder::new().build())",
            ".plugin(tauri_plugin_autostart::init",
        ] {
            assert!(
                single_instance < source.find(plugin).expect("plugin should be registered"),
                "single-instance must be the first plugin"
            );
        }
    }

    #[test]
    fn first_launch_waits_for_the_icon_before_showing_the_panel() {
        let icon_origin = LogicalPosition::new(970.0, 38.0);
        assert_eq!(panel_placement(None, 2), PanelPlacement::Retry);
        assert_eq!(panel_placement(None, 1), PanelPlacement::Retry);
        assert_eq!(
            panel_placement(Some(icon_origin), 0),
            PanelPlacement::BelowIcon(icon_origin)
        );
    }

    #[test]
    fn missing_icon_opens_at_the_top_right_of_the_work_area_after_retries() {
        assert_eq!(panel_placement(None, 0), PanelPlacement::MenuBarCorner);
        assert_eq!(
            menu_bar_corner(LogicalPosition::new(-1440.0, 61.0), 1440.0, 402.0),
            LogicalPosition::new(-410.0, 69.0)
        );
    }

    #[test]
    fn rejects_bottom_left_status_item_on_spotlight_reopen() {
        let display = Frame {
            x: 0.0,
            y: 0.0,
            width: 1728.0,
            height: 1117.0,
        };
        let tray = Frame {
            x: -1.0,
            y: 1116.0,
            width: 38.0,
            height: 24.0,
        };

        assert_eq!(menu_bar_anchor(tray, None, display, 37.0), None);
    }

    #[test]
    fn anchors_at_the_click_when_the_status_window_is_misplaced() {
        let display = Frame {
            x: -1280.0,
            y: -100.0,
            width: 1280.0,
            height: 800.0,
        };
        let tray = Frame {
            x: 0.0,
            y: 1116.0,
            width: 38.0,
            height: 24.0,
        };
        let click = LogicalPosition::new(-200.0, -88.0);
        let anchor = menu_bar_anchor(tray, Some(click), display, 24.0).unwrap();
        assert_eq!(anchor.x + anchor.width / 2.0, click.x);
        assert_eq!(anchor.y + anchor.height, -76.0);
    }

    #[test]
    fn spotlight_uses_the_button_frame_on_a_secondary_display() {
        let display = Frame {
            x: -1440.0,
            y: 120.0,
            width: 1440.0,
            height: 900.0,
        };
        let tray = Frame {
            x: -200.0,
            y: 126.5,
            width: 38.0,
            height: 24.0,
        };
        assert_eq!(menu_bar_anchor(tray, None, display, 37.0), Some(tray));
    }

    #[test]
    fn centers_panel_below_tray_icon() {
        let origin = panel_origin(
            Frame {
                x: 900.0,
                y: 0.0,
                width: 24.0,
                height: 24.0,
            },
            LogicalSize::new(402.0, 640.0),
            Frame {
                x: 0.0,
                y: 0.0,
                width: 1728.0,
                height: 1117.0,
            },
        );
        assert_eq!(origin, LogicalPosition::new(711.0, 30.0));
    }

    #[test]
    fn supports_monitors_with_negative_coordinates() {
        let origin = panel_origin(
            Frame {
                x: -1300.0,
                y: -900.0,
                width: 24.0,
                height: 24.0,
            },
            LogicalSize::new(402.0, 640.0),
            Frame {
                x: -1728.0,
                y: -900.0,
                width: 1728.0,
                height: 1117.0,
            },
        );
        assert_eq!(origin, LogicalPosition::new(-1489.0, -870.0));
    }

    #[test]
    fn clamps_panel_inside_monitor_edges() {
        let origin = panel_origin(
            Frame {
                x: 1700.0,
                y: 0.0,
                width: 24.0,
                height: 24.0,
            },
            LogicalSize::new(402.0, 640.0),
            Frame {
                x: 0.0,
                y: 0.0,
                width: 1728.0,
                height: 1117.0,
            },
        );
        assert_eq!(origin, LogicalPosition::new(1318.0, 30.0));
    }

    #[test]
    fn places_an_oversized_panel_at_the_monitor_inset() {
        let origin = panel_origin(
            Frame {
                x: 250.0,
                y: 0.0,
                width: 24.0,
                height: 24.0,
            },
            LogicalSize::new(402.0, 640.0),
            Frame {
                x: 0.0,
                y: 0.0,
                width: 320.0,
                height: 240.0,
            },
        );

        assert_eq!(origin, LogicalPosition::new(8.0, 8.0));
    }

    #[test]
    fn places_a_tall_retina_panel_on_a_shorter_external_monitor() {
        let origin = panel_origin(
            Frame {
                x: 512.0,
                y: 0.0,
                width: 24.0,
                height: 24.0,
            },
            tauri::PhysicalSize::new(804, 1460).to_logical(2.0),
            Frame {
                x: 0.0,
                y: 0.0,
                width: 1280.0,
                height: 720.0,
            },
        );

        assert_eq!(origin, LogicalPosition::new(323.0, 8.0));
    }

    #[test]
    fn clamps_rendered_panel_height_to_safe_native_bounds() {
        assert_eq!(bounded_panel_height(689.2), Ok(690.0));
        assert_eq!(bounded_panel_height(764.75), Ok(765.0));
        assert_eq!(bounded_panel_height(200.0), Ok(MIN_PANEL_HEIGHT));
        assert_eq!(bounded_panel_height(900.0), Ok(MAX_PANEL_HEIGHT));
        assert_eq!(bounded_panel_height(f64::NAN), Err("invalid panel height"));
        assert_eq!(bounded_panel_height(0.0), Err("invalid panel height"));
    }
}
