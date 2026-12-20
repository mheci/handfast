//! View 8: Host Configuration, GUI & Tray Preferences, Autostart, Firewall,
//! Software Updater, and Live Daemon Logs.
//!
//! Provides a visual editor for `plugins.toml` and persisted `Store` settings
//! (`SaveConfig`), live `gui.toml` preferences, logon autostart registration
//! (`schtasks` / `systemd --user`), private-profile firewall setup commands,
//! SHA-256 + Authenticode verified release updates, and the bounded `LogViewer`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{self, CornerRadius, Frame, Margin, RichText, Slider, Stroke, Ui};

use crate::control::{DaemonConfigSnapshot, RunCommandEntry, SaveConfigRequest};
use crate::dialogs::{self, DialogPending, DialogResult};
use crate::gui::log_viewer::LogViewer;
use crate::gui::prefs::{
    GuiPrefs, MAX_TOUCHPAD_SENSITIVITY, MIN_POLL_MS_HIDDEN, MIN_POLL_MS_VISIBLE,
    MIN_TOUCHPAD_SENSITIVITY,
};
use crate::gui::theme::{self, Palette, ThemeMode, Tone, SPACE_SM, SPACE_XS};
use crate::gui::widgets::{self, ToastManager};
use crate::gui::worker::{DaemonState, ServiceInfo, WorkerCommand};
use crate::update::{Applied, Check};

use super::running_snapshot;

/// Editable draft mirroring [`DaemonConfigSnapshot`] so background `1s` polls
/// never overwrite unsaved user edits.
#[derive(Debug, Default, Clone)]
pub struct ConfigDraft {
    /// Whether this draft has been hydrated from at least one daemon snapshot.
    pub loaded: bool,
    /// Whether the user has unsaved edits in the form.
    pub dirty: bool,
    /// Custom device name (`""` uses OS hostname).
    pub device_name: String,
    /// Custom incoming downloads directory (`""` uses OS default).
    pub incoming_dir: String,
    /// Allowlisted `[runcommand]` rows.
    pub run_commands: Vec<RunCommandEntry>,
    /// Draft fields for adding a new `[runcommand]` row.
    pub new_cmd_key: String,
    /// Display name for a new `[runcommand]` row.
    pub new_cmd_name: String,
    /// Executable command string for a new `[runcommand]` row.
    pub new_cmd_command: String,
    /// Allowlisted `[sendnotifications]` desktop app names.
    pub send_notifications_apps: Vec<String>,
    /// Draft app name to append to `[sendnotifications]`.
    pub new_notif_app: String,
    /// Local vCard directory for `[contacts]`.
    pub contacts_directory: String,
    /// Linux ModemManager (`[mmtelephony]`) enable toggle.
    pub mmtelephony_enabled: bool,
}

impl ConfigDraft {
    /// Hydrate this draft from `cfg` (resets `dirty = false`).
    pub fn load_from(&mut self, cfg: &DaemonConfigSnapshot) {
        self.loaded = true;
        self.dirty = false;
        self.device_name = cfg.configured_device_name.clone().unwrap_or_default();
        self.incoming_dir = cfg
            .configured_incoming_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        self.run_commands = cfg.run_commands.clone();
        self.send_notifications_apps = cfg.send_notifications_apps.clone();
        self.contacts_directory = cfg
            .contacts_directory
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        self.mmtelephony_enabled = cfg.mmtelephony_enabled;
    }

    /// Build a [`SaveConfigRequest`] from the current form values.
    #[must_use]
    pub fn to_save_request(&self) -> SaveConfigRequest {
        let device_name = {
            let t = self.device_name.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        };
        let incoming_dir = {
            let t = self.incoming_dir.trim();
            if t.is_empty() {
                None
            } else {
                Some(PathBuf::from(t))
            }
        };
        let contacts_directory = {
            let t = self.contacts_directory.trim();
            if t.is_empty() {
                None
            } else {
                Some(PathBuf::from(t))
            }
        };
        SaveConfigRequest {
            device_name,
            incoming_dir,
            run_commands: self.run_commands.clone(),
            send_notifications_apps: self.send_notifications_apps.clone(),
            contacts_directory,
            mmtelephony_enabled: self.mmtelephony_enabled,
        }
    }
}

