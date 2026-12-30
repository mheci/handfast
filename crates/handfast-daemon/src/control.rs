//! Same-user local control channel.
//!
//! Unix uses a Unix domain socket with a peer-credential check; Windows uses a
//! per-`data_dir` named pipe with a current-user DACL. Each frame is a 4-byte
//! big-endian length followed by JSON, capped at [`MAX_FRAME`] (4 MiB).
//!
//! The server never touches the session map. It forwards a [`DaemonCommand`] to
//! the daemon event loop and relays the framed result. The path is validated by
//! `Files::open_outgoing` inside the session, so a directory or special file
//! fails before a packet is sent.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Mutex, OnceLock};
use std::task::Poll;
use std::time::Duration;
#[cfg(windows)]
use std::time::Instant;

use handfast_desktop::Desktop;
use handfast_proto::DeviceId;
use handfast_runtime::{DeviceTelemetry, PluginAction, PluginSlotStatus, SftpCredentials};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch};

#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
#[cfg(unix)]
use tokio::net::{UnixListener, UnixStream};

#[cfg(windows)]
mod windows;

/// Largest accepted frame body (4 MiB on the same-user local IPC channel to
/// safely accommodate enriched GUI telemetry snapshots).
pub const MAX_FRAME: usize = 4 * 1024 * 1024;

/// Deadline for one frame read or write.
pub const CONTROL_IO_TIMEOUT: Duration = Duration::from_secs(5);

/// Default synchronous RPC deadline for [`ControlClient`] requests.
pub const CONTROL_RPC_TIMEOUT: Duration = Duration::from_secs(10);

/// Transfer deadline for [`ControlClient::share_file`].
pub const SHARE_TRANSFER_TIMEOUT: Duration = Duration::from_secs(300);

/// Maximum idle [`ControlClient`] instances retained per `data_dir` in [`ControlPool`].
const MAX_POOLED_CLIENTS_PER_DIR: usize = 4;

/// Idle keep-alive timeout on an established local control connection.
const CONTROL_KEEPALIVE_IDLE: Duration = Duration::from_secs(60);

/// The message the server writes when the daemon has stopped.
const DAEMON_SHUT_DOWN: &str = "daemon shut down";

/// Maximum device rows in one status snapshot.
///
/// A frame body over [`MAX_FRAME`] fails at `write_frame`, so a device list
/// that would overflow the frame is capped and reported with
/// [`DaemonStatus::truncated`].
pub const MAX_STATUS_DEVICES: usize = 128;

#[allow(clippy::trivially_copy_pass_by_ref)]
const fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

/// One request on the local control channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlRequest {
    /// Send a local file to a connected device.
    Share {
        /// Paired device ID.
        device_id: DeviceId,
        /// Local source path. The daemon validates it.
        path: PathBuf,
    },
    /// Read one daemon status snapshot.
    Status,
    /// Stop the daemon through its bounded shutdown path.
    Shutdown,
    /// Accept or reject a pending pairing request.
    PairingDecision {
        /// Device ID shown in the pairing prompt. The daemon validates it.
        device_id: String,
        /// Whether to accept the request.
        accept: bool,
        /// Fingerprint of the certificate the caller saw, so a stale decision
        /// cannot answer a newer prompt for the same device.
        fingerprint: String,
    },
    /// Send an outbound protocol v8 pairing request to a connected unpaired device.
    PairRequest {
        /// Target device ID. The daemon validates it.
        device_id: String,
    },
    /// Unpair a paired device or cancel a pending pairing request.
    Unpair {
        /// Target device ID. The daemon validates it.
        device_id: String,
    },
    /// Execute an outbound plugin action on a connected paired device.
    PluginAction {
        /// Connected paired device ID.
        device_id: DeviceId,
        /// Typed outbound action to dispatch through `DeviceHost::act`.
        action: PluginAction,
    },
    /// Read one enriched GUI snapshot (status, live telemetry, 31-plugin roster,
    /// overrides, and editable host configuration).
    GuiSnapshot,
    /// Read one enriched GUI snapshot only when the daemon's monotonic state
    /// revision differs from `since_revision` (returns a tiny unchanged marker
    /// when idle, skipping `redb`, telemetry cloning, and 30 KB JSON).
    GuiSnapshotIfChanged {
        /// Last revision observed by the caller (`0` forces a full snapshot).
        since_revision: u64,
        /// Last static host `roster_plugins` revision already cached by the
        /// caller. When it matches the daemon's current roster revision, the
        /// daemon omits the static 31-plugin roster from the incremental reply.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since_roster_revision: Option<u64>,
    },
    /// Set or clear a global default plugin enable/disable override (`None` clears).
    SetGlobalPluginEnabled {
        /// Roster plugin name.
        plugin: String,
        /// `Some(true)` enable, `Some(false)` disable, `None` clear override.
        enabled: Option<bool>,
    },
    /// Set or clear a per-device plugin enable/disable override (`None` clears).
    SetDevicePluginEnabled {
        /// Target device ID.
        device_id: DeviceId,
        /// Roster plugin name.
        plugin: String,
        /// `Some(true)` enable, `Some(false)` disable, `None` clear override.
        enabled: Option<bool>,
    },
    /// Validate and save host configuration (`plugins.toml` + persisted settings).
    SaveConfig {
        /// New configuration payload.
        config: SaveConfigRequest,
    },
    /// Fetch on-demand SFTP credentials for an active connected device.
    ///
    /// Credentials are intentionally excluded from periodic [`Self::GuiSnapshot`]
    /// polling so ephemeral passwords are only transmitted when explicitly requested.
    GetSftpCredentials {
        /// Connected paired device ID.
        device_id: DeviceId,
    },
    /// Cancel an active or queued inbound or outbound file transfer.
    CancelTransfer {
        /// Connected paired device ID.
        device_id: DeviceId,
        /// Transfer identifier reported in [`TransferSummary::transfer_id`].
        transfer_id: u64,
    },
}

/// One response on the local control channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ControlResponse {
    /// The transfer completed.
    Ok {
        /// Bytes written to the payload.
        bytes: u64,
    },
    /// The daemon status snapshot.
    Status {
        /// Boxed so the variant stays small next to `Ok`.
        status: Box<DaemonStatus>,
    },
    /// The daemon accepted the shutdown request.
    ShuttingDown,
    /// The daemon recorded the pairing decision.
    Decided,
    /// The daemon sent an outbound pairing request.
    PairRequested {
        /// 8-character uppercase hex SAS verification key matching KDE Connect.
        verification_key: String,
    },
    /// The daemon unpaired the device (or cancelled its pending request).
    Unpaired,
    /// The plugin action executed without error.
    ActionOk,
    /// Enriched GUI snapshot.
    GuiSnapshot {
        /// Boxed so the enum stays compact.
        snapshot: Box<GuiSnapshot>,
    },
    /// Enriched GUI snapshot paired with the daemon's monotonic state revision.
    GuiSnapshotRevision {
        /// Current daemon state revision.
        revision: u64,
        /// Monotonic generation of static host `roster_plugins` metadata (`0` for legacy daemons).
        #[serde(default, skip_serializing_if = "is_zero_u64")]
        roster_revision: u64,
        /// Boxed so the enum stays compact.
        snapshot: Box<GuiSnapshot>,
    },
    /// Compact reply to [`ControlRequest::GuiSnapshotIfChanged`] when no daemon
    /// state has mutated since `since_revision`.
    GuiSnapshotUnchanged {
        /// Current daemon state revision (equals `since_revision`).
        revision: u64,
        /// Whole seconds since the daemon started.
        uptime_secs: u64,
    },
    /// Global or per-device plugin override was persisted and hot-applied.
    PluginUpdated,
    /// Configuration was validated and persisted.
    ConfigSaved {
        /// `true` when changes such as `device_name` or `incoming_dir` require
        /// a daemon restart to take full effect.
        restart_required: bool,
    },
    /// On-demand SFTP credentials for a connected peer, if active.
    SftpCredentials {
        /// Ephemeral SFTP session credentials (or `None` when not mounted).
        credentials: Option<SftpCredentials>,
    },
    /// Result of [`ControlRequest::CancelTransfer`].
    TransferCancelled {
        /// `true` when an active or queued transfer matched `transfer_id` and was cancelled.
        cancelled: bool,
    },
    /// The request failed. The message is safe to print.
    Err {
        /// Failure reason.
        message: String,
    },
}

/// One daemon status snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonStatus {
    /// The daemon's crate version.
    pub version: String,
    /// Process ID.
    pub pid: u32,
    /// Whole seconds since the daemon started.
    pub uptime_secs: u64,
    /// This device's public identity.
    pub identity: IdentitySummary,
    /// Resolved incoming directory.
    pub incoming_dir: PathBuf,
    /// Connected devices, sorted by device ID.
    pub connected: Vec<DeviceSummary>,
    /// Paired devices from the store, sorted by device ID.
    pub paired: Vec<PairedDevice>,
    /// Pairing requests waiting for an answer, sorted by device ID.
    pub pending_pairings: Vec<PairingSummary>,
    /// In-flight transfers, sorted by device ID then transfer ID.
    pub transfers: Vec<TransferSummary>,
    /// Whether a device list hit [`MAX_STATUS_DEVICES`].
    pub truncated: bool,
}

/// This device's public identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentitySummary {
    /// Device identifier.
    pub device_id: DeviceId,
    /// Display name.
    pub device_name: String,
    /// Device type string.
    pub device_type: String,
    /// SHA-256 of the DER certificate as hex.
    pub fingerprint: String,
    /// Advertised KDE Connect TCP port.
    pub tcp_port: u16,
}

/// A connected device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceSummary {
    /// Device identifier.
    pub device_id: DeviceId,
    /// Display name.
    pub device_name: String,
    /// Device type string.
    pub device_type: String,
    /// Whether a link to this device is open. Always `true` in `connected`.
    pub connected: bool,
}

/// A paired device from the store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedDevice {
    /// Device identifier.
    pub device_id: DeviceId,
    /// Display name.
    pub device_name: String,
    /// Device type string.
    pub device_type: String,
    /// Whether a link to this device is open.
    pub connected: bool,
}

/// A pairing request waiting for an answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingSummary {
    /// Peer device ID.
    pub device_id: DeviceId,
    /// Peer display name.
    pub device_name: String,
    /// SHA-256 of the peer certificate as hex.
    pub fingerprint: String,
    /// 8-character uppercase hex SAS verification key matching KDE Connect
    /// (`SHA-256(max(spki) || min(spki) || timestamp)`).
    #[serde(default)]
    pub verification_key: Option<String>,
}

/// An in-flight transfer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferSummary {
    /// Device identifier.
    pub device_id: DeviceId,
    /// Transfer identifier assigned by the session.
    pub transfer_id: u64,
    /// Bytes moved so far.
    pub bytes: u64,
    /// Declared total, or `None` when the peer sent no size.
    pub total: Option<u64>,
    /// Sanitized file basename being transferred, when known.
    #[serde(default)]
    pub filename: Option<String>,
    /// Transfer direction (`"inbound"` or `"outbound"`), when known.
    #[serde(default)]
    pub direction: Option<String>,
}

