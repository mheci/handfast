//! View 8: Host Configuration, GUI & Tray Preferences, Autostart, Firewall,
//! Software Updater, Redacted Diagnostics, and Live Daemon Logs.

use std::path::PathBuf;
use std::time::Duration;

use rune::{col, row, text, El, ScrollSpec, TextEdit, Tx};
use rune_kit::{
    glyphs, Button, ButtonVariant, ControlSize, CopyButton, CopyButtonState, Kit, SegmentedControl,
    Slider, Switch, TextInput,
};

use crate::control::{DaemonConfigSnapshot, RunCommandEntry, SaveConfigRequest};
use crate::doctor::{CheckStatus, DoctorReport};
use crate::gui::log_viewer::LogViewer;
use crate::gui::theme::{self, Tone, CARD_RADIUS, CONTROL_RADIUS, SPACE_MD, SPACE_SM, SPACE_XS};
use crate::gui::widgets;
use crate::gui::worker::{ServiceInfo, WorkerCommand};
use crate::gui::HandfastApp;
use crate::prefs::{
    ThemeMode, MAX_TOUCHPAD_SENSITIVITY, MIN_POLL_MS_HIDDEN, MIN_POLL_MS_VISIBLE,
    MIN_TOUCHPAD_SENSITIVITY,
};
use crate::update::{self, Applied, Check};

use super::running_snapshot;

/// Practical UI upper bound for visible poll slider (`10s`).
const UI_MAX_POLL_VISIBLE_MS: f32 = 10_000.0;
/// Practical UI upper bound for hidden/tray poll slider (`30s`).
const UI_MAX_POLL_HIDDEN_MS: f32 = 30_000.0;

/// Editable Rune `TextEdit` row for one `[runcommand]` entry in [`ConfigDraft`].
#[derive(Debug, Default, Clone)]
pub struct RunCommandEditRow {
    /// Command key editor.
    pub key_edit: TextEdit,
    /// Human-readable display name editor.
    pub name_edit: TextEdit,
    /// Direct executable + arguments editor.
    pub command_edit: TextEdit,
}

impl RunCommandEditRow {
    /// Create a row editor initialized from `entry`.
    #[must_use]
    pub fn from_entry(entry: &RunCommandEntry) -> Self {
        Self {
            key_edit: TextEdit::new(entry.key.clone()),
            name_edit: TextEdit::new(entry.name.clone()),
            command_edit: TextEdit::new(entry.command.clone()),
        }
    }

    /// Convert current `TextEdit` buffers back into a [`RunCommandEntry`].
    #[must_use]
    pub fn to_entry(&self) -> RunCommandEntry {
        RunCommandEntry {
            key: self.key_edit.text.trim().to_string(),
            name: self.name_edit.text.trim().to_string(),
            command: self.command_edit.text.trim().to_string(),
        }
    }
}

/// Editable draft mirroring [`DaemonConfigSnapshot`] so background polls never
/// overwrite unsaved user edits (`dirty` stays `true` until `ConfigSaved`).
#[derive(Debug, Default, Clone)]
pub struct ConfigDraft {
    /// Whether this draft has been hydrated from at least one daemon snapshot.
    pub loaded: bool,
    /// Whether the user has unsaved edits in the form.
    pub dirty: bool,
    /// Custom device name (`""` uses OS hostname).
    pub device_name: String,
    /// Rune `TextEdit` backing `device_name`.
    pub device_name_edit: TextEdit,
    /// Custom incoming downloads directory (`""` uses OS default).
    pub incoming_dir: String,
    /// Rune `TextEdit` backing `incoming_dir`.
    pub incoming_dir_edit: TextEdit,
    /// Allowlisted `[runcommand]` rows.
    pub run_commands: Vec<RunCommandEntry>,
    /// Rune `TextEdit` rows backing `run_commands`.
    pub run_command_edits: Vec<RunCommandEditRow>,
    /// Draft key for adding a new `[runcommand]` row.
    pub new_cmd_key_edit: TextEdit,
    /// Draft display name for a new `[runcommand]` row.
    pub new_cmd_name_edit: TextEdit,
    /// Draft executable command string for a new `[runcommand]` row.
    pub new_cmd_command_edit: TextEdit,
    /// Allowlisted `[sendnotifications]` desktop app names.
    pub send_notifications_apps: Vec<String>,
    /// Draft app name to append to `[sendnotifications]`.
    pub new_notif_app_edit: TextEdit,
    /// Local vCard directory for `[contacts]`.
    pub contacts_directory: String,
    /// Rune `TextEdit` backing `contacts_directory`.
    pub contacts_directory_edit: TextEdit,
    /// Linux ModemManager (`[mmtelephony]`) enable toggle.
    pub mmtelephony_enabled: bool,
}

impl ConfigDraft {
    /// Hydrate this draft from `cfg` only when not yet loaded or when clean (`!dirty`).
    pub fn sync_if_clean(&mut self, cfg: &DaemonConfigSnapshot) {
        if !self.loaded || !self.dirty {
            self.load_from(cfg);
        }
    }

    /// Hydrate this draft from `cfg` (resets `dirty = false` and syncs all `TextEdit` fields).
    pub fn load_from(&mut self, cfg: &DaemonConfigSnapshot) {
        self.loaded = true;
        self.dirty = false;
        self.device_name = cfg.configured_device_name.clone().unwrap_or_default();
        self.device_name_edit = TextEdit::new(self.device_name.clone());

        self.incoming_dir = cfg
            .configured_incoming_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        self.incoming_dir_edit = TextEdit::new(self.incoming_dir.clone());

        self.run_commands = cfg.run_commands.clone();
        self.run_command_edits = self
            .run_commands
            .iter()
            .map(RunCommandEditRow::from_entry)
            .collect();

        self.send_notifications_apps = cfg.send_notifications_apps.clone();

        self.contacts_directory = cfg
            .contacts_directory
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        self.contacts_directory_edit = TextEdit::new(self.contacts_directory.clone());

        self.mmtelephony_enabled = cfg.mmtelephony_enabled;
    }

