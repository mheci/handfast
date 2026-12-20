//! View 7: All-31-Plugins Feature Inclusions & Wire Capability Inspector â€”
//! global defaults vs per-paired-device override scope, bulk `Enable All Supported`
//! & `Reset Scope Overrides`, 6 functional category tabs, 5 status filters,
//! visual-restraint semantic badges (warnings/faults/overrides only â€” zero
//! redundant green pill clutter), hot-toggled switches, and `advanced_mode`
//! wire packet drawers.

use std::collections::BTreeSet;

use handfast_proto::DeviceId;
use handfast_runtime::PluginSlotStatus;
use rune::{col, row, text, El, TextEdit, Tx};
use rune_kit::{
    glyphs, Button, ButtonVariant, ControlSize, Kit, SegmentedControl, Select, SelectOption,
    SelectState, Switch, TextInput,
};

use crate::control::GuiSnapshot;
use crate::gui::theme::{self, Tone, CARD_RADIUS, SPACE_MD, SPACE_SM, SPACE_XS};
use crate::gui::widgets;
use crate::gui::worker::WorkerCommand;
use crate::gui::HandfastApp;

use super::{device_telemetry, running_snapshot};

/// Sentinel `SelectOption` value representing [`PluginScope::GlobalDefaults`].
const GLOBAL_SCOPE_TOKEN: &str = "__global__";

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
    /// All 6 functional category pills in toolbar order.
    pub const ALL_TABS: [Self; 6] = [
        Self::All,
        Self::SharingStorage,
        Self::MessagingContacts,
        Self::MediaAudio,
        Self::InputPresentation,
        Self::TelemetrySystem,
    ];

    /// Segment labels matching [`Self::ALL_TABS`].
    pub const LABELS: [&'static str; 6] = [
        "All (31)",
        "Sharing & Storage",
        "Messaging & Contacts",
        "Media & Audio",
        "Input & Slides",
        "Telemetry & System",
    ];

    /// Human-readable category label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All (31)",
            Self::SharingStorage => "Sharing & Storage",
            Self::MessagingContacts => "Messaging & Contacts",
            Self::MediaAudio => "Media & Audio",
            Self::InputPresentation => "Input & Slides",
            Self::TelemetrySystem => "Telemetry & System",
        }
    }

    /// 0-based segment index in [`Self::ALL_TABS`].
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::All => 0,
            Self::SharingStorage => 1,
            Self::MessagingContacts => 2,
            Self::MediaAudio => 3,
            Self::InputPresentation => 4,
            Self::TelemetrySystem => 5,
        }
    }

    /// Resolve a 0-based index into [`PluginCategory`].
    #[must_use]
    pub const fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::SharingStorage,
            2 => Self::MessagingContacts,
            3 => Self::MediaAudio,
            4 => Self::InputPresentation,
            5 => Self::TelemetrySystem,
            _ => Self::All,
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
    /// All 5 status filter pills in toolbar order.
    pub const ALL_FILTERS: [Self; 5] = [
        Self::All,
        Self::Enabled,
        Self::Disabled,
        Self::HostUnsupported,
        Self::Overridden,
    ];

    /// Segment labels matching [`Self::ALL_FILTERS`].
    pub const LABELS: [&'static str; 5] = [
        "Any Status",
        "Enabled",
        "Disabled",
        "OS Unsupported",
        "Overridden",
    ];

    /// Human-readable status filter label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "Any Status",
            Self::Enabled => "Enabled",
            Self::Disabled => "Disabled",
            Self::HostUnsupported => "OS Unsupported",
            Self::Overridden => "Overridden",
        }
    }

    /// 0-based segment index in [`Self::ALL_FILTERS`].
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::All => 0,
            Self::Enabled => 1,
            Self::Disabled => 2,
            Self::HostUnsupported => 3,
            Self::Overridden => 4,
        }
    }

    /// Resolve a 0-based index into [`PluginStatusFilter`].
    #[must_use]
    pub const fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Enabled,
            2 => Self::Disabled,
            3 => Self::HostUnsupported,
            4 => Self::Overridden,
            _ => Self::All,
        }
    }

    /// Return `true` when `row` matches this status filter.
    #[must_use]
    pub const fn matches(self, row: &ResolvedPluginRow<'_>) -> bool {
        match self {
            Self::All => true,
            Self::Enabled => row.effective_enabled,
            Self::Disabled => !row.effective_enabled,
            Self::HostUnsupported => !row.slot.desktop_supported,
            Self::Overridden => row.explicit_override.is_some(),
        }
    }
}

