//! Background control-plane, file-share, doctor, service, and updater worker
//! for the Linux Rune desktop GUI.
//!
//! The UI thread never blocks on Unix sockets, file transfers, `systemctl`
//! subprocesses, `state.db` doctor checks, clipboard I/O, or GitHub HTTPS
//! requests. [`spawn_worker`] runs a revision-gated (`GuiSnapshotIfChanged`)
//! adaptive polling loop (`1s -> 2.5s -> 4s` visible, `3s -> 10s -> 15s` hidden)
//! and spawns isolated background threads for long-running operations.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use handfast_proto::DeviceId;
use handfast_runtime::{PluginAction, SftpCredentials};

use crate::control::{
    synthesize_legacy_snapshot, ControlClient, ControlError, DaemonStatus, GuiSnapshot,
    SaveConfigRequest,
};
use crate::doctor::{self, DoctorReport};
use crate::icon::TrayIconState;
use crate::service::{self, ServiceStatus, SystemCommands};
use crate::tray::{TrayDevice, TrayPendingPairing, TraySnapshot};
use crate::update::{self, Applied, Check};

use super::widgets::ToastKind;

/// Default log filename inside `data_dir`.
pub const LOG_FILE: &str = "handfast.log";

/// Maximum top-level regular files expanded from dropped or picked folders in one share batch.
pub const MAX_FOLDER_EXPANSION_FILES: usize = 100;

/// High-level daemon connection state rendered by the GUI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonState {
    /// Initial poll has not completed yet.
    Unknown,
    /// No daemon is listening on the local control endpoint.
    Stopped,
    /// Connected to a running daemon with an enriched snapshot.
    Running(Box<GuiSnapshot>),
    /// Control endpoint exists or failed with an unexpected error.
    Unreachable(String),
}

/// Completed outbound file-transfer record retained for the session history table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransferHistoryItem {
    /// Sequential item number within this GUI session.
    pub id: u64,
    /// Target peer device ID.
    pub device_id: DeviceId,
    /// Base filename of the shared file.
    pub file_name: String,
    /// Result: transferred byte count on `Ok`, failure reason on `Err`.
    pub outcome: Result<u64, String>,
}

/// Progress snapshot for a multi-file outbound share batch (supports `Cancel Remaining`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BatchTransferProgress {
    /// Whether a multi-file batch is currently streaming off-thread.
    pub active: bool,
    /// Number of files completed so far in the current batch.
    pub completed: usize,
    /// Total files queued in the current batch.
    pub total: usize,
}

/// Result of expanding user-selected or dropped file and folder paths.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExpandedSharePaths {
    /// Ordered list of regular file paths ready to stream.
    pub files: Vec<PathBuf>,
    /// Whether folder expansion hit [`MAX_FOLDER_EXPANSION_FILES`] and truncated remaining entries.
    pub truncated: bool,
    /// Count of subdirectories, symlinks, or special files skipped during top-level folder expansion.
    pub skipped_non_files: usize,
}

/// Expand any directories in `paths` into their sorted top-level regular files,
/// bounded to [`MAX_FOLDER_EXPANSION_FILES`] (`<= 100` files) without recursing
/// into subdirectories or following directory symlinks.
pub fn expand_share_paths(paths: &[PathBuf]) -> Result<ExpandedSharePaths, String> {
    let mut out = ExpandedSharePaths::default();

    for path in paths {
        let sym_meta = std::fs::symlink_metadata(path)
            .map_err(|err| format!("Cannot access {}: {err}", path.display()))?;
        if sym_meta.file_type().is_symlink() {
            out.skipped_non_files += 1;
            continue;
        }
        if sym_meta.is_file() {
            out.files.push(path.clone());
            continue;
        }
        if sym_meta.is_dir() {
            let entries = std::fs::read_dir(path)
                .map_err(|err| format!("Cannot read folder {}: {err}", path.display()))?;
            let mut dir_files = Vec::new();
            for entry_res in entries {
                let entry =
                    entry_res.map_err(|err| format!("Error reading {}: {err}", path.display()))?;
                let ft = entry
                    .file_type()
                    .map_err(|err| format!("Cannot inspect {}: {err}", entry.path().display()))?;
                if ft.is_file() && !ft.is_symlink() {
                    dir_files.push(entry.path());
                } else {
                    out.skipped_non_files += 1;
                }
            }
            dir_files.sort();

            for file_path in dir_files {
                if out.files.len() >= MAX_FOLDER_EXPANSION_FILES {
                    out.truncated = true;
                    break;
                }
                out.files.push(file_path);
            }
            if out.truncated {
                break;
            }
            continue;
        }
        out.skipped_non_files += 1;
    }

    Ok(out)
}

/// Compute the next adaptive status-polling delay given the configured `base`
/// interval, window visibility (`hidden`), consecutive unchanged revision streak
/// (`idle_streak`), and whether payload transfers are actively streaming.
///
/// - Active transfers: never backs off (`base`, minimum `250ms`).
/// - Visible idle backoff: `1s -> 2.5s -> 4s` (respecting larger custom `base`).
/// - Hidden idle backoff: `3s -> 10s -> 15s` (respecting larger custom `base`).
#[must_use]
pub fn next_adaptive_poll_delay(
    base: Duration,
    hidden: bool,
    idle_streak: u32,
    has_active_transfers: bool,
) -> Duration {
    let clamped_base = base.max(Duration::from_millis(250));
    if has_active_transfers || idle_streak < 2 {
        return clamped_base;
    }
    let floor = if hidden {
        if idle_streak < 5 {
            Duration::from_secs(10)
        } else {
            Duration::from_secs(15)
        }
    } else if idle_streak < 5 {
        Duration::from_millis(2500)
    } else {
        Duration::from_secs(4)
    };
    clamped_base.max(floor)
}

/// Compute the backoff cooldown before retrying an automatic daemon start after
/// `consecutive_failures` failed attempts (`3s -> 10s -> 30s`).
#[must_use]
pub const fn auto_start_retry_delay(consecutive_failures: u32) -> Duration {
    match consecutive_failures {
        0 => Duration::from_secs(3),
        1 => Duration::from_secs(10),
        _ => Duration::from_secs(30),
    }
}

/// Return `true` when the GUI worker should automatically start a stopped daemon:
/// enabled by default while the app is running unless the user explicitly stopped
/// the daemon, a spawned daemon child is already live, or the retry cooldown has
/// not yet elapsed.
#[must_use]
pub fn should_auto_start_daemon(
    user_stopped: bool,
    has_live_child: bool,
    next_allowed_at: Option<Instant>,
    now: Instant,
) -> bool {
    if user_stopped || has_live_child {
        return false;
    }
    next_allowed_at.is_none_or(|allowed| now >= allowed)
}

