//! Off-thread native OS file/folder picker dialogs and file-manager opener.
//!
//! - On Windows, uses native Win32 `GetOpenFileNameW` (with multi-file selection)
//!   and `SHBrowseForFolderW` (COM STA) on a background thread so the `egui` UI
//!   thread never stalls.
//! - On Linux/Unix, tries `zenity` then `kdialog` off-thread with a clear error
//!   message if neither CLI dialog helper is installed.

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
/// queued so `egui::Context::request_repaint` can wake the UI loop.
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
            let result = pick_files_blocking(&title, initial_dir.as_deref());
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
            let result = pick_folder_blocking(&title, initial_dir.as_deref());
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
/// (Explorer on Windows, `xdg-open` on Unix).
pub fn open_folder_in_file_manager(path: &Path) -> io::Result<()> {
    let canonical = std::fs::canonicalize(path)?;
    if !canonical.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path is not a directory",
        ));
    }
    open_folder_platform(&canonical)
}

/// Parse a Win32 `GetOpenFileNameW` `OFN_ALLOWMULTISELECT` double-NUL-terminated
/// UTF-16 buffer into a list of full file paths.
///
/// - Single selection: `"C:\dir\file.txt\0\0"` -> `[PathBuf("C:\dir\file.txt")]`.
/// - Multi selection: `"C:\dir\0a.txt\0b.txt\0\0"` ->
///   `[PathBuf("C:\dir\a.txt"), PathBuf("C:\dir\b.txt")]`.
#[must_use]
pub fn parse_win32_multi_file_buffer(buf: &[u16]) -> Vec<PathBuf> {
    let mut parts: Vec<String> = Vec::new();
    let mut start = 0usize;
    while start < buf.len() {
        let Some(rel_nul) = buf[start..].iter().position(|&unit| unit == 0) else {
            break;
        };
        if rel_nul == 0 {
            break;
        }
        parts.push(String::from_utf16_lossy(&buf[start..start + rel_nul]));
        start += rel_nul + 1;
    }

    match parts.as_slice() {
        [] => Vec::new(),
        [single] => vec![PathBuf::from(single)],
        [dir, rest @ ..] => {
            let base = PathBuf::from(dir);
            rest.iter().map(|name| base.join(name)).collect()
        }
    }
}

#[cfg(windows)]
fn pick_files_blocking(title: &str, initial_dir: Option<&Path>) -> DialogResult {
    win_dialogs::pick_files(title, initial_dir)
}

#[cfg(windows)]
fn pick_folder_blocking(title: &str, initial_dir: Option<&Path>) -> DialogResult {
    win_dialogs::pick_folder(title, initial_dir)
}

#[cfg(windows)]
fn open_folder_platform(canonical: &Path) -> io::Result<()> {
    win_dialogs::open_folder(canonical)
}

#[cfg(unix)]
fn pick_files_blocking(title: &str, initial_dir: Option<&Path>) -> DialogResult {
    unix_dialogs::pick_files(title, initial_dir)
}

#[cfg(unix)]
fn pick_folder_blocking(title: &str, initial_dir: Option<&Path>) -> DialogResult {
    unix_dialogs::pick_folder(title, initial_dir)
}

#[cfg(unix)]
fn open_folder_platform(canonical: &Path) -> io::Result<()> {
    unix_dialogs::open_folder(canonical)
}

