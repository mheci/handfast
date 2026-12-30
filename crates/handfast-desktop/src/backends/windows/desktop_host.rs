//! Unified hidden Win32 desktop message-loop host.
//!
//! Runs a single 0%-idle-CPU Win32 thread (`handfast-win32-desktop`) owning one
//! hidden top-level `WS_OVERLAPPED` window (`HandfastDesktopHostClass`). That
//! single window serves as both:
//! - the OS desktop change listener (`WM_CLIPBOARDUPDATE`, `WM_POWERBROADCAST`,
//!   `WM_DISPLAYCHANGE`, and self-healing `AddClipboardFormatListener`
//!   re-registration), and
//! - the valid non-NULL clipboard owner `HWND` for serialized `OpenClipboard` /
//!   `EmptyClipboard` / `SetClipboardData` reads and writes.
//!
//! Running clipboard ownership and `WM_CLIPBOARDUPDATE` on one Win32 thread
//! cuts one OS thread, eliminates duplicated `WNDCLASSEXW`/`GWLP_USERDATA`
//! unsafe plumbing, and keeps clipboard operations serialized with OS notices.

use std::collections::VecDeque;
use std::io;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::sync::oneshot;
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

use super::clipboard::{
    read_clipboard_snapshot, validate_clipboard_write, write_clipboard_text_with_owner,
    WriteOutcome,
};
use crate::traits::ClipboardSnapshot;
use crate::DesktopChangeWatch;

const WM_HOST_QUIT: u32 = WM_USER + 1;
const WM_HOST_REREGISTER: u32 = WM_USER + 2;
const WM_HOST_CLIPBOARD_OP: u32 = WM_USER + 3;

const HOST_CLASS_NAME: &str = "HandfastDesktopHostClass";
const REGISTER_ATTEMPTS: usize = 5;
const REGISTER_RETRY_DELAY: Duration = Duration::from_millis(50);

enum ClipboardRequest {
    Read {
        reply: oneshot::Sender<io::Result<ClipboardSnapshot>>,
    },
    Write {
        text: String,
        reply: oneshot::Sender<io::Result<WriteOutcome>>,
    },
}

struct HostWindowState {
    watch: DesktopChangeWatch,
    clipboard_registered: AtomicBool,
    queue: Arc<Mutex<VecDeque<ClipboardRequest>>>,
}

impl HostWindowState {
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
        if notify_on_success || (was_active && !registered) {
            self.watch.notify();
        }
    }
}

/// Thread-safe handle to the unified Win32 desktop message-loop thread.
#[derive(Clone)]
pub(super) struct Win32DesktopHost {
    watch: DesktopChangeWatch,
    hwnd: Arc<AtomicUsize>,
    queue: Arc<Mutex<VecDeque<ClipboardRequest>>>,
}

impl Win32DesktopHost {
    pub(super) fn is_alive(&self) -> bool {
        self.hwnd.load(Ordering::Acquire) != 0
    }

    pub(super) fn watch(&self) -> DesktopChangeWatch {
        self.watch.clone()
    }

    #[allow(unsafe_code)]
    fn submit(&self, req: ClipboardRequest) -> io::Result<()> {
        let mut guard = self
            .queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let raw_hwnd = self.hwnd.load(Ordering::Acquire);
        if raw_hwnd == 0 {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Win32 desktop host thread is not running",
            ));
        }
        guard.push_back(req);
        // SAFETY: `raw_hwnd` is a live top-level window owned by the host
        // thread; `PostMessageW` is thread-safe and holding `self.queue`
        // prevents concurrent enqueues from corrupting `pop_back()` on failure.
        if unsafe { PostMessageW(raw_hwnd as HWND, WM_HOST_CLIPBOARD_OP, 0, 0) } == 0 {
            let err = io::Error::last_os_error();
            let _ = guard.pop_back();
            return Err(err);
        }
        Ok(())
    }

    pub(super) async fn read_clipboard(&self) -> io::Result<ClipboardSnapshot> {
        let (tx, rx) = oneshot::channel();
        self.submit(ClipboardRequest::Read { reply: tx })?;
        rx.await.map_err(|_| {
            io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Win32 desktop host dropped clipboard read reply",
            )
        })?
    }

    pub(super) async fn write_clipboard(&self, text: String) -> io::Result<WriteOutcome> {
        validate_clipboard_write(&text)?;
        let (tx, rx) = oneshot::channel();
        self.submit(ClipboardRequest::Write { text, reply: tx })?;
        rx.await.map_err(|_| {
            io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Win32 desktop host dropped clipboard write reply",
            )
        })?
    }
}

