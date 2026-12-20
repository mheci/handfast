//! View 1: Overview Dashboard â€” operational KPIs, quick peer actions, local TLS
//! identity, connected paired device telemetry cards, recent transfers & mirrored
//! notifications, and `advanced_mode`-gated 31-plugin OS adapter coverage.

use std::collections::BTreeMap;

use handfast_proto::DeviceId;
use handfast_runtime::{DeviceTelemetry, PluginAction, PluginSlotStatus};
use rune::{col, el, row, text, El, Tx};
use rune_kit::{
    glyphs, Button, ButtonVariant, ControlSize, CopyButton, CopyButtonState, DescriptionList, Kit,
};

use crate::control::{DaemonStatus, GuiSnapshot, PairedDevice, TransferSummary};
use crate::gui::theme::{self, Tone, CARD_RADIUS, SPACE_MD, SPACE_SM, SPACE_XS};
use crate::gui::widgets;
use crate::gui::worker::{DaemonState, WorkerCommand};
use crate::gui::HandfastApp;

use super::{
    device_telemetry, effective_roster, format_byte_size, format_uptime, resolve_active_device,
    running_snapshot, NavView, ViewJump,
};

/// Persistent UI state for View 1 (Overview).
#[derive(Default)]
pub struct OverviewViewState {
    /// Transient `"Copied"` feedback state for local Device ID copy (`advanced_mode`).
    pub copy_id_state: CopyButtonState,
    /// Transient `"Copied"` feedback state for local TLS SHA-256 fingerprint copy (`advanced_mode`).
    pub copy_fp_state: CopyButtonState,
}

impl OverviewViewState {
    /// Advance transient `CopyButtonState` timers.
    pub fn poll_clock(&mut self, clock_secs: f64) -> bool {
        let a = self.copy_id_state.poll(clock_secs);
        let b = self.copy_fp_state.poll(clock_secs);
        a || b
    }
}

/// Aggregated host OS adapter readiness across the 31-plugin roster.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterCoverageItem {
    /// Canonical adapter key (`"clipboard"`, `"notifications"`, `"input"`, etc.).
    pub requirement: String,
    /// Whether the current Linux host provides this desktop adapter.
    pub supported: bool,
    /// Number of currently enabled plugins depending on this adapter.
    pub enabled_plugins: usize,
    /// Total number of roster plugins depending on this adapter.
    pub total_plugins: usize,
}

/// Summarize 31-plugin host OS adapter support grouped by `PluginSlotStatus::requirement`.
#[must_use]
pub fn summarize_adapter_coverage(slots: &[PluginSlotStatus]) -> Vec<AdapterCoverageItem> {
    let mut groups: BTreeMap<String, (bool, usize, usize)> = BTreeMap::new();
    for slot in slots {
        let req = if slot.requirement.trim().is_empty() {
            "none".to_string()
        } else {
            slot.requirement.clone()
        };
        let entry = groups.entry(req).or_insert((true, 0, 0));
        entry.0 &= slot.desktop_supported;
        if slot.enabled && slot.desktop_supported {
            entry.1 += 1;
        }
        entry.2 += 1;
    }
    groups
        .into_iter()
        .map(
            |(requirement, (supported, enabled_plugins, total_plugins))| AdapterCoverageItem {
                requirement,
                supported,
                enabled_plugins,
                total_plugins,
            },
        )
        .collect()
}

