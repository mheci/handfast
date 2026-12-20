//! View 3: Share & Drag-and-Drop Transfers.
//!
//! Provides a window-wide drag-and-drop file dropzone, off-thread native multi-file
//! picker (`dialogs::pick_files_async`), clipboard/plain-text push (`ShareText`),
//! safe URL opener (`ShareUrl`), live in-flight payload progress bars, and
//! session transfer history.

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{self, CornerRadius, Frame, Margin, ProgressBar, RichText, Stroke, Ui};
use handfast_proto::DeviceId;
use handfast_runtime::PluginAction;

use crate::dialogs::{self, DialogPending, DialogResult};
use crate::gui::theme::{self, Palette, Tone, CARD_CORNER_RADIUS, SPACE_MD, SPACE_SM, SPACE_XS};
use crate::gui::widgets::{self, ToastManager};
use crate::gui::worker::{DaemonState, TransferHistoryItem, WorkerCommand};

use super::{format_byte_size, resolve_active_device, running_snapshot};

/// Persistent UI state for the Share & Transfers view.
#[derive(Default)]
pub struct ShareViewState {
    /// Multiline text payload for `PluginAction::ShareText`.
    pub text_payload: String,
    /// URL string for `PluginAction::ShareUrl`.
    pub url_payload: String,
    /// Active off-thread native multi-file picker handle.
    pub pending_file_picker: Option<(DeviceId, DialogPending)>,
    /// Completed transfers recorded during this GUI session (newest last).
    pub history: Vec<TransferHistoryItem>,
    next_history_id: u64,
}

impl ShareViewState {
    /// Record a finished outbound file transfer in the bounded session history (`<= 50` entries).
    pub fn record_transfer(
        &mut self,
        device_id: DeviceId,
        file_name: String,
        outcome: Result<u64, String>,
    ) {
        self.next_history_id = self.next_history_id.wrapping_add(1);
        if self.history.len() >= 50 {
            self.history.remove(0);
        }
        self.history.push(TransferHistoryItem {
            id: self.next_history_id,
            device_id,
            file_name,
            outcome,
        });
    }

    /// Launch the off-thread native OS multi-file picker for `device_id`.
    pub fn open_file_picker(&mut self, ctx: &egui::Context, device_id: DeviceId) {
        if self.pending_file_picker.is_some() {
            return;
        }
        let ctx_clone = ctx.clone();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            ctx_clone.request_repaint();
        });
        let pending =
            dialogs::pick_files_async("Select File(s) to Share via Handfast", None, Some(wake));
        self.pending_file_picker = Some((device_id, pending));
    }

    /// Poll any in-flight native file picker and emit `WorkerCommand::ShareFiles` on selection.
    pub fn poll_dialogs(&mut self, cmds: &mut Vec<WorkerCommand>, toasts: &mut ToastManager) {
        let Some((device_id, pending)) = &self.pending_file_picker else {
            return;
        };
        let Some(result) = pending.try_recv() else {
            return;
        };
        let target = device_id.clone();
        self.pending_file_picker = None;
        match result {
            DialogResult::Files(paths) if !paths.is_empty() => {
                cmds.push(WorkerCommand::ShareFiles {
                    device_id: target,
                    paths,
                });
            }
            DialogResult::Files(_) | DialogResult::Cancelled | DialogResult::Folder(_) => {}
            DialogResult::Error(err) => {
                toasts.error(format!("File picker failed: {err}"));
            }
        }
    }
}

