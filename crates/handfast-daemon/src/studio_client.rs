//! Platform-neutral desktop studio client over the local Control Channel.
//!
//! Consolidates pooled Control Channel access behind an injectable
//! [`ControlPort`] seam, revision-gated snapshot polling, adaptive poll and
//! auto-start backoff policies, single-process embedded daemon lifecycle,
//! autostart service and updater orchestration, doctor / prefs / log-tail
//! queries, `TraySnapshot` derivation, 31-plugin override resolution, and
//! bounded symlink-safe folder-to-file share expansion so both the Linux Rune
//! GUI worker and the Windows WinUI 3 FFI bridge sit as thin adapters over one
//! deep module.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use handfast_proto::DeviceId;
use handfast_runtime::{PluginAction, PluginSlotStatus, SftpCredentials};

use crate::control::{
    ControlClient, ControlError, ControlPool, DaemonStatus, GuiSnapshot, GuiSnapshotPollResult,
    GuiSnapshotResult, PooledControl, SaveConfigRequest,
};
use crate::doctor::{self, DoctorReport};
use crate::icon::TrayIconState;
use crate::log_tail::{self, LogTailSnapshot, MAX_TAIL_BYTES, MAX_TAIL_LINES};
use crate::prefs::GuiPrefs;
use crate::service::{
    default_log_path, firewall_instructions, firewall_rules_present, Service, ServiceStatus,
    SystemCommands,
};
use crate::tray::{TrayDevice, TrayPendingPairing, TraySnapshot};
use crate::update::{Applied, Authenticode, Check, GitHub, Updater};

/// Maximum top-level regular files expanded from dropped or picked folders in one share batch.
pub const MAX_FOLDER_EXPANSION_FILES: usize = 100;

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

/// Return `true` when the GUI worker should automatically start a stopped daemon.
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

