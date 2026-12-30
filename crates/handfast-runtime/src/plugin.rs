//! Plugin contracts and registry.

use async_trait::async_trait;

use handfast_desktop::Desktop;
use handfast_proto::{Capabilities, Packet};
use serde::{Deserialize, Serialize};

use crate::device::Device;
use crate::error::{PluginError, RuntimeError};
use crate::event::PluginEvent;
use crate::telemetry::{DeviceTelemetry, PluginSlotStatus, SftpCredentials};
use crate::transfer::Transfer;

/// Lifecycle state of a plugin in the v2 roster.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginStatus {
    /// Packet contract and host integration are implemented.
    Implemented,
    /// Listed in the parity matrix but not advertised or dispatched yet.
    Planned,
}

/// Desktop capability a plugin depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopRequirement {
    /// No desktop adapter.
    None,
    /// Clipboard.
    Clipboard,
    /// Notifications.
    Notifications,
    /// MPRIS media control.
    Media,
    /// System volume.
    Volume,
    /// Pointer or keyboard injection.
    Input,
    /// Screensaver inhibition.
    Screensaver,
    /// Desktop session locking.
    Lock,
    /// URL or file opening.
    Shell,
    /// User files or SFTP.
    Files,
    /// Telephony or SMS.
    Telephony,
    /// Contacts storage.
    Contacts,
    /// Virtual display output.
    Display,
    /// Host battery reporting.
    Battery,
    /// A fullscreen presentation view.
    Presenter,
}

impl DesktopRequirement {
    /// Stable lowercase identifier for UI and diagnostics.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Clipboard => "clipboard",
            Self::Notifications => "notifications",
            Self::Media => "media",
            Self::Volume => "volume",
            Self::Input => "input",
            Self::Screensaver => "screensaver",
            Self::Lock => "lock",
            Self::Shell => "shell",
            Self::Files => "files",
            Self::Telephony => "telephony",
            Self::Contacts => "contacts",
            Self::Display => "display",
            Self::Battery => "battery",
            Self::Presenter => "presenter",
        }
    }
}

/// Static plugin metadata. This is the single source of truth for capabilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PluginMeta {
    /// Canonical plugin name, for example `clipboard`.
    pub name: &'static str,
    /// Human-readable title.
    pub title: &'static str,
    /// Implementation status.
    pub status: PluginStatus,
    /// Packet types consumed by the plugin.
    pub incoming: &'static [&'static str],
    /// Packet types emitted by the plugin.
    pub outgoing: &'static [&'static str],
    /// Required desktop adapter.
    pub desktop: DesktopRequirement,
}

/// Packets, events and transfers produced by one plugin invocation.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct PluginOutput {
    /// Outbound packets.
    pub packets: Vec<Packet>,
    /// Typed events.
    pub events: Vec<PluginEvent>,
    /// Transfer intents the session must run.
    pub transfers: Vec<Transfer>,
}

impl PluginOutput {
    /// Empty output.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Append an outbound packet.
    #[must_use]
    pub fn with_packet(mut self, packet: Packet) -> Self {
        self.packets.push(packet);
        self
    }

    /// Append a packet if one could be built.
    ///
    /// Plugins whose packet types and bodies are constants normally cannot
    /// fail to build one, but dropping a single packet is always better than
    /// unwrapping inside a device session.
    #[must_use]
    pub fn with_optional_packet(mut self, packet: Option<Packet>) -> Self {
        if let Some(packet) = packet {
            self.packets.push(packet);
        }
        self
    }

    /// Append an event.
    #[must_use]
    pub fn with_event(mut self, event: PluginEvent) -> Self {
        self.events.push(event);
        self
    }

    /// Append a transfer intent.
    #[must_use]
    pub fn with_transfer(mut self, transfer: Transfer) -> Self {
        self.transfers.push(transfer);
        self
    }
}

/// Remote mouse button / hold operation for [`PluginAction::RemoteClick`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemoteClickButton {
    /// Left single click (`singleclick`).
    Single,
    /// Left double click (`doubleclick`).
    Double,
    /// Middle button click (`middleclick`).
    Middle,
    /// Right button click (`rightclick`).
    Right,
    /// Left button hold/press (`singlehold`).
    Press,
    /// Left button release (`singlerelease`).
    Release,
}

