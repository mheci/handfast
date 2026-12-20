//! Daemon composition root.
//!
//! The daemon owns the store, the local TLS identity, the TCP listener, the
//! discovery socket, the link manager, one session per paired connected device,
//! the pairing prompt and shutdown ordering. The link layer owns admission and
//! the unpaired gate; the daemon never creates a `DeviceHost` for an unpaired
//! peer.

use std::collections::{HashMap, VecDeque};
use std::error::Error;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::Parser;
use handfast_desktop::{default_incoming_dir, Desktop, DesktopOptions, Files, LocalFiles};
use handfast_net::{
    Discovery, Fingerprint, LinkEvent, LinkHandle, LinkLimits, LinkListener, LinkManager,
    LinkManagerHandle, LocalEndpoint, PairingAction, PairingSession, PayloadService,
    PeerCertificate, PendingLink, ShareEvent, TlsIdentity, TrustTable,
};
use handfast_proto::{
    DeviceId, DeviceName, DeviceType, Identity, Packet, PairingRequest, MAX_TCP_PORT, MIN_TCP_PORT,
};
use handfast_runtime::{PluginConfig, PluginConfigSpec, PluginEvent, Registry, RunCommandSpec};
use handfast_store::{Store, StoreError};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

use crate::control::{
    ControlResponse, ControlServer, DaemonCommand, DaemonConfigSnapshot, DaemonStatus,
    DeviceSummary, GuiSnapshot, IdentitySummary, PairedDevice, PairingSummary, RunCommandEntry,
    SaveConfigRequest, TransferSummary, MAX_STATUS_DEVICES,
};
use crate::default_data_dir;
use crate::identity;
use crate::limits::{ShareLimits, STALE_TEMP_AGE};
use crate::pairing::{self, PairingDecision};
use crate::redact;
use crate::session::{DaemonEvent, DeviceSession, SessionLimits, TransferSetup};

/// How often to announce this device over UDP discovery when no peer is
/// connected.
const ANNOUNCE_INTERVAL: Duration = Duration::from_secs(5);

/// Backoff after a transient UDP discovery receive error.
const DISCOVERY_ERROR_BACKOFF: Duration = Duration::from_millis(250);

/// How often discovery may rewrite a peer record.
const DISCOVERY_WRITE_INTERVAL: Duration = Duration::from_secs(60);

const DISCOVERY_WRITE_PEERS: usize = 1024;

/// The link event channel. Connection and pairing events use `send().await`, so
/// the daemon must drain this queue without stalling on a prompt or a session.
const LINK_EVENT_QUEUE: usize = 256;

/// Pending packets held for a link that is still pairing.
const PENDING_QUEUE: usize = 32;

/// The daemon event channel from sessions and pairing tasks.
const DAEMON_EVENT_QUEUE: usize = 256;

/// The local control command channel.
const COMMAND_QUEUE: usize = 16;

/// How long shutdown waits for tasks before aborting them.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// The default KDE Connect TCP port.
pub const DEFAULT_TCP_PORT: u16 = 1716;

#[derive(Debug, Parser)]
pub struct DaemonArgs {
    /// State directory. Defaults to the platform data directory.
    ///
    /// The top-level `--data-dir` option fills this; it is not a daemon flag.
    #[arg(skip)]
    pub data_dir: Option<PathBuf>,

    /// Incoming directory for received files. Defaults to the platform
    /// Downloads path.
    #[arg(long)]
    pub incoming_dir: Option<PathBuf>,

    /// TCP control port, in the KDE Connect range 1716-1764.
    #[arg(long, default_value_t = DEFAULT_TCP_PORT, value_parser = parse_tcp_port)]
    pub tcp_port: u16,

    /// UDP discovery port.
    #[arg(long, default_value_t = handfast_net::DISCOVERY_PORT)]
    pub discovery_port: u16,

    /// Write daemon diagnostics to this file. The log file rotates when it
    /// reaches the size limit.
    #[arg(long)]
    pub log_file: Option<PathBuf>,

    /// Print this device's identity packet and exit.
    #[arg(long)]
    pub print_identity: bool,

    /// Plugin settings file. Defaults to `plugins.toml` in the state directory.
    ///
    /// An absent file means every plugin runs with its safe defaults, which is
    /// to say no command is executable and nothing is forwarded.
    #[arg(long)]
    pub config_file: Option<PathBuf>,
}

impl Default for DaemonArgs {
    fn default() -> Self {
        Self {
            data_dir: None,
            incoming_dir: None,
            tcp_port: DEFAULT_TCP_PORT,
            discovery_port: handfast_net::DISCOVERY_PORT,
            log_file: None,
            print_identity: false,
            config_file: None,
        }
    }
}

/// Run the daemon until `shutdown` completes.
///
/// The caller installs the tracing subscriber.
///
/// # Errors
///
/// Fails when the state directory, store, TLS identity, listener, discovery
/// socket or control server cannot be opened, or when a startup identity check
/// fails. Every error is `Send + Sync`, so a caller may spawn this future.
pub async fn run(
    args: DaemonArgs,
    shutdown: impl std::future::Future<Output = ()>,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let started_at = Instant::now();
    let data_dir = args.data_dir.unwrap_or_else(default_data_dir);
    identity::ensure_owned_state_path(&data_dir)?;
    std::fs::create_dir_all(&data_dir)?;
    identity::secure_state_dir(&data_dir)?;
    let state_path = data_dir.join("state.db");
    identity::ensure_owned_state_path(&state_path)?;
    let (store, compacted) =
        Store::open_with_auto_compact(&state_path, handfast_store::AUTO_COMPACT_THRESHOLD_BYTES)?;
    if compacted {
        tracing::info!(
            path = %state_path.display(),
            threshold_bytes = handfast_store::AUTO_COMPACT_THRESHOLD_BYTES,
            "compacted oversized state database on startup"
        );
    }
    let store = Arc::new(store);
    identity::secure_state_file(&state_path)?;
    identity::ensure_owned_state_path(&state_path)?;
    let device_id = identity::load_or_create_device_id(&store)?;

    let config_path = args
        .config_file
        .clone()
        .unwrap_or_else(|| data_dir.join("plugins.toml"));
    let log_file = args
        .log_file
        .clone()
        .unwrap_or_else(|| data_dir.join("handfast.log"));
    let plugin_config = Arc::new(load_plugin_config(&config_path)?);

    let desktop = Desktop::default();
    let registry = Arc::new(handfast_plugins::registry());
    let capabilities = registry.capabilities(&desktop)?;
    let persisted_name = store
        .setting("device_name")?
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let name = persisted_name.unwrap_or_else(device_name);

    if args.print_identity {
        let identity = Identity::new(
            device_id,
            DeviceName::new(&name),
            DeviceType::Desktop,
            capabilities,
            Some(args.tcp_port),
        );
        println!("{}", serde_json::to_string_pretty(&identity.to_packet()?)?);
        return Ok(());
    }

    // The listener is bound before discovery announces, so the announced port
    // is always one this process owns.
    let tls = Arc::new(identity::load_or_generate_tls_identity(&store, &device_id)?);
    let fingerprint = tls.fingerprint().to_hex();
    tracing::info!(fingerprint = %fingerprint, "TLS identity loaded");
    let listener = LinkListener::bind_in_range(args.tcp_port, Arc::clone(&tls)).await?;
    let tcp_port = listener.local_addr()?.port();
    if !(MIN_TCP_PORT..=MAX_TCP_PORT).contains(&tcp_port) {
        return Err(format!(
            "TCP listener bound outside {MIN_TCP_PORT}-{MAX_TCP_PORT}: {tcp_port}"
        )
        .into());
    }
    tracing::info!(tcp_port, "TCP listener bound");

    // The share path is composed before the identity is built, so the running
    // daemon advertises share. The print branch above keeps the default desktop
    // and creates nothing on disk.
    let limits = ShareLimits::default();
    let persisted_incoming = store
        .setting("incoming_dir")?
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from);
    let incoming_dir = args
        .incoming_dir
        .or(persisted_incoming)
        .unwrap_or_else(default_incoming_dir);
    let files = Arc::new(LocalFiles::new(&incoming_dir, limits.files())?);
    let swept = files.sweep_stale(STALE_TEMP_AGE).await?;
    tracing::info!(
        removed = swept.removed,
        dir = %incoming_dir.display(),
        "incoming directory ready"
    );
    let headless_desktop = std::env::var_os("HANDFAST_HEADLESS_DESKTOP")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let desktop = if headless_desktop {
        Desktop {
            files: Some(Arc::clone(&files) as Arc<dyn Files>),
            ..Desktop::default()
        }
    } else {
        Desktop::detect(DesktopOptions {
            files: Some(Arc::clone(&files) as Arc<dyn Files>),
            contacts_dir: plugin_config.contacts_directory(),
            telephony_enabled: plugin_config.mmtelephony_enabled(),
        })
    };
    let capabilities = registry.capabilities(&desktop)?;
    tracing::info!(
        capabilities = ?desktop.capabilities(),
        "desktop backends installed"
    );

    // One TLS identity serves the control links and the payload connections.
    let payloads = Arc::new(PayloadService::new(Arc::clone(&tls), limits.payloads()));

    let identity = Identity::new(
        device_id,
        DeviceName::new(&name),
        DeviceType::Desktop,
        capabilities,
        Some(tcp_port),
    );
    let identity_summary = IdentitySummary {
        device_id: identity.device_id.clone(),
        device_name: identity.device_name.as_str().to_string(),
        device_type: identity.device_type.as_str().to_string(),
        fingerprint,
        tcp_port: identity.tcp_port.unwrap_or(tcp_port),
    };
    let local = Arc::new(LocalEndpoint::new(Arc::clone(&tls), identity.clone())?);

    let mut trust = TrustTable::default();
    for (id, pin) in store.trust_table()? {
        trust.set(DeviceId::new(id)?, Fingerprint::from_bytes(pin));
    }
    let (link_tx, mut link_rx) = mpsc::channel(LINK_EVENT_QUEUE);
    let (share_tx, mut share_rx) = mpsc::channel(limits.share_event_queue);
    let (links, manager_task) = LinkManager::start(
        listener,
        local,
        trust,
        LinkLimits::default(),
        link_tx,
        share_tx,
    );

    let local_device_id = identity.device_id.clone();
    let discovery = Discovery::bind(identity, args.discovery_port, tcp_port).await?;
    let discovery_addr = discovery.local_addr()?;
    tracing::info!(address = %discovery_addr, "discovery listening");

    let (daemon_tx, mut daemon_rx) = mpsc::channel(DAEMON_EVENT_QUEUE);
    let (prompt_tx, prompt_task) =
        pairing::spawn(Arc::clone(&store), links.clone(), daemon_tx.clone());
    let (discovery_stop, mut discovery_stop_rx) = watch::channel(false);
    let (active_links_tx, mut active_links_rx) = watch::channel(false);
    let discovery_store = Arc::clone(&store);
    let discovery_links = links.clone();
    let discovery_task = tokio::spawn(async move {
        let mut announce = tokio::time::interval(ANNOUNCE_INTERVAL);
        announce.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut writes = DiscoveryWrites::default();
        loop {
            let links_active = *active_links_rx.borrow();
            tokio::select! {
                _ = announce.tick(), if !links_active => {
                    if should_announce(&discovery_links) {
                        if let Err(error) = discovery.announce_broadcast().await {
                            tracing::warn!(%error, "discovery announcement failed");
                        }
                    }
                }
                changed = active_links_rx.changed() => {
                    if changed.is_ok() && !*active_links_rx.borrow() {
                        // Last peer disconnected: resume announcing promptly.
                        announce.reset_immediately();
                    }
                }
                received = discovery.recv() => {
                    let (address, announcement) = match received {
                        Ok(received) => received,
                        Err(error) => {
                            // Transient UDP errors (including Windows
                            // WSAECONNRESET 10054 from ICMP Port Unreachable)
                            // must never permanently kill discovery.
                            tracing::warn!(%error, "discovery socket error; retrying");
                            tokio::time::sleep(DISCOVERY_ERROR_BACKOFF).await;
                            continue;
                        }
                    };
                    if announcement.device_id == local_device_id {
                        continue;
                    }
                    tracing::debug!(
                        %address,
                        device_id = %announcement.device_id,
                        tcp_port = announcement.tcp_port,
                        "discovered device"
                    );
                    discovery_links.consider_peer(
                        announcement.device_id.clone(),
                        SocketAddr::new(address.ip(), announcement.tcp_port),
                    );
                    let now = Instant::now();
                    if !writes.should_write(&announcement.device_id, now) {
                        continue;
                    }
                    let id = announcement.device_id.as_str().to_string();
                    let name = announcement.device_name.as_str().to_string();
                    let device_type = announcement.device_type.as_str().to_string();
                    let last_seen = unix_now();
                    if let Err(error) = Arc::clone(&discovery_store)
                        .run_blocking(move |store| {
                            store.record_discovery(&id, &name, &device_type, last_seen)
                        })
                        .await
                    {
                        tracing::warn!(%error, "failed to persist discovered device");
                    } else {
                        writes.record_written(&announcement.device_id, now);
                    }
                }
                changed = discovery_stop_rx.changed() => {
                    if changed.is_err() || *discovery_stop_rx.borrow() {
                        break;
                    }
                }
            }
        }
    });

    let (command_tx, mut command_rx) = mpsc::channel(COMMAND_QUEUE);
    let control = ControlServer::start(&data_dir, command_tx).await?;

    let (shutdown_tx, mut shutdown_rx) = oneshot::channel();
    let mut daemon = Daemon {
        store,
        tls,
        registry,
        plugin_config,
        desktop,
        links,
        payloads,
        limits,
        events: daemon_tx,
        peers: PeerRegistry::default(),
        prompt_tx,
        prompt_task,
        started_at,
        identity: identity_summary,
        incoming_dir: incoming_dir.clone(),
        config_file: config_path,
        log_file,
        connected: HashMap::new(),
        transfers: HashMap::new(),
        gui_cache: DaemonGuiCache::default(),
        active_links: Some(active_links_tx),
        shutdown: Some(shutdown_tx),
    };

    tokio::pin!(shutdown);
    let mut command_open = true;
    loop {
        // Link events are handled before share events so a Connected event
        // creates the session before a share packet for the same link arrives.
        tokio::select! {
            biased;
            _ = &mut shutdown => {
                tracing::info!("shutting down");
                break;
            }
            _ = &mut shutdown_rx => {
                tracing::info!("shutting down on a control request");
                break;
            }
            event = link_rx.recv() => {
                match event {
                    Some(event) => daemon.handle_link_event(event).await,
                    None => {
                        tracing::warn!("link manager stopped");
                        break;
                    }
                }
            }
            event = share_rx.recv() => {
                match event {
                    Some(event) => daemon.handle_share(event).await,
                    None => {
                        tracing::warn!("share channel stopped");
                        break;
                    }
                }
            }
            event = daemon_rx.recv() => {
                match event {
                    Some(event) => daemon.handle_daemon_event(event).await,
                    None => break,
                }
            }
            command = command_rx.recv(), if command_open => {
                match command {
                    Some(command) => daemon.handle_command(command).await,
                    None => {
                        tracing::warn!("control command channel stopped");
                        command_open = false;
                    }
                }
            }
        }
    }

    // Dropping the receivers before shutdown keeps a full event queue from
    // stalling the manager while it closes links. The control server stops
    // accepting before sessions stop, so no command starts mid-shutdown.
    drop(share_rx);
    drop(command_rx);
    drop(link_rx);
    drop(daemon_rx);
    control.shutdown().await;
    daemon
        .shutdown(discovery_stop, discovery_task, manager_task)
        .await;
    Ok(())
}

