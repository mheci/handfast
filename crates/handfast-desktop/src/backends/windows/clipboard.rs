//! Text clipboard access on Windows through the Win32 clipboard API.
//!
//! Uses `OpenClipboard`, `GetClipboardData(CF_UNICODETEXT)`,
//! `SetClipboardData(CF_UNICODETEXT)`, and `GetClipboardSequenceNumber` with
//! RAII lock/close guards so a panic or error can never leak the global
//! clipboard lock or an `HGLOBAL` mapping.

use std::io;
use std::ptr;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber, OpenClipboard,
    SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::System::Ole::CF_UNICODETEXT;

use crate::error::{DesktopError, Result};
use crate::traits::Clipboard;

/// Maximum UTF-8 bytes accepted when writing to or reading from the clipboard.
const MAX_CLIPBOARD_BYTES: usize = 4 * 1024 * 1024;
const OPEN_ATTEMPTS: usize = 5;
const OPEN_RETRY_DELAY: Duration = Duration::from_millis(10);

struct ClipboardGuard;

impl ClipboardGuard {
    #[allow(unsafe_code)]
    fn open() -> io::Result<Self> {
        let mut last_error = io::Error::other("OpenClipboard failed");
        for attempt in 0..OPEN_ATTEMPTS {
            // SAFETY: Passing a null HWND associates the open clipboard with
            // the current task per Win32 docs.
            if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
                return Ok(Self);
            }
            last_error = io::Error::last_os_error();
            if attempt + 1 < OPEN_ATTEMPTS {
                std::thread::sleep(OPEN_RETRY_DELAY);
            }
        }
        Err(last_error)
    }
}

impl Drop for ClipboardGuard {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: `ClipboardGuard` is only constructed after a successful
        // `OpenClipboard` call, so closing it once on drop is paired.
        unsafe {
            CloseClipboard();
        }
    }
}

struct GlobalLockGuard {
    handle: HGLOBAL,
    ptr: *mut std::ffi::c_void,
}

impl GlobalLockGuard {
    #[allow(unsafe_code)]
    fn lock(handle: HGLOBAL) -> io::Result<Self> {
        // SAFETY: `handle` is a valid non-null `HGLOBAL` from `GlobalAlloc` or
        // `GetClipboardData`.
        let ptr = unsafe { GlobalLock(handle) };
        if ptr.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { handle, ptr })
    }
}

impl Drop for GlobalLockGuard {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: `self.handle` was locked by `GlobalLockGuard::lock` and has
        // not yet been unlocked.
        unsafe {
            GlobalUnlock(self.handle);
        }
    }
}

/// Encode UTF-8 text into null-terminated UTF-16 code units.
pub(crate) fn encode_utf16_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// Decode a bounded UTF-16 slice up to the first NUL terminator.
pub(crate) fn decode_utf16_nul(units: &[u16]) -> Option<String> {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    if end == 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&units[..end]))
}

#[allow(unsafe_code)]
fn read_clipboard_text() -> io::Result<Option<String>> {
    let _clip = ClipboardGuard::open()?;
    // SAFETY: The clipboard is open for this thread. `GetClipboardData` returns
    // a borrowed handle owned by the clipboard (must not be freed).
    let handle: HANDLE = unsafe { GetClipboardData(u32::from(CF_UNICODETEXT)) };
    if handle.is_null() {
        return Ok(None);
    }
    let hglobal: HGLOBAL = handle.cast();
    // SAFETY: `hglobal` is the non-null clipboard global memory handle returned
    // above while the clipboard remains open.
    let byte_len = unsafe { GlobalSize(hglobal) };
    if byte_len < 2 {
        return Ok(None);
    }
    let max_units = (byte_len.min(MAX_CLIPBOARD_BYTES * 2)) / 2;
    let lock = GlobalLockGuard::lock(hglobal)?;
    // SAFETY: `lock.ptr` points to at least `byte_len` bytes of locked global
    // memory, and `max_units * 2 <= byte_len`. `GlobalLock` returns heap memory
    // aligned to at least 8 bytes (sufficient for `u16`).
    let units = unsafe { std::slice::from_raw_parts(lock.ptr.cast::<u16>(), max_units) };
    Ok(decode_utf16_nul(units))
}