/// Snapshot of host autostart registration and firewall status queried off-thread.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServiceInfo {
    /// Service installation and daemon running state, when queryable.
    pub status: Option<ServiceStatus>,
    /// `Some(true)` when host firewall rules are detected, `Some(false)` when
    /// absent, `None` on platforms without a queryable firewall profile.
    pub firewall_present: Option<bool>,
    /// Platform-appropriate elevated firewall setup commands for clipboard copy.
    pub firewall_commands: String,
    /// Optional error message if querying service state failed.
    pub error: Option<String>,
}

/// Commands sent from the UI thread (or system tray) to the background worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerCommand {
    /// Start the local daemon if not already running.
    Start,
    /// Gracefully stop the running daemon via `ControlRequest::Shutdown`.
    Stop,
    /// Stop the running daemon and immediately start a fresh instance.
    Restart,
    /// Trigger an immediate full `GuiSnapshot` poll.
    Refresh,
    /// Adjust the base background status poll cadence.
    SetPollInterval(Duration),
    /// Inform the worker whether the GUI window is hidden/minimized to tray for adaptive backoff.
    SetWindowHidden(bool),
    /// Toggle whether newly discovered pairing prompts emit OS desktop notifications.
    SetDesktopAlerts(bool),
    /// Accept or reject an incoming pairing request.
    PairingDecision {
        /// Peer device ID.
        device_id: DeviceId,
        /// `true` to accept, `false` to reject.
        accept: bool,
        /// Certificate SHA-256 hex fingerprint observed by the user.
        fingerprint: String,
    },
    /// Send an outbound protocol v8 pairing request.
    PairRequest {
        /// Target connected unpaired device ID.
        device_id: DeviceId,
    },
    /// Unpair a paired device or cancel a pending pairing prompt.
    Unpair {
        /// Target device ID.
        device_id: DeviceId,
    },
    /// Execute a typed outbound plugin action on a connected paired device.
    PluginAction {
        /// Target device ID.
        device_id: DeviceId,
        /// Outbound action payload (supports all 34 `PluginAction` variants including
        /// `MprisSetPosition`, `MprisSetLoopStatus`, and `MprisSetShuffle`).
        action: PluginAction,
        /// Whether to suppress routine success toast noise (e.g. pointer moves, seeks).
        quiet: bool,
    },
    /// Stream one or more local files (or top-level folders `<= 100` files) off-thread.
    ShareFiles {
        /// Target device ID.
        device_id: DeviceId,
        /// Local file or folder paths to send.
        paths: Vec<PathBuf>,
    },
    /// Cancel an active or queued inbound or outbound payload transfer on the daemon.
    CancelTransfer {
        /// Connected paired device ID.
        device_id: DeviceId,
        /// Transfer identifier from `TransferSummary::transfer_id`.
        transfer_id: u64,
    },
    /// Abort any remaining queued files in an active multi-file `ShareFiles` batch.
    CancelRemainingBatch,
    /// Update or clear (`None`) a global default plugin inclusion override.
    SetGlobalPluginEnabled {
        /// Canonical plugin name.
        plugin: String,
        /// `Some(true)` / `Some(false)`, or `None` to clear global override.
        enabled: Option<bool>,
    },
    /// Update or clear (`None`) a per-device plugin inclusion override.
    SetDevicePluginEnabled {
        /// Target paired device ID.
        device_id: DeviceId,
        /// Canonical plugin name.
        plugin: String,
        /// `Some(true)` / `Some(false)`, or `None` to inherit global default.
        enabled: Option<bool>,
    },
    /// Atomically validate and save `plugins.toml` and persisted daemon settings.
    SaveConfig {
        /// Edited configuration payload.
        config: SaveConfigRequest,
    },
    /// Fetch on-demand SFTP session credentials for a connected device.
    GetSftpCredentials {
        /// Target device ID.
        device_id: DeviceId,
    },
    /// Run `handfast doctor` health checks (and optional offline `state.db` compaction) off-thread.
    RunDoctor {
        /// Whether to compact `state.db` when the daemon is stopped.
        compact_store: bool,
    },
    /// Query autostart task/unit registration and firewall status off-thread.
    QueryService,
    /// Install and start the per-user autostart task/unit off-thread.
    InstallService,
    /// Uninstall the per-user autostart task/unit off-thread.
    UninstallService,
    /// Check GitHub Releases for a newer Handfast binary off-thread.
    CheckUpdates,
    /// Download, verify, and apply the latest update off-thread.
    ApplyUpdate,
    /// Read plain text from the local OS clipboard off-thread.
    ReadLocalClipboard,
}

impl WorkerCommand {
    /// Build a quiet `MprisSetPosition` command for interactive seek sliders.
    #[must_use]
    pub fn mpris_set_position(device_id: DeviceId, player: String, position_ms: i64) -> Self {
        Self::PluginAction {
            device_id,
            action: PluginAction::MprisSetPosition {
                player,
                position_ms: position_ms.max(0),
            },
            quiet: true,
        }
    }

    /// Build a quiet `MprisSetLoopStatus` command (`"None"`, `"Track"`, or `"Playlist"`).
    #[must_use]
    pub fn mpris_set_loop_status(
        device_id: DeviceId,
        player: String,
        loop_status: impl Into<String>,
    ) -> Self {
        Self::PluginAction {
            device_id,
            action: PluginAction::MprisSetLoopStatus {
                player,
                loop_status: loop_status.into(),
            },
            quiet: true,
        }
    }

    /// Build a quiet `MprisSetShuffle` command.
    #[must_use]
    pub fn mpris_set_shuffle(device_id: DeviceId, player: String, shuffle: bool) -> Self {
        Self::PluginAction {
            device_id,
            action: PluginAction::MprisSetShuffle { player, shuffle },
            quiet: true,
        }
    }
}

/// Asynchronous updates delivered from background worker threads to the UI loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerUpdate {
    /// Latest daemon status and telemetry snapshot.
    State(DaemonState),
    /// Transient user-facing toast message.
    Toast {
        /// Severity styling.
        kind: ToastKind,
        /// Short bold title.
        title: String,
        /// Descriptive body.
        message: String,
    },
    /// Outbound pairing SAS verification key returned by the daemon.
    PairVerificationKey {
        /// Target device ID.
        device_id: DeviceId,
        /// 8-character uppercase hex SAS verification key.
        key: String,
    },
    /// One background file transfer finished (succeeded or failed).
    TransferFinished {
        /// Target device ID.
        device_id: DeviceId,
        /// Base filename.
        file_name: String,
        /// Bytes sent or error message.
        result: Result<u64, String>,
    },
    /// Multi-file outbound batch progress update (drives `Cancel Remaining` UI).
    BatchProgress(BatchTransferProgress),
    /// Host configuration saved; `restart_required` indicates identity/path change.
    ConfigSaved {
        /// Whether a daemon restart is needed to apply identity or incoming folder changes.
        restart_required: bool,
    },
    /// On-demand SFTP credentials response.
    SftpCredentialsLoaded {
        /// Target device ID.
        device_id: DeviceId,
        /// Ephemeral credentials when SFTP is active on the peer.
        credentials: Option<SftpCredentials>,
    },
    /// Completed `handfast doctor` diagnostic report.
    DoctorFinished(DoctorReport),
    /// Refreshed background service and firewall status.
    ServiceSnapshot(ServiceInfo),
    /// Completed GitHub release check.
    UpdateChecked(Result<Check, String>),
    /// Completed binary self-update installation.
    UpdateApplied(Result<Applied, String>),
    /// Completed local OS clipboard text read.
    ClipboardLoaded(Result<Option<String>, String>),
}

