#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::Command;
use std::time::Duration;

#[cfg(unix)]
use handfast_daemon::control::control_path;
use handfast_daemon::control::{
    ControlClient, ControlError, ControlPool, ControlResponse, ControlServer, DaemonCommand,
    DaemonConfigSnapshot, DaemonStatus, GuiSnapshot, IdentitySummary, SaveConfigRequest,
};
use handfast_desktop::{FileLimits, Files, LocalFiles};
use handfast_proto::DeviceId;
use handfast_runtime::{PluginAction, SftpCredentials};
use tokio::sync::mpsc;

const DEVICE: &str = "0123456789abcdef0123456789abcdef";

static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Serializes `XDG_RUNTIME_DIR` changes and gives each test its own runtime
/// directory.
struct TestEnv {
    _guard: tokio::sync::MutexGuard<'static, ()>,
    runtime: tempfile::TempDir,
}

impl TestEnv {
    async fn new() -> Self {
        let guard = ENV_LOCK.lock().await;
        let runtime = tempfile::TempDir::new().expect("a temp runtime dir");
        std::env::set_var("XDG_RUNTIME_DIR", runtime.path());
        Self {
            _guard: guard,
            runtime,
        }
    }

    fn runtime(&self) -> &Path {
        self.runtime.path()
    }
}

fn device_id() -> DeviceId {
    DeviceId::new(DEVICE).expect("a valid device id")
}

async fn run_share(env: &TestEnv, data_dir: &Path, path: &Path) -> std::process::Output {
    let data_dir = data_dir.to_path_buf();
    let runtime = env.runtime().to_path_buf();
    let path = path.to_path_buf();
    tokio::time::timeout(
        Duration::from_secs(10),
        tokio::task::spawn_blocking(move || {
            Command::new(env!("CARGO_BIN_EXE_handfast"))
                .env("XDG_RUNTIME_DIR", runtime)
                .args(["share", "--device", DEVICE, "--data-dir"])
                .arg(&data_dir)
                .arg(&path)
                .output()
                .expect("run handfast share")
        }),
    )
    .await
    .expect("handfast share finishes")
    .expect("the handfast task joins")
}

