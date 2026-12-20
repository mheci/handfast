//! Background control-plane, file-share, service, and updater worker for the GUI.
//!
//! The UI thread never blocks on named pipes, Unix sockets, file transfers,
//! `schtasks`/`systemctl` subprocesses, clipboard I/O, or GitHub HTTPS requests.
//! [`spawn_worker`] runs a dedicated control-polling loop and spawns isolated
//! background threads for long-running operations (`ShareFiles`, service
//! mutations, update checks/installs, and local clipboard reads) so `1s`
//! telemetry and transfer progress updates keep streaming uninterrupted.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::Duration;

use handfast_proto::DeviceId;
use handfast_runtime::{PluginAction, SftpCredentials};

use crate::control::{
    synthesize_legacy_snapshot, ControlClient, ControlError, DaemonStatus, GuiSnapshot,
    SaveConfigRequest,
};
use crate::icon::TrayIconState;
use crate::service::{self, ServiceStatus, SystemCommands};
use crate::tray::{TrayDevice, TrayPendingPairing, TraySnapshot};
use crate::update::{self, Applied, Check};

use super::widgets::ToastKind;

/// Default log filename inside `data_dir`.
pub const LOG_FILE: &str = "handfast.log";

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

/// Snapshot of host autostart registration and firewall status queried off-thread.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServiceInfo {
    /// Service installation and daemon running state, when queryable.
    pub status: Option<ServiceStatus>,
    /// `Some(true)` when Windows private-profile firewall rules are detected,
    /// `Some(false)` when absent, `None` on non-Windows platforms.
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
    /// Trigger an immediate `GuiSnapshot` poll.
    Refresh,
    /// Adjust the background status poll cadence (visible vs minimized-to-tray).
    SetPollInterval(Duration),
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
        /// Outbound action payload.
        action: PluginAction,
        /// Whether to suppress routine success toast noise (e.g. pointer moves).
        quiet: bool,
    },
    /// Stream one or more local files to a connected paired device off-thread.
    ShareFiles {
        /// Target device ID.
        device_id: DeviceId,
        /// Local file paths to send.
        paths: Vec<PathBuf>,
    },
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
    /// Query autostart task/unit registration and firewall status off-thread.
    QueryService,
    /// Install and start the per-user autostart task/unit off-thread.
    InstallService,
    /// Uninstall the per-user autostart task/unit off-thread.
    UninstallService,
    /// Check GitHub Releases for a newer Handfast binary off-thread.
    CheckUpdates,
    /// Download, verify (SHA-256 + Authenticode), and apply the latest update off-thread.
    ApplyUpdate,
    /// Read plain text from the local OS clipboard off-thread.
    ReadLocalClipboard,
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

/// Synthesize a backward-compatible [`GuiSnapshot`] from a bare [`DaemonStatus`]
/// (used when talking to an older daemon build or in unit tests).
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

fn poll_daemon(control: &ControlClient) -> DaemonState {
    reduce_snapshot(
        control
            .gui_snapshot_with_fallback()
            .map(|result| result.snapshot),
    )
}

