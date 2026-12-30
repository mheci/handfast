//! Native Windows launcher for the unpackaged WinUI 3 GUI (`Handfast.exe`).
//!
//! Delegates installation-layout resolution to [`crate::install_layout`] so
//! unified single-binary installs and development workspace builds share one
//! source of truth.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

pub use crate::install_layout::WINUI_EXE_NAME;
use crate::install_layout::InstallLayout;

/// Launch the Windows WinUI 3 desktop client.
pub fn launch(data_dir: PathBuf, hide_console: bool, minimized: bool) -> ExitCode {
    if hide_console {
        crate::service::hide_console_when_alone();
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

/// Resolve `Handfast.exe` (WinUI 3) relative to `handfast_exe`, honoring
/// `HANDFAST_WINUI_EXE` when set.
#[must_use]
pub fn find_winui_executable(handfast_exe: &Path) -> Option<PathBuf> {
    if let Some(override_path) = std::env::var_os("HANDFAST_WINUI_EXE") {
        let candidate = PathBuf::from(override_path);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    InstallLayout::resolve_from(handfast_exe).gui_exe
}

/// Build the detached `Command` used to spawn `Handfast.exe`.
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn build_winui_command_forwards_data_dir_and_minimized_flag() {
        let exe = Path::new("C:\\Handfast\\Handfast.exe");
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