/// Persistent UI state for View 8.
#[derive(Default)]
pub struct SettingsViewState {
    /// Editable daemon & feature configuration draft.
    pub draft: ConfigDraft,
    /// Set to `true` after `SaveConfig` reports `restart_required`.
    pub restart_required: bool,
    /// Off-thread folder picker for Incoming Directory.
    pub pending_incoming_dir: Option<DialogPending>,
    /// Off-thread folder picker for Contacts vCard Directory.
    pub pending_contacts_dir: Option<DialogPending>,
    /// Off-thread file picker for a RunCommand executable.
    pub pending_exe_picker: Option<DialogPending>,
    /// Latest service & firewall status snapshot from the worker.
    pub service_info: ServiceInfo,
    /// Whether a GitHub release check is in flight.
    pub checking_updates: bool,
    /// Whether a release download + verification + replace is in flight.
    pub applying_update: bool,
    /// Latest release check outcome.
    pub last_update_check: Option<Result<Check, String>>,
    /// Latest applied update outcome.
    pub last_update_applied: Option<Result<Applied, String>>,
}

impl SettingsViewState {
    /// Drain any completed native OS folder/executable pickers.
    pub fn poll_dialogs(&mut self, toasts: &mut ToastManager) {
        if let Some(pending) = &self.pending_incoming_dir {
            if let Some(res) = pending.try_recv() {
                self.pending_incoming_dir = None;
                match res {
                    DialogResult::Folder(path) => {
                        self.draft.incoming_dir = path.display().to_string();
                        self.draft.dirty = true;
                    }
                    DialogResult::Error(err) => {
                        toasts.error(format!("Folder picker failed: {err}"));
                    }
                    DialogResult::Files(_) | DialogResult::Cancelled => {}
                }
            }
        }
        if let Some(pending) = &self.pending_contacts_dir {
            if let Some(res) = pending.try_recv() {
                self.pending_contacts_dir = None;
                match res {
                    DialogResult::Folder(path) => {
                        self.draft.contacts_directory = path.display().to_string();
                        self.draft.dirty = true;
                    }
                    DialogResult::Error(err) => {
                        toasts.error(format!("Folder picker failed: {err}"));
                    }
                    DialogResult::Files(_) | DialogResult::Cancelled => {}
                }
            }
        }
        if let Some(pending) = &self.pending_exe_picker {
            if let Some(res) = pending.try_recv() {
                self.pending_exe_picker = None;
                match res {
                    DialogResult::Files(paths) => {
                        if let Some(first) = paths.first() {
                            let formatted = first.display().to_string();
                            self.draft.new_cmd_command = if formatted.contains(' ') {
                                format!("\"{formatted}\"")
                            } else {
                                formatted
                            };
                            if self.draft.new_cmd_key.trim().is_empty() {
                                if let Some(stem) = first.file_stem() {
                                    self.draft.new_cmd_key =
                                        stem.to_string_lossy().to_ascii_lowercase();
                                }
                            }
                            if self.draft.new_cmd_name.trim().is_empty() {
                                if let Some(stem) = first.file_stem() {
                                    self.draft.new_cmd_name = stem.to_string_lossy().into_owned();
                                }
                            }
                            self.draft.dirty = true;
                        }
                    }
                    DialogResult::Error(err) => {
                        toasts.error(format!("Executable picker failed: {err}"));
                    }
                    DialogResult::Folder(_) | DialogResult::Cancelled => {}
                }
            }
        }
    }
}

