//! Exposes the build target triple for the updater and generates/embeds the
//! Handfast Windows application icon and version resource when building on
//! Windows MSVC.

#[path = "src/icon_render.rs"]
mod icon_render;

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/icon_render.rs");

    match std::env::var("TARGET") {
        Ok(target) => println!("cargo:rustc-env=HANDFAST_TARGET={target}"),
        Err(error) => {
            eprintln!("cargo did not set TARGET: {error}");
            std::process::exit(1);
        }
    }

    let Ok(out_dir) = std::env::var("OUT_DIR").map(PathBuf::from) else {
        return;
    };

    // Always generate `OUT_DIR/handfast.ico` so packaging/tests can inspect it
    // on every platform.
    let ico_path = out_dir.join("handfast.ico");
    let ico_bytes = icon_render::encode_ico(&[16, 32, 48, 256]);
    if let Err(error) = std::fs::write(&ico_path, &ico_bytes) {
        println!("cargo:warning=failed to write handfast.ico: {error}");
        return;
    }

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_os != "windows" || target_env != "msvc" {
        return;
    }

    if let Err(reason) = embed_windows_resources(&out_dir, &ico_path) {
        println!("cargo:warning=skipping Windows icon resource embedding: {reason}");
    }
}

fn embed_windows_resources(out_dir: &Path, ico_path: &Path) -> Result<(), String> {
    let rc_exe =
        find_rc_exe().ok_or_else(|| "rc.exe not found on PATH or Windows Kits".to_string())?;
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    let (major, minor, patch) = parse_version_triplet(&version);

    let ico_escaped = ico_path.to_string_lossy().replace('\\', "\\\\");
    let rc_content = format!(
        r#"1 ICON "{ico_escaped}"

1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEOS 0x40004L
FILETYPE 0x1L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "040904B0"
        BEGIN
            VALUE "CompanyName", "Handfast Contributors\0"
            VALUE "FileDescription", "Handfast KDE Connect Client\0"
            VALUE "FileVersion", "{version}\0"
            VALUE "InternalName", "handfast\0"
            VALUE "OriginalFilename", "handfast.exe\0"
            VALUE "ProductName", "Handfast\0"
            VALUE "ProductVersion", "{version}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0409, 1200
    END
END
"#
    );

    let rc_path = out_dir.join("handfast.rc");
    let res_path = out_dir.join("handfast.res");
    std::fs::write(&rc_path, rc_content).map_err(|e| format!("write handfast.rc: {e}"))?;

    let status = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .status()
        .map_err(|e| format!("spawn {}: {e}", rc_exe.display()))?;
    if !status.success() {
        return Err(format!("rc.exe exited with status {status}"));
    }

    // Link the compiled resource exclusively into the `handfast` binary target
    // so test harnesses and library crates remain unaffected.
    println!(
        "cargo:rustc-link-arg-bin=handfast={}",
        res_path.to_string_lossy()
    );
    Ok(())
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let arch_dir = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        _ => "x64",
    };

    let kits_root = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut versions: Vec<PathBuf> = std::fs::read_dir(&kits_root)
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    versions.sort();
    for version_dir in versions.into_iter().rev() {
        let candidate = version_dir.join(arch_dir).join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }

    let fallback = kits_root.join(arch_dir).join("rc.exe");
    fallback.is_file().then_some(fallback)
}

fn parse_version_triplet(version: &str) -> (u16, u16, u16) {
    let core = version.split(['-', '+']).next().unwrap_or("0.0.0");
    let mut parts = core.split('.');
    let major = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let minor = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    (major, minor, patch)
}