fn stderr(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

fn stdout(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

async fn join_script(script: tokio::task::JoinHandle<()>) {
    tokio::time::timeout(Duration::from_secs(5), script)
        .await
        .expect("the script finishes")
        .expect("the script joins");
}

#[tokio::test]
async fn share_round_trips_over_the_socket() {
    let env = TestEnv::new().await;
    let data_dir = tempfile::TempDir::new().expect("a temp data dir");
    let source_dir = tempfile::TempDir::new().expect("a temp source dir");
    let source = source_dir.path().join("report.pdf");
    std::fs::write(&source, b"payload").expect("write the source file");

    let (commands, mut command_rx) = mpsc::channel(4);
    let server = ControlServer::start(data_dir.path(), commands)
        .await
        .expect("start the control server");
    let (observed_tx, observed_rx) = tokio::sync::oneshot::channel();
    let script = tokio::spawn(async move {
        if let Some(DaemonCommand::Share {
            device_id,
            path,
            reply,
        }) = command_rx.recv().await
        {
            let _ = observed_tx.send((device_id, path));
            let _ = reply.send(ControlResponse::Ok { bytes: 7 });
        }
    });
    #[cfg(unix)]
    assert!(
        control_path(data_dir.path()).exists(),
        "the control socket is bound"
    );

    let output = run_share(&env, data_dir.path(), &source).await;
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert_eq!(
        stdout(&output).trim(),
        format!("sent 7 bytes to {DEVICE}"),
        "handfast share prints the byte count and device"
    );

    let (device, path) = tokio::time::timeout(Duration::from_secs(5), observed_rx)
        .await
        .expect("the daemon sees the request")
        .expect("the script forwards the request");
    assert_eq!(device, device_id());
    assert_eq!(path, source);

    server.shutdown().await;
    join_script(script).await;
}

#[tokio::test]
async fn share_reports_an_unknown_device() {
    let env = TestEnv::new().await;
    let data_dir = tempfile::TempDir::new().expect("a temp data dir");
    let source_dir = tempfile::TempDir::new().expect("a temp source dir");
    let source = source_dir.path().join("report.pdf");
    std::fs::write(&source, b"payload").expect("write the source file");

    let (commands, mut command_rx) = mpsc::channel(4);
    let server = ControlServer::start(data_dir.path(), commands)
        .await
        .expect("start the control server");
    let script = tokio::spawn(async move {
        if let Some(DaemonCommand::Share { reply, .. }) = command_rx.recv().await {
            let _ = reply.send(ControlResponse::Err {
                message: format!("device {DEVICE} is not connected"),
            });
        }
    });

    let output = run_share(&env, data_dir.path(), &source).await;
    assert_eq!(output.status.code(), Some(1), "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains(&format!("device {DEVICE} is not connected")),
        "stderr: {}",
        stderr(&output)
    );
    assert!(stdout(&output).is_empty(), "no success output");

    server.shutdown().await;
    join_script(script).await;
}

#[tokio::test]
async fn share_reports_an_invalid_path() {
    let env = TestEnv::new().await;
    let data_dir = tempfile::TempDir::new().expect("a temp data dir");
    let incoming = tempfile::TempDir::new().expect("a temp incoming dir");

    let (commands, mut command_rx) = mpsc::channel(4);
    let server = ControlServer::start(data_dir.path(), commands)
        .await
        .expect("start the control server");
    let script = tokio::spawn(async move {
        let files = LocalFiles::new(incoming.path(), FileLimits::default())
            .expect("build the files adapter");
        if let Some(DaemonCommand::Share { path, reply, .. }) = command_rx.recv().await {
            let message = match files.open_outgoing(&path).await {
                Ok(_) => "unexpectedly opened a directory".to_string(),
                Err(error) => error.to_string(),
            };
            let _ = reply.send(ControlResponse::Err { message });
        }
    });

    let output = run_share(&env, data_dir.path(), data_dir.path()).await;
    assert_eq!(output.status.code(), Some(1), "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("not a regular file"),
        "stderr: {}",
        stderr(&output)
    );

    server.shutdown().await;
    join_script(script).await;
}

#[tokio::test]
async fn share_reports_a_missing_daemon() {
    let env = TestEnv::new().await;
    let data_dir = tempfile::TempDir::new().expect("a temp data dir");
    let source = data_dir.path().join("report.pdf");

    let output = run_share(&env, data_dir.path(), &source).await;
    assert_eq!(output.status.code(), Some(1), "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("handfast is not running"),
        "stderr: {}",
        stderr(&output)
    );
}

#[tokio::test]
async fn share_rejects_a_malformed_device_id() {
    let env = TestEnv::new().await;
    let data_dir = tempfile::TempDir::new().expect("a temp data dir");
    let source = data_dir.path().join("report.pdf");
    let runtime = env.runtime().to_path_buf();
    let data_dir = data_dir.path().to_path_buf();
    let output = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_handfast"))
            .env("XDG_RUNTIME_DIR", runtime)
            .args(["share", "--device", "not-a-device", "--data-dir"])
            .arg(&data_dir)
            .arg(&source)
            .output()
            .expect("run handfast share")
    })
    .await
    .expect("the handfast task joins");

    assert_eq!(output.status.code(), Some(2), "stderr: {}", stderr(&output));
}

#[tokio::test]
async fn share_text_url_ping_and_ring_round_trip_as_plugin_actions() {
    use handfast_runtime::PluginAction;

    let env = TestEnv::new().await;
    let data_dir = tempfile::TempDir::new().expect("a temp data dir");

    let (commands, mut command_rx) = mpsc::channel(8);
    let server = ControlServer::start(data_dir.path(), commands)
        .await
        .expect("start the control server");
    let script = tokio::spawn(async move {
        let mut seen = Vec::new();
        for _ in 0..4 {
            if let Some(DaemonCommand::PluginAction {
                device_id,
                action,
                reply,
            }) = command_rx.recv().await
            {
                assert_eq!(device_id.as_str(), DEVICE);
                seen.push(action);
                let _ = reply.send(ControlResponse::ActionOk);
            }
        }
        seen
    });

    let cases: &[&[&str]] = &[
        &["share", "--device", DEVICE, "--text", "hello world"],
        &["share", "--device", DEVICE, "--url", "https://example.com"],
        &["ping", "--device", DEVICE, "--message", "yo"],
        &["ring", "--device", DEVICE],
    ];
    for args in cases {
        let runtime = env.runtime().to_path_buf();
        let data_dir = data_dir.path().to_path_buf();
        let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        let output = tokio::task::spawn_blocking(move || {
            Command::new(env!("CARGO_BIN_EXE_handfast"))
                .env("XDG_RUNTIME_DIR", runtime)
                .args(&owned)
                .arg("--data-dir")
                .arg(&data_dir)
                .output()
                .expect("run handfast action")
        })
        .await
        .expect("task joins");
        assert!(output.status.success(), "stderr: {}", stderr(&output));
    }

    server.shutdown().await;
    let seen = script.await.expect("script joins");
    assert_eq!(
        seen,
        vec![
            PluginAction::ShareText {
                text: "hello world".to_string()
            },
            PluginAction::ShareUrl {
                url: "https://example.com".to_string()
            },
            PluginAction::Ping {
                message: Some("yo".to_string())
            },
            PluginAction::FindMyPhone,
        ]
    );
}

