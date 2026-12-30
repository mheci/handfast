//! Rust developer tasks.

use std::collections::HashSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::atomic::{AtomicU64, Ordering};

use clap::{Parser, Subcommand};
use sha2::{Digest, Sha256};

/// The checksum file the updater reads beside the portable assets.
const SUMS_FILE: &str = "SHA256SUMS";

#[derive(Debug, Parser)]
#[command(name = "xtask", about = "Handfast developer tasks")]
struct Cli {
    #[command(subcommand)]
    task: Task,
}

#[derive(Debug, Subcommand)]
enum Task {
    /// Check formatting.
    Fmt,
    /// Run clippy with warnings denied.
    Clippy,
    /// Run the workspace test suite.
    Test,
    /// Build documentation with warnings denied.
    Doc,
    /// Run fmt, clippy, tests and docs.
    Check,
    /// Build the release binary with the GUI feature (plus WinUI 3 desktop bundle on Windows).
    Build,
    /// Build and stage the Windows WinUI 3 desktop app into `target/release/winui`.
    Winui,
    /// Copy the release binary to `dist/handfast-<target>(.exe)` (plus WinUI 3 zip on Windows).
    Portable,
    /// Build the Debian/Ubuntu package with `packaging/linux/make-deb.sh`.
    Deb {
        /// Package version. Defaults to the workspace version with `-` as `~`.
        #[arg(long)]
        version: Option<String>,
        /// Minimum glibc version for the Depends line (or `auto`).
        #[arg(long, default_value = "2.36")]
        glibc: String,
        /// Distribution label in the file name.
        #[arg(long, default_value = "debian12")]
        label: String,
        /// Output directory.
        #[arg(long, default_value = "dist")]
        out: PathBuf,
    },
    /// Build the Fedora RPM package with `packaging/linux/make-rpm.sh`.
    Rpm {
        /// Package version. Defaults to the workspace version with `-` as `~`.
        #[arg(long)]
        version: Option<String>,
        /// Distribution label in the file name.
        #[arg(long, default_value = "fedora")]
        label: String,
        /// Output directory.
        #[arg(long, default_value = "dist")]
        out: PathBuf,
    },
    /// Build the Arch Linux package with `packaging/linux/make-arch.sh`.
    Arch {
        /// Package version. Defaults to the workspace version with `-` as `_`.
        #[arg(long)]
        version: Option<String>,
        /// Output directory.
        #[arg(long, default_value = "dist")]
        out: PathBuf,
    },
    /// Build the MSI with candle and light from the WiX Toolset.
    Msi {
        /// Output directory.
        #[arg(long, default_value = "dist")]
        out: PathBuf,
    },
    /// Copy the portable binary and build the host's native package.
    Package {
        /// Minimum glibc version for the host's deb package.
        #[arg(long)]
        glibc: Option<String>,
        /// Distribution label for the host's deb package.
        #[arg(long)]
        label: Option<String>,
    },
    /// Write `dist/SHA256SUMS` over every other file in `dist/`.
    Checksums,
    /// Atomically update the release version across workspace Cargo.toml files and WinUI csproj.
    BumpVersion {
        /// Target semantic version (`MAJOR.MINOR.PATCH`).
        version: String,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let success = match cli.task {
        Task::Check => [Task::Fmt, Task::Clippy, Task::Test, Task::Doc]
            .iter()
            .all(run),
        task => run(&task),
    };
    if success {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn run(task: &Task) -> bool {
    match task {
        Task::Build => build_release(),
        Task::Winui => build_winui(),
        Task::Portable => portable(),
        Task::Deb {
            version,
            glibc,
            label,
            out,
        } => deb(version.as_deref(), glibc, label, out),
        Task::Rpm {
            version,
            label,
            out,
        } => rpm(version.as_deref(), label, out),
        Task::Arch { version, out } => arch(version.as_deref(), out),
        Task::Msi { out } => msi(out),
        Task::Package { glibc, label } => {
            portable() && native_package(glibc.as_deref(), label.as_deref())
        }
        Task::Checksums => checksums(),
        Task::BumpVersion { version } => bump_version(version),
        Task::Check => false,
        _ => run_cargo(task),
    }
}

fn build_release() -> bool {
    #[cfg(windows)]
    {
        run_cargo(&Task::Build) && build_winui()
    }
    #[cfg(not(windows))]
    {
        run_cargo(&Task::Build)
    }
}

fn default_winui_self_contained() -> bool {
    match std::env::var("HANDFAST_WINUI_SELF_CONTAINED") {
        Ok(val) => !matches!(
            val.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "no"
        ),
        Err(_) => true,
    }
}

#[cfg(any(windows, test))]
fn is_winui_self_contained(winui_dir: &Path) -> bool {
    if !winui_dir.join("Microsoft.ui.xaml.dll").is_file()
        || !winui_dir.join("Handfast.exe").is_file()
    {
        return false;
    }
    let runtime_cfg = winui_dir.join("Handfast.runtimeconfig.json");
    if runtime_cfg.is_file() {
        // CoreCLR self-contained layout requires all CoreCLR host DLLs and `includedFrameworks`.
        for required in ["coreclr.dll", "hostfxr.dll", "hostpolicy.dll"] {
            if !winui_dir.join(required).is_file() {
                return false;
            }
        }
        return std::fs::read_to_string(&runtime_cfg).is_ok_and(|config| {
            config.contains("\"includedFrameworks\"") && !config.contains("\"framework\"")
        });
    }
    // NativeAOT self-contained layout compiles the .NET runtime directly into `Handfast.exe`
    // (no `Handfast.runtimeconfig.json`, `Handfast.dll`, or `coreclr.dll`).
    !winui_dir.join("Handfast.dll").is_file()
}

/// Remove debug symbol (`.pdb`) files from a staged WinUI bundle so neither
/// the MSI installer nor the portable zip ships debug symbols. Runtime DLLs,
/// `.pri`, `.mui`, `.winmd`, and executable files are never touched.
#[cfg(any(windows, test))]
fn prune_winui_stage_extras(winui_dir: &Path) -> std::io::Result<usize> {
    if !winui_dir.is_dir() {
        return Ok(0);
    }
    let mut removed = 0usize;
    let mut stack = vec![winui_dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("pdb"))
            {
                std::fs::remove_file(&path)?;
                removed += 1;
            }
        }
    }
    Ok(removed)
}

fn build_winui() -> bool {
    build_winui_opts(default_winui_self_contained())
}

fn build_winui_opts(self_contained: bool) -> bool {
    #[cfg(not(windows))]
    {
        let _ = self_contained;
        eprintln!("xtask winui is only supported on Windows");
        false
    }
    #[cfg(windows)]
    {
        let project = Path::new("ui/winui/Handfast.WinUI.csproj");
        if !project.is_file() {
            eprintln!("{} is missing; run xtask from repo root", project.display());
            return false;
        }
        let stage_dir = Path::new("target").join("release").join("winui");
        if stage_dir.exists() {
            if let Err(error) = std::fs::remove_dir_all(&stage_dir) {
                eprintln!("failed to clean {}: {error}", stage_dir.display());
                return false;
            }
        }
        if let Err(error) = std::fs::create_dir_all(&stage_dir) {
            eprintln!("failed to create {}: {error}", stage_dir.display());
            return false;
        }

        let sc_arg = format!("-p:SelfContained={self_contained}");
        println!("publishing WinUI 3 desktop studio ({sc_arg})");
        let status = Command::new("dotnet")
            .args([
                "publish",
                "ui/winui/Handfast.WinUI.csproj",
                "-c",
                "Release",
                "-p:Platform=x64",
                &sc_arg,
                "-o",
            ])
            .arg(&stage_dir)
            .status();
        match status {
            Ok(s) if s.success() => {}
            Ok(s) => {
                eprintln!("dotnet publish failed with {s}");
                return false;
            }
            Err(error) => {
                eprintln!("failed to spawn dotnet: {error}");
                return false;
            }
        }

        // `Handfast.exe` resolves `handfast_daemon.dll` from its parent directory
        // (`INSTALLFOLDER` / `target/release` / portable zip root), so we avoid
        // staging a duplicate copy inside `winui\`.
        if let Err(error) = prune_winui_stage_extras(&stage_dir) {
            eprintln!("failed to prune WinUI stage extras: {error}");
            return false;
        }
        println!("staged WinUI 3 bundle in {}", stage_dir.display());
        true
    }
}

fn run_cargo(task: &Task) -> bool {
    let mut command = Command::new("cargo");
    match task {
        Task::Fmt => {
            command.args(["fmt", "--all", "--", "--check"]);
        }
        Task::Clippy => {
            command.args([
                "clippy",
                "--workspace",
                "--all-targets",
                "--",
                "-D",
                "warnings",
            ]);
        }
        Task::Test => {
            command.args(["test", "--workspace", "--all-targets"]);
        }
        Task::Doc => {
            command
                .env("RUSTDOCFLAGS", "-D warnings")
                .args(["doc", "--workspace", "--no-deps"]);
        }
        Task::Build => {
            command.args([
                "build",
                "--release",
                "--locked",
                "-p",
                "handfast-daemon",
                "--features",
                "gui",
            ]);
            #[cfg(windows)]
            command.args(["-p", "handfast-ffi"]);
        }
        Task::Check
        | Task::Winui
        | Task::Portable
        | Task::Deb { .. }
        | Task::Rpm { .. }
        | Task::Arch { .. }
        | Task::Msi { .. }
        | Task::Package { .. }
        | Task::Checksums
        | Task::BumpVersion { .. } => return false,
    }
    println!("running {task:?}");
    match command.status() {
        Ok(status) if status.success() => true,
        Ok(status) => {
            eprintln!("task failed with {status}");
            false
        }
        Err(error) => {
            eprintln!("failed to spawn cargo: {error}");
            false
        }
    }
}

fn workspace_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

fn deb(version: Option<&str>, glibc: &str, label: &str, out: &Path) -> bool {
    let version = match version {
        Some(version) => version.to_string(),
        None => workspace_version().replace('-', "~"),
    };
    println!("building the deb package");
    match Command::new("bash")
        .args(["packaging/linux/make-deb.sh", &version, glibc, label])
        .arg(out)
        .status()
    {
        Ok(status) if status.success() => true,
        Ok(status) => {
            eprintln!("make-deb.sh failed with {status}");
            false
        }
        Err(error) => {
            eprintln!("failed to spawn bash: {error}");
            false
        }
    }
}

fn rpm(version: Option<&str>, label: &str, out: &Path) -> bool {
    let version = match version {
        Some(version) => version.to_string(),
        None => workspace_version().replace('-', "~"),
    };
    println!("building the rpm package");
    match Command::new("bash")
        .args(["packaging/linux/make-rpm.sh", &version, label])
        .arg(out)
        .status()
    {
        Ok(status) if status.success() => true,
        Ok(status) => {
            eprintln!("make-rpm.sh failed with {status}");
            false
        }
        Err(error) => {
            eprintln!("failed to spawn bash: {error}");
            false
        }
    }
}

fn arch(version: Option<&str>, out: &Path) -> bool {
    let version = match version {
        Some(version) => version.to_string(),
        None => workspace_version().replace('-', "_"),
    };
    println!("building the arch package");
    match Command::new("bash")
        .args(["packaging/linux/make-arch.sh", &version])
        .arg(out)
        .status()
    {
        Ok(status) if status.success() => true,
        Ok(status) => {
            eprintln!("make-arch.sh failed with {status}");
            false
        }
        Err(error) => {
            eprintln!("failed to spawn bash: {error}");
            false
        }
    }
}

/// Verify that a WiX `heat.exe`-harvested fragment contains zero `.pdb` debug
/// symbol references so debug symbols can never slip into the MSI installer.
fn verify_wxs_has_no_pdbs(wxs_path: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(wxs_path)
        .map_err(|error| format!("failed to read {}: {error}", wxs_path.display()))?;
    for (idx, line) in text.lines().enumerate() {
        if line.to_ascii_lowercase().contains(".pdb") {
            return Err(format!(
                "harvested WiX fragment {}:{} still references debug symbols (.pdb): {}",
                wxs_path.display(),
                idx + 1,
                line.trim()
            ));
        }
    }
    Ok(())
}

/// Verify that a WiX `heat.exe`-harvested WinUI fragment bundles the complete
/// self-contained Windows App SDK (and CoreCLR runtime when not NativeAOT) so
/// end users are never prompted to download `.NET Desktop Runtime` manually.
fn verify_wxs_has_self_contained_runtime(wxs_path: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(wxs_path)
        .map_err(|error| format!("failed to read {}: {error}", wxs_path.display()))?;
    let lower = text.to_ascii_lowercase();
    if !lower.contains("microsoft.ui.xaml.dll") {
        return Err(format!(
            "harvested WiX fragment {} is missing required self-contained runtime file `microsoft.ui.xaml.dll`",
            wxs_path.display()
        ));
    }
    // When CoreCLR runtimeconfig is present, require full CoreCLR host DLLs.
    // NativeAOT bundles omit `handfast.runtimeconfig.json` and `handfast.dll`
    // because the runtime is statically compiled into `Handfast.exe`.
    if lower.contains("handfast.runtimeconfig.json") || lower.contains("handfast.dll") {
        for required in [
            "coreclr.dll",
            "hostfxr.dll",
            "hostpolicy.dll",
            "handfast.runtimeconfig.json",
        ] {
            if !lower.contains(required) {
                return Err(format!(
                    "harvested WiX fragment {} is missing required self-contained runtime file `{required}`",
                    wxs_path.display()
                ));
            }
        }
    }
    Ok(())
}

fn copy_dir_excluding_file(src: &Path, dst: &Path, exclude_name: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        if path.is_dir() {
            copy_dir_excluding_file(&path, &dst.join(&name), exclude_name)?;
        } else if !name.to_string_lossy().eq_ignore_ascii_case(exclude_name) {
            std::fs::copy(&path, dst.join(&name))?;
        }
    }
    Ok(())
}