/// Clean human-readable title for each of the 31 canonical KDE Connect plugin identifiers.
#[must_use]
pub fn friendly_plugin_title<'a>(name: &'a str, fallback_summary: &'a str) -> &'a str {
    match name {
        "battery" => "Battery Monitor",
        "bigscreen" => "Plasma Bigscreen TV",
        "clipboard" => "Clipboard Sync",
        "connectivity-report" | "connectivity_report" => "Cellular Signal Report",
        "contacts" => "Contacts Sync (vCard)",
        "findmyphone" => "Find My Phone (Ring)",
        "findthisdevice" => "Find This Computer",
        "inhibitscreensaver" => "Inhibit Screensaver",
        "lockdevice" => "Lock Device Session",
        "mmtelephony" => "ModemManager Telephony",
        "mousepad" => "Incoming Touchpad & Keys",
        "mpriscontrol" => "Local MPRIS Media Export",
        "mprisremote" => "Remote MPRIS Media Control",
        "notifications" => "Mirror Phone Notifications",
        "pausemusic" => "Auto-Pause Media on Calls",
        "photo" => "Remote Camera Photo",
        "ping" => "Ping & Custom Alerts",
        "presenter" => "Presentation Laser Pointer",
        "remotecommands" => "Trigger Remote Commands",
        "remotecontrol" => "Outgoing Touchpad Pointer",
        "remotekeyboard" => "Outgoing Remote Keyboard",
        "remotesystemvolume" => "Remote System Volume",
        "runcommand" => "Host RunCommand Allowlist",
        "screensaver-inhibit" => "Screensaver Inhibitor",
        "sendnotifications" => "Forward Desktop Notifications",
        "sftp" => "SFTP Storage Browser",
        "share" => "File, Text & URL Share",
        "shareinputdevices" => "Edge Input Sharing",
        "sms" => "SMS & MMS Messaging",
        "systemvolume" => "Local System Volume Export",
        "telephony" => "Call & Ring Alerts",
        "virtualmonitor" => "Virtual Secondary Display",
        _ if !fallback_summary.trim().is_empty() => fallback_summary,
        _ => name,
    }
}

/// Effective inclusion & override metadata for one of the 31 roster plugins.
#[derive(Debug, Clone, Copy)]
pub struct ResolvedPluginRow<'a> {
    /// Underlying plugin descriptor.
    pub slot: &'a PluginSlotStatus,
    /// Effective enabled flag in the active scope.
    pub effective_enabled: bool,
    /// Explicit override in the active scope (`global` when `GlobalDefaults`, `device` when `Device`).
    pub explicit_override: Option<bool>,
    /// Host-wide global override in `state.db`, if set.
    pub global_override: Option<bool>,
}

/// Look up per-device overrides stored in `snapshot` for `device_id`.
#[must_use]
pub fn device_override_map<'a>(
    snapshot: &'a GuiSnapshot,
    device_id: &DeviceId,
) -> &'a [(String, bool)] {
    snapshot
        .device_plugin_overrides
        .iter()
        .find(|(id, _)| id == device_id)
        .map_or(&[], |(_, list)| list.as_slice())
}

/// Look up one plugin override inside an override slice.
#[must_use]
pub fn lookup_override(list: &[(String, bool)], plugin: &str) -> Option<bool> {
    list.iter()
        .find(|(name, _)| name == plugin)
        .map(|(_, val)| *val)
}

/// Resolve all 31 roster plugin rows and effective override states for `scope`.
#[must_use]
pub fn resolve_scope_slots<'a>(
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
                        slot.enabled && slot.desktop_supported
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

