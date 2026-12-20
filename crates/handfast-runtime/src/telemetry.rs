//! Structured per-device telemetry and 31-plugin slot health snapshots.
//!
//! Every type in this module is pure data (`Serialize + Deserialize + Clone +
//! PartialEq + Eq + Default`) suitable for periodic IPC snapshots between the
//! daemon and the desktop GUI. Ephemeral secrets such as SFTP passwords are
//! excluded from [`DeviceTelemetry`] and exposed only on demand via
//! [`SftpCredentials`].

use serde::{Deserialize, Serialize};

/// Complete live telemetry and 31-plugin health snapshot for one connected device.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DeviceTelemetry {
    /// Peer battery state, once reported by `kdeconnect.battery`.
    pub battery: Option<BatteryTelemetry>,
    /// Peer cellular connectivity state, once reported by `kdeconnect.connectivity_report`.
    pub connectivity: Option<ConnectivityTelemetry>,
    /// Media players advertised by the peer via `kdeconnect.mpris`.
    pub players: Vec<RemotePlayerTelemetry>,
    /// Audio sinks advertised by the peer via `kdeconnect.systemvolume`.
    pub sinks: Vec<RemoteSinkTelemetry>,
    /// Executable remote commands advertised by the peer via `kdeconnect.runcommand`.
    pub commands: Vec<RemoteCommandItem>,
    /// Active mirrored notifications from the peer via `kdeconnect.notification`.
    pub notifications: Vec<NotificationTelemetry>,
    /// Cached SMS conversations and messages from `kdeconnect.sms.messages`.
    pub sms: SmsTelemetry,
    /// Cached contact summaries synchronized via `kdeconnect.contacts.*`.
    pub contacts: ContactsTelemetry,
    /// Non-secret status of the peer's SFTP server (`kdeconnect.sftp`).
    pub sftp: SftpTelemetry,
    /// Peer lock state reported via `kdeconnect.lock` (`Some(true)` locked, `Some(false)` unlocked).
    pub peer_locked: Option<bool>,
    /// Whether the peer confirmed remote keyboard readiness (`kdeconnect.mousepad.echo` / `keyboardstate`).
    pub remote_keyboard_ready: bool,
    /// Whether the peer currently accepts shared desktop input (`kdeconnect.shareinputdevices`).
    pub input_share_granted: bool,
    /// Full 31-plugin roster inclusion, capability, and health snapshot for this device.
    pub plugins: Vec<PluginSlotStatus>,
}

/// Peer battery report (`kdeconnect.battery`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BatteryTelemetry {
    /// Charge percentage (`0..=100`), or `None` if the peer reports no battery (`-1`).
    pub charge: Option<i32>,
    /// Whether the peer is currently charging.
    pub charging: bool,
    /// Threshold event (`0` none, `1` low battery).
    pub threshold_event: i32,
}

/// Peer cellular signal subscriptions (`kdeconnect.connectivity_report`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ConnectivityTelemetry {
    /// Reported SIM/cellular subscriptions ordered by `slot_id`.
    pub subscriptions: Vec<SignalSubscription>,
}

/// One cellular SIM slot's reported network type and signal bars.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SignalSubscription {
    /// Subscription / SIM slot identifier reported by the peer.
    pub slot_id: String,
    /// Network type label (e.g. `"LTE"`, `"5G"`, `"HSPA"`).
    pub network_type: String,
    /// Signal strength bars (`0..=4`).
    pub signal_strength: u8,
}

