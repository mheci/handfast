//! Eight-workspace navigation registry and shared presentation helpers for the
//! Handfast Linux Rune desktop studio.

pub mod devices;
pub mod media;
pub mod messaging;
pub mod overview;
pub mod plugins;
pub mod remote_input;
pub mod settings;
pub mod share;

use handfast_proto::DeviceId;
use handfast_runtime::{DeviceTelemetry, PluginSlotStatus};
use rune::{Icon, Key};

use crate::control::{DaemonStatus, GuiSnapshot, PairedDevice};

use super::theme;
use super::worker::DaemonState;

/// Top-level navigation destinations in the left sidebar rail.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NavView {
    /// Operational summary, host identity, connected peer cards, and OS adapter coverage.
    #[default]
    Overview,
    /// Pending SAS pairing requests, paired device management, and nearby discovery.
    Devices,
    /// Drag-and-drop file sharing, clipboard/text push, URL push, and transfer queue.
    Share,
    /// Mirrored phone notifications (reply/actions/dismiss) and full SMS/MMS studio.
    Messaging,
    /// MPRIS media deck, system volume sinks, remote commands, SFTP browse, and contacts.
    Media,
    /// Interactive virtual touchpad, remote keyboard, laser presenter, and peer lock.
    RemoteInput,
    /// Complete 31-plugin feature inclusion studio (global defaults + per-device overrides).
    Plugins,
    /// Host `plugins.toml` editor, `gui.toml` preferences, autostart service, firewall, updater, doctor, and live logs.
    Settings,
}

impl NavView {
    /// All 8 workspaces in sidebar presentation order (`Ctrl+1` .. `Ctrl+8`).
    pub const ALL: [Self; 8] = [
        Self::Overview,
        Self::Devices,
        Self::Share,
        Self::Messaging,
        Self::Media,
        Self::RemoteInput,
        Self::Plugins,
        Self::Settings,
    ];

    /// Compact sidebar navigation label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Overview => "Overview",
            Self::Devices => "Devices & Pairing",
            Self::Share => "Share & Transfers",
            Self::Messaging => "Notifications & SMS",
            Self::Media => "Media, Volume & Files",
            Self::RemoteInput => "Remote Input & Slides",
            Self::Plugins => "Features & Plugins",
            Self::Settings => "Settings & Logs",
        }
    }

    /// Descriptive workspace header subtitle.
    #[must_use]
    pub const fn subtitle(self) -> &'static str {
        match self {
            Self::Overview => {
                "Daemon health, TLS identity, connected device telemetry, and host adapter readiness"
            }
            Self::Devices => {
                "Approve SAS pairing prompts, manage trusted certificates, and ping or ring peers"
            }
            Self::Share => {
                "Drop files or folders anywhere to stream, push clipboard text or URLs, and manage transfers"
            }
            Self::Messaging => {
                "Reply to mirrored phone notifications and browse or compose SMS conversations"
            }
            Self::Media => {
                "Control remote MPRIS playback, audio sinks, remote commands, SFTP storage, and contacts"
            }
            Self::RemoteInput => {
                "Drive remote cursor, scroll, keyboard shortcuts, presentation laser, and screen lock"
            }
            Self::Plugins => {
                "Configure global defaults and live per-device inclusions across all 31 KDE Connect plugins"
            }
            Self::Settings => {
                "Manage daemon configuration, tray behavior, systemd autostart, firewall, updates, diagnostics, and logs"
            }
        }
    }

    /// Stable Rune element key for this workspace's `SidebarRow`.
    #[must_use]
    pub const fn nav_key(self) -> &'static str {
        match self {
            Self::Overview => "nav-overview",
            Self::Devices => "nav-devices",
            Self::Share => "nav-share",
            Self::Messaging => "nav-messaging",
            Self::Media => "nav-media",
            Self::RemoteInput => "nav-remote-input",
            Self::Plugins => "nav-plugins",
            Self::Settings => "nav-settings",
        }
    }

    /// Leading monochrome SVG icon for this workspace.
    #[must_use]
    pub const fn icon(self) -> &'static Icon {
        match self {
            Self::Overview => &theme::ICON_OVERVIEW,
            Self::Devices => &theme::ICON_DEVICES,
            Self::Share => &theme::ICON_SHARE,
            Self::Messaging => &theme::ICON_MESSAGING,
            Self::Media => &theme::ICON_MEDIA,
            Self::RemoteInput => &theme::ICON_REMOTE_INPUT,
            Self::Plugins => &theme::ICON_PLUGINS,
            Self::Settings => &theme::ICON_SETTINGS,
        }
    }

    /// 1-based shortcut number (`1..=8`) displayed alongside sidebar items.
    #[must_use]
    pub const fn shortcut_number(self) -> u8 {
        match self {
            Self::Overview => 1,
            Self::Devices => 2,
            Self::Share => 3,
            Self::Messaging => 4,
            Self::Media => 5,
            Self::RemoteInput => 6,
            Self::Plugins => 7,
            Self::Settings => 8,
        }
    }

    /// Human-readable shortcut badge (`"Ctrl+1"` .. `"Ctrl+8"`).
    #[must_use]
    pub const fn shortcut_hint(self) -> &'static str {
        match self {
            Self::Overview => "Ctrl+1",
            Self::Devices => "Ctrl+2",
            Self::Share => "Ctrl+3",
            Self::Messaging => "Ctrl+4",
            Self::Media => "Ctrl+5",
            Self::RemoteInput => "Ctrl+6",
            Self::Plugins => "Ctrl+7",
            Self::Settings => "Ctrl+8",
        }
    }

    /// Match a `Ctrl+1..8` Rune [`Key`] to its target workspace.
    #[must_use]
    pub fn from_digit_key(key: &Key) -> Option<Self> {
        let digit = match key {
            Key::Command(ch) => *ch,
            Key::Text(s) if s.len() == 1 => s.as_bytes()[0] as char,
            _ => return None,
        };
        match digit {
            '1' => Some(Self::Overview),
            '2' => Some(Self::Devices),
            '3' => Some(Self::Share),
            '4' => Some(Self::Messaging),
            '5' => Some(Self::Media),
            '6' => Some(Self::RemoteInput),
            '7' => Some(Self::Plugins),
            '8' => Some(Self::Settings),
            _ => None,
        }
    }
}