/// Render the Overview workspace.
#[must_use]
pub fn view(app: &HandfastApp, k: &Kit, _overlays: &mut Vec<El>) -> El {
    let Some(snapshot) = running_snapshot(&app.state) else {
        let (title, desc) = match &app.state {
            DaemonState::Unknown => (
                "Connecting to Handfast",
                "Querying the local control channel for status and live telemetryâ€¦",
            ),
            DaemonState::Stopped => (
                "Handfast is Stopped",
                "Start the background daemon to advertise this desktop on your LAN, answer pairing prompts, and sync telemetry.",
            ),
            DaemonState::Unreachable(err) => ("Control Channel Unreachable", err.as_str()),
            DaemonState::Running(_) => ("", ""),
        };
        let start_btn = Button::new("Start Daemon")
            .variant(ButtonVariant::Submit)
            .on_press(|s: &mut HandfastApp, _tx: &mut Tx| s.send(WorkerCommand::Start))
            .build(k)
            .key("overview-empty-start-daemon");
        return widgets::empty_state_card(k, title, desc, Some(start_btn));
    };

    let active_device = resolve_active_device(snapshot, app.selected_device.as_ref());
    let active_connected = active_device.filter(|d| d.connected);

    let mut stack = col()
        .w_full()
        .gap(SPACE_MD)
        .child(kpi_grid(k, &snapshot.status));

    if !snapshot.status.pending_pairings.is_empty() {
        let count = snapshot.status.pending_pairings.len();
        let names: Vec<&str> = snapshot
            .status
            .pending_pairings
            .iter()
            .take(3)
            .map(|p| p.device_name.as_str())
            .collect();
        let review_btn = Button::new("Review SAS Prompts")
            .variant(ButtonVariant::Warning)
            .control_size(ControlSize::Regular)
            .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
                s.apply_jump(ViewJump::GoTo(NavView::Devices), tx);
            })
            .build(k)
            .key("overview-review-sas");
        stack = stack.child(widgets::tinted_callout(
            k,
            Tone::Warning,
            &format!("{count} Incoming Pairing Request(s) Awaiting SAS Verification"),
            &format!(
                "Compare the 8-character SAS verification key for {} before pinning TLS certificates.",
                names.join(", ")
            ),
            Some(review_btn),
        ));
    }

    stack = stack
        .child(quick_actions_card(k, active_connected))
        .child(this_device_card(app, k, &snapshot.status))
        .child(connected_peers_card(
            k,
            snapshot,
            app.selected_device.as_ref(),
        ))
        .child(recent_activity_grid(k, snapshot, active_connected));

    if app.prefs.advanced_mode {
        let roster = effective_roster(snapshot, active_connected.map(|d| &d.device_id));
        stack = stack.child(adapter_coverage_card(k, roster));
    }

    stack
}

fn kpi_grid(k: &Kit, status: &DaemonStatus) -> El {
    let connected_paired = status.paired.iter().filter(|d| d.connected).count();
    let total_paired = status.paired.len();
    let pending_count = status.pending_pairings.len();
    let transfer_count = status.transfers.len();

    el().w_full()
        .auto_fit_columns(210.0)
        .gap(SPACE_MD)
        .child(widgets::kpi_card(
            k,
            "Daemon Engine",
            "Running",
            Some(&format!(
                "v{}  â€¢  PID {}  â€¢  up {}",
                status.version,
                status.pid,
                format_uptime(status.uptime_secs)
            )),
            Tone::Success,
        ))
        .child(widgets::kpi_card(
            k,
            "Connected Peers",
            format!("{connected_paired} / {total_paired}"),
            Some("TLS 1.3 pinned links"),
            if connected_paired == 0 {
                Tone::Neutral
            } else {
                Tone::Success
            },
        ))
        .child(widgets::kpi_card(
            k,
            "Pending Pairings",
            pending_count.to_string(),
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
        ))
        .child(widgets::kpi_card(
            k,
            "Active Transfers",
            transfer_count.to_string(),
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
        ))
}

