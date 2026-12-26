//! Native system tray integration and per-`data_dir` single-instance GUI wakeup.
//!
//! - On Windows, [`TrayHandle`] runs a dedicated Win32 message-loop thread using
//!   `Shell_NotifyIconW`, dynamic [`TrayIconState`] badges, UTF-16 tooltips, a
//!   native right-click popup menu (`CreatePopupMenu` + `TrackPopupMenu`), and
//!   automatic re-registration on Explorer `TaskbarCreated` broadcasts.
//! - On Unix/Linux, [`TrayHandle`] provides a graceful non-crashing fallback
//!   (`TrayHandle::is_supported() == false`) so builds stay C-dependency-free.
//! - [`GuiSingleInstance`] prevents duplicate background GUI/tray processes for
//!   the same `data_dir` and signals an already-running instance with
//!   [`TrayEvent::ShowWindow`].

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};

use sha2::{Digest, Sha256};

use crate::icon::TrayIconState;

/// Maximum UTF-16 code units (excluding the trailing NUL) allowed in a Windows
/// `NOTIFYICONDATAW::szTip` buffer (`[u16; 128]`).
pub const MAX_TOOLTIP_UTF16: usize = 127;

/// Lightweight device summary shown in the tray context menu and tooltip.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TrayDevice {
    /// Stable peer device ID.
    pub device_id: String,
    /// Display name of the peer.
    pub name: String,
    /// Whether the peer is paired.
    pub paired: bool,
    /// Whether the peer currently has an active TLS link.
    pub connected: bool,
    /// Optional battery percentage (0..=100).
    pub battery_charge: Option<u8>,
    /// Whether the peer reports charging.
    pub battery_charging: bool,
}

/// Pending pairing request surfaced directly in the system tray menu.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TrayPendingPairing {
    /// Peer device ID.
    pub device_id: String,
    /// Peer display name.
    pub name: String,
    /// Peer 64-hex SHA-256 certificate fingerprint.
    pub fingerprint: String,
    /// 8-character uppercase hex SAS verification key.
    pub verification_key: String,
}

/// Snapshot pushed from the GUI into the system tray icon/menu thread.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct TraySnapshot {
    /// Visual badge state for the tray icon.
    pub icon_state: TrayIconState,
    /// Whether the local daemon is reachable.
    pub daemon_running: bool,
    /// Whether the main GUI window is currently visible.
    pub window_visible: bool,
    /// Number of connected paired devices.
    pub connected_count: usize,
    /// Known devices (connected paired devices appear in the quick-action menu).
    pub devices: Vec<TrayDevice>,
    /// Pending pairing prompts awaiting user approval.
    pub pending_pairings: Vec<TrayPendingPairing>,
    /// Optional incoming downloads directory for quick open.
    pub incoming_dir: Option<PathBuf>,
}

/// User actions emitted by the native system tray or single-instance wakeup.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TrayEvent {
    /// Left-click / double-click on the tray icon: toggle visibility.
    ToggleWindow,
    /// Explicitly show and raise the main window (also emitted by second launch).
    ShowWindow,
    /// Explicitly hide the main window to the tray.
    HideWindow,
    /// Start the background daemon service.
    StartDaemon,
    /// Stop the background daemon service.
    StopDaemon,
    /// Open the incoming downloads directory in the OS file manager.
    OpenIncoming,
    /// Accept a pending pairing prompt directly from the tray.
    AcceptPairing {
        /// Peer device ID.
        device_id: String,
        /// Peer certificate fingerprint.
        fingerprint: String,
    },
    /// Reject a pending pairing prompt directly from the tray.
    RejectPairing {
        /// Peer device ID.
        device_id: String,
        /// Peer certificate fingerprint.
        fingerprint: String,
    },
    /// Send a ping to a connected paired device.
    PingDevice {
        /// Peer device ID.
        device_id: String,
    },
    /// Ring a connected paired device (Find My Phone).
    RingDevice {
        /// Peer device ID.
        device_id: String,
    },
    /// Send one or more local files/folders handed off from Windows Explorer
    /// ("Send to -> Handfast") to an already-running primary GUI instance.
    SendToFiles {
        /// Local file or folder paths to send.
        paths: Vec<PathBuf>,
    },
    /// Exit the Handfast GUI cleanly (and remove the tray icon).
    Quit,
}