/// Map a [`GuiSnapshot`] control result into [`DaemonState`].
#[must_use]
pub fn reduce_snapshot(result: Result<GuiSnapshot, ControlError>) -> DaemonState {
    match result {
        Ok(snapshot) => DaemonState::Running(Box::new(snapshot)),
        Err(ControlError::NotRunning) => DaemonState::Stopped,
        Err(error) => DaemonState::Unreachable(error.to_string()),
    }
}

/// Synthesize a backward-compatible [`GuiSnapshot`] from a bare [`DaemonStatus`].
#[must_use]
pub fn snapshot_from_status(status: DaemonStatus, data_dir: &Path) -> GuiSnapshot {
    synthesize_legacy_snapshot(status, data_dir)
}

/// Map a legacy `Result<DaemonStatus, ControlError>` into [`DaemonState`].
#[must_use]
pub fn reduce_status(result: Result<DaemonStatus, ControlError>, data_dir: &Path) -> DaemonState {
    reduce_snapshot(result.map(|status| snapshot_from_status(status, data_dir)))
}

/// Derive a [`TraySnapshot`] (icon badge state, connected device battery info,
/// and pending pairing actions) from [`DaemonState`] and window visibility.
#[must_use]
pub fn build_tray_snapshot(state: &DaemonState, window_visible: bool) -> TraySnapshot {
    match state {
        DaemonState::Unknown | DaemonState::Stopped | DaemonState::Unreachable(_) => TraySnapshot {
            icon_state: TrayIconState::Stopped,
            daemon_running: false,
            window_visible,
            connected_count: 0,
            devices: Vec::new(),
            pending_pairings: Vec::new(),
            incoming_dir: None,
        },
        DaemonState::Running(snapshot) => {
            let status = &snapshot.status;
            let connected_paired = status.paired.iter().filter(|d| d.connected).count();
            let icon_state = if !status.pending_pairings.is_empty() {
                TrayIconState::Attention
            } else if connected_paired > 0 {
                TrayIconState::Connected
            } else {
                TrayIconState::Idle
            };

            let devices = status
                .paired
                .iter()
                .map(|dev| {
                    let battery = snapshot
                        .telemetry
                        .iter()
                        .find(|(id, _)| id == &dev.device_id)
                        .and_then(|(_, tel)| tel.battery.as_ref());
                    let battery_charge = battery
                        .and_then(|b| b.charge)
                        .and_then(|pct| u8::try_from(pct.clamp(0, 100)).ok());
                    let battery_charging = battery.is_some_and(|b| b.charging);
                    TrayDevice {
                        device_id: dev.device_id.to_string(),
                        name: dev.device_name.clone(),
                        paired: true,
                        connected: dev.connected,
                        battery_charge,
                        battery_charging,
                    }
                })
                .collect();

            let pending_pairings = status
                .pending_pairings
                .iter()
                .map(|p| TrayPendingPairing {
                    device_id: p.device_id.to_string(),
                    name: p.device_name.clone(),
                    fingerprint: p.fingerprint.clone(),
                    verification_key: p
                        .verification_key
                        .clone()
                        .unwrap_or_else(|| "--------".to_string()),
                })
                .collect();

            TraySnapshot {
                icon_state,
                daemon_running: true,
                window_visible,
                connected_count: connected_paired,
                devices,
                pending_pairings,
                incoming_dir: Some(status.incoming_dir.clone()),
            }
        }
    }
}

