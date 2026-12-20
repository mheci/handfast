//! View 2: Devices & Pairing Management â€” incoming & outbound SAS verification,
//! paired TLS certificate directory with two-step unpair, custom ping & ring,
//! search/filter, nearby discovered LAN peers, and `advanced_mode` diagnostics.

use std::collections::BTreeMap;

use handfast_proto::DeviceId;
use handfast_runtime::{DeviceTelemetry, PluginAction};
use rune::{col, row, text, El, TextEdit, Tx};
use rune_kit::{glyphs, Button, ButtonVariant, ControlSize, Kit, TextInput};

use crate::control::{DeviceSummary, GuiSnapshot, PairedDevice, PairingSummary};
use crate::gui::theme::{self, Tone, CARD_RADIUS, SPACE_MD, SPACE_SM, SPACE_XS};
use crate::gui::widgets;
use crate::gui::worker::WorkerCommand;
use crate::gui::HandfastApp;

use super::{device_telemetry, resolve_active_device, running_snapshot, ViewJump};

/// Persistent UI state for the Devices & Pairing workspace.
#[derive(Debug, Default)]
pub struct DevicesViewState {
    /// Substring filter input for paired and nearby devices.
    pub search_edit: TextEdit,
    /// Optional custom message body sent with `Ping`.
    pub custom_ping_edit: TextEdit,
    /// Device ID currently awaiting second-click confirmation to unpair.
    pub confirm_unpair: Option<DeviceId>,
    /// Outbound SAS verification keys returned by `PairRequest`, keyed by device ID.
    pub outbound_sas_keys: BTreeMap<String, String>,
}

impl DevicesViewState {
    /// Remove any outbound SAS verification key banners for peers that are now paired.
    pub fn prune_completed_outbound_sas(&mut self, paired_ids: &[DeviceId]) {
        self.outbound_sas_keys
            .retain(|dev_id, _| !paired_ids.iter().any(|p| p.as_str() == dev_id.as_str()));
    }

    /// Return the normalized optional custom ping message (`None` when blank).
    #[must_use]
    pub fn custom_ping_message(&self) -> Option<String> {
        let trimmed = self.custom_ping_edit.text.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }
}

/// Case-insensitive substring filter matching device name, form factor, or device ID.
#[must_use]
pub fn matches_device_query(query: &str, name: &str, device_type: &str, device_id: &str) -> bool {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return true;
    }
    name.to_ascii_lowercase().contains(&needle)
        || device_type.to_ascii_lowercase().contains(&needle)
        || device_id.to_ascii_lowercase().contains(&needle)
}

/// Render the Devices & Pairing workspace.
#[must_use]
pub fn view(app: &HandfastApp, k: &Kit, _overlays: &mut Vec<El>) -> El {
    let Some(snapshot) = running_snapshot(&app.state) else {
        let start_btn = Button::new("Start Daemon")
            .variant(ButtonVariant::Submit)
            .on_press(|s: &mut HandfastApp, _tx: &mut Tx| s.send(WorkerCommand::Start))
            .build(k)
            .key("devices-empty-start-daemon");
        return widgets::empty_state_card(
            k,
            "Daemon Not Running",
            "Start Handfast to discover nearby devices and manage pairings.",
            Some(start_btn),
        );
    };

    let mut stack = col()
        .w_full()
        .gap(SPACE_MD)
        .child(search_and_ping_bar(app, k));

    if snapshot.status.truncated {
        stack = stack.child(widgets::tinted_callout(
            k,
            Tone::Warning,
            "Peer Roster Truncated (128-Device Safety Cap)",
            "The daemon capped the active status snapshot at 128 peers. Filter by name or Device ID below to locate a specific endpoint.",
            None,
        ));
    }

    if !app.devices_view.outbound_sas_keys.is_empty() {
        stack = stack.child(outbound_sas_section(app, k, snapshot));
    }

    if !snapshot.status.pending_pairings.is_empty() {
        stack = stack.child(pending_pairings_section(
            app,
            k,
            &snapshot.status.pending_pairings,
        ));
    }

    stack = stack
        .child(paired_devices_section(app, k, snapshot))
        .child(nearby_unpaired_section(app, k, snapshot));

    stack
}