/// One remote media player cached by `mprisremote`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RemotePlayerTelemetry {
    /// Player identifier advertised by the peer.
    pub player: String,
    /// Track title, when reported.
    pub title: Option<String>,
    /// Track artist, when reported.
    pub artist: Option<String>,
    /// Track album, when reported.
    pub album: Option<String>,
    /// Whether playback is currently active.
    pub is_playing: bool,
    /// Playback position in milliseconds.
    pub pos_ms: i64,
    /// Total track duration in milliseconds.
    pub length_ms: i64,
    /// Volume percentage (`0..=100`), when reported.
    pub volume: Option<u8>,
    /// Whether the player supports `Play`.
    pub can_play: bool,
    /// Whether the player supports `Pause`.
    pub can_pause: bool,
    /// Whether the player supports `Next`.
    pub can_go_next: bool,
    /// Whether the player supports `Previous`.
    pub can_go_previous: bool,
    /// Whether the player supports `Seek`.
    pub can_seek: bool,
    /// Loop status (`"None"`, `"Track"`, or `"Playlist"`), when reported.
    #[serde(default)]
    pub loop_status: Option<String>,
    /// Whether shuffle mode is active, when reported.
    #[serde(default)]
    pub shuffle: Option<bool>,
}

/// One remote audio sink cached by `remotesystemvolume`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RemoteSinkTelemetry {
    /// Sink identifier used in volume/mute requests.
    pub name: String,
    /// Human-readable sink label, when reported.
    pub description: Option<String>,
    /// Current volume percentage (`0..=100`), when reported.
    pub volume: Option<u8>,
    /// Maximum raw volume scale reported by the peer (`100` by default).
    pub max_volume: u32,
    /// Whether the sink is muted.
    pub muted: bool,
    /// Whether the peer marks the sink as controllable.
    pub enabled: bool,
}

/// One executable command offered by the peer (`remotecommands`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RemoteCommandItem {
    /// Key expected in `kdeconnect.runcommand.request`.
    pub key: String,
    /// Human-readable display name.
    pub name: String,
    /// Underlying command string advertised by the peer (empty when omitted).
    pub command: String,
}

/// One active notification mirrored from the peer (`notifications`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct NotificationTelemetry {
    /// Notification identifier (`{device_id}|{raw_id}`).
    pub id: String,
    /// Originating application name on the peer.
    pub app_name: String,
    /// Notification title.
    pub title: String,
    /// Notification body text.
    pub text: String,
    /// Whether the peer allows remote dismissal (`isClearable`).
    pub dismissable: bool,
    /// Reply token (`requestReplyId`) when inline reply is supported.
    pub reply_id: Option<String>,
    /// Action button labels advertised on the notification.
    pub actions: Vec<String>,
    /// Whether the notification arrived marked `silent`.
    pub silent: bool,
}

/// Cached SMS threads and messages (`sms`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SmsTelemetry {
    /// Conversation summaries ordered by thread.
    pub conversations: Vec<SmsConversationSummary>,
    /// Cached messages across requested threads.
    pub messages: Vec<SmsMessageItem>,
}

/// Summary of one SMS/MMS conversation thread.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SmsConversationSummary {
    /// Peer thread identifier (`threadID`).
    pub thread_id: i64,
    /// Participant phone numbers / addresses known for this thread.
    pub addresses: Vec<String>,
    /// Latest message identifier in the thread, when known.
    pub last_message_id: Option<i64>,
    /// Latest message snippet.
    pub snippet: Option<String>,
    /// Latest message timestamp in Unix milliseconds, when known.
    pub timestamp_ms: Option<i64>,
    /// Unread count, when reported by the peer.
    pub unread: Option<i64>,
}

/// One cached SMS/MMS message.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SmsMessageItem {
    /// Peer message identifier (`_id`).
    pub id: Option<i64>,
    /// Owning conversation `thread_id`.
    pub thread_id: i64,
    /// Primary participant address.
    pub address: Option<String>,
    /// All participant addresses on the message.
    pub addresses: Vec<String>,
    /// Plain-text message body.
    pub body: String,
    /// Unix timestamp in milliseconds (`date`).
    pub date_ms: Option<i64>,
    /// `true` if sent from the phone (`type == 2`), `false` if received (`type == 1`).
    pub sent: bool,
    /// Structured MMS attachment parts available for download.
    pub attachments: Vec<SmsAttachmentTelemetry>,
}

