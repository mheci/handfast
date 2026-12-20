//! URL opening on Windows through `ShellExecuteW`.
//!
//! Only `http://` and `https://` URLs free of control characters are permitted,
//! preventing peer-supplied `file://` URIs, UNC paths, or local executable
//! paths from reaching the Windows shell.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::ptr;
use std::sync::Arc;

use async_trait::async_trait;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::error::{DesktopError, Result};
use crate::traits::Shell;

/// Maximum accepted URL length, in bytes.
const MAX_URL_BYTES: usize = 8 * 1024;

/// Validate that `url` is a safe `http://` or `https://` URL suitable for
/// passing to `ShellExecuteW`.
///
/// # Errors
/// Fails when the URL is empty, oversized, uses a disallowed scheme (such as
/// `file://`, UNC paths, or local paths), or contains control characters or
/// whitespace.
pub fn validate_http_url(url: &str) -> Result<()> {
    if url.is_empty() || url.len() > MAX_URL_BYTES {
        return Err(DesktopError::Backend(
            "refusing to open an empty or oversized URL".to_string(),
        ));
    }
    if url.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err(DesktopError::Backend(
            "refusing to open a URL containing control characters or whitespace".to_string(),
        ));
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return Err(DesktopError::Backend(
            "refusing to open a URL without an http or https scheme".to_string(),
        ));
    };
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(DesktopError::Backend(format!(
            "refusing to open disallowed URL scheme: {scheme}"
        )));
    }
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.is_empty() {
        return Err(DesktopError::Backend(
            "refusing to open a URL with an empty host".to_string(),
        ));
    }
    Ok(())
}

/// Abstraction over `ShellExecuteW` so tests never launch a browser.
pub trait UrlOpener: Send + Sync {
    /// Open an already-validated HTTP(S) URL.
    ///
    /// # Errors
    /// Fails when the Windows shell rejects the request.
    fn open(&self, url: &str) -> io::Result<()>;
}

/// Real `ShellExecuteW` opener.
#[derive(Debug, Clone, Copy, Default)]
pub struct Win32ShellExecute;

impl UrlOpener for Win32ShellExecute {
    #[allow(unsafe_code)]
    fn open(&self, url: &str) -> io::Result<()> {
        validate_http_url(url)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error.to_string()))?;
        let verb = wide("open");
        let target = wide(url);
        // SAFETY: `verb` and `target` are live null-terminated UTF-16 buffers
        // that outlive the `ShellExecuteW` call. Per Win32 documentation, a
        // return value greater than 32 indicates success.
        let result = unsafe {
            ShellExecuteW(
                ptr::null_mut(),
                verb.as_ptr(),
                target.as_ptr(),
                ptr::null(),
                ptr::null(),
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
}

fn wide(value: &str) -> Vec<u16> {
    OsStr::new(value).encode_wide().chain([0]).collect()
}

/// URL opening backed by Win32 `ShellExecuteW`.
pub struct WindowsShell {
    opener: Arc<dyn UrlOpener>,
}

impl WindowsShell {
    /// Build a shell adapter backed by `ShellExecuteW`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            opener: Arc::new(Win32ShellExecute),
        }
    }

    /// Build a shell adapter over a custom opener for testing.
    #[must_use]
    pub fn with_opener(opener: Arc<dyn UrlOpener>) -> Self {
        Self { opener }
    }
}

impl Default for WindowsShell {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Shell for WindowsShell {
    async fn open_url(&self, url: &str) -> Result<()> {
        validate_http_url(url)?;
        let opener = Arc::clone(&self.opener);
        let url = url.to_string();
        tokio::task::spawn_blocking(move || opener.open(&url))
            .await
            .map_err(|error| DesktopError::Backend(format!("shell task join: {error}")))?
            .map_err(|error| DesktopError::Backend(format!("failed to open URL: {error}")))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    struct FakeOpener {
        opened: Mutex<Vec<String>>,
    }

    impl UrlOpener for FakeOpener {
        fn open(&self, url: &str) -> io::Result<()> {
            self.opened.lock().unwrap().push(url.to_string());
            Ok(())
        }
    }

    #[tokio::test]
    async fn allows_http_and_https_urls() {
        let fake = Arc::new(FakeOpener {
            opened: Mutex::new(Vec::new()),
        });
        let shell = WindowsShell::with_opener(Arc::clone(&fake) as Arc<dyn UrlOpener>);
        shell
            .open_url("https://example.com/path?a=1")
            .await
            .unwrap();
        shell.open_url("HTTP://example.org").await.unwrap();
        assert_eq!(
            *fake.opened.lock().unwrap(),
            vec![
                "https://example.com/path?a=1".to_string(),
                "HTTP://example.org".to_string()
            ]
        );
    }

    #[tokio::test]
    async fn rejects_file_unc_local_and_control_urls() {
        let fake = Arc::new(FakeOpener {
            opened: Mutex::new(Vec::new()),
        });
        let shell = WindowsShell::with_opener(Arc::clone(&fake) as Arc<dyn UrlOpener>);
        for bad in [
            "",
            "file:///C:/Windows/win.ini",
            r"\\attacker\share\evil.exe",
            r"C:\Windows\System32\calc.exe",
            "javascript:alert(1)",
            "mailto:user@example.com",
            "https://example.com/\nfoo",
            "https://example.com/\0",
            "https://",
            "-flag",
        ] {
            assert!(
                shell.open_url(bad).await.is_err(),
                "must reject unsafe URL: {bad:?}"
            );
        }
        assert!(fake.opened.lock().unwrap().is_empty());
    }
}
