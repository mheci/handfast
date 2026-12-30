//! Desktop adapter contracts for Handfast.
//!
//! Plugins talk to these traits. Linux backends implement them with D-Bus,
//! Wayland, PipeWire and libei. Tests use [`MockDesktop`].

#![deny(missing_docs)]

pub mod backends;
pub mod error;
pub mod files;
pub mod mock;
pub mod model;
pub mod owner;
pub mod traits;
#[cfg(windows)]
pub mod winacl;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

pub use error::{DesktopError, Result};
pub use files::{
    default_incoming_dir, sanitize_filename, FileLimits, Files, FilesError, IncomingFile,
    IncomingRequest, LocalFiles, OutgoingFile, SweepReport,
};
pub use mock::MockDesktop;
pub use model::{
    CallEvent, ContactRecord, KeyEvent, MediaAction, Modifiers, Notification, PlaybackState,
    PointerAction, PointerButton, PointerEvent, Urgency, VirtualDisplay, VolumeState,
};
pub use traits::{
    AudioSink, Battery, BatteryStatus, Clipboard, ClipboardSnapshot, Contacts, Display, Input,
    Lock, Media, Notifier, Presenter, Screensaver, Shell, Telephony, Volume,
};

/// Presence of desktop adapters on the current host.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesktopCapabilities {
    /// Clipboard read/write is available.
    pub clipboard: bool,
    /// Desktop notifications are available.
    pub notifications: bool,
    /// MPRIS media control is available.
    pub media: bool,
    /// System volume control is available.
    pub volume: bool,
    /// Synthetic input injection is available.
    pub input: bool,
    /// Screensaver inhibition is available.
    pub screensaver: bool,
    /// Desktop session locking is available.
    pub lock: bool,
    /// URL and file opening is available.
    pub shell: bool,
    /// File receive and send is available.
    pub files: bool,
    /// Host battery reporting is available.
    pub battery: bool,
    /// A fullscreen presentation view is available.
    pub presenter: bool,
    /// Telephony events can be read from a local modem stack.
    pub telephony: bool,
    /// An address book can be read.
    pub contacts: bool,
    /// A virtual display can be created.
    pub display: bool,
}

/// Configuration inputs for [`Desktop::detect`].
#[derive(Clone, Default)]
pub struct DesktopOptions {
    /// File receive and send adapter, if incoming storage is configured.
    pub files: Option<Arc<dyn Files>>,
    /// Optional vCard directory enabling the contacts adapter.
    pub contacts_dir: Option<PathBuf>,
    /// Whether the opt-in ModemManager telephony adapter is enabled.
    pub telephony_enabled: bool,
}

impl std::fmt::Debug for DesktopOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopOptions")
            .field("files", &self.files.is_some())
            .field("contacts_dir", &self.contacts_dir)
            .field("telephony_enabled", &self.telephony_enabled)
            .finish()
    }
}

/// Maximum number of recent `(sequence, timestamp_ms)` OS clipboard change
/// records retained by [`DesktopChangeWatch`].
const MAX_CLIPBOARD_CHANGE_RECORDS: usize = 16;

type ReregisterCallback = Arc<dyn Fn() + Send + Sync>;

/// Event-driven signal emitted by native OS desktop listeners (such as Win32
/// `WM_CLIPBOARDUPDATE` and `WM_POWERBROADCAST`) whenever polled desktop state
/// changes.
#[derive(Clone)]
pub struct DesktopChangeWatch {
    tx: Arc<watch::Sender<u64>>,
    active: Arc<AtomicBool>,
    clipboard_changes: Arc<Mutex<VecDeque<(u64, i64)>>>,
    reregister: Arc<Mutex<Option<ReregisterCallback>>>,
}

impl std::fmt::Debug for DesktopChangeWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopChangeWatch")
            .field("active", &self.is_active())
            .finish()
    }
}

impl DesktopChangeWatch {
    /// Create a fresh active desktop change watch initialized at sequence `0`.
    #[must_use]
    pub fn new() -> Self {
        Self::with_active(true)
    }