    /// Sync string fields from their corresponding `TextEdit` buffers and mark `dirty = true`.
    pub fn mark_edited_from_inputs(&mut self) {
        self.device_name = self.device_name_edit.text.clone();
        self.incoming_dir = self.incoming_dir_edit.text.clone();
        self.contacts_directory = self.contacts_directory_edit.text.clone();
        if self.run_command_edits.len() == self.run_commands.len() {
            self.run_commands = self
                .run_command_edits
                .iter()
                .map(RunCommandEditRow::to_entry)
                .collect();
        }
        self.dirty = true;
    }

    /// Set `incoming_dir` from a native folder picker and mark `dirty = true`.
    pub fn set_incoming_dir_path(&mut self, path: PathBuf) {
        let display = path.display().to_string();
        self.incoming_dir = display.clone();
        self.incoming_dir_edit = TextEdit::new(display);
        self.dirty = true;
    }

    /// Set `contacts_directory` from a native folder picker (or empty to clear) and mark `dirty = true`.
    pub fn set_contacts_dir_path(&mut self, path: Option<PathBuf>) {
        let display = path.map(|p| p.display().to_string()).unwrap_or_default();
        self.contacts_directory = display.clone();
        self.contacts_directory_edit = TextEdit::new(display);
        self.dirty = true;
    }

    /// Set `new_cmd_command_edit` (and default key/name if blank) from an executable picker.
    pub fn set_picked_executable(&mut self, exe_path: PathBuf) {
        let formatted = exe_path.display().to_string();
        let cmd_str = if formatted.contains(' ') {
            format!("\"{formatted}\"")
        } else {
            formatted
        };
        self.new_cmd_command_edit = TextEdit::new(cmd_str);
        if self.new_cmd_key_edit.text.trim().is_empty() {
            if let Some(stem) = exe_path.file_stem() {
                self.new_cmd_key_edit = TextEdit::new(stem.to_string_lossy().to_ascii_lowercase());
            }
        }
        if self.new_cmd_name_edit.text.trim().is_empty() {
            if let Some(stem) = exe_path.file_stem() {
                self.new_cmd_name_edit = TextEdit::new(stem.to_string_lossy().into_owned());
            }
        }
        self.dirty = true;
    }

    /// Append the staged `[runcommand]` entry if key, name, and command are all non-empty.
    pub fn commit_new_run_command(&mut self) -> Result<(), &'static str> {
        let key = self.new_cmd_key_edit.text.trim().to_string();
        let name = self.new_cmd_name_edit.text.trim().to_string();
        let command = self.new_cmd_command_edit.text.trim().to_string();
        if key.is_empty() || name.is_empty() || command.is_empty() {
            return Err("Enter a key, display name, and executable command before adding.");
        }
        if self
            .run_command_edits
            .iter()
            .any(|r| r.key_edit.text.trim().eq_ignore_ascii_case(&key))
        {
            return Err("A RunCommand entry with that key already exists.");
        }
        let entry = RunCommandEntry { key, name, command };
        self.run_command_edits
            .push(RunCommandEditRow::from_entry(&entry));
        self.run_commands.push(entry);
        self.new_cmd_key_edit = TextEdit::default();
        self.new_cmd_name_edit = TextEdit::default();
        self.new_cmd_command_edit = TextEdit::default();
        self.dirty = true;
        Ok(())
    }

    /// Remove `[runcommand]` row at `index` and mark `dirty = true`.
    pub fn remove_run_command(&mut self, index: usize) {
        if index < self.run_command_edits.len() {
            self.run_command_edits.remove(index);
        }
        if index < self.run_commands.len() {
            self.run_commands.remove(index);
        }
        self.dirty = true;
    }

    /// Append a case-insensitively deduplicated desktop app name to `[sendnotifications]`.
    pub fn add_notification_app(&mut self) -> bool {
        let candidate = self.new_notif_app_edit.text.trim().to_string();
        if candidate.is_empty() {
            return false;
        }
        let exists = self
            .send_notifications_apps
            .iter()
            .any(|a| a.eq_ignore_ascii_case(&candidate));
        self.new_notif_app_edit = TextEdit::default();
        if exists {
            return false;
        }
        self.send_notifications_apps.push(candidate);
        self.dirty = true;
        true
    }

    /// Remove an allowlisted notification app at `index`.
    pub fn remove_notification_app(&mut self, index: usize) {
        if index < self.send_notifications_apps.len() {
            self.send_notifications_apps.remove(index);
            self.dirty = true;
        }
    }

    /// Build a [`SaveConfigRequest`] from the current form values.
    #[must_use]
    pub fn to_save_request(&self) -> SaveConfigRequest {
        let dev_raw = if !self.device_name_edit.text.is_empty() || self.device_name.is_empty() {
            self.device_name_edit.text.trim()
        } else {
            self.device_name.trim()
        };
        let inc_raw = if !self.incoming_dir_edit.text.is_empty() || self.incoming_dir.is_empty() {
            self.incoming_dir_edit.text.trim()
        } else {
            self.incoming_dir.trim()
        };
        let contacts_raw = if !self.contacts_directory_edit.text.is_empty()
            || self.contacts_directory.is_empty()
        {
            self.contacts_directory_edit.text.trim()
        } else {
            self.contacts_directory.trim()
        };

        let commands = if self.run_command_edits.len() == self.run_commands.len()
            && !self.run_command_edits.is_empty()
        {
            self.run_command_edits
                .iter()
                .map(RunCommandEditRow::to_entry)
                .collect()
        } else {
            self.run_commands.clone()
        };

        SaveConfigRequest {
            device_name: (!dev_raw.is_empty()).then(|| dev_raw.to_string()),
            incoming_dir: (!inc_raw.is_empty()).then(|| PathBuf::from(inc_raw)),
            run_commands: commands,
            send_notifications_apps: self.send_notifications_apps.clone(),
            contacts_directory: (!contacts_raw.is_empty()).then(|| PathBuf::from(contacts_raw)),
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
    /// Latest service & firewall status snapshot from the worker.
    pub service_info: ServiceInfo,
    /// Copy button feedback state for firewall commands.
    pub copy_firewall_state: CopyButtonState,
    /// Whether a GitHub release check is in flight.
    pub checking_updates: bool,
    /// Whether a release download + verification + replace is in flight.
    pub applying_update: bool,
    /// Latest release check outcome.
    pub last_update_check: Option<Result<Check, String>>,
    /// Latest applied update outcome.
    pub last_update_applied: Option<Result<Applied, String>>,
    /// Whether a background `RunDoctor` diagnostics run is in flight.
    pub running_doctor: bool,
    /// Whether the user clicked `Copy Redacted Diagnostics` and is waiting for `DoctorFinished` to copy to clipboard.
    pub copy_diagnostics_on_finish: bool,
    /// Latest `DoctorReport` and formatted PII-redacted Markdown.
    pub last_doctor: Option<(DoctorReport, String)>,
    /// Copy button feedback state for redacted diagnostics Markdown.
    pub copy_diagnostics_state: CopyButtonState,
}

impl SettingsViewState {
    /// Advance transient `CopyButtonState` timers.
    pub fn poll_clock(&mut self, clock_secs: f64) -> bool {
        let a = self.copy_firewall_state.poll(clock_secs);
        let b = self.copy_diagnostics_state.poll(clock_secs);
        a || b
    }
}

/// Render View 8.
#[must_use]
pub fn view(app: &HandfastApp, k: &Kit, _overlays: &mut Vec<El>) -> El {
    let mut stack = col().w_full().gap(SPACE_MD);

    if app.settings_view.restart_required {
        let restart_btn = Button::new("Restart Daemon Now")
            .variant(ButtonVariant::Warning)
            .control_size(ControlSize::Regular)
            .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
                s.settings_view.restart_required = false;
                s.send(WorkerCommand::Restart);
            })
            .build(k)
            .key("settings-restart-required-btn");
        stack = stack.child(widgets::tinted_callout(
            k,
            Tone::Warning,
            "Daemon Restart Recommended",
            "Device identity or incoming downloads folder changes were saved to plugins.toml and will take effect after restarting the daemon.",
            Some(restart_btn),
        ));
    }

    stack = stack
        .child(render_daemon_config_card(app, k))
        .child(render_gui_prefs_card(app, k))
        .child(render_service_and_firewall_card(app, k))
        .child(render_updater_card(app, k))
        .child(render_doctor_card(app, k));

    if app.prefs.advanced_mode {
        stack = stack.child(LogViewer::view(app, k));
    } else {
        let enable_logs_btn = Button::new("Enable Advanced Logs")
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Regular)
            .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
                s.toggle_advanced_mode();
            })
            .build(k)
            .key("settings-enable-advanced-logs");

        stack = stack.child(widgets::section_card(
            k,
            "Live Daemon Logs",
            Some("Bounded 64 KiB / 400-line tail viewer for handfast.log"),
            Some(enable_logs_btn),
            text("Enable Advanced mode to inspect live daemon logs, raw cryptographic fingerprints, wire packet schemas, and custom polling intervals.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap(),
        ));
    }

    stack
}