/// One allowlisted RunCommand entry stored in `plugins.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RunCommandEntry {
    /// Stable command key sent by peers.
    pub key: String,
    /// Display name shown on the peer device.
    pub name: String,
    /// Direct executable path + arguments (never executed through a shell).
    pub command: String,
}

/// Snapshot of host-level editable daemon configuration (`plugins.toml` + `state.db`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DaemonConfigSnapshot {
    /// Persisted custom device name override (`None` uses the OS hostname).
    pub configured_device_name: Option<String>,
    /// Persisted custom incoming directory override (`None` uses the OS default).
    pub configured_incoming_dir: Option<PathBuf>,
    /// Configured RunCommand allowlist entries.
    pub run_commands: Vec<RunCommandEntry>,
    /// Configured `sendnotifications` application allowlist.
    pub send_notifications_apps: Vec<String>,
    /// Optional local vCard directory for serving contacts.
    pub contacts_directory: Option<PathBuf>,
    /// Whether Linux ModemManager (`mmtelephony`) polling is enabled.
    pub mmtelephony_enabled: bool,
    /// Resolved path to `plugins.toml`.
    pub config_file: PathBuf,
    /// Resolved path to the daemon log file (`handfast.log`).
    pub log_file: PathBuf,
}

/// Editable configuration payload submitted by [`ControlRequest::SaveConfig`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SaveConfigRequest {
    /// Optional custom device name (`None` or blank resets to OS hostname).
    pub device_name: Option<String>,
    /// Optional custom incoming directory (`None` or empty resets to OS default).
    pub incoming_dir: Option<PathBuf>,
    /// Allowlisted RunCommand entries.
    pub run_commands: Vec<RunCommandEntry>,
    /// Allowed application names for `sendnotifications`.
    pub send_notifications_apps: Vec<String>,
    /// Optional vCard directory for `contacts`.
    pub contacts_directory: Option<PathBuf>,
    /// Enable Linux ModemManager (`mmtelephony`) polling.
    pub mmtelephony_enabled: bool,
}

/// Enriched snapshot returned by [`ControlRequest::GuiSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuiSnapshot {
    /// Base daemon status (identity, connected/paired/pending devices, transfers).
    pub status: DaemonStatus,
    /// Live structured telemetry for every active connected paired session.
    pub telemetry: Vec<(DeviceId, DeviceTelemetry)>,
    /// Static descriptor for all 31 roster plugins on this host's desktop adapters.
    pub roster_plugins: Vec<PluginSlotStatus>,
    /// Global plugin default overrides from `state.db`.
    pub global_plugin_overrides: Vec<(String, bool)>,
    /// Per-device plugin overrides from `state.db` for every paired device.
    pub device_plugin_overrides: Vec<(DeviceId, Vec<(String, bool)>)>,
    /// Current editable daemon configuration (`plugins.toml` + persisted settings).
    pub config: DaemonConfigSnapshot,
}

/// One command for the daemon event loop.
#[derive(Debug)]
pub enum DaemonCommand {
    /// Queue an outbound file and reply when the transfer ends.
    Share {
        /// Paired device ID.
        device_id: DeviceId,
        /// Local source path.
        path: PathBuf,
        /// Reply sender. The daemon event loop never awaits the transfer.
        reply: oneshot::Sender<ControlResponse>,
    },
    /// Build a status snapshot and reply.
    Status {
        /// Reply sender.
        reply: oneshot::Sender<ControlResponse>,
    },
    /// Reply, then complete the daemon's shutdown future.
    Shutdown {
        /// Reply sender.
        reply: oneshot::Sender<ControlResponse>,
    },
    /// Answer one open pairing prompt and reply.
    PairingDecision {
        /// Device ID of the open prompt.
        device_id: DeviceId,
        /// Whether to accept the request.
        accept: bool,
        /// Fingerprint the caller saw, checked against the open prompt.
        fingerprint: String,
        /// Reply sender.
        reply: oneshot::Sender<ControlResponse>,
    },
    /// Send an outbound pairing request to a connected unpaired device.
    PairRequest {
        /// Target device ID.
        device_id: DeviceId,
        /// Reply sender.
        reply: oneshot::Sender<ControlResponse>,
    },
    /// Unpair a device or cancel a pending pairing request.
    Unpair {
        /// Target device ID.
        device_id: DeviceId,
        /// Reply sender.
        reply: oneshot::Sender<ControlResponse>,
    },
    /// Execute an outbound plugin action on a connected paired device.
    PluginAction {
        /// Target device ID.
        device_id: DeviceId,
        /// Typed plugin action.
        action: PluginAction,
        /// Reply sender.
        reply: oneshot::Sender<ControlResponse>,
    },
    /// Build an enriched [`GuiSnapshot`] and reply.
    GuiSnapshot {
        /// Reply sender.
        reply: oneshot::Sender<ControlResponse>,
    },
    /// Reply with [`ControlResponse::GuiSnapshotUnchanged`] when the daemon's
    /// state revision equals `since_revision`, or [`ControlResponse::GuiSnapshotRevision`]
    /// with a fresh snapshot otherwise.
    GuiSnapshotIfChanged {
        /// Last revision observed by the caller (`0` forces a full snapshot).
        since_revision: u64,
        /// Optional cached static roster generation so unchanged host metadata can be omitted.
        since_roster_revision: Option<u64>,
        /// Reply sender.
        reply: oneshot::Sender<ControlResponse>,
    },
    /// Persist and hot-apply a global default plugin override.
    SetGlobalPluginEnabled {
        /// Roster plugin name.
        plugin: String,
        /// Enable/disable override, or `None` to clear.
        enabled: Option<bool>,
        /// Reply sender.
        reply: oneshot::Sender<ControlResponse>,
    },
    /// Persist and hot-apply a per-device plugin override.
    SetDevicePluginEnabled {
        /// Target device ID.
        device_id: DeviceId,
        /// Roster plugin name.
        plugin: String,
        /// Enable/disable override, or `None` to clear.
        enabled: Option<bool>,
        /// Reply sender.
        reply: oneshot::Sender<ControlResponse>,
    },
    /// Validate and persist `plugins.toml` and store settings.
    SaveConfig {
        /// Configuration payload.
        config: SaveConfigRequest,
        /// Reply sender.
        reply: oneshot::Sender<ControlResponse>,
    },
    /// Fetch on-demand SFTP credentials for an active connected device.
    GetSftpCredentials {
        /// Connected paired device ID.
        device_id: DeviceId,
        /// Reply sender.
        reply: oneshot::Sender<ControlResponse>,
    },
    /// Cancel an active or queued transfer on a connected device session.
    CancelTransfer {
        /// Connected paired device ID.
        device_id: DeviceId,
        /// Transfer identifier to cancel.
        transfer_id: u64,
        /// Reply sender.
        reply: oneshot::Sender<ControlResponse>,
    },
}

/// Errors from the local control channel.
#[derive(Debug, thiserror::Error)]
pub enum ControlError {
    /// A filesystem or stream operation failed.
    #[error("control io: {0}")]
    Io(#[from] io::Error),

    /// The frame is empty, over the cap or truncated.
    #[error("control frame: {0}")]
    Frame(String),

    /// The frame body is not valid JSON for the expected type.
    #[error("control json: {0}")]
    Json(#[from] serde_json::Error),

    /// No daemon is listening on the control endpoint.
    #[error("handfast is not running")]
    NotRunning,

    /// Another daemon already owns the control endpoint.
    #[error("another handfast is already running")]
    AlreadyRunning,

    /// The endpoint path is unsafe or unsupported.
    #[error("control endpoint: {0}")]
    Endpoint(String),

    /// A frame operation exceeded [`CONTROL_IO_TIMEOUT`].
    #[error("control timeout: {0}")]
    Timeout(&'static str),

    /// The daemon replied with an error.
    #[error("{0}")]
    Remote(String),
}

/// Result of [`ControlClient::gui_snapshot_with_fallback`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuiSnapshotResult {
    /// Snapshot received from the daemon or synthesized from legacy `Status`.
    pub snapshot: GuiSnapshot,
    /// `true` when the daemon rejected `GuiSnapshot` and `Status` fallback was used.
    pub legacy_fallback: bool,
}

/// Result of [`ControlClient::gui_snapshot_if_changed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuiSnapshotPollResult {
    /// Monotonic daemon state revision (`0` for legacy daemons without revision support).
    pub revision: u64,
    /// Whole seconds since the daemon started.
    pub uptime_secs: u64,
    /// `true` when `snapshot` carries a freshly decoded [`GuiSnapshot`].
    pub changed: bool,
    /// Present when `changed == true`, `None` on fast unchanged polls.
    pub snapshot: Option<GuiSnapshot>,
    /// `true` when the daemon rejected `GuiSnapshot` and `Status` fallback was used.
    pub legacy_fallback: bool,
}

/// Synthesize a backward-compatible [`GuiSnapshot`] from a bare [`DaemonStatus`].
#[must_use]
pub fn synthesize_legacy_snapshot(status: DaemonStatus, data_dir: &Path) -> GuiSnapshot {
    let roster_plugins =
        handfast_runtime::plugin_slots_from_metas(handfast_plugins::metas(), &Desktop::default());
    GuiSnapshot {
        status,
        telemetry: Vec::new(),
        roster_plugins,
        global_plugin_overrides: Vec::new(),
        device_plugin_overrides: Vec::new(),
        config: DaemonConfigSnapshot {
            configured_device_name: None,
            configured_incoming_dir: None,
            run_commands: Vec::new(),
            send_notifications_apps: Vec::new(),
            contacts_directory: None,
            mmtelephony_enabled: false,
            config_file: data_dir.join("plugins.toml"),
            log_file: crate::service::default_log_path(data_dir),
        },
    }
}

#[cfg(windows)]
type SyncControlStream = windows::SyncPipeClient;
#[cfg(unix)]
type SyncControlStream = std::os::unix::net::UnixStream;
#[cfg(not(any(unix, windows)))]
type SyncControlStream = ();

#[cfg(windows)]
struct CachedEndpoint {
    pipe_name: OnceLock<String>,
}

#[cfg(unix)]
struct CachedEndpoint {
    socket_path: PathBuf,
}

#[cfg(not(any(unix, windows)))]
struct CachedEndpoint;

/// Maximum framing buffer capacity retained across keep-alive requests so
/// steady-state 30 KB full snapshots never trigger per-request realloc/shrink
/// churn while extreme frames still shrink back cleanly.
const RETAINED_FRAME_BUF_CAP: usize = 64 * 1024;

#[cfg(any(unix, windows))]
struct ControlConnState {
    stream: Option<SyncControlStream>,
    read_buf: Vec<u8>,
    write_buf: Vec<u8>,
}

#[cfg(any(unix, windows))]
const INITIAL_SYNC_READ_BUF: usize = 32 * 1024;

#[cfg(any(unix, windows))]
impl ControlConnState {
    fn new() -> Self {
        Self {
            stream: None,
            read_buf: vec![0u8; INITIAL_SYNC_READ_BUF],
            write_buf: Vec::with_capacity(512),
        }
    }
}

type CachedRoster = (u32, u64, Vec<PluginSlotStatus>);

/// Synchronous local control-channel client backed by native OS keep-alive
/// streams (overlapped Win32 named pipes on Windows, `std::os::unix::net::UnixStream`
/// on Unix) and reusable frame buffers—zero Tokio runtime overhead.
pub struct ControlClient {
    data_dir: PathBuf,
    endpoint: CachedEndpoint,
    #[cfg(any(unix, windows))]
    conn: Mutex<ControlConnState>,
    cached_roster: Mutex<Option<CachedRoster>>,
    request_timeout: Duration,
}

impl ControlClient {
    /// Build a control client for `data_dir`.
    ///
    /// # Errors
    ///
    /// Returns an `io::Result` for API compatibility.
    pub fn new(data_dir: PathBuf) -> io::Result<Self> {
        #[cfg(windows)]
        let endpoint = CachedEndpoint {
            pipe_name: OnceLock::new(),
        };
        #[cfg(unix)]
        let endpoint = CachedEndpoint {
            socket_path: control_path(&data_dir),
        };
        #[cfg(not(any(unix, windows)))]
        let endpoint = CachedEndpoint;
        Ok(Self {
            data_dir,
            endpoint,
            #[cfg(any(unix, windows))]
            conn: Mutex::new(ControlConnState::new()),
            cached_roster: Mutex::new(None),
            request_timeout: CONTROL_RPC_TIMEOUT,
        })
    }

