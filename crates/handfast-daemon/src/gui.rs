//! The Handfast enterprise desktop studio and system-tray client.
//!
//! Architecture:
//! - The UI thread never touches `state.db`, blocking sockets, file transfers,
//!   or subprocesses directly. [`worker::spawn_worker`] polls [`GuiSnapshot`]
//!   over the local control channel and executes mutations off-thread.
//! - [`GuiSingleInstance`] enforces one background/tray GUI process per
//!   `data_dir`; launching `handfast gui` a second time signals the running
//!   instance with [`TrayEvent::ShowWindow`] and exits `0`.
//! - [`TrayHandle`] maintains the native Win32 notification-area icon, dynamic
//!   state badges, tooltip, and popup menu, supporting close-to-tray background
//!   operation with reduced hidden polling cadence.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

use eframe::egui::{
    self, vec2, Align, ComboBox, CornerRadius, Frame, Key, Layout, Margin, RichText, ScrollArea,
    Sense, Stroke, TextStyle, Vec2, ViewportCommand,
};
use handfast_proto::DeviceId;
use handfast_runtime::PluginAction;

use crate::dialogs;
use crate::icon;
use crate::tray::{GuiSingleInstance, SingleInstanceStatus, TrayEvent, TrayHandle, TraySnapshot};

pub mod log_viewer;
pub mod prefs;
pub mod theme;
pub mod views;
pub mod widgets;
pub mod worker;

use self::log_viewer::LogViewer;
use self::prefs::GuiPrefs;
use self::theme::{Palette, ThemeMode, Tone, SIDEBAR_WIDTH, SPACE_MD, SPACE_SM, SPACE_XS};
use self::views::devices::DevicesViewState;
use self::views::media::MediaViewState;
use self::views::messaging::{MessagingTab, MessagingViewState};
use self::views::plugins::{PluginScope, PluginsViewState};
use self::views::remote_input::RemoteInputViewState;
use self::views::settings::SettingsViewState;
use self::views::share::ShareViewState;
use self::views::{
    device_telemetry, resolve_active_device, running_snapshot, running_status, NavView, ViewJump,
};
use self::widgets::ToastManager;
use self::worker::{
    build_tray_snapshot, spawn_worker, DaemonState, WorkerCommand, WorkerUpdate, LOG_FILE,
};

/// Open the Handfast desktop window with default startup visibility.
pub fn run(data_dir: PathBuf, hide_console: bool) -> ExitCode {
    run_with_options(data_dir, hide_console, false)
}

/// Open the Handfast desktop client, honoring single-instance wakeup and
/// optional `--minimized` / `start_minimized` tray startup.
pub fn run_with_options(data_dir: PathBuf, hide_console: bool, cli_minimized: bool) -> ExitCode {
    #[cfg(windows)]
    if hide_console {
        hide_console_when_alone();
    }
    #[cfg(not(windows))]
    let _ = hide_console;

    // Enforce single-instance per `data_dir`; wake existing window if already running.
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

    let start_hidden = (cli_minimized || prefs.start_minimized) && TrayHandle::is_supported();
    let initial_visible = !start_hidden;
    let initial_theme = prefs.theme;

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Handfast")
            .with_inner_size([1120.0, 740.0])
            .with_min_inner_size([860.0, 580.0])
            .with_icon(icon::egui_icon_data())
            .with_visible(initial_visible),
        ..Default::default()
    };

    match eframe::run_native(
        "Handfast",
        options,
        Box::new(move |cc| {
            theme::apply_theme(&cc.egui_ctx, initial_theme);

            let wake_ctx = cc.egui_ctx.clone();
            let on_wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                wake_ctx.request_repaint();
            });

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
                Some(on_wake.clone()),
            );

            if prefs.auto_start_daemon {
                let _ = commands.send(WorkerCommand::Start);
            }

            let mut toasts = ToastManager::new();
            for warning in startup_warnings {
                toasts.warning(warning);
            }

            let initial_tray_snap = build_tray_snapshot(&DaemonState::Unknown, initial_visible);
            let (tray, tray_rx) = init_tray_and_wake(
                single_instance.as_ref(),
                initial_tray_snap,
                on_wake,
                &mut toasts,
            );

            let log_viewer = LogViewer::new(data_dir.join(LOG_FILE));
            let app = HandfastApp::new(
                data_dir,
                commands,
                updates,
                prefs,
                toasts,
                log_viewer,
                tray,
                tray_rx,
                single_instance,
                initial_visible,
            );
            Ok(Box::new(app))
        }),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("handfast: the window failed: {error}");
            ExitCode::FAILURE
        }
    }
}