fn msi(out: &Path) -> bool {
    let version = workspace_version()
        .split('-')
        .next()
        .unwrap_or(workspace_version());
    let wxs = Path::new("packaging/windows/handfast.wxs");
    let notices = Path::new("THIRD-PARTY-NOTICES.md");
    if !wxs.is_file() || !notices.is_file() {
        eprintln!("run xtask from the repository root");
        return false;
    }
    let dll = Path::new("target")
        .join("release")
        .join("handfast_daemon.dll");
    let winui_dir = Path::new("target").join("release").join("winui");
    if !dll.is_file() {
        eprintln!(
            "release output {} is missing; run `xtask build` first",
            dll.display()
        );
        return false;
    }
    #[cfg(windows)]
    if !is_winui_self_contained(&winui_dir) && !build_winui_opts(true) {
        return false;
    }
    #[cfg(windows)]
    if !is_winui_self_contained(&winui_dir) {
        eprintln!(
            "WinUI bundle {} is not self-contained (missing Handfast.exe / Microsoft.ui.xaml.dll or CoreCLR includedFrameworks)",
            winui_dir.display()
        );
        return false;
    }
    let unified_exe = winui_dir.join("Handfast.exe");
    if !winui_dir.is_dir() || !unified_exe.is_file() {
        eprintln!(
            "WinUI bundle {} is missing; run `xtask build` first",
            winui_dir.display()
        );
        return false;
    }
    #[cfg(windows)]
    if let Err(error) = prune_winui_stage_extras(&winui_dir) {
        eprintln!("failed to prune WinUI stage extras before MSI harvest: {error}");
        return false;
    }
    let wix_dir = Path::new("target").join("wix");
    let runtime_stage = wix_dir.join("winui_runtime");
    if runtime_stage.exists() {
        let _ = std::fs::remove_dir_all(&runtime_stage);
    }
    for directory in [wix_dir.as_path(), out] {
        if let Err(error) = std::fs::create_dir_all(directory) {
            eprintln!("failed to create {}: {error}", directory.display());
            return false;
        }
    }
    if let Err(error) = copy_dir_excluding_file(&winui_dir, &runtime_stage, "Handfast.exe") {
        eprintln!("failed to stage WinUI runtime files: {error}");
        return false;
    }

    let winui_wxs = wix_dir.join("winui.wxs");
    let wixobj = wix_dir.join("handfast.wixobj");
    let winui_wixobj = wix_dir.join("winui.wixobj");
    let package = out.join(format!("handfast-{version}-x64.msi"));
    let heat = wix_tool("heat.exe");
    let candle = wix_tool("candle.exe");
    let light = wix_tool("light.exe");

    let heat_args = [
        "dir".to_string(),
        runtime_stage.display().to_string(),
        "-nologo".to_string(),
        "-cg".to_string(),
        "WinUIComponents".to_string(),
        "-dr".to_string(),
        "INSTALLFOLDER".to_string(),
        "-ag".to_string(),
        "-scom".to_string(),
        "-sreg".to_string(),
        "-sfrag".to_string(),
        "-srd".to_string(),
        "-var".to_string(),
        "var.WinUIDir".to_string(),
        "-out".to_string(),
        winui_wxs.display().to_string(),
    ];
    if !run_tool(&heat, &heat_args) {
        return false;
    }
    if let Err(error) = verify_wxs_has_no_pdbs(&winui_wxs) {
        eprintln!("{error}");
        return false;
    }
    if let Err(error) = verify_wxs_has_self_contained_runtime(&winui_wxs) {
        eprintln!("{error}");
        return false;
    }

    let candle_args = [
        "-nologo".to_string(),
        "-arch".to_string(),
        "x64".to_string(),
        "-ext".to_string(),
        "WixUtilExtension".to_string(),
        format!("-dVersion={version}"),
        format!("-dBinaryPath={}", unified_exe.display()),
        format!("-dDllPath={}", dll.display()),
        format!("-dNoticesPath={}", notices.display()),
        "-out".to_string(),
        wixobj.display().to_string(),
        wxs.display().to_string(),
    ];
    if !run_tool(&candle, &candle_args) {
        return false;
    }
    let candle_winui_args = [
        "-nologo".to_string(),
        "-arch".to_string(),
        "x64".to_string(),
        format!("-dWinUIDir={}", runtime_stage.display()),
        "-out".to_string(),
        winui_wixobj.display().to_string(),
        winui_wxs.display().to_string(),
    ];
    if !run_tool(&candle, &candle_winui_args) {
        return false;
    }
    // WiX v3's 2009 darice.cub rejects modern Windows App SDK 1.6 MUI LCIDs
    // (ICE03) and flags heat.exe-harvested file-keypath components under
    // per-user LocalAppDataFolder (ICE38, ICE64, ICE91), AllowSameVersionUpgrades
    // (ICE61), and cross-component shortcut targets (ICE69).
    let light_args = [
        "-nologo".to_string(),
        "-ext".to_string(),
        "WixUtilExtension".to_string(),
        "-sice:ICE03".to_string(),
        "-sice:ICE38".to_string(),
        "-sice:ICE61".to_string(),
        "-sice:ICE64".to_string(),
        "-sice:ICE69".to_string(),
        "-sice:ICE91".to_string(),
        "-out".to_string(),
        package.display().to_string(),
        wixobj.display().to_string(),
        winui_wixobj.display().to_string(),
    ];
    if !run_tool(&light, &light_args) {
        return false;
    }
    if let Ok(meta) = std::fs::metadata(&package) {
        let bytes = meta.len();
        let mib = bytes as f64 / (1024.0 * 1024.0);
        println!("wrote {} ({mib:.2} MiB, {bytes} bytes)", package.display());
    }
    true
}