/// Check whether `row` matches the active category, status filter, and substring search query.
#[must_use]
pub fn plugin_row_matches(
    row: &ResolvedPluginRow<'_>,
    category: PluginCategory,
    status_filter: PluginStatusFilter,
    query: &str,
) -> bool {
    if category != PluginCategory::All && PluginCategory::classify(&row.slot.name) != category {
        return false;
    }
    if !status_filter.matches(row) {
        return false;
    }
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return true;
    }
    let title = friendly_plugin_title(&row.slot.name, &row.slot.summary);
    row.slot.name.to_ascii_lowercase().contains(&needle)
        || title.to_ascii_lowercase().contains(&needle)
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
            .any(|p| p.to_ascii_lowercase().contains(&needle))
}

/// Persistent UI state for View 7.
#[derive(Default)]
pub struct PluginsViewState {
    /// Active scope (`GlobalDefaults` vs `Device(DeviceId)`).
    pub scope: PluginScope,
    /// Dropdown open state for the scope device selector.
    pub scope_select_state: SelectState,
    /// Substring filter across plugin name, summary, requirement, and packet types.
    pub search_edit: TextEdit,
    /// Active functional category tab.
    pub category: PluginCategory,
    /// Active status filter pill.
    pub status_filter: PluginStatusFilter,
    /// Set of plugin names whose wire packet inspector drawer is expanded (`advanced_mode`).
    pub expanded_packets: BTreeSet<String>,
}

impl PluginsViewState {
    /// Reset stale device scope back to `GlobalDefaults` if `device_id` was unpaired.
    pub fn prune_stale_scope(&mut self, snapshot: &GuiSnapshot) {
        if let PluginScope::Device(id) = &self.scope {
            if !snapshot.status.paired.iter().any(|p| &p.device_id == id) {
                self.scope = PluginScope::GlobalDefaults;
            }
        }
    }
}

/// Render View 7.
#[must_use]
pub fn view(app: &HandfastApp, k: &Kit, overlays: &mut Vec<El>) -> El {
    let Some(snapshot) = running_snapshot(&app.state) else {
        let start_btn = Button::new("Start Daemon")
            .variant(ButtonVariant::Submit)
            .on_press(|s: &mut HandfastApp, _tx: &mut Tx| s.send(WorkerCommand::Start))
            .build(k)
            .key("plugins-empty-start-daemon");
        return widgets::empty_state_card(
            k,
            "Daemon Not Running",
            "Start the daemon to inspect and hot-toggle global or per-device plugin inclusions across all 31 KDE Connect features.",
            Some(start_btn),
        );
    };

    let all_rows = resolve_scope_slots(snapshot, &app.plugins_view.scope);
    let active_count = all_rows.iter().filter(|r| r.effective_enabled).count();
    let override_count = all_rows
        .iter()
        .filter(|r| r.explicit_override.is_some())
        .count();

    let scope_card = render_scope_and_bulk_card(
        app,
        k,
        overlays,
        snapshot,
        &all_rows,
        active_count,
        override_count,
    );
    let filter_card = render_filters_card(app, k);

    let filtered: Vec<ResolvedPluginRow<'_>> = all_rows
        .iter()
        .copied()
        .filter(|r| {
            plugin_row_matches(
                r,
                app.plugins_view.category,
                app.plugins_view.status_filter,
                &app.plugins_view.search_edit.text,
            )
        })
        .collect();

    let matrix = if filtered.is_empty() {
        widgets::empty_state_card(
            k,
            "No Matching Plugins",
            "No plugins match the active category, status, and search filters.",
            None,
        )
    } else {
        let scope_is_device = matches!(app.plugins_view.scope, PluginScope::Device(_));
        let mut cards = col().w_full().gap(SPACE_SM);
        for row_item in filtered {
            cards = cards.child(render_plugin_row_card(app, k, row_item, scope_is_device));
        }
        cards
    };

    col()
        .w_full()
        .gap(SPACE_MD)
        .child(scope_card)
        .child(filter_card)
        .child(matrix)
}