/// Build the `handfast daemon` child process command.
#[must_use]
pub fn daemon_command(exe: &Path, data_dir: &Path) -> Command {
    let mut command = Command::new(exe);
    command
        .arg("daemon")
        .arg("--data-dir")
        .arg(data_dir)
        .arg("--log-file")
        .arg(data_dir.join(LOG_FILE))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

fn spawn_daemon(exe: &Path, data_dir: &Path) -> io::Result<Child> {
    daemon_command(exe, data_dir).spawn()
}

/// Spawn the background control worker thread.
pub fn spawn_worker(
    exe: PathBuf,
    data_dir: PathBuf,
    initial_poll: Duration,
    desktop_alerts: bool,
    on_wake: Option<Arc<dyn Fn() + Send + Sync>>,
) -> (Sender<WorkerCommand>, Receiver<WorkerUpdate>) {
    let (commands, command_rx) = mpsc::channel();
    let (updates, update_rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("handfast-gui-worker".to_string())
        .spawn(move || {
            worker_loop(
                &exe,
                &data_dir,
                initial_poll,
                desktop_alerts,
                &command_rx,
                &updates,
                on_wake,
            );
        })
        .ok();
    (commands, update_rx)
}

fn send_update(
    updates: &Sender<WorkerUpdate>,
    on_wake: &Option<Arc<dyn Fn() + Send + Sync>>,
    msg: WorkerUpdate,
) -> bool {
    let ok = updates.send(msg).is_ok();
    if ok {
        if let Some(wake) = on_wake {
            wake();
        }
    }
    ok
}

struct WorkerRuntime<'a> {
    exe: &'a Path,
    data_dir: &'a Path,
    control: &'a ControlClient,
    child: Option<Child>,
    poll_interval: Duration,
    window_hidden: bool,
    desktop_alerts: bool,
    last_revision: Option<u64>,
    cached_snapshot: Option<Box<GuiSnapshot>>,
    last_non_running: Option<DaemonState>,
    idle_streak: u32,
    user_stopped_daemon: bool,
    consecutive_auto_start_failures: u32,
    next_auto_start_at: Option<Instant>,
    batch_cancel: Arc<AtomicBool>,
    updates: &'a Sender<WorkerUpdate>,
    on_wake: &'a Option<Arc<dyn Fn() + Send + Sync>>,
}

impl WorkerRuntime<'_> {
    fn reset_revision(&mut self) {
        self.last_revision = None;
        self.idle_streak = 0;
    }

    fn poll_once(&mut self, alerted_pairings: &mut BTreeSet<(String, String)>) -> bool {
        if let Some(spawned) = self.child.as_mut() {
            if !matches!(spawned.try_wait(), Ok(None)) {
                self.child = None;
            }
        }

        match self.control.gui_snapshot_if_changed(self.last_revision) {
            Ok(res) if !res.changed && self.cached_snapshot.is_some() => {
                self.consecutive_auto_start_failures = 0;
                self.next_auto_start_at = None;
                self.idle_streak = self.idle_streak.saturating_add(1);
                if let Some(cached) = self.cached_snapshot.as_mut() {
                    let prev_minute = cached.status.uptime_secs / 60;
                    let next_minute = res.uptime_secs / 60;
                    cached.status.uptime_secs = res.uptime_secs;
                    if prev_minute != next_minute {
                        let state = DaemonState::Running(cached.clone());
                        return send_update(self.updates, self.on_wake, WorkerUpdate::State(state));
                    }
                }
                true
            }
            Ok(res) => {
                let snapshot = match res.snapshot {
                    Some(snap) => snap,
                    None => match self.control.gui_snapshot_with_fallback() {
                        Ok(fb) => fb.snapshot,
                        Err(err) => return self.emit_non_running(err, alerted_pairings),
                    },
                };
                self.consecutive_auto_start_failures = 0;
                self.next_auto_start_at = None;
                self.idle_streak = 0;
                self.last_non_running = None;
                self.last_revision = (res.revision > 0).then_some(res.revision);
                let boxed = Box::new(snapshot);
                self.cached_snapshot = Some(boxed.clone());
                let state = DaemonState::Running(boxed);
                maybe_alert_new_pairings(
                    &state,
                    self.desktop_alerts,
                    alerted_pairings,
                    self.updates,
                    self.on_wake,
                );
                send_update(self.updates, self.on_wake, WorkerUpdate::State(state))
            }
            Err(err) => self.emit_non_running(err, alerted_pairings),
        }
    }

    fn ensure_daemon_running(&mut self, now: Instant) {
        if !should_auto_start_daemon(
            self.user_stopped_daemon,
            self.child.is_some(),
            self.next_auto_start_at,
            now,
        ) {
            return;
        }
        self.next_auto_start_at = Some(now + auto_start_retry_delay(0));
        match spawn_daemon(self.exe, self.data_dir) {
            Ok(spawned) => {
                self.child = Some(spawned);
                self.consecutive_auto_start_failures = 0;
                self.idle_streak = 0;
            }
            Err(error) => {
                self.consecutive_auto_start_failures =
                    self.consecutive_auto_start_failures.saturating_add(1);
                self.next_auto_start_at =
                    Some(now + auto_start_retry_delay(self.consecutive_auto_start_failures));
                if self.consecutive_auto_start_failures == 1 {
                    let _ = send_update(
                        self.updates,
                        self.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Error,
                            title: "Start Failed".to_string(),
                            message: format!("Cannot start daemon: {error}"),
                        },
                    );
                }
            }
        }
    }

    fn emit_non_running(
        &mut self,
        err: ControlError,
        alerted_pairings: &mut BTreeSet<(String, String)>,
    ) -> bool {
        let not_running = matches!(err, ControlError::NotRunning);
        self.idle_streak = self.idle_streak.saturating_add(1);
        self.last_revision = None;
        self.cached_snapshot = None;
        alerted_pairings.clear();
        let next = reduce_snapshot(Err(err));
        let ok = if self.last_non_running.as_ref() == Some(&next) {
            true
        } else {
            self.last_non_running = Some(next.clone());
            send_update(self.updates, self.on_wake, WorkerUpdate::State(next))
        };
        if ok && not_running {
            self.ensure_daemon_running(Instant::now());
        }
        ok
    }

    fn current_poll_delay(&self) -> Duration {
        let has_active_transfers = self
            .cached_snapshot
            .as_ref()
            .is_some_and(|snap| !snap.status.transfers.is_empty());
        next_adaptive_poll_delay(
            self.poll_interval,
            self.window_hidden,
            self.idle_streak,
            has_active_transfers,
        )
    }
}

