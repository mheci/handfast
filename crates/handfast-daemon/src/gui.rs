//! The Handfast Linux Rune desktop studio and `StatusNotifierItem` system-tray client.
//!
//! Architecture:
//! - The UI thread never touches `state.db`, blocking sockets, file transfers,
//!   or subprocesses directly. [`worker::spawn_worker`] polls [`crate::control::GuiSnapshot`]
//!   via `GuiSnapshotIfChanged` with adaptive backoff and executes mutations
//!   off-thread.
//! - [`GuiSingleInstance`] enforces one background/tray GUI process per
//!   `data_dir`; launching `handfast` or `handfast gui` a second time signals
//!   the running instance to open and focus its window, then exits `0`.
//! - [`rune::Tray`] maintains the native Linux `StatusNotifierItem` D-Bus tray
//!   icon with dynamic flame status badges (`Connected`, `Idle`, `Attention`,
//!   `Stopped`), tooltip, and context menu, falling back gracefully to normal
//!   window-close semantics on trayless desktop sessions.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use handfast_proto::DeviceId;
use handfast_runtime::PluginAction;
use rune::{
    col, el, row, set_app_icon, set_app_id, text, App, AppHandle, AppSpec, CloseResponse, Cx, El,
    FileDialogOptions, Key, KeyEvent, Pixels, ScrollSpec, Tray, TrayEvent as RuneTrayEvent,
    TrayIcon, TrayItem, TraySpec, Tx, Waker, WindowOptions,
};
use rune_kit::shell::{
    PaneState, RowStatus, Sidebar, SidebarRow, SidebarSection, SplitView, Toolbar,
};
use rune_kit::{
    glyphs, Button, ButtonVariant, ControlSize, Dialog, IconButton, IconButtonVariant, Kit,
    SegmentedControl, Select, SelectOption, SelectState, Switch,
};

use crate::control::PairingSummary;
use crate::dialogs::{self, DialogPending, DialogResult};
use crate::icon;
use crate::tray::{
    format_tooltip, GuiSingleInstance, MenuEntry, MenuModel, SingleInstanceStatus, TrayEvent,
    TraySnapshot,
};

pub mod log_viewer;
pub mod theme;
pub mod views;
pub mod widgets;
pub mod worker;

use self::log_viewer::LogViewer;
use self::theme::{
    ThemeMode, Tone, SIDEBAR_MAX_WIDTH, SIDEBAR_MIN_WIDTH, SIDEBAR_WIDTH, SPACE_MD, SPACE_SM,
    SPACE_XS,
};
use self::views::devices::DevicesViewState;
use self::views::media::MediaViewState;
use self::views::messaging::MessagingViewState;
use self::views::overview::OverviewViewState;
use self::views::plugins::{PluginScope, PluginsViewState};
use self::views::remote_input::RemoteInputViewState;
use self::views::settings::SettingsViewState;
use self::views::share::{is_safe_share_url, ShareViewState};
use self::views::{
    device_telemetry, resolve_active_device, running_snapshot, running_status, NavView, ViewJump,
};
use self::widgets::ToastManager;
use self::worker::{
    build_tray_snapshot, spawn_worker, DaemonState, WorkerCommand, WorkerUpdate, LOG_FILE,
};
use crate::prefs::GuiPrefs;

/// Active fallback dialog request spawned through `zenity` / `kdialog` when XDG portal is unavailable.
enum FallbackPickerKind {
    ShareFiles(DeviceId),
    ShareFolder(DeviceId),
    IncomingDir,
    ContactsDir,
    RunCommandExe,
}

/// Initialization bundle moved into [`HandfastApp::from_init`].
pub struct HandfastAppInit {
    /// Active state directory (`~/.local/share/handfast`).
    pub data_dir: PathBuf,
    /// Sender to the background control worker.
    pub commands: Sender<WorkerCommand>,
    /// Receiver from the background control worker.
    pub updates: Receiver<WorkerUpdate>,
    /// Loaded `gui.toml` preferences.
    pub prefs: GuiPrefs,
    /// Pre-populated startup toasts.
    pub toasts: ToastManager,
    /// Bounded off-thread `handfast.log` tailer.
    pub log_viewer: LogViewer,
    /// Optional native Linux `StatusNotifierItem` tray handle.
    pub rune_tray: Option<Tray>,
    /// Initial tray host availability (`Some(true)` when a tray watcher + host are active).
    pub tray_host_shown: Option<bool>,
    /// Receiver for tray menu actions and single-instance `ShowWindow` wakeups.
    pub tray_events: Option<Receiver<TrayEvent>>,
    /// Exclusive single-instance lockfile & wakeup socket guard.
    pub single_instance: Option<GuiSingleInstance>,
    /// Cloneable `AppHandle` slot populated before `app.run()`.
    pub app_handle_slot: Arc<Mutex<Option<AppHandle<HandfastApp>>>>,
    /// Whether the main window starts visible on screen.
    pub window_visible: bool,
}

/// Root application state for the 8-workspace Handfast Linux Rune desktop studio.
pub struct HandfastApp {
    /// State directory (`~/.local/share/handfast`).
    pub data_dir: PathBuf,
    commands: Sender<WorkerCommand>,
    updates: Receiver<WorkerUpdate>,
    /// Latest daemon snapshot or connection state.
    pub state: DaemonState,
    /// Persisted `gui.toml` user preferences.
    pub prefs: GuiPrefs,
    /// Active auto-expiring toast queue (`MAX_TOASTS = 5`).
    pub toasts: ToastManager,
    /// Live virtualized `handfast.log` tailer.
    pub log_viewer: LogViewer,

    /// Pre-computed Handfast flame dark `Kit` (zero per-frame palette allocations).
    pub dark_kit: Kit,
    /// Pre-computed Handfast flame light `Kit` (zero per-frame palette allocations).
    pub light_kit: Kit,
    /// Last resolved dark-mode boolean (`true` = dark, `false` = light).
    pub resolved_dark: bool,
    /// Rasterized Handfast flame brand emblem.
    pub brand_logo: Pixels,

    /// Resizable/collapsible left navigation sidebar state.
    pub sidebar: PaneState,
    /// Dropdown state for the top-bar Target Peer `Select`.
    pub peer_select_state: SelectState,

    rune_tray: Option<Tray>,
    /// Latest `StatusNotifierWatcher` host registration flag (`None` while probing, `Some(true)` shown).
    pub tray_host_shown: Option<bool>,
    tray_events: Option<Receiver<TrayEvent>>,
    last_tray_snapshot: Option<TraySnapshot>,
    _single_instance: Option<GuiSingleInstance>,
    app_handle_slot: Arc<Mutex<Option<AppHandle<HandfastApp>>>>,
    waker: Option<Waker>,

    /// Whether the main window is currently mapped/visible.
    pub window_visible: bool,
    /// Set to `true` once an explicit quit has been requested.
    pub quitting: bool,
    /// `true` only when the user explicitly stopped the daemon via the UI or system tray.
    pub daemon_explicitly_stopped: bool,
    /// Whether an external OS file drag is hovering over the window.
    pub file_drag_hover: bool,
    /// Number of files carried by an active OS file drag hover.
    pub hovered_file_count: usize,
    /// Pending clipboard text queued during non-UI updates (`DoctorFinished`) to copy on next `poll`.
    pending_clipboard_copy: Option<String>,
    /// Fallback `zenity`/`kdialog` off-thread pickers when XDG portal is absent.
    fallback_pickers: Vec<(FallbackPickerKind, DialogPending)>,
    /// Incoming `(device_id, fingerprint)` prompts whose modal dialog was dismissed by the user.
    dismissed_pairing_modals: BTreeSet<(String, String)>,

    /// Currently active workspace (`Ctrl+1..8`).
    pub active_view: NavView,
    /// Selected paired peer target in the top command bar.
    pub selected_device: Option<DeviceId>,

    /// View 1 state (Overview).
    pub overview_view: OverviewViewState,
    /// View 2 state (Devices & Pairing).
    pub devices_view: DevicesViewState,
    /// View 3 state (Share & Transfers).
    pub share_view: ShareViewState,
    /// View 4 state (Notifications & SMS).
    pub messaging_view: MessagingViewState,
    /// View 5 state (Media, Volume, Commands, SFTP & Contacts).
    pub media_view: MediaViewState,
    /// View 6 state (Remote Input & Slides).
    pub remote_input_view: RemoteInputViewState,
    /// View 7 state (Features & 31 Plugins).
    pub plugins_view: PluginsViewState,
    /// View 8 state (Settings, Updater, Doctor & Logs).
    pub settings_view: SettingsViewState,
}

/// Open the Handfast desktop window with default startup visibility.
pub fn run(data_dir: PathBuf, hide_console: bool) -> ExitCode {
    run_with_options(data_dir, hide_console, false)
}

/// Open the Handfast Linux Rune desktop client, honoring single-instance wakeup
/// and optional `--minimized` / `start_minimized` tray startup.
pub fn run_with_options(data_dir: PathBuf, hide_console: bool, cli_minimized: bool) -> ExitCode {
    let _ = hide_console;

    let mut startup_warnings = Vec::new();
    let single_instance = match GuiSingleInstance::acquire_or_signal(&data_dir) {
        Ok(SingleInstanceStatus::SignaledExisting) => return ExitCode::SUCCESS,
        Ok(SingleInstanceStatus::Primary(guard)) => Some(guard),
        Err(error) => {
            startup_warnings.push(format!("Single-instance guard unavailable: {error}"));
            None
        }
    };

    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => {
            eprintln!("handfast: cannot resolve the executable path: {error}");
            return ExitCode::FAILURE;
        }
    };

    let (prefs, prefs_warning) = GuiPrefs::load_or_default(&data_dir);
    if let Some(warning) = prefs_warning {
        startup_warnings.push(warning);
    }

    set_app_id("handfast");
    let app_icon_png = widgets::encode_rgba_png(&icon::render_app_icon(128));
    if !app_icon_png.is_empty() {
        let _ = set_app_icon(app_icon_png);
    }

    let app_handle_slot: Arc<Mutex<Option<AppHandle<HandfastApp>>>> = Arc::new(Mutex::new(None));
    let wake_slot = Arc::clone(&app_handle_slot);
    let on_wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        if let Ok(guard) = wake_slot.lock() {
            if let Some(handle) = guard.as_ref() {
                handle.wake();
            }
        }
    });

    let (tray_tx, tray_rx) = mpsc::channel::<TrayEvent>();

    // Initialize native Linux StatusNotifierItem tray over D-Bus.
    let initial_probe_snap = build_tray_snapshot(&DaemonState::Unknown, true);
    let initial_tray_img =
        icon::render_tray_icon(icon::TRAY_ICON_SIZE, initial_probe_snap.icon_state);
    let tray_icon = TrayIcon::rgba(
        initial_tray_img.width,
        initial_tray_img.height,
        initial_tray_img.rgba,
    );
    let tray_spec = TraySpec::new("handfast", "Handfast", tray_icon)
        .tooltip(format_tooltip(&initial_probe_snap))
        .menu(build_rune_tray_menu(&initial_probe_snap));

    let tray_handle_slot = Arc::clone(&app_handle_slot);
    let tray_menu_tx = tray_tx.clone();
    let rune_tray = match Tray::new(tray_spec, move |event: RuneTrayEvent| match event {
        RuneTrayEvent::Activate { token } => {
            if let Ok(guard) = tray_handle_slot.lock() {
                if let Some(handle) = guard.as_ref() {
                    let h_clone = handle.clone();
                    handle.update(move |s, _tx| {
                        if s.window_visible {
                            s.set_window_visible_with_handle(Some(&h_clone), false, None);
                        } else {
                            s.set_window_visible_with_handle(Some(&h_clone), true, token);
                        }
                    });
                }
            }
        }
        RuneTrayEvent::Menu(id) => {
            if let Some(mapped) = decode_tray_menu_id(&id) {
                let _ = tray_menu_tx.send(mapped);
                if let Ok(guard) = tray_handle_slot.lock() {
                    if let Some(handle) = guard.as_ref() {
                        handle.wake();
                    }
                }
            }
        }
        RuneTrayEvent::HostChanged(shown) => {
            if let Ok(guard) = tray_handle_slot.lock() {
                if let Some(handle) = guard.as_ref() {
                    let h_clone = handle.clone();
                    handle.update(move |s, _tx| {
                        s.tray_host_shown = Some(shown);
                        // Never leave the user stranded windowless if no StatusNotifier host exists.
                        if !shown && !s.window_visible && !s.quitting {
                            s.set_window_visible_with_handle(Some(&h_clone), true, None);
                        }
                    });
                }
            }
        }
        _ => {}
    }) {
        Ok(tray) => Some(tray),
        Err(err) => {
            startup_warnings.push(format!("System tray unavailable: {err}"));
            None
        }
    };

    let tray_host_shown = rune_tray.as_ref().and_then(|t| t.host_shown());
    let can_start_hidden = rune_tray.is_some() && tray_host_shown != Some(false);
    let start_hidden = (cli_minimized || prefs.start_minimized) && can_start_hidden;
    let initial_visible = !start_hidden;

    if let Some(tray) = &rune_tray {
        let snap = build_tray_snapshot(&DaemonState::Unknown, initial_visible);
        tray.set_menu(build_rune_tray_menu(&snap));
        tray.set_tooltip(format_tooltip(&snap));
    }

    if let Some(guard) = single_instance.as_ref() {
        if let Err(err) = guard.spawn_wake_listener(tray_tx, Arc::clone(&on_wake)) {
            startup_warnings.push(format!("Single-instance wake listener failed: {err}"));
        }
    }

    let initial_poll = if initial_visible {
        prefs.visible_poll_interval()
    } else {
        prefs.hidden_poll_interval()
    };
    let (commands, updates) = spawn_worker(
        exe,
        data_dir.clone(),
        initial_poll,
        prefs.desktop_alerts,
        Some(Arc::clone(&on_wake)),
    );
    if !initial_visible {
        let _ = commands.send(WorkerCommand::SetWindowHidden(true));
    }
    // Always ensure the background daemon is running by default while the app is open;
    // the worker keeps it running until the user explicitly sends WorkerCommand::Stop.
    let _ = commands.send(WorkerCommand::Start);

    let mut toasts = ToastManager::new();
    for warning in startup_warnings {
        toasts.warning(warning);
    }

    let log_viewer = LogViewer::new_with_wake(data_dir.join(LOG_FILE), Some(Arc::clone(&on_wake)));
    let initial_theme = prefs.theme;
    let has_tray = rune_tray.is_some();
    let handle_slot_for_main = Arc::clone(&app_handle_slot);

    let init = HandfastAppInit {
        data_dir,
        commands,
        updates,
        prefs,
        toasts,
        log_viewer,
        rune_tray,
        tray_host_shown,
        tray_events: Some(tray_rx),
        single_instance,
        app_handle_slot,
        window_visible: initial_visible,
    };

    let spec = HandfastApp::app_spec();
    let mut app = HandfastApp::configure_app(
        App::new_with(spec, move || HandfastApp::from_init(init)),
        initial_theme,
        initial_visible,
    );

    if has_tray {
        app = app.keep_running();
        if start_hidden {
            app = app.windowless();
        }
    }

    let handle = app.handle();
    if let Ok(mut slot) = handle_slot_for_main.lock() {
        *slot = Some(handle);
    }

    app.run();
    crate::embedded::shutdown_all();
    ExitCode::SUCCESS
}