fn run_tool(tool: &Path, args: &[String]) -> bool {
    match Command::new(tool).args(args).status() {
        Ok(status) if status.success() => true,
        Ok(status) => {
            eprintln!("{} failed with {status}", tool.display());
            false
        }
        Err(error) => {
            eprintln!("failed to spawn {}: {error}", tool.display());
            false
        }
    }
}

fn wix_tool(name: &str) -> PathBuf {
    match std::env::var_os("WIX_BIN") {
        Some(directory) if !directory.is_empty() => PathBuf::from(directory).join(name),
        _ => PathBuf::from(name),
    }
}

#[cfg(windows)]
fn native_package(_glibc: Option<&str>, _label: Option<&str>) -> bool {
    msi(Path::new("dist"))
}

#[cfg(unix)]
fn native_package(glibc: Option<&str>, label: Option<&str>) -> bool {
    let (Some(glibc), Some(label)) = (glibc, label) else {
        eprintln!(
            "pass --glibc and --label for the host's deb, for example --glibc 2.39 --label ubuntu24.04"
        );
        return false;
    };
    deb(None, glibc, label, Path::new("dist"))
}

fn portable() -> bool {
    let Some(target) = rustc_host() else {
        eprintln!("failed to read the host triple from rustc -vV");
        return false;
    };
    let suffix = std::env::consts::EXE_SUFFIX;
    #[cfg(windows)]
    let source = {
        let unified = Path::new("target")
            .join("release")
            .join("winui")
            .join("Handfast.exe");
        if unified.is_file() {
            unified
        } else {
            Path::new("target")
                .join("release")
                .join(format!("handfast{suffix}"))
        }
    };
    #[cfg(not(windows))]
    let source = Path::new("target")
        .join("release")
        .join(format!("handfast{suffix}"));
    let dist = Path::new("dist");
    let destination = dist.join(format!("handfast-{target}{suffix}"));
    if let Err(error) = std::fs::create_dir_all(dist) {
        eprintln!("failed to create {}: {error}", dist.display());
        return false;
    }
    match std::fs::copy(&source, &destination) {
        Ok(_) => {
            println!("wrote {}", destination.display());
        }
        Err(error) => {
            eprintln!(
                "failed to copy {} to {}: {error}",
                source.display(),
                destination.display()
            );
            return false;
        }
    }

    #[cfg(windows)]
    {
        let winui_dir = Path::new("target").join("release").join("winui");
        let dll = Path::new("target")
            .join("release")
            .join("handfast_daemon.dll");
        if winui_dir.is_dir() && dll.is_file() {
            if !is_winui_self_contained(&winui_dir) && !build_winui_opts(true) {
                return false;
            }
            if !is_winui_self_contained(&winui_dir) {
                eprintln!(
                    "refusing to package non-self-contained WinUI bundle {}",
                    winui_dir.display()
                );
                return false;
            }
            let zip_path = dist.join(format!("handfast-{target}-winui.zip"));
            let _ = std::fs::remove_file(&zip_path);
            let ps_script = format!(
                "Compress-Archive -Path '{}\\*','{}','THIRD-PARTY-NOTICES.md' -DestinationPath '{}' -Force",
                winui_dir.display(),
                dll.display(),
                zip_path.display()
            );
            match Command::new("powershell")
                .args(["-NoProfile", "-Command", &ps_script])
                .status()
            {
                Ok(status) if status.success() => {
                    println!("wrote {}", zip_path.display());
                }
                Ok(status) => {
                    eprintln!("failed to create WinUI portable zip ({status})");
                    return false;
                }
                Err(error) => {
                    eprintln!("failed to spawn powershell for WinUI zip: {error}");
                    return false;
                }
            }
        }
    }

    true
}