/// Load plugin settings, treating an absent file as an empty config.
///
/// A file that exists but cannot be parsed is a hard error: silently falling
/// back to "no commands allowed" would look identical to a typo'd allowlist
/// and would be very hard to notice.
fn load_plugin_config(path: &Path) -> Result<PluginConfig, Box<dyn Error + Send + Sync>> {
    match PluginConfig::load(path) {
        Ok(config) => {
            let sections: Vec<&str> = config.sections().collect();
            tracing::info!(path = %path.display(), sections = ?sections, "plugin config loaded");
            Ok(config)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            tracing::info!(
                path = %path.display(),
                "no plugin config; plugins run with their safe defaults"
            );
            Ok(PluginConfig::new())
        }
        Err(error) => Err(format!("plugin config {}: {error}", path.display()).into()),
    }
}

struct CachedPluginConfigFields {
    run_commands: Vec<RunCommandEntry>,
    send_notifications_apps: Vec<String>,
    contacts_directory: Option<PathBuf>,
    mmtelephony_enabled: bool,
}

impl CachedPluginConfigFields {
    fn from_config(config: &PluginConfig) -> Self {
        Self {
            run_commands: config
                .run_commands()
                .into_iter()
                .map(|spec| RunCommandEntry {
                    key: spec.key,
                    name: spec.name,
                    command: spec.command,
                })
                .collect(),
            send_notifications_apps: config.send_notifications_apps(),
            contacts_directory: config.contacts_directory(),
            mmtelephony_enabled: config.mmtelephony_enabled(),
        }
    }
}

/// Monotonic revision + lazily populated in-memory cache for `GuiSnapshot` and
/// `GuiSnapshotIfChanged`, eliminating steady-state `redb` read transactions,
/// roster rebuilding, and 30 KB JSON serialization when idle.
struct DaemonGuiCache {
    state_revision: u64,
    last_session_rev_sum: u64,
    store_snapshot: Option<handfast_store::GuiStateSnapshot>,
    roster_plugins: Option<Vec<handfast_runtime::PluginSlotStatus>>,
    plugin_config_fields: Option<CachedPluginConfigFields>,
}

impl Default for DaemonGuiCache {
    fn default() -> Self {
        Self {
            state_revision: 1,
            last_session_rev_sum: 0,
            store_snapshot: None,
            roster_plugins: None,
            plugin_config_fields: None,
        }
    }
}

impl DaemonGuiCache {
    fn bump(&mut self) {
        self.state_revision = self.state_revision.wrapping_add(1).max(1);
    }

    fn invalidate_store(&mut self) {
        self.store_snapshot = None;
        self.bump();
    }

    fn invalidate_config(&mut self) {
        self.store_snapshot = None;
        self.roster_plugins = None;
        self.plugin_config_fields = None;
        self.bump();
    }

    fn effective_revision(&mut self, session_rev_sum: u64) -> u64 {
        if session_rev_sum != self.last_session_rev_sum {
            self.last_session_rev_sum = session_rev_sum;
            self.bump();
        }
        self.state_revision
    }
}

struct Daemon {
    store: Arc<Store>,
    tls: Arc<TlsIdentity>,
    registry: Arc<Registry>,
    /// Host-wide plugin settings, shared by every session.
    plugin_config: Arc<PluginConfig>,
    desktop: Desktop,
    links: LinkManagerHandle,
    payloads: Arc<PayloadService>,
    limits: ShareLimits,
    events: mpsc::Sender<DaemonEvent>,
    peers: PeerRegistry,
    prompt_tx: mpsc::Sender<pairing::PromptRequest>,
    prompt_task: JoinHandle<()>,
    started_at: Instant,
    identity: IdentitySummary,
    incoming_dir: PathBuf,
    config_file: PathBuf,
    log_file: PathBuf,
    connected: HashMap<DeviceId, DeviceSummary>,
    transfers: HashMap<(DeviceId, u64), TransferSummary>,
    gui_cache: DaemonGuiCache,
    active_links: Option<watch::Sender<bool>>,
    shutdown: Option<oneshot::Sender<()>>,
}

struct PendingPrompt {
    token: u64,
    summary: PairingSummary,
    cancel: oneshot::Sender<()>,
    /// Taken by the first decision, so a second command cannot answer twice.
    decision: Option<oneshot::Sender<PairingDecision>>,
}

enum PeerLinkState {
    /// Authenticated unpaired link waiting for pairing approval.
    Pending(Box<PendingLink>),
    /// Authenticated paired link with an active device session.
    Paired {
        session: DeviceSession,
        link: LinkHandle,
    },
}

struct PeerSlot {
    link_state: Option<PeerLinkState>,
    pairing: PairingSession,
    prompt: Option<PendingPrompt>,
}

impl PeerSlot {
    fn new(paired: bool) -> Self {
        Self {
            link_state: None,
            pairing: PairingSession::with_paired(paired),
            prompt: None,
        }
    }

    fn is_empty(&self) -> bool {
        self.link_state.is_none() && self.prompt.is_none()
    }
}

/// Cohesive per-peer lifecycle table owning active sessions, pending unpaired
/// links, protocol pairing state machines, and open pairing prompts.
#[derive(Default)]
struct PeerRegistry {
    slots: HashMap<DeviceId, PeerSlot>,
    next_prompt: u64,
}

impl PeerRegistry {
    fn stop_session(&mut self, device_id: &DeviceId, reason: &str) {
        if let Some(slot) = self.slots.get_mut(device_id) {
            if matches!(slot.link_state, Some(PeerLinkState::Paired { .. })) {
                if let Some(PeerLinkState::Paired { session, .. }) = slot.link_state.take() {
                    session.handle().stop(reason.to_string());
                }
            }
        }
    }

    fn install_paired(
        &mut self,
        device_id: DeviceId,
        session: DeviceSession,
        link: LinkHandle,
        queued: VecDeque<Packet>,
    ) {
        self.stop_session(&device_id, "replaced");
        for packet in queued {
            session.deliver(packet);
        }
        let slot = self
            .slots
            .entry(device_id)
            .or_insert_with(|| PeerSlot::new(true));
        slot.pairing = PairingSession::with_paired(true);
        slot.link_state = Some(PeerLinkState::Paired { session, link });
    }

    fn install_pending(&mut self, pending: PendingLink) {
        let device_id = pending.peer.device_id.clone();
        self.stop_session(&device_id, "replaced");
        let slot = self
            .slots
            .entry(device_id)
            .or_insert_with(|| PeerSlot::new(false));
        slot.pairing = PairingSession::with_paired(false);
        slot.link_state = Some(PeerLinkState::Pending(Box::new(pending)));
    }

    fn pending(&self, device_id: &DeviceId) -> Option<&PendingLink> {
        match self.slots.get(device_id)?.link_state.as_ref()? {
            PeerLinkState::Pending(pending) => Some(pending),
            PeerLinkState::Paired { .. } => None,
        }
    }

    fn take_pending(&mut self, device_id: &DeviceId) -> Option<PendingLink> {
        let slot = self.slots.get_mut(device_id)?;
        if matches!(slot.link_state, Some(PeerLinkState::Pending(_))) {
            let Some(PeerLinkState::Pending(pending)) = slot.link_state.take() else {
                unreachable!();
            };
            Some(*pending)
        } else {
            None
        }
    }

    fn reset_unpaired(&mut self, device_id: DeviceId) {
        let slot = self
            .slots
            .entry(device_id)
            .or_insert_with(|| PeerSlot::new(false));
        slot.pairing = PairingSession::with_paired(false);
    }

    fn session(&self, device_id: &DeviceId) -> Option<&DeviceSession> {
        match self.slots.get(device_id)?.link_state.as_ref()? {
            PeerLinkState::Paired { session, .. } => Some(session),
            PeerLinkState::Pending(_) => None,
        }
    }

    fn has_session(&self, device_id: &DeviceId) -> bool {
        self.session(device_id).is_some()
    }

    fn has_sessions(&self) -> bool {
        self.slots
            .values()
            .any(|slot| matches!(slot.link_state, Some(PeerLinkState::Paired { .. })))
    }

    fn sorted_session_ids(&self) -> Vec<DeviceId> {
        let mut ids: Vec<DeviceId> = self
            .slots
            .iter()
            .filter(|(_, slot)| matches!(slot.link_state, Some(PeerLinkState::Paired { .. })))
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        ids
    }

    fn session_telemetry_revision_sum(&self) -> u64 {
        self.slots
            .values()
            .filter_map(|slot| match slot.link_state.as_ref() {
                Some(PeerLinkState::Paired { session, .. }) => {
                    Some(session.handle().telemetry_revision())
                }
                _ => None,
            })
            .fold(0u64, u64::wrapping_add)
    }

    fn active_link(&self, device_id: &DeviceId) -> Option<LinkHandle> {
        match self.slots.get(device_id)?.link_state.as_ref()? {
            PeerLinkState::Paired { link, .. } => Some(link.clone()),
            PeerLinkState::Pending(pending) => Some(pending.link.clone()),
        }
    }

    fn pairing_mut(&mut self, device_id: &DeviceId, default_paired: bool) -> &mut PairingSession {
        &mut self
            .slots
            .entry(device_id.clone())
            .or_insert_with(|| PeerSlot::new(default_paired))
            .pairing
    }

    fn reject_pairing_if_present(&mut self, device_id: &DeviceId) {
        if let Some(slot) = self.slots.get_mut(device_id) {
            let _ = slot.pairing.reject();
        }
    }

    fn queue_pending(&mut self, device_id: &DeviceId, packet: Packet) -> bool {
        let Some(slot) = self.slots.get_mut(device_id) else {
            return false;
        };
        let Some(PeerLinkState::Pending(link)) = slot.link_state.as_mut() else {
            return false;
        };
        if link.queued.len() < PENDING_QUEUE {
            link.queued.push_back(packet);
        } else {
            tracing::debug!(%device_id, "dropping a packet for a full pending queue");
        }
        true
    }

    fn deliver_or_queue(&mut self, device_id: &DeviceId, packet: Packet) -> bool {
        if let Some(session) = self.session(device_id) {
            session.deliver(packet);
            true
        } else {
            self.queue_pending(device_id, packet)
        }
    }

    fn has_prompt(&self, device_id: &DeviceId) -> bool {
        self.slots
            .get(device_id)
            .is_some_and(|slot| slot.prompt.is_some())
    }

    fn open_prompt(
        &mut self,
        device_id: DeviceId,
        summary: PairingSummary,
    ) -> (
        u64,
        oneshot::Receiver<()>,
        oneshot::Receiver<PairingDecision>,
    ) {
        let token = self.next_prompt;
        self.next_prompt = self.next_prompt.wrapping_add(1);
        let (cancel, cancel_rx) = oneshot::channel();
        let (decision, decision_rx) = oneshot::channel();
        let slot = self
            .slots
            .entry(device_id)
            .or_insert_with(|| PeerSlot::new(false));
        slot.prompt = Some(PendingPrompt {
            token,
            summary,
            cancel,
            decision: Some(decision),
        });
        (token, cancel_rx, decision_rx)
    }

    fn cancel_prompt(&mut self, device_id: &DeviceId) {
        let remove_slot = if let Some(slot) = self.slots.get_mut(device_id) {
            if let Some(prompt) = slot.prompt.take() {
                let _ = prompt.cancel.send(());
            }
            slot.is_empty()
        } else {
            false
        };
        if remove_slot {
            self.slots.remove(device_id);
        }
    }

    fn take_prompt(&mut self, device_id: &DeviceId, token: u64) -> bool {
        let Some(slot) = self.slots.get_mut(device_id) else {
            return false;
        };
        let Some(prompt) = slot.prompt.as_ref() else {
            return false;
        };
        if prompt.token != token {
            tracing::debug!(%device_id, "ignoring a stale pairing outcome");
            return false;
        }
        slot.prompt = None;
        if slot.is_empty() {
            self.slots.remove(device_id);
        }
        true
    }

    fn decide_prompt(
        &mut self,
        device_id: &DeviceId,
        accept: bool,
        fingerprint: &str,
    ) -> ControlResponse {
        let Some(prompt) = self
            .slots
            .get_mut(device_id)
            .and_then(|slot| slot.prompt.as_mut())
        else {
            return ControlResponse::Err {
                message: format!("no pairing request from {device_id}"),
            };
        };
        if prompt.summary.fingerprint != fingerprint {
            return ControlResponse::Err {
                message: "the pairing request changed; refresh and decide again".to_string(),
            };
        }
        let Some(decision_tx) = prompt.decision.take() else {
            return ControlResponse::Err {
                message: format!("the pairing request from {device_id} is already answered"),
            };
        };
        let decision = if accept {
            PairingDecision::Accept
        } else {
            PairingDecision::Reject
        };
        let Ok(()) = decision_tx.send(decision) else {
            return ControlResponse::Err {
                message: format!("the pairing request from {device_id} is no longer open"),
            };
        };
        ControlResponse::Decided
    }

    fn pending_pairings(&self) -> Vec<PairingSummary> {
        let mut list: Vec<PairingSummary> = self
            .slots
            .values()
            .filter_map(|slot| slot.prompt.as_ref().map(|prompt| prompt.summary.clone()))
            .collect();
        list.sort_by(|left, right| left.device_id.as_str().cmp(right.device_id.as_str()));
        list
    }

    fn remove_peer(&mut self, device_id: &DeviceId, reason: &str) {
        if let Some(slot) = self.slots.remove(device_id) {
            if let Some(PeerLinkState::Paired { session, .. }) = slot.link_state {
                session.handle().stop(reason.to_string());
            }
            if let Some(prompt) = slot.prompt {
                let _ = prompt.cancel.send(());
            }
        }
    }

    fn shutdown_all(self) -> Vec<JoinHandle<()>> {
        let mut session_tasks = Vec::new();
        for (_, slot) in self.slots {
            if let Some(PeerLinkState::Paired { session, .. }) = slot.link_state {
                session.handle().stop("daemon shutting down".to_string());
                session_tasks.push(session.into_task());
            }
            if let Some(prompt) = slot.prompt {
                let _ = prompt.cancel.send(());
            }
        }
        session_tasks
    }

    #[cfg(test)]
    fn has_pending(&self, device_id: &DeviceId) -> bool {
        self.pending(device_id).is_some()
    }

    #[cfg(test)]
    fn has_any_prompts(&self) -> bool {
        self.slots.values().any(|slot| slot.prompt.is_some())
    }

    #[cfg(test)]
    fn prompt_summary(&self, device_id: &DeviceId) -> Option<&PairingSummary> {
        self.slots
            .get(device_id)
            .and_then(|slot| slot.prompt.as_ref())
            .map(|prompt| &prompt.summary)
    }

    #[cfg(test)]
    fn insert_prompt_for_test(&mut self, device_id: DeviceId, prompt: PendingPrompt) {
        let slot = self
            .slots
            .entry(device_id)
            .or_insert_with(|| PeerSlot::new(false));
        slot.prompt = Some(prompt);
    }

    #[cfg(test)]
    fn take_session_for_test(&mut self, device_id: &DeviceId) -> Option<DeviceSession> {
        let slot = self.slots.get_mut(device_id)?;
        if matches!(slot.link_state, Some(PeerLinkState::Paired { .. })) {
            let Some(PeerLinkState::Paired { session, .. }) = slot.link_state.take() else {
                unreachable!();
            };
            if slot.is_empty() {
                self.slots.remove(device_id);
            }
            Some(session)
        } else {
            None
        }
    }
}

impl Daemon {
    /// Load effective plugin enable/disable overrides (per-device override >
    /// global default) from the store in one single read transaction.
    async fn load_plugin_overrides(&self, device_id: &DeviceId) -> Vec<(&'static str, bool)> {
        let names: Vec<&'static str> = self.registry.metas().map(|meta| meta.name).collect();
        let id = device_id.as_str().to_string();
        match Arc::clone(&self.store)
            .run_blocking(move |store| store.effective_plugin_overrides(&id, &names))
            .await
        {
            Ok(overrides) => overrides,
            Err(error) => {
                tracing::warn!(%error, %device_id, "failed to load per-device plugin state");
                Vec::new()
            }
        }
    }