/// Return the process-shared [`Win32DesktopHost`], reusing the live thread and
/// requesting clipboard hook re-registration if it became inactive.
pub(super) fn shared_host() -> io::Result<Win32DesktopHost> {
    static SHARED: Mutex<Option<Win32DesktopHost>> = Mutex::new(None);
    let mut guard = SHARED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(existing) = guard.as_ref() {
        if existing.is_alive() {
            if !existing.watch.is_active() {
                existing.watch.request_reregister();
            }
            return Ok(existing.clone());
        }
    }
    let (host, _join) = spawn_inner()?;
    *guard = Some(host.clone());
    Ok(host)
}

/// Owned test handle for verifying Win32 event delivery and clean teardown.
#[cfg(test)]
pub(super) struct OwnedWin32DesktopHost {
    host: Win32DesktopHost,
    thread: Option<JoinHandle<()>>,
}

#[cfg(test)]
impl OwnedWin32DesktopHost {
    pub(super) fn spawn() -> io::Result<Self> {
        let (host, thread) = spawn_inner()?;
        Ok(Self {
            host,
            thread: Some(thread),
        })
    }

    pub(super) fn watch(&self) -> DesktopChangeWatch {
        self.host.watch()
    }

    pub(super) fn is_alive(&self) -> bool {
        self.host.is_alive()
    }

    pub(super) async fn read_clipboard(&self) -> io::Result<ClipboardSnapshot> {
        self.host.read_clipboard().await
    }

    #[allow(unsafe_code)]
    pub(super) fn post_message(&self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
        let raw = self.host.hwnd.load(Ordering::Acquire);
        if raw == 0 {
            return false;
        }
        // SAFETY: `raw` is a live `HWND` owned by the host thread until
        // `shutdown()` clears it; `PostMessageW` is thread-safe.
        unsafe { PostMessageW(raw as HWND, msg, wparam, lparam) != 0 }
    }