#[allow(unsafe_code)]
fn write_clipboard_text(text: &str) -> io::Result<()> {
    if text.len() > MAX_CLIPBOARD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "clipboard text exceeds size cap",
        ));
    }
    if text.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "clipboard text contains interior NUL character",
        ));
    }
    let units = encode_utf16_nul(text);
    let byte_len = units.len().checked_mul(2).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "clipboard text length overflow",
        )
    })?;

    // Allocate and populate the HGLOBAL before opening or emptying the
    // clipboard so an allocation failure never wipes existing clipboard data
    // and the global clipboard lock is held for minimal time.
    // SAFETY: `byte_len` is non-zero (includes trailing NUL) and bounded.
    let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_len) };
    if hglobal.is_null() {
        return Err(io::Error::last_os_error());
    }

    {
        let lock = match GlobalLockGuard::lock(hglobal) {
            Ok(lock) => lock,
            Err(error) => {
                // SAFETY: `hglobal` was allocated above and never transferred
                // to the clipboard.
                unsafe {
                    GlobalFree(hglobal);
                }
                return Err(error);
            }
        };
        // SAFETY: `lock.ptr` points to `byte_len == units.len() * 2` writable
        // bytes allocated by `GlobalAlloc`, non-overlapping with `units`.
        unsafe {
            ptr::copy_nonoverlapping(units.as_ptr(), lock.ptr.cast::<u16>(), units.len());
        }
    }

    let _clip = match ClipboardGuard::open() {
        Ok(clip) => clip,
        Err(error) => {
            // SAFETY: `hglobal` was never handed to `SetClipboardData`.
            unsafe {
                GlobalFree(hglobal);
            }
            return Err(error);
        }
    };
    // SAFETY: The clipboard is open for this thread.
    if unsafe { EmptyClipboard() } == 0 {
        let error = io::Error::last_os_error();
        // SAFETY: `hglobal` was never handed to `SetClipboardData`.
        unsafe {
            GlobalFree(hglobal);
        }
        return Err(error);
    }

    // SAFETY: `hglobal` is unlocked and valid. If `SetClipboardData` succeeds,
    // ownership transfers to the system; if it fails, we must free `hglobal`.
    let set = unsafe { SetClipboardData(u32::from(CF_UNICODETEXT), hglobal.cast()) };
    if set.is_null() {
        let error = io::Error::last_os_error();
        // SAFETY: `SetClipboardData` failed, so ownership remained with us.
        unsafe {
            GlobalFree(hglobal);
        }
        return Err(error);
    }
    Ok(())
}

/// Native Windows clipboard adapter.
///
/// Caches the most recently observed text keyed by Win32's lock-free
/// `GetClipboardSequenceNumber()`, avoiding `spawn_blocking`, `OpenClipboard`,
/// `GlobalLock`, and UTF-16 decoding on unchanged ticks.
#[derive(Debug, Default)]
pub struct WindowsClipboard {
    cache: Mutex<Option<(u32, Option<String>)>>,
}

impl WindowsClipboard {
    /// Build a native Windows clipboard adapter.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            cache: Mutex::new(None),
        }
    }

    /// Return the current Windows clipboard sequence number.
    #[must_use]
    #[allow(unsafe_code)]
    pub fn sequence_number(&self) -> u32 {
        // SAFETY: `GetClipboardSequenceNumber` takes no arguments and has no
        // preconditions.
        unsafe { GetClipboardSequenceNumber() }
    }
}

#[async_trait]
impl Clipboard for WindowsClipboard {
    fn try_is_unchanged(&self, last_seq: &mut u32) -> bool {
        let seq = self.sequence_number();
        if seq != 0 && *last_seq == seq {
            return true;
        }
        *last_seq = seq;
        false
    }

    async fn read_text(&self) -> Result<Option<String>> {
        let seq_before = self.sequence_number();
        if seq_before != 0 {
            if let Ok(guard) = self.cache.lock() {
                if let Some((cached_seq, cached_text)) = guard.as_ref() {
                    if *cached_seq == seq_before {
                        return Ok(cached_text.clone());
                    }
                }
            }
        }

        let text = tokio::task::spawn_blocking(read_clipboard_text)
            .await
            .map_err(|error| DesktopError::Backend(format!("clipboard read join: {error}")))?
            .map_err(|error| DesktopError::Backend(format!("Win32 clipboard read: {error}")))?;

        let seq_after = self.sequence_number();
        if seq_after != 0 && seq_before == seq_after {
            if let Ok(mut guard) = self.cache.lock() {
                *guard = Some((seq_after, text.clone()));
            }
        }
        Ok(text)
    }

    async fn write_text(&self, text: &str) -> Result<()> {
        let owned = text.to_string();
        let owned = tokio::task::spawn_blocking(move || {
            write_clipboard_text(&owned)?;
            Ok::<String, io::Error>(owned)
        })
        .await
        .map_err(|error| DesktopError::Backend(format!("clipboard write join: {error}")))?
        .map_err(|error| DesktopError::Backend(format!("Win32 clipboard write: {error}")))?;

        let seq_after = self.sequence_number();
        if let Ok(mut guard) = self.cache.lock() {
            *guard = (seq_after != 0).then_some((seq_after, Some(owned)));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_round_trip_handles_unicode_and_nul() {
        let encoded = encode_utf16_nul("hello 🌍\r\nline2");
        assert_eq!(encoded.last(), Some(&0));
        assert_eq!(
            decode_utf16_nul(&encoded).as_deref(),
            Some("hello 🌍\r\nline2")
        );
    }

    #[test]
    fn empty_or_leading_nul_decodes_to_none() {
        assert_eq!(decode_utf16_nul(&[]), None);
        assert_eq!(decode_utf16_nul(&[0, b'a' as u16]), None);
    }

    #[test]
    fn sequence_number_query_succeeds() {
        let _seq = WindowsClipboard::new().sequence_number();
    }

    #[test]
    fn interior_nul_is_rejected_before_opening_clipboard() {
        let error = write_clipboard_text("a\0b").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }
}