    fn sync_active_links_signal(&self) {
        if let Some(tx) = &self.active_links {
            let has_links = !self.connected.is_empty();
            if *tx.borrow() != has_links {
                let _ = tx.send(has_links);
            }
        }
    }

    /// Start a session with the transfer runner when the desktop has a Files
    /// adapter, and without one otherwise.
    async fn start_session(
        &self,
        peer: Identity,
        link: LinkHandle,
        remote_addr: SocketAddr,
        certificate: PeerCertificate,
    ) -> DeviceSession {
        let plugin_overrides = self.load_plugin_overrides(&peer.device_id).await;
        let session_limits = SessionLimits {
            delivery_timeout: self.limits.share_delivery_timeout,
            max_queued_receives: self.limits.max_queued_receives,
        };
        if self.desktop.files.is_some() {
            DeviceSession::start_with_transfers_config_and_overrides(
                peer,
                link,
                Arc::clone(&self.registry),
                self.desktop.clone(),
                self.events.clone(),
                TransferSetup {
                    remote_addr,
                    certificate,
                    payloads: Arc::clone(&self.payloads),
                    limits: session_limits,
                },
                Arc::clone(&self.plugin_config),
                plugin_overrides,
            )
        } else {
            DeviceSession::start_with_config_and_overrides(
                peer,
                link,
                Arc::clone(&self.registry),
                self.desktop.clone(),
                self.events.clone(),
                session_limits,
                Arc::clone(&self.plugin_config),
                plugin_overrides,
            )
        }
    }

    async fn handle_link_event(&mut self, event: LinkEvent) {
        match event {
            LinkEvent::Connected {
                peer,
                certificate,
                remote_addr,
                link,
                paired,
            } => {
                let device_id = peer.device_id.clone();
                let id = device_id.as_str().to_string();
                let name = peer.device_name.as_str().to_string();
                let device_type = peer.device_type.as_str().to_string();
                self.connected.insert(
                    device_id.clone(),
                    DeviceSummary {
                        device_id: device_id.clone(),
                        device_name: name.clone(),
                        device_type: device_type.clone(),
                        connected: true,
                    },
                );
                if let Err(error) = Arc::clone(&self.store)
                    .run_blocking(move |store| {
                        store.record_authenticated_identity(&id, &name, &device_type)
                    })
                    .await
                {
                    tracing::warn!(
                        %error,
                        %device_id,
                        "failed to persist authenticated identity"
                    );
                }

                if paired {
                    let _ = self.peers.take_pending(&device_id);
                    self.peers.stop_session(&device_id, "replaced");
                    let session_link = link.clone();
                    let session = self
                        .start_session(peer, link, remote_addr, certificate)
                        .await;
                    tracing::info!(%device_id, %remote_addr, "paired link connected");
                    self.peers
                        .install_paired(device_id, session, session_link, VecDeque::new());
                } else {
                    self.peers.install_pending(PendingLink {
                        peer,
                        certificate,
                        remote_addr,
                        link,
                        queued: VecDeque::new(),
                    });
                    tracing::info!(
                        %device_id,
                        %remote_addr,
                        "unpaired link authenticated; waiting for a pairing request"
                    );
                }
                self.gui_cache.invalidate_store();
                self.sync_active_links_signal();
            }
            LinkEvent::Packet { device_id, packet } => {
                if !self.peers.deliver_or_queue(&device_id, packet) {
                    tracing::debug!(%device_id, "packet for an unknown device");
                }
            }
            LinkEvent::PairingRequest {
                peer,
                request,
                link,
                paired,
                ..
            } => {
                self.handle_pairing_request(peer, request, link, paired)
                    .await;
            }
            LinkEvent::Disconnected { device_id, reason } => {
                self.connected.remove(&device_id);
                // A mid-transfer disconnect aborts the session without a
                // ShareFailed, so the row would otherwise stay forever.
                self.transfers.retain(|(id, _), _| id != &device_id);
                self.peers.remove_peer(&device_id, &reason);
                self.gui_cache.bump();
                self.sync_active_links_signal();
                tracing::info!(%device_id, %reason, "device link closed");
            }
        }
    }

    async fn handle_pairing_request(
        &mut self,
        peer: Identity,
        request: PairingRequest,
        link: handfast_net::LinkHandle,
        paired: bool,
    ) {
        let device_id = peer.device_id.clone();
        let protocol_version = peer.protocol_version;
        if paired {
            let outcome = self
                .peers
                .pairing_mut(&device_id, true)
                .handle_for_version(&request, protocol_version);
            match outcome {
                Ok(Some(PairingAction::Rejected)) => {
                    if let Ok(packet) = PairingRequest::unpair().to_packet() {
                        if let Err(error) = link.send(packet).await {
                            tracing::debug!(%error, %device_id, "failed to send the unpair acknowledgement");
                        }
                    }
                    self.unpair(device_id).await;
                }
                Ok(_) => {
                    tracing::debug!(%device_id, "ignoring a pairing request from a paired device");
                }
                Err(error) => {
                    tracing::warn!(%error, %device_id, "ignoring invalid pairing packet from paired device");
                }
            }
            return;
        }

        let Some(pending_ref) = self.peers.pending(&device_id) else {
            tracing::warn!(%device_id, "pairing request without a pending link");
            return;
        };
        let peer_cert = pending_ref.certificate.clone();
        let pending_peer = pending_ref.peer.clone();
        let pending_link = pending_ref.link.clone();

        let (action, verification_key) = {
            let pairing_session = self.peers.pairing_mut(&device_id, false);
            match pairing_session.handle_for_version(&request, protocol_version) {
                Ok(action) => {
                    let key = matches!(action, Some(PairingAction::RequestReceived))
                        .then(|| pairing_session.verification_key(&self.tls, &peer_cert))
                        .flatten();
                    (action, key)
                }
                Err(error) => {
                    tracing::warn!(%error, %device_id, "rejecting invalid pairing packet");
                    let _ = pairing_session.reject();
                    self.peers.cancel_prompt(&device_id);
                    self.gui_cache.bump();
                    if let Ok(packet) = PairingRequest::reject().to_packet() {
                        let _ = pending_link.send(packet).await;
                    }
                    return;
                }
            }
        };

        match action {
            None => {}
            Some(PairingAction::Rejected) => {
                // Incoming `pair: false` must never open a pairing prompt.
                self.peers.cancel_prompt(&device_id);
                self.gui_cache.bump();
                tracing::info!(%device_id, "peer rejected or cancelled pairing");
            }
            Some(PairingAction::Accepted) => {
                self.complete_outbound_pairing(device_id).await;
            }
            Some(PairingAction::RequestReceived) => {
                if self.peers.has_prompt(&device_id) {
                    tracing::debug!(%device_id, "pairing prompt already open");
                    return;
                }
                let summary = PairingSummary {
                    device_id: device_id.clone(),
                    device_name: pending_peer.device_name.as_str().to_string(),
                    fingerprint: peer_cert.fingerprint().to_hex(),
                    verification_key: verification_key.clone(),
                };
                let (token, cancel_rx, decision_rx) =
                    self.peers.open_prompt(device_id.clone(), summary);
                self.gui_cache.bump();
                if let Err(error) = self.prompt_tx.try_send(pairing::PromptRequest {
                    peer: pending_peer,
                    certificate: peer_cert,
                    verification_key,
                    link: pending_link,
                    token,
                    cancel: cancel_rx,
                    decision: decision_rx,
                }) {
                    self.peers.cancel_prompt(&device_id);
                    self.gui_cache.bump();
                    tracing::warn!(?error, %device_id, "pairing prompt queue is full");
                }
            }
        }
    }

    /// Pin a peer that accepted our outbound pairing request and promote its
    /// pending link into an active device session.
    async fn complete_outbound_pairing(&mut self, device_id: DeviceId) {
        self.peers.cancel_prompt(&device_id);
        let Some(pending) = self.peers.take_pending(&device_id) else {
            tracing::warn!(%device_id, "peer accepted pairing without a pending link");
            return;
        };
        let pin = pending.certificate.fingerprint();
        if pairing::pin_peer(&self.store, &self.links, &device_id, pin)
            .await
            .is_err()
        {
            if let Ok(packet) = PairingRequest::reject().to_packet() {
                let _ = pending.link.send(packet).await;
            }
            self.peers.reset_unpaired(device_id);
            self.gui_cache.bump();
            return;
        }
        self.peers.stop_session(&device_id, "replaced");
        let session_link = pending.link.clone();
        let queued = pending.queued;
        let session = self
            .start_session(
                pending.peer,
                pending.link,
                pending.remote_addr,
                pending.certificate,
            )
            .await;
        self.peers
            .install_paired(device_id.clone(), session, session_link, queued);
        self.gui_cache.invalidate_store();
        tracing::info!(%device_id, "outbound pairing accepted");
    }

    async fn unpair(&mut self, device_id: DeviceId) {
        pairing::unpin_peer(&self.store, &self.links, &device_id).await;
        self.peers.remove_peer(&device_id, "unpaired");
        self.gui_cache.invalidate_store();
    }

    async fn handle_daemon_event(&mut self, event: DaemonEvent) {
        match event {
            DaemonEvent::PluginEvents { device_id, events } => {
                self.record_transfers(&device_id, &events);
                redact::log_plugin_events(&device_id, &events);
            }
            DaemonEvent::PairingAccepted { device_id, token } => {
                if !self.peers.take_prompt(&device_id, token) {
                    return;
                }
                let Some(pending) = self.peers.take_pending(&device_id) else {
                    tracing::warn!(%device_id, "pairing accepted without a pending link");
                    return;
                };
                self.peers.stop_session(&device_id, "replaced");
                let session_link = pending.link.clone();
                let queued = pending.queued;
                let session = self
                    .start_session(
                        pending.peer,
                        pending.link,
                        pending.remote_addr,
                        pending.certificate,
                    )
                    .await;
                self.peers
                    .install_paired(device_id.clone(), session, session_link, queued);
                self.gui_cache.invalidate_store();
                tracing::info!(%device_id, "pairing accepted");
            }
            DaemonEvent::PairingRejected { device_id, token } => {
                if self.peers.take_prompt(&device_id, token) {
                    self.peers.reject_pairing_if_present(&device_id);
                    self.gui_cache.bump();
                    tracing::info!(%device_id, "pairing rejected");
                }
            }
            DaemonEvent::TransferStarted {
                device_id,
                transfer_id,
                filename,
                direction,
                total,
            } => {
                let entry = self
                    .transfers
                    .entry((device_id.clone(), transfer_id))
                    .or_insert_with(|| TransferSummary {
                        device_id,
                        transfer_id,
                        bytes: 0,
                        total,
                        filename: None,
                        direction: None,
                    });
                if filename.is_some() {
                    entry.filename = filename;
                }
                entry.direction = Some(direction.to_string());
                if entry.total.is_none() {
                    entry.total = total;
                }
                self.gui_cache.bump();
            }
            DaemonEvent::TransferFinished {
                device_id,
                transfer_id,
            } => {
                if self.transfers.remove(&(device_id, transfer_id)).is_some() {
                    self.gui_cache.bump();
                }
            }
        }
    }

    /// Route one reliable share packet to its session.
    ///
    /// A share packet is either queued for the plugin or the link closes with
    /// an observable failure. A session that cannot take the packet is stopped
    /// and removed, and a `ShareFailed` with id 0 is emitted. A share for a
    /// link that is still pairing waits on the pending link and is delivered
    /// when `PairingAccepted` creates the session.
    async fn handle_share(&mut self, event: ShareEvent) {
        let ShareEvent { device_id, packet } = event;
        let handle = self.peers.session(&device_id).map(DeviceSession::handle);
        let Some(handle) = handle else {
            if self.peers.queue_pending(&device_id, packet) {
                return;
            }
            tracing::warn!(%device_id, "share packet without a session; closing the link");
            if let Err(error) = self.links.close(device_id.clone()).await {
                tracing::warn!(%error, %device_id, "failed to close the link");
            }
            return;
        };

        if let Err(error) = handle.deliver_share(packet).await {
            tracing::warn!(%error, %device_id, "share delivery failed; closing the link");
            self.peers.stop_session(&device_id, "share delivery failed");
            if let Err(close_error) = self.links.close(device_id.clone()).await {
                tracing::warn!(%close_error, %device_id, "failed to close the link");
            }
            let failed = DaemonEvent::PluginEvents {
                device_id,
                events: vec![PluginEvent::ShareFailed {
                    transfer_id: 0,
                    reason: error.to_string(),
                }],
            };
            let events = self.events.clone();
            tokio::spawn(async move {
                if events.send(failed).await.is_err() {
                    tracing::warn!("daemon event channel closed; share failure event dropped");
                }
            });
        }
    }

    fn record_transfers(&mut self, device_id: &DeviceId, events: &[PluginEvent]) {
        let mut changed = false;
        for event in events {
            match event {
                PluginEvent::ShareProgress {
                    transfer_id,
                    bytes,
                    total,
                } => {
                    let entry = self
                        .transfers
                        .entry((device_id.clone(), *transfer_id))
                        .or_insert_with(|| TransferSummary {
                            device_id: device_id.clone(),
                            transfer_id: *transfer_id,
                            bytes: *bytes,
                            total: *total,
                            filename: None,
                            direction: None,
                        });
                    entry.bytes = *bytes;
                    if total.is_some() {
                        entry.total = *total;
                    }
                    changed = true;
                }
                PluginEvent::ShareCompleted { transfer_id, .. }
                | PluginEvent::ShareFailed { transfer_id, .. } => {
                    changed |= self
                        .transfers
                        .remove(&(device_id.clone(), *transfer_id))
                        .is_some();
                }
                _ => {}
            }
        }
        if changed {
            self.gui_cache.bump();
        }
    }

    fn build_status_from_records(
        &self,
        records: &[handfast_store::DeviceRecord],
    ) -> Result<DaemonStatus, StoreError> {
        let mut paired = Vec::with_capacity(records.len());
        for record in records {
            let device_id =
                DeviceId::new(&record.id).map_err(|error| StoreError::Data(error.to_string()))?;
            paired.push(PairedDevice {
                connected: self.connected.contains_key(&device_id),
                device_id,
                device_name: record.name.clone(),
                device_type: record.device_type.clone(),
            });
        }
        paired.sort_by(|left, right| left.device_id.as_str().cmp(right.device_id.as_str()));

        let mut connected: Vec<DeviceSummary> = self.connected.values().cloned().collect();
        connected.sort_by(|left, right| left.device_id.as_str().cmp(right.device_id.as_str()));

        let mut pending_pairings = self.peers.pending_pairings();

        let mut transfers: Vec<TransferSummary> = self.transfers.values().cloned().collect();
        transfers.sort_by(|left, right| {
            left.device_id
                .as_str()
                .cmp(right.device_id.as_str())
                .then(left.transfer_id.cmp(&right.transfer_id))
        });

        let truncated = connected.len() > MAX_STATUS_DEVICES
            || paired.len() > MAX_STATUS_DEVICES
            || pending_pairings.len() > MAX_STATUS_DEVICES;
        connected.truncate(MAX_STATUS_DEVICES);
        paired.truncate(MAX_STATUS_DEVICES);
        pending_pairings.truncate(MAX_STATUS_DEVICES);

        Ok(DaemonStatus {
            version: env!("CARGO_PKG_VERSION").to_string(),
            pid: std::process::id(),
            uptime_secs: self.started_at.elapsed().as_secs(),
            identity: self.identity.clone(),
            incoming_dir: self.incoming_dir.clone(),
            connected,
            paired,
            pending_pairings,
            transfers,
            truncated,
        })
    }

    async fn status(&self) -> Result<DaemonStatus, StoreError> {
        let records = Arc::clone(&self.store)
            .run_blocking(|store| store.paired_devices())
            .await?;
        self.build_status_from_records(&records)
    }

