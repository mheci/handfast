//! Event-driven Windows desktop change listener (`WM_CLIPBOARDUPDATE` and
//! `WM_POWERBROADCAST`).
//!
//! Spawns a single lightweight hidden top-level Win32 message-loop thread
//! blocked in `GetMessageW` (0% idle CPU) that wakes subscribed daemon sessions
//! immediately whenever the Windows clipboard or AC/battery power state changes.

use std::io;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, OnceLock};
use std::thread::{self, JoinHandle};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, RemoveClipboardFormatListener,
};
#[cfg(test)]
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, PostQuitMessage, SetWindowLongPtrW, GWLP_USERDATA, GWLP_WNDPROC, MSG,
    PBT_APMPOWERSTATUSCHANGE, WM_CLIPBOARDUPDATE, WM_DESTROY, WM_NCDESTROY, WM_POWERBROADCAST,
    WM_USER, WS_OVERLAPPED,
};

use crate::DesktopChangeWatch;

const WM_EVENTS_QUIT: u32 = WM_USER + 1;

/// Return a process-shared [`DesktopChangeWatch`] driven by one hidden Win32
/// event window listening for `WM_CLIPBOARDUPDATE` and `WM_POWERBROADCAST`.
///
/// Returns `None` if Win32 window creation fails (callers fall back to
/// periodic polling).
#[must_use]
pub fn shared_change_watch() -> Option<DesktopChangeWatch> {
    static SHARED: OnceLock<Option<DesktopChangeWatch>> = OnceLock::new();
    SHARED
        .get_or_init(|| Win32EventListener::spawn_detached().ok())
        .clone()
}

struct WindowState {
    watch: DesktopChangeWatch,
    clipboard_registered: bool,
}

/// Owned handle to a hidden Win32 desktop event window.
///
/// Used by unit tests to verify event delivery and clean thread shutdown; the
/// daemon process uses [`shared_change_watch`] so at most one thread is spawned.
#[cfg(test)]
struct Win32EventListener {
    watch: DesktopChangeWatch,
    hwnd: Arc<AtomicUsize>,
    thread: Option<JoinHandle<()>>,
}

#[cfg(not(test))]
struct Win32EventListener;

impl Win32EventListener {
    fn spawn_detached() -> io::Result<DesktopChangeWatch> {
        let (watch, _hwnd, _handle) = spawn_inner()?;
        Ok(watch)
    }

    #[cfg(test)]
    fn spawn() -> io::Result<Self> {
        let (watch, hwnd, handle) = spawn_inner()?;
        Ok(Self {
            watch,
            hwnd,
            thread: Some(handle),
        })
    }

    #[cfg(test)]
    fn watch(&self) -> DesktopChangeWatch {
        self.watch.clone()
    }

    #[cfg(test)]
    #[allow(unsafe_code)]
    fn post_message(&self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
        let raw = self.hwnd.load(Ordering::Acquire);
        if raw == 0 {
            return false;
        }
        // SAFETY: `raw` is a live `HWND` created on the listener thread until
        // `shutdown()` clears it; `PostMessageW` is thread-safe.
        unsafe { PostMessageW(raw as HWND, msg, wparam, lparam) != 0 }
    }