    /// Create a desktop change watch with an explicit initial liveness flag.
    #[must_use]
    pub fn with_active(active: bool) -> Self {
        let (tx, _rx) = watch::channel(0u64);
        Self {
            tx: Arc::new(tx),
            active: Arc::new(AtomicBool::new(active)),
            clipboard_changes: Arc::new(Mutex::new(VecDeque::with_capacity(
                MAX_CLIPBOARD_CHANGE_RECORDS,
            ))),
            reregister: Arc::new(Mutex::new(None)),
        }
    }

    /// Register a self-healing callback invoked when a fallback poll detects
    /// an OS clipboard change that the push listener missed.
    pub fn set_reregister_callback(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        let mut guard = self
            .reregister
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *guard = Some(cb);
    }

    /// Ask the backing OS event listener to re-verify/re-register its
    /// clipboard notification hook (for example after Explorer restart or
    /// desktop switch).
    pub fn request_reregister(&self) {
        let cb = self
            .reregister
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let Some(cb) = cb {
            cb();
        }
    }

    /// Whether the backing OS event listener is alive and registered to push
    /// clipboard change notifications.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// Update whether the backing OS event listener is actively pushing events.
    pub fn set_active(&self, active: bool) {
        self.active.store(active, Ordering::Release);
    }

    /// Record the wall-clock Unix-millisecond timestamp at which the OS
    /// clipboard changed to `sequence`.
    pub fn record_clipboard_change(&self, sequence: u64, timestamp_ms: i64) {
        if sequence == 0 || timestamp_ms <= 0 {
            return;
        }
        let mut guard = self
            .clipboard_changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((_, existing_ts)) = guard.iter_mut().find(|(seq, _)| *seq == sequence) {
            *existing_ts = timestamp_ms;
            return;
        }
        if guard.len() >= MAX_CLIPBOARD_CHANGE_RECORDS {
            guard.pop_front();
        }
        guard.push_back((sequence, timestamp_ms));
    }

    /// Look up the wall-clock Unix-millisecond timestamp recorded when the OS
    /// clipboard transitioned to `sequence`, if observed by this watch.
    #[must_use]
    pub fn clipboard_change_timestamp(&self, sequence: u64) -> Option<i64> {
        if sequence == 0 {
            return None;
        }
        let guard = self
            .clipboard_changes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard
            .iter()
            .rev()
            .find(|(seq, _)| *seq == sequence)
            .map(|(_, ts)| *ts)
    }

    /// Notify every subscribed session that desktop state (clipboard or power)
    /// may have changed.
    pub fn notify(&self) {
        self.tx.send_modify(|seq| {
            *seq = seq.wrapping_add(1);
        });
    }

    /// Subscribe to future desktop change notifications.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.tx.subscribe()
    }
}

impl Default for DesktopChangeWatch {
    fn default() -> Self {
        Self::new()
    }
}

/// Provenance of the most recently observed or applied host clipboard text.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ClipboardOrigin {
    /// Text was already on the clipboard before Handfast observed a change.
    #[default]
    Unknown,
    /// Text was copied locally on this host.
    Local,
    /// Text was applied from an inbound clipboard sync packet from `device_id`.
    Remote {
        /// Peer device ID that originated the clipboard content.
        device_id: String,
    },
    /// Text was applied from an inbound `kdeconnect.share.request { text }`
    /// packet from `device_id`.
    ShareText {
        /// Peer device ID that shared the text.
        device_id: String,
    },
}

/// Host-wide clipboard provenance snapshot tracked across sessions and
/// reconnects.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClipboardState {
    /// Last known clipboard text on this host.
    pub text: Option<String>,
    /// OS clipboard sequence token associated with `text`, when supported.
    pub sequence: Option<u64>,
    /// True Unix-millisecond modification timestamp of `text`, or `0` if the
    /// copy time is unknown.
    pub updated_at_ms: i64,
    /// Provenance of `text`.
    pub origin: ClipboardOrigin,
}

/// Grace window after a programmatic remote/share clipboard write during which
/// an OS sequence bump with identical text (for example Windows 11
/// `CloseClipboard` format synthesis or `ClipboardSvc` Clipboard History) is
/// treated as part of that write rather than a fresh local user re-copy.
const POST_WRITE_SYNTHESIS_GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, Default)]
struct CoordinatorInner {
    state: ClipboardState,
    last_programmatic_write_at: Option<Instant>,
}

