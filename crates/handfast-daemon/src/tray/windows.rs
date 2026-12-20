//! Native Win32 system tray (`Shell_NotifyIconW`) and single-instance wakeup.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM, LRESULT, POINT,
    WAIT_OBJECT_0, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, SetEvent, WaitForMultipleObjects, INFINITE,
};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, GetWindowLongPtrW, PostMessageW, PostQuitMessage,
    RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow, SetWindowLongPtrW,
    TrackPopupMenu, TranslateMessage, UnregisterClassW, CREATESTRUCTW, GWLP_USERDATA, HICON, HMENU,
    MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_APP, WM_CONTEXTMENU, WM_DESTROY,
    WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NCCREATE, WM_NCDESTROY, WM_NULL, WM_RBUTTONUP, WNDCLASSEXW,
    WS_OVERLAPPED,
};

use super::{format_tooltip, MenuEntry, MenuModel, TrayEvent, TraySnapshot};
use crate::icon::{render_tray_icon, OwnedHicon, TrayIconState, TRAY_ICON_SIZE};

const TRAY_ICON_ID: u32 = 1;
const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
const WM_TRAY_UPDATE: u32 = WM_APP + 2;
const WM_TRAY_QUIT: u32 = WM_APP + 3;

static CLASS_COUNTER: AtomicU64 = AtomicU64::new(1);

pub(super) struct WindowsTray {
    hwnd: Arc<AtomicUsize>,
    pending_snapshot: Arc<Mutex<Option<TraySnapshot>>>,
    last_sent: Mutex<TraySnapshot>,
    thread: Option<JoinHandle<()>>,
}

struct TrayIcons {
    connected: OwnedHicon,
    idle: OwnedHicon,
    attention: OwnedHicon,
    stopped: OwnedHicon,
}

impl TrayIcons {
    fn build() -> io::Result<Self> {
        Ok(Self {
            connected: OwnedHicon::from_rgba(&render_tray_icon(
                TRAY_ICON_SIZE,
                TrayIconState::Connected,
            ))?,
            idle: OwnedHicon::from_rgba(&render_tray_icon(TRAY_ICON_SIZE, TrayIconState::Idle))?,
            attention: OwnedHicon::from_rgba(&render_tray_icon(
                TRAY_ICON_SIZE,
                TrayIconState::Attention,
            ))?,
            stopped: OwnedHicon::from_rgba(&render_tray_icon(
                TRAY_ICON_SIZE,
                TrayIconState::Stopped,
            ))?,
        })
    }

    fn for_state(&self, state: TrayIconState) -> HICON {
        match state {
            TrayIconState::Connected => self.connected.as_raw(),
            TrayIconState::Idle => self.idle.as_raw(),
            TrayIconState::Attention => self.attention.as_raw(),
            TrayIconState::Stopped => self.stopped.as_raw(),
        }
    }
}

struct WindowState {
    snapshot: TraySnapshot,
    pending_snapshot: Arc<Mutex<Option<TraySnapshot>>>,
    icons: TrayIcons,
    event_tx: mpsc::Sender<TrayEvent>,
    on_wake: Arc<dyn Fn() + Send + Sync>,
    taskbar_created_msg: u32,
    icon_added: bool,
    last_icon_state: TrayIconState,
    last_tooltip: String,
}

impl WindowState {
    fn emit(&self, event: TrayEvent) {
        let _ = self.event_tx.send(event);
        (self.on_wake)();
    }

