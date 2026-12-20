//! View 2: Devices & Pairing Management.
//!
//! Displays high-visibility pending SAS pairing verification prompts, a
//! searchable paired-device directory with custom ping messaging and two-step
//! unpair confirmation, and nearby unpaired peer discovery.

use std::collections::BTreeMap;

use eframe::egui::{self, CornerRadius, Frame, Margin, RichText, Stroke, Ui};
use handfast_proto::DeviceId;
use handfast_runtime::PluginAction;

use crate::gui::theme::{self, Palette, Tone, CARD_CORNER_RADIUS, SPACE_MD, SPACE_SM, SPACE_XS};
use crate::gui::widgets::{self, ToastManager};
use crate::gui::worker::{DaemonState, WorkerCommand};

use super::{device_telemetry, running_snapshot, ViewJump};

/// Persistent UI state for the Devices & Pairing view.
#[derive(Debug, Default)]
pub struct DevicesViewState {
    /// Substring filter for paired and nearby devices.
    pub search_query: String,
    /// Optional custom message body sent with `Ping`.
    pub custom_ping_message: String,
    /// Device ID currently awaiting second-click confirmation to unpair.
    pub confirm_unpair: Option<DeviceId>,
    /// Outbound SAS verification keys returned by `PairRequest`, keyed by device ID.
    pub outbound_sas_keys: BTreeMap<String, String>,
}

