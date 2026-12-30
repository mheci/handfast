//! In-process embedded daemon supervisor for single-process desktop sessions.
//!
//! Runs [`crate::run`] inside the same `Handfast.exe` (Windows) or `handfast`
//! (Linux) process on a dedicated single-threaded Tokio thread so launching the
//! desktop studio never spawns a second OS daemon process or triggers duplicate
//! Windows Defender Firewall prompts. External daemons (such as a `systemd`
//! user service or CLI `handfast daemon`) are detected via the Control Channel
//! and attached cleanly without conflict.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tokio::sync::oneshot;

use crate::control::{ControlClient, ControlError};
use crate::service::default_log_path;
use crate::{DaemonArgs, SHUTDOWN_GRACE};

const START_WAIT_TIMEOUT: Duration = Duration::from_secs(4);
const START_POLL_INTERVAL: Duration = Duration::from_millis(40);

struct EmbeddedHandle {
    shutdown: Option<oneshot::Sender<()>>,
    error: Arc<Mutex<Option<String>>>,
    thread: Option<JoinHandle<()>>,
}

impl EmbeddedHandle {
    fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    fn stop_and_join(&mut self, data_dir: &Path) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Ok(control) = ControlClient::new(data_dir.to_path_buf()) {
            let _ = control.shutdown();
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

fn registry() -> &'static Mutex<HashMap<PathBuf, EmbeddedHandle>> {
    static REGISTRY: OnceLock<Mutex<HashMap<PathBuf, EmbeddedHandle>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn canonical_key(data_dir: &Path) -> PathBuf {
    let abs = std::path::absolute(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    if let Ok(canonical) = std::fs::canonicalize(&abs) {
        return canonical;
    }
    // Canonicalize the deepest existing ancestor and re-append the non-existent
    // suffix so the registry key is identical before and after `create_dir_all`
    // (avoiding `C:\...` vs `\\?\C:\...` mismatches on Windows and symlink
    // mismatches on Unix).
    let mut missing = Vec::new();
    let mut cursor = abs.as_path();
    while let Some(parent) = cursor.parent() {
        if let Some(name) = cursor.file_name() {
            missing.push(name.to_os_string());
        }
        if let Ok(mut base) = std::fs::canonicalize(parent) {
            for part in missing.into_iter().rev() {
                base.push(part);
            }
            return base;
        }
        cursor = parent;
    }
    abs
}

/// Whether this process currently owns a live embedded daemon for `data_dir`.
#[must_use]
pub fn is_running_embedded(data_dir: &Path) -> bool {
    let key = canonical_key(data_dir);
    let guard = registry()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.get(&key).is_some_and(|h| !h.is_finished())
}

/// Ensure a Handfast daemon is running for `data_dir`.
///
/// - If a daemon (embedded or external) is already answering on the Control
///   Channel, returns `Ok(false)` immediately without starting a second one.
/// - Otherwise starts [`crate::run`] in-process on a dedicated background
///   Tokio thread inside this process, waits until the Control Channel answers
///   `status()`, and returns `Ok(true)`.
///
/// # Errors
///
/// Fails when the embedded daemon thread cannot be spawned, exits with a
/// startup error, or fails to open its Control Channel before timeout.
pub fn ensure_running(data_dir: &Path) -> Result<bool, String> {
    let control = ControlClient::new(data_dir.to_path_buf()).map_err(|e| e.to_string())?;
    if control.status().is_ok() {
        return Ok(false);
    }

    let key = canonical_key(data_dir);
    let error_slot = {
        let mut guard = registry()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = guard.get(&key) {
            if !existing.is_finished() {
                Arc::clone(&existing.error)
            } else {
                guard.remove(&key);
                spawn_into_registry(&mut guard, key.clone(), data_dir.to_path_buf())?
            }
        } else {
            spawn_into_registry(&mut guard, key.clone(), data_dir.to_path_buf())?
        }
    };

    let deadline = Instant::now() + START_WAIT_TIMEOUT;
    loop {
        if control.status().is_ok() {
            return Ok(true);
        }
        if let Some(err) = error_slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            let mut guard = registry()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(mut handle) = guard.remove(&key) {
                if let Some(thread) = handle.thread.take() {
                    let _ = thread.join();
                }
            }
            return Err(err);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(format!(
                "embedded daemon did not become ready on the Control Channel within {}s",
                START_WAIT_TIMEOUT.as_secs()
            ));
        }
        thread::sleep(START_POLL_INTERVAL.min(deadline - now));
    }
}

fn spawn_into_registry(
    guard: &mut HashMap<PathBuf, EmbeddedHandle>,
    key: PathBuf,
    data_dir: PathBuf,
) -> Result<Arc<Mutex<Option<String>>>, String> {
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let error_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let thread_err = Arc::clone(&error_slot);
    let log_file = default_log_path(&data_dir);

    let thread = thread::Builder::new()
        .name("handfast-daemon".to_string())
        .spawn(move || {
            #[cfg(not(test))]
            if let Err(err) = crate::cli::try_init_tracing(Some(&log_file)) {
                eprintln!(
                    "handfast: warning: could not initialize log file {}: {err}",
                    log_file.display()
                );
            }
            let args = DaemonArgs {
                data_dir: Some(data_dir),
                log_file: Some(log_file),
                ..DaemonArgs::default()
            };
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .max_blocking_threads(6)
                .thread_keep_alive(Duration::from_secs(10))
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    *thread_err
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(format!("cannot create embedded daemon runtime: {err}"));
                    return;
                }
            };
            let result = runtime.block_on(crate::run(args, async move {
                let _ = shutdown_rx.await;
            }));
            runtime.shutdown_timeout(SHUTDOWN_GRACE);
            if let Err(err) = result {
                *thread_err
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(err.to_string());
            }
        })
        .map_err(|e| format!("cannot spawn embedded daemon thread: {e}"))?;