/// Pure representation of one context-menu entry so the menu layout can be
/// unit-tested without opening a native OS popup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuEntry {
    /// Clickable or disabled command item.
    Action {
        /// Non-zero Win32 command ID.
        id: u32,
        /// Display label.
        label: String,
        /// Whether the item is enabled.
        enabled: bool,
        /// Event dispatched when selected.
        event: TrayEvent,
    },
    /// Nested submenu (e.g. per-device or per-pairing quick actions).
    Submenu {
        /// Submenu label.
        label: String,
        /// Child entries.
        items: Vec<MenuEntry>,
    },
    /// Visual divider line.
    Separator,
}

/// Compiled tray menu snapshot with deterministic command IDs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuModel {
    /// Ordered top-level menu entries.
    pub entries: Vec<MenuEntry>,
}

impl MenuModel {
    /// Build a dynamic context-menu model from `snapshot`.
    #[must_use]
    pub fn from_snapshot(snapshot: &TraySnapshot) -> Self {
        let mut next_id: u32 = 100;
        let mut alloc_id = || {
            let id = next_id;
            next_id = next_id.saturating_add(1);
            id
        };

        let mut entries = Vec::new();
        let (toggle_label, toggle_event) = if snapshot.window_visible {
            ("Hide Handfast".to_string(), TrayEvent::HideWindow)
        } else {
            ("Show Handfast".to_string(), TrayEvent::ShowWindow)
        };
        entries.push(MenuEntry::Action {
            id: alloc_id(),
            label: toggle_label,
            enabled: true,
            event: toggle_event,
        });

        // Pending pairings first so urgent verification actions are one click away.
        if !snapshot.pending_pairings.is_empty() {
            entries.push(MenuEntry::Separator);
            for pending in snapshot.pending_pairings.iter().take(6) {
                let label = format!(
                    "Pairing: {} ({})",
                    sanitize_menu_label(&pending.name),
                    sanitize_menu_label(&pending.verification_key)
                );
                entries.push(MenuEntry::Submenu {
                    label,
                    items: vec![
                        MenuEntry::Action {
                            id: alloc_id(),
                            label: "Accept Pairing".to_string(),
                            enabled: true,
                            event: TrayEvent::AcceptPairing {
                                device_id: pending.device_id.clone(),
                                fingerprint: pending.fingerprint.clone(),
                            },
                        },
                        MenuEntry::Action {
                            id: alloc_id(),
                            label: "Reject Pairing".to_string(),
                            enabled: true,
                            event: TrayEvent::RejectPairing {
                                device_id: pending.device_id.clone(),
                                fingerprint: pending.fingerprint.clone(),
                            },
                        },
                    ],
                });
            }
        }

        // Connected paired devices quick actions.
        let connected_devices: Vec<&TrayDevice> = snapshot
            .devices
            .iter()
            .filter(|d| d.connected && d.paired)
            .take(8)
            .collect();
        if !connected_devices.is_empty() {
            entries.push(MenuEntry::Separator);
            for device in connected_devices {
                let mut label = sanitize_menu_label(&device.name);
                if let Some(charge) = device.battery_charge {
                    if device.battery_charging {
                        label.push_str(&format!(" ({charge}% charging)"));
                    } else {
                        label.push_str(&format!(" ({charge}%)"));
                    }
                }
                entries.push(MenuEntry::Submenu {
                    label,
                    items: vec![
                        MenuEntry::Action {
                            id: alloc_id(),
                            label: "Send Ping".to_string(),
                            enabled: true,
                            event: TrayEvent::PingDevice {
                                device_id: device.device_id.clone(),
                            },
                        },
                        MenuEntry::Action {
                            id: alloc_id(),
                            label: "Ring Device".to_string(),
                            enabled: true,
                            event: TrayEvent::RingDevice {
                                device_id: device.device_id.clone(),
                            },
                        },
                    ],
                });
            }
        }

        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::Action {
            id: alloc_id(),
            label: "Open Incoming Folder".to_string(),
            enabled: snapshot.incoming_dir.is_some(),
            event: TrayEvent::OpenIncoming,
        });
        if snapshot.daemon_running {
            entries.push(MenuEntry::Action {
                id: alloc_id(),
                label: "Stop Daemon".to_string(),
                enabled: true,
                event: TrayEvent::StopDaemon,
            });
        } else {
            entries.push(MenuEntry::Action {
                id: alloc_id(),
                label: "Start Daemon".to_string(),
                enabled: true,
                event: TrayEvent::StartDaemon,
            });
        }
        entries.push(MenuEntry::Separator);
        entries.push(MenuEntry::Action {
            id: alloc_id(),
            label: "Quit Handfast".to_string(),
            enabled: true,
            event: TrayEvent::Quit,
        });

