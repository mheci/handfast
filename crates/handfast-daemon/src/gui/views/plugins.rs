//! View 7: All-31-Plugins Feature Inclusions & Wire Capability Inspector.
//!
//! Supports both **Global Defaults** (`SetGlobalPluginEnabled`) and **Per-Device
//! Overrides** (`SetDevicePluginEnabled` for any paired peer, online or offline),
//! category and status filtering, bulk enable/reset operations, live runtime
//! health diagnostics, and expandable incoming/outgoing packet inspection.

use std::collections::BTreeSet;

use eframe::egui::{self, ComboBox, CornerRadius, Frame, Margin, RichText, Stroke, Ui};
use handfast_proto::DeviceId;
use handfast_runtime::PluginSlotStatus;

use crate::control::GuiSnapshot;
use crate::gui::theme::{self, Palette, Tone, SPACE_SM, SPACE_XS};
use crate::gui::widgets;
use crate::gui::worker::{DaemonState, WorkerCommand};

use super::{device_telemetry, running_snapshot};

/// Target scope for plugin inclusion toggles.
#[derive(Debug, Default, Clone, PartialEq, Eq, Hash)]
pub enum PluginScope {
    /// Edit host-wide defaults applied to all devices without a per-device override.
    #[default]
    GlobalDefaults,
    /// Edit per-device overrides for a specific paired device (online or offline).
    Device(DeviceId),
}

/// Functional grouping across the 31 KDE Connect plugins.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum PluginCategory {
    /// Every plugin in the 31-plugin roster.
    #[default]
    All,
    /// File transfer, clipboard sync, SFTP browse, photo request.
    SharingStorage,
    /// Notifications, SMS, telephony, ModemManager, and vCard contacts.
    MessagingContacts,
    /// MPRIS playback, system volume, and call auto-pause.
    MediaAudio,
    /// Mousepad, remote input/keyboard, presenter, virtual display, Bigscreen.
    InputPresentation,
    /// Ping, ring, battery, cellular signal, RunCommand, lock, screensaver.
    TelemetrySystem,
}

impl PluginCategory {
    const ALL_TABS: [Self; 6] = [
        Self::All,
        Self::SharingStorage,
        Self::MessagingContacts,
        Self::MediaAudio,
        Self::InputPresentation,
        Self::TelemetrySystem,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::All => "All (31)",
            Self::SharingStorage => "Sharing & Storage",
            Self::MessagingContacts => "Messaging & Contacts",
            Self::MediaAudio => "Media & Audio",
            Self::InputPresentation => "Input & Slides",
            Self::TelemetrySystem => "Telemetry & System",
        }
    }

    /// Classify a canonical plugin identifier into its functional category.
    #[must_use]
    pub fn classify(plugin_name: &str) -> Self {
        match plugin_name {
            "share" | "clipboard" | "sftp" | "photo" => Self::SharingStorage,
            "notifications" | "sendnotifications" | "sms" | "contacts" | "telephony"
            | "mmtelephony" => Self::MessagingContacts,
            "mpriscontrol" | "mprisremote" | "systemvolume" | "remotesystemvolume"
            | "pausemusic" => Self::MediaAudio,
            "mousepad" | "remotecontrol" | "remotekeyboard" | "presenter" | "shareinputdevices"
            | "virtualmonitor" | "bigscreen" => Self::InputPresentation,
            _ => Self::TelemetrySystem,
        }
    }
}

/// Secondary status filter for the 31-plugin list.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum PluginStatusFilter {
    /// All plugins in the selected category.
    #[default]
    All,
    /// Currently enabled plugins.
    Enabled,
    /// Currently disabled plugins.
    Disabled,
    /// Plugins whose host desktop adapter is unavailable on this OS.
    HostUnsupported,
    /// Plugins carrying an explicit user override in `state.db`.
    Overridden,
}

