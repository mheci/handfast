//! C-ABI JSON-RPC bridge for the native Windows WinUI 3 desktop client.
//!
//! Exports [`handfast_ffi_call`] and [`handfast_ffi_free`] from
//! `handfast_daemon.dll` so `Handfast.WinUI.exe` reuses 100% of our audited
//! Rust control-plane client ([`ControlClient`]), `gui.toml` preferences
//! ([`GuiPrefs`]), bounded `handfast.log` tailer ([`read_log_tail`]), background
//! autostart/firewall manager ([`Service`]), SHA-256 + Authenticode updater
//! ([`Updater`]),procedural `.ico` encoder, and Win32 system tray /
//! single-instance wakeup ([`TrayHandle`], [`GuiSingleInstance`]).
//!
//! Safety invariants:
//! - Panics are caught at the C-ABI boundary via [`std::panic::catch_unwind`]
//!   and converted into `{ "ok": false, "error": "..." }` JSON envelopes.
//! - Response buffers are allocated as `Box<[u8]>` inside Rust and freed
//!   exclusively by [`handfast_ffi_free`], avoiding any cross-DLL CRT heap
//!   mismatch under `+crt-static`.
//! - [`handfast_ffi_free`] volatile-zeroizes every response buffer before
//!   deallocation so ephemeral `SftpCredentials` bytes never linger in heap
//!   pages.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use handfast_proto::DeviceId;
use handfast_runtime::{PluginAction, SftpCredentials};
use serde::{Deserialize, Serialize};

use handfast_daemon::control::{GuiSnapshot, SaveConfigRequest};
use handfast_daemon::default_data_dir;
use handfast_daemon::doctor::{run_doctor, DoctorReport};
use handfast_daemon::log_tail::{read_log_tail, LogEntryLevel, MAX_TAIL_BYTES, MAX_TAIL_LINES};
use handfast_daemon::prefs::GuiPrefs;
use handfast_daemon::service::{
    default_log_path, firewall_instructions, firewall_rules_present, Service, SystemCommands,
};
use handfast_daemon::studio_client::{IncrementalSnapshotOutcome, SnapshotOutcome, StudioClient};
use handfast_daemon::tray::{
    drain_send_to_paths, enqueue_send_to_paths, GuiSingleInstance, SingleInstanceStatus, TrayEvent,
    TrayHandle, TraySnapshot,
};
use handfast_daemon::update::{Authenticode, GitHub, Updater};

/// Maximum accepted C-ABI bridge JSON request size (`4 MiB`).
const MAX_FFI_REQUEST_BYTES: usize = 4 * 1024 * 1024;

/// Run the full Handfast CLI & daemon entrypoint in-process from the unified
/// Windows `Handfast.exe` executable.
///
/// Called directly by `Program.Main` before WinRT/WinUI initialization whenever
/// CLI or daemon arguments (such as `daemon`, `status`, `doctor`, `service`,
/// `update`, `share`, `pair`, `--version`, or `--help`) are passed, merging the
/// GUI, daemon, and CLI under one single Windows executable and one Windows
/// Defender Firewall identity.
#[no_mangle]
#[allow(unsafe_code)]
pub extern "C" fn handfast_cli_main() -> i32 {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        handfast_daemon::cli::run_cli_exit_code(true)
    })) {
        Ok(code) => code,
        Err(_) => {
            eprintln!("handfast: internal panic caught at handfast_cli_main boundary");
            1
        }
    }
}

/// Execute a UTF-8 JSON bridge request (`req_ptr..req_ptr + req_len`) and
/// return a Rust-allocated UTF-8 JSON response buffer of length `*out_len`.
///
/// # Safety
///
/// - When `req_len > 0`, `req_ptr` must reference `req_len` readable bytes.
/// - `out_len` must be a valid writable pointer to a `usize`.
/// - Any non-null pointer returned MUST be released by passing it with
///   `*out_len` to [`handfast_ffi_free`].
#[no_mangle]
#[allow(unsafe_code)]
pub unsafe extern "C" fn handfast_ffi_call(
    req_ptr: *const u8,
    req_len: usize,
    out_len: *mut usize,
) -> *mut u8 {
    if out_len.is_null() {
        return std::ptr::null_mut();
    }
    // SAFETY: Checked `out_len` is non-null above.
    unsafe {
        *out_len = 0;
    }

    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if req_len > MAX_FFI_REQUEST_BYTES {
            return serialize_error("bridge request exceeds 4 MiB limit");
        }
        if req_len > 0 && req_ptr.is_null() {
            return serialize_error("null request pointer with non-zero length");
        }
        // SAFETY: When `req_len == 0`, use `&[]` without dereferencing `req_ptr`;
        // otherwise `req_ptr` is non-null and valid for `req_len` bytes per contract.
        let req_bytes: &[u8] = if req_len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(req_ptr, req_len) }
        };
        bridge_call_json(req_bytes)
    }));

    let bytes = match outcome {
        Ok(resp) => resp,
        Err(_) => serialize_error("internal panic caught at handfast_ffi_call boundary"),
    };

    into_ffi_buffer(bytes, out_len)
}

/// Volatile-zeroize and release a buffer previously returned by [`handfast_ffi_call`].
///
/// # Safety
///
/// `ptr` and `len` must either be `(null, _)` / `(_, 0)` or match a single
/// live allocation returned by [`handfast_ffi_call`] that has not yet been freed.
#[no_mangle]
#[allow(unsafe_code)]
pub unsafe extern "C" fn handfast_ffi_free(ptr: *mut u8, len: usize) {
    if ptr.is_null() || len == 0 {
        return;
    }
    // SAFETY: Volatile-zeroize before deallocating so any serialized secret
    // (such as on-demand SFTP credentials) is scrubbed from memory. Word-wide
    // `write_volatile` on the aligned interior keeps full scrubbing at 8x fewer
    // loop iterations on 64-bit hosts.
    let mut cursor = ptr;
    let mut remaining = len;
    let word_size = std::mem::size_of::<usize>();
    let prefix = cursor.align_offset(word_size).min(remaining);
    for offset in 0..prefix {
        unsafe {
            std::ptr::write_volatile(cursor.add(offset), 0u8);
        }
    }
    unsafe {
        cursor = cursor.add(prefix);
    }
    remaining -= prefix;

    let words = remaining / word_size;
    let word_ptr = cursor.cast::<usize>();
    for idx in 0..words {
        unsafe {
            std::ptr::write_volatile(word_ptr.add(idx), 0usize);
        }
    }
    let word_bytes = words * word_size;
    unsafe {
        cursor = cursor.add(word_bytes);
    }
    remaining -= word_bytes;

    for offset in 0..remaining {
        unsafe {
            std::ptr::write_volatile(cursor.add(offset), 0u8);
        }
    }
    // SAFETY: Reconstructs the exact `Box<[u8]>` produced by `into_ffi_buffer`.
    unsafe {
        let slice_ptr = std::ptr::slice_from_raw_parts_mut(ptr, len);
        drop(Box::from_raw(slice_ptr));
    }
}

#[allow(unsafe_code)]
fn into_ffi_buffer(bytes: Vec<u8>, out_len: *mut usize) -> *mut u8 {
    let boxed: Box<[u8]> = if bytes.is_empty() {
        b"{\"ok\":false,\"error\":\"empty bridge response\"}"
            .to_vec()
            .into_boxed_slice()
    } else {
        bytes.into_boxed_slice()
    };
    let len = boxed.len();
    let raw = Box::into_raw(boxed) as *mut u8;
    // SAFETY: Caller verified `out_len` is non-null.
    unsafe {
        *out_len = len;
    }
    raw
}

// ---------------------------------------------------------------------------
// JSON Request / Response Schema
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct DataDirHeader {
    #[serde(default)]
    data_dir: Option<PathBuf>,
}