fn render_daemon_config_card(app: &HandfastApp, k: &Kit) -> El {
    let Some(snapshot) = running_snapshot(&app.state) else {
        let start_btn = Button::new("Start Daemon")
            .variant(ButtonVariant::Submit)
            .control_size(ControlSize::Regular)
            .on_press(|s: &mut HandfastApp, _tx: &mut Tx| s.send(WorkerCommand::Start))
            .build(k)
            .key("settings-cfg-start-daemon");
        return widgets::section_card(
            k,
            "Daemon & Feature Configuration (plugins.toml)",
            Some("Identity, incoming downloads path, RunCommand allowlist, and vCard contacts directory"),
            Some(start_btn),
            text("Start the background daemon to load, validate, and apply live plugins.toml configuration changes.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap(),
        );
    };

    let draft = &app.settings_view.draft;
    let mut header_actions = row().gap(SPACE_XS).center_y().flex_wrap();
    if draft.dirty {
        header_actions =
            header_actions.child(widgets::status_pill(k, "Unsaved Changes", Tone::Warning));
    }

    let snap_cfg = snapshot.config.clone();
    let revert_btn = Button::new("Revert")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .disabled(!draft.dirty)
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            s.settings_view.draft.load_from(&snap_cfg);
        })
        .build(k)
        .key("settings-cfg-revert");

    let save_btn = Button::new("Save & Apply")
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Regular)
        .disabled(!draft.dirty)
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            let config = s.settings_view.draft.to_save_request();
            s.send(WorkerCommand::SaveConfig { config });
        })
        .build(k)
        .key("settings-cfg-save");

    header_actions = header_actions.child(revert_btn).child(save_btn);

    let name_field = labeled_control_row(
        k,
        "Advertised Device Name",
        "Shown to phones during LAN discovery (leave blank to use OS hostname)",
        TextInput::new(&draft.device_name_edit)
            .label("Advertised desktop device name")
            .placeholder("OS hostname (default)")
            .width(None)
            .on_edit(|s: &mut HandfastApp| &mut s.settings_view.draft.device_name_edit)
            .on_change(|s: &mut HandfastApp, _tx: &mut Tx| {
                s.settings_view.draft.mark_edited_from_inputs();
            })
            .build(k),
    );

    let incoming_row = row()
        .w_full()
        .gap(SPACE_XS)
        .center_y()
        .flex_wrap()
        .child(
            col().grow(1.0).min_w(220.0).child(
                TextInput::new(&draft.incoming_dir_edit)
                    .label("Incoming downloads directory")
                    .placeholder("Default ~/Downloads/Handfast")
                    .width(None)
                    .on_edit(|s: &mut HandfastApp| &mut s.settings_view.draft.incoming_dir_edit)
                    .on_change(|s: &mut HandfastApp, _tx: &mut Tx| {
                        s.settings_view.draft.mark_edited_from_inputs();
                    })
                    .build(k),
            ),
        )
        .child(
            Button::new("Browse DownloadsÃ¢â‚¬Â¦")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .icon(&glyphs::FOLDER_OPEN)
                .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
                    s.pick_settings_folder(false, tx);
                })
                .build(k)
                .key("settings-pick-incoming-dir"),
        )
        .child(
            Button::new("Open Downloads")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
                    s.open_incoming_folder(tx);
                })
                .build(k)
                .key("settings-open-incoming-dir"),
        );

    let contacts_row = row()
        .w_full()
        .gap(SPACE_XS)
        .center_y()
        .flex_wrap()
        .child(
            col().grow(1.0).min_w(220.0).child(
                TextInput::new(&draft.contacts_directory_edit)
                    .label("Contacts vCard directory")
                    .placeholder("Optional local .vcf folder for [contacts] exportÃ¢â‚¬Â¦")
                    .width(None)
                    .on_edit(|s: &mut HandfastApp| {
                        &mut s.settings_view.draft.contacts_directory_edit
                    })
                    .on_change(|s: &mut HandfastApp, _tx: &mut Tx| {
                        s.settings_view.draft.mark_edited_from_inputs();
                    })
                    .build(k),
            ),
        )
        .child(
            Button::new("Browse vCard FolderÃ¢â‚¬Â¦")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .icon(&glyphs::FOLDER_OPEN)
                .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
                    s.pick_settings_folder(true, tx);
                })
                .build(k)
                .key("settings-pick-contacts-dir"),
        )
        .child(
            Button::new("Clear vCard Path")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .disabled(draft.contacts_directory_edit.text.trim().is_empty())
                .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
                    s.settings_view.draft.set_contacts_dir_path(None);
                })
                .build(k)
                .key("settings-clear-contacts-dir"),
        );

    let mm_switch = setting_toggle_row(
        k,
        "settings-mmtelephony-sw",
        "Linux ModemManager Telephony ([mmtelephony])",
        "Forward cellular modem call & SMS state over D-Bus on Linux laptops with WWAN modems",
        draft.mmtelephony_enabled,
        |s: &mut HandfastApp| {
            s.settings_view.draft.mmtelephony_enabled = !s.settings_view.draft.mmtelephony_enabled;
            s.settings_view.draft.dirty = true;
        },
    );

    let run_cmds_block = render_run_commands_editor(k, draft);
    let send_notifs_block = render_send_notifications_editor(k, draft);

    let body = col()
        .w_full()
        .gap(SPACE_MD)
        .child(name_field)
        .child(labeled_control_row(
            k,
            "Incoming Downloads Folder",
            "Destination directory for received files and downloaded MMS attachments",
            incoming_row,
        ))
        .child(labeled_control_row(
            k,
            "Contacts vCard Directory ([contacts])",
            "Local folder of .vcf files exposed when peers request desktop contacts",
            contacts_row,
        ))
        .child(mm_switch)
        .child(run_cmds_block)
        .child(send_notifs_block);

    widgets::section_card(
        k,
        "Daemon & Feature Configuration (plugins.toml)",
        Some(&format!(
            "Config path: {}",
            snapshot.config.config_file.display()
        )),
        Some(header_actions),
        body,
    )
}