impl HandfastApp {
    /// Attach window policies, keyboard capture, visibility, close-to-tray, and quit hooks
    /// shared between desktop execution and headless `Runtime` verification.
    #[must_use]
    pub fn configure_app(
        app: App<Self>,
        initial_theme: ThemeMode,
        initial_visible: bool,
    ) -> App<Self> {
        app.app_id("handfast")
            .args(std::iter::empty::<String>())
            .single_instance_dbus(false)
            .color_scheme(theme::to_color_scheme(initial_theme))
            .window_options(
                WindowOptions::default()
                    .min_size((880.0, 580.0))
                    .visible(initial_visible),
            )
            .on_key_capture(Self::on_key_capture)
            .on_visibility(|s: &mut Self, visible: bool, _tx: &mut Tx| {
                s.on_window_visibility_changed(visible);
            })
            .on_close_request(|s: &mut Self, tx: &mut Tx| -> CloseResponse {
                s.handle_close_request(tx)
            })
            .on_quit(|s: &mut Self, _tx: &mut Tx| {
                s.quitting = true;
                s.media_view.wipe_sftp_secret();
            })
    }

    /// Construct [`HandfastApp`] from its startup initialization bundle.
    #[must_use]
    pub fn from_init(init: HandfastAppInit) -> Self {
        let initial_dark = theme::resolve_dark(init.prefs.theme, true);
        Self {
            data_dir: init.data_dir,
            commands: init.commands,
            updates: init.updates,
            state: DaemonState::Unknown,
            prefs: init.prefs,
            toasts: init.toasts,
            log_viewer: init.log_viewer,
            dark_kit: theme::build_kit(true),
            light_kit: theme::build_kit(false),
            resolved_dark: initial_dark,
            brand_logo: widgets::load_flame_brand_pixels(64),
            sidebar: PaneState::new(SIDEBAR_WIDTH)
                .range(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH)
                .auto_collapse(true),
            peer_select_state: SelectState::default(),
            rune_tray: init.rune_tray,
            tray_host_shown: init.tray_host_shown,
            tray_events: init.tray_events,
            last_tray_snapshot: None,
            _single_instance: init.single_instance,
            app_handle_slot: init.app_handle_slot,
            waker: None,
            window_visible: init.window_visible,
            quitting: false,
            daemon_explicitly_stopped: false,
            file_drag_hover: false,
            hovered_file_count: 0,
            pending_clipboard_copy: None,
            fallback_pickers: Vec::new(),
            dismissed_pairing_modals: BTreeSet::new(),
            active_view: NavView::Overview,
            selected_device: None,
            overview_view: OverviewViewState::default(),
            devices_view: DevicesViewState::default(),
            share_view: ShareViewState::default(),
            messaging_view: MessagingViewState::default(),
            media_view: MediaViewState::default(),
            remote_input_view: RemoteInputViewState::default(),
            plugins_view: PluginsViewState::default(),
            settings_view: SettingsViewState::default(),
        }
    }

    /// Build the Rune [`AppSpec`] driving `setup`, `poll`, and `view`.
    #[must_use]
    pub fn app_spec() -> AppSpec<Self> {
        AppSpec {
            min_size: Some((880.0, 580.0)),
            setup: Some(|s: &mut Self, waker: Waker| {
                s.waker = Some(waker);
            }),
            poll: Some(Self::poll),
            ..AppSpec::without_init("Handfast", (1140.0, 760.0), Self::view)
        }
    }

    /// Borrow the active pre-built [`Kit`] (`dark_kit` or `light_kit`).
    #[must_use]
    pub const fn active_kit(&self) -> &Kit {
        if self.resolved_dark {
            &self.dark_kit
        } else {
            &self.light_kit
        }
    }

    /// Resolve the [`Kit`] for a frame's `system_dark` signal.
    #[must_use]
    pub const fn kit_for_env(&self, system_dark: bool) -> &Kit {
        if theme::resolve_dark(self.prefs.theme, system_dark) {
            &self.dark_kit
        } else {
            &self.light_kit
        }
    }

    /// Return `true` when a native system tray icon is registered and not rejected by the host.
    #[must_use]
    pub fn is_tray_active(&self) -> bool {
        self.rune_tray.is_some() && self.tray_host_shown != Some(false)
    }

    /// Clone the running [`AppHandle`] if attached (returns `None` in headless unit tests).
    #[must_use]
    pub fn app_handle(&self) -> Option<AppHandle<Self>> {
        self.app_handle_slot
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
    }

    /// Send one [`WorkerCommand`] to the background control worker.
    pub fn send(&self, command: WorkerCommand) {
        let _ = self.commands.send(command);
    }

    /// Start the daemon and re-enable automatic daemon supervision while the app is running.
    pub fn request_start_daemon(&mut self) {
        self.daemon_explicitly_stopped = false;
        self.send(WorkerCommand::Start);
    }

    /// Explicitly stop the daemon and suppress automatic restarts until the user starts it again.
    pub fn request_stop_daemon(&mut self) {
        self.daemon_explicitly_stopped = true;
        self.send(WorkerCommand::Stop);
    }

    /// Restart the daemon and keep automatic daemon supervision active.
    pub fn request_restart_daemon(&mut self) {
        self.daemon_explicitly_stopped = false;
        self.send(WorkerCommand::Restart);
    }

    /// Send a batch of [`WorkerCommand`]s in order.
    pub fn dispatch_all(&self, cmds: impl IntoIterator<Item = WorkerCommand>) {
        for cmd in cmds {
            self.send(cmd);
        }
    }

    /// Persist `self.prefs` to `<data_dir>/gui.toml`, surfacing any I/O failure as an error toast.
    pub fn save_prefs(&mut self) {
        if let Err(error) = self.prefs.save(&self.data_dir) {
            self.toasts
                .error(format!("Cannot save GUI preferences: {error}"));
        }
    }

    /// Update the active theme mode (`Dark`, `Light`, or `System`) and persist `gui.toml`.
    pub fn set_theme(&mut self, mode: ThemeMode, tx: &mut Tx) {
        if self.prefs.theme == mode {
            return;
        }
        self.prefs.theme = mode;
        self.resolved_dark = theme::resolve_dark(mode, self.resolved_dark);
        let scheme = theme::to_color_scheme(mode);
        tx.set_color_scheme(scheme);
        if let Some(handle) = self.app_handle() {
            handle.set_color_scheme(scheme);
        }
        self.save_prefs();
    }

    /// Toggle `prefs.advanced_mode` and persist `gui.toml`.
    pub fn toggle_advanced_mode(&mut self) {
        self.prefs.advanced_mode = !self.prefs.advanced_mode;
        self.save_prefs();
    }

    /// Select the active target peer device and immediately wipe any stale SFTP secret.
    pub fn select_device(&mut self, device_id: Option<DeviceId>) {
        if self.selected_device != device_id {
            self.selected_device = device_id;
            self.prune_stale_sftp_credentials();
        }
    }

    /// Execute a cross-workspace [`ViewJump`].
    pub fn apply_jump(&mut self, jump: ViewJump, tx: &mut Tx) {
        match jump {
            ViewJump::GoTo(view) => {
                self.active_view = view;
            }
            ViewJump::ShareFilesFor(device_id) => {
                self.select_device(Some(device_id.clone()));
                self.active_view = NavView::Share;
                self.open_share_files_dialog(device_id, tx);
            }
            ViewJump::PluginsFor(device_id) => {
                self.select_device(Some(device_id.clone()));
                self.plugins_view.scope = PluginScope::Device(device_id);
                self.active_view = NavView::Plugins;
            }
            ViewJump::ComposeSms { device_id, address } => {
                self.select_device(Some(device_id));
                self.messaging_view.prefill_sms(address);
                self.active_view = NavView::Messaging;
            }
        }
    }

    /// Open the resolved incoming downloads directory in the user's Linux file manager.
    pub fn open_incoming_folder(&mut self, tx: &mut Tx) {
        let Some(dir) = running_status(&self.state).map(|s| s.incoming_dir.clone()) else {
            return;
        };
        let _ = std::fs::create_dir_all(&dir);
        if let Err(error) = tx.open_path(&dir) {
            self.toasts
                .error(format!("Cannot open incoming folder: {error}"));
        }
    }

    /// Open `<data_dir>` (containing `plugins.toml`, `gui.toml`, and `handfast.log`) in the file manager.
    pub fn open_data_folder(&mut self, tx: &mut Tx) {
        let _ = std::fs::create_dir_all(&self.data_dir);
        if let Err(error) = tx.open_path(&self.data_dir) {
            self.toasts
                .error(format!("Cannot open data folder: {error}"));
        }
    }

    /// Open a native multi-file chooser (XDG Desktop Portal with `zenity`/`kdialog` fallback)
    /// to stream selected files to `device_id`.
    pub fn open_share_files_dialog(&mut self, device_id: DeviceId, tx: &mut Tx) {
        if self.share_view.dialog_open {
            return;
        }
        self.share_view.dialog_open = true;
        let opts = FileDialogOptions {
            title: "Select files to share".to_string(),
            ..FileDialogOptions::default()
        };
        let target = device_id;
        tx.open_files(opts, move |s: &mut Self, res, _tx| {
            s.share_view.dialog_open = false;
            match res {
                Ok(Some(paths)) if !paths.is_empty() => {
                    s.send(WorkerCommand::ShareFiles {
                        device_id: target.clone(),
                        paths,
                    });
                }
                Ok(_) => {}
                Err(_) => {
                    let pending =
                        dialogs::pick_files_async("Select files to share", None, s.waker.clone());
                    s.fallback_pickers
                        .push((FallbackPickerKind::ShareFiles(target.clone()), pending));
                }
            }
        });
    }

    /// Open a native folder chooser to stream top-level files (`<= 100`) to `device_id`.
    pub fn open_share_folder_dialog(&mut self, device_id: DeviceId, tx: &mut Tx) {
        if self.share_view.dialog_open {
            return;
        }
        self.share_view.dialog_open = true;
        let opts = FileDialogOptions {
            title: "Select folder to share".to_string(),
            ..FileDialogOptions::default()
        };
        let target = device_id;
        tx.open_folder(opts, move |s: &mut Self, res, _tx| {
            s.share_view.dialog_open = false;
            match res {
                Ok(Some(folder)) => {
                    s.send(WorkerCommand::ShareFiles {
                        device_id: target.clone(),
                        paths: vec![folder],
                    });
                }
                Ok(None) => {}
                Err(_) => {
                    let pending =
                        dialogs::pick_folder_async("Select folder to share", None, s.waker.clone());
                    s.fallback_pickers
                        .push((FallbackPickerKind::ShareFolder(target.clone()), pending));
                }
            }
        });
    }

    /// Open a native folder chooser for Settings (`Incoming Folder` or `[contacts] vCard Folder`).
    pub fn pick_settings_folder(&mut self, for_contacts: bool, tx: &mut Tx) {
        let title = if for_contacts {
            "Select Local Contacts vCard Folder"
        } else {
            "Select Incoming Downloads Directory"
        };
        let opts = FileDialogOptions {
            title: title.to_string(),
            ..FileDialogOptions::default()
        };
        tx.open_folder(opts, move |s: &mut Self, res, _tx| match res {
            Ok(Some(folder)) => {
                if for_contacts {
                    s.settings_view.draft.set_contacts_dir_path(Some(folder));
                } else {
                    s.settings_view.draft.set_incoming_dir_path(folder);
                }
            }
            Ok(None) => {}
            Err(_) => {
                let kind = if for_contacts {
                    FallbackPickerKind::ContactsDir
                } else {
                    FallbackPickerKind::IncomingDir
                };
                let pending = dialogs::pick_folder_async(title, None, s.waker.clone());
                s.fallback_pickers.push((kind, pending));
            }
        });
    }

    /// Open a native file chooser to select an executable for `[runcommand]` in Settings.
    pub fn pick_run_command_executable(&mut self, tx: &mut Tx) {
        let title = "Select Executable for RunCommand";
        let opts = FileDialogOptions {
            title: title.to_string(),
            ..FileDialogOptions::default()
        };
        tx.open_file(opts, move |s: &mut Self, res, _tx| match res {
            Ok(Some(exe_path)) => {
                s.settings_view.draft.set_picked_executable(exe_path);
            }
            Ok(None) => {}
            Err(_) => {
                let pending = dialogs::pick_files_async(title, None, s.waker.clone());
                s.fallback_pickers
                    .push((FallbackPickerKind::RunCommandExe, pending));
            }
        });
    }