fn search_and_ping_bar(app: &HandfastApp, k: &Kit) -> El {
    let refresh_btn = Button::new("Rescan LAN")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_REFRESH)
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::Refresh);
        })
        .build(k)
        .key("devices-rescan-btn");

    let inputs = row()
        .w_full()
        .gap(SPACE_SM)
        .items_center()
        .flex_wrap()
        .child(
            col().grow(1.0).min_w(220.0).child(
                TextInput::new(&app.devices_view.search_edit)
                    .label("Filter paired and nearby devices")
                    .placeholder("Search devices by name, form factor, or Device IDâ€¦")
                    .width(None)
                    .leading_icon(&glyphs::SEARCH)
                    .clear_button()
                    .clear_button_label("Clear device filter")
                    .on_edit(|s: &mut HandfastApp| &mut s.devices_view.search_edit)
                    .build(k),
            ),
        )
        .child(
            col().grow(1.0).min_w(220.0).child(
                TextInput::new(&app.devices_view.custom_ping_edit)
                    .label("Optional custom ping message")
                    .placeholder("Optional custom message sent with Pingâ€¦")
                    .width(None)
                    .clear_button()
                    .clear_button_label("Clear custom ping message")
                    .on_edit(|s: &mut HandfastApp| &mut s.devices_view.custom_ping_edit)
                    .build(k),
            ),
        );

    widgets::section_card(
        k,
        "Filter & Custom Ping",
        Some("Filter paired or nearby LAN endpoints and customize outbound Ping alerts"),
        Some(refresh_btn),
        inputs,
    )
}

fn outbound_sas_section(app: &HandfastApp, k: &Kit, snapshot: &GuiSnapshot) -> El {
    let mut list = col().w_full().gap(SPACE_SM);
    for (dev_id_str, sas_key) in &app.devices_view.outbound_sas_keys {
        let peer_name = snapshot
            .status
            .connected
            .iter()
            .find(|c| c.device_id.as_str() == dev_id_str.as_str())
            .map_or_else(|| dev_id_str.clone(), |c| c.device_name.clone());
        let key_cancel = dev_id_str.clone();

        let cancel_btn = Button::new("Cancel Request")
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Regular)
            .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                s.devices_view.outbound_sas_keys.remove(&key_cancel);
                if let Ok(parsed) = DeviceId::new(&key_cancel) {
                    s.send(WorkerCommand::Unpair { device_id: parsed });
                }
            })
            .build(k)
            .key(format!("devices-cancel-outbound-{dev_id_str}"));

        let card = col()
            .w_full()
            .padding(12.0)
            .gap(SPACE_SM)
            .radius(CARD_RADIUS)
            .fill(k.c.layer_02)
            .border(1.0, k.c.warning.border)
            .child(
                row()
                    .w_full()
                    .gap(SPACE_SM)
                    .center_y()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        row()
                            .gap(SPACE_SM)
                            .center_y()
                            .child(
                                text(format!("Awaiting approval on {peer_name}"))
                                    .font(theme::card_title_style(k))
                                    .color(k.c.text_base),
                            )
                            .child(widgets::status_pill(
                                k,
                                "Outbound SAS Verification",
                                Tone::Warning,
                            )),
                    )
                    .child(cancel_btn),
            )
            .child(widgets::code_well(
                k,
                col()
                    .w_full()
                    .items_center()
                    .gap(2.0)
                    .child(
                        text("CONFIRM THIS 8-CHAR KEY MATCHES YOUR PHONE")
                            .font(k.ty.small_medium)
                            .color(k.c.text_muted),
                    )
                    .child(
                        text(sas_key.clone())
                            .font(theme::heading_lg(k))
                            .color(k.c.warning.fg)
                            .selectable(true),
                    ),
            ));
        list = list.child(card);
    }

    widgets::section_card(
        k,
        "Outbound Pairing Verification",
        Some("Accept the prompt on the remote device only if the 8-character SAS code matches"),
        None,
        list,
    )
}