        Self { entries }
    }

    /// Resolve a selected command ID back to its [`TrayEvent`].
    #[must_use]
    pub fn event_for_id(&self, target_id: u32) -> Option<TrayEvent> {
        find_event(&self.entries, target_id)
    }
}

fn find_event(entries: &[MenuEntry], target_id: u32) -> Option<TrayEvent> {
    for entry in entries {
        match entry {
            MenuEntry::Action { id, event, .. } if *id == target_id => return Some(event.clone()),
            MenuEntry::Submenu { items, .. } => {
                if let Some(found) = find_event(items, target_id) {
                    return Some(found);
                }
            }
            MenuEntry::Action { .. } | MenuEntry::Separator => {}
        }
    }
    None
}

/// Escape Win32 mnemonic ampersands (`&` -> `&&`) and strip control characters
/// from dynamic peer names placed in OS menus.
#[must_use]
pub fn sanitize_menu_label(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_control() {
            continue;
        }
        if ch == '&' {
            out.push_str("&&");
        } else {
            out.push(ch);
        }
        if out.len() >= 64 {
            break;
        }
    }
    if out.is_empty() {
        "Device".to_string()
    } else {
        out
    }
}

/// Format a concise tooltip string guaranteed to fit inside Windows'
/// `NOTIFYICONDATAW::szTip` 127 UTF-16 code-unit limit.
#[must_use]
pub fn format_tooltip(snapshot: &TraySnapshot) -> String {
    let raw = if !snapshot.daemon_running {
        "Handfast - Daemon stopped".to_string()
    } else if let Some(first) = snapshot.pending_pairings.first() {
        if snapshot.pending_pairings.len() == 1 {
            format!(
                "Handfast - Pairing request from {} ({})",
                clean_tip_text(&first.name),
                clean_tip_text(&first.verification_key)
            )
        } else {
            format!(
                "Handfast - {} pairing requests pending",
                snapshot.pending_pairings.len()
            )
        }
    } else if snapshot.connected_count > 0 {
        let connected: Vec<&TrayDevice> = snapshot
            .devices
            .iter()
            .filter(|d| d.connected && d.paired)
            .collect();
        if connected.len() == 1 {
            let dev = connected[0];
            match dev.battery_charge {
                Some(pct) => format!(
                    "Handfast - {} connected ({pct}%)",
                    clean_tip_text(&dev.name)
                ),
                None => format!("Handfast - {} connected", clean_tip_text(&dev.name)),
            }
        } else {
            let count = snapshot.connected_count.max(connected.len());
            format!("Handfast - {count} devices connected")
        }
    } else {
        "Handfast - Ready (no devices connected)".to_string()
    };

    truncate_utf16(&raw, MAX_TOOLTIP_UTF16)
}

fn clean_tip_text(raw: &str) -> String {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).take(48).collect();
    if cleaned.is_empty() {
        "Device".to_string()
    } else {
        cleaned
    }
}

/// Truncate `text` on a valid UTF-8 boundary so its UTF-16 encoding uses at
/// most `max_units` code units.
#[must_use]
pub fn truncate_utf16(text: &str, max_units: usize) -> String {
    let mut used = 0usize;
    let mut end = 0usize;
    for (idx, ch) in text.char_indices() {
        let needed = ch.len_utf16();
        if used + needed > max_units {
            break;
        }
        used += needed;
        end = idx + ch.len_utf8();
    }
    text[..end].to_string()
}

/// Compute a stable 16-hex-character key for `data_dir` used to scope
/// per-`data_dir` single-instance guards.
#[must_use]
pub fn data_dir_instance_key(data_dir: &Path) -> String {
    let normalized = std::fs::canonicalize(data_dir).unwrap_or_else(|_| {
        if data_dir.is_absolute() {
            data_dir.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(data_dir))
                .unwrap_or_else(|_| data_dir.to_path_buf())
        }
    });
    let mut canonical_str = normalized.to_string_lossy().into_owned();
    if cfg!(windows) {
        canonical_str = canonical_str.to_ascii_lowercase();
    }
    let digest = Sha256::digest(canonical_str.as_bytes());
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Handle to the active native system tray icon.
///
/// Dropping the handle shuts down the background tray thread and removes the
/// tray icon cleanly (`NIM_DELETE` on Windows).
pub struct TrayHandle {
    #[cfg(windows)]
    inner: windows::WindowsTray,
    #[cfg(unix)]
    inner: unix::UnixTray,
    event_tx: mpsc::Sender<TrayEvent>,
}

