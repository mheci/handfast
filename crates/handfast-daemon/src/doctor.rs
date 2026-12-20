//! Local environment and daemon diagnostics (`handfast doctor`).
//!
//! Produces a structured [`DoctorReport`] suitable for CLI output, `--json`,
//! and the WinUI C-ABI bridge (`op: "run_doctor"`). Reports never include
//! private keys, SFTP passwords, full certificate fingerprints, or peer IP
//! addresses.

use std::fmt;
use std::path::{Path, PathBuf};

use handfast_desktop::{Desktop, DesktopCapabilities, DesktopOptions};
use handfast_store::{Store, AUTO_COMPACT_THRESHOLD_BYTES};
use serde::{Deserialize, Serialize};

use crate::control::{ControlError, ControlPool, DaemonStatus};
use crate::identity;
use crate::service::{
    default_log_path, firewall_rules_present, CommandRunner, Service, SystemCommands,
};

/// Severity of one diagnostic check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    /// Check passed cleanly.
    Ok,
    /// Non-fatal issue or optional capability unavailable.
    Warn,
    /// Blocking error that requires user action.
    Fail,
}

impl CheckStatus {
    const fn badge(self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::Warn => "WARN",
            Self::Fail => "FAIL",
        }
    }
}

/// One structured diagnostic check item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorCheck {
    /// Stable machine-readable check name (`"state_dir"`, `"daemon"`, `"store"`, `"autostart"`, `"firewall"`, `"desktop"`).
    pub name: String,
    /// Result severity (`"ok"`, `"warn"`, or `"fail"`).
    pub status: CheckStatus,
    /// Human-readable summary containing zero secrets or peer IPs.
    pub detail: String,
}

/// Compact summary of `state.db` included in [`DoctorReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorStoreStats {
    /// On-disk size of `state.db` in bytes.
    pub file_bytes: u64,
    /// Total known device rows (paired + discovered).
    pub device_count: usize,
    /// Devices with a cryptographic certificate pin.
    pub paired_count: usize,
    /// Total plugin override rows (global + per-device).
    pub plugin_override_count: usize,
    /// Total persisted settings rows.
    pub setting_count: usize,
    /// Whether a daemon identity record is present.
    pub has_identity: bool,
    /// Whether `state.db` was compacted during this doctor run.
    pub compacted: bool,
}

/// Structured local environment and daemon health report (zero secrets or PII).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorReport {
    /// `true` when zero checks reported [`CheckStatus::Fail`].
    pub healthy: bool,
    /// Handfast version string.
    pub version: String,
    /// Operating system identifier (`std::env::consts::OS`).
    pub platform: String,
    /// Whether the local daemon control channel responded.
    pub daemon_running: bool,
    /// Live daemon PID when running.
    pub daemon_pid: Option<u32>,
    /// Live daemon uptime in seconds when running.
    pub daemon_uptime_secs: Option<u64>,
    /// Whether the per-user logon autostart task or systemd unit is installed.
    pub autostart_installed: bool,
    /// Whether required UDP 1716 / TCP 1716-1764 firewall rules are present
    /// (`None` when the host does not use a queryable firewall profile).
    pub firewall_ok: Option<bool>,
    /// Compact database metrics when `state.db` exists and could be inspected.
    pub store_stats: Option<DoctorStoreStats>,
    /// Active desktop adapter capabilities on this host.
    pub capabilities: DesktopCapabilities,
    /// Ordered list of diagnostic checks.
    pub checks: Vec<DoctorCheck>,
}

impl fmt::Display for DoctorReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "handfast {} ({}) — {}",
            self.version,
            self.platform,
            if self.healthy {
                "healthy"
            } else {
                "issues detected"
            }
        )?;
        for check in &self.checks {
            writeln!(
                f,
                "  [{:4}] {}: {}",
                check.status.badge(),
                check.name,
                check.detail
            )?;
        }
        Ok(())
    }
}

/// Run local diagnostics against `data_dir` using the host's real OS commands.
#[must_use]
pub fn run_doctor(data_dir: &Path, compact_store: bool) -> DoctorReport {
    run_doctor_with_runner(data_dir, compact_store, &SystemCommands)
}