/// Render the Share & Transfers view.
pub fn show(
    ui: &mut Ui,
    daemon_state: &DaemonState,
    selected_device: Option<&DeviceId>,
    view_state: &mut ShareViewState,
    hovered_files: &[PathBuf],
    cmds: &mut Vec<WorkerCommand>,
    toasts: &mut ToastManager,
) {
    let palette = Palette::for_ui(ui);

    let Some(snapshot) = running_snapshot(daemon_state) else {
        if widgets::empty_state_card(
            ui,
            "Daemon Not Running",
            "Start the daemon to transfer files, push clipboard snippets, or open URLs on paired devices.",
            Some("Start Daemon"),
        ) {
            cmds.push(WorkerCommand::Start);
        }
        return;
    };

    let active_device = resolve_active_device(snapshot, selected_device);
    let connected_target = active_device.filter(|d| d.connected);

    // Target peer banner if none connected
    if connected_target.is_none() {
        widgets::show_tinted_card(ui, Tone::Warning, |ui| {
            ui.horizontal(|ui| {
                widgets::status_pill(ui, "No Connected Target", Tone::Warning);
                ui.label(theme::body_strong(
                    &palette,
                    "Select a connected paired device in the top bar before sending files, text, or URLs.",
                ));
            });
        });
    }

    // 1. Drag-and-Drop & Multi-File Picker Dropzone Card
    let drop_active = !hovered_files.is_empty();
    let drop_border = if drop_active {
        Stroke::new(2.0, palette.accent)
    } else {
        Stroke::new(1.0, palette.border_strong)
    };
    let drop_fill = if drop_active {
        palette.accent_muted
    } else {
        palette.bg_card
    };

    Frame::new()
        .fill(drop_fill)
        .stroke(drop_border)
        .corner_radius(CornerRadius::same(CARD_CORNER_RADIUS))
        .inner_margin(Margin::symmetric(20, 20))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                if drop_active {
                    widgets::status_pill(
                        ui,
                        &format!("Release to Send {} File(s)", hovered_files.len()),
                        Tone::Accent,
                    );
                    ui.add_space(SPACE_XS);
                    for path in hovered_files.iter().take(4) {
                        ui.label(theme::mono_text(&palette, path.display().to_string()));
                    }
                } else {
                    ui.label(theme::card_title(
                        &palette,
                        "Drag & Drop Files Anywhere on Window",
                    ));
                    ui.add_space(SPACE_XS);
                    let target_desc = match connected_target {
                        Some(dev) => format!(
                            "Encrypted TLS payload stream ready for {} ({})",
                            dev.device_name, dev.device_id
                        ),
                        None => {
                            "Connect a paired peer to enable instant file streaming".to_string()
                        }
                    };
                    ui.label(theme::secondary_text(&palette, target_desc));
                }

                ui.add_space(SPACE_MD);
                ui.horizontal(|ui| {
                    let picker_busy = view_state.pending_file_picker.is_some();
                    let label = if picker_busy {
                        "File Dialog Open..."
                    } else {
                        "Browse Files..."
                    };
                    if ui
                        .add_enabled(
                            connected_target.is_some() && !picker_busy,
                            egui::Button::new(
                                RichText::new(label).strong().color(palette.on_accent),
                            )
                            .fill(palette.accent_button_fill)
                            .stroke(Stroke::new(1.0, palette.border_focus)),
                        )
                        .clicked()
                    {
                        if let Some(dev) = connected_target {
                            view_state.open_file_picker(ui.ctx(), dev.device_id.clone());
                        }
                    }

                    if ui.button("Open Incoming Folder").clicked() {
                        if let Err(err) =
                            dialogs::open_folder_in_file_manager(&snapshot.status.incoming_dir)
                        {
                            toasts.error(format!(
                                "Cannot open {}: {err}",
                                snapshot.status.incoming_dir.display()
                            ));
                        }
                    }
                });
            });
        });

    // 2. Two-column Text/Clipboard Push & URL Push
    ui.columns(2, |cols| {
        // Left column: Text / Clipboard Push
        widgets::show_card(&mut cols[0], |ui| {
            widgets::card_header(
                ui,
                "Push Text or Clipboard",
                Some("Sends kdeconnect.share.request { text }"),
                |ui| {
                    if ui.small_button("Use Local Clipboard").clicked() {
                        cmds.push(WorkerCommand::ReadLocalClipboard);
                    }
                },
            );
            ui.add_space(SPACE_SM);
            ui.add(
                egui::TextEdit::multiline(&mut view_state.text_payload)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY)
                    .hint_text("Type or paste plain text to send directly to the peer..."),
            );
            ui.add_space(SPACE_SM);
            ui.horizontal(|ui| {
                let can_send =
                    connected_target.is_some() && !view_state.text_payload.trim().is_empty();
                if ui
                    .add_enabled(can_send, egui::Button::new("Send Text to Peer"))
                    .clicked()
                {
                    if let Some(dev) = connected_target {
                        cmds.push(WorkerCommand::PluginAction {
                            device_id: dev.device_id.clone(),
                            action: PluginAction::ShareText {
                                text: view_state.text_payload.clone(),
                            },
                            quiet: false,
                        });
                        view_state.text_payload.clear();
                    }
                }
                if !view_state.text_payload.is_empty() && ui.button("Clear").clicked() {
                    view_state.text_payload.clear();
                }
            });
        });

        // Right column: Open URL on Peer
        widgets::show_card(&mut cols[1], |ui| {
            widgets::card_header(
                ui,
                "Open URL on Peer",
                Some("Supports safe http://, https://, and mailto: links"),
                |_| {},
            );
            ui.add_space(SPACE_SM);
            ui.add(
                egui::TextEdit::singleline(&mut view_state.url_payload)
                    .desired_width(f32::INFINITY)
                    .hint_text("https://example.com or mailto:team@example.com"),
            );
            let trimmed_url = view_state.url_payload.trim().to_string();
            let valid_scheme = trimmed_url.starts_with("https://")
                || trimmed_url.starts_with("http://")
                || trimmed_url.starts_with("mailto:");
            if !trimmed_url.is_empty() && !valid_scheme {
                ui.add_space(SPACE_XS);
                ui.label(
                    RichText::new("URL must start with https://, http://, or mailto:")
                        .size(11.5)
                        .color(palette.warning.fg),
                );
            }
            ui.add_space(SPACE_SM);
            ui.horizontal(|ui| {
                let can_open = connected_target.is_some() && valid_scheme;
                if ui
                    .add_enabled(can_open, egui::Button::new("Open URL on Peer"))
                    .clicked()
                {
                    if let Some(dev) = connected_target {
                        cmds.push(WorkerCommand::PluginAction {
                            device_id: dev.device_id.clone(),
                            action: PluginAction::ShareUrl {
                                url: trimmed_url.clone(),
                            },
                            quiet: false,
                        });
                        view_state.url_payload.clear();
                    }
                }
                if !view_state.url_payload.is_empty() && ui.button("Clear").clicked() {
                    view_state.url_payload.clear();
                }
            });
        });
    });

    // 3. In-Flight Transfers
    widgets::show_card(ui, |ui| {
        widgets::card_header(
            ui,
            "In-Flight Payload Transfers",
            Some("Live byte progress from active TLS payload sockets"),
            |ui| {
                widgets::status_pill(
                    ui,
                    &format!("{} Active", snapshot.status.transfers.len()),
                    if snapshot.status.transfers.is_empty() {
                        Tone::Neutral
                    } else {
                        Tone::Info
                    },
                );
            },
        );
        ui.add_space(SPACE_SM);

        if snapshot.status.transfers.is_empty() {
            ui.label(theme::secondary_text(
                &palette,
                "No transfers currently in flight.",
            ));
        } else {
            for transfer in &snapshot.status.transfers {
                ui.push_id((&transfer.device_id, transfer.transfer_id), |ui| {
                    let progress = match transfer.total {
                        Some(total) if total > 0 => {
                            (transfer.bytes as f32 / total as f32).clamp(0.0, 1.0)
                        }
                        _ => 0.5,
                    };
                    let label = match transfer.total {
                        Some(total) => format!(
                            "#{}  •  {}  •  {} / {} ({:.0}%)",
                            transfer.transfer_id,
                            transfer.device_id,
                            format_byte_size(transfer.bytes),
                            format_byte_size(total),
                            progress * 100.0
                        ),
                        None => format!(
                            "#{}  •  {}  •  {} transferred",
                            transfer.transfer_id,
                            transfer.device_id,
                            format_byte_size(transfer.bytes)
                        ),
                    };
                    ui.add(
                        ProgressBar::new(progress)
                            .text(label)
                            .desired_width(f32::INFINITY),
                    );
                    ui.add_space(SPACE_XS);
                });
            }
        }
    });

    // 4. Session Transfer History
    widgets::show_card(ui, |ui| {
        let mut clear_history = false;
        widgets::card_header(
            ui,
            "Session Outbound History",
            Some(&format!(
                "Incoming files save automatically to {}",
                snapshot.status.incoming_dir.display()
            )),
            |ui| {
                if !view_state.history.is_empty() && ui.small_button("Clear History").clicked() {
                    clear_history = true;
                }
            },
        );
        if clear_history {
            view_state.history.clear();
        }
        ui.add_space(SPACE_SM);

        if view_state.history.is_empty() {
            ui.label(theme::secondary_text(
                &palette,
                "Files shared from this window during the current session will appear here.",
            ));
        } else {
            for item in view_state.history.iter().rev() {
                ui.push_id(("transfer_history", item.id), |ui| {
                    ui.horizontal(|ui| match &item.outcome {
                        Ok(bytes) => {
                            widgets::status_pill(ui, "Completed", Tone::Success);
                            ui.label(theme::body_strong(&palette, &item.file_name));
                            ui.label(theme::muted_text(
                                &palette,
                                format!("{} -> {}", format_byte_size(*bytes), item.device_id),
                            ));
                        }
                        Err(err) => {
                            widgets::status_pill(ui, "Failed", Tone::Danger);
                            ui.label(theme::body_strong(&palette, &item.file_name));
                            ui.label(RichText::new(err).size(12.0).color(palette.danger.fg));
                        }
                    });
                });
            }
        }
    });
}