fn render_run_commands_editor(k: &Kit, draft: &ConfigDraft) -> El {
    let mut rows = col().w_full().gap(SPACE_XS);
    for (idx, row_edit) in draft.run_command_edits.iter().enumerate() {
        let key_in = TextInput::new(&row_edit.key_edit)
            .label(format!("RunCommand #{idx} key"))
            .placeholder("key")
            .width(None)
            .on_edit_opt(move |s: &mut HandfastApp| {
                s.settings_view
                    .draft
                    .run_command_edits
                    .get_mut(idx)
                    .map(|r| &mut r.key_edit)
            })
            .on_change(|s: &mut HandfastApp, _tx: &mut Tx| {
                s.settings_view.draft.mark_edited_from_inputs();
            })
            .build(k);

        let name_in = TextInput::new(&row_edit.name_edit)
            .label(format!("RunCommand #{idx} display name"))
            .placeholder("Display Name")
            .width(None)
            .on_edit_opt(move |s: &mut HandfastApp| {
                s.settings_view
                    .draft
                    .run_command_edits
                    .get_mut(idx)
                    .map(|r| &mut r.name_edit)
            })
            .on_change(|s: &mut HandfastApp, _tx: &mut Tx| {
                s.settings_view.draft.mark_edited_from_inputs();
            })
            .build(k);

        let cmd_in = TextInput::new(&row_edit.command_edit)
            .label(format!("RunCommand #{idx} executable command"))
            .placeholder("Executable + arguments")
            .width(None)
            .on_edit_opt(move |s: &mut HandfastApp| {
                s.settings_view
                    .draft
                    .run_command_edits
                    .get_mut(idx)
                    .map(|r| &mut r.command_edit)
            })
            .on_change(|s: &mut HandfastApp, _tx: &mut Tx| {
                s.settings_view.draft.mark_edited_from_inputs();
            })
            .build(k);

        let remove_btn = Button::new("Remove")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Regular)
            .help(format!("Remove command {}", row_edit.name_edit.text))
            .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                s.settings_view.draft.remove_run_command(idx);
            })
            .build(k)
            .key(format!("settings-rm-runcmd-{idx}"));

        rows = rows.child(
            row()
                .w_full()
                .gap(SPACE_XS)
                .center_y()
                .flex_wrap()
                .child(col().w(120.0).child(key_in))
                .child(col().grow(1.0).min_w(150.0).child(name_in))
                .child(col().grow(2.0).min_w(200.0).child(cmd_in))
                .child(remove_btn),
        );
    }

    let add_bar = row()
        .w_full()
        .gap(SPACE_XS)
        .center_y()
        .flex_wrap()
        .child(
            col().w(120.0).child(
                TextInput::new(&draft.new_cmd_key_edit)
                    .label("New RunCommand key")
                    .placeholder("New keyÃ¢â‚¬Â¦")
                    .width(None)
                    .on_edit(|s: &mut HandfastApp| &mut s.settings_view.draft.new_cmd_key_edit)
                    .build(k),
            ),
        )
        .child(
            col().grow(1.0).min_w(150.0).child(
                TextInput::new(&draft.new_cmd_name_edit)
                    .label("New RunCommand display name")
                    .placeholder("Display nameÃ¢â‚¬Â¦")
                    .width(None)
                    .on_edit(|s: &mut HandfastApp| &mut s.settings_view.draft.new_cmd_name_edit)
                    .build(k),
            ),
        )
        .child(
            col().grow(2.0).min_w(200.0).child(
                TextInput::new(&draft.new_cmd_command_edit)
                    .label("New RunCommand executable and args")
                    .placeholder("Direct executable + args (no shell)Ã¢â‚¬Â¦")
                    .width(None)
                    .on_edit(|s: &mut HandfastApp| &mut s.settings_view.draft.new_cmd_command_edit)
                    .build(k),
            ),
        )
        .child(
            Button::new("Pick ExeÃ¢â‚¬Â¦")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
                    s.pick_run_command_executable(tx);
                })
                .build(k)
                .key("settings-pick-runcmd-exe"),
        )
        .child(
            Button::new("Add Command")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
                    if let Err(msg) = s.settings_view.draft.commit_new_run_command() {
                        s.toasts.warning(msg);
                    }
                })
                .build(k)
                .key("settings-add-runcmd"),
        );

    labeled_control_row(
        k,
        "Host RunCommand Allowlist ([runcommand])",
        "Commands exposed to paired phones (executed directly via argv tokenization, never /bin/sh)",
        col().w_full().gap(SPACE_XS).child(rows).child(add_bar),
    )
}