/// An outbound action triggered by the local user, CLI or GUI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PluginAction {
    /// Send a `kdeconnect.ping` packet with an optional message.
    Ping {
        /// Optional human-readable ping message.
        message: Option<String>,
    },
    /// Ring the remote peer (`kdeconnect.findmyphone.request`).
    FindMyPhone,
    /// Share plain text (`kdeconnect.share.request {"text": ...}`).
    ShareText {
        /// Text payload.
        text: String,
    },
    /// Share a safe `http`/`https`/`mailto` URL (`kdeconnect.share.request {"url": ...}`).
    ShareUrl {
        /// URL to share.
        url: String,
    },
    /// Request the peer's MPRIS player list (`kdeconnect.mpris.request`).
    MprisListPlayers,
    /// Request now-playing state and volume for one remote player.
    MprisRequestNowPlaying {
        /// Remote player name.
        player: String,
    },
    /// Run a transport action (`Play`, `Pause`, `PlayPause`, `Stop`, `Next`,
    /// `Previous`, `FastForward`, `Rewind`) on a remote player.
    MprisControl {
        /// Remote player name.
        player: String,
        /// Wire action name.
        action: String,
    },
    /// Set volume (`0..=100`) on a remote player.
    MprisSetVolume {
        /// Remote player name.
        player: String,
        /// Volume percentage `0..=100`.
        volume: u8,
    },
    /// Seek a remote player by relative milliseconds.
    MprisSeek {
        /// Remote player name.
        player: String,
        /// Signed seek offset in milliseconds.
        offset_ms: i64,
    },
    /// Set absolute playback position (`0..=86_400_000` ms) on a remote player (`SetPosition`).
    MprisSetPosition {
        /// Remote player name.
        player: String,
        /// Target playback position in milliseconds.
        position_ms: i64,
    },
    /// Set MPRIS loop status (`"None"`, `"Track"`, or `"Playlist"`) on a remote player (`loopStatus`).
    MprisSetLoopStatus {
        /// Remote player name.
        player: String,
        /// Target loop status (`"None"`, `"Track"`, or `"Playlist"`).
        loop_status: String,
    },
    /// Set shuffle mode on a remote player (`shuffle`).
    MprisSetShuffle {
        /// Remote player name.
        player: String,
        /// Target shuffle flag.
        shuffle: bool,
    },
    /// Execute an advertised remote command by key (`kdeconnect.runcommand.request`).
    RemoteCommandRun {
        /// Command key advertised by the peer.
        key: String,
    },
    /// Set volume (`0..=100`) on a remote audio sink (`kdeconnect.systemvolume.request`).
    RemoteVolumeSet {
        /// Sink name advertised by the peer.
        name: String,
        /// Volume percentage `0..=100`.
        volume: u8,
    },
    /// Mute or unmute a remote audio sink (`kdeconnect.systemvolume.request`).
    RemoteVolumeMute {
        /// Sink name advertised by the peer.
        name: String,
        /// Target mute state.
        muted: bool,
    },
    /// Request the peer's SMS conversation list (`kdeconnect.sms.request_conversations`).
    SmsRequestConversations,
    /// Request messages in one SMS thread (`kdeconnect.sms.request_conversation`).
    SmsRequestConversation {
        /// Thread ID (`threadID` on the wire).
        thread_id: i64,
        /// Optional start timestamp in ms (`rangeStartTimestamp`).
        range_start_timestamp_ms: Option<i64>,
        /// Optional max count (`numberToRequest`).
        number_to_request: Option<i64>,
    },
    /// Send an SMS via protocol v2 (`kdeconnect.sms.request`).
    SmsSend {
        /// Recipient phone numbers/addresses.
        addresses: Vec<String>,
        /// Text body to send.
        message_body: String,
        /// Optional SIM subscription ID (`subID`).
        sub_id: Option<i64>,
    },
    /// Request one SMS attachment (`kdeconnect.sms.request_attachment`).
    SmsRequestAttachment {
        /// Numeric attachment part ID.
        part_id: i64,
        /// Unique filename/identifier from the message metadata.
        unique_identifier: String,
    },
    /// Ask the remote phone to start its SFTP server (`kdeconnect.sftp.request {"startBrowsing": true}`).
    SftpStartBrowsing,
    /// Dismiss a mirrored phone notification (`kdeconnect.notification.request {"cancel": ...}`).
    NotificationDismiss {
        /// Notification ID.
        id: String,
    },
    /// Reply to a mirrored phone notification (`kdeconnect.notification.reply`).
    NotificationReply {
        /// `requestReplyId` from the notification.
        request_reply_id: String,
        /// Reply message body.
        message: String,
    },
    /// Trigger an action button on a mirrored phone notification (`kdeconnect.notification.action`).
    NotificationAction {
        /// Notification key/id.
        key: String,
        /// Action label.
        action: String,
    },
    /// Request the peer's active notifications (`kdeconnect.notification.request {"request": true}`).
    NotificationRequestActive,
    /// Request the peer's contact UIDs and timestamps (`kdeconnect.contacts.request_all_uids_timestamps`).
    ContactsSync,
    /// Move the remote peer's pointer (`kdeconnect.mousepad.request {"dx": ..., "dy": ...}`).
    RemoteMove {
        /// Horizontal relative delta in pixels.
        dx: i32,
        /// Vertical relative delta in pixels.
        dy: i32,
    },
    /// Send a mouse click, double-click, hold, or release (`kdeconnect.mousepad.request`).
    RemoteClick {
        /// Mouse button or hold action.
        button: RemoteClickButton,
    },
    /// Scroll on the remote peer (`kdeconnect.mousepad.request {"scroll": true, "dx": ..., "dy": ...}`).
    RemoteScroll {
        /// Horizontal scroll delta.
        dx: i32,
        /// Vertical scroll delta.
        dy: i32,
    },
    /// Send typed text or a KDE Connect special key (`1..=32`) to the remote peer.
    RemoteKeyPress {
        /// UTF-8 key text (may be empty when `special_key` is set).
        key: String,
        /// Optional KDE Connect special key code (`1..=32`).
        special_key: Option<i32>,
        /// Shift modifier.
        shift: bool,
        /// Control modifier.
        ctrl: bool,
        /// Alt modifier.
        alt: bool,
        /// Super/Meta/Windows modifier.
        super_key: bool,
    },
    /// Request the remote peer's configured command list (`kdeconnect.runcommand.request {"requestCommandList": true}`).
    RemoteCommandsList,
    /// Request the remote peer's audio sink list (`kdeconnect.systemvolume.request {"requestSinks": true}`).
    RemoteVolumeRequestSinks,
    /// Request locking (`true`) or unlocking (`false`) the remote peer (`kdeconnect.lock.request {"setLocked": ...}`).
    RemoteLock {
        /// Target lock state on the remote peer.
        lock: bool,
    },
    /// Move the remote peer's presentation pointer (`kdeconnect.presenter {"dx": ..., "dy": ...}`).
    ///
    /// Coordinates are integer milli-units (`1000 == 1.0`, range `-1000..=1000`)
    /// so [`PluginAction`] remains [`Eq`].
    PresenterPointer {
        /// Normalized horizontal delta in milli-units (`-1000..=1000`).
        dx_milli: i32,
        /// Normalized vertical delta in milli-units (`-1000..=1000`).
        dy_milli: i32,
    },
    /// Stop the remote peer's presentation overlay (`kdeconnect.presenter {"stop": true}`).
    PresenterStop,
}