    fn build_nid(&self, hwnd: HWND, tip: &str) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_CALLBACK,
            hIcon: self.icons.for_state(self.snapshot.icon_state),
            ..NOTIFYICONDATAW::default()
        };
        write_utf16_fixed(tip, &mut nid.szTip);
        nid
    }

    #[allow(unsafe_code)]
    fn add_icon(&mut self, hwnd: HWND) {
        let tip = format_tooltip(&self.snapshot);
        let nid = self.build_nid(hwnd, &tip);
        // SAFETY: `nid` has `cbSize` set and references a live `HWND` and valid
        // `HICON` owned by `self.icons`.
        if unsafe { Shell_NotifyIconW(NIM_ADD, &nid) } != 0 {
            self.icon_added = true;
            self.last_icon_state = self.snapshot.icon_state;
            self.last_tooltip = tip;
        }
    }

    #[allow(unsafe_code)]
    fn modify_icon_if_visual_changed(&mut self, hwnd: HWND) {
        let tip = format_tooltip(&self.snapshot);
        if self.icon_added
            && self.snapshot.icon_state == self.last_icon_state
            && tip == self.last_tooltip
        {
            return;
        }
        let nid = self.build_nid(hwnd, &tip);
        if self.icon_added {
            // SAFETY: `nid` is initialized with valid `HWND` and `HICON`.
            if unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) } == 0 {
                // Explorer may have restarted; attempt to re-add.
                self.add_icon(hwnd);
            } else {
                self.last_icon_state = self.snapshot.icon_state;
                self.last_tooltip = tip;
            }
        } else {
            self.add_icon(hwnd);
        }
    }

    #[allow(unsafe_code)]
    fn remove_icon(&mut self, hwnd: HWND) {
        if !self.icon_added {
            return;
        }
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            ..NOTIFYICONDATAW::default()
        };
        // SAFETY: `nid` identifies the tray icon previously added for `hwnd`.
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        self.icon_added = false;
    }

    #[allow(unsafe_code)]
    fn show_context_menu(&self, hwnd: HWND) {
        let model = MenuModel::from_snapshot(&self.snapshot);
        let Some(menu) = build_hmenu(&model.entries) else {
            return;
        };

        let mut pt = POINT { x: 0, y: 0 };
        // SAFETY: `pt` is a valid out-pointer; `SetForegroundWindow`,
        // `TrackPopupMenu`, `DestroyMenu`, and `PostMessageW(..., WM_NULL)` follow
        // the documented Win32 taskbar notification icon popup menu idiom so the
        // menu dismisses properly when clicking outside.
        let cmd = unsafe {
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(hwnd);
            let selected = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                0,
                hwnd,
                null(),
            );
            let _ = DestroyMenu(menu);
            let _ = PostMessageW(hwnd, WM_NULL, 0, 0);
            selected
        };

        if cmd > 0 {
            if let Some(event) = model.event_for_id(cmd as u32) {
                self.emit(event);
            }
        }
    }
}

