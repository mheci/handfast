//! Windows named-pipe transport for the local control channel.
//!
//! The pipe name carries the current-user SID. Every pipe instance gets a
//! protected DACL with one access-allowed ACE that grants `FILE_ALL_ACCESS` to
//! that SID, so another local user cannot open the control channel. Every
//! `windows-sys` call lives in this module; the `unsafe_code` allow sits on the
//! functions that call FFI.
//!
//! shortcut: the DACL rejects a second local user, but that check needs a
//! second local user, so it stays manual. The Windows test
//! `pipe_security_descriptor_is_one_current_user_ace` proves the descriptor
//! shape. The Windows job builds this module.

use std::ffi::c_void;
use std::io;
use std::mem::size_of;
use std::path::Path;
use std::ptr;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use tokio::sync::{mpsc, oneshot, watch};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, LocalFree, ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE,
    ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
};
use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
use windows_sys::Win32::System::Threading::CreateEventW;
use windows_sys::Win32::System::IO::{
    CancelIoEx, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED,
};

use handfast_desktop::winacl::current_user_sid_string;

use super::{serve, ControlError, ControlServerHandle, DaemonCommand, CONTROL_IO_TIMEOUT};

const PIPE_BUFFER_BYTES: u32 = 64 * 1024;

/// Named-pipe path prefix. The rest of the name is the current-user SID and a
/// hash of the normalized data directory.
pub(super) const PIPE_PREFIX: &str = r"\\.\pipe\handfast-";

/// Normalize a Windows data directory path so daemon and CLI agree on the same
/// key whether or not the directory already exists on disk.
fn normalize_data_dir(data_dir: &Path) -> String {
    let absolute = std::path::absolute(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    let mut text = absolute.to_string_lossy().replace('/', "\\");
    if let Some(stripped) = text.strip_prefix(r"\\?\") {
        text = stripped.to_string();
    }
    // Preserve drive roots like `C:\`, strip trailing slashes elsewhere.
    while text.len() > 3 && text.ends_with('\\') {
        text.pop();
    }
    text.to_lowercase()
}

/// Short hex hash of the normalized `data_dir` for per-data-dir pipe isolation.
fn data_dir_hash(data_dir: &Path) -> String {
    let normalized = normalize_data_dir(data_dir);
    let digest = Sha256::digest(normalized.as_bytes());
    let mut hex = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

/// Cached current-user SID for this process. A process token's user SID is
/// immutable for the lifetime of the process, so caching avoids repeated
/// `OpenProcessToken` / `GetTokenInformation` / `ConvertSidToStringSidW` syscalls.
fn cached_user_sid() -> io::Result<&'static str> {
    static SID: OnceLock<String> = OnceLock::new();
    if let Some(sid) = SID.get() {
        return Ok(sid.as_str());
    }
    let sid = current_user_sid_string()?;
    Ok(SID.get_or_init(|| sid).as_str())
}

/// Resolve the per-user, per-`data_dir` named pipe path.
pub(super) fn resolve_pipe_name(data_dir: &Path) -> Result<String, ControlError> {
    let sid = cached_user_sid()?;
    Ok(pipe_name(sid, data_dir))
}

/// The control pipe name for `sid` and `data_dir`.
pub(super) fn pipe_name(sid: &str, data_dir: &Path) -> String {
    let hash = data_dir_hash(data_dir);
    format!("{PIPE_PREFIX}{sid}-{hash}")
}

pub(super) async fn start(
    data_dir: &Path,
    commands: mpsc::Sender<DaemonCommand>,
) -> Result<ControlServerHandle, ControlError> {
    let sid = cached_user_sid()?;
    let name = pipe_name(sid, data_dir);
    let security = PipeSecurity::new(sid)?;

    let mut options = ServerOptions::new();
    options.first_pipe_instance(true);
    options.reject_remote_clients(true);
    options.in_buffer_size(PIPE_BUFFER_BYTES);
    options.out_buffer_size(PIPE_BUFFER_BYTES);
    let mut server = match create_server(&options, &name, &security) {
        Ok(server) => server,
        Err(error)
            if matches!(
                error.raw_os_error(),
                Some(code)
                    if code == ERROR_ACCESS_DENIED as i32 || code == ERROR_PIPE_BUSY as i32
            ) =>
        {
            return Err(ControlError::AlreadyRunning);
        }
        Err(error) => return Err(error.into()),
    };

    let (shutdown, mut shutdown_rx) = oneshot::channel();
    let (conn_stop_tx, conn_stop_rx) = watch::channel(false);
    let task = tokio::spawn(async move {
        options.first_pipe_instance(false);
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                connected = server.connect() => {
                    let next_server = create_server(&options, &name, &security);
                    match connected {
                        Ok(()) => {
                            let connected = server;
                            let commands = commands.clone();
                            let stop = conn_stop_rx.clone();
                            tokio::spawn(async move { serve(connected, commands, stop).await; });
                        }
                        Err(error) => {
                            tracing::warn!(%error, "control pipe accept failed");
                            drop(server);
                        }
                    }
                    match next_server {
                        Ok(next) => server = next,
                        Err(error) => {
                            tracing::warn!(%error, "failed to create the next control pipe instance");
                            break;
                        }
                    }
                }
            }
        }
        let _ = conn_stop_tx.send(true);
    });
    Ok(ControlServerHandle { task, shutdown })
}