/// Derive a [`TraySnapshot`] (icon badge state, connected device battery info,
/// and pending pairing actions) from an optional running [`GuiSnapshot`] and
/// current window visibility.
#[must_use]
pub fn build_tray_snapshot(snapshot: Option<&GuiSnapshot>, window_visible: bool) -> TraySnapshot {
    let Some(snapshot) = snapshot else {
        return TraySnapshot {
            icon_state: TrayIconState::Stopped,
            daemon_running: false,
            window_visible,
            connected_count: 0,
            devices: Vec::new(),
            pending_pairings: Vec::new(),
            incoming_dir: None,
        };
    };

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

/// Effective inclusion and override metadata for one of the 31 roster plugins.
#[derive(Debug, Clone, Copy)]
pub struct ResolvedPluginRow<'a> {
    /// Underlying plugin descriptor.
    pub slot: &'a PluginSlotStatus,
    /// Effective enabled flag in the active scope.
    pub effective_enabled: bool,
    /// Explicit override in the active scope (`global` when `None`, `device` when `Some(device_id)`).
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

/// Resolve all 31 roster plugin rows and effective override precedence for
/// either global host defaults (`scope_device_id == None`) or a specific paired
/// device (`Some(device_id)`).
#[must_use]
pub fn resolve_plugin_rows<'a>(
    snapshot: &'a GuiSnapshot,
    scope_device_id: Option<&DeviceId>,
) -> Vec<ResolvedPluginRow<'a>> {
    match scope_device_id {
        None => snapshot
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
        Some(dev_id) => {
            let dev_overrides = device_override_map(snapshot, dev_id);
            let live_tel = snapshot
                .telemetry
                .iter()
                .find(|(id, _)| id == dev_id)
                .map(|(_, tel)| tel);
            let base_slots = live_tel
                .map(|t| t.plugins.as_ref())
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

/// Normalized outcome of a full Control Channel `GuiSnapshot` poll.
#[derive(Debug, Clone)]
pub enum SnapshotOutcome {
    /// Daemon is running and returned a snapshot.
    Running {
        snapshot: Box<GuiSnapshot>,
        legacy_fallback: bool,
    },
    /// No daemon is listening on the Control Channel.
    Stopped,
    /// Control Channel failed with a transport or protocol error.
    Unreachable(String),
}

/// Normalized outcome of a revision-gated `GuiSnapshotIfChanged` poll.
#[derive(Debug, Clone)]
pub enum IncrementalSnapshotOutcome {
    /// Daemon is running; `snapshot` is `Some` only when `changed` is true.
    Running {
        revision: u64,
        uptime_secs: u64,
        changed: bool,
        snapshot: Option<Box<GuiSnapshot>>,
        legacy_fallback: bool,
    },
    /// No daemon is listening on the Control Channel.
    Stopped,
    /// Control Channel failed with a transport or protocol error.
    Unreachable(String),
}

/// Combined host autostart service status and firewall diagnostics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceQueryResult {
    /// Autostart installation and daemon running state.
    pub status: ServiceStatus,
    /// `Some(true)` when host firewall rules are detected, `Some(false)` when
    /// absent, or `None` when not queryable on this platform.
    pub firewall_present: Option<bool>,
    /// Platform-appropriate firewall instructions for clipboard copy.
    pub firewall_commands: String,
}

/// Bounded trailing log read paired with the resolved `handfast.log` path.
#[derive(Debug, Clone)]
pub struct LogTailQueryResult {
    /// Resolved log file path (`<data_dir>/handfast.log`).
    pub path: PathBuf,
    /// Parsed bounded log tail snapshot.
    pub snapshot: LogTailSnapshot,
}

/// Seam abstracting local Control Channel transport so [`StudioClient`] can be
/// driven by [`PooledControlPort`] in production or an in-memory adapter in tests.
pub trait ControlPort {
    fn gui_snapshot_with_fallback(&self) -> Result<GuiSnapshotResult, ControlError>;
    fn gui_snapshot_if_changed(
        &self,
        since_revision: Option<u64>,
    ) -> Result<GuiSnapshotPollResult, ControlError>;
    fn status(&self) -> Result<DaemonStatus, ControlError>;
    fn shutdown(&self) -> Result<(), ControlError>;
    fn pair_request(&self, device_id: &DeviceId) -> Result<String, ControlError>;
    fn pairing_decision(
        &self,
        device_id: &DeviceId,
        accept: bool,
        fingerprint: &str,
    ) -> Result<(), ControlError>;
    fn unpair(&self, device_id: &DeviceId) -> Result<(), ControlError>;
    fn set_global_plugin_enabled(
        &self,
        plugin: &str,
        enabled: Option<bool>,
    ) -> Result<(), ControlError>;
    fn set_device_plugin_enabled(
        &self,
        device_id: &DeviceId,
        plugin: &str,
        enabled: Option<bool>,
    ) -> Result<(), ControlError>;
    fn save_config(&self, request: SaveConfigRequest) -> Result<bool, ControlError>;
    fn plugin_action(
        &self,
        device_id: &DeviceId,
        action: PluginAction,
    ) -> Result<(), ControlError>;
    fn cancel_transfer(
        &self,
        device_id: &DeviceId,
        transfer_id: u64,
    ) -> Result<bool, ControlError>;
    fn share_file(&self, device_id: &DeviceId, path: PathBuf) -> Result<u64, ControlError>;
    fn get_sftp_credentials(
        &self,
        device_id: &DeviceId,
    ) -> Result<Option<SftpCredentials>, ControlError>;
}

/// Production [`ControlPort`] backed by [`ControlPool`] keep-alive connections
/// and dedicated per-transfer [`ControlClient`] streams for file shares.
#[derive(Debug, Clone)]
pub struct PooledControlPort {
    data_dir: PathBuf,
}

impl PooledControlPort {
    #[must_use]
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
        }
    }

    fn checkout(&self) -> Result<PooledControl, ControlError> {
        ControlPool::checkout(&self.data_dir).map_err(ControlError::Io)
    }
}

impl ControlPort for PooledControlPort {
    fn gui_snapshot_with_fallback(&self) -> Result<GuiSnapshotResult, ControlError> {
        let pooled = self.checkout()?;
        pooled.client()?.gui_snapshot_with_fallback()
    }

    fn gui_snapshot_if_changed(
        &self,
        since_revision: Option<u64>,
    ) -> Result<GuiSnapshotPollResult, ControlError> {
        let pooled = self.checkout()?;
        pooled.client()?.gui_snapshot_if_changed(since_revision)
    }

    fn status(&self) -> Result<DaemonStatus, ControlError> {
        let pooled = self.checkout()?;
        pooled.client()?.status()
    }

    fn shutdown(&self) -> Result<(), ControlError> {
        let pooled = self.checkout()?;
        pooled.client()?.shutdown()
    }

