//! Command-line interface and daemon entrypoint shared by both the standalone
//! `handfast` binary (Linux/dev) and the unified Windows `Handfast.exe` binary
//! (via `handfast_cli_main` in `handfast-ffi`).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use clap::{ArgGroup, CommandFactory, Parser, Subcommand};
use handfast_proto::DeviceId;
use handfast_runtime::PluginAction;
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use crate::control::{ControlClient, ControlError, DaemonStatus, PairingSummary};
use crate::doctor::run_doctor;
use crate::service::{Service, SystemCommands};
use crate::update::{Authenticode, GitHub, Updater};
use crate::{
    default_data_dir, no_subcommand, parse_tcp_port, run, DaemonArgs, NoSubcommand,
    DEFAULT_TCP_PORT, SHUTDOWN_GRACE,
};

const LOG_ROTATE_BYTES: u64 = 5 * 1024 * 1024;

#[derive(Debug, Parser)]
#[command(name = "handfast", version, about = "Handfast")]
struct Cli {
    /// State directory. Defaults to the platform data directory.
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the daemon.
    Daemon(DaemonArgs),
    /// Send a file, text snippet, or URL to a connected device.
    Share(ShareArgs),
    /// Accept, reject, initiate, or remove device pairing.
    Pair(PairArgs),
    /// Send a ping to a connected paired device.
    Ping(PingArgs),
    /// Ring a connected paired device (Find My Phone).
    #[command(alias = "findmyphone")]
    Ring(RingArgs),
    /// Send a remote plugin action (MPRIS, RunCommand, Volume, SFTP, Contacts).
    Remote(RemoteArgs),
    /// Print the running daemon's status.
    Status(StatusArgs),
    /// Run local environment and daemon health diagnostics.
    Doctor(DoctorArgs),
    /// Install and control the per-user autostart service.
    Service(ServiceArgs),
    /// Check for and install a newer release.
    Update(UpdateArgs),
    /// Open the Handfast window.
    Gui(GuiArgs),
    /// Print this device's identity packet and exit.
    Identity(IdentityArgs),
    /// Print the version.
    Version,
}

#[derive(Debug, Parser)]
#[command(group(ArgGroup::new("payload").required(true)))]
struct ShareArgs {
    /// Device ID of the connected peer.
    #[arg(long, value_parser = parse_device_id)]
    device: DeviceId,

    /// Local file to send.
    #[arg(group = "payload")]
    path: Option<PathBuf>,

    /// Plain text to share to the peer's clipboard.
    #[arg(long, group = "payload")]
    text: Option<String>,

    /// Safe http/https/mailto URL to open on the peer.
    #[arg(long, group = "payload")]
    url: Option<String>,
}

#[derive(Debug, Parser)]
#[command(group(ArgGroup::new("answer").required(true)))]
struct PairArgs {
    /// Accept the pairing request from this device ID.
    #[arg(long, value_name = "DEVICE_ID", group = "answer")]
    accept: Option<String>,

    /// Reject the pairing request from this device ID.
    #[arg(long, value_name = "DEVICE_ID", group = "answer")]
    reject: Option<String>,

    /// Initiate an outbound pairing request to this connected device ID.
    #[arg(long, value_name = "DEVICE_ID", group = "answer")]
    request: Option<String>,

    /// Unpair this device ID (or cancel a pending pairing request).
    #[arg(long, value_name = "DEVICE_ID", group = "answer")]
    unpair: Option<String>,
}

#[derive(Debug, Parser)]
struct PingArgs {
    /// Device ID of the connected paired peer.
    #[arg(long, value_parser = parse_device_id)]
    device: DeviceId,

    /// Optional message body to include in the ping.
    #[arg(long)]
    message: Option<String>,
}

#[derive(Debug, Parser)]
struct RingArgs {
    /// Device ID of the connected paired peer.
    #[arg(long, value_parser = parse_device_id)]
    device: DeviceId,
}

#[derive(Debug, Parser, Default)]
struct GuiArgs {
    /// Start hidden in the system tray instead of opening the main window immediately.
    #[arg(long, alias = "tray")]
    minimized: bool,
}

#[derive(Debug, Parser)]
struct RemoteArgs {
    /// Device ID of the connected paired peer.
    #[arg(long, value_parser = parse_device_id)]
    device: DeviceId,

    #[command(subcommand)]
    action: RemoteCommand,
}