/// Synchronous overlapped Win32 named-pipe client used by `ControlClient`.
///
/// Completes synchronous pipe writes/reads in one OS call without a Tokio
/// runtime or timer-wheel allocation, while still enforcing bounded timeouts
/// via `GetOverlappedResultEx` + `CancelIoEx`.
pub(super) struct SyncPipeClient {
    handle: HANDLE,
    event: HANDLE,
}

// SAFETY: `SyncPipeClient` exclusively owns both Win32 kernel handles (`handle`
// and `event`) and is only accessed under `ControlClient`'s `Mutex`.
#[allow(unsafe_code)]
unsafe impl Send for SyncPipeClient {}

impl Drop for SyncPipeClient {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: Both handles were created by `CreateEventW` / `CreateFileW`
        // and are closed once here.
        unsafe {
            if !self.event.is_null() {
                CloseHandle(self.event);
            }
            if !self.handle.is_null() && self.handle != INVALID_HANDLE_VALUE {
                CloseHandle(self.handle);
            }
        }
    }
}

impl SyncPipeClient {
    #[allow(unsafe_code)]
    pub(super) fn connect_named(name: &str, timeout: Duration) -> Result<Self, ControlError> {
        let mut wide: Vec<u16> = name.encode_utf16().collect();
        wide.push(0);
        let deadline = Instant::now() + timeout;
        loop {
            // SAFETY: `wide` is a valid NUL-terminated UTF-16 pipe name.
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    ptr::null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE {
                // SAFETY: Manual-reset unnamed event with no security attributes.
                let event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
                if event.is_null() {
                    let err = io::Error::last_os_error();
                    unsafe { CloseHandle(handle) };
                    return Err(err.into());
                }
                return Ok(Self { handle, event });
            }
            // SAFETY: `GetLastError` reads thread-local Win32 error code.
            let code = unsafe { GetLastError() };
            if code == ERROR_FILE_NOT_FOUND {
                return Err(ControlError::NotRunning);
            }
            if code == ERROR_PIPE_BUSY {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(ControlError::Timeout("connect"));
                }
                let wait_ms = u32::try_from(remaining.as_millis())
                    .unwrap_or(u32::MAX)
                    .clamp(1, 500);
                // SAFETY: `wide` is a valid NUL-terminated UTF-16 pipe name.
                let _ = unsafe { WaitNamedPipeW(wide.as_ptr(), wait_ms) };
                continue;
            }
            return Err(io::Error::from_raw_os_error(code as i32).into());
        }
    }

    #[allow(unsafe_code)]
    pub(super) fn write_all_timeout(
        &mut self,
        data: &[u8],
        timeout: Duration,
    ) -> Result<(), ControlError> {
        let deadline = Instant::now() + timeout;
        let mut offset = 0usize;
        while offset < data.len() {
            let chunk = &data[offset..];
            let chunk_len = u32::try_from(chunk.len()).unwrap_or(u32::MAX);
            // SAFETY: `OVERLAPPED` is plain-old-data; Win32 `WriteFile`
            // automatically resets `hEvent` to nonsignaled when starting I/O.
            let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
            ov.hEvent = self.event;
            let mut written: u32 = 0;
            // SAFETY: `chunk` and `ov` stay pinned/valid until I/O finishes or
            // `CancelIoEx` + `GetOverlappedResult` completes below.
            let ok = unsafe {
                WriteFile(
                    self.handle,
                    chunk.as_ptr(),
                    chunk_len,
                    &mut written,
                    &mut ov,
                )
            };
            if ok != 0 {
                if written == 0 {
                    return Err(ControlError::Io(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "control pipe wrote 0 bytes",
                    )));
                }
                offset += written as usize;
                continue;
            }
            let code = unsafe { GetLastError() };
            if code == ERROR_IO_PENDING {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let wait_ms = u32::try_from(remaining.as_millis()).unwrap_or(u32::MAX);
                // SAFETY: `self.handle` and `ov` are live.
                let done =
                    unsafe { GetOverlappedResultEx(self.handle, &ov, &mut written, wait_ms, 0) };
                if done != 0 {
                    offset += written as usize;
                    continue;
                }
                let wait_err = unsafe { GetLastError() };
                // SAFETY: Cancel and drain overlapped I/O before `ov` leaves stack.
                unsafe {
                    CancelIoEx(self.handle, &ov);
                    let mut cancelled_bytes: u32 = 0;
                    let _ = GetOverlappedResult(self.handle, &ov, &mut cancelled_bytes, 1);
                }
                if wait_err == WAIT_TIMEOUT {
                    return Err(ControlError::Timeout("write"));
                }
                return Err(map_pipe_os_error(wait_err));
            }
            return Err(map_pipe_os_error(code));
        }
        Ok(())
    }

    #[allow(unsafe_code)]
    pub(super) fn read_some_timeout(
        &mut self,
        buf: &mut [u8],
        deadline: Option<Instant>,
        timeout_label: &'static str,
    ) -> Result<usize, ControlError> {
        let chunk_len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        // SAFETY: `OVERLAPPED` is plain-old-data; Win32 `ReadFile`
        // automatically resets `hEvent` to nonsignaled when starting I/O.
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = self.event;
        let mut read_bytes: u32 = 0;
        // SAFETY: `buf` and `ov` remain valid until I/O finishes or cancel drains.
        let ok = unsafe {
            ReadFile(
                self.handle,
                buf.as_mut_ptr(),
                chunk_len,
                &mut read_bytes,
                &mut ov,
            )
        };
        if ok != 0 {
            return Ok(read_bytes as usize);
        }
        let code = unsafe { GetLastError() };
        if code == ERROR_IO_PENDING {
            let wait_ms = match deadline {
                Some(dl) => {
                    let remaining = dl.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        unsafe {
                            CancelIoEx(self.handle, &ov);
                            let mut cancelled_bytes: u32 = 0;
                            let _ = GetOverlappedResult(self.handle, &ov, &mut cancelled_bytes, 1);
                        }
                        return Err(ControlError::Timeout(timeout_label));
                    }
                    u32::try_from(remaining.as_millis())
                        .unwrap_or(u32::MAX)
                        .max(1)
                }
                None => windows_sys::Win32::System::Threading::INFINITE,
            };
            // SAFETY: `self.handle` and `ov` are live.
            let done =
                unsafe { GetOverlappedResultEx(self.handle, &ov, &mut read_bytes, wait_ms, 0) };
            if done != 0 {
                return Ok(read_bytes as usize);
            }
            let wait_err = unsafe { GetLastError() };
            // SAFETY: Always drain cancelled overlapped I/O before returning.
            unsafe {
                CancelIoEx(self.handle, &ov);
                let mut cancelled_bytes: u32 = 0;
                let _ = GetOverlappedResult(self.handle, &ov, &mut cancelled_bytes, 1);
            }
            if wait_err == WAIT_TIMEOUT {
                return Err(ControlError::Timeout(timeout_label));
            }
            return Err(map_pipe_os_error(wait_err));
        }
        Err(map_pipe_os_error(code))
    }
}