    /// Quick-Share the local OS clipboard (`Ctrl+V` or button) to the selected connected peer:
    /// shares file paths if the clipboard carries files, opens URL if clipboard is a safe URL,
    /// or pushes plain text via `ShareText`.
    pub fn trigger_quick_share_clipboard(&mut self, tx: &mut Tx) {
        let Some(target_id) = self.active_connected_device_id() else {
            self.toasts
                .warning("Connect and select a paired peer before quick-sharing the clipboard.");
            return;
        };
        tx.read_clipboard(
            move |s: &mut Self, content: &rune::ClipboardContent, _tx: &mut Tx| {
                let files = content.files();
                if !files.is_empty() {
                    s.active_view = NavView::Share;
                    s.send(WorkerCommand::ShareFiles {
                        device_id: target_id.clone(),
                        paths: files.to_vec(),
                    });
                    return;
                }
                let clip_text = content.text();
                let trimmed = clip_text.trim();
                if !trimmed.is_empty() {
                    let action = if is_safe_share_url(trimmed) && !trimmed.contains('\n') {
                        PluginAction::ShareUrl {
                            url: trimmed.to_string(),
                        }
                    } else {
                        PluginAction::ShareText {
                            text: clip_text.to_string(),
                        }
                    };
                    s.send(WorkerCommand::PluginAction {
                        device_id: target_id.clone(),
                        action,
                        quiet: false,
                    });
                } else {
                    s.toasts
                        .warning("Clipboard does not contain shareable files or text.");
                }
            },
        );
    }

    /// Trigger an off-thread `handfast doctor` run and optionally copy the PII-redacted
    /// Markdown report to the clipboard when finished.
    pub fn request_redacted_diagnostics(&mut self, compact_store: bool, copy_to_clipboard: bool) {
        self.settings_view.running_doctor = true;
        self.settings_view.copy_diagnostics_on_finish = copy_to_clipboard;
        self.send(WorkerCommand::RunDoctor { compact_store });
    }

    /// Active connected paired target device ID, if one is selected/resolvable.
    #[must_use]
    pub fn active_connected_device_id(&self) -> Option<DeviceId> {
        running_snapshot(&self.state)
            .and_then(|snap| resolve_active_device(snap, self.selected_device.as_ref()))
            .filter(|d| d.connected)
            .map(|d| d.device_id.clone())
    }

    /// Handle external files or folders dropped onto the window.
    pub fn handle_dropped_paths(&mut self, paths: Vec<PathBuf>) {
        self.file_drag_hover = false;
        self.hovered_file_count = 0;
        if paths.is_empty() {
            return;
        }
        if let Some(target_id) = self.active_connected_device_id() {
            self.active_view = NavView::Share;
            self.send(WorkerCommand::ShareFiles {
                device_id: target_id,
                paths,
            });
        } else {
            self.toasts.warning(
                "Connect and select a paired peer before dropping files or folders onto the window.",
            );
        }
    }

    /// Handle plain text or URLs dragged from a browser/terminal onto the window.
    pub fn handle_dropped_text(&mut self, dropped: &str) {
        self.file_drag_hover = false;
        self.hovered_file_count = 0;
        let trimmed = dropped.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Some(target_id) = self.active_connected_device_id() {
            self.active_view = NavView::Share;
            let action = if is_safe_share_url(trimmed) && !trimmed.contains('\n') {
                PluginAction::ShareUrl {
                    url: trimmed.to_string(),
                }
            } else {
                PluginAction::ShareText {
                    text: dropped.to_string(),
                }
            };
            self.send(WorkerCommand::PluginAction {
                device_id: target_id,
                action,
                quiet: false,
            });
        } else {
            self.active_view = NavView::Share;
            if is_safe_share_url(trimmed) && !trimmed.contains('\n') {
                self.share_view.url_edit = rune::TextEdit::new(trimmed.to_string());
            } else {
                self.share_view.set_text_payload(dropped.to_string());
            }
            self.toasts
                .info("Loaded dropped text into Share draft; connect a peer to send.");
        }
    }

    /// Dismiss the global incoming SAS pairing modal for the frontmost pending request
    /// (the request remains actionable in `Devices & Pairing` and the system tray).
    pub fn dismiss_active_pairing_modal(&mut self) {
        if let Some(pairing) = self.active_modal_pairing().cloned() {
            self.dismissed_pairing_modals
                .insert((pairing.device_id.to_string(), pairing.fingerprint));
        }
    }

    fn active_modal_pairing(&self) -> Option<&PairingSummary> {
        if self.active_view == NavView::Devices {
            return None;
        }
        let status = running_status(&self.state)?;
        status.pending_pairings.iter().find(|p| {
            !self
                .dismissed_pairing_modals
                .contains(&(p.device_id.to_string(), p.fingerprint.clone()))
        })
    }

    fn on_key_capture(s: &mut Self, ev: &KeyEvent, tx: &mut Tx) -> bool {
        if ev.key == Key::Function(5) && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.shift {
            s.send(WorkerCommand::Refresh);
            s.log_viewer.request_refresh(true);
            return true;
        }
        let primary_ctrl = (ev.mods.ctrl || ev.mods.cmd) && !ev.mods.alt && !ev.mods.shift;
        if primary_ctrl {
            if let Some(target_view) = NavView::from_digit_key(&ev.key) {
                s.active_view = target_view;
                return true;
            }
            let cmd_char = match &ev.key {
                Key::Command(ch) => Some(ch.to_ascii_lowercase()),
                Key::Text(ch) if ch.len() == 1 => {
                    Some(ch.as_bytes()[0].to_ascii_lowercase() as char)
                }
                _ => None,
            };
            if cmd_char == Some('r') {
                s.send(WorkerCommand::Refresh);
                s.log_viewer.request_refresh(true);
                return true;
            }
            if cmd_char == Some('v') && !tx.text_focused() {
                s.trigger_quick_share_clipboard(tx);
                return true;
            }
        }
        if ev.key == Key::Escape && !tx.text_focused() && s.devices_view.confirm_unpair.is_some() {
            s.devices_view.confirm_unpair = None;
            return true;
        }
        false
    }

    fn on_window_visibility_changed(&mut self, visible: bool) {
        if self.window_visible == visible {
            return;
        }
        self.window_visible = visible;
        if visible {
            self.send(WorkerCommand::SetWindowHidden(false));
            self.send(WorkerCommand::SetPollInterval(
                self.prefs.visible_poll_interval(),
            ));
            self.send(WorkerCommand::Refresh);
        } else {
            // Security boundary #1: mask revealed SFTP secret immediately when hidden/minimized.
            self.media_view.reveal_sftp_password = false;
            self.send(WorkerCommand::SetWindowHidden(true));
            self.send(WorkerCommand::SetPollInterval(
                self.prefs.hidden_poll_interval(),
            ));
        }
        self.sync_tray();
    }

    fn set_window_visible_with_handle(
        &mut self,
        handle: Option<&AppHandle<Self>>,
        visible: bool,
        activation_token: Option<String>,
    ) {
        self.window_visible = visible;
        if visible {
            if let Some(h) = handle {
                match activation_token {
                    Some(tok) if !tok.is_empty() => h.activate(tok),
                    _ => h.open(),
                }
            }
            self.send(WorkerCommand::SetWindowHidden(false));
            self.send(WorkerCommand::SetPollInterval(
                self.prefs.visible_poll_interval(),
            ));
            self.send(WorkerCommand::Refresh);
        } else {
            self.media_view.reveal_sftp_password = false;
            if let Some(h) = handle {
                h.hide();
            }
            self.send(WorkerCommand::SetWindowHidden(true));
            self.send(WorkerCommand::SetPollInterval(
                self.prefs.hidden_poll_interval(),
            ));
        }
        self.sync_tray();
    }

    /// Explicitly hide or show the window (callable from UI controls and tests).
    pub fn set_window_visible(&mut self, visible: bool) {
        let handle = self.app_handle();
        self.set_window_visible_with_handle(handle.as_ref(), visible, None);
    }

    /// Initiate clean application exit, wiping ephemeral secrets.
    pub fn request_quit(&mut self, tx: Option<&mut Tx>) {
        self.quitting = true;
        self.media_view.wipe_sftp_secret();
        if let Some(t) = tx {
            t.quit();
        } else if let Some(handle) = self.app_handle() {
            handle.quit();
        }
    }

    fn handle_close_request(&mut self, tx: &mut Tx) -> CloseResponse {
        if should_intercept_close_to_tray(
            self.prefs.close_to_tray,
            self.is_tray_active(),
            self.quitting,
            true,
        ) {
            self.set_window_visible(false);
            return CloseResponse::Defer;
        }
        self.quitting = true;
        self.media_view.wipe_sftp_secret();
        tx.quit();
        CloseResponse::Close
    }

    fn sync_tray(&mut self) {
        let next = build_tray_snapshot(&self.state, self.window_visible);
        if self.last_tray_snapshot.as_ref() == Some(&next) {
            return;
        }
        if let Some(tray) = &self.rune_tray {
            let icon_changed = self
                .last_tray_snapshot
                .as_ref()
                .is_none_or(|prev| prev.icon_state != next.icon_state);
            if icon_changed {
                let img = icon::render_tray_icon(icon::TRAY_ICON_SIZE, next.icon_state);
                let _ = tray.set_icon(TrayIcon::rgba(img.width, img.height, img.rgba));
            }
            tray.set_tooltip(format_tooltip(&next));
            tray.set_menu(build_rune_tray_menu(&next));
        }
        self.last_tray_snapshot = Some(next);
    }

    /// Drain pending updates from the background worker thread, returning `true` if UI state changed.
    pub fn drain_worker_updates(&mut self) -> bool {
        let mut changed = false;
        let mut state_changed = false;

        while let Ok(update) = self.updates.try_recv() {
            changed = true;
            match update {
                WorkerUpdate::State(state) => {
                    self.state = state;
                    state_changed = true;
                }
                WorkerUpdate::Toast {
                    kind,
                    title,
                    message,
                } => {
                    self.toasts
                        .push_at(kind, title, message, kind.default_ttl(), Instant::now());
                }
                WorkerUpdate::PairVerificationKey { device_id, key } => {
                    self.devices_view
                        .outbound_sas_keys
                        .insert(device_id.to_string(), key);
                }
                WorkerUpdate::TransferFinished {
                    device_id,
                    file_name,
                    result,
                } => {
                    self.share_view
                        .record_transfer(device_id, file_name, result);
                }
                WorkerUpdate::BatchProgress(progress) => {
                    self.share_view.batch_progress = progress;
                }
                WorkerUpdate::ConfigSaved { restart_required } => {
                    self.settings_view.draft.dirty = false;
                    if restart_required {
                        self.settings_view.restart_required = true;
                    }
                }
                WorkerUpdate::SftpCredentialsLoaded {
                    device_id,
                    credentials,
                } => {
                    self.media_view.sftp_credentials = credentials.map(|c| (device_id, c));
                    self.media_view.reveal_sftp_password = false;
                }
                WorkerUpdate::DoctorFinished(report) => {
                    self.settings_view.running_doctor = false;
                    let log_text = self.log_viewer.visible_text();
                    let log_opt = (!log_text.is_empty()).then_some(log_text.as_str());
                    let md = theme::build_redacted_diagnostics(&report, &self.state, log_opt);
                    if self.settings_view.copy_diagnostics_on_finish {
                        self.settings_view.copy_diagnostics_on_finish = false;
                        self.pending_clipboard_copy = Some(md.clone());
                        self.toasts.success("Diagnostics report copied.");
                    }
                    self.settings_view.last_doctor = Some((report, md));
                }
                WorkerUpdate::ServiceSnapshot(info) => {
                    self.settings_view.service_info = info;
                }
                WorkerUpdate::UpdateChecked(result) => {
                    self.settings_view.checking_updates = false;
                    self.settings_view.last_update_check = Some(result);
                }
                WorkerUpdate::UpdateApplied(result) => {
                    self.settings_view.applying_update = false;
                    self.settings_view.last_update_applied = Some(result);
                }
                WorkerUpdate::ClipboardLoaded(result) => match result {
                    Ok(Some(clip)) if !clip.is_empty() => {
                        self.share_view.set_text_payload(clip);
                        self.toasts.info("Loaded text from your clipboard.");
                    }
                    Ok(_) => {
                        self.toasts.warning("Nothing to paste from your clipboard.");
                    }
                    Err(err) => {
                        self.toasts.error(err);
                    }
                },
            }
        }

        if state_changed {
            if let Some(snapshot) = running_snapshot(&self.state) {
                let valid = self
                    .selected_device
                    .as_ref()
                    .is_some_and(|sel| snapshot.status.paired.iter().any(|p| &p.device_id == sel));
                if !valid {
                    self.selected_device =
                        resolve_active_device(snapshot, None).map(|d| d.device_id.clone());
                }

                let paired_ids: Vec<DeviceId> = snapshot
                    .status
                    .paired
                    .iter()
                    .map(|p| p.device_id.clone())
                    .collect();
                self.devices_view.prune_completed_outbound_sas(&paired_ids);
                self.plugins_view.prune_stale_scope(snapshot);
                self.settings_view.draft.sync_if_clean(&snapshot.config);

                // Clean up modal dismissals for pairing requests that have been resolved.
                self.dismissed_pairing_modals.retain(|(dev_id, fp)| {
                    snapshot
                        .status
                        .pending_pairings
                        .iter()
                        .any(|p| p.device_id.as_str() == dev_id.as_str() && &p.fingerprint == fp)
                });
            }
            self.prune_stale_sftp_credentials();
            self.sync_tray();
        }

        changed
    }

