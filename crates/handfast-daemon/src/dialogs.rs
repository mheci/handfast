//! Off-thread native Unix file/folder picker dialogs and file-manager opener.
//!
//! Tries `zenity` then `kdialog` off-thread with a clear error message if
//! neither CLI dialog helper is installed.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::thread;

/// Outcome of an off-thread native OS file or folder picker dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogResult {
    /// One or more files selected by the user.
    Files(Vec<PathBuf>),
    /// One directory selected by the user.
    Folder(PathBuf),
    /// User dismissed or cancelled the dialog.
    Cancelled,
    /// Dialog could not be opened or failed.
    Error(String),
}

/// Handle to an in-flight off-thread OS dialog. Poll from the UI loop via
/// [`Self::try_recv`].
#[derive(Debug)]
pub struct DialogPending {
    rx: mpsc::Receiver<DialogResult>,
}

impl DialogPending {
    /// Non-blocking poll for completion. Returns `Some(DialogResult)` once the
    /// dialog finishes, or `None` while the user is still interacting with it.
    #[must_use]
    pub fn try_recv(&self) -> Option<DialogResult> {
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(DialogResult::Cancelled),
        }
    }

    /// Blocking wait for completion (useful for tests or non-GUI callers).
    #[must_use]
    pub fn recv(self) -> DialogResult {
        self.rx.recv().unwrap_or(DialogResult::Cancelled)
    }
}

/// Open a native multi-file selection dialog on a background thread.
///
/// `on_complete` (if provided) is invoked immediately after the result is
/// queued so the caller can wake its UI loop.
#[must_use]
pub fn pick_files_async(
    title: impl Into<String>,
    initial_dir: Option<PathBuf>,
    on_complete: Option<Arc<dyn Fn() + Send + Sync>>,
) -> DialogPending {
    let title = title.into();
    let (tx, rx) = mpsc::channel();
    let spawn = thread::Builder::new()
        .name("handfast-file-dialog".to_string())
        .spawn(move || {
            let result = unix_dialogs::pick_files(&title, initial_dir.as_deref());
            let _ = tx.send(result);
            if let Some(cb) = on_complete {
                cb();
            }
        });
    if let Err(err) = spawn {
        let (err_tx, err_rx) = mpsc::channel();
        let _ = err_tx.send(DialogResult::Error(format!(
            "failed to spawn file dialog thread: {err}"
        )));
        return DialogPending { rx: err_rx };
    }
    DialogPending { rx }
}

/// Open a native folder selection dialog on a background thread.
#[must_use]
pub fn pick_folder_async(
    title: impl Into<String>,
    initial_dir: Option<PathBuf>,
    on_complete: Option<Arc<dyn Fn() + Send + Sync>>,
) -> DialogPending {
    let title = title.into();
    let (tx, rx) = mpsc::channel();
    let spawn = thread::Builder::new()
        .name("handfast-folder-dialog".to_string())
        .spawn(move || {
            let result = unix_dialogs::pick_folder(&title, initial_dir.as_deref());
            let _ = tx.send(result);
            if let Some(cb) = on_complete {
                cb();
            }
        });
    if let Err(err) = spawn {
        let (err_tx, err_rx) = mpsc::channel();
        let _ = err_tx.send(DialogResult::Error(format!(
            "failed to spawn folder dialog thread: {err}"
        )));
        return DialogPending { rx: err_rx };
    }
    DialogPending { rx }
}

/// Open an existing local directory in the operating system's file manager
/// (`xdg-open` on Unix).
pub fn open_folder_in_file_manager(path: &Path) -> io::Result<()> {
    let canonical = std::fs::canonicalize(path)?;
    if !canonical.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path is not a directory",
        ));
    }
    unix_dialogs::open_folder(&canonical)
}

mod unix_dialogs {
    use std::io;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::DialogResult;

    pub(super) fn pick_files(title: &str, initial_dir: Option<&Path>) -> DialogResult {
        let mut zenity = Command::new("zenity");
        zenity
            .arg("--file-selection")
            .arg("--multiple")
            .arg("--separator=\n")
            .arg(format!("--title={title}"));
        if let Some(dir) = initial_dir {
            let mut hint = dir.to_string_lossy().into_owned();
            if !hint.ends_with('/') {
                hint.push('/');
            }
            zenity.arg(format!("--filename={hint}"));
        }
        match zenity.output() {
            Ok(out) => return parse_line_output(&out.status, &out.stdout, false),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return DialogResult::Error(format!("zenity failed: {err}")),
        }

        let mut kdialog = Command::new("kdialog");
        kdialog
            .arg("--getopenfilename")
            .arg("--multiple")
            .arg("--separate-output")
            .arg("--title")
            .arg(title);
        if let Some(dir) = initial_dir {
            kdialog.arg(dir);
        }
        match kdialog.output() {
            Ok(out) => parse_line_output(&out.status, &out.stdout, false),
            Err(err) if err.kind() == io::ErrorKind::NotFound => DialogResult::Error(
                "install zenity or kdialog to use native file dialogs on Linux".to_string(),
            ),
            Err(err) => DialogResult::Error(format!("kdialog failed: {err}")),
        }
    }

    pub(super) fn pick_folder(title: &str, initial_dir: Option<&Path>) -> DialogResult {
        let mut zenity = Command::new("zenity");
        zenity
            .arg("--file-selection")
            .arg("--directory")
            .arg(format!("--title={title}"));
        if let Some(dir) = initial_dir {
            let mut hint = dir.to_string_lossy().into_owned();
            if !hint.ends_with('/') {
                hint.push('/');
            }
            zenity.arg(format!("--filename={hint}"));
        }
        match zenity.output() {
            Ok(out) => return parse_line_output(&out.status, &out.stdout, true),
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return DialogResult::Error(format!("zenity failed: {err}")),
        }

        let mut kdialog = Command::new("kdialog");
        kdialog.arg("--getexistingdirectory");
        if let Some(dir) = initial_dir {
            kdialog.arg(dir);
        } else {
            kdialog.arg(".");
        }
        kdialog.arg("--title").arg(title);
        match kdialog.output() {
            Ok(out) => parse_line_output(&out.status, &out.stdout, true),
            Err(err) if err.kind() == io::ErrorKind::NotFound => DialogResult::Error(
                "install zenity or kdialog to use native folder dialogs on Linux".to_string(),
            ),
            Err(err) => DialogResult::Error(format!("kdialog failed: {err}")),
        }
    }

    pub(super) fn open_folder(canonical: &Path) -> io::Result<()> {
        let status = Command::new("xdg-open").arg(canonical).status()?;
        if !status.success() {
            return Err(io::Error::other(format!("xdg-open exited with {status}")));
        }
        Ok(())
    }

    fn parse_line_output(
        status: &std::process::ExitStatus,
        stdout: &[u8],
        folder_only: bool,
    ) -> DialogResult {
        if !status.success() {
            return DialogResult::Cancelled;
        }
        let text = String::from_utf8_lossy(stdout);
        let paths: Vec<PathBuf> = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(PathBuf::from)
            .collect();
        if paths.is_empty() {
            return DialogResult::Cancelled;
        }
        if folder_only {
            DialogResult::Folder(paths.into_iter().next().unwrap_or_default())
        } else {
            DialogResult::Files(paths)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_folder_rejects_regular_files_and_missing_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("not-a-dir.txt");
        std::fs::write(&file, b"hi").expect("write temp file");
        assert!(open_folder_in_file_manager(&file).is_err());
        assert!(open_folder_in_file_manager(&dir.path().join("missing")).is_err());
    }
}
