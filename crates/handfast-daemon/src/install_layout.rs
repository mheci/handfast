//! Unified installation-layout and executable resolver.
//!
//! Single source of truth shared by `winui`, `service`, and `handfast-ffi` for
//! distinguishing:
//! - Unified single-binary installs (Windows NativeAOT `Handfast.exe` alongside
//!   `handfast_daemon.dll` + `Microsoft.ui.xaml.dll`, or Linux single ELF
//!   `/usr/bin/handfast`) where ONE executable serves the GUI, tray, embedded
//!   daemon, and CLI under a single Windows Defender Firewall identity.
//! - Development workspace builds (`target/{release,debug}/handfast.exe` and
//!   `ui/winui/bin/.../Handfast.exe`).
//! - Legacy split installs (`<dir>/handfast.exe` + `<dir>/winui/Handfast.exe`)
//!   during in-place upgrades.

use std::io;
use std::path::{Path, PathBuf};

/// Canonical Windows desktop executable filename.
pub const WINUI_EXE_NAME: &str = "Handfast.exe";

/// Native Rust FFI library shipped beside `Handfast.exe` on Windows.
pub const NATIVE_DLL_NAME: &str = "handfast_daemon.dll";

/// Windows App SDK XAML runtime marker proving a directory holds the WinUI 3 host.
pub const WINUI_RUNTIME_MARKER: &str = "Microsoft.ui.xaml.dll";

/// Classification of the running installation directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallKind {
    /// Single unified binary serving GUI, tray, embedded daemon, and CLI.
    Unified,
    /// Development or legacy split layout where GUI and Rust CLI binaries differ.
    Split,
    /// Headless CLI/daemon binary with no sibling GUI executable.
    Headless,
}

/// Resolved executable paths for the current Handfast installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallLayout {
    /// Layout classification.
    pub kind: InstallKind,
    /// Executable path used for daemon, service, updater, and firewall rules.
    pub daemon_exe: PathBuf,
    /// Executable path used to launch the desktop GUI, when present.
    pub gui_exe: Option<PathBuf>,
}

impl InstallLayout {
    /// Resolve the current process's [`InstallLayout`], honoring
    /// `HANDFAST_DAEMON_EXE` and `HANDFAST_WINUI_EXE` overrides when set.
    ///
    /// # Errors
    ///
    /// Fails when `std::env::current_exe()` cannot be determined.
    pub fn resolve_current() -> io::Result<Self> {
        let current = std::env::current_exe()?;
        let mut layout = Self::resolve_from(&current);
        if let Some(override_daemon) = std::env::var_os("HANDFAST_DAEMON_EXE") {
            let candidate = PathBuf::from(override_daemon);
            if candidate.is_file() {
                layout.daemon_exe = candidate;
            }
        }
        if let Some(override_gui) = std::env::var_os("HANDFAST_WINUI_EXE") {
            let candidate = PathBuf::from(override_gui);
            if candidate.is_file() {
                layout.gui_exe = Some(candidate);
            }
        }
        Ok(layout)
    }

    /// Resolve an [`InstallLayout`] purely from `current_exe` and sibling files
    /// on disk (deterministic, no environment variable reads).
    #[must_use]
    pub fn resolve_from(current_exe: &Path) -> Self {
        let bin_name = format!("handfast{}", std::env::consts::EXE_SUFFIX);

        if is_unified_winui_exe(current_exe) {
            return Self {
                kind: InstallKind::Unified,
                daemon_exe: current_exe.to_path_buf(),
                gui_exe: Some(current_exe.to_path_buf()),
            };
        }

        let current_is_split_gui = is_split_winui_gui_exe(current_exe);
        let daemon_exe = resolve_daemon_exe_from(current_exe, &bin_name, current_is_split_gui);
        let gui_exe = if current_is_split_gui {
            Some(current_exe.to_path_buf())
        } else {
            find_gui_exe_from(&daemon_exe)
        };

        let kind = match &gui_exe {
            Some(gui) if gui == &daemon_exe => InstallKind::Unified,
            Some(_) => InstallKind::Split,
            None => InstallKind::Headless,
        };

        Self {
            kind,
            daemon_exe,
            gui_exe,
        }
    }
}

