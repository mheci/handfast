//! Linux desktop backends.
//!
//! Each backend is independent, so a host missing one capability still gets the
//! others.

pub mod battery;
pub mod clipboard;
pub mod contacts;
pub mod display;
pub mod input;
pub mod lock;
pub mod mpris;
pub mod notifications;
pub mod presenter;
pub mod process;
pub mod screensaver;
pub mod sftp;
pub mod shell;
pub mod telephony;
pub mod volume;
#[cfg(windows)]
pub mod windows;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::traits::{
    Battery, Clipboard, Contacts, Display, Input, Lock, Media, Notifier, Presenter, Screensaver,
    Shell, Telephony, Volume,
};
use crate::{Desktop, DesktopOptions};

/// Probe the current host and populate a [`Desktop`] from `options`.
#[must_use]
pub(crate) fn detect_desktop(
    options: DesktopOptions,
    wayland: bool,
    available: impl Fn(&str) -> bool,
) -> Desktop {
    let mut desktop = Desktop {
        files: options.files,
        ..Desktop::default()
    };
    install_host_adapters(&mut desktop, wayland, &available);
    apply_opt_in_adapters(
        &mut desktop,
        options.contacts_dir.as_deref(),
        options.telephony_enabled,
        &available,
    );
    desktop
}

/// Reconfigure opt-in configuration adapters (`contacts` and `telephony`) on an
/// existing [`Desktop`] without reprobing host tools.
pub(crate) fn apply_opt_in_adapters(
    desktop: &mut Desktop,
    contacts_dir: Option<&Path>,
    telephony_enabled: bool,
    available: impl Fn(&str) -> bool,
) {
    desktop.contacts = contacts_dir
        .filter(|dir| {
            !dir.as_os_str().is_empty() && dir.to_str().is_none_or(|text| !text.trim().is_empty())
        })
        .map(contacts);

    desktop.telephony = None;
    #[cfg(unix)]
    if telephony_enabled && available(telephony::PROGRAM) {
        desktop.telephony = Some(telephony());
    }
    #[cfg(not(unix))]
    {
        let _ = (telephony_enabled, available);
    }
}

#[cfg(windows)]
fn install_host_adapters(desktop: &mut Desktop, _wayland: bool, _available: impl Fn(&str) -> bool) {
    // Native Win32/WinRT adapters require no external Linux CLI tools.
    desktop.clipboard = Some(clipboard());
    desktop.notifier = Some(notifier());
    desktop.shell = Some(shell());
    desktop.screensaver = Some(screensaver());
    desktop.lock = Some(lock());
    desktop.input = Some(input());
    desktop.battery = Some(battery());
    desktop.presenter = Some(presenter());
    desktop.change_watch = windows::events::shared_change_watch();
}

#[cfg(not(windows))]
fn install_host_adapters(desktop: &mut Desktop, wayland: bool, available: impl Fn(&str) -> bool) {
    let clipboard_available = if wayland {
        available("wl-paste") && available("wl-copy")
    } else {
        available("xclip") || available("xsel")
    };
    if clipboard_available {
        let flavor = clipboard::ClipboardFlavor::detect_with_probe(wayland, &available);
        desktop.clipboard = Some(Arc::new(clipboard::CommandClipboard::with_flavor(flavor)));
    }
    if available("notify-send") {
        desktop.notifier = Some(notifier());
    }
    if available("playerctl") {
        desktop.media = Some(media());
    }
    if available("wpctl") {
        desktop.volume = Some(volume());
    }
    if available("xdg-open") {
        desktop.shell = Some(shell());
    }
    if available("systemd-inhibit") {
        desktop.screensaver = Some(screensaver());
    }
    if available("loginctl") {
        desktop.lock = Some(lock());
    }
    // Remote input needs an X display: xdotool speaks XTest to Xwayland on a
    // Wayland session, and to the X server directly otherwise.
    if available("xdotool") {
        desktop.input = Some(input());
    }
    if available(display::Backend::Wlay.program()) {
        desktop.display = Some(Arc::new(display::HeadlessDisplay::new(
            display::Backend::Wlay,
        )));
    } else if available(display::Backend::Weston.program()) {
        desktop.display = Some(Arc::new(display::HeadlessDisplay::new(
            display::Backend::Weston,
        )));
    }
    // Battery needs no external tool: sysfs is read directly, and a host
    // without a battery reports charge -1 rather than hiding the plugin.
    desktop.battery = Some(battery());
    desktop.presenter = Some(presenter());
}

/// Whether `program` resolves to a regular file on `PATH`.
///
/// Nothing is spawned. On Windows the `PATHEXT` suffixes are tried.
#[must_use]
pub fn program_available(program: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    let suffixes = program_suffixes();
    program_in_paths(program, std::env::split_paths(&path), &suffixes)
}

fn program_in_paths(
    program: &str,
    mut paths: impl Iterator<Item = PathBuf>,
    suffixes: &[String],
) -> bool {
    paths.any(|directory| {
        suffixes
            .iter()
            .any(|suffix| directory.join(format!("{program}{suffix}")).is_file())
    })
}

fn program_suffixes() -> Vec<String> {
    if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
            .split(';')
            .filter(|suffix| !suffix.is_empty())
            .map(str::to_string)
            .collect()
    } else {
        vec![String::new()]
    }
}

/// Build the host clipboard backend.
#[must_use]
pub fn clipboard() -> Arc<dyn Clipboard> {
    #[cfg(windows)]
    {
        Arc::new(windows::clipboard::WindowsClipboard::new())
    }
    #[cfg(not(windows))]
    {
        Arc::new(clipboard::CommandClipboard::detect())
    }
}