impl WindowsTray {
    pub(super) fn spawn(
        initial: TraySnapshot,
        event_tx: mpsc::Sender<TrayEvent>,
        on_wake: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<Self> {
        let icons = TrayIcons::build()?;
        let hwnd_slot = Arc::new(AtomicUsize::new(0));
        let pending_snapshot = Arc::new(Mutex::new(None));
        let last_sent = Mutex::new(initial.clone());

        let (ready_tx, ready_rx) = mpsc::channel::<io::Result<usize>>();
        let thread_hwnd = Arc::clone(&hwnd_slot);
        let thread_pending = Arc::clone(&pending_snapshot);

        let handle = thread::Builder::new()
            .name("handfast-tray".to_string())
            .spawn(move || {
                run_tray_thread(
                    initial,
                    icons,
                    event_tx,
                    on_wake,
                    thread_pending,
                    thread_hwnd,
                    ready_tx,
                );
            })?;

        match ready_rx.recv() {
            Ok(Ok(_raw_hwnd)) => Ok(Self {
                hwnd: hwnd_slot,
                pending_snapshot,
                last_sent,
                thread: Some(handle),
            }),
            Ok(Err(err)) => {
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = handle.join();
                Err(io::Error::other("tray thread exited before initialization"))
            }
        }
    }

    #[allow(unsafe_code)]
    pub(super) fn update(&self, snapshot: TraySnapshot) {
        if let Ok(mut last) = self.last_sent.lock() {
            if *last == snapshot {
                return;
            }
            *last = snapshot.clone();
        }
        if let Ok(mut guard) = self.pending_snapshot.lock() {
            *guard = Some(snapshot);
        }
        let raw = self.hwnd.load(Ordering::Acquire);
        if raw != 0 {
            let hwnd = raw as HWND;
            // SAFETY: `PostMessageW` is thread-safe; if the window is already
            // closing, Win32 cleanly returns 0 without UB.
            unsafe {
                let _ = PostMessageW(hwnd, WM_TRAY_UPDATE, 0, 0);
            }
        }
    }

    #[allow(unsafe_code)]
    pub(super) fn shutdown(&mut self) {
        let raw = self.hwnd.swap(0, Ordering::AcqRel);
        if raw != 0 {
            let hwnd = raw as HWND;
            // SAFETY: `PostMessageW` wakes the tray thread's `GetMessageW` loop
            // so it executes `DestroyWindow` -> `NIM_DELETE` -> `PostQuitMessage`.
            unsafe {
                let _ = PostMessageW(hwnd, WM_TRAY_QUIT, 0, 0);
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[allow(unsafe_code)]
fn run_tray_thread(
    initial: TraySnapshot,
    icons: TrayIcons,
    event_tx: mpsc::Sender<TrayEvent>,
    on_wake: Arc<dyn Fn() + Send + Sync>,
    pending_snapshot: Arc<Mutex<Option<TraySnapshot>>>,
    hwnd_slot: Arc<AtomicUsize>,
    ready_tx: mpsc::Sender<io::Result<usize>>,
) {
    let class_id = CLASS_COUNTER.fetch_add(1, Ordering::Relaxed);
    let class_name_w = to_wide_nul(&format!("HandfastTrayWindowClass_{class_id}"));
    let title_w = to_wide_nul("Handfast Tray");
    let taskbar_msg_w = to_wide_nul("TaskbarCreated");

    // SAFETY: `GetModuleHandleW(null())` returns the current executable's
    // `HMODULE`; `RegisterWindowMessageW` takes a valid NUL-terminated string.
    let (hinstance, taskbar_created_msg) = unsafe {
        (
            GetModuleHandleW(null()),
            RegisterWindowMessageW(taskbar_msg_w.as_ptr()),
        )
    };

    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(tray_wnd_proc),
        hInstance: hinstance,
        lpszClassName: class_name_w.as_ptr(),
        ..WNDCLASSEXW::default()
    };

    // SAFETY: `wc` is initialized with valid pointers lasting for this thread.
    if unsafe { RegisterClassExW(&wc) } == 0 {
        let _ = ready_tx.send(Err(io::Error::last_os_error()));
        return;
    }

    let initial_icon_state = initial.icon_state;
    let mut state = Box::new(WindowState {
        snapshot: initial,
        pending_snapshot,
        icons,
        event_tx,
        on_wake,
        taskbar_created_msg,
        icon_added: false,
        last_icon_state: initial_icon_state,
        last_tooltip: String::new(),
    });
    let state_ptr: *mut WindowState = &mut *state;

    // SAFETY: `CreateWindowExW` passes `state_ptr` via `lpParam`; `state` stays
    // pinned on the heap for the entire lifetime of the window until after the
    // message loop terminates (`WM_NCDESTROY` clears `GWLP_USERDATA`).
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
            hinstance,
            state_ptr.cast(),
        )
    };
    if hwnd.is_null() {
        let err = io::Error::last_os_error();
        // SAFETY: `class_name_w` was registered above with `hinstance`.
        unsafe {
            UnregisterClassW(class_name_w.as_ptr(), hinstance);
        }
        let _ = ready_tx.send(Err(err));
        return;
    }

    state.add_icon(hwnd);
    hwnd_slot.store(hwnd as usize, Ordering::Release);
    let _ = ready_tx.send(Ok(hwnd as usize));

    let mut msg = MSG::default();
    // SAFETY: Standard Win32 thread message loop for `hwnd`.
    unsafe {
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Defensive cleanup in case the loop exited without `WM_DESTROY`.
    state.remove_icon(hwnd);
    hwnd_slot.store(0, Ordering::Release);

    // SAFETY: No windows of this class remain after `DestroyWindow` / loop exit.
    unsafe {
        UnregisterClassW(class_name_w.as_ptr(), hinstance);
    }
    drop(state);
}

#[allow(unsafe_code)]
unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let create = lparam as *const CREATESTRUCTW;
        if let Some(cs) = unsafe { create.as_ref() } {
            // SAFETY: `lpCreateParams` is the `Box<WindowState>` pointer passed
            // to `CreateWindowExW`, valid until `WM_NCDESTROY`.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            }
        }
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowState;
    if state_ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // SAFETY: `state_ptr` is non-null, properly aligned, and only accessed on
    // this single Win32 message-loop thread until `WM_NCDESTROY` clears it.
    let state = unsafe { &mut *state_ptr };

    if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
        state.icon_added = false;
        state.add_icon(hwnd);
        return 0;
    }

    match msg {
        WM_TRAY_CALLBACK => {
            let mouse_msg = (lparam as u32) & 0xFFFF;
            match mouse_msg {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                    state.emit(TrayEvent::ToggleWindow);
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    state.show_context_menu(hwnd);
                }
                _ => {}
            }
            0
        }
        WM_TRAY_UPDATE => {
            let latest = state
                .pending_snapshot
                .lock()
                .ok()
                .and_then(|mut guard| guard.take());
            if let Some(snapshot) = latest {
                state.snapshot = snapshot;
                state.modify_icon_if_visual_changed(hwnd);
            }
            0
        }
        WM_TRAY_QUIT => {
            // SAFETY: `hwnd` belongs to this thread.
            unsafe {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            state.remove_icon(hwnd);
            // SAFETY: Ends the `GetMessageW` loop on this tray thread.
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        WM_NCDESTROY => {
            // SAFETY: Detach `WindowState` pointer before `run_tray_thread` drops it.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

#[allow(unsafe_code)]
fn build_hmenu(entries: &[MenuEntry]) -> Option<HMENU> {
    // SAFETY: `CreatePopupMenu` returns a fresh `HMENU` owned by the caller.
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return None;
    }

    for entry in entries {
        match entry {
            MenuEntry::Separator => {
                // SAFETY: `menu` is a valid `HMENU`.
                unsafe {
                    AppendMenuW(menu, MF_SEPARATOR, 0, null());
                }
            }
            MenuEntry::Action {
                id, label, enabled, ..
            } => {
                let flags = if *enabled {
                    MF_STRING
                } else {
                    MF_STRING | MF_GRAYED
                };
                let label_w = to_wide_nul(label);
                // SAFETY: `menu` is valid and `label_w` is NUL-terminated UTF-16.
                unsafe {
                    AppendMenuW(menu, flags, *id as usize, label_w.as_ptr());
                }
            }
            MenuEntry::Submenu { label, items } => {
                if let Some(sub) = build_hmenu(items) {
                    let label_w = to_wide_nul(label);
                    // SAFETY: `AppendMenuW` with `MF_POPUP` transfers ownership
                    // of `sub` to `menu` on success; on failure we destroy `sub`.
                    let added =
                        unsafe { AppendMenuW(menu, MF_POPUP, sub as usize, label_w.as_ptr()) };
                    if added == 0 {
                        unsafe {
                            DestroyMenu(sub);
                        }
                    }
                }
            }
        }
    }

    Some(menu)
}

fn to_wide_nul(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn write_utf16_fixed(s: &str, buf: &mut [u16]) {
    buf.fill(0);
    if buf.is_empty() {
        return;
    }
    let max = buf.len() - 1;
    for (dst, unit) in buf.iter_mut().take(max).zip(s.encode_utf16()) {
        *dst = unit;
    }
}

// ---------------------------------------------------------------------------
// Single-instance guard (named mutex + named auto-reset wake event)
// ---------------------------------------------------------------------------

struct RawHandle(usize);

impl RawHandle {
    fn from_handle(h: HANDLE) -> Self {
        Self(h as usize)
    }

    fn as_handle(&self) -> HANDLE {
        self.0 as HANDLE
    }
}

pub(super) struct WindowsSingleInstance {
    mutex: RawHandle,
    wake_event: RawHandle,
    stop_event: RawHandle,
    listener: Mutex<Option<JoinHandle<()>>>,
}

impl WindowsSingleInstance {
    #[allow(unsafe_code)]
    pub(super) fn acquire_or_signal(key: &str) -> io::Result<Option<Self>> {
        let mutex_name = to_wide_nul(&format!("Local\\HandfastGuiMutex-{key}"));
        let wake_name = to_wide_nul(&format!("Local\\HandfastGuiWake-{key}"));

        // Create (or open) the named auto-reset wake event BEFORE acquiring the
        // mutex so a concurrent secondary launch that observes
        // `ERROR_ALREADY_EXISTS` is guaranteed to have a live event to signal.
        // SAFETY: `wake_name` is NUL-terminated UTF-16; returned `HANDLE` is
        // checked and closed on all exit paths.
        let wake_event = unsafe { CreateEventW(null(), 0, 0, wake_name.as_ptr()) };
        if wake_event.is_null() {
            return Err(io::Error::last_os_error());
        }

        // SAFETY: `mutex_name` is NUL-terminated UTF-16. Returned `HANDLE` is
        // checked and closed on error or when an existing instance owns it.
        let mutex = unsafe { CreateMutexW(null(), 0, mutex_name.as_ptr()) };
        if mutex.is_null() {
            let err = io::Error::last_os_error();
            unsafe {
                CloseHandle(wake_event);
            }
            return Err(err);
        }
        // SAFETY: `GetLastError()` immediately after `CreateMutexW` reports
        // `ERROR_ALREADY_EXISTS` if another instance already created the mutex.
        let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if already_exists {
            // SAFETY: Signal the running primary instance via `wake_event` and
            // close both handles owned by this secondary process.
            unsafe {
                let _ = SetEvent(wake_event);
                CloseHandle(wake_event);
                CloseHandle(mutex);
            }
            return Ok(None);
        }

        // SAFETY: Unnamed manual-reset stop event for clean listener shutdown.
        let stop_event = unsafe { CreateEventW(null(), 1, 0, null()) };
        if stop_event.is_null() {
            let err = io::Error::last_os_error();
            unsafe {
                CloseHandle(wake_event);
                CloseHandle(mutex);
            }
            return Err(err);
        }

        Ok(Some(Self {
            mutex: RawHandle::from_handle(mutex),
            wake_event: RawHandle::from_handle(wake_event),
            stop_event: RawHandle::from_handle(stop_event),
            listener: Mutex::new(None),
        }))
    }

    #[allow(unsafe_code)]
    pub(super) fn spawn_wake_listener(
        &self,
        tx: mpsc::Sender<TrayEvent>,
        on_wake: Arc<dyn Fn() + Send + Sync>,
    ) -> io::Result<()> {
        let mut slot = self
            .listener
            .lock()
            .map_err(|_| io::Error::other("single-instance listener lock poisoned"))?;
        if slot.is_some() {
            return Ok(());
        }

        let stop_raw = self.stop_event.0;
        let wake_raw = self.wake_event.0;

        let handle = thread::Builder::new()
            .name("handfast-gui-wake".to_string())
            .spawn(move || {
                let handles: [HANDLE; 2] = [stop_raw as HANDLE, wake_raw as HANDLE];
                loop {
                    // SAFETY: Both handles remain valid until `Drop` sets
                    // `stop_event` and joins this thread before closing handles.
                    let res = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                    if res == WAIT_OBJECT_0 {
                        break;
                    }
                    if res == WAIT_OBJECT_0 + 1 {
                        if tx.send(TrayEvent::ShowWindow).is_err() {
                            break;
                        }
                        (on_wake)();
                    } else {
                        break;
                    }
                }
            })?;

        *slot = Some(handle);
        Ok(())
    }
}

impl Drop for WindowsSingleInstance {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: Signal `stop_event`, join listener thread, then close all
        // three kernel handles owned exclusively by `self`.
        unsafe {
            let _ = SetEvent(self.stop_event.as_handle());
        }
        if let Ok(mut slot) = self.listener.lock() {
            if let Some(handle) = slot.take() {
                let _ = handle.join();
            }
        }
        unsafe {
            CloseHandle(self.stop_event.as_handle());
            CloseHandle(self.wake_event.as_handle());
            CloseHandle(self.mutex.as_handle());
        }
    }
}