/// Render View 8.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui,
    daemon_state: &DaemonState,
    view_state: &mut SettingsViewState,
    prefs: &mut GuiPrefs,
    window_visible: bool,
    data_dir: &Path,
    log_viewer: &mut LogViewer,
    cmds: &mut Vec<WorkerCommand>,
    toasts: &mut ToastManager,
) {
    let palette = Palette::for_ui(ui);

    // Sync config draft when clean and daemon is running.
    if let Some(snapshot) = running_snapshot(daemon_state) {
        if !view_state.draft.loaded || !view_state.draft.dirty {
            view_state.draft.load_from(&snapshot.config);
        }
    }

    // Prominent Restart Daemon callout when identity or incoming_dir changed
    if view_state.restart_required {
        widgets::show_tinted_card(ui, Tone::Warning, |ui| {
            ui.horizontal(|ui| {
                widgets::status_pill(ui, "Restart Recommended", Tone::Warning);
                ui.label(theme::body_strong(
                    &palette,
                    "Device Name, Incoming Folder, or active-session plugin configuration changed. Restart the daemon to apply across sessions.",
                ));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::primary_button(ui, "Restart Daemon Now").clicked() {
                        cmds.push(WorkerCommand::Restart);
                        view_state.restart_required = false;
                    }
                });
            });
        });
    }

    // 1. Daemon & Feature Configuration Card (`plugins.toml` + `state.db`)
    show_daemon_config_card(ui, &palette, daemon_state, view_state, cmds);

    // 2. Desktop GUI & System Tray Preferences Card (`gui.toml`)
    show_gui_prefs_card(ui, &palette, prefs, window_visible, data_dir, cmds, toasts);

    // 3. Background Autostart Service & Firewall Card
    show_service_firewall_card(ui, &palette, view_state, cmds, toasts);

    // 4. Verified Software Updater Card
    show_updater_card(ui, &palette, view_state, cmds);

    // 5. Embedded Bounded Live Log Tailer
    ui.horizontal(|ui| {
        ui.label(theme::section_title(&palette, "Diagnostics & Logs"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Open Data & Log Folder").clicked() {
                let _ = std::fs::create_dir_all(data_dir);
                if let Err(err) = dialogs::open_folder_in_file_manager(data_dir) {
                    toasts.error(format!("Cannot open {}: {err}", data_dir.display()));
                }
            }
        });
    });
    if let Some(copied) = log_viewer.ui(ui, 260.0) {
        toasts.success(format!("Copied {copied} visible log lines to clipboard."));
    }
}

fn wake_cb(ctx: &egui::Context) -> Arc<dyn Fn() + Send + Sync> {
    let ctx_clone = ctx.clone();
    Arc::new(move || ctx_clone.request_repaint())
}