/// Tagged bridge operation dispatched from `Handfast.WinUI.exe` (or Rust tests).
#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum BridgeOp {
    /// Poll enriched [`handfast_daemon::control::GuiSnapshot`] (with automatic fallback to legacy `Status`).
    GuiSnapshot,
    /// Poll [`handfast_daemon::control::GuiSnapshot`] only when the daemon's state revision has advanced
    /// past `since_revision`, returning a tiny unchanged envelope on idle ticks.
    GuiSnapshotIfChanged {
        /// Last revision observed by the GUI (`None` or `Some(0)` forces a full snapshot).
        #[serde(default)]
        since_revision: Option<u64>,
    },
    /// Start the local daemon (via installed autostart service or detached portable spawn).
    StartDaemon,
    /// Gracefully stop the running daemon.
    StopDaemon,
    /// Stop the running daemon and immediately start a fresh instance.
    RestartDaemon,
    /// Send an outbound protocol v8 pairing request and return the 8-char SAS key.
    PairRequest {
        /// Target connected unpaired device ID.
        device_id: String,
    },
    /// Accept or reject an incoming pairing prompt.
    PairingDecision {
        /// Peer device ID.
        device_id: String,
        /// `true` to accept and pin certificate, `false` to reject.
        accept: bool,
        /// Observed 64-hex SHA-256 certificate fingerprint.
        fingerprint: String,
    },
    /// Unpair a paired device or cancel an open pairing prompt.
    Unpair {
        /// Target device ID.
        device_id: String,
    },
    /// Dispatch a typed [`PluginAction`] to a connected paired device.
    PluginAction {
        /// Target device ID.
        device_id: String,
        /// Typed action payload.
        action: PluginAction,
    },
    /// Stream a local file to a connected paired device (`300s` timeout).
    ShareFile {
        /// Target device ID.
        device_id: String,
        /// Local file path.
        path: PathBuf,
    },
    /// Cancel an active or queued inbound or outbound file transfer.
    CancelTransfer {
        /// Target connected paired device ID.
        device_id: String,
        /// Transfer identifier reported in `TransferSummary.transfer_id`.
        transfer_id: u64,
    },
    /// Run local environment and daemon diagnostics (zero secrets or PII).
    RunDoctor {
        /// Compact `state.db` in place when the daemon is stopped (`false` default).
        #[serde(default)]
        compact_store: bool,
    },
    /// Set or clear (`None`) a global default plugin inclusion override.
    SetGlobalPluginEnabled {
        /// Canonical plugin name.
        plugin: String,
        /// `Some(true)`, `Some(false)`, or `None` to reset to host default.
        #[serde(default)]
        enabled: Option<bool>,
    },
    /// Set or clear (`None`) a per-device plugin inclusion override.
    SetDevicePluginEnabled {
        /// Target paired device ID.
        device_id: String,
        /// Canonical plugin name.
        plugin: String,
        /// `Some(true)`, `Some(false)`, or `None` to inherit global default.
        #[serde(default)]
        enabled: Option<bool>,
    },
    /// Atomically validate and persist `plugins.toml` + `state.db` settings.
    SaveConfig {
        /// Configuration payload.
        config: SaveConfigRequest,
    },
    /// Fetch on-demand ephemeral SFTP session credentials for an active device.
    GetSftpCredentials {
        /// Target connected device ID.
        device_id: String,
    },
    /// Load `<data_dir>/gui.toml` preferences (falling back to defaults if absent/corrupt).
    LoadGuiPrefs,
    /// Atomically save `<data_dir>/gui.toml` preferences.
    SaveGuiPrefs {
        /// Preferences payload.
        prefs: GuiPrefs,
    },
    /// Read the bounded trailing window of `<data_dir>/handfast.log`.
    ReadLogTail {
        /// Maximum trailing bytes to inspect (`65536` default).
        #[serde(default)]
        max_bytes: Option<u64>,
        /// Maximum trailing lines to return (`400` default).
        #[serde(default)]
        max_lines: Option<usize>,
    },
    /// Query logon autostart installation, daemon state, and firewall rule presence.
    QueryService,
    /// Install and start the per-user logon autostart task/unit.
    InstallService,
    /// Uninstall the per-user logon autostart task/unit.
    UninstallService,
    /// Check GitHub Releases for a newer Handfast version.
    CheckUpdates,
    /// Download, verify (SHA-256 + Authenticode), and install the latest release.
    ApplyUpdate,
    /// Acquire the per-`data_dir` single-instance GUI lock, or signal the primary window
    /// (optionally handing off Windows Explorer "Send to" file paths).
    SingleInstanceAcquire {
        /// Optional file/folder paths from `--send-to` to hand off to an active primary instance.
        #[serde(default)]
        send_to_paths: Vec<PathBuf>,
    },
    /// Start the native Win32 system tray icon and popup menu thread.
    TrayStart {
        /// Initial tray state snapshot.
        snapshot: TraySnapshot,
    },
    /// Push an updated [`TraySnapshot`] to the active system tray thread.
    TrayUpdate {
        /// Updated tray state snapshot.
        snapshot: TraySnapshot,
    },
    /// Drain all queued system-tray and single-instance wakeup events without blocking.
    TrayDrainEvents,
    /// Block efficiently on a condition variable until tray or single-instance
    /// events arrive, the tray shuts down, or `timeout_ms` (default `30_000`) elapses.
    TrayWaitEvents {
        /// Maximum time in milliseconds to wait (`30_000` default, clamped to `1..=300_000`).
        #[serde(default)]
        timeout_ms: Option<u64>,
    },
    /// Shut down the system-tray thread and remove the notification-area icon (`NIM_DELETE`).
    TrayShutdown,
}

#[derive(Debug, Serialize)]
struct OkEnvelope<'a, T: Serialize> {
    ok: bool,
    data: &'a T,
}

#[derive(Debug, Serialize)]
struct ErrEnvelope<'a> {
    ok: bool,
    error: &'a str,
}

#[derive(Debug, Serialize)]
struct GuiSnapshotResp {
    daemon_state: &'static str,
    error: Option<String>,
    snapshot: Option<GuiSnapshot>,
    legacy_fallback: bool,
}

#[derive(Debug, Serialize)]
struct GuiSnapshotIfChangedResp {
    daemon_state: &'static str,
    error: Option<String>,
    revision: u64,
    uptime_secs: u64,
    changed: bool,
    snapshot: Option<GuiSnapshot>,
    legacy_fallback: bool,
}

#[derive(Debug, Serialize)]
struct StartedResp {
    started: bool,
}

#[derive(Debug, Serialize)]
struct StoppedResp {
    stopped: bool,
}

#[derive(Debug, Serialize)]
struct RestartedResp {
    restarted: bool,
}

#[derive(Debug, Serialize)]
struct VerificationKeyResp {
    verification_key: String,
}

#[derive(Debug, Serialize)]
struct DecidedResp {
    decided: bool,
}

#[derive(Debug, Serialize)]
struct UnpairedResp {
    unpaired: bool,
}

#[derive(Debug, Serialize)]
struct DispatchedResp {
    dispatched: bool,
}

#[derive(Debug, Serialize)]
struct BytesU64Resp {
    bytes: u64,
}

#[derive(Debug, Serialize)]
struct UpdatedResp {
    updated: bool,
}

#[derive(Debug, Serialize)]
struct RestartRequiredResp {
    restart_required: bool,
}

#[derive(Debug, Serialize)]
struct CancelledResp {
    cancelled: bool,
}

#[derive(Debug, Serialize)]
struct CredentialsResp {
    credentials: Option<SftpCredentials>,
}

#[derive(Debug, Serialize)]
struct LoadGuiPrefsResp {
    prefs: GuiPrefs,
    warning: Option<String>,
}

#[derive(Debug, Serialize)]
struct SavedResp {
    saved: bool,
}

#[derive(Debug, Serialize)]
struct LogTailResp {
    exists: bool,
    file_size: u64,
    file_len: u64,
    path: String,
    truncated: bool,
    truncated_bytes: bool,
    truncated_lines: bool,
    entries: Vec<FfiLogEntry>,
    read_error: Option<String>,
}

#[derive(Debug, Serialize)]
struct QueryServiceResp {
    installed: bool,
    running: bool,
    pid: Option<u32>,
    uptime_secs: Option<u64>,
    summary: String,
    firewall_ok: Option<bool>,
    firewall_commands: String,
}

#[derive(Debug, Serialize)]
struct NotesResp {
    notes: Vec<String>,
}

#[derive(Debug, Serialize)]
struct RemovedResp {
    removed: bool,
}