#[derive(Debug, Subcommand)]
enum RemoteCommand {
    /// Request the peer's MPRIS player list.
    MprisList,
    /// Request now-playing metadata and volume for one remote MPRIS player.
    MprisState {
        /// Remote player name.
        #[arg(long)]
        player: String,
    },
    /// Send a transport action (Play, Pause, PlayPause, Stop, Next, Previous, FastForward, Rewind).
    MprisControl {
        /// Remote player name.
        #[arg(long)]
        player: String,
        /// Wire action name.
        #[arg(long)]
        action: String,
    },
    /// Set volume (0-100) on a remote MPRIS player.
    MprisVolume {
        /// Remote player name.
        #[arg(long)]
        player: String,
        /// Volume percentage 0..=100.
        #[arg(long)]
        volume: u8,
    },
    /// Seek a remote MPRIS player by signed milliseconds.
    MprisSeek {
        /// Remote player name.
        #[arg(long)]
        player: String,
        /// Signed seek offset in milliseconds.
        #[arg(long, allow_hyphen_values = true)]
        offset_ms: i64,
    },
    /// Run a remote command advertised by the peer.
    Command {
        /// Remote command key.
        #[arg(long)]
        key: String,
    },
    /// Set volume (0-100) on a remote audio sink.
    Volume {
        /// Remote sink name.
        #[arg(long)]
        sink: String,
        /// Volume percentage 0..=100.
        #[arg(long)]
        volume: u8,
    },
    /// Mute or unmute a remote audio sink.
    Mute {
        /// Remote sink name.
        #[arg(long)]
        sink: String,
        /// Unmute instead of mutating to muted.
        #[arg(long)]
        unmute: bool,
    },
    /// Ask the peer to start its SFTP server for browsing.
    Sftp,
    /// Request contact UIDs and timestamps from the peer.
    ContactsSync,
}

#[derive(Debug, Parser)]
struct StatusArgs {
    /// Print the status as JSON.
    #[arg(long)]
    json: bool,
}

#[derive(Debug, Parser)]
struct DoctorArgs {
    /// Print the diagnostic report as JSON.
    #[arg(long)]
    json: bool,
    /// Compact `state.db` in place when the daemon is not running.
    #[arg(long)]
    compact_store: bool,
}

#[derive(Debug, Parser)]
struct IdentityArgs {
    /// TCP port advertised in the packet, in the KDE Connect range 1716-1764.
    #[arg(long, default_value_t = DEFAULT_TCP_PORT, value_parser = parse_tcp_port)]
    tcp_port: u16,
}

#[derive(Debug, Parser)]
struct ServiceArgs {
    #[command(subcommand)]
    command: ServiceCommand,
}

#[derive(Debug, Subcommand)]
enum ServiceCommand {
    /// Install the per-user autostart service (and start it unless `--no-start` is passed).
    Install {
        /// Register autostart without immediately starting the daemon process.
        #[arg(long)]
        no_start: bool,
    },
    /// Stop and remove the per-user autostart service.
    Uninstall,
    /// Start the installed service.
    Start,
    /// Stop the daemon and the service.
    Stop,
    /// Print whether the service is installed and running.
    Status,
}

#[derive(Debug, Parser)]
struct UpdateArgs {
    /// Emit structured JSON output instead of plain text.
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: UpdateCommand,
}

#[derive(Debug, Subcommand)]
enum UpdateCommand {
    /// Print whether a newer release exists.
    Check,
    /// Download, verify and install the latest release.
    Apply,
}

fn parse_device_id(value: &str) -> Result<DeviceId, String> {
    DeviceId::new(value).map_err(|error| error.to_string())
}