/// Metadata for one downloadable SMS/MMS attachment part.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SmsAttachmentTelemetry {
    /// Numeric attachment `part_id`.
    pub part_id: i64,
    /// MIME type reported by the peer, when present.
    pub mime_type: Option<String>,
    /// Unique filename/identifier passed to `SmsRequestAttachment`.
    pub unique_identifier: String,
}

/// Cached contact summaries synchronized from the peer (`contacts`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ContactsTelemetry {
    /// Total number of contact UIDs reported by the peer.
    pub total_reported: usize,
    /// Parsed contact summaries (bounded for responsive IPC).
    pub contacts: Vec<ContactSummary>,
}

/// Parsed display summary of one vCard contact.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ContactSummary {
    /// Contact UID on the peer.
    pub uid: String,
    /// Display full name (`FN`, falling back to `N` or `uid`).
    pub full_name: String,
    /// Phone numbers extracted from `TEL` properties.
    pub phones: Vec<String>,
    /// Email addresses extracted from `EMAIL` properties.
    pub emails: Vec<String>,
}

/// Non-secret status of the peer's SFTP server (`sftp`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SftpTelemetry {
    /// Whether the peer's SFTP server is currently active.
    pub running: bool,
    /// Host/IP reported in the `kdeconnect.sftp` packet, if any.
    pub host: Option<String>,
    /// TCP port of the peer's SFTP server, when running.
    pub port: Option<u16>,
    /// Ephemeral SFTP username, when running.
    pub user: Option<String>,
    /// `(display_name, remote_path)` browse roots exposed by the peer.
    pub paths: Vec<(String, String)>,
    /// Last error reported by the peer's SFTP server, if any.
    pub last_error: Option<String>,
}

/// On-demand SFTP credentials retrieved only by explicit user action.
///
/// Kept separate from [`DeviceTelemetry`] so background status polling never
/// broadcasts session passwords. Redacted in [`std::fmt::Debug`] and zeroed on
/// drop.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SftpCredentials {
    /// Host/IP reported by the peer, if present in the packet body.
    pub host: Option<String>,
    /// TCP port of the peer's SFTP server.
    pub port: u16,
    /// Ephemeral login username.
    pub user: String,
    /// Ephemeral login password.
    pub password: String,
    /// `(display_name, remote_path)` browse roots exposed by the peer.
    pub paths: Vec<(String, String)>,
}

impl std::fmt::Debug for SftpCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SftpCredentials")
            .field("host", &self.host)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("password", &"<redacted>")
            .field("paths", &self.paths)
            .finish()
    }
}

impl Drop for SftpCredentials {
    fn drop(&mut self) {
        let len = self.password.len();
        if len > 0 {
            self.password.replace_range(.., &"\0".repeat(len));
            self.password.clear();
        }
    }
}

/// Inclusion, capability, and runtime health status for one of the 31 roster plugins.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PluginSlotStatus {
    /// Canonical plugin identifier (e.g. `"share"`, `"mprisremote"`).
    pub name: String,
    /// Human-readable title/summary from the roster.
    pub summary: String,
    /// Whether the plugin is currently enabled on this session.
    pub enabled: bool,
    /// Whether the plugin has not faulted during this session.
    pub healthy: bool,
    /// Whether this host provides the required desktop adapter.
    pub desktop_supported: bool,
    /// Required desktop adapter identifier (`"none"`, `"notifications"`, `"input"`, etc.).
    pub requirement: String,
    /// Inbound packet types handled by this plugin.
    pub incoming: Vec<String>,
    /// Outbound packet types emitted by this plugin.
    pub outgoing: Vec<String>,
    /// Fault reason or missing-adapter note, when `!healthy` or `!desktop_supported`.
    pub failure_reason: Option<String>,
}