    #[cfg(test)]
    #[allow(unsafe_code)]
    fn shutdown(&mut self) {
        let raw = self.hwnd.swap(0, Ordering::AcqRel);
        if raw != 0 {
            // SAFETY: `PostMessageW` wakes `GetMessageW` on the listener thread
            // so it executes `DestroyWindow` -> `RemoveClipboardFormatListener`
            // -> `PostQuitMessage`.
            unsafe {
                let _ = PostMessageW(raw as HWND, WM_EVENTS_QUIT, 0, 0);
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
impl Drop for Win32EventListener {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn spawn_inner() -> io::Result<(DesktopChangeWatch, Arc<AtomicUsize>, JoinHandle<()>)> {
    let watch = DesktopChangeWatch::new();
    let thread_watch = watch.clone();
    let hwnd_slot = Arc::new(AtomicUsize::new(0));
    let thread_hwnd = Arc::clone(&hwnd_slot);
    let (ready_tx, ready_rx) = mpsc::channel::<io::Result<usize>>();

    let handle = thread::Builder::new()
        .name("handfast-win32-events".to_string())
        .spawn(move || {
            run_event_thread(thread_watch, thread_hwnd, ready_tx);
        })?;

    match ready_rx.recv() {
        Ok(Ok(_raw_hwnd)) => Ok((watch, hwnd_slot, handle)),
        Ok(Err(err)) => {
            let _ = handle.join();
            Err(err)
        }
        Err(_) => {
            let _ = handle.join();
            Err(io::Error::other(
                "win32 desktop event thread exited before initialization",
            ))
        }
    }
}

#[allow(unsafe_code)]
fn run_event_thread(
    watch: DesktopChangeWatch,
    hwnd_slot: Arc<AtomicUsize>,
    ready_tx: mpsc::Sender<io::Result<usize>>,
) {
    let class_name_w = to_wide_nul("STATIC");
    let title_w = to_wide_nul("Handfast Desktop Events");

    // Create a hidden top-level `WS_OVERLAPPED` window using the built-in
    // `"STATIC"` system class (not `HWND_MESSAGE`) so Windows delivers both
    // `WM_CLIPBOARDUPDATE` and broadcast `WM_POWERBROADCAST` without requiring
    // `RegisterClassW` / GDI types.
    // SAFETY: `class_name_w` and `title_w` are NUL-terminated UTF-16 strings.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name_w.as_ptr(),
            title_w.as_ptr(),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        )
    };
    if hwnd.is_null() {
        let _ = ready_tx.send(Err(io::Error::last_os_error()));
        return;
    }

    // SAFETY: `hwnd` is a valid window owned by this thread.
    let clipboard_registered = unsafe { AddClipboardFormatListener(hwnd) != 0 };

    let mut state = Box::new(WindowState {
        watch,
        clipboard_registered,
    });
    let state_ptr: *mut WindowState = &mut *state;

    // SAFETY: `state` remains pinned on the heap for the entire message loop,
    // `GWLP_USERDATA` is set before subclassing `GWLP_WNDPROC`, and
    // `WM_NCDESTROY` clears `GWLP_USERDATA` before `state` drops.
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, events_wnd_proc as *const () as isize);
    }

    hwnd_slot.store(hwnd as usize, Ordering::Release);
    let _ = ready_tx.send(Ok(hwnd as usize));

    // SAFETY: Standard Win32 message loop for windows owned by this thread.
    // Blocks in the kernel at 0% CPU until an OS event or `WM_EVENTS_QUIT` arrives.
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    loop {
        let status = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
        if status <= 0 {
            break;
        }
        unsafe {
            DispatchMessageW(&msg);
        }
    }

    hwnd_slot.store(0, Ordering::Release);
    drop(state);
}

#[allow(unsafe_code)]
unsafe extern "system" fn events_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
    if state_ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: `state_ptr` is non-null, properly aligned, and accessed strictly
    // on this single Win32 message-loop thread until `WM_NCDESTROY` clears it.
    let state = unsafe { &mut *state_ptr };

    match msg {
        WM_CLIPBOARDUPDATE => {
            state.watch.notify();
            0
        }
        WM_POWERBROADCAST => {
            if wparam == PBT_APMPOWERSTATUSCHANGE as usize {
                state.watch.notify();
            }
            1
        }
        WM_EVENTS_QUIT => {
            // SAFETY: `hwnd` belongs to this thread.
            unsafe {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            if state.clipboard_registered {
                state.clipboard_registered = false;
                // SAFETY: `hwnd` was registered via `AddClipboardFormatListener`.
                unsafe {
                    let _ = RemoveClipboardFormatListener(hwnd);
                }
            }
            // SAFETY: Ends the `GetMessageW` loop on this thread.
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        WM_NCDESTROY => {
            // SAFETY: Detach `WindowState` pointer before `run_event_thread` drops it.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn to_wide_nul(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn win32_event_listener_wakes_on_clipboard_and_power_messages() {
        let mut listener = Win32EventListener::spawn().expect("spawn hidden win32 event window");
        let mut rx = listener.watch().subscribe();
        assert_eq!(*rx.borrow(), 0);

        assert!(listener.post_message(WM_CLIPBOARDUPDATE, 0, 0));
        tokio::time::timeout(Duration::from_secs(2), rx.changed())
            .await
            .expect("clipboard update wakes watcher within timeout")
            .expect("watch channel remains open");
        let after_clip = *rx.borrow_and_update();
        assert!(after_clip >= 1);

        assert!(listener.post_message(WM_POWERBROADCAST, PBT_APMPOWERSTATUSCHANGE as usize, 0));
        tokio::time::timeout(Duration::from_secs(2), rx.changed())
            .await
            .expect("power broadcast wakes watcher within timeout")
            .expect("watch channel remains open");
        assert!(*rx.borrow_and_update() > after_clip);

        listener.shutdown();
    }
}
