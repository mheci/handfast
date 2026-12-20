//! Native Windows launcher for the unpackaged WinUI 3 desktop client (`Handfast.WinUI.exe`).
//!
//! When `handfast` (with `--features gui`) or `handfast gui [--minimized]` runs
//! on Windows, this module locates `Handfast.WinUI.exe` alongside `handfast.exe`
//! (or inside the repository's `ui/winui/bin` build tree during development) and
//! spawns it detached, forwarding `--data-dir` and `--minimized`.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

/// Canonical WinUI 3 desktop executable filename.
pub const WINUI_EXE_NAME: &str = "Handfast.WinUI.exe";

/// Launch the Windows WinUI 3 desktop client.
pub fn launch(data_dir: PathBuf, hide_console: bool, minimized: bool) -> ExitCode {
    if hide_console {
        hide_console_when_alone();
    }

    let current_exe = match std::env::current_exe() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("handfast: cannot resolve current executable path: {error}");
            return ExitCode::FAILURE;
        }
    };

    let Some(winui_exe) = find_winui_executable(&current_exe) else {
        eprintln!(
            "handfast: cannot find {WINUI_EXE_NAME} next to {} (run `cargo run -p xtask -- build` to build the WinUI 3 desktop app)",
            current_exe.display()
        );
        return ExitCode::FAILURE;
    };

    match spawn_winui(&winui_exe, &data_dir, minimized) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!(
                "handfast: failed to launch {}: {error}",
                winui_exe.display()
            );
            ExitCode::FAILURE
        }
    }
}

/// Resolve `Handfast.WinUI.exe` relative to `handfast_exe`.
///
/// Search order:
/// 1. `HANDFAST_WINUI_EXE` environment override (when pointing to an existing file).
/// 2. `<exe_dir>\winui\Handfast.WinUI.exe` (staged release, portable, and MSI layout).
/// 3. `<exe_dir>\Handfast.WinUI.exe` (flat sibling layout).
/// 4. Workspace development output under `<repo_root>\ui\winui\bin\**` when
///    `handfast.exe` runs from `target\release` or `target\debug`.
#[must_use]
pub fn find_winui_executable(handfast_exe: &Path) -> Option<PathBuf> {
    if let Some(override_path) = std::env::var_os("HANDFAST_WINUI_EXE") {
        let candidate = PathBuf::from(override_path);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    find_winui_from_exe_path(handfast_exe)
}

#[must_use]
fn find_winui_from_exe_path(handfast_exe: &Path) -> Option<PathBuf> {
    let exe_dir = handfast_exe.parent()?;

    let staged = exe_dir.join("winui").join(WINUI_EXE_NAME);
    if staged.is_file() {
        return Some(staged);
    }

    let sibling = exe_dir.join(WINUI_EXE_NAME);
    if sibling.is_file() {
        return Some(sibling);
    }

    // Walk up at most 4 ancestor directories to locate a development repo root
    // containing `ui/winui/bin/.../Handfast.WinUI.exe`.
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

/// Build the detached `Command` used to spawn `Handfast.WinUI.exe`.
#[must_use]
pub fn build_winui_command(winui_exe: &Path, data_dir: &Path, minimized: bool) -> Command {
    let mut cmd = Command::new(winui_exe);
    cmd.arg("--data-dir").arg(data_dir);
    if minimized {
        cmd.arg("--minimized");
    }
    if let Some(parent) = winui_exe.parent() {
        if !parent.as_os_str().is_empty() {
            cmd.current_dir(parent);
        }
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

fn spawn_winui(winui_exe: &Path, data_dir: &Path, minimized: bool) -> io::Result<()> {
    let mut cmd = build_winui_command(winui_exe, data_dir, minimized);
    let _child = cmd.spawn()?;
    Ok(())
}

/// Hide a newly allocated console window when `handfast.exe` was double-clicked
/// in Explorer (1 attached console process), while keeping the terminal untouched
/// when invoked from PowerShell/cmd.
#[cfg(windows)]
#[allow(unsafe_code)]
fn hide_console_when_alone() {
    use windows_sys::Win32::System::Console::{GetConsoleProcessList, GetConsoleWindow};
    use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};

    let mut processes = [0u32; 2];
    // SAFETY: `processes` is a valid stack buffer of length 2.
    let attached = unsafe { GetConsoleProcessList(processes.as_mut_ptr(), processes.len() as u32) };
    if attached != 1 {
        return;
    }
    // SAFETY: `ShowWindow` safely no-ops on a null console handle.
    unsafe { ShowWindow(GetConsoleWindow(), SW_HIDE) };
}

#[cfg(not(windows))]
fn hide_console_when_alone() {}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn finds_staged_sibling_and_dev_build_winui_executables() {
        let root = tempfile::tempdir().expect("tempdir");
        let release_dir = root.path().join("target").join("release");
        std::fs::create_dir_all(&release_dir).expect("mkdir target/release");
        let handfast_exe = release_dir.join("handfast.exe");
        std::fs::write(&handfast_exe, b"").expect("touch handfast.exe");

        assert!(find_winui_from_exe_path(&handfast_exe).is_none());

        // 1. Dev build fallback (`ui/winui/bin/x64/Release/net10.0-windows.../Handfast.WinUI.exe`)
        let dev_dir = root
            .path()
            .join("ui/winui/bin/x64/Release/net10.0-windows10.0.26100.0/win-x64");
        std::fs::create_dir_all(&dev_dir).expect("mkdir dev");
        let dev_exe = dev_dir.join(WINUI_EXE_NAME);
        std::fs::write(&dev_exe, b"pe").expect("touch dev exe");
        assert_eq!(
            find_winui_from_exe_path(&handfast_exe).as_deref(),
            Some(dev_exe.as_path())
        );

        // 2. Sibling layout overrides dev fallback
        let sibling_exe = release_dir.join(WINUI_EXE_NAME);
        std::fs::write(&sibling_exe, b"pe").expect("touch sibling exe");
        assert_eq!(
            find_winui_from_exe_path(&handfast_exe).as_deref(),
            Some(sibling_exe.as_path())
        );

        // 3. Staged `winui/Handfast.WinUI.exe` has highest priority
        let staged_dir = release_dir.join("winui");
        std::fs::create_dir_all(&staged_dir).expect("mkdir winui");
        let staged_exe = staged_dir.join(WINUI_EXE_NAME);
        std::fs::write(&staged_exe, b"pe").expect("touch staged exe");
        assert_eq!(
            find_winui_from_exe_path(&handfast_exe).as_deref(),
            Some(staged_exe.as_path())
        );
    }

    #[test]
    fn build_winui_command_forwards_data_dir_and_minimized_flag() {
        let exe = Path::new("C:\\Handfast\\winui\\Handfast.WinUI.exe");
        let data = Path::new("C:\\Users\\me\\AppData\\Local\\handfast");

        let normal = build_winui_command(exe, data, false);
        let args: Vec<String> = normal
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            vec!["--data-dir".to_string(), data.display().to_string()]
        );

        let hidden = build_winui_command(exe, data, true);
        let hidden_args: Vec<String> = hidden
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            hidden_args,
            vec![
                "--data-dir".to_string(),
                data.display().to_string(),
                "--minimized".to_string()
            ]
        );
    }
}
