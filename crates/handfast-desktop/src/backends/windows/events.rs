//! Event-driven Windows desktop change listener (`WM_CLIPBOARDUPDATE` and
//! `WM_POWERBROADCAST`).
//!
//! Spawns a single lightweight hidden top-level Win32 message-loop thread
//! blocked in `GetMessageW` (0% idle CPU) using a dedicated registered window
//! class. Window state ownership transfers cleanly into `GWLP_USERDATA` on
//! `WM_NCCREATE`, is accessed strictly through shared `&WindowState` with
//! interior mutability (`AtomicBool`) so re-entrant Win32 calls can never alias
//! `&mut`, and is reclaimed once in `WM_NCDESTROY` (with an explicit
//! `IsWindow` + `DestroyWindow` guard on abnormal loop exit).

use std::io;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::{ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, GetClipboardSequenceNumber, RemoveClipboardFormatListener,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowLongPtrW, IsWindow, PostMessageW, PostQuitMessage, RegisterClassExW,
    SetWindowLongPtrW, CREATESTRUCTW, GWLP_USERDATA, MSG, PBT_APMPOWERSTATUSCHANGE,
    PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMECRITICAL, PBT_APMRESUMESUSPEND, WM_CLIPBOARDUPDATE,
    WM_CREATE, WM_DESTROY, WM_DISPLAYCHANGE, WM_NCCREATE, WM_NCDESTROY, WM_POWERBROADCAST, WM_USER,
    WNDCLASSEXW, WS_OVERLAPPED,
};

use crate::DesktopChangeWatch;

const WM_EVENTS_QUIT: u32 = WM_USER + 1;
const WM_EVENTS_REREGISTER: u32 = WM_USER + 2;
const EVENTS_CLASS_NAME: &str = "HandfastDesktopEventsClass";
const REGISTER_ATTEMPTS: usize = 5;
const REGISTER_RETRY_DELAY: Duration = Duration::from_millis(50);

struct SharedEventListener {
    watch: DesktopChangeWatch,
    hwnd: Arc<AtomicUsize>,
}

/// Return a process-shared [`DesktopChangeWatch`] driven by one hidden Win32
/// event window listening for `WM_CLIPBOARDUPDATE` and `WM_POWERBROADCAST`.
///
/// Reuses the live listener thread (requesting clipboard re-registration if
/// inactive) and only spawns a replacement if the thread has exited or an
/// earlier startup attempt failed.
#[must_use]
pub fn shared_change_watch() -> Option<DesktopChangeWatch> {
    static SHARED: Mutex<Option<SharedEventListener>> = Mutex::new(None);
    let mut guard = SHARED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(existing) = guard.as_ref() {
        if existing.hwnd.load(Ordering::Acquire) != 0 {
            if !existing.watch.is_active() {
                existing.watch.request_reregister();
            }
            return Some(existing.watch.clone());
        }
    }
    match Win32EventListener::spawn_detached() {
        Ok((watch, hwnd)) => {
            *guard = Some(SharedEventListener {
                watch: watch.clone(),
                hwnd,
            });
            Some(watch)
        }
        Err(_) => None,
    }
}

fn unix_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

#[allow(unsafe_code)]
fn register_clipboard_listener_with_retry(hwnd: HWND) -> bool {
    for attempt in 0..REGISTER_ATTEMPTS {
        // SAFETY: `hwnd` is a valid top-level window owned by this thread.
        if unsafe { AddClipboardFormatListener(hwnd) } != 0 {
            return true;
        }
        if attempt + 1 < REGISTER_ATTEMPTS {
            thread::sleep(REGISTER_RETRY_DELAY);
        }
    }
    false
}

struct WindowState {
    watch: DesktopChangeWatch,
    clipboard_registered: AtomicBool,
}