fn quick_actions_card(k: &Kit, active_connected: Option<&PairedDevice>) -> El {
    let subtitle = match active_connected {
        Some(peer) => format!(
            "Target connected peer: {} ({})",
            peer.device_name, peer.device_type
        ),
        None => {
            "Connect a paired peer in Devices & Pairing to enable instant remote actions".to_owned()
        }
    };
    let target_id = active_connected.map(|d| d.device_id.clone());
    let has_peer = target_id.is_some();

    let ping_id = target_id.clone();
    let ping_btn = Button::new("Ping Peer")
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_SEND)
        .disabled(!has_peer)
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            if let Some(id) = &ping_id {
                s.send(WorkerCommand::PluginAction {
                    device_id: id.clone(),
                    action: PluginAction::Ping { message: None },
                    quiet: false,
                });
            }
        })
        .build(k)
        .key("overview-quick-ping");

    let ring_id = target_id.clone();
    let ring_btn = Button::new("Ring Phone")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .disabled(!has_peer)
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            if let Some(id) = &ring_id {
                s.send(WorkerCommand::PluginAction {
                    device_id: id.clone(),
                    action: PluginAction::FindMyPhone,
                    quiet: false,
                });
            }
        })
        .build(k)
        .key("overview-quick-ring");

    let files_id = target_id.clone();
    let share_files_btn = Button::new("Share Filesâ€¦")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_SHARE)
        .disabled(!has_peer)
        .on_press(move |s: &mut HandfastApp, tx: &mut Tx| {
            if let Some(id) = &files_id {
                s.open_share_files_dialog(id.clone(), tx);
            }
        })
        .build(k)
        .key("overview-quick-share-files");

    let folder_id = target_id;
    let share_folder_btn = Button::new("Share Folderâ€¦")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .icon(&glyphs::FOLDER_OPEN)
        .disabled(!has_peer)
        .on_press(move |s: &mut HandfastApp, tx: &mut Tx| {
            if let Some(id) = &folder_id {
                s.open_share_folder_dialog(id.clone(), tx);
            }
        })
        .build(k)
        .key("overview-quick-share-folder");

    let clip_btn = Button::new("Share Clipboard")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .help("Push local clipboard files, URL, or text to target peer (Ctrl+V)")
        .disabled(!has_peer)
        .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
            s.trigger_quick_share_clipboard(tx);
        })
        .build(k)
        .key("overview-quick-clipboard");

    let refresh_btn = Button::new("Refresh Snapshot")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_REFRESH)
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::Refresh);
        })
        .build(k)
        .key("overview-quick-refresh");

    let bar = row()
        .w_full()
        .gap(SPACE_SM)
        .center_y()
        .flex_wrap()
        .child(ping_btn)
        .child(ring_btn)
        .child(share_files_btn)
        .child(share_folder_btn)
        .child(clip_btn)
        .child(refresh_btn);

    widgets::section_card(k, "Quick Actions", Some(&subtitle), None, bar)
}

fn this_device_card(app: &HandfastApp, k: &Kit, status: &DaemonStatus) -> El {
    let id_summary = &status.identity;
    let open_incoming = Button::new("Open Incoming Folder")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .icon(&glyphs::FOLDER_OPEN)
        .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
            s.open_incoming_folder(tx);
        })
        .build(k)
        .key("overview-identity-open-incoming");

    let dl = DescriptionList::new()
        .key("overview-local-identity-dl")
        .label("Local desktop identity")
        .item("Device Name", id_summary.device_name.clone())
        .item("Form Factor", id_summary.device_type.clone())
        .item_mono(
            "Protocol & Port",
            format!("KDE Connect v8  â€¢  TCP {}", id_summary.tcp_port),
        )
        .item_mono("Incoming Folder", status.incoming_dir.display().to_string())
        .dividers(true)
        .build(k);

    let mut body = col().w_full().gap(SPACE_SM).child(dl);

    if app.prefs.advanced_mode {
        let dev_id_str = id_summary.device_id.to_string();
        let fp_str = id_summary.fingerprint.clone();

        let copy_id = CopyButton::new(dev_id_str.clone())
            .bind(&app.overview_view.copy_id_state, |s: &mut HandfastApp| {
                &mut s.overview_view.copy_id_state
            })
            .show_label(true)
            .label("Copy Device ID")
            .copied_label("Copied ID")
            .control_size(ControlSize::Regular)
            .build(k);

        let copy_fp = CopyButton::new(fp_str.clone())
            .bind(&app.overview_view.copy_fp_state, |s: &mut HandfastApp| {
                &mut s.overview_view.copy_fp_state
            })
            .show_label(true)
            .label("Copy Fingerprint")
            .copied_label("Copied SHA-256")
            .control_size(ControlSize::Regular)
            .build(k);

        let crypto_well = widgets::code_well(
            k,
            col()
                .w_full()
                .gap(SPACE_XS)
                .child(
                    row()
                        .w_full()
                        .gap(SPACE_SM)
                        .center_y()
                        .justify_between()
                        .flex_wrap()
                        .child(
                            text(format!("Device ID: {dev_id_str}"))
                                .font(k.ty.mono)
                                .color(k.c.text_base)
                                .shrink()
                                .wrap_anywhere()
                                .selectable(true),
                        )
                        .child(copy_id),
                )
                .child(
                    row()
                        .w_full()
                        .gap(SPACE_SM)
                        .center_y()
                        .justify_between()
                        .flex_wrap()
                        .child(
                            text(format!("TLS SHA-256: {fp_str}"))
                                .font(k.ty.mono)
                                .color(k.c.text_muted)
                                .shrink()
                                .wrap_anywhere()
                                .selectable(true),
                        )
                        .child(copy_fp),
                ),
        );
        body = body.child(crypto_well);
    }

    widgets::section_card(
        k,
        "This Desktop",
        Some("Local KDE Connect v8 identity and download destination"),
        Some(open_incoming),
        body,
    )
}