    /// The daemon state directory this client targets.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    #[cfg(any(unix, windows))]
    fn connect_sync_endpoint(&self, timeout: Duration) -> Result<SyncControlStream, ControlError> {
        #[cfg(windows)]
        {
            let name = match self.endpoint.pipe_name.get() {
                Some(name) => name.as_str(),
                None => {
                    let resolved = windows::resolve_pipe_name(&self.data_dir)?;
                    self.endpoint.pipe_name.get_or_init(|| resolved).as_str()
                }
            };
            windows::SyncPipeClient::connect_named(name, timeout.min(CONTROL_IO_TIMEOUT))
        }
        #[cfg(unix)]
        {
            let _ = timeout;
            match std::os::unix::net::UnixStream::connect(&self.endpoint.socket_path) {
                Ok(stream) => Ok(stream),
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                    ) =>
                {
                    Err(ControlError::NotRunning)
                }
                Err(error) => Err(error.into()),
            }
        }
    }

    fn request(&self, request: &ControlRequest) -> Result<ControlResponse, ControlError> {
        self.request_with_timeout(request, self.request_timeout, "reply")
    }

    fn request_with_timeout(
        &self,
        request: &ControlRequest,
        timeout: Duration,
        label: &'static str,
    ) -> Result<ControlResponse, ControlError> {
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (request, timeout, label);
            Err(ControlError::Endpoint(
                "the local control channel is not supported on this platform".to_string(),
            ))
        }
        #[cfg(any(unix, windows))]
        {
            let keep_alive = !matches!(request, ControlRequest::Shutdown);
            let mut state = self
                .conn
                .lock()
                .map_err(|_| ControlError::Io(io::Error::other("control stream lock poisoned")))?;
            let ControlConnState {
                stream: slot,
                read_buf,
                write_buf,
            } = &mut *state;
            let cached = slot.take();
            let result =
                (|| -> Result<(Option<SyncControlStream>, ControlResponse), ControlError> {
                    if let Some(mut existing) = cached {
                        match send_sync_with_bufs(
                            &mut existing,
                            request,
                            timeout,
                            label,
                            write_buf,
                            read_buf,
                        ) {
                            Ok(response) => return Ok((Some(existing), response)),
                            Err(ControlError::Io(_)) => {
                                // Server closed idle keep-alive connection or restarted;
                                // reconnect once transparently below.
                            }
                            Err(error) => return Err(error),
                        }
                    }
                    let mut fresh = self.connect_sync_endpoint(timeout)?;
                    let response = send_sync_with_bufs(
                        &mut fresh, request, timeout, label, write_buf, read_buf,
                    )?;
                    Ok((Some(fresh), response))
                })();
            trim_retained_sync_read_buf(read_buf);
            trim_retained_buf(write_buf);
            match result {
                Ok((stream, response)) => {
                    if keep_alive {
                        *slot = stream;
                    }
                    Ok(response)
                }
                Err(error) => Err(error),
            }
        }
    }

    /// Read one daemon status snapshot.
    ///
    /// # Errors
    ///
    /// Fails when no daemon answers or the response is unexpected.
    pub fn status(&self) -> Result<DaemonStatus, ControlError> {
        match self.request(&ControlRequest::Status)? {
            ControlResponse::Status { status } => Ok(*status),
            ControlResponse::Err { message } => Err(ControlError::Remote(message)),
            _ => Err(ControlError::Remote(
                "unexpected control response".to_string(),
            )),
        }
    }

    /// Ask the daemon to shut down through its bounded path.
    ///
    /// # Errors
    ///
    /// Fails when no daemon answers or the response is unexpected.
    pub fn shutdown(&self) -> Result<(), ControlError> {
        if let Ok(mut guard) = self.cached_roster.lock() {
            *guard = None;
        }
        match self.request(&ControlRequest::Shutdown)? {
            ControlResponse::ShuttingDown => Ok(()),
            ControlResponse::Err { message } => Err(ControlError::Remote(message)),
            _ => Err(ControlError::Remote(
                "unexpected control response".to_string(),
            )),
        }
    }

    /// Read an enriched [`GuiSnapshot`] from the running daemon.
    ///
    /// # Errors
    ///
    /// Fails when no daemon answers or the response is unexpected.
    pub fn gui_snapshot(&self) -> Result<GuiSnapshot, ControlError> {
        match self.request(&ControlRequest::GuiSnapshot)? {
            ControlResponse::GuiSnapshot { snapshot } => Ok(*snapshot),
            ControlResponse::Err { message } => Err(ControlError::Remote(message)),
            _ => Err(ControlError::Remote(
                "unexpected control response".to_string(),
            )),
        }
    }

    /// Read an enriched [`GuiSnapshot`], falling back to legacy [`Self::status`]
    /// synthesis when an older daemon rejects `GuiSnapshot` with a remote error.
    ///
    /// # Errors
    ///
    /// Fails when no daemon answers or the fallback status request fails.
    pub fn gui_snapshot_with_fallback(&self) -> Result<GuiSnapshotResult, ControlError> {
        match self.gui_snapshot() {
            Ok(snapshot) => Ok(GuiSnapshotResult {
                snapshot,
                legacy_fallback: false,
            }),
            Err(ControlError::Remote(_)) => {
                let status = self.status()?;
                Ok(GuiSnapshotResult {
                    snapshot: synthesize_legacy_snapshot(status, &self.data_dir),
                    legacy_fallback: true,
                })
            }
            Err(error) => Err(error),
        }
    }

    /// Conditionally poll the daemon's enriched [`GuiSnapshot`] when its
    /// monotonic state revision differs from `since_revision`.
    ///
    /// Falls back transparently to [`Self::gui_snapshot_with_fallback`] when
    /// connected to an older daemon that does not understand
    /// [`ControlRequest::GuiSnapshotIfChanged`].
    ///
    /// # Errors
    ///
    /// Fails when no daemon answers or the control channel encounters an I/O or
    /// framing error.
    pub fn gui_snapshot_if_changed(
        &self,
        since_revision: Option<u64>,
    ) -> Result<GuiSnapshotPollResult, ControlError> {
        let since_roster_revision = if since_revision.is_some_and(|r| r > 0) {
            self.cached_roster
                .lock()
                .ok()
                .and_then(|guard| guard.as_ref().map(|(_, rev, _)| *rev))
        } else {
            None
        };
        let req = ControlRequest::GuiSnapshotIfChanged {
            since_revision: since_revision.unwrap_or(0),
            since_roster_revision,
        };
        match self.request(&req) {
            Ok(ControlResponse::GuiSnapshotUnchanged {
                revision,
                uptime_secs,
            }) => Ok(GuiSnapshotPollResult {
                revision,
                uptime_secs,
                changed: false,
                snapshot: None,
                legacy_fallback: false,
            }),
            Ok(ControlResponse::GuiSnapshotRevision {
                revision,
                roster_revision,
                mut snapshot,
            }) => {
                if roster_revision > 0 {
                    if !snapshot.roster_plugins.is_empty() {
                        if let Ok(mut guard) = self.cached_roster.lock() {
                            *guard = Some((
                                snapshot.status.pid,
                                roster_revision,
                                snapshot.roster_plugins.clone(),
                            ));
                        }
                    } else {
                        let restored = self.cached_roster.lock().ok().and_then(|guard| {
                            guard.as_ref().and_then(|(pid, rev, roster)| {
                                (*pid == snapshot.status.pid && *rev == roster_revision)
                                    .then(|| roster.clone())
                            })
                        });
                        if let Some(roster) = restored {
                            snapshot.roster_plugins = roster;
                        } else {
                            // Daemon restarted with a different PID or roster generation;
                            // refetch with roster included and fail cleanly if refetch fails.
                            if let Ok(mut guard) = self.cached_roster.lock() {
                                *guard = None;
                            }
                            match self.request(&ControlRequest::GuiSnapshotIfChanged {
                                since_revision: 0,
                                since_roster_revision: None,
                            })? {
                                ControlResponse::GuiSnapshotRevision {
                                    revision: fresh_rev,
                                    roster_revision: fresh_roster_rev,
                                    snapshot: fresh_snap,
                                } => {
                                    if fresh_roster_rev > 0 && !fresh_snap.roster_plugins.is_empty()
                                    {
                                        if let Ok(mut guard) = self.cached_roster.lock() {
                                            *guard = Some((
                                                fresh_snap.status.pid,
                                                fresh_roster_rev,
                                                fresh_snap.roster_plugins.clone(),
                                            ));
                                        }
                                    }
                                    let uptime_secs = fresh_snap.status.uptime_secs;
                                    return Ok(GuiSnapshotPollResult {
                                        revision: fresh_rev,
                                        uptime_secs,
                                        changed: true,
                                        snapshot: Some(*fresh_snap),
                                        legacy_fallback: false,
                                    });
                                }
                                ControlResponse::GuiSnapshot {
                                    snapshot: fresh_snap,
                                } => {
                                    let uptime_secs = fresh_snap.status.uptime_secs;
                                    return Ok(GuiSnapshotPollResult {
                                        revision: 0,
                                        uptime_secs,
                                        changed: true,
                                        snapshot: Some(*fresh_snap),
                                        legacy_fallback: false,
                                    });
                                }
                                ControlResponse::Err { message } => {
                                    return Err(ControlError::Remote(message));
                                }
                                _ => {
                                    return Err(ControlError::Remote(
                                        "unexpected control response during roster refresh"
                                            .to_string(),
                                    ));
                                }
                            }
                        }
                    }
                }
                let uptime_secs = snapshot.status.uptime_secs;
                Ok(GuiSnapshotPollResult {
                    revision,
                    uptime_secs,
                    changed: true,
                    snapshot: Some(*snapshot),
                    legacy_fallback: false,
                })
            }
            Ok(ControlResponse::GuiSnapshot { snapshot }) => {
                let uptime_secs = snapshot.status.uptime_secs;
                Ok(GuiSnapshotPollResult {
                    revision: 0,
                    uptime_secs,
                    changed: true,
                    snapshot: Some(*snapshot),
                    legacy_fallback: false,
                })
            }
            Ok(ControlResponse::Err { .. }) | Err(ControlError::Remote(_)) => {
                let fallback = self.gui_snapshot_with_fallback()?;
                let uptime_secs = fallback.snapshot.status.uptime_secs;
                Ok(GuiSnapshotPollResult {
                    revision: 0,
                    uptime_secs,
                    changed: true,
                    snapshot: Some(fallback.snapshot),
                    legacy_fallback: fallback.legacy_fallback,
                })
            }
            Err(ControlError::Io(ref err))
                if matches!(
                    err.kind(),
                    io::ErrorKind::UnexpectedEof | io::ErrorKind::BrokenPipe
                ) =>
            {
                // Older daemons close the connection without replying when they
                // fail to deserialize an unknown `ControlRequest` variant.
                let fallback = self.gui_snapshot_with_fallback()?;
                let uptime_secs = fallback.snapshot.status.uptime_secs;
                Ok(GuiSnapshotPollResult {
                    revision: 0,
                    uptime_secs,
                    changed: true,
                    snapshot: Some(fallback.snapshot),
                    legacy_fallback: fallback.legacy_fallback,
                })
            }
            Ok(_) => Err(ControlError::Remote(
                "unexpected control response".to_string(),
            )),
            Err(error) => Err(error),
        }
    }

    /// Send a local file to a connected paired device and return bytes transferred.
    ///
    /// Uses [`SHARE_TRANSFER_TIMEOUT`] (`300s`) so large file transfers do not
    /// trip the short control RPC deadline.
    ///
    /// # Errors
    ///
    /// Fails when no daemon answers, the path is unreadable, or transfer fails.
    pub fn share_file(&self, device_id: &DeviceId, path: PathBuf) -> Result<u64, ControlError> {
        let request = ControlRequest::Share {
            device_id: device_id.clone(),
            path,
        };
        match self.request_with_timeout(&request, SHARE_TRANSFER_TIMEOUT, "share transfer")? {
            ControlResponse::Ok { bytes } => Ok(bytes),
            ControlResponse::Err { message } => Err(ControlError::Remote(message)),
            _ => Err(ControlError::Remote(
                "unexpected control response".to_string(),
            )),
        }
    }

    /// Answer one pending pairing request.
    ///
    /// # Errors
    ///
    /// Fails when no daemon answers, the request is unknown or answered, the
    /// fingerprint no longer matches the open prompt, or the response is not an
    /// acknowledgement.
    pub fn pairing_decision(
        &self,
        device_id: &DeviceId,
        accept: bool,
        fingerprint: &str,
    ) -> Result<(), ControlError> {
        let request = ControlRequest::PairingDecision {
            device_id: device_id.as_str().to_string(),
            accept,
            fingerprint: fingerprint.to_string(),
        };
        match self.request(&request)? {
            ControlResponse::Decided => Ok(()),
            ControlResponse::Err { message } => Err(ControlError::Remote(message)),
            _ => Err(ControlError::Remote(
                "unexpected control response".to_string(),
            )),
        }
    }

    /// Initiate an outbound pairing request to a connected unpaired device and
    /// return the 8-character uppercase hex SAS verification key.
    ///
    /// # Errors
    ///
    /// Fails when no daemon answers, the device is not connected or already
    /// paired, or the response is unexpected.
    pub fn pair_request(&self, device_id: &DeviceId) -> Result<String, ControlError> {
        let request = ControlRequest::PairRequest {
            device_id: device_id.as_str().to_string(),
        };
        match self.request(&request)? {
            ControlResponse::PairRequested { verification_key } => Ok(verification_key),
            ControlResponse::Err { message } => Err(ControlError::Remote(message)),
            _ => Err(ControlError::Remote(
                "unexpected control response".to_string(),
            )),
        }
    }

    /// Unpair a device or cancel its pending pairing request.
    ///
    /// # Errors
    ///
    /// Fails when no daemon answers, the device is unknown, or the response is
    /// unexpected.
    pub fn unpair(&self, device_id: &DeviceId) -> Result<(), ControlError> {
        let request = ControlRequest::Unpair {
            device_id: device_id.as_str().to_string(),
        };
        match self.request(&request)? {
            ControlResponse::Unpaired => Ok(()),
            ControlResponse::Err { message } => Err(ControlError::Remote(message)),
            _ => Err(ControlError::Remote(
                "unexpected control response".to_string(),
            )),
        }
    }

    /// Execute an outbound plugin action on a connected paired device.
    ///
    /// # Errors
    ///
    /// Fails when no daemon answers, the device is not connected, or the plugin
    /// rejects the action.
    pub fn plugin_action(
        &self,
        device_id: &DeviceId,
        action: PluginAction,
    ) -> Result<(), ControlError> {
        let request = ControlRequest::PluginAction {
            device_id: device_id.clone(),
            action,
        };
        match self.request(&request)? {
            ControlResponse::ActionOk => Ok(()),
            ControlResponse::Err { message } => Err(ControlError::Remote(message)),
            _ => Err(ControlError::Remote(
                "unexpected control response".to_string(),
            )),
        }
    }

    /// Set or clear a global default plugin override (`None` clears).
    ///
    /// # Errors
    ///
    /// Fails when no daemon answers or the daemon rejects the plugin name.
    pub fn set_global_plugin_enabled(
        &self,
        plugin: &str,
        enabled: Option<bool>,
    ) -> Result<(), ControlError> {
        let request = ControlRequest::SetGlobalPluginEnabled {
            plugin: plugin.to_string(),
            enabled,
        };
        match self.request(&request)? {
            ControlResponse::PluginUpdated => Ok(()),
            ControlResponse::Err { message } => Err(ControlError::Remote(message)),
            _ => Err(ControlError::Remote(
                "unexpected control response".to_string(),
            )),
        }
    }

    /// Set or clear a per-device plugin override (`None` clears).
    ///
    /// # Errors
    ///
    /// Fails when no daemon answers or the daemon rejects the change.
    pub fn set_device_plugin_enabled(
        &self,
        device_id: &DeviceId,
        plugin: &str,
        enabled: Option<bool>,
    ) -> Result<(), ControlError> {
        let request = ControlRequest::SetDevicePluginEnabled {
            device_id: device_id.clone(),
            plugin: plugin.to_string(),
            enabled,
        };
        match self.request(&request)? {
            ControlResponse::PluginUpdated => Ok(()),
            ControlResponse::Err { message } => Err(ControlError::Remote(message)),
            _ => Err(ControlError::Remote(
                "unexpected control response".to_string(),
            )),
        }
    }

    /// Validate and save host configuration (`plugins.toml` + persisted settings).
    /// Returns `true` when a daemon restart is required.
    ///
    /// # Errors
    ///
    /// Fails when no daemon answers or validation fails.
    pub fn save_config(&self, config: SaveConfigRequest) -> Result<bool, ControlError> {
        match self.request(&ControlRequest::SaveConfig { config })? {
            ControlResponse::ConfigSaved { restart_required } => Ok(restart_required),
            ControlResponse::Err { message } => Err(ControlError::Remote(message)),
            _ => Err(ControlError::Remote(
                "unexpected control response".to_string(),
            )),
        }
    }

    /// Fetch on-demand SFTP credentials for an active connected device.
    ///
    /// # Errors
    ///
    /// Fails when no daemon answers or the device is not connected.
    pub fn get_sftp_credentials(
        &self,
        device_id: &DeviceId,
    ) -> Result<Option<SftpCredentials>, ControlError> {
        let request = ControlRequest::GetSftpCredentials {
            device_id: device_id.clone(),
        };
        match self.request(&request)? {
            ControlResponse::SftpCredentials { credentials } => Ok(credentials),
            ControlResponse::Err { message } => Err(ControlError::Remote(message)),
            _ => Err(ControlError::Remote(
                "unexpected control response".to_string(),
            )),
        }
    }

    /// Cancel an active or queued inbound or outbound file transfer.
    ///
    /// Returns `Ok(true)` when a matching transfer was found and cancelled,
    /// or `Ok(false)` if the transfer had already completed or was unknown.
    ///
    /// # Errors
    ///
    /// Fails when no daemon answers or the device is not connected.
    pub fn cancel_transfer(
        &self,
        device_id: &DeviceId,
        transfer_id: u64,
    ) -> Result<bool, ControlError> {
        let request = ControlRequest::CancelTransfer {
            device_id: device_id.clone(),
            transfer_id,
        };
        match self.request(&request)? {
            ControlResponse::TransferCancelled { cancelled } => Ok(cancelled),
            ControlResponse::Err { message } => Err(ControlError::Remote(message)),
            _ => Err(ControlError::Remote(
                "unexpected control response".to_string(),
            )),
        }
    }
}