#[cfg(windows)]
mod win_dialogs {
    use std::ffi::{OsStr, OsString};
    use std::io;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::System::Com::{
        CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED,
    };
    use windows_sys::Win32::UI::Controls::Dialogs::{
        CommDlgExtendedError, GetOpenFileNameW, OFN_ALLOWMULTISELECT, OFN_EXPLORER,
        OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    use windows_sys::Win32::UI::Shell::{
        SHBrowseForFolderW, SHGetPathFromIDListW, ShellExecuteW, BIF_EDITBOX, BIF_NEWDIALOGSTYLE,
        BIF_RETURNONLYFSDIRS, BROWSEINFOW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    use super::{parse_win32_multi_file_buffer, DialogResult};

    struct ComStaGuard {
        initialized: bool,
    }

    impl ComStaGuard {
        #[allow(unsafe_code)]
        fn enter() -> Self {
            // SAFETY: Entering COM STA on this dedicated dialog worker thread;
            // paired with `CoUninitialize` in `Drop` whenever `hr >= 0`.
            let hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
            Self {
                initialized: hr >= 0,
            }
        }
    }

    impl Drop for ComStaGuard {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            if self.initialized {
                // SAFETY: Matches the successful `CoInitializeEx` on this thread.
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    #[allow(unsafe_code)]
    pub(super) fn pick_files(title: &str, initial_dir: Option<&Path>) -> DialogResult {
        let _com = ComStaGuard::enter();
        let mut file_buf = vec![0u16; 32_768];
        let title_w = to_wide_nul(title);
        let init_dir_w = initial_dir.map(|p| to_wide_nul_os(p.as_os_str()));
        let filter_w: Vec<u16> = OsStr::new("All Files (*.*)\0*.*\0\0")
            .encode_wide()
            .collect();

        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            lpstrFilter: filter_w.as_ptr(),
            lpstrFile: file_buf.as_mut_ptr(),
            nMaxFile: file_buf.len() as u32,
            lpstrInitialDir: init_dir_w.as_ref().map_or(null(), |wide| wide.as_ptr()),
            lpstrTitle: title_w.as_ptr(),
            Flags: OFN_EXPLORER
                | OFN_ALLOWMULTISELECT
                | OFN_FILEMUSTEXIST
                | OFN_PATHMUSTEXIST
                | OFN_NOCHANGEDIR,
            ..OPENFILENAMEW::default()
        };

        // SAFETY: `ofn` pointers refer to stack/heap buffers owned by this frame
        // for the entire synchronous call to `GetOpenFileNameW`.
        let ok = unsafe { GetOpenFileNameW(&mut ofn) };
        if ok != 0 {
            let paths = parse_win32_multi_file_buffer(&file_buf);
            if paths.is_empty() {
                DialogResult::Cancelled
            } else {
                DialogResult::Files(paths)
            }
        } else {
            // SAFETY: Thread-local common dialog extended error code.
            let code = unsafe { CommDlgExtendedError() };
            if code == 0 {
                DialogResult::Cancelled
            } else {
                DialogResult::Error(format!("Windows file dialog error 0x{code:04x}"))
            }
        }
    }

    #[allow(unsafe_code)]
    pub(super) fn pick_folder(title: &str, _initial_dir: Option<&Path>) -> DialogResult {
        let _com = ComStaGuard::enter();
        let title_w = to_wide_nul(title);
        let mut display_buf = vec![0u16; 260];

        let bi = BROWSEINFOW {
            hwndOwner: null_mut(),
            pidlRoot: null_mut(),
            pszDisplayName: display_buf.as_mut_ptr(),
            lpszTitle: title_w.as_ptr(),
            ulFlags: BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_EDITBOX,
            lpfn: None,
            lParam: 0,
            iImage: 0,
        };

        // SAFETY: `bi` references valid NUL-terminated UTF-16 buffers on this
        // COM STA thread; returned PIDL is freed with `CoTaskMemFree`.
        let pidl = unsafe { SHBrowseForFolderW(&bi) };
        if pidl.is_null() {
            return DialogResult::Cancelled;
        }

        let mut path_buf = vec![0u16; 32_768];
        // SAFETY: `pidl` is valid and `path_buf` is writable; always freed below.
        let ok = unsafe { SHGetPathFromIDListW(pidl, path_buf.as_mut_ptr()) };
        unsafe {
            CoTaskMemFree(pidl.cast());
        }
        if ok == 0 {
            return DialogResult::Error("selected item is not a filesystem folder".to_string());
        }

        let len = path_buf
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(path_buf.len());
        if len == 0 {
            DialogResult::Cancelled
        } else {
            DialogResult::Folder(PathBuf::from(OsString::from_wide(&path_buf[..len])))
        }
    }

    #[allow(unsafe_code)]
    pub(super) fn open_folder(canonical: &Path) -> io::Result<()> {
        let verb = to_wide_nul("open");
        let path_w = to_wide_nul_os(canonical.as_os_str());
        // SAFETY: `canonical` was verified to be an existing directory; `verb`
        // and `path_w` are NUL-terminated UTF-16 strings.
        let result = unsafe {
            ShellExecuteW(
                null_mut(),
                verb.as_ptr(),
                path_w.as_ptr(),
                null(),
                null(),
                SW_SHOWNORMAL,
            )
        };
        if (result as isize) <= 32 {
            return Err(io::Error::other(format!(
                "ShellExecuteW failed with code {}",
                result as isize
            )));
        }
        Ok(())
    }

    fn to_wide_nul(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn to_wide_nul_os(s: &OsStr) -> Vec<u16> {
        s.encode_wide().chain(Some(0)).collect()
    }
}

#[cfg(unix)]
mod unix_dialogs {
    use std::io;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::DialogResult;

    pub(super) fn pick_files(title: &str, initial_dir: Option<&Path>) -> DialogResult {
        // 1. Try zenity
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

        // 2. Try kdialog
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
        // 1. Try zenity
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

        // 2. Try kdialog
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

    fn utf16_parts(parts: &[&str]) -> Vec<u16> {
        let mut out = Vec::new();
        for part in parts {
            out.extend(part.encode_utf16());
            out.push(0);
        }
        out.push(0);
        out
    }

    #[test]
    fn win32_multi_file_buffer_parses_single_and_multiple_selections() {
        let single = utf16_parts(&[r"C:\Users\alice\photo.jpg"]);
        assert_eq!(
            parse_win32_multi_file_buffer(&single),
            vec![PathBuf::from(r"C:\Users\alice\photo.jpg")]
        );

        let multi = utf16_parts(&[r"C:\Users\alice", "doc.pdf", "note.txt"]);
        assert_eq!(
            parse_win32_multi_file_buffer(&multi),
            vec![
                PathBuf::from(r"C:\Users\alice").join("doc.pdf"),
                PathBuf::from(r"C:\Users\alice").join("note.txt"),
            ]
        );

        let empty = [0u16, 0u16];
        assert!(parse_win32_multi_file_buffer(&empty).is_empty());
    }

    #[test]
    fn open_folder_rejects_regular_files_and_missing_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("not-a-dir.txt");
        std::fs::write(&file, b"hi").expect("write temp file");
        assert!(open_folder_in_file_manager(&file).is_err());
        assert!(open_folder_in_file_manager(&dir.path().join("missing")).is_err());
    }
}