fn init_tray_and_wake(
    single_instance: Option<&GuiSingleInstance>,
    initial_snap: TraySnapshot,
    on_wake: Arc<dyn Fn() + Send + Sync>,
    toasts: &mut ToastManager,
) -> (Option<TrayHandle>, Option<Receiver<TrayEvent>>) {
    if TrayHandle::is_supported() {
        match TrayHandle::spawn(initial_snap, on_wake.clone()) {
            Ok((handle, rx)) => {
                if let Some(guard) = single_instance {
                    if let Err(err) = guard.spawn_wake_listener(handle.event_sender(), on_wake) {
                        toasts.warning(format!("Single-instance wake listener failed: {err}"));
                    }
                }
                return (Some(handle), Some(rx));
            }
            Err(error) => {
                toasts.warning(format!("System tray unavailable: {error}"));
            }
        }
    }

    // Platform without system tray (or fallback): still wire single-instance ShowWindow wakeup.
    if let Some(guard) = single_instance {
        let (tx, rx) = mpsc::channel();
        if guard.spawn_wake_listener(tx, on_wake).is_ok() {
            return (None, Some(rx));
        }
    }
    (None, None)
}

/// A double-clicked `handfast.exe` gets a fresh console with one attached
/// process. A launch from a terminal attaches the shell too, so the console
/// stays and `handfast daemon` keeps logging to it.
#[cfg(windows)]
#[allow(unsafe_code)]
fn hide_console_when_alone() {
    use windows_sys::Win32::System::Console::{GetConsoleProcessList, GetConsoleWindow};
    use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};

    let mut processes = [0u32; 2];
    // SAFETY: `processes` is a live buffer of the length passed with it, and
    // the call only writes process ids into it.
    let attached = unsafe { GetConsoleProcessList(processes.as_mut_ptr(), processes.len() as u32) };
    if attached != 1 {
        return;
    }
    // SAFETY: the handle is the console window of this process, and
    // `ShowWindow` returns zero rather than faulting on a null handle.
    unsafe { ShowWindow(GetConsoleWindow(), SW_HIDE) };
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

/// Root application state for the 8-view Handfast desktop studio.
struct HandfastApp {
    data_dir: PathBuf,
    commands: Sender<WorkerCommand>,
    updates: Receiver<WorkerUpdate>,
    state: DaemonState,
    prefs: GuiPrefs,
    toasts: ToastManager,
    log_viewer: LogViewer,

    tray: Option<TrayHandle>,
    tray_events: Option<Receiver<TrayEvent>>,
    last_tray_snapshot: Option<TraySnapshot>,
    _single_instance: Option<GuiSingleInstance>,

    window_visible: bool,
    quitting: bool,

    active_view: NavView,
    selected_device: Option<DeviceId>,

    devices_view: DevicesViewState,
    share_view: ShareViewState,
    messaging_view: MessagingViewState,
    media_view: MediaViewState,
    remote_input_view: RemoteInputViewState,
    plugins_view: PluginsViewState,
    settings_view: SettingsViewState,
}

impl HandfastApp {
    #[allow(clippy::too_many_arguments)]
    fn new(
        data_dir: PathBuf,
        commands: Sender<WorkerCommand>,
        updates: Receiver<WorkerUpdate>,
        prefs: GuiPrefs,
        toasts: ToastManager,
        log_viewer: LogViewer,
        tray: Option<TrayHandle>,
        tray_events: Option<Receiver<TrayEvent>>,
        single_instance: Option<GuiSingleInstance>,
        window_visible: bool,
    ) -> Self {
        Self {
            data_dir,
            commands,
            updates,
            state: DaemonState::Unknown,
            prefs,
            toasts,
            log_viewer,
            tray,
            tray_events,
            last_tray_snapshot: None,
            _single_instance: single_instance,
            window_visible,
            quitting: false,
            active_view: NavView::Overview,
            selected_device: None,
            devices_view: DevicesViewState::default(),
            share_view: ShareViewState::default(),
            messaging_view: MessagingViewState::default(),
            media_view: MediaViewState::default(),
            remote_input_view: RemoteInputViewState::default(),
            plugins_view: PluginsViewState::default(),
            settings_view: SettingsViewState::default(),
        }
    }

    fn send(&self, command: WorkerCommand) {
        let _ = self.commands.send(command);
    }

    fn dispatch_all(&self, cmds: Vec<WorkerCommand>) {
        for cmd in cmds {
            self.send(cmd);
        }
    }

    fn set_theme(&mut self, ctx: &egui::Context, mode: ThemeMode) {
        if self.prefs.theme == mode {
            return;
        }
        self.prefs.theme = mode;
        theme::apply_theme(ctx, mode);
        if let Err(error) = self.prefs.save(&self.data_dir) {
            self.toasts
                .error(format!("Cannot save GUI preferences: {error}"));
        }
    }