impl PluginAction {
    /// Canonical plugin name that owns this outbound action.
    #[must_use]
    pub const fn target_plugin(&self) -> &'static str {
        match self {
            Self::Ping { .. } => "ping",
            Self::FindMyPhone => "findmyphone",
            Self::ShareText { .. } | Self::ShareUrl { .. } => "share",
            Self::MprisListPlayers
            | Self::MprisRequestNowPlaying { .. }
            | Self::MprisControl { .. }
            | Self::MprisSetVolume { .. }
            | Self::MprisSeek { .. }
            | Self::MprisSetPosition { .. }
            | Self::MprisSetLoopStatus { .. }
            | Self::MprisSetShuffle { .. } => "mprisremote",
            Self::RemoteCommandRun { .. } | Self::RemoteCommandsList => "remotecommands",
            Self::RemoteVolumeSet { .. }
            | Self::RemoteVolumeMute { .. }
            | Self::RemoteVolumeRequestSinks => "remotesystemvolume",
            Self::SmsRequestConversations
            | Self::SmsRequestConversation { .. }
            | Self::SmsSend { .. }
            | Self::SmsRequestAttachment { .. } => "sms",
            Self::SftpStartBrowsing => "sftp",
            Self::NotificationDismiss { .. }
            | Self::NotificationReply { .. }
            | Self::NotificationAction { .. }
            | Self::NotificationRequestActive => "notifications",
            Self::ContactsSync => "contacts",
            Self::RemoteMove { .. } | Self::RemoteClick { .. } | Self::RemoteScroll { .. } => {
                "remotecontrol"
            }
            Self::RemoteKeyPress { .. } => "remotekeyboard",
            Self::RemoteLock { .. } => "lockdevice",
            Self::PresenterPointer { .. } | Self::PresenterStop => "presenter",
        }
    }
}