/// Attach to the parent console on Windows when the unified WinExe GUI binary
/// is invoked interactively from a shell without redirected stdio.
///
/// Leaves redirected pipes/files untouched and skips headless `daemon --log-file`
/// invocations so background daemons never allocate or disturb any terminal.
#[cfg(windows)]
#[allow(unsafe_code)]
fn attach_parent_console_if_needed(attach_console: bool) {
    if !attach_console {
        return;
    }
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Console::{
        AttachConsole, GetConsoleWindow, GetStdHandle, ATTACH_PARENT_PROCESS, STD_ERROR_HANDLE,
        STD_OUTPUT_HANDLE,
    };

    // SAFETY: Standard Win32 console query/attach calls with no borrowed pointers.
    unsafe {
        if !GetConsoleWindow().is_null() {
            return;
        }
        let out = GetStdHandle(STD_OUTPUT_HANDLE);
        let err = GetStdHandle(STD_ERROR_HANDLE);
        let no_out = out.is_null() || out == INVALID_HANDLE_VALUE;
        let no_err = err.is_null() || err == INVALID_HANDLE_VALUE;
        if no_out && no_err {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(not(windows))]
fn attach_parent_console_if_needed(_attach_console: bool) {}

/// Run the full Handfast CLI and return a standard `ExitCode`.
pub fn run_cli() -> ExitCode {
    let code = run_cli_exit_code(false);
    ExitCode::from(u8::try_from(code).unwrap_or(1))
}

/// Run the full Handfast CLI from `std::env::args_os()` and return a numeric
/// process exit code (`0` success, `1` runtime failure, `2` usage/parse error).
///
/// When `attach_parent_console` is `true` (used by the unified Windows WinExe
/// binary via `handfast_cli_main`), attaches to the parent terminal for
/// interactive CLI commands while leaving redirected pipes and headless
/// `daemon --log-file` untouched.
#[must_use]
pub fn run_cli_exit_code(attach_parent_console: bool) -> i32 {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            attach_parent_console_if_needed(attach_parent_console);
            let _ = error.print();
            return error.exit_code();
        }
    };

    let is_headless_daemon = matches!(
        &cli.command,
        Some(Command::Daemon(args)) if args.log_file.is_some() && !args.print_identity
    );
    if !is_headless_daemon {
        attach_parent_console_if_needed(attach_parent_console);
    }

    if let Ok(exe) = std::env::current_exe() {
        let _ = crate::update::cleanup_old(&exe);
    }
    let Some(command) = cli.command else {
        return match no_subcommand() {
            NoSubcommand::Gui => run_gui(cli.data_dir, true, false),
            NoSubcommand::Help => print_help(),
        };
    };
    match command {
        Command::Version => {
            println!(
                "handfast {} ({})",
                env!("CARGO_PKG_VERSION"),
                env!("HANDFAST_TARGET")
            );
            0
        }
        Command::Identity(args) => {
            let args = DaemonArgs {
                data_dir: cli.data_dir,
                tcp_port: args.tcp_port,
                print_identity: true,
                ..DaemonArgs::default()
            };
            run_daemon(args)
        }
        Command::Daemon(mut args) => {
            args.data_dir = cli.data_dir;
            if args.log_file.is_some() && !args.print_identity {
                crate::service::hide_console_when_alone();
            }
            if let Err(error) = init_tracing(args.log_file.as_deref()) {
                return fail(error);
            }
            run_daemon(args)
        }
        Command::Share(args) => {
            let data_dir = cli.data_dir.unwrap_or_else(default_data_dir);
            run_share(args, data_dir)
        }
        Command::Pair(args) => {
            let data_dir = cli.data_dir.unwrap_or_else(default_data_dir);
            run_pair(args, data_dir)
        }
        Command::Ping(args) => {
            let data_dir = cli.data_dir.unwrap_or_else(default_data_dir);
            run_plugin_action(
                args.device,
                PluginAction::Ping {
                    message: args.message,
                },
                "ping sent",
                data_dir,
            )
        }
        Command::Ring(args) => {
            let data_dir = cli.data_dir.unwrap_or_else(default_data_dir);
            run_plugin_action(
                args.device,
                PluginAction::FindMyPhone,
                "ring request sent",
                data_dir,
            )
        }
        Command::Remote(args) => {
            let data_dir = cli.data_dir.unwrap_or_else(default_data_dir);
            let action = match args.action {
                RemoteCommand::MprisList => PluginAction::MprisListPlayers,
                RemoteCommand::MprisState { player } => {
                    PluginAction::MprisRequestNowPlaying { player }
                }
                RemoteCommand::MprisControl { player, action } => {
                    PluginAction::MprisControl { player, action }
                }
                RemoteCommand::MprisVolume { player, volume } => {
                    PluginAction::MprisSetVolume { player, volume }
                }
                RemoteCommand::MprisSeek { player, offset_ms } => {
                    PluginAction::MprisSeek { player, offset_ms }
                }
                RemoteCommand::Command { key } => PluginAction::RemoteCommandRun { key },
                RemoteCommand::Volume { sink, volume } => {
                    PluginAction::RemoteVolumeSet { name: sink, volume }
                }
                RemoteCommand::Mute { sink, unmute } => PluginAction::RemoteVolumeMute {
                    name: sink,
                    muted: !unmute,
                },
                RemoteCommand::Sftp => PluginAction::SftpStartBrowsing,
                RemoteCommand::ContactsSync => PluginAction::ContactsSync,
            };
            run_plugin_action(args.device, action, "remote action sent", data_dir)
        }
        Command::Status(args) => {
            let data_dir = cli.data_dir.unwrap_or_else(default_data_dir);
            run_status(args, data_dir)
        }
        Command::Doctor(args) => {
            let data_dir = cli.data_dir.unwrap_or_else(default_data_dir);
            run_doctor_cli(args, data_dir)
        }
        Command::Service(args) => {
            let data_dir = cli.data_dir.unwrap_or_else(default_data_dir);
            run_service(args, data_dir)
        }
        Command::Update(args) => {
            let data_dir = cli.data_dir.unwrap_or_else(default_data_dir);
            run_update(args, data_dir)
        }
        Command::Gui(args) => run_gui(cli.data_dir, false, args.minimized),
    }
}