fn checksums() -> bool {
    let dist = Path::new("dist");
    let mut files = Vec::new();
    if let Err(error) = collect_files(dist, &mut files) {
        eprintln!("failed to read {}: {error}", dist.display());
        return false;
    }
    files.sort();

    let mut seen = HashSet::new();
    let mut text = String::new();
    for path in &files {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            eprintln!("{} has no UTF-8 file name", path.display());
            return false;
        };
        if name == SUMS_FILE {
            continue;
        }
        if !seen.insert(name.to_string()) {
            eprintln!("{name} appears in more than one artifact directory");
            return false;
        }
        let digest = match sha256_file(path) {
            Ok(digest) => digest,
            Err(error) => {
                eprintln!("failed to hash {}: {error}", path.display());
                return false;
            }
        };
        text.push_str(&digest);
        text.push_str("  ");
        text.push_str(name);
        text.push('\n');
    }

    let sums = dist.join(SUMS_FILE);
    match std::fs::write(&sums, text) {
        Ok(()) => {
            println!("wrote {} over {} files", sums.display(), seen.len());
            true
        }
        Err(error) => {
            eprintln!("failed to write {}: {error}", sums.display());
            false
        }
    }
}

fn bump_version(version: &str) -> bool {
    match bump_version_at(Path::new("."), version) {
        Ok(updated_files) => {
            println!("bumped version to {version} across {updated_files} manifest(s)");
            true
        }
        Err(error) => {
            eprintln!("bump-version failed: {error}");
            false
        }
    }
}