fn sample_daemon_status(data_dir: &Path) -> DaemonStatus {
    DaemonStatus {
        version: "0.3.0".to_string(),
        pid: 4242,
        uptime_secs: 61,
        identity: IdentitySummary {
            device_id: device_id(),
            device_name: "Test Desktop".to_string(),
            device_type: "desktop".to_string(),
            fingerprint: "ab".repeat(32),
            tcp_port: 1716,
        },
        incoming_dir: data_dir.join("incoming"),
        connected: Vec::new(),
        paired: Vec::new(),
        pending_pairings: Vec::new(),
        transfers: Vec::new(),
        truncated: false,
    }
}

#[tokio::test]
async fn control_client_and_pool_round_trip_all_operations_against_server() {
    let _env = TestEnv::new().await;
    let data_dir = tempfile::TempDir::new().expect("a temp data dir");
    let expected_status = sample_daemon_status(data_dir.path());
    let expected_snapshot = GuiSnapshot {
        status: expected_status.clone(),
        telemetry: Vec::new(),
        roster_plugins: Vec::new(),
        global_plugin_overrides: vec![("ping".to_string(), false)],
        device_plugin_overrides: Vec::new(),
        config: DaemonConfigSnapshot {
            config_file: data_dir.path().join("plugins.toml"),
            log_file: data_dir.path().join("handfast.log"),
            ..DaemonConfigSnapshot::default()
        },
    };
    let expected_creds = SftpCredentials {
        host: Some("127.0.0.1".to_string()),
        port: 1739,
        user: "kdeconnect".to_string(),
        password: "secret".to_string(),
        paths: vec![(
            "Internal storage".to_string(),
            "/storage/emulated/0".to_string(),
        )],
    };

    let (commands, mut command_rx) = mpsc::channel(16);
    let server = ControlServer::start(data_dir.path(), commands)
        .await
        .expect("start the control server");

    let status_for_server = expected_status.clone();
    let snap_for_server = expected_snapshot.clone();
    let creds_for_server = expected_creds.clone();
    let script = tokio::spawn(async move {
        let mut pairing_calls = 0usize;
        while let Some(command) = command_rx.recv().await {
            match command {
                DaemonCommand::Status { reply } => {
                    let _ = reply.send(ControlResponse::Status {
                        status: Box::new(status_for_server.clone()),
                    });
                }
                DaemonCommand::GuiSnapshot { reply } => {
                    let _ = reply.send(ControlResponse::GuiSnapshot {
                        snapshot: Box::new(snap_for_server.clone()),
                    });
                }
                DaemonCommand::GuiSnapshotIfChanged {
                    since_revision,
                    reply,
                    ..
                } => {
                    let resp = if since_revision == 7 {
                        ControlResponse::GuiSnapshotUnchanged {
                            revision: 7,
                            uptime_secs: status_for_server.uptime_secs,
                        }
                    } else {
                        ControlResponse::GuiSnapshotRevision {
                            revision: 7,
                            roster_revision: 1,
                            snapshot: Box::new(snap_for_server.clone()),
                        }
                    };
                    let _ = reply.send(resp);
                }
                DaemonCommand::Share { reply, .. } => {
                    let _ = reply.send(ControlResponse::Ok { bytes: 512 });
                }
                DaemonCommand::PairRequest { reply, .. } => {
                    let _ = reply.send(ControlResponse::PairRequested {
                        verification_key: "A1B2C3D4".to_string(),
                    });
                }
                DaemonCommand::PairingDecision { reply, .. } => {
                    pairing_calls += 1;
                    let response = match pairing_calls {
                        1 => ControlResponse::Decided,
                        2 => ControlResponse::Err {
                            message: "no pairing request".to_string(),
                        },
                        _ => ControlResponse::ShuttingDown,
                    };
                    let _ = reply.send(response);
                }
                DaemonCommand::Unpair { reply, .. } => {
                    let _ = reply.send(ControlResponse::Unpaired);
                }
                DaemonCommand::PluginAction { reply, .. } => {
                    let _ = reply.send(ControlResponse::ActionOk);
                }
                DaemonCommand::SetGlobalPluginEnabled { reply, .. }
                | DaemonCommand::SetDevicePluginEnabled { reply, .. } => {
                    let _ = reply.send(ControlResponse::PluginUpdated);
                }
                DaemonCommand::SaveConfig { reply, .. } => {
                    let _ = reply.send(ControlResponse::ConfigSaved {
                        restart_required: true,
                    });
                }
                DaemonCommand::GetSftpCredentials { reply, .. } => {
                    let _ = reply.send(ControlResponse::SftpCredentials {
                        credentials: Some(creds_for_server.clone()),
                    });
                }
                DaemonCommand::CancelTransfer {
                    transfer_id, reply, ..
                } => {
                    let _ = reply.send(ControlResponse::TransferCancelled {
                        cancelled: transfer_id == 7,
                    });
                }
                DaemonCommand::Shutdown { reply } => {
                    let _ = reply.send(ControlResponse::ShuttingDown);
                    break;
                }
            }
        }
    });

    let dir_path = data_dir.path().to_path_buf();
    let expected_status_check = expected_status.clone();
    let expected_snapshot_check = expected_snapshot.clone();
    let expected_creds_check = expected_creds.clone();
    tokio::task::spawn_blocking(move || {
        let dev = device_id();
        let pooled = ControlPool::checkout(&dir_path).expect("checkout pooled client");
        let client = pooled.client().expect("borrow pooled client");

        assert_eq!(client.status().expect("status"), expected_status_check);
        let snap = client
            .gui_snapshot_with_fallback()
            .expect("gui snapshot direct");
        assert!(!snap.legacy_fallback);
        assert_eq!(snap.snapshot, expected_snapshot_check);
        let initial_rev = client
            .gui_snapshot_if_changed(None)
            .expect("gui snapshot if changed initial");
        assert!(initial_rev.changed);
        assert_eq!(initial_rev.revision, 7);
        assert_eq!(
            initial_rev.snapshot.as_ref(),
            Some(&expected_snapshot_check)
        );
        let unchanged = client
            .gui_snapshot_if_changed(Some(7))
            .expect("gui snapshot if changed unchanged");
        assert!(!unchanged.changed);
        assert_eq!(unchanged.revision, 7);
        assert_eq!(unchanged.uptime_secs, expected_status_check.uptime_secs);
        assert!(unchanged.snapshot.is_none());
        assert_eq!(
            client
                .share_file(&dev, dir_path.join("sample.bin"))
                .expect("share file"),
            512
        );
        assert_eq!(client.pair_request(&dev).expect("pair request"), "A1B2C3D4");
        client
            .pairing_decision(&dev, true, &"ab".repeat(32))
            .expect("pairing decided");
        let err = client
            .pairing_decision(&dev, true, &"ab".repeat(32))
            .expect_err("remote pairing error");
        assert!(err.to_string().contains("no pairing request"), "{err}");
        let unexpected = client
            .pairing_decision(&dev, false, &"ab".repeat(32))
            .expect_err("unexpected control response");
        assert!(
            unexpected
                .to_string()
                .contains("unexpected control response"),
            "{unexpected}"
        );
        client.unpair(&dev).expect("unpair");
        client
            .plugin_action(&dev, PluginAction::Ping { message: None })
            .expect("plugin action");
        client
            .set_global_plugin_enabled("ping", Some(false))
            .expect("global toggle");
        client
            .set_device_plugin_enabled(&dev, "ping", Some(true))
            .expect("device toggle");
        assert!(client
            .save_config(SaveConfigRequest::default())
            .expect("save config"));
        assert_eq!(
            client.get_sftp_credentials(&dev).expect("sftp credentials"),
            Some(expected_creds_check)
        );
        assert!(client
            .cancel_transfer(&dev, 7)
            .expect("cancel active transfer"));
        assert!(!client
            .cancel_transfer(&dev, 999)
            .expect("cancel unknown transfer"));
        client.shutdown().expect("shutdown");
    })
    .await
    .expect("blocking client task joins");

    server.shutdown().await;
    join_script(script).await;
}