    guard.insert(
        key,
        EmbeddedHandle {
            shutdown: Some(shutdown_tx),
            error: Arc::clone(&error_slot),
            thread: Some(thread),
        },
    );
    Ok(error_slot)
}

/// Stop the embedded daemon for `data_dir` if owned by this process.
///
/// Returns `Ok(true)` if an in-process daemon was stopped, or `Ok(false)` if
/// no embedded daemon was registered for `data_dir`.
pub fn stop(data_dir: &Path) -> Result<bool, String> {
    let key = canonical_key(data_dir);
    let removed = {
        let mut guard = registry()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.remove(&key)
    };
    let Some(mut handle) = removed else {
        return Ok(false);
    };
    handle.stop_and_join(data_dir);
    let control = ControlClient::new(data_dir.to_path_buf()).map_err(|e| e.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if matches!(control.status(), Err(ControlError::NotRunning)) {
            break;
        }
        thread::sleep(START_POLL_INTERVAL);
    }
    Ok(true)
}

/// Gracefully stop every embedded daemon owned by this process (for example on
/// desktop tray exit so `state.db` flushes and peers receive `on_disconnect`).
pub fn shutdown_all() {
    let entries: Vec<(PathBuf, EmbeddedHandle)> = {
        let mut guard = registry()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.drain().collect()
    };
    for (dir, mut handle) in entries {
        handle.stop_and_join(&dir);
    }
}

#[cfg(all(test, unix))]
pub(crate) static XDG_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[cfg(all(test, unix))]
pub(crate) struct XdgRuntimeGuard {
    prev: Option<std::ffi::OsString>,
    _dir: tempfile::TempDir,
}

#[cfg(all(test, unix))]
impl XdgRuntimeGuard {
    pub(crate) fn new() -> std::io::Result<Self> {
        let dir = tempfile::tempdir()?;
        let prev = std::env::var_os("XDG_RUNTIME_DIR");
        std::env::set_var("XDG_RUNTIME_DIR", dir.path());
        Ok(Self { prev, _dir: dir })
    }
}

#[cfg(all(test, unix))]
impl Drop for XdgRuntimeGuard {
    fn drop(&mut self) {
        match &self.prev {
            Some(prev) => std::env::set_var("XDG_RUNTIME_DIR", prev),
            None => std::env::remove_var("XDG_RUNTIME_DIR"),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn canonical_key_matches_before_and_after_data_dir_creation() {
        let temp = tempfile::tempdir().expect("tempdir");
        let nested = temp.path().join("fresh").join("state");
        let before = canonical_key(&nested);
        std::fs::create_dir_all(&nested).expect("mkdir nested");
        let after = canonical_key(&nested);
        assert_eq!(before, after);
    }

    #[test]
    fn embedded_daemon_starts_answers_status_and_stops_cleanly_in_process() {
        #[cfg(unix)]
        let _env_guard = XDG_TEST_LOCK.blocking_lock();
        #[cfg(unix)]
        let _xdg_restore = XdgRuntimeGuard::new().expect("temp xdg runtime dir");
        let temp = tempfile::tempdir().expect("tempdir");

        let data_dir = temp.path().join("data");
        // Intentionally do NOT pre-create `data_dir` so `canonical_key` is
        // exercised across pre-creation `ensure_running` and post-creation `stop`.
        assert!(!is_running_embedded(&data_dir));
        let started = ensure_running(&data_dir).expect("start embedded daemon");
        assert!(started, "first call starts the embedded daemon");
        assert!(is_running_embedded(&data_dir));

        // Second call sees the live Control Channel and is idempotent.
        let started_again = ensure_running(&data_dir).expect("idempotent ensure_running");
        assert!(!started_again, "second call attaches to existing daemon");

        let control = ControlClient::new(data_dir.clone()).expect("control client");
        let status = control.status().expect("embedded daemon answers status");
        assert_eq!(status.pid, std::process::id(), "daemon runs in-process");

        let stopped = stop(&data_dir).expect("stop embedded daemon");
        assert!(stopped);
        assert!(!is_running_embedded(&data_dir));
        assert!(matches!(control.status(), Err(ControlError::NotRunning)));
    }
}