fn worker_loop(
    exe: &Path,
    data_dir: &Path,
    initial_poll: Duration,
    desktop_alerts: bool,
    commands: &Receiver<WorkerCommand>,
    updates: &Sender<WorkerUpdate>,
    on_wake: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    let control = match ControlClient::new(data_dir.to_path_buf()) {
        Ok(control) => control,
        Err(error) => {
            let _ = send_update(
                updates,
                &on_wake,
                WorkerUpdate::State(DaemonState::Unreachable(format!(
                    "cannot build the control client: {error}"
                ))),
            );
            return;
        }
    };

    spawn_service_query(
        exe.to_path_buf(),
        data_dir.to_path_buf(),
        updates.clone(),
        on_wake.clone(),
    );

    let mut rt = WorkerRuntime {
        exe,
        data_dir,
        control: &control,
        child: None,
        poll_interval: initial_poll.max(Duration::from_millis(250)),
        window_hidden: false,
        desktop_alerts,
        last_revision: None,
        cached_snapshot: None,
        last_non_running: None,
        idle_streak: 0,
        user_stopped_daemon: false,
        consecutive_auto_start_failures: 0,
        next_auto_start_at: None,
        batch_cancel: Arc::new(AtomicBool::new(false)),
        updates,
        on_wake: &on_wake,
    };
    let mut alerted_pairings: BTreeSet<(String, String)> = BTreeSet::new();

    loop {
        if !rt.poll_once(&mut alerted_pairings) {
            break;
        }

        let delay = rt.current_poll_delay();
        match commands.recv_timeout(delay) {
            Ok(cmd) => {
                handle_command(&mut rt, cmd);
                while let Ok(extra) = commands.try_recv() {
                    handle_command(&mut rt, extra);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn handle_command(rt: &mut WorkerRuntime<'_>, cmd: WorkerCommand) {
    match cmd {
        WorkerCommand::Start => {
            rt.user_stopped_daemon = false;
            rt.consecutive_auto_start_failures = 0;
            rt.next_auto_start_at = None;
            rt.reset_revision();
            if let Some(spawned) = rt.child.as_mut() {
                if !matches!(spawned.try_wait(), Ok(None)) {
                    rt.child = None;
                }
            }
            if rt.child.is_none() && rt.control.status().is_err() {
                rt.next_auto_start_at = Some(Instant::now() + auto_start_retry_delay(0));
                match spawn_daemon(rt.exe, rt.data_dir) {
                    Ok(spawned) => {
                        rt.child = Some(spawned);
                        let _ = send_update(
                            rt.updates,
                            rt.on_wake,
                            WorkerUpdate::Toast {
                                kind: ToastKind::Success,
                                title: "Daemon Starting".to_string(),
                                message: "Background Handfast daemon spawned.".to_string(),
                            },
                        );
                    }
                    Err(error) => {
                        let _ = send_update(
                            rt.updates,
                            rt.on_wake,
                            WorkerUpdate::Toast {
                                kind: ToastKind::Error,
                                title: "Start Failed".to_string(),
                                message: format!("Cannot start daemon: {error}"),
                            },
                        );
                    }
                }
            }
        }
        WorkerCommand::Stop => {
            rt.user_stopped_daemon = true;
            rt.consecutive_auto_start_failures = 0;
            rt.next_auto_start_at = None;
            rt.reset_revision();
            match rt.control.shutdown() {
                Ok(()) => {
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Info,
                            title: "Daemon Stopping".to_string(),
                            message: "Shutdown signal accepted by daemon.".to_string(),
                        },
                    );
                }
                Err(error) => {
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Error,
                            title: "Stop Failed".to_string(),
                            message: format!("Cannot stop daemon: {error}"),
                        },
                    );
                }
            }
        }
        WorkerCommand::Restart => {
            rt.user_stopped_daemon = false;
            rt.consecutive_auto_start_failures = 0;
            rt.next_auto_start_at = None;
            rt.reset_revision();
            let _ = rt.control.shutdown();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                if matches!(rt.control.status(), Err(ControlError::NotRunning)) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if let Some(mut old) = rt.child.take() {
                let _ = old.try_wait();
            }
            match spawn_daemon(rt.exe, rt.data_dir) {
                Ok(spawned) => {
                    rt.child = Some(spawned);
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Success,
                            title: "Daemon Restarted".to_string(),
                            message: "Daemon restarted with updated settings.".to_string(),
                        },
                    );
                }
                Err(error) => {
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Error,
                            title: "Restart Failed".to_string(),
                            message: format!("Cannot respawn daemon: {error}"),
                        },
                    );
                }
            }
        }
        WorkerCommand::Refresh => {
            rt.reset_revision();
            rt.last_non_running = None;
        }
        WorkerCommand::SetPollInterval(interval) => {
            rt.poll_interval = interval.max(Duration::from_millis(250));
            rt.idle_streak = 0;
        }
        WorkerCommand::SetWindowHidden(hidden) => {
            rt.window_hidden = hidden;
            if !hidden {
                rt.idle_streak = 0;
            }
        }
        WorkerCommand::SetDesktopAlerts(enabled) => {
            rt.desktop_alerts = enabled;
        }
        WorkerCommand::PairingDecision {
            device_id,
            accept,
            fingerprint,
        } => {
            rt.idle_streak = 0;
            match rt
                .control
                .pairing_decision(&device_id, accept, &fingerprint)
            {
                Ok(()) => {
                    let verb = if accept { "Accepted" } else { "Rejected" };
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: if accept {
                                ToastKind::Success
                            } else {
                                ToastKind::Info
                            },
                            title: format!("Pairing {verb}"),
                            message: format!("{verb} pairing request for {device_id}."),
                        },
                    );
                }
                Err(error) => {
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Error,
                            title: "Pairing Decision Failed".to_string(),
                            message: error.to_string(),
                        },
                    );
                }
            }
        }
        WorkerCommand::PairRequest { device_id } => {
            rt.idle_streak = 0;
            match rt.control.pair_request(&device_id) {
                Ok(key) => {
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::PairVerificationKey {
                            device_id: device_id.clone(),
                            key: key.clone(),
                        },
                    );
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Info,
                            title: "Pairing Requested".to_string(),
                            message: format!("Verify key {key} on peer {device_id}."),
                        },
                    );
                }
                Err(error) => {
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Error,
                            title: "Pair Request Failed".to_string(),
                            message: error.to_string(),
                        },
                    );
                }
            }
        }
        WorkerCommand::Unpair { device_id } => {
            rt.idle_streak = 0;
            match rt.control.unpair(&device_id) {
                Ok(()) => {
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Info,
                            title: "Device Unpaired".to_string(),
                            message: format!("Removed trust pin for {device_id}."),
                        },
                    );
                }
                Err(error) => {
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Error,
                            title: "Unpair Failed".to_string(),
                            message: error.to_string(),
                        },
                    );
                }
            }
        }
        WorkerCommand::PluginAction {
            device_id,
            action,
            quiet,
        } => {
            if !quiet {
                rt.idle_streak = 0;
            }
            let plugin_name = action.target_plugin();
            match rt.control.plugin_action(&device_id, action) {
                Ok(()) => {
                    if !quiet {
                        let _ = send_update(
                            rt.updates,
                            rt.on_wake,
                            WorkerUpdate::Toast {
                                kind: ToastKind::Success,
                                title: "Action Dispatched".to_string(),
                                message: format!("Sent {plugin_name} action to {device_id}."),
                            },
                        );
                    }
                }
                Err(error) => {
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Error,
                            title: format!("{plugin_name} Failed"),
                            message: error.to_string(),
                        },
                    );
                }
            }
        }
        WorkerCommand::ShareFiles { device_id, paths } => {
            rt.idle_streak = 0;
            // Fresh cancellation flag per batch so `CancelRemainingBatch` aborts the active queue.
            let cancel_flag = Arc::new(AtomicBool::new(false));
            rt.batch_cancel = Arc::clone(&cancel_flag);
            spawn_file_shares(
                rt.data_dir.to_path_buf(),
                device_id,
                paths,
                cancel_flag,
                rt.updates.clone(),
                rt.on_wake.clone(),
            );
        }
        WorkerCommand::CancelTransfer {
            device_id,
            transfer_id,
        } => {
            rt.idle_streak = 0;
            match rt.control.cancel_transfer(&device_id, transfer_id) {
                Ok(true) => {
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Info,
                            title: "Transfer Cancelled".to_string(),
                            message: format!("Cancelled transfer #{transfer_id}."),
                        },
                    );
                }
                Ok(false) => {
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Warning,
                            title: "Transfer Already Finished".to_string(),
                            message: format!(
                                "Transfer #{transfer_id} was no longer active on the daemon."
                            ),
                        },
                    );
                }
                Err(error) => {
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Error,
                            title: "Cancel Transfer Failed".to_string(),
                            message: error.to_string(),
                        },
                    );
                }
            }
        }
        WorkerCommand::CancelRemainingBatch => {
            rt.batch_cancel.store(true, Ordering::SeqCst);
            rt.idle_streak = 0;
        }
        WorkerCommand::SetGlobalPluginEnabled { plugin, enabled } => {
            rt.idle_streak = 0;
            match rt.control.set_global_plugin_enabled(&plugin, enabled) {
                Ok(()) => {
                    let state_str = match enabled {
                        Some(true) => "enabled globally",
                        Some(false) => "disabled globally",
                        None => "reset to default",
                    };
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Success,
                            title: "Plugin Default Updated".to_string(),
                            message: format!("Plugin '{plugin}' {state_str}."),
                        },
                    );
                }
                Err(error) => {
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Error,
                            title: "Plugin Toggle Failed".to_string(),
                            message: error.to_string(),
                        },
                    );
                }
            }
        }
        WorkerCommand::SetDevicePluginEnabled {
            device_id,
            plugin,
            enabled,
        } => {
            rt.idle_streak = 0;
            match rt
                .control
                .set_device_plugin_enabled(&device_id, &plugin, enabled)
            {
                Ok(()) => {
                    let state_str = match enabled {
                        Some(true) => "enabled for device",
                        Some(false) => "disabled for device",
                        None => "reset to global default",
                    };
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Success,
                            title: "Device Plugin Updated".to_string(),
                            message: format!("Plugin '{plugin}' {state_str}."),
                        },
                    );
                }
                Err(error) => {
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Error,
                            title: "Device Plugin Toggle Failed".to_string(),
                            message: error.to_string(),
                        },
                    );
                }
            }
        }
        WorkerCommand::SaveConfig { config } => {
            rt.idle_streak = 0;
            match rt.control.save_config(config) {
                Ok(restart_required) => {
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::ConfigSaved { restart_required },
                    );
                    let message = if restart_required {
                        "Configuration saved. Restart the daemon to apply device name, incoming folder, or active-session plugin config changes."
                    } else {
                        "Configuration saved and reloaded live."
                    };
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: if restart_required {
                                ToastKind::Warning
                            } else {
                                ToastKind::Success
                            },
                            title: "Configuration Saved".to_string(),
                            message: message.to_string(),
                        },
                    );
                }
                Err(error) => {
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Error,
                            title: "Save Config Failed".to_string(),
                            message: error.to_string(),
                        },
                    );
                }
            }
        }
        WorkerCommand::GetSftpCredentials { device_id } => {
            match rt.control.get_sftp_credentials(&device_id) {
                Ok(credentials) => {
                    let has_creds = credentials.is_some();
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::SftpCredentialsLoaded {
                            device_id,
                            credentials,
                        },
                    );
                    if !has_creds {
                        let _ = send_update(
                            rt.updates,
                            rt.on_wake,
                            WorkerUpdate::Toast {
                                kind: ToastKind::Warning,
                                title: "SFTP Not Ready".to_string(),
                                message: "No active SFTP session reported by peer yet. Click 'Start SFTP Browse' first.".to_string(),
                            },
                        );
                    }
                }
                Err(error) => {
                    let _ = send_update(
                        rt.updates,
                        rt.on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Error,
                            title: "SFTP Credentials Failed".to_string(),
                            message: error.to_string(),
                        },
                    );
                }
            }
        }
        WorkerCommand::RunDoctor { compact_store } => {
            let dir_buf = rt.data_dir.to_path_buf();
            let tx = rt.updates.clone();
            let wake = rt.on_wake.clone();
            std::thread::spawn(move || {
                let report = doctor::run_doctor(&dir_buf, compact_store);
                let _ = send_update(&tx, &wake, WorkerUpdate::DoctorFinished(report));
            });
        }
        WorkerCommand::QueryService => {
            spawn_service_query(
                rt.exe.to_path_buf(),
                rt.data_dir.to_path_buf(),
                rt.updates.clone(),
                rt.on_wake.clone(),
            );
        }
        WorkerCommand::InstallService => {
            let exe_buf = rt.exe.to_path_buf();
            let dir_buf = rt.data_dir.to_path_buf();
            let tx = rt.updates.clone();
            let wake = rt.on_wake.clone();
            std::thread::spawn(move || {
                match service::install_autostart(&dir_buf) {
                    Ok(_) => {
                        let _ = send_update(
                            &tx,
                            &wake,
                            WorkerUpdate::Toast {
                                kind: ToastKind::Success,
                                title: "Autostart Installed".to_string(),
                                message: "Registered per-user background logon service."
                                    .to_string(),
                            },
                        );
                    }
                    Err(error) => {
                        let _ = send_update(
                            &tx,
                            &wake,
                            WorkerUpdate::Toast {
                                kind: ToastKind::Error,
                                title: "Autostart Install Failed".to_string(),
                                message: error.to_string(),
                            },
                        );
                    }
                }
                let info = collect_service_info(&exe_buf, &dir_buf);
                let _ = send_update(&tx, &wake, WorkerUpdate::ServiceSnapshot(info));
            });
        }
        WorkerCommand::UninstallService => {
            let exe_buf = rt.exe.to_path_buf();
            let dir_buf = rt.data_dir.to_path_buf();
            let tx = rt.updates.clone();
            let wake = rt.on_wake.clone();
            std::thread::spawn(move || {
                match service::uninstall_autostart(&dir_buf) {
                    Ok(()) => {
                        let _ = send_update(
                            &tx,
                            &wake,
                            WorkerUpdate::Toast {
                                kind: ToastKind::Info,
                                title: "Autostart Removed".to_string(),
                                message: "Unregistered per-user background logon service."
                                    .to_string(),
                            },
                        );
                    }
                    Err(error) => {
                        let _ = send_update(
                            &tx,
                            &wake,
                            WorkerUpdate::Toast {
                                kind: ToastKind::Error,
                                title: "Autostart Removal Failed".to_string(),
                                message: error.to_string(),
                            },
                        );
                    }
                }
                let info = collect_service_info(&exe_buf, &dir_buf);
                let _ = send_update(&tx, &wake, WorkerUpdate::ServiceSnapshot(info));
            });
        }
        WorkerCommand::CheckUpdates => {
            let dir_buf = rt.data_dir.to_path_buf();
            let tx = rt.updates.clone();
            let wake = rt.on_wake.clone();
            std::thread::spawn(move || {
                let res = update::check_latest_release(&dir_buf).map_err(|e| e.to_string());
                let _ = send_update(&tx, &wake, WorkerUpdate::UpdateChecked(res));
            });
        }
        WorkerCommand::ApplyUpdate => {
            let dir_buf = rt.data_dir.to_path_buf();
            let tx = rt.updates.clone();
            let wake = rt.on_wake.clone();
            std::thread::spawn(move || {
                let res = update::apply_latest_release(&dir_buf).map_err(|e| e.to_string());
                match &res {
                    Ok(applied) => {
                        let _ = send_update(
                            &tx,
                            &wake,
                            WorkerUpdate::Toast {
                                kind: ToastKind::Success,
                                title: "Update Installed".to_string(),
                                message: applied.to_string(),
                            },
                        );
                    }
                    Err(err) => {
                        let _ = send_update(
                            &tx,
                            &wake,
                            WorkerUpdate::Toast {
                                kind: ToastKind::Error,
                                title: "Update Failed".to_string(),
                                message: err.clone(),
                            },
                        );
                    }
                }
                let _ = send_update(&tx, &wake, WorkerUpdate::UpdateApplied(res));
            });
        }
        WorkerCommand::ReadLocalClipboard => {
            let tx = rt.updates.clone();
            let wake = rt.on_wake.clone();
            std::thread::spawn(move || {
                let res = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| e.to_string())
                    .and_then(|runtime| {
                        let cb = handfast_desktop::backends::clipboard();
                        runtime.block_on(cb.read_text()).map_err(|e| e.to_string())
                    });
                let _ = send_update(&tx, &wake, WorkerUpdate::ClipboardLoaded(res));
            });
        }
    }
}