    /// Wipe cached on-demand `SftpCredentials` (triggering its zeroing `Drop`)
    /// whenever the daemon stops, the owning peer disconnects, the peer's SFTP
    /// server stops running, or the user switches the active target peer.
    pub fn prune_stale_sftp_credentials(&mut self) {
        let Some((cred_dev_id, _)) = &self.media_view.sftp_credentials else {
            return;
        };
        let keep = running_snapshot(&self.state).is_some_and(|snapshot| {
            let selected_matches = match self.selected_device.as_ref() {
                Some(sel) => sel == cred_dev_id,
                None => resolve_active_device(snapshot, None)
                    .is_some_and(|dev| &dev.device_id == cred_dev_id),
            };
            let peer_connected = snapshot
                .status
                .paired
                .iter()
                .any(|dev| dev.connected && &dev.device_id == cred_dev_id);
            let sftp_running =
                device_telemetry(snapshot, cred_dev_id).is_some_and(|t| t.sftp.running);
            selected_matches && peer_connected && sftp_running
        });
        if !keep {
            self.media_view.wipe_sftp_secret();
        }
    }

    fn drain_tray_events(&mut self, mut tx: Option<&mut Tx>) -> bool {
        let mut events = Vec::new();
        if let Some(rx) = &self.tray_events {
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
        }
        if events.is_empty() {
            return false;
        }
        for event in events {
            self.apply_tray_event(event, tx.as_deref_mut());
        }
        true
    }

    /// Apply a single [`TrayEvent`] from the system tray or single-instance wakeup socket.
    pub fn apply_tray_event(&mut self, event: TrayEvent, tx: Option<&mut Tx>) {
        match event {
            TrayEvent::ToggleWindow => {
                let target = !self.window_visible;
                self.set_window_visible(target);
            }
            TrayEvent::ShowWindow => {
                self.set_window_visible(true);
            }
            TrayEvent::HideWindow => {
                self.set_window_visible(false);
            }
            TrayEvent::StartDaemon => {
                self.request_start_daemon();
            }
            TrayEvent::StopDaemon => {
                self.request_stop_daemon();
            }
            TrayEvent::OpenIncoming => {
                if let Some(t) = tx {
                    self.open_incoming_folder(t);
                } else if let Some(status) = running_status(&self.state) {
                    if let Err(err) = dialogs::open_folder_in_file_manager(&status.incoming_dir) {
                        self.toasts.error(format!(
                            "Cannot open {}: {err}",
                            status.incoming_dir.display()
                        ));
                    }
                }
            }
            TrayEvent::AcceptPairing {
                device_id,
                fingerprint,
            } => {
                if let Ok(id) = DeviceId::new(&device_id) {
                    self.send(WorkerCommand::PairingDecision {
                        device_id: id,
                        accept: true,
                        fingerprint,
                    });
                }
            }
            TrayEvent::RejectPairing {
                device_id,
                fingerprint,
            } => {
                if let Ok(id) = DeviceId::new(&device_id) {
                    self.send(WorkerCommand::PairingDecision {
                        device_id: id,
                        accept: false,
                        fingerprint,
                    });
                }
            }
            TrayEvent::PingDevice { device_id } => {
                if let Ok(id) = DeviceId::new(&device_id) {
                    self.send(WorkerCommand::PluginAction {
                        device_id: id,
                        action: PluginAction::Ping { message: None },
                        quiet: false,
                    });
                }
            }
            TrayEvent::RingDevice { device_id } => {
                if let Ok(id) = DeviceId::new(&device_id) {
                    self.send(WorkerCommand::PluginAction {
                        device_id: id,
                        action: PluginAction::FindMyPhone,
                        quiet: false,
                    });
                }
            }
            TrayEvent::SendToFiles { .. } => {
                self.set_window_visible(true);
                self.active_view = NavView::Share;
            }
            TrayEvent::Quit => {
                self.request_quit(tx);
            }
        }
    }

    fn drain_fallback_pickers(&mut self) -> bool {
        if self.fallback_pickers.is_empty() {
            return false;
        }
        let mut changed = false;
        let mut remaining = Vec::new();
        for (kind, pending) in std::mem::take(&mut self.fallback_pickers) {
            let Some(res) = pending.try_recv() else {
                remaining.push((kind, pending));
                continue;
            };
            changed = true;
            match (kind, res) {
                (FallbackPickerKind::ShareFiles(dev), DialogResult::Files(paths))
                    if !paths.is_empty() =>
                {
                    self.send(WorkerCommand::ShareFiles {
                        device_id: dev,
                        paths,
                    });
                }
                (FallbackPickerKind::ShareFolder(dev), DialogResult::Folder(dir)) => {
                    self.send(WorkerCommand::ShareFiles {
                        device_id: dev,
                        paths: vec![dir],
                    });
                }
                (FallbackPickerKind::IncomingDir, DialogResult::Folder(dir)) => {
                    self.settings_view.draft.set_incoming_dir_path(dir);
                }
                (FallbackPickerKind::ContactsDir, DialogResult::Folder(dir)) => {
                    self.settings_view.draft.set_contacts_dir_path(Some(dir));
                }
                (FallbackPickerKind::RunCommandExe, DialogResult::Files(paths)) => {
                    if let Some(first) = paths.into_iter().next() {
                        self.settings_view.draft.set_picked_executable(first);
                    }
                }
                (_, DialogResult::Error(err)) => {
                    self.toasts.error(format!("Dialog failed: {err}"));
                }
                _ => {}
            }
        }
        self.fallback_pickers = remaining;
        if !self.fallback_pickers.is_empty() {
            // Wake gently while an external zenity/kdialog child is still open if waker wasn't set.
            changed = true;
        }
        changed
    }

    fn poll(s: &mut Self, clock_secs: f64, tx: &mut Tx) -> bool {
        let mut dirty = false;
        dirty |= s.drain_worker_updates();
        dirty |= s.drain_tray_events(Some(tx));
        dirty |= s.drain_fallback_pickers();

        if s.window_visible && (s.active_view == NavView::Settings || s.prefs.advanced_mode) {
            dirty |= s.log_viewer.poll();
        }

        dirty |= s.log_viewer.poll_clock(clock_secs);
        dirty |= s.overview_view.poll_clock(clock_secs);
        dirty |= s.media_view.poll_clock(clock_secs);
        dirty |= s.settings_view.poll_clock(clock_secs);

        if let Some(payload) = s.pending_clipboard_copy.take() {
            tx.copy(payload);
            dirty = true;
        }

        let now = Instant::now();
        if s.toasts.prune_expired(now) > 0 {
            dirty = true;
        }
        if let Some(delay) = s.toasts.next_expiry_delay(now) {
            tx.wake_after(delay.min(Duration::from_millis(250)));
        } else if !s.fallback_pickers.is_empty() {
            tx.wake_after(Duration::from_millis(150));
        }

        dirty
    }

    /// Root Rune view function rendering the `SplitView` shell, `Sidebar`, `Toolbar`,
    /// active workspace, incoming SAS pairing `Dialog`, and `ToastRegion` overlays.
    pub fn view(s: &Self, cx: &mut Cx<Self>) -> El {
        let k = s.kit_for_env(cx.system_dark());
        cx.foreground(k.c.text_base);
        cx.focus_ring(2.0, 2.0, k.c.border_focus);
        cx.press_cursor(rune::Cursor::Pointer);
        cx.disabled_cursor(rune::Cursor::NotAllowed);

        let mut overlays: Vec<El> = Vec::new();

        let sidebar_el = s.build_sidebar(k);
        let toolbar = s.build_toolbar(k, &mut overlays);
        let main_el = s.build_main_workspace(k, &mut overlays);

        s.build_incoming_pairing_modal(k, &mut overlays);

        if let Some(toast_overlay) =
            s.toasts
                .build_overlay(k, Instant::now(), |app: &mut Self, id| {
                    app.toasts.dismiss(id);
                })
        {
            overlays.push(toast_overlay);
        }

        let shell = SplitView::new(main_el)
            .sidebar(&s.sidebar, |app: &mut Self| &mut app.sidebar, sidebar_el)
            .toolbar(toolbar)
            .frame_inset(8.0)
            .main_min_width(480.0)
            .reduced_motion(cx.is_reduced_motion())
            .build(k)
            .on_drop_files(|app: &mut Self, paths: &[PathBuf], _tx: &mut Tx| {
                app.handle_dropped_paths(paths.to_vec());
            })
            .on_drop_text(|app: &mut Self, dropped: &str, _tx: &mut Tx| {
                app.handle_dropped_text(dropped);
            })
            .on_drop_hover_within(|app: &mut Self, over: bool, tx: &mut Tx| {
                app.file_drag_hover = over;
                app.hovered_file_count = if over {
                    tx.drag_paths().map_or(1, <[PathBuf]>::len)
                } else {
                    0
                };
            });

        rune_kit::root(shell, overlays)
    }

    fn build_sidebar(&self, k: &Kit) -> El {
        let brand_header = row()
            .w_full()
            .py(6.0)
            .px(4.0)
            .gap(10.0)
            .center_y()
            .child(widgets::flame_brand_mark(&self.brand_logo, 28.0))
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(1.0)
                    .child(
                        text("Handfast")
                            .font(k.ty.body_medium)
                            .color(k.c.text_base)
                            .truncate(),
                    )
                    .child(
                        text(format!("v{}", env!("CARGO_PKG_VERSION")))
                            .font(k.ty.caption())
                            .color(k.c.text_muted)
                            .truncate(),
                    ),
            );

        let snapshot = running_snapshot(&self.state);
        let pending_pairings = snapshot.map_or(0, |snap| snap.status.pending_pairings.len());
        let active_transfers = snapshot.map_or(0, |snap| snap.status.transfers.len());
        let active_notifs = snapshot
            .and_then(|snap| {
                resolve_active_device(snap, self.selected_device.as_ref())
                    .and_then(|d| device_telemetry(snap, &d.device_id))
            })
            .map_or(0, |t| t.notifications.len());

        let mut nav_section = SidebarSection::new("Workspaces").key("sidebar-workspaces");
        for nav in NavView::ALL {
            let selected = self.active_view == nav;
            let mut row_builder = SidebarRow::new(nav.label())
                .icon(nav.icon())
                .selected(selected)
                .on_select(move |app: &mut Self, _tx: &mut Tx| {
                    app.active_view = nav;
                });

            match nav {
                NavView::Devices if pending_pairings > 0 => {
                    row_builder = row_builder
                        .badge(pending_pairings.to_string())
                        .status(RowStatus::Attention);
                }
                NavView::Share if active_transfers > 0 => {
                    row_builder = row_builder
                        .badge(active_transfers.to_string())
                        .status(RowStatus::Busy);
                }
                NavView::Messaging if active_notifs > 0 => {
                    row_builder = row_builder.badge(active_notifs.to_string());
                }
                NavView::Plugins => {
                    row_builder = row_builder.badge("31");
                }
                _ => {
                    row_builder = row_builder.detail(nav.shortcut_hint());
                }
            }

            nav_section = nav_section.row(row_builder.build(k).key(nav.nav_key()));
        }

        let tray_on = self.is_tray_active();
        let tray_pill = widgets::status_pill(
            k,
            if tray_on {
                "System Tray Active"
            } else {
                "Window Mode"
            },
            if tray_on {
                Tone::Success
            } else {
                Tone::Neutral
            },
        );