impl PluginStatusFilter {
    const ALL_FILTERS: [Self; 5] = [
        Self::All,
        Self::Enabled,
        Self::Disabled,
        Self::HostUnsupported,
        Self::Overridden,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::All => "Any Status",
            Self::Enabled => "Enabled",
            Self::Disabled => "Disabled",
            Self::HostUnsupported => "OS Unsupported",
            Self::Overridden => "Overridden",
        }
    }
}

/// Persistent UI state for View 7.
#[derive(Debug, Default)]
pub struct PluginsViewState {
    /// Active scope (Global Defaults vs Per-Device Override).
    pub scope: PluginScope,
    /// Substring filter across plugin name, summary, requirement, and packet types.
    pub search_query: String,
    /// Active functional category tab.
    pub category: PluginCategory,
    /// Active status filter pill.
    pub status_filter: PluginStatusFilter,
    /// Set of plugin names whose wire packet inspector drawer is expanded.
    pub expanded_packets: BTreeSet<String>,
}

/// Render View 7.
pub fn show(
    ui: &mut Ui,
    daemon_state: &DaemonState,
    view_state: &mut PluginsViewState,
    cmds: &mut Vec<WorkerCommand>,
) {
    let palette = Palette::for_ui(ui);

    let Some(snapshot) = running_snapshot(daemon_state) else {
        if widgets::empty_state_card(
            ui,
            "Daemon Not Running",
            "Start the daemon to inspect and hot-toggle global or per-device plugin inclusions across all 31 KDE Connect features.",
            Some("Start Daemon"),
        ) {
            cmds.push(WorkerCommand::Start);
        }
        return;
    };

    // Reset stale device scope if that device was unpaired.
    if let PluginScope::Device(id) = &view_state.scope {
        if !snapshot.status.paired.iter().any(|p| &p.device_id == id) {
            view_state.scope = PluginScope::GlobalDefaults;
        }
    }

    // 1. Scope Switcher & Bulk Actions Header Card
    widgets::show_card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::body_strong(&palette, "Configuration Scope:"));
            if ui
                .selectable_label(
                    view_state.scope == PluginScope::GlobalDefaults,
                    "Global Defaults (All Devices)",
                )
                .clicked()
            {
                view_state.scope = PluginScope::GlobalDefaults;
            }

            if !snapshot.status.paired.is_empty() {
                let selected_label = match &view_state.scope {
                    PluginScope::GlobalDefaults => "Select Paired Device...".to_string(),
                    PluginScope::Device(id) => snapshot
                        .status
                        .paired
                        .iter()
                        .find(|d| &d.device_id == id)
                        .map_or_else(
                            || id.to_string(),
                            |d| {
                                format!(
                                    "Device: {} ({})",
                                    d.device_name,
                                    if d.connected { "online" } else { "offline" }
                                )
                            },
                        ),
                };

                ComboBox::from_id_salt("plugin_scope_device_combo")
                    .selected_text(selected_label)
                    .show_ui(ui, |ui| {
                        for dev in &snapshot.status.paired {
                            ui.push_id(&dev.device_id, |ui| {
                                let label = format!(
                                    "{} ({})",
                                    dev.device_name,
                                    if dev.connected { "online" } else { "offline" }
                                );
                                let is_sel =
                                    view_state.scope == PluginScope::Device(dev.device_id.clone());
                                if ui.selectable_label(is_sel, label).clicked() {
                                    view_state.scope = PluginScope::Device(dev.device_id.clone());
                                }
                            });
                        }
                    });
            }

            ui.with_layout(
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| match &view_state.scope {
                    PluginScope::GlobalDefaults => {
                        let has_global = !snapshot.global_plugin_overrides.is_empty();
                        if ui
                            .add_enabled(has_global, egui::Button::new("Reset Global Overrides"))
                            .clicked()
                        {
                            for (plugin, _) in &snapshot.global_plugin_overrides {
                                cmds.push(WorkerCommand::SetGlobalPluginEnabled {
                                    plugin: plugin.clone(),
                                    enabled: None,
                                });
                            }
                        }
                        if ui.button("Enable All Supported").clicked() {
                            for slot in &snapshot.roster_plugins {
                                if slot.desktop_supported && slot.enabled {
                                    cmds.push(WorkerCommand::SetGlobalPluginEnabled {
                                        plugin: slot.name.clone(),
                                        enabled: Some(true),
                                    });
                                }
                            }
                        }
                    }
                    PluginScope::Device(dev_id) => {
                        let dev_overrides = device_override_map(snapshot, dev_id);
                        if ui
                            .add_enabled(
                                !dev_overrides.is_empty(),
                                egui::Button::new("Reset Device Overrides to Global"),
                            )
                            .clicked()
                        {
                            for (plugin, _) in dev_overrides {
                                cmds.push(WorkerCommand::SetDevicePluginEnabled {
                                    device_id: dev_id.clone(),
                                    plugin: plugin.clone(),
                                    enabled: None,
                                });
                            }
                        }
                        if ui.button("Enable All Supported").clicked() {
                            for slot in &snapshot.roster_plugins {
                                if slot.desktop_supported && slot.enabled {
                                    cmds.push(WorkerCommand::SetDevicePluginEnabled {
                                        device_id: dev_id.clone(),
                                        plugin: slot.name.clone(),
                                        enabled: Some(true),
                                    });
                                }
                            }
                        }
                    }
                },
            );
        });

        ui.add_space(SPACE_SM);
        let _ = widgets::search_bar(
            ui,
            &mut view_state.search_query,
            "Filter 31 plugins by name, summary, OS requirement, or kdeconnect.* packet type...",
        );
        ui.add_space(SPACE_XS);

        // Category pills
        ui.horizontal_wrapped(|ui| {
            for cat in PluginCategory::ALL_TABS {
                if ui
                    .selectable_label(view_state.category == cat, cat.label())
                    .clicked()
                {
                    view_state.category = cat;
                }
            }
        });
        ui.add_space(SPACE_XS);

        // Status filter pills
        ui.horizontal_wrapped(|ui| {
            for st in PluginStatusFilter::ALL_FILTERS {
                if ui
                    .selectable_label(view_state.status_filter == st, st.label())
                    .clicked()
                {
                    view_state.status_filter = st;
                }
            }
        });
    });

    // 2. Resolve slot list & effective enabled/override states
    let slots = resolve_scope_slots(snapshot, &view_state.scope);
    let needle = view_state.search_query.trim().to_ascii_lowercase();

    let mut rendered_count = 0usize;
    for row in slots {
        let cat = PluginCategory::classify(&row.slot.name);
        if view_state.category != PluginCategory::All && cat != view_state.category {
            continue;
        }
        let passes_status = match view_state.status_filter {
            PluginStatusFilter::All => true,
            PluginStatusFilter::Enabled => row.effective_enabled,
            PluginStatusFilter::Disabled => !row.effective_enabled,
            PluginStatusFilter::HostUnsupported => !row.slot.desktop_supported,
            PluginStatusFilter::Overridden => row.explicit_override.is_some(),
        };
        if !passes_status {
            continue;
        }
        if !needle.is_empty() {
            let matches_text = row.slot.name.to_ascii_lowercase().contains(&needle)
                || row.slot.summary.to_ascii_lowercase().contains(&needle)
                || row.slot.requirement.to_ascii_lowercase().contains(&needle)
                || row
                    .slot
                    .incoming
                    .iter()
                    .any(|p| p.to_ascii_lowercase().contains(&needle))
                || row
                    .slot
                    .outgoing
                    .iter()
                    .any(|p| p.to_ascii_lowercase().contains(&needle));
            if !matches_text {
                continue;
            }
        }

        rendered_count += 1;
        let scope_id = view_state.scope.clone();
        ui.push_id(("plugin_card", scope_id, &row.slot.name), |ui| {
            render_plugin_card(ui, &palette, &row, view_state, cmds);
        });
    }

    if rendered_count == 0 {
        widgets::empty_state_card(
            ui,
            "No Matching Plugins",
            "Clear or broaden the active search, category, or status filters to see all 31 plugins.",
            None,
        );
    }
}