#[cfg(all(feature = "gui", not(windows)))]
fn run_gui(data_dir: Option<PathBuf>, hide_console: bool, minimized: bool) -> i32 {
    let data_dir = data_dir.unwrap_or_else(default_data_dir);
    if crate::gui::run_with_options(data_dir, hide_console, minimized) == ExitCode::SUCCESS {
        0
    } else {
        1
    }
}

#[cfg(all(feature = "gui", windows))]
fn run_gui(data_dir: Option<PathBuf>, hide_console: bool, minimized: bool) -> i32 {
    let data_dir = data_dir.unwrap_or_else(default_data_dir);
    if crate::winui::launch(data_dir, hide_console, minimized) == ExitCode::SUCCESS {
        0
    } else {
        1
    }
}

#[cfg(not(feature = "gui"))]
fn run_gui(_data_dir: Option<PathBuf>, _hide_console: bool, _minimized: bool) -> i32 {
    eprintln!("handfast: this build has no GUI; build with --features gui");
    2
}

/// Print the command help to stderr and exit 2, as clap does for a missing
/// subcommand.
fn print_help() -> i32 {
    let mut command = Cli::command();
    let _ = command.write_help(&mut std::io::stderr());
    2
}

fn run_daemon(args: DaemonArgs) -> i32 {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(6)
        .thread_keep_alive(Duration::from_secs(10))
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => return fail(error),
    };
    let result = runtime.block_on(run(args, shutdown_signal()));
    // A pending terminal read runs on a blocking thread. Bound runtime
    // shutdown so a prompt cannot hold the process open.
    runtime.shutdown_timeout(SHUTDOWN_GRACE);
    report(result)
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => {
                eprintln!("handfast: cannot listen for SIGTERM: {error}");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

fn run_share(args: ShareArgs, data_dir: PathBuf) -> i32 {
    let client = match ControlClient::new(data_dir) {
        Ok(client) => client,
        Err(error) => return fail(error),
    };
    let device = args.device;
    let result = if let Some(path) = args.path {
        client
            .share_file(&device, path)
            .map(|bytes| println!("sent {bytes} bytes to {device}"))
    } else if let Some(text) = args.text {
        client
            .plugin_action(&device, PluginAction::ShareText { text })
            .map(|()| println!("shared text to {device}"))
    } else if let Some(url) = args.url {
        client
            .plugin_action(&device, PluginAction::ShareUrl { url })
            .map(|()| println!("shared url to {device}"))
    } else {
        Err(ControlError::Remote(
            "share needs a file path, --text, or --url".to_string(),
        ))
    };
    match result {
        Ok(()) => 0,
        Err(error) => fail(error),
    }
}

fn run_plugin_action(
    device: DeviceId,
    action: PluginAction,
    label: &str,
    data_dir: PathBuf,
) -> i32 {
    let client = match ControlClient::new(data_dir) {
        Ok(client) => client,
        Err(error) => return fail(error),
    };
    match client.plugin_action(&device, action) {
        Ok(()) => {
            println!("{label} to {device}");
            0
        }
        Err(error) => fail(error),
    }
}

fn run_pair(args: PairArgs, data_dir: PathBuf) -> i32 {
    let client = match ControlClient::new(data_dir) {
        Ok(client) => client,
        Err(error) => return fail(error),
    };
    let result = if let Some(device_id) = args.accept {
        send_pair(&client, &device_id, true)
    } else if let Some(device_id) = args.reject {
        send_pair(&client, &device_id, false)
    } else if let Some(device_id) = args.request {
        parse_pair_device_id(&device_id).and_then(|id| {
            client.pair_request(&id).map(|verification_key| {
                format!("pairing requested for {device_id} (verification key: {verification_key})")
            })
        })
    } else if let Some(device_id) = args.unpair {
        parse_pair_device_id(&device_id)
            .and_then(|id| client.unpair(&id).map(|()| format!("unpaired {device_id}")))
    } else {
        return fail("pair needs --accept, --reject, --request, or --unpair <device-id>");
    };
    match result {
        Ok(message) => {
            println!("{message}");
            0
        }
        Err(error) => fail(error),
    }
}

fn parse_pair_device_id(raw: &str) -> Result<DeviceId, ControlError> {
    DeviceId::new(raw).map_err(|_| ControlError::Remote(format!("{raw} is not a device ID")))
}

fn send_pair(
    client: &ControlClient,
    device_id: &str,
    accept: bool,
) -> Result<String, ControlError> {
    let id = parse_pair_device_id(device_id)?;
    let status = client.status()?;
    let Some(fingerprint) = pending_fingerprint(&status.pending_pairings, id.as_str()) else {
        return Err(ControlError::Remote(format!(
            "no pairing request from {device_id}"
        )));
    };
    client.pairing_decision(&id, accept, fingerprint)?;
    let answer = if accept { "accepted" } else { "rejected" };
    Ok(format!("pairing {answer} for {device_id}"))
}

/// The fingerprint of the pending row for `device_id`, so a stale command
/// cannot answer a newer prompt.
fn pending_fingerprint<'a>(pending: &'a [PairingSummary], device_id: &str) -> Option<&'a str> {
    pending
        .iter()
        .find(|pairing| pairing.device_id.as_str() == device_id)
        .map(|pairing| pairing.fingerprint.as_str())
}