fn show_daemon_config_card(
    ui: &mut Ui,
    palette: &Palette,
    daemon_state: &DaemonState,
    view_state: &mut SettingsViewState,
    cmds: &mut Vec<WorkerCommand>,
) {
    let snapshot = running_snapshot(daemon_state);
    let running = snapshot.is_some();

    widgets::show_card(ui, |ui| {
        widgets::card_header(
            ui,
            "Daemon & Feature Configuration (plugins.toml)",
            Some("Persists custom identity, incoming folder, and opt-in host adapter allowlists"),
            |ui| {
                if view_state.draft.dirty {
                    widgets::status_pill(ui, "Unsaved Changes", Tone::Warning);
                }
                if let Some(snap) = snapshot {
                    if view_state.draft.dirty && ui.button("Revert").clicked() {
                        view_state.draft.load_from(&snap.config);
                    }
                }
            },
        );
        ui.add_space(SPACE_SM);

        if !running {
            ui.label(theme::secondary_text(
                palette,
                "Start the daemon to load and save live daemon configuration.",
            ));
            return;
        }

        egui::Grid::new("daemon_config_paths_grid")
            .num_columns(2)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                ui.label(theme::secondary_text(palette, "Custom Device Name"));
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut view_state.draft.device_name)
                                .hint_text("Leave blank to use OS hostname")
                                .desired_width(260.0),
                        )
                        .changed()
                    {
                        view_state.draft.dirty = true;
                    }
                });
                ui.end_row();

                ui.label(theme::secondary_text(palette, "Incoming Folder"));
                ui.push_id("incoming_dir_row", |ui| {
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut view_state.draft.incoming_dir)
                                    .hint_text("Leave blank for OS default Downloads/Handfast")
                                    .desired_width(280.0),
                            )
                            .changed()
                        {
                            view_state.draft.dirty = true;
                        }
                        if ui
                            .add_enabled(
                                view_state.pending_incoming_dir.is_none(),
                                egui::Button::new("Browse Folder..."),
                            )
                            .clicked()
                        {
                            view_state.pending_incoming_dir = Some(dialogs::pick_folder_async(
                                "Select Incoming Downloads Directory",
                                None,
                                Some(wake_cb(ui.ctx())),
                            ));
                        }
                    });
                });
                ui.end_row();

                ui.label(theme::secondary_text(palette, "[contacts] vCard Folder"));
                ui.push_id("contacts_dir_row", |ui| {
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::TextEdit::singleline(
                                    &mut view_state.draft.contacts_directory,
                                )
                                .hint_text("Optional local .vcf folder served to peers")
                                .desired_width(280.0),
                            )
                            .changed()
                        {
                            view_state.draft.dirty = true;
                        }
                        if ui
                            .add_enabled(
                                view_state.pending_contacts_dir.is_none(),
                                egui::Button::new("Browse Folder..."),
                            )
                            .clicked()
                        {
                            view_state.pending_contacts_dir = Some(dialogs::pick_folder_async(
                                "Select Local Contacts vCard Folder",
                                None,
                                Some(wake_cb(ui.ctx())),
                            ));
                        }
                        if !view_state.draft.contacts_directory.is_empty()
                            && ui.small_button("Clear").clicked()
                        {
                            view_state.draft.contacts_directory.clear();
                            view_state.draft.dirty = true;
                        }
                    });
                });
                ui.end_row();

                ui.label(theme::secondary_text(palette, "[mmtelephony] ModemManager"));
                if ui
                    .checkbox(
                        &mut view_state.draft.mmtelephony_enabled,
                        "Enable Linux ModemManager call/SMS forwarding",
                    )
                    .changed()
                {
                    view_state.draft.dirty = true;
                }
                ui.end_row();
            });

        ui.add_space(SPACE_SM);
        ui.separator();
        ui.add_space(SPACE_XS);

        // [runcommand] Visual Allowlist Table
        ui.label(theme::card_title(
            palette,
            "[runcommand] Allowed Commands (Direct Exec, No Shell)",
        ));
        ui.label(theme::muted_text(
            palette,
            "Peers can trigger only explicitly listed commands by key.",
        ));
        ui.add_space(SPACE_XS);

        let mut remove_idx: Option<usize> = None;
        for (idx, entry) in view_state.draft.run_commands.iter_mut().enumerate() {
            ui.push_id(("run_cmd_row", idx), |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut entry.key)
                                .hint_text("key")
                                .desired_width(90.0),
                        )
                        .changed()
                    {
                        view_state.draft.dirty = true;
                    }
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut entry.name)
                                .hint_text("Display Name")
                                .desired_width(130.0),
                        )
                        .changed()
                    {
                        view_state.draft.dirty = true;
                    }
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut entry.command)
                                .hint_text("Executable & args")
                                .desired_width(260.0),
                        )
                        .changed()
                    {
                        view_state.draft.dirty = true;
                    }
                    if widgets::danger_button(ui, "Remove").clicked() {
                        remove_idx = Some(idx);
                    }
                });
            });
        }
        if let Some(idx) = remove_idx {
            view_state.draft.run_commands.remove(idx);
            view_state.draft.dirty = true;
        }

        // Add new RunCommand row
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut view_state.draft.new_cmd_key)
                    .hint_text("new key (e.g. lock)")
                    .desired_width(110.0),
            );
            ui.add(
                egui::TextEdit::singleline(&mut view_state.draft.new_cmd_name)
                    .hint_text("Display Name (optional)")
                    .desired_width(140.0),
            );
            ui.add(
                egui::TextEdit::singleline(&mut view_state.draft.new_cmd_command)
                    .hint_text("Program path & arguments")
                    .desired_width(230.0),
            );
            if ui
                .add_enabled(
                    view_state.pending_exe_picker.is_none(),
                    egui::Button::new("Browse Executable..."),
                )
                .clicked()
            {
                view_state.pending_exe_picker = Some(dialogs::pick_files_async(
                    "Select Executable for RunCommand",
                    None,
                    Some(wake_cb(ui.ctx())),
                ));
            }
            let can_add = !view_state.draft.new_cmd_key.trim().is_empty()
                && !view_state.draft.new_cmd_command.trim().is_empty();
            if ui
                .add_enabled(can_add, egui::Button::new("Add Command"))
                .clicked()
            {
                let key = view_state.draft.new_cmd_key.trim().to_string();
                let name = {
                    let trimmed = view_state.draft.new_cmd_name.trim();
                    if trimmed.is_empty() {
                        key.clone()
                    } else {
                        trimmed.to_string()
                    }
                };
                view_state.draft.run_commands.push(RunCommandEntry {
                    key,
                    name,
                    command: view_state.draft.new_cmd_command.trim().to_string(),
                });
                view_state.draft.new_cmd_key.clear();
                view_state.draft.new_cmd_name.clear();
                view_state.draft.new_cmd_command.clear();
                view_state.draft.dirty = true;
            }
        });

        ui.add_space(SPACE_SM);
        ui.separator();
        ui.add_space(SPACE_XS);

        // [sendnotifications] Desktop App Allowlist Chips
        ui.label(theme::card_title(
            palette,
            "[sendnotifications] Allowed Desktop Applications",
        ));
        ui.horizontal_wrapped(|ui| {
            let mut remove_app: Option<usize> = None;
            for (idx, app) in view_state.draft.send_notifications_apps.iter().enumerate() {
                ui.push_id(("notif_app_chip", idx), |ui| {
                    Frame::new()
                        .fill(palette.bg_subtle)
                        .stroke(Stroke::new(1.0, palette.border_strong))
                        .corner_radius(CornerRadius::same(99))
                        .inner_margin(Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(theme::body_strong(palette, app));
                                if ui.small_button("×").clicked() {
                                    remove_app = Some(idx);
                                }
                            });
                        });
                });
            }
            if let Some(idx) = remove_app {
                view_state.draft.send_notifications_apps.remove(idx);
                view_state.draft.dirty = true;
            }
        });
        ui.add_space(SPACE_XS);
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut view_state.draft.new_notif_app)
                    .hint_text("App name (e.g. Firefox, Slack, Outlook)...")
                    .desired_width(240.0),
            );
            let candidate = view_state.draft.new_notif_app.trim().to_string();
            if ui
                .add_enabled(!candidate.is_empty(), egui::Button::new("Add App"))
                .clicked()
            {
                if !view_state
                    .draft
                    .send_notifications_apps
                    .iter()
                    .any(|existing| existing.eq_ignore_ascii_case(&candidate))
                {
                    view_state.draft.send_notifications_apps.push(candidate);
                    view_state.draft.dirty = true;
                }
                view_state.draft.new_notif_app.clear();
            }
        });

        ui.add_space(SPACE_SM);
        ui.horizontal(|ui| {
            if widgets::primary_button(ui, "Save & Apply Configuration").clicked() {
                let req = view_state.draft.to_save_request();
                // Keep `dirty = true` until `WorkerUpdate::ConfigSaved` confirms validation
                // succeeded, so an error response never causes the next 1s snapshot poll to
                // overwrite unsaved user edits.
                view_state.draft.dirty = true;
                cmds.push(WorkerCommand::SaveConfig { config: req });
            }
            if let Some(snap) = snapshot {
                ui.label(theme::muted_text(
                    palette,
                    format!("Target file: {}", snap.config.config_file.display()),
                ));
            }
        });
    });
}