    async fn handle_command(&mut self, command: DaemonCommand) {
        match command {
            DaemonCommand::Share {
                device_id,
                path,
                reply,
            } => {
                let Some(session) = self.peers.session(&device_id) else {
                    let _ = reply.send(ControlResponse::Err {
                        message: format!("device {device_id} is not connected"),
                    });
                    return;
                };
                let handle = session.handle();
                tokio::spawn(async move {
                    let response = match handle.share_file(path).await {
                        Ok(outcome) => ControlResponse::Ok {
                            bytes: outcome.bytes,
                        },
                        Err(error) => ControlResponse::Err {
                            message: error.to_string(),
                        },
                    };
                    let _ = reply.send(response);
                });
            }
            DaemonCommand::Status { reply } => {
                let response = match self.status().await {
                    Ok(status) => ControlResponse::Status {
                        status: Box::new(status),
                    },
                    Err(error) => ControlResponse::Err {
                        message: error.to_string(),
                    },
                };
                let _ = reply.send(response);
            }
            DaemonCommand::Shutdown { reply } => {
                let _ = reply.send(ControlResponse::ShuttingDown);
                if let Some(shutdown) = self.shutdown.take() {
                    let _ = shutdown.send(());
                }
            }
            DaemonCommand::PairingDecision {
                device_id,
                accept,
                fingerprint,
                reply,
            } => {
                let response = self.peers.decide_prompt(&device_id, accept, &fingerprint);
                if matches!(response, ControlResponse::Decided) {
                    self.gui_cache.bump();
                }
                let _ = reply.send(response);
            }
            DaemonCommand::PairRequest { device_id, reply } => {
                let response = self.initiate_pairing(&device_id).await;
                let _ = reply.send(response);
            }
            DaemonCommand::Unpair { device_id, reply } => {
                let response = self.handle_unpair_command(device_id).await;
                let _ = reply.send(response);
            }
            DaemonCommand::PluginAction {
                device_id,
                action,
                reply,
            } => {
                let Some(session) = self.peers.session(&device_id) else {
                    let _ = reply.send(ControlResponse::Err {
                        message: format!("device {device_id} is not connected"),
                    });
                    return;
                };
                let handle = session.handle();
                tokio::spawn(async move {
                    let response = match handle.act(action).await {
                        Ok(()) => ControlResponse::ActionOk,
                        Err(message) => ControlResponse::Err { message },
                    };
                    let _ = reply.send(response);
                });
            }
            DaemonCommand::GuiSnapshot { reply } => {
                let response = match self.gui_snapshot().await {
                    Ok((_revision, snapshot)) => ControlResponse::GuiSnapshot {
                        snapshot: Box::new(snapshot),
                    },
                    Err(message) => ControlResponse::Err { message },
                };
                let _ = reply.send(response);
            }
            DaemonCommand::GuiSnapshotIfChanged {
                since_revision,
                reply,
            } => {
                let response = self.gui_snapshot_if_changed(since_revision).await;
                let _ = reply.send(response);
            }
            DaemonCommand::SetGlobalPluginEnabled {
                plugin,
                enabled,
                reply,
            } => {
                let response = self.handle_set_global_plugin(plugin, enabled).await;
                let _ = reply.send(response);
            }
            DaemonCommand::SetDevicePluginEnabled {
                device_id,
                plugin,
                enabled,
                reply,
            } => {
                let response = self
                    .handle_set_device_plugin(device_id, plugin, enabled)
                    .await;
                let _ = reply.send(response);
            }
            DaemonCommand::SaveConfig { config, reply } => {
                let response = self.handle_save_config(config).await;
                let _ = reply.send(response);
            }
            DaemonCommand::GetSftpCredentials { device_id, reply } => {
                let Some(session) = self.peers.session(&device_id) else {
                    let _ = reply.send(ControlResponse::Err {
                        message: format!("device {device_id} is not connected"),
                    });
                    return;
                };
                let handle = session.handle();
                tokio::spawn(async move {
                    let credentials = handle.sftp_credentials().await;
                    let _ = reply.send(ControlResponse::SftpCredentials { credentials });
                });
            }
            DaemonCommand::CancelTransfer {
                device_id,
                transfer_id,
                reply,
            } => {
                let Some(session) = self.peers.session(&device_id) else {
                    let _ = reply.send(ControlResponse::Err {
                        message: format!("device {device_id} is not connected"),
                    });
                    return;
                };
                let handle = session.handle();
                tokio::spawn(async move {
                    let response = match handle.cancel_transfer(transfer_id).await {
                        Ok(cancelled) => ControlResponse::TransferCancelled { cancelled },
                        Err(message) => ControlResponse::Err { message },
                    };
                    let _ = reply.send(response);
                });
            }
        }
    }

    async fn gui_snapshot_if_changed(&mut self, since_revision: u64) -> ControlResponse {
        let rev = self
            .gui_cache
            .effective_revision(self.peers.session_telemetry_revision_sum());
        if since_revision != 0 && since_revision == rev {
            return ControlResponse::GuiSnapshotUnchanged {
                revision: rev,
                uptime_secs: self.started_at.elapsed().as_secs(),
            };
        }
        match self.gui_snapshot().await {
            Ok((revision, snapshot)) => ControlResponse::GuiSnapshotRevision {
                revision,
                snapshot: Box::new(snapshot),
            },
            Err(message) => ControlResponse::Err { message },
        }
    }

    async fn gui_snapshot(&mut self) -> Result<(u64, GuiSnapshot), String> {
        let revision = self
            .gui_cache
            .effective_revision(self.peers.session_telemetry_revision_sum());

        if self.gui_cache.store_snapshot.is_none() {
            let fresh = Arc::clone(&self.store)
                .run_blocking(|store| store.gui_state_snapshot())
                .await
                .map_err(|e| e.to_string())?;
            self.gui_cache.store_snapshot = Some(fresh);
        }

        let store_snap = self
            .gui_cache
            .store_snapshot
            .as_ref()
            .ok_or_else(|| "store cache missing".to_string())?;
        let status = self
            .build_status_from_records(&store_snap.paired_devices)
            .map_err(|e| e.to_string())?;

        let global_plugin_overrides = store_snap.global_plugin_overrides.clone();
        let mut device_plugin_overrides =
            Vec::with_capacity(store_snap.device_plugin_overrides.len());
        for (raw_id, overrides) in &store_snap.device_plugin_overrides {
            if let Ok(dev_id) = DeviceId::new(raw_id) {
                device_plugin_overrides.push((dev_id, overrides.clone()));
            }
        }
        let configured_device_name = store_snap.configured_device_name.clone();
        let configured_incoming_dir = store_snap
            .configured_incoming_dir
            .as_ref()
            .map(PathBuf::from);

        let roster_plugins = self
            .gui_cache
            .roster_plugins
            .get_or_insert_with(|| self.registry.plugin_slots(&self.desktop))
            .clone();

        let cached_cfg = self
            .gui_cache
            .plugin_config_fields
            .get_or_insert_with(|| CachedPluginConfigFields::from_config(&self.plugin_config));
        let config = DaemonConfigSnapshot {
            configured_device_name,
            configured_incoming_dir,
            run_commands: cached_cfg.run_commands.clone(),
            send_notifications_apps: cached_cfg.send_notifications_apps.clone(),
            contacts_directory: cached_cfg.contacts_directory.clone(),
            mmtelephony_enabled: cached_cfg.mmtelephony_enabled,
            config_file: self.config_file.clone(),
            log_file: self.log_file.clone(),
        };

        let session_ids = self.peers.sorted_session_ids();
        let mut telemetry = Vec::with_capacity(session_ids.len());
        for device_id in session_ids {
            if let Some(session) = self.peers.session(&device_id) {
                if let Some(item) = session.handle().telemetry().await {
                    telemetry.push((device_id, compact_telemetry(item)));
                }
            }
        }

        Ok((
            revision,
            GuiSnapshot {
                status,
                telemetry,
                roster_plugins,
                global_plugin_overrides,
                device_plugin_overrides,
                config,
            },
        ))
    }

    /// Whether `plugin` is known and enabled by default on this host's installed
    /// desktop adapters.
    fn host_plugin_default(&self, plugin: &str) -> Option<bool> {
        self.registry
            .plugin_slots(&self.desktop)
            .into_iter()
            .find(|slot| slot.name == plugin)
            .map(|slot| slot.enabled)
    }

    async fn handle_set_global_plugin(
        &mut self,
        plugin: String,
        enabled: Option<bool>,
    ) -> ControlResponse {
        let Some(host_default) = self.host_plugin_default(&plugin) else {
            return ControlResponse::Err {
                message: format!("unknown plugin {plugin}"),
            };
        };
        if enabled == Some(true) && !host_default {
            return ControlResponse::Err {
                message: format!("plugin {plugin} is not supported on this host"),
            };
        }

        let active_ids = self.peers.sorted_session_ids();
        let plugin_for_store = plugin.clone();
        let sessions_without_override = match Arc::clone(&self.store)
            .run_blocking(move |store| {
                store.set_global_plugin_enabled(&plugin_for_store, enabled)?;
                let mut to_update = Vec::new();
                for dev_id in active_ids {
                    if store
                        .plugin_enabled(dev_id.as_str(), &plugin_for_store)?
                        .is_none()
                    {
                        to_update.push(dev_id);
                    }
                }
                Ok(to_update)
            })
            .await
        {
            Ok(list) => list,
            Err(error) => {
                return ControlResponse::Err {
                    message: error.to_string(),
                };
            }
        };

        let effective = enabled.unwrap_or(host_default) && host_default;
        for dev_id in sessions_without_override {
            if let Some(session) = self.peers.session(&dev_id) {
                if let Err(error) = session
                    .handle()
                    .set_plugin_enabled(plugin.clone(), effective)
                    .await
                {
                    tracing::warn!(%dev_id, %plugin, %error, "live global plugin toggle error");
                }
            }
        }
        self.gui_cache.invalidate_store();
        ControlResponse::PluginUpdated
    }

    async fn handle_set_device_plugin(
        &mut self,
        device_id: DeviceId,
        plugin: String,
        enabled: Option<bool>,
    ) -> ControlResponse {
        let Some(host_default) = self.host_plugin_default(&plugin) else {
            return ControlResponse::Err {
                message: format!("unknown plugin {plugin}"),
            };
        };
        if enabled == Some(true) && !host_default {
            return ControlResponse::Err {
                message: format!("plugin {plugin} is not supported on this host"),
            };
        }

        let id = device_id.as_str().to_string();
        let plugin_for_store = plugin.clone();
        let effective = match Arc::clone(&self.store)
            .run_blocking(move |store| {
                match enabled {
                    Some(value) => store.set_plugin_enabled(&id, &plugin_for_store, value)?,
                    None => {
                        let _ = store.clear_plugin_enabled(&id, &plugin_for_store)?;
                    }
                }
                Ok(store
                    .effective_plugin_enabled(&id, &plugin_for_store)?
                    .unwrap_or(host_default)
                    && host_default)
            })
            .await
        {
            Ok(effective) => effective,
            Err(error) => {
                return ControlResponse::Err {
                    message: error.to_string(),
                };
            }
        };

        if let Some(session) = self.peers.session(&device_id) {
            if let Err(error) = session.handle().set_plugin_enabled(plugin, effective).await {
                return ControlResponse::Err { message: error };
            }
        }
        self.gui_cache.invalidate_store();
        ControlResponse::PluginUpdated
    }

    async fn handle_save_config(&mut self, config: SaveConfigRequest) -> ControlResponse {
        let clean_name = config
            .device_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        if let Some(ref name) = clean_name {
            if name.chars().any(char::is_control) || name.len() > 64 {
                return ControlResponse::Err {
                    message: "device name must be 1-64 printable characters".to_string(),
                };
            }
        }

        let clean_incoming = config
            .incoming_dir
            .as_ref()
            .filter(|p| !p.as_os_str().is_empty())
            .cloned();
        let incoming_for_store = match clean_incoming.as_deref() {
            Some(dir) => match validate_configured_dir(dir, "incoming directory") {
                Ok(text) => Some(text),
                Err(message) => return ControlResponse::Err { message },
            },
            None => None,
        };

        if let Some(dir) = config
            .contacts_directory
            .as_deref()
            .filter(|p| !p.as_os_str().is_empty())
        {
            if let Err(message) = validate_configured_dir(dir, "contacts directory") {
                return ControlResponse::Err { message };
            }
        }

        let spec = PluginConfigSpec {
            run_commands: config
                .run_commands
                .into_iter()
                .map(|entry| RunCommandSpec {
                    key: entry.key,
                    name: entry.name,
                    command: entry.command,
                })
                .collect(),
            send_notifications_apps: config.send_notifications_apps,
            contacts_directory: config.contacts_directory,
            mmtelephony_enabled: config.mmtelephony_enabled,
        };
        let toml_text = match PluginConfig::render_toml(&spec) {
            Ok(text) => text,
            Err(message) => return ControlResponse::Err { message },
        };
        let parsed = match PluginConfig::parse(&toml_text) {
            Ok(parsed) => parsed,
            Err(error) => {
                return ControlResponse::Err {
                    message: format!("rendered plugins.toml failed validation: {error}"),
                };
            }
        };

        if let Err(error) = write_file_atomic(&self.config_file, toml_text.as_bytes()) {
            return ControlResponse::Err {
                message: format!("failed to write {}: {error}", self.config_file.display()),
            };
        }

        let name_for_store = clean_name.clone();
        if let Err(error) = Arc::clone(&self.store)
            .run_blocking(move |store| {
                store.set_setting("device_name", name_for_store.as_deref())?;
                store.set_setting("incoming_dir", incoming_for_store.as_deref())?;
                Ok(())
            })
            .await
        {
            return ControlResponse::Err {
                message: format!("failed to persist daemon settings: {error}"),
            };
        }

        let effective_name = clean_name.unwrap_or_else(device_name);
        let effective_incoming = clean_incoming.unwrap_or_else(default_incoming_dir);
        let plugins_changed = parsed != *self.plugin_config;
        let restart_required = effective_name != self.identity.device_name
            || effective_incoming != self.incoming_dir
            || (plugins_changed && self.peers.has_sessions());

        self.desktop.reconfigure_opt_in(
            parsed.contacts_directory().as_deref(),
            parsed.mmtelephony_enabled(),
        );
        self.plugin_config = Arc::new(parsed);
        self.gui_cache.invalidate_config();

        ControlResponse::ConfigSaved { restart_required }
    }

    async fn initiate_pairing(&mut self, device_id: &DeviceId) -> ControlResponse {
        if self.peers.has_session(device_id) {
            return ControlResponse::Err {
                message: format!("device {device_id} is already paired"),
            };
        }
        let Some(pending) = self.peers.pending(device_id) else {
            return ControlResponse::Err {
                message: format!("device {device_id} is not connected"),
            };
        };
        let peer_cert = pending.certificate.clone();
        let link = pending.link.clone();
        let (packet, verification_key) = {
            let pairing = self.peers.pairing_mut(device_id, false);
            let packet = match pairing.request_now_packet() {
                Ok(packet) => packet,
                Err(error) => {
                    return ControlResponse::Err {
                        message: error.to_string(),
                    };
                }
            };
            let verification_key = pairing
                .verification_key(&self.tls, &peer_cert)
                .unwrap_or_default();
            (packet, verification_key)
        };
        if let Err(error) = link.send(packet).await {
            self.peers.reject_pairing_if_present(device_id);
            return ControlResponse::Err {
                message: format!("failed to send pairing request: {error}"),
            };
        }
        tracing::info!(%device_id, %verification_key, "outbound pairing request sent");
        ControlResponse::PairRequested { verification_key }
    }

    async fn handle_unpair_command(&mut self, device_id: DeviceId) -> ControlResponse {
        let active_link = self.peers.active_link(&device_id);
        let known_in_store = {
            let id = device_id.as_str().to_string();
            Arc::clone(&self.store)
                .run_blocking(move |store| Ok(store.device(&id)?.is_some()))
                .await
                .unwrap_or(false)
        };
        if active_link.is_none() && !known_in_store {
            return ControlResponse::Err {
                message: format!("unknown device {device_id}"),
            };
        }
        if let Some(link) = active_link {
            let packet = self.peers.pairing_mut(&device_id, true).unpair_packet();
            if let Ok(packet) = packet {
                if let Err(error) = link.send(packet).await {
                    tracing::debug!(%error, %device_id, "failed to send unpair packet");
                }
            }
        }
        self.unpair(device_id).await;
        ControlResponse::Unpaired
    }