fn render_send_notifications_editor(k: &Kit, draft: &ConfigDraft) -> El {
    let mut chips = row().w_full().gap(SPACE_XS).center_y().flex_wrap();
    if draft.send_notifications_apps.is_empty() {
        chips = chips.child(
            text("No desktop apps allowlisted yet (forwarding paused until at least one app is added).")
                .font(k.ty.text_xsmall)
                .color(k.c.text_muted)
                .wrap(),
        );
    } else {
        for (idx, app_name) in draft.send_notifications_apps.iter().enumerate() {
            chips = chips.child(
                Button::new(format!("Remove {app_name}"))
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Regular)
                    .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                        s.settings_view.draft.remove_notification_app(idx);
                    })
                    .build(k)
                    .key(format!("settings-rm-notif-app-{idx}")),
            );
        }
    }

    let add_row = row()
        .w_full()
        .gap(SPACE_XS)
        .center_y()
        .flex_wrap()
        .child(
            col().grow(1.0).min_w(200.0).child(
                TextInput::new(&draft.new_notif_app_edit)
                    .label("Desktop app name to allowlist for notification forwarding")
                    .placeholder("Add desktop app name (e.g. Firefox, Slack, Thunderbird)Ã¢â‚¬Â¦")
                    .width(None)
                    .on_edit(|s: &mut HandfastApp| &mut s.settings_view.draft.new_notif_app_edit)
                    .on_submit(|s: &mut HandfastApp, _tx: &mut Tx| {
                        let _ = s.settings_view.draft.add_notification_app();
                    })
                    .build(k),
            ),
        )
        .child(
            Button::new("Allowlist App")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
                    let _ = s.settings_view.draft.add_notification_app();
                })
                .build(k)
                .key("settings-add-notif-app"),
        );

    labeled_control_row(
        k,
        "Desktop Notification Forwarding ([sendnotifications])",
        "Explicitly allowlisted desktop applications forwarded to paired phones",
        col().w_full().gap(SPACE_XS).child(chips).child(add_row),
    )
}