fn validate_semver(version: &str) -> Result<(), String> {
    let parts: Vec<&str> = version.split('.').collect();
    if parts.len() != 3 {
        return Err(format!(
            "invalid version '{version}': expected strict MAJOR.MINOR.PATCH"
        ));
    }
    for part in parts {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!(
                "invalid version '{version}': '{part}' is not a non-negative integer"
            ));
        }
        if part.len() > 1 && part.starts_with('0') {
            return Err(format!(
                "invalid version '{version}': leading zero in '{part}'"
            ));
        }
        if part.parse::<u64>().is_err() {
            return Err(format!(
                "invalid version '{version}': component '{part}' overflows u64"
            ));
        }
    }
    Ok(())
}

fn detect_newline(content: &str) -> &'static str {
    if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    }
}

fn rewrite_root_cargo_toml(content: &str, version: &str) -> Result<String, String> {
    let newline = detect_newline(content);
    let trailing_newline = content.ends_with('\n');
    let mut in_workspace_package = false;
    let mut updated = false;
    let mut out_lines = Vec::new();

    for raw_line in content.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_workspace_package = trimmed == "[workspace.package]";
            out_lines.push(line.to_string());
            continue;
        }
        if in_workspace_package && !updated {
            if let Some(rest) = trimmed.strip_prefix("version") {
                let rest = rest.trim_start();
                if let Some(after_eq) = rest.strip_prefix('=') {
                    if after_eq.trim_start().starts_with('"') {
                        let indent_len = line.len() - line.trim_start().len();
                        let indent = &line[..indent_len];
                        out_lines.push(format!("{indent}version = \"{version}\""));
                        updated = true;
                        continue;
                    }
                }
            }
        }
        out_lines.push(line.to_string());
    }

    if !updated {
        return Err("missing `version = \"...\"` under `[workspace.package]`".to_string());
    }

    let mut rendered = out_lines.join(newline);
    if trailing_newline {
        rendered.push_str(newline);
    }
    Ok(rendered)
}

fn replace_inline_version_attr(line: &str, version: &str) -> Option<String> {
    let trimmed = line.trim_start();
    if !trimmed.starts_with("handfast-") || trimmed.starts_with('#') {
        return None;
    }
    let brace_start = line.find('{')?;
    let brace_end = line[brace_start..].find('}')? + brace_start;
    let inside = &line[brace_start + 1..brace_end];
    if !inside.contains("path") {
        return None;
    }

    // Locate the `version = "..."` attribute inside `{ ... }`.
    let mut search_offset = 0usize;
    while let Some(rel) = inside[search_offset..].find("version") {
        let key_start = search_offset + rel;
        let prev_ok = key_start == 0
            || matches!(inside.as_bytes()[key_start - 1], b'{' | b',' | b' ' | b'\t');
        let after_key = &inside[key_start + "version".len()..];
        let trimmed_after = after_key.trim_start();
        if prev_ok {
            if let Some(after_eq) = trimmed_after.strip_prefix('=') {
                let ws_before_eq = after_key.len() - trimmed_after.len();
                let trimmed_val = after_eq.trim_start();
                let ws_after_eq = after_eq.len() - trimmed_val.len();
                if let Some(val_rest) = trimmed_val.strip_prefix('"') {
                    let close_quote = val_rest.find('"')?;
                    let quote_open_in_inside =
                        key_start + "version".len() + ws_before_eq + 1 + ws_after_eq;
                    let quote_close_in_inside = quote_open_in_inside + 1 + close_quote;
                    let abs_open = brace_start + 1 + quote_open_in_inside;
                    let abs_close = brace_start + 1 + quote_close_in_inside;
                    let mut updated = String::with_capacity(line.len() + 8);
                    updated.push_str(&line[..abs_open + 1]);
                    updated.push_str(version);
                    updated.push_str(&line[abs_close..]);
                    return Some(updated);
                }
            }
        }
        search_offset = key_start + "version".len();
    }
    None
}

fn rewrite_crate_cargo_toml(content: &str, version: &str) -> (String, usize) {
    let newline = detect_newline(content);
    let trailing_newline = content.ends_with('\n');
    let mut count = 0usize;
    let mut out_lines = Vec::new();

    for raw_line in content.lines() {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(replaced) = replace_inline_version_attr(line, version) {
            count += 1;
            out_lines.push(replaced);
        } else {
            out_lines.push(line.to_string());
        }
    }

    let mut rendered = out_lines.join(newline);
    if trailing_newline {
        rendered.push_str(newline);
    }
    (rendered, count)
}

fn rewrite_csproj_version(content: &str, version: &str) -> Result<String, String> {
    const OPEN: &str = "<Version>";
    const CLOSE: &str = "</Version>";

    let Some(first_open) = content.find(OPEN) else {
        return Err("missing `<Version>...</Version>` in WinUI csproj".to_string());
    };
    let val_start = first_open + OPEN.len();
    let Some(rel_close) = content[val_start..].find(CLOSE) else {
        return Err("unclosed `<Version>` tag in WinUI csproj".to_string());
    };
    let val_end = val_start + rel_close;
    if content[val_end + CLOSE.len()..].contains(OPEN) {
        return Err("multiple `<Version>` tags found in WinUI csproj".to_string());
    }

    let mut updated = String::with_capacity(content.len() + 8);
    updated.push_str(&content[..val_start]);
    updated.push_str(version);
    updated.push_str(&content[val_end..]);
    Ok(updated)
}

