//! Text clipboard access on Windows through the Win32 clipboard API.
//!
//! Dispatches reads and writes onto the unified hidden Win32 desktop host
//! thread ([`super::desktop_host`]) so every `OpenClipboard` -> `EmptyClipboard`
//! -> `SetClipboardData` call passes a valid non-null `HWND` owned by the
//! calling thread, serializes in-process clipboard access with
//! `WM_CLIPBOARDUPDATE`, and retries transient `OpenClipboard` contention with
//! progressive backoff (605 ms total sleeps across 11 attempts).

use std::ffi::c_void;
use std::io;
use std::ptr;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use windows_sys::Win32::Foundation::{GlobalFree, SetLastError, HANDLE, HGLOBAL, HWND};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::System::Ole::{CF_TEXT, CF_UNICODETEXT};

use super::desktop_host;
use crate::error::{DesktopError, Result};
use crate::traits::{Clipboard, ClipboardSnapshot};

/// Maximum UTF-8 bytes accepted when writing to or reading from the clipboard.
const MAX_CLIPBOARD_BYTES: usize = 4 * 1024 * 1024;

/// Progressive retry delays between `OpenClipboard` attempts (11 attempts,
/// 10 inter-attempt sleeps totaling 605 ms).
///
/// Apps such as Excel, Chrome, VS Code, RDP (`rdpclip.exe`), and Windows
/// Clipboard History (`ClipboardSvc`) commonly hold the global clipboard lock
/// for 80-400 ms immediately after a copy event.
const OPEN_RETRY_DELAYS_MS: &[u64] = &[5, 10, 15, 25, 40, 60, 80, 100, 120, 150, 0];

struct ClipboardGuard;

