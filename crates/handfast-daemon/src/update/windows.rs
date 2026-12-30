//! Windows Authenticode verification and detached MSI installer launch.
//!
//! This is the updater's only `windows-sys` call site, so the `unsafe_code`
//! allow stays isolated in this module.

use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::MetadataExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::null_mut;

use windows_sys::Win32::Security::WinTrust::{
    WinVerifyTrust, WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0,
    WINTRUST_FILE_INFO, WTD_CHOICE_FILE, WTD_REVOKE_WHOLECHAIN, WTD_STATEACTION_CLOSE,
    WTD_STATEACTION_VERIFY, WTD_UI_NONE,
};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;

use super::UpdateError;

/// `TRUST_E_NOSIGNATURE` (`0x800B0100`): the file has no Authenticode signature.
const TRUST_E_NOSIGNATURE: i32 = 0x800B_0100_u32 as i32;

const DETACHED_PROCESS: u32 = 0x0000_0008;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

/// Run `WinVerifyTrust` and capture `(status, last_error)` immediately after
/// `WTD_STATEACTION_VERIFY` before `WTD_STATEACTION_CLOSE` overwrites the
/// thread's last-error slot.
#[allow(unsafe_code)]
fn verify_trust_status(path: &Path) -> (i32, Option<i32>) {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut file_info = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: wide.as_ptr(),
        hFile: null_mut(),
        pgKnownSubject: null_mut(),
    };
    let mut data = WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        pPolicyCallbackData: null_mut(),
        pSIPClientData: null_mut(),
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 {
            pFile: &mut file_info,
        },
        dwStateAction: WTD_STATEACTION_VERIFY,
        hWVTStateData: null_mut(),
        pwszURLReference: null_mut(),
        dwProvFlags: 0,
        dwUIContext: 0,
        pSignatureSettings: null_mut(),
    };
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: `action` and `data` are live for the call, `data.Anonymous.pFile`
    // points at `file_info`, and `file_info.pcwszFilePath` points at `wide`,
    // which outlives both calls.
    let status = unsafe {
        WinVerifyTrust(
            null_mut(),
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast(),
        )
    };
    let last_error = io::Error::last_os_error().raw_os_error();
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    // SAFETY: the same pointers are still live, and the close action releases
    // the state the verify call opened.
    unsafe {
        WinVerifyTrust(
            null_mut(),
            &mut action,
            (&mut data as *mut WINTRUST_DATA).cast(),
        );
    }
    (status, last_error)
}

/// Per Microsoft's `WinVerifyTrust` contract, `TRUST_E_NOSIGNATURE` only means
/// "genuinely unsigned" when `GetLastError()` also equals `TRUST_E_NOSIGNATURE`
/// (as opposed to `TRUST_E_SUBJECT_FORM_UNKNOWN`, `TRUST_E_PROVIDER_UNKNOWN`,
/// or a file-open error).
fn is_genuinely_unsigned(status: i32, last_error: Option<i32>) -> bool {
    status == TRUST_E_NOSIGNATURE && last_error == Some(TRUST_E_NOSIGNATURE)
}

/// Verify the Authenticode signature on `path`.
///
/// Signed assets with a valid trusted chain always pass. Tampered, revoked, or
/// untrusted signatures always fail. An unsigned release asset
/// (`TRUST_E_NOSIGNATURE` with matching `GetLastError()`) is accepted only when
/// the currently installed Handfast executable is itself unsigned (integrity is
/// already proved by host-allowlisted HTTPS `:443` plus `SHA256SUMS`); signed
/// installations refuse unsigned downgrades.
///
/// # Errors
///
/// Fails when the signature is invalid, revoked, or untrusted, or when an
/// unsigned update targets a signed installation.
pub(super) fn verify(path: &Path) -> Result<(), UpdateError> {
    let (status, last_error) = verify_trust_status(path);
    if status == 0 {
        return Ok(());
    }
    if is_genuinely_unsigned(status, last_error) {
        let current_exe = std::env::current_exe().map_err(|error| {
            UpdateError::Signature(format!(
                "cannot verify current executable signature state: {error}"
            ))
        })?;
        let (current_status, current_last_error) = verify_trust_status(&current_exe);
        if is_genuinely_unsigned(current_status, current_last_error) {
            return Ok(());
        }
        return Err(UpdateError::Signature(format!(
            "refusing unsigned update {} for signed installation (installed status 0x{current_status:08x})",
            path.display()
        )));
    }
    let detail = last_error.map_or_else(String::new, |err| format!(" (last_error 0x{err:08x})"));
    Err(UpdateError::Signature(format!(
        "WinVerifyTrust returned 0x{status:08x}{detail} for {}",
        path.display()
    )))
}