        let has_incoming = running_status(&self.state).is_some();
        let open_incoming_btn = Button::new("Open Incoming Downloads")
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Regular)
            .icon(&glyphs::FOLDER_OPEN)
            .disabled(!has_incoming)
            .on_press(|app: &mut Self, tx: &mut Tx| {
                app.open_incoming_folder(tx);
            })
            .build(k);

        let footer = col()
            .w_full()
            .gap(SPACE_XS)
            .child(row().w_full().child(tray_pill))
            .child(open_incoming_btn);

        Sidebar::new()
            .label("Handfast workspaces")
            .row_gap(2.0)
            .header(brand_header)
            .section(nav_section)
            .footer(footer)
            .build(k)
    }

    fn build_toolbar(&self, k: &Kit, overlays: &mut Vec<El>) -> Toolbar {
        let running = matches!(&self.state, DaemonState::Running(_));
        let unreachable = matches!(&self.state, DaemonState::Unreachable(_));

        let daemon_pill = widgets::status_pill(
            k,
            status_label(&self.state),
            theme::daemon_state_tone(running, unreachable),
        );

        let mut leading = row().gap(6.0).center_y().child(daemon_pill);
        if !running {
            leading = leading.child(
                Button::new("Start Daemon")
                    .variant(ButtonVariant::Submit)
                    .control_size(ControlSize::Regular)
                    .on_press(|app: &mut Self, _tx: &mut Tx| app.request_start_daemon())
                    .build(k)
                    .key("toolbar-start-daemon"),
            );
        } else {
            leading = leading
                .child(
                    Button::new("Stop")
                        .variant(ButtonVariant::Danger)
                        .control_size(ControlSize::Regular)
                        .on_press(|app: &mut Self, _tx: &mut Tx| app.request_stop_daemon())
                        .build(k)
                        .key("toolbar-stop-daemon"),
                )
                .child(
                    Button::new("Restart")
                        .variant(ButtonVariant::Neutral)
                        .control_size(ControlSize::Regular)
                        .on_press(|app: &mut Self, _tx: &mut Tx| app.request_restart_daemon())
                        .build(k)
                        .key("toolbar-restart-daemon"),
                );
        }

        leading = leading.child(
            IconButton::new(&theme::ICON_REFRESH)
                .label("Refresh daemon snapshot")
                .help("Refresh daemon snapshot (Ctrl+R / F5)")
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .on_press(|app: &mut Self, _tx: &mut Tx| {
                    app.send(WorkerCommand::Refresh);
                    app.log_viewer.request_refresh(true);
                })
                .build(k)
                .key("toolbar-refresh"),
        );

        // Center: Target Peer selector
        let center = if let Some(snapshot) = running_snapshot(&self.state) {
            if !snapshot.status.paired.is_empty() {
                let active_id = resolve_active_device(snapshot, self.selected_device.as_ref())
                    .map(|d| d.device_id.as_str());

                let mut option_storage: Vec<(String, String, String)> =
                    Vec::with_capacity(snapshot.status.paired.len());
                for dev in &snapshot.status.paired {
                    let bat = device_telemetry(snapshot, &dev.device_id)
                        .and_then(|t| t.battery.as_ref())
                        .and_then(|b| b.charge)
                        .map_or_else(String::new, |pct| format!(" â€¢ {pct}%"));
                    let state_word = if dev.connected { "online" } else { "offline" };
                    option_storage.push((
                        dev.device_id.to_string(),
                        dev.device_name.clone(),
                        format!("{state_word}{bat}"),
                    ));
                }
                let opts: Vec<SelectOption> = option_storage
                    .iter()
                    .map(|(id, name, detail)| SelectOption::new(id, name).detail(detail))
                    .collect();

                let sel = Select::options("toolbar-target-peer", &opts)
                    .current(active_id)
                    .placeholder("Select peerâ€¦")
                    .label("Target paired device")
                    .width(230.0)
                    .open_state(&self.peer_select_state, |app: &mut Self| {
                        &mut app.peer_select_state
                    })
                    .on_choose(|app: &mut Self, chosen_id: &str, _tx: &mut Tx| {
                        if let Ok(parsed) = DeviceId::new(chosen_id) {
                            app.select_device(Some(parsed));
                        }
                    })
                    .build(k, overlays);

                row().gap(6.0).center_y().child(sel)
            } else {
                el()
            }
        } else {
            el()
        };

        // Trailing: Advanced Switch, Dark/Light/System SegmentedControl, Hide to Tray, Quit
        let adv_switch = Switch::new(self.prefs.advanced_mode)
            .key("toolbar-advanced-switch")
            .label("Advanced")
            .control_size(ControlSize::Regular)
            .on_toggle(|app: &mut Self| {
                app.toggle_advanced_mode();
            })
            .build(k);

        let theme_idx = match self.prefs.theme {
            ThemeMode::Dark => 0,
            ThemeMode::Light => 1,
            ThemeMode::System => 2,
        };
        let theme_seg = SegmentedControl::new(&["Dark", "Light", "Auto"], Some(theme_idx))
            .key("toolbar-theme-seg")
            .label("Theme appearance")
            .fit()
            .on_pick(|app: &mut Self, idx: usize, tx: &mut Tx| {
                let mode = match idx {
                    0 => ThemeMode::Dark,
                    1 => ThemeMode::Light,
                    _ => ThemeMode::System,
                };
                app.set_theme(mode, tx);
            })
            .build(k);

        let mut trailing = row()
            .gap(SPACE_SM)
            .center_y()
            .child(adv_switch)
            .child(theme_seg);

        if self.is_tray_active() {
            trailing = trailing.child(
                Button::new("Hide")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Regular)
                    .help("Minimize window into the system tray")
                    .on_press(|app: &mut Self, _tx: &mut Tx| {
                        app.set_window_visible(false);
                    })
                    .build(k)
                    .key("toolbar-hide-tray"),
            );
        }

        trailing = trailing.child(
            Button::new("Quit")
                .variant(ButtonVariant::Danger)
                .control_size(ControlSize::Regular)
                .help("Quit Handfast")
                .on_press(|app: &mut Self, tx: &mut Tx| {
                    app.request_quit(Some(tx));
                })
                .build(k)
                .key("toolbar-quit"),
        );

        Toolbar::new()
            .title(self.active_view.label())
            .leading(leading)
            .center(center)
            .trailing(trailing)
    }

    fn build_main_workspace(&self, k: &Kit, overlays: &mut Vec<El>) -> El {
        let mut content = col().w_full().gap(SPACE_MD);

        if self.file_drag_hover && self.active_view != NavView::Share {
            let count = self.hovered_file_count.max(1);
            content = content.child(widgets::tinted_callout(
                k,
                Tone::Accent,
                &format!("Drop {count} Item(s) to Share"),
                "Release anywhere on the window to stream immediately to the selected connected peer.",
                None,
            ));
        }

        let header = col()
            .w_full()
            .gap(2.0)
            .child(
                text(self.active_view.label())
                    .role("heading")
                    .font(theme::heading_lg(k))
                    .color(k.c.text_base),
            )
            .child(
                text(self.active_view.subtitle())
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .wrap(),
            );
        content = content.child(header);

        let workspace_el = match self.active_view {
            NavView::Overview => views::overview::view(self, k, overlays),
            NavView::Devices => views::devices::view(self, k, overlays),
            NavView::Share => views::share::view(self, k, overlays),
            NavView::Messaging => views::messaging::view(self, k, overlays),
            NavView::Media => views::media::view(self, k, overlays),
            NavView::RemoteInput => views::remote_input::view(self, k, overlays),
            NavView::Plugins => views::plugins::view(self, k, overlays),
            NavView::Settings => views::settings::view(self, k, overlays),
        };
        content = content.child(workspace_el);

        col()
            .key("handfast-main-scroll")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .fill(k.c.page)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .padding(20.0)
            .child(content)
    }

    fn build_incoming_pairing_modal(&self, k: &Kit, overlays: &mut Vec<El>) {
        let Some(pairing) = self.active_modal_pairing() else {
            return;
        };

        let sas = pairing.verification_key.as_deref().unwrap_or("--------");
        let dev_id = pairing.device_id.clone();
        let dev_id_reject = pairing.device_id.clone();
        let fp_accept = pairing.fingerprint.clone();
        let fp_reject = pairing.fingerprint.clone();

        let body = col()
            .w_full()
            .gap(SPACE_SM)
            .child(
                row()
                    .gap(SPACE_SM)
                    .center_y()
                    .child(
                        text(pairing.device_name.clone())
                            .font(theme::card_title_style(k))
                            .color(k.c.text_base),
                    )
                    .child(widgets::status_pill(k, "SAS Verification", Tone::Warning)),
            )
            .child(widgets::code_well(
                k,
                col()
                    .w_full()
                    .items_center()
                    .gap(4.0)
                    .child(
                        text("VERIFICATION KEY")
                            .font(k.ty.small_medium)
                            .color(k.c.text_muted),
                    )
                    .child(
                        text(sas.to_owned())
                            .font(theme::heading_lg(k))
                            .color(k.c.warning.fg)
                            .selectable(true),
                    ),
            ));

        let review_btn = Button::new("Open Devices")
            .variant(ButtonVariant::Ghost)
            .on_press(|app: &mut Self, _tx: &mut Tx| {
                app.active_view = NavView::Devices;
            })
            .build(k);

        let reject_btn = Button::new("Reject")
            .variant(ButtonVariant::Danger)
            .on_press(move |app: &mut Self, _tx: &mut Tx| {
                app.send(WorkerCommand::PairingDecision {
                    device_id: dev_id_reject.clone(),
                    accept: false,
                    fingerprint: fp_reject.clone(),
                });
            })
            .build(k);

        let accept_btn = Button::new("Accept & Pin TLS Cert")
            .variant(ButtonVariant::Submit)
            .on_press(move |app: &mut Self, _tx: &mut Tx| {
                app.send(WorkerCommand::PairingDecision {
                    device_id: dev_id.clone(),
                    accept: true,
                    fingerprint: fp_accept.clone(),
                });
            })
            .build(k);

        Dialog::new("incoming-pairing-dialog", "Incoming Pairing Request")
            .open(true)
            .description(
                "Confirm that the 8-character SAS verification key matches on both screens before accepting.",
            )
            .width(460.0)
            .child(body)
            .footer(
                row()
                    .w_full()
                    .gap(SPACE_SM)
                    .justify_end()
                    .child(review_btn)
                    .child(reject_btn)
                    .child(accept_btn),
            )
            .on_close(|app: &mut Self| {
                app.dismiss_active_pairing_modal();
            })
            .build(k, overlays);
    }
}

/// Convert [`TraySnapshot`] into `rune::TrayItem` entries via [`MenuModel::from_snapshot`].
#[must_use]
pub fn build_rune_tray_menu(snapshot: &TraySnapshot) -> Vec<TrayItem> {
    let model = MenuModel::from_snapshot(snapshot);
    convert_menu_entries(&model.entries)
}

fn convert_menu_entries(entries: &[MenuEntry]) -> Vec<TrayItem> {
    entries
        .iter()
        .map(|entry| match entry {
            MenuEntry::Action {
                label,
                enabled,
                event,
                ..
            } => TrayItem::action(encode_tray_menu_id(event), label.clone()).enabled(*enabled),
            MenuEntry::Submenu { label, items } => {
                TrayItem::submenu(label.clone(), convert_menu_entries(items))
            }
            MenuEntry::Separator => TrayItem::Separator,
        })
        .collect()
}

fn encode_tray_menu_id(event: &TrayEvent) -> String {
    match event {
        TrayEvent::ToggleWindow => "toggle".to_string(),
        TrayEvent::ShowWindow => "show".to_string(),
        TrayEvent::HideWindow => "hide".to_string(),
        TrayEvent::StartDaemon => "start".to_string(),
        TrayEvent::StopDaemon => "stop".to_string(),
        TrayEvent::OpenIncoming => "open_incoming".to_string(),
        TrayEvent::AcceptPairing {
            device_id,
            fingerprint,
        } => format!("accept:{device_id}\t{fingerprint}"),
        TrayEvent::RejectPairing {
            device_id,
            fingerprint,
        } => format!("reject:{device_id}\t{fingerprint}"),
        TrayEvent::PingDevice { device_id } => format!("ping:{device_id}"),
        TrayEvent::RingDevice { device_id } => format!("ring:{device_id}"),
        TrayEvent::SendToFiles { .. } => "show".to_string(),
        TrayEvent::Quit => "quit".to_string(),
    }
}

fn decode_tray_menu_id(id: &str) -> Option<TrayEvent> {
    match id {
        "toggle" => Some(TrayEvent::ToggleWindow),
        "show" => Some(TrayEvent::ShowWindow),
        "hide" => Some(TrayEvent::HideWindow),
        "start" => Some(TrayEvent::StartDaemon),
        "stop" => Some(TrayEvent::StopDaemon),
        "open_incoming" => Some(TrayEvent::OpenIncoming),
        "quit" => Some(TrayEvent::Quit),
        _ => {
            if let Some(rest) = id.strip_prefix("accept:") {
                let (device_id, fingerprint) = rest.split_once('\t')?;
                Some(TrayEvent::AcceptPairing {
                    device_id: device_id.to_string(),
                    fingerprint: fingerprint.to_string(),
                })
            } else if let Some(rest) = id.strip_prefix("reject:") {
                let (device_id, fingerprint) = rest.split_once('\t')?;
                Some(TrayEvent::RejectPairing {
                    device_id: device_id.to_string(),
                    fingerprint: fingerprint.to_string(),
                })
            } else if let Some(device_id) = id.strip_prefix("ping:") {
                Some(TrayEvent::PingDevice {
                    device_id: device_id.to_string(),
                })
            } else {
                id.strip_prefix("ring:")
                    .map(|device_id| TrayEvent::RingDevice {
                        device_id: device_id.to_string(),
                    })
            }
        }
    }
}

const fn should_intercept_close_to_tray(
    close_to_tray: bool,
    tray_active: bool,
    quitting: bool,
    close_requested: bool,
) -> bool {
    close_requested && close_to_tray && tray_active && !quitting
}

fn status_label(state: &DaemonState) -> &'static str {
    match state {
        DaemonState::Unknown => "Connecting",
        DaemonState::Stopped => "Daemon Stopped",
        DaemonState::Running(_) => "Daemon Running",
        DaemonState::Unreachable(_) => "Unreachable",
    }
}