fn connected_peers_card(k: &Kit, snapshot: &GuiSnapshot, selected_device: Option<&DeviceId>) -> El {
    let connected_peers: Vec<&PairedDevice> = snapshot
        .status
        .paired
        .iter()
        .filter(|d| d.connected)
        .collect();

    let manage_btn = Button::new("Manage Devices")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_DEVICES)
        .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
            s.apply_jump(ViewJump::GoTo(NavView::Devices), tx);
        })
        .build(k)
        .key("overview-manage-devices");

    if connected_peers.is_empty() {
        let empty = text(
            "No paired peers are currently online. Wake your phone on the same Wi-Fi/LAN or open Devices & Pairing to pair a new device.",
        )
        .font(k.ty.ui)
        .color(k.c.text_muted)
        .wrap();
        return widgets::section_card(
            k,
            "Connected Paired Devices",
            Some("Live battery, cellular signal, and quick peer controls"),
            Some(manage_btn),
            empty,
        );
    }

    let resolved_target = resolve_active_device(snapshot, selected_device).map(|d| &d.device_id);
    let mut grid = col().w_full().gap(SPACE_SM);
    for peer in connected_peers {
        let tel = device_telemetry(snapshot, &peer.device_id);
        let is_target = resolved_target == Some(&peer.device_id);
        grid = grid.child(render_connected_peer_tile(k, peer, tel, is_target));
    }

    widgets::section_card(
        k,
        "Connected Paired Devices",
        Some("Live battery, dual-SIM cellular signal, and peer shortcuts"),
        Some(manage_btn),
        grid,
    )
}