impl ClipboardGuard {
    #[allow(unsafe_code)]
    fn open(owner_hwnd: HWND) -> io::Result<Self> {
        let mut last_error = io::Error::other("OpenClipboard failed");
        for (attempt, &delay_ms) in OPEN_RETRY_DELAYS_MS.iter().enumerate() {
            // SAFETY: `owner_hwnd` is a valid message-only window owned by this
            // clipboard worker thread, obeying Microsoft's `OpenClipboard` +
            // `EmptyClipboard` non-NULL owner contract.
            if unsafe { OpenClipboard(owner_hwnd) } != 0 {
                return Ok(Self);
            }
            last_error = io::Error::last_os_error();
            if attempt + 1 < OPEN_RETRY_DELAYS_MS.len() {
                std::thread::sleep(Duration::from_millis(delay_ms));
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
    ptr: *mut c_void,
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

#[inline]
const fn non_zero_seq(seq: u32) -> Option<u64> {
    if seq == 0 {
        None
    } else {
        Some(seq as u64)
    }
}

#[allow(unsafe_code)]
#[inline]
fn current_sequence_number() -> u32 {
    // SAFETY: `GetClipboardSequenceNumber` takes no arguments and has no
    // preconditions.
    unsafe { GetClipboardSequenceNumber() }
}

#[allow(unsafe_code)]
#[inline]
fn has_text_format() -> bool {
    // SAFETY: `IsClipboardFormatAvailable` is a lock-free Win32 query.
    unsafe {
        IsClipboardFormatAvailable(u32::from(CF_UNICODETEXT)) != 0
            || IsClipboardFormatAvailable(u32::from(CF_TEXT)) != 0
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
pub(super) fn read_clipboard_snapshot(owner_hwnd: HWND) -> io::Result<ClipboardSnapshot> {
    // Lock-free fast path when the clipboard holds non-text data (images,
    // files) or is empty: verify sequence stability across the format probe so
    // a concurrent copy cannot be missed.
    let seq_before = current_sequence_number();
    if !has_text_format() {
        let seq_after = current_sequence_number();
        if seq_before == seq_after {
            return Ok(ClipboardSnapshot {
                text: None,
                sequence: non_zero_seq(seq_after),
            });
        }
    }

    let _clip = ClipboardGuard::open(owner_hwnd)?;
    // Capture the sequence number while we hold the global clipboard lock so
    // the returned sequence is atomically paired with the exact text snapshot.
    let seq = current_sequence_number();
    if !has_text_format() {
        return Ok(ClipboardSnapshot {
            text: None,
            sequence: non_zero_seq(seq),
        });
    }

    // Clear stale thread-local Win32 error before `GetClipboardData` so we can
    // distinguish an empty format from a transient delayed-rendering failure.
    // SAFETY: `SetLastError` writes only this thread's last-error slot.
    unsafe { SetLastError(0) };

    // SAFETY: The clipboard is open for this thread. `GetClipboardData` returns
    // a borrowed handle owned by the clipboard (must not be freed).
    let handle: HANDLE = unsafe { GetClipboardData(u32::from(CF_UNICODETEXT)) };
    if handle.is_null() {
        let err = io::Error::last_os_error();
        if err.raw_os_error().unwrap_or(0) != 0 {
            return Err(err);
        }
        return Ok(ClipboardSnapshot {
            text: None,
            sequence: non_zero_seq(seq),
        });
    }
    let hglobal: HGLOBAL = handle.cast();
    // SAFETY: `hglobal` is the non-null clipboard global memory handle returned
    // above while the clipboard remains open.
    let byte_len = unsafe { GlobalSize(hglobal) };
    if byte_len < 2 {
        return Ok(ClipboardSnapshot {
            text: None,
            sequence: non_zero_seq(seq),
        });
    }
    let max_units = (byte_len.min(MAX_CLIPBOARD_BYTES * 2)) / 2;
    let lock = GlobalLockGuard::lock(hglobal)?;
    // SAFETY: `lock.ptr` points to at least `byte_len` bytes of locked global
    // memory, and `max_units * 2 <= byte_len`. `GlobalLock` returns heap memory
    // aligned to at least 8 bytes (sufficient for `u16`).
    let units = unsafe { std::slice::from_raw_parts(lock.ptr.cast::<u16>(), max_units) };
    Ok(ClipboardSnapshot {
        text: decode_utf16_nul(units),
        sequence: non_zero_seq(seq),
    })
}

/// Write UTF-8 text to the clipboard under `owner_hwnd`, returning
/// `(seq_while_locked, seq_after_close)`.
#[allow(unsafe_code)]
pub(super) fn write_clipboard_text_with_owner(
    owner_hwnd: HWND,
    text: &str,
) -> io::Result<(Option<u64>, Option<u64>)> {
    validate_clipboard_write(text)?;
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

    let seq_locked = {
        let _clip = match ClipboardGuard::open(owner_hwnd) {
            Ok(clip) => clip,
            Err(error) => {
                // SAFETY: `hglobal` was never handed to `SetClipboardData`.
                unsafe {
                    GlobalFree(hglobal);
                }
                return Err(error);
            }
        };
        // SAFETY: The clipboard is open for this thread with a valid owner HWND.
        if unsafe { EmptyClipboard() } == 0 {
            let error = io::Error::last_os_error();
            // SAFETY: `hglobal` was never handed to `SetClipboardData`.
            unsafe {
                GlobalFree(hglobal);
            }
            return Err(error);
        }

        // SAFETY: `hglobal` is unlocked and valid. If `SetClipboardData`
        // succeeds, ownership transfers to the system; if it fails, we free it.
        let set = unsafe { SetClipboardData(u32::from(CF_UNICODETEXT), hglobal.cast()) };
        if set.is_null() {
            let error = io::Error::last_os_error();
            // SAFETY: `SetClipboardData` failed, so ownership remained with us.
            unsafe {
                GlobalFree(hglobal);
            }
            return Err(error);
        }
        non_zero_seq(current_sequence_number())
    };
    let seq_after = non_zero_seq(current_sequence_number());
    Ok((seq_locked, seq_after))
}

pub(super) fn validate_clipboard_write(text: &str) -> io::Result<()> {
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
    Ok(())
}

pub(super) struct WriteOutcome {
    pub(super) text: String,
    pub(super) seq_locked: Option<u64>,
    pub(super) seq_after: Option<u64>,
}

/// Native Windows clipboard adapter.
///
/// Caches the most recently observed text keyed by Win32's lock-free
/// `GetClipboardSequenceNumber()`, avoiding Win32 IPC, `OpenClipboard`,
/// `GlobalLock`, and UTF-16 decoding on unchanged ticks, while capturing the
/// sequence number atomically inside the clipboard lock on every read and write.
#[derive(Debug, Default)]
pub struct WindowsClipboard {
    cache: Mutex<Option<(u64, Option<String>)>>,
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
    pub fn sequence_number(&self) -> u32 {
        current_sequence_number()
    }
}

#[async_trait]
impl Clipboard for WindowsClipboard {
    fn sequence(&self) -> Option<u64> {
        non_zero_seq(self.sequence_number())
    }

    fn try_read_snapshot(&self) -> Option<Result<ClipboardSnapshot>> {
        let seq = non_zero_seq(self.sequence_number())?;
        let guard = self.cache.lock().ok()?;
        let (cached_seq, cached_text) = guard.as_ref()?;
        if *cached_seq == seq {
            Some(Ok(ClipboardSnapshot {
                text: cached_text.clone(),
                sequence: Some(seq),
            }))
        } else {
            None
        }
    }

    async fn read_snapshot(&self) -> Result<ClipboardSnapshot> {
        if let Some(hit) = self.try_read_snapshot() {
            return hit;
        }
        let host = desktop_host::shared_host()
            .map_err(|error| DesktopError::Backend(format!("Win32 desktop host: {error}")))?;
        let snapshot = host
            .read_clipboard()
            .await
            .map_err(|error| DesktopError::Backend(format!("Win32 clipboard read: {error}")))?;

        if let Some(seq) = snapshot.sequence {
            if let Ok(mut guard) = self.cache.lock() {
                *guard = Some((seq, snapshot.text.clone()));
            }
        }
        Ok(snapshot)
    }

    async fn read_text(&self) -> Result<Option<String>> {
        Ok(self.read_snapshot().await?.text)
    }

    async fn write_text_snapshot(&self, text: &str) -> Result<Option<u64>> {
        let host = desktop_host::shared_host()
            .map_err(|error| DesktopError::Backend(format!("Win32 desktop host: {error}")))?;
        let WriteOutcome {
            text: owned,
            seq_locked,
            seq_after,
        } = host
            .write_clipboard(text.to_string())
            .await
            .map_err(|error| DesktopError::Backend(format!("Win32 clipboard write: {error}")))?;

        if let Ok(mut guard) = self.cache.lock() {
            // Only populate the cache when no concurrent writer already
            // mutated the clipboard immediately after `CloseClipboard()`.
            // Match `decode_utf16_nul` by storing `None` for empty strings.
            if seq_after.is_some() && seq_after == seq_locked {
                let cached_text = (!owned.is_empty()).then_some(owned);
                *guard = seq_after.map(|seq| (seq, cached_text));
            } else {
                *guard = None;
            }
        }
        Ok(seq_locked)
    }

    async fn write_text(&self, text: &str) -> Result<()> {
        let _ = self.write_text_snapshot(text).await?;
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::ptr::null_mut;
    use std::sync::mpsc;
    use std::thread;

    use super::desktop_host::OwnedWin32DesktopHost;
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
        let error = validate_clipboard_write("a\0b").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[test]
    fn oversized_clipboard_write_is_rejected_before_opening_clipboard() {
        let huge = "x".repeat(MAX_CLIPBOARD_BYTES + 1);
        let error = validate_clipboard_write(&huge).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    }

    #[tokio::test]
    async fn dedicated_clipboard_worker_starts_reads_and_shuts_down_cleanly() {
        let mut host = OwnedWin32DesktopHost::spawn().expect("spawn unified Win32 desktop host");
        assert!(host.is_alive());
        let snapshot = host
            .read_clipboard()
            .await
            .expect("host reads clipboard without modifying it");
        if let Some(seq) = snapshot.sequence {
            assert!(seq > 0);
        }
        host.shutdown();
        assert!(!host.is_alive());
    }

    #[tokio::test]
    #[allow(unsafe_code)]
    async fn read_snapshot_recovers_from_150ms_open_clipboard_contention() {
        // Hold the OS clipboard lock on a separate thread for 150 ms WITHOUT
        // calling EmptyClipboard or SetClipboardData (preserving the host's
        // clipboard contents untouched). This exceeds the old 50 ms limit and
        // proves progressive backoff recovers cleanly.
        let (locked_tx, locked_rx) = mpsc::channel::<bool>();
        let holder = thread::spawn(move || {
            let mut opened = false;
            for _ in 0..10 {
                if unsafe { OpenClipboard(null_mut()) } != 0 {
                    opened = true;
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            let _ = locked_tx.send(opened);
            if opened {
                thread::sleep(Duration::from_millis(150));
                unsafe {
                    CloseClipboard();
                }
            }
        });

        let acquired = locked_rx.recv().expect("holder thread reports lock status");
        assert!(acquired, "test holder thread must acquire OpenClipboard");

        let clipboard = WindowsClipboard::new();
        let start = std::time::Instant::now();
        let result = clipboard.read_snapshot().await;
        let _ = holder.join();

        assert!(
            result.is_ok(),
            "WindowsClipboard must recover from 150 ms OpenClipboard contention: {result:?}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "recovery must finish promptly, took {:?}",
            start.elapsed()
        );
    }
}