    fn pair_request(&self, device_id: &DeviceId) -> Result<String, ControlError> {
        let pooled = self.checkout()?;
        pooled.client()?.pair_request(device_id)
    }

    fn pairing_decision(
        &self,
        device_id: &DeviceId,
        accept: bool,
        fingerprint: &str,
    ) -> Result<(), ControlError> {
        let pooled = self.checkout()?;
        pooled
            .client()?
            .pairing_decision(device_id, accept, fingerprint)
    }

    fn unpair(&self, device_id: &DeviceId) -> Result<(), ControlError> {
        let pooled = self.checkout()?;
        pooled.client()?.unpair(device_id)
    }

    fn set_global_plugin_enabled(
        &self,
        plugin: &str,
        enabled: Option<bool>,
    ) -> Result<(), ControlError> {
        let pooled = self.checkout()?;
        pooled.client()?.set_global_plugin_enabled(plugin, enabled)
    }

    fn set_device_plugin_enabled(
        &self,
        device_id: &DeviceId,
        plugin: &str,
        enabled: Option<bool>,
    ) -> Result<(), ControlError> {
        let pooled = self.checkout()?;
        pooled
            .client()?
            .set_device_plugin_enabled(device_id, plugin, enabled)
    }

    fn save_config(&self, request: SaveConfigRequest) -> Result<bool, ControlError> {
        let pooled = self.checkout()?;
        pooled.client()?.save_config(request)
    }

    fn plugin_action(
        &self,
        device_id: &DeviceId,
        action: PluginAction,
    ) -> Result<(), ControlError> {
        let pooled = self.checkout()?;
        pooled.client()?.plugin_action(device_id, action)
    }

    fn cancel_transfer(
        &self,
        device_id: &DeviceId,
        transfer_id: u64,
    ) -> Result<bool, ControlError> {
        let pooled = self.checkout()?;
        pooled.client()?.cancel_transfer(device_id, transfer_id)
    }

    fn share_file(&self, device_id: &DeviceId, path: PathBuf) -> Result<u64, ControlError> {
        let client = ControlClient::new(self.data_dir.clone()).map_err(ControlError::Io)?;
        client.share_file(device_id, path)
    }

    fn get_sftp_credentials(
        &self,
        device_id: &DeviceId,
    ) -> Result<Option<SftpCredentials>, ControlError> {
        let pooled = self.checkout()?;
        pooled.client()?.get_sftp_credentials(device_id)
    }
}

/// Deep platform-neutral Control Channel client and host studio orchestrator.
#[derive(Debug, Clone)]
pub struct StudioClient<P: ControlPort = PooledControlPort> {
    data_dir: PathBuf,
    port: P,
}