#[tokio::test]
async fn control_client_gui_snapshot_falls_back_to_legacy_status_and_reports_not_running() {
    let _env = TestEnv::new().await;
    let empty_dir = tempfile::TempDir::new().expect("empty dir");
    let empty_path = empty_dir.path().to_path_buf();
    let missing_err = tokio::task::spawn_blocking(move || {
        let client = ControlClient::new(empty_path).expect("build client");
        client.gui_snapshot_with_fallback()
    })
    .await
    .expect("task joins")
    .expect_err("stopped daemon returns NotRunning");
    assert!(
        matches!(missing_err, ControlError::NotRunning),
        "{missing_err:?}"
    );

    let data_dir = tempfile::TempDir::new().expect("a temp data dir");
    let expected_status = sample_daemon_status(data_dir.path());
    let (commands, mut command_rx) = mpsc::channel(8);
    let server = ControlServer::start(data_dir.path(), commands)
        .await
        .expect("start the control server");

    let status_for_server = expected_status.clone();
    let script = tokio::spawn(async move {
        let mut handled = 0usize;
        while let Some(command) = command_rx.recv().await {
            handled += 1;
            match command {
                DaemonCommand::GuiSnapshot { reply } => {
                    let _ = reply.send(ControlResponse::Err {
                        message: "unsupported legacy request".to_string(),
                    });
                }
                DaemonCommand::Status { reply } => {
                    let _ = reply.send(ControlResponse::Status {
                        status: Box::new(status_for_server.clone()),
                    });
                }
                _ => {}
            }
            if handled >= 2 {
                break;
            }
        }
    });

    let dir_path = data_dir.path().to_path_buf();
    let result = tokio::task::spawn_blocking(move || {
        let client = ControlClient::new(dir_path).expect("build client");
        client.gui_snapshot_with_fallback()
    })
    .await
    .expect("task joins")
    .expect("legacy status fallback succeeds");

    assert!(result.legacy_fallback);
    assert_eq!(result.snapshot.status, expected_status);
    assert_eq!(result.snapshot.roster_plugins.len(), 31);
    assert_eq!(
        result.snapshot.config.config_file,
        data_dir.path().join("plugins.toml")
    );
    assert_eq!(
        result.snapshot.config.log_file,
        data_dir.path().join("handfast.log")
    );

    server.shutdown().await;
    join_script(script).await;
}

