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

use std::path::{Path, PathBuf};
use std::sync::Arc;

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
    AudioSink, Battery, BatteryStatus, Clipboard, Contacts, Display, Input, Lock, Media, Notifier,
    Presenter, Screensaver, Shell, Telephony, Volume,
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

/// Event-driven signal emitted by native OS desktop listeners (such as Win32
/// `WM_CLIPBOARDUPDATE` and `WM_POWERBROADCAST`) whenever polled desktop state
/// changes.
#[derive(Clone, Debug)]
pub struct DesktopChangeWatch {
    tx: Arc<watch::Sender<u64>>,
}

impl DesktopChangeWatch {
    /// Create a fresh desktop change watch initialized at sequence `0`.
    #[must_use]
    pub fn new() -> Self {
        let (tx, _rx) = watch::channel(0u64);
        Self { tx: Arc::new(tx) }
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
}