impl WindowState {
    #[allow(unsafe_code)]
    fn reregister_clipboard(&self, hwnd: HWND, notify_on_success: bool) {
        let was_active = self.watch.is_active();
        if self.clipboard_registered.swap(false, Ordering::AcqRel) {
            // SAFETY: `hwnd` belongs to this thread and was registered via
            // `AddClipboardFormatListener`.
            unsafe {
                let _ = RemoveClipboardFormatListener(hwnd);
            }
        }
        let registered = register_clipboard_listener_with_retry(hwnd);
        self.clipboard_registered
            .store(registered, Ordering::Release);
        self.watch.set_active(registered);
        // Notify subscribers on resume/display changes or whenever active
        // state flips false so parked 60s sessions switch to polling promptly.
        if notify_on_success || (was_active && !registered) {
            self.watch.notify();
        }
    }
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
    fn spawn_detached() -> io::Result<(DesktopChangeWatch, Arc<AtomicUsize>)> {
        let (watch, hwnd, _handle) = spawn_inner()?;
        Ok((watch, hwnd))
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
    let watch = DesktopChangeWatch::with_active(false);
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
        Ok(Ok(_raw_hwnd)) => {
            let reregister_hwnd = Arc::clone(&hwnd_slot);
            watch.set_reregister_callback(Arc::new(move || {
                let raw = reregister_hwnd.load(Ordering::Acquire);
                if raw != 0 {
                    #[allow(unsafe_code)]
                    // SAFETY: `raw` is a live `HWND` owned by the event thread
                    // until cleared on shutdown; `PostMessageW` is thread-safe.
                    unsafe {
                        let _ = PostMessageW(raw as HWND, WM_EVENTS_REREGISTER, 0, 0);
                    }
                }
            }));
            Ok((watch, hwnd_slot, handle))
        }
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
fn register_events_class(class_name_w: &[u16]) -> io::Result<()> {
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(events_wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: null_mut(),
        hIcon: null_mut(),
        hCursor: null_mut(),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class_name_w.as_ptr(),
        hIconSm: null_mut(),
    };
    // SAFETY: `wc` is fully initialized with a valid static `lpfnWndProc` and
    // NUL-terminated `lpszClassName`.
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(ERROR_CLASS_ALREADY_EXISTS as i32) {
            return Err(err);
        }
    }
    Ok(())
}

#[allow(unsafe_code)]
fn run_event_thread(
    watch: DesktopChangeWatch,
    hwnd_slot: Arc<AtomicUsize>,
    ready_tx: mpsc::Sender<io::Result<usize>>,
) {
    let class_name_w = to_wide_nul(EVENTS_CLASS_NAME);
    if let Err(err) = register_events_class(&class_name_w) {
        let _ = ready_tx.send(Err(err));
        return;
    }

    let title_w = to_wide_nul("Handfast Desktop Events");
    let mut initial_state = Some(Box::new(WindowState {
        watch: watch.clone(),
        clipboard_registered: AtomicBool::new(false),
    }));
    let init_slot_ptr: *mut Option<Box<WindowState>> = &mut initial_state;

    // Create a hidden top-level `WS_OVERLAPPED` window using our dedicated
    // custom class so Windows delivers both `WM_CLIPBOARDUPDATE` and broadcast
    // `WM_POWERBROADCAST`. Ownership of `WindowState` moves out of
    // `initial_state` into `GWLP_USERDATA` inside `WM_NCCREATE` and is freed
    // exclusively inside `WM_NCDESTROY` (or dropped automatically via
    // `initial_state` if `CreateWindowExW` fails before `WM_NCCREATE`).
    // SAFETY: `class_name_w` and `title_w` are NUL-terminated UTF-16 strings;
    // `init_slot_ptr` lives on this thread's stack for the duration of
    // `CreateWindowExW`.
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
            init_slot_ptr.cast(),
        )
    };
    if hwnd.is_null() {
        let _ = ready_tx.send(Err(io::Error::last_os_error()));
        return;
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
    // If the loop exited via an external `WM_QUIT` or `GetMessageW == -1`
    // while `hwnd` is still alive, destroy it explicitly so `WM_DESTROY` and
    // `WM_NCDESTROY` run and reclaim `Box<WindowState>` before thread exit.
    // SAFETY: `hwnd` was created on this thread.
    unsafe {
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
    }
    watch.set_active(false);
}