#[tokio::test]
async fn control_client_gui_snapshot_if_changed_falls_back_on_legacy_daemon() {
    let _env = TestEnv::new().await;
    let data_dir = tempfile::TempDir::new().expect("a temp data dir");
    let expected_status = sample_daemon_status(data_dir.path());
    let (commands, mut command_rx) = mpsc::channel(8);
    let server = ControlServer::start(data_dir.path(), commands)
        .await
        .expect("start the control server");

    let status_for_server = expected_status.clone();
    let script = tokio::spawn(async move {
        let mut handled = 0usize;
        while let Some(command) = command_rx.recv().await {
            handled += 1;
            match command {
                DaemonCommand::GuiSnapshotIfChanged { reply, .. }
                | DaemonCommand::GuiSnapshot { reply } => {
                    let _ = reply.send(ControlResponse::Err {
                        message: "unsupported legacy request".to_string(),
                    });
                }
                DaemonCommand::Status { reply } => {
                    let _ = reply.send(ControlResponse::Status {
                        status: Box::new(status_for_server.clone()),
                    });
                }
                _ => {}
            }
            if handled >= 3 {
                break;
            }
        }
    });

    let dir_path = data_dir.path().to_path_buf();
    let result = tokio::task::spawn_blocking(move || {
        let client = ControlClient::new(dir_path).expect("build client");
        client.gui_snapshot_if_changed(Some(5))
    })
    .await
    .expect("task joins")
    .expect("legacy fallback succeeds");

    assert!(result.changed);
    assert!(result.legacy_fallback);
    assert_eq!(result.revision, 0);
    assert_eq!(
        result.snapshot.as_ref().map(|s| &s.status),
        Some(&expected_status)
    );

    server.shutdown().await;
    join_script(script).await;
}