/// Return `true` when `path` is a unified single-binary Windows NativeAOT
/// `Handfast.exe` (`Microsoft.ui.xaml.dll` + `handfast_daemon.dll` in the same
/// directory, not inside a `winui\` subfolder, and without CoreCLR
/// `*.runtimeconfig.json`).
#[must_use]
pub fn is_unified_winui_exe(path: &Path) -> bool {
    let Some(dir) = path.parent() else {
        return false;
    };
    if dir
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("winui"))
        || dir.join("Handfast.runtimeconfig.json").is_file()
        || dir.join("Handfast.WinUI.runtimeconfig.json").is_file()
    {
        return false;
    }
    dir.join(WINUI_RUNTIME_MARKER).is_file() && dir.join(NATIVE_DLL_NAME).is_file()
}

/// Return `true` when `path` is a legacy split or CoreCLR dev WinUI executable
/// that requires a separate Rust `handfast.exe` binary for CLI/daemon execution.
#[must_use]
pub fn is_split_winui_gui_exe(path: &Path) -> bool {
    let Some(dir) = path.parent() else {
        return false;
    };
    if dir
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("winui"))
        || dir.join("Handfast.runtimeconfig.json").is_file()
        || dir.join("Handfast.WinUI.runtimeconfig.json").is_file()
    {
        return true;
    }
    if dir.join(NATIVE_DLL_NAME).is_file() {
        return false;
    }
    dir.join(WINUI_RUNTIME_MARKER).is_file()
}

fn resolve_daemon_exe_from(
    current: &Path,
    bin_name: &str,
    current_is_split_gui: bool,
) -> PathBuf {
    if !current_is_split_gui
        && current
            .file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(bin_name))
    {
        return current.to_path_buf();
    }

    if let Some(dir) = current.parent() {
        if !current_is_split_gui {
            let sibling = dir.join(bin_name);
            if sibling.is_file() && !is_split_winui_gui_exe(&sibling) {
                return sibling;
            }
        }
        if let Some(parent) = dir.parent() {
            let parent_bin = parent.join(bin_name);
            if parent_bin.is_file() && !is_split_winui_gui_exe(&parent_bin) {
                return parent_bin;
            }
        }
        for ancestor in dir.ancestors().take(8) {
            let rel = ancestor.join("target").join("release").join(bin_name);
            if rel.is_file() {
                return rel;
            }
            let dbg = ancestor.join("target").join("debug").join(bin_name);
            if dbg.is_file() {
                return dbg;
            }
        }
    }

    current.to_path_buf()
}

/// Locate the Windows WinUI desktop executable from `handfast_exe` (either
/// unified `<exe_dir>\Handfast.exe`, legacy `<exe_dir>\winui\Handfast.exe`,
/// or workspace `ui/winui/bin/.../Handfast.exe`).
#[must_use]
pub fn find_gui_exe_from(handfast_exe: &Path) -> Option<PathBuf> {
    let exe_dir = handfast_exe.parent()?;
    if exe_dir.join(WINUI_RUNTIME_MARKER).is_file() {
        return Some(handfast_exe.to_path_buf());
    }

    let staged = exe_dir.join("winui").join(WINUI_EXE_NAME);
    if staged.is_file() {
        return Some(staged);
    }

    let legacy_staged = exe_dir.join("winui").join("Handfast.WinUI.exe");
    if legacy_staged.is_file() {
        return Some(legacy_staged);
    }

    for ancestor in exe_dir.ancestors().skip(1).take(4) {
        let dev_bin = ancestor.join("ui").join("winui").join("bin");
        if dev_bin.is_dir() {
            if let Some(found) = scan_for_winui_exe(&dev_bin, 5) {
                return Some(found);
            }
        }
    }

    None
}