    async fn shutdown(
        self,
        discovery_stop: watch::Sender<bool>,
        discovery_task: JoinHandle<()>,
        manager_task: JoinHandle<handfast_net::Result<()>>,
    ) {
        let Daemon {
            links,
            peers,
            prompt_task,
            ..
        } = self;
        let _ = discovery_stop.send(true);
        links.shutdown();

        let mut session_tasks = peers.shutdown_all();
        prompt_task.abort();

        let mut discovery_task = discovery_task;
        let mut manager_task = manager_task;
        let joined = tokio::time::timeout(SHUTDOWN_GRACE, async {
            let _ = (&mut discovery_task).await;
            let manager_result = (&mut manager_task).await;
            for task in &mut session_tasks {
                let _ = task.await;
            }
            manager_result
        })
        .await;

        match joined {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(error))) => {
                tracing::warn!(%error, "link manager stopped with an error");
            }
            Ok(Err(error)) => {
                tracing::warn!(%error, "link manager task failed");
            }
            Err(_) => {
                tracing::warn!("shutdown timed out; aborting the remaining tasks");
                discovery_task.abort();
                manager_task.abort();
                for task in session_tasks {
                    task.abort();
                }
            }
        }
    }
}

/// Parse and range-check a KDE Connect TCP port.
///
/// # Errors
///
/// Fails when the value is not a number or outside the KDE Connect TCP range.
pub fn parse_tcp_port(value: &str) -> Result<u16, String> {
    let port: u16 = value
        .parse()
        .map_err(|_| format!("TCP port {value} is not a number"))?;
    if (MIN_TCP_PORT..=MAX_TCP_PORT).contains(&port) {
        Ok(port)
    } else {
        Err(format!(
            "TCP port {port} is outside {MIN_TCP_PORT}-{MAX_TCP_PORT}"
        ))
    }
}

/// The last persisted discovery sighting per peer. Held in memory so the
/// throttle costs no store reads.
#[derive(Default)]
struct DiscoveryWrites {
    peers: HashMap<DeviceId, DiscoverySighting>,
}

struct DiscoverySighting {
    written_at: Instant,
}

impl DiscoveryWrites {
    fn should_write(&self, device_id: &DeviceId, now: Instant) -> bool {
        match self.peers.get(device_id) {
            Some(sighting) => {
                now.saturating_duration_since(sighting.written_at) >= DISCOVERY_WRITE_INTERVAL
            }
            None => {
                self.peers.len() < DISCOVERY_WRITE_PEERS
                    || self.peers.values().any(|sighting| {
                        now.saturating_duration_since(sighting.written_at)
                            >= DISCOVERY_WRITE_INTERVAL
                    })
            }
        }
    }

    fn record_written(&mut self, device_id: &DeviceId, now: Instant) {
        if !self.peers.contains_key(device_id) && self.peers.len() >= DISCOVERY_WRITE_PEERS {
            let oldest = self
                .peers
                .iter()
                .min_by_key(|(_, sighting)| sighting.written_at)
                .map(|(id, _)| id.clone());
            if let Some(oldest) = oldest {
                self.peers.remove(&oldest);
            }
        }
        self.peers
            .insert(device_id.clone(), DiscoverySighting { written_at: now });
    }
}

/// Announce over UDP only while no peer link is active.
///
/// Official KDE Connect Android's `LanLinkProvider` opens a fresh TCP/TLS
/// connection on every received UDP identity broadcast, which replaces the
/// active `DeviceSession` and aborts any in-flight file transfer. New peers
/// joining the LAN still broadcast their own UDP announcements, which
/// `discovery.recv()` handles immediately.
fn should_announce(links: &LinkManagerHandle) -> bool {
    links.active_links() == 0
}

fn unix_now() -> Option<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
}

fn device_name() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "Handfast desktop".to_string())
}

/// Bound per-device telemetry collections and preview strings so a serialized
/// [`GuiSnapshot`] always stays comfortably within [`crate::control::MAX_FRAME`].
fn compact_telemetry(
    mut telemetry: handfast_runtime::DeviceTelemetry,
) -> handfast_runtime::DeviceTelemetry {
    const MAX_NOTIFICATIONS: usize = 64;
    const MAX_NOTIF_TITLE_CHARS: usize = 160;
    const MAX_NOTIF_TEXT_CHARS: usize = 512;
    const MAX_SMS_CONVERSATIONS: usize = 64;
    const MAX_SMS_SNIPPET_CHARS: usize = 240;
    const MAX_SMS_MESSAGES: usize = 128;
    const MAX_SMS_BODY_CHARS: usize = 1024;
    const MAX_CONTACTS: usize = 256;
    const MAX_COMMANDS: usize = 64;
    const MAX_PLAYERS: usize = 16;
    const MAX_SINKS: usize = 32;

    if telemetry.notifications.len() > MAX_NOTIFICATIONS {
        let drop_count = telemetry.notifications.len() - MAX_NOTIFICATIONS;
        telemetry.notifications.drain(..drop_count);
    }
    for notif in &mut telemetry.notifications {
        truncate_in_place(&mut notif.title, MAX_NOTIF_TITLE_CHARS);
        truncate_in_place(&mut notif.text, MAX_NOTIF_TEXT_CHARS);
    }

    telemetry.sms.conversations.truncate(MAX_SMS_CONVERSATIONS);
    for conv in &mut telemetry.sms.conversations {
        if let Some(ref mut snippet) = conv.snippet {
            truncate_in_place(snippet, MAX_SMS_SNIPPET_CHARS);
        }
    }
    if telemetry.sms.messages.len() > MAX_SMS_MESSAGES {
        let drop_count = telemetry.sms.messages.len() - MAX_SMS_MESSAGES;
        telemetry.sms.messages.drain(..drop_count);
    }
    for msg in &mut telemetry.sms.messages {
        truncate_in_place(&mut msg.body, MAX_SMS_BODY_CHARS);
    }

    telemetry.contacts.contacts.truncate(MAX_CONTACTS);
    telemetry.commands.truncate(MAX_COMMANDS);
    telemetry.players.truncate(MAX_PLAYERS);
    telemetry.sinks.truncate(MAX_SINKS);
    telemetry
}

fn truncate_in_place(text: &mut String, max_chars: usize) {
    if let Some((byte_idx, _)) = text.char_indices().nth(max_chars) {
        text.truncate(byte_idx);
        text.push('…');
    }
}

/// Validate a user-configured directory path (`incoming_dir` / `contacts_directory`):
/// must be valid UTF-8, absolute, free of control chars, a directory when existing,
/// and free of symlinks/Windows reparse points at the path or its nearest existing ancestor.
fn validate_configured_dir(dir: &Path, label: &str) -> Result<String, String> {
    let text = dir
        .to_str()
        .ok_or_else(|| format!("{label} path must be valid UTF-8"))?;
    if text.contains(['\n', '\r']) || text.chars().any(char::is_control) {
        return Err(format!("{label} contains control characters"));
    }
    if !dir.is_absolute() {
        return Err(format!("{label} must be an absolute path"));
    }
    if dir.exists() {
        if !dir.is_dir() {
            return Err(format!("{label} {} is not a directory", dir.display()));
        }
        identity::ensure_owned_state_path(dir)
            .map_err(|error| format!("{label} rejected: {error}"))?;
    } else if let Some(ancestor) = dir.ancestors().find(|p| p.exists()) {
        identity::ensure_owned_state_path(ancestor)
            .map_err(|error| format!("{label} ancestor rejected: {error}"))?;
    }
    Ok(text.to_string())
}

