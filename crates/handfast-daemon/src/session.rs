//! One plugin host per paired connected device.
//!
//! The session owns the [`DeviceHost`], dispatches inbound packets, forwards
//! plugin output to the link and plugin events to the daemon, runs the inbound
//! and outbound transfer runner, and runs `on_disconnect` before it exits. The
//! daemon event loop owns the session map; the manager never sees a
//! `DeviceHost`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use handfast_desktop::{Desktop, FilesError};
use handfast_net::{
    LinkHandle, NetError, PayloadError, PayloadPeer, PayloadService, PeerCertificate,
    TransferOutcome,
};
#[cfg(test)]
use handfast_proto::PayloadSize;
use handfast_proto::{types, DeviceId, Identity, Packet, ProtoError};
use handfast_runtime::{
    Device, DeviceHost, DeviceTelemetry, Dispatch, PluginAction, PluginConfig, PluginEvent,
    Registry, SftpCredentials, Transfer,
};
use tokio::sync::{mpsc, oneshot, watch, Notify};
use tokio::task::JoinHandle;

#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::transfer_runner::{TransferCompletion, TransferDeps, TransferRunner};

/// Inbound queue for one session. A full queue drops packets rather than
/// blocking the daemon event loop.
const SESSION_QUEUE: usize = 64;

/// Safety-net fallback tick interval when the host desktop provides native OS
/// push change notifications (e.g., Win32 `WM_CLIPBOARDUPDATE` + `WM_POWERBROADCAST`).
const EVENT_DRIVEN_FALLBACK_INTERVAL: Duration = Duration::from_secs(60);

/// Translate `DeviceHost`'s next per-plugin deadline into the actual session
/// timer delay.
///
/// - Returns `None` when no active plugin needs periodic ticks (timer disarmed,
///   zero idle wakeups).
/// - On event-driven desktops (`DesktopChangeWatch`), stretches non-urgent
///   periodic polls out to the 60 s safety fallback while preserving urgent
///   deadlines (declared explicitly via [`Plugin::is_tick_urgent`] or
///   `Duration::ZERO`) verbatim.
/// - On polled-only desktops, honours `DeviceHost`'s exact adaptive per-plugin
///   deadline.
#[must_use]
fn effective_tick_delay(
    event_driven: bool,
    host_delay: Option<Duration>,
    urgent: bool,
) -> Option<Duration> {
    let delay = host_delay?;
    if event_driven && !urgent && !delay.is_zero() {
        Some(delay.max(EVENT_DRIVEN_FALLBACK_INTERVAL))
    } else {
        Some(delay)
    }
}

async fn next_desktop_change(watch: &mut Option<watch::Receiver<u64>>) {
    match watch.as_mut() {
        Some(rx) => {
            if rx.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        }
        None => std::future::pending::<()>().await,
    }
}

/// An event from a session or a pairing task back to the daemon.
#[derive(Debug)]
pub enum DaemonEvent {
    /// Plugin events from one device.
    PluginEvents {
        /// Device that produced the events.
        device_id: DeviceId,
        /// Typed events.
        events: Vec<PluginEvent>,
    },
    /// The user accepted a pairing request and the link is pinned.
    PairingAccepted {
        /// Device whose link is ready for a session.
        device_id: DeviceId,
        /// Prompt generation, so a stale outcome cannot clear a newer prompt.
        token: u64,
    },
    /// The user rejected a pairing request or the prompt timed out.
    PairingRejected {
        /// Device whose request was rejected.
        device_id: DeviceId,
        /// Prompt generation, so a stale outcome cannot clear a newer prompt.
        token: u64,
    },
    /// Metadata for an active inbound or outbound transfer (for GUI progress and cancellation).
    TransferStarted {
        /// Device that owns the transfer.
        device_id: DeviceId,
        /// Transfer identifier assigned by the session.
        transfer_id: u64,
        /// Sanitized basename of the file being transferred, when known.
        filename: Option<String>,
        /// Direction (`"inbound"` or `"outbound"`).
        direction: &'static str,
        /// Declared total byte length, when known.
        total: Option<u64>,
    },
    /// An active transfer completed, failed, or was cancelled.
    TransferFinished {
        /// Device that owns the transfer.
        device_id: DeviceId,
        /// Transfer identifier assigned by the session.
        transfer_id: u64,
    },
}

/// Queue bounds for one session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionLimits {
    /// How long a share packet waits for room in the session queue.
    pub delivery_timeout: Duration,
    /// How many eager receives one peer may queue behind the active transfer.
    pub max_queued_receives: usize,
}

impl Default for SessionLimits {
    fn default() -> Self {
        Self {
            delivery_timeout: Duration::from_secs(2),
            max_queued_receives: 8,
        }
    }
}

/// Payload inputs for one session with a transfer runner.
pub struct TransferSetup {
    /// Authenticated control link address. The payload dials this IP.
    pub remote_addr: SocketAddr,
    /// Certificate the control link authenticated.
    pub certificate: PeerCertificate,
    /// Shared payload byte mover.
    pub payloads: Arc<PayloadService>,
    /// Session queue bounds.
    pub limits: SessionLimits,
}

/// A running session and its handle.
pub struct DeviceSession {
    task: JoinHandle<()>,
    handle: SessionHandle,
}

impl DeviceSession {
    /// Start a session for an authenticated, paired link without transfers.
    ///
    /// Convenience wrapper used by the session tests, which have no config to
    /// pass. The daemon always uses [`DeviceSession::start_with_config`].
    #[cfg(test)]
    pub fn start(
        peer: Identity,
        link: LinkHandle,
        registry: Arc<Registry>,
        desktop: Desktop,
        events: mpsc::Sender<DaemonEvent>,
        limits: SessionLimits,
    ) -> Self {
        Self::start_with_config_and_overrides(
            peer,
            link,
            registry,
            desktop,
            events,
            limits,
            Arc::new(PluginConfig::new()),
            Vec::new(),
        )
    }