impl TrayHandle {
    /// Whether native system tray icons are supported on this platform.
    #[must_use]
    pub const fn is_supported() -> bool {
        cfg!(windows)
    }

    /// Spawn the system tray backend and return `(TrayHandle, Receiver<TrayEvent>)`.
    ///
    /// `on_wake` is called whenever a [`TrayEvent`] is queued so the host GUI
    /// event loop wakes promptly even while minimized or hidden.
    pub fn spawn(
        initial: TraySnapshot,
        on_wake: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<(Self, mpsc::Receiver<TrayEvent>)> {
        let (event_tx, event_rx) = mpsc::channel();
        #[cfg(windows)]
        let inner = windows::WindowsTray::spawn(initial, event_tx.clone(), on_wake)?;
        #[cfg(unix)]
        let inner = unix::UnixTray::spawn(initial, event_tx.clone(), on_wake)?;
        Ok((Self { inner, event_tx }, event_rx))
    }

    /// Clone of the event sender feeding the [`mpsc::Receiver<TrayEvent>`]
    /// returned by [`Self::spawn`]. Useful for wiring [`GuiSingleInstance::spawn_wake_listener`].
    #[must_use]
    pub fn event_sender(&self) -> mpsc::Sender<TrayEvent> {
        self.event_tx.clone()
    }

    /// Push a fresh [`TraySnapshot`] to update the tray icon, tooltip, and
    /// right-click menu.
    pub fn update(&self, snapshot: TraySnapshot) {
        self.inner.update(snapshot);
    }

    /// Explicitly stop the tray thread and remove the tray icon.
    pub fn shutdown(&mut self) {
        self.inner.shutdown();
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Result of acquiring the per-`data_dir` GUI single-instance guard.
pub enum SingleInstanceStatus {
    /// This process owns the primary GUI instance for `data_dir`.
    Primary(GuiSingleInstance),
    /// Another GUI instance is already running and was signaled to show its window.
    SignaledExisting,
}

/// Maximum number of paths accepted in a single Explorer "Send to" handoff.
const MAX_SEND_TO_PATHS: usize = 512;

/// Filename prefix for atomic per-invocation Send To handoff files stored
/// inside the user-private `data_dir`.
const SEND_TO_FILE_PREFIX: &str = "sendto-handoff-";

/// Atomically persist `paths` into `data_dir` so an already-running primary GUI
/// instance can pick them up immediately when woken by [`GuiSingleInstance`].
///
/// # Errors
///
/// Fails when `data_dir` cannot be created or the handoff file cannot be written.
pub fn enqueue_send_to_paths(data_dir: &Path, paths: &[PathBuf]) -> io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};

    let filtered: Vec<&Path> = paths
        .iter()
        .map(PathBuf::as_path)
        .filter(|p| !p.as_os_str().is_empty())
        .take(MAX_SEND_TO_PATHS)
        .collect();
    if filtered.is_empty() {
        return Ok(());
    }
    std::fs::create_dir_all(data_dir)?;
    static NONCE: AtomicU64 = AtomicU64::new(0);
    let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let final_path = data_dir.join(format!("{SEND_TO_FILE_PREFIX}{pid}-{nonce:06}.json"));
    let temp_path = data_dir.join(format!(".{SEND_TO_FILE_PREFIX}{pid}-{nonce:06}.tmp"));
    let payload =
        serde_json::to_vec(&filtered).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    std::fs::write(&temp_path, payload)?;
    match std::fs::rename(&temp_path, &final_path) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = std::fs::remove_file(&temp_path);
            Err(err)
        }
    }
}

/// Drain and delete all queued Explorer "Send to" handoff files in `data_dir`.
#[must_use]
pub fn drain_send_to_paths(data_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(data_dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| {
                    name.starts_with(SEND_TO_FILE_PREFIX) && name.ends_with(".json")
                })
        })
        .collect();
    files.sort();

    let mut out = Vec::new();
    for file in files {
        let bytes = std::fs::read(&file);
        let _ = std::fs::remove_file(&file);
        if let Ok(bytes) = bytes {
            if let Ok(mut batch) = serde_json::from_slice::<Vec<PathBuf>>(&bytes) {
                for path in batch.drain(..) {
                    if !path.as_os_str().is_empty() && out.len() < MAX_SEND_TO_PATHS {
                        out.push(path);
                    }
                }
            }
        }
    }
    out
}