/// Compare two clipboard strings treating Windows `\r\n` and Unix `\n` as
/// equivalent so newline normalization across peers never causes echo loops.
#[must_use]
pub fn clipboard_crlf_eq(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    fn next_norm(bytes: &[u8], idx: &mut usize) -> Option<u8> {
        while *idx < bytes.len() {
            let byte = bytes[*idx];
            *idx += 1;
            if byte == b'\r' && bytes.get(*idx) == Some(&b'\n') {
                continue;
            }
            return Some(byte);
        }
        None
    }
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    let (mut ai, mut bi) = (0usize, 0usize);
    loop {
        match (next_norm(ab, &mut ai), next_norm(bb, &mut bi)) {
            (Some(x), Some(y)) if x == y => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

/// Host-wide clipboard state coordinator shared across all device sessions and
/// plugins on one [`Desktop`].
///
/// Tracks true modification timestamps (never forging `now()` for stale
/// clipboard contents on reconnect) and records provenance for remote clipboard
/// writes and `SharePlugin` text writes so peers never receive echo storms.
#[derive(Clone, Debug, Default)]
pub struct ClipboardCoordinator {
    inner: Arc<Mutex<CoordinatorInner>>,
}

impl ClipboardCoordinator {
    /// Create an empty coordinator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Read a clone of the current tracked clipboard state.
    #[must_use]
    pub fn snapshot(&self) -> ClipboardState {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .state
            .clone()
    }

    /// Record an inbound clipboard sync write applied from `device_id`.
    pub fn record_remote_write(
        &self,
        device_id: &str,
        text: String,
        sequence: Option<u64>,
        timestamp_ms: i64,
    ) {
        self.record_remote_write_at(device_id, text, sequence, timestamp_ms, Instant::now());
    }

    fn record_remote_write_at(
        &self,
        device_id: &str,
        text: String,
        sequence: Option<u64>,
        timestamp_ms: i64,
        at: Instant,
    ) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.state.text = Some(text);
        inner.state.sequence = sequence;
        inner.state.updated_at_ms = timestamp_ms.max(0);
        inner.state.origin = ClipboardOrigin::Remote {
            device_id: device_id.to_string(),
        };
        inner.last_programmatic_write_at = Some(at);
    }

    /// Record a `SharePlugin` text write applied from `device_id` so the
    /// clipboard plugin does not immediately echo the shared text back to the
    /// sender.
    pub fn record_share_write(
        &self,
        device_id: &str,
        text: String,
        sequence: Option<u64>,
        timestamp_ms: i64,
    ) {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        inner.state.text = Some(text);
        inner.state.sequence = sequence;
        inner.state.updated_at_ms = timestamp_ms.max(0);
        inner.state.origin = ClipboardOrigin::ShareText {
            device_id: device_id.to_string(),
        };
        inner.last_programmatic_write_at = Some(Instant::now());
    }

    /// Reconcile a freshly read OS [`ClipboardSnapshot`] against tracked state
    /// and return the resulting [`ClipboardState`].
    ///
    /// When `initial_probe` is `true` and the clipboard already held text with
    /// no recorded OS change timestamp, `updated_at_ms` stays `0` so
    /// `kdeconnect.clipboard.connect` does not stomp a newer peer clipboard.
    pub fn observe_read(
        &self,
        snapshot: &ClipboardSnapshot,
        os_change_ts_ms: Option<i64>,
        now_ms: Option<i64>,
        initial_probe: bool,
    ) -> ClipboardState {
        self.observe_read_at(
            snapshot,
            os_change_ts_ms,
            now_ms,
            initial_probe,
            Instant::now(),
        )
    }

    fn observe_read_at(
        &self,
        snapshot: &ClipboardSnapshot,
        os_change_ts_ms: Option<i64>,
        now_ms: Option<i64>,
        initial_probe: bool,
        at: Instant,
    ) -> ClipboardState {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let text = snapshot.text.as_deref().filter(|t| !t.is_empty());
        let Some(text) = text else {
            inner.state.text = None;
            inner.state.sequence = snapshot.sequence;
            inner.state.updated_at_ms = 0;
            inner.state.origin = ClipboardOrigin::Unknown;
            inner.last_programmatic_write_at = None;
            return inner.state.clone();
        };

        let same_text = inner
            .state
            .text
            .as_deref()
            .is_some_and(|existing| clipboard_crlf_eq(existing, text));
        let sequence_advanced = match (inner.state.sequence, snapshot.sequence) {
            (Some(prev), Some(curr)) => curr != prev,
            _ => false,
        };

        if same_text && !sequence_advanced {
            if inner.state.sequence.is_none() && snapshot.sequence.is_some() {
                inner.state.sequence = snapshot.sequence;
            }
            if inner.state.updated_at_ms == 0 {
                if let Some(ts) = os_change_ts_ms.filter(|&ts| ts > 0) {
                    inner.state.updated_at_ms = ts;
                    if matches!(inner.state.origin, ClipboardOrigin::Unknown) {
                        inner.state.origin = ClipboardOrigin::Local;
                    }
                }
            }
            return inner.state.clone();
        }

        // On Windows 11, `CloseClipboard()` format synthesis and `ClipboardSvc`
        // (Clipboard History) frequently advance `GetClipboardSequenceNumber()`
        // milliseconds after our own remote/share write while the text stays
        // identical. Adopt the post-synthesis sequence and preserve peer
        // provenance so `ClipboardPlugin` does not echo the text back.
        if same_text
            && sequence_advanced
            && matches!(
                inner.state.origin,
                ClipboardOrigin::Remote { .. } | ClipboardOrigin::ShareText { .. }
            )
            && inner.last_programmatic_write_at.is_some_and(|written_at| {
                at.saturating_duration_since(written_at) < POST_WRITE_SYNTHESIS_GRACE
            })
        {
            inner.state.sequence = snapshot.sequence;
            return inner.state.clone();
        }

        // Either the text changed or the OS sequence number advanced (meaning
        // the user explicitly re-copied the same text).
        let is_unobserved_preexisting = initial_probe
            && inner.state.text.is_none()
            && inner.state.sequence.is_none()
            && os_change_ts_ms.is_none();

        inner.state.text = Some(text.to_string());
        inner.state.sequence = snapshot.sequence;
        inner.last_programmatic_write_at = None;
        if is_unobserved_preexisting {
            inner.state.updated_at_ms = 0;
            inner.state.origin = ClipboardOrigin::Unknown;
        } else {
            inner.state.updated_at_ms = os_change_ts_ms
                .filter(|&ts| ts > 0)
                .or_else(|| now_ms.filter(|&ts| ts > 0))
                .unwrap_or(0);
            inner.state.origin = ClipboardOrigin::Local;
        }
        inner.state.clone()
    }
}

/// A composed desktop backend.
#[derive(Clone, Default)]
pub struct Desktop {
    /// Clipboard adapter.
    pub clipboard: Option<Arc<dyn Clipboard>>,
    /// Notification adapter.
    pub notifier: Option<Arc<dyn Notifier>>,
    /// MPRIS adapter.
    pub media: Option<Arc<dyn Media>>,
    /// System volume adapter.
    pub volume: Option<Arc<dyn Volume>>,
    /// Input injection adapter.
    pub input: Option<Arc<dyn Input>>,
    /// Screensaver adapter.
    pub screensaver: Option<Arc<dyn Screensaver>>,
    /// Session lock adapter.
    pub lock: Option<Arc<dyn Lock>>,
    /// Shell integration adapter.
    pub shell: Option<Arc<dyn Shell>>,
    /// File receive and send adapter.
    pub files: Option<Arc<dyn Files>>,
    /// Host battery reporting adapter.
    pub battery: Option<Arc<dyn Battery>>,
    /// Presentation view adapter.
    pub presenter: Option<Arc<dyn Presenter>>,
    /// Telephony adapter.
    pub telephony: Option<Arc<dyn Telephony>>,
    /// Address book adapter.
    pub contacts: Option<Arc<dyn Contacts>>,
    /// Virtual display adapter.
    pub display: Option<Arc<dyn Display>>,
    /// Optional OS-level push notifier waking sessions immediately on clipboard
    /// or power changes so idle polling timers can back off.
    pub change_watch: Option<DesktopChangeWatch>,
    /// Shared host-wide clipboard provenance and modification-time tracker.
    pub clipboard_coordinator: ClipboardCoordinator,
}

impl std::fmt::Debug for Desktop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Desktop")
            .field("capabilities", &self.capabilities())
            .finish()
    }
}