fn show_gui_prefs_card(
    ui: &mut Ui,
    palette: &Palette,
    prefs: &mut GuiPrefs,
    window_visible: bool,
    data_dir: &Path,
    cmds: &mut Vec<WorkerCommand>,
    toasts: &mut ToastManager,
) {
    let mut save_now = false;

    widgets::show_card(ui, |ui| {
        widgets::card_header(
            ui,
            "Desktop GUI & System Tray Preferences (gui.toml)",
            Some("Controls visual theme, close-to-tray lifecycle, background polling, and alerts"),
            |_| {},
        );
        ui.add_space(SPACE_SM);

        ui.horizontal_wrapped(|ui| {
            ui.label(theme::secondary_text(palette, "Theme Appearance:"));
            for mode in ThemeMode::ALL {
                if ui
                    .selectable_label(prefs.theme == mode, mode.label())
                    .clicked()
                    && prefs.theme != mode
                {
                    prefs.theme = mode;
                    theme::apply_theme(ui.ctx(), mode);
                    save_now = true;
                }
            }
        });

        ui.add_space(SPACE_XS);
        if ui
            .checkbox(
                &mut prefs.close_to_tray,
                "Minimize to system tray when clicking the window Close [X] button",
            )
            .changed()
        {
            save_now = true;
        }
        if ui
            .checkbox(
                &mut prefs.start_minimized,
                "Start minimized in the system tray on application launch",
            )
            .changed()
        {
            save_now = true;
        }
        if ui
            .checkbox(
                &mut prefs.auto_start_daemon,
                "Automatically spawn the local daemon when opening Handfast GUI",
            )
            .changed()
        {
            save_now = true;
        }
        if ui
            .checkbox(
                &mut prefs.desktop_alerts,
                "Show desktop & toast alerts for new incoming pairing requests",
            )
            .changed()
        {
            cmds.push(WorkerCommand::SetDesktopAlerts(prefs.desktop_alerts));
            save_now = true;
        }

        ui.add_space(SPACE_XS);
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::secondary_text(palette, "Visible Poll Interval:"));
            let r1 = ui.add(
                Slider::new(&mut prefs.poll_ms_visible, MIN_POLL_MS_VISIBLE..=10_000)
                    .step_by(250.0)
                    .suffix(" ms"),
            );
            if r1.drag_stopped() || (r1.changed() && !r1.dragged()) {
                if window_visible {
                    cmds.push(WorkerCommand::SetPollInterval(
                        prefs.visible_poll_interval(),
                    ));
                }
                save_now = true;
            }

            ui.add_space(SPACE_SM);
            ui.label(theme::secondary_text(palette, "Tray Hidden Poll Interval:"));
            let r2 = ui.add(
                Slider::new(&mut prefs.poll_ms_hidden, MIN_POLL_MS_HIDDEN..=30_000)
                    .step_by(500.0)
                    .suffix(" ms"),
            );
            if r2.drag_stopped() || (r2.changed() && !r2.dragged()) {
                if !window_visible {
                    cmds.push(WorkerCommand::SetPollInterval(prefs.hidden_poll_interval()));
                }
                save_now = true;
            }
        });

        ui.horizontal(|ui| {
            ui.label(theme::secondary_text(palette, "Touchpad Sensitivity:"));
            let r3 = ui.add(
                Slider::new(
                    &mut prefs.touchpad_sensitivity,
                    MIN_TOUCHPAD_SENSITIVITY..=MAX_TOUCHPAD_SENSITIVITY,
                )
                .step_by(0.05)
                .suffix("x"),
            );
            if r3.drag_stopped() || (r3.changed() && !r3.dragged()) {
                save_now = true;
            }
        });
    });

    if save_now {
        if let Err(err) = prefs.save(data_dir) {
            toasts.error(format!("Cannot save gui.toml: {err}"));
        }
    }
}