fn run_status(args: StatusArgs, data_dir: PathBuf) -> i32 {
    let client = match ControlClient::new(data_dir) {
        Ok(client) => client,
        Err(error) => return fail(error),
    };
    let status = match client.status() {
        Ok(status) => status,
        Err(error) => return fail(error),
    };
    if args.json {
        match serde_json::to_string_pretty(&status) {
            Ok(rendered) => println!("{rendered}"),
            Err(error) => return fail(error),
        }
    } else {
        print_status(&status);
    }
    0
}

fn print_status(status: &DaemonStatus) {
    println!("version: {}", status.version);
    println!("pid: {}", status.pid);
    println!("uptime: {}s", status.uptime_secs);
    println!("device id: {}", status.identity.device_id);
    println!("device name: {}", status.identity.device_name);
    println!("device type: {}", status.identity.device_type);
    println!("fingerprint: {}", status.identity.fingerprint);
    println!("tcp port: {}", status.identity.tcp_port);
    println!("incoming dir: {}", status.incoming_dir.display());
    println!("connected: {}", status.connected.len());
    for device in &status.connected {
        println!(
            "  {}  {}  {}",
            device.device_id, device.device_name, device.device_type
        );
    }
    println!("paired: {}", status.paired.len());
    for device in &status.paired {
        let link = if device.connected {
            "connected"
        } else {
            "offline"
        };
        println!(
            "  {}  {}  {}  {}",
            device.device_id, device.device_name, device.device_type, link
        );
    }
    println!("pairing requests: {}", status.pending_pairings.len());
    for pairing in &status.pending_pairings {
        match pairing.verification_key.as_deref() {
            Some(key) => println!(
                "  {}  {}  {}  key={}",
                pairing.device_id, pairing.device_name, pairing.fingerprint, key
            ),
            None => println!(
                "  {}  {}  {}",
                pairing.device_id, pairing.device_name, pairing.fingerprint
            ),
        }
    }
    println!("transfers: {}", status.transfers.len());
    for transfer in &status.transfers {
        let total = transfer
            .total
            .map_or_else(|| "?".to_string(), |total| total.to_string());
        println!(
            "  {}  {}  {}/{}",
            transfer.device_id, transfer.transfer_id, transfer.bytes, total
        );
    }
    if status.truncated {
        println!("truncated: true");
    }
}

fn run_service(args: ServiceArgs, data_dir: PathBuf) -> i32 {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return fail(error),
    };
    let log = data_dir.join("handfast.log");
    let commands = SystemCommands;
    let service = match Service::new(exe, data_dir.clone(), log, &commands) {
        Ok(service) => service,
        Err(error) => return fail(error),
    };
    let control = match ControlClient::new(data_dir) {
        Ok(control) => control,
        Err(error) => return fail(error),
    };

    let result = match args.command {
        ServiceCommand::Install { no_start } => service
            .install_with_start(&control, !no_start)
            .map(|notes| {
                for note in notes {
                    println!("{note}");
                }
            }),
        ServiceCommand::Uninstall => service.uninstall(),
        ServiceCommand::Start => service.start(&control),
        ServiceCommand::Stop => service.stop(&control),
        ServiceCommand::Status => {
            let status = service.status(&control);
            println!("{status}");
            return i32::from(!status.running);
        }
    };
    match result {
        Ok(()) => 0,
        Err(error) => fail(error),
    }
}