#[allow(unsafe_code)]
fn system_msiexec_path() -> Result<PathBuf, UpdateError> {
    let mut buf = vec![0u16; 260];
    loop {
        // SAFETY: `buf` is a valid mutable UTF-16 buffer of length `buf.len()`.
        let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
        if len == 0 {
            return Err(UpdateError::Installer(format!(
                "GetSystemDirectoryW failed: {}",
                io::Error::last_os_error()
            )));
        }
        if len < buf.len() {
            buf.truncate(len);
            let dir = PathBuf::from(OsString::from_wide(&buf));
            let msiexec = dir.join("msiexec.exe");
            if msiexec.is_file() {
                return Ok(msiexec);
            }
            return Err(UpdateError::Installer(format!(
                "Windows Installer not found at {}",
                msiexec.display()
            )));
        }
        buf.resize(len + 1, 0);
    }
}

/// Strip a `\\?\` extended-length local path prefix so `msiexec.exe /i` does
/// not fail with MSI Error 1619.
fn normalize_msiexec_path(path: &Path) -> PathBuf {
    let raw = path.as_os_str().to_string_lossy();
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        if !stripped.starts_with("UNC\\") {
            return PathBuf::from(stripped);
        }
    }
    path.to_path_buf()
}

/// Spawn `msiexec.exe /i <msi_path> /passive` detached so Windows Installer can
/// upgrade the per-user Handfast installation after this process exits.
///
/// # Errors
///
/// Fails when `msi_path` is not a regular non-reparse `.msi` file or when
/// `msiexec.exe` cannot be located or spawned.
pub(super) fn launch_msi_installer(msi_path: &Path) -> Result<(), UpdateError> {
    if !msi_path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("msi"))
    {
        return Err(UpdateError::Installer(format!(
            "refusing to launch non-MSI path {}",
            msi_path.display()
        )));
    }
    let metadata = std::fs::symlink_metadata(msi_path).map_err(|error| {
        UpdateError::Installer(format!("cannot inspect {}: {error}", msi_path.display()))
    })?;
    if metadata.file_type().is_symlink()
        || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || !metadata.is_file()
    {
        return Err(UpdateError::Installer(format!(
            "refusing unsafe installer path {}",
            msi_path.display()
        )));
    }

    let msiexec = system_msiexec_path()?;
    let absolute = normalize_msiexec_path(&std::path::absolute(msi_path)?);
    Command::new(msiexec)
        .arg("/i")
        .arg(&absolute)
        .arg("/passive")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map_err(|error| UpdateError::Installer(format!("cannot start msiexec.exe: {error}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_rejects_non_pe_garbage_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let junk = dir.path().join("junk.bin");
        std::fs::write(&junk, b"not a valid PE or MSI").expect("write junk");
        let err = verify(&junk).expect_err("garbage file must not pass Authenticode");
        assert!(matches!(err, UpdateError::Signature(_)), "{err}");
    }

    #[test]
    fn verify_accepts_unsigned_pe_when_current_exe_is_unsigned() {
        let current = std::env::current_exe().expect("current_exe");
        let (status, last_error) = verify_trust_status(&current);
        if is_genuinely_unsigned(status, last_error) {
            assert!(
                verify(&current).is_ok(),
                "unsigned build should accept unsigned PE asset"
            );
        }
    }

    #[test]
    fn is_genuinely_unsigned_requires_matching_last_error() {
        assert!(is_genuinely_unsigned(
            TRUST_E_NOSIGNATURE,
            Some(TRUST_E_NOSIGNATURE)
        ));
        assert!(!is_genuinely_unsigned(
            TRUST_E_NOSIGNATURE,
            Some(0x800B_0003_u32 as i32)
        ));
        assert!(!is_genuinely_unsigned(TRUST_E_NOSIGNATURE, None));
        assert!(!is_genuinely_unsigned(0, Some(TRUST_E_NOSIGNATURE)));
    }

    #[test]
    fn system_msiexec_path_resolves_real_system32_binary() {
        let path = system_msiexec_path().expect("resolve System32 msiexec.exe");
        assert!(path.is_file());
        assert!(path
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("msiexec.exe")));
    }

    #[test]
    fn normalize_msiexec_path_strips_extended_local_prefix() {
        assert_eq!(
            normalize_msiexec_path(Path::new(r"\\?\C:\Users\alice\updates\handfast.msi")),
            PathBuf::from(r"C:\Users\alice\updates\handfast.msi")
        );
        assert_eq!(
            normalize_msiexec_path(Path::new(r"C:\Users\alice\updates\handfast.msi")),
            PathBuf::from(r"C:\Users\alice\updates\handfast.msi")
        );
    }

    #[test]
    fn launch_msi_installer_rejects_non_msi_extension() {
        let dir = tempfile::tempdir().expect("tempdir");
        let exe = dir.path().join("not-an-msi.exe");
        std::fs::write(&exe, b"stub").expect("write stub");
        let err = launch_msi_installer(&exe).expect_err("must reject non-msi");
        assert!(matches!(err, UpdateError::Installer(_)), "{err}");
    }
}