fn scan_for_winui_exe(dir: &Path, max_depth: usize) -> Option<PathBuf> {
    if max_depth == 0 {
        return None;
    }
    let direct = dir.join(WINUI_EXE_NAME);
    if direct.is_file() {
        return Some(direct);
    }
    let entries = std::fs::read_dir(dir).ok()?;
    let mut subdirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    // Prefer `Release` paths before `Debug` paths deterministically.
    subdirs.sort_by(|a, b| {
        let a_rel = a
            .file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("Release"));
        let b_rel = b
            .file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("Release"));
        b_rel.cmp(&a_rel).then_with(|| a.cmp(b))
    });
    for sub in subdirs {
        if let Some(found) = scan_for_winui_exe(&sub, max_depth - 1) {
            return Some(found);
        }
    }
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn resolves_unified_dev_legacy_split_and_headless_layouts_consistently() {
        let root = tempfile::tempdir().expect("tempdir");
        let bin_name = format!("handfast{}", std::env::consts::EXE_SUFFIX);

        // 1. Unified single-binary NativeAOT install -> ONE executable for both GUI and daemon.
        let unified = root.path().join("Unified");
        std::fs::create_dir_all(&unified).expect("mkdir unified");
        let unified_exe = unified.join(format!("Handfast{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&unified_exe, b"unified").expect("touch unified");
        std::fs::write(unified.join(NATIVE_DLL_NAME), b"dll").expect("touch dll");
        std::fs::write(unified.join(WINUI_RUNTIME_MARKER), b"xaml").expect("touch xaml");
        let layout = InstallLayout::resolve_from(&unified_exe);
        assert_eq!(layout.kind, InstallKind::Unified);
        assert_eq!(layout.daemon_exe, unified_exe);
        assert_eq!(layout.gui_exe.as_deref(), Some(unified_exe.as_path()));

        // 2. Legacy split layout (<dir>/handfast.exe + <dir>/winui/Handfast.exe).
        let split = root.path().join("Split");
        let split_winui = split.join("winui");
        std::fs::create_dir_all(&split_winui).expect("mkdir split winui");
        let split_daemon = split.join(&bin_name);
        let split_gui = split_winui.join(format!("Handfast{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&split_daemon, b"daemon").expect("touch daemon");
        std::fs::write(&split_gui, b"gui").expect("touch gui");
        std::fs::write(split_winui.join("Handfast.runtimeconfig.json"), b"{}").expect("touch cfg");

        let from_gui = InstallLayout::resolve_from(&split_gui);
        assert_eq!(from_gui.kind, InstallKind::Split);
        assert_eq!(from_gui.daemon_exe, split_daemon);
        assert_eq!(from_gui.gui_exe.as_deref(), Some(split_gui.as_path()));

        let from_daemon = InstallLayout::resolve_from(&split_daemon);
        assert_eq!(from_daemon.daemon_exe, split_daemon);

        // 3. Dev workspace layout (ui/winui/bin/... -> target/release/handfast.exe).
        let repo = root.path().join("repo");
        let dev_gui_dir = repo.join("ui/winui/bin/x64/Release/win-x64");
        let target_rel = repo.join("target/release");
        std::fs::create_dir_all(&dev_gui_dir).expect("mkdir dev gui");
        std::fs::create_dir_all(&target_rel).expect("mkdir target/release");
        let dev_gui = dev_gui_dir.join(format!("Handfast{}", std::env::consts::EXE_SUFFIX));
        let target_daemon = target_rel.join(&bin_name);
        std::fs::write(&dev_gui, b"gui").expect("touch dev gui");
        std::fs::write(dev_gui_dir.join("Handfast.runtimeconfig.json"), b"{}").expect("touch cfg");
        std::fs::write(&target_daemon, b"daemon").expect("touch target daemon");
        let dev_layout = InstallLayout::resolve_from(&dev_gui);
        assert_eq!(dev_layout.kind, InstallKind::Split);
        assert_eq!(dev_layout.daemon_exe, target_daemon);
        assert_eq!(dev_layout.gui_exe.as_deref(), Some(dev_gui.as_path()));

        // 4. Headless binary with no GUI sibling.
        let headless_dir = root.path().join("Headless");
        std::fs::create_dir_all(&headless_dir).expect("mkdir headless");
        let headless_exe = headless_dir.join(&bin_name);
        std::fs::write(&headless_exe, b"cli").expect("touch cli");
        let headless = InstallLayout::resolve_from(&headless_exe);
        assert_eq!(headless.kind, InstallKind::Headless);
        assert_eq!(headless.daemon_exe, headless_exe);
        assert_eq!(headless.gui_exe, None);
    }
}