impl Desktop {
    /// Detect available desktop adapters for the current host and apply opt-in
    /// configuration options.
    #[must_use]
    pub fn detect(options: DesktopOptions) -> Self {
        Self::detect_with_probe(
            options,
            std::env::var_os("WAYLAND_DISPLAY").is_some(),
            backends::program_available,
        )
    }

    /// Reconfigure opt-in configuration adapters (`contacts` and `telephony`)
    /// after settings change without re-probing host tools.
    pub fn reconfigure_opt_in(&mut self, contacts_dir: Option<&Path>, telephony_enabled: bool) {
        self.reconfigure_opt_in_with_probe(
            contacts_dir,
            telephony_enabled,
            backends::program_available,
        );
    }

    #[must_use]
    pub(crate) fn detect_with_probe(
        options: DesktopOptions,
        wayland: bool,
        available: impl Fn(&str) -> bool,
    ) -> Self {
        backends::detect_desktop(options, wayland, available)
    }

    pub(crate) fn reconfigure_opt_in_with_probe(
        &mut self,
        contacts_dir: Option<&Path>,
        telephony_enabled: bool,
        available: impl Fn(&str) -> bool,
    ) {
        backends::apply_opt_in_adapters(self, contacts_dir, telephony_enabled, available);
    }

    /// Install a notification adapter.
    #[must_use]
    pub fn with_notifier(mut self, notifier: Arc<dyn Notifier>) -> Self {
        self.notifier = Some(notifier);
        self
    }