fn render_gui_prefs_card(app: &HandfastApp, k: &Kit) -> El {
    let p = &app.prefs;
    let theme_idx = match p.theme {
        ThemeMode::Dark => 0,
        ThemeMode::Light => 1,
        ThemeMode::System => 2,
    };
    let theme_seg = SegmentedControl::new(
        &["Enterprise Dark", "Enterprise Light", "Follow System"],
        Some(theme_idx),
    )
    .key("settings-theme-seg")
    .label("Application appearance theme")
    .fit()
    .on_pick(|s: &mut HandfastApp, idx: usize, tx: &mut Tx| {
        let mode = match idx {
            0 => ThemeMode::Dark,
            1 => ThemeMode::Light,
            _ => ThemeMode::System,
        };
        s.set_theme(mode, tx);
    })
    .build(k);

    let open_data_btn = Button::new("Open Data Folder")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .icon(&glyphs::FOLDER_OPEN)
        .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
            s.open_data_folder(tx);
        })
        .build(k)
        .key("settings-open-data-folder");

    let sens = p
        .touchpad_sensitivity
        .clamp(MIN_TOUCHPAD_SENSITIVITY, MAX_TOUCHPAD_SENSITIVITY);
    let sens_slider = Slider::new("settings-touchpad-sens", sens)
        .range(MIN_TOUCHPAD_SENSITIVITY..=MAX_TOUCHPAD_SENSITIVITY)
        .step(0.1)
        .label("Virtual touchpad pointer sensitivity")
        .hide_label()
        .value_text(format!("{sens:.1}x"))
        .fill()
        .on_change(|s: &mut HandfastApp, val: f32, done: bool| {
            s.prefs.touchpad_sensitivity = ((val * 10.0).round() / 10.0)
                .clamp(MIN_TOUCHPAD_SENSITIVITY, MAX_TOUCHPAD_SENSITIVITY);
            if done {
                s.save_prefs();
            }
        })
        .build(k);

    let mut body = col()
        .w_full()
        .gap(SPACE_SM)
        .child(labeled_control_row(
            k,
            "Theme Appearance",
            "OKLab flame dark obsidian, light alabaster, or automatic desktop portal scheme",
            row().w_full().center_y().flex_wrap().child(theme_seg),
        ))
        .child(setting_toggle_row(
            k,
            "prefs-close-to-tray",
            "Close Window to System Tray",
            "Keep Handfast running in the StatusNotifierItem tray when closing the window",
            p.close_to_tray,
            |s: &mut HandfastApp| {
                s.prefs.close_to_tray = !s.prefs.close_to_tray;
                s.save_prefs();
            },
        ))
        .child(setting_toggle_row(
            k,
            "prefs-start-minimized",
            "Start Minimized in System Tray",
            "Launch directly into the system tray when a tray host is available",
            p.start_minimized,
            |s: &mut HandfastApp| {
                s.prefs.start_minimized = !s.prefs.start_minimized;
                s.save_prefs();
            },
        ))
        .child(setting_toggle_row(
            k,
            "prefs-desktop-alerts",
            "Desktop Pairing & Alert Notifications",
            "Emit desktop notifications when new SAS pairing requests arrive",
            p.desktop_alerts,
            |s: &mut HandfastApp| {
                s.prefs.desktop_alerts = !s.prefs.desktop_alerts;
                s.send(WorkerCommand::SetDesktopAlerts(s.prefs.desktop_alerts));
                s.save_prefs();
            },
        ))
        .child(setting_toggle_row(
            k,
            "prefs-advanced-mode",
            "Advanced Mode",
            "Show raw Device IDs, TLS SHA-256 fingerprints, OS adapter coverage, wire packets, and live logs",
            p.advanced_mode,
            |s: &mut HandfastApp| {
                s.toggle_advanced_mode();
            },
        ))
        .child(labeled_control_row(
            k,
            &format!("Touchpad Pointer Sensitivity ({sens:.1}x)"),
            "Multiplier applied to Remote Input virtual touchpad drags",
            sens_slider,
        ));

    if p.advanced_mode {
        let vis_ms =
            (p.poll_ms_visible as f32).clamp(MIN_POLL_MS_VISIBLE as f32, UI_MAX_POLL_VISIBLE_MS);
        let vis_slider = Slider::new("prefs-poll-visible", vis_ms)
            .range((MIN_POLL_MS_VISIBLE as f32)..=UI_MAX_POLL_VISIBLE_MS)
            .step(250.0)
            .label("Visible status poll interval in milliseconds")
            .hide_label()
            .value_text(format!("{} ms", p.poll_ms_visible))
            .fill()
            .on_change(|s: &mut HandfastApp, val: f32, done: bool| {
                s.prefs.poll_ms_visible = (val.round() as u64).max(MIN_POLL_MS_VISIBLE);
                if done {
                    s.save_prefs();
                    if s.window_visible {
                        s.send(WorkerCommand::SetPollInterval(Duration::from_millis(
                            s.prefs.poll_ms_visible,
                        )));
                    }
                }
            })
            .build(k);

        let hid_ms =
            (p.poll_ms_hidden as f32).clamp(MIN_POLL_MS_HIDDEN as f32, UI_MAX_POLL_HIDDEN_MS);
        let hid_slider = Slider::new("prefs-poll-hidden", hid_ms)
            .range((MIN_POLL_MS_HIDDEN as f32)..=UI_MAX_POLL_HIDDEN_MS)
            .step(500.0)
            .label("Hidden tray status poll interval in milliseconds")
            .hide_label()
            .value_text(format!("{} ms", p.poll_ms_hidden))
            .fill()
            .on_change(|s: &mut HandfastApp, val: f32, done: bool| {
                s.prefs.poll_ms_hidden = (val.round() as u64).max(MIN_POLL_MS_HIDDEN);
                if done {
                    s.save_prefs();
                    if !s.window_visible {
                        s.send(WorkerCommand::SetPollInterval(Duration::from_millis(
                            s.prefs.poll_ms_hidden,
                        )));
                    }
                }
            })
            .build(k);

        body = body
            .child(labeled_control_row(
                k,
                &format!("Visible Base Poll Cadence ({} ms)", p.poll_ms_visible),
                "Adaptive idle backoff scales 1s -> 2.5s -> 4s automatically",
                vis_slider,
            ))
            .child(labeled_control_row(
                k,
                &format!("Hidden Tray Base Poll Cadence ({} ms)", p.poll_ms_hidden),
                "Adaptive idle backoff scales 3s -> 10s -> 15s while minimized to tray",
                hid_slider,
            ));
    }

    widgets::section_card(
        k,
        "Desktop GUI & System Tray Preferences (gui.toml)",
        Some(&format!(
            "Preferences directory: {}",
            app.data_dir.display()
        )),
        Some(open_data_btn),
        body,
    )
}

fn render_service_and_firewall_card(app: &HandfastApp, k: &Kit) -> El {
    let info = &app.settings_view.service_info;
    let (svc_label, svc_tone) = match info.status {
        Some(st) if st.installed => ("systemd Unit Installed", Tone::Success),
        Some(_) => ("Unit Not Installed", Tone::Neutral),
        None => ("Not Queried", Tone::Neutral),
    };
    let (fw_label, fw_tone) = match info.firewall_present {
        Some(true) => ("Ports 1716Ã¢â‚¬â€œ1764 Open", Tone::Success),
        Some(false) => ("Firewall Rules Missing", Tone::Warning),
        None => ("Firewall Unmanaged", Tone::Neutral),
    };

    let badges = row()
        .gap(SPACE_XS)
        .center_y()
        .flex_wrap()
        .child(widgets::status_pill(k, svc_label, svc_tone))
        .child(widgets::status_pill(k, fw_label, fw_tone));

    let refresh_btn = Button::new("Check Service & Firewall")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_REFRESH)
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::QueryService);
        })
        .build(k)
        .key("settings-query-service");

    let install_btn = Button::new("Install User Service")
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Regular)
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::InstallService);
        })
        .build(k)
        .key("settings-install-service");

    let uninstall_btn = Button::new("Remove User Service")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Regular)
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::UninstallService);
        })
        .build(k)
        .key("settings-uninstall-service");

    let mut body = col().w_full().gap(SPACE_SM).child(
        row()
            .w_full()
            .gap(SPACE_SM)
            .center_y()
            .flex_wrap()
            .child(refresh_btn)
            .child(install_btn)
            .child(uninstall_btn),
    );

    if let Some(err) = &info.error {
        body = body.child(widgets::tinted_callout(
            k,
            Tone::Danger,
            "Service Manager Error",
            err,
            None,
        ));
    }

    if !info.firewall_commands.trim().is_empty() {
        let copy_fw = CopyButton::new(info.firewall_commands.clone())
            .bind(
                &app.settings_view.copy_firewall_state,
                |s: &mut HandfastApp| &mut s.settings_view.copy_firewall_state,
            )
            .show_label(true)
            .label("Copy Firewall Commands")
            .copied_label("Copied Commands")
            .control_size(ControlSize::Regular)
            .build(k);

        body = body.child(widgets::code_well(
            k,
            row()
                .w_full()
                .gap(SPACE_SM)
                .center_y()
                .justify_between()
                .flex_wrap()
                .child(
                    text(info.firewall_commands.clone())
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .shrink()
                        .wrap_anywhere()
                        .selectable(true),
                )
                .child(copy_fw),
        ));
    }

    widgets::section_card(
        k,
        "Session Autostart & Linux Firewall",
        Some("Manage ~/.config/systemd/user/handfast.service and UDP/TCP 1716Ã¢â‚¬â€œ1764 rules"),
        Some(badges),
        body,
    )
}