fn map_pipe_os_error(code: u32) -> ControlError {
    if code == ERROR_BROKEN_PIPE {
        ControlError::Io(io::Error::new(
            io::ErrorKind::BrokenPipe,
            "control pipe closed",
        ))
    } else {
        ControlError::Io(io::Error::from_raw_os_error(code as i32))
    }
}

pub(super) async fn connect_named(name: &str) -> Result<NamedPipeClient, ControlError> {
    let deadline = tokio::time::Instant::now() + CONTROL_IO_TIMEOUT;
    loop {
        match ClientOptions::new().open(name) {
            Ok(client) => return Ok(client),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(ControlError::NotRunning);
            }
            Err(error)
                if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                    && tokio::time::Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            Err(error) => return Err(error.into()),
        }
    }
}

pub(super) async fn connect(data_dir: &Path) -> Result<NamedPipeClient, ControlError> {
    let name = resolve_pipe_name(data_dir)?;
    connect_named(&name).await
}

/// A protected security descriptor for the current-user SID.
///
/// The descriptor is a `LocalAlloc` allocation from
/// `ConvertStringSecurityDescriptorToSecurityDescriptorW`, owned and freed by
/// [`Drop`].
struct PipeSecurity {
    descriptor: *mut c_void,
}

// SAFETY: the descriptor is an owned allocation that this value never shares.
// It is only read while the allocation is alive, and the server task moves the
// value between threads without concurrent access.
#[allow(unsafe_code)]
unsafe impl Send for PipeSecurity {}