#[derive(Debug, Serialize)]
struct CheckUpdatesResp {
    current: String,
    latest: String,
    asset: String,
    update_available: bool,
    summary: String,
}

#[derive(Debug, Serialize)]
struct ApplyUpdateResp {
    version: String,
    asset: String,
    restarted: bool,
    summary: String,
}

#[derive(Debug, Serialize)]
struct PrimaryResp {
    is_primary: bool,
}

#[derive(Debug, Serialize)]
struct SupportedResp {
    supported: bool,
}

#[derive(Debug, Serialize)]
struct TrayEventsResp {
    events: Vec<TrayEvent>,
}

#[derive(Debug, Serialize)]
struct TrayWaitResp {
    events: Vec<TrayEvent>,
    shutdown: bool,
}

#[derive(Debug, Serialize)]
struct FfiLogEntry {
    timestamp: String,
    level: &'static str,
    target: String,
    message: String,
    raw: String,
}

/// Safe Rust entrypoint underlying [`handfast_ffi_call`].
///
/// Accepts raw UTF-8 JSON bytes and always returns a valid UTF-8 JSON object:
/// `{ "ok": true, "data": { ... } }` or `{ "ok": false, "error": "..." }`.
#[must_use]
pub fn bridge_call_json(req_bytes: &[u8]) -> Vec<u8> {
    if req_bytes.len() > MAX_FFI_REQUEST_BYTES {
        return serialize_error("bridge request exceeds 4 MiB limit");
    }
    let op: BridgeOp = match serde_json::from_slice(req_bytes) {
        Ok(op) => op,
        Err(error) => return serialize_error(&format!("invalid bridge operation: {error}")),
    };
    let data_dir = extract_data_dir(req_bytes)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(default_data_dir);

    match execute_op(&data_dir, op) {
        Ok(bytes) => bytes,
        Err(message) => serialize_error(&message),
    }
}

fn extract_data_dir(req_bytes: &[u8]) -> Option<PathBuf> {
    const NEEDLE: &[u8] = b"\"data_dir\"";
    if !req_bytes.windows(NEEDLE.len()).any(|w| w == NEEDLE) {
        return None;
    }
    serde_json::from_slice::<DataDirHeader>(req_bytes)
        .ok()
        .and_then(|h| h.data_dir)
}

fn serialize_ok<T: Serialize>(data: &T) -> Result<Vec<u8>, String> {
    serde_json::to_vec(&OkEnvelope { ok: true, data })
        .map_err(|e| format!("response serialization failed: {e}"))
}

fn serialize_error(message: &str) -> Vec<u8> {
    serde_json::to_vec(&ErrEnvelope {
        ok: false,
        error: message,
    })
    .unwrap_or_else(|_| b"{\"ok\":false,\"error\":\"bridge serialization error\"}".to_vec())
}

// ---------------------------------------------------------------------------
// Tray / Single-Instance registry
// ---------------------------------------------------------------------------

struct TraySignalState {
    wake_seq: u64,
    shutdown: bool,
}

struct TrayEventSignal {
    state: Mutex<TraySignalState>,
    cvar: Condvar,
}

enum WaitOutcome {
    Notified,
    Shutdown,
    TimedOut,
}

impl TrayEventSignal {
    fn new() -> Self {
        Self {
            state: Mutex::new(TraySignalState {
                wake_seq: 0,
                shutdown: false,
            }),
            cvar: Condvar::new(),
        }
    }

    fn snapshot(&self) -> (u64, bool) {
        let guard = match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        (guard.wake_seq, guard.shutdown)
    }

    fn notify(&self) {
        let mut guard = match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.wake_seq = guard.wake_seq.wrapping_add(1);
        self.cvar.notify_all();
    }

    fn mark_shutdown(&self) {
        let mut guard = match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.shutdown = true;
        guard.wake_seq = guard.wake_seq.wrapping_add(1);
        self.cvar.notify_all();
    }

    fn wait_until_changed(&self, since_seq: u64, timeout: Duration) -> WaitOutcome {
        let mut guard = match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let deadline = Instant::now() + timeout;
        loop {
            if guard.shutdown {
                return WaitOutcome::Shutdown;
            }
            if guard.wake_seq != since_seq {
                return WaitOutcome::Notified;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return WaitOutcome::TimedOut;
            }
            let (next_guard, wait_res) = match self.cvar.wait_timeout(guard, remaining) {
                Ok(pair) => pair,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard = next_guard;
            if guard.shutdown {
                return WaitOutcome::Shutdown;
            }
            if guard.wake_seq != since_seq {
                return WaitOutcome::Notified;
            }
            if wait_res.timed_out() {
                return WaitOutcome::TimedOut;
            }
        }
    }
}

struct TrayBridgeState {
    data_dir: PathBuf,
    single_instance: Option<GuiSingleInstance>,
    wake_tx: mpsc::Sender<TrayEvent>,
    wake_rx: mpsc::Receiver<TrayEvent>,
    tray: Option<TrayHandle>,
    tray_rx: Option<mpsc::Receiver<TrayEvent>>,
    signal: Arc<TrayEventSignal>,
}

impl TrayBridgeState {
    fn new(data_dir: PathBuf) -> Self {
        let (wake_tx, wake_rx) = mpsc::channel();
        Self {
            data_dir,
            single_instance: None,
            wake_tx,
            wake_rx,
            tray: None,
            tray_rx: None,
            signal: Arc::new(TrayEventSignal::new()),
        }
    }

    fn drain_events(&self) -> Vec<TrayEvent> {
        let mut events = Vec::new();
        let mut woke_from_second_instance = false;
        while let Ok(ev) = self.wake_rx.try_recv() {
            if matches!(ev, TrayEvent::ShowWindow) {
                woke_from_second_instance = true;
            }
            events.push(ev);
        }
        if woke_from_second_instance {
            let paths = drain_send_to_paths(&self.data_dir);
            if !paths.is_empty() {
                events.push(TrayEvent::SendToFiles { paths });
            }
        }
        if let Some(rx) = &self.tray_rx {
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
        }
        events
    }
}

fn tray_registry() -> &'static Mutex<HashMap<PathBuf, TrayBridgeState>> {
    static REGISTRY: OnceLock<Mutex<HashMap<PathBuf, TrayBridgeState>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn normalize_dir_key(data_dir: &Path) -> PathBuf {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, PathBuf>>> = OnceLock::new();
    const MAX_CACHE_ENTRIES: usize = 64;

    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some(cached) = guard.get(data_dir) {
            return cached.clone();
        }
    }

    match std::fs::canonicalize(data_dir) {
        Ok(canonical) => {
            if let Ok(mut guard) = cache.lock() {
                if guard.len() >= MAX_CACHE_ENTRIES {
                    guard.clear();
                }
                guard.insert(data_dir.to_path_buf(), canonical.clone());
            }
            canonical
        }
        Err(_) => std::path::absolute(data_dir).unwrap_or_else(|_| data_dir.to_path_buf()),
    }
}

/// Return `true` when `path` is a legacy split WinUI 3 GUI executable
/// (`winui\Handfast.exe` or `ui\winui\bin\...\Handfast.exe`) that needs a
/// separate Rust `handfast.exe` to run the daemon.
///
/// Unified single-binary installs place `Handfast.exe`, `handfast_daemon.dll`,
/// and `Microsoft.ui.xaml.dll` together in `INSTALLFOLDER` (no `winui\`
/// subfolder and no CoreCLR `*.runtimeconfig.json`), so `Handfast.exe` itself
/// handles `daemon` and all CLI subcommands in-process.
fn is_split_winui_gui_exe(path: &Path) -> bool {
    let Some(dir) = path.parent() else {
        return false;
    };
    if dir
        .file_name()
        .is_some_and(|n| n.eq_ignore_ascii_case("winui"))
        || dir.join("Handfast.runtimeconfig.json").is_file()
        || dir.join("Handfast.WinUI.runtimeconfig.json").is_file()
    {
        return true;
    }
    // Unified NativeAOT single-binary install has `handfast_daemon.dll` directly
    // alongside `Handfast.exe` and serves both GUI and daemon/CLI.
    if dir.join("handfast_daemon.dll").is_file() {
        return false;
    }
    dir.join("Microsoft.ui.xaml.dll").is_file()
}