fn worker_loop(
    exe: &Path,
    data_dir: &Path,
    mut poll_interval: Duration,
    mut desktop_alerts: bool,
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

    // Kick off an initial non-blocking service/firewall query.
    spawn_service_query(
        exe.to_path_buf(),
        data_dir.to_path_buf(),
        updates.clone(),
        on_wake.clone(),
    );

    let mut child: Option<Child> = None;
    let mut alerted_pairings: BTreeSet<(String, String)> = BTreeSet::new();

    loop {
        if let Some(spawned) = child.as_mut() {
            if !matches!(spawned.try_wait(), Ok(None)) {
                child = None;
            }
        }

        let state = poll_daemon(&control);
        maybe_alert_new_pairings(
            &state,
            desktop_alerts,
            &mut alerted_pairings,
            updates,
            &on_wake,
        );
        if !send_update(updates, &on_wake, WorkerUpdate::State(state)) {
            break;
        }

        match commands.recv_timeout(poll_interval) {
            Ok(cmd) => {
                handle_command(
                    cmd,
                    exe,
                    data_dir,
                    &control,
                    &mut child,
                    &mut poll_interval,
                    &mut desktop_alerts,
                    updates,
                    &on_wake,
                );
                // Drain any burst of queued commands (such as rapid touchpad moves)
                // before taking the next status snapshot.
                while let Ok(extra) = commands.try_recv() {
                    handle_command(
                        extra,
                        exe,
                        data_dir,
                        &control,
                        &mut child,
                        &mut poll_interval,
                        &mut desktop_alerts,
                        updates,
                        &on_wake,
                    );
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_command(
    cmd: WorkerCommand,
    exe: &Path,
    data_dir: &Path,
    control: &ControlClient,
    child: &mut Option<Child>,
    poll_interval: &mut Duration,
    desktop_alerts: &mut bool,
    updates: &Sender<WorkerUpdate>,
    on_wake: &Option<Arc<dyn Fn() + Send + Sync>>,
) {
    match cmd {
        WorkerCommand::Start => {
            if let Some(spawned) = child.as_mut() {
                if !matches!(spawned.try_wait(), Ok(None)) {
                    *child = None;
                }
            }
            if child.is_none() && control.status().is_err() {
                match spawn_daemon(exe, data_dir) {
                    Ok(spawned) => {
                        *child = Some(spawned);
                        let _ = send_update(
                            updates,
                            on_wake,
                            WorkerUpdate::Toast {
                                kind: ToastKind::Success,
                                title: "Daemon Starting".to_string(),
                                message: "Background Handfast daemon spawned.".to_string(),
                            },
                        );
                    }
                    Err(error) => {
                        let _ = send_update(
                            updates,
                            on_wake,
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
        WorkerCommand::Stop => match control.shutdown() {
            Ok(()) => {
                let _ = send_update(
                    updates,
                    on_wake,
                    WorkerUpdate::Toast {
                        kind: ToastKind::Info,
                        title: "Daemon Stopping".to_string(),
                        message: "Shutdown signal accepted by daemon.".to_string(),
                    },
                );
            }
            Err(error) => {
                let _ = send_update(
                    updates,
                    on_wake,
                    WorkerUpdate::Toast {
                        kind: ToastKind::Error,
                        title: "Stop Failed".to_string(),
                        message: format!("Cannot stop daemon: {error}"),
                    },
                );
            }
        },
        WorkerCommand::Restart => {
            let _ = control.shutdown();
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while std::time::Instant::now() < deadline {
                if matches!(control.status(), Err(ControlError::NotRunning)) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if let Some(mut old) = child.take() {
                let _ = old.try_wait();
            }
            match spawn_daemon(exe, data_dir) {
                Ok(spawned) => {
                    *child = Some(spawned);
                    let _ = send_update(
                        updates,
                        on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Success,
                            title: "Daemon Restarted".to_string(),
                            message: "Daemon restarted with updated settings.".to_string(),
                        },
                    );
                }
                Err(error) => {
                    let _ = send_update(
                        updates,
                        on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Error,
                            title: "Restart Failed".to_string(),
                            message: format!("Cannot respawn daemon: {error}"),
                        },
                    );
                }
            }
        }
        WorkerCommand::Refresh => {}
        WorkerCommand::SetPollInterval(interval) => {
            *poll_interval = interval.max(Duration::from_millis(250));
        }
        WorkerCommand::SetDesktopAlerts(enabled) => {
            *desktop_alerts = enabled;
        }
        WorkerCommand::PairingDecision {
            device_id,
            accept,
            fingerprint,
        } => match control.pairing_decision(&device_id, accept, &fingerprint) {
            Ok(()) => {
                let verb = if accept { "Accepted" } else { "Rejected" };
                let _ = send_update(
                    updates,
                    on_wake,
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
                    updates,
                    on_wake,
                    WorkerUpdate::Toast {
                        kind: ToastKind::Error,
                        title: "Pairing Decision Failed".to_string(),
                        message: error.to_string(),
                    },
                );
            }
        },
        WorkerCommand::PairRequest { device_id } => match control.pair_request(&device_id) {
            Ok(key) => {
                let _ = send_update(
                    updates,
                    on_wake,
                    WorkerUpdate::PairVerificationKey {
                        device_id: device_id.clone(),
                        key: key.clone(),
                    },
                );
                let _ = send_update(
                    updates,
                    on_wake,
                    WorkerUpdate::Toast {
                        kind: ToastKind::Info,
                        title: "Pairing Requested".to_string(),
                        message: format!("Verify key {key} on peer {device_id}."),
                    },
                );
            }
            Err(error) => {
                let _ = send_update(
                    updates,
                    on_wake,
                    WorkerUpdate::Toast {
                        kind: ToastKind::Error,
                        title: "Pair Request Failed".to_string(),
                        message: error.to_string(),
                    },
                );
            }
        },
        WorkerCommand::Unpair { device_id } => match control.unpair(&device_id) {
            Ok(()) => {
                let _ = send_update(
                    updates,
                    on_wake,
                    WorkerUpdate::Toast {
                        kind: ToastKind::Info,
                        title: "Device Unpaired".to_string(),
                        message: format!("Removed trust pin for {device_id}."),
                    },
                );
            }
            Err(error) => {
                let _ = send_update(
                    updates,
                    on_wake,
                    WorkerUpdate::Toast {
                        kind: ToastKind::Error,
                        title: "Unpair Failed".to_string(),
                        message: error.to_string(),
                    },
                );
            }
        },
        WorkerCommand::PluginAction {
            device_id,
            action,
            quiet,
        } => {
            let plugin_name = action.target_plugin();
            match control.plugin_action(&device_id, action) {
                Ok(()) => {
                    if !quiet {
                        let _ = send_update(
                            updates,
                            on_wake,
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
                        updates,
                        on_wake,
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
            spawn_file_shares(
                data_dir.to_path_buf(),
                device_id,
                paths,
                updates.clone(),
                on_wake.clone(),
            );
        }
        WorkerCommand::SetGlobalPluginEnabled { plugin, enabled } => {
            match control.set_global_plugin_enabled(&plugin, enabled) {
                Ok(()) => {
                    let state_str = match enabled {
                        Some(true) => "enabled globally",
                        Some(false) => "disabled globally",
                        None => "reset to default",
                    };
                    let _ = send_update(
                        updates,
                        on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Success,
                            title: "Plugin Default Updated".to_string(),
                            message: format!("Plugin '{plugin}' {state_str}."),
                        },
                    );
                }
                Err(error) => {
                    let _ = send_update(
                        updates,
                        on_wake,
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
        } => match control.set_device_plugin_enabled(&device_id, &plugin, enabled) {
            Ok(()) => {
                let state_str = match enabled {
                    Some(true) => "enabled for device",
                    Some(false) => "disabled for device",
                    None => "reset to global default",
                };
                let _ = send_update(
                    updates,
                    on_wake,
                    WorkerUpdate::Toast {
                        kind: ToastKind::Success,
                        title: "Device Plugin Updated".to_string(),
                        message: format!("Plugin '{plugin}' {state_str}."),
                    },
                );
            }
            Err(error) => {
                let _ = send_update(
                    updates,
                    on_wake,
                    WorkerUpdate::Toast {
                        kind: ToastKind::Error,
                        title: "Device Plugin Toggle Failed".to_string(),
                        message: error.to_string(),
                    },
                );
            }
        },
        WorkerCommand::SaveConfig { config } => match control.save_config(config) {
            Ok(restart_required) => {
                let _ = send_update(
                    updates,
                    on_wake,
                    WorkerUpdate::ConfigSaved { restart_required },
                );
                let message = if restart_required {
                    "Configuration saved. Restart the daemon to apply device name, incoming folder, or active-session plugin config changes."
                } else {
                    "Configuration saved and reloaded live."
                };
                let _ = send_update(
                    updates,
                    on_wake,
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
                    updates,
                    on_wake,
                    WorkerUpdate::Toast {
                        kind: ToastKind::Error,
                        title: "Save Config Failed".to_string(),
                        message: error.to_string(),
                    },
                );
            }
        },
        WorkerCommand::GetSftpCredentials { device_id } => {
            match control.get_sftp_credentials(&device_id) {
                Ok(credentials) => {
                    let has_creds = credentials.is_some();
                    let _ = send_update(
                        updates,
                        on_wake,
                        WorkerUpdate::SftpCredentialsLoaded {
                            device_id,
                            credentials,
                        },
                    );
                    if !has_creds {
                        let _ = send_update(
                            updates,
                            on_wake,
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
                        updates,
                        on_wake,
                        WorkerUpdate::Toast {
                            kind: ToastKind::Error,
                            title: "SFTP Credentials Failed".to_string(),
                            message: error.to_string(),
                        },
                    );
                }
            }
        }
        WorkerCommand::QueryService => {
            spawn_service_query(
                exe.to_path_buf(),
                data_dir.to_path_buf(),
                updates.clone(),
                on_wake.clone(),
            );
        }
        WorkerCommand::InstallService => {
            let exe_buf = exe.to_path_buf();
            let dir_buf = data_dir.to_path_buf();
            let tx = updates.clone();
            let wake = on_wake.clone();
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
            let exe_buf = exe.to_path_buf();
            let dir_buf = data_dir.to_path_buf();
            let tx = updates.clone();
            let wake = on_wake.clone();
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
            let dir_buf = data_dir.to_path_buf();
            let tx = updates.clone();
            let wake = on_wake.clone();
            std::thread::spawn(move || {
                let res = update::check_latest_release(&dir_buf).map_err(|e| e.to_string());
                let _ = send_update(&tx, &wake, WorkerUpdate::UpdateChecked(res));
            });
        }
        WorkerCommand::ApplyUpdate => {
            let dir_buf = data_dir.to_path_buf();
            let tx = updates.clone();
            let wake = on_wake.clone();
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
            let tx = updates.clone();
            let wake = on_wake.clone();
            std::thread::spawn(move || {
                let res = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| e.to_string())
                    .and_then(|rt| {
                        let cb = handfast_desktop::backends::clipboard();
                        rt.block_on(cb.read_text()).map_err(|e| e.to_string())
                    });
                let _ = send_update(&tx, &wake, WorkerUpdate::ClipboardLoaded(res));
            });
        }
    }
}

fn spawn_file_shares(
    data_dir: PathBuf,
    device_id: DeviceId,
    paths: Vec<PathBuf>,
    updates: Sender<WorkerUpdate>,
    on_wake: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    if paths.is_empty() {
        return;
    }
    std::thread::spawn(move || {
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

        for path in paths {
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
            // Best-effort native OS toast off-thread.
            std::thread::spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    let notifier = handfast_desktop::backends::notifier();
                    let note = handfast_desktop::Notification::new("Handfast", title, body);
                    let _ = rt.block_on(notifier.notify(&note));
                }
            });
        }
    }
    *seen = current;
}