fn show_service_firewall_card(
    ui: &mut Ui,
    palette: &Palette,
    view_state: &mut SettingsViewState,
    cmds: &mut Vec<WorkerCommand>,
    toasts: &mut ToastManager,
) {
    widgets::show_card(ui, |ui| {
        widgets::card_header(
            ui,
            "Background Logon Autostart & Firewall",
            Some("Per-user Task Scheduler logon task (Windows) or systemd user unit (Linux)"),
            |ui| {
                if ui.button("Refresh Status").clicked() {
                    cmds.push(WorkerCommand::QueryService);
                }
            },
        );
        ui.add_space(SPACE_SM);

        ui.horizontal_wrapped(|ui| {
            match view_state.service_info.status {
                Some(st) => {
                    widgets::status_pill(
                        ui,
                        if st.installed {
                            "Autostart Installed"
                        } else {
                            "Autostart Not Installed"
                        },
                        if st.installed {
                            Tone::Success
                        } else {
                            Tone::Neutral
                        },
                    );
                    widgets::status_pill(
                        ui,
                        if st.running {
                            "Service Daemon Running"
                        } else {
                            "Service Daemon Stopped"
                        },
                        if st.running {
                            Tone::Success
                        } else {
                            Tone::Neutral
                        },
                    );
                }
                None => {
                    widgets::status_pill(ui, "Querying Service...", Tone::Neutral);
                }
            }

            if let Some(present) = view_state.service_info.firewall_present {
                widgets::status_pill(
                    ui,
                    if present {
                        "Firewall Rules Present"
                    } else {
                        "Firewall Rules Not Detected"
                    },
                    if present {
                        Tone::Success
                    } else {
                        Tone::Warning
                    },
                );
            }
        });

        if let Some(err) = &view_state.service_info.error {
            ui.add_space(SPACE_XS);
            ui.label(RichText::new(err).size(12.0).color(palette.danger.fg));
        }

        ui.add_space(SPACE_SM);
        ui.horizontal_wrapped(|ui| {
            if widgets::primary_button(ui, "Install Logon Autostart").clicked() {
                cmds.push(WorkerCommand::InstallService);
            }
            if widgets::danger_button(ui, "Remove Logon Autostart").clicked() {
                cmds.push(WorkerCommand::UninstallService);
            }
            if !view_state.service_info.firewall_commands.is_empty()
                && ui.button("Copy Elevated Firewall Commands").clicked()
            {
                ui.ctx()
                    .copy_text(view_state.service_info.firewall_commands.clone());
                toasts.success("Copied firewall setup commands to clipboard.");
            }
        });

        if !view_state.service_info.firewall_commands.is_empty() {
            ui.add_space(SPACE_XS);
            Frame::new()
                .fill(palette.bg_input)
                .stroke(Stroke::new(1.0, palette.border_subtle))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(theme::mono_text(
                        palette,
                        &view_state.service_info.firewall_commands,
                    ));
                });
        }
    });
}