/// Per-`data_dir` warm pool of reusable [`ControlClient`] instances.
pub struct ControlPool;

/// Guard holding a checked-out [`ControlClient`]; returns it to [`ControlPool`]
/// on drop up to `MAX_POOLED_CLIENTS_PER_DIR`.
pub struct PooledControl {
    data_dir: PathBuf,
    client: Option<ControlClient>,
}

impl ControlPool {
    /// Check out a warm [`ControlClient`] for `data_dir`, constructing one when
    /// the pool bucket is empty.
    ///
    /// # Errors
    ///
    /// Fails when a new client's internal Tokio runtime cannot be created.
    pub fn checkout(data_dir: &Path) -> io::Result<PooledControl> {
        if let Ok(mut map) = control_pool().lock() {
            if let Some(bucket) = map.get_mut(data_dir) {
                if let Some(existing) = bucket.pop() {
                    return Ok(PooledControl {
                        data_dir: data_dir.to_path_buf(),
                        client: Some(existing),
                    });
                }
            }
        }
        let fresh = ControlClient::new(data_dir.to_path_buf())?;
        Ok(PooledControl {
            data_dir: data_dir.to_path_buf(),
            client: Some(fresh),
        })
    }

    #[cfg(test)]
    fn idle_count(data_dir: &Path) -> usize {
        control_pool()
            .lock()
            .ok()
            .and_then(|map| map.get(data_dir).map(Vec::len))
            .unwrap_or(0)
    }
}

impl PooledControl {
    /// Borrow the underlying [`ControlClient`].
    ///
    /// # Errors
    ///
    /// Returns an I/O error if the client slot is unexpectedly absent.
    pub fn client(&self) -> Result<&ControlClient, ControlError> {
        self.client
            .as_ref()
            .ok_or_else(|| ControlError::Io(io::Error::other("control client missing")))
    }
}

impl Drop for PooledControl {
    fn drop(&mut self) {
        let Some(client) = self.client.take() else {
            return;
        };
        if let Ok(mut map) = control_pool().lock() {
            if let Some(bucket) = map.get_mut(&self.data_dir) {
                if bucket.len() < MAX_POOLED_CLIENTS_PER_DIR {
                    bucket.push(client);
                }
                return;
            }
            let bucket = map.entry(std::mem::take(&mut self.data_dir)).or_default();
            if bucket.len() < MAX_POOLED_CLIENTS_PER_DIR {
                bucket.push(client);
            }
        }
    }
}