    /// Start a session with explicit plugin settings and per-device enablement
    /// overrides loaded from the store.
    #[allow(clippy::too_many_arguments)]
    pub fn start_with_config_and_overrides(
        peer: Identity,
        link: LinkHandle,
        registry: Arc<Registry>,
        desktop: Desktop,
        events: mpsc::Sender<DaemonEvent>,
        limits: SessionLimits,
        config: Arc<PluginConfig>,
        plugin_overrides: Vec<(&'static str, bool)>,
    ) -> Self {
        Self::start_inner(
            peer,
            link,
            registry,
            desktop,
            events,
            limits,
            None,
            config,
            plugin_overrides,
        )
    }

    /// Start a session with the share transfer runner.
    ///
    /// The runner exists only when the desktop has a Files adapter. Without one
    /// the share plugin is disabled, so no transfer intent can arrive and an
    /// outbound share is unavailable.
    ///
    /// Test-only, like [`DeviceSession::start`]: the daemon passes its config
    /// through `start_with_transfers_config`.
    #[cfg(test)]
    pub fn start_with_transfers(
        peer: Identity,
        link: LinkHandle,
        registry: Arc<Registry>,
        desktop: Desktop,
        events: mpsc::Sender<DaemonEvent>,
        setup: TransferSetup,
    ) -> Self {
        let deps = desktop.files.clone().map(|files| TransferDeps {
            peer: PayloadPeer {
                device_id: peer.device_id.clone(),
                address: setup.remote_addr,
                certificate: setup.certificate,
            },
            files,
            payloads: setup.payloads,
            max_queued_receives: setup.limits.max_queued_receives,
            #[cfg(test)]
            connects: Arc::new(AtomicUsize::new(0)),
        });
        Self::start_inner(
            peer,
            link,
            registry,
            desktop,
            events,
            setup.limits,
            deps,
            Arc::new(PluginConfig::new()),
            Vec::new(),
        )
    }

    /// Start a session with the share transfer runner, explicit plugin
    /// settings, and per-device enablement overrides loaded from the store.
    #[allow(clippy::too_many_arguments)]
    pub fn start_with_transfers_config_and_overrides(
        peer: Identity,
        link: LinkHandle,
        registry: Arc<Registry>,
        desktop: Desktop,
        events: mpsc::Sender<DaemonEvent>,
        setup: TransferSetup,
        config: Arc<PluginConfig>,
        plugin_overrides: Vec<(&'static str, bool)>,
    ) -> Self {
        let deps = desktop.files.clone().map(|files| TransferDeps {
            peer: PayloadPeer {
                device_id: peer.device_id.clone(),
                address: setup.remote_addr,
                certificate: setup.certificate,
            },
            files,
            payloads: setup.payloads,
            max_queued_receives: setup.limits.max_queued_receives,
            #[cfg(test)]
            connects: Arc::new(AtomicUsize::new(0)),
        });
        Self::start_inner(
            peer,
            link,
            registry,
            desktop,
            events,
            setup.limits,
            deps,
            config,
            plugin_overrides,
        )
    }

    /// Start a session and return the connect-completion probe. Test only.
    #[cfg(test)]
    pub fn start_with_probe(
        peer: Identity,
        link: LinkHandle,
        registry: Arc<Registry>,
        desktop: Desktop,
        events: mpsc::Sender<DaemonEvent>,
        setup: TransferSetup,
    ) -> (Self, Arc<AtomicUsize>) {
        let connects = Arc::new(AtomicUsize::new(0));
        let deps = desktop.files.clone().map(|files| TransferDeps {
            peer: PayloadPeer {
                device_id: peer.device_id.clone(),
                address: setup.remote_addr,
                certificate: setup.certificate,
            },
            files,
            payloads: setup.payloads,
            max_queued_receives: setup.limits.max_queued_receives,
            connects: Arc::clone(&connects),
        });
        (
            Self::start_inner(
                peer,
                link,
                registry,
                desktop,
                events,
                setup.limits,
                deps,
                Arc::new(PluginConfig::new()),
                Vec::new(),
            ),
            connects,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn start_inner(
        peer: Identity,
        link: LinkHandle,
        registry: Arc<Registry>,
        desktop: Desktop,
        events: mpsc::Sender<DaemonEvent>,
        limits: SessionLimits,
        deps: Option<TransferDeps>,
        config: Arc<PluginConfig>,
        plugin_overrides: Vec<(&'static str, bool)>,
    ) -> Self {
        let (tx, rx) = mpsc::channel(SESSION_QUEUE);
        let (stop_tx, stop_rx) = watch::channel(None);
        let telemetry_revision = Arc::new(AtomicU64::new(1));
        let overflow_clipboard = Arc::new(Mutex::new(None));
        let overflow_clipboard_notify = Arc::new(Notify::new());
        let clipboard_seq = Arc::new(AtomicU64::new(0));
        let handle = SessionHandle {
            tx,
            stop_tx,
            delivery_timeout: limits.delivery_timeout,
            drops: Arc::new(AtomicU64::new(0)),
            telemetry_revision: Arc::clone(&telemetry_revision),
            overflow_clipboard: Arc::clone(&overflow_clipboard),
            overflow_clipboard_notify: Arc::clone(&overflow_clipboard_notify),
            clipboard_seq,
        };
        let task = tokio::spawn(run(
            peer,
            link,
            registry,
            desktop,
            events,
            SessionChannels {
                input: rx,
                stop: stop_rx,
                overflow_clipboard,
                overflow_clipboard_notify,
            },
            deps,
            config,
            plugin_overrides,
            telemetry_revision,
        ));
        Self { task, handle }
    }

    /// Deliver one packet to the session.
    pub fn deliver(&self, packet: Packet) {
        self.handle.deliver(packet);
    }

    /// The session's handle.
    #[must_use]
    pub fn handle(&self) -> SessionHandle {
        self.handle.clone()
    }

    /// Consume the session and return its task, for shutdown.
    #[must_use]
    pub fn into_task(self) -> JoinHandle<()> {
        self.task
    }
}

/// A bounded handle for one session.
#[derive(Clone)]
pub struct SessionHandle {
    tx: mpsc::Sender<SessionInput>,
    stop_tx: watch::Sender<Option<String>>,
    delivery_timeout: Duration,
    drops: Arc<AtomicU64>,
    telemetry_revision: Arc<AtomicU64>,
    /// Latest-wins overflow slot protecting `kdeconnect.clipboard*` packets
    /// from being dropped when high-frequency input bursts fill `SESSION_QUEUE`,
    /// tagged with a monotonic enqueue sequence so older queued clipboard
    /// packets can never overwrite a newer overflow packet.
    overflow_clipboard: Arc<Mutex<Option<(u64, Packet)>>>,
    overflow_clipboard_notify: Arc<Notify>,
    clipboard_seq: Arc<AtomicU64>,
}

fn is_clipboard_packet(ptype: &str) -> bool {
    ptype == types::CLIPBOARD || ptype == types::CLIPBOARD_CONNECT
}

impl SessionHandle {
    /// Lock-free monotonic revision counter bumped whenever this session's
    /// plugin state or telemetry may have mutated (not bumped on idle no-op ticks).
    #[must_use]
    pub fn telemetry_revision(&self) -> u64 {
        self.telemetry_revision.load(Ordering::Acquire)
    }

    /// Deliver one packet without waiting. A full queue drops ordinary packets,
    /// while clipboard sync packets fall back to an order-preserving
    /// latest-wins overflow slot so high-rate input bursts cannot drop or
    /// reorder them.
    pub fn deliver(&self, packet: Packet) {
        if is_clipboard_packet(&packet.ptype) {
            let seq = self.clipboard_seq.fetch_add(1, Ordering::AcqRel) + 1;
            if let Err(error) = self.tx.try_send(SessionInput::Clipboard { packet, seq }) {
                let full = matches!(&error, mpsc::error::TrySendError::Full(_));
                if let SessionInput::Clipboard { packet, seq } = error.into_inner() {
                    if full {
                        let mut guard = self
                            .overflow_clipboard
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if guard.as_ref().is_none_or(|(prev, _)| seq > *prev) {
                            *guard = Some((seq, packet));
                        }
                        drop(guard);
                        self.overflow_clipboard_notify.notify_one();
                    } else {
                        tracing::debug!("dropping a clipboard packet for a closed session");
                    }
                }
            }
            return;
        }
        if let Err(error) = self.tx.try_send(SessionInput::Packet(packet)) {
            let full = matches!(&error, mpsc::error::TrySendError::Full(_));
            // `try_send` hands the input back; only packets use this path.
            if let SessionInput::Packet(packet) = error.into_inner() {
                if full {
                    let mut count = self.drops.load(Ordering::Relaxed);
                    let dropped = loop {
                        let next = count.saturating_add(1);
                        match self.drops.compare_exchange_weak(
                            count,
                            next,
                            Ordering::Relaxed,
                            Ordering::Relaxed,
                        ) {
                            Ok(_) => break next,
                            Err(current) => count = current,
                        }
                    };
                    tracing::warn!(
                        packet_type = %packet.ptype,
                        dropped,
                        "dropping a packet for a full session queue"
                    );
                } else {
                    tracing::debug!("dropping a packet for a closed session");
                }
            }
        }
    }

    /// Queue one share packet on the reliable path.
    ///
    /// Waits up to the session delivery timeout for room. A timeout or a closed
    /// queue returns an error so the caller can close the link and emit
    /// `ShareFailed`.
    ///
    /// # Errors
    ///
    /// Fails with [`SessionError::Full`] when the queue stays full for the
    /// delivery timeout, and [`SessionError::Closed`] when the session stopped.
    pub async fn deliver_share(&self, packet: Packet) -> Result<(), SessionError> {
        match tokio::time::timeout(
            self.delivery_timeout,
            self.tx.send(SessionInput::Share(packet)),
        )
        .await
        {
            Ok(Ok(())) => Ok(()),
            Ok(Err(_)) => Err(SessionError::Closed),
            Err(_) => Err(SessionError::Full),
        }
    }

    /// Queue one outbound file and wait for the payload to finish.
    ///
    /// Waits up to the session delivery timeout for room in the session queue,
    /// then waits for the session to run the transfer. A zero-byte file sends a
    /// metadata-only packet and opens no payload listener.
    ///
    /// # Errors
    ///
    /// Fails with [`TransferError::Session`] when the queue stays full for the
    /// delivery timeout or the session stopped before it replied. Otherwise
    /// returns the file, packet or payload failure.
    pub async fn share_file(&self, path: PathBuf) -> Result<TransferOutcome, TransferError> {
        let (reply, reply_rx) = oneshot::channel();
        match tokio::time::timeout(
            self.delivery_timeout,
            self.tx.send(SessionInput::ShareFile { path, reply }),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return Err(SessionError::Closed.into()),
            Err(_) => return Err(SessionError::Full.into()),
        }
        reply_rx
            .await
            .map_err(|_| TransferError::Session(SessionError::Closed))?
    }

    /// Execute an outbound plugin action on this session and wait for dispatch.
    ///
    /// # Errors
    ///
    /// Fails when the session queue is full, the session has closed, or the
    /// plugin rejected or failed the action.
    pub async fn act(&self, action: PluginAction) -> Result<(), String> {
        let (reply, reply_rx) = oneshot::channel();
        match tokio::time::timeout(
            self.delivery_timeout,
            self.tx.send(SessionInput::Action { action, reply }),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return Err(SessionError::Closed.to_string()),
            Err(_) => return Err(SessionError::Full.to_string()),
        }
        reply_rx
            .await
            .map_err(|_| SessionError::Closed.to_string())?
    }

    /// Snapshot structured live telemetry for this active session.
    pub async fn telemetry(&self) -> Option<DeviceTelemetry> {
        let (reply, reply_rx) = oneshot::channel();
        match tokio::time::timeout(
            self.delivery_timeout,
            self.tx.send(SessionInput::Telemetry { reply }),
        )
        .await
        {
            Ok(Ok(())) => reply_rx.await.ok(),
            _ => None,
        }
    }

    /// Fetch on-demand SFTP credentials for this active session, if mounted.
    pub async fn sftp_credentials(&self) -> Option<SftpCredentials> {
        let (reply, reply_rx) = oneshot::channel();
        match tokio::time::timeout(
            self.delivery_timeout,
            self.tx.send(SessionInput::SftpCredentials { reply }),
        )
        .await
        {
            Ok(Ok(())) => reply_rx.await.ok().flatten(),
            _ => None,
        }
    }

    /// Hot-enable or hot-disable one plugin on this active session.
    ///
    /// # Errors
    ///
    /// Fails when the session is closed, busy, or the plugin reports an error.
    pub async fn set_plugin_enabled(&self, plugin: String, enabled: bool) -> Result<(), String> {
        let (reply, reply_rx) = oneshot::channel();
        match tokio::time::timeout(
            self.delivery_timeout,
            self.tx.send(SessionInput::SetPluginEnabled {
                plugin,
                enabled,
                reply,
            }),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return Err(SessionError::Closed.to_string()),
            Err(_) => return Err(SessionError::Full.to_string()),
        }
        reply_rx
            .await
            .map_err(|_| SessionError::Closed.to_string())?
    }

    /// Cancel an active or queued inbound or outbound transfer by `transfer_id`.
    ///
    /// Returns `Ok(true)` when a matching transfer was cancelled, `Ok(false)` when
    /// no matching transfer was active or queued.
    ///
    /// # Errors
    ///
    /// Fails when the session queue is full or the session has closed.
    pub async fn cancel_transfer(&self, transfer_id: u64) -> Result<bool, String> {
        let (reply, reply_rx) = oneshot::channel();
        match tokio::time::timeout(
            self.delivery_timeout,
            self.tx
                .send(SessionInput::CancelTransfer { transfer_id, reply }),
        )
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(_)) => return Err(SessionError::Closed.to_string()),
            Err(_) => return Err(SessionError::Full.to_string()),
        }
        reply_rx.await.map_err(|_| SessionError::Closed.to_string())
    }

    /// Stop the session. `on_disconnect` runs before the task exits.
    pub fn stop(&self, reason: String) {
        self.stop_tx.send_replace(Some(reason));
    }
}

/// Why a share packet could not enter the session queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionError {
    /// The session queue stayed full for the delivery timeout.
    Full,
    /// The session task has stopped.
    Closed,
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Full => formatter.write_str("session share queue full"),
            Self::Closed => formatter.write_str("session closed"),
        }
    }
}

impl std::error::Error for SessionError {}

/// Why an outbound share failed.
#[derive(Debug)]
pub enum TransferError {
    /// The source file could not be opened.
    Files(FilesError),
    /// The payload listener or stream failed.
    Payload(PayloadError),
    /// The share packet could not be built.
    Proto(ProtoError),
    /// The share packet could not be sent on the control link.
    Net(NetError),
    /// The session queue rejected the request or the session stopped.
    Session(SessionError),
    /// The session has no files adapter.
    Unavailable(&'static str),
    /// The user cancelled the transfer before completion.
    Cancelled,
}

impl std::fmt::Display for TransferError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Files(error) => write!(formatter, "files: {error}"),
            Self::Payload(error) => write!(formatter, "payload: {error}"),
            Self::Proto(error) => write!(formatter, "protocol: {error}"),
            Self::Net(error) => write!(formatter, "link: {error}"),
            Self::Session(error) => write!(formatter, "session: {error}"),
            Self::Unavailable(reason) => formatter.write_str(reason),
            Self::Cancelled => formatter.write_str("transfer cancelled by user"),
        }
    }
}

impl std::error::Error for TransferError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Files(error) => Some(error),
            Self::Payload(error) => Some(error),
            Self::Proto(error) => Some(error),
            Self::Net(error) => Some(error),
            Self::Session(error) => Some(error),
            Self::Unavailable(_) | Self::Cancelled => None,
        }
    }
}

impl From<FilesError> for TransferError {
    fn from(error: FilesError) -> Self {
        Self::Files(error)
    }
}

impl From<PayloadError> for TransferError {
    fn from(error: PayloadError) -> Self {
        Self::Payload(error)
    }
}

impl From<ProtoError> for TransferError {
    fn from(error: ProtoError) -> Self {
        Self::Proto(error)
    }
}

impl From<NetError> for TransferError {
    fn from(error: NetError) -> Self {
        Self::Net(error)
    }
}

impl From<SessionError> for TransferError {
    fn from(error: SessionError) -> Self {
        Self::Session(error)
    }
}

/// Input to a session task.
pub enum SessionInput {
    /// One inbound packet on the best-effort path.
    Packet(Packet),
    /// One inbound clipboard packet tagged with its monotonic enqueue sequence.
    Clipboard {
        /// Clipboard update or connect packet.
        packet: Packet,
        /// Monotonic per-session delivery sequence.
        seq: u64,
    },
    /// One share packet on the reliable path.
    Share(Packet),
    /// One outbound file share. The session replies exactly once.
    ShareFile {
        /// Local source file.
        path: PathBuf,
        /// Transfer result.
        reply: oneshot::Sender<Result<TransferOutcome, TransferError>>,
    },
    /// One outbound plugin action dispatched via `DeviceHost::act`.
    Action {
        /// Action to execute.
        action: PluginAction,
        /// Outcome reply (`Ok(())` or a safe user-facing error message).
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Snapshot live telemetry from `DeviceHost`.
    Telemetry {
        /// Reply sender.
        reply: oneshot::Sender<DeviceTelemetry>,
    },
    /// Fetch on-demand SFTP credentials from `DeviceHost`.
    SftpCredentials {
        /// Reply sender.
        reply: oneshot::Sender<Option<SftpCredentials>>,
    },
    /// Hot-toggle one plugin on this active session.
    SetPluginEnabled {
        /// Roster plugin name.
        plugin: String,
        /// Target enabled state.
        enabled: bool,
        /// Outcome reply.
        reply: oneshot::Sender<Result<(), String>>,
    },
    /// Cancel an active or queued transfer on this session.
    CancelTransfer {
        /// Transfer identifier to cancel.
        transfer_id: u64,
        /// Reply sender returning whether a matching transfer was cancelled.
        reply: oneshot::Sender<bool>,
    },
}

/// One step of the session loop.
enum SessionStep {
    Input(Option<SessionInput>),
    OverflowClipboard(u64, Packet),
    DesktopChange,
    Tick,
    Stop(String),
    Transfer(TransferCompletion),
}

async fn next_overflow_clipboard(
    slot: &Mutex<Option<(u64, Packet)>>,
    notify: &Notify,
) -> (u64, Packet) {
    loop {
        if let Some(entry) = slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            return entry;
        }
        notify.notified().await;
    }
}