    fn set_window_visible(&mut self, ctx: &egui::Context, visible: bool) {
        self.window_visible = visible;
        if visible {
            ctx.send_viewport_cmd(ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(ViewportCommand::Focus);
            self.send(WorkerCommand::SetPollInterval(
                self.prefs.visible_poll_interval(),
            ));
            self.send(WorkerCommand::Refresh);
        } else {
            self.media_view.reveal_sftp_password = false;
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
            self.send(WorkerCommand::SetPollInterval(
                self.prefs.hidden_poll_interval(),
            ));
        }
        self.sync_tray();
    }

    fn request_quit(&mut self, ctx: &egui::Context) {
        self.quitting = true;
        if let Some(tray) = &mut self.tray {
            tray.shutdown();
        }
        ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    /// Intercept window `[X]` close requests when `close_to_tray` is active.
    /// Returns `true` if close was intercepted and converted into hide-to-tray.
    fn handle_close_lifecycle(&mut self, ctx: &egui::Context, close_requested: bool) -> bool {
        if !close_requested {
            return false;
        }
        if should_intercept_close_to_tray(
            self.prefs.close_to_tray,
            self.tray.is_some(),
            self.quitting,
            close_requested,
        ) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.set_window_visible(ctx, false);
            return true;
        }
        if let Some(tray) = &mut self.tray {
            tray.shutdown();
        }
        false
    }

    fn sync_tray(&mut self) {
        let Some(tray) = &self.tray else {
            return;
        };
        let next = build_tray_snapshot(&self.state, self.window_visible);
        if self.last_tray_snapshot.as_ref() != Some(&next) {
            tray.update(next.clone());
            self.last_tray_snapshot = Some(next);
        }
    }

    fn drain_worker_updates(&mut self) {
        let mut state_changed = false;
        while let Ok(update) = self.updates.try_recv() {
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
                    self.toasts.push_at(
                        kind,
                        title,
                        message,
                        kind.default_ttl(),
                        std::time::Instant::now(),
                    );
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
                    Ok(Some(text)) if !text.is_empty() => {
                        self.share_view.text_payload = text;
                        self.toasts.info("Loaded local clipboard text.");
                    }
                    Ok(_) => {
                        self.toasts
                            .warning("Local clipboard contains no plain text.");
                    }
                    Err(err) => {
                        self.toasts
                            .error(format!("Cannot read local clipboard: {err}"));
                    }
                },
            }
        }