fn render_connected_peer_tile(
    k: &Kit,
    peer: &PairedDevice,
    tel: Option<&DeviceTelemetry>,
    is_target: bool,
) -> El {
    let mut badges = row()
        .gap(SPACE_XS)
        .center_y()
        .flex_wrap()
        .child(widgets::status_pill(
            k,
            peer.device_type.clone(),
            Tone::Neutral,
        ))
        .child(widgets::status_pill(k, "Connected", Tone::Success));

    if is_target {
        badges = badges.child(widgets::status_pill(k, "Active Target", Tone::Accent));
    }
    if let Some(true) = tel.and_then(|t| t.peer_locked) {
        badges = badges.child(widgets::status_pill(k, "Screen Locked", Tone::Warning));
    }

    let charge = tel.and_then(|t| t.battery.as_ref()).and_then(|b| b.charge);
    let charging = tel
        .and_then(|t| t.battery.as_ref())
        .is_some_and(|b| b.charging);
    let mut telemetry_strip = row()
        .gap(SPACE_MD)
        .center_y()
        .flex_wrap()
        .child(widgets::battery_gauge(k, charge, charging));

    if let Some(conn) = tel.and_then(|t| t.connectivity.as_ref()) {
        for sub in &conn.subscriptions {
            let label = if conn.subscriptions.len() > 1 {
                format!("SIM {} {}", sub.slot_id, sub.network_type)
            } else {
                sub.network_type.clone()
            };
            telemetry_strip = telemetry_strip.child(widgets::signal_bars(
                k,
                i32::from(sub.signal_strength),
                Some(&label),
            ));
        }
    }

    let id_for_select = peer.device_id.clone();
    let id_for_ping = peer.device_id.clone();
    let id_for_ring = peer.device_id.clone();
    let id_for_share = peer.device_id.clone();
    let id_for_plugins = peer.device_id.clone();
    let short_key = peer.device_id.as_str();

    let mut actions = row().gap(SPACE_XS).center_y().flex_wrap();
    if !is_target {
        actions = actions.child(
            Button::new("Set Target")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .help(format!("Target {}", peer.device_name))
                .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                    s.select_device(Some(id_for_select.clone()));
                })
                .build(k)
                .key(format!("ov-peer-target-{short_key}")),
        );
    }
    actions = actions
        .child(
            Button::new("Ping")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .help(format!("Send ping to {}", peer.device_name))
                .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                    s.send(WorkerCommand::PluginAction {
                        device_id: id_for_ping.clone(),
                        action: PluginAction::Ping { message: None },
                        quiet: false,
                    });
                })
                .build(k)
                .key(format!("ov-peer-ping-{short_key}")),
        )
        .child(
            Button::new("Ring")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .help(format!("Ring {}", peer.device_name))
                .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                    s.send(WorkerCommand::PluginAction {
                        device_id: id_for_ring.clone(),
                        action: PluginAction::FindMyPhone,
                        quiet: false,
                    });
                })
                .build(k)
                .key(format!("ov-peer-ring-{short_key}")),
        )
        .child(
            Button::new("Share")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .help(format!("Send files to {}", peer.device_name))
                .on_press(move |s: &mut HandfastApp, tx: &mut Tx| {
                    s.apply_jump(ViewJump::ShareFilesFor(id_for_share.clone()), tx);
                })
                .build(k)
                .key(format!("ov-peer-share-{short_key}")),
        )
        .child(
            Button::new("Plugins")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .help(format!("Configure 31 plugins for {}", peer.device_name))
                .on_press(move |s: &mut HandfastApp, tx: &mut Tx| {
                    s.apply_jump(ViewJump::PluginsFor(id_for_plugins.clone()), tx);
                })
                .build(k)
                .key(format!("ov-peer-plugins-{short_key}")),
        );

    col()
        .w_full()
        .padding(12.0)
        .gap(SPACE_SM)
        .radius(CARD_RADIUS)
        .fill(k.c.layer_02)
        .border(
            1.0,
            if is_target {
                k.c.border_focus
            } else {
                k.c.border_muted
            },
        )
        .child(
            row()
                .w_full()
                .gap(SPACE_SM)
                .center_y()
                .justify_between()
                .flex_wrap()
                .child(
                    text(peer.device_name.clone())
                        .font(theme::card_title_style(k))
                        .color(k.c.text_base),
                )
                .child(badges),
        )
        .child(
            row()
                .w_full()
                .gap(SPACE_MD)
                .center_y()
                .justify_between()
                .flex_wrap()
                .child(telemetry_strip)
                .child(actions),
        )
}

fn recent_activity_grid(
    k: &Kit,
    snapshot: &GuiSnapshot,
    active_connected: Option<&PairedDevice>,
) -> El {
    let transfers_card = build_recent_transfers_card(k, &snapshot.status.transfers);
    let notifs_card = build_recent_notifications_card(k, snapshot, active_connected);

    el().w_full()
        .auto_fit_columns(320.0)
        .gap(SPACE_MD)
        .child(transfers_card)
        .child(notifs_card)
}

fn build_recent_transfers_card(k: &Kit, transfers: &[TransferSummary]) -> El {
    let open_share = Button::new("Open Transfers")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
            s.apply_jump(ViewJump::GoTo(NavView::Share), tx);
        })
        .build(k)
        .key("overview-open-share");

    let body = if transfers.is_empty() {
        text("No active payload transfers. Drop files or folders anywhere on the window to stream.")
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .wrap()
    } else {
        let mut list = col().w_full().gap(SPACE_XS);
        for tr in transfers.iter().take(4) {
            let dir_label = match tr.direction.as_deref() {
                Some("inbound") => "Receiving",
                Some("outbound") => "Sending",
                _ => "Streaming",
            };
            let name = tr
                .filename
                .clone()
                .unwrap_or_else(|| format!("Transfer #{}", tr.transfer_id));
            let progress_str = match tr.total {
                Some(total) if total > 0 => {
                    format!(
                        "{} / {}",
                        format_byte_size(tr.bytes),
                        format_byte_size(total)
                    )
                }
                _ => format_byte_size(tr.bytes),
            };
            list = list.child(
                row()
                    .w_full()
                    .gap(SPACE_SM)
                    .center_y()
                    .justify_between()
                    .child(widgets::status_pill(k, dir_label, Tone::Info))
                    .child(
                        text(name)
                            .font(k.ty.ui_medium)
                            .color(k.c.text_base)
                            .grow(1.0)
                            .shrink()
                            .truncate(),
                    )
                    .child(text(progress_str).font(k.ty.mono).color(k.c.text_muted)),
            );
        }
        list
    };

    widgets::section_card(
        k,
        "In-Flight Transfers",
        Some("Live TLS payload stream summary"),
        Some(open_share),
        body,
    )
}