async fn next_stop(stop: &mut watch::Receiver<Option<String>>) -> String {
    loop {
        if let Some(reason) = stop.borrow_and_update().clone() {
            return reason;
        }
        if stop.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

struct SessionChannels {
    input: mpsc::Receiver<SessionInput>,
    stop: watch::Receiver<Option<String>>,
    overflow_clipboard: Arc<Mutex<Option<(u64, Packet)>>>,
    overflow_clipboard_notify: Arc<Notify>,
}

#[allow(clippy::too_many_arguments)]
async fn run(
    peer: Identity,
    link: LinkHandle,
    registry: Arc<Registry>,
    desktop: Desktop,
    events: mpsc::Sender<DaemonEvent>,
    channels: SessionChannels,
    deps: Option<TransferDeps>,
    config: Arc<PluginConfig>,
    plugin_overrides: Vec<(&'static str, bool)>,
    telemetry_revision: Arc<AtomicU64>,
) {
    let SessionChannels {
        mut input,
        mut stop,
        overflow_clipboard,
        overflow_clipboard_notify,
    } = channels;
    let device_id = peer.device_id.clone();
    let device = Device {
        id: peer.device_id,
        name: peer.device_name,
        device_type: peer.device_type,
        paired: true,
        connected: true,
    };
    let mut desktop_changes = desktop.subscribe_changes();
    let mut host = DeviceHost::with_config(device, registry.as_ref(), desktop, config);
    for (name, enabled) in plugin_overrides {
        // Respect persisted per-device disables; only enable a plugin if its
        // required desktop adapter is present (DeviceHost enables compatible
        // plugins by default).
        if !enabled {
            host.set_enabled(name, false);
        }
    }
    let mut runner = deps.map(|deps| TransferRunner::new(deps, events.clone()));

    let dispatch = host.on_connect().await;
    telemetry_revision.fetch_add(1, Ordering::Release);
    let transfers = send_dispatch(&link, &events, &device_id, dispatch).await;
    if let Some(runner) = runner.as_mut() {
        runner.enqueue_all(transfers).await;
    }

    let initial_delay = effective_tick_delay(
        host.desktop().has_active_change_watch(),
        host.next_tick_delay_at(Instant::now()),
        host.has_urgent_tick_work(),
    );
    let mut tick_deadline = initial_delay.map(|delay| tokio::time::Instant::now() + delay);
    let tick_sleep = tokio::time::sleep(initial_delay.unwrap_or(EVENT_DRIVEN_FALLBACK_INTERVAL));
    tokio::pin!(tick_sleep);
    let mut last_clipboard_seq: u64 = 0;

    let reason = loop {
        if let Some(runner) = runner.as_mut() {
            runner.start_front();
        }

        let event_driven = host.desktop().has_active_change_watch();
        let tick_armed = tick_deadline.is_some();
        let transfers_open = runner
            .as_ref()
            .is_some_and(TransferRunner::has_active_tasks);
        let step = match runner.as_mut() {
            Some(runner) => {
                tokio::select! {
                    biased;
                    reason = next_stop(&mut stop) => SessionStep::Stop(reason),
                    (seq, packet) = next_overflow_clipboard(&overflow_clipboard, &overflow_clipboard_notify) => {
                        SessionStep::OverflowClipboard(seq, packet)
                    }
                    input = input.recv() => SessionStep::Input(input),
                    () = next_desktop_change(&mut desktop_changes), if event_driven => {
                        SessionStep::DesktopChange
                    }
                    () = &mut tick_sleep, if tick_armed => SessionStep::Tick,
                    completion = runner.next_completion(), if transfers_open => {
                        SessionStep::Transfer(completion)
                    }
                }
            }
            None => {
                tokio::select! {
                    biased;
                    reason = next_stop(&mut stop) => SessionStep::Stop(reason),
                    (seq, packet) = next_overflow_clipboard(&overflow_clipboard, &overflow_clipboard_notify) => {
                        SessionStep::OverflowClipboard(seq, packet)
                    }
                    input = input.recv() => SessionStep::Input(input),
                    () = next_desktop_change(&mut desktop_changes), if event_driven => {
                        SessionStep::DesktopChange
                    }
                    () = &mut tick_sleep, if tick_armed => SessionStep::Tick,
                }
            }
        };

        match step {
            SessionStep::Stop(reason) => break reason,
            SessionStep::Input(None) => break "session channel closed".to_string(),
            SessionStep::OverflowClipboard(seq, packet) => {
                if let Some(reason) = stop.borrow().clone() {
                    break reason;
                }
                if seq > last_clipboard_seq {
                    last_clipboard_seq = seq;
                    handle_input(
                        SessionInput::Packet(packet),
                        &mut host,
                        &mut runner,
                        &link,
                        &events,
                        &device_id,
                        &telemetry_revision,
                    )
                    .await;
                    // Only shorten or arm the timer — never push an existing
                    // earlier deadline further out.
                    match effective_tick_delay(
                        host.desktop().has_active_change_watch(),
                        host.next_tick_delay_at(Instant::now()),
                        host.has_urgent_tick_work(),
                    ) {
                        Some(delay) => {
                            let candidate = tokio::time::Instant::now() + delay;
                            if tick_deadline.is_none_or(|cur| candidate < cur) {
                                tick_deadline = Some(candidate);
                                tick_sleep.as_mut().reset(candidate);
                            }
                        }
                        None => tick_deadline = None,
                    }
                }
            }
            SessionStep::Input(Some(input)) => {
                if let Some(reason) = stop.borrow().clone() {
                    break reason;
                }
                let input = match input {
                    SessionInput::Clipboard { packet, seq } => {
                        if seq <= last_clipboard_seq {
                            // Superseded by a newer overflow clipboard packet.
                            continue;
                        }
                        last_clipboard_seq = seq;
                        SessionInput::Packet(packet)
                    }
                    other => other,
                };
                let may_reschedule = !matches!(
                    input,
                    SessionInput::Telemetry { .. } | SessionInput::SftpCredentials { .. }
                );
                handle_input(
                    input,
                    &mut host,
                    &mut runner,
                    &link,
                    &events,
                    &device_id,
                    &telemetry_revision,
                )
                .await;
                if may_reschedule {
                    // Only arm or pull in `tick_deadline` so frequent inbound
                    // traffic (e.g. 120 Hz touchpad input) can never starve
                    // pending retries or the 60 s fallback tick.
                    match effective_tick_delay(
                        host.desktop().has_active_change_watch(),
                        host.next_tick_delay_at(Instant::now()),
                        host.has_urgent_tick_work(),
                    ) {
                        Some(delay) => {
                            let candidate = tokio::time::Instant::now() + delay;
                            if tick_deadline.is_none_or(|cur| candidate < cur) {
                                tick_deadline = Some(candidate);
                                tick_sleep.as_mut().reset(candidate);
                            }
                        }
                        None => tick_deadline = None,
                    }
                }
            }
            SessionStep::DesktopChange => {
                let dispatch = host.on_tick().await;
                if !dispatch.packets.is_empty()
                    || !dispatch.events.is_empty()
                    || !dispatch.errors.is_empty()
                    || !dispatch.transfers.is_empty()
                {
                    telemetry_revision.fetch_add(1, Ordering::Release);
                }
                let transfers = send_dispatch(&link, &events, &device_id, dispatch).await;
                if let Some(runner) = runner.as_mut() {
                    runner.enqueue_all(transfers).await;
                }
                match effective_tick_delay(
                    host.desktop().has_active_change_watch(),
                    host.next_tick_delay_at(Instant::now()),
                    host.has_urgent_tick_work(),
                ) {
                    Some(delay) => {
                        let candidate = tokio::time::Instant::now() + delay;
                        tick_deadline = Some(candidate);
                        tick_sleep.as_mut().reset(candidate);
                    }
                    None => tick_deadline = None,
                }
            }
            SessionStep::Tick => {
                let (dispatch, host_delay) = host.on_tick_scheduled(Instant::now()).await;
                if !dispatch.packets.is_empty()
                    || !dispatch.events.is_empty()
                    || !dispatch.errors.is_empty()
                    || !dispatch.transfers.is_empty()
                {
                    telemetry_revision.fetch_add(1, Ordering::Release);
                }
                let transfers = send_dispatch(&link, &events, &device_id, dispatch).await;
                if let Some(runner) = runner.as_mut() {
                    runner.enqueue_all(transfers).await;
                }
                match effective_tick_delay(
                    host.desktop().has_active_change_watch(),
                    host_delay,
                    host.has_urgent_tick_work(),
                ) {
                    Some(delay) => {
                        let candidate = tokio::time::Instant::now() + delay;
                        tick_deadline = Some(candidate);
                        tick_sleep.as_mut().reset(candidate);
                    }
                    None => tick_deadline = None,
                }
            }
            SessionStep::Transfer(completion) => {
                if let Some(runner) = runner.as_mut() {
                    runner.handle_completion(completion).await;
                }
            }
        }
    };

    tracing::debug!(%device_id, %reason, "device session closing");
    if let Some(runner) = runner.take() {
        runner.shutdown(&reason).await;
    }
    let dispatch = host.on_disconnect().await;
    let _ = send_dispatch(&link, &events, &device_id, dispatch).await;
}

fn packet_may_mutate_telemetry(ptype: &str) -> bool {
    !matches!(
        ptype,
        "kdeconnect.mousepad.request"
            | "kdeconnect.digitizer.session"
            | "kdeconnect.digitizer"
            | "kdeconnect.presenter"
            | "kdeconnect.ping"
            | "kdeconnect.findmyphone.request"
    )
}

fn action_may_mutate_telemetry(action: &PluginAction) -> bool {
    !matches!(
        action,
        PluginAction::RemoteMove { .. }
            | PluginAction::RemoteScroll { .. }
            | PluginAction::RemoteClick { .. }
            | PluginAction::RemoteKeyPress { .. }
            | PluginAction::PresenterPointer { .. }
            | PluginAction::PresenterStop
            | PluginAction::Ping { .. }
            | PluginAction::FindMyPhone
            | PluginAction::ShareText { .. }
            | PluginAction::ShareUrl { .. }
    )
}

async fn handle_input(
    input: SessionInput,
    host: &mut DeviceHost,
    runner: &mut Option<TransferRunner>,
    link: &LinkHandle,
    events: &mpsc::Sender<DaemonEvent>,
    device_id: &DeviceId,
    telemetry_revision: &AtomicU64,
) {
    match input {
        SessionInput::Packet(packet)
        | SessionInput::Clipboard { packet, .. }
        | SessionInput::Share(packet) => {
            let may_mutate = packet_may_mutate_telemetry(&packet.ptype);
            let dispatch = host.dispatch(&packet).await;
            if may_mutate || !dispatch.errors.is_empty() {
                telemetry_revision.fetch_add(1, Ordering::Release);
            }
            let transfers = send_dispatch(link, events, device_id, dispatch).await;
            if let Some(runner) = runner.as_mut() {
                runner.enqueue_all(transfers).await;
            }
        }
        SessionInput::ShareFile { path, reply } => match runner.as_mut() {
            Some(runner) => runner.share_file(path, link, reply),
            None => {
                let _ = reply.send(Err(TransferError::Unavailable(
                    "session has no files adapter",
                )));
            }
        },
        SessionInput::Action { action, reply } => {
            let may_mutate = action_may_mutate_telemetry(&action);
            let dispatch = host.act(&action).await;
            if may_mutate || !dispatch.errors.is_empty() {
                telemetry_revision.fetch_add(1, Ordering::Release);
            }
            let error = dispatch.errors.first().map(ToString::to_string);
            let transfers = send_dispatch(link, events, device_id, dispatch).await;
            if let Some(runner) = runner.as_mut() {
                runner.enqueue_all(transfers).await;
            }
            let _ = reply.send(match error {
                Some(message) => Err(message),
                None => Ok(()),
            });
        }
        SessionInput::Telemetry { reply } => {
            let _ = reply.send(host.telemetry());
        }
        SessionInput::SftpCredentials { reply } => {
            let _ = reply.send(host.sftp_credentials());
        }
        SessionInput::SetPluginEnabled {
            plugin,
            enabled,
            reply,
        } => {
            let dispatch = host.set_plugin_enabled_live(&plugin, enabled).await;
            telemetry_revision.fetch_add(1, Ordering::Release);
            let error = dispatch.errors.first().map(ToString::to_string);
            let transfers = send_dispatch(link, events, device_id, dispatch).await;
            if let Some(runner) = runner.as_mut() {
                runner.enqueue_all(transfers).await;
            }
            let _ = reply.send(match error {
                Some(message) => Err(message),
                None => Ok(()),
            });
        }
        SessionInput::CancelTransfer { transfer_id, reply } => {
            let cancelled = match runner.as_mut() {
                Some(runner) => runner.cancel_transfer(transfer_id).await,
                None => false,
            };
            let _ = reply.send(cancelled);
        }
    }
}

async fn send_dispatch(
    link: &LinkHandle,
    events: &mpsc::Sender<DaemonEvent>,
    device_id: &DeviceId,
    dispatch: Dispatch,
) -> Vec<Transfer> {
    for packet in dispatch.packets {
        if is_clipboard_packet(&packet.ptype) {
            let bytes = packet
                .body
                .get("content")
                .and_then(serde_json::Value::as_str)
                .map_or(0, str::len);
            tracing::debug!(
                %device_id,
                ptype = %packet.ptype,
                bytes,
                "sending outbound clipboard packet"
            );
        }
        if let Err(error) = link.send(packet).await {
            tracing::warn!(%error, %device_id, "failed to send a plugin packet");
        }
    }
    for error in dispatch.errors {
        tracing::warn!(%error, %device_id, "plugin call failed");
    }
    if !dispatch.events.is_empty() {
        let event = DaemonEvent::PluginEvents {
            device_id: device_id.clone(),
            events: dispatch.events,
        };
        if let Err(error) = events.send(event).await {
            tracing::warn!(%error, %device_id, "failed to forward plugin events");
        }
    }
    dispatch.transfers
}

pub(crate) async fn emit(
    events: &mpsc::Sender<DaemonEvent>,
    device_id: &DeviceId,
    event: PluginEvent,
) {
    let message = DaemonEvent::PluginEvents {
        device_id: device_id.clone(),
        events: vec![event],
    };
    if events.send(message).await.is_err() {
        tracing::warn!(%device_id, "daemon event channel closed; transfer event dropped");
    }
}

pub(crate) fn emit_progress(
    events: &mpsc::Sender<DaemonEvent>,
    device_id: &DeviceId,
    event: PluginEvent,
) {
    let message = DaemonEvent::PluginEvents {
        device_id: device_id.clone(),
        events: vec![event],
    };
    if events.try_send(message).is_err() {
        tracing::debug!(%device_id, "dropping a transfer progress event for a full queue");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use async_trait::async_trait;
    use handfast_desktop::{Desktop, FilesError, MockDesktop};
    use handfast_net::{NetError, PayloadLimits, TlsIdentity};
    use handfast_plugins::registry;
    use handfast_proto::{
        file_request, text_request, types, Capabilities, DeviceName, DeviceType, ShareFile,
        ShareRequest, PAYLOAD_PORT_MAX, PAYLOAD_PORT_MIN,
    };
    use handfast_runtime::{
        DesktopRequirement, LogLevel, Plugin, PluginContext, PluginError, PluginFactory,
        PluginMeta, PluginOutput, PluginStatus, Registry,
    };
    use handfast_testkit::payload_peer::{
        PayloadReceiver, PayloadReceiverConfig, PayloadSender, PayloadSenderConfig,
    };
    use handfast_testkit::peer::PeerConfig;
    use handfast_testkit::tls_peer::TlsVersion;
    use tokio::sync::{mpsc, Notify};

    static RECORDING: PluginMeta = PluginMeta {
        name: "recording",
        title: "Recording",
        status: PluginStatus::Implemented,
        incoming: &[types::PING],
        outgoing: &[],
        desktop: DesktopRequirement::None,
    };

    static GATED: PluginMeta = PluginMeta {
        name: "gated",
        title: "Gated",
        status: PluginStatus::Implemented,
        incoming: &[types::PING],
        outgoing: &[],
        desktop: DesktopRequirement::None,
    };

    static PORTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    async fn ports() -> tokio::sync::MutexGuard<'static, ()> {
        PORTS.lock().await
    }

    fn peer_id() -> DeviceId {
        DeviceId::new("0123456789abcdef0123456789abcdef").expect("a valid test ID")
    }

    fn peer_identity() -> Identity {
        Identity::new(
            peer_id(),
            DeviceName::new("Test peer"),
            DeviceType::Phone,
            Capabilities::default(),
            Some(1716),
        )
    }

    fn payloads() -> Arc<PayloadService> {
        let tls = Arc::new(TlsIdentity::generate(DeviceId::generate()).expect("generate TLS"));
        Arc::new(PayloadService::new(
            tls,
            PayloadLimits {
                connect_timeout: Duration::from_secs(2),
                handshake_timeout: Duration::from_secs(2),
                accept_timeout: Duration::from_secs(2),
                io_timeout: Duration::from_secs(2),
                ..PayloadLimits::default()
            },
        ))
    }

    fn one_port_payloads(port: u16) -> Arc<PayloadService> {
        let tls = Arc::new(TlsIdentity::generate(DeviceId::generate()).expect("generate TLS"));
        Arc::new(PayloadService::new(
            tls,
            PayloadLimits {
                connect_timeout: Duration::from_secs(2),
                handshake_timeout: Duration::from_secs(2),
                accept_timeout: Duration::from_secs(2),
                io_timeout: Duration::from_secs(2),
                port_min: port,
                port_max: port,
                ..PayloadLimits::default()
            },
        ))
    }

    fn long_accept_payloads() -> Arc<PayloadService> {
        let tls = Arc::new(TlsIdentity::generate(DeviceId::generate()).expect("generate TLS"));
        Arc::new(PayloadService::new(
            tls,
            PayloadLimits {
                connect_timeout: Duration::from_secs(2),
                handshake_timeout: Duration::from_secs(2),
                accept_timeout: Duration::from_secs(30),
                io_timeout: Duration::from_secs(2),
                ..PayloadLimits::default()
            },
        ))
    }

    fn free_payload_port() -> u16 {
        for port in PAYLOAD_PORT_MIN..=PAYLOAD_PORT_MAX {
            if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
                return port;
            }
        }
        panic!("no free payload port in 1739-1764");
    }

    fn occupied_payload_port() -> (std::net::TcpListener, u16) {
        for port in PAYLOAD_PORT_MIN..=PAYLOAD_PORT_MAX {
            if let Ok(listener) = std::net::TcpListener::bind(("127.0.0.1", port)) {
                return (listener, port);
            }
        }
        panic!("no free payload port in 1739-1764");
    }

    fn payload_receiver() -> PayloadReceiver {
        PayloadReceiver::new(PayloadReceiverConfig::new(
            PeerConfig::server(),
            TlsVersion::Both,
        ))
        .expect("build the payload receiver")
    }

    fn source_file(bytes: &[u8]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::TempDir::new().expect("a temp dir");
        let path = dir.path().join("report.pdf");
        std::fs::write(&path, bytes).expect("write the source file");
        (dir, path)
    }

    /// Drain the link channel so the session loop never blocks on it, and
    /// forward the share packets it saw.
    fn share_packets(
        mut link_rx: mpsc::Receiver<Packet>,
    ) -> (mpsc::Receiver<Packet>, JoinHandle<()>) {
        let (share_tx, share_rx) = mpsc::channel(8);
        let task = tokio::spawn(async move {
            while let Some(packet) = link_rx.recv().await {
                if packet.ptype != types::SHARE_REQUEST {
                    continue;
                }
                if share_tx.send(packet).await.is_err() {
                    break;
                }
            }
        });
        (share_rx, task)
    }

    fn payload_sender(mut config: PayloadSenderConfig) -> PayloadSender {
        for port in handfast_proto::PAYLOAD_PORT_MIN..=handfast_proto::PAYLOAD_PORT_MAX {
            config.bind_port = Some(port);
            if let Ok(sender) = PayloadSender::new(config.clone()) {
                return sender;
            }
        }
        panic!("no free payload port in 1739-1764");
    }

    fn sender_config() -> PayloadSenderConfig {
        PayloadSenderConfig::new(PeerConfig::client(), TlsVersion::Both)
    }

    fn file_packet(filename: &str, size: u64, port: u16) -> Packet {
        let file = ShareFile {
            filename: Some(filename.to_string()),
            size: PayloadSize::Known(size),
            created_ms: None,
            modified_ms: None,
            open: false,
            batch: None,
        };
        file_request(&file, Some(port)).expect("build the file request")
    }

    fn empty_file_packet(filename: &str) -> Packet {
        let file = ShareFile {
            filename: Some(filename.to_string()),
            size: PayloadSize::Known(0),
            created_ms: None,
            modified_ms: None,
            open: false,
            batch: None,
        };
        file_request(&file, None).expect("build the empty file request")
    }

    fn start_session(
        desktop: &MockDesktop,
        payloads: Arc<PayloadService>,
        certificate: &[u8],
    ) -> (
        DeviceSession,
        mpsc::Receiver<DaemonEvent>,
        mpsc::Receiver<Packet>,
    ) {
        let (events, events_rx) = mpsc::channel(64);
        let (link_tx, link_rx) = mpsc::channel(8);
        let session = DeviceSession::start_with_transfers(
            peer_identity(),
            LinkHandle::from_channel(peer_id(), link_tx),
            Arc::new(registry()),
            desktop.desktop(),
            events,
            TransferSetup {
                remote_addr: SocketAddr::from(([127, 0, 0, 1], 1716)),
                certificate: PeerCertificate::parse(certificate).expect("parse the certificate"),
                payloads,
                limits: SessionLimits::default(),
            },
        );
        (session, events_rx, link_rx)
    }

    #[allow(clippy::type_complexity)]
    fn start_session_with_probe(
        desktop: &MockDesktop,
        payloads: Arc<PayloadService>,
        certificate: &[u8],
    ) -> (
        DeviceSession,
        mpsc::Receiver<DaemonEvent>,
        mpsc::Receiver<Packet>,
        Arc<AtomicUsize>,
    ) {
        let (events, events_rx) = mpsc::channel(64);
        let (link_tx, link_rx) = mpsc::channel(8);
        let (session, probe) = DeviceSession::start_with_probe(
            peer_identity(),
            LinkHandle::from_channel(peer_id(), link_tx),
            Arc::new(registry()),
            desktop.desktop(),
            events,
            TransferSetup {
                remote_addr: SocketAddr::from(([127, 0, 0, 1], 1716)),
                certificate: PeerCertificate::parse(certificate).expect("parse the certificate"),
                payloads,
                limits: SessionLimits::default(),
            },
        );
        (session, events_rx, link_rx, probe)
    }

    async fn wait_for_event(
        events: &mut mpsc::Receiver<DaemonEvent>,
        predicate: impl Fn(&PluginEvent) -> bool,
    ) -> PluginEvent {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let event = tokio::time::timeout(remaining, events.recv())
                .await
                .expect("an event arrives before the timeout")
                .expect("the event channel is open");
            if let DaemonEvent::PluginEvents { events, .. } = event {
                for event in events {
                    if predicate(&event) {
                        return event;
                    }
                }
            }
        }
    }

    async fn wait_for_temp(desktop: &MockDesktop) {
        let temp = desktop
            .incoming_dir()
            .expect("the mock has a files adapter")
            .join(".handfast-tmp");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let has_temp = std::fs::read_dir(&temp)
                    .map(|mut entries| entries.next().is_some())
                    .unwrap_or(false);
                if has_temp {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("a temp file appears");
    }

    fn temp_files(desktop: &MockDesktop) -> usize {
        let temp = desktop
            .incoming_dir()
            .expect("the mock has a files adapter")
            .join(".handfast-tmp");
        std::fs::read_dir(temp)
            .map(|entries| entries.count())
            .unwrap_or(0)
    }

    async fn stop_session(session: DeviceSession) {
        session.handle().stop("test done".to_string());
        let task = session.into_task();
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("the session exits")
            .expect("the session task joins");
    }

    struct RecordingPlugin {
        calls: Arc<Mutex<Vec<&'static str>>>,
        ticks: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Plugin for RecordingPlugin {
        fn meta(&self) -> &'static PluginMeta {
            &RECORDING
        }

        async fn on_connect(
            &mut self,
            _ctx: &mut PluginContext<'_>,
        ) -> Result<PluginOutput, PluginError> {
            self.calls.lock().unwrap().push("connect");
            Ok(PluginOutput::new())
        }

        async fn on_packet(
            &mut self,
            _ctx: &mut PluginContext<'_>,
            _packet: &Packet,
        ) -> Result<PluginOutput, PluginError> {
            Ok(PluginOutput::new())
        }

        async fn on_tick(
            &mut self,
            _ctx: &mut PluginContext<'_>,
        ) -> Result<PluginOutput, PluginError> {
            self.ticks.fetch_add(1, Ordering::SeqCst);
            Ok(PluginOutput::new())
        }

        async fn on_disconnect(
            &mut self,
            _ctx: &mut PluginContext<'_>,
        ) -> Result<PluginOutput, PluginError> {
            self.calls.lock().unwrap().push("disconnect");
            Ok(PluginOutput::new()
                .with_packet(Packet::empty(types::PING).expect("a valid empty ping"))
                .with_event(PluginEvent::Log {
                    level: LogLevel::Info,
                    message: "disconnect".to_string(),
                }))
        }
    }

    struct RecordingFactory {
        calls: Arc<Mutex<Vec<&'static str>>>,
        ticks: Arc<AtomicUsize>,
    }

    impl PluginFactory for RecordingFactory {
        fn meta(&self) -> &'static PluginMeta {
            &RECORDING
        }

        fn create(&self) -> Box<dyn Plugin> {
            Box::new(RecordingPlugin {
                calls: Arc::clone(&self.calls),
                ticks: Arc::clone(&self.ticks),
            })
        }
    }

    struct GatedPlugin {
        packets: Arc<AtomicUsize>,
        entered: Arc<Notify>,
        gate: Arc<Notify>,
        disconnects: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl Plugin for GatedPlugin {
        fn meta(&self) -> &'static PluginMeta {
            &GATED
        }

        async fn on_packet(
            &mut self,
            _ctx: &mut PluginContext<'_>,
            _packet: &Packet,
        ) -> Result<PluginOutput, PluginError> {
            self.packets.fetch_add(1, Ordering::SeqCst);
            self.entered.notify_one();
            self.gate.notified().await;
            Ok(PluginOutput::new())
        }

        async fn on_disconnect(
            &mut self,
            _ctx: &mut PluginContext<'_>,
        ) -> Result<PluginOutput, PluginError> {
            self.disconnects.fetch_add(1, Ordering::SeqCst);
            Ok(PluginOutput::new())
        }
    }

    struct GatedFactory {
        packets: Arc<AtomicUsize>,
        entered: Arc<Notify>,
        gate: Arc<Notify>,
        disconnects: Arc<AtomicUsize>,
    }

    impl PluginFactory for GatedFactory {
        fn meta(&self) -> &'static PluginMeta {
            &GATED
        }

        fn create(&self) -> Box<dyn Plugin> {
            Box::new(GatedPlugin {
                packets: Arc::clone(&self.packets),
                entered: Arc::clone(&self.entered),
                gate: Arc::clone(&self.gate),
                disconnects: Arc::clone(&self.disconnects),
            })
        }
    }

    #[tokio::test]
    async fn disconnect_runs_on_disconnect_and_forwards_its_output() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let ticks = Arc::new(AtomicUsize::new(0));
        let registry = Arc::new(Registry::new(vec![Box::new(RecordingFactory {
            calls: Arc::clone(&calls),
            ticks: Arc::clone(&ticks),
        })]));
        let peer = peer_identity();
        let device_id = peer.device_id.clone();
        let (link_tx, mut link_rx) = mpsc::channel(8);
        let link = LinkHandle::from_channel(device_id.clone(), link_tx);
        let (events_tx, mut events_rx) = mpsc::channel(8);
        let session = DeviceSession::start(
            peer,
            link,
            registry,
            Desktop::default(),
            events_tx,
            SessionLimits::default(),
        );

        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if calls.lock().unwrap().contains(&"connect") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("on_connect runs");

        session.handle().stop("test disconnect".to_string());
        tokio::time::timeout(Duration::from_secs(5), session.into_task())
            .await
            .expect("the session exits")
            .expect("the session task joins");

        assert_eq!(
            *calls.lock().unwrap(),
            vec!["connect", "disconnect"],
            "on_disconnect runs before the task exits"
        );
        let packet = link_rx
            .recv()
            .await
            .expect("on_disconnect output reaches the link");
        assert_eq!(packet.ptype, types::PING);

        match events_rx.recv().await.expect("the event is forwarded") {
            DaemonEvent::PluginEvents {
                device_id: event_id,
                events,
            } => {
                assert_eq!(event_id, device_id);
                assert!(matches!(
                    events.first(),
                    Some(PluginEvent::Log { message, .. }) if message.as_str() == "disconnect"
                ));
            }
            _ => panic!("expected plugin events"),
        }
    }

    #[tokio::test]
    async fn every_plugin_gets_periodic_ticks() {
        let ticks = Arc::new(AtomicUsize::new(0));
        let registry = Arc::new(Registry::new(vec![Box::new(RecordingFactory {
            calls: Arc::new(Mutex::new(Vec::new())),
            ticks: Arc::clone(&ticks),
        })]));
        let (link_tx, mut link_rx) = mpsc::channel(8);
        let drain = tokio::spawn(async move { while link_rx.recv().await.is_some() {} });
        let desktop = MockDesktop::new().desktop();
        let (events_tx, _events_rx) = mpsc::channel(8);
        let session = DeviceSession::start(
            peer_identity(),
            LinkHandle::from_channel(peer_id(), link_tx),
            registry,
            desktop,
            events_tx,
            SessionLimits::default(),
        );

        tokio::time::timeout(Duration::from_secs(30), async {
            while ticks.load(Ordering::SeqCst) == 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the session ticks its plugins");

        stop_session(session).await;
        drain.abort();
    }

    #[tokio::test]
    async fn stop_preempts_a_full_queue_and_disconnects_once() {
        let packets = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(Notify::new());
        let gate = Arc::new(Notify::new());
        let disconnects = Arc::new(AtomicUsize::new(0));
        let registry = Arc::new(Registry::new(vec![Box::new(GatedFactory {
            packets: Arc::clone(&packets),
            entered: Arc::clone(&entered),
            gate: Arc::clone(&gate),
            disconnects: Arc::clone(&disconnects),
        })]));
        let (link_tx, mut link_rx) = mpsc::channel(8);
        let drain = tokio::spawn(async move { while link_rx.recv().await.is_some() {} });
        let (events, _events_rx) = mpsc::channel(8);
        let session = DeviceSession::start(
            peer_identity(),
            LinkHandle::from_channel(peer_id(), link_tx),
            registry,
            Desktop::default(),
            events,
            SessionLimits::default(),
        );

        session
            .handle()
            .deliver(Packet::empty(types::PING).expect("a valid empty ping"));
        tokio::time::timeout(Duration::from_secs(5), entered.notified())
            .await
            .expect("the first packet reaches the plugin");

        for _ in 0..SESSION_QUEUE {
            session
                .handle()
                .deliver(Packet::empty(types::PING).expect("a valid empty ping"));
        }
        assert_eq!(
            packets.load(Ordering::SeqCst),
            1,
            "one packet is in flight and the queue is full"
        );

        session.handle().stop("test stop".to_string());
        let dispatched = packets.load(Ordering::SeqCst);
        gate.notify_one();

        tokio::time::timeout(Duration::from_secs(5), session.into_task())
            .await
            .expect("the session exits promptly")
            .expect("the session task joins");

        assert_eq!(
            packets.load(Ordering::SeqCst),
            dispatched,
            "no queued packet is dispatched after the stop"
        );
        assert_eq!(dispatched, 1, "only the in-flight packet ran");
        assert_eq!(
            disconnects.load(Ordering::SeqCst),
            1,
            "on_disconnect runs once"
        );
        drain.abort();
    }

    #[tokio::test]
    async fn testkit_sender_file_appears_with_progress_and_completion() {
        let _ports = ports().await;
        let desktop = MockDesktop::with_files().expect("build the mock desktop");
        let sender = payload_sender(sender_config());
        let port = sender.port();
        let certificate = sender.cert_der().to_vec();
        let (session, mut events, _link) = start_session(&desktop, payloads(), &certificate);
        let bytes: Vec<u8> = (0..6 * 1024 * 1024)
            .map(|index| (index % 251) as u8)
            .collect();
        let expected = bytes.clone();
        let send = tokio::spawn(async move { sender.accept_and_send(&bytes).await });

        session
            .handle()
            .deliver_share(file_packet("photo.jpg", expected.len() as u64, port))
            .await
            .expect("queue the share");

        let progress = wait_for_event(&mut events, |event| {
            matches!(event, PluginEvent::ShareProgress { .. })
        })
        .await;
        let completed = wait_for_event(&mut events, |event| {
            matches!(event, PluginEvent::ShareCompleted { .. })
        })
        .await;

        let report = send
            .await
            .expect("the sender task joins")
            .expect("the sender writes the payload");
        assert_eq!(report.bytes, expected.len() as u64);
        let path = desktop
            .incoming_dir()
            .expect("the mock has a files adapter")
            .join("photo.jpg");
        assert_eq!(std::fs::read(&path).expect("read the saved file"), expected);
        assert!(matches!(
            progress,
            PluginEvent::ShareProgress { bytes, .. } if bytes > 0
        ));
        assert!(matches!(
            completed,
            PluginEvent::ShareCompleted { path: saved, bytes, .. }
                if saved == path && bytes == expected.len() as u64
        ));
        assert_eq!(temp_files(&desktop), 0, "the temp file is gone");
        stop_session(session).await;
    }

    #[tokio::test]
    async fn empty_file_commits_without_a_payload_connection() {
        let desktop = MockDesktop::with_files().expect("build the mock desktop");
        let certificate = TlsIdentity::generate(peer_id())
            .expect("generate the peer certificate")
            .cert_der()
            .to_vec();
        let (session, mut events, _link) = start_session(&desktop, payloads(), &certificate);

        session
            .handle()
            .deliver_share(empty_file_packet("empty.txt"))
            .await
            .expect("queue the empty file");
        let completed = wait_for_event(&mut events, |event| {
            matches!(event, PluginEvent::ShareCompleted { .. })
        })
        .await;

        let path = desktop
            .incoming_dir()
            .expect("the mock has a files adapter")
            .join("empty.txt");
        assert_eq!(
            std::fs::metadata(&path)
                .expect("the empty file exists")
                .len(),
            0
        );
        assert!(matches!(
            completed,
            PluginEvent::ShareCompleted { path: saved, bytes: 0, .. } if saved == path
        ));
        assert_eq!(temp_files(&desktop), 0, "no temp file remains");
        stop_session(session).await;
    }

    #[tokio::test]
    async fn truncated_payload_leaves_no_file_and_emits_share_failed() {
        let _ports = ports().await;
        let desktop = MockDesktop::with_files().expect("build the mock desktop");
        let sender = payload_sender(PayloadSenderConfig {
            truncate_after: Some(4),
            ..sender_config()
        });
        let port = sender.port();
        let certificate = sender.cert_der().to_vec();
        let (session, mut events, _link) = start_session(&desktop, payloads(), &certificate);
        let send = tokio::spawn(async move { sender.accept_and_send(b"12345678").await });

        session
            .handle()
            .deliver_share(file_packet("short.bin", 8, port))
            .await
            .expect("queue the share");
        let failed = wait_for_event(&mut events, |event| {
            matches!(event, PluginEvent::ShareFailed { .. })
        })
        .await;

        assert!(matches!(
            failed,
            PluginEvent::ShareFailed { reason, .. } if reason.contains("size mismatch")
        ));
        assert!(!desktop
            .incoming_dir()
            .expect("the mock has a files adapter")
            .join("short.bin")
            .exists());
        assert_eq!(temp_files(&desktop), 0, "the temp file is gone");
        let _ = send.await;
        stop_session(session).await;
    }

    #[tokio::test]
    async fn duplicate_name_gets_a_suffix() {
        let _ports = ports().await;
        let desktop = MockDesktop::with_files().expect("build the mock desktop");
        let sender = payload_sender(sender_config());
        let port = sender.port();
        let certificate = sender.cert_der().to_vec();
        let (session, mut events, _link) = start_session(&desktop, payloads(), &certificate);
        let handle = session.handle();

        let first_send = sender.accept_and_send(b"one");
        let first_deliver = handle.deliver_share(file_packet("report.txt", 3, port));
        let (first_send, first_deliver) = tokio::join!(first_send, first_deliver);
        first_send.expect("the first payload is sent");
        first_deliver.expect("the first share is queued");
        wait_for_event(&mut events, |event| {
            matches!(event, PluginEvent::ShareCompleted { .. })
        })
        .await;

        let second_send = sender.accept_and_send(b"two");
        let second_deliver = handle.deliver_share(file_packet("report.txt", 3, port));
        let (second_send, second_deliver) = tokio::join!(second_send, second_deliver);
        second_send.expect("the second payload is sent");
        second_deliver.expect("the second share is queued");
        wait_for_event(&mut events, |event| {
            matches!(event, PluginEvent::ShareCompleted { .. })
        })
        .await;

        let root = desktop
            .incoming_dir()
            .expect("the mock has a files adapter");
        assert_eq!(std::fs::read(root.join("report.txt")).unwrap(), b"one");
        assert_eq!(std::fs::read(root.join("report (1).txt")).unwrap(), b"two");
        stop_session(session).await;
    }

    #[tokio::test]
    async fn second_file_connects_before_the_first_finishes() {
        let _ports = ports().await;
        let desktop = MockDesktop::with_files().expect("build the mock desktop");
        let sender = payload_sender(PayloadSenderConfig {
            pause_second_until_first_completes: true,
            stall_before_write: Some(Duration::from_millis(800)),
            ..sender_config()
        });
        let port = sender.port();
        let certificate = sender.cert_der().to_vec();
        let (session, mut events, _link, probe) =
            start_session_with_probe(&desktop, payloads(), &certificate);

        session
            .handle()
            .deliver_share(file_packet("first.bin", 4, port))
            .await
            .expect("queue the first file");
        session
            .handle()
            .deliver_share(file_packet("second.bin", 4, port))
            .await
            .expect("queue the second file");

        tokio::time::timeout(Duration::from_secs(2), async {
            while probe.load(Ordering::SeqCst) < 2 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("both eager connects complete");
        // Plugins log on connect, so "no event at all" is no longer the
        // signal here. What must not happen is a completion: the first file is
        // still active when the second connects.
        let deadline = Instant::now() + Duration::from_millis(100);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let Ok(Some(DaemonEvent::PluginEvents { events: batch, .. })) =
                tokio::time::timeout(remaining, events.recv()).await
            else {
                break;
            };
            assert!(
                !batch.iter().any(|event| matches!(
                    event,
                    PluginEvent::ShareCompleted { .. } | PluginEvent::ShareFailed { .. }
                )),
                "a transfer finished while the first file was still active: {batch:?}"
            );
        }

        let first = sender.accept_and_send(b"aaaa");
        let second = sender.accept_and_send(b"bbbb");
        let (first, second) = tokio::join!(first, second);
        first.expect("the first payload is sent");
        second.expect("the second payload is sent");

        wait_for_event(&mut events, |event| {
            matches!(event, PluginEvent::ShareCompleted { path, .. } if path.ends_with("first.bin"))
        })
        .await;
        wait_for_event(&mut events, |event| {
            matches!(event, PluginEvent::ShareCompleted { path, .. } if path.ends_with("second.bin"))
        })
        .await;
        stop_session(session).await;
    }

    #[tokio::test]
    async fn disconnect_mid_transfer_removes_the_temp() {
        let _ports = ports().await;
        let desktop = MockDesktop::with_files().expect("build the mock desktop");
        let sender = payload_sender(PayloadSenderConfig {
            stall_before_write: Some(Duration::from_secs(5)),
            ..sender_config()
        });
        let port = sender.port();
        let certificate = sender.cert_der().to_vec();
        let (session, _events, _link) = start_session(&desktop, payloads(), &certificate);
        let send = tokio::spawn(async move { sender.accept_and_send(b"payload").await });

        session
            .handle()
            .deliver_share(file_packet("partial.bin", 7, port))
            .await
            .expect("queue the share");
        wait_for_temp(&desktop).await;
        stop_session(session).await;

        assert!(!desktop
            .incoming_dir()
            .expect("the mock has a files adapter")
            .join("partial.bin")
            .exists());
        assert_eq!(temp_files(&desktop), 0, "the temp file is gone");
        send.abort();
    }

    #[tokio::test]
    async fn session_exit_leaves_no_part_file() {
        let _ports = ports().await;
        let desktop = MockDesktop::with_files().expect("build the mock desktop");
        let sender = payload_sender(PayloadSenderConfig {
            stall_before_write: Some(Duration::from_secs(5)),
            ..sender_config()
        });
        let port = sender.port();
        let certificate = sender.cert_der().to_vec();
        let (session, _events, _link) = start_session(&desktop, payloads(), &certificate);
        let send = tokio::spawn(async move { sender.accept_and_send(b"payload").await });

        session
            .handle()
            .deliver_share(file_packet("partial.bin", 7, port))
            .await
            .expect("queue the share");
        wait_for_temp(&desktop).await;
        let task = session.into_task();
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("the session exits")
            .expect("the session task joins");

        assert_eq!(temp_files(&desktop), 0, "the temp file is gone");
        send.abort();
    }

    #[tokio::test]
    async fn queued_receive_over_the_cap_fails_with_an_event() {
        let _ports = ports().await;
        let desktop = MockDesktop::with_files().expect("build the mock desktop");
        let active_sender = payload_sender(PayloadSenderConfig {
            stall_before_write: Some(Duration::from_secs(5)),
            ..sender_config()
        });
        let active_port = active_sender.port();
        let queued_sender = payload_sender(sender_config());
        let queued_port = queued_sender.port();
        let certificate = active_sender.cert_der().to_vec();
        let (session, mut events, _link) = start_session(&desktop, payloads(), &certificate);
        let active_send = tokio::spawn(async move { active_sender.accept_and_send(b"x").await });

        session
            .handle()
            .deliver_share(file_packet("active.bin", 1, active_port))
            .await
            .expect("queue the active file");
        wait_for_temp(&desktop).await;
        for index in 0..SessionLimits::default().max_queued_receives {
            session
                .handle()
                .deliver_share(file_packet(&format!("queued-{index}.bin"), 1, queued_port))
                .await
                .expect("queue a receive under the cap");
        }
        session
            .handle()
            .deliver_share(file_packet("overflow.bin", 1, queued_port))
            .await
            .expect("the share channel accepts the packet");

        let failed = wait_for_event(&mut events, |event| {
            matches!(event, PluginEvent::ShareFailed { transfer_id: 0, .. })
        })
        .await;
        assert!(matches!(
            failed,
            PluginEvent::ShareFailed { reason, .. } if reason.contains("queue full")
        ));
        stop_session(session).await;
        active_send.abort();
        drop(queued_sender);
    }

    #[tokio::test]
    async fn full_session_share_queue_returns_an_error_within_two_seconds() {
        let (tx, _rx) = mpsc::channel(SESSION_QUEUE);
        let handle = SessionHandle {
            tx,
            stop_tx: watch::channel(None).0,
            delivery_timeout: SessionLimits::default().delivery_timeout,
            drops: Arc::new(AtomicU64::new(0)),
            telemetry_revision: Arc::new(AtomicU64::new(0)),
            overflow_clipboard: Arc::new(Mutex::new(None)),
            overflow_clipboard_notify: Arc::new(Notify::new()),
            clipboard_seq: Arc::new(AtomicU64::new(0)),
        };
        for _ in 0..SESSION_QUEUE {
            handle.deliver(Packet::empty(types::PING).expect("a valid empty ping"));
        }

        let start = Instant::now();
        let error = handle
            .deliver_share(Packet::empty(types::SHARE_REQUEST).expect("a valid share packet"))
            .await
            .expect_err("the full queue rejects the share");
        let elapsed = start.elapsed();
        assert_eq!(error, SessionError::Full);
        assert!(
            elapsed >= Duration::from_millis(1900),
            "waits for the delivery timeout: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(3),
            "returns within the two-second contract: {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn full_session_queue_counts_the_drop_and_keeps_queued_packets() {
        let (tx, mut rx) = mpsc::channel(SESSION_QUEUE);
        let handle = SessionHandle {
            tx,
            stop_tx: watch::channel(None).0,
            delivery_timeout: SessionLimits::default().delivery_timeout,
            drops: Arc::new(AtomicU64::new(0)),
            telemetry_revision: Arc::new(AtomicU64::new(0)),
            overflow_clipboard: Arc::new(Mutex::new(None)),
            overflow_clipboard_notify: Arc::new(Notify::new()),
            clipboard_seq: Arc::new(AtomicU64::new(0)),
        };
        for _ in 0..SESSION_QUEUE {
            handle.deliver(Packet::empty(types::PING).expect("a valid empty ping"));
        }
        assert_eq!(handle.drops.load(Ordering::Relaxed), 0);

        handle.deliver(Packet::empty(types::SHARE_REQUEST).expect("a valid share packet"));

        assert_eq!(
            handle.drops.load(Ordering::Relaxed),
            1,
            "the full queue counts the drop"
        );
        assert_eq!(rx.len(), SESSION_QUEUE, "the queued packets remain");
        let queued = rx.try_recv().expect("a queued packet remains");
        assert!(
            matches!(queued, SessionInput::Packet(packet) if packet.ptype == types::PING),
            "the queued packet is untouched"
        );
    }

    #[tokio::test]
    async fn outbound_share_sends_packet_and_streams_bytes() {
        let _ports = ports().await;
        let desktop = MockDesktop::with_files().expect("build the mock desktop");
        let receiver = payload_receiver();
        let certificate = receiver
            .cert_der()
            .expect("the receiver presents a certificate")
            .to_vec();
        let (session, _events, link_rx) = start_session(&desktop, payloads(), &certificate);
        let (mut shares, _drain) = share_packets(link_rx);
        let bytes: Vec<u8> = (0..256 * 1024).map(|index| (index % 251) as u8).collect();
        let len = bytes.len() as u64;
        let (_source, path) = source_file(&bytes);
        let expected = bytes;
        let handle = session.handle();
        let share = tokio::spawn(async move { handle.share_file(path).await });
        let receive = tokio::spawn(async move {
            let packet = tokio::time::timeout(Duration::from_secs(10), shares.recv())
                .await
                .expect("the share packet arrives")
                .expect("the drain forwards the share packet");
            let port = packet
                .payload_transfer_info
                .as_ref()
                .expect("a payload port")
                .port;
            let mut buffer = Vec::new();
            let report = receiver
                .receive(SocketAddr::from(([127, 0, 0, 1], port)), len, &mut buffer)
                .await
                .expect("the receiver reads the payload");
            (packet, buffer, report)
        });

        let outcome = share
            .await
            .expect("the share task joins")
            .expect("the outbound share succeeds");
        let (packet, buffer, report) = receive.await.expect("the receive task joins");

        match ShareRequest::from_packet(&packet).expect("a share request") {
            ShareRequest::File(file) => {
                assert_eq!(file.filename.as_deref(), Some("report.pdf"));
                assert_eq!(file.size, PayloadSize::Known(len));
            }
            other => panic!("expected a file request, got {other:?}"),
        }
        let offer = packet
            .payload_offer()
            .expect("a valid payload offer")
            .expect("a payload");
        assert!((PAYLOAD_PORT_MIN..=PAYLOAD_PORT_MAX).contains(&offer.port));
        assert_eq!(buffer, expected);
        assert_eq!(report.bytes, len);
        assert!(report.eof, "the receiver sees EOF");
        assert_eq!(
            outcome,
            TransferOutcome {
                bytes: len,
                extra_bytes: 0,
            }
        );
        assert_eq!(temp_files(&desktop), 0, "no temp file is written");
        stop_session(session).await;
    }

    #[tokio::test]
    async fn outbound_large_file_completes() {
        let _ports = ports().await;
        let desktop = MockDesktop::with_files().expect("build the mock desktop");
        let receiver = payload_receiver();
        let certificate = receiver
            .cert_der()
            .expect("the receiver presents a certificate")
            .to_vec();
        let (session, _events, link_rx) = start_session(&desktop, payloads(), &certificate);
        let (mut shares, _drain) = share_packets(link_rx);
        let size = 8 * 1024 * 1024;
        let bytes: Vec<u8> = (0..size).map(|index| (index % 251) as u8).collect();
        let expected = bytes.clone();
        let (_source, path) = source_file(&bytes);
        let handle = session.handle();
        let share = tokio::spawn(async move { handle.share_file(path).await });
        let receive = tokio::spawn(async move {
            let packet = tokio::time::timeout(Duration::from_secs(10), shares.recv())
                .await
                .expect("the share packet arrives")
                .expect("the drain forwards the share packet");
            let port = packet
                .payload_transfer_info
                .as_ref()
                .expect("a payload port")
                .port;
            let mut buffer = Vec::new();
            let report = receiver
                .receive(
                    SocketAddr::from(([127, 0, 0, 1], port)),
                    size as u64,
                    &mut buffer,
                )
                .await
                .expect("the receiver reads the payload");
            (buffer, report)
        });

        let outcome = share
            .await
            .expect("the share task joins")
            .expect("the outbound share succeeds");
        let (buffer, report) = receive.await.expect("the receive task joins");

        assert_eq!(report.bytes, size as u64);
        assert!(report.eof, "the receiver sees EOF");
        assert_eq!(buffer, expected);
        assert_eq!(outcome.bytes, size as u64);
        assert_eq!(outcome.extra_bytes, 0);
        assert_eq!(temp_files(&desktop), 0, "no temp file is written");
        stop_session(session).await;
    }

    #[tokio::test]
    async fn outbound_transfer_does_not_stall_the_session_loop() {
        let _ports = ports().await;
        let desktop = MockDesktop::with_files().expect("build the mock desktop");
        let receiver = payload_receiver();
        let certificate = receiver
            .cert_der()
            .expect("the receiver presents a certificate")
            .to_vec();
        let (session, mut events, link_rx) =
            start_session(&desktop, long_accept_payloads(), &certificate);
        let (mut shares, _drain) = share_packets(link_rx);
        let (_source, path) = source_file(b"payload");
        let handle = session.handle();
        let share = tokio::spawn(async move { handle.share_file(path).await });

        let _packet = tokio::time::timeout(Duration::from_secs(10), shares.recv())
            .await
            .expect("the share packet arrives")
            .expect("the drain forwards the share packet");
        session
            .handle()
            .deliver_share(text_request("hello").expect("build the text share"))
            .await
            .expect("the text share is queued");
        let event = wait_for_event(&mut events, |event| {
            matches!(event, PluginEvent::ShareText { .. })
        })
        .await;
        assert!(
            matches!(event, PluginEvent::ShareText { text } if text == "hello"),
            "the session handles a share while the transfer waits for accept"
        );
        assert!(
            !share.is_finished(),
            "the outbound transfer is still waiting for the receiver"
        );

        stop_session(session).await;
        let error = share
            .await
            .expect("the share task joins")
            .expect_err("the stopped session drops the reply");
        assert!(
            matches!(error, TransferError::Session(SessionError::Closed)),
            "{error:?}"
        );
    }

    #[tokio::test]
    async fn outbound_empty_file_sends_metadata_only() {
        let _ports = ports().await;
        let desktop = MockDesktop::with_files().expect("build the mock desktop");
        let (occupied, port) = occupied_payload_port();
        occupied
            .set_nonblocking(true)
            .expect("the occupied listener is nonblocking");
        let certificate = TlsIdentity::generate(peer_id())
            .expect("generate the peer certificate")
            .cert_der()
            .to_vec();
        let (session, _events, link_rx) =
            start_session(&desktop, one_port_payloads(port), &certificate);
        let (mut shares, _drain) = share_packets(link_rx);
        let (_source, path) = source_file(b"");
        let handle = session.handle();
        let share = tokio::spawn(async move { handle.share_file(path).await });

        let packet = tokio::time::timeout(Duration::from_secs(10), shares.recv())
            .await
            .expect("the share packet arrives")
            .expect("the drain forwards the share packet");
        let outcome = share
            .await
            .expect("the share task joins")
            .expect("the empty file shares");

        assert_eq!(
            outcome,
            TransferOutcome {
                bytes: 0,
                extra_bytes: 0,
            }
        );
        assert_eq!(packet.payload_size, None);
        assert_eq!(packet.payload_transfer_info, None);
        assert_eq!(packet.payload_offer().expect("a valid packet"), None);
        assert_eq!(
            occupied
                .accept()
                .expect_err("no payload connection is dialed")
                .kind(),
            std::io::ErrorKind::WouldBlock
        );
        stop_session(session).await;
    }

    #[tokio::test]
    async fn outbound_no_free_payload_port_fails_before_packet() {
        let _ports = ports().await;
        let desktop = MockDesktop::with_files().expect("build the mock desktop");
        let (occupied, port) = occupied_payload_port();
        let certificate = TlsIdentity::generate(peer_id())
            .expect("generate the peer certificate")
            .cert_der()
            .to_vec();
        let (session, _events, link_rx) =
            start_session(&desktop, one_port_payloads(port), &certificate);
        let (mut shares, _drain) = share_packets(link_rx);
        let (_source, path) = source_file(b"payload");

        let error = session
            .handle()
            .share_file(path)
            .await
            .expect_err("the occupied port fails the share");
        assert!(
            matches!(error, TransferError::Payload(PayloadError::NoPort)),
            "{error:?}"
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(200), shares.recv())
                .await
                .is_err(),
            "no share packet is sent"
        );
        drop(occupied);
        stop_session(session).await;
    }

    #[tokio::test]
    async fn outbound_packet_send_failure_closes_the_listener() {
        let _ports = ports().await;
        let desktop = MockDesktop::with_files().expect("build the mock desktop");
        let port = free_payload_port();
        let certificate = TlsIdentity::generate(peer_id())
            .expect("generate the peer certificate")
            .cert_der()
            .to_vec();
        let (session, _events, link_rx) =
            start_session(&desktop, one_port_payloads(port), &certificate);
        drop(link_rx);
        let (_source, path) = source_file(b"payload");

        let error = session
            .handle()
            .share_file(path)
            .await
            .expect_err("the closed link fails the share");
        assert!(
            matches!(error, TransferError::Net(NetError::LinkClosed)),
            "{error:?}"
        );
        let rebind = std::net::TcpListener::bind(("127.0.0.1", port))
            .expect("the payload listener is closed");
        drop(rebind);
        stop_session(session).await;
    }

    #[tokio::test]
    async fn outbound_missing_or_directory_path_fails_before_packet() {
        let desktop = MockDesktop::with_files().expect("build the mock desktop");
        let certificate = TlsIdentity::generate(peer_id())
            .expect("generate the peer certificate")
            .cert_der()
            .to_vec();
        let (session, _events, link_rx) = start_session(&desktop, payloads(), &certificate);
        let (mut shares, _drain) = share_packets(link_rx);
        let dir = tempfile::TempDir::new().expect("a temp dir");

        let error = session
            .handle()
            .share_file(dir.path().join("missing.bin"))
            .await
            .expect_err("a missing path fails");
        assert!(matches!(error, TransferError::Files(_)), "{error:?}");
        let error = session
            .handle()
            .share_file(dir.path().to_path_buf())
            .await
            .expect_err("a directory fails");
        assert!(
            matches!(error, TransferError::Files(FilesError::NotRegularFile(_))),
            "{error:?}"
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(200), shares.recv())
                .await
                .is_err(),
            "no share packet is sent"
        );
        stop_session(session).await;
    }

    #[tokio::test]
    async fn share_file_full_queue_returns_within_two_seconds() {
        let (tx, _rx) = mpsc::channel(SESSION_QUEUE);
        let handle = SessionHandle {
            tx,
            stop_tx: watch::channel(None).0,
            delivery_timeout: SessionLimits::default().delivery_timeout,
            drops: Arc::new(AtomicU64::new(0)),
            telemetry_revision: Arc::new(AtomicU64::new(0)),
            overflow_clipboard: Arc::new(Mutex::new(None)),
            overflow_clipboard_notify: Arc::new(Notify::new()),
            clipboard_seq: Arc::new(AtomicU64::new(0)),
        };
        for _ in 0..SESSION_QUEUE {
            handle.deliver(Packet::empty(types::PING).expect("a valid empty ping"));
        }

        let start = Instant::now();
        let error = handle
            .share_file(PathBuf::from("unused"))
            .await
            .expect_err("the full queue rejects the share");
        let elapsed = start.elapsed();
        assert!(
            matches!(error, TransferError::Session(SessionError::Full)),
            "{error:?}"
        );
        assert!(
            elapsed >= Duration::from_millis(1900),
            "waits for the delivery timeout: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(3),
            "returns within the two-second contract: {elapsed:?}"
        );
    }

    #[tokio::test]
    async fn share_file_without_a_files_adapter_is_unavailable() {
        let (events, _events_rx) = mpsc::channel(8);
        let (link_tx, mut link_rx) = mpsc::channel(8);
        let drain = tokio::spawn(async move { while link_rx.recv().await.is_some() {} });
        let session = DeviceSession::start(
            peer_identity(),
            LinkHandle::from_channel(peer_id(), link_tx),
            Arc::new(registry()),
            Desktop::default(),
            events,
            SessionLimits::default(),
        );

        let error = session
            .handle()
            .share_file(PathBuf::from("unused"))
            .await
            .expect_err("the session has no files adapter");
        assert!(matches!(error, TransferError::Unavailable(_)), "{error:?}");
        stop_session(session).await;
        drain.await.expect("the drain task joins");
    }

    #[tokio::test]
    async fn session_act_dispatches_ping_ring_and_share_actions() {
        let desktop = MockDesktop::with_files().expect("build the mock desktop");
        let (events, _events_rx) = mpsc::channel(64);
        let (link_tx, mut link_rx) = mpsc::channel(64);
        let session = DeviceSession::start(
            peer_identity(),
            LinkHandle::from_channel(peer_id(), link_tx),
            Arc::new(registry()),
            desktop.desktop(),
            events,
            SessionLimits::default(),
        );
        let handle = session.handle();

        handle
            .act(PluginAction::Ping {
                message: Some("hello".to_string()),
            })
            .await
            .expect("ping action succeeds");
        handle
            .act(PluginAction::FindMyPhone)
            .await
            .expect("ring action succeeds");
        handle
            .act(PluginAction::ShareText {
                text: "snippet".to_string(),
            })
            .await
            .expect("share text action succeeds");
        handle
            .act(PluginAction::ShareUrl {
                url: "https://example.com".to_string(),
            })
            .await
            .expect("share url action succeeds");
        assert!(
            handle
                .act(PluginAction::ShareUrl {
                    url: "file:///etc/passwd".to_string(),
                })
                .await
                .is_err(),
            "unsafe URL scheme is rejected"
        );

        stop_session(session).await;

        let mut packets = Vec::new();
        while let Ok(packet) = link_rx.try_recv() {
            packets.push(packet);
        }
        assert!(packets.iter().any(|packet| {
            packet.ptype == types::PING
                && packet
                    .body
                    .get("message")
                    .and_then(serde_json::Value::as_str)
                    == Some("hello")
        }));
        assert!(packets
            .iter()
            .any(|packet| packet.ptype == types::FINDMYPHONE_REQUEST));
        assert!(packets.iter().any(|packet| {
            packet.ptype == types::SHARE_REQUEST
                && packet.body.get("text").and_then(serde_json::Value::as_str) == Some("snippet")
        }));
        assert!(packets.iter().any(|packet| {
            packet.ptype == types::SHARE_REQUEST
                && packet.body.get("url").and_then(serde_json::Value::as_str)
                    == Some("https://example.com")
        }));
    }

    #[test]
    fn effective_tick_delay_disarms_when_idle_and_preserves_urgent_deadlines() {
        // When DeviceHost reports no plugin needs periodic ticks, timer disarms completely.
        assert_eq!(effective_tick_delay(true, None, false), None);
        assert_eq!(effective_tick_delay(false, None, false), None);

        // Urgent deadlines (queued drain / retry backoff / running command) are preserved on both.
        assert_eq!(
            effective_tick_delay(true, Some(Duration::ZERO), false),
            Some(Duration::ZERO)
        );
        assert_eq!(
            effective_tick_delay(true, Some(Duration::from_millis(200)), true),
            Some(Duration::from_millis(200))
        );
        assert_eq!(
            effective_tick_delay(true, Some(Duration::from_secs(2)), true),
            Some(Duration::from_secs(2))
        );

        // Non-urgent periodic polls stretch to 60s safety fallback when OS push events are active,
        // while polled-only desktops honour DeviceHost's exact adaptive delay.
        assert_eq!(
            effective_tick_delay(true, Some(Duration::from_secs(5)), false),
            Some(Duration::from_secs(60))
        );
        assert_eq!(
            effective_tick_delay(false, Some(Duration::from_secs(5)), false),
            Some(Duration::from_secs(5))
        );
    }

    #[tokio::test]
    async fn event_driven_desktop_change_wakes_session_immediately() {
        let mock = MockDesktop::new();
        let watch = handfast_desktop::DesktopChangeWatch::new();
        let desktop = mock.desktop().with_change_watch(watch.clone());
        let (link_tx, mut link_rx) = mpsc::channel(16);
        let link = LinkHandle::from_channel(peer_identity().device_id, link_tx);
        let (events_tx, _events_rx) = mpsc::channel(16);
        let session = DeviceSession::start(
            peer_identity(),
            link,
            Arc::new(handfast_plugins::registry()),
            desktop,
            events_tx,
            SessionLimits::default(),
        );

        // Drain initial on_connect packets.
        tokio::time::sleep(Duration::from_millis(40)).await;
        while link_rx.try_recv().is_ok() {}

        // Mutate mock clipboard and signal OS push event: session must emit a
        // clipboard packet well under the 60s fallback (and 2s poll) interval.
        mock.desktop()
            .clipboard
            .as_ref()
            .expect("mock clipboard")
            .write_text("instant-push-sync")
            .await
            .expect("write mock clipboard");
        let start = Instant::now();
        watch.notify();

        let packet = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                let pkt = link_rx.recv().await.expect("link stays open");
                if pkt.ptype == types::CLIPBOARD {
                    break pkt;
                }
            }
        })
        .await
        .expect("event-driven clipboard change wakes session immediately");
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "expected <500ms event-driven wakeup, got {:?}",
            start.elapsed()
        );
        assert_eq!(
            packet
                .body
                .get("content")
                .and_then(serde_json::Value::as_str),
            Some("instant-push-sync")
        );

        stop_session(session).await;
    }

    #[tokio::test]
    async fn cancel_transfer_aborts_active_receive_and_cleans_part_file() {
        let _ports = ports().await;
        let desktop = MockDesktop::with_files().expect("build the mock desktop");
        let sender = payload_sender(PayloadSenderConfig {
            stall_before_write: Some(Duration::from_secs(15)),
            ..sender_config()
        });
        let port = sender.port();
        let certificate = sender.cert_der().to_vec();
        let (session, mut events, _link) = start_session(&desktop, payloads(), &certificate);
        let handle = session.handle();

        // Unknown transfer ID returns false cleanly.
        assert!(!handle
            .cancel_transfer(9999)
            .await
            .expect("cancel unknown returns ok(false)"));

        let send_task =
            tokio::spawn(async move { sender.accept_and_send(&vec![b'z'; 1024]).await });
        handle
            .deliver_share(file_packet("cancelled.bin", 1024, port))
            .await
            .expect("queue inbound transfer");

        // Wait for TransferStarted metadata event so the receive task is active with an open temp file.
        let started_id = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match events.recv().await {
                    Some(DaemonEvent::TransferStarted {
                        transfer_id,
                        filename,
                        direction,
                        total,
                        ..
                    }) => {
                        assert_eq!(filename.as_deref(), Some("cancelled.bin"));
                        assert_eq!(direction, "inbound");
                        assert_eq!(total, Some(1024));
                        break transfer_id;
                    }
                    Some(_) => {}
                    None => panic!("daemon event channel closed before TransferStarted"),
                }
            }
        })
        .await
        .expect("TransferStarted arrives");

        assert!(
            handle
                .cancel_transfer(started_id)
                .await
                .expect("cancel active transfer succeeds"),
            "cancelling active transfer returns true"
        );

        let failed = wait_for_event(&mut events, |event| {
            matches!(event, PluginEvent::ShareFailed { transfer_id, .. } if *transfer_id == started_id)
        })
        .await;
        assert!(
            matches!(failed, PluginEvent::ShareFailed { ref reason, .. } if reason.contains("cancelled")),
            "expected user cancellation failure, got {failed:?}"
        );
        assert!(
            !desktop
                .incoming_dir()
                .expect("incoming dir")
                .join("cancelled.bin")
                .exists(),
            "cancelled file must not be committed"
        );
        assert_eq!(temp_files(&desktop), 0, ".part temp file must be removed");

        send_task.abort();
        stop_session(session).await;
    }

    #[tokio::test]
    async fn full_session_queue_protects_clipboard_via_latest_wins_overflow_slot() {
        let mock = MockDesktop::new();
        let (link_tx, _link_rx) = mpsc::channel(16);
        let link = LinkHandle::from_channel(peer_identity().device_id, link_tx);
        let (events_tx, mut events_rx) = mpsc::channel(64);
        let session = DeviceSession::start(
            peer_identity(),
            link,
            Arc::new(handfast_plugins::registry()),
            mock.desktop(),
            events_tx,
            SessionLimits::default(),
        );
        let handle = session.handle();

        // Flood the 64-slot queue with pings, then deliver two clipboard packets
        // while the queue is saturated.
        for _ in 0..(SESSION_QUEUE * 2) {
            handle.deliver(Packet::empty(types::PING).expect("ping"));
        }
        handle.deliver(
            handfast_plugins::clipboard::clipboard_packet("first-under-burst").expect("clip1"),
        );
        handle.deliver(
            handfast_plugins::clipboard::clipboard_packet("latest-under-burst").expect("clip2"),
        );

        let applied = wait_for_event(&mut events_rx, |event| {
            matches!(
                event,
                PluginEvent::Clipboard { text, .. } if text == "latest-under-burst"
            )
        })
        .await;
        assert!(matches!(
            applied,
            PluginEvent::Clipboard { ref text, .. } if text == "latest-under-burst"
        ));
        assert_eq!(mock.clipboard().as_deref(), Some("latest-under-burst"));

        stop_session(session).await;
    }

    #[tokio::test]
    async fn transient_clipboard_read_failure_in_event_driven_session_retries_within_one_second() {
        struct OnceFailClipboard {
            text: Mutex<Option<String>>,
            seq: AtomicU64,
            fail_reads: AtomicUsize,
        }

        #[async_trait]
        impl handfast_desktop::Clipboard for OnceFailClipboard {
            fn sequence(&self) -> Option<u64> {
                let s = self.seq.load(Ordering::Acquire);
                (s != 0).then_some(s)
            }

            async fn read_text(&self) -> handfast_desktop::Result<Option<String>> {
                Ok(self.read_snapshot().await?.text)
            }

            async fn read_snapshot(
                &self,
            ) -> handfast_desktop::Result<handfast_desktop::ClipboardSnapshot> {
                let left = self.fail_reads.load(Ordering::Acquire);
                if left > 0 {
                    self.fail_reads.store(left - 1, Ordering::Release);
                    return Err(handfast_desktop::DesktopError::Backend(
                        "OpenClipboard access denied".to_string(),
                    ));
                }
                Ok(handfast_desktop::ClipboardSnapshot {
                    text: self.text.lock().unwrap().clone(),
                    sequence: self.sequence(),
                })
            }

            async fn write_text(&self, text: &str) -> handfast_desktop::Result<()> {
                *self.text.lock().unwrap() = Some(text.to_string());
                self.seq.fetch_add(1, Ordering::AcqRel);
                Ok(())
            }
        }

        let flaky = Arc::new(OnceFailClipboard {
            text: Mutex::new(None),
            seq: AtomicU64::new(0),
            fail_reads: AtomicUsize::new(0),
        });
        let watch = handfast_desktop::DesktopChangeWatch::new();
        let desktop = Desktop::default()
            .with_clipboard(Arc::clone(&flaky) as Arc<dyn handfast_desktop::Clipboard>)
            .with_change_watch(watch.clone());

        let (link_tx, mut link_rx) = mpsc::channel(16);
        let link = LinkHandle::from_channel(peer_identity().device_id, link_tx);
        let (events_tx, _events_rx) = mpsc::channel(32);
        let session = DeviceSession::start(
            peer_identity(),
            link,
            Arc::new(handfast_plugins::registry()),
            desktop,
            events_tx,
            SessionLimits::default(),
        );

        tokio::time::sleep(Duration::from_millis(50)).await;
        while link_rx.try_recv().is_ok() {}

        // Simulate Win32 WM_CLIPBOARDUPDATE firing while OpenClipboard is locked
        // for the first read attempt: session must retry on its sub-second
        // schedule instead of waiting 60 seconds!
        *flaky.text.lock().unwrap() = Some("recovered-after-lock".to_string());
        flaky.seq.fetch_add(1, Ordering::AcqRel);
        flaky.fail_reads.store(1, Ordering::Release);
        let start = Instant::now();
        watch.notify();

        let packet = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let pkt = link_rx.recv().await.expect("link open");
                if pkt.ptype == types::CLIPBOARD {
                    break pkt;
                }
            }
        })
        .await
        .expect("clipboard retry must fire well before 60s event-driven fallback");
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "expected sub-second retry recovery, got {:?}",
            start.elapsed()
        );
        assert_eq!(
            packet
                .body
                .get("content")
                .and_then(serde_json::Value::as_str),
            Some("recovered-after-lock")
        );

        stop_session(session).await;
    }

    #[tokio::test]
    async fn inactive_change_watch_falls_back_to_responsive_polling() {
        let mock = MockDesktop::new();
        let watch = handfast_desktop::DesktopChangeWatch::with_active(false);
        let desktop = mock.desktop().with_change_watch(watch);
        let (link_tx, mut link_rx) = mpsc::channel(16);
        let link = LinkHandle::from_channel(peer_identity().device_id, link_tx);
        let (events_tx, _events_rx) = mpsc::channel(16);
        let session = DeviceSession::start(
            peer_identity(),
            link,
            Arc::new(handfast_plugins::registry()),
            desktop,
            events_tx,
            SessionLimits::default(),
        );

        tokio::time::sleep(Duration::from_millis(50)).await;
        while link_rx.try_recv().is_ok() {}

        // Mutate clipboard WITHOUT calling watch.notify(): because the watch is
        // inactive, the session must poll within ~1-2s instead of sleeping 60s.
        mock.set_clipboard(Some("polled-fallback"));

        let packet = tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                let pkt = link_rx.recv().await.expect("link open");
                if pkt.ptype == types::CLIPBOARD {
                    break pkt;
                }
            }
        })
        .await
        .expect("inactive watch must fall back to responsive polling");
        assert_eq!(
            packet
                .body
                .get("content")
                .and_then(serde_json::Value::as_str),
            Some("polled-fallback")
        );

        stop_session(session).await;
    }

    #[tokio::test]
    async fn older_queued_clipboard_cannot_overwrite_newer_overflow_clipboard() {
        let mock = MockDesktop::new();
        let (link_tx, _link_rx) = mpsc::channel(16);
        let link = LinkHandle::from_channel(peer_identity().device_id, link_tx);
        let (events_tx, mut events_rx) = mpsc::channel(64);
        let session = DeviceSession::start(
            peer_identity(),
            link,
            Arc::new(handfast_plugins::registry()),
            mock.desktop(),
            events_tx,
            SessionLimits::default(),
        );
        let handle = session.handle();

        // Queue one clipboard packet in the normal mpsc channel (seq = 1),
        // fill the remaining queue capacity with pings, then deliver a newer
        // clipboard packet that spills into the overflow slot (seq = 2).
        handle.deliver(handfast_plugins::clipboard::clipboard_packet("older-in-mpsc").expect("c1"));
        for _ in 0..(SESSION_QUEUE * 2) {
            handle.deliver(Packet::empty(types::PING).expect("ping"));
        }
        handle.deliver(
            handfast_plugins::clipboard::clipboard_packet("newer-in-overflow").expect("c2"),
        );

        let _ = wait_for_event(&mut events_rx, |event| {
            matches!(
                event,
                PluginEvent::Clipboard { text, .. } if text == "newer-in-overflow"
            )
        })
        .await;
        // Let the entire mpsc queue drain; "older-in-mpsc" must NOT overwrite
        // "newer-in-overflow".
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(mock.clipboard().as_deref(), Some("newer-in-overflow"));

        stop_session(session).await;
    }

    #[tokio::test]
    async fn continuous_inbound_traffic_does_not_starve_clipboard_retry_timer() {
        struct FailOnceWriteClipboard {
            text: Mutex<Option<String>>,
            seq: AtomicU64,
            fail_writes: AtomicUsize,
        }

        #[async_trait]
        impl handfast_desktop::Clipboard for FailOnceWriteClipboard {
            fn sequence(&self) -> Option<u64> {
                let s = self.seq.load(Ordering::Acquire);
                (s != 0).then_some(s)
            }

            async fn read_text(&self) -> handfast_desktop::Result<Option<String>> {
                Ok(self.text.lock().unwrap().clone())
            }

            async fn write_text(&self, text: &str) -> handfast_desktop::Result<()> {
                let left = self.fail_writes.load(Ordering::Acquire);
                if left > 0 {
                    self.fail_writes.store(left - 1, Ordering::Release);
                    return Err(handfast_desktop::DesktopError::Backend(
                        "OpenClipboard locked".to_string(),
                    ));
                }
                *self.text.lock().unwrap() = Some(text.to_string());
                self.seq.fetch_add(1, Ordering::AcqRel);
                Ok(())
            }
        }

        let flaky = Arc::new(FailOnceWriteClipboard {
            text: Mutex::new(None),
            seq: AtomicU64::new(0),
            fail_writes: AtomicUsize::new(1),
        });
        let desktop = Desktop::default()
            .with_clipboard(Arc::clone(&flaky) as Arc<dyn handfast_desktop::Clipboard>)
            .with_change_watch(handfast_desktop::DesktopChangeWatch::new());
        let (link_tx, _link_rx) = mpsc::channel(16);
        let link = LinkHandle::from_channel(peer_identity().device_id, link_tx);
        let (events_tx, mut events_rx) = mpsc::channel(128);
        let session = DeviceSession::start(
            peer_identity(),
            link,
            Arc::new(handfast_plugins::registry()),
            desktop,
            events_tx,
            SessionLimits::default(),
        );
        let handle = session.handle();

        // Trigger a failed inbound write (arms 150ms retry timer).
        handle.deliver(
            handfast_plugins::clipboard::clipboard_packet("retry-under-pings").expect("clip"),
        );

        // Continuously bombard the session with inbound PINGs every 20ms while
        // waiting for the 150ms retry to fire.
        let spam_handle = handle.clone();
        let spammer = tokio::spawn(async move {
            for _ in 0..40 {
                spam_handle.deliver(Packet::empty(types::PING).expect("ping"));
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        });

        let applied = tokio::time::timeout(Duration::from_secs(2), async {
            wait_for_event(&mut events_rx, |event| {
                matches!(
                    event,
                    PluginEvent::Clipboard { text, .. } if text == "retry-under-pings"
                )
            })
            .await
        })
        .await
        .expect("clipboard retry timer must not be starved by inbound packets");
        assert!(matches!(
            applied,
            PluginEvent::Clipboard { ref text, .. } if text == "retry-under-pings"
        ));
        assert_eq!(
            flaky.text.lock().unwrap().as_deref(),
            Some("retry-under-pings")
        );

        spammer.abort();
        stop_session(session).await;
    }
}