        if state_changed {
            // Keep `selected_device` valid and auto-select a connected paired peer when unset.
            if let Some(snapshot) = running_snapshot(&self.state) {
                let valid = self
                    .selected_device
                    .as_ref()
                    .is_some_and(|sel| snapshot.status.paired.iter().any(|p| &p.device_id == sel));
                if !valid {
                    self.selected_device =
                        resolve_active_device(snapshot, None).map(|d| d.device_id.clone());
                }
            }
            self.prune_stale_sftp_credentials();
            self.sync_tray();
        }
    }

    /// Wipe cached on-demand `SftpCredentials` (triggering its zeroing `Drop`)
    /// whenever the daemon stops, the owning peer disconnects, the peer's SFTP
    /// server stops running, or the user switches the active target peer.
    fn prune_stale_sftp_credentials(&mut self) {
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
            self.media_view.sftp_credentials = None;
            self.media_view.reveal_sftp_password = false;
        }
    }

    fn drain_tray_events(&mut self, ctx: &egui::Context) {
        let mut events = Vec::new();
        if let Some(rx) = &self.tray_events {
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
        }
        for event in events {
            self.apply_tray_event(ctx, event);
        }
    }

    fn apply_tray_event(&mut self, ctx: &egui::Context, event: TrayEvent) {
        match event {
            TrayEvent::ToggleWindow => {
                let target = !self.window_visible;
                self.set_window_visible(ctx, target);
            }
            TrayEvent::ShowWindow => {
                self.set_window_visible(ctx, true);
            }
            TrayEvent::HideWindow => {
                self.set_window_visible(ctx, false);
            }
            TrayEvent::StartDaemon => {
                self.send(WorkerCommand::Start);
            }
            TrayEvent::StopDaemon => {
                self.send(WorkerCommand::Stop);
            }
            TrayEvent::OpenIncoming => {
                if let Some(status) = running_status(&self.state) {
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
            TrayEvent::Quit => {
                self.request_quit(ctx);
            }
        }
    }

    fn handle_shortcuts_and_drops(&mut self, ctx: &egui::Context) -> Vec<PathBuf> {
        let mut hovered_paths = Vec::new();
        let mut dropped_paths = Vec::new();
        let mut refresh_pressed = false;
        let mut nav_shortcut: Option<NavView> = None;

        ctx.input(|i| {
            for h in &i.raw.hovered_files {
                if let Some(p) = &h.path {
                    hovered_paths.push(p.clone());
                }
            }
            for d in &i.raw.dropped_files {
                let p = d.path();
                if !p.as_os_str().is_empty() {
                    dropped_paths.push(p.to_path_buf());
                }
            }
            if i.modifiers.command && !i.modifiers.alt && !i.modifiers.shift {
                if i.key_pressed(Key::R) {
                    refresh_pressed = true;
                }
                for key in [
                    Key::Num1,
                    Key::Num2,
                    Key::Num3,
                    Key::Num4,
                    Key::Num5,
                    Key::Num6,
                    Key::Num7,
                    Key::Num8,
                ] {
                    if i.key_pressed(key) {
                        nav_shortcut = NavView::from_digit_key(key);
                    }
                }
            }
        });

        if refresh_pressed {
            self.send(WorkerCommand::Refresh);
            self.log_viewer.request_refresh(true);
        }
        if let Some(target_view) = nav_shortcut {
            self.active_view = target_view;
        }

        if !dropped_paths.is_empty() {
            let connected_target = running_snapshot(&self.state)
                .and_then(|snap| resolve_active_device(snap, self.selected_device.as_ref()))
                .filter(|d| d.connected)
                .map(|d| d.device_id.clone());

            if let Some(target_id) = connected_target {
                self.active_view = NavView::Share;
                self.send(WorkerCommand::ShareFiles {
                    device_id: target_id,
                    paths: dropped_paths,
                });
            } else {
                self.toasts.warning(
                    "Connect and select a paired peer before dropping files onto the window.",
                );
            }
        }

        hovered_paths
    }

    fn apply_jump(&mut self, ctx: &egui::Context, jump: ViewJump) {
        match jump {
            ViewJump::GoTo(view) => {
                self.active_view = view;
            }
            ViewJump::ShareFilesFor(device_id) => {
                self.selected_device = Some(device_id.clone());
                self.prune_stale_sftp_credentials();
                self.active_view = NavView::Share;
                self.share_view.open_file_picker(ctx, device_id);
            }
            ViewJump::PluginsFor(device_id) => {
                self.selected_device = Some(device_id.clone());
                self.prune_stale_sftp_credentials();
                self.plugins_view.scope = PluginScope::Device(device_id);
                self.active_view = NavView::Plugins;
            }
            ViewJump::ComposeSms { device_id, address } => {
                self.selected_device = Some(device_id);
                self.prune_stale_sftp_credentials();
                self.messaging_view.active_tab = MessagingTab::Sms;
                self.messaging_view.compose_addresses = address;
                self.active_view = NavView::Messaging;
            }
        }
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.drain_worker_updates();
        self.drain_tray_events(&ctx);

        let close_requested = ctx.input(|i| i.viewport().close_requested());
        if self.handle_close_lifecycle(&ctx, close_requested) {
            return;
        }

        // Poll any completed off-thread native OS file/folder pickers.
        let mut dialog_cmds = Vec::new();
        self.share_view
            .poll_dialogs(&mut dialog_cmds, &mut self.toasts);
        self.settings_view.poll_dialogs(&mut self.toasts);
        self.dispatch_all(dialog_cmds);

        let hovered_files = self.handle_shortcuts_and_drops(&ctx);
        let palette = Palette::for_ui(ui);

        // 1. Outermost Left Navigation Rail
        egui::Panel::left("handfast_sidebar_rail")
            .exact_size(SIDEBAR_WIDTH)
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(palette.bg_sidebar)
                    .stroke(Stroke::new(1.0, palette.border_subtle))
                    .inner_margin(Margin::symmetric(12, 14)),
            )
            .show(ui, |ui| {
                self.draw_sidebar(ui, &palette);
            });

        // 2. Top Command & Active-Device Selector Bar
        egui::Panel::top("handfast_top_bar")
            .resizable(false)
            .show_separator_line(false)
            .frame(
                Frame::new()
                    .fill(palette.bg_card)
                    .stroke(Stroke::new(1.0, palette.border_subtle))
                    .inner_margin(Margin::symmetric(18, 10)),
            )
            .show(ui, |ui| {
                self.draw_top_bar(ui, &palette);
            });

        // 3. Main View Workspace Canvas (must always be added last!)
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(palette.bg_canvas)
                    .inner_margin(Margin::symmetric(20, 16)),
            )
            .show(ui, |ui| {
                // Global dropzone indicator banner when hovering files outside the Share view.
                if !hovered_files.is_empty() && self.active_view != NavView::Share {
                    widgets::show_tinted_card(ui, Tone::Accent, |ui| {
                        ui.horizontal(|ui| {
                            widgets::status_pill(
                                ui,
                                &format!("Drop {} File(s) to Share", hovered_files.len()),
                                Tone::Accent,
                            );
                            ui.label(theme::body_strong(
                                &palette,
                                "Release anywhere on the window to send immediately to the selected peer.",
                            ));
                        });
                    });
                    ui.add_space(SPACE_SM);
                }

                // Active View Page Header
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(theme::page_title(&palette, self.active_view.label()));
                        ui.label(theme::secondary_text(&palette, self.active_view.subtitle()));
                    });
                });
                ui.add_space(SPACE_MD);

                ScrollArea::vertical()
                    .id_salt(("handfast_main_scroll", self.active_view))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = SPACE_MD;
                        self.draw_active_view(ui, &hovered_files);
                    });
            });

        // 4. Foreground Toast Stack
        self.toasts.show(&ctx);
    }

    fn draw_sidebar(&mut self, ui: &mut egui::Ui, palette: &Palette) {
        // Brand Header
        ui.horizontal(|ui| {
            let (mark_rect, _) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::hover());
            ui.painter()
                .rect_filled(mark_rect, CornerRadius::same(7), palette.accent_button_fill);
            ui.painter().circle_stroke(
                mark_rect.center() - vec2(2.5, 0.0),
                5.0,
                Stroke::new(1.8, palette.on_accent),
            );
            ui.painter().circle_stroke(
                mark_rect.center() + vec2(2.5, 0.0),
                5.0,
                Stroke::new(1.8, palette.on_accent),
            );

            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(
                    RichText::new("Handfast")
                        .size(16.0)
                        .strong()
                        .color(palette.text_primary),
                );
                ui.label(theme::muted_text(
                    palette,
                    format!("Enterprise Studio v{}", env!("CARGO_PKG_VERSION")),
                ));
            });
        });

        ui.add_space(SPACE_MD);
        ui.separator();
        ui.add_space(SPACE_SM);

        let snapshot = running_snapshot(&self.state);
        let pending_pairings = snapshot.map_or(0, |s| s.status.pending_pairings.len());
        let active_transfers = snapshot.map_or(0, |s| s.status.transfers.len());
        let active_notifs = snapshot
            .and_then(|s| {
                resolve_active_device(s, self.selected_device.as_ref())
                    .and_then(|d| device_telemetry(s, &d.device_id))
            })
            .map_or(0, |t| t.notifications.len());

        ui.spacing_mut().item_spacing.y = 4.0;
        for nav in NavView::ALL {
            let selected = self.active_view == nav;
            let badge: Option<(String, Tone)> = match nav {
                NavView::Devices if pending_pairings > 0 => {
                    Some((pending_pairings.to_string(), Tone::Warning))
                }
                NavView::Share if active_transfers > 0 => {
                    Some((active_transfers.to_string(), Tone::Info))
                }
                NavView::Messaging if active_notifs > 0 => {
                    Some((active_notifs.to_string(), Tone::Info))
                }
                NavView::Plugins => Some(("31".to_string(), Tone::Neutral)),
                _ => None,
            };

            if sidebar_nav_item(ui, palette, nav, selected, badge.as_ref()) {
                self.active_view = nav;
            }
        }

        // Push footer to bottom of sidebar rail
        let remaining = (ui.available_height() - 88.0).max(8.0);
        ui.add_space(remaining);
        ui.separator();
        ui.add_space(SPACE_XS);

        ui.horizontal(|ui| {
            let tray_on = self.tray.is_some();
            widgets::status_pill(
                ui,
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
        });
        ui.add_space(SPACE_XS);
        let incoming = running_status(&self.state).map(|s| s.incoming_dir.clone());
        if ui
            .add_enabled(
                incoming.is_some(),
                egui::Button::new("Open Incoming Downloads")
                    .min_size(vec2(ui.available_width(), 28.0)),
            )
            .clicked()
        {
            if let Some(dir) = incoming {
                if let Err(err) = dialogs::open_folder_in_file_manager(&dir) {
                    self.toasts
                        .error(format!("Cannot open {}: {err}", dir.display()));
                }
            }
        }
    }

    fn draw_top_bar(&mut self, ui: &mut egui::Ui, palette: &Palette) {
        let running = matches!(&self.state, DaemonState::Running(_));
        let unreachable = matches!(&self.state, DaemonState::Unreachable(_));
        let mut next_theme: Option<ThemeMode> = None;
        let mut hide_to_tray = false;
        let mut quit_now = false;

        ui.horizontal(|ui| {
            widgets::status_pill(
                ui,
                status_label(&self.state),
                theme::daemon_state_tone(running, unreachable),
            );

            if !running {
                if widgets::primary_button(ui, "Start Daemon").clicked() {
                    self.send(WorkerCommand::Start);
                }
            } else if widgets::danger_button(ui, "Stop Daemon").clicked() {
                self.send(WorkerCommand::Stop);
            }

            if ui
                .button("Refresh")
                .on_hover_text("Poll latest daemon snapshot (Ctrl+R)")
                .clicked()
            {
                self.send(WorkerCommand::Refresh);
            }

            // Target Peer Selector
            if let Some(snapshot) = running_snapshot(&self.state) {
                if !snapshot.status.paired.is_empty() {
                    ui.separator();
                    ui.label(theme::muted_text(palette, "Target Peer:"));
                    let active_dev = resolve_active_device(snapshot, self.selected_device.as_ref());
                    let current_text = match active_dev {
                        Some(dev) => {
                            let bat = device_telemetry(snapshot, &dev.device_id)
                                .and_then(|t| t.battery.as_ref())
                                .and_then(|b| b.charge)
                                .map_or_else(String::new, |pct| format!(" • {pct}%"));
                            let state_tag = if dev.connected { "online" } else { "offline" };
                            format!("{} ({state_tag}{bat})", dev.device_name)
                        }
                        None => "Select peer...".to_string(),
                    };

                    let mut chosen = self.selected_device.clone();
                    ComboBox::from_id_salt("top_bar_target_device")
                        .selected_text(current_text)
                        .show_ui(ui, |ui| {
                            for dev in &snapshot.status.paired {
                                ui.push_id(&dev.device_id, |ui| {
                                    let label = format!(
                                        "{} ({})",
                                        dev.device_name,
                                        if dev.connected { "online" } else { "offline" }
                                    );
                                    let is_sel = chosen.as_ref() == Some(&dev.device_id);
                                    if ui.selectable_label(is_sel, label).clicked() {
                                        chosen = Some(dev.device_id.clone());
                                    }
                                });
                            }
                        });
                    if chosen != self.selected_device {
                        self.selected_device = chosen;
                        self.prune_stale_sftp_credentials();
                    }
                }
            }

            // Right-hand controls: Quit, Minimize to Tray, and Theme Switcher
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui
                    .button(RichText::new("Quit").color(palette.danger.fg))
                    .on_hover_text("Exit Handfast GUI and remove tray icon")
                    .clicked()
                {
                    quit_now = true;
                }
                if self.tray.is_some()
                    && ui
                        .button("Hide to Tray")
                        .on_hover_text("Minimize window into the background system tray")
                        .clicked()
                {
                    hide_to_tray = true;
                }

                ui.separator();
                for mode in ThemeMode::ALL.into_iter().rev() {
                    if ui
                        .selectable_label(self.prefs.theme == mode, mode.short_label())
                        .on_hover_text(mode.label())
                        .clicked()
                    {
                        next_theme = Some(mode);
                    }
                }
            });
        });

        let ctx = ui.ctx().clone();
        if let Some(mode) = next_theme {
            self.set_theme(&ctx, mode);
        }
        if hide_to_tray {
            self.set_window_visible(&ctx, false);
        }
        if quit_now {
            self.request_quit(&ctx);
        }
    }

    fn draw_active_view(&mut self, ui: &mut egui::Ui, hovered_files: &[PathBuf]) {
        let mut cmds = Vec::new();
        let mut jump: Option<ViewJump> = None;

        match self.active_view {
            NavView::Overview => {
                views::overview::show(ui, &self.state, &mut cmds, &mut self.toasts, &mut jump);
            }
            NavView::Devices => {
                views::devices::show(
                    ui,
                    &self.state,
                    &mut self.devices_view,
                    &mut cmds,
                    &mut self.toasts,
                    &mut jump,
                );
            }
            NavView::Share => {
                views::share::show(
                    ui,
                    &self.state,
                    self.selected_device.as_ref(),
                    &mut self.share_view,
                    hovered_files,
                    &mut cmds,
                    &mut self.toasts,
                );
            }
            NavView::Messaging => {
                views::messaging::show(
                    ui,
                    &self.state,
                    self.selected_device.as_ref(),
                    &mut self.messaging_view,
                    &mut cmds,
                );
            }
            NavView::Media => {
                views::media::show(
                    ui,
                    &self.state,
                    self.selected_device.as_ref(),
                    &mut self.media_view,
                    &mut cmds,
                    &mut self.toasts,
                    &mut jump,
                );
            }
            NavView::RemoteInput => {
                views::remote_input::show(
                    ui,
                    &self.state,
                    self.selected_device.as_ref(),
                    &mut self.remote_input_view,
                    &mut self.prefs,
                    &self.data_dir,
                    &mut cmds,
                    &mut self.toasts,
                );
            }
            NavView::Plugins => {
                views::plugins::show(ui, &self.state, &mut self.plugins_view, &mut cmds);
            }
            NavView::Settings => {
                views::settings::show(
                    ui,
                    &self.state,
                    &mut self.settings_view,
                    &mut self.prefs,
                    self.window_visible,
                    &self.data_dir,
                    &mut self.log_viewer,
                    &mut cmds,
                    &mut self.toasts,
                );
            }
        }

        self.dispatch_all(cmds);
        if let Some(target_jump) = jump {
            let ctx = ui.ctx().clone();
            self.apply_jump(&ctx, target_jump);
        }
    }
}