impl StudioClient<PooledControlPort> {
    /// Bind a production studio client to `data_dir`.
    #[must_use]
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        let dir = data_dir.into();
        let port = PooledControlPort::new(dir.clone());
        Self {
            data_dir: dir,
            port,
        }
    }

    /// Check out a pooled Control Channel client.
    pub fn checkout(&self) -> Result<PooledControl, String> {
        ControlPool::checkout(&self.data_dir)
            .map_err(|e| format!("cannot initialize local control client: {e}"))
    }

    /// Start the daemon in-process (single-process embedded daemon) unless an
    /// external daemon is already answering on the Control Channel.
    pub fn start_daemon(&self, _daemon_exe: PathBuf) -> Result<(), String> {
        let _ = crate::embedded::ensure_running(&self.data_dir)?;
        Ok(())
    }

    /// Stop the running daemon (in-process embedded daemon first, falling back
    /// to external Control Channel / platform service stop).
    pub fn stop_daemon(&self, daemon_exe: PathBuf) -> Result<(), String> {
        if crate::embedded::stop(&self.data_dir)? {
            return Ok(());
        }
        let log = default_log_path(&self.data_dir);
        let service = Service::new(daemon_exe, self.data_dir.clone(), log, &SystemCommands)
            .map_err(|e| e.to_string())?;
        let pooled = self.checkout()?;
        let control = pooled.client().map_err(|e| e.to_string())?;
        service.stop(control).map_err(|e| e.to_string())
    }

    /// Stop the running daemon, wait up to 5 s for exit, and start it again
    /// in-process.
    pub fn restart_daemon(&self, daemon_exe: PathBuf) -> Result<(), String> {
        let _ = self.stop_daemon(daemon_exe);
        let pooled = self.checkout()?;
        let control = pooled.client().map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if matches!(control.status(), Err(ControlError::NotRunning)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let _ = crate::embedded::ensure_running(&self.data_dir)?;
        Ok(())
    }

    /// Query logon autostart installation, daemon status, and firewall presence.
    pub fn query_service(&self, daemon_exe: &Path) -> Result<ServiceQueryResult, String> {
        let log = default_log_path(&self.data_dir);
        let service = Service::new(
            daemon_exe.to_path_buf(),
            self.data_dir.clone(),
            log,
            &SystemCommands,
        )
        .map_err(|e| e.to_string())?;
        let pooled = self.checkout()?;
        let control = pooled.client().map_err(|e| e.to_string())?;
        let status = service.status(control);
        let firewall_present = firewall_rules_present(&SystemCommands);
        let firewall_commands = firewall_instructions(daemon_exe);
        Ok(ServiceQueryResult {
            status,
            firewall_present,
            firewall_commands,
        })
    }

    /// Install the per-user logon autostart task/unit and ensure the daemon is
    /// running in-process (single-process embedded daemon) if not already answering.
    pub fn install_service(&self, daemon_exe: &Path) -> Result<Vec<String>, String> {
        let log = default_log_path(&self.data_dir);
        let service = Service::new(
            daemon_exe.to_path_buf(),
            self.data_dir.clone(),
            log,
            &SystemCommands,
        )
        .map_err(|e| e.to_string())?;
        let pooled = self.checkout()?;
        let control = pooled.client().map_err(|e| e.to_string())?;
        let notes = service
            .install_with_start(control, false)
            .map_err(|e| e.to_string())?;
        if control.status().is_err() {
            let _ = crate::embedded::ensure_running(&self.data_dir)?;
        }
        Ok(notes)
    }

    /// Remove the per-user logon autostart task/unit.
    pub fn uninstall_service(&self, daemon_exe: &Path) -> Result<(), String> {
        let log = default_log_path(&self.data_dir);
        let service = Service::new(
            daemon_exe.to_path_buf(),
            self.data_dir.clone(),
            log,
            &SystemCommands,
        )
        .map_err(|e| e.to_string())?;
        service.uninstall().map_err(|e| e.to_string())
    }

    /// Check GitHub Releases for a newer Handfast release.
    pub fn check_updates(&self, daemon_exe: &Path) -> Result<Check, String> {
        let log = default_log_path(&self.data_dir);
        let service = Service::new(
            daemon_exe.to_path_buf(),
            self.data_dir.clone(),
            log,
            &SystemCommands,
        )
        .map_err(|e| e.to_string())?;
        let pooled = self.checkout()?;
        let control = pooled.client().map_err(|e| e.to_string())?;
        let source = GitHub::new();
        let verifier = Authenticode;
        let updater = Updater::new(&source, &verifier, control, &service);
        updater.check().map_err(|e| e.to_string())
    }

    /// Download, verify (SHA-256 + Authenticode), and apply the latest release.
    pub fn apply_update(&self, daemon_exe: &Path) -> Result<Applied, String> {
        let log = default_log_path(&self.data_dir);
        let service = Service::new(
            daemon_exe.to_path_buf(),
            self.data_dir.clone(),
            log,
            &SystemCommands,
        )
        .map_err(|e| e.to_string())?;
        let pooled = self.checkout()?;
        let control = pooled.client().map_err(|e| e.to_string())?;
        let source = GitHub::new();
        let verifier = Authenticode;
        let updater = Updater::new(&source, &verifier, control, &service);
        updater.apply(daemon_exe).map_err(|e| e.to_string())
    }
}

impl<P: ControlPort> StudioClient<P> {
    /// Construct a studio client over an explicit [`ControlPort`] implementation.
    #[must_use]
    pub fn with_port(data_dir: impl Into<PathBuf>, port: P) -> Self {
        Self {
            data_dir: data_dir.into(),
            port,
        }
    }