fn control_pool() -> &'static Mutex<HashMap<PathBuf, Vec<ControlClient>>> {
    static POOL: OnceLock<Mutex<HashMap<PathBuf, Vec<ControlClient>>>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Entry point for the local control server.
pub struct ControlServer;

impl ControlServer {
    /// Start the local control server for `data_dir`.
    ///
    /// Unix binds `$XDG_RUNTIME_DIR/handfast/handfast.sock` when
    /// `XDG_RUNTIME_DIR` is set and non-empty, else `<data_dir>/handfast.sock`.
    /// Windows creates `\\.\pipe\handfast-<SID>-<hash>`.
    ///
    /// # Errors
    ///
    /// Fails when the parent is a symlink or not a directory, when the socket
    /// cannot be bound or made private, when another daemon is live on the
    /// endpoint, or when the Windows DACL cannot be built.
    pub async fn start(
        data_dir: &Path,
        commands: mpsc::Sender<DaemonCommand>,
    ) -> Result<ControlServerHandle, ControlError> {
        #[cfg(unix)]
        {
            start_unix(control_path(data_dir), commands).await
        }
        #[cfg(windows)]
        {
            windows::start(data_dir, commands).await
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (data_dir, commands);
            Err(ControlError::Endpoint(
                "the local control channel is not supported on this platform".to_string(),
            ))
        }
    }
}

/// A started control server. Dropping the handle without [`Self::shutdown`]
/// leaves the endpoint until the process exits.
#[derive(Debug)]
pub struct ControlServerHandle {
    task: tokio::task::JoinHandle<()>,
    shutdown: oneshot::Sender<()>,
}

impl ControlServerHandle {
    /// Stop accepting connections and wait for the accept task.
    pub async fn shutdown(self) {
        let _ = self.shutdown.send(());
        if let Err(error) = self.task.await {
            tracing::warn!(%error, "control server task failed");
        }
    }
}

/// The Unix control socket path for `data_dir`.
///
/// `$XDG_RUNTIME_DIR/handfast/handfast.sock` when `XDG_RUNTIME_DIR` is set and
/// non-empty, else `<data_dir>/handfast.sock`.
#[cfg(unix)]
#[must_use]
pub fn control_path(data_dir: &Path) -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|value| !value.is_empty()) {
        Some(runtime) => PathBuf::from(runtime)
            .join("handfast")
            .join("handfast.sock"),
        None => data_dir.join("handfast.sock"),
    }
}

/// Send one request and wait for the framed response.
///
/// There is no reply deadline. A 2 GiB payload can outlive any fixed deadline,
/// so the client waits until the daemon replies or the stream closes.
///
/// # Errors
///
/// Fails with [`ControlError::NotRunning`] when no daemon listens, when the
/// frame is invalid, or when the stream closes before a full response arrives.
pub async fn send_request(
    data_dir: &Path,
    request: &ControlRequest,
) -> Result<ControlResponse, ControlError> {
    #[cfg(unix)]
    {
        send_to_path(&control_path(data_dir), request).await
    }
    #[cfg(windows)]
    {
        let mut stream = windows::connect(data_dir).await?;
        send_on(&mut stream, request).await
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (data_dir, request);
        Err(ControlError::Endpoint(
            "the local control channel is not supported on this platform".to_string(),
        ))
    }
}

#[cfg(unix)]
async fn send_to_path(
    path: &Path,
    request: &ControlRequest,
) -> Result<ControlResponse, ControlError> {
    let mut stream = match UnixStream::connect(path).await {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Err(ControlError::NotRunning);
        }
        Err(error) => return Err(error.into()),
    };
    send_on(&mut stream, request).await
}

#[cfg(any(unix, windows))]
fn send_sync_with_bufs(
    stream: &mut SyncControlStream,
    request: &ControlRequest,
    timeout: Duration,
    label: &'static str,
    write_buf: &mut Vec<u8>,
    read_buf: &mut Vec<u8>,
) -> Result<ControlResponse, ControlError> {
    write_buf.clear();
    write_buf.extend_from_slice(&[0u8; 4]);
    serde_json::to_writer(&mut *write_buf, request)?;
    let body_len = write_buf.len() - 4;
    if body_len == 0 || body_len > MAX_FRAME {
        return Err(ControlError::Frame(format!(
            "body length {body_len} is outside 1-{MAX_FRAME}"
        )));
    }
    write_buf[..4].copy_from_slice(&(body_len as u32).to_be_bytes());

    let reply_limit = match request {
        ControlRequest::Share { .. } => Some(timeout),
        ControlRequest::PluginAction { .. } => Some(timeout.min(Duration::from_secs(10))),
        _ => Some(timeout.min(CONTROL_IO_TIMEOUT)),
    };

    #[cfg(windows)]
    {
        stream.write_all_timeout(write_buf, CONTROL_IO_TIMEOUT)?;
        let deadline = reply_limit.map(|d| Instant::now() + d);
        if read_buf.len() < INITIAL_SYNC_READ_BUF {
            read_buf.resize(INITIAL_SYNC_READ_BUF, 0);
        }
        let mut filled = 0usize;
        while filled < 4 {
            let n = stream.read_some_timeout(&mut read_buf[filled..], deadline, label)?;
            if n == 0 {
                return Err(ControlError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "control pipe closed before frame header",
                )));
            }
            filled += n;
        }
        let header = [read_buf[0], read_buf[1], read_buf[2], read_buf[3]];
        let length = frame_length(header)?;
        let total_needed = 4 + length;
        if read_buf.len() < total_needed {
            read_buf.resize(total_needed, 0);
        }
        while filled < total_needed {
            let n =
                stream.read_some_timeout(&mut read_buf[filled..total_needed], deadline, label)?;
            if n == 0 {
                return Err(ControlError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "control pipe closed before frame body",
                )));
            }
            filled += n;
        }
        Ok(serde_json::from_slice(&read_buf[4..total_needed])?)
    }

    #[cfg(unix)]
    {
        use std::io::{Read, Write};
        stream.set_write_timeout(Some(CONTROL_IO_TIMEOUT))?;
        stream.write_all(write_buf).map_err(|e| {
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
            ) {
                ControlError::Timeout("write")
            } else {
                ControlError::Io(e)
            }
        })?;
        stream.set_read_timeout(reply_limit)?;
        if read_buf.len() < INITIAL_SYNC_READ_BUF {
            read_buf.resize(INITIAL_SYNC_READ_BUF, 0);
        }
        let mut filled = 0usize;
        while filled < 4 {
            let n = stream.read(&mut read_buf[filled..]).map_err(|e| {
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) {
                    ControlError::Timeout(label)
                } else {
                    ControlError::Io(e)
                }
            })?;
            if n == 0 {
                return Err(ControlError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "control socket closed before frame header",
                )));
            }
            filled += n;
        }
        let header = [read_buf[0], read_buf[1], read_buf[2], read_buf[3]];
        let length = frame_length(header)?;
        let total_needed = 4 + length;
        if read_buf.len() < total_needed {
            read_buf.resize(total_needed, 0);
        }
        while filled < total_needed {
            let n = stream
                .read(&mut read_buf[filled..total_needed])
                .map_err(|e| {
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) {
                        ControlError::Timeout(label)
                    } else {
                        ControlError::Io(e)
                    }
                })?;
            if n == 0 {
                return Err(ControlError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "control socket closed before frame body",
                )));
            }
            filled += n;
        }
        Ok(serde_json::from_slice(&read_buf[4..total_needed])?)
    }
}

async fn send_on<S>(
    stream: &mut S,
    request: &ControlRequest,
) -> Result<ControlResponse, ControlError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut write_buf = Vec::with_capacity(256);
    let mut read_buf = Vec::with_capacity(256);
    send_on_with_bufs(stream, request, &mut write_buf, &mut read_buf).await
}

async fn send_on_with_bufs<S>(
    stream: &mut S,
    request: &ControlRequest,
    write_buf: &mut Vec<u8>,
    read_buf: &mut Vec<u8>,
) -> Result<ControlResponse, ControlError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    write_frame_into(stream, request, write_buf).await?;
    // Large file shares can outlive a short RPC timeout, while control queries
    // and shutdown must never hang indefinitely.
    let reply_limit = match request {
        ControlRequest::Share { .. } => None,
        ControlRequest::PluginAction { .. } => Some(Duration::from_secs(10)),
        ControlRequest::Status
        | ControlRequest::Shutdown
        | ControlRequest::PairingDecision { .. }
        | ControlRequest::PairRequest { .. }
        | ControlRequest::Unpair { .. }
        | ControlRequest::GuiSnapshot
        | ControlRequest::GuiSnapshotIfChanged { .. }
        | ControlRequest::SetGlobalPluginEnabled { .. }
        | ControlRequest::SetDevicePluginEnabled { .. }
        | ControlRequest::SaveConfig { .. }
        | ControlRequest::GetSftpCredentials { .. }
        | ControlRequest::CancelTransfer { .. } => Some(CONTROL_IO_TIMEOUT),
    };
    read_frame_into(stream, reply_limit, read_buf).await?;
    Ok(serde_json::from_slice(read_buf)?)
}

/// Poll `fut` once inline before arming the reusable `sleep` timer so fast
/// local IPC reads/writes never touch Tokio's timer wheel.
async fn await_with_sleep<F, T>(
    mut sleep: Pin<&mut tokio::time::Sleep>,
    limit: Duration,
    fut: F,
) -> Result<T, ()>
where
    F: Future<Output = T>,
{
    let mut pinned = std::pin::pin!(fut);
    let mut armed = false;
    std::future::poll_fn(|cx| {
        if let Poll::Ready(val) = pinned.as_mut().poll(cx) {
            return Poll::Ready(Ok(val));
        }
        if !armed {
            sleep.as_mut().reset(tokio::time::Instant::now() + limit);
            armed = true;
        }
        if sleep.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(()));
        }
        Poll::Pending
    })
    .await
}

/// Serve one connection in a keep-alive loop until the client disconnects,
/// sends malformed JSON, exceeds idle timeout, or the server shuts down.
///
/// Reuses framing buffers and a single pinned `Sleep` timer across requests so
/// steady-state idle polls and pointer actions allocate zero framing buffers or
/// timer-wheel entries per RPC.
async fn serve<S>(stream: S, commands: mpsc::Sender<DaemonCommand>, mut stop: watch::Receiver<bool>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut stream = BufReader::with_capacity(16 * 1024, stream);
    let mut handled_any = false;
    let mut read_buf = Vec::with_capacity(512);
    let mut write_buf = Vec::with_capacity(4096);
    let mut sleep = std::pin::pin!(tokio::time::sleep(CONTROL_IO_TIMEOUT));
    loop {
        if *stop.borrow() {
            return;
        }
        let read_limit = if handled_any {
            CONTROL_KEEPALIVE_IDLE
        } else {
            CONTROL_IO_TIMEOUT
        };
        let read_res = tokio::select! {
            _ = stop.changed() => return,
            res = read_frame_with_sleep(&mut stream, sleep.as_mut(), read_limit, &mut read_buf) => res,
        };
        if let Err(error) = read_res {
            if !handled_any {
                tracing::debug!(%error, "control request closed without a response");
            }
            return;
        }
        let request = match serde_json::from_slice::<ControlRequest>(&read_buf) {
            Ok(request) => request,
            Err(error) => {
                tracing::debug!(%error, "control request is not valid json");
                return;
            }
        };
        let is_shutdown = matches!(request, ControlRequest::Shutdown);
        let response = dispatch(request, commands.clone()).await;
        if let Err(error) =
            write_response_with_sleep(stream.get_mut(), &response, sleep.as_mut(), &mut write_buf)
                .await
        {
            tracing::debug!(%error, "failed to write the control response");
            return;
        }
        trim_retained_buf(&mut read_buf);
        trim_retained_buf(&mut write_buf);
        handled_any = true;
        if is_shutdown {
            return;
        }
    }
}