/// Build the host notification backend.
#[must_use]
pub fn notifier() -> Arc<dyn Notifier> {
    #[cfg(windows)]
    {
        Arc::new(windows::notifications::WindowsNotifier::new())
    }
    #[cfg(not(windows))]
    {
        Arc::new(notifications::CommandNotifier::new())
    }
}

/// Build the host MPRIS media backend.
#[must_use]
pub fn media() -> Arc<dyn Media> {
    Arc::new(mpris::PlayerctlMedia::new())
}

/// Build the host system volume backend.
#[must_use]
pub fn volume() -> Arc<dyn Volume> {
    Arc::new(volume::WpctlVolume::new())
}

/// Build the host URL opening backend.
#[must_use]
pub fn shell() -> Arc<dyn Shell> {
    #[cfg(windows)]
    {
        Arc::new(windows::shell::WindowsShell::new())
    }
    #[cfg(not(windows))]
    {
        Arc::new(shell::XdgOpenShell::new())
    }
}

/// Build the host battery backend.
///
/// Linux reads sysfs; Windows queries `GetSystemPowerStatus`; other hosts
/// report "no battery" rather than failing.
#[must_use]
pub fn battery() -> Arc<dyn Battery> {
    battery::adapter()
}

/// Build the synthetic input backend.
///
/// Windows uses Win32 `SendInput`; Linux drives `xdotool` over XTest.
#[must_use]
pub fn input() -> Arc<dyn Input> {
    #[cfg(windows)]
    {
        Arc::new(windows::input::WindowsInput::new())
    }
    #[cfg(not(windows))]
    {
        Arc::new(input::XdotoolInput::new())
    }
}

/// Build the presenter view backend.
#[must_use]
pub fn presenter() -> Arc<dyn Presenter> {
    Arc::new(presenter::CommandPresenter::new())
}

/// Build the host screensaver inhibition backend.
#[must_use]
pub fn screensaver() -> Arc<dyn Screensaver> {
    #[cfg(windows)]
    {
        Arc::new(windows::screensaver::WindowsScreensaver::new())
    }
    #[cfg(not(windows))]
    {
        Arc::new(screensaver::SystemdInhibitor::new())
    }
}

/// Build the host session lock backend.
#[must_use]
pub fn lock() -> Arc<dyn Lock> {
    #[cfg(windows)]
    {
        Arc::new(windows::lock::WindowsLock::new())
    }
    #[cfg(not(windows))]
    {
        Arc::new(lock::LoginctlLock::new())
    }
}

/// Build the host telephony backend.
///
/// Only a host with a modem has one; `mmcli` missing means the plugin stays
/// disabled rather than reporting an empty call list forever.
#[must_use]
pub fn telephony() -> Arc<dyn Telephony> {
    Arc::new(telephony::MmTelephony::new())
}

/// Build the host address book backend for `directory`.
#[must_use]
pub fn contacts(directory: impl Into<PathBuf>) -> Arc<dyn Contacts> {
    Arc::new(contacts::VcardDirectory::new(directory))
}

/// Build the host virtual display backend.
///
/// `wlay` is preferred because it attaches to the running compositor; `weston`
/// is the fallback that works anywhere.
#[must_use]
pub fn display() -> Arc<dyn Display> {
    let backend = if program_available(display::Backend::Wlay.program()) {
        display::Backend::Wlay
    } else {
        display::Backend::Weston
    };
    Arc::new(display::HeadlessDisplay::new(backend))
}

/// Build the SFTP serving backend.
#[must_use]
pub fn sftp_server() -> Arc<dyn sftp::SftpServerBackend> {
    Arc::new(sftp::SshdSftp::new())
}

/// Whether `sshd` is installed.
#[must_use]
pub fn sftp_available() -> bool {
    program_available(sftp::PROGRAM)
}

/// Whether a modem stack is installed.
#[must_use]
pub fn telephony_available() -> bool {
    program_available(telephony::PROGRAM)
}

/// Whether either virtual display program is installed.
#[must_use]
pub fn display_available() -> bool {
    program_available(display::Backend::Wlay.program())
        || program_available(display::Backend::Weston.program())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn scan(program: &str, dirs: &[&Path], suffixes: &[&str]) -> bool {
        let suffixes: Vec<String> = suffixes
            .iter()
            .map(|suffix| (*suffix).to_string())
            .collect();
        program_in_paths(
            program,
            dirs.iter().copied().map(Path::to_path_buf),
            &suffixes,
        )
    }

    #[test]
    fn finds_a_regular_file_on_the_path() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("handfast-test-tool"), b"").unwrap();

        assert!(scan("handfast-test-tool", &[dir.path()], &[""]));
        assert!(!scan("handfast-missing-tool", &[dir.path()], &[""]));
    }

    #[test]
    fn ignores_directories_and_keeps_searching() {
        let first = tempfile::tempdir().unwrap();
        std::fs::create_dir(first.path().join("handfast-test-tool")).unwrap();
        let second = tempfile::tempdir().unwrap();
        std::fs::write(second.path().join("handfast-test-tool"), b"").unwrap();

        assert!(!scan("handfast-test-tool", &[first.path()], &[""]));
        assert!(scan(
            "handfast-test-tool",
            &[first.path(), second.path()],
            &[""]
        ));
    }

    #[test]
    fn tries_each_suffix() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("handfast-test-tool.exe"), b"").unwrap();

        assert!(!scan("handfast-test-tool", &[dir.path()], &[""]));
        assert!(scan("handfast-test-tool", &[dir.path()], &[".exe"]));
    }

    #[test]
    fn missing_program_is_not_available() {
        assert!(!program_available("handfast-definitely-missing-program"));
    }
}