fn render_scope_and_bulk_card(
    app: &HandfastApp,
    k: &Kit,
    overlays: &mut Vec<El>,
    snapshot: &GuiSnapshot,
    all_rows: &[ResolvedPluginRow<'_>],
    active_count: usize,
    override_count: usize,
) -> El {
    let mut opt_storage: Vec<(String, String, String)> =
        Vec::with_capacity(1 + snapshot.status.paired.len());
    opt_storage.push((
        GLOBAL_SCOPE_TOKEN.to_string(),
        "Global Defaults".to_string(),
        "Applies to all peers without per-device overrides".to_string(),
    ));
    for dev in &snapshot.status.paired {
        let detail = if dev.connected { "online" } else { "offline" };
        opt_storage.push((
            dev.device_id.to_string(),
            dev.device_name.clone(),
            detail.to_string(),
        ));
    }
    let opts: Vec<SelectOption> = opt_storage
        .iter()
        .map(|(id, label, detail)| SelectOption::new(id, label).detail(detail))
        .collect();

    let current_id = match &app.plugins_view.scope {
        PluginScope::GlobalDefaults => GLOBAL_SCOPE_TOKEN,
        PluginScope::Device(dev_id) => dev_id.as_str(),
    };

    let scope_select = Select::options("plugins-scope-select", &opts)
        .current(Some(current_id))
        .label("Plugin configuration scope")
        .width(260.0)
        .open_state(
            &app.plugins_view.scope_select_state,
            |s: &mut HandfastApp| &mut s.plugins_view.scope_select_state,
        )
        .on_choose(|s: &mut HandfastApp, chosen: &str, _tx: &mut Tx| {
            if chosen == GLOBAL_SCOPE_TOKEN {
                s.plugins_view.scope = PluginScope::GlobalDefaults;
            } else if let Ok(id) = DeviceId::new(chosen) {
                s.plugins_view.scope = PluginScope::Device(id);
            }
        })
        .build(k, overlays);

    let to_enable: Vec<String> = all_rows
        .iter()
        .filter(|r| r.slot.desktop_supported && !r.effective_enabled)
        .map(|r| r.slot.name.clone())
        .collect();
    let scope_for_enable = app.plugins_view.scope.clone();
    let enable_all_btn = Button::new("Enable All Supported")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .disabled(to_enable.is_empty())
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            let cmds: Vec<WorkerCommand> = to_enable
                .iter()
                .map(|plugin| match &scope_for_enable {
                    PluginScope::GlobalDefaults => WorkerCommand::SetGlobalPluginEnabled {
                        plugin: plugin.clone(),
                        enabled: Some(true),
                    },
                    PluginScope::Device(dev_id) => WorkerCommand::SetDevicePluginEnabled {
                        device_id: dev_id.clone(),
                        plugin: plugin.clone(),
                        enabled: Some(true),
                    },
                })
                .collect();
            s.dispatch_all(cmds);
        })
        .build(k)
        .key("plugins-enable-all-supported");

    let overridden_names: Vec<String> = all_rows
        .iter()
        .filter(|r| r.explicit_override.is_some())
        .map(|r| r.slot.name.clone())
        .collect();
    let scope_for_reset = app.plugins_view.scope.clone();
    let reset_all_btn = Button::new("Reset Scope Overrides")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .disabled(overridden_names.is_empty())
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            let cmds: Vec<WorkerCommand> = overridden_names
                .iter()
                .map(|plugin| match &scope_for_reset {
                    PluginScope::GlobalDefaults => WorkerCommand::SetGlobalPluginEnabled {
                        plugin: plugin.clone(),
                        enabled: None,
                    },
                    PluginScope::Device(dev_id) => WorkerCommand::SetDevicePluginEnabled {
                        device_id: dev_id.clone(),
                        plugin: plugin.clone(),
                        enabled: None,
                    },
                })
                .collect();
            s.dispatch_all(cmds);
        })
        .build(k)
        .key("plugins-reset-scope-overrides");

    let summary_pill = widgets::status_pill(
        k,
        if override_count > 0 {
            format!(
                "{active_count} / {} Enabled â€¢ {override_count} Overridden",
                all_rows.len()
            )
        } else {
            format!("{active_count} / {} Enabled", all_rows.len())
        },
        Tone::Accent,
    );

    let bar = row()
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
                .child(text("Scope:").font(k.ty.small_medium).color(k.c.text_muted))
                .child(scope_select),
        )
        .child(
            row()
                .gap(SPACE_XS)
                .center_y()
                .flex_wrap()
                .child(enable_all_btn)
                .child(reset_all_btn),
        );

    widgets::section_card(
        k,
        "Inclusion Scope & Bulk Controls",
        Some("Hot-toggle capabilities globally or per paired device with instant capability renegotiation"),
        Some(summary_pill),
        bar,
    )
}