async fn read_frame_with_sleep<S>(
    stream: &mut S,
    sleep: Pin<&mut tokio::time::Sleep>,
    limit: Duration,
    buf: &mut Vec<u8>,
) -> Result<(), ControlError>
where
    S: AsyncRead + Unpin,
{
    let read = async {
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).await?;
        let length = frame_length(header)?;
        buf.resize(length, 0);
        stream.read_exact(buf).await?;
        Ok::<(), ControlError>(())
    };
    await_with_sleep(sleep, limit, read)
        .await
        .map_err(|()| ControlError::Timeout("read"))?
}

async fn write_response_with_sleep<S>(
    stream: &mut S,
    response: &ControlResponse,
    sleep: Pin<&mut tokio::time::Sleep>,
    frame: &mut Vec<u8>,
) -> Result<(), ControlError>
where
    S: AsyncWrite + Unpin,
{
    frame.clear();
    frame.extend_from_slice(&[0u8; 4]);
    match response {
        ControlResponse::ActionOk => frame.extend_from_slice(b"\"ActionOk\""),
        ControlResponse::GuiSnapshotUnchanged {
            revision,
            uptime_secs,
        } => {
            use std::io::Write as _;
            let _ = write!(
                frame,
                "{{\"GuiSnapshotUnchanged\":{{\"revision\":{revision},\"uptime_secs\":{uptime_secs}}}}}"
            );
        }
        _ => serde_json::to_writer(&mut *frame, response)?,
    }
    let body_len = frame.len() - 4;
    if body_len == 0 || body_len > MAX_FRAME {
        return Err(ControlError::Frame(format!(
            "body length {body_len} is outside 1-{MAX_FRAME}"
        )));
    }
    frame[..4].copy_from_slice(&(body_len as u32).to_be_bytes());
    await_with_sleep(sleep, CONTROL_IO_TIMEOUT, stream.write_all(frame))
        .await
        .map_err(|()| ControlError::Timeout("write"))??;
    Ok(())
}

async fn dispatch(
    request: ControlRequest,
    commands: mpsc::Sender<DaemonCommand>,
) -> ControlResponse {
    let (reply, reply_rx) = oneshot::channel();
    let command = match request {
        ControlRequest::Share { device_id, path } => DaemonCommand::Share {
            device_id,
            path,
            reply,
        },
        ControlRequest::Status => DaemonCommand::Status { reply },
        ControlRequest::Shutdown => DaemonCommand::Shutdown { reply },
        ControlRequest::PairingDecision {
            device_id,
            accept,
            fingerprint,
        } => {
            let Ok(device_id) = DeviceId::new(&device_id) else {
                return ControlResponse::Err {
                    message: format!("{device_id} is not a device ID"),
                };
            };
            DaemonCommand::PairingDecision {
                device_id,
                accept,
                fingerprint,
                reply,
            }
        }
        ControlRequest::PairRequest { device_id } => {
            let Ok(device_id) = DeviceId::new(&device_id) else {
                return ControlResponse::Err {
                    message: format!("{device_id} is not a device ID"),
                };
            };
            DaemonCommand::PairRequest { device_id, reply }
        }
        ControlRequest::Unpair { device_id } => {
            let Ok(device_id) = DeviceId::new(&device_id) else {
                return ControlResponse::Err {
                    message: format!("{device_id} is not a device ID"),
                };
            };
            DaemonCommand::Unpair { device_id, reply }
        }
        ControlRequest::PluginAction { device_id, action } => DaemonCommand::PluginAction {
            device_id,
            action,
            reply,
        },
        ControlRequest::GuiSnapshot => DaemonCommand::GuiSnapshot { reply },
        ControlRequest::GuiSnapshotIfChanged {
            since_revision,
            since_roster_revision,
        } => DaemonCommand::GuiSnapshotIfChanged {
            since_revision,
            since_roster_revision,
            reply,
        },
        ControlRequest::SetGlobalPluginEnabled { plugin, enabled } => {
            DaemonCommand::SetGlobalPluginEnabled {
                plugin,
                enabled,
                reply,
            }
        }
        ControlRequest::SetDevicePluginEnabled {
            device_id,
            plugin,
            enabled,
        } => DaemonCommand::SetDevicePluginEnabled {
            device_id,
            plugin,
            enabled,
            reply,
        },
        ControlRequest::SaveConfig { config } => DaemonCommand::SaveConfig { config, reply },
        ControlRequest::GetSftpCredentials { device_id } => {
            DaemonCommand::GetSftpCredentials { device_id, reply }
        }
        ControlRequest::CancelTransfer {
            device_id,
            transfer_id,
        } => DaemonCommand::CancelTransfer {
            device_id,
            transfer_id,
            reply,
        },
    };
    if commands.send(command).await.is_err() {
        return ControlResponse::Err {
            message: DAEMON_SHUT_DOWN.to_string(),
        };
    }
    match reply_rx.await {
        Ok(response) => response,
        Err(_) => ControlResponse::Err {
            message: DAEMON_SHUT_DOWN.to_string(),
        },
    }
}

#[cfg(any(unix, windows))]
fn trim_retained_sync_read_buf(buf: &mut Vec<u8>) {
    if buf.capacity() > RETAINED_FRAME_BUF_CAP {
        buf.truncate(INITIAL_SYNC_READ_BUF);
        buf.shrink_to(INITIAL_SYNC_READ_BUF);
    }
}

fn trim_retained_buf(buf: &mut Vec<u8>) {
    buf.clear();
    if buf.capacity() > RETAINED_FRAME_BUF_CAP {
        buf.shrink_to(4096);
    }
}

/// Read one framed body into `buf`, reusing its allocation when possible.
async fn read_frame_into<S>(
    stream: &mut S,
    limit: Option<Duration>,
    buf: &mut Vec<u8>,
) -> Result<(), ControlError>
where
    S: AsyncRead + Unpin,
{
    let read = async {
        let mut header = [0u8; 4];
        stream.read_exact(&mut header).await?;
        let length = frame_length(header)?;
        buf.resize(length, 0);
        stream.read_exact(buf).await?;
        Ok::<(), ControlError>(())
    };
    match limit {
        Some(limit) => tokio::time::timeout(limit, read)
            .await
            .map_err(|_| ControlError::Timeout("read"))?,
        None => read.await,
    }
}

/// Read one framed body. `limit` bounds the whole frame read.
#[cfg(test)]
async fn read_frame<S>(stream: &mut S, limit: Option<Duration>) -> Result<Vec<u8>, ControlError>
where
    S: AsyncRead + Unpin,
{
    let mut body = Vec::new();
    read_frame_into(stream, limit, &mut body).await?;
    Ok(body)
}

/// Write one framed body into `frame` in a single coalesced write syscall.
async fn write_frame_into<S, T>(
    stream: &mut S,
    value: &T,
    frame: &mut Vec<u8>,
) -> Result<(), ControlError>
where
    S: AsyncWrite + Unpin,
    T: Serialize,
{
    frame.clear();
    frame.extend_from_slice(&[0u8; 4]);
    serde_json::to_writer(&mut *frame, value)?;
    let body_len = frame.len() - 4;
    if body_len == 0 || body_len > MAX_FRAME {
        return Err(ControlError::Frame(format!(
            "body length {body_len} is outside 1-{MAX_FRAME}"
        )));
    }
    frame[..4].copy_from_slice(&(body_len as u32).to_be_bytes());
    tokio::time::timeout(CONTROL_IO_TIMEOUT, stream.write_all(frame))
        .await
        .map_err(|_| ControlError::Timeout("write"))??;
    Ok(())
}

/// Write one framed body in a single coalesced write syscall. The whole frame
/// write shares one deadline.
#[cfg(test)]
async fn write_frame<S, T>(stream: &mut S, value: &T) -> Result<(), ControlError>
where
    S: AsyncWrite + Unpin,
    T: Serialize,
{
    let mut frame = Vec::with_capacity(4 + 256);
    write_frame_into(stream, value, &mut frame).await
}

fn frame_length(header: [u8; 4]) -> Result<usize, ControlError> {
    let length = u32::from_be_bytes(header) as usize;
    if length == 0 {
        return Err(ControlError::Frame("empty frame".to_string()));
    }
    if length > MAX_FRAME {
        return Err(ControlError::Frame(format!(
            "frame {length} exceeds {MAX_FRAME} bytes"
        )));
    }
    Ok(length)
}

/// Decode one complete control frame from `data`.
///
/// A frame is a 4-byte big-endian length followed by that many body bytes.
/// Bytes after the first frame are ignored, matching the streaming reader,
/// which leaves them for the next frame.
///
/// # Errors
///
/// Fails when the header or body is truncated, the length is zero, or the
/// length exceeds [`MAX_FRAME`].
pub fn decode_frame(data: &[u8]) -> Result<Vec<u8>, ControlError> {
    let (header, rest) = data
        .split_first_chunk::<4>()
        .ok_or_else(|| ControlError::Frame("truncated header".to_string()))?;
    let length = frame_length(*header)?;
    let body = rest.get(..length).ok_or_else(|| {
        ControlError::Frame(format!(
            "body is {} bytes, frame declares {length}",
            rest.len()
        ))
    })?;
    Ok(body.to_vec())
}

#[cfg(unix)]
async fn start_unix(
    path: PathBuf,
    commands: mpsc::Sender<DaemonCommand>,
) -> Result<ControlServerHandle, ControlError> {
    prepare_parent(&path)?;
    let listener = bind_unix(&path).await?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    let metadata = std::fs::symlink_metadata(&path)?;
    let owner = metadata.uid();
    let identity = SocketIdentity::of(&metadata);
    let (shutdown, shutdown_rx) = oneshot::channel();
    let task = tokio::spawn(run_unix(
        listener,
        path,
        owner,
        identity,
        commands,
        shutdown_rx,
    ));
    Ok(ControlServerHandle { task, shutdown })
}

/// The socket file this server bound, so shutdown never unlinks a replacement.
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SocketIdentity {
    dev: u64,
    ino: u64,
}

#[cfg(unix)]
impl SocketIdentity {
    fn of(metadata: &std::fs::Metadata) -> Self {
        Self {
            dev: metadata.dev(),
            ino: metadata.ino(),
        }
    }

    fn matches(self, path: &Path) -> bool {
        std::fs::symlink_metadata(path)
            .map(|metadata| Self::of(&metadata) == self)
            .unwrap_or(false)
    }
}