    /// Install an MPRIS media adapter.
    #[must_use]
    pub fn with_media(mut self, media: Arc<dyn Media>) -> Self {
        self.media = Some(media);
        self
    }

    /// Install a system volume adapter.
    #[must_use]
    pub fn with_volume(mut self, volume: Arc<dyn Volume>) -> Self {
        self.volume = Some(volume);
        self
    }

    /// Install a telephony adapter.
    #[must_use]
    pub fn with_telephony(mut self, telephony: Arc<dyn Telephony>) -> Self {
        self.telephony = Some(telephony);
        self
    }

    /// Install an address book adapter.
    #[must_use]
    pub fn with_contacts(mut self, contacts: Arc<dyn Contacts>) -> Self {
        self.contacts = Some(contacts);
        self
    }

    /// Install a virtual display adapter.
    #[must_use]
    pub fn with_display(mut self, display: Arc<dyn Display>) -> Self {
        self.display = Some(display);
        self
    }

    /// Install a shell adapter.
    #[must_use]
    pub fn with_shell(mut self, shell: Arc<dyn Shell>) -> Self {
        self.shell = Some(shell);
        self
    }

    /// Install a screensaver adapter.
    #[must_use]
    pub fn with_screensaver(mut self, screensaver: Arc<dyn Screensaver>) -> Self {
        self.screensaver = Some(screensaver);
        self
    }

    /// Install a battery adapter.
    #[must_use]
    pub fn with_battery(mut self, battery: Arc<dyn Battery>) -> Self {
        self.battery = Some(battery);
        self
    }

    /// Install a presenter adapter.
    #[must_use]
    pub fn with_presenter(mut self, presenter: Arc<dyn Presenter>) -> Self {
        self.presenter = Some(presenter);
        self
    }

    /// Install a clipboard adapter.
    #[must_use]
    pub fn with_clipboard(mut self, clipboard: Arc<dyn Clipboard>) -> Self {
        self.clipboard = Some(clipboard);
        self
    }