struct ResolvedPluginRow<'a> {
    slot: &'a PluginSlotStatus,
    effective_enabled: bool,
    explicit_override: Option<bool>,
    global_override: Option<bool>,
}

fn device_override_map<'a>(
    snapshot: &'a GuiSnapshot,
    device_id: &DeviceId,
) -> &'a [(String, bool)] {
    snapshot
        .device_plugin_overrides
        .iter()
        .find(|(id, _)| id == device_id)
        .map_or(&[], |(_, list)| list.as_slice())
}

fn lookup_override(list: &[(String, bool)], plugin: &str) -> Option<bool> {
    list.iter()
        .find(|(name, _)| name == plugin)
        .map(|(_, val)| *val)
}

fn resolve_scope_slots<'a>(
    snapshot: &'a GuiSnapshot,
    scope: &PluginScope,
) -> Vec<ResolvedPluginRow<'a>> {
    match scope {
        PluginScope::GlobalDefaults => snapshot
            .roster_plugins
            .iter()
            .map(|slot| {
                let global_ov = lookup_override(&snapshot.global_plugin_overrides, &slot.name);
                let effective = global_ov.unwrap_or(slot.enabled) && slot.desktop_supported;
                ResolvedPluginRow {
                    slot,
                    effective_enabled: effective,
                    explicit_override: global_ov,
                    global_override: global_ov,
                }
            })
            .collect(),
        PluginScope::Device(dev_id) => {
            let dev_overrides = device_override_map(snapshot, dev_id);
            let live_tel = device_telemetry(snapshot, dev_id);
            let base_slots = live_tel
                .map(|t| t.plugins.as_slice())
                .filter(|s| !s.is_empty())
                .unwrap_or(&snapshot.roster_plugins);

            base_slots
                .iter()
                .map(|slot| {
                    let dev_ov = lookup_override(dev_overrides, &slot.name);
                    let global_ov = lookup_override(&snapshot.global_plugin_overrides, &slot.name);
                    let effective = if live_tel.is_some() {
                        slot.enabled
                    } else {
                        dev_ov.or(global_ov).unwrap_or(slot.enabled) && slot.desktop_supported
                    };
                    ResolvedPluginRow {
                        slot,
                        effective_enabled: effective,
                        explicit_override: dev_ov,
                        global_override: global_ov,
                    }
                })
                .collect()
        }
    }
}