/// Run local diagnostics against `data_dir` with an explicit [`CommandRunner`].
#[must_use]
pub fn run_doctor_with_runner(
    data_dir: &Path,
    compact_store: bool,
    runner: &dyn CommandRunner,
) -> DoctorReport {
    let mut checks = Vec::with_capacity(6);

    // 1. State directory ownership & symlink/reparse-point verification.
    let state_dir_check = if !data_dir.exists() {
        DoctorCheck {
            name: "state_dir".to_string(),
            status: CheckStatus::Warn,
            detail: "state directory has not been created yet".to_string(),
        }
    } else {
        match identity::ensure_owned_state_path(data_dir) {
            Ok(()) => DoctorCheck {
                name: "state_dir".to_string(),
                status: CheckStatus::Ok,
                detail: "state directory exists and is owned by the current user".to_string(),
            },
            Err(error) => DoctorCheck {
                name: "state_dir".to_string(),
                status: CheckStatus::Fail,
                detail: format!("state directory security check failed: {error}"),
            },
        }
    };
    checks.push(state_dir_check);

    // 2. Daemon control-channel reachability.
    let mut daemon_status: Option<DaemonStatus> = None;
    let mut autostart_installed = false;
    let daemon_check = match ControlPool::checkout(data_dir) {
        Ok(pooled) => match pooled.client() {
            Ok(client) => {
                let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("handfast"));
                let log = default_log_path(data_dir);
                if let Ok(service) = Service::new(exe, data_dir.to_path_buf(), log, runner) {
                    autostart_installed = service.status(client).installed;
                }
                match client.status() {
                    Ok(status) => {
                        let detail = format!(
                            "running (pid {}, uptime {}s, {} paired, {} connected, {} active transfers)",
                            status.pid,
                            status.uptime_secs,
                            status.paired.len(),
                            status.connected.len(),
                            status.transfers.len(),
                        );
                        daemon_status = Some(status);
                        DoctorCheck {
                            name: "daemon".to_string(),
                            status: CheckStatus::Ok,
                            detail,
                        }
                    }
                    Err(ControlError::NotRunning) => DoctorCheck {
                        name: "daemon".to_string(),
                        status: CheckStatus::Warn,
                        detail: "daemon is not running".to_string(),
                    },
                    Err(error) => DoctorCheck {
                        name: "daemon".to_string(),
                        status: CheckStatus::Fail,
                        detail: format!("control channel unreachable: {error}"),
                    },
                }
            }
            Err(error) => DoctorCheck {
                name: "daemon".to_string(),
                status: CheckStatus::Fail,
                detail: format!("control client error: {error}"),
            },
        },
        Err(error) => DoctorCheck {
            name: "daemon".to_string(),
            status: CheckStatus::Fail,
            detail: format!("cannot initialize control client: {error}"),
        },
    };
    checks.push(daemon_check);

    let daemon_running = daemon_status.is_some();
    let daemon_pid = daemon_status.as_ref().map(|s| s.pid);
    let daemon_uptime_secs = daemon_status.as_ref().map(|s| s.uptime_secs);

    // 3. Embedded state.db health, size, and optional compaction.
    let (store_stats, store_check) = inspect_store(data_dir, daemon_status.as_ref(), compact_store);
    checks.push(store_check);

    // 4. Per-user autostart registration.
    checks.push(if autostart_installed {
        DoctorCheck {
            name: "autostart".to_string(),
            status: CheckStatus::Ok,
            detail: "per-user logon autostart is installed".to_string(),
        }
    } else {
        DoctorCheck {
            name: "autostart".to_string(),
            status: CheckStatus::Warn,
            detail: "per-user logon autostart is not installed".to_string(),
        }
    });

    // 5. Firewall rule check (UDP 1716, TCP 1716-1764).
    let firewall_ok = firewall_rules_present(runner);
    checks.push(match firewall_ok {
        Some(true) => DoctorCheck {
            name: "firewall".to_string(),
            status: CheckStatus::Ok,
            detail: "UDP 1716 and TCP 1716-1764 firewall rules are present".to_string(),
        },
        Some(false) => DoctorCheck {
            name: "firewall".to_string(),
            status: CheckStatus::Warn,
            detail: "UDP 1716 / TCP 1716-1764 firewall rules missing; run 'handfast service install' for netsh commands".to_string(),
        },
        None => DoctorCheck {
            name: "firewall".to_string(),
            status: CheckStatus::Ok,
            detail: "firewall rule probe not required on this platform".to_string(),
        },
    });

    // 6. Desktop adapter capabilities (respects HANDFAST_HEADLESS_DESKTOP=1 in tests).
    let capabilities = detect_capabilities();
    let available = count_capabilities(&capabilities);
    checks.push(DoctorCheck {
        name: "desktop".to_string(),
        status: if available > 0 {
            CheckStatus::Ok
        } else {
            CheckStatus::Warn
        },
        detail: format!("{available} desktop adapter(s) available on this host"),
    });

    let healthy = !checks.iter().any(|check| check.status == CheckStatus::Fail);

    DoctorReport {
        healthy,
        version: env!("CARGO_PKG_VERSION").to_string(),
        platform: std::env::consts::OS.to_string(),
        daemon_running,
        daemon_pid,
        daemon_uptime_secs,
        autostart_installed,
        firewall_ok,
        store_stats,
        capabilities,
        checks,
    }
}