fn pending_pairings_section(app: &HandfastApp, k: &Kit, pending: &[PairingSummary]) -> El {
    let pill = widgets::status_pill(k, format!("{} Pending", pending.len()), Tone::Warning);
    let mut list = col().w_full().gap(SPACE_SM);

    for req in pending {
        let sas = req.verification_key.as_deref().unwrap_or("--------");
        let short_key = req.device_id.as_str();
        let id_accept = req.device_id.clone();
        let fp_accept = req.fingerprint.clone();
        let id_reject = req.device_id.clone();
        let fp_reject = req.fingerprint.clone();

        let accept_btn = Button::new("Accept & Pin TLS Cert")
            .variant(ButtonVariant::Submit)
            .control_size(ControlSize::Regular)
            .help(format!("Accept pairing from {}", req.device_name))
            .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                s.send(WorkerCommand::PairingDecision {
                    device_id: id_accept.clone(),
                    accept: true,
                    fingerprint: fp_accept.clone(),
                });
            })
            .build(k)
            .key(format!("devices-accept-{short_key}"));

        let reject_btn = Button::new("Reject")
            .variant(ButtonVariant::Danger)
            .control_size(ControlSize::Regular)
            .help(format!("Reject pairing from {}", req.device_name))
            .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                s.send(WorkerCommand::PairingDecision {
                    device_id: id_reject.clone(),
                    accept: false,
                    fingerprint: fp_reject.clone(),
                });
            })
            .build(k)
            .key(format!("devices-reject-{short_key}"));

        let mut card = col()
            .w_full()
            .padding(12.0)
            .gap(SPACE_SM)
            .radius(CARD_RADIUS)
            .fill(k.c.layer_02)
            .border(1.0, k.c.warning.border)
            .child(
                row()
                    .w_full()
                    .gap(SPACE_SM)
                    .center_y()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        row()
                            .gap(SPACE_SM)
                            .center_y()
                            .child(
                                text(req.device_name.clone())
                                    .font(theme::card_title_style(k))
                                    .color(k.c.text_base),
                            )
                            .child(widgets::status_pill(
                                k,
                                "Incoming SAS Prompt",
                                Tone::Warning,
                            )),
                    )
                    .child(
                        row()
                            .gap(SPACE_SM)
                            .center_y()
                            .child(reject_btn)
                            .child(accept_btn),
                    ),
            )
            .child(widgets::code_well(
                k,
                col()
                    .w_full()
                    .items_center()
                    .gap(2.0)
                    .child(
                        text("8-CHARACTER SAS VERIFICATION KEY")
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

        if app.prefs.advanced_mode {
            let fp_copy = req.fingerprint.clone();
            let copy_fp_btn = Button::new("Copy SHA-256")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .help(format!("Copy TLS fingerprint for {}", req.device_name))
                .on_press(move |s: &mut HandfastApp, tx: &mut Tx| {
                    tx.copy(fp_copy.clone());
                    s.toasts.info("Copied peer TLS SHA-256 fingerprint.");
                })
                .build(k)
                .key(format!("devices-pending-copy-fp-{short_key}"));

            card = card.child(
                row()
                    .w_full()
                    .gap(SPACE_SM)
                    .center_y()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        text(format!(
                            "ID: {}  â€¢  SHA-256: {}",
                            req.device_id, req.fingerprint
                        ))
                        .font(k.ty.mono)
                        .color(k.c.text_muted)
                        .shrink()
                        .wrap_anywhere()
                        .selectable(true),
                    )
                    .child(copy_fp_btn),
            );
        }

        list = list.child(card);
    }

    widgets::section_card(
        k,
        "Pending Pairing Requests",
        Some("Verify the 8-character SAS code matches on both screens before accepting"),
        Some(pill),
        list,
    )
}