fn render_filters_card(app: &HandfastApp, k: &Kit) -> El {
    let search = TextInput::new(&app.plugins_view.search_edit)
        .label("Search 31 KDE Connect plugins by name, feature, adapter, or wire packet")
        .placeholder(
            "Filter plugins by feature, canonical name, OS adapter, or kdeconnect.* packetâ€¦",
        )
        .width(None)
        .leading_icon(&glyphs::SEARCH)
        .clear_button()
        .clear_button_label("Clear plugin search")
        .on_edit(|s: &mut HandfastApp| &mut s.plugins_view.search_edit)
        .build(k);

    let cat_seg = SegmentedControl::new(
        &PluginCategory::LABELS,
        Some(app.plugins_view.category.index()),
    )
    .key("plugins-category-seg")
    .label("Plugin functional category")
    .fit()
    .on_pick(|s: &mut HandfastApp, idx: usize, _tx: &mut Tx| {
        s.plugins_view.category = PluginCategory::from_index(idx);
    })
    .build(k);

    let status_seg = SegmentedControl::new(
        &PluginStatusFilter::LABELS,
        Some(app.plugins_view.status_filter.index()),
    )
    .key("plugins-status-seg")
    .label("Plugin status filter")
    .fit()
    .on_pick(|s: &mut HandfastApp, idx: usize, _tx: &mut Tx| {
        s.plugins_view.status_filter = PluginStatusFilter::from_index(idx);
    })
    .build(k);

    col()
        .w_full()
        .padding(14.0)
        .gap(SPACE_SM)
        .radius(CARD_RADIUS)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(search)
        .child(row().w_full().center_y().flex_wrap().child(cat_seg))
        .child(row().w_full().center_y().flex_wrap().child(status_seg))
}