/// Render the Devices & Pairing view.
pub fn show(
    ui: &mut Ui,
    daemon_state: &DaemonState,
    view_state: &mut DevicesViewState,
    cmds: &mut Vec<WorkerCommand>,
    toasts: &mut ToastManager,
    jump: &mut Option<ViewJump>,
) {
    let palette = Palette::for_ui(ui);

    let Some(snapshot) = running_snapshot(daemon_state) else {
        if widgets::empty_state_card(
            ui,
            "Daemon Not Running",
            "Start the Handfast daemon to discover nearby KDE Connect peers and manage trusted pairings.",
            Some("Start Daemon"),
        ) {
            cmds.push(WorkerCommand::Start);
        }
        return;
    };

    let status = &snapshot.status;

    // 1. Outbound SAS Verification Banner (when we initiated `PairRequest`)
    let mut clear_sas_for: Option<String> = None;
    for (dev_id, sas_key) in &view_state.outbound_sas_keys {
        // Auto-hide once the device becomes paired.
        if status
            .paired
            .iter()
            .any(|p| p.device_id.as_str() == dev_id.as_str())
        {
            clear_sas_for = Some(dev_id.clone());
            continue;
        }
        ui.push_id(("outbound_sas", dev_id), |ui| {
            widgets::show_tinted_card(ui, Tone::Info, |ui| {
                ui.horizontal(|ui| {
                    widgets::status_pill(ui, "Outbound Pairing Sent", Tone::Info);
                    ui.label(theme::body_strong(
                        &palette,
                        format!("Confirm this verification key on peer {dev_id}:"),
                    ));
                    ui.label(
                        RichText::new(sas_key)
                            .monospace()
                            .size(20.0)
                            .strong()
                            .color(palette.accent),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Dismiss").clicked() {
                            clear_sas_for = Some(dev_id.clone());
                        }
                    });
                });
            });
        });
    }
    if let Some(done_id) = clear_sas_for {
        view_state.outbound_sas_keys.remove(&done_id);
    }

    // 2. Prominent Pending Inbound Pairing Prompts
    widgets::show_card(ui, |ui| {
        widgets::card_header(
            ui,
            "Pending Pairing Requests",
            Some("Compare the 8-character SAS verification key on both screens before accepting"),
            |ui| {
                let count = status.pending_pairings.len();
                widgets::status_pill(
                    ui,
                    &format!("{count} Pending"),
                    if count == 0 {
                        Tone::Neutral
                    } else {
                        Tone::Warning
                    },
                );
            },
        );
        ui.add_space(SPACE_SM);

        if status.pending_pairings.is_empty() {
            ui.label(theme::secondary_text(
                &palette,
                "No pending pairing requests right now.",
            ));
        } else {
            for pairing in &status.pending_pairings {
                ui.push_id(("pending_pairing", &pairing.device_id), |ui| {
                    let sas = pairing.verification_key.as_deref().unwrap_or("--------");
                    Frame::new()
                        .fill(palette.warning.bg)
                        .stroke(Stroke::new(1.0, palette.warning.border))
                        .corner_radius(CornerRadius::same(CARD_CORNER_RADIUS))
                        .inner_margin(Margin::same(14))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.vertical(|ui| {
                                    ui.label(theme::card_title(&palette, &pairing.device_name));
                                    ui.label(theme::mono_text(
                                        &palette,
                                        pairing.device_id.to_string(),
                                    ));
                                    ui.horizontal(|ui| {
                                        ui.label(theme::muted_text(
                                            &palette,
                                            format!("SHA-256: {}", pairing.fingerprint),
                                        ));
                                        if ui.small_button("Copy").clicked() {
                                            ui.ctx().copy_text(pairing.fingerprint.clone());
                                            toasts.info("Copied peer certificate fingerprint.");
                                        }
                                    });
                                });

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if widgets::danger_button(ui, "Reject").clicked() {
                                            cmds.push(WorkerCommand::PairingDecision {
                                                device_id: pairing.device_id.clone(),
                                                accept: false,
                                                fingerprint: pairing.fingerprint.clone(),
                                            });
                                        }
                                        if widgets::primary_button(ui, "Accept & Pin TLS Cert")
                                            .clicked()
                                        {
                                            cmds.push(WorkerCommand::PairingDecision {
                                                device_id: pairing.device_id.clone(),
                                                accept: true,
                                                fingerprint: pairing.fingerprint.clone(),
                                            });
                                        }
                                        ui.add_space(SPACE_MD);
                                        Frame::new()
                                            .fill(palette.bg_input)
                                            .stroke(Stroke::new(1.0, palette.warning.border))
                                            .corner_radius(CornerRadius::same(6))
                                            .inner_margin(Margin::symmetric(12, 6))
                                            .show(ui, |ui| {
                                                ui.vertical_centered(|ui| {
                                                    ui.label(theme::muted_text(
                                                        &palette, "SAS KEY",
                                                    ));
                                                    ui.label(
                                                        RichText::new(sas)
                                                            .monospace()
                                                            .size(20.0)
                                                            .strong()
                                                            .color(palette.warning.fg),
                                                    );
                                                });
                                            });
                                    },
                                );
                            });
                        });
                    ui.add_space(SPACE_XS);
                });
            }
        }
    });

    // 3. Search & Custom Ping Toolbar
    widgets::show_card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.set_min_width(260.0);
            let _ = widgets::search_bar(
                ui,
                &mut view_state.search_query,
                "Filter devices by name, ID, or type...",
            );
        });
        ui.add_space(SPACE_XS);
        ui.horizontal(|ui| {
            ui.label(theme::secondary_text(&palette, "Custom Ping Message:"));
            ui.add(
                egui::TextEdit::singleline(&mut view_state.custom_ping_message)
                    .hint_text("Optional text shown in peer Ping toast...")
                    .desired_width(300.0),
            );
            if !view_state.custom_ping_message.is_empty() && ui.small_button("Clear").clicked() {
                view_state.custom_ping_message.clear();
            }
        });
    });

    let needle = view_state.search_query.trim().to_ascii_lowercase();

    // 4. Paired Devices Directory
    widgets::show_card(ui, |ui| {
        widgets::card_header(
            ui,
            "Paired Devices",
            Some("Trusted TLS certificate pins stored in state.db"),
            |ui| {
                widgets::status_pill(ui, &format!("{} Paired", status.paired.len()), Tone::Accent);
            },
        );
        ui.add_space(SPACE_SM);

        let filtered_paired: Vec<_> = status
            .paired
            .iter()
            .filter(|dev| {
                needle.is_empty()
                    || dev.device_name.to_ascii_lowercase().contains(&needle)
                    || dev
                        .device_id
                        .as_str()
                        .to_ascii_lowercase()
                        .contains(&needle)
                    || dev.device_type.to_ascii_lowercase().contains(&needle)
            })
            .collect();

        if filtered_paired.is_empty() {
            ui.label(theme::secondary_text(
                &palette,
                if status.paired.is_empty() {
                    "No paired devices yet. Pair with a nearby device below or send a pairing request from KDE Connect on your phone."
                } else {
                    "No paired devices match the active search filter."
                },
            ));
        } else {
            for device in filtered_paired {
                ui.push_id(("paired_device", &device.device_id), |ui| {
                    let tel = device_telemetry(snapshot, &device.device_id);
                    Frame::new()
                        .fill(palette.bg_subtle)
                        .stroke(Stroke::new(1.0, palette.border_subtle))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(theme::card_title(&palette, &device.device_name));
                                        widgets::status_pill(
                                            ui,
                                            if device.connected {
                                                "Connected"
                                            } else {
                                                "Offline"
                                            },
                                            theme::connection_tone(device.connected, true),
                                        );
                                        widgets::status_pill(
                                            ui,
                                            &device.device_type,
                                            Tone::Neutral,
                                        );
                                    });
                                    ui.horizontal(|ui| {
                                        let id_str = device.device_id.to_string();
                                        ui.label(theme::mono_text(&palette, &id_str));
                                        if ui.small_button("Copy ID").clicked() {
                                            ui.ctx().copy_text(id_str);
                                            toasts.info("Copied peer Device ID.");
                                        }
                                        if let Some(b) = tel.and_then(|t| t.battery.as_ref()) {
                                            widgets::battery_gauge(ui, b.charge, b.charging);
                                        }
                                    });
                                });

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        let confirming = view_state
                                            .confirm_unpair
                                            .as_ref()
                                            .is_some_and(|id| id == &device.device_id);
                                        if confirming {
                                            if ui.button("Cancel").clicked() {
                                                view_state.confirm_unpair = None;
                                            }
                                            if widgets::danger_button(ui, "Confirm Unpair")
                                                .clicked()
                                            {
                                                cmds.push(WorkerCommand::Unpair {
                                                    device_id: device.device_id.clone(),
                                                });
                                                view_state.confirm_unpair = None;
                                            }
                                        } else if widgets::danger_button(ui, "Unpair").clicked() {
                                            view_state.confirm_unpair =
                                                Some(device.device_id.clone());
                                        }

                                        if ui.button("Plugins").clicked() {
                                            *jump = Some(ViewJump::PluginsFor(
                                                device.device_id.clone(),
                                            ));
                                        }
                                        if ui
                                            .add_enabled(
                                                device.connected,
                                                egui::Button::new("Share File"),
                                            )
                                            .clicked()
                                        {
                                            *jump = Some(ViewJump::ShareFilesFor(
                                                device.device_id.clone(),
                                            ));
                                        }
                                        if ui
                                            .add_enabled(
                                                device.connected,
                                                egui::Button::new("Ring"),
                                            )
                                            .clicked()
                                        {
                                            cmds.push(WorkerCommand::PluginAction {
                                                device_id: device.device_id.clone(),
                                                action: PluginAction::FindMyPhone,
                                                quiet: false,
                                            });
                                        }
                                        if ui
                                            .add_enabled(
                                                device.connected,
                                                egui::Button::new("Ping"),
                                            )
                                            .clicked()
                                        {
                                            let msg = {
                                                let trimmed = view_state.custom_ping_message.trim();
                                                if trimmed.is_empty() {
                                                    None
                                                } else {
                                                    Some(trimmed.to_string())
                                                }
                                            };
                                            cmds.push(WorkerCommand::PluginAction {
                                                device_id: device.device_id.clone(),
                                                action: PluginAction::Ping { message: msg },
                                                quiet: false,
                                            });
                                        }
                                    },
                                );
                            });
                        });
                    ui.add_space(SPACE_XS);
                });
            }
        }
    });

    // 5. Nearby Connected Unpaired Devices
    let unpaired: Vec<_> = status
        .connected
        .iter()
        .filter(|dev| !status.paired.iter().any(|p| p.device_id == dev.device_id))
        .filter(|dev| {
            needle.is_empty()
                || dev.device_name.to_ascii_lowercase().contains(&needle)
                || dev
                    .device_id
                    .as_str()
                    .to_ascii_lowercase()
                    .contains(&needle)
        })
        .collect();

    widgets::show_card(ui, |ui| {
        widgets::card_header(
            ui,
            "Nearby Connected (Unpaired)",
            Some("Discovered peers on the local network ready for protocol v8 TLS pairing"),
            |ui| {
                widgets::status_pill(
                    ui,
                    &format!("{} Discovered", unpaired.len()),
                    if unpaired.is_empty() {
                        Tone::Neutral
                    } else {
                        Tone::Info
                    },
                );
            },
        );
        ui.add_space(SPACE_SM);

        if unpaired.is_empty() {
            ui.label(theme::secondary_text(
                &palette,
                "No unpaired devices currently connected. Open KDE Connect on your phone on the same Wi-Fi/LAN.",
            ));
        } else {
            for device in unpaired {
                ui.push_id(("unpaired_device", &device.device_id), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(theme::body_strong(&palette, &device.device_name));
                        widgets::status_pill(ui, &device.device_type, Tone::Info);
                        ui.label(theme::mono_text(&palette, device.device_id.to_string()));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if widgets::primary_button(ui, "Request Pairing").clicked() {
                                cmds.push(WorkerCommand::PairRequest {
                                    device_id: device.device_id.clone(),
                                });
                            }
                        });
                    });
                    ui.separator();
                });
            }
        }

        if status.truncated {
            ui.add_space(SPACE_XS);
            ui.label(
                RichText::new("Note: Device list capped at 128 entries.").color(palette.warning.fg),
            );
        }
    });
}