fn show_updater_card(
    ui: &mut Ui,
    palette: &Palette,
    view_state: &mut SettingsViewState,
    cmds: &mut Vec<WorkerCommand>,
) {
    widgets::show_card(ui, |ui| {
        widgets::card_header(
            ui,
            "Verified Software Updater",
            Some("Checks GitHub Releases and verifies SHA-256 + Windows Authenticode signatures before atomic replace"),
            |ui| {
                widgets::status_pill(
                    ui,
                    &format!("Installed v{}", env!("CARGO_PKG_VERSION")),
                    Tone::Info,
                );
            },
        );
        ui.add_space(SPACE_SM);

        ui.horizontal_wrapped(|ui| {
            let check_label = if view_state.checking_updates {
                "Checking GitHub Releases..."
            } else {
                "Check for Updates"
            };
            if ui
                .add_enabled(!view_state.checking_updates, egui::Button::new(check_label))
                .clicked()
            {
                view_state.checking_updates = true;
                cmds.push(WorkerCommand::CheckUpdates);
            }

            if let Some(Ok(check)) = &view_state.last_update_check {
                if check.update_available() {
                    widgets::status_pill(
                        ui,
                        &format!("Update Available: v{} ({})", check.latest, check.asset),
                        Tone::Warning,
                    );
                    let apply_label = if view_state.applying_update {
                        "Downloading & Verifying..."
                    } else {
                        "Download, Verify & Install Update"
                    };
                    if ui
                        .add_enabled(
                            !view_state.applying_update,
                            egui::Button::new(
                                RichText::new(apply_label).strong().color(palette.on_accent),
                            )
                            .fill(palette.accent_button_fill),
                        )
                        .clicked()
                    {
                        view_state.applying_update = true;
                        cmds.push(WorkerCommand::ApplyUpdate);
                    }
                } else {
                    widgets::status_pill(
                        ui,
                        &format!("Up to Date (v{})", check.current),
                        Tone::Success,
                    );
                }
            } else if let Some(Err(err)) = &view_state.last_update_check {
                ui.label(RichText::new(err).color(palette.danger.fg));
            }
        });

        if let Some(applied_res) = &view_state.last_update_applied {
            ui.add_space(SPACE_XS);
            match applied_res {
                Ok(applied) => {
                    ui.label(
                        RichText::new(format!("Installed: {applied}")).color(palette.success.fg),
                    );
                }
                Err(err) => {
                    ui.label(
                        RichText::new(format!("Install error: {err}")).color(palette.danger.fg),
                    );
                }
            }
        }
    });
}