/// Borrowed context available to a plugin invocation.
pub struct PluginContext<'a> {
    /// Device that sent or will receive the packet.
    pub device: &'a Device,
    /// Desktop adapters on this host.
    pub desktop: &'a Desktop,
    /// Host-wide plugin settings, loaded once at start.
    ///
    /// Read-only: a plugin that needs new settings is reconfigured by
    /// restarting the daemon, so no plugin can edit what governs its peers.
    pub config: &'a crate::config::PluginConfig,
}

/// A fault-isolated packet handler.
#[async_trait]
pub trait Plugin: Send + Sync {
    /// Static metadata.
    fn meta(&self) -> &'static PluginMeta;

    /// Called when a device link opens.
    async fn on_connect(
        &mut self,
        _ctx: &mut PluginContext<'_>,
    ) -> Result<PluginOutput, PluginError> {
        Ok(PluginOutput::new())
    }

    /// Handle one inbound packet.
    async fn on_packet(
        &mut self,
        ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Result<PluginOutput, PluginError>;

    /// Optional synchronous fast-path for [`Self::on_packet`].
    ///
    /// Plugins that do not need to `.await` while handling `packet` can
    /// override this method and return `Some(result)` to bypass boxing a
    /// future on the hot dispatch path. Returning `None` falls back to
    /// [`Self::on_packet`].
    fn try_on_packet(
        &mut self,
        _ctx: &mut PluginContext<'_>,
        _packet: &Packet,
    ) -> Option<Result<PluginOutput, PluginError>> {
        None
    }

    /// Called when a device link closes.
    async fn on_disconnect(
        &mut self,
        _ctx: &mut PluginContext<'_>,
    ) -> Result<PluginOutput, PluginError> {
        Ok(PluginOutput::new())
    }

    /// Periodic opportunity to originate packets from local state.
    ///
    /// The session calls this once per tick for every enabled plugin whose
    /// [`Self::has_tick_work`] returns `true`. Like the other hooks the
    /// output's packets are sent to the peer and its events go to the daemon.
    /// A plugin that has nothing to say returns an empty output, which is the
    /// default.
    async fn on_tick(&mut self, _ctx: &mut PluginContext<'_>) -> Result<PluginOutput, PluginError> {
        Ok(PluginOutput::new())
    }

    /// Optional synchronous fast-path for [`Self::on_tick`].
    ///
    /// Plugins that can finish a tick without `.await` can override this
    /// method and return `Some(result)` to bypass boxing a future. Returning
    /// `None` falls back to [`Self::on_tick`].
    fn try_on_tick(
        &mut self,
        _ctx: &mut PluginContext<'_>,
    ) -> Option<Result<PluginOutput, PluginError>> {
        None
    }

    /// Whether [`Self::on_tick`] has pending outbound work or polls a host
    /// adapter on this tick.
    ///
    /// Returning `false` allows [`crate::DeviceHost::on_tick`] to skip
    /// allocating a boxed future for idle plugins. Defaults to `true` so custom
    /// or test [`Plugin`] implementations that override [`Self::on_tick`] remain
    /// active without extra boilerplate.
    fn has_tick_work(&self) -> bool {
        true
    }

    /// Adaptive delay before this plugin next requires [`Self::on_tick`], or
    /// `None` when the plugin is completely event-driven and can sleep until
    /// an inbound packet or outbound action arrives.
    ///
    /// Plugins with queued outbound packets return `Some(Duration::ZERO)`;
    /// polling adapters return an adaptive interval that backs off when idle.
    fn next_tick_interval(&self) -> Option<std::time::Duration> {
        if self.has_tick_work() {
            Some(std::time::Duration::from_secs(1))
        } else {
            None
        }
    }

    /// Whether this plugin's next tick deadline is urgent (for example an
    /// active retry backoff or running child-process drain) and must NOT be
    /// stretched to the event-driven 60 s fallback interval.
    fn is_tick_urgent(&self) -> bool {
        self.next_tick_interval()
            .is_some_and(|delay| delay.is_zero())
    }

    /// Handle an outbound user/CLI/GUI action targeting this plugin.
    ///
    /// Plugins that support outbound actions override this hook and return any
    /// resulting packets, events or transfers immediately. The default
    /// implementation reports [`PluginError::UnsupportedAction`].
    async fn on_action(
        &mut self,
        _ctx: &mut PluginContext<'_>,
        _action: &PluginAction,
    ) -> Result<PluginOutput, PluginError> {
        Err(PluginError::UnsupportedAction(self.meta().name))
    }

    /// Optional synchronous fast-path for [`Self::on_action`].
    ///
    /// Plugins that can handle `action` without `.await` can override this
    /// method and return `Some(result)` to bypass boxing a future. Returning
    /// `None` falls back to [`Self::on_action`].
    fn try_on_action(
        &mut self,
        _ctx: &mut PluginContext<'_>,
        _action: &PluginAction,
    ) -> Option<Result<PluginOutput, PluginError>> {
        None
    }

    /// Whether [`Self::telemetry`] populates any field on [`DeviceTelemetry`].
    ///
    /// Returning `false` lets [`crate::DeviceHost::telemetry_for`] skip the
    /// virtual dispatch when assembling snapshots. Defaults to `true` for custom
    /// [`Plugin`] implementations.
    fn has_telemetry(&self) -> bool {
        true
    }

    /// Populate any cached peer state owned by this plugin into `telemetry`.
    ///
    /// Called synchronously when assembling a [`DeviceTelemetry`] snapshot.
    fn telemetry(&self, _telemetry: &mut DeviceTelemetry) {}

    /// Return on-demand remote SFTP credentials if this plugin holds an active
    /// remote SFTP session.
    fn sftp_credentials(&self) -> Option<SftpCredentials> {
        None
    }
}

/// Creates fresh plugin instances.
pub trait PluginFactory: Send + Sync {
    /// Metadata for the produced plugin.
    fn meta(&self) -> &'static PluginMeta;