fn paired_devices_section(app: &HandfastApp, k: &Kit, snapshot: &GuiSnapshot) -> El {
    let query = &app.devices_view.search_edit.text;
    let filtered: Vec<&PairedDevice> = snapshot
        .status
        .paired
        .iter()
        .filter(|d| {
            matches_device_query(query, &d.device_name, &d.device_type, d.device_id.as_str())
        })
        .collect();

    let pill = widgets::status_pill(
        k,
        format!("{} Paired", snapshot.status.paired.len()),
        Tone::Accent,
    );

    if filtered.is_empty() {
        let msg = if snapshot.status.paired.is_empty() {
            "No paired devices stored in state.db yet. Send a pairing request to a nearby device below or initiate pairing from KDE Connect on your phone."
        } else {
            "No paired devices match the current filter."
        };
        return widgets::section_card(
            k,
            "Paired Devices",
            Some("Trusted TLS 1.3 certificate pins persisted in state.db"),
            Some(pill),
            text(msg).font(k.ty.ui).color(k.c.text_muted).wrap(),
        );
    }

    let resolved_target =
        resolve_active_device(snapshot, app.selected_device.as_ref()).map(|d| &d.device_id);
    let mut list = col().w_full().gap(SPACE_SM);
    for dev in filtered {
        let tel = device_telemetry(snapshot, &dev.device_id);
        let is_target = resolved_target == Some(&dev.device_id);
        let awaiting_unpair = app.devices_view.confirm_unpair.as_ref() == Some(&dev.device_id);
        list = list.child(render_paired_device_row(
            k,
            dev,
            tel,
            is_target,
            awaiting_unpair,
            app.prefs.advanced_mode,
        ));
    }

    widgets::section_card(
        k,
        "Paired Devices",
        Some("Trusted TLS 1.3 certificate pins persisted in state.db"),
        Some(pill),
        list,
    )
}