fn rewrite_app_manifest_version(content: &str, version: &str) -> Result<String, String> {
    const MARKER: &str = "<assemblyIdentity version=\"";
    let Some(start) = content.find(MARKER) else {
        return Err("missing `<assemblyIdentity version=\"...\"` in app.manifest".to_string());
    };
    let val_start = start + MARKER.len();
    let Some(rel_end) = content[val_start..].find('"') else {
        return Err("unclosed version attribute in app.manifest".to_string());
    };
    let val_end = val_start + rel_end;
    let mut updated = String::with_capacity(content.len() + 8);
    updated.push_str(&content[..val_start]);
    updated.push_str(version);
    updated.push_str(".0");
    updated.push_str(&content[val_end..]);
    Ok(updated)
}

fn write_file_atomic(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static NONCE: AtomicU64 = AtomicU64::new(0);
    let nonce = NONCE.fetch_add(1, Ordering::Relaxed);
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("manifest");
    let temp = target.with_file_name(format!(".{file_name}.{}.{nonce}.tmp", std::process::id()));
    std::fs::write(&temp, bytes)?;
    match std::fs::rename(&temp, target) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            #[cfg(windows)]
            {
                let res = std::fs::write(target, bytes);
                let _ = std::fs::remove_file(&temp);
                res.map_err(|_| rename_err)
            }
            #[cfg(not(windows))]
            {
                let _ = std::fs::remove_file(&temp);
                Err(rename_err)
            }
        }
    }
}

fn bump_version_at(repo_root: &Path, version: &str) -> Result<usize, String> {
    validate_semver(version)?;

    let mut staged_writes: Vec<(PathBuf, String)> = Vec::new();

    let root_toml = repo_root.join("Cargo.toml");
    let root_text = std::fs::read_to_string(&root_toml)
        .map_err(|e| format!("failed to read {}: {e}", root_toml.display()))?;
    let new_root = rewrite_root_cargo_toml(&root_text, version)?;
    staged_writes.push((root_toml, new_root));

    let crates_dir = repo_root.join("crates");
    let entries = std::fs::read_dir(&crates_dir)
        .map_err(|e| format!("failed to read {}: {e}", crates_dir.display()))?;
    let mut crate_manifests: Vec<PathBuf> = Vec::new();
    for entry in entries {
        let entry =
            entry.map_err(|e| format!("failed to read entry in {}: {e}", crates_dir.display()))?;
        let manifest = entry.path().join("Cargo.toml");
        if manifest.is_file() {
            crate_manifests.push(manifest);
        }
    }
    crate_manifests.sort();
    for manifest in crate_manifests {
        let text = std::fs::read_to_string(&manifest)
            .map_err(|e| format!("failed to read {}: {e}", manifest.display()))?;
        let (rewritten, count) = rewrite_crate_cargo_toml(&text, version);
        if count > 0 {
            staged_writes.push((manifest, rewritten));
        }
    }

    let csproj = repo_root
        .join("ui")
        .join("winui")
        .join("Handfast.WinUI.csproj");
    let csproj_text = std::fs::read_to_string(&csproj)
        .map_err(|e| format!("failed to read {}: {e}", csproj.display()))?;
    let new_csproj = rewrite_csproj_version(&csproj_text, version)?;
    staged_writes.push((csproj, new_csproj));

    let app_manifest = repo_root.join("ui").join("winui").join("app.manifest");
    if app_manifest.is_file() {
        let manifest_text = std::fs::read_to_string(&app_manifest)
            .map_err(|e| format!("failed to read {}: {e}", app_manifest.display()))?;
        let new_manifest = rewrite_app_manifest_version(&manifest_text, version)?;
        staged_writes.push((app_manifest, new_manifest));
    }

    let total = staged_writes.len();
    for (path, content) in staged_writes {
        write_file_atomic(&path, content.as_bytes())
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    }
    Ok(total)
}