fn run_update(args: UpdateArgs, data_dir: PathBuf) -> i32 {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(error) => return fail(error),
    };
    let commands = SystemCommands;
    let log = data_dir.join("handfast.log");
    let service = match Service::new(exe.clone(), data_dir.clone(), log, &commands) {
        Ok(service) => service,
        Err(error) => return fail(error),
    };
    let control = match ControlClient::new(data_dir) {
        Ok(control) => control,
        Err(error) => return fail(error),
    };
    let source = GitHub::new();
    let verifier = Authenticode;
    let updater = Updater::new(&source, &verifier, &control, &service);

    let result = match args.command {
        UpdateCommand::Check => updater.check().map(|check| {
            if args.json {
                let payload = serde_json::json!({
                    "current": check.current.to_string(),
                    "latest": check.latest.to_string(),
                    "asset": check.asset,
                    "asset_available": check.asset_available,
                    "update_available": check.update_available(),
                    "summary": check.to_string(),
                });
                println!("{payload}");
            } else {
                println!("{check}");
            }
        }),
        UpdateCommand::Apply => updater.apply(&exe).map(|applied| {
            if args.json {
                let payload = serde_json::json!({
                    "version": applied.version.to_string(),
                    "asset": applied.asset,
                    "restarted": applied.restarted,
                    "installer_launched": applied.installer_launched,
                    "summary": applied.to_string(),
                });
                println!("{payload}");
            } else {
                println!("{applied}");
            }
        }),
    };
    match result {
        Ok(()) => 0,
        Err(error) => fail(error),
    }
}

fn report(result: Result<(), Box<dyn std::error::Error + Send + Sync>>) -> i32 {
    match result {
        Ok(()) => 0,
        Err(error) => fail(error),
    }
}

fn fail(error: impl std::fmt::Display) -> i32 {
    eprintln!("handfast: {error}");
    1
}

fn run_doctor_cli(args: DoctorArgs, data_dir: PathBuf) -> i32 {
    let report = run_doctor(&data_dir, args.compact_store);
    if args.json {
        match serde_json::to_string_pretty(&report) {
            Ok(json) => println!("{json}"),
            Err(error) => return fail(error),
        }
    } else {
        print!("{report}");
    }
    i32::from(!report.healthy)
}

fn init_tracing(log_file: Option<&Path>) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    try_init_tracing(log_file)
}

/// Install the global `tracing` subscriber (with optional rotating file sink)
/// if no subscriber has been installed yet in this process.
pub(crate) fn try_init_tracing(
    log_file: Option<&Path>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let filter = std::env::var("RUST_LOG")
        .ok()
        .and_then(|spec| spec.parse::<Targets>().ok())
        .unwrap_or_else(|| Targets::new().with_default(LevelFilter::INFO));
    let stderr_layer = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_target(false);
    let Some(path) = log_file else {
        let _ = tracing_subscriber::registry()
            .with(filter)
            .with(stderr_layer)
            .try_init();
        return Ok(());
    };

    let writer = RotatingLogWriter::open(path, LOG_ROTATE_BYTES)?;
    let file_layer = tracing_subscriber::fmt::layer()
        .with_writer(writer)
        .with_target(false)
        .with_ansi(false);
    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(stderr_layer)
        .with(file_layer)
        .try_init();
    Ok(())
}

struct RotatingLogState {
    path: PathBuf,
    file: Option<std::fs::File>,
    bytes_written: u64,
    max_bytes: u64,
}

impl RotatingLogState {
    fn open_append(path: &Path) -> std::io::Result<std::fs::File> {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
    }

    fn rotate_in_place(&mut self) -> std::io::Result<()> {
        if let Some(mut file) = self.file.take() {
            let _ = file.flush();
            // Drop the handle before renaming so Windows allows replacing the file.
            drop(file);
        }
        let rotated = rotated_log_path(&self.path);
        let _ = std::fs::remove_file(&rotated);
        if let Err(error) = std::fs::rename(&self.path, &rotated) {
            eprintln!(
                "handfast: cannot rotate {} to {}: {error}",
                self.path.display(),
                rotated.display()
            );
        }
        let fresh = Self::open_append(&self.path)?;
        self.bytes_written = fresh.metadata().map(|m| m.len()).unwrap_or(0);
        self.file = Some(fresh);
        Ok(())
    }
}