fn render_paired_device_row(
    k: &Kit,
    dev: &PairedDevice,
    tel: Option<&DeviceTelemetry>,
    is_target: bool,
    awaiting_unpair: bool,
    advanced_mode: bool,
) -> El {
    let conn_tone = theme::connection_tone(dev.connected, true);
    let mut badges = row()
        .gap(SPACE_XS)
        .center_y()
        .flex_wrap()
        .child(widgets::status_pill(
            k,
            dev.device_type.clone(),
            Tone::Neutral,
        ))
        .child(widgets::status_pill(
            k,
            if dev.connected {
                "Connected"
            } else {
                "Offline"
            },
            conn_tone,
        ));

    if is_target {
        badges = badges.child(widgets::status_pill(k, "Active Target", Tone::Accent));
    }
    if advanced_mode {
        badges = badges.child(widgets::status_pill(
            k,
            "Protocol v8 â€¢ TLS 1.3",
            Tone::Info,
        ));
    }

    let mut telemetry_row = row().gap(SPACE_MD).center_y().flex_wrap();
    if dev.connected {
        let charge = tel.and_then(|t| t.battery.as_ref()).and_then(|b| b.charge);
        let charging = tel
            .and_then(|t| t.battery.as_ref())
            .is_some_and(|b| b.charging);
        telemetry_row = telemetry_row.child(widgets::battery_gauge(k, charge, charging));
        if let Some(conn) = tel.and_then(|t| t.connectivity.as_ref()) {
            for sub in &conn.subscriptions {
                telemetry_row = telemetry_row.child(widgets::signal_bars(
                    k,
                    i32::from(sub.signal_strength),
                    Some(&sub.network_type),
                ));
            }
        }
    } else {
        telemetry_row = telemetry_row.child(
            text("Certificate pinned â€¢ Waiting for LAN reconnection")
                .font(k.ty.text_xsmall)
                .color(k.c.text_muted),
        );
    }

    let short_key = dev.device_id.as_str();
    let id_target = dev.device_id.clone();
    let id_ping = dev.device_id.clone();
    let id_ring = dev.device_id.clone();
    let id_share = dev.device_id.clone();
    let id_plugins = dev.device_id.clone();

    let mut actions = row().gap(SPACE_XS).center_y().flex_wrap();
    if !is_target {
        actions = actions.child(
            Button::new("Set Target")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .help(format!("Select {} as active target", dev.device_name))
                .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                    s.select_device(Some(id_target.clone()));
                })
                .build(k)
                .key(format!("dev-target-{short_key}")),
        );
    }
    actions = actions
        .child(
            Button::new("Ping")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .disabled(!dev.connected)
                .help(format!("Send ping to {}", dev.device_name))
                .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                    let message = s.devices_view.custom_ping_message();
                    s.send(WorkerCommand::PluginAction {
                        device_id: id_ping.clone(),
                        action: PluginAction::Ping { message },
                        quiet: false,
                    });
                })
                .build(k)
                .key(format!("dev-ping-{short_key}")),
        )
        .child(
            Button::new("Ring")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .disabled(!dev.connected)
                .help(format!("Ring {}", dev.device_name))
                .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                    s.send(WorkerCommand::PluginAction {
                        device_id: id_ring.clone(),
                        action: PluginAction::FindMyPhone,
                        quiet: false,
                    });
                })
                .build(k)
                .key(format!("dev-ring-{short_key}")),
        )
        .child(
            Button::new("Share Files")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .disabled(!dev.connected)
                .help(format!("Share files with {}", dev.device_name))
                .on_press(move |s: &mut HandfastApp, tx: &mut Tx| {
                    s.apply_jump(ViewJump::ShareFilesFor(id_share.clone()), tx);
                })
                .build(k)
                .key(format!("dev-share-{short_key}")),
        )
        .child(
            Button::new("Plugins")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .help(format!("Configure 31 plugins for {}", dev.device_name))
                .on_press(move |s: &mut HandfastApp, tx: &mut Tx| {
                    s.apply_jump(ViewJump::PluginsFor(id_plugins.clone()), tx);
                })
                .build(k)
                .key(format!("dev-plugins-{short_key}")),
        );

    if awaiting_unpair {
        let id_confirm = dev.device_id.clone();
        actions = actions
            .child(
                Button::new("Confirm Unpair")
                    .variant(ButtonVariant::Danger)
                    .control_size(ControlSize::Regular)
                    .help(format!(
                        "Remove trusted TLS certificate pin for {}",
                        dev.device_name
                    ))
                    .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                        s.devices_view.confirm_unpair = None;
                        s.send(WorkerCommand::Unpair {
                            device_id: id_confirm.clone(),
                        });
                    })
                    .build(k)
                    .key(format!("dev-unpair-confirm-{short_key}")),
            )
            .child(
                Button::new("Cancel")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Regular)
                    .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
                        s.devices_view.confirm_unpair = None;
                    })
                    .build(k)
                    .key(format!("dev-unpair-cancel-{short_key}")),
            );
    } else {
        let id_arm = dev.device_id.clone();
        actions = actions.child(
            Button::new("Unpair")
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .help(format!("Unpair {}", dev.device_name))
                .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                    s.devices_view.confirm_unpair = Some(id_arm.clone());
                })
                .build(k)
                .key(format!("dev-unpair-arm-{short_key}")),
        );
    }

    let mut card = col()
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
                    text(dev.device_name.clone())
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
                .child(telemetry_row)
                .child(actions),
        );

    if advanced_mode {
        let id_str = dev.device_id.to_string();
        let id_copy = id_str.clone();
        let copy_id_btn = Button::new("Copy Device ID")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Regular)
            .help(format!("Copy Device ID for {}", dev.device_name))
            .on_press(move |s: &mut HandfastApp, tx: &mut Tx| {
                tx.copy(id_copy.clone());
                s.toasts.info("Copied peer Device ID.");
            })
            .build(k)
            .key(format!("dev-copy-id-{short_key}"));

        card = card.child(
            row()
                .w_full()
                .gap(SPACE_SM)
                .center_y()
                .justify_between()
                .flex_wrap()
                .child(
                    text(format!("Device ID: {id_str}"))
                        .font(k.ty.mono)
                        .color(k.c.text_muted)
                        .selectable(true),
                )
                .child(copy_id_btn),
        );
    }

    card
}