fn inspect_store(
    data_dir: &Path,
    live_status: Option<&DaemonStatus>,
    compact_store: bool,
) -> (Option<DoctorStoreStats>, DoctorCheck) {
    let state_path = data_dir.join("state.db");
    if !state_path.exists() {
        return (
            None,
            DoctorCheck {
                name: "store".to_string(),
                status: CheckStatus::Warn,
                detail: "state.db has not been initialized yet".to_string(),
            },
        );
    }
    if let Err(error) = identity::ensure_owned_state_path(&state_path) {
        return (
            None,
            DoctorCheck {
                name: "store".to_string(),
                status: CheckStatus::Fail,
                detail: format!("state.db ownership check failed: {error}"),
            },
        );
    }

    let file_bytes = std::fs::metadata(&state_path)
        .map(|meta| meta.len())
        .unwrap_or(0);

    // Avoid opening redb while the live daemon holds the exclusive file lock.
    if let Some(status) = live_status {
        let stats = DoctorStoreStats {
            file_bytes,
            device_count: status.paired.len(),
            paired_count: status.paired.len(),
            plugin_override_count: 0,
            setting_count: 0,
            has_identity: true,
            compacted: false,
        };
        if compact_store {
            return (
                Some(stats),
                DoctorCheck {
                    name: "store".to_string(),
                    status: CheckStatus::Warn,
                    detail: format!(
                        "state.db is {} KiB and locked by the running daemon; stop the daemon before running --compact-store",
                        file_bytes / 1024
                    ),
                },
            );
        }
        return (
            Some(stats),
            DoctorCheck {
                name: "store".to_string(),
                status: CheckStatus::Ok,
                detail: format!(
                    "state.db is {} KiB ({} paired device(s), locked by running daemon)",
                    file_bytes / 1024,
                    status.paired.len(),
                ),
            },
        );
    }

    let mut store = match Store::open(&state_path) {
        Ok(store) => store,
        Err(error) => {
            return (
                None,
                DoctorCheck {
                    name: "store".to_string(),
                    status: CheckStatus::Fail,
                    detail: format!("failed to open state.db: {error}"),
                },
            );
        }
    };

    let compacted = if compact_store {
        match store.compact() {
            Ok(freed) => freed,
            Err(error) => {
                return (
                    None,
                    DoctorCheck {
                        name: "store".to_string(),
                        status: CheckStatus::Fail,
                        detail: format!("state.db compaction failed: {error}"),
                    },
                );
            }
        }
    } else {
        false
    };

    match store.stats() {
        Ok(raw) => {
            let stats = DoctorStoreStats {
                file_bytes: raw.file_bytes,
                device_count: raw.device_count,
                paired_count: raw.paired_count,
                plugin_override_count: raw.plugin_override_count,
                setting_count: raw.setting_count,
                has_identity: raw.has_identity,
                compacted,
            };
            let oversized = !compact_store && raw.file_bytes > AUTO_COMPACT_THRESHOLD_BYTES;
            let status = if oversized {
                CheckStatus::Warn
            } else {
                CheckStatus::Ok
            };
            let mut detail = format!(
                "state.db is {} KiB ({} device(s), {} paired, {} override(s), {} setting(s))",
                raw.file_bytes / 1024,
                raw.device_count,
                raw.paired_count,
                raw.plugin_override_count,
                raw.setting_count,
            );
            if compacted {
                detail.push_str("; compacted");
            } else if oversized {
                detail
                    .push_str("; exceeds 2 MiB auto-compact threshold (run with --compact-store)");
            }
            (
                Some(stats),
                DoctorCheck {
                    name: "store".to_string(),
                    status,
                    detail,
                },
            )
        }
        Err(error) => (
            None,
            DoctorCheck {
                name: "store".to_string(),
                status: CheckStatus::Fail,
                detail: format!("failed to read state.db stats: {error}"),
            },
        ),
    }
}