    /// Install a session lock adapter.
    #[must_use]
    pub fn with_lock(mut self, lock: Arc<dyn Lock>) -> Self {
        self.lock = Some(lock);
        self
    }

    /// Install an event-driven desktop change watch.
    #[must_use]
    pub fn with_change_watch(mut self, watch: DesktopChangeWatch) -> Self {
        self.change_watch = Some(watch);
        self
    }

    /// Subscribe to OS-pushed desktop change events, if this host provides them.
    #[must_use]
    pub fn subscribe_changes(&self) -> Option<watch::Receiver<u64>> {
        self.change_watch
            .as_ref()
            .map(DesktopChangeWatch::subscribe)
    }

    /// Whether an OS-pushed desktop change listener is installed and actively
    /// delivering clipboard notifications right now.
    #[must_use]
    pub fn has_active_change_watch(&self) -> bool {
        self.change_watch
            .as_ref()
            .is_some_and(DesktopChangeWatch::is_active)
    }

    /// Look up the Unix-millisecond timestamp recorded by the OS change watch
    /// when the clipboard transitioned to `sequence`, if available.
    #[must_use]
    pub fn clipboard_change_timestamp(&self, sequence: u64) -> Option<i64> {
        self.change_watch
            .as_ref()
            .and_then(|watch| watch.clipboard_change_timestamp(sequence))
    }

    /// Ask the OS change watch to re-register its clipboard listener when a
    /// fallback poll observes an un-notified OS sequence advance.
    pub fn request_change_watch_reregister(&self) {
        if let Some(watch) = &self.change_watch {
            watch.request_reregister();
        }
    }

    /// Reconcile a freshly read OS [`ClipboardSnapshot`] behind one unified
    /// clipboard seam: correlates OS change-watch timestamps, self-heals a
    /// missed push listener hook when a new sequence was not stamped, and
    /// updates host-wide [`ClipboardCoordinator`] provenance.
    #[must_use]
    pub fn reconcile_clipboard_read(
        &self,
        snapshot: &ClipboardSnapshot,
        prev_seq: Option<u64>,
        now_ms: Option<i64>,
        initial_probe: bool,
    ) -> ClipboardState {
        let os_ts = snapshot
            .sequence
            .and_then(|seq| self.clipboard_change_timestamp(seq));
        if !initial_probe {
            if let Some(seq) = snapshot.sequence {
                if prev_seq.is_some()
                    && prev_seq != Some(seq)
                    && os_ts.is_none()
                    && self.has_active_change_watch()
                {
                    let tracked = self.clipboard_coordinator.snapshot();
                    if tracked.sequence != Some(seq) {
                        self.request_change_watch_reregister();
                    }
                }
            }
        }
        self.clipboard_coordinator
            .observe_read(snapshot, os_ts, now_ms, initial_probe)
    }

    /// Record an inbound peer clipboard write into host-wide provenance state.
    pub fn record_remote_clipboard(
        &self,
        device_id: &str,
        text: String,
        sequence: Option<u64>,
        timestamp_ms: i64,
    ) {
        self.clipboard_coordinator
            .record_remote_write(device_id, text, sequence, timestamp_ms);
    }

    /// Record a `SharePlugin` text write into host-wide provenance state so
    /// `ClipboardPlugin` does not echo shared text back to the sender.
    pub fn record_share_clipboard(
        &self,
        device_id: &str,
        text: String,
        sequence: Option<u64>,
        timestamp_ms: i64,
    ) {
        self.clipboard_coordinator
            .record_share_write(device_id, text, sequence, timestamp_ms);
    }