fn render_plugin_row_card(
    app: &HandfastApp,
    k: &Kit,
    row_item: ResolvedPluginRow<'_>,
    scope_is_device: bool,
) -> El {
    let slot = row_item.slot;
    let title = friendly_plugin_title(&slot.name, &slot.summary).to_owned();

    // Visual restraint: semantic pills strictly for OS unsupported, runtime fault, or overrides.
    let mut badges = row().gap(SPACE_XS).center_y().flex_wrap();
    if !slot.desktop_supported {
        badges = badges.child(widgets::status_pill(
            k,
            format!("Unsupported on OS ({})", slot.requirement),
            Tone::Warning,
        ));
    } else if !slot.healthy {
        badges = badges.child(widgets::status_pill(k, "Faulted", Tone::Danger));
    }
    if row_item.explicit_override.is_some() {
        badges = badges.child(widgets::status_pill(
            k,
            if scope_is_device {
                "Device Override"
            } else {
                "Global Override"
            },
            Tone::Accent,
        ));
    } else if scope_is_device && row_item.global_override.is_some() {
        badges = badges.child(widgets::status_pill(k, "Global Override", Tone::Info));
    }

    let mut right_controls = row().gap(SPACE_XS).center_y().flex_wrap();

    if row_item.explicit_override.is_some() {
        let reset_plugin = slot.name.clone();
        let reset_scope = app.plugins_view.scope.clone();
        right_controls = right_controls.child(
            Button::new("Reset")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .help(format!("Clear override for {title}"))
                .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                    let cmd = match &reset_scope {
                        PluginScope::GlobalDefaults => WorkerCommand::SetGlobalPluginEnabled {
                            plugin: reset_plugin.clone(),
                            enabled: None,
                        },
                        PluginScope::Device(dev_id) => WorkerCommand::SetDevicePluginEnabled {
                            device_id: dev_id.clone(),
                            plugin: reset_plugin.clone(),
                            enabled: None,
                        },
                    };
                    s.send(cmd);
                })
                .build(k)
                .key(format!("plugin-reset-{}", slot.name)),
        );
    }

    let packets_expanded =
        app.prefs.advanced_mode && app.plugins_view.expanded_packets.contains(&slot.name);
    if app.prefs.advanced_mode {
        let toggle_name = slot.name.clone();
        right_controls = right_controls.child(
            Button::new(if packets_expanded {
                "Hide Packets"
            } else {
                "Wire Packets"
            })
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Regular)
            .pressed(packets_expanded)
            .help(format!("Inspect wire packets for {title}"))
            .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                if !s.plugins_view.expanded_packets.remove(&toggle_name) {
                    s.plugins_view.expanded_packets.insert(toggle_name.clone());
                }
            })
            .build(k)
            .key(format!("plugin-packets-btn-{}", slot.name)),
        );
    }

    let sw_plugin = slot.name.clone();
    let sw_scope = app.plugins_view.scope.clone();
    let next_enabled = !row_item.effective_enabled;
    let toggle_switch = Switch::new(row_item.effective_enabled)
        .key(format!("plugin-sw-{}", slot.name))
        .label(format!("Enable {title}"))
        .hide_label()
        .control_size(ControlSize::Regular)
        .disabled(!slot.desktop_supported)
        .on_toggle(move |s: &mut HandfastApp| {
            let cmd = match &sw_scope {
                PluginScope::GlobalDefaults => WorkerCommand::SetGlobalPluginEnabled {
                    plugin: sw_plugin.clone(),
                    enabled: Some(next_enabled),
                },
                PluginScope::Device(dev_id) => WorkerCommand::SetDevicePluginEnabled {
                    device_id: dev_id.clone(),
                    plugin: sw_plugin.clone(),
                    enabled: Some(next_enabled),
                },
            };
            s.send(cmd);
        })
        .build(k);
    right_controls = right_controls.child(toggle_switch);

    let mut card = col()
        .w_full()
        .padding(14.0)
        .gap(SPACE_XS)
        .radius(CARD_RADIUS)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            row()
                .w_full()
                .gap(SPACE_MD)
                .center_y()
                .justify_between()
                .flex_wrap()
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            row()
                                .gap(SPACE_SM)
                                .center_y()
                                .flex_wrap()
                                .child(
                                    text(title)
                                        .font(theme::card_title_style(k))
                                        .color(k.c.text_base),
                                )
                                .child(badges),
                        )
                        .child(
                            text(slot.summary.clone())
                                .font(k.ty.text_xsmall)
                                .color(k.c.text_muted)
                                .wrap(),
                        ),
                )
                .child(right_controls),
        );

    if let Some(reason) = slot
        .failure_reason
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        card = card.child(
            text(reason.to_owned())
                .font(k.ty.text_xsmall)
                .color(if !slot.healthy {
                    k.c.danger.fg
                } else {
                    k.c.warning.fg
                })
                .wrap(),
        );
    }

    if packets_expanded {
        let incoming = if slot.incoming.is_empty() {
            "(none)".to_string()
        } else {
            slot.incoming.join(", ")
        };
        let outgoing = if slot.outgoing.is_empty() {
            "(none)".to_string()
        } else {
            slot.outgoing.join(", ")
        };
        card = card.child(widgets::code_well(
            k,
            col()
                .w_full()
                .gap(2.0)
                .child(
                    text(format!(
                        "id: {}  â€¢  adapter: {}  â€¢  category: {}",
                        slot.name,
                        slot.requirement,
                        PluginCategory::classify(&slot.name).label()
                    ))
                    .font(k.ty.mono)
                    .color(k.c.text_muted)
                    .wrap_anywhere()
                    .selectable(true),
                )
                .child(
                    text(format!("incoming: {incoming}"))
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .wrap_anywhere()
                        .selectable(true),
                )
                .child(
                    text(format!("outgoing: {outgoing}"))
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .wrap_anywhere()
                        .selectable(true),
                ),
        ));
    }

    card
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{DaemonConfigSnapshot, DaemonStatus, IdentitySummary, PairedDevice};
    use std::path::PathBuf;

    fn sample_id() -> DeviceId {
        DeviceId::new("0123456789abcdef0123456789abcdef").expect("valid id")
    }

    fn slot(name: &str, enabled: bool, supported: bool) -> PluginSlotStatus {
        PluginSlotStatus {
            name: name.to_string(),
            summary: format!("{name} summary"),
            enabled,
            healthy: true,
            desktop_supported: supported,
            requirement: "none".to_string(),
            incoming: vec![format!("kdeconnect.{name}")],
            outgoing: vec![format!("kdeconnect.{name}.request")],
            failure_reason: None,
        }
    }

    #[test]
    fn resolve_scope_slots_respects_device_over_global_and_desktop_supported_guard() {
        let dev = sample_id();
        let snap = GuiSnapshot {
            status: DaemonStatus {
                version: "0.3.0".to_string(),
                pid: 1,
                uptime_secs: 10,
                identity: IdentitySummary {
                    device_id: dev.clone(),
                    device_name: "Host".to_string(),
                    device_type: "desktop".to_string(),
                    fingerprint: "aa".repeat(32),
                    tcp_port: 1716,
                },
                incoming_dir: PathBuf::from("/tmp"),
                connected: Vec::new(),
                paired: vec![PairedDevice {
                    device_id: dev.clone(),
                    device_name: "Phone".to_string(),
                    device_type: "phone".to_string(),
                    connected: false,
                }],
                pending_pairings: Vec::new(),
                transfers: Vec::new(),
                truncated: false,
            },
            telemetry: Vec::new(),
            roster_plugins: vec![
                slot("share", true, true),
                slot("clipboard", true, true),
                slot("virtualmonitor", true, false),
            ],
            global_plugin_overrides: vec![
                ("clipboard".to_string(), false),
                ("virtualmonitor".to_string(), true),
            ],
            device_plugin_overrides: vec![(dev.clone(), vec![("clipboard".to_string(), true)])],
            config: DaemonConfigSnapshot {
                configured_device_name: None,
                configured_incoming_dir: None,
                run_commands: Vec::new(),
                send_notifications_apps: Vec::new(),
                contacts_directory: None,
                mmtelephony_enabled: false,
                config_file: PathBuf::from("/tmp/plugins.toml"),
                log_file: PathBuf::from("/tmp/handfast.log"),
            },
        };

        let global_rows = resolve_scope_slots(&snap, &PluginScope::GlobalDefaults);
        assert!(global_rows[0].effective_enabled);
        assert!(!global_rows[1].effective_enabled);
        assert!(
            !global_rows[2].effective_enabled,
            "OS-unsupported plugin must never report effective_enabled"
        );

        let dev_rows = resolve_scope_slots(&snap, &PluginScope::Device(dev));
        assert!(
            dev_rows[1].effective_enabled,
            "device override must supersede global override for offline peer"
        );
        assert_eq!(dev_rows[1].explicit_override, Some(true));
        assert_eq!(dev_rows[1].global_override, Some(false));
    }

    #[test]
    fn category_classification_and_search_match_packets_and_titles() {
        assert_eq!(
            PluginCategory::classify("share"),
            PluginCategory::SharingStorage
        );
        assert_eq!(
            PluginCategory::classify("sms"),
            PluginCategory::MessagingContacts
        );
        assert_eq!(
            PluginCategory::classify("mprisremote"),
            PluginCategory::MediaAudio
        );
        assert_eq!(
            PluginCategory::classify("presenter"),
            PluginCategory::InputPresentation
        );
        assert_eq!(
            PluginCategory::classify("ping"),
            PluginCategory::TelemetrySystem
        );

        let s = slot("share", true, true);
        let r = ResolvedPluginRow {
            slot: &s,
            effective_enabled: true,
            explicit_override: None,
            global_override: None,
        };
        assert!(plugin_row_matches(
            &r,
            PluginCategory::SharingStorage,
            PluginStatusFilter::Enabled,
            "kdeconnect.share.request"
        ));
        assert!(!plugin_row_matches(
            &r,
            PluginCategory::SharingStorage,
            PluginStatusFilter::Overridden,
            ""
        ));
    }
}