/// Thread-safe log writer that rotates `handfast.log` to `handfast.log.1` both
/// on startup and at runtime whenever a write crosses `max_bytes`.
struct RotatingLogWriter {
    state: Mutex<RotatingLogState>,
}

impl RotatingLogWriter {
    fn open(path: &Path, max_bytes: u64) -> std::io::Result<Self> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            std::fs::create_dir_all(parent)?;
        }
        rotate_log_if_over(path, max_bytes);
        let file = RotatingLogState::open_append(path)?;
        let bytes_written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            state: Mutex::new(RotatingLogState {
                path: path.to_path_buf(),
                file: Some(file),
                bytes_written,
                max_bytes: max_bytes.max(1),
            }),
        })
    }
}

struct RotatingLogGuard<'a> {
    guard: MutexGuard<'a, RotatingLogState>,
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for RotatingLogWriter {
    type Writer = RotatingLogGuard<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        let guard = match self.state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        RotatingLogGuard { guard }
    }
}

impl Write for RotatingLogGuard<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if self.guard.bytes_written > 0
            && self.guard.bytes_written.saturating_add(buf.len() as u64) > self.guard.max_bytes
        {
            self.guard.rotate_in_place()?;
        }
        if self.guard.file.is_none() {
            let fresh = RotatingLogState::open_append(&self.guard.path)?;
            self.guard.bytes_written = fresh.metadata().map(|m| m.len()).unwrap_or(0);
            self.guard.file = Some(fresh);
        }
        let Some(file) = self.guard.file.as_mut() else {
            return Err(std::io::Error::other("log file unavailable"));
        };
        let written = file.write(buf)?;
        self.guard.bytes_written = self.guard.bytes_written.saturating_add(written as u64);
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if let Some(file) = self.guard.file.as_mut() {
            file.flush()?;
        }
        Ok(())
    }
}

fn rotated_log_path(path: &Path) -> PathBuf {
    let mut rotated = path.as_os_str().to_os_string();
    rotated.push(".1");
    PathBuf::from(rotated)
}