fn nearby_unpaired_section(app: &HandfastApp, k: &Kit, snapshot: &GuiSnapshot) -> El {
    let query = &app.devices_view.search_edit.text;
    let unpaired: Vec<&DeviceSummary> = snapshot
        .status
        .connected
        .iter()
        .filter(|c| {
            !snapshot
                .status
                .paired
                .iter()
                .any(|p| p.device_id == c.device_id)
                && !snapshot
                    .status
                    .pending_pairings
                    .iter()
                    .any(|p| p.device_id == c.device_id)
        })
        .filter(|c| {
            matches_device_query(query, &c.device_name, &c.device_type, c.device_id.as_str())
        })
        .collect();

    let pill = widgets::status_pill(
        k,
        format!("{} Nearby", unpaired.len()),
        if unpaired.is_empty() {
            Tone::Neutral
        } else {
            Tone::Info
        },
    );

    if unpaired.is_empty() {
        let hint = if app.prefs.advanced_mode {
            "No unpaired peers currently connected on UDP 1716 / TCP 1716â€“1764. Ensure both devices share the same subnet and UDP/TCP 1716â€“1764 are permitted in Settings -> Firewall."
        } else {
            "No unpaired KDE Connect devices currently discovered on your LAN. Open the KDE Connect app on your phone on the same Wi-Fi network."
        };
        return widgets::section_card(
            k,
            "Nearby Discovered Devices",
            Some("Connected LAN endpoints available for protocol v8 TLS pairing"),
            Some(pill),
            text(hint).font(k.ty.ui).color(k.c.text_muted).wrap(),
        );
    }

    let mut list = col().w_full().gap(SPACE_SM);
    for peer in unpaired {
        let short_key = peer.device_id.as_str();
        let already_requested = app
            .devices_view
            .outbound_sas_keys
            .contains_key(peer.device_id.as_str());
        let req_id = peer.device_id.clone();

        let pair_btn = Button::new(if already_requested {
            "SAS Key Sent"
        } else {
            "Request Pairing"
        })
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Regular)
        .disabled(already_requested)
        .help(format!(
            "Send protocol v8 pairing request to {}",
            peer.device_name
        ))
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::PairRequest {
                device_id: req_id.clone(),
            });
        })
        .build(k)
        .key(format!("dev-pair-req-{short_key}"));

        let mut row_card = col()
            .w_full()
            .padding(12.0)
            .gap(SPACE_XS)
            .radius(CARD_RADIUS)
            .fill(k.c.layer_02)
            .border(1.0, k.c.border_muted)
            .child(
                row()
                    .w_full()
                    .gap(SPACE_SM)
                    .center_y()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        row()
                            .gap(SPACE_SM)
                            .center_y()
                            .flex_wrap()
                            .child(
                                text(peer.device_name.clone())
                                    .font(theme::card_title_style(k))
                                    .color(k.c.text_base),
                            )
                            .child(widgets::status_pill(
                                k,
                                peer.device_type.clone(),
                                Tone::Neutral,
                            ))
                            .child(widgets::status_pill(k, "Discovered on LAN", Tone::Info)),
                    )
                    .child(pair_btn),
            );

        if app.prefs.advanced_mode {
            row_card = row_card.child(
                text(format!("Device ID: {}", peer.device_id))
                    .font(k.ty.mono)
                    .color(k.c.text_muted)
                    .selectable(true),
            );
        }

        list = list.child(row_card);
    }

    widgets::section_card(
        k,
        "Nearby Discovered Devices",
        Some("Connected LAN endpoints available for protocol v8 TLS pairing"),
        Some(pill),
        list,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_completed_outbound_sas_drops_newly_paired_ids_and_retains_pending() {
        let paired = DeviceId::new("0123456789abcdef0123456789abcdef").expect("valid id");
        let pending = DeviceId::new("fedcba9876543210fedcba9876543210").expect("valid id");

        let mut state = DevicesViewState::default();
        state
            .outbound_sas_keys
            .insert(paired.to_string(), "11223344".to_string());
        state
            .outbound_sas_keys
            .insert(pending.to_string(), "AABBCCDD".to_string());

        state.prune_completed_outbound_sas(&[paired]);
        assert_eq!(state.outbound_sas_keys.len(), 1);
        assert_eq!(
            state
                .outbound_sas_keys
                .get(pending.as_str())
                .map(String::as_str),
            Some("AABBCCDD")
        );
    }

    #[test]
    fn device_query_and_custom_ping_trim_cleanly() {
        assert!(matches_device_query(
            "  pix ",
            "Pixel 9 Pro",
            "phone",
            "abc"
        ));
        assert!(matches_device_query("PHONE", "Laptop", "phone", "abc"));
        assert!(matches_device_query(
            "deadbeef",
            "Tablet",
            "tablet",
            "00deadbeef11"
        ));
        assert!(!matches_device_query("iphone", "Pixel 9", "phone", "0123"));

        let mut state = DevicesViewState::default();
        assert_eq!(state.custom_ping_message(), None);
        state.custom_ping_edit = TextEdit::new("  Hello from Linux  ");
        assert_eq!(
            state.custom_ping_message().as_deref(),
            Some("Hello from Linux")
        );
    }
}