fn spawn_file_shares(
    data_dir: PathBuf,
    device_id: DeviceId,
    raw_paths: Vec<PathBuf>,
    cancel_flag: Arc<AtomicBool>,
    updates: Sender<WorkerUpdate>,
    on_wake: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    if raw_paths.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let expanded = match expand_share_paths(&raw_paths) {
            Ok(exp) => exp,
            Err(error) => {
                let _ = send_update(
                    &updates,
                    &on_wake,
                    WorkerUpdate::Toast {
                        kind: ToastKind::Error,
                        title: "Cannot Prepare Files".to_string(),
                        message: error,
                    },
                );
                return;
            }
        };

        if expanded.truncated {
            let _ = send_update(
                &updates,
                &on_wake,
                WorkerUpdate::Toast {
                    kind: ToastKind::Warning,
                    title: "Folder Capped at 100 Files".to_string(),
                    message: format!(
                        "Sending the first {MAX_FOLDER_EXPANSION_FILES} top-level files."
                    ),
                },
            );
        }
        if expanded.files.is_empty() {
            let _ = send_update(
                &updates,
                &on_wake,
                WorkerUpdate::Toast {
                    kind: ToastKind::Warning,
                    title: "No Regular Files Found".to_string(),
                    message: "Selected folder contained no top-level regular files.".to_string(),
                },
            );
            return;
        }

        let client = match ControlClient::new(data_dir) {
            Ok(client) => client,
            Err(error) => {
                let _ = send_update(
                    &updates,
                    &on_wake,
                    WorkerUpdate::Toast {
                        kind: ToastKind::Error,
                        title: "Share Client Failed".to_string(),
                        message: error.to_string(),
                    },
                );
                return;
            }
        };

        let total = expanded.files.len();
        if total > 1 {
            let _ = send_update(
                &updates,
                &on_wake,
                WorkerUpdate::BatchProgress(BatchTransferProgress {
                    active: true,
                    completed: 0,
                    total,
                }),
            );
        }

        for (idx, path) in expanded.files.into_iter().enumerate() {
            if cancel_flag.load(Ordering::SeqCst) {
                let remaining = total.saturating_sub(idx);
                let _ = send_update(
                    &updates,
                    &on_wake,
                    WorkerUpdate::Toast {
                        kind: ToastKind::Info,
                        title: "Batch Cancelled".to_string(),
                        message: format!(
                            "Skipped {remaining} remaining queued file(s) after {idx} completed."
                        ),
                    },
                );
                break;
            }

            let file_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string());
            let outcome = client
                .share_file(&device_id, path)
                .map_err(|err| err.to_string());
            match &outcome {
                Ok(bytes) => {
                    let _ = send_update(
                        &updates,
                        &on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Success,
                            title: "File Sent".to_string(),
                            message: format!("Transferred {file_name} ({bytes} B) to {device_id}."),
                        },
                    );
                }
                Err(error) => {
                    let _ = send_update(
                        &updates,
                        &on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Error,
                            title: "File Transfer Failed".to_string(),
                            message: format!("{file_name}: {error}"),
                        },
                    );
                }
            }
            let _ = send_update(
                &updates,
                &on_wake,
                WorkerUpdate::TransferFinished {
                    device_id: device_id.clone(),
                    file_name,
                    result: outcome,
                },
            );

            if total > 1 {
                let _ = send_update(
                    &updates,
                    &on_wake,
                    WorkerUpdate::BatchProgress(BatchTransferProgress {
                        active: idx + 1 < total && !cancel_flag.load(Ordering::SeqCst),
                        completed: idx + 1,
                        total,
                    }),
                );
            }
        }

        if total > 1 {
            let _ = send_update(
                &updates,
                &on_wake,
                WorkerUpdate::BatchProgress(BatchTransferProgress::default()),
            );
        }
    });
}