fn build_recent_notifications_card(
    k: &Kit,
    snapshot: &GuiSnapshot,
    active_connected: Option<&PairedDevice>,
) -> El {
    let open_messaging = Button::new("Open Notifications")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
            s.apply_jump(ViewJump::GoTo(NavView::Messaging), tx);
        })
        .build(k)
        .key("overview-open-messaging");

    let notifs = active_connected
        .and_then(|d| device_telemetry(snapshot, &d.device_id))
        .map_or(&[][..], |t| t.notifications.as_slice());

    let body = if notifs.is_empty() {
        text("No active mirrored phone notifications for the selected peer.")
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .wrap()
    } else {
        let mut list = col().w_full().gap(SPACE_XS);
        for n in notifs.iter().take(4) {
            list = list.child(
                row()
                    .w_full()
                    .gap(SPACE_SM)
                    .center_y()
                    .child(widgets::status_pill(k, n.app_name.clone(), Tone::Accent))
                    .child(
                        text(format!("{}: {}", n.title, n.text))
                            .font(k.ty.ui)
                            .color(k.c.text_base)
                            .grow(1.0)
                            .shrink()
                            .truncate(),
                    ),
            );
        }
        list
    };

    widgets::section_card(
        k,
        "Recent Mirrored Notifications",
        Some("Latest active alerts from the target phone"),
        Some(open_messaging),
        body,
    )
}

fn adapter_coverage_card(k: &Kit, slots: &[PluginSlotStatus]) -> El {
    let items = summarize_adapter_coverage(slots);
    let supported_plugins = slots.iter().filter(|s| s.desktop_supported).count();

    let inspect_btn = Button::new("Inspect All 31 Plugins")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_PLUGINS)
        .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
            s.apply_jump(ViewJump::GoTo(NavView::Plugins), tx);
        })
        .build(k)
        .key("overview-inspect-plugins");

    let mut chips = row().w_full().gap(SPACE_SM).center_y().flex_wrap();
    for item in items {
        let tone = if item.supported {
            Tone::Success
        } else {
            Tone::Warning
        };
        let label = format!(
            "{}: {}/{}",
            item.requirement, item.enabled_plugins, item.total_plugins
        );
        chips = chips.child(widgets::status_pill(k, label, tone));
    }

    widgets::section_card(
        k,
        "Host Platform Adapter Coverage",
        Some(&format!(
            "{supported_plugins} / {} plugins supported by active Linux desktop adapters (Advanced view)",
            slots.len()
        )),
        Some(inspect_btn),
        chips,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(name: &str, req: &str, supported: bool, enabled: bool) -> PluginSlotStatus {
        PluginSlotStatus {
            name: name.to_string(),
            summary: name.to_string(),
            enabled,
            healthy: true,
            desktop_supported: supported,
            requirement: req.to_string(),
            incoming: Vec::new(),
            outgoing: Vec::new(),
            failure_reason: None,
        }
    }

    #[test]
    fn summarize_adapter_coverage_groups_requirements_and_counts_enabled_supported_slots() {
        let slots = vec![
            slot("ping", "none", true, true),
            slot("battery", "none", true, false),
            slot("virtualmonitor", "display", false, true),
        ];
        let summary = summarize_adapter_coverage(&slots);
        assert_eq!(summary.len(), 2);
        assert_eq!(
            summary[0],
            AdapterCoverageItem {
                requirement: "display".to_string(),
                supported: false,
                enabled_plugins: 0,
                total_plugins: 1,
            }
        );
        assert_eq!(
            summary[1],
            AdapterCoverageItem {
                requirement: "none".to_string(),
                supported: true,
                enabled_plugins: 1,
                total_plugins: 2,
            }
        );
    }
}