/// Per-`data_dir` single-instance guard for `handfast gui`.
pub struct GuiSingleInstance {
    #[cfg(windows)]
    inner: windows::WindowsSingleInstance,
    #[cfg(unix)]
    inner: unix::UnixSingleInstance,
}

impl GuiSingleInstance {
    /// Acquire the single-instance lock for `data_dir`, or signal the existing
    /// GUI process to raise its window and return [`SingleInstanceStatus::SignaledExisting`].
    pub fn acquire_or_signal(data_dir: &Path) -> io::Result<SingleInstanceStatus> {
        let key = data_dir_instance_key(data_dir);
        #[cfg(windows)]
        {
            match windows::WindowsSingleInstance::acquire_or_signal(&key)? {
                Some(inner) => Ok(SingleInstanceStatus::Primary(Self { inner })),
                None => Ok(SingleInstanceStatus::SignaledExisting),
            }
        }
        #[cfg(unix)]
        {
            match unix::UnixSingleInstance::acquire_or_signal(data_dir, &key)? {
                Some(inner) => Ok(SingleInstanceStatus::Primary(Self { inner })),
                None => Ok(SingleInstanceStatus::SignaledExisting),
            }
        }
    }

    /// Start a background listener that pushes [`TrayEvent::ShowWindow`] into
    /// `tx` and invokes `on_wake` whenever another `handfast gui` launch signals
    /// this instance.
    pub fn spawn_wake_listener(
        &self,
        tx: mpsc::Sender<TrayEvent>,
        on_wake: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<()> {
        self.inner.spawn_wake_listener(tx, on_wake)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tooltip_formats_every_state_within_win32_limit() {
        let stopped = format_tooltip(&TraySnapshot {
            icon_state: TrayIconState::Stopped,
            daemon_running: false,
            ..TraySnapshot::default()
        });
        assert_eq!(stopped, "Handfast - Daemon stopped");
        assert!(stopped.encode_utf16().count() <= MAX_TOOLTIP_UTF16);

        let idle = format_tooltip(&TraySnapshot {
            icon_state: TrayIconState::Idle,
            daemon_running: true,
            ..TraySnapshot::default()
        });
        assert!(idle.contains("Ready"));

        let attention = format_tooltip(&TraySnapshot {
            icon_state: TrayIconState::Attention,
            daemon_running: true,
            pending_pairings: vec![TrayPendingPairing {
                device_id: "dev1".to_string(),
                name: "Pixel\r\nPhone".to_string(),
                fingerprint: "abcd".to_string(),
                verification_key: "3D726590".to_string(),
            }],
            ..TraySnapshot::default()
        });
        assert!(attention.contains("PixelPhone"));
        assert!(attention.contains("3D726590"));
        assert!(!attention.contains('\n'));

        let connected_one = format_tooltip(&TraySnapshot {
            icon_state: TrayIconState::Connected,
            daemon_running: true,
            connected_count: 1,
            devices: vec![TrayDevice {
                device_id: "dev1".to_string(),
                name: "Work Phone".to_string(),
                paired: true,
                connected: true,
                battery_charge: Some(74),
                battery_charging: false,
            }],
            ..TraySnapshot::default()
        });
        assert_eq!(connected_one, "Handfast - Work Phone connected (74%)");

        let long_str = "A".repeat(300);
        let truncated = truncate_utf16(&long_str, MAX_TOOLTIP_UTF16);
        assert_eq!(truncated.encode_utf16().count(), MAX_TOOLTIP_UTF16);
    }

    #[test]
    fn menu_model_builds_pairing_device_and_daemon_actions_with_unique_ids() {
        let snapshot = TraySnapshot {
            icon_state: TrayIconState::Attention,
            daemon_running: true,
            window_visible: false,
            connected_count: 1,
            devices: vec![TrayDevice {
                device_id: "phone-1".to_string(),
                name: "My & Phone".to_string(),
                paired: true,
                connected: true,
                battery_charge: Some(82),
                battery_charging: true,
            }],
            pending_pairings: vec![TrayPendingPairing {
                device_id: "tablet-2".to_string(),
                name: "Tablet".to_string(),
                fingerprint: "deadbeef".to_string(),
                verification_key: "AABBCCDD".to_string(),
            }],
            incoming_dir: Some(PathBuf::from("/tmp/incoming")),
        };

        let model = MenuModel::from_snapshot(&snapshot);
        assert_eq!(model.event_for_id(100), Some(TrayEvent::ShowWindow));

        // Collect all action IDs and verify uniqueness and round-trip lookup.
        let mut actions = Vec::new();
        fn collect(entries: &[MenuEntry], out: &mut Vec<(u32, String, TrayEvent)>) {
            for entry in entries {
                match entry {
                    MenuEntry::Action {
                        id, label, event, ..
                    } => out.push((*id, label.clone(), event.clone())),
                    MenuEntry::Submenu { items, .. } => collect(items, out),
                    MenuEntry::Separator => {}
                }
            }
        }
        collect(&model.entries, &mut actions);
        assert!(actions.iter().any(|(_, _, e)| matches!(
            e,
            TrayEvent::AcceptPairing { device_id, .. } if device_id == "tablet-2"
        )));
        assert!(actions.iter().any(|(_, _, e)| matches!(
            e,
            TrayEvent::PingDevice { device_id } if device_id == "phone-1"
        )));
        assert!(actions.iter().any(|(_, _, e)| *e == TrayEvent::StopDaemon));
        assert!(actions.iter().any(|(_, _, e)| *e == TrayEvent::Quit));
        for (id, _, event) in &actions {
            assert_eq!(model.event_for_id(*id), Some(event.clone()));
        }
        assert_eq!(sanitize_menu_label("A & B\n"), "A && B");
    }

    #[test]
    fn single_instance_guard_signals_primary_and_delivers_show_window() {
        let dir = tempfile::tempdir().expect("create temp data_dir");
        let first =
            GuiSingleInstance::acquire_or_signal(dir.path()).expect("first acquire should succeed");
        let primary = match first {
            SingleInstanceStatus::Primary(guard) => guard,
            SingleInstanceStatus::SignaledExisting => {
                panic!("first acquire on fresh tempdir must be Primary")
            }
        };

        let (tx, rx) = mpsc::channel();
        let (wake_tx, wake_rx) = mpsc::channel();
        primary
            .spawn_wake_listener(
                tx,
                Arc::new(move || {
                    let _ = wake_tx.send(());
                }),
            )
            .expect("spawn wake listener");

        let second = GuiSingleInstance::acquire_or_signal(dir.path())
            .expect("second acquire should signal existing");
        assert!(matches!(second, SingleInstanceStatus::SignaledExisting));

        let event = rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .expect("primary instance should receive ShowWindow");
        assert_eq!(event, TrayEvent::ShowWindow);
        wake_rx
            .recv_timeout(std::time::Duration::from_secs(3))
            .expect("primary instance wake callback should fire");

        drop(primary);
    }

    #[test]
    fn enqueue_and_drain_send_to_paths_round_trips_and_cleans_files() {
        let dir = tempfile::tempdir().expect("create temp data_dir");
        let batch_a = vec![
            PathBuf::from(r"C:\Users\me\Desktop\photo.png"),
            PathBuf::from(r"C:\Users\me\Desktop\notes.txt"),
        ];
        let batch_b = vec![PathBuf::from(r"C:\Users\me\Documents\report.pdf")];

        enqueue_send_to_paths(dir.path(), &batch_a).expect("enqueue batch_a");
        enqueue_send_to_paths(dir.path(), &batch_b).expect("enqueue batch_b");

        let drained = drain_send_to_paths(dir.path());
        assert_eq!(drained.len(), 3);
        assert_eq!(drained[0], batch_a[0]);
        assert_eq!(drained[1], batch_a[1]);
        assert_eq!(drained[2], batch_b[0]);

        // Second drain is empty and no stale handoff files remain.
        assert!(drain_send_to_paths(dir.path()).is_empty());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn windows_tray_spawns_updates_and_shuts_down_cleanly() {
        let (mut tray, _rx) = TrayHandle::spawn(
            TraySnapshot {
                icon_state: TrayIconState::Idle,
                daemon_running: true,
                ..TraySnapshot::default()
            },
            Arc::new(|| {}),
        )
        .expect("spawn Win32 tray");
        tray.update(TraySnapshot {
            icon_state: TrayIconState::Connected,
            daemon_running: true,
            connected_count: 1,
            ..TraySnapshot::default()
        });
        tray.shutdown();
    }
}