    /// Build a new instance.
    fn create(&self) -> Box<dyn Plugin>;
}

/// All plugin factories known to the daemon.
pub struct Registry {
    factories: Vec<Box<dyn PluginFactory>>,
}

impl Registry {
    /// Build a registry from factories.
    #[must_use]
    pub fn new(factories: Vec<Box<dyn PluginFactory>>) -> Self {
        Self { factories }
    }

    /// Registered factories.
    #[must_use]
    pub fn factories(&self) -> &[Box<dyn PluginFactory>] {
        &self.factories
    }

    /// Consume the registry and return its factories.
    #[must_use]
    pub fn into_factories(self) -> Vec<Box<dyn PluginFactory>> {
        self.factories
    }

    /// Metadata for every registered plugin.
    pub fn metas(&self) -> impl Iterator<Item = &'static PluginMeta> + '_ {
        self.factories.iter().map(|factory| factory.meta())
    }

    /// Create one instance of every registered plugin.
    #[must_use]
    pub fn create_all(&self) -> Vec<Box<dyn Plugin>> {
        self.factories
            .iter()
            .map(|factory| factory.create())
            .collect()
    }

    /// Advertised capabilities from implemented plugins whose desktop
    /// adapters exist on this host.
    ///
    /// # Errors
    ///
    /// Fails if a plugin metadata table contains a malformed packet type.
    pub fn capabilities(&self, desktop: &Desktop) -> Result<Capabilities, RuntimeError> {
        let mut incoming = Vec::with_capacity(64);
        let mut outgoing = Vec::with_capacity(64);
        for factory in &self.factories {
            let meta = factory.meta();
            if meta.status != PluginStatus::Implemented || !desktop_available(desktop, meta.desktop)
            {
                continue;
            }
            incoming.extend(meta.incoming.iter().copied());
            outgoing.extend(meta.outgoing.iter().copied());
        }
        Ok(Capabilities::new(incoming, outgoing)?)
    }

