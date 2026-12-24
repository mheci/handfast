//! Platform-neutral desktop studio client over the local Control Channel.
//!
//! Consolidates pooled Control Channel access, revision-gated snapshot polling,
//! adaptive poll/auto-start backoff policies, daemon lifecycle management,
//! bounded folder-to-file share expansion, and typed peer/plugin commands so
//! both the Linux Rune GUI worker and the Windows WinUI 3 FFI bridge sit as
//! thin adapters over one deep module.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use handfast_proto::DeviceId;
use handfast_runtime::{PluginAction, SftpCredentials};

use crate::control::{
    ControlClient, ControlError, ControlPool, GuiSnapshot, PooledControl, SaveConfigRequest,
};
use crate::service::{default_log_path, Service, SystemCommands};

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

/// Deep platform-neutral Control Channel client for desktop studios.
#[derive(Debug, Clone)]
pub struct StudioClient {
    data_dir: PathBuf,
}

impl StudioClient {
    /// Bind a studio client to `data_dir`.
    #[must_use]
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
        }
    }

    /// Data directory targeted by this client.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Check out a pooled Control Channel client.
    pub fn checkout(&self) -> Result<PooledControl, String> {
        ControlPool::checkout(&self.data_dir)
            .map_err(|e| format!("cannot initialize local control client: {e}"))
    }

    /// Fetch a full `GuiSnapshot` (falling back to legacy `status` on older daemons).
    pub fn gui_snapshot(&self) -> Result<SnapshotOutcome, String> {
        let pooled = self.checkout()?;
        let control = pooled.client().map_err(|e| e.to_string())?;
        Ok(match control.gui_snapshot_with_fallback() {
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
        let pooled = self.checkout()?;
        let control = pooled.client().map_err(|e| e.to_string())?;
        Ok(match control.gui_snapshot_if_changed(since_revision) {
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

    /// Start the daemon detached (or via service registration) using `daemon_exe`.
    pub fn start_daemon(&self, daemon_exe: PathBuf) -> Result<(), String> {
        let log = default_log_path(&self.data_dir);
        let service = Service::new(daemon_exe, self.data_dir.clone(), log, &SystemCommands)
            .map_err(|e| e.to_string())?;
        let pooled = self.checkout()?;
        let control = pooled.client().map_err(|e| e.to_string())?;
        service
            .start_or_spawn_detached(control)
            .map_err(|e| e.to_string())
    }

    /// Stop the running daemon using `daemon_exe`.
    pub fn stop_daemon(&self, daemon_exe: PathBuf) -> Result<(), String> {
        let log = default_log_path(&self.data_dir);
        let service = Service::new(daemon_exe, self.data_dir.clone(), log, &SystemCommands)
            .map_err(|e| e.to_string())?;
        let pooled = self.checkout()?;
        let control = pooled.client().map_err(|e| e.to_string())?;
        service.stop(control).map_err(|e| e.to_string())
    }

    /// Stop the running daemon, wait up to 5 s for exit, and start it again.
    pub fn restart_daemon(&self, daemon_exe: PathBuf) -> Result<(), String> {
        let log = default_log_path(&self.data_dir);
        let service = Service::new(daemon_exe, self.data_dir.clone(), log, &SystemCommands)
            .map_err(|e| e.to_string())?;
        let pooled = self.checkout()?;
        let control = pooled.client().map_err(|e| e.to_string())?;
        let _ = service.stop(control);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if matches!(control.status(), Err(ControlError::NotRunning)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        service
            .start_or_spawn_detached(control)
            .map_err(|e| e.to_string())
    }

    /// Initiate an outbound Pairing request and return the Verification Key.
    pub fn pair_request(&self, device_id: &DeviceId) -> Result<String, String> {
        let pooled = self.checkout()?;
        pooled
            .client()
            .map_err(|e| e.to_string())?
            .pair_request(device_id)
            .map_err(|e| e.to_string())
    }

    /// Accept or reject a pending Pairing request bound to `fingerprint`.
    pub fn pairing_decision(
        &self,
        device_id: &DeviceId,
        accept: bool,
        fingerprint: &str,
    ) -> Result<(), String> {
        let pooled = self.checkout()?;
        pooled
            .client()
            .map_err(|e| e.to_string())?
            .pairing_decision(device_id, accept, fingerprint)
            .map_err(|e| e.to_string())
    }

    /// Revoke trust for a paired Device.
    pub fn unpair(&self, device_id: &DeviceId) -> Result<(), String> {
        let pooled = self.checkout()?;
        pooled
            .client()
            .map_err(|e| e.to_string())?
            .unpair(device_id)
            .map_err(|e| e.to_string())
    }

    /// Persist a global Plugin Override.
    pub fn set_global_plugin_enabled(
        &self,
        plugin: &str,
        enabled: Option<bool>,
    ) -> Result<(), String> {
        let pooled = self.checkout()?;
        pooled
            .client()
            .map_err(|e| e.to_string())?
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
        let pooled = self.checkout()?;
        pooled
            .client()
            .map_err(|e| e.to_string())?
            .set_device_plugin_enabled(device_id, plugin, enabled)
            .map_err(|e| e.to_string())
    }

    /// Persist host Plugin Configuration changes, returning whether a daemon restart is required.
    pub fn save_config(&self, request: SaveConfigRequest) -> Result<bool, String> {
        let pooled = self.checkout()?;
        pooled
            .client()
            .map_err(|e| e.to_string())?
            .save_config(request)
            .map_err(|e| e.to_string())
    }

    /// Dispatch a typed PluginAction to a connected Device Session.
    pub fn plugin_action(&self, device_id: &DeviceId, action: PluginAction) -> Result<(), String> {
        let pooled = self.checkout()?;
        pooled
            .client()
            .map_err(|e| e.to_string())?
            .plugin_action(device_id, action)
            .map_err(|e| e.to_string())
    }

    /// Cancel an active or queued Payload Transfer by ID.
    pub fn cancel_transfer(&self, device_id: &DeviceId, transfer_id: u64) -> Result<bool, String> {
        let pooled = self.checkout()?;
        pooled
            .client()
            .map_err(|e| e.to_string())?
            .cancel_transfer(device_id, transfer_id)
            .map_err(|e| e.to_string())
    }

    /// Send a single file over a dedicated Control Channel connection so large
    /// transfers never contend with pooled RPCs.
    pub fn share_file(&self, device_id: &DeviceId, path: PathBuf) -> Result<u64, String> {
        let client = ControlClient::new(self.data_dir.clone())
            .map_err(|e| format!("cannot initialize share client: {e}"))?;
        client
            .share_file(device_id, path)
            .map_err(|e| e.to_string())
    }

    /// Fetch ephemeral SFTP credentials for a connected Device.
    pub fn get_sftp_credentials(
        &self,
        device_id: &DeviceId,
    ) -> Result<Option<SftpCredentials>, String> {
        let pooled = self.checkout()?;
        pooled
            .client()
            .map_err(|e| e.to_string())?
            .get_sftp_credentials(device_id)
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
