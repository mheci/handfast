//! View 1: Enterprise Overview Dashboard.
//!
//! Surfaces KPI metric cards, local TLS identity with one-click fingerprint/ID
//! copy, live connected-device telemetry cards (battery gauge, dual-SIM signal
//! bars, peer lock state, quick Ping/Ring/Share/Plugins actions), and a 31-plugin
//! host OS adapter readiness matrix.

use std::collections::BTreeMap;

use eframe::egui::{self, RichText, Ui};
use handfast_runtime::PluginAction;

use crate::dialogs;
use crate::gui::theme::{self, Palette, Tone, SPACE_MD, SPACE_SM, SPACE_XS};
use crate::gui::widgets::{self, ToastManager};
use crate::gui::worker::{DaemonState, WorkerCommand};

use super::{device_telemetry, format_uptime, running_snapshot, NavView, ViewJump};

/// Render the Overview view.
pub fn show(
    ui: &mut Ui,
    state: &DaemonState,
    cmds: &mut Vec<WorkerCommand>,
    toasts: &mut ToastManager,
    jump: &mut Option<ViewJump>,
) {
    let palette = Palette::for_ui(ui);

    let Some(snapshot) = running_snapshot(state) else {
        let (title, desc) = match state {
            DaemonState::Unknown => (
                "Connecting to Handfast Daemon",
                "Querying the local control channel for status and live telemetry...",
            ),
            DaemonState::Stopped => (
                "Handfast Daemon is Stopped",
                "Start the background daemon to advertise this desktop on your LAN, answer pairing prompts, and sync telemetry.",
            ),
            DaemonState::Unreachable(err) => (
                "Control Channel Unreachable",
                err.as_str(),
            ),
            DaemonState::Running(_) => ("", ""),
        };
        if widgets::empty_state_card(ui, title, desc, Some("Start Daemon")) {
            cmds.push(WorkerCommand::Start);
        }
        return;
    };

    let status = &snapshot.status;
    let connected_paired: Vec<_> = status.paired.iter().filter(|d| d.connected).collect();
    let pending_count = status.pending_pairings.len();
    let transfer_count = status.transfers.len();

    // 1. KPI Metric Strip
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(SPACE_MD, SPACE_SM);
        widgets::metric_card(
            ui,
            "Daemon Engine",
            "Running",
            Some(&format!(
                "v{}  •  PID {}  •  up {}",
                status.version,
                status.pid,
                format_uptime(status.uptime_secs)
            )),
            Tone::Success,
        );
        widgets::metric_card(
            ui,
            "Connected Peers",
            &format!("{} / {}", connected_paired.len(), status.paired.len()),
            Some("TLS 1.3 pinned links"),
            if connected_paired.is_empty() {
                Tone::Neutral
            } else {
                Tone::Success
            },
        );
        widgets::metric_card(
            ui,
            "Pending Pairings",
            &pending_count.to_string(),
            Some(if pending_count == 0 {
                "No open SAS prompts"
            } else {
                "Action required in Devices"
            }),
            if pending_count == 0 {
                Tone::Neutral
            } else {
                Tone::Warning
            },
        );
        widgets::metric_card(
            ui,
            "Active Transfers",
            &transfer_count.to_string(),
            Some(if transfer_count == 0 {
                "Idle payload channel"
            } else {
                "Streaming encrypted payload"
            }),
            if transfer_count == 0 {
                Tone::Neutral
            } else {
                Tone::Info
            },
        );
    });

    // Urgent Pending Pairing Callout Banner
    if !status.pending_pairings.is_empty() {
        widgets::show_tinted_card(ui, Tone::Warning, |ui| {
            ui.horizontal(|ui| {
                widgets::status_pill(ui, "SAS Approval Needed", Tone::Warning);
                ui.label(theme::body_strong(
                    &palette,
                    format!(
                        "{} device(s) waiting for pairing verification.",
                        status.pending_pairings.len()
                    ),
                ));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::primary_button(ui, "Review Pairing Prompts").clicked() {
                        *jump = Some(ViewJump::GoTo(NavView::Devices));
                    }
                });
            });
        });
    }

    // 2. This Device Identity Card
    widgets::show_card(ui, |ui| {
        widgets::card_header(
            ui,
            "This Device",
            Some("Local KDE Connect protocol v8 TLS identity & incoming storage"),
            |ui| {
                if ui.button("Open Incoming Folder").clicked() {
                    if let Err(err) = dialogs::open_folder_in_file_manager(&status.incoming_dir) {
                        toasts.error(format!(
                            "Cannot open {}: {err}",
                            status.incoming_dir.display()
                        ));
                    }
                }
            },
        );
        ui.add_space(SPACE_SM);

        egui::Grid::new("overview_identity_grid")
            .num_columns(2)
            .spacing([18.0, 8.0])
            .show(ui, |ui| {
                ui.label(theme::secondary_text(&palette, "Display Name"));
                ui.horizontal(|ui| {
                    ui.label(theme::body_strong(&palette, &status.identity.device_name));
                    widgets::status_pill(ui, &status.identity.device_type, Tone::Info);
                });
                ui.end_row();

                ui.label(theme::secondary_text(&palette, "Device ID"));
                ui.horizontal(|ui| {
                    let id_str = status.identity.device_id.to_string();
                    ui.label(theme::mono_text(&palette, &id_str));
                    if ui.small_button("Copy ID").clicked() {
                        ui.ctx().copy_text(id_str);
                        toasts.success("Copied local Device ID to clipboard.");
                    }
                });
                ui.end_row();

                ui.label(theme::secondary_text(&palette, "TLS SHA-256 Fingerprint"));
                ui.horizontal(|ui| {
                    ui.label(theme::mono_text(&palette, &status.identity.fingerprint));
                    if ui.small_button("Copy Fingerprint").clicked() {
                        ui.ctx().copy_text(status.identity.fingerprint.clone());
                        toasts.success("Copied local certificate SHA-256 fingerprint.");
                    }
                });
                ui.end_row();

                ui.label(theme::secondary_text(&palette, "TCP Discovery / Link Port"));
                ui.label(theme::mono_text(
                    &palette,
                    format!("{} (UDP 1716 + TCP 1716..1764)", status.identity.tcp_port),
                ));
                ui.end_row();

                ui.label(theme::secondary_text(&palette, "Incoming Downloads"));
                ui.label(theme::mono_text(
                    &palette,
                    status.incoming_dir.display().to_string(),
                ));
                ui.end_row();
            });
    });

    // 3. Connected Device Live Telemetry Cards
    ui.label(theme::section_title(&palette, "Connected Paired Devices"));
    if connected_paired.is_empty() {
        if widgets::empty_state_card(
            ui,
            "No Active Peer Sessions",
            "Ensure your phone or desktop peer is on the same network with KDE Connect open, or pair a new device.",
            Some("Manage Devices & Pairing"),
        ) {
            *jump = Some(ViewJump::GoTo(NavView::Devices));
        }
    } else {
        for device in connected_paired {
            ui.push_id(&device.device_id, |ui| {
                let tel = device_telemetry(snapshot, &device.device_id);
                widgets::show_card(ui, |ui| {
                    widgets::card_header(
                        ui,
                        &device.device_name,
                        Some(&format!("{}  •  {}", device.device_type, device.device_id)),
                        |ui| {
                            widgets::status_pill(ui, "Connected", Tone::Success);
                            if let Some(t) = tel {
                                if let Some(locked) = t.peer_locked {
                                    widgets::status_pill(
                                        ui,
                                        if locked { "Peer Locked" } else { "Unlocked" },
                                        if locked { Tone::Warning } else { Tone::Neutral },
                                    );
                                }
                            }
                        },
                    );

                    ui.add_space(SPACE_SM);

                    // Telemetry row: Battery + Cellular SIM slots + Active Notifications/Media summary
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 16.0;
                        let (charge, charging) = tel
                            .and_then(|t| t.battery.as_ref())
                            .map_or((None, false), |b| (b.charge, b.charging));
                        widgets::battery_gauge(ui, charge, charging);

                        if let Some(conn) = tel.and_then(|t| t.connectivity.as_ref()) {
                            for (sim_idx, sub) in conn.subscriptions.iter().enumerate() {
                                ui.push_id(("sim", sim_idx, &sub.slot_id), |ui| {
                                    let label = if conn.subscriptions.len() > 1 {
                                        format!("SIM {}: {}", sub.slot_id, sub.network_type)
                                    } else {
                                        sub.network_type.clone()
                                    };
                                    widgets::signal_bars(
                                        ui,
                                        i32::from(sub.signal_strength),
                                        Some(&label),
                                    );
                                });
                            }
                        }

                        if let Some(t) = tel {
                            let enabled_plugins = t.plugins.iter().filter(|p| p.enabled).count();
                            widgets::status_pill(
                                ui,
                                &format!("{enabled_plugins}/{} Plugins", t.plugins.len()),
                                Tone::Accent,
                            );
                            if !t.notifications.is_empty() {
                                widgets::status_pill(
                                    ui,
                                    &format!("{} Notifications", t.notifications.len()),
                                    Tone::Info,
                                );
                            }
                        }
                    });

                    ui.add_space(SPACE_SM);

                    // Quick actions strip
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Ping").clicked() {
                            cmds.push(WorkerCommand::PluginAction {
                                device_id: device.device_id.clone(),
                                action: PluginAction::Ping { message: None },
                                quiet: false,
                            });
                        }
                        if ui.button("Ring Phone").clicked() {
                            cmds.push(WorkerCommand::PluginAction {
                                device_id: device.device_id.clone(),
                                action: PluginAction::FindMyPhone,
                                quiet: false,
                            });
                        }
                        if widgets::primary_button(ui, "Share File...").clicked() {
                            *jump = Some(ViewJump::ShareFilesFor(device.device_id.clone()));
                        }
                        if ui.button("31-Plugin Inclusions").clicked() {
                            *jump = Some(ViewJump::PluginsFor(device.device_id.clone()));
                        }
                    });
                });
            });
        }
    }

    // 4. Host Platform Adapter Summary (31-Plugin OS Matrix)
    if !snapshot.roster_plugins.is_empty() {
        widgets::show_card(ui, |ui| {
            let total = snapshot.roster_plugins.len();
            let supported = snapshot
                .roster_plugins
                .iter()
                .filter(|p| p.desktop_supported)
                .count();
            widgets::card_header(
                ui,
                "Host Platform Adapter Coverage",
                Some(&format!(
                    "{supported} of {total} KDE Connect plugins supported natively on this host OS"
                )),
                |ui| {
                    if ui.button("Inspect All 31 Plugins").clicked() {
                        *jump = Some(ViewJump::GoTo(NavView::Plugins));
                    }
                },
            );
            ui.add_space(SPACE_SM);

            let mut by_req: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
            for slot in &snapshot.roster_plugins {
                let entry = by_req.entry(slot.requirement.as_str()).or_insert((0, 0));
                entry.1 += 1;
                if slot.desktop_supported {
                    entry.0 += 1;
                }
            }

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(SPACE_SM, SPACE_XS);
                for (req, (ok_count, all_count)) in by_req {
                    let req_title = if req == "none" { "protocol-core" } else { req };
                    let tone = if ok_count == all_count {
                        Tone::Success
                    } else if ok_count > 0 {
                        Tone::Warning
                    } else {
                        Tone::Neutral
                    };
                    let text = format!("{req_title}: {ok_count}/{all_count}");
                    widgets::status_pill(ui, &text, tone);
                }
            });
            ui.add_space(SPACE_XS);
            ui.label(
                RichText::new(
                    "Tip: Opt-in host adapters such as [runcommand], [sendnotifications], and [contacts] can be configured visually in Settings.",
                )
                .size(11.5)
                .color(palette.text_muted),
            );
        });
    }
}