fn render_updater_card(app: &HandfastApp, k: &Kit) -> El {
    let sv = &app.settings_view;
    let ver_pill = widgets::status_pill(
        k,
        format!("Installed v{}", update::current_version()),
        Tone::Neutral,
    );

    let can_apply = matches!(
        &sv.last_update_check,
        Some(Ok(chk)) if chk.update_available() && chk.asset_available
    ) && !sv.applying_update;

    let check_btn = Button::new(if sv.checking_updates {
        "Checking ReleasesÃ¢â‚¬Â¦"
    } else {
        "Check for Updates"
    })
    .variant(ButtonVariant::Neutral)
    .control_size(ControlSize::Regular)
    .disabled(sv.checking_updates || sv.applying_update)
    .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
        s.settings_view.checking_updates = true;
        s.settings_view.last_update_applied = None;
        s.send(WorkerCommand::CheckUpdates);
    })
    .build(k)
    .key("settings-check-updates");

    let apply_btn = Button::new(if sv.applying_update {
        "Verifying SHA-256 & ApplyingÃ¢â‚¬Â¦"
    } else {
        "Download, Verify & Install"
    })
    .variant(ButtonVariant::Submit)
    .control_size(ControlSize::Regular)
    .disabled(!can_apply)
    .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
        s.settings_view.applying_update = true;
        s.settings_view.last_update_applied = None;
        s.send(WorkerCommand::ApplyUpdate);
    })
    .build(k)
    .key("settings-apply-update");

    let mut body = col().w_full().gap(SPACE_SM).child(
        row()
            .w_full()
            .gap(SPACE_SM)
            .center_y()
            .flex_wrap()
            .child(check_btn)
            .child(apply_btn),
    );

    match &sv.last_update_check {
        Some(Ok(chk)) if chk.update_available() && chk.asset_available => {
            body = body.child(widgets::tinted_callout(
                k,
                Tone::Info,
                &format!("Update Available: v{} -> v{}", chk.current, chk.latest),
                &format!("Release asset {} will be verified against SHA256SUMS over pinned GitHub HTTPS before replacement.", chk.asset),
                None,
            ));
        }
        Some(Ok(chk)) if chk.update_available() => {
            body = body.child(widgets::tinted_callout(
                k,
                Tone::Warning,
                &format!("Update Available: v{} -> v{}", chk.current, chk.latest),
                &format!("Release v{} does not include {} and SHA256SUMS for automatic in-app replacement. Update via your package manager or GitHub Releases.", chk.latest, chk.asset),
                None,
            ));
        }
        Some(Ok(chk)) => {
            body = body.child(
                text(format!("Handfast is up to date (v{}).", chk.current))
                    .font(k.ty.ui)
                    .color(k.c.success.fg),
            );
        }
        Some(Err(err)) => {
            body = body.child(widgets::tinted_callout(
                k,
                Tone::Danger,
                "Update Check Failed",
                err,
                None,
            ));
        }
        None => {}
    }

    if let Some(applied_res) = &sv.last_update_applied {
        match applied_res {
            Ok(applied) => {
                body = body.child(widgets::tinted_callout(
                    k,
                    Tone::Success,
                    &format!("Updated to v{}", applied.version),
                    &applied.to_string(),
                    None,
                ));
            }
            Err(err) => {
                body = body.child(widgets::tinted_callout(
                    k,
                    Tone::Danger,
                    "Update Installation Failed",
                    err,
                    None,
                ));
            }
        }
    }

    widgets::section_card(
        k,
        "Verified Software Updater",
        Some("Checks GitHub Releases over strict host-allowlisted HTTPS and verifies SHA256SUMS"),
        Some(ver_pill),
        body,
    )
}