    /// Static 31-plugin slot descriptors for `desktop` when no active session
    /// exists yet.
    #[must_use]
    pub fn plugin_slots(&self, desktop: &Desktop) -> Vec<PluginSlotStatus> {
        self.factories
            .iter()
            .map(|factory| slot_status_from_meta(factory.meta(), desktop, None, None))
            .collect()
    }
}

/// Build static plugin slot descriptors from metadata without instantiating
/// plugin factories.
#[must_use]
pub fn plugin_slots_from_metas(
    metas: &[&'static PluginMeta],
    desktop: &Desktop,
) -> Vec<PluginSlotStatus> {
    metas
        .iter()
        .map(|meta| slot_status_from_meta(meta, desktop, None, None))
        .collect()
}

pub(crate) fn slot_status_from_meta(
    meta: &'static PluginMeta,
    desktop: &Desktop,
    enabled_override: Option<bool>,
    fault_reason: Option<&str>,
) -> PluginSlotStatus {
    let desktop_supported = desktop_available(desktop, meta.desktop);
    let implemented = meta.status == PluginStatus::Implemented;
    let enabled = enabled_override.unwrap_or(implemented && desktop_supported);
    let healthy = fault_reason.is_none();
    let failure_reason = if let Some(reason) = fault_reason {
        Some(reason.to_string())
    } else if !implemented {
        Some("not implemented".to_string())
    } else if !desktop_supported {
        Some(format!(
            "missing local {} desktop adapter",
            meta.desktop.as_str()
        ))
    } else {
        None
    };
    PluginSlotStatus {
        name: meta.name.to_string(),
        summary: meta.title.to_string(),
        enabled,
        healthy,
        desktop_supported,
        requirement: meta.desktop.as_str().to_string(),
        incoming: meta.incoming.iter().map(|s| (*s).to_string()).collect(),
        outgoing: meta.outgoing.iter().map(|s| (*s).to_string()).collect(),
        failure_reason,
    }
}

pub(crate) fn desktop_available(desktop: &Desktop, requirement: DesktopRequirement) -> bool {
    match requirement {
        DesktopRequirement::None => true,
        DesktopRequirement::Clipboard => desktop.clipboard.is_some(),
        DesktopRequirement::Notifications => desktop.notifier.is_some(),
        DesktopRequirement::Media => desktop.media.is_some(),
        DesktopRequirement::Volume => desktop.volume.is_some(),
        DesktopRequirement::Input => desktop.input.is_some(),
        DesktopRequirement::Screensaver => desktop.screensaver.is_some(),
        DesktopRequirement::Lock => desktop.lock.is_some(),
        DesktopRequirement::Shell => desktop.shell.is_some(),
        DesktopRequirement::Files => desktop.files.is_some(),
        DesktopRequirement::Battery => desktop.battery.is_some(),
        DesktopRequirement::Presenter => desktop.presenter.is_some(),
        DesktopRequirement::Telephony => desktop.telephony.is_some(),
        DesktopRequirement::Contacts => desktop.contacts.is_some(),
        DesktopRequirement::Display => desktop.display.is_some(),
    }
}