fn collect_files(directory: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_files(&path, files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(digest.len() * 2);
    for byte in digest.as_slice() {
        text.push(char::from(DIGITS[usize::from(*byte >> 4)]));
        text.push(char::from(DIGITS[usize::from(*byte & 0x0f)]));
    }
    Ok(text)
}

fn rustc_host() -> Option<String> {
    let output = Command::new("rustc").arg("-vV").output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines().find_map(|line| {
        line.strip_prefix("host: ")
            .map(|host| host.trim().to_string())
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    struct ScopedTempDir(PathBuf);

    impl ScopedTempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "handfast-xtask-{label}-{}-{id}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for ScopedTempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn validate_semver_enforces_strict_major_minor_patch() {
        for valid in ["0.3.0", "0.4.0", "1.0.0", "12.34.56"] {
            assert!(validate_semver(valid).is_ok(), "{valid} should be valid");
        }
        for invalid in [
            "",
            "0.3",
            "0.3.0.1",
            "v0.3.0",
            "0.3.0-rc.1",
            "0.3.0+build1",
            "01.2.3",
            "1.02.3",
            "1.2.03",
            "a.b.c",
        ] {
            assert!(
                validate_semver(invalid).is_err(),
                "{invalid} should be rejected"
            );
        }
    }

    #[test]
    fn cli_parses_deb_rpm_arch_msi_and_bump_version_subcommands() {
        let deb = Cli::try_parse_from([
            "xtask", "deb", "--glibc", "auto", "--label", "debian13", "--out", "dist",
        ])
        .expect("parse deb");
        assert!(matches!(
            deb.task,
            Task::Deb { ref glibc, ref label, .. } if glibc == "auto" && label == "debian13"
        ));

        let rpm = Cli::try_parse_from(["xtask", "rpm", "--label", "fedora", "--out", "dist"])
            .expect("parse rpm");
        assert!(matches!(
            rpm.task,
            Task::Rpm { ref label, .. } if label == "fedora"
        ));

        let arch = Cli::try_parse_from(["xtask", "arch", "--out", "dist"]).expect("parse arch");
        assert!(matches!(arch.task, Task::Arch { .. }));

        let bump =
            Cli::try_parse_from(["xtask", "bump-version", "0.4.0"]).expect("parse bump-version");
        assert!(matches!(
            bump.task,
            Task::BumpVersion { ref version } if version == "0.4.0"
        ));
    }

    #[test]
    fn rewrite_helpers_preserve_external_versions_and_line_endings() {
        let root_toml = "[workspace]\nmembers = [\"crates/handfast-daemon\"]\n\n[workspace.package]\nversion = \"0.3.0\"\nedition = \"2021\"\n\n[workspace.dependencies]\nclap = { version = \"4.6.10\", features = [\"derive\"] }\n";
        let updated_root = rewrite_root_cargo_toml(root_toml, "0.4.0").expect("rewrite root");
        assert!(updated_root.contains("[workspace.package]\nversion = \"0.4.0\""));
        assert!(updated_root.contains("clap = { version = \"4.6.10\""));

        let crate_toml = "[package]\nname = \"handfast-daemon\"\nversion.workspace = true\n\n[dependencies]\nhandfast-proto = { path = \"../handfast-proto\", version = \"0.3.0\" }\nrune = { git = \"https://github.com/anomalyco/rune\", optional = true }\n\n[dev-dependencies]\nhandfast-net = { path = \"../handfast-net\", version = \"0.3.0\", features = [\"test-support\"] }\n";
        let (updated_crate, count) = rewrite_crate_cargo_toml(crate_toml, "0.4.0");
        assert_eq!(count, 2);
        assert!(updated_crate
            .contains("handfast-proto = { path = \"../handfast-proto\", version = \"0.4.0\" }"));
        assert!(updated_crate.contains(
            "handfast-net = { path = \"../handfast-net\", version = \"0.4.0\", features = [\"test-support\"] }"
        ));
        assert!(updated_crate
            .contains("rune = { git = \"https://github.com/anomalyco/rune\", optional = true }"));

        let csproj = "<Project Sdk=\"Microsoft.NET.Sdk\">\r\n  <PropertyGroup>\r\n    <Version>0.3.0</Version>\r\n  </PropertyGroup>\r\n  <ItemGroup>\r\n    <PackageReference Include=\"Microsoft.WindowsAppSDK\" Version=\"1.6.250602001\" />\r\n  </ItemGroup>\r\n</Project>\r\n";
        let updated_csproj = rewrite_csproj_version(csproj, "0.4.0").expect("rewrite csproj");
        assert!(updated_csproj.contains("<Version>0.4.0</Version>\r\n"));
        assert!(updated_csproj.contains("Version=\"1.6.250602001\""));
    }

    #[test]
    fn bump_version_at_atomically_updates_temp_repo_tree() {
        let temp = ScopedTempDir::new("bump");
        let root = temp.path();
        std::fs::create_dir_all(root.join("crates/handfast-proto")).unwrap();
        std::fs::create_dir_all(root.join("crates/handfast-daemon")).unwrap();
        std::fs::create_dir_all(root.join("ui/winui")).unwrap();

        std::fs::write(
            root.join("Cargo.toml"),
            "[workspace.package]\nversion = \"0.3.0\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("crates/handfast-proto/Cargo.toml"),
            "[package]\nname = \"handfast-proto\"\nversion.workspace = true\n",
        )
        .unwrap();
        std::fs::write(
            root.join("crates/handfast-daemon/Cargo.toml"),
            "[package]\nname = \"handfast-daemon\"\n[dependencies]\nhandfast-proto = { path = \"../handfast-proto\", version = \"0.3.0\" }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("ui/winui/Handfast.WinUI.csproj"),
            "<Project><PropertyGroup><Version>0.3.0</Version></PropertyGroup></Project>\n",
        )
        .unwrap();

        // Invalid semver leaves every file untouched.
        assert!(bump_version_at(root, "v0.4.0").is_err());
        assert!(std::fs::read_to_string(root.join("Cargo.toml"))
            .unwrap()
            .contains("\"0.3.0\""));

        let count = bump_version_at(root, "0.4.1").expect("bump succeeds");
        assert_eq!(count, 3);
        assert!(std::fs::read_to_string(root.join("Cargo.toml"))
            .unwrap()
            .contains("version = \"0.4.1\""));
        assert!(
            std::fs::read_to_string(root.join("crates/handfast-daemon/Cargo.toml"))
                .unwrap()
                .contains("version = \"0.4.1\"")
        );
        assert!(
            std::fs::read_to_string(root.join("ui/winui/Handfast.WinUI.csproj"))
                .unwrap()
                .contains("<Version>0.4.1</Version>")
        );
    }

    #[test]
    fn is_winui_self_contained_accepts_native_aot_and_self_contained_coreclr() {
        let temp = ScopedTempDir::new("self-contained");
        let dir = temp.path();
        assert!(!is_winui_self_contained(dir));

        // NativeAOT self-contained layout: `Handfast.exe` + `Microsoft.ui.xaml.dll`,
        // no `Handfast.runtimeconfig.json` and no `Handfast.dll`.
        std::fs::write(dir.join("Handfast.exe"), b"pe").unwrap();
        std::fs::write(dir.join("Microsoft.ui.xaml.dll"), b"pe").unwrap();
        assert!(is_winui_self_contained(dir));

        // Leftover coreclr/hostfxr with a framework-dependent runtimeconfig must return false.
        for file in ["coreclr.dll", "hostfxr.dll", "hostpolicy.dll"] {
            std::fs::write(dir.join(file), b"pe").unwrap();
        }
        std::fs::write(
            dir.join("Handfast.runtimeconfig.json"),
            r#"{"runtimeOptions":{"framework":{"name":"Microsoft.NETCore.App"}}}"#,
        )
        .unwrap();
        assert!(!is_winui_self_contained(dir));

        // Self-contained CoreCLR runtimeconfig carries `includedFrameworks` and no external `framework`.
        std::fs::write(
            dir.join("Handfast.runtimeconfig.json"),
            r#"{"runtimeOptions":{"includedFrameworks":[{"name":"Microsoft.NETCore.App"}]}}"#,
        )
        .unwrap();
        assert!(is_winui_self_contained(dir));

        // Removing any core runtime DLL invalidates CoreCLR self-containment.
        std::fs::remove_file(dir.join("hostpolicy.dll")).unwrap();
        assert!(!is_winui_self_contained(dir));
    }

    #[test]
    fn verify_wxs_has_self_contained_runtime_requires_dotnet_and_wasdk_files() {
        let temp = ScopedTempDir::new("wxs-runtime-check");
        // NativeAOT fragment only needs Windows App SDK runtime (no runtimeconfig/coreclr).
        let aot = temp.path().join("aot.wxs");
        std::fs::write(
            &aot,
            "<Wix><Fragment><Component><File Source=\"$(var.WinUIDir)\\Microsoft.ui.xaml.dll\" /></Component></Fragment></Wix>\n",
        )
        .unwrap();
        assert!(verify_wxs_has_self_contained_runtime(&aot).is_ok());

        let complete = temp.path().join("complete.wxs");
        std::fs::write(
            &complete,
            concat!(
                "<Wix><Fragment><Component>",
                "<File Source=\"$(var.WinUIDir)\\coreclr.dll\" />",
                "<File Source=\"$(var.WinUIDir)\\hostfxr.dll\" />",
                "<File Source=\"$(var.WinUIDir)\\hostpolicy.dll\" />",
                "<File Source=\"$(var.WinUIDir)\\Microsoft.ui.xaml.dll\" />",
                "<File Source=\"$(var.WinUIDir)\\Handfast.runtimeconfig.json\" />",
                "</Component></Fragment></Wix>\n",
            ),
        )
        .unwrap();
        assert!(verify_wxs_has_self_contained_runtime(&complete).is_ok());

        let missing = temp.path().join("missing.wxs");
        std::fs::write(
            &missing,
            "<Wix><Fragment><Component><File Source=\"$(var.WinUIDir)\\Handfast.exe\" /></Component></Fragment></Wix>\n",
        )
        .unwrap();
        let err = verify_wxs_has_self_contained_runtime(&missing)
            .expect_err("must reject missing Microsoft.ui.xaml.dll");
        assert!(err.contains("microsoft.ui.xaml.dll"));

        let half_coreclr = temp.path().join("half_coreclr.wxs");
        std::fs::write(
            &half_coreclr,
            "<Wix><Fragment><Component><File Source=\"$(var.WinUIDir)\\Microsoft.ui.xaml.dll\" /><File Source=\"$(var.WinUIDir)\\Handfast.runtimeconfig.json\" /></Component></Fragment></Wix>\n",
        )
        .unwrap();
        let err = verify_wxs_has_self_contained_runtime(&half_coreclr)
            .expect_err("must reject CoreCLR without coreclr.dll");
        assert!(err.contains("coreclr.dll"));
    }

    #[test]
    fn prune_winui_stage_extras_removes_pdbs_only() {
        let temp = ScopedTempDir::new("prune-winui");
        let dir = temp.path();
        let nested = dir.join("en-US");
        std::fs::create_dir_all(&nested).unwrap();

        let keep_files = [
            dir.join("Handfast.exe"),
            dir.join("handfast_daemon.dll"),
            dir.join("resources.pri"),
            nested.join("Microsoft.ui.xaml.dll.mui"),
        ];
        for file in &keep_files {
            std::fs::write(file, b"keep").unwrap();
        }
        let pdb_root = dir.join("Handfast.pdb");
        let pdb_nested = nested.join("extra.PDB");
        std::fs::write(&pdb_root, b"symbols").unwrap();
        std::fs::write(&pdb_nested, b"symbols").unwrap();

        let removed = prune_winui_stage_extras(dir).expect("prune succeeds");
        assert_eq!(removed, 2);
        assert!(!pdb_root.exists());
        assert!(!pdb_nested.exists());
        for file in &keep_files {
            assert!(
                file.is_file(),
                "runtime asset preserved: {}",
                file.display()
            );
        }
    }

    #[test]
    fn verify_wxs_has_no_pdbs_rejects_pdb_entries() {
        let temp = ScopedTempDir::new("wxs-pdb-check");
        let clean = temp.path().join("clean.wxs");
        std::fs::write(
            &clean,
            "<Wix><Fragment><Component><File Source=\"$(var.WinUIDir)\\Handfast.exe\" /></Component></Fragment></Wix>\n",
        )
        .unwrap();
        assert!(verify_wxs_has_no_pdbs(&clean).is_ok());

        let dirty = temp.path().join("dirty.wxs");
        std::fs::write(
            &dirty,
            "<Wix><Fragment><Component><File Source=\"$(var.WinUIDir)\\Handfast.PDB\" /></Component></Fragment></Wix>\n",
        )
        .unwrap();
        let err = verify_wxs_has_no_pdbs(&dirty).expect_err("must reject .pdb entry");
        assert!(err.contains(".pdb"));
    }

    #[test]
    fn handfast_wxs_enforces_packaging_and_upgrade_invariants() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("xtask sits directly under repo root");
        let wxs = repo_root.join("packaging/windows/handfast.wxs");
        let text = std::fs::read_to_string(&wxs).expect("read packaging/windows/handfast.wxs");

        for required in [
            "CompressionLevel=\"high\"",
            "InstallScope=\"perUser\"",
            "ENABLE_AUTOSTART",
            "REINSTALLMODE",
            "Value=\"amus\"",
            "CloseHandfastWinUI",
            "ServiceStop",
            "service install --no-start",
            "LaunchHandfast",
            "Return=\"asyncNoWait\"",
            "WixQuietExec64",
            "Target=\"[INSTALLFOLDER]Handfast.exe\"",
            "SendToFolder",
            "SendToShortcut",
            "Arguments=\"--send-to\"",
            "ARPPRODUCTICON",
            "AllowSameVersionUpgrades=\"yes\"",
        ] {
            assert!(
                text.contains(required),
                "packaging/windows/handfast.wxs is missing required invariant `{required}`"
            );
        }
    }
}