    /// Report which adapters are present.
    #[must_use]
    pub fn capabilities(&self) -> DesktopCapabilities {
        DesktopCapabilities {
            clipboard: self.clipboard.is_some(),
            notifications: self.notifier.is_some(),
            media: self.media.is_some(),
            volume: self.volume.is_some(),
            input: self.input.is_some(),
            screensaver: self.screensaver.is_some(),
            lock: self.lock.is_some(),
            shell: self.shell.is_some(),
            files: self.files.is_some(),
            battery: self.battery.is_some(),
            presenter: self.presenter.is_some(),
            telephony: self.telephony.is_some(),
            contacts: self.contacts.is_some(),
            display: self.display.is_some(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    #[test]
    fn detect_selects_linux_adapters_by_session_and_available_tools() {
        // Battery and presenter are tool-independent.
        let bare = DesktopCapabilities {
            battery: true,
            presenter: true,
            ..DesktopCapabilities::default()
        };

        let none = Desktop::detect_with_probe(DesktopOptions::default(), false, |_| false);
        assert_eq!(none.capabilities(), bare);

        let all = Desktop::detect_with_probe(DesktopOptions::default(), false, |_| true);
        assert_eq!(
            all.capabilities(),
            DesktopCapabilities {
                clipboard: true,
                notifications: true,
                media: true,
                volume: true,
                input: true,
                screensaver: true,
                lock: true,
                shell: true,
                files: false,
                battery: true,
                presenter: true,
                telephony: false,
                contacts: false,
                display: true,
            }
        );

        let wlay = Desktop::detect_with_probe(DesktopOptions::default(), true, |program| {
            program == "wlay"
        });
        assert!(wlay.capabilities().display);

        let weston = Desktop::detect_with_probe(DesktopOptions::default(), true, |program| {
            program == "weston"
        });
        assert!(weston.capabilities().display);

        let wayland = Desktop::detect_with_probe(DesktopOptions::default(), true, |program| {
            program == "wl-paste" || program == "wl-copy"
        });
        assert!(wayland.capabilities().clipboard);

        let missing_wl_copy =
            Desktop::detect_with_probe(DesktopOptions::default(), true, |program| {
                program == "wl-paste"
            });
        assert!(!missing_wl_copy.capabilities().clipboard);

        let x11 = Desktop::detect_with_probe(DesktopOptions::default(), false, |program| {
            program == "xclip"
        });
        assert!(x11.capabilities().clipboard);

        let xclip_on_wayland =
            Desktop::detect_with_probe(DesktopOptions::default(), true, |program| {
                program == "xclip"
            });
        assert!(!xclip_on_wayland.capabilities().clipboard);
    }

    #[cfg(windows)]
    #[test]
    fn detect_installs_native_windows_adapters() {
        let detected = Desktop::detect(DesktopOptions::default());
        assert_eq!(
            detected.capabilities(),
            DesktopCapabilities {
                clipboard: true,
                notifications: true,
                media: false,
                volume: false,
                input: true,
                screensaver: true,
                lock: true,
                shell: true,
                files: false,
                battery: true,
                presenter: true,
                telephony: false,
                contacts: false,
                display: false,
            }
        );
    }

    #[test]
    fn detect_and_reconfigure_opt_in_control_contacts_and_telephony() {
        let mut desktop = Desktop::detect_with_probe(DesktopOptions::default(), false, |_| false);
        assert!(!desktop.capabilities().contacts);
        assert!(!desktop.capabilities().telephony);
        assert!(!desktop.capabilities().display);

        // Blank or whitespace-only contacts directories stay disabled.
        desktop.reconfigure_opt_in_with_probe(Some(Path::new("   ")), false, |_| true);
        assert!(!desktop.capabilities().contacts);

        // Non-empty directory enables contacts; None clears it back.
        desktop.reconfigure_opt_in_with_probe(Some(Path::new("/tmp/contacts")), false, |_| false);
        assert!(desktop.capabilities().contacts);
        assert!(!desktop.capabilities().telephony);

        desktop.reconfigure_opt_in_with_probe(None, true, |program| {
            program == backends::telephony::PROGRAM
        });
        assert!(!desktop.capabilities().contacts);
        assert_eq!(desktop.capabilities().telephony, cfg!(unix));

        // Disabling telephony clears it cleanly.
        desktop.reconfigure_opt_in_with_probe(None, false, |_| true);
        assert!(!desktop.capabilities().telephony);
    }

    #[test]
    fn detect_preserves_injected_files_adapter() {
        let dir = tempfile::tempdir().expect("tempdir");
        let files = Arc::new(LocalFiles::new(dir.path(), FileLimits::default()).expect("files"));
        let desktop = Desktop::detect(DesktopOptions {
            files: Some(files),
            contacts_dir: Some(dir.path().to_path_buf()),
            telephony_enabled: false,
        });
        assert!(desktop.capabilities().files);
        assert!(desktop.capabilities().contacts);
    }

    #[test]
    fn desktop_change_watch_tracks_liveness_timestamps_and_reregister() {
        let watch = DesktopChangeWatch::with_active(false);
        assert!(!watch.is_active());
        watch.set_active(true);
        assert!(watch.is_active());

        // Zero sequence or non-positive timestamp is ignored.
        watch.record_clipboard_change(0, 1_000);
        watch.record_clipboard_change(5, 0);
        assert_eq!(watch.clipboard_change_timestamp(0), None);
        assert_eq!(watch.clipboard_change_timestamp(5), None);

        // Ring retains recent sequences and evicts oldest beyond cap.
        for seq in 1..=20u64 {
            watch.record_clipboard_change(seq, (seq as i64) * 1_000);
        }
        assert_eq!(watch.clipboard_change_timestamp(1), None);
        assert_eq!(watch.clipboard_change_timestamp(20), Some(20_000));

        let reregisters = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = Arc::clone(&reregisters);
        watch.set_reregister_callback(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        watch.request_reregister();
        assert_eq!(reregisters.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn clipboard_coordinator_tracks_true_timestamps_and_provenance() {
        let coord = ClipboardCoordinator::new();

        // Pre-existing startup text with no OS timestamp stays at 0 (Unknown).
        let startup = coord.observe_read(
            &ClipboardSnapshot {
                text: Some("old-startup".to_string()),
                sequence: Some(10),
            },
            None,
            Some(999_000),
            true,
        );
        assert_eq!(startup.updated_at_ms, 0);
        assert_eq!(startup.origin, ClipboardOrigin::Unknown);

        // Remote write records peer provenance.
        let t0 = Instant::now();
        coord.record_remote_write_at("peer-a", "from-phone".to_string(), Some(11), 500_000, t0);
        let unchanged = coord.observe_read_at(
            &ClipboardSnapshot {
                text: Some("from-phone".to_string()),
                sequence: Some(11),
            },
            None,
            Some(501_000),
            false,
            t0 + Duration::from_millis(5),
        );
        assert_eq!(
            unchanged.origin,
            ClipboardOrigin::Remote {
                device_id: "peer-a".to_string()
            }
        );
        assert_eq!(unchanged.updated_at_ms, 500_000);

        // Immediate OS sequence bump with identical text (e.g. Windows 11
        // CloseClipboard / ClipboardSvc format synthesis) preserves peer
        // provenance and adopts the new sequence instead of echoing back.
        let synthesized = coord.observe_read_at(
            &ClipboardSnapshot {
                text: Some("from-phone".to_string()),
                sequence: Some(12),
            },
            Some(500_010),
            Some(500_010),
            false,
            t0 + Duration::from_millis(10),
        );
        assert_eq!(
            synthesized.origin,
            ClipboardOrigin::Remote {
                device_id: "peer-a".to_string()
            }
        );
        assert_eq!(synthesized.sequence, Some(12));
        assert_eq!(synthesized.updated_at_ms, 500_000);

        // Re-copying the exact same text locally after the synthesis grace
        // window advances OS sequence -> Local!
        let recopied = coord.observe_read_at(
            &ClipboardSnapshot {
                text: Some("from-phone".to_string()),
                sequence: Some(13),
            },
            Some(503_000),
            Some(503_500),
            false,
            t0 + Duration::from_secs(3),
        );
        assert_eq!(recopied.origin, ClipboardOrigin::Local);
        assert_eq!(recopied.updated_at_ms, 503_000);

        // Clearing clipboard resets provenance and timestamp.
        let cleared = coord.observe_read(
            &ClipboardSnapshot {
                text: None,
                sequence: Some(14),
            },
            None,
            Some(504_000),
            false,
        );
        assert_eq!(cleared.text, None);
        assert_eq!(cleared.updated_at_ms, 0);
        assert_eq!(cleared.origin, ClipboardOrigin::Unknown);
    }
}