fn render_plugin_card(
    ui: &mut Ui,
    palette: &Palette,
    row: &ResolvedPluginRow<'_>,
    view_state: &mut PluginsViewState,
    cmds: &mut Vec<WorkerCommand>,
) {
    let slot = row.slot;
    let cat = PluginCategory::classify(&slot.name);
    let is_expanded = view_state.expanded_packets.contains(&slot.name);

    widgets::show_card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            // Left: Name, summary, badges
            ui.vertical(|ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(theme::card_title(palette, &slot.name));
                    widgets::status_pill(ui, cat.label(), Tone::Neutral);

                    let req_label = if slot.requirement == "none" {
                        "Adapter: protocol-core".to_string()
                    } else {
                        format!("Adapter: {}", slot.requirement)
                    };
                    widgets::status_pill(
                        ui,
                        &req_label,
                        if slot.desktop_supported {
                            Tone::Info
                        } else {
                            Tone::Warning
                        },
                    );

                    if !slot.desktop_supported {
                        widgets::status_pill(ui, "OS Unsupported", Tone::Warning);
                    } else if !slot.healthy {
                        widgets::status_pill(ui, "Faulted", Tone::Danger);
                    } else if row.effective_enabled {
                        widgets::status_pill(ui, "Active", Tone::Success);
                    } else {
                        widgets::status_pill(ui, "Disabled", Tone::Neutral);
                    }

                    match (
                        &view_state.scope,
                        row.explicit_override,
                        row.global_override,
                    ) {
                        (PluginScope::Device(_), Some(_), _) => {
                            widgets::status_pill(ui, "Device Override", Tone::Accent);
                        }
                        (PluginScope::Device(_), None, Some(_)) => {
                            widgets::status_pill(ui, "Inherited Global Override", Tone::Info);
                        }
                        (PluginScope::GlobalDefaults, Some(_), _) => {
                            widgets::status_pill(ui, "Global Override", Tone::Accent);
                        }
                        _ => {}
                    }
                });

                ui.label(theme::secondary_text(palette, &slot.summary));

                if let Some(reason) = &slot.failure_reason {
                    ui.label(
                        RichText::new(format!("Diagnostic: {reason}"))
                            .size(12.0)
                            .color(if slot.healthy {
                                palette.warning.fg
                            } else {
                                palette.danger.fg
                            }),
                    );
                }
            });

            // Right: Enable toggle + Reset override + Wire Packet drawer toggle
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut enabled = row.effective_enabled;
                let toggle_resp = ui.add_enabled(
                    slot.desktop_supported || row.effective_enabled,
                    egui::Checkbox::new(&mut enabled, "Enabled"),
                );
                if toggle_resp.changed() {
                    match &view_state.scope {
                        PluginScope::GlobalDefaults => {
                            cmds.push(WorkerCommand::SetGlobalPluginEnabled {
                                plugin: slot.name.clone(),
                                enabled: Some(enabled),
                            });
                        }
                        PluginScope::Device(dev_id) => {
                            cmds.push(WorkerCommand::SetDevicePluginEnabled {
                                device_id: dev_id.clone(),
                                plugin: slot.name.clone(),
                                enabled: Some(enabled),
                            });
                        }
                    }
                }

                if row.explicit_override.is_some() && ui.small_button("Reset").clicked() {
                    match &view_state.scope {
                        PluginScope::GlobalDefaults => {
                            cmds.push(WorkerCommand::SetGlobalPluginEnabled {
                                plugin: slot.name.clone(),
                                enabled: None,
                            });
                        }
                        PluginScope::Device(dev_id) => {
                            cmds.push(WorkerCommand::SetDevicePluginEnabled {
                                device_id: dev_id.clone(),
                                plugin: slot.name.clone(),
                                enabled: None,
                            });
                        }
                    }
                }

                let pkt_count = slot.incoming.len() + slot.outgoing.len();
                let pkt_label = if is_expanded {
                    format!("Hide Packets ({pkt_count})")
                } else {
                    format!("Packets ({pkt_count})")
                };
                if ui.small_button(pkt_label).clicked() {
                    if is_expanded {
                        view_state.expanded_packets.remove(&slot.name);
                    } else {
                        view_state.expanded_packets.insert(slot.name.clone());
                    }
                }
            });
        });

        if is_expanded {
            ui.add_space(SPACE_SM);
            Frame::new()
                .fill(palette.bg_input)
                .stroke(Stroke::new(1.0, palette.border_subtle))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(theme::muted_text(palette, "Incoming:"));
                        if slot.incoming.is_empty() {
                            ui.label(theme::muted_text(palette, "(none)"));
                        } else {
                            for pkt in &slot.incoming {
                                ui.label(theme::mono_text(palette, pkt));
                            }
                        }
                    });
                    ui.add_space(2.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(theme::muted_text(palette, "Outgoing:"));
                        if slot.outgoing.is_empty() {
                            ui.label(theme::muted_text(palette, "(none)"));
                        } else {
                            for pkt in &slot.outgoing {
                                ui.label(theme::mono_text(palette, pkt));
                            }
                        }
                    });
                });
        }
    });
}