fn spawn_service_query(
    exe: PathBuf,
    data_dir: PathBuf,
    updates: Sender<WorkerUpdate>,
    on_wake: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    std::thread::spawn(move || {
        let info = collect_service_info(&exe, &data_dir);
        let _ = send_update(&updates, &on_wake, WorkerUpdate::ServiceSnapshot(info));
    });
}

fn collect_service_info(exe: &Path, data_dir: &Path) -> ServiceInfo {
    let firewall_commands = service::firewall_instructions(exe);
    let firewall_present = service::firewall_rules_present(&SystemCommands);
    match service::query_service_status(data_dir) {
        Ok(status) => ServiceInfo {
            status: Some(status),
            firewall_present,
            firewall_commands,
            error: None,
        },
        Err(error) => ServiceInfo {
            status: None,
            firewall_present,
            firewall_commands,
            error: Some(error.to_string()),
        },
    }
}

fn maybe_alert_new_pairings(
    state: &DaemonState,
    desktop_alerts: bool,
    seen: &mut BTreeSet<(String, String)>,
    updates: &Sender<WorkerUpdate>,
    on_wake: &Option<Arc<dyn Fn() + Send + Sync>>,
) {
    let DaemonState::Running(snapshot) = state else {
        seen.clear();
        return;
    };
    let current: BTreeSet<(String, String)> = snapshot
        .status
        .pending_pairings
        .iter()
        .map(|p| (p.device_id.to_string(), p.fingerprint.clone()))
        .collect();

    for pairing in &snapshot.status.pending_pairings {
        let key = (pairing.device_id.to_string(), pairing.fingerprint.clone());
        if !seen.contains(&key) && desktop_alerts {
            let sas = pairing.verification_key.as_deref().unwrap_or("verify");
            let title = format!("Pairing Request from {}", pairing.device_name);
            let body = format!("Verification key: {sas}. Open Handfast to accept or reject.");
            let _ = send_update(
                updates,
                on_wake,
                WorkerUpdate::Toast {
                    kind: ToastKind::Warning,
                    title: title.clone(),
                    message: body.clone(),
                },
            );
            std::thread::spawn(move || {
                if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    let notifier = handfast_desktop::backends::notifier();
                    let note = handfast_desktop::Notification::new("Handfast", title, body);
                    let _ = runtime.block_on(notifier.notify(&note));
                }
            });
        }
    }
    *seen = current;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_poll_delay_steps_visible_and_hidden_schedules_and_respects_transfers() {
        let vis_base = Duration::from_secs(1);
        assert_eq!(
            next_adaptive_poll_delay(vis_base, false, 0, false),
            Duration::from_secs(1)
        );
        assert_eq!(
            next_adaptive_poll_delay(vis_base, false, 1, false),
            Duration::from_secs(1)
        );
        assert_eq!(
            next_adaptive_poll_delay(vis_base, false, 2, false),
            Duration::from_millis(2500)
        );
        assert_eq!(
            next_adaptive_poll_delay(vis_base, false, 5, false),
            Duration::from_secs(4)
        );
        // Active transfers override idle backoff.
        assert_eq!(
            next_adaptive_poll_delay(vis_base, false, 12, true),
            Duration::from_secs(1)
        );

        let hid_base = Duration::from_secs(3);
        assert_eq!(
            next_adaptive_poll_delay(hid_base, true, 0, false),
            Duration::from_secs(3)
        );
        assert_eq!(
            next_adaptive_poll_delay(hid_base, true, 3, false),
            Duration::from_secs(10)
        );
        assert_eq!(
            next_adaptive_poll_delay(hid_base, true, 6, false),
            Duration::from_secs(15)
        );
        assert_eq!(
            next_adaptive_poll_delay(hid_base, true, 9, true),
            Duration::from_secs(3)
        );
    }

    #[test]
    fn expand_share_paths_caps_top_level_folders_at_100_and_skips_subdirs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let sub = dir.path().join("nested");
        std::fs::create_dir_all(&sub).expect("create subdir");
        std::fs::write(sub.join("ignored.txt"), b"nested").expect("write nested");

        for i in 0..105 {
            let p = dir.path().join(format!("file_{i:03}.bin"));
            std::fs::write(p, b"x").expect("write top-level");
        }

        let expanded = expand_share_paths(&[dir.path().to_path_buf()]).expect("expand ok");
        assert_eq!(expanded.files.len(), MAX_FOLDER_EXPANSION_FILES);
        assert!(expanded.truncated);
        assert!(expanded.skipped_non_files >= 1);
        assert!(expanded.files[0].ends_with("file_000.bin"));
        assert!(expanded.files[99].ends_with("file_099.bin"));
    }

    #[test]
    fn auto_start_policy_runs_by_default_respects_explicit_stop_and_backs_off() {
        let t0 = Instant::now();
        assert_eq!(auto_start_retry_delay(0), Duration::from_secs(3));
        assert_eq!(auto_start_retry_delay(1), Duration::from_secs(10));
        assert_eq!(auto_start_retry_delay(2), Duration::from_secs(30));
        assert_eq!(auto_start_retry_delay(9), Duration::from_secs(30));

        // Running by default when not explicitly stopped and no child is alive.
        assert!(should_auto_start_daemon(false, false, None, t0));
        // Explicitly stopped suppresses automatic restarts.
        assert!(!should_auto_start_daemon(true, false, None, t0));
        // Already-spawned child prevents duplicate spawns.
        assert!(!should_auto_start_daemon(false, true, None, t0));
        // Cooldown suppresses retries until elapsed, then allows retry.
        let allowed_at = t0 + Duration::from_secs(3);
        assert!(!should_auto_start_daemon(
            false,
            false,
            Some(allowed_at),
            t0 + Duration::from_secs(2)
        ));
        assert!(should_auto_start_daemon(
            false,
            false,
            Some(allowed_at),
            allowed_at
        ));
    }

    #[test]
    fn stop_command_latches_explicit_stop_until_start_or_restart() {
        let dir = tempfile::tempdir().expect("tempdir");
        let control = ControlClient::new(dir.path().to_path_buf()).expect("control client");
        let (updates, _update_rx) = mpsc::channel();
        let on_wake = None;
        let fake_exe = dir.path().join("nonexistent-handfast-bin");
        let mut rt = WorkerRuntime {
            exe: &fake_exe,
            data_dir: dir.path(),
            control: &control,
            child: None,
            poll_interval: Duration::from_secs(1),
            window_hidden: false,
            desktop_alerts: false,
            last_revision: None,
            cached_snapshot: None,
            last_non_running: None,
            idle_streak: 0,
            user_stopped_daemon: false,
            consecutive_auto_start_failures: 0,
            next_auto_start_at: None,
            batch_cancel: Arc::new(AtomicBool::new(false)),
            updates: &updates,
            on_wake: &on_wake,
        };

        assert!(!rt.user_stopped_daemon);

        // Explicit Stop latches user_stopped_daemon and blocks auto-start supervision.
        handle_command(&mut rt, WorkerCommand::Stop);
        assert!(rt.user_stopped_daemon);
        rt.ensure_daemon_running(Instant::now());
        assert_eq!(rt.consecutive_auto_start_failures, 0);
        assert!(rt.next_auto_start_at.is_none());

        // Explicit Start clears user_stopped_daemon so supervision resumes.
        handle_command(&mut rt, WorkerCommand::Start);
        assert!(!rt.user_stopped_daemon);

        // With user_stopped_daemon cleared and nonexistent binary, ensure_daemon_running
        // attempts spawn once (after cooldown expires) and backs off on failure.
        let later = Instant::now() + Duration::from_secs(5);
        rt.ensure_daemon_running(later);
        assert_eq!(rt.consecutive_auto_start_failures, 1);
        assert!(rt.next_auto_start_at.is_some());
    }

    #[test]
    fn mpris_helper_constructors_build_expected_plugin_actions() {
        let dev = DeviceId::new("0123456789abcdef0123456789abcdef").expect("valid id");
        assert_eq!(
            WorkerCommand::mpris_set_position(dev.clone(), "Spotify".into(), 42_000),
            WorkerCommand::PluginAction {
                device_id: dev.clone(),
                action: PluginAction::MprisSetPosition {
                    player: "Spotify".into(),
                    position_ms: 42_000,
                },
                quiet: true,
            }
        );
        assert_eq!(
            WorkerCommand::mpris_set_loop_status(dev.clone(), "Spotify".into(), "Playlist"),
            WorkerCommand::PluginAction {
                device_id: dev.clone(),
                action: PluginAction::MprisSetLoopStatus {
                    player: "Spotify".into(),
                    loop_status: "Playlist".into(),
                },
                quiet: true,
            }
        );
        assert_eq!(
            WorkerCommand::mpris_set_shuffle(dev.clone(), "Spotify".into(), true),
            WorkerCommand::PluginAction {
                device_id: dev,
                action: PluginAction::MprisSetShuffle {
                    player: "Spotify".into(),
                    shuffle: true,
                },
                quiet: true,
            }
        );
    }
}