fn detect_capabilities() -> DesktopCapabilities {
    if std::env::var_os("HANDFAST_HEADLESS_DESKTOP").is_some_and(|v| !v.is_empty() && v != "0") {
        return Desktop::default().capabilities();
    }
    Desktop::detect(DesktopOptions::default()).capabilities()
}

fn count_capabilities(caps: &DesktopCapabilities) -> usize {
    [
        caps.clipboard,
        caps.notifications,
        caps.media,
        caps.volume,
        caps.input,
        caps.screensaver,
        caps.lock,
        caps.shell,
        caps.files,
        caps.battery,
        caps.presenter,
        caps.telephony,
        caps.contacts,
        caps.display,
    ]
    .into_iter()
    .filter(|flag| *flag)
    .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::CommandOutput;
    use handfast_store::{DeviceRecord, IdentityRecord};

    struct FakeRunner;

    impl CommandRunner for FakeRunner {
        fn run(&self, _program: &str, _args: &[&str]) -> std::io::Result<CommandOutput> {
            Ok(CommandOutput {
                success: false,
                stdout: String::new(),
                stderr: String::new(),
            })
        }
    }

    #[test]
    fn doctor_reports_store_stats_compacts_and_leaks_no_secrets() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state_path = dir.path().join("state.db");
        {
            let store = Store::open(&state_path).expect("open store");
            store
                .upsert_device(&DeviceRecord {
                    id: "0123456789abcdef0123456789abcdef".to_string(),
                    name: "Pixel".to_string(),
                    device_type: "phone".to_string(),
                    paired: true,
                    last_seen: Some(1_700_000_000),
                    certificate_fingerprint: Some([0xAA; 32]),
                })
                .expect("upsert");
            store
                .set_identity(&IdentityRecord {
                    device_id: "fedcba9876543210fedcba9876543210".to_string(),
                    cert_der: b"SUPER_SECRET_CERT_BYTES".to_vec(),
                    key_der: b"SUPER_SECRET_PRIVATE_KEY_MATERIAL".to_vec(),
                })
                .expect("set identity");
            store
                .set_global_plugin_enabled("ping", false)
                .expect("set plugin");
            store
                .set_setting("device_name", "Workstation")
                .expect("set setting");
        }

        let report = run_doctor_with_runner(dir.path(), true, &FakeRunner);
        assert!(report.healthy, "report should be healthy: {report}");
        assert!(!report.daemon_running);

        let stats = report.store_stats.expect("store stats populated");
        assert!(stats.file_bytes > 0);
        assert_eq!(stats.device_count, 1);
        assert_eq!(stats.paired_count, 1);
        assert_eq!(stats.plugin_override_count, 1);
        assert_eq!(stats.setting_count, 1);
        assert!(stats.has_identity);

        let json = serde_json::to_string(&report).expect("serialize doctor report");
        assert!(!json.contains("SUPER_SECRET_PRIVATE_KEY_MATERIAL"));
        assert!(!json.contains("SUPER_SECRET_CERT_BYTES"));
        assert!(!json.contains("aaaaaaaaaaaaaaaa"));

        let text = report.to_string();
        assert!(text.contains("state_dir"));
        assert!(text.contains("store"));
    }

    #[test]
    fn doctor_handles_missing_state_dir_without_failing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("does-not-exist-yet");
        let report = run_doctor_with_runner(&missing, false, &FakeRunner);
        assert!(report.healthy);
        assert!(report.store_stats.is_none());
        assert!(report
            .checks
            .iter()
            .any(|c| c.name == "state_dir" && c.status == CheckStatus::Warn));
    }
}