    #[allow(unsafe_code)]
    pub(super) fn shutdown(&mut self) {
        let raw = self.host.hwnd.swap(0, Ordering::AcqRel);
        if raw != 0 {
            // SAFETY: `PostMessageW` wakes `GetMessageW` on the host thread so
            // it executes `DestroyWindow` -> `RemoveClipboardFormatListener` ->
            // `PostQuitMessage`.
            unsafe {
                let _ = PostMessageW(raw as HWND, WM_HOST_QUIT, 0, 0);
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
impl Drop for OwnedWin32DesktopHost {
    fn drop(&mut self) {
        self.shutdown();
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

fn spawn_inner() -> io::Result<(Win32DesktopHost, JoinHandle<()>)> {
    let watch = DesktopChangeWatch::with_active(false);
    let thread_watch = watch.clone();
    let hwnd_slot = Arc::new(AtomicUsize::new(0));
    let thread_hwnd = Arc::clone(&hwnd_slot);
    let queue = Arc::new(Mutex::new(VecDeque::new()));
    let thread_queue = Arc::clone(&queue);
    let (ready_tx, ready_rx) = mpsc::channel::<io::Result<usize>>();

    let handle = thread::Builder::new()
        .name("handfast-win32-desktop".to_string())
        .spawn(move || {
            run_host_thread(thread_watch, thread_hwnd, thread_queue, ready_tx);
        })?;

    match ready_rx.recv() {
        Ok(Ok(_raw_hwnd)) => {
            let reregister_hwnd = Arc::clone(&hwnd_slot);
            watch.set_reregister_callback(Arc::new(move || {
                let raw = reregister_hwnd.load(Ordering::Acquire);
                if raw != 0 {
                    #[allow(unsafe_code)]
                    // SAFETY: `raw` is a live `HWND` owned by the host thread
                    // until cleared on shutdown; `PostMessageW` is thread-safe.
                    unsafe {
                        let _ = PostMessageW(raw as HWND, WM_HOST_REREGISTER, 0, 0);
                    }
                }
            }));
            Ok((
                Win32DesktopHost {
                    watch,
                    hwnd: hwnd_slot,
                    queue,
                },
                handle,
            ))
        }
        Ok(Err(err)) => {
            let _ = handle.join();
            Err(err)
        }
        Err(_) => {
            let _ = handle.join();
            Err(io::Error::other(
                "win32 desktop host thread exited before initialization",
            ))
        }
    }
}

#[allow(unsafe_code)]
fn register_host_class(class_name_w: &[u16]) -> io::Result<()> {
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(host_wnd_proc),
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
fn run_host_thread(
    watch: DesktopChangeWatch,
    hwnd_slot: Arc<AtomicUsize>,
    queue: Arc<Mutex<VecDeque<ClipboardRequest>>>,
    ready_tx: mpsc::Sender<io::Result<usize>>,
) {
    let class_name_w = to_wide_nul(HOST_CLASS_NAME);
    if let Err(err) = register_host_class(&class_name_w) {
        let _ = ready_tx.send(Err(err));
        return;
    }

    let cleanup_queue = Arc::clone(&queue);
    let title_w = to_wide_nul("Handfast Desktop Host");
    let mut initial_state = Some(Box::new(HostWindowState {
        watch: watch.clone(),
        clipboard_registered: AtomicBool::new(false),
        queue,
    }));
    let init_slot_ptr: *mut Option<Box<HostWindowState>> = &mut initial_state;

    // Hidden top-level `WS_OVERLAPPED` window receives both `WM_CLIPBOARDUPDATE`
    // and broadcast `WM_POWERBROADCAST`, and serves as a valid non-NULL
    // clipboard owner `HWND`. Ownership transfers into `GWLP_USERDATA` in
    // `WM_NCCREATE` and is reclaimed exclusively in `WM_NCDESTROY`.
    // SAFETY: `class_name_w` and `title_w` are NUL-terminated UTF-16 strings;
    // `init_slot_ptr` lives on this thread's stack for `CreateWindowExW`.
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
    // Blocks in kernel space at 0% idle CPU.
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
    // Explicitly destroy `hwnd` if the loop exited abnormally so `WM_DESTROY`
    // and `WM_NCDESTROY` run and reclaim `Box<HostWindowState>`.
    // SAFETY: `hwnd` was created on this thread.
    unsafe {
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
    }
    // Drop any queued clipboard requests so waiting `oneshot::Receiver`s
    // unblock immediately instead of hanging forever after host shutdown.
    cleanup_queue
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clear();
    watch.set_active(false);
}

#[allow(unsafe_code)]
unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        // SAFETY: For `WM_NCCREATE`, `lparam` points to `CREATESTRUCTW`, whose
        // `lpCreateParams` is our stack `*mut Option<Box<HostWindowState>>`.
        let create = unsafe { &*(lparam as *const CREATESTRUCTW) };
        let slot = create.lpCreateParams as *mut Option<Box<HostWindowState>>;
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

    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut HostWindowState;
    if state_ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    if msg == WM_NCDESTROY {
        // SAFETY: `state_ptr` was installed by `Box::into_raw` in `WM_NCCREATE`
        // and `WM_NCDESTROY` is the final message delivered to `hwnd`.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(state_ptr));
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
    }

    // SAFETY: `state_ptr` is exclusively owned by `GWLP_USERDATA` on this
    // single Win32 thread until `WM_NCDESTROY`. Borrowing `&HostWindowState`
    // ensures re-entrant Win32 callbacks cannot alias `&mut`.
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
        WM_HOST_CLIPBOARD_OP => {
            loop {
                let next = {
                    let mut guard = state
                        .queue
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard.pop_front()
                };
                let Some(req) = next else {
                    break;
                };
                match req {
                    ClipboardRequest::Read { reply } => {
                        if reply.is_closed() {
                            continue;
                        }
                        let _ = reply.send(read_clipboard_snapshot(hwnd));
                    }
                    ClipboardRequest::Write { text, reply } => {
                        if reply.is_closed() {
                            continue;
                        }
                        let res = write_clipboard_text_with_owner(hwnd, &text).map(
                            |(seq_locked, seq_after)| WriteOutcome {
                                text,
                                seq_locked,
                                seq_after,
                            },
                        );
                        let _ = reply.send(res);
                    }
                }
            }
            0
        }
        WM_CLIPBOARDUPDATE => {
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
        WM_HOST_REREGISTER => {
            state.reregister_clipboard(hwnd, false);
            0
        }
        WM_HOST_QUIT => {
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