/// Extract the active [`GuiSnapshot`] when the daemon is running.
#[must_use]
pub fn running_snapshot(state: &DaemonState) -> Option<&GuiSnapshot> {
    match state {
        DaemonState::Running(snapshot) => Some(snapshot.as_ref()),
        _ => None,
    }
}

/// Extract the base [`DaemonStatus`] when the daemon is running.
#[must_use]
pub fn running_status(state: &DaemonState) -> Option<&DaemonStatus> {
    running_snapshot(state).map(|s| &s.status)
}

/// Look up the currently selected paired device (falling back to the first connected paired device,
/// or first paired device when offline).
#[must_use]
pub fn resolve_active_device<'a>(
    snapshot: &'a GuiSnapshot,
    selected: Option<&DeviceId>,
) -> Option<&'a PairedDevice> {
    if let Some(id) = selected {
        if let Some(found) = snapshot.status.paired.iter().find(|d| &d.device_id == id) {
            return Some(found);
        }
    }
    snapshot
        .status
        .paired
        .iter()
        .find(|d| d.connected)
        .or_else(|| snapshot.status.paired.first())
}

/// Look up live [`DeviceTelemetry`] for `device_id`.
#[must_use]
pub fn device_telemetry<'a>(
    snapshot: &'a GuiSnapshot,
    device_id: &DeviceId,
) -> Option<&'a DeviceTelemetry> {
    snapshot
        .telemetry
        .iter()
        .find(|(id, _)| id == device_id)
        .map(|(_, tel)| tel)
}

/// Return the 31-plugin roster list for `device_id` (live session slots when connected,
/// otherwise static host roster slots).
#[must_use]
pub fn effective_roster<'a>(
    snapshot: &'a GuiSnapshot,
    device_id: Option<&DeviceId>,
) -> &'a [PluginSlotStatus] {
    if let Some(id) = device_id {
        if let Some(tel) = device_telemetry(snapshot, id) {
            if !tel.plugins.is_empty() {
                return &tel.plugins;
            }
        }
    }
    &snapshot.roster_plugins
}

/// Format a byte count cleanly (`B`, `KiB`, `MiB`, `GiB`).
#[must_use]
pub fn format_byte_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.2} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Format daemon uptime at minute granularity (`< 1m`, `14m`, `2h 14m`) to avoid `1 Hz` redraws.
#[must_use]
pub fn format_uptime(secs: u64) -> String {
    theme::format_uptime_minutes(secs)
}

/// Cross-view navigation jump emitted by quick actions across cards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewJump {
    /// Switch to `NavView`.
    GoTo(NavView),
    /// Select `device_id`, switch to Share view, and open the native file picker.
    ShareFilesFor(DeviceId),
    /// Switch to the 31-Plugin studio scoped to `device_id`.
    PluginsFor(DeviceId),
    /// Switch to Notifications & SMS -> SMS sub-tab with `address` prefilled.
    ComposeSms {
        /// Target device ID.
        device_id: DeviceId,
        /// Recipient phone number.
        address: String,
    },
}

/// Format milliseconds (`pos_ms`) as `mm:ss` for media playback timelines.
#[must_use]
pub fn format_duration_ms(ms: i64) -> String {
    let total_secs = (ms.max(0) / 1000) as u64;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}