    /// Data directory targeted by this client.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Fetch a full `GuiSnapshot` (falling back to legacy `status` on older daemons).
    pub fn gui_snapshot(&self) -> Result<SnapshotOutcome, String> {
        Ok(match self.port.gui_snapshot_with_fallback() {
            Ok(result) => SnapshotOutcome::Running {
                snapshot: Box::new(result.snapshot),
                legacy_fallback: result.legacy_fallback,
            },
            Err(ControlError::NotRunning) => SnapshotOutcome::Stopped,
            Err(error) => SnapshotOutcome::Unreachable(error.to_string()),
        })
    }

    /// Fetch a `GuiSnapshot` only if the daemon revision differs from `since_revision`.
    pub fn gui_snapshot_if_changed(
        &self,
        since_revision: Option<u64>,
    ) -> Result<IncrementalSnapshotOutcome, String> {
        Ok(match self.port.gui_snapshot_if_changed(since_revision) {
            Ok(result) => IncrementalSnapshotOutcome::Running {
                revision: result.revision,
                uptime_secs: result.uptime_secs,
                changed: result.changed,
                snapshot: result.snapshot.map(Box::new),
                legacy_fallback: result.legacy_fallback,
            },
            Err(ControlError::NotRunning) => IncrementalSnapshotOutcome::Stopped,
            Err(error) => IncrementalSnapshotOutcome::Unreachable(error.to_string()),
        })
    }

    /// Query basic daemon status over the Control Channel.
    pub fn status(&self) -> Result<DaemonStatus, ControlError> {
        self.port.status()
    }

    /// Request graceful daemon shutdown over the Control Channel.
    pub fn shutdown(&self) -> Result<(), String> {
        self.port.shutdown().map_err(|e| e.to_string())
    }

    /// Initiate an outbound Pairing request and return the Verification Key.
    pub fn pair_request(&self, device_id: &DeviceId) -> Result<String, String> {
        self.port.pair_request(device_id).map_err(|e| e.to_string())
    }

    /// Accept or reject a pending Pairing request bound to `fingerprint`.
    pub fn pairing_decision(
        &self,
        device_id: &DeviceId,
        accept: bool,
        fingerprint: &str,
    ) -> Result<(), String> {
        self.port
            .pairing_decision(device_id, accept, fingerprint)
            .map_err(|e| e.to_string())
    }

    /// Revoke trust for a paired Device.
    pub fn unpair(&self, device_id: &DeviceId) -> Result<(), String> {
        self.port.unpair(device_id).map_err(|e| e.to_string())
    }

    /// Persist a global Plugin Override.
    pub fn set_global_plugin_enabled(
        &self,
        plugin: &str,
        enabled: Option<bool>,
    ) -> Result<(), String> {
        self.port
            .set_global_plugin_enabled(plugin, enabled)
            .map_err(|e| e.to_string())
    }

    /// Persist a per-Device Plugin Override.
    pub fn set_device_plugin_enabled(
        &self,
        device_id: &DeviceId,
        plugin: &str,
        enabled: Option<bool>,
    ) -> Result<(), String> {
        self.port
            .set_device_plugin_enabled(device_id, plugin, enabled)
            .map_err(|e| e.to_string())
    }

    /// Persist host Plugin Configuration changes, returning whether a daemon restart is required.
    pub fn save_config(&self, request: SaveConfigRequest) -> Result<bool, String> {
        self.port.save_config(request).map_err(|e| e.to_string())
    }

    /// Dispatch a typed PluginAction to a connected Device Session.
    pub fn plugin_action(&self, device_id: &DeviceId, action: PluginAction) -> Result<(), String> {
        self.port
            .plugin_action(device_id, action)
            .map_err(|e| e.to_string())
    }

    /// Cancel an active or queued Payload Transfer by ID.
    pub fn cancel_transfer(&self, device_id: &DeviceId, transfer_id: u64) -> Result<bool, String> {
        self.port
            .cancel_transfer(device_id, transfer_id)
            .map_err(|e| e.to_string())
    }

    /// Send a single file over a dedicated Control Channel connection so large
    /// transfers never contend with pooled RPCs.
    pub fn share_file(&self, device_id: &DeviceId, path: PathBuf) -> Result<u64, String> {
        self.port
            .share_file(device_id, path)
            .map_err(|e| e.to_string())
    }

    /// Fetch ephemeral SFTP credentials for a connected Device.
    pub fn get_sftp_credentials(
        &self,
        device_id: &DeviceId,
    ) -> Result<Option<SftpCredentials>, String> {
        self.port
            .get_sftp_credentials(device_id)
            .map_err(|e| e.to_string())
    }