#[cfg(test)]
fn open_command(path: &std::path::Path) -> std::process::Command {
    #[cfg(windows)]
    let program = "explorer.exe";
    #[cfg(not(windows))]
    let program = "xdg-open";
    let mut command = std::process::Command::new(program);
    command.arg(path);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::Path;
    use std::time::Duration;

    use crate::control::{
        ControlError, DaemonConfigSnapshot, DaemonStatus, DeviceSummary, GuiSnapshot,
        IdentitySummary, PairedDevice, PairingSummary, RunCommandEntry, TransferSummary,
    };
    use crate::icon::TrayIconState;
    use handfast_desktop::Desktop;
    use handfast_proto::DeviceId;
    use handfast_runtime::{
        BatteryTelemetry, ConnectivityTelemetry, ContactSummary, ContactsTelemetry,
        DeviceTelemetry, NotificationTelemetry, RemoteCommandItem, RemotePlayerTelemetry,
        RemoteSinkTelemetry, SftpTelemetry, SignalSubscription, SmsAttachmentTelemetry,
        SmsConversationSummary, SmsMessageItem, SmsTelemetry,
    };
    use rune::Env;

    use self::views::media::MediaSection;
    use self::views::messaging::MessagingTab;
    use self::worker::{daemon_command, reduce_snapshot, reduce_status, snapshot_from_status};

    fn device_id() -> DeviceId {
        DeviceId::new("0123456789abcdef0123456789abcdef").expect("a valid device id")
    }

    #[cfg(unix)]
    static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    #[cfg(unix)]
    struct UnsetXdgGuard(Option<std::ffi::OsString>);

    #[cfg(unix)]
    impl Drop for UnsetXdgGuard {
        fn drop(&mut self) {
            if let Some(prev) = &self.0 {
                std::env::set_var("XDG_RUNTIME_DIR", prev);
            }
        }
    }

    fn make_test_app(
        data_dir: PathBuf,
        commands: Sender<WorkerCommand>,
        updates: Receiver<WorkerUpdate>,
        prefs: GuiPrefs,
        log_viewer: LogViewer,
    ) -> HandfastApp {
        HandfastApp::from_init(HandfastAppInit {
            data_dir,
            commands,
            updates,
            prefs,
            toasts: ToastManager::new(),
            log_viewer,
            rune_tray: None,
            tray_host_shown: None,
            tray_events: None,
            single_instance: None,
            app_handle_slot: Arc::new(Mutex::new(None)),
            window_visible: true,
        })
    }

    fn sample_status() -> DaemonStatus {
        DaemonStatus {
            version: "0.3.0".to_string(),
            pid: 4242,
            uptime_secs: 3725,
            identity: IdentitySummary {
                device_id: device_id(),
                device_name: "Laptop".to_string(),
                device_type: "desktop".to_string(),
                fingerprint: "ab".repeat(32),
                tcp_port: 1716,
            },
            incoming_dir: PathBuf::from("/home/me/Downloads/Handfast"),
            connected: vec![
                DeviceSummary {
                    device_id: device_id(),
                    device_name: "Pixel".to_string(),
                    device_type: "phone".to_string(),
                    connected: true,
                },
                DeviceSummary {
                    device_id: DeviceId::new("fedcba9876543210fedcba9876543210")
                        .expect("valid second id"),
                    device_name: "NearbyPhone".to_string(),
                    device_type: "phone".to_string(),
                    connected: true,
                },
            ],
            paired: vec![PairedDevice {
                device_id: device_id(),
                device_name: "Pixel".to_string(),
                device_type: "phone".to_string(),
                connected: true,
            }],
            pending_pairings: vec![PairingSummary {
                device_id: device_id(),
                device_name: "Tablet".to_string(),
                fingerprint: "cd".repeat(32),
                verification_key: Some("1A2B3C4D".to_string()),
            }],
            transfers: vec![TransferSummary {
                device_id: device_id(),
                transfer_id: 7,
                bytes: 1024,
                total: Some(4096),
                filename: Some("photo.jpg".to_string()),
                direction: Some("inbound".to_string()),
            }],
            truncated: false,
        }
    }

    fn rich_gui_snapshot(data_dir: &Path) -> GuiSnapshot {
        let roster_plugins = handfast_plugins::registry().plugin_slots(&Desktop::default());
        let tel = DeviceTelemetry {
            battery: Some(BatteryTelemetry {
                charge: Some(78),
                charging: true,
                threshold_event: 0,
            }),
            connectivity: Some(ConnectivityTelemetry {
                subscriptions: vec![
                    SignalSubscription {
                        slot_id: "1".to_string(),
                        network_type: "5G".to_string(),
                        signal_strength: 4,
                    },
                    SignalSubscription {
                        slot_id: "2".to_string(),
                        network_type: "LTE".to_string(),
                        signal_strength: 2,
                    },
                ],
            }),
            players: vec![RemotePlayerTelemetry {
                player: "Spotify".to_string(),
                title: Some("Midnight City".to_string()),
                artist: Some("M83".to_string()),
                album: Some("Hurry Up, We're Dreaming".to_string()),
                is_playing: true,
                pos_ms: 65_000,
                length_ms: 243_000,
                volume: Some(75),
                can_play: true,
                can_pause: true,
                can_go_next: true,
                can_go_previous: true,
                can_seek: true,
                loop_status: Some("Playlist".to_string()),
                shuffle: Some(true),
            }],
            sinks: vec![RemoteSinkTelemetry {
                name: "speaker".to_string(),
                description: Some("Phone Speaker".to_string()),
                volume: Some(60),
                max_volume: 100,
                muted: false,
                enabled: true,
            }],
            commands: vec![
                RemoteCommandItem {
                    key: "screen_off".to_string(),
                    name: "Turn Screen Off".to_string(),
                    command: "input keyevent 26".to_string(),
                },
                RemoteCommandItem {
                    key: "lock_now".to_string(),
                    name: "Lock Screen".to_string(),
                    command: "loginctl lock-session".to_string(),
                },
            ],
            notifications: vec![
                NotificationTelemetry {
                    id: "notif-1".to_string(),
                    app_name: "Signal".to_string(),
                    title: "Alice".to_string(),
                    text: "Are we ready to ship?".to_string(),
                    dismissable: true,
                    reply_id: Some("reply-token-1".to_string()),
                    actions: vec!["Mark Read".to_string(), "Archive".to_string()],
                    silent: false,
                },
                NotificationTelemetry {
                    id: "notif-2".to_string(),
                    app_name: "Signal".to_string(),
                    title: "Bob".to_string(),
                    text: "LGTM".to_string(),
                    dismissable: true,
                    reply_id: Some("reply-token-2".to_string()),
                    actions: vec!["Mark Read".to_string()],
                    silent: false,
                },
            ],
            sms: SmsTelemetry {
                conversations: vec![SmsConversationSummary {
                    thread_id: 42,
                    addresses: vec!["+15550109999".to_string()],
                    last_message_id: Some(101),
                    snippet: Some("See you at 5pm".to_string()),
                    timestamp_ms: Some(1_700_000_000_000),
                    unread: Some(1),
                }],
                messages: vec![SmsMessageItem {
                    id: Some(101),
                    thread_id: 42,
                    address: Some("+15550109999".to_string()),
                    addresses: vec!["+15550109999".to_string()],
                    body: "See you at 5pm".to_string(),
                    date_ms: Some(1_700_000_000_000),
                    sent: false,
                    attachments: vec![SmsAttachmentTelemetry {
                        part_id: 9,
                        mime_type: Some("image/jpeg".to_string()),
                        unique_identifier: "photo.jpg".to_string(),
                    }],
                }],
            },
            contacts: ContactsTelemetry {
                total_reported: 2,
                contacts: vec![
                    ContactSummary {
                        uid: "uid-1".to_string(),
                        full_name: "Alice Johnson".to_string(),
                        phones: vec!["+15550109999".to_string(), "+15550108888".to_string()],
                        emails: vec![
                            "alice@example.com".to_string(),
                            "alice.work@example.com".to_string(),
                        ],
                    },
                    ContactSummary {
                        uid: "uid-2".to_string(),
                        full_name: "Bob Smith".to_string(),
                        phones: vec!["+15550107777".to_string()],
                        emails: vec!["bob@example.com".to_string()],
                    },
                ],
            },
            sftp: SftpTelemetry {
                running: true,
                host: Some("192.168.1.44".to_string()),
                port: Some(1739),
                user: Some("kdeconnect".to_string()),
                paths: vec![(
                    "Internal storage".to_string(),
                    "/storage/emulated/0".to_string(),
                )],
                last_error: None,
            },
            peer_locked: Some(false),
            remote_keyboard_ready: true,
            input_share_granted: true,
            plugins: roster_plugins.clone().into(),
        };

        GuiSnapshot {
            status: sample_status(),
            telemetry: vec![(device_id(), tel)],
            roster_plugins,
            global_plugin_overrides: vec![("clipboard".to_string(), true)],
            device_plugin_overrides: vec![(device_id(), vec![("sftp".to_string(), true)])],
            config: DaemonConfigSnapshot {
                configured_device_name: Some("Workstation".to_string()),
                configured_incoming_dir: Some(data_dir.join("Incoming")),
                run_commands: vec![
                    RunCommandEntry {
                        key: "calc".to_string(),
                        name: "Calculator".to_string(),
                        command: "gnome-calculator".to_string(),
                    },
                    RunCommandEntry {
                        key: "lock".to_string(),
                        name: "Lock Session".to_string(),
                        command: "loginctl lock-session".to_string(),
                    },
                ],
                send_notifications_apps: vec!["Firefox".to_string(), "Slack".to_string()],
                contacts_directory: None,
                mmtelephony_enabled: false,
                config_file: data_dir.join("plugins.toml"),
                log_file: data_dir.join(LOG_FILE),
            },
        }
    }

    #[test]
    fn a_status_snapshot_becomes_a_running_view() {
        let dir = Path::new("/tmp/handfast");
        let status = sample_status();
        let expected = snapshot_from_status(status.clone(), dir);
        assert_eq!(
            reduce_status(Ok(status), dir),
            DaemonState::Running(Box::new(expected))
        );
    }

    #[test]
    fn a_pending_pairing_reaches_the_running_view() {
        let dir = Path::new("/tmp/handfast");
        let mut status = sample_status();
        status.pending_pairings = vec![PairingSummary {
            device_id: device_id(),
            device_name: "Tablet".to_string(),
            fingerprint: "cd".repeat(32),
            verification_key: Some("1A2B3C4D".to_string()),
        }];
        let DaemonState::Running(snap) = reduce_status(Ok(status), dir) else {
            panic!("a status snapshot is a running view");
        };
        assert_eq!(snap.status.pending_pairings.len(), 1);
        assert_eq!(snap.status.pending_pairings[0].device_name, "Tablet");
        assert_eq!(snap.status.pending_pairings[0].fingerprint, "cd".repeat(32));
    }

    #[tokio::test]
    async fn the_worker_sends_a_pairing_decision() {
        use crate::control::{ControlResponse, ControlServer, DaemonCommand};
        use tokio::sync::{mpsc as tokio_mpsc, oneshot};

        #[cfg(unix)]
        let (_env, _xdg_guard) = {
            let env = ENV_LOCK.lock().await;
            let prev = std::env::var_os("XDG_RUNTIME_DIR");
            std::env::remove_var("XDG_RUNTIME_DIR");
            (env, UnsetXdgGuard(prev))
        };
        let data_dir = tempfile::tempdir().expect("a temp data dir");
        let snap_dir = data_dir.path().to_path_buf();
        let row_fingerprint = "cd".repeat(32);
        let (commands, mut command_rx) = tokio_mpsc::channel(8);
        let server = ControlServer::start(data_dir.path(), commands)
            .await
            .expect("start the control server");
        let (observed, observed_rx) = oneshot::channel();
        let script = tokio::spawn(async move {
            while let Some(command) = command_rx.recv().await {
                match command {
                    DaemonCommand::GuiSnapshot { reply } => {
                        let _ = reply.send(ControlResponse::GuiSnapshot {
                            snapshot: Box::new(snapshot_from_status(sample_status(), &snap_dir)),
                        });
                    }
                    DaemonCommand::GuiSnapshotIfChanged { reply, .. } => {
                        let _ = reply.send(ControlResponse::GuiSnapshotRevision {
                            revision: 1,
                            roster_revision: 1,
                            snapshot: Box::new(snapshot_from_status(sample_status(), &snap_dir)),
                        });
                    }
                    DaemonCommand::Status { reply } => {
                        let _ = reply.send(ControlResponse::Status {
                            status: Box::new(sample_status()),
                        });
                    }
                    DaemonCommand::PairingDecision {
                        device_id,
                        accept,
                        fingerprint,
                        reply,
                    } => {
                        let _ = observed.send((device_id, accept, fingerprint));
                        let _ = reply.send(ControlResponse::Decided);
                        break;
                    }
                    _ => {}
                }
            }
        });

        let (worker, _states) = spawn_worker(
            PathBuf::from("handfast"),
            data_dir.path().to_path_buf(),
            Duration::from_secs(1),
            false,
            None,
        );
        worker
            .send(WorkerCommand::PairingDecision {
                device_id: device_id(),
                accept: true,
                fingerprint: row_fingerprint.clone(),
            })
            .expect("the worker is running");

        let (seen, accept, seen_fingerprint) =
            tokio::time::timeout(Duration::from_secs(5), observed_rx)
                .await
                .expect("the worker sends the decision")
                .expect("the script observes the request");
        assert_eq!(seen, device_id());
        assert!(accept);
        assert_eq!(
            seen_fingerprint, row_fingerprint,
            "the row fingerprint travels"
        );

        drop(worker);
        server.shutdown().await;
        script.await.expect("the script joins");
    }

    #[test]
    fn a_missing_daemon_becomes_a_stopped_view() {
        assert_eq!(
            reduce_snapshot(Err(ControlError::NotRunning)),
            DaemonState::Stopped
        );
        assert_eq!(status_label(&DaemonState::Stopped), "Daemon Stopped");
    }

    #[test]
    fn any_other_control_error_becomes_an_unreachable_view() {
        let state = reduce_snapshot(Err(ControlError::Remote("daemon shut down".to_string())));
        assert_eq!(
            state,
            DaemonState::Unreachable("daemon shut down".to_string())
        );
        assert_eq!(status_label(&state), "Unreachable");
        assert!(running_status(&state).is_none());
    }

    #[test]
    fn daemon_command_passes_the_data_dir_and_the_log_file() {
        let data_dir = Path::new("/home/me/.local/share/handfast");
        let command = daemon_command(Path::new("/opt/handfast/handfast"), data_dir);
        assert_eq!(
            command.get_program(),
            std::ffi::OsStr::new("/opt/handfast/handfast")
        );
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            vec![
                "daemon".to_string(),
                "--data-dir".to_string(),
                data_dir.to_string_lossy().into_owned(),
                "--log-file".to_string(),
                data_dir.join(LOG_FILE).to_string_lossy().into_owned(),
            ]
        );
    }

    #[test]
    fn open_command_uses_the_platform_opener_and_the_folder() {
        let path = Path::new("/home/me/Downloads/Handfast");
        let command = open_command(path);
        #[cfg(windows)]
        let expected = "explorer.exe";
        #[cfg(not(windows))]
        let expected = "xdg-open";
        assert_eq!(command.get_program(), std::ffi::OsStr::new(expected));
        let args: Vec<String> = command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, vec![path.to_string_lossy().into_owned()]);
    }

    #[test]
    fn build_tray_snapshot_and_menu_codec_round_trip_all_actions() {
        let dir = tempfile::tempdir().expect("tempdir");

        let stopped = build_tray_snapshot(&DaemonState::Stopped, true);
        assert_eq!(stopped.icon_state, TrayIconState::Stopped);
        assert!(!stopped.daemon_running);

        let snap = rich_gui_snapshot(dir.path());
        let attention = build_tray_snapshot(&DaemonState::Running(Box::new(snap.clone())), true);
        assert_eq!(attention.icon_state, TrayIconState::Attention);
        assert_eq!(attention.connected_count, 1);
        assert_eq!(attention.devices[0].battery_charge, Some(78));
        assert!(attention.devices[0].battery_charging);

        let menu = build_rune_tray_menu(&attention);
        assert!(!menu.is_empty());

        for sample in [
            TrayEvent::ToggleWindow,
            TrayEvent::ShowWindow,
            TrayEvent::HideWindow,
            TrayEvent::StartDaemon,
            TrayEvent::StopDaemon,
            TrayEvent::OpenIncoming,
            TrayEvent::AcceptPairing {
                device_id: device_id().to_string(),
                fingerprint: "cd".repeat(32),
            },
            TrayEvent::RejectPairing {
                device_id: device_id().to_string(),
                fingerprint: "cd".repeat(32),
            },
            TrayEvent::PingDevice {
                device_id: device_id().to_string(),
            },
            TrayEvent::RingDevice {
                device_id: device_id().to_string(),
            },
            TrayEvent::Quit,
        ] {
            let encoded = encode_tray_menu_id(&sample);
            assert_eq!(decode_tray_menu_id(&encoded), Some(sample));
        }

        let mut connected_snap = snap.clone();
        connected_snap.status.pending_pairings.clear();
        let connected = build_tray_snapshot(&DaemonState::Running(Box::new(connected_snap)), false);
        assert_eq!(connected.icon_state, TrayIconState::Connected);
        assert!(!connected.window_visible);

        let mut idle_snap = snap;
        idle_snap.status.pending_pairings.clear();
        for p in &mut idle_snap.status.paired {
            p.connected = false;
        }
        let idle = build_tray_snapshot(&DaemonState::Running(Box::new(idle_snap)), true);
        assert_eq!(idle.icon_state, TrayIconState::Idle);
        assert_eq!(idle.connected_count, 0);
    }

    #[test]
    fn tray_events_dispatch_visibility_and_control_commands() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (_upd_tx, upd_rx) = mpsc::channel();
        let log_viewer = LogViewer::from_snapshot(
            dir.path().join(LOG_FILE),
            log_viewer::LogTailSnapshot::default(),
        );
        let mut app = make_test_app(
            dir.path().to_path_buf(),
            cmd_tx,
            upd_rx,
            GuiPrefs::default(),
            log_viewer,
        );

        app.apply_tray_event(TrayEvent::HideWindow, None);
        assert!(!app.window_visible);
        app.apply_tray_event(TrayEvent::ToggleWindow, None);
        assert!(app.window_visible);
        app.apply_tray_event(TrayEvent::StartDaemon, None);
        app.apply_tray_event(
            TrayEvent::PingDevice {
                device_id: device_id().to_string(),
            },
            None,
        );
        app.apply_tray_event(TrayEvent::Quit, None);
        assert!(app.quitting);

        let mut dispatched = Vec::new();
        while let Ok(c) = cmd_rx.try_recv() {
            dispatched.push(c);
        }
        assert!(dispatched.contains(&WorkerCommand::Start));
        assert!(dispatched.contains(&WorkerCommand::PluginAction {
            device_id: device_id(),
            action: PluginAction::Ping { message: None },
            quiet: false,
        }));

        assert!(should_intercept_close_to_tray(true, true, false, true));
        assert!(!should_intercept_close_to_tray(false, true, false, true));
        assert!(!should_intercept_close_to_tray(true, false, false, true));
        assert!(!should_intercept_close_to_tray(true, true, true, true));
        assert!(!should_intercept_close_to_tray(true, true, false, false));
    }

    #[test]
    fn all_eight_workspaces_render_headlessly_and_pass_wcag_a11y_audit_in_dark_and_light_modes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut snapshot = rich_gui_snapshot(dir.path());
        // Test workspace navigation without the global modal blocking background clicks first.
        snapshot.status.pending_pairings.clear();

        for (mode, system_dark, advanced_mode) in [
            (ThemeMode::Dark, true, false),
            (ThemeMode::Dark, true, true),
            (ThemeMode::Light, false, false),
            (ThemeMode::Light, false, true),
            (ThemeMode::System, true, true),
        ] {
            let (cmd_tx, _cmd_rx) = mpsc::channel();
            let (upd_tx, upd_rx) = mpsc::channel();
            let _ = upd_tx.send(WorkerUpdate::State(DaemonState::Running(Box::new(
                snapshot.clone(),
            ))));

            let log_viewer = LogViewer::from_snapshot(
                dir.path().join(LOG_FILE),
                log_viewer::LogTailSnapshot {
                    exists: true,
                    file_len: 128,
                    truncated_bytes: false,
                    truncated_lines: false,
                    entries: vec![log_viewer::LogEntry::parse(
                        "2026-12-19T20:00:00.000Z  INFO listening on 0.0.0.0:1716",
                    )],
                    read_error: None,
                },
            );

            let prefs = GuiPrefs {
                theme: mode,
                advanced_mode,
                ..GuiPrefs::default()
            };
            let _ = prefs.save(dir.path());

            let mut initial =
                make_test_app(dir.path().to_path_buf(), cmd_tx, upd_rx, prefs, log_viewer);
            initial.messaging_view.selected_thread_id = Some(42);
            initial
                .plugins_view
                .expanded_packets
                .insert("share".to_string());

            let spec = HandfastApp::app_spec();
            let mut rt = HandfastApp::configure_app(App::new(spec).with_state(initial), mode, true)
                .headless_runtime((1180.0, 780.0), Env::new(system_dark, 1.0));
            rt.frame(0.0);

            for nav in NavView::ALL {
                rt.click(nav.nav_key());
                assert_eq!(rt.state.active_view, nav);
                let issues = rt.a11y_audit();
                assert!(
                    issues.is_empty(),
                    "a11y audit issues on {nav:?} (mode={mode:?}, adv={advanced_mode}): {issues:#?}"
                );
            }

            // Verify all 6 Media sub-sections, SMS sub-tab, Presenter mode, Per-Device Plugin scope,
            // Stopped & Unreachable empty states, and Incoming SAS Modal!
            rt.state.active_view = NavView::Media;
            for section in views::media::MediaSection::ALL_TABS {
                rt.state.media_view.section = section;
                rt.frame(0.016);
                assert!(
                    rt.a11y_audit().is_empty(),
                    "a11y issues on MediaSection::{section:?}"
                );
            }

            rt.state.active_view = NavView::Messaging;
            rt.state.messaging_view.active_tab = MessagingTab::Sms;
            rt.frame(0.016);
            assert!(rt.a11y_audit().is_empty());

            rt.state.active_view = NavView::RemoteInput;
            rt.state.remote_input_view.presenter_mode = true;
            rt.frame(0.016);
            assert!(rt.a11y_audit().is_empty());

            rt.state.active_view = NavView::Plugins;
            rt.state.plugins_view.scope = PluginScope::Device(device_id());
            rt.frame(0.016);
            assert!(rt.a11y_audit().is_empty());

            // Incoming SAS pairing modal audit
            let with_pending = rich_gui_snapshot(dir.path());
            rt.state.active_view = NavView::Overview;
            rt.state.state = DaemonState::Running(Box::new(with_pending));
            rt.frame(0.016);
            let modal_issues = rt.a11y_audit();
            assert!(
                modal_issues.is_empty(),
                "a11y audit issues with incoming SAS modal open: {modal_issues:#?}"
            );

            // Offline / Unreachable empty states across all 8 views
            rt.state.state = DaemonState::Stopped;
            for nav in NavView::ALL {
                rt.state.active_view = nav;
                rt.frame(0.016);
                assert!(rt.a11y_audit().is_empty());
            }
            rt.state.state = DaemonState::Unreachable("socket refused".to_string());
            rt.state.active_view = NavView::Overview;
            rt.frame(0.016);
            assert!(rt.a11y_audit().is_empty());
        }
    }

    #[test]
    fn keyboard_shortcuts_toolbar_controls_and_drag_drop_operate_headlessly() {
        use rune::Mods;

        let dir = tempfile::tempdir().expect("tempdir");
        let mut snapshot = rich_gui_snapshot(dir.path());
        snapshot.status.pending_pairings.clear();

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (upd_tx, upd_rx) = mpsc::channel();
        let _ = upd_tx.send(WorkerUpdate::State(DaemonState::Running(Box::new(
            snapshot,
        ))));

        let log_viewer = LogViewer::from_snapshot(
            dir.path().join(LOG_FILE),
            log_viewer::LogTailSnapshot {
                exists: true,
                file_len: 256,
                truncated_bytes: false,
                truncated_lines: false,
                entries: vec![
                    log_viewer::LogEntry::parse("2026-12-19T20:00:00.000Z  INFO daemon ready"),
                    log_viewer::LogEntry::parse("2026-12-19T20:00:01.000Z  WARN slow peer link"),
                    log_viewer::LogEntry::parse("2026-12-19T20:00:02.000Z ERROR socket closed"),
                ],
                read_error: None,
            },
        );
        let initial = make_test_app(
            dir.path().to_path_buf(),
            cmd_tx,
            upd_rx,
            GuiPrefs::default(),
            log_viewer,
        );

        let mut rt = HandfastApp::configure_app(
            App::new(HandfastApp::app_spec()).with_state(initial),
            ThemeMode::Dark,
            true,
        )
        .headless_runtime((1180.0, 780.0), Env::new(true, 1.0));
        rt.frame(0.0);

        let ctrl_mods = Mods::CTRL | Mods::CMD;
        for nav in NavView::ALL {
            let digit_char = char::from(b'0' + nav.shortcut_number());
            rt.key(KeyEvent {
                key: Key::Command(digit_char),
                mods: ctrl_mods,
            });
            rt.frame(0.016);
            assert_eq!(
                rt.state.active_view, nav,
                "Ctrl+{digit_char} should activate {nav:?}"
            );
        }

        // Escape cancels pending unpair confirmation when no text input has focus.
        rt.state.devices_view.confirm_unpair = Some(device_id());
        rt.key(KeyEvent {
            key: Key::Escape,
            mods: Mods::NONE,
        });
        rt.frame(0.016);
        assert!(rt.state.devices_view.confirm_unpair.is_none());

        // Drain initial setup commands before checking interactive toolbar & refresh triggers.
        while cmd_rx.try_recv().is_ok() {}

        rt.key(KeyEvent {
            key: Key::Function(5),
            mods: Mods::NONE,
        });
        rt.frame(0.016);
        assert_eq!(cmd_rx.try_recv(), Ok(WorkerCommand::Refresh));

        rt.key(KeyEvent {
            key: Key::Command('r'),
            mods: ctrl_mods,
        });
        rt.frame(0.016);
        assert_eq!(cmd_rx.try_recv(), Ok(WorkerCommand::Refresh));

        // Toolbar Advanced switch toggles advanced_mode and persists gui.toml.
        assert!(!rt.state.prefs.advanced_mode);
        rt.click("toolbar-advanced-switch");
        assert!(rt.state.prefs.advanced_mode);
        assert!(GuiPrefs::load_or_default(dir.path()).0.advanced_mode);

        // Toolbar Stop & Restart buttons dispatch their respective worker commands
        // and update daemon_explicitly_stopped accurately.
        assert!(!rt.state.daemon_explicitly_stopped);
        rt.click("toolbar-stop-daemon");
        assert!(rt.state.daemon_explicitly_stopped);
        assert_eq!(cmd_rx.try_recv(), Ok(WorkerCommand::Stop));
        rt.click("toolbar-restart-daemon");
        assert!(!rt.state.daemon_explicitly_stopped);
        assert_eq!(cmd_rx.try_recv(), Ok(WorkerCommand::Restart));

        // Tray StopDaemon latches explicit stop; tray StartDaemon clears it.
        rt.state.apply_tray_event(TrayEvent::StopDaemon, None);
        assert!(rt.state.daemon_explicitly_stopped);
        assert_eq!(cmd_rx.try_recv(), Ok(WorkerCommand::Stop));
        rt.state.apply_tray_event(TrayEvent::StartDaemon, None);
        assert!(!rt.state.daemon_explicitly_stopped);
        assert_eq!(cmd_rx.try_recv(), Ok(WorkerCommand::Start));

        // File & URL/text drag-and-drop jump to Share and dispatch exact actions.
        let sample_file = dir.path().join("photo.png");
        rt.state.handle_dropped_paths(vec![sample_file.clone()]);
        assert_eq!(rt.state.active_view, NavView::Share);
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::ShareFiles {
                device_id: device_id(),
                paths: vec![sample_file],
            })
        );

        rt.state.active_view = NavView::Overview;
        rt.state.handle_dropped_text("https://example.org/docs");
        assert_eq!(rt.state.active_view, NavView::Share);
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::PluginAction {
                device_id: device_id(),
                action: PluginAction::ShareUrl {
                    url: "https://example.org/docs".to_string(),
                },
                quiet: false,
            })
        );

        rt.state
            .handle_dropped_text("plain note from linux desktop");
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::PluginAction {
                device_id: device_id(),
                action: PluginAction::ShareText {
                    text: "plain note from linux desktop".to_string(),
                },
                quiet: false,
            })
        );

        // LogViewer filtering & headless Settings/LogViewer rendering pass a11y audit.
        rt.state.active_view = NavView::Settings;
        rt.state.log_viewer.level_filter = log_viewer::LogLevelFilter::WarnPlus;
        rt.frame(0.016);
        assert_eq!(rt.state.log_viewer.visible_entries().len(), 2);
        assert!(rt.a11y_audit().is_empty());
    }

    #[test]
    fn all_eight_workspaces_dispatch_user_interactions_headlessly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut snapshot = rich_gui_snapshot(dir.path());
        snapshot.status.pending_pairings.clear();

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (upd_tx, upd_rx) = mpsc::channel();
        let _ = upd_tx.send(WorkerUpdate::State(DaemonState::Running(Box::new(
            snapshot,
        ))));

        let log_viewer = LogViewer::from_snapshot(
            dir.path().join(LOG_FILE),
            log_viewer::LogTailSnapshot::default(),
        );
        let prefs = GuiPrefs {
            advanced_mode: true,
            ..GuiPrefs::default()
        };
        let initial = make_test_app(dir.path().to_path_buf(), cmd_tx, upd_rx, prefs, log_viewer);

        let mut rt = HandfastApp::configure_app(
            App::new(HandfastApp::app_spec()).with_state(initial),
            ThemeMode::Dark,
            true,
        )
        .headless_runtime((1180.0, 2800.0), Env::new(true, 1.0));
        rt.frame(0.0);
        while cmd_rx.try_recv().is_ok() {}

        let dev = device_id();
        let dev_str = dev.to_string();

        // 1. Overview: quick Ping & Ring actions
        rt.click("overview-quick-ping");
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::PluginAction {
                device_id: dev.clone(),
                action: PluginAction::Ping { message: None },
                quiet: false,
            })
        );
        rt.click("overview-quick-ring");
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::PluginAction {
                device_id: dev.clone(),
                action: PluginAction::FindMyPhone,
                quiet: false,
            })
        );

        // 2. Devices & Pairing: two-step Unpair arm -> cancel -> confirm, plus nearby Pair Request
        rt.click(NavView::Devices.nav_key());
        rt.click(&format!("dev-unpair-arm-{dev_str}"));
        assert_eq!(rt.state.devices_view.confirm_unpair, Some(dev.clone()));
        rt.click(&format!("dev-unpair-cancel-{dev_str}"));
        assert!(rt.state.devices_view.confirm_unpair.is_none());
        rt.click(&format!("dev-unpair-arm-{dev_str}"));
        rt.click(&format!("dev-unpair-confirm-{dev_str}"));
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::Unpair {
                device_id: dev.clone(),
            })
        );
        let nearby_id = DeviceId::new("fedcba9876543210fedcba9876543210").expect("nearby id");
        rt.click(&format!("dev-pair-req-{nearby_id}"));
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::PairRequest {
                device_id: nearby_id,
            })
        );

        // 3. Share & Transfers: send text snippet, open URL, and cancel active transfer #7
        rt.click(NavView::Share.nav_key());
        rt.state
            .share_view
            .set_text_payload("hello from rune".to_string());
        rt.state.share_view.url_edit = rune::TextEdit::new("https://kdeconnect.kde.org");
        rt.frame(0.016);
        rt.click("share-send-text");
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::PluginAction {
                device_id: dev.clone(),
                action: PluginAction::ShareText {
                    text: "hello from rune".to_string(),
                },
                quiet: false,
            })
        );
        rt.click("share-send-url");
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::PluginAction {
                device_id: dev.clone(),
                action: PluginAction::ShareUrl {
                    url: "https://kdeconnect.kde.org".to_string(),
                },
                quiet: false,
            })
        );
        rt.click("share-cancel-tr-7");
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::CancelTransfer {
                device_id: dev.clone(),
                transfer_id: 7,
            })
        );

        // 4. Notifications & SMS: dismiss mirrored notification & send SMS
        rt.click(NavView::Messaging.nav_key());
        rt.click("notif-dismiss-notif-1");
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::PluginAction {
                device_id: ref d,
                action: PluginAction::NotificationDismiss { ref id },
                ..
            }) if *d == dev && id == "notif-1"
        ));
        rt.state.messaging_view.active_tab = MessagingTab::Sms;
        rt.state
            .messaging_view
            .prefill_sms("+15550109999".to_string());
        rt.state.messaging_view.compose_body_edit = rune::TextEdit::new("On my way!");
        rt.frame(0.016);
        rt.click("sms-send-btn");
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::PluginAction {
                device_id: dev.clone(),
                action: PluginAction::SmsSend {
                    addresses: vec!["+15550109999".to_string()],
                    message_body: "On my way!".to_string(),
                    sub_id: None,
                },
                quiet: false,
            })
        );

        // 5. Media, Volume, Commands, SFTP & Contacts: MPRIS shuffle/loop/+10s, sink mute, run command, SFTP creds, contacts sync
        rt.click(NavView::Media.nav_key());
        rt.click("mpris-shuffle-btn");
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::mpris_set_shuffle(
                dev.clone(),
                "Spotify".to_string(),
                false,
            ))
        );
        rt.click("mpris-loop-btn");
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::mpris_set_loop_status(
                dev.clone(),
                "Spotify".to_string(),
                "Track",
            ))
        );
        rt.click("mpris-seek-fwd-10");
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::PluginAction {
                device_id: dev.clone(),
                action: PluginAction::MprisSeek {
                    player: "Spotify".to_string(),
                    offset_ms: 10_000,
                },
                quiet: true,
            })
        );
        rt.click("sink-mute-speaker");
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::PluginAction {
                device_id: dev.clone(),
                action: PluginAction::RemoteVolumeMute {
                    name: "speaker".to_string(),
                    muted: true,
                },
                quiet: true,
            })
        );
        rt.click("media-run-cmd-screen_off");
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::PluginAction {
                device_id: dev.clone(),
                action: PluginAction::RemoteCommandRun {
                    key: "screen_off".to_string(),
                },
                quiet: false,
            })
        );
        rt.state.media_view.section = MediaSection::Sftp;
        rt.frame(0.016);
        rt.click("sftp-load-creds");
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::GetSftpCredentials {
                device_id: dev.clone(),
            })
        );
        rt.state.media_view.section = MediaSection::Contacts;
        rt.frame(0.016);
        rt.click("contacts-sync-btn");
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::PluginAction {
                device_id: dev.clone(),
                action: PluginAction::ContactsSync,
                quiet: false,
            })
        );

        // 6. Remote Input & Slides: sticky Ctrl + key send & remote screen lock
        rt.click(NavView::RemoteInput.nav_key());
        rt.state.remote_input_view.text_input_edit = rune::TextEdit::new("c");
        rt.frame(0.016);
        rt.click("rk-mod-ctrl");
        assert!(rt.state.remote_input_view.ctrl);
        rt.click("rk-send-keys");
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::PluginAction {
                device_id: dev.clone(),
                action: PluginAction::RemoteKeyPress {
                    key: "c".to_string(),
                    special_key: None,
                    shift: false,
                    ctrl: true,
                    alt: false,
                    super_key: false,
                },
                quiet: true,
            })
        );
        rt.click("remote-lock-btn");
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::PluginAction {
                device_id: dev,
                action: PluginAction::RemoteLock { lock: true },
                quiet: false,
            })
        );

        // 7. Features & Plugins: toggle global plugin switch
        rt.click(NavView::Plugins.nav_key());
        rt.click("plugin-sw-ping");
        assert!(matches!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::SetGlobalPluginEnabled { plugin, .. }) if plugin == "ping"
        ));

        // 8. Settings & Logs: Run Doctor, Query Service, and Check Updates
        rt.click(NavView::Settings.nav_key());
        rt.click("settings-run-doctor");
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(WorkerCommand::RunDoctor {
                compact_store: false,
            })
        );
        rt.click("settings-query-service");
        assert_eq!(cmd_rx.try_recv(), Ok(WorkerCommand::QueryService));
        rt.click("settings-check-updates");
        assert_eq!(cmd_rx.try_recv(), Ok(WorkerCommand::CheckUpdates));
        assert!(rt.a11y_audit().is_empty());
    }

    #[test]
    fn unsaved_settings_draft_survives_polls_until_config_saved_arrives() {
        let dir = tempfile::tempdir().expect("tempdir");
        let snapshot = rich_gui_snapshot(dir.path());
        let (cmd_tx, _cmd_rx) = mpsc::channel();
        let (upd_tx, upd_rx) = mpsc::channel();

        let _ = upd_tx.send(WorkerUpdate::State(DaemonState::Running(Box::new(
            snapshot.clone(),
        ))));
        let log_viewer = LogViewer::from_snapshot(
            dir.path().join(LOG_FILE),
            log_viewer::LogTailSnapshot::default(),
        );
        let mut app = make_test_app(
            dir.path().to_path_buf(),
            cmd_tx,
            upd_rx,
            GuiPrefs::default(),
            log_viewer,
        );
        app.active_view = NavView::Settings;
        app.drain_worker_updates();
        assert_eq!(app.settings_view.draft.device_name, "Workstation");
        assert!(!app.settings_view.draft.dirty);

        app.settings_view.draft.device_name_edit = rune::TextEdit::new("Custom Edited Host");
        app.settings_view.draft.mark_edited_from_inputs();
        let _ = upd_tx.send(WorkerUpdate::Toast {
            kind: widgets::ToastKind::Error,
            title: "Save Config Failed".to_string(),
            message: "incoming_dir must be absolute".to_string(),
        });
        let _ = upd_tx.send(WorkerUpdate::State(DaemonState::Running(Box::new(
            snapshot,
        ))));
        app.drain_worker_updates();
        assert!(app.settings_view.draft.dirty);
        assert_eq!(
            app.settings_view.draft.device_name, "Custom Edited Host",
            "unsaved edits must survive failed SaveConfig + background snapshot polls"
        );

        let _ = upd_tx.send(WorkerUpdate::ConfigSaved {
            restart_required: true,
        });
        app.drain_worker_updates();
        assert!(!app.settings_view.draft.dirty);
        assert!(app.settings_view.restart_required);
    }

    #[test]
    fn ephemeral_sftp_credentials_are_wiped_across_all_five_security_boundaries() {
        use handfast_runtime::SftpCredentials;

        let dir = tempfile::tempdir().expect("tempdir");
        let snapshot = rich_gui_snapshot(dir.path());
        let (cmd_tx, _cmd_rx) = mpsc::channel();
        let (upd_tx, upd_rx) = mpsc::channel();

        let _ = upd_tx.send(WorkerUpdate::State(DaemonState::Running(Box::new(
            snapshot.clone(),
        ))));
        let log_viewer = LogViewer::from_snapshot(
            dir.path().join(LOG_FILE),
            log_viewer::LogTailSnapshot::default(),
        );
        let mut app = make_test_app(
            dir.path().to_path_buf(),
            cmd_tx,
            upd_rx,
            GuiPrefs::default(),
            log_viewer,
        );
        app.active_view = NavView::Overview;
        app.drain_worker_updates();

        let sample_creds = SftpCredentials {
            host: Some("192.168.1.44".to_string()),
            port: 1739,
            user: "kdeconnect".to_string(),
            password: "ephemeral-secret-token".to_string(),
            paths: Vec::new(),
        };
        let _ = upd_tx.send(WorkerUpdate::SftpCredentialsLoaded {
            device_id: device_id(),
            credentials: Some(sample_creds.clone()),
        });
        app.drain_worker_updates();
        app.media_view.reveal_sftp_password = true;
        assert!(app.media_view.sftp_credentials.is_some());

        // 1. Hiding window to tray masks revealed password immediately.
        app.set_window_visible(false);
        assert!(!app.media_view.reveal_sftp_password);

        // 2. Peer SFTP server stopping wipes cached credentials.
        let mut sftp_stopped = snapshot.clone();
        sftp_stopped.telemetry[0].1.sftp.running = false;
        let _ = upd_tx.send(WorkerUpdate::State(DaemonState::Running(Box::new(
            sftp_stopped,
        ))));
        app.drain_worker_updates();
        assert!(app.media_view.sftp_credentials.is_none());

        // 3. Peer disconnecting wipes cached credentials.
        let _ = upd_tx.send(WorkerUpdate::State(DaemonState::Running(Box::new(
            snapshot.clone(),
        ))));
        let _ = upd_tx.send(WorkerUpdate::SftpCredentialsLoaded {
            device_id: device_id(),
            credentials: Some(sample_creds.clone()),
        });
        app.drain_worker_updates();
        assert!(app.media_view.sftp_credentials.is_some());

        let mut peer_disconnected = snapshot.clone();
        peer_disconnected.status.paired[0].connected = false;
        let _ = upd_tx.send(WorkerUpdate::State(DaemonState::Running(Box::new(
            peer_disconnected,
        ))));
        app.drain_worker_updates();
        assert!(app.media_view.sftp_credentials.is_none());

        // 4. Switching active target peer wipes cached credentials.
        let _ = upd_tx.send(WorkerUpdate::State(DaemonState::Running(Box::new(
            snapshot,
        ))));
        let _ = upd_tx.send(WorkerUpdate::SftpCredentialsLoaded {
            device_id: device_id(),
            credentials: Some(sample_creds.clone()),
        });
        app.drain_worker_updates();
        assert!(app.media_view.sftp_credentials.is_some());
        let second_id =
            DeviceId::new("fedcba9876543210fedcba9876543210").expect("valid second device id");
        app.select_device(Some(second_id));
        assert!(app.media_view.sftp_credentials.is_none());

        // 5. Daemon stopping (or app quit) wipes credentials immediately.
        app.media_view.sftp_credentials = Some((device_id(), sample_creds.clone()));
        let _ = upd_tx.send(WorkerUpdate::State(DaemonState::Stopped));
        app.drain_worker_updates();
        assert!(app.media_view.sftp_credentials.is_none());

        app.media_view.sftp_credentials = Some((device_id(), sample_creds));
        app.request_quit(None);
        assert!(app.media_view.sftp_credentials.is_none());
    }
}