fn sidebar_nav_item(
    ui: &mut egui::Ui,
    palette: &Palette,
    nav: NavView,
    selected: bool,
    badge: Option<&(String, Tone)>,
) -> bool {
    let desired: Vec2 = vec2(ui.available_width(), 34.0);
    let (rect, response) = ui.allocate_exact_size(desired, Sense::click());
    let hovered = response.hovered();

    let bg = if selected {
        palette.accent_muted
    } else if hovered {
        palette.bg_card_elevated
    } else {
        egui::Color32::TRANSPARENT
    };

    if bg != egui::Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, CornerRadius::same(7), bg);
    }
    if selected {
        // Crisp 3px left active accent bar
        let bar = egui::Rect::from_min_size(
            egui::pos2(rect.left() + 2.0, rect.top() + 7.0),
            vec2(3.0, rect.height() - 14.0),
        );
        ui.painter()
            .rect_filled(bar, CornerRadius::same(2), palette.accent);
    }

    let text_color = if selected {
        palette.accent
    } else if hovered {
        palette.text_primary
    } else {
        palette.text_secondary
    };
    let font = if selected {
        egui::FontId::proportional(13.5)
    } else {
        egui::FontId::proportional(13.0)
    };

    ui.painter().text(
        egui::pos2(rect.left() + 14.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        nav.label(),
        font,
        text_color,
    );

    if let Some((count_str, tone)) = badge {
        let token = palette.token(*tone);
        let pill_w = (count_str.len() as f32 * 7.0 + 12.0).max(22.0);
        let pill_rect = egui::Rect::from_center_size(
            egui::pos2(rect.right() - 8.0 - pill_w * 0.5, rect.center().y),
            vec2(pill_w, 18.0),
        );
        ui.painter()
            .rect_filled(pill_rect, CornerRadius::same(99), token.bg);
        ui.painter().rect_stroke(
            pill_rect,
            CornerRadius::same(99),
            Stroke::new(1.0, token.border),
            egui::StrokeKind::Inside,
        );
        ui.painter().text(
            pill_rect.center(),
            egui::Align2::CENTER_CENTER,
            count_str,
            TextStyle::Small.resolve(ui.style()),
            token.fg,
        );
    } else {
        ui.painter().text(
            egui::pos2(rect.right() - 8.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            format!("^{}", nav.shortcut_number()),
            egui::FontId::monospace(10.5),
            palette.text_muted,
        );
    }

    response.clicked()
}

impl eframe::App for HandfastApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.draw(ui);
        let interval = if self.window_visible {
            self.prefs.visible_poll_interval()
        } else {
            self.prefs.hidden_poll_interval()
        };
        ui.ctx().request_repaint_after(interval);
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

    use self::worker::{daemon_command, reduce_snapshot, reduce_status, snapshot_from_status};

    fn device_id() -> DeviceId {
        DeviceId::new("0123456789abcdef0123456789abcdef").expect("a valid device id")
    }

    // Serializes the process-global `XDG_RUNTIME_DIR` change.
    #[cfg(unix)]
    static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
                loop_status: None,
                shuffle: None,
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
            plugins: roster_plugins.clone(),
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
                        command: "calc.exe".to_string(),
                    },
                    RunCommandEntry {
                        key: "notepad".to_string(),
                        name: "Notepad".to_string(),
                        command: "notepad.exe".to_string(),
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
        let (_env, _runtime) = {
            let env = ENV_LOCK.lock().await;
            let runtime = tempfile::tempdir().expect("a temp runtime dir");
            std::env::set_var("XDG_RUNTIME_DIR", runtime.path());
            (env, runtime)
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
    fn build_tray_snapshot_maps_stopped_idle_connected_and_attention_states() {
        let dir = tempfile::tempdir().expect("tempdir");

        // Stopped
        let stopped = build_tray_snapshot(&DaemonState::Stopped, true);
        assert_eq!(stopped.icon_state, TrayIconState::Stopped);
        assert!(!stopped.daemon_running);

        // Attention (pending pairing takes highest visual priority)
        let snap = rich_gui_snapshot(dir.path());
        let attention = build_tray_snapshot(&DaemonState::Running(Box::new(snap.clone())), true);
        assert_eq!(attention.icon_state, TrayIconState::Attention);
        assert_eq!(attention.connected_count, 1);
        assert_eq!(attention.devices[0].battery_charge, Some(78));
        assert!(attention.devices[0].battery_charging);

        // Connected (no pending pairings, 1 connected peer)
        let mut connected_snap = snap.clone();
        connected_snap.status.pending_pairings.clear();
        let connected = build_tray_snapshot(&DaemonState::Running(Box::new(connected_snap)), false);
        assert_eq!(connected.icon_state, TrayIconState::Connected);
        assert!(!connected.window_visible);

        // Idle (daemon running, 0 connected paired peers, 0 pending pairings)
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
        let mut app = HandfastApp::new(
            dir.path().to_path_buf(),
            cmd_tx,
            upd_rx,
            GuiPrefs::default(),
            ToastManager::new(),
            log_viewer,
            None,
            None,
            None,
            true,
        );
        let ctx = egui::Context::default();

        app.apply_tray_event(&ctx, TrayEvent::HideWindow);
        assert!(!app.window_visible);
        app.apply_tray_event(&ctx, TrayEvent::ToggleWindow);
        assert!(app.window_visible);
        app.apply_tray_event(&ctx, TrayEvent::StartDaemon);
        app.apply_tray_event(
            &ctx,
            TrayEvent::PingDevice {
                device_id: device_id().to_string(),
            },
        );
        app.apply_tray_event(&ctx, TrayEvent::Quit);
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

        // Close-to-tray decision table:
        assert!(should_intercept_close_to_tray(true, true, false, true));
        assert!(!should_intercept_close_to_tray(false, true, false, true));
        assert!(!should_intercept_close_to_tray(true, false, false, true));
        assert!(!should_intercept_close_to_tray(true, true, true, true));
        assert!(!should_intercept_close_to_tray(true, true, false, false));
    }

    #[test]
    fn all_eight_enterprise_views_render_headlessly_in_dark_and_light_modes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let snapshot = rich_gui_snapshot(dir.path());

        for mode in [ThemeMode::Dark, ThemeMode::Light] {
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
                ..GuiPrefs::default()
            };
            let _ = prefs.save(dir.path());

            let mut app = HandfastApp::new(
                dir.path().to_path_buf(),
                cmd_tx,
                upd_rx,
                prefs,
                ToastManager::new(),
                log_viewer,
                None,
                None,
                None,
                true,
            );
            // Exercise sub-states across views too (SMS tab, thread 42, Presenter mode, per-device plugins + expanded packets).
            app.messaging_view.selected_thread_id = Some(42);
            app.plugins_view
                .expanded_packets
                .insert("share".to_string());

            let ctx = egui::Context::default();
            theme::apply_theme(&ctx, mode);

            for nav in NavView::ALL {
                app.active_view = nav;
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    app.draw(ui);
                });
                out.textures_delta.clear();
            }

            // Also render SMS sub-tab, Presenter mode, and Per-Device Plugin scope.
            app.active_view = NavView::Messaging;
            app.messaging_view.active_tab = MessagingTab::Sms;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| app.draw(ui));
            out.textures_delta.clear();

            app.active_view = NavView::RemoteInput;
            app.remote_input_view.presenter_mode = true;
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| app.draw(ui));
            out.textures_delta.clear();

            app.active_view = NavView::Plugins;
            app.plugins_view.scope = PluginScope::Device(device_id());
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| app.draw(ui));
            out.textures_delta.clear();
        }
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
        let mut app = HandfastApp::new(
            dir.path().to_path_buf(),
            cmd_tx,
            upd_rx,
            GuiPrefs::default(),
            ToastManager::new(),
            log_viewer,
            None,
            None,
            None,
            true,
        );
        app.active_view = NavView::Settings;
        let ctx = egui::Context::default();

        // Initial render loads daemon config ("Workstation").
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| app.draw(ui));
        out.textures_delta.clear();
        assert_eq!(app.settings_view.draft.device_name, "Workstation");
        assert!(!app.settings_view.draft.dirty);

        // User edits form and SaveConfig fails validation on daemon; next 1s snapshot
        // arrives still carrying old "Workstation" config.
        app.settings_view.draft.device_name = "Custom Edited Host".to_string();
        app.settings_view.draft.dirty = true;
        let _ = upd_tx.send(WorkerUpdate::Toast {
            kind: widgets::ToastKind::Error,
            title: "Save Config Failed".to_string(),
            message: "incoming_dir must be absolute".to_string(),
        });
        let _ = upd_tx.send(WorkerUpdate::State(DaemonState::Running(Box::new(
            snapshot.clone(),
        ))));

        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| app.draw(ui));
        out.textures_delta.clear();
        assert!(app.settings_view.draft.dirty);
        assert_eq!(
            app.settings_view.draft.device_name, "Custom Edited Host",
            "unsaved edits must survive failed SaveConfig + background 1s snapshot polls"
        );

        // Once SaveConfig succeeds (`ConfigSaved`), `dirty` clears and `restart_required` latches.
        let _ = upd_tx.send(WorkerUpdate::ConfigSaved {
            restart_required: true,
        });
        app.drain_worker_updates();
        assert!(!app.settings_view.draft.dirty);
        assert!(app.settings_view.restart_required);
    }

    #[test]
    fn ephemeral_sftp_credentials_are_wiped_across_state_and_device_transitions() {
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
        let mut app = HandfastApp::new(
            dir.path().to_path_buf(),
            cmd_tx,
            upd_rx,
            GuiPrefs::default(),
            ToastManager::new(),
            log_viewer,
            None,
            None,
            None,
            true,
        );
        // Stay on Overview tab (NOT Media tab!) to verify global pruning works cross-view.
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
        let ctx = egui::Context::default();
        app.set_window_visible(&ctx, false);
        assert!(!app.media_view.reveal_sftp_password);

        // 2. Peer SFTP server stopping wipes cached credentials even while on Overview tab.
        let mut sftp_stopped = snapshot.clone();
        sftp_stopped.telemetry[0].1.sftp.running = false;
        let _ = upd_tx.send(WorkerUpdate::State(DaemonState::Running(Box::new(
            sftp_stopped,
        ))));
        app.drain_worker_updates();
        assert!(app.media_view.sftp_credentials.is_none());

        // 3. Reload credentials, then switch selected device -> wiped immediately.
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
        app.apply_jump(&ctx, ViewJump::PluginsFor(second_id));
        assert!(app.media_view.sftp_credentials.is_none());

        // 4. Daemon stopping wipes credentials immediately.
        app.media_view.sftp_credentials = Some((device_id(), sample_creds));
        let _ = upd_tx.send(WorkerUpdate::State(DaemonState::Stopped));
        app.drain_worker_updates();
        assert!(app.media_view.sftp_credentials.is_none());
    }
}