#[cfg(unix)]
async fn bind_unix(path: &Path) -> Result<UnixListener, ControlError> {
    match UnixListener::bind(path) {
        Ok(listener) => Ok(listener),
        Err(error) if error.kind() == io::ErrorKind::AddrInUse => {
            match UnixStream::connect(path).await {
                Ok(_) => Err(ControlError::AlreadyRunning),
                Err(probe)
                    if matches!(
                        probe.kind(),
                        io::ErrorKind::ConnectionRefused | io::ErrorKind::NotFound
                    ) =>
                {
                    rebind_stale(path)
                }
                Err(probe) => Err(probe.into()),
            }
        }
        Err(error) => Err(error.into()),
    }
}

/// Remove a stale socket and bind it again.
///
/// The old socket can disappear between the failed bind and this check, so a
/// missing path is rebound instead of failing startup.
#[cfg(unix)]
fn rebind_stale(path: &Path) -> Result<UnixListener, ControlError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if !metadata.file_type().is_socket() {
                return Err(ControlError::Endpoint(format!(
                    "refusing to unlink a non-socket at {}",
                    path.display()
                )));
            }
            std::fs::remove_file(path)?;
            Ok(UnixListener::bind(path)?)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(UnixListener::bind(path)?),
        Err(error) => Err(error.into()),
    }
}

#[cfg(unix)]
fn prepare_parent(path: &Path) -> Result<(), ControlError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| {
            ControlError::Endpoint(format!("socket path {} has no parent", path.display()))
        })?;
    match std::fs::symlink_metadata(parent) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(ControlError::Endpoint(format!(
                "control parent is a symlink: {}",
                parent.display()
            )));
        }
        Ok(metadata) if !metadata.is_dir() => {
            return Err(ControlError::Endpoint(format!(
                "control parent is not a directory: {}",
                parent.display()
            )));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            std::fs::create_dir_all(parent)?;
        }
        Err(error) => return Err(error.into()),
    }
    std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
    Ok(())
}

#[cfg(unix)]
async fn run_unix(
    listener: UnixListener,
    path: PathBuf,
    owner: u32,
    identity: SocketIdentity,
    commands: mpsc::Sender<DaemonCommand>,
    mut shutdown: oneshot::Receiver<()>,
) {
    let (conn_stop_tx, conn_stop_rx) = watch::channel(false);
    loop {
        tokio::select! {
            _ = &mut shutdown => break,
            accepted = listener.accept() => {
                match accepted {
                    Ok((stream, _)) => {
                        let commands = commands.clone();
                        let stop = conn_stop_rx.clone();
                        tokio::spawn(async move {
                            if !authorize_stream(&stream, owner) {
                                return;
                            }
                            serve(stream, commands, stop).await;
                        });
                    }
                    Err(error) => tracing::warn!(%error, "control accept failed"),
                }
            }
        }
    }
    let _ = conn_stop_tx.send(true);
    drop(listener);
    if identity.matches(&path) {
        if let Err(error) = std::fs::remove_file(&path) {
            if error.kind() != io::ErrorKind::NotFound {
                tracing::warn!(%error, path = %path.display(), "failed to remove the control socket");
            }
        }
    }
}

#[cfg(unix)]
fn authorize_stream(stream: &UnixStream, owner: u32) -> bool {
    match stream.peer_cred() {
        Ok(credentials) => {
            if authorize(credentials.uid(), owner) {
                true
            } else {
                tracing::warn!(
                    peer_uid = credentials.uid(),
                    owner_uid = owner,
                    "rejected control connection from another uid"
                );
                false
            }
        }
        Err(error) => {
            tracing::warn!(%error, "failed to read control peer credentials");
            false
        }
    }
}