fn render_doctor_card(app: &HandfastApp, k: &Kit) -> El {
    let sv = &app.settings_view;
    let daemon_running = running_snapshot(&app.state).is_some();

    let trailing_pill = sv.last_doctor.as_ref().map(|(rep, _)| {
        widgets::status_pill(
            k,
            if rep.healthy {
                "Healthy"
            } else {
                "Issues Detected"
            },
            if rep.healthy {
                Tone::Success
            } else {
                Tone::Warning
            },
        )
    });

    let run_btn = Button::new(if sv.running_doctor {
        "Running DoctorÃ¢â‚¬Â¦"
    } else {
        "Run Doctor"
    })
    .variant(ButtonVariant::Neutral)
    .control_size(ControlSize::Regular)
    .disabled(sv.running_doctor)
    .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
        s.request_redacted_diagnostics(false, false);
    })
    .build(k)
    .key("settings-run-doctor");

    let copy_diag_btn = Button::new("Copy Redacted Diagnostics")
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Regular)
        .icon(&glyphs::COPY)
        .disabled(sv.running_doctor)
        .help("Run doctor and copy PII-scrubbed Markdown report (redacts IPs, IDs, SHA-256, SFTP secrets, phones, and $HOME)")
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            s.request_redacted_diagnostics(false, true);
        })
        .build(k)
        .key("settings-copy-redacted-diag");

    let compact_btn = Button::new("Compact Store (Offline)")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Regular)
        .disabled(sv.running_doctor || daemon_running)
        .help(if daemon_running {
            "Stop the daemon before compacting state.db"
        } else {
            "Compact state.db offline and verify health"
        })
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            s.request_redacted_diagnostics(true, false);
        })
        .build(k)
        .key("settings-compact-store");

    let mut actions = row()
        .w_full()
        .gap(SPACE_SM)
        .center_y()
        .flex_wrap()
        .child(run_btn)
        .child(copy_diag_btn)
        .child(compact_btn);

    if let Some((_, md)) = &sv.last_doctor {
        let copy_cached = CopyButton::new(md.clone())
            .bind(&sv.copy_diagnostics_state, |s: &mut HandfastApp| {
                &mut s.settings_view.copy_diagnostics_state
            })
            .show_label(true)
            .label("Copy Last Report")
            .copied_label("Copied Markdown")
            .control_size(ControlSize::Regular)
            .build(k);
        actions = actions.child(copy_cached);
    }

    let mut body = col().w_full().gap(SPACE_SM).child(actions);

    if let Some((report, md)) = &sv.last_doctor {
        let mut checks_col = col().w_full().gap(SPACE_XS);
        for chk in &report.checks {
            let (badge_txt, tone) = match chk.status {
                CheckStatus::Ok => ("OK", Tone::Success),
                CheckStatus::Warn => ("WARN", Tone::Warning),
                CheckStatus::Fail => ("FAIL", Tone::Danger),
            };
            checks_col = checks_col.child(
                row()
                    .w_full()
                    .gap(SPACE_SM)
                    .center_y()
                    .child(widgets::status_pill(k, badge_txt, tone))
                    .child(
                        text(format!("{}: {}", chk.name, theme::scrub_pii(&chk.detail)))
                            .font(k.ty.ui)
                            .color(k.c.text_base)
                            .grow(1.0)
                            .shrink()
                            .wrap(),
                    ),
            );
        }
        body = body.child(checks_col);

        if app.prefs.advanced_mode {
            body = body.child(
                col()
                    .key("settings-redacted-md-scroll")
                    .w_full()
                    .max_h(200.0)
                    .min_h(80.0)
                    .padding(10.0)
                    .radius(CONTROL_RADIUS)
                    .fill(k.c.bg_deep)
                    .border(1.0, k.c.border_muted)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    })
                    .child(
                        text(md.clone())
                            .font(k.ty.mono)
                            .color(k.c.text_muted)
                            .wrap_anywhere()
                            .selectable(true),
                    ),
            );
        }
    }

    widgets::section_card(
        k,
        "Diagnostics & Health Check (handfast doctor)",
        Some("Inspect environment readiness and export PII-scrubbed support Markdown"),
        trailing_pill,
        body,
    )
}

fn labeled_control_row(k: &Kit, title: &str, subtitle: &str, control: El) -> El {
    col()
        .w_full()
        .gap(SPACE_XS)
        .child(
            col()
                .w_full()
                .gap(1.0)
                .child(
                    text(title.to_owned())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .wrap(),
                )
                .child(
                    text(subtitle.to_owned())
                        .font(k.ty.text_xsmall)
                        .color(k.c.text_muted)
                        .wrap(),
                ),
        )
        .child(control)
}

fn setting_toggle_row(
    k: &Kit,
    key: &str,
    title: &str,
    subtitle: &str,
    checked: bool,
    on_toggle: impl Fn(&mut HandfastApp) + 'static,
) -> El {
    let sw = Switch::new(checked)
        .key(key)
        .label(title.to_owned())
        .hide_label()
        .control_size(ControlSize::Regular)
        .on_toggle(on_toggle)
        .build(k);

    row()
        .w_full()
        .padding(10.0)
        .gap(SPACE_MD)
        .center_y()
        .justify_between()
        .radius(CARD_RADIUS)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_muted)
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(2.0)
                .child(
                    text(title.to_owned())
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .wrap(),
                )
                .child(
                    text(subtitle.to_owned())
                        .font(k.ty.text_xsmall)
                        .color(k.c.text_muted)
                        .wrap(),
                ),
        )
        .child(sw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_draft_run_commands_and_notification_apps_deduplicate_and_mark_dirty() {
        let mut draft = ConfigDraft::default();
        assert!(!draft.dirty);

        draft.new_cmd_key_edit = TextEdit::new(" lock ");
        draft.new_cmd_name_edit = TextEdit::new(" Lock Session ");
        draft.new_cmd_command_edit = TextEdit::new(" loginctl lock-session ");
        assert_eq!(draft.commit_new_run_command(), Ok(()));
        assert!(draft.dirty);
        assert_eq!(draft.run_commands.len(), 1);

        // Duplicate key rejected case-insensitively.
        draft.new_cmd_key_edit = TextEdit::new("LOCK");
        draft.new_cmd_name_edit = TextEdit::new("Duplicate");
        draft.new_cmd_command_edit = TextEdit::new("true");
        assert!(draft.commit_new_run_command().is_err());

        draft.new_notif_app_edit = TextEdit::new("Firefox");
        assert!(draft.add_notification_app());
        draft.new_notif_app_edit = TextEdit::new("firefox");
        assert!(
            !draft.add_notification_app(),
            "case-insensitive duplicate app must not be added twice"
        );
        assert_eq!(draft.send_notifications_apps, vec!["Firefox".to_string()]);

        let req = draft.to_save_request();
        assert_eq!(req.run_commands.len(), 1);
        assert_eq!(req.run_commands[0].key, "lock");
        assert_eq!(req.send_notifications_apps, vec!["Firefox".to_string()]);

        draft.remove_run_command(0);
        draft.remove_notification_app(0);
        assert!(draft.run_commands.is_empty());
        assert!(draft.send_notifications_apps.is_empty());
    }
}