fn rotate_log_if_over(path: &Path, max_bytes: u64) {
    let oversized = path
        .metadata()
        .map(|metadata| metadata.len() > max_bytes)
        .unwrap_or(false);
    if !oversized {
        return;
    }
    let rotated = rotated_log_path(path);
    let _ = std::fs::remove_file(&rotated);
    if let Err(error) = std::fs::rename(path, &rotated) {
        eprintln!(
            "handfast: cannot rotate {} to {}: {error}",
            path.display(),
            rotated.display()
        );
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    const DEVICE: &str = "0123456789abcdef0123456789abcdef";

    fn parse(args: &[&str]) -> Result<Cli, clap::Error> {
        Cli::try_parse_from(std::iter::once("handfast").chain(args.iter().copied()))
    }

    #[test]
    fn pair_takes_exactly_one_answer() {
        let cli = parse(&["pair", "--accept", DEVICE]).expect("--accept parses");
        let Some(Command::Pair(args)) = cli.command else {
            panic!("expected the pair subcommand");
        };
        assert_eq!(args.accept.as_deref(), Some(DEVICE));
        assert!(args.reject.is_none());

        let cli = parse(&["pair", "--reject", DEVICE]).expect("--reject parses");
        let Some(Command::Pair(args)) = cli.command else {
            panic!("expected the pair subcommand");
        };
        assert_eq!(args.reject.as_deref(), Some(DEVICE));
        assert!(args.accept.is_none());

        let cli = parse(&["pair", "--request", DEVICE]).expect("--request parses");
        let Some(Command::Pair(args)) = cli.command else {
            panic!("expected the pair subcommand");
        };
        assert_eq!(args.request.as_deref(), Some(DEVICE));

        let cli = parse(&["pair", "--unpair", DEVICE]).expect("--unpair parses");
        let Some(Command::Pair(args)) = cli.command else {
            panic!("expected the pair subcommand");
        };
        assert_eq!(args.unpair.as_deref(), Some(DEVICE));

        assert!(parse(&["pair"]).is_err(), "an answer is required");
        assert!(
            parse(&["pair", "--accept", DEVICE, "--reject", DEVICE]).is_err(),
            "the two answers are exclusive"
        );
    }

    #[test]
    fn share_ping_ring_and_remote_parse() {
        let cli = parse(&["share", "--device", DEVICE, "--text", "hello"]).expect("share --text");
        assert!(matches!(
            cli.command,
            Some(Command::Share(ShareArgs {
                text: Some(_),
                path: None,
                url: None,
                ..
            }))
        ));
        let cli = parse(&["share", "--device", DEVICE, "--url", "https://example.com"])
            .expect("share --url");
        assert!(matches!(
            cli.command,
            Some(Command::Share(ShareArgs {
                url: Some(_),
                path: None,
                text: None,
                ..
            }))
        ));
        assert!(parse(&["share", "--device", DEVICE]).is_err());

        let cli = parse(&["ping", "--device", DEVICE, "--message", "hi"]).expect("ping");
        assert!(matches!(
            cli.command,
            Some(Command::Ping(PingArgs {
                message: Some(_),
                ..
            }))
        ));
        let cli = parse(&["ring", "--device", DEVICE]).expect("ring");
        assert!(matches!(cli.command, Some(Command::Ring(_))));
        let cli = parse(&["remote", "--device", DEVICE, "mpris-list"]).expect("remote mpris-list");
        assert!(matches!(
            cli.command,
            Some(Command::Remote(RemoteArgs {
                action: RemoteCommand::MprisList,
                ..
            }))
        ));
    }

    #[test]
    fn the_cli_takes_the_fingerprint_from_the_pending_row() {
        let device = DeviceId::new(DEVICE).expect("a valid device id");
        let fingerprint = "cd".repeat(32);
        let rows = vec![PairingSummary {
            device_id: device,
            device_name: "Tablet".to_string(),
            fingerprint: fingerprint.clone(),
            verification_key: Some("1A2B3C4D".to_string()),
        }];
        assert_eq!(
            pending_fingerprint(&rows, DEVICE),
            Some(fingerprint.as_str())
        );
        assert_eq!(
            pending_fingerprint(&rows, "fedcba9876543210fedcba9876543210"),
            None,
            "another device has no row"
        );
        assert_eq!(pending_fingerprint(&[], DEVICE), None, "no prompt is open");
    }

    #[test]
    fn gui_minimized_and_tray_flags_parse() {
        let plain = parse(&["gui"]).expect("gui");
        assert!(matches!(
            plain.command,
            Some(Command::Gui(GuiArgs { minimized: false }))
        ));

        let min = parse(&["gui", "--minimized"]).expect("gui --minimized");
        assert!(matches!(
            min.command,
            Some(Command::Gui(GuiArgs { minimized: true }))
        ));

        let tray = parse(&["gui", "--tray"]).expect("gui --tray");
        assert!(matches!(
            tray.command,
            Some(Command::Gui(GuiArgs { minimized: true }))
        ));
    }

    #[test]
    fn doctor_cli_flags_parse() {
        let plain = parse(&["doctor"]).expect("doctor");
        assert!(matches!(
            plain.command,
            Some(Command::Doctor(DoctorArgs {
                json: false,
                compact_store: false
            }))
        ));

        let full = parse(&["doctor", "--json", "--compact-store"]).expect("doctor full");
        assert!(matches!(
            full.command,
            Some(Command::Doctor(DoctorArgs {
                json: true,
                compact_store: true
            }))
        ));
    }

    #[test]
    fn rotating_log_writer_rotates_in_place_at_runtime() {
        use tracing_subscriber::fmt::MakeWriter;

        let dir = tempfile::tempdir().expect("tempdir");
        let log_path = dir.path().join("handfast.log");
        let rotated_path = dir.path().join("handfast.log.1");

        let writer = RotatingLogWriter::open(&log_path, 128).expect("open rotating writer");
        let line_a = format!("{}\n", "a".repeat(79)); // 80 bytes
        let line_b = format!("{}\n", "b".repeat(79)); // 80 bytes -> triggers rotation (80+80 > 128)
        let line_c = format!("{}\n", "c".repeat(39)); // 40 bytes -> stays in active log (80+40 = 120 <= 128)

        writer
            .make_writer()
            .write_all(line_a.as_bytes())
            .expect("write line_a");
        assert!(
            !rotated_path.exists(),
            "first write under cap must not rotate"
        );

        writer
            .make_writer()
            .write_all(line_b.as_bytes())
            .expect("write line_b");
        assert!(
            rotated_path.exists(),
            "crossing max_bytes at runtime must rotate to handfast.log.1"
        );
        writer
            .make_writer()
            .write_all(line_c.as_bytes())
            .expect("write line_c");
        writer.make_writer().flush().expect("flush");

        let old = std::fs::read_to_string(&rotated_path).expect("read rotated log");
        let current = std::fs::read_to_string(&log_path).expect("read active log");
        assert_eq!(old, line_a);
        assert_eq!(current, format!("{line_b}{line_c}"));
        assert!(current.len() <= 128);
    }
}