/// Resolve the executable used to spawn `daemon` and register service/firewall
/// rules. In unified single-binary Windows installs this is `current_exe()`
/// (`Handfast.exe`) itself; in legacy split or `ui\winui\bin` dev layouts it
/// resolves to the sibling/workspace `handfast.exe`.
fn resolve_daemon_exe() -> io::Result<PathBuf> {
    if let Some(override_exe) = std::env::var_os("HANDFAST_DAEMON_EXE") {
        let candidate = PathBuf::from(override_exe);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }

    let current = std::env::current_exe()?;
    Ok(resolve_daemon_exe_from(&current))
}

fn resolve_daemon_exe_from(current: &Path) -> PathBuf {
    let bin_name = format!("handfast{}", std::env::consts::EXE_SUFFIX);
    let current_is_split_winui = is_split_winui_gui_exe(current);

    if !current_is_split_winui
        && current
            .file_name()
            .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(&bin_name))
    {
        return current.to_path_buf();
    }

    if let Some(dir) = current.parent() {
        if !current_is_split_winui {
            let sibling = dir.join(&bin_name);
            if sibling.is_file() && !is_split_winui_gui_exe(&sibling) {
                return sibling;
            }
        }
        if let Some(parent) = dir.parent() {
            let parent_bin = parent.join(&bin_name);
            if parent_bin.is_file() && !is_split_winui_gui_exe(&parent_bin) {
                return parent_bin;
            }
        }
        for ancestor in dir.ancestors().take(8) {
            let rel = ancestor.join("target").join("release").join(&bin_name);
            if rel.is_file() {
                return rel;
            }
            let dbg = ancestor.join("target").join("debug").join(&bin_name);
            if dbg.is_file() {
                return dbg;
            }
        }
    }

    current.to_path_buf()
}

fn parse_device_id(raw: &str) -> Result<DeviceId, String> {
    DeviceId::new(raw.trim()).map_err(|e| format!("invalid device ID '{raw}': {e}"))
}

fn checkout_control(data_dir: &Path) -> Result<handfast_daemon::control::PooledControl, String> {
    StudioClient::new(data_dir).checkout()
}

// ---------------------------------------------------------------------------
// Operation Dispatcher
// ---------------------------------------------------------------------------