#[allow(unsafe_code)]
unsafe extern "system" fn events_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        // SAFETY: For `WM_NCCREATE`, `lparam` points to `CREATESTRUCTW`, whose
        // `lpCreateParams` is our stack `*mut Option<Box<WindowState>>`.
        let create = unsafe { &*(lparam as *const CREATESTRUCTW) };
        let slot = create.lpCreateParams as *mut Option<Box<WindowState>>;
        if !slot.is_null() {
            if let Some(boxed) = unsafe { (*slot).take() } {
                let raw = Box::into_raw(boxed);
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);
                }
            }
        }
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
    if state_ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    if msg == WM_NCDESTROY {
        // SAFETY: `state_ptr` was installed by `Box::into_raw` in `WM_NCCREATE`
        // and `WM_NCDESTROY` is the final message delivered to `hwnd`. Clearing
        // `GWLP_USERDATA` before reclaiming prevents any re-entrant access.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(state_ptr));
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
    }

    // SAFETY: `state_ptr` is exclusively owned by `GWLP_USERDATA` on this
    // single Win32 thread until `WM_NCDESTROY`. Borrowing `&WindowState` (never
    // `&mut`) ensures re-entrant synchronous Win32 callbacks cannot alias `&mut`.
    let state = unsafe { &*state_ptr };

    match msg {
        WM_CREATE => {
            let registered = register_clipboard_listener_with_retry(hwnd);
            state
                .clipboard_registered
                .store(registered, Ordering::Release);
            state.watch.set_active(registered);
            0
        }
        WM_CLIPBOARDUPDATE => {
            // Capture the OS sequence number and exact wall-clock timestamp at
            // the moment Windows notifies us, even if no session is connected.
            // SAFETY: `GetClipboardSequenceNumber` is lock-free.
            let seq = u64::from(unsafe { GetClipboardSequenceNumber() });
            state.watch.record_clipboard_change(seq, unix_now_ms());
            state.watch.notify();
            0
        }
        WM_POWERBROADCAST => {
            if wparam == PBT_APMPOWERSTATUSCHANGE as usize {
                state.watch.notify();
            } else if wparam == PBT_APMRESUMEAUTOMATIC as usize
                || wparam == PBT_APMRESUMESUSPEND as usize
                || wparam == PBT_APMRESUMECRITICAL as usize
            {
                state.reregister_clipboard(hwnd, true);
            }
            1
        }
        WM_DISPLAYCHANGE => {
            state.reregister_clipboard(hwnd, true);
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_EVENTS_REREGISTER => {
            state.reregister_clipboard(hwnd, false);
            0
        }
        WM_EVENTS_QUIT => {
            // SAFETY: `hwnd` belongs to this thread.
            unsafe {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            state.watch.set_active(false);
            if state.clipboard_registered.swap(false, Ordering::AcqRel) {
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
    async fn win32_event_listener_wakes_on_clipboard_power_and_resume_messages() {
        let mut listener = Win32EventListener::spawn().expect("spawn hidden win32 event window");
        assert!(
            listener.watch().is_active(),
            "listener must report active after AddClipboardFormatListener succeeds"
        );
        let mut rx = listener.watch().subscribe();
        assert_eq!(*rx.borrow(), 0);

        assert!(listener.post_message(WM_CLIPBOARDUPDATE, 0, 0));
        tokio::time::timeout(Duration::from_secs(2), rx.changed())
            .await
            .expect("clipboard update wakes watcher within timeout")
            .expect("watch channel remains open");
        let after_clip = *rx.borrow_and_update();
        assert!(after_clip >= 1);

        // If the OS has a non-zero clipboard sequence number, WM_CLIPBOARDUPDATE
        // must have stamped it on the watch.
        #[allow(unsafe_code)]
        let current_seq = u64::from(unsafe { GetClipboardSequenceNumber() });
        if current_seq != 0 {
            let stamped = listener.watch().clipboard_change_timestamp(current_seq);
            assert!(
                stamped.is_some_and(|ts| ts > 0),
                "expected recorded timestamp for seq {current_seq}, got {stamped:?}"
            );
        }

        assert!(listener.post_message(WM_POWERBROADCAST, PBT_APMPOWERSTATUSCHANGE as usize, 0));
        tokio::time::timeout(Duration::from_secs(2), rx.changed())
            .await
            .expect("power broadcast wakes watcher within timeout")
            .expect("watch channel remains open");
        let after_power = *rx.borrow_and_update();
        assert!(after_power > after_clip);

        assert!(listener.post_message(WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC as usize, 0));
        tokio::time::timeout(Duration::from_secs(2), rx.changed())
            .await
            .expect("resume broadcast wakes watcher within timeout")
            .expect("watch channel remains open");
        assert!(*rx.borrow_and_update() > after_power);
        assert!(
            listener.watch().is_active(),
            "listener remains active after resume re-registration"
        );

        listener.shutdown();
        assert!(
            !listener.watch().is_active(),
            "listener must mark watch inactive after shutdown"
        );
    }
}