impl PipeSecurity {
    /// Build `D:P(A;;FA;;;<sid>)`: a protected DACL with one access-allowed ACE
    /// granting `FILE_ALL_ACCESS` to the current-user SID.
    #[allow(unsafe_code)]
    fn new(sid: &str) -> io::Result<Self> {
        let sddl = format!("D:P(A;;FA;;;{sid})");
        let mut wide: Vec<u16> = sddl.encode_utf16().collect();
        wide.push(0);
        let mut descriptor: *mut c_void = ptr::null_mut();
        // SAFETY: `wide` is a live null-terminated UTF-16 string, `descriptor`
        // receives a LocalAlloc allocation owned by the returned value, and no
        // descriptor size output is requested.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { descriptor })
    }

    fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.descriptor,
            bInheritHandle: 0,
        }
    }
}

impl Drop for PipeSecurity {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        if !self.descriptor.is_null() {
            // SAFETY: the descriptor came from
            // ConvertStringSecurityDescriptorToSecurityDescriptorW, whose
            // documented release is LocalFree.
            unsafe { LocalFree(self.descriptor) };
        }
    }
}

#[allow(unsafe_code)]
fn create_server(
    options: &ServerOptions,
    name: &str,
    security: &PipeSecurity,
) -> io::Result<NamedPipeServer> {
    let mut attributes = security.attributes();
    // SAFETY: `attributes` points at a live security descriptor owned by
    // `security`, which outlives every pipe instance created here.
    unsafe {
        options.create_with_security_attributes_raw(
            name,
            (&mut attributes as *mut SECURITY_ATTRIBUTES).cast(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr;

    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows_sys::Win32::Security::{
        AclSizeInformation, EqualSid, GetAce, GetAclInformation, GetSecurityDescriptorControl,
        GetSecurityDescriptorDacl, ACCESS_ALLOWED_ACE, ACL, ACL_SIZE_INFORMATION, PSID,
        SE_DACL_PROTECTED,
    };
    use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;

    // ACE type 0 is ACCESS_ALLOWED_ACE_TYPE. windows-sys 0.61 keeps the named
    // constant in Win32_System_SystemServices, a feature this module does not
    // need for one ABI value.
    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;

    #[test]
    fn pipe_security_descriptor_is_one_current_user_ace() {
        let sid = handfast_desktop::winacl::current_user_sid_string().expect("a SID");
        let security = PipeSecurity::new(&sid).expect("build the pipe security");
        assert!(
            has_single_user_ace(&security, &sid),
            "the pipe DACL is one allow ACE for the current-user SID"
        );
    }

    #[allow(unsafe_code)]
    fn has_single_user_ace(security: &PipeSecurity, sid: &str) -> bool {
        let Some(expected) = LocalSid::new(sid) else {
            return false;
        };

        let mut control = 0u16;
        let mut revision = 0u32;
        // SAFETY: `security.descriptor` is a live security descriptor.
        if unsafe { GetSecurityDescriptorControl(security.descriptor, &mut control, &mut revision) }
            == 0
        {
            return false;
        }
        if control & SE_DACL_PROTECTED == 0 {
            return false;
        }

        let mut present = 0;
        let mut dacl: *mut ACL = ptr::null_mut();
        let mut defaulted = 0;
        // SAFETY: the descriptor is live and the out pointers are valid.
        if unsafe {
            GetSecurityDescriptorDacl(security.descriptor, &mut present, &mut dacl, &mut defaulted)
        } == 0
            || present == 0
            || dacl.is_null()
        {
            return false;
        }

        let mut info = ACL_SIZE_INFORMATION::default();
        // SAFETY: `dacl` points into the live descriptor and `info` has the size
        // `AclSizeInformation` writes.
        if unsafe {
            GetAclInformation(
                dacl,
                (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
                size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
        } == 0
            || info.AceCount != 1
        {
            return false;
        }

        let mut ace: *mut c_void = ptr::null_mut();
        // SAFETY: the ACL reports exactly one ACE at index 0.
        if unsafe { GetAce(dacl, 0, &mut ace) } == 0 {
            return false;
        }
        // SAFETY: a type 0 ACE is an `ACCESS_ALLOWED_ACE`.
        let ace = unsafe { &*ace.cast::<ACCESS_ALLOWED_ACE>() };
        let ace_sid = ptr::addr_of!(ace.SidStart) as PSID;
        // SAFETY: both SIDs point into live allocations.
        ace.Header.AceType == ACCESS_ALLOWED_ACE_TYPE
            && ace.Mask == FILE_ALL_ACCESS
            && unsafe { EqualSid(expected.0, ace_sid) } != 0
    }

    struct LocalSid(PSID);

    impl LocalSid {
        #[allow(unsafe_code)]
        fn new(sid: &str) -> Option<Self> {
            let mut wide: Vec<u16> = sid.encode_utf16().collect();
            wide.push(0);
            let mut value: PSID = ptr::null_mut();
            // SAFETY: `wide` is a live null-terminated UTF-16 string and
            // `value` receives a LocalAlloc SID owned by the returned value.
            if unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut value) } == 0 {
                return None;
            }
            Some(Self(value))
        }
    }

    impl Drop for LocalSid {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: `ConvertStringSidToSidW` documents LocalFree as the
                // release.
                unsafe { LocalFree(self.0) };
            }
        }
    }
}