fn execute_op(data_dir: &Path, op: BridgeOp) -> Result<Vec<u8>, String> {
    let studio = StudioClient::new(data_dir);
    match op {
        BridgeOp::GuiSnapshot => {
            let resp = match studio.gui_snapshot()? {
                SnapshotOutcome::Running {
                    snapshot,
                    legacy_fallback,
                } => GuiSnapshotResp {
                    daemon_state: "running",
                    error: None,
                    snapshot: Some(*snapshot),
                    legacy_fallback,
                },
                SnapshotOutcome::Stopped => GuiSnapshotResp {
                    daemon_state: "stopped",
                    error: None,
                    snapshot: None,
                    legacy_fallback: false,
                },
                SnapshotOutcome::Unreachable(error) => GuiSnapshotResp {
                    daemon_state: "unreachable",
                    error: Some(error),
                    snapshot: None,
                    legacy_fallback: false,
                },
            };
            serialize_ok(&resp)
        }

        BridgeOp::GuiSnapshotIfChanged { since_revision } => {
            let resp = match studio.gui_snapshot_if_changed(since_revision)? {
                IncrementalSnapshotOutcome::Running {
                    revision,
                    uptime_secs,
                    changed,
                    snapshot,
                    legacy_fallback,
                } => GuiSnapshotIfChangedResp {
                    daemon_state: "running",
                    error: None,
                    revision,
                    uptime_secs,
                    changed,
                    snapshot: snapshot.map(|s| *s),
                    legacy_fallback,
                },
                IncrementalSnapshotOutcome::Stopped => GuiSnapshotIfChangedResp {
                    daemon_state: "stopped",
                    error: None,
                    revision: 0,
                    uptime_secs: 0,
                    changed: false,
                    snapshot: None,
                    legacy_fallback: false,
                },
                IncrementalSnapshotOutcome::Unreachable(error) => GuiSnapshotIfChangedResp {
                    daemon_state: "unreachable",
                    error: Some(error),
                    revision: 0,
                    uptime_secs: 0,
                    changed: false,
                    snapshot: None,
                    legacy_fallback: false,
                },
            };
            serialize_ok(&resp)
        }

        BridgeOp::StartDaemon => {
            let exe = resolve_daemon_exe().map_err(|e| e.to_string())?;
            studio.start_daemon(exe)?;
            serialize_ok(&StartedResp { started: true })
        }

        BridgeOp::StopDaemon => {
            let exe = resolve_daemon_exe().map_err(|e| e.to_string())?;
            studio.stop_daemon(exe)?;
            serialize_ok(&StoppedResp { stopped: true })
        }

        BridgeOp::RestartDaemon => {
            let exe = resolve_daemon_exe().map_err(|e| e.to_string())?;
            studio.restart_daemon(exe)?;
            serialize_ok(&RestartedResp { restarted: true })
        }

        BridgeOp::PairRequest { device_id } => {
            let id = parse_device_id(&device_id)?;
            let key = studio.pair_request(&id)?;
            serialize_ok(&VerificationKeyResp {
                verification_key: key,
            })
        }

        BridgeOp::PairingDecision {
            device_id,
            accept,
            fingerprint,
        } => {
            let id = parse_device_id(&device_id)?;
            studio.pairing_decision(&id, accept, &fingerprint)?;
            serialize_ok(&DecidedResp { decided: true })
        }

        BridgeOp::Unpair { device_id } => {
            let id = parse_device_id(&device_id)?;
            studio.unpair(&id)?;
            serialize_ok(&UnpairedResp { unpaired: true })
        }

        BridgeOp::PluginAction { device_id, action } => {
            let id = parse_device_id(&device_id)?;
            studio.plugin_action(&id, action)?;
            serialize_ok(&DispatchedResp { dispatched: true })
        }

        BridgeOp::ShareFile { device_id, path } => {
            let id = parse_device_id(&device_id)?;
            let bytes = studio.share_file(&id, path)?;
            serialize_ok(&BytesU64Resp { bytes })
        }

        BridgeOp::CancelTransfer {
            device_id,
            transfer_id,
        } => {
            let id = parse_device_id(&device_id)?;
            let cancelled = studio.cancel_transfer(&id, transfer_id)?;
            serialize_ok(&CancelledResp { cancelled })
        }

        BridgeOp::RunDoctor { compact_store } => {
            let report: DoctorReport = run_doctor(data_dir, compact_store);
            serialize_ok(&report)
        }

        BridgeOp::SetGlobalPluginEnabled { plugin, enabled } => {
            studio.set_global_plugin_enabled(&plugin, enabled)?;
            serialize_ok(&UpdatedResp { updated: true })
        }

        BridgeOp::SetDevicePluginEnabled {
            device_id,
            plugin,
            enabled,
        } => {
            let id = parse_device_id(&device_id)?;
            studio.set_device_plugin_enabled(&id, &plugin, enabled)?;
            serialize_ok(&UpdatedResp { updated: true })
        }

        BridgeOp::SaveConfig { config } => {
            let restart_required = studio.save_config(config)?;
            serialize_ok(&RestartRequiredResp { restart_required })
        }

        BridgeOp::GetSftpCredentials { device_id } => {
            let id = parse_device_id(&device_id)?;
            let credentials = studio.get_sftp_credentials(&id)?;
            serialize_ok(&CredentialsResp { credentials })
        }

        BridgeOp::LoadGuiPrefs => {
            let (prefs, warning) = GuiPrefs::load_or_default(data_dir);
            serialize_ok(&LoadGuiPrefsResp { prefs, warning })
        }

        BridgeOp::SaveGuiPrefs { prefs } => {
            prefs.save(data_dir).map_err(|e| e.to_string())?;
            serialize_ok(&SavedResp { saved: true })
        }

        BridgeOp::ReadLogTail {
            max_bytes,
            max_lines,
        } => {
            let log_path = default_log_path(data_dir);
            let bytes_cap = max_bytes
                .unwrap_or(MAX_TAIL_BYTES)
                .clamp(1024, 4 * 1024 * 1024);
            let lines_cap = max_lines.unwrap_or(MAX_TAIL_LINES).clamp(1, 5000);
            let snap = read_log_tail(&log_path, bytes_cap, lines_cap).map_err(|e| e.to_string())?;
            let entries: Vec<FfiLogEntry> = snap
                .entries
                .into_iter()
                .map(|e| FfiLogEntry {
                    timestamp: e.timestamp.unwrap_or_default(),
                    level: match e.level {
                        Some(LogEntryLevel::Error) => "ERROR",
                        Some(LogEntryLevel::Warn) => "WARN",
                        Some(LogEntryLevel::Info) => "INFO",
                        Some(LogEntryLevel::Debug) => "DEBUG",
                        Some(LogEntryLevel::Trace) => "TRACE",
                        None => "OTHER",
                    },
                    target: String::new(),
                    message: e.message,
                    raw: e.raw,
                })
                .collect();
            serialize_ok(&LogTailResp {
                exists: snap.exists,
                file_size: snap.file_len,
                file_len: snap.file_len,
                path: log_path.display().to_string(),
                truncated: snap.truncated_bytes || snap.truncated_lines,
                truncated_bytes: snap.truncated_bytes,
                truncated_lines: snap.truncated_lines,
                entries,
                read_error: snap.read_error,
            })
        }

        BridgeOp::QueryService => {
            let exe = resolve_daemon_exe().map_err(|e| e.to_string())?;
            let log = default_log_path(data_dir);
            let service = Service::new(exe.clone(), data_dir.to_path_buf(), log, &SystemCommands)
                .map_err(|e| e.to_string())?;
            let pooled = checkout_control(data_dir)?;
            let control = pooled.client().map_err(|e| e.to_string())?;
            let status = service.status(control);
            let firewall_ok = firewall_rules_present(&SystemCommands);
            let firewall_cmds = firewall_instructions(&exe);
            let summary = status.to_string();
            serialize_ok(&QueryServiceResp {
                installed: status.installed,
                running: status.running,
                pid: status.pid,
                uptime_secs: status.uptime_secs,
                summary,
                firewall_ok,
                firewall_commands: firewall_cmds,
            })
        }

        BridgeOp::InstallService => {
            let exe = resolve_daemon_exe().map_err(|e| e.to_string())?;
            let log = default_log_path(data_dir);
            let service = Service::new(exe, data_dir.to_path_buf(), log, &SystemCommands)
                .map_err(|e| e.to_string())?;
            let pooled = checkout_control(data_dir)?;
            let control = pooled.client().map_err(|e| e.to_string())?;
            let notes = service.install(control).map_err(|e| e.to_string())?;
            serialize_ok(&NotesResp { notes })
        }

        BridgeOp::UninstallService => {
            let exe = resolve_daemon_exe().map_err(|e| e.to_string())?;
            let log = default_log_path(data_dir);
            let service = Service::new(exe, data_dir.to_path_buf(), log, &SystemCommands)
                .map_err(|e| e.to_string())?;
            service.uninstall().map_err(|e| e.to_string())?;
            serialize_ok(&RemovedResp { removed: true })
        }

        BridgeOp::CheckUpdates => {
            let exe = resolve_daemon_exe().map_err(|e| e.to_string())?;
            let log = default_log_path(data_dir);
            let service = Service::new(exe, data_dir.to_path_buf(), log, &SystemCommands)
                .map_err(|e| e.to_string())?;
            let pooled = checkout_control(data_dir)?;
            let control = pooled.client().map_err(|e| e.to_string())?;
            let source = GitHub::new();
            let verifier = Authenticode;
            let updater = Updater::new(&source, &verifier, control, &service);
            let check = updater.check().map_err(|e| e.to_string())?;
            serialize_ok(&CheckUpdatesResp {
                current: check.current.to_string(),
                latest: check.latest.to_string(),
                asset: check.asset.clone(),
                update_available: check.update_available(),
                summary: check.to_string(),
            })
        }

        BridgeOp::ApplyUpdate => {
            let exe = resolve_daemon_exe().map_err(|e| e.to_string())?;
            let log = default_log_path(data_dir);
            let service = Service::new(exe.clone(), data_dir.to_path_buf(), log, &SystemCommands)
                .map_err(|e| e.to_string())?;
            let pooled = checkout_control(data_dir)?;
            let control = pooled.client().map_err(|e| e.to_string())?;
            let source = GitHub::new();
            let verifier = Authenticode;
            let updater = Updater::new(&source, &verifier, control, &service);
            let applied = updater.apply(&exe).map_err(|e| e.to_string())?;
            serialize_ok(&ApplyUpdateResp {
                version: applied.version.to_string(),
                asset: applied.asset.clone(),
                restarted: applied.restarted,
                summary: applied.to_string(),
            })
        }

        BridgeOp::SingleInstanceAcquire { send_to_paths } => {
            let key = normalize_dir_key(data_dir);
            let mut reg = tray_registry()
                .lock()
                .map_err(|_| "tray registry mutex poisoned".to_string())?;
            let entry = reg
                .entry(key)
                .or_insert_with(|| TrayBridgeState::new(data_dir.to_path_buf()));
            if entry.single_instance.is_some() {
                return serialize_ok(&PrimaryResp { is_primary: true });
            }
            let queued = if !send_to_paths.is_empty() {
                enqueue_send_to_paths(data_dir, &send_to_paths).map_err(|e| e.to_string())?;
                true
            } else {
                false
            };
            match GuiSingleInstance::acquire_or_signal(data_dir).map_err(|e| e.to_string())? {
                SingleInstanceStatus::Primary(guard) => {
                    if queued {
                        // Primary cold-start handles `LaunchOptions.Current.SendToPaths` directly;
                        // drain the handoff file so it is not replayed on a future wakeup.
                        let _ = drain_send_to_paths(data_dir);
                    }
                    let wake_signal = Arc::clone(&entry.signal);
                    let _ = guard.spawn_wake_listener(
                        entry.wake_tx.clone(),
                        Arc::new(move || wake_signal.notify()),
                    );
                    entry.single_instance = Some(guard);
                    serialize_ok(&PrimaryResp { is_primary: true })
                }
                SingleInstanceStatus::SignaledExisting => {
                    serialize_ok(&PrimaryResp { is_primary: false })
                }
            }
        }

        BridgeOp::TrayStart { snapshot } => {
            if !TrayHandle::is_supported() {
                return serialize_ok(&SupportedResp { supported: false });
            }
            let key = normalize_dir_key(data_dir);
            let mut reg = tray_registry()
                .lock()
                .map_err(|_| "tray registry mutex poisoned".to_string())?;
            let entry = reg
                .entry(key)
                .or_insert_with(|| TrayBridgeState::new(data_dir.to_path_buf()));
            if let Some(existing) = &entry.tray {
                existing.update(snapshot);
                return serialize_ok(&SupportedResp { supported: true });
            }
            let wake_signal = Arc::clone(&entry.signal);
            let (handle, rx) = TrayHandle::spawn(snapshot, Arc::new(move || wake_signal.notify()))
                .map_err(|e| e.to_string())?;
            entry.tray = Some(handle);
            entry.tray_rx = Some(rx);
            entry.signal.notify();
            serialize_ok(&SupportedResp { supported: true })
        }

        BridgeOp::TrayUpdate { snapshot } => {
            let key = normalize_dir_key(data_dir);
            let reg = tray_registry()
                .lock()
                .map_err(|_| "tray registry mutex poisoned".to_string())?;
            let updated = if let Some(entry) = reg.get(&key) {
                if let Some(tray) = &entry.tray {
                    tray.update(snapshot);
                    true
                } else {
                    false
                }
            } else {
                false
            };
            serialize_ok(&UpdatedResp { updated })
        }

        BridgeOp::TrayDrainEvents => {
            let key = normalize_dir_key(data_dir);
            let reg = tray_registry()
                .lock()
                .map_err(|_| "tray registry mutex poisoned".to_string())?;
            let events = reg
                .get(&key)
                .map_or_else(Vec::new, TrayBridgeState::drain_events);
            serialize_ok(&TrayEventsResp { events })
        }

        BridgeOp::TrayWaitEvents { timeout_ms } => {
            let key = normalize_dir_key(data_dir);
            let wait_ms = timeout_ms.unwrap_or(30_000).clamp(1, 300_000);
            let deadline = Instant::now() + Duration::from_millis(wait_ms);

            loop {
                let (events, signal, seq_before, is_shutdown) = {
                    let reg = tray_registry()
                        .lock()
                        .map_err(|_| "tray registry mutex poisoned".to_string())?;
                    let Some(entry) = reg.get(&key) else {
                        return serialize_ok(&TrayWaitResp {
                            events: Vec::new(),
                            shutdown: true,
                        });
                    };
                    // Capture `wake_seq` BEFORE draining so any event pushed while
                    // draining bumps `wake_seq` past `seq_before` and avoids lost wakeups.
                    let (seq_before, is_shutdown) = entry.signal.snapshot();
                    let events = entry.drain_events();
                    (events, Arc::clone(&entry.signal), seq_before, is_shutdown)
                };

                if !events.is_empty() {
                    return serialize_ok(&TrayWaitResp {
                        events,
                        shutdown: false,
                    });
                }

                if is_shutdown {
                    return serialize_ok(&TrayWaitResp {
                        events: Vec::new(),
                        shutdown: true,
                    });
                }

                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return serialize_ok(&TrayWaitResp {
                        events: Vec::new(),
                        shutdown: false,
                    });
                }

                match signal.wait_until_changed(seq_before, remaining) {
                    WaitOutcome::Notified => continue,
                    WaitOutcome::Shutdown => {
                        return serialize_ok(&TrayWaitResp {
                            events: Vec::new(),
                            shutdown: true,
                        });
                    }
                    WaitOutcome::TimedOut => {
                        let events = {
                            let reg = tray_registry()
                                .lock()
                                .map_err(|_| "tray registry mutex poisoned".to_string())?;
                            reg.get(&key)
                                .map_or_else(Vec::new, TrayBridgeState::drain_events)
                        };
                        return serialize_ok(&TrayWaitResp {
                            events,
                            shutdown: false,
                        });
                    }
                }
            }
        }

        BridgeOp::TrayShutdown => {
            let key = normalize_dir_key(data_dir);
            let removed = {
                let mut reg = tray_registry()
                    .lock()
                    .map_err(|_| "tray registry mutex poisoned".to_string())?;
                reg.remove(&key)
            };
            if let Some(mut entry) = removed {
                entry.signal.mark_shutdown();
                if let Some(mut tray) = entry.tray.take() {
                    tray.shutdown();
                }
                drop(entry.single_instance.take());
            }
            serialize_ok(&StoppedResp { stopped: true })
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, unsafe_code)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn call_c_abi(req: &Value) -> Value {
        let input = serde_json::to_vec(req).expect("serialize req");
        let mut out_len: usize = 0;
        let ptr = unsafe { handfast_ffi_call(input.as_ptr(), input.len(), &mut out_len) };
        assert!(!ptr.is_null());
        assert!(out_len > 0);
        let slice = unsafe { std::slice::from_raw_parts(ptr, out_len) };
        let parsed: Value = serde_json::from_slice(slice).expect("valid JSON response");
        unsafe {
            handfast_ffi_free(ptr, out_len);
        }
        parsed
    }

    #[test]
    fn c_abi_prefs_logs_ico_and_stopped_snapshot_round_trip() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().display().to_string();

        // 1. Default GUI prefs load & custom prefs save
        let loaded = call_c_abi(&json!({
            "op": "load_gui_prefs",
            "data_dir": data_dir,
        }));
        assert_eq!(loaded["ok"], true);
        assert_eq!(loaded["data"]["prefs"]["theme"], "dark");
        assert_eq!(loaded["data"]["prefs"]["close_to_tray"], true);

        let saved = call_c_abi(&json!({
            "op": "save_gui_prefs",
            "data_dir": data_dir,
            "prefs": {
                "theme": "light",
                "close_to_tray": false,
                "start_minimized": true,
                "auto_start_daemon": true,
                "desktop_alerts": false,
                "poll_ms_visible": 750,
                "poll_ms_hidden": 4000,
                "touchpad_sensitivity": 2.5
            }
        }));
        assert_eq!(saved["ok"], true);

        let reloaded = call_c_abi(&json!({
            "op": "load_gui_prefs",
            "data_dir": data_dir,
        }));
        assert_eq!(reloaded["data"]["prefs"]["theme"], "light");
        assert_eq!(reloaded["data"]["prefs"]["start_minimized"], true);

        // 2. Log tail read with uppercase C#-compatible level tags
        std::fs::write(
            dir.path().join("handfast.log"),
            b"2026-12-19T22:00:00.000Z  INFO listening on 1716\n2026-12-19T22:00:01.000Z  WARN retry\nuntagged\n",
        )
        .expect("write log");
        let tail = call_c_abi(&json!({
            "op": "read_log_tail",
            "data_dir": data_dir,
            "max_bytes": 65536,
            "max_lines": 400
        }));
        assert_eq!(tail["ok"], true);
        assert_eq!(tail["data"]["entries"][0]["level"], "INFO");
        assert_eq!(tail["data"]["entries"][1]["level"], "WARN");
        assert_eq!(tail["data"]["entries"][2]["level"], "OTHER");

        // 3. Stopped daemon snapshot reports `"stopped"` cleanly without error
        let snap = call_c_abi(&json!({
            "op": "gui_snapshot",
            "data_dir": data_dir,
        }));
        assert_eq!(snap["ok"], true);
        assert_eq!(snap["data"]["daemon_state"], "stopped");
    }

    #[test]
    fn c_abi_single_instance_and_malformed_requests_are_handled_safely() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().display().to_string();

        let acq = call_c_abi(&json!({
            "op": "single_instance_acquire",
            "data_dir": data_dir,
        }));
        assert_eq!(acq["ok"], true);
        assert_eq!(acq["data"]["is_primary"], true);

        let drained = call_c_abi(&json!({
            "op": "tray_drain_events",
            "data_dir": data_dir,
        }));
        assert_eq!(drained["ok"], true);
        assert_eq!(drained["data"]["events"], json!([]));

        let shut = call_c_abi(&json!({
            "op": "tray_shutdown",
            "data_dir": data_dir,
        }));
        assert_eq!(shut["ok"], true);

        // Malformed JSON or unknown op returns `{ "ok": false, "error": "..." }` cleanly.
        let bad = call_c_abi(&json!({ "op": "non_existent_operation" }));
        assert_eq!(bad["ok"], false);
        assert!(bad["error"].as_str().is_some_and(|s| !s.is_empty()));

        // Null/empty guard checks.
        let mut len = 99usize;
        let null_out = unsafe { handfast_ffi_call(std::ptr::null(), 0, std::ptr::null_mut()) };
        assert!(null_out.is_null());
        let empty_in = unsafe { handfast_ffi_call(std::ptr::null(), 0, &mut len) };
        assert!(!empty_in.is_null());
        unsafe {
            handfast_ffi_free(empty_in, len);
            handfast_ffi_free(std::ptr::null_mut(), 0);
        }
    }

    #[test]
    fn tray_event_json_matches_winui_kind_schema() {
        let ev = TrayEvent::AcceptPairing {
            device_id: "0123456789abcdef0123456789abcdef".to_string(),
            fingerprint: "ab".repeat(32),
        };
        let v = serde_json::to_value(&ev).expect("serialize TrayEvent");
        assert_eq!(v["kind"], "accept_pairing");
        assert_eq!(v["device_id"], "0123456789abcdef0123456789abcdef");

        let show = serde_json::to_value(TrayEvent::ShowWindow).expect("serialize ShowWindow");
        assert_eq!(show["kind"], "show_window");
    }

    #[test]
    fn all_winui_csharp_plugin_actions_and_dtos_deserialize_identically() {
        let dev = "0123456789abcdef0123456789abcdef";
        let actions = vec![
            json!({ "Ping": { "message": null } }),
            json!({ "Ping": { "message": "hello" } }),
            json!("FindMyPhone"),
            json!({ "ShareText": { "text": "clip" } }),
            json!({ "ShareUrl": { "url": "https://kde.org" } }),
            json!("MprisListPlayers"),
            json!({ "MprisRequestNowPlaying": { "player": "Spotify" } }),
            json!({ "MprisControl": { "player": "Spotify", "action": "PlayPause" } }),
            json!({ "MprisSetVolume": { "player": "Spotify", "volume": 75 } }),
            json!({ "MprisSeek": { "player": "Spotify", "offset_ms": -10000 } }),
            json!({ "RemoteCommandRun": { "key": "lock" } }),
            json!("RemoteCommandsList"),
            json!("RemoteVolumeRequestSinks"),
            json!({ "RemoteVolumeSet": { "name": "Speaker", "volume": 60 } }),
            json!({ "RemoteVolumeMute": { "name": "Speaker", "muted": true } }),
            json!("SmsRequestConversations"),
            json!({
                "SmsRequestConversation": {
                    "thread_id": 42,
                    "range_start_timestamp_ms": null,
                    "number_to_request": 50
                }
            }),
            json!({
                "SmsSend": {
                    "addresses": ["+15551234567"],
                    "message_body": "On my way",
                    "sub_id": 1
                }
            }),
            json!({
                "SmsRequestAttachment": {
                    "part_id": 9,
                    "unique_identifier": "IMG_001.jpg"
                }
            }),
            json!("SftpStartBrowsing"),
            json!({ "NotificationDismiss": { "id": "n1" } }),
            json!({ "NotificationReply": { "request_reply_id": "r1", "message": "Thanks!" } }),
            json!({ "NotificationAction": { "key": "n1", "action": "Mark Read" } }),
            json!("NotificationRequestActive"),
            json!("ContactsSync"),
            json!({ "RemoteMove": { "dx": 12, "dy": -5 } }),
            json!({ "RemoteClick": { "button": "Single" } }),
            json!({ "RemoteClick": { "button": "Double" } }),
            json!({ "RemoteClick": { "button": "Middle" } }),
            json!({ "RemoteClick": { "button": "Right" } }),
            json!({ "RemoteClick": { "button": "Press" } }),
            json!({ "RemoteClick": { "button": "Release" } }),
            json!({ "RemoteScroll": { "dx": 0, "dy": -3 } }),
            json!({
                "RemoteKeyPress": {
                    "key": "",
                    "special_key": 12,
                    "shift": false,
                    "ctrl": true,
                    "alt": false,
                    "super_key": false
                }
            }),
            json!({ "RemoteLock": { "lock": true } }),
            json!({ "PresenterPointer": { "dx_milli": 125, "dy_milli": -80 } }),
            json!("PresenterStop"),
        ];

        for action_val in actions {
            let envelope = json!({
                "op": "plugin_action",
                "device_id": dev,
                "action": action_val,
            });
            let bytes = serde_json::to_vec(&envelope).expect("encode");
            let parsed: BridgeOp = serde_json::from_slice(&bytes)
                .unwrap_or_else(|e| panic!("failed to parse {envelope}: {e}"));
            assert!(matches!(parsed, BridgeOp::PluginAction { .. }));
        }

        // Verify TraySnapshotDto, SaveConfigRequest, and PascalCase/snake_case aliases
        for icon_state in [
            "connected",
            "idle",
            "attention",
            "stopped",
            "Connected",
            "Idle",
        ] {
            let tray_req = json!({
                "op": "tray_update",
                "snapshot": {
                    "icon_state": icon_state,
                    "daemon_running": true,
                    "window_visible": true,
                    "connected_count": 1,
                    "devices": [{
                        "device_id": dev,
                        "name": "Redmi Note 12",
                        "paired": true,
                        "connected": true,
                        "battery_charge": 37,
                        "battery_charging": false
                    }],
                    "pending_pairings": [],
                    "incoming_dir": "C:\\Users\\me\\Downloads\\Handfast"
                }
            });
            let parsed: BridgeOp =
                serde_json::from_value(tray_req).expect("TraySnapshotDto matches");
            assert!(matches!(parsed, BridgeOp::TrayUpdate { .. }));
        }

        let save_cfg = json!({
            "op": "save_config",
            "config": {
                "device_name": "Workstation",
                "incoming_dir": "C:\\Incoming",
                "run_commands": [{ "key": "lock", "name": "Lock", "command": "rundll32.exe" }],
                "send_notifications_apps": ["Outlook"],
                "contacts_directory": null,
                "mmtelephony_enabled": false
            }
        });
        let parsed_cfg: BridgeOp =
            serde_json::from_value(save_cfg).expect("SaveConfigRequest matches");
        assert!(matches!(parsed_cfg, BridgeOp::SaveConfig { .. }));
    }

    #[test]
    fn c_abi_gui_snapshot_if_changed_stopped_schema_matches_contract() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().display().to_string();

        let resp = call_c_abi(&json!({
            "op": "gui_snapshot_if_changed",
            "data_dir": data_dir,
            "since_revision": 42,
        }));
        assert_eq!(resp["ok"], true);
        assert_eq!(resp["data"]["daemon_state"], "stopped");
        assert!(resp["data"]["error"].is_null());
        assert_eq!(resp["data"]["revision"], 0);
        assert_eq!(resp["data"]["uptime_secs"], 0);
        assert_eq!(resp["data"]["changed"], false);
        assert!(resp["data"]["snapshot"].is_null());
        assert_eq!(resp["data"]["legacy_fallback"], false);

        // Omitting `since_revision` also deserializes cleanly.
        let resp_default = call_c_abi(&json!({
            "op": "gui_snapshot_if_changed",
            "data_dir": data_dir,
        }));
        assert_eq!(resp_default["ok"], true);
        assert_eq!(resp_default["data"]["daemon_state"], "stopped");
    }

    #[test]
    fn c_abi_tray_wait_events_wakes_on_event_shutdown_and_timeout() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().display().to_string();

        // 1. Before tray/single-instance exists, returns shutdown=true immediately.
        let before = call_c_abi(&json!({
            "op": "tray_wait_events",
            "data_dir": data_dir,
            "timeout_ms": 5000,
        }));
        assert_eq!(before["ok"], true);
        assert_eq!(before["data"]["events"], json!([]));
        assert_eq!(before["data"]["shutdown"], true);

        // 2. Acquire single-instance so registry entry exists; short timeout returns cleanly.
        let acq = call_c_abi(&json!({
            "op": "single_instance_acquire",
            "data_dir": data_dir,
        }));
        assert_eq!(acq["ok"], true);
        assert_eq!(acq["data"]["is_primary"], true);

        let timed_out = call_c_abi(&json!({
            "op": "tray_wait_events",
            "data_dir": data_dir,
            "timeout_ms": 20,
        }));
        assert_eq!(timed_out["ok"], true);
        assert_eq!(timed_out["data"]["events"], json!([]));
        assert_eq!(timed_out["data"]["shutdown"], false);

        // 3. Blocking wait wakes immediately when a second instance signals ShowWindow.
        let wait_dir = data_dir.clone();
        let waiter = std::thread::spawn(move || {
            call_c_abi(&json!({
                "op": "tray_wait_events",
                "data_dir": wait_dir,
                "timeout_ms": 5000,
            }))
        });
        std::thread::sleep(Duration::from_millis(30));
        let second = call_c_abi(&json!({
            "op": "single_instance_acquire",
            "data_dir": data_dir,
        }));
        assert_eq!(second["ok"], true);
        // Note: same process already holds `single_instance` in `tray_registry()`, so
        // signal directly via `GuiSingleInstance::acquire_or_signal` to trigger wake.
        let sig = GuiSingleInstance::acquire_or_signal(dir.path()).expect("signal primary");
        assert!(matches!(sig, SingleInstanceStatus::SignaledExisting));

        let woke = waiter.join().expect("waiter thread joins");
        assert_eq!(woke["ok"], true);
        assert_eq!(woke["data"]["shutdown"], false);
        assert_eq!(woke["data"]["events"][0]["kind"], "show_window");

        // 3b. Blocking wait also receives `send_to_files` when a second instance
        // queues Explorer "Send to" paths before signaling wakeup.
        let send_wait_dir = data_dir.clone();
        let send_waiter = std::thread::spawn(move || {
            call_c_abi(&json!({
                "op": "tray_wait_events",
                "data_dir": send_wait_dir,
                "timeout_ms": 5000,
            }))
        });
        std::thread::sleep(Duration::from_millis(30));
        enqueue_send_to_paths(dir.path(), &[PathBuf::from(r"C:\Desktop\photo.png")])
            .expect("enqueue send_to_paths");
        let sig2 = GuiSingleInstance::acquire_or_signal(dir.path()).expect("signal primary again");
        assert!(matches!(sig2, SingleInstanceStatus::SignaledExisting));
        let woke_send = send_waiter.join().expect("send_to waiter thread joins");
        assert_eq!(woke_send["ok"], true);
        let events = woke_send["data"]["events"]
            .as_array()
            .expect("events array");
        assert!(
            events.iter().any(|e| {
                e["kind"] == "send_to_files"
                    && e["paths"][0]
                        .as_str()
                        .is_some_and(|p| p.ends_with("photo.png"))
            }),
            "expected send_to_files event in {events:?}"
        );

        // 4. Blocking wait wakes immediately with shutdown=true on tray_shutdown.
        let shut_dir = data_dir.clone();
        let shut_waiter = std::thread::spawn(move || {
            call_c_abi(&json!({
                "op": "tray_wait_events",
                "data_dir": shut_dir,
                "timeout_ms": 5000,
            }))
        });
        std::thread::sleep(Duration::from_millis(30));
        let shut = call_c_abi(&json!({
            "op": "tray_shutdown",
            "data_dir": data_dir,
        }));
        assert_eq!(shut["ok"], true);

        let woke_shut = shut_waiter.join().expect("shutdown waiter joins");
        assert_eq!(woke_shut["ok"], true);
        assert_eq!(woke_shut["data"]["shutdown"], true);
    }

    #[test]
    fn normalize_dir_key_caches_existing_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = normalize_dir_key(dir.path());
        let second = normalize_dir_key(dir.path());
        assert_eq!(first, second);
    }

    #[test]
    fn c_abi_rejects_oversized_invalid_utf8_and_handles_concurrent_calls() {
        // 1. Oversized req_len is rejected before reading memory.
        let mut out_len = 0usize;
        let ptr =
            unsafe { handfast_ffi_call(std::ptr::null(), MAX_FFI_REQUEST_BYTES + 1, &mut out_len) };
        assert!(!ptr.is_null());
        let parsed: Value =
            serde_json::from_slice(unsafe { std::slice::from_raw_parts(ptr, out_len) })
                .expect("valid error JSON");
        assert_eq!(parsed["ok"], false);
        assert!(parsed["error"]
            .as_str()
            .is_some_and(|e| e.contains("4 MiB")));
        unsafe {
            handfast_ffi_free(ptr, out_len);
        }

        // 2. Null req_ptr with non-zero length returns structured error.
        let mut out_len = 0usize;
        let ptr = unsafe { handfast_ffi_call(std::ptr::null(), 16, &mut out_len) };
        assert!(!ptr.is_null());
        let parsed: Value =
            serde_json::from_slice(unsafe { std::slice::from_raw_parts(ptr, out_len) })
                .expect("valid error JSON");
        assert_eq!(parsed["ok"], false);
        unsafe {
            handfast_ffi_free(ptr, out_len);
        }

        // 3. Invalid UTF-8 bytes return structured error.
        let bad_utf8: [u8; 4] = [0xFF, 0xFE, 0xFD, 0xFC];
        let mut out_len = 0usize;
        let ptr = unsafe { handfast_ffi_call(bad_utf8.as_ptr(), bad_utf8.len(), &mut out_len) };
        assert!(!ptr.is_null());
        let parsed: Value =
            serde_json::from_slice(unsafe { std::slice::from_raw_parts(ptr, out_len) })
                .expect("valid error JSON");
        assert_eq!(parsed["ok"], false);
        unsafe {
            handfast_ffi_free(ptr, out_len);
        }

        // 4. Concurrent multi-threaded FFI calls allocate, read, and zeroize-free safely.
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().display().to_string();
        let mut handles = Vec::new();
        for _ in 0..8 {
            let d = data_dir.clone();
            handles.push(std::thread::spawn(move || {
                for _ in 0..10 {
                    let resp = call_c_abi(&json!({
                        "op": "load_gui_prefs",
                        "data_dir": d,
                    }));
                    assert_eq!(resp["ok"], true);
                }
            }));
        }
        for handle in handles {
            handle.join().expect("ffi worker thread joins");
        }
    }

    #[test]
    fn c_abi_run_doctor_and_cancel_transfer_wire_contracts() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().display().to_string();

        let doc = call_c_abi(&json!({
            "op": "run_doctor",
            "data_dir": data_dir,
        }));
        assert_eq!(doc["ok"], true);
        assert_eq!(doc["data"]["healthy"], true);
        assert_eq!(doc["data"]["daemon_running"], false);
        assert!(doc["data"]["checks"].is_array());
        assert!(doc["data"]["capabilities"].is_object());

        // Cancel transfer when daemon is stopped surfaces structured error without panicking.
        let cancel_stopped = call_c_abi(&json!({
            "op": "cancel_transfer",
            "data_dir": data_dir,
            "device_id": "0123456789abcdef0123456789abcdef",
            "transfer_id": 42,
        }));
        assert_eq!(cancel_stopped["ok"], false);
        assert!(cancel_stopped["error"]
            .as_str()
            .is_some_and(|e| !e.is_empty()));
    }

    #[test]
    fn resolve_daemon_exe_skips_winui_handfast_exe_and_finds_rust_daemon() {
        let root = tempfile::tempdir().expect("tempdir");
        let bin_name = format!("handfast{}", std::env::consts::EXE_SUFFIX);

        // Installed layout: <install>\handfast.exe and <install>\winui\Handfast.exe
        let install = root.path().join("Handfast");
        let winui_dir = install.join("winui");
        std::fs::create_dir_all(&winui_dir).expect("mkdir winui");
        let daemon_exe = install.join(&bin_name);
        let gui_exe = winui_dir.join(format!("Handfast{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&daemon_exe, b"daemon").expect("touch daemon");
        std::fs::write(&gui_exe, b"gui").expect("touch gui");
        std::fs::write(winui_dir.join("Handfast.runtimeconfig.json"), b"{}").expect("touch cfg");

        assert_eq!(resolve_daemon_exe_from(&gui_exe), daemon_exe);
        assert_eq!(resolve_daemon_exe_from(&daemon_exe), daemon_exe);

        // Dev layout: ui/winui/bin/.../Handfast.exe -> target/release/handfast.exe
        let repo = root.path().join("repo");
        let dev_gui_dir = repo.join("ui/winui/bin/x64/Release/win-x64");
        let target_rel = repo.join("target/release");
        std::fs::create_dir_all(&dev_gui_dir).expect("mkdir dev gui");
        std::fs::create_dir_all(&target_rel).expect("mkdir target/release");
        let dev_gui_exe = dev_gui_dir.join(format!("Handfast{}", std::env::consts::EXE_SUFFIX));
        let target_daemon = target_rel.join(&bin_name);
        std::fs::write(&dev_gui_exe, b"gui").expect("touch dev gui");
        std::fs::write(dev_gui_dir.join("Handfast.runtimeconfig.json"), b"{}").expect("touch cfg");
        std::fs::write(&target_daemon, b"daemon").expect("touch target daemon");

        assert_eq!(resolve_daemon_exe_from(&dev_gui_exe), target_daemon);

        // Unified single-binary NativeAOT install: <install>\Handfast.exe + handfast_daemon.dll
        // + Microsoft.ui.xaml.dll resolves to itself so Windows Firewall sees ONE binary.
        let unified = root.path().join("Unified");
        std::fs::create_dir_all(&unified).expect("mkdir unified");
        let unified_exe = unified.join(format!("Handfast{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&unified_exe, b"unified").expect("touch unified");
        std::fs::write(unified.join("handfast_daemon.dll"), b"dll").expect("touch dll");
        std::fs::write(unified.join("Microsoft.ui.xaml.dll"), b"xaml").expect("touch xaml");
        assert_eq!(resolve_daemon_exe_from(&unified_exe), unified_exe);
    }
}