/// Whether the connecting uid owns the control socket.
#[cfg(unix)]
fn authorize(peer_uid: u32, owner_uid: u32) -> bool {
    peer_uid == owner_uid
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::fmt::Debug;
    use std::path::PathBuf;

    #[cfg(unix)]
    use handfast_desktop::{FileLimits, Files, LocalFiles};
    use handfast_proto::DeviceId;
    use serde::de::DeserializeOwned;
    use serde::Serialize;
    #[cfg(unix)]
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    #[cfg(unix)]
    use std::time::Duration;
    #[cfg(unix)]
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;
    #[cfg(unix)]
    use tokio::net::{UnixListener, UnixStream};
    #[cfg(unix)]
    use tokio::sync::mpsc;

    fn device_id() -> DeviceId {
        DeviceId::new("0123456789abcdef0123456789abcdef").expect("a valid device id")
    }

    fn share_request(path: impl Into<PathBuf>) -> ControlRequest {
        ControlRequest::Share {
            device_id: device_id(),
            path: path.into(),
        }
    }

    fn sample_status() -> DaemonStatus {
        DaemonStatus {
            version: "0.2.0".to_string(),
            pid: 4242,
            uptime_secs: 17,
            identity: IdentitySummary {
                device_id: device_id(),
                device_name: "Laptop".to_string(),
                device_type: "desktop".to_string(),
                fingerprint: "ab".repeat(32),
                tcp_port: 1716,
            },
            incoming_dir: PathBuf::from("/home/me/Downloads"),
            connected: vec![DeviceSummary {
                device_id: DeviceId::new("fedcba9876543210fedcba9876543210").expect("a device id"),
                device_name: "Pixel".to_string(),
                device_type: "phone".to_string(),
                connected: true,
            }],
            paired: vec![PairedDevice {
                device_id: DeviceId::new("fedcba9876543210fedcba9876543210").expect("a device id"),
                device_name: "Pixel".to_string(),
                device_type: "phone".to_string(),
                connected: true,
            }],
            pending_pairings: vec![PairingSummary {
                device_id: DeviceId::new("00112233445566778899aabbccddeeff").expect("a device id"),
                device_name: "Tablet".to_string(),
                fingerprint: "cd".repeat(32),
                verification_key: Some("A1B2C3D4".to_string()),
            }],
            transfers: vec![TransferSummary {
                device_id: DeviceId::new("fedcba9876543210fedcba9876543210").expect("a device id"),
                transfer_id: 7,
                bytes: 1024,
                total: Some(4096),
                filename: Some("photo.jpg".to_string()),
                direction: Some("inbound".to_string()),
            }],
            truncated: false,
        }
    }

    async fn round_trip<T>(value: &T) -> T
    where
        T: Serialize + DeserializeOwned + Debug + PartialEq,
    {
        let (mut writer, mut reader) = tokio::io::duplex(MAX_FRAME * 2);
        write_frame(&mut writer, value)
            .await
            .expect("write the frame");
        drop(writer);
        let body = read_frame(&mut reader, Some(CONTROL_IO_TIMEOUT))
            .await
            .expect("read the frame");
        serde_json::from_slice(&body).expect("decode the frame")
    }

    #[tokio::test]
    async fn frame_round_trip_preserves_request_and_response() {
        let request = share_request("/home/me/report.pdf");
        assert_eq!(round_trip(&request).await, request);

        let ok = ControlResponse::Ok { bytes: 7 };
        assert_eq!(round_trip(&ok).await, ok);
        let error = ControlResponse::Err {
            message: "device 0123456789abcdef0123456789abcdef is not connected".to_string(),
        };
        assert_eq!(round_trip(&error).await, error);
    }

    #[tokio::test]
    async fn status_and_shutdown_round_trip() {
        assert_eq!(
            round_trip(&ControlRequest::Status).await,
            ControlRequest::Status
        );
        assert_eq!(
            round_trip(&ControlRequest::Shutdown).await,
            ControlRequest::Shutdown
        );
        assert_eq!(
            round_trip(&ControlRequest::PairingDecision {
                device_id: "0123456789abcdef0123456789abcdef".to_string(),
                accept: true,
                fingerprint: "ab".repeat(32),
            })
            .await,
            ControlRequest::PairingDecision {
                device_id: "0123456789abcdef0123456789abcdef".to_string(),
                accept: true,
                fingerprint: "ab".repeat(32),
            }
        );
        assert_eq!(
            round_trip(&ControlResponse::ShuttingDown).await,
            ControlResponse::ShuttingDown
        );
        assert_eq!(
            round_trip(&ControlResponse::Decided).await,
            ControlResponse::Decided
        );

        let response = ControlResponse::Status {
            status: Box::new(sample_status()),
        };
        assert_eq!(round_trip(&response).await, response);
    }

    #[tokio::test]
    async fn a_full_status_snapshot_fits_one_frame() {
        let mut status = sample_status();
        status.connected = (0..MAX_STATUS_DEVICES)
            .map(|index| DeviceSummary {
                device_id: DeviceId::new(format!("{index:032x}")).expect("a device id"),
                device_name: "Handfast test peer".to_string(),
                device_type: "phone".to_string(),
                connected: true,
            })
            .collect();
        status.paired = (0..MAX_STATUS_DEVICES)
            .map(|index| PairedDevice {
                device_id: DeviceId::new(format!("{index:032x}")).expect("a device id"),
                device_name: "Handfast test peer".to_string(),
                device_type: "phone".to_string(),
                connected: index % 2 == 0,
            })
            .collect();
        status.pending_pairings = (0..MAX_STATUS_DEVICES)
            .map(|index| PairingSummary {
                device_id: DeviceId::new(format!("{index:032x}")).expect("a device id"),
                device_name: "Handfast test peer".to_string(),
                fingerprint: "ab".repeat(32),
                verification_key: Some("A1B2C3D4".to_string()),
            })
            .collect();
        let response = ControlResponse::Status {
            status: Box::new(status),
        };
        assert_eq!(round_trip(&response).await, response);
    }

    #[tokio::test]
    async fn frame_rejects_zero_over_cap_and_truncated_lengths() {
        assert!(frame_length([0, 0, 0, 0]).is_err());
        assert!(frame_length((MAX_FRAME as u32 + 1).to_be_bytes()).is_err());
        assert_eq!(
            frame_length((MAX_FRAME as u32).to_be_bytes()).expect("the cap is accepted"),
            MAX_FRAME
        );

        let (mut writer, mut reader) = tokio::io::duplex(8);
        writer
            .write_all(&[0, 0])
            .await
            .expect("write a truncated header");
        drop(writer);
        assert!(read_frame(&mut reader, Some(CONTROL_IO_TIMEOUT))
            .await
            .is_err());
    }

    #[test]
    fn decode_frame_returns_one_body_and_rejects_short_and_over_cap_frames() {
        let body = b"{\"Share\":{}}";
        let mut frame = (body.len() as u32).to_be_bytes().to_vec();
        frame.extend_from_slice(body);
        frame.extend_from_slice(b"next");
        assert_eq!(
            decode_frame(&frame)
                .expect("decode a valid frame")
                .as_slice(),
            body.as_slice(),
            "the first frame is returned and trailing bytes are ignored"
        );

        assert!(decode_frame(&[]).is_err(), "empty input");
        assert!(decode_frame(&[0, 0, 0]).is_err(), "short header");
        assert!(decode_frame(&[0, 0, 0, 0]).is_err(), "zero length");
        assert!(
            decode_frame(&(MAX_FRAME as u32 + 1).to_be_bytes()).is_err(),
            "over the cap"
        );
        let mut truncated = 16u32.to_be_bytes().to_vec();
        truncated.extend_from_slice(b"short");
        assert!(decode_frame(&truncated).is_err(), "short body");
    }

    #[cfg(unix)]
    async fn start_at(
        path: PathBuf,
        commands: mpsc::Sender<DaemonCommand>,
    ) -> Result<ControlServerHandle, ControlError> {
        start_unix(path, commands).await
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stale_socket_is_replaced_and_a_live_socket_is_not() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("handfast.sock");
        let stale = std::os::unix::net::UnixListener::bind(&path).expect("bind a stale socket");
        drop(stale);
        assert!(std::fs::symlink_metadata(&path)
            .expect("the stale socket exists")
            .file_type()
            .is_socket());

        let (commands, _command_rx) = mpsc::channel(4);
        let server = start_at(path.clone(), commands)
            .await
            .expect("replace the stale socket");
        assert!(std::fs::symlink_metadata(&path)
            .expect("the new socket exists")
            .file_type()
            .is_socket());

        let (commands, _command_rx) = mpsc::channel(4);
        let error = start_at(path.clone(), commands)
            .await
            .expect_err("a live socket is not replaced");
        assert!(matches!(&error, ControlError::AlreadyRunning), "{error:?}");

        server.shutdown().await;
        assert!(
            std::fs::symlink_metadata(&path).is_err(),
            "graceful shutdown removes the socket"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn stale_socket_removed_before_metadata_rebinds() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("handfast.sock");
        let stale = std::os::unix::net::UnixListener::bind(&path).expect("bind a stale socket");
        drop(stale);

        let bind_error = match UnixListener::bind(&path) {
            Ok(_) => panic!("the stale socket must block the bind"),
            Err(error) => error,
        };
        assert_eq!(bind_error.kind(), std::io::ErrorKind::AddrInUse);
        let probe_error = match UnixStream::connect(&path).await {
            Ok(_) => panic!("the stale socket must refuse the probe"),
            Err(error) => error,
        };
        assert!(matches!(
            probe_error.kind(),
            std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::NotFound
        ));

        std::fs::remove_file(&path).expect("remove the socket in the recovery window");
        let listener = rebind_stale(&path).expect("rebind after the socket disappears");
        assert!(std::fs::symlink_metadata(&path)
            .expect("the socket exists")
            .file_type()
            .is_socket());
        UnixStream::connect(&path)
            .await
            .expect("the rebound listener accepts");
        drop(listener);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn socket_and_parent_are_private() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir
            .path()
            .join("runtime")
            .join("handfast")
            .join("handfast.sock");
        let (commands, _command_rx) = mpsc::channel(4);
        let server = start_at(path.clone(), commands)
            .await
            .expect("start the control server");

        let parent = path.parent().expect("the socket has a parent");
        assert_eq!(
            std::fs::metadata(parent)
                .expect("read the parent")
                .permissions()
                .mode()
                & 0o777,
            0o700,
            "the parent is private"
        );
        assert_eq!(
            std::fs::symlink_metadata(&path)
                .expect("read the socket")
                .permissions()
                .mode()
                & 0o777,
            0o600,
            "the socket is private"
        );
        server.shutdown().await;
    }

    #[cfg(unix)]
    #[test]
    fn peer_uid_mismatch_is_rejected_before_parsing() {
        assert!(authorize(1000, 1000));
        assert!(!authorize(1001, 1000));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn malformed_json_closes_without_a_response() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("handfast.sock");
        let (commands, mut command_rx) = mpsc::channel(4);
        let server = start_at(path.clone(), commands)
            .await
            .expect("start the control server");
        let drain = tokio::spawn(async move { while command_rx.recv().await.is_some() {} });

        let mut stream = UnixStream::connect(&path).await.expect("connect");
        let body = b"{not json";
        stream
            .write_all(&(body.len() as u32).to_be_bytes())
            .await
            .expect("write the length");
        stream.write_all(body).await.expect("write the body");

        let mut response = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut response))
            .await
            .expect("the server closes the connection")
            .expect("read to eof");
        assert!(response.is_empty(), "a malformed request gets no response");

        server.shutdown().await;
        drain.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn directory_path_is_relayed_as_an_error() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("handfast.sock");
        let files = LocalFiles::new(dir.path().join("incoming"), FileLimits::default())
            .expect("build the files adapter");
        let (commands, mut command_rx) = mpsc::channel(4);
        let server = start_at(path.clone(), commands)
            .await
            .expect("start the control server");
        let script = tokio::spawn(async move {
            while let Some(DaemonCommand::Share {
                path: source,
                reply,
                ..
            }) = command_rx.recv().await
            {
                let message = match files.open_outgoing(&source).await {
                    Ok(_) => "unexpectedly opened a directory".to_string(),
                    Err(error) => error.to_string(),
                };
                let _ = reply.send(ControlResponse::Err { message });
            }
        });

        let response = send_to_path(&path, &share_request(dir.path().to_path_buf()))
            .await
            .expect("relay the open_outgoing error");
        match response {
            ControlResponse::Err { message } => {
                assert!(message.contains("not a regular file"), "{message}");
            }
            other => panic!("expected an error, got {other:?}"),
        }

        server.shutdown().await;
        script.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn full_session_queue_is_relayed_as_an_error() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("handfast.sock");
        let (commands, mut command_rx) = mpsc::channel(4);
        let server = start_at(path.clone(), commands)
            .await
            .expect("start the control server");
        let script = tokio::spawn(async move {
            if let Some(DaemonCommand::Share { reply, .. }) = command_rx.recv().await {
                let _ = reply.send(ControlResponse::Err {
                    message: "session: session share queue full".to_string(),
                });
            }
        });

        let response = send_to_path(&path, &share_request("/home/me/report.pdf"))
            .await
            .expect("relay the queue error");
        assert!(
            matches!(&response, ControlResponse::Err { message } if message.contains("queue full")),
            "{response:?}"
        );

        server.shutdown().await;
        script.abort();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_pairing_decision_is_relayed_to_the_daemon() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("handfast.sock");
        let (commands, mut command_rx) = mpsc::channel(4);
        let server = start_at(path.clone(), commands)
            .await
            .expect("start the control server");
        let expected = device_id();
        let script = tokio::spawn(async move {
            if let Some(DaemonCommand::PairingDecision {
                device_id,
                accept,
                fingerprint,
                reply,
            }) = command_rx.recv().await
            {
                assert_eq!(device_id, expected);
                assert!(accept);
                assert_eq!(fingerprint, "ab".repeat(32));
                let _ = reply.send(ControlResponse::Decided);
            }
        });

        let request = ControlRequest::PairingDecision {
            device_id: device_id().as_str().to_string(),
            accept: true,
            fingerprint: "ab".repeat(32),
        };
        let response = send_to_path(&path, &request)
            .await
            .expect("relay the pairing decision");
        assert_eq!(response, ControlResponse::Decided);

        server.shutdown().await;
        script.await.expect("the script joins");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_malformed_pairing_device_id_is_an_error() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("handfast.sock");
        let (commands, mut command_rx) = mpsc::channel(4);
        let server = start_at(path.clone(), commands)
            .await
            .expect("start the control server");

        let request = ControlRequest::PairingDecision {
            device_id: "not-a-device".to_string(),
            accept: false,
            fingerprint: "ab".repeat(32),
        };
        let response = send_to_path(&path, &request)
            .await
            .expect("the boundary replies");
        assert!(
            matches!(&response, ControlResponse::Err { message } if message.contains("is not a device ID")),
            "{response:?}"
        );
        assert!(
            command_rx.try_recv().is_err(),
            "a malformed device ID never reaches the daemon"
        );

        server.shutdown().await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shutdown_replies_with_an_error_instead_of_hanging() {
        let dir = tempfile::tempdir().expect("a temp dir");
        let path = dir.path().join("handfast.sock");
        let (commands, mut command_rx) = mpsc::channel(4);
        let server = start_at(path.clone(), commands)
            .await
            .expect("start the control server");
        let script = tokio::spawn(async move {
            let _ = command_rx.recv().await;
        });

        let response = tokio::time::timeout(
            Duration::from_secs(5),
            send_to_path(&path, &share_request("/home/me/report.pdf")),
        )
        .await
        .expect("the server answers instead of hanging")
        .expect("relay the shutdown error");
        assert_eq!(
            response,
            ControlResponse::Err {
                message: DAEMON_SHUT_DOWN.to_string()
            }
        );

        server.shutdown().await;
        script.abort();
    }

    #[test]
    fn control_pool_reuses_clients_and_caps_idle_bucket() {
        let dir_a = tempfile::tempdir().expect("tempdir a");
        let dir_b = tempfile::tempdir().expect("tempdir b");

        assert_eq!(ControlPool::idle_count(dir_a.path()), 0);
        let checked_out: Vec<PooledControl> = (0..=MAX_POOLED_CLIENTS_PER_DIR)
            .map(|_| ControlPool::checkout(dir_a.path()).expect("checkout client"))
            .collect();
        for guard in &checked_out {
            assert_eq!(
                guard.client().expect("client present").data_dir(),
                dir_a.path()
            );
        }
        drop(checked_out);
        assert_eq!(
            ControlPool::idle_count(dir_a.path()),
            MAX_POOLED_CLIENTS_PER_DIR,
            "idle bucket is capped at MAX_POOLED_CLIENTS_PER_DIR"
        );
        assert_eq!(
            ControlPool::idle_count(dir_b.path()),
            0,
            "buckets are isolated per data_dir"
        );

        let reused = ControlPool::checkout(dir_a.path()).expect("reuse warm client");
        assert_eq!(
            ControlPool::idle_count(dir_a.path()),
            MAX_POOLED_CLIENTS_PER_DIR - 1,
            "checkout pops from the warm bucket"
        );
        drop(reused);
        assert_eq!(
            ControlPool::idle_count(dir_a.path()),
            MAX_POOLED_CLIENTS_PER_DIR,
            "drop returns client to the bucket"
        );
    }

    #[test]
    fn synthesize_legacy_snapshot_populates_roster_and_default_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let status = sample_status();
        let snapshot = synthesize_legacy_snapshot(status.clone(), dir.path());
        assert_eq!(snapshot.status, status);
        assert_eq!(snapshot.roster_plugins.len(), 31);
        assert_eq!(snapshot.config.config_file, dir.path().join("plugins.toml"));
        assert_eq!(snapshot.config.log_file, dir.path().join("handfast.log"));
        assert!(snapshot.telemetry.is_empty());
        assert!(snapshot.global_plugin_overrides.is_empty());
        assert!(snapshot.device_plugin_overrides.is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn windows_pipe_name_uses_the_current_user_sid() {
        let sid = handfast_desktop::winacl::current_user_sid_string().expect("a SID");
        assert!(sid.starts_with("S-1-"), "{sid}");
        let dir_a = Path::new(r"C:\Temp\handfast-a");
        let dir_b = Path::new(r"C:\Temp\handfast-b");
        let name_a = windows::pipe_name(&sid, dir_a);
        let name_a_slash = windows::pipe_name(&sid, Path::new(r"C:/temp/handfast-a/"));
        let name_b = windows::pipe_name(&sid, dir_b);
        assert!(
            name_a.starts_with(&format!("{}{sid}-", windows::PIPE_PREFIX)),
            "{name_a}"
        );
        assert_eq!(name_a, name_a_slash, "path normalization is stable");
        assert_ne!(name_a, name_b, "distinct data_dirs get distinct pipes");
    }
}
