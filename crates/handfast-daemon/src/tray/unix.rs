//! Unix/Linux tray fallback (C-dependency-free) and single-instance wakeup via
//! `fs4` lock file + local Unix domain socket.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::{TrayEvent, TraySnapshot};

pub(super) struct UnixTray;

impl UnixTray {
    pub(super) fn spawn(
        _initial: TraySnapshot,
        _event_tx: mpsc::Sender<TrayEvent>,
        _on_wake: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Self> {
        // Zero-C-dependency graceful fallback; `TrayHandle::is_supported()`
        // returns `false` on Unix so the GUI skips close-to-tray by default.
        Ok(Self)
    }

    pub(super) fn update(&self, _snapshot: TraySnapshot) {}

    pub(super) fn shutdown(&mut self) {}
}

pub(super) struct UnixSingleInstance {
    _lock_file: File,
    sock_path: PathBuf,
    stop: Arc<AtomicBool>,
    listener_sock: Mutex<Option<UnixListener>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl UnixSingleInstance {
    pub(super) fn acquire_or_signal(data_dir: &Path, key: &str) -> io::Result<Option<Self>> {
        std::fs::create_dir_all(data_dir)?;
        let lock_path = data_dir.join(format!("handfast-gui-{key}.lock"));
        let sock_path = data_dir.join(format!("handfast-gui-{key}.sock"));

        let lock_file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)?;

        // Try exclusive non-blocking flock via standard POSIX `try_lock`.
        match lock_file.try_lock() {
            Ok(()) => {
                let _ = std::fs::remove_file(&sock_path);
                let listener = UnixListener::bind(&sock_path)?;
                let _ =
                    std::fs::set_permissions(&sock_path, std::fs::Permissions::from_mode(0o600));
                listener.set_nonblocking(true)?;
                Ok(Some(Self {
                    _lock_file: lock_file,
                    sock_path,
                    stop: Arc::new(AtomicBool::new(false)),
                    listener_sock: Mutex::new(Some(listener)),
                    thread: Mutex::new(None),
                }))
            }
            Err(_) => {
                if let Ok(mut stream) = UnixStream::connect(&sock_path) {
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
                    let _ = stream.write_all(b"SHOW\n");
                }
                Ok(None)
            }
        }
    }

    pub(super) fn spawn_wake_listener(
        &self,
        tx: mpsc::Sender<TrayEvent>,
        on_wake: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<()> {
        let mut thread_slot = self
            .thread
            .lock()
            .map_err(|_| io::Error::other("single-instance thread lock poisoned"))?;
        if thread_slot.is_some() {
            return Ok(());
        }
        let listener = self
            .listener_sock
            .lock()
            .map_err(|_| io::Error::other("single-instance socket lock poisoned"))?
            .take()
            .ok_or_else(|| io::Error::other("single-instance listener already started"))?;
        let stop = Arc::clone(&self.stop);

        let handle = thread::Builder::new()
            .name("handfast-gui-wake".to_string())
            .spawn(move || {
                while !stop.load(Ordering::Acquire) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let mut buf = [0u8; 16];
                            let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
                            let _ = stream.read(&mut buf);
                            if tx.send(TrayEvent::ShowWindow).is_err() {
                                break;
                            }
                            (on_wake)();
                        }
                        Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(50));
                        }
                        Err(_) => break,
                    }
                }
            })?;
        *thread_slot = Some(handle);
        Ok(())
    }
}

impl Drop for UnixSingleInstance {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Ok(mut slot) = self.thread.lock() {
            if let Some(handle) = slot.take() {
                let _ = handle.join();
            }
        }
        let _ = std::fs::remove_file(&self.sock_path);
        // Intentionally leave the POSIX flock lockfile in place so concurrent
        // openers never lock distinct inodes across an unlink race.
    }
}