    /// Run local environment and daemon diagnostics (zero secrets or PII).
    #[must_use]
    pub fn run_doctor(&self, compact_store: bool) -> DoctorReport {
        doctor::run_doctor(&self.data_dir, compact_store)
    }

    /// Load `<data_dir>/gui.toml` preferences (falling back to defaults if absent/corrupt).
    #[must_use]
    pub fn load_gui_prefs(&self) -> (GuiPrefs, Option<String>) {
        GuiPrefs::load_or_default(&self.data_dir)
    }

    /// Atomically persist `<data_dir>/gui.toml` preferences.
    pub fn save_gui_prefs(&self, prefs: &GuiPrefs) -> Result<(), String> {
        prefs.save(&self.data_dir).map_err(|e| e.to_string())
    }

    /// Read the bounded trailing window of `<data_dir>/handfast.log`.
    pub fn read_log_tail(
        &self,
        max_bytes: Option<u64>,
        max_lines: Option<usize>,
    ) -> Result<LogTailQueryResult, String> {
        let path = default_log_path(&self.data_dir);
        let bytes_cap = max_bytes
            .unwrap_or(MAX_TAIL_BYTES)
            .clamp(1024, 4 * 1024 * 1024);
        let lines_cap = max_lines.unwrap_or(MAX_TAIL_LINES).clamp(1, 5000);
        let snapshot =
            log_tail::read_log_tail(&path, bytes_cap, lines_cap).map_err(|e| e.to_string())?;
        Ok(LogTailQueryResult { path, snapshot })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use handfast_runtime::{BatteryTelemetry, DeviceTelemetry};

    use super::*;
    use crate::control::{
        DaemonConfigSnapshot, IdentitySummary, PairedDevice, PairingSummary,
    };

    struct InMemoryControlPort {
        snapshot: Mutex<Option<GuiSnapshot>>,
        revision: Mutex<u64>,
        actions: Mutex<Vec<(DeviceId, PluginAction)>>,
    }

    impl InMemoryControlPort {
        fn running(snapshot: GuiSnapshot, revision: u64) -> Self {
            Self {
                snapshot: Mutex::new(Some(snapshot)),
                revision: Mutex::new(revision),
                actions: Mutex::new(Vec::new()),
            }
        }

        fn stopped() -> Self {
            Self {
                snapshot: Mutex::new(None),
                revision: Mutex::new(0),
                actions: Mutex::new(Vec::new()),
            }
        }
    }

    impl ControlPort for InMemoryControlPort {
        fn gui_snapshot_with_fallback(&self) -> Result<GuiSnapshotResult, ControlError> {
            let guard = self.snapshot.lock().expect("lock");
            let Some(snap) = guard.as_ref() else {
                return Err(ControlError::NotRunning);
            };
            Ok(GuiSnapshotResult {
                snapshot: snap.clone(),
                legacy_fallback: false,
            })
        }

        fn gui_snapshot_if_changed(
            &self,
            since_revision: Option<u64>,
        ) -> Result<GuiSnapshotPollResult, ControlError> {
            let guard = self.snapshot.lock().expect("lock");
            let Some(snap) = guard.as_ref() else {
                return Err(ControlError::NotRunning);
            };
            let rev = *self.revision.lock().expect("rev");
            if since_revision == Some(rev) && rev != 0 {
                Ok(GuiSnapshotPollResult {
                    revision: rev,
                    uptime_secs: snap.status.uptime_secs,
                    changed: false,
                    snapshot: None,
                    legacy_fallback: false,
                })
            } else {
                Ok(GuiSnapshotPollResult {
                    revision: rev,
                    uptime_secs: snap.status.uptime_secs,
                    changed: true,
                    snapshot: Some(snap.clone()),
                    legacy_fallback: false,
                })
            }
        }

        fn status(&self) -> Result<DaemonStatus, ControlError> {
            let guard = self.snapshot.lock().expect("lock");
            guard
                .as_ref()
                .map(|s| s.status.clone())
                .ok_or(ControlError::NotRunning)
        }

        fn shutdown(&self) -> Result<(), ControlError> {
            *self.snapshot.lock().expect("lock") = None;
            Ok(())
        }

        fn pair_request(&self, _device_id: &DeviceId) -> Result<String, ControlError> {
            Ok("A1B2C3D4".to_string())
        }

        fn pairing_decision(
            &self,
            _device_id: &DeviceId,
            _accept: bool,
            _fingerprint: &str,
        ) -> Result<(), ControlError> {
            Ok(())
        }

        fn unpair(&self, _device_id: &DeviceId) -> Result<(), ControlError> {
            Ok(())
        }

        fn set_global_plugin_enabled(
            &self,
            _plugin: &str,
            _enabled: Option<bool>,
        ) -> Result<(), ControlError> {
            Ok(())
        }

        fn set_device_plugin_enabled(
            &self,
            _device_id: &DeviceId,
            _plugin: &str,
            _enabled: Option<bool>,
        ) -> Result<(), ControlError> {
            Ok(())
        }

        fn save_config(&self, _request: SaveConfigRequest) -> Result<bool, ControlError> {
            Ok(true)
        }

        fn plugin_action(
            &self,
            device_id: &DeviceId,
            action: PluginAction,
        ) -> Result<(), ControlError> {
            self.actions
                .lock()
                .expect("lock")
                .push((device_id.clone(), action));
            Ok(())
        }

        fn cancel_transfer(
            &self,
            _device_id: &DeviceId,
            _transfer_id: u64,
        ) -> Result<bool, ControlError> {
            Ok(true)
        }

        fn share_file(&self, _device_id: &DeviceId, _path: PathBuf) -> Result<u64, ControlError> {
            Ok(1024)
        }

        fn get_sftp_credentials(
            &self,
            _device_id: &DeviceId,
        ) -> Result<Option<SftpCredentials>, ControlError> {
            Ok(None)
        }
    }

    fn sample_snapshot(dev: &DeviceId) -> GuiSnapshot {
        let tel = DeviceTelemetry {
            battery: Some(BatteryTelemetry {
                charge: Some(82),
                charging: true,
                threshold_event: 0,
            }),
            ..DeviceTelemetry::default()
        };
        let roster = vec![
            PluginSlotStatus {
                name: "ping".into(),
                summary: "Ping".into(),
                enabled: true,
                healthy: true,
                desktop_supported: true,
                requirement: "none".into(),
                incoming: Vec::new(),
                outgoing: Vec::new(),
                failure_reason: None,
            },
            PluginSlotStatus {
                name: "presenter".into(),
                summary: "Presenter".into(),
                enabled: false,
                healthy: true,
                desktop_supported: false,
                requirement: "input".into(),
                incoming: Vec::new(),
                outgoing: Vec::new(),
                failure_reason: None,
            },
        ];
        GuiSnapshot {
            status: DaemonStatus {
                version: "0.4.1".into(),
                pid: 4242,
                uptime_secs: 120,
                identity: IdentitySummary {
                    device_id: DeviceId::new("0123456789abcdef0123456789abcdef").expect("id"),
                    device_name: "Host".into(),
                    device_type: "desktop".into(),
                    fingerprint: "aa".repeat(32),
                    tcp_port: 1716,
                },
                incoming_dir: PathBuf::from("/tmp/incoming"),
                connected: Vec::new(),
                paired: vec![PairedDevice {
                    device_id: dev.clone(),
                    device_name: "Redmi".into(),
                    device_type: "phone".into(),
                    connected: true,
                }],
                pending_pairings: vec![PairingSummary {
                    device_id: dev.clone(),
                    device_name: "Redmi".into(),
                    fingerprint: "bb".repeat(32),
                    verification_key: Some("12345678".into()),
                }],
                transfers: Vec::new(),
                truncated: false,
            },
            telemetry: vec![(dev.clone(), tel)],
            roster_plugins: roster,
            global_plugin_overrides: vec![("ping".into(), false)],
            device_plugin_overrides: vec![(dev.clone(), vec![("ping".into(), true)])],
            config: DaemonConfigSnapshot::default(),
        }
    }

    #[test]
    fn studio_client_with_in_memory_port_handles_polling_and_actions() {
        let dev = DeviceId::new("fedcba9876543210fedcba9876543210").expect("dev");
        let snap = sample_snapshot(&dev);
        let client = StudioClient::with_port(
            PathBuf::from("/tmp/handfast-test"),
            InMemoryControlPort::running(snap, 7),
        );

        match client.gui_snapshot_if_changed(None).expect("poll") {
            IncrementalSnapshotOutcome::Running {
                revision,
                changed,
                snapshot,
                ..
            } => {
                assert_eq!(revision, 7);
                assert!(changed);
                assert!(snapshot.is_some());
            }
            other => panic!("expected Running, got {other:?}"),
        }

        match client.gui_snapshot_if_changed(Some(7)).expect("unchanged") {
            IncrementalSnapshotOutcome::Running {
                revision,
                changed,
                snapshot,
                ..
            } => {
                assert_eq!(revision, 7);
                assert!(!changed);
                assert!(snapshot.is_none());
            }
            other => panic!("expected Unchanged Running, got {other:?}"),
        }

        client
            .plugin_action(&dev, PluginAction::FindMyPhone)
            .expect("action");
        assert_eq!(client.port.actions.lock().expect("lock").len(), 1);

        let stopped = StudioClient::with_port(
            PathBuf::from("/tmp/handfast-test"),
            InMemoryControlPort::stopped(),
        );
        assert!(matches!(
            stopped.gui_snapshot().expect("stopped poll"),
            SnapshotOutcome::Stopped
        ));
    }

    #[test]
    fn build_tray_snapshot_and_resolve_plugin_rows_enforce_precedence() {
        let dev = DeviceId::new("fedcba9876543210fedcba9876543210").expect("dev");
        let snap = sample_snapshot(&dev);

        let stopped = build_tray_snapshot(None, true);
        assert_eq!(stopped.icon_state, TrayIconState::Stopped);
        assert!(!stopped.daemon_running);

        let active = build_tray_snapshot(Some(&snap), false);
        assert_eq!(active.icon_state, TrayIconState::Attention);
        assert_eq!(active.connected_count, 1);
        assert_eq!(active.devices[0].battery_charge, Some(82));
        assert!(active.devices[0].battery_charging);
        assert_eq!(active.pending_pairings[0].verification_key, "12345678");

        let global_rows = resolve_plugin_rows(&snap, None);
        assert_eq!(global_rows.len(), 2);
        assert!(!global_rows[0].effective_enabled);
        assert_eq!(global_rows[0].explicit_override, Some(false));
        assert!(!global_rows[1].effective_enabled);

        // Device without live per-plugin slots falls back to roster + device override > global.
        let dev_rows = resolve_plugin_rows(&snap, Some(&dev));
        assert_eq!(dev_rows[0].explicit_override, Some(true));
        assert_eq!(dev_rows[0].global_override, Some(false));
        assert!(!dev_rows[1].effective_enabled, "unsupported stays disabled");
    }

    #[test]
    fn expand_share_paths_caps_top_level_folders_and_skips_subdirs() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("subdir")).expect("mkdir");
        for i in 0..105 {
            std::fs::write(dir.path().join(format!("file-{i:03}.txt")), b"x").expect("write");
        }
        let expanded = expand_share_paths(&[dir.path().to_path_buf()]).expect("expand");
        assert_eq!(expanded.files.len(), MAX_FOLDER_EXPANSION_FILES);
        assert!(expanded.truncated);
        assert_eq!(expanded.skipped_non_files, 1);
    }

    #[test]
    fn adaptive_poll_delay_backs_off_when_idle_and_holds_during_transfers() {
        let base = Duration::from_secs(1);
        assert_eq!(next_adaptive_poll_delay(base, false, 1, false), base);
        assert_eq!(
            next_adaptive_poll_delay(base, false, 2, false),
            Duration::from_millis(2500)
        );
        assert_eq!(
            next_adaptive_poll_delay(base, false, 5, false),
            Duration::from_secs(4)
        );
        assert_eq!(
            next_adaptive_poll_delay(base, true, 5, false),
            Duration::from_secs(15)
        );
        assert_eq!(next_adaptive_poll_delay(base, true, 10, true), base);
    }

    #[test]
    fn auto_start_retry_delay_escalates_and_caps() {
        assert_eq!(auto_start_retry_delay(0), Duration::from_secs(3));
        assert_eq!(auto_start_retry_delay(1), Duration::from_secs(10));
        assert_eq!(auto_start_retry_delay(2), Duration::from_secs(30));
        assert_eq!(auto_start_retry_delay(9), Duration::from_secs(30));
    }
}