fn write_file_atomic(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};

    static NONCE: AtomicU64 = AtomicU64::new(0);
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
    let temp = target.with_file_name(format!(
        ".handfast-config-{}-{nonce}.tmp",
        std::process::id()
    ));
    std::fs::write(&temp, bytes)?;
    match std::fs::rename(&temp, target) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            #[cfg(windows)]
            {
                let res = std::fs::write(target, bytes);
                let _ = std::fs::remove_file(&temp);
                res.map_err(|_| rename_err)
            }
            #[cfg(not(windows))]
            {
                let _ = std::fs::remove_file(&temp);
                Err(rename_err)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use handfast_desktop::MockDesktop;
    use handfast_proto::types;

    use super::*;

    fn share_text_wire(text: &str) -> handfast_testkit::WirePacket {
        handfast_testkit::WirePacket {
            id: 0,
            ptype: types::SHARE_REQUEST.to_string(),
            body: serde_json::json!({ "text": text })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            payload_size: None,
            payload_transfer_info: None,
        }
    }

    #[test]
    fn capabilities_follow_the_installed_adapters() {
        let registry = handfast_plugins::registry();
        let full = MockDesktop::new().desktop();
        let bare = Desktop::default();

        // `runcommand` needs no desktop adapter; its allowlist keeps it inert.
        assert!(registry
            .capabilities(&bare)
            .unwrap()
            .accepts(types::RUNCOMMAND_REQUEST));

        // `shell` and `screensaver` adapters add no incoming packet types.
        let shell_and_screensaver = Desktop {
            shell: full.shell.clone(),
            screensaver: full.screensaver.clone(),
            ..Desktop::default()
        };
        let caps = registry.capabilities(&shell_and_screensaver).unwrap();
        assert!(!caps.accepts(types::LOCK_REQUEST));
        assert!(caps.accepts(types::RUNCOMMAND_REQUEST));

        let cases: [(&str, Desktop, &[&str]); 6] = [
            (
                "clipboard",
                Desktop {
                    clipboard: full.clipboard.clone(),
                    ..Desktop::default()
                },
                &[types::CLIPBOARD, types::CLIPBOARD_CONNECT],
            ),
            (
                "notifier",
                Desktop {
                    notifier: full.notifier.clone(),
                    ..Desktop::default()
                },
                &[types::NOTIFICATION, types::FINDMYPHONE_REQUEST],
            ),
            (
                "media",
                Desktop {
                    media: full.media.clone(),
                    ..Desktop::default()
                },
                &[types::MPRIS_REQUEST],
            ),
            (
                "volume",
                Desktop {
                    volume: full.volume.clone(),
                    ..Desktop::default()
                },
                &[types::SYSTEMVOLUME_REQUEST],
            ),
            (
                "lock",
                Desktop {
                    lock: full.lock.clone(),
                    ..Desktop::default()
                },
                &[types::LOCK_REQUEST, types::LOCK],
            ),
            (
                "input",
                Desktop {
                    input: full.input.clone(),
                    ..Desktop::default()
                },
                &[types::MOUSEPAD_REQUEST],
            ),
        ];

        let bare_caps = registry.capabilities(&bare).unwrap();
        for (label, with_adapter, accepted) in cases {
            let with_caps = registry.capabilities(&with_adapter).unwrap();
            for packet in accepted {
                assert!(
                    !bare_caps.accepts(packet),
                    "{packet} advertised without {label}"
                );
                assert!(with_caps.accepts(packet), "{packet} missing with {label}");
            }
        }
    }

    #[tokio::test]
    async fn link_events_are_preferred_over_share_events() {
        for _ in 0..64 {
            let (link_tx, mut link_rx) = mpsc::channel(1);
            let (share_tx, mut share_rx) = mpsc::channel(1);
            link_tx.send(()).await.expect("send a link event");
            share_tx.send(()).await.expect("send a share event");
            let winner = tokio::select! {
                biased;
                _ = link_rx.recv() => "link",
                _ = share_rx.recv() => "share",
            };
            assert_eq!(
                winner, "link",
                "the daemon select must handle a pending link event before a share event"
            );
        }
    }

    #[test]
    fn discovery_writes_are_throttled_by_device_id_until_the_interval() {
        let peer = DeviceId::new("0123456789abcdef0123456789abcdef").unwrap();
        let start = Instant::now();
        let mut writes = DiscoveryWrites::default();

        assert!(writes.should_write(&peer, start), "a new peer is written");
        writes.record_written(&peer, start);
        assert!(
            !writes.should_write(&peer, start + Duration::from_secs(59)),
            "a sighting inside the interval is skipped"
        );
        assert!(
            writes.should_write(&peer, start + DISCOVERY_WRITE_INTERVAL),
            "an expired sighting is written"
        );

        writes.record_written(&peer, start + Duration::from_secs(10));
        assert!(
            !writes.should_write(&peer, start + Duration::from_secs(11)),
            "a write restarts the interval"
        );
        let other = DeviceId::new("fedcba9876543210fedcba9876543210").unwrap();
        assert!(
            writes.should_write(&other, start + Duration::from_secs(11)),
            "another peer has its own entry"
        );
    }

    #[test]
    fn discovery_write_cache_evicts_the_oldest_peer() {
        let start = Instant::now();
        let mut writes = DiscoveryWrites::default();
        let ids: Vec<DeviceId> = (0..DISCOVERY_WRITE_PEERS)
            .map(|index| DeviceId::new(format!("{index:032x}")).unwrap())
            .collect();
        for (index, id) in ids.iter().enumerate() {
            writes.record_written(id, start + Duration::from_millis(index as u64));
        }
        assert_eq!(writes.peers.len(), DISCOVERY_WRITE_PEERS);

        let newest = DeviceId::new(format!("{:032x}", DISCOVERY_WRITE_PEERS)).unwrap();
        writes.record_written(&newest, start + Duration::from_secs(1));

        assert_eq!(
            writes.peers.len(),
            DISCOVERY_WRITE_PEERS,
            "the cache stays capped"
        );
        assert!(
            !writes.peers.contains_key(&ids[0]),
            "the oldest entry is evicted"
        );
        assert!(
            !writes.should_write(&ids[1], start + Duration::from_secs(1)),
            "the next oldest entry is kept"
        );
        assert!(
            !writes.should_write(&newest, start + Duration::from_secs(1)),
            "the new entry is kept"
        );

        writes.record_written(&ids[1], start + Duration::from_secs(2));
        assert!(
            writes.peers.contains_key(&ids[2]),
            "rewriting an existing peer evicts no one"
        );
    }

    #[test]
    fn discovery_write_cache_skips_new_peers_until_an_entry_expires() {
        let start = Instant::now();
        let mut writes = DiscoveryWrites::default();
        for index in 0..DISCOVERY_WRITE_PEERS {
            let id = DeviceId::new(format!("{index:032x}")).unwrap();
            writes.record_written(&id, start);
        }

        let fresh = DeviceId::new(format!("{:032x}", DISCOVERY_WRITE_PEERS)).unwrap();
        assert!(
            !writes.should_write(&fresh, start + Duration::from_secs(1)),
            "a new peer is skipped while every entry is fresh"
        );
        assert!(
            writes.should_write(&fresh, start + DISCOVERY_WRITE_INTERVAL),
            "a new peer is written once an entry expires"
        );
    }

    #[tokio::test]
    async fn discovery_announces_only_while_no_link_is_active() {
        use std::net::Ipv4Addr;

        use handfast_net::TlsIdentity;
        use handfast_proto::Capabilities;
        use handfast_testkit::peer::PeerConfig;
        use handfast_testkit::tls_peer::{dial, TlsPeerConfig, TlsVersion};

        let local_id = DeviceId::new("ffeeddccbbaa99887766554433221100").expect("valid local ID");
        let tls = Arc::new(TlsIdentity::generate(local_id.clone()).expect("generate the identity"));
        let local = Arc::new(
            LocalEndpoint::new(
                Arc::clone(&tls),
                Identity::new(
                    local_id.clone(),
                    DeviceName::new("Discovery pause test"),
                    DeviceType::Desktop,
                    Capabilities::default(),
                    Some(1716),
                ),
            )
            .expect("the IDs match"),
        );
        let listener = LinkListener::bind_in_range(1716, Arc::clone(&tls))
            .await
            .expect("bind a listener in the KDE Connect range");
        let address = SocketAddr::from((
            Ipv4Addr::LOCALHOST,
            listener
                .local_addr()
                .expect("read the bound address")
                .port(),
        ));
        let (link_tx, mut link_rx) = mpsc::channel(16);
        let (share_tx, _share_rx) = mpsc::channel(16);
        let (links, manager_task) = LinkManager::start(
            listener,
            local,
            TrustTable::default(),
            LinkLimits::default(),
            link_tx,
            share_tx,
        );

        assert!(should_announce(&links), "an idle daemon announces");

        let mut peer_identity = PeerConfig::client();
        peer_identity.device_id = "fedcba9876543210fedcba9876543210".to_string();
        let peer_config =
            TlsPeerConfig::ecdsa(peer_identity, TlsVersion::Both).expect("build the testkit peer");
        let peer = dial(address, local_id.as_str(), &peer_config)
            .await
            .expect("the testkit peer completes the link");
        let connected = tokio::time::timeout(Duration::from_secs(5), link_rx.recv())
            .await
            .expect("Connected arrives")
            .expect("the manager is running");
        assert!(matches!(connected, LinkEvent::Connected { .. }));
        assert!(
            !should_announce(&links),
            "an active link suppresses outbound UDP broadcasts so connected peers do not reconnect"
        );

        peer.close().await.expect("close the testkit link");
        let disconnected = tokio::time::timeout(Duration::from_secs(5), link_rx.recv())
            .await
            .expect("Disconnected arrives")
            .expect("the manager is running");
        assert!(matches!(disconnected, LinkEvent::Disconnected { .. }));
        assert!(
            should_announce(&links),
            "the tick after the last close announces again"
        );

        links.shutdown();
        let _ = manager_task.await;
    }

    #[tokio::test]
    async fn a_share_during_pairing_is_queued_and_delivered_after_pairing() {
        use std::net::Ipv4Addr;

        use handfast_desktop::MockDesktop;
        use handfast_net::{PayloadLimits, TlsIdentity};
        use handfast_proto::{text_request, Capabilities};
        use handfast_testkit::peer::PeerConfig;
        use handfast_testkit::tls_peer::{dial, TlsPeerConfig, TlsVersion};

        let directory = tempfile::tempdir().expect("create the test state directory");
        let store =
            Arc::new(Store::open(directory.path().join("state.db")).expect("open the store"));
        let registry = Arc::new(handfast_plugins::registry());
        let mock = MockDesktop::with_files().expect("build the mock desktop");
        let desktop = mock.desktop();

        let local_id = DeviceId::new("ffeeddccbbaa99887766554433221100").expect("valid local ID");
        let tls =
            Arc::new(TlsIdentity::generate(local_id.clone()).expect("generate the local identity"));
        let local = Arc::new(
            LocalEndpoint::new(
                Arc::clone(&tls),
                Identity::new(
                    local_id.clone(),
                    DeviceName::new("Daemon test"),
                    DeviceType::Desktop,
                    Capabilities::default(),
                    Some(1716),
                ),
            )
            .expect("the IDs match"),
        );
        let listener = LinkListener::bind_in_range(1716, Arc::clone(&tls))
            .await
            .expect("bind a listener in the KDE Connect range");
        let address = SocketAddr::from((
            Ipv4Addr::LOCALHOST,
            listener
                .local_addr()
                .expect("read the bound address")
                .port(),
        ));
        let (link_tx, mut link_rx) = mpsc::channel(16);
        let (share_tx, mut share_rx) = mpsc::channel(16);
        let (links, manager_task) = LinkManager::start(
            listener,
            local,
            TrustTable::default(),
            LinkLimits::default(),
            link_tx,
            share_tx,
        );

        let payloads = Arc::new(PayloadService::new(
            Arc::clone(&tls),
            PayloadLimits::default(),
        ));
        let (events, mut events_rx) = mpsc::channel(16);
        let (prompt_tx, mut prompt_rx) = mpsc::channel(8);
        let (shutdown, _shutdown_rx) = oneshot::channel();
        let mut daemon = Daemon {
            store,
            tls: Arc::clone(&tls),
            registry,
            plugin_config: Arc::new(PluginConfig::new()),
            desktop,
            links: links.clone(),
            payloads,
            limits: ShareLimits::default(),
            events,
            peers: PeerRegistry::default(),
            prompt_tx,
            prompt_task: tokio::spawn(async {}),
            started_at: Instant::now(),
            identity: IdentitySummary {
                device_id: local_id.clone(),
                device_name: "Daemon test".to_string(),
                device_type: "desktop".to_string(),
                fingerprint: "00".repeat(32),
                tcp_port: 1716,
            },
            incoming_dir: directory.path().join("incoming"),
            config_file: directory.path().join("plugins.toml"),
            log_file: directory.path().join("handfast.log"),
            connected: HashMap::new(),
            transfers: HashMap::new(),
            gui_cache: DaemonGuiCache::default(),
            active_links: None,
            shutdown: Some(shutdown),
        };

        let mut peer_identity = PeerConfig::client();
        peer_identity.device_id = "fedcba9876543210fedcba9876543210".to_string();
        let peer_config =
            TlsPeerConfig::ecdsa(peer_identity, TlsVersion::Both).expect("build the testkit peer");
        let device_id = DeviceId::new(&peer_config.identity.device_id).expect("valid peer ID");
        let mut peer = dial(address, local_id.as_str(), &peer_config)
            .await
            .expect("the testkit peer completes the link");

        let connected = tokio::time::timeout(Duration::from_secs(5), link_rx.recv())
            .await
            .expect("Connected arrives")
            .expect("the manager is running");
        let LinkEvent::Connected { paired, .. } = &connected else {
            panic!("expected Connected");
        };
        assert!(!*paired, "the link starts unpaired");
        daemon.handle_link_event(connected).await;
        assert!(
            daemon.peers.has_pending(&device_id),
            "the link waits for pairing"
        );

        // Hold the answer so the manager pin and the share both land before
        // PairingAccepted reaches the daemon.
        peer.send(&peer_config.identity.pair_packet(true, unix_now()))
            .await
            .expect("send the pairing request");
        let event = tokio::time::timeout(Duration::from_secs(5), link_rx.recv())
            .await
            .expect("the pairing request arrives")
            .expect("the manager is running");
        daemon.handle_link_event(event).await;
        let prompt = tokio::time::timeout(Duration::from_secs(5), prompt_rx.recv())
            .await
            .expect("the prompt is queued")
            .expect("the daemon is running");

        let pin = Fingerprint::of_certificate(peer_config.cert_der());
        links
            .set_trust(device_id.clone(), Some(pin))
            .await
            .expect("the manager opens the trust gate before the session exists");

        peer.send(&share_text_wire("during pairing"))
            .await
            .expect("send a share during pairing");
        let racing_share = tokio::time::timeout(Duration::from_secs(5), share_rx.recv())
            .await
            .expect("the share reaches the daemon")
            .expect("the manager is running");
        daemon.handle_share(racing_share).await;

        assert!(
            !daemon.peers.has_sessions(),
            "a share during pairing creates no session"
        );
        assert!(
            daemon.peers.has_pending(&device_id),
            "a share during pairing keeps the pending link"
        );
        assert!(
            !matches!(link_rx.try_recv(), Ok(LinkEvent::Disconnected { .. })),
            "a share during pairing does not close the link"
        );

        daemon
            .handle_daemon_event(DaemonEvent::PairingAccepted {
                device_id: device_id.clone(),
                token: prompt.token,
            })
            .await;
        assert!(
            daemon.peers.has_session(&device_id),
            "PairingAccepted creates the session"
        );

        peer.send(&share_text_wire("after pairing"))
            .await
            .expect("send a share after pairing");
        let later_share = tokio::time::timeout(Duration::from_secs(5), share_rx.recv())
            .await
            .expect("the later share reaches the daemon")
            .expect("the manager is running");
        daemon.handle_share(later_share).await;

        let texts = tokio::time::timeout(Duration::from_secs(5), async {
            let mut texts = Vec::new();
            while let Some(DaemonEvent::PluginEvents { events, .. }) = events_rx.recv().await {
                for event in events {
                    if let PluginEvent::ShareText { text } = event {
                        texts.push(text);
                        if texts.len() == 2 {
                            return texts;
                        }
                    }
                }
            }
            panic!("the daemon event channel closed");
        })
        .await
        .expect("both shares reach the plugin");
        assert_eq!(texts.len(), 2);
        assert_eq!(texts[0], "during pairing", "the queued share is delivered");
        assert_eq!(texts[1], "after pairing", "the later share is delivered");

        let session = daemon
            .peers
            .take_session_for_test(&device_id)
            .expect("the session exists");
        session.handle().stop("test done".to_string());
        tokio::time::timeout(Duration::from_secs(5), session.into_task())
            .await
            .expect("the session exits")
            .expect("the session task joins");

        daemon
            .handle_share(ShareEvent {
                device_id: device_id.clone(),
                packet: text_request("no session").expect("build the share"),
            })
            .await;
        let disconnected = tokio::time::timeout(Duration::from_secs(5), link_rx.recv())
            .await
            .expect("the manager closes the link")
            .expect("the manager is running");
        assert!(
            matches!(
                disconnected,
                LinkEvent::Disconnected { reason, .. } if reason == "closed by manager"
            ),
            "a share with no session and no pending link closes the link"
        );

        links.shutdown();
        let _ = manager_task.await;
    }

    async fn status_daemon(
        store: Arc<Store>,
        directory: &std::path::Path,
    ) -> (
        Daemon,
        LinkManagerHandle,
        JoinHandle<handfast_net::Result<()>>,
    ) {
        use handfast_net::{PayloadLimits, TlsIdentity};
        use handfast_proto::Capabilities;

        let local_id = DeviceId::new("ffeeddccbbaa99887766554433221100").expect("valid local ID");
        let tls =
            Arc::new(TlsIdentity::generate(local_id.clone()).expect("generate the local identity"));
        let local = Arc::new(
            LocalEndpoint::new(
                Arc::clone(&tls),
                Identity::new(
                    local_id.clone(),
                    DeviceName::new("Status test"),
                    DeviceType::Desktop,
                    Capabilities::default(),
                    Some(1716),
                ),
            )
            .expect("the IDs match"),
        );
        let listener = LinkListener::bind_in_range(1716, Arc::clone(&tls))
            .await
            .expect("bind a listener in the KDE Connect range");
        let (link_tx, _link_rx) = mpsc::channel(16);
        let (share_tx, _share_rx) = mpsc::channel(16);
        let (links, manager_task) = LinkManager::start(
            listener,
            local,
            TrustTable::default(),
            LinkLimits::default(),
            link_tx,
            share_tx,
        );
        let (events, _events_rx) = mpsc::channel(16);
        let (prompt_tx, mut prompt_rx) = mpsc::channel(8);
        let (shutdown, _shutdown_rx) = oneshot::channel();
        let prompt_task = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Some(req) = prompt_rx.recv().await {
                held.push(req);
            }
        });
        let daemon = Daemon {
            store,
            tls: Arc::clone(&tls),
            registry: Arc::new(handfast_plugins::registry()),
            plugin_config: Arc::new(PluginConfig::new()),
            desktop: Desktop::default(),
            links: links.clone(),
            payloads: Arc::new(PayloadService::new(
                Arc::clone(&tls),
                PayloadLimits::default(),
            )),
            limits: ShareLimits::default(),
            events,
            peers: PeerRegistry::default(),
            prompt_tx,
            prompt_task,
            started_at: Instant::now(),
            identity: IdentitySummary {
                device_id: local_id,
                device_name: "Status test".to_string(),
                device_type: "desktop".to_string(),
                fingerprint: "00".repeat(32),
                tcp_port: 1716,
            },
            incoming_dir: directory.join("incoming"),
            config_file: directory.join("plugins.toml"),
            log_file: directory.join("handfast.log"),
            connected: HashMap::new(),
            transfers: HashMap::new(),
            gui_cache: DaemonGuiCache::default(),
            active_links: None,
            shutdown: Some(shutdown),
        };
        (daemon, links, manager_task)
    }

    #[tokio::test]
    async fn status_caps_device_lists_at_128_and_sets_truncated() {
        let directory = tempfile::tempdir().expect("create the test state directory");
        let store =
            Arc::new(Store::open(directory.path().join("state.db")).expect("open the store"));
        for index in 0..=MAX_STATUS_DEVICES {
            let id = format!("{index:032x}");
            store
                .record_authenticated_identity(&id, "Peer", "phone")
                .expect("record the paired peer");
            store
                .set_trusted(&id, Some([index as u8; 32]))
                .expect("pin the paired peer");
        }
        let (mut daemon, links, manager_task) = status_daemon(store, directory.path()).await;
        for index in 0..=MAX_STATUS_DEVICES {
            let device_id = DeviceId::new(format!("{index:032x}")).expect("a device id");
            daemon.connected.insert(
                device_id.clone(),
                DeviceSummary {
                    device_id,
                    device_name: "Peer".to_string(),
                    device_type: "phone".to_string(),
                    connected: true,
                },
            );
        }

        let status = daemon.status().await.expect("build the status");
        assert!(status.truncated, "129 rows in one list set the flag");
        assert_eq!(status.connected.len(), MAX_STATUS_DEVICES);
        assert_eq!(status.paired.len(), MAX_STATUS_DEVICES);

        links.shutdown();
        let _ = manager_task.await;
    }

    fn prompt_fingerprint() -> String {
        "ab".repeat(32)
    }

    fn pending_prompt(device_id: &DeviceId) -> (PendingPrompt, oneshot::Receiver<PairingDecision>) {
        let (cancel, _cancel_rx) = oneshot::channel();
        let (decision, decision_rx) = oneshot::channel();
        (
            PendingPrompt {
                token: 1,
                summary: PairingSummary {
                    device_id: device_id.clone(),
                    device_name: "Pixel".to_string(),
                    fingerprint: prompt_fingerprint(),
                    verification_key: Some("1A2B3C4D".to_string()),
                },
                cancel,
                decision: Some(decision),
            },
            decision_rx,
        )
    }

    #[tokio::test]
    async fn a_control_accept_answers_the_pending_prompt() {
        let directory = tempfile::tempdir().expect("create the test state directory");
        let store =
            Arc::new(Store::open(directory.path().join("state.db")).expect("open the store"));
        let (mut daemon, links, manager_task) = status_daemon(store, directory.path()).await;
        let peer = DeviceId::new("fedcba9876543210fedcba9876543210").expect("a device id");
        let (prompt, decision_rx) = pending_prompt(&peer);
        daemon.peers.insert_prompt_for_test(peer.clone(), prompt);

        let (reply, reply_rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::PairingDecision {
                device_id: peer.clone(),
                accept: true,
                fingerprint: prompt_fingerprint(),
                reply,
            })
            .await;

        assert_eq!(
            reply_rx.await.expect("the daemon replies"),
            ControlResponse::Decided
        );
        assert_eq!(
            decision_rx.await.expect("the prompt takes the answer"),
            PairingDecision::Accept
        );
        assert!(
            daemon.peers.has_prompt(&peer),
            "the prompt stays until the task reports the outcome"
        );

        links.shutdown();
        let _ = manager_task.await;
    }

    #[tokio::test]
    async fn a_control_reject_answers_the_pending_prompt() {
        let directory = tempfile::tempdir().expect("create the test state directory");
        let store =
            Arc::new(Store::open(directory.path().join("state.db")).expect("open the store"));
        let (mut daemon, links, manager_task) = status_daemon(store, directory.path()).await;
        let peer = DeviceId::new("fedcba9876543210fedcba9876543210").expect("a device id");
        let (prompt, decision_rx) = pending_prompt(&peer);
        daemon.peers.insert_prompt_for_test(peer.clone(), prompt);

        let (reply, reply_rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::PairingDecision {
                device_id: peer,
                accept: false,
                fingerprint: prompt_fingerprint(),
                reply,
            })
            .await;

        assert_eq!(
            reply_rx.await.expect("the daemon replies"),
            ControlResponse::Decided
        );
        assert_eq!(
            decision_rx.await.expect("the prompt takes the answer"),
            PairingDecision::Reject
        );

        links.shutdown();
        let _ = manager_task.await;
    }

    #[tokio::test]
    async fn a_control_decision_reports_an_unknown_prompt() {
        let directory = tempfile::tempdir().expect("create the test state directory");
        let store =
            Arc::new(Store::open(directory.path().join("state.db")).expect("open the store"));
        let (mut daemon, links, manager_task) = status_daemon(store, directory.path()).await;
        let peer = DeviceId::new("fedcba9876543210fedcba9876543210").expect("a device id");

        let (reply, reply_rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::PairingDecision {
                device_id: peer,
                accept: true,
                fingerprint: prompt_fingerprint(),
                reply,
            })
            .await;
        assert!(
            matches!(
                reply_rx.await.expect("the daemon replies"),
                ControlResponse::Err { message } if message.contains("no pairing request")
            ),
            "an unknown device is an error"
        );

        links.shutdown();
        let _ = manager_task.await;
    }

    #[tokio::test]
    async fn a_second_control_decision_is_an_error() {
        let directory = tempfile::tempdir().expect("create the test state directory");
        let store =
            Arc::new(Store::open(directory.path().join("state.db")).expect("open the store"));
        let (mut daemon, links, manager_task) = status_daemon(store, directory.path()).await;
        let peer = DeviceId::new("fedcba9876543210fedcba9876543210").expect("a device id");
        let (prompt, _decision_rx) = pending_prompt(&peer);
        daemon.peers.insert_prompt_for_test(peer.clone(), prompt);

        let (reply, reply_rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::PairingDecision {
                device_id: peer.clone(),
                accept: true,
                fingerprint: prompt_fingerprint(),
                reply,
            })
            .await;
        assert_eq!(
            reply_rx.await.expect("the daemon replies"),
            ControlResponse::Decided
        );

        let (reply, reply_rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::PairingDecision {
                device_id: peer,
                accept: false,
                fingerprint: prompt_fingerprint(),
                reply,
            })
            .await;
        assert!(
            matches!(
                reply_rx.await.expect("the daemon replies"),
                ControlResponse::Err { message } if message.contains("already answered")
            ),
            "the first decision wins"
        );

        links.shutdown();
        let _ = manager_task.await;
    }

    #[tokio::test]
    async fn a_decision_after_the_prompt_closed_is_an_error() {
        let directory = tempfile::tempdir().expect("create the test state directory");
        let store =
            Arc::new(Store::open(directory.path().join("state.db")).expect("open the store"));
        let (mut daemon, links, manager_task) = status_daemon(store, directory.path()).await;
        let peer = DeviceId::new("fedcba9876543210fedcba9876543210").expect("a device id");
        let (prompt, mut decision_rx) = pending_prompt(&peer);
        daemon.peers.insert_prompt_for_test(peer.clone(), prompt);
        decision_rx.close();

        let (reply, reply_rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::PairingDecision {
                device_id: peer,
                accept: true,
                fingerprint: prompt_fingerprint(),
                reply,
            })
            .await;
        assert!(
            matches!(
                reply_rx.await.expect("the daemon replies"),
                ControlResponse::Err { message } if message.contains("no longer open")
            ),
            "a prompt that already resolved cannot take a late decision"
        );

        links.shutdown();
        let _ = manager_task.await;
    }

    #[tokio::test]
    async fn a_stale_fingerprint_is_an_error() {
        let directory = tempfile::tempdir().expect("create the test state directory");
        let store =
            Arc::new(Store::open(directory.path().join("state.db")).expect("open the store"));
        let (mut daemon, links, manager_task) = status_daemon(store, directory.path()).await;
        let peer = DeviceId::new("fedcba9876543210fedcba9876543210").expect("a device id");
        let (prompt, mut decision_rx) = pending_prompt(&peer);
        daemon.peers.insert_prompt_for_test(peer.clone(), prompt);

        let (reply, reply_rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::PairingDecision {
                device_id: peer.clone(),
                accept: true,
                fingerprint: "ef".repeat(32),
                reply,
            })
            .await;
        assert!(
            matches!(
                reply_rx.await.expect("the daemon replies"),
                ControlResponse::Err { message } if message.contains("pairing request changed")
            ),
            "a decision for an older certificate is refused"
        );
        assert!(
            matches!(
                decision_rx.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ),
            "the stale decision leaves the prompt open"
        );

        let (reply, reply_rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::PairingDecision {
                device_id: peer,
                accept: true,
                fingerprint: prompt_fingerprint(),
                reply,
            })
            .await;
        assert_eq!(
            reply_rx.await.expect("the daemon replies"),
            ControlResponse::Decided,
            "the matching fingerprint still answers the prompt"
        );
        assert_eq!(
            decision_rx.await.expect("the prompt takes the answer"),
            PairingDecision::Accept
        );

        links.shutdown();
        let _ = manager_task.await;
    }

    #[tokio::test]
    async fn status_lists_the_pending_pairings() {
        let directory = tempfile::tempdir().expect("create the test state directory");
        let store =
            Arc::new(Store::open(directory.path().join("state.db")).expect("open the store"));
        let (mut daemon, links, manager_task) = status_daemon(store, directory.path()).await;
        let peer = DeviceId::new("fedcba9876543210fedcba9876543210").expect("a device id");
        let (prompt, _decision_rx) = pending_prompt(&peer);
        daemon.peers.insert_prompt_for_test(peer.clone(), prompt);

        let status = daemon.status().await.expect("build the status");
        assert_eq!(status.pending_pairings.len(), 1);
        assert_eq!(status.pending_pairings[0].device_id, peer);
        assert_eq!(status.pending_pairings[0].device_name, "Pixel");
        assert_eq!(status.pending_pairings[0].fingerprint, "ab".repeat(32));

        links.shutdown();
        let _ = manager_task.await;
    }

    #[tokio::test]
    async fn disconnect_clears_the_device_transfers() {
        let directory = tempfile::tempdir().expect("create the test state directory");
        let store =
            Arc::new(Store::open(directory.path().join("state.db")).expect("open the store"));
        let (mut daemon, links, manager_task) = status_daemon(store, directory.path()).await;
        let peer = DeviceId::new("fedcba9876543210fedcba9876543210").expect("a device id");
        daemon.transfers.insert(
            (peer.clone(), 1),
            TransferSummary {
                device_id: peer.clone(),
                transfer_id: 1,
                bytes: 1024,
                total: Some(4096),
                filename: Some("test.bin".to_string()),
                direction: Some("inbound".to_string()),
            },
        );

        daemon
            .handle_link_event(LinkEvent::Disconnected {
                device_id: peer,
                reason: "link closed".to_string(),
            })
            .await;
        assert!(
            daemon.transfers.is_empty(),
            "a mid-transfer disconnect drops the row"
        );

        links.shutdown();
        let _ = manager_task.await;
    }

    #[tokio::test]
    async fn load_plugin_overrides_reads_persisted_disables() {
        let directory = tempfile::tempdir().expect("create the test state directory");
        let store =
            Arc::new(Store::open(directory.path().join("state.db")).expect("open the store"));
        let peer = DeviceId::new("fedcba9876543210fedcba9876543210").expect("a device id");
        store
            .record_authenticated_identity(peer.as_str(), "Pixel", "phone")
            .expect("insert peer device");
        store
            .set_plugin_enabled(peer.as_str(), "ping", false)
            .expect("disable ping");
        store
            .set_plugin_enabled(peer.as_str(), "battery", true)
            .expect("explicitly enable battery");
        let (daemon, links, manager_task) =
            status_daemon(Arc::clone(&store), directory.path()).await;

        let overrides = daemon.load_plugin_overrides(&peer).await;
        assert!(
            overrides.contains(&("ping", false)),
            "persisted disable is loaded: {overrides:?}"
        );
        assert!(
            overrides.contains(&("battery", true)),
            "persisted enable is loaded: {overrides:?}"
        );

        links.shutdown();
        let _ = manager_task.await;
    }

    fn test_peer_link(
        device_id: &DeviceId,
    ) -> (
        Identity,
        PeerCertificate,
        LinkHandle,
        mpsc::Receiver<Packet>,
    ) {
        let peer_tls = TlsIdentity::generate(device_id.clone()).expect("generate peer certificate");
        let cert = PeerCertificate::parse(peer_tls.cert_der()).expect("parse peer cert");
        let identity = Identity::new(
            device_id.clone(),
            DeviceName::new("Pixel"),
            DeviceType::Phone,
            handfast_proto::Capabilities::default(),
            Some(1716),
        );
        let (tx, rx) = mpsc::channel(32);
        (
            identity,
            cert,
            LinkHandle::from_channel(device_id.clone(), tx),
            rx,
        )
    }

    #[tokio::test]
    async fn incoming_pair_false_never_opens_prompt_and_cancels_open_prompt() {
        let directory = tempfile::tempdir().expect("create the test state directory");
        let store =
            Arc::new(Store::open(directory.path().join("state.db")).expect("open the store"));
        let (mut daemon, links, manager_task) =
            status_daemon(Arc::clone(&store), directory.path()).await;
        let peer_id = DeviceId::new("fedcba9876543210fedcba9876543210").expect("a device id");
        let (peer, cert, link, _outbound) = test_peer_link(&peer_id);

        daemon
            .handle_link_event(LinkEvent::Connected {
                peer: peer.clone(),
                certificate: cert.clone(),
                remote_addr: SocketAddr::from(([127, 0, 0, 1], 1716)),
                link: link.clone(),
                paired: false,
            })
            .await;

        // Unsolicited pair:false while unpaired must never open a prompt.
        daemon
            .handle_pairing_request(peer.clone(), PairingRequest::reject(), link.clone(), false)
            .await;
        assert!(
            !daemon.peers.has_any_prompts(),
            "incoming pair:false must never open a prompt"
        );

        // Open a real v8 request -> verify 8-char uppercase hex verification_key.
        let ts = unix_now().expect("unix clock");
        daemon
            .handle_pairing_request(
                peer.clone(),
                PairingRequest::request(ts),
                link.clone(),
                false,
            )
            .await;
        let summary = daemon
            .peers
            .prompt_summary(&peer_id)
            .expect("prompt opened");
        let expected_key = daemon.tls.verification_key(&cert, Some(ts));
        assert_eq!(
            summary.verification_key.as_deref(),
            Some(expected_key.as_str())
        );
        assert_eq!(expected_key.len(), 8);

        // Incoming pair:false cancels the open prompt.
        daemon
            .handle_pairing_request(peer, PairingRequest::reject(), link, false)
            .await;
        assert!(
            !daemon.peers.has_any_prompts(),
            "incoming pair:false cancels the pending prompt"
        );

        links.shutdown();
        let _ = manager_task.await;
    }

    #[tokio::test]
    async fn outbound_pair_request_accept_and_unpair_flow() {
        use std::net::Ipv4Addr;

        use handfast_net::PayloadLimits;
        use handfast_proto::Capabilities;
        use handfast_testkit::peer::PeerConfig;
        use handfast_testkit::tls_peer::{dial, TlsPeerConfig, TlsVersion};

        let directory = tempfile::tempdir().expect("create the test state directory");
        let store =
            Arc::new(Store::open(directory.path().join("state.db")).expect("open the store"));
        let local_id = DeviceId::new("ffeeddccbbaa99887766554433221100").expect("valid local ID");
        let tls =
            Arc::new(TlsIdentity::generate(local_id.clone()).expect("generate the local identity"));
        let local = Arc::new(
            LocalEndpoint::new(
                Arc::clone(&tls),
                Identity::new(
                    local_id.clone(),
                    DeviceName::new("Outbound pairing test"),
                    DeviceType::Desktop,
                    Capabilities::default(),
                    Some(1716),
                ),
            )
            .expect("the IDs match"),
        );
        let listener = LinkListener::bind_in_range(1716, Arc::clone(&tls))
            .await
            .expect("bind a listener in the KDE Connect range");
        let address = SocketAddr::from((
            Ipv4Addr::LOCALHOST,
            listener.local_addr().expect("bound addr").port(),
        ));
        let (link_tx, mut link_rx) = mpsc::channel(16);
        let (share_tx, _share_rx) = mpsc::channel(16);
        let (links, manager_task) = LinkManager::start(
            listener,
            local,
            TrustTable::default(),
            LinkLimits::default(),
            link_tx,
            share_tx,
        );
        let (events, _events_rx) = mpsc::channel(16);
        let (prompt_tx, mut prompt_rx) = mpsc::channel(8);
        let prompt_task = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Some(req) = prompt_rx.recv().await {
                held.push(req);
            }
        });
        let (shutdown, _shutdown_rx) = oneshot::channel();
        let mut daemon = Daemon {
            store: Arc::clone(&store),
            tls: Arc::clone(&tls),
            registry: Arc::new(handfast_plugins::registry()),
            plugin_config: Arc::new(PluginConfig::new()),
            desktop: Desktop::default(),
            links: links.clone(),
            payloads: Arc::new(PayloadService::new(
                Arc::clone(&tls),
                PayloadLimits::default(),
            )),
            limits: ShareLimits::default(),
            events,
            peers: PeerRegistry::default(),
            prompt_tx,
            prompt_task,
            started_at: Instant::now(),
            identity: IdentitySummary {
                device_id: local_id.clone(),
                device_name: "Outbound pairing test".to_string(),
                device_type: "desktop".to_string(),
                fingerprint: "00".repeat(32),
                tcp_port: 1716,
            },
            incoming_dir: directory.path().join("incoming"),
            config_file: directory.path().join("plugins.toml"),
            log_file: directory.path().join("handfast.log"),
            connected: HashMap::new(),
            transfers: HashMap::new(),
            gui_cache: DaemonGuiCache::default(),
            active_links: None,
            shutdown: Some(shutdown),
        };

        let mut peer_identity = PeerConfig::client();
        peer_identity.device_id = "fedcba9876543210fedcba9876543210".to_string();
        let peer_config =
            TlsPeerConfig::ecdsa(peer_identity, TlsVersion::Both).expect("build testkit peer");
        let peer_id = DeviceId::new(&peer_config.identity.device_id).expect("valid peer ID");
        let peer_cert =
            PeerCertificate::parse(peer_config.cert_der()).expect("parse peer certificate");

        let mut peer = dial(address, local_id.as_str(), &peer_config)
            .await
            .expect("peer connects");
        let connected = tokio::time::timeout(Duration::from_secs(5), link_rx.recv())
            .await
            .expect("Connected arrives")
            .expect("manager running");
        daemon.handle_link_event(connected).await;

        let (reply, reply_rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::PairRequest {
                device_id: peer_id.clone(),
                reply,
            })
            .await;
        let response = reply_rx.await.expect("daemon replies");
        let ControlResponse::PairRequested { verification_key } = response else {
            panic!("expected PairRequested, got {response:?}");
        };
        assert_eq!(verification_key.len(), 8);
        assert!(verification_key
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b)));

        let sent = tokio::time::timeout(Duration::from_secs(5), peer.recv())
            .await
            .expect("pair request arrives on wire")
            .expect("wire read ok")
            .expect("packet present");
        assert_eq!(sent.ptype, handfast_proto::types::PAIR);
        assert_eq!(sent.body.get("pair"), Some(&serde_json::json!(true)));
        let ts = sent
            .body
            .get("timestamp")
            .and_then(serde_json::Value::as_i64)
            .expect("v8 timestamp");
        assert_eq!(
            verification_key,
            daemon.tls.verification_key(&peer_cert, Some(ts))
        );

        // Peer accepts our outbound pairing request -> pins cert & starts session.
        peer.send(&peer_config.identity.pair_packet(true, None))
            .await
            .expect("send pairing accept");
        let pair_event = tokio::time::timeout(Duration::from_secs(5), link_rx.recv())
            .await
            .expect("PairingRequest arrives")
            .expect("manager running");
        daemon.handle_link_event(pair_event).await;
        assert!(daemon.peers.has_session(&peer_id), "session started");
        assert!(
            store
                .trust_table()
                .expect("read trust table")
                .iter()
                .any(|(id, _)| id == peer_id.as_str()),
            "pin persisted"
        );

        // Dispatch an outbound PluginAction through DaemonCommand::PluginAction.
        let (reply, reply_rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::PluginAction {
                device_id: peer_id.clone(),
                action: handfast_runtime::PluginAction::Ping {
                    message: Some("hi".to_string()),
                },
                reply,
            })
            .await;
        assert_eq!(
            reply_rx.await.expect("action replies"),
            ControlResponse::ActionOk
        );
        let mut saw_ping = false;
        for _ in 0..16 {
            if let Ok(Ok(Some(pkt))) =
                tokio::time::timeout(Duration::from_millis(500), peer.recv()).await
            {
                if pkt.ptype == handfast_proto::types::PING {
                    saw_ping = true;
                    break;
                }
            } else {
                break;
            }
        }
        assert!(saw_ping, "ping action sent on wire");

        // Unpair via DaemonCommand::Unpair -> sends pair:false & clears pin.
        let (reply, reply_rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::Unpair {
                device_id: peer_id.clone(),
                reply,
            })
            .await;
        assert_eq!(
            reply_rx.await.expect("unpair replies"),
            ControlResponse::Unpaired
        );
        assert!(!daemon.peers.has_session(&peer_id));
        assert!(store.trust_table().expect("read trust table").is_empty());

        let _ = peer.close().await;
        links.shutdown();
        let _ = manager_task.await;
    }

    #[tokio::test]
    async fn gui_snapshot_plugin_toggles_and_save_config_work_end_to_end() {
        use handfast_net::{PayloadLimits, TlsIdentity};
        use handfast_proto::Capabilities;

        let directory = tempfile::tempdir().expect("temp dir");
        let store = Arc::new(Store::open(directory.path().join("state.db")).expect("open store"));
        let local_id = DeviceId::new("0123456789abcdef0123456789abcdef").expect("local id");
        let peer_id = DeviceId::new("fedcba9876543210fedcba9876543210").expect("peer id");
        store
            .record_authenticated_identity(peer_id.as_str(), "Phone", "phone")
            .expect("record peer");
        store
            .set_trusted(peer_id.as_str(), Some([0xAB; 32]))
            .expect("trust peer");

        let tls = Arc::new(TlsIdentity::generate(local_id.clone()).expect("generate tls"));
        let listener = LinkListener::bind_in_range(1716, Arc::clone(&tls))
            .await
            .expect("bind listener");
        let local_identity = Identity::new(
            local_id.clone(),
            DeviceName::new("Config test"),
            DeviceType::Desktop,
            Capabilities::default(),
            Some(listener.local_addr().expect("addr").port()),
        );
        let local = Arc::new(LocalEndpoint::new(Arc::clone(&tls), local_identity).expect("local"));
        let (link_tx, _link_rx) = mpsc::channel(8);
        let (share_tx, _share_rx) = mpsc::channel(8);
        let (links, manager_task) = LinkManager::start(
            listener,
            local,
            TrustTable::default(),
            LinkLimits::default(),
            link_tx,
            share_tx,
        );
        let (events, _events_rx) = mpsc::channel(8);
        let (prompt_tx, mut prompt_rx) = mpsc::channel(8);
        let prompt_task = tokio::spawn(async move { while prompt_rx.recv().await.is_some() {} });
        let (shutdown, _shutdown_rx) = oneshot::channel();
        let mut daemon = Daemon {
            store: Arc::clone(&store),
            tls: Arc::clone(&tls),
            registry: Arc::new(handfast_plugins::registry()),
            plugin_config: Arc::new(PluginConfig::new()),
            desktop: Desktop::default(),
            links: links.clone(),
            payloads: Arc::new(PayloadService::new(
                Arc::clone(&tls),
                PayloadLimits::default(),
            )),
            limits: ShareLimits::default(),
            events,
            peers: PeerRegistry::default(),
            prompt_tx,
            prompt_task,
            started_at: Instant::now(),
            identity: IdentitySummary {
                device_id: local_id,
                device_name: "Config test".to_string(),
                device_type: "desktop".to_string(),
                fingerprint: "00".repeat(32),
                tcp_port: 1716,
            },
            incoming_dir: directory.path().join("incoming"),
            config_file: directory.path().join("plugins.toml"),
            log_file: directory.path().join("handfast.log"),
            connected: HashMap::new(),
            transfers: HashMap::new(),
            gui_cache: DaemonGuiCache::default(),
            active_links: None,
            shutdown: Some(shutdown),
        };

        // Global and per-device plugin toggles persist cleanly and reject unknown plugins.
        let (reply, rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::SetGlobalPluginEnabled {
                plugin: "nonexistent".to_string(),
                enabled: Some(false),
                reply,
            })
            .await;
        assert!(matches!(
            rx.await.expect("reply"),
            ControlResponse::Err { .. }
        ));

        let (reply, rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::SetGlobalPluginEnabled {
                plugin: "ping".to_string(),
                enabled: Some(false),
                reply,
            })
            .await;
        assert_eq!(rx.await.expect("reply"), ControlResponse::PluginUpdated);

        let (reply, rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::SetDevicePluginEnabled {
                device_id: peer_id.clone(),
                plugin: "ping".to_string(),
                enabled: Some(true),
                reply,
            })
            .await;
        assert_eq!(rx.await.expect("reply"), ControlResponse::PluginUpdated);

        // SaveConfig writes plugins.toml, persists settings, and flags restart_required.
        let new_incoming = directory.path().join("custom-incoming");
        std::fs::create_dir_all(&new_incoming).expect("create incoming dir");
        let (reply, rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::SaveConfig {
                config: SaveConfigRequest {
                    device_name: Some("Lab Desktop".to_string()),
                    incoming_dir: Some(new_incoming.clone()),
                    run_commands: vec![RunCommandEntry {
                        key: "hi".to_string(),
                        name: "Say Hi".to_string(),
                        command: "echo hello".to_string(),
                    }],
                    send_notifications_apps: vec!["firefox".to_string()],
                    contacts_directory: None,
                    mmtelephony_enabled: false,
                },
                reply,
            })
            .await;
        assert_eq!(
            rx.await.expect("reply"),
            ControlResponse::ConfigSaved {
                restart_required: true
            }
        );

        // GuiSnapshot reflects all 31 plugins, overrides, and saved config.
        let (reply, rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::GuiSnapshot { reply })
            .await;
        let ControlResponse::GuiSnapshot { snapshot } = rx.await.expect("reply") else {
            panic!("expected GuiSnapshot response");
        };
        assert_eq!(snapshot.roster_plugins.len(), 31);
        assert_eq!(
            snapshot.global_plugin_overrides,
            vec![("ping".to_string(), false)]
        );
        assert_eq!(
            snapshot.device_plugin_overrides,
            vec![(peer_id.clone(), vec![("ping".to_string(), true)])]
        );
        assert_eq!(
            snapshot.config.configured_device_name.as_deref(),
            Some("Lab Desktop")
        );
        assert_eq!(snapshot.config.configured_incoming_dir, Some(new_incoming));
        assert_eq!(snapshot.config.run_commands.len(), 1);
        assert_eq!(snapshot.config.send_notifications_apps, vec!["firefox"]);

        // GuiSnapshotIfChanged returns a full revision when `since_revision == 0`
        // and short-circuits to `GuiSnapshotUnchanged` when polled with that revision.
        let (reply, rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::GuiSnapshotIfChanged {
                since_revision: 0,
                reply,
            })
            .await;
        let ControlResponse::GuiSnapshotRevision {
            revision: rev1,
            snapshot: snap1,
        } = rx.await.expect("reply")
        else {
            panic!("expected GuiSnapshotRevision response");
        };
        assert!(rev1 >= 1);
        assert_eq!(
            snap1.global_plugin_overrides,
            snapshot.global_plugin_overrides
        );

        let (reply, rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::GuiSnapshotIfChanged {
                since_revision: rev1,
                reply,
            })
            .await;
        let ControlResponse::GuiSnapshotUnchanged {
            revision: rev_same, ..
        } = rx.await.expect("reply")
        else {
            panic!("expected GuiSnapshotUnchanged response");
        };
        assert_eq!(rev_same, rev1);

        // Clearing per-device override falls back to global override and bumps revision.
        let (reply, rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::SetDevicePluginEnabled {
                device_id: peer_id.clone(),
                plugin: "ping".to_string(),
                enabled: None,
                reply,
            })
            .await;
        assert_eq!(rx.await.expect("reply"), ControlResponse::PluginUpdated);

        let (reply, rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::GuiSnapshotIfChanged {
                since_revision: rev1,
                reply,
            })
            .await;
        let ControlResponse::GuiSnapshotRevision {
            revision: rev2,
            snapshot: snap2,
        } = rx.await.expect("reply")
        else {
            panic!("expected GuiSnapshotRevision after mutation");
        };
        assert!(rev2 > rev1);
        assert!(snap2.device_plugin_overrides.is_empty());
        assert_eq!(
            store
                .effective_plugin_enabled(peer_id.as_str(), "ping")
                .expect("effective"),
            Some(false)
        );

        // Unsupported host plugins (Desktop::default() has no presenter adapter)
        // reject explicit Some(true) but accept None reset cleanly.
        let (reply, rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::SetDevicePluginEnabled {
                device_id: peer_id.clone(),
                plugin: "presenter".to_string(),
                enabled: Some(true),
                reply,
            })
            .await;
        assert!(matches!(
            rx.await.expect("reply"),
            ControlResponse::Err { .. }
        ));

        let (reply, rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::SetDevicePluginEnabled {
                device_id: peer_id.clone(),
                plugin: "presenter".to_string(),
                enabled: None,
                reply,
            })
            .await;
        assert_eq!(rx.await.expect("reply"), ControlResponse::PluginUpdated);

        // Relative incoming_dir and contacts_directory are rejected by SaveConfig.
        let (reply, rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::SaveConfig {
                config: SaveConfigRequest {
                    incoming_dir: Some(PathBuf::from("relative/incoming")),
                    ..SaveConfigRequest::default()
                },
                reply,
            })
            .await;
        assert!(matches!(
            rx.await.expect("reply"),
            ControlResponse::Err { .. }
        ));

        let (reply, rx) = oneshot::channel();
        daemon
            .handle_command(DaemonCommand::SaveConfig {
                config: SaveConfigRequest {
                    contacts_directory: Some(PathBuf::from("relative/contacts")),
                    ..SaveConfigRequest::default()
                },
                reply,
            })
            .await;
        assert!(matches!(
            rx.await.expect("reply"),
            ControlResponse::Err { .. }
        ));

        links.shutdown();
        let _ = manager_task.await;
    }

    #[tokio::test]
    async fn incoming_unpair_from_paired_peer_clears_pin_and_tears_down_peer_slot() {
        let directory = tempfile::tempdir().expect("create the test state directory");
        let store =
            Arc::new(Store::open(directory.path().join("state.db")).expect("open the store"));
        let (mut daemon, links, manager_task) =
            status_daemon(Arc::clone(&store), directory.path()).await;
        let peer_id = DeviceId::new("fedcba9876543210fedcba9876543210").expect("a device id");
        let (peer, cert, link, mut outbound) = test_peer_link(&peer_id);
        let pin = cert.fingerprint();

        store
            .record_authenticated_identity(peer_id.as_str(), "Pixel", "phone")
            .expect("record peer");
        store
            .set_trusted(peer_id.as_str(), Some(*pin.as_bytes()))
            .expect("pin peer");

        daemon
            .handle_link_event(LinkEvent::Connected {
                peer: peer.clone(),
                certificate: cert,
                remote_addr: SocketAddr::from(([127, 0, 0, 1], 1716)),
                link: link.clone(),
                paired: true,
            })
            .await;
        assert!(daemon.peers.has_session(&peer_id));

        daemon
            .handle_pairing_request(peer, PairingRequest::unpair(), link, true)
            .await;

        assert!(
            !daemon.peers.has_session(&peer_id),
            "incoming unpair stops and removes the active session"
        );
        assert!(
            store.trust_table().expect("read trust table").is_empty(),
            "incoming unpair clears durable trust"
        );
        // Drain any initial plugin on_connect packets until we see the unpair reply.
        let mut saw_unpair = false;
        while let Ok(pkt) = outbound.try_recv() {
            if pkt.ptype == types::PAIR && pkt.body.get("pair") == Some(&serde_json::json!(false)) {
                saw_unpair = true;
            }
        }
        assert!(saw_unpair, "incoming unpair sends acknowledgement packet");

        links.shutdown();
        let _ = manager_task.await;
    }

    #[test]
    fn compact_telemetry_bounds_large_sms_and_notification_payloads() {
        use handfast_runtime::{DeviceTelemetry, NotificationTelemetry, SmsMessageItem};

        let mut tel = DeviceTelemetry::default();
        for i in 0..200 {
            tel.notifications.push(NotificationTelemetry {
                id: format!("n{i}"),
                app_name: "App".to_string(),
                title: "T".repeat(400),
                text: "B".repeat(2000),
                ..NotificationTelemetry::default()
            });
            tel.sms.messages.push(SmsMessageItem {
                id: Some(i),
                thread_id: 1,
                body: "M".repeat(4000),
                ..SmsMessageItem::default()
            });
        }

        let compacted = compact_telemetry(tel);
        assert_eq!(compacted.notifications.len(), 64);
        assert!(compacted.notifications[0].title.chars().count() <= 161);
        assert!(compacted.notifications[0].text.chars().count() <= 513);
        assert_eq!(compacted.sms.messages.len(), 128);
        assert_eq!(compacted.sms.messages[0].id, Some(72));
        assert!(compacted.sms.messages[0].body.chars().count() <= 1025);
    }

    #[tokio::test]
    async fn active_links_signal_suspends_discovery_when_connected_and_resumes_on_disconnect() {
        let directory = tempfile::tempdir().expect("create temp state dir");
        let store = Arc::new(Store::open(directory.path().join("state.db")).expect("open store"));
        let (mut daemon, links, manager_task) =
            status_daemon(Arc::clone(&store), directory.path()).await;
        let (active_tx, mut active_rx) = watch::channel(false);
        daemon.active_links = Some(active_tx);

        let peer_id = DeviceId::new("fedcba9876543210fedcba9876543210").expect("valid peer ID");
        let peer_tls = TlsIdentity::generate(peer_id.clone()).expect("peer tls");
        let peer_cert = PeerCertificate::parse(peer_tls.cert_der()).expect("parse peer cert");
        let (outbound_tx, _outbound_rx) = mpsc::channel(8);
        let link = handfast_net::LinkHandle::from_channel(peer_id.clone(), outbound_tx);
        let peer = Identity::new(
            peer_id.clone(),
            DeviceName::new("Phone"),
            DeviceType::Phone,
            handfast_proto::Capabilities::default(),
            Some(1716),
        );

        assert!(!*active_rx.borrow());
        daemon
            .handle_link_event(LinkEvent::Connected {
                peer,
                certificate: peer_cert,
                remote_addr: SocketAddr::from((std::net::Ipv4Addr::LOCALHOST, 1716)),
                link,
                paired: true,
            })
            .await;
        assert!(
            *active_rx.borrow_and_update(),
            "connecting a peer must signal active_links=true so discovery timer suspends"
        );

        daemon
            .handle_link_event(LinkEvent::Disconnected {
                device_id: peer_id,
                reason: "closed".to_string(),
            })
            .await;
        assert!(
            !*active_rx.borrow_and_update(),
            "disconnecting the last peer must signal active_links=false so discovery resumes"
        );

        links.shutdown();
        let _ = manager_task.await;
    }
}
