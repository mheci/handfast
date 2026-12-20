//! Repeatable baseline and post-optimization performance benchmark suite for Handfast.
//!
//! Run with:
//! `cargo run --release --locked -p handfast-daemon --example perf_bench`

use std::error::Error;
use std::hint::black_box;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use handfast_daemon::control::{
    ControlClient, ControlResponse, ControlServer, DaemonCommand, DaemonConfigSnapshot,
    DaemonStatus, DeviceSummary, GuiSnapshot, IdentitySummary, PairedDevice, RunCommandEntry,
};
use handfast_daemon::ffi::bridge_call_json;
use handfast_desktop::{Desktop, Input, KeyEvent, MockDesktop, PointerEvent};
use handfast_net::{
    PayloadLimits, PayloadPeer, PayloadService, PayloadSource, PeerCertificate, TlsIdentity,
};
use handfast_proto::{
    frame, types, DeviceId, DeviceName, DeviceType, Packet, PayloadOffer, PayloadSize,
};
use handfast_runtime::{
    BatteryTelemetry, ConnectivityTelemetry, ContactSummary, ContactsTelemetry, Device, DeviceHost,
    DeviceTelemetry, NotificationTelemetry, PluginAction, PluginConfig, RemoteCommandItem,
    RemotePlayerTelemetry, RemoteSinkTelemetry, SftpTelemetry, SignalSubscription,
    SmsConversationSummary, SmsMessageItem, SmsTelemetry,
};
use handfast_store::{DeviceRecord, Store};
use handfast_testkit::payload_peer::{
    PayloadReceiver, PayloadReceiverConfig, PayloadSender, PayloadSenderConfig,
};
use serde_json::json;
use tokio::sync::mpsc;

const CODEC_ITERS: u64 = 100_000;
const PAYLOAD_BYTES: usize = 32 * 1024 * 1024;
const DISPATCH_ITERS: u64 = 50_000;
const TICK_ITERS: u64 = 10_000;
const TELEMETRY_ITERS: u64 = 5_000;
const SNAPSHOT_IPC_ITERS: u64 = 500;
const ACTION_IPC_ITERS: u64 = 1_000;
const STORE_ITERS: u64 = 500;
const FFI_ITERS: u64 = 500;

struct CountingInput {
    pointer_events: AtomicU64,
}

impl CountingInput {
    const fn new() -> Self {
        Self {
            pointer_events: AtomicU64::new(0),
        }
    }
}

#[async_trait]
impl Input for CountingInput {
    async fn pointer(&self, _event: PointerEvent) -> handfast_desktop::Result<()> {
        self.pointer_events.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    async fn key(&self, _event: KeyEvent) -> handfast_desktop::Result<()> {
        Ok(())
    }
}

fn bench_packet_codec() -> Result<(), Box<dyn Error>> {
    let packet = Packet::from_body(
        types::MOUSEPAD_REQUEST,
        &json!({
            "dx": 4.5,
            "dy": -3.25,
        }),
    )?;

    // Warmup
    for _ in 0..1_000 {
        let encoded = frame::encode(black_box(&packet))?;
        let decoded = frame::decode(black_box(&encoded))?;
        black_box(decoded);
    }

    let start = Instant::now();
    for _ in 0..CODEC_ITERS {
        let encoded = frame::encode(black_box(&packet))?;
        let decoded = frame::decode(black_box(&encoded))?;
        black_box(decoded);
    }
    let elapsed = start.elapsed();
    let ns_per_op = elapsed.as_nanos() as f64 / CODEC_ITERS as f64;
    let ops_per_sec = CODEC_ITERS as f64 / elapsed.as_secs_f64();

    println!(
        "BENCH|proto.frame_roundtrip|iters={CODEC_ITERS}|elapsed_ms={:.2}|ns_per_op={:.1}|ops_per_sec={:.0}",
        elapsed.as_secs_f64() * 1_000.0,
        ns_per_op,
        ops_per_sec,
    );
    Ok(())
}

async fn bench_tls_payload_streaming() -> Result<(), Box<dyn Error>> {
    let payload: Vec<u8> = (0..PAYLOAD_BYTES).map(|i| (i % 251) as u8).collect();
    let mib = PAYLOAD_BYTES as f64 / (1024.0 * 1024.0);
    let mb_decimal = PAYLOAD_BYTES as f64 / 1_000_000.0;

    // 2a. Independent testkit PayloadSender -> PayloadReceiver (32 MiB loopback)
    let sender = PayloadSender::new(PayloadSenderConfig::default())?;
    let receiver = PayloadReceiver::new(PayloadReceiverConfig {
        expected_peer_certificate: Some(sender.cert_der().to_vec()),
        ..PayloadReceiverConfig::default()
    })?;
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), sender.port());
    let mut sink = tokio::io::sink();

    let start_peer = Instant::now();
    let (send_res, recv_res) = tokio::join!(
        sender.accept_and_send(&payload),
        receiver.receive(addr, PAYLOAD_BYTES as u64, &mut sink),
    );
    let send_report = send_res?;
    let recv_report = recv_res?;
    let peer_elapsed = start_peer.elapsed();
    black_box((send_report.bytes, recv_report.bytes));

    println!(
        "BENCH|net.tls_payload_peer_32mib|bytes={PAYLOAD_BYTES}|elapsed_ms={:.2}|mib_per_sec={:.1}|mb_per_sec={:.1}",
        peer_elapsed.as_secs_f64() * 1_000.0,
        mib / peer_elapsed.as_secs_f64(),
        mb_decimal / peer_elapsed.as_secs_f64(),
    );

    // 2b. Production handfast_net::PayloadService prepare_send -> receive (32 MiB loopback)
    let sender_id = DeviceId::new("a1b2c3d4e5f60718293a4b5c6d7e8f90")?;
    let receiver_id = DeviceId::new("f0e1d2c3b4a5968778695a4b3c2d1e0f")?;
    let sender_tls = Arc::new(TlsIdentity::generate(sender_id.clone())?);
    let receiver_tls = Arc::new(TlsIdentity::generate(receiver_id.clone())?);
    let sender_cert = PeerCertificate::parse(sender_tls.cert_der())?;
    let receiver_cert = PeerCertificate::parse(receiver_tls.cert_der())?;

    let limits = PayloadLimits::default().with_ephemeral_ports();
    let sender_svc = PayloadService::new(Arc::clone(&sender_tls), limits.clone());
    let receiver_svc = PayloadService::new(Arc::clone(&receiver_tls), limits);

    let peer_for_sender = PayloadPeer {
        device_id: receiver_id,
        address: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 1716),
        certificate: receiver_cert,
    };
    let peer_for_receiver = PayloadPeer {
        device_id: sender_id,
        address: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 1716),
        certificate: sender_cert,
    };

    let cursor = std::io::Cursor::new(payload);
    let prepared = sender_svc
        .prepare_send(
            peer_for_sender,
            PayloadSource {
                size: Some(PAYLOAD_BYTES as u64),
                reader: Box::new(cursor),
            },
        )
        .await?;
    let offer = PayloadOffer {
        size: PayloadSize::Known(PAYLOAD_BYTES as u64),
        port: prepared.port(),
    };
    let mut prod_sink = tokio::io::sink();

    let start_svc = Instant::now();
    let (prod_send, prod_recv) = tokio::join!(
        prepared.start(None),
        receiver_svc.receive(peer_for_receiver, offer, &mut prod_sink, None),
    );
    let prod_send_out = prod_send?;
    let prod_recv_out = prod_recv?;
    let svc_elapsed = start_svc.elapsed();
    black_box((prod_send_out.bytes, prod_recv_out.bytes));

    println!(
        "BENCH|net.payload_service_32mib|bytes={PAYLOAD_BYTES}|elapsed_ms={:.2}|mib_per_sec={:.1}|mb_per_sec={:.1}",
        svc_elapsed.as_secs_f64() * 1_000.0,
        mib / svc_elapsed.as_secs_f64(),
        mb_decimal / svc_elapsed.as_secs_f64(),
    );
    Ok(())
}

async fn bench_runtime_hot_paths() -> Result<DeviceTelemetry, Box<dyn Error>> {
    let mock = MockDesktop::with_files()?;
    let mut desktop = mock.desktop();
    let input = Arc::new(CountingInput::new());
    desktop.input = Some(Arc::clone(&input) as Arc<dyn Input>);

    let peer_id = DeviceId::new("a1b2c3d4e5f60718293a4b5c6d7e8f90")?;
    let device = Device::new(peer_id, DeviceName::new("Bench Phone"), DeviceType::Phone);
    let registry = handfast_plugins::registry();
    let mut host =
        DeviceHost::with_config(device, &registry, desktop, Arc::new(PluginConfig::new()));
    let _ = host.on_connect().await;

    let move_packet = Packet::from_body(
        types::MOUSEPAD_REQUEST,
        &json!({
            "dx": 4.0,
            "dy": -3.0,
        }),
    )?;

    // Warmup dispatch
    for _ in 0..500 {
        black_box(host.dispatch(black_box(&move_packet)).await);
    }

    let start_dispatch = Instant::now();
    for _ in 0..DISPATCH_ITERS {
        let out = host.dispatch(black_box(&move_packet)).await;
        black_box(out);
    }
    let dispatch_elapsed = start_dispatch.elapsed();
    let dispatch_us = dispatch_elapsed.as_secs_f64() * 1_000_000.0 / DISPATCH_ITERS as f64;
    let dispatch_ops = DISPATCH_ITERS as f64 / dispatch_elapsed.as_secs_f64();
    println!(
        "BENCH|runtime.dispatch_mousepad|iters={DISPATCH_ITERS}|elapsed_ms={:.2}|us_per_op={:.3}|ops_per_sec={:.0}|injected={}",
        dispatch_elapsed.as_secs_f64() * 1_000.0,
        dispatch_us,
        dispatch_ops,
        input.pointer_events.load(Ordering::Relaxed),
    );

    // Warmup on_tick
    for _ in 0..100 {
        black_box(host.on_tick().await);
    }

    let start_tick = Instant::now();
    for _ in 0..TICK_ITERS {
        let out = host.on_tick().await;
        black_box(out);
    }
    let tick_elapsed = start_tick.elapsed();
    let tick_us = tick_elapsed.as_secs_f64() * 1_000_000.0 / TICK_ITERS as f64;
    let tick_ops = TICK_ITERS as f64 / tick_elapsed.as_secs_f64();
    println!(
        "BENCH|runtime.on_tick_31plugins|iters={TICK_ITERS}|elapsed_ms={:.2}|us_per_op={:.3}|ops_per_sec={:.0}",
        tick_elapsed.as_secs_f64() * 1_000.0,
        tick_us,
        tick_ops,
    );

    // Warmup telemetry
    for _ in 0..100 {
        black_box(host.telemetry());
    }

    let start_tel = Instant::now();
    let mut last_tel = host.telemetry();
    for _ in 0..TELEMETRY_ITERS {
        last_tel = host.telemetry();
        black_box(&last_tel);
    }
    let tel_elapsed = start_tel.elapsed();
    let tel_us = tel_elapsed.as_secs_f64() * 1_000_000.0 / TELEMETRY_ITERS as f64;
    let tel_ops = TELEMETRY_ITERS as f64 / tel_elapsed.as_secs_f64();
    println!(
        "BENCH|runtime.telemetry_31plugins|iters={TELEMETRY_ITERS}|elapsed_ms={:.2}|us_per_op={:.3}|ops_per_sec={:.0}",
        tel_elapsed.as_secs_f64() * 1_000.0,
        tel_us,
        tel_ops,
    );

    Ok(last_tel)
}

fn build_realistic_gui_snapshot(
    data_dir: &Path,
    base_telemetry: DeviceTelemetry,
) -> Result<(GuiSnapshot, DeviceId), Box<dyn Error>> {
    let host_id = DeviceId::new("f0e1d2c3b4a5968778695a4b3c2d1e0f")?;
    let peer_id = DeviceId::new("a1b2c3d4e5f60718293a4b5c6d7e8f90")?;

    let mut tel = base_telemetry;
    tel.battery = Some(BatteryTelemetry {
        charge: Some(82),
        charging: true,
        threshold_event: 0,
    });
    tel.connectivity = Some(ConnectivityTelemetry {
        subscriptions: vec![SignalSubscription {
            slot_id: "1".to_string(),
            network_type: "5G".to_string(),
            signal_strength: 4,
        }],
    });
    tel.players = vec![RemotePlayerTelemetry {
        player: "Spotify".to_string(),
        title: Some("Midnight City".to_string()),
        artist: Some("M83".to_string()),
        album: Some("Hurry Up, We're Dreaming".to_string()),
        is_playing: true,
        pos_ms: 64_000,
        length_ms: 243_000,
        volume: Some(75),
        can_play: true,
        can_pause: true,
        can_go_next: true,
        can_go_previous: true,
        can_seek: true,
        loop_status: None,
        shuffle: None,
    }];
    tel.sinks = vec![RemoteSinkTelemetry {
        name: "speaker".to_string(),
        description: Some("Phone Speaker".to_string()),
        volume: Some(60),
        max_volume: 100,
        muted: false,
        enabled: true,
    }];
    tel.commands = vec![RemoteCommandItem {
        key: "lock".to_string(),
        name: "Lock Screen".to_string(),
        command: "input keyevent 26".to_string(),
    }];
    tel.notifications = vec![NotificationTelemetry {
        id: "notif-1".to_string(),
        app_name: "Messages".to_string(),
        title: "Alex".to_string(),
        text: "Bench notification message payload".to_string(),
        dismissable: true,
        silent: false,
        reply_id: Some("reply-1".to_string()),
        actions: vec!["Mark Read".to_string(), "Archive".to_string()],
    }];
    tel.sms = SmsTelemetry {
        conversations: vec![SmsConversationSummary {
            thread_id: 101,
            addresses: vec!["+15550199".to_string()],
            last_message_id: Some(1),
            snippet: Some("See you soon!".to_string()),
            timestamp_ms: Some(1_760_000_000_000),
            unread: Some(1),
        }],
        messages: vec![SmsMessageItem {
            id: Some(1),
            thread_id: 101,
            address: Some("+15550199".to_string()),
            addresses: vec!["+15550199".to_string()],
            body: "See you soon!".to_string(),
            date_ms: Some(1_760_000_000_000),
            sent: false,
            attachments: Vec::new(),
        }],
    };
    tel.contacts = ContactsTelemetry {
        contacts: vec![ContactSummary {
            uid: "uid-1".to_string(),
            full_name: "Alex Morgan".to_string(),
            phones: vec!["+15550199".to_string()],
            emails: vec!["alex@example.com".to_string()],
        }],
        total_reported: 1,
    };
    tel.sftp = SftpTelemetry {
        running: true,
        host: Some("192.168.1.42".to_string()),
        port: Some(1739),
        user: Some("kdeconnect".to_string()),
        paths: vec![(
            "Internal Storage".to_string(),
            "/storage/emulated/0".to_string(),
        )],
        last_error: None,
    };

    let roster_plugins = handfast_plugins::registry().plugin_slots(&Desktop::default());
    let snapshot = GuiSnapshot {
        status: DaemonStatus {
            version: "0.3.0".to_string(),
            pid: std::process::id(),
            uptime_secs: 3600,
            identity: IdentitySummary {
                device_id: host_id,
                device_name: "BENCH-DESKTOP".to_string(),
                device_type: "desktop".to_string(),
                fingerprint: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                    .to_string(),
                tcp_port: 1716,
            },
            incoming_dir: data_dir.join("incoming"),
            connected: vec![DeviceSummary {
                device_id: peer_id.clone(),
                device_name: "Bench Phone".to_string(),
                device_type: "phone".to_string(),
                connected: true,
            }],
            paired: vec![PairedDevice {
                device_id: peer_id.clone(),
                device_name: "Bench Phone".to_string(),
                device_type: "phone".to_string(),
                connected: true,
            }],
            pending_pairings: Vec::new(),
            transfers: Vec::new(),
            truncated: false,
        },
        telemetry: vec![(peer_id.clone(), tel)],
        roster_plugins,
        global_plugin_overrides: vec![("ping".to_string(), true)],
        device_plugin_overrides: Vec::new(),
        config: DaemonConfigSnapshot {
            configured_device_name: Some("BENCH-DESKTOP".to_string()),
            configured_incoming_dir: Some(data_dir.join("incoming")),
            run_commands: vec![RunCommandEntry {
                key: "lock".to_string(),
                name: "Lock".to_string(),
                command: "rundll32.exe user32.dll,LockWorkStation".to_string(),
            }],
            send_notifications_apps: vec!["Firefox".to_string(), "Slack".to_string()],
            contacts_directory: None,
            mmtelephony_enabled: false,
            config_file: data_dir.join("plugins.toml"),
            log_file: data_dir.join("handfast.log"),
        },
    };

    Ok((snapshot, peer_id))
}

fn bench_control_ipc(base_telemetry: DeviceTelemetry) -> Result<(), Box<dyn Error>> {
    let temp_dir = tempfile::tempdir()?;
    let data_dir = temp_dir.path().to_path_buf();
    let (snapshot_template, peer_id) = build_realistic_gui_snapshot(&data_dir, base_telemetry)?;

    let wire_response = ControlResponse::GuiSnapshot {
        snapshot: Box::new(snapshot_template.clone()),
    };
    let serialized_response_bytes = serde_json::to_vec(&wire_response)?.len() + 4;
    let unchanged_wire_response = ControlResponse::GuiSnapshotUnchanged {
        revision: 1,
        uptime_secs: 3600,
    };
    let unchanged_response_bytes = serde_json::to_vec(&unchanged_wire_response)?.len() + 4;

    let server_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;

    let (cmd_tx, mut cmd_rx) = mpsc::channel::<DaemonCommand>(64);
    let server_handle = server_rt.block_on(ControlServer::start(&data_dir, cmd_tx))?;

    let responder = server_rt.spawn(async move {
        while let Some(cmd) = cmd_rx.recv().await {
            match cmd {
                DaemonCommand::GuiSnapshot { reply } => {
                    let _ = reply.send(ControlResponse::GuiSnapshot {
                        snapshot: Box::new(snapshot_template.clone()),
                    });
                }
                DaemonCommand::GuiSnapshotIfChanged {
                    since_revision,
                    reply,
                } => {
                    if since_revision == 1 {
                        let _ = reply.send(ControlResponse::GuiSnapshotUnchanged {
                            revision: 1,
                            uptime_secs: snapshot_template.status.uptime_secs,
                        });
                    } else {
                        let _ = reply.send(ControlResponse::GuiSnapshotRevision {
                            revision: 1,
                            snapshot: Box::new(snapshot_template.clone()),
                        });
                    }
                }
                DaemonCommand::PluginAction { reply, .. } => {
                    let _ = reply.send(ControlResponse::ActionOk);
                }
                DaemonCommand::Status { reply } => {
                    let _ = reply.send(ControlResponse::Status {
                        status: Box::new(snapshot_template.status.clone()),
                    });
                }
                _ => {}
            }
        }
    });

    let client = ControlClient::new(data_dir.clone())?;

    // Warmup
    for _ in 0..10 {
        black_box(client.gui_snapshot_with_fallback()?);
        black_box(client.gui_snapshot_if_changed(Some(1))?);
        client.plugin_action(&peer_id, PluginAction::RemoteMove { dx: 1, dy: 1 })?;
    }

    let start_snap = Instant::now();
    for _ in 0..SNAPSHOT_IPC_ITERS {
        let res = client.gui_snapshot_with_fallback()?;
        black_box(res);
    }
    let snap_elapsed = start_snap.elapsed();
    let snap_us = snap_elapsed.as_secs_f64() * 1_000_000.0 / SNAPSHOT_IPC_ITERS as f64;
    let snap_rps = SNAPSHOT_IPC_ITERS as f64 / snap_elapsed.as_secs_f64();
    println!(
        "BENCH|ipc.gui_snapshot|iters={SNAPSHOT_IPC_ITERS}|elapsed_ms={:.2}|us_per_req={:.1}|req_per_sec={:.1}|resp_bytes={serialized_response_bytes}",
        snap_elapsed.as_secs_f64() * 1_000.0,
        snap_us,
        snap_rps,
    );

    let start_idle_snap = Instant::now();
    for _ in 0..SNAPSHOT_IPC_ITERS {
        let res = client.gui_snapshot_if_changed(black_box(Some(1)))?;
        black_box(res);
    }
    let idle_snap_elapsed = start_idle_snap.elapsed();
    let idle_snap_us = idle_snap_elapsed.as_secs_f64() * 1_000_000.0 / SNAPSHOT_IPC_ITERS as f64;
    let idle_snap_rps = SNAPSHOT_IPC_ITERS as f64 / idle_snap_elapsed.as_secs_f64();
    println!(
        "BENCH|ipc.gui_snapshot_if_changed_idle|iters={SNAPSHOT_IPC_ITERS}|elapsed_ms={:.2}|us_per_req={:.1}|req_per_sec={:.1}|resp_bytes={unchanged_response_bytes}",
        idle_snap_elapsed.as_secs_f64() * 1_000.0,
        idle_snap_us,
        idle_snap_rps,
    );

    let start_act = Instant::now();
    for _ in 0..ACTION_IPC_ITERS {
        client.plugin_action(
            black_box(&peer_id),
            black_box(PluginAction::RemoteMove { dx: 4, dy: -3 }),
        )?;
    }
    let act_elapsed = start_act.elapsed();
    let act_us = act_elapsed.as_secs_f64() * 1_000_000.0 / ACTION_IPC_ITERS as f64;
    let act_rps = ACTION_IPC_ITERS as f64 / act_elapsed.as_secs_f64();
    println!(
        "BENCH|ipc.plugin_action_remote_move|iters={ACTION_IPC_ITERS}|elapsed_ms={:.2}|us_per_req={:.1}|req_per_sec={:.1}",
        act_elapsed.as_secs_f64() * 1_000.0,
        act_us,
        act_rps,
    );

    // Direct C-ABI bridge (`bridge_call_json`) conditional unchanged round-trip
    // against the live loopback pipe server.
    let ffi_req = serde_json::to_vec(&json!({
        "op": "gui_snapshot_if_changed",
        "data_dir": data_dir.display().to_string(),
        "since_revision": 1,
    }))?;
    let mut ffi_resp_bytes = 0usize;
    for _ in 0..10 {
        let resp = bridge_call_json(black_box(&ffi_req));
        ffi_resp_bytes = resp.len();
        black_box(resp);
    }
    let start_ffi = Instant::now();
    for _ in 0..FFI_ITERS {
        let resp = bridge_call_json(black_box(&ffi_req));
        black_box(resp);
    }
    let ffi_elapsed = start_ffi.elapsed();
    let ffi_us = ffi_elapsed.as_secs_f64() * 1_000_000.0 / FFI_ITERS as f64;
    let ffi_rps = FFI_ITERS as f64 / ffi_elapsed.as_secs_f64();
    println!(
        "BENCH|ffi.gui_snapshot_if_changed_c_abi|iters={FFI_ITERS}|elapsed_ms={:.2}|us_per_req={:.1}|req_per_sec={:.1}|resp_bytes={ffi_resp_bytes}",
        ffi_elapsed.as_secs_f64() * 1_000.0,
        ffi_us,
        ffi_rps,
    );

    server_rt.block_on(server_handle.shutdown());
    responder.abort();
    Ok(())
}

fn bench_store_snapshot() -> Result<(), Box<dyn Error>> {
    let temp_dir = tempfile::tempdir()?;
    let store = Store::open(temp_dir.path().join("state.db"))?;
    let plugin_names: Vec<&'static str> = handfast_plugins::metas()
        .iter()
        .map(|meta| meta.name)
        .collect();

    for idx in 0..5u8 {
        let id = format!("{idx:032x}");
        store.upsert_device(&DeviceRecord {
            id: id.clone(),
            name: format!("Paired Phone {idx}"),
            device_type: "phone".to_string(),
            paired: true,
            last_seen: Some(1_766_000_000 + i64::from(idx)),
            certificate_fingerprint: Some([idx.wrapping_add(1); 32]),
        })?;
        store.set_plugin_enabled(&id, "ping", idx % 2 == 0)?;
        store.set_plugin_enabled(&id, "clipboard", true)?;
    }
    store.set_global_plugin_enabled("findmyphone", Some(true))?;
    store.set_global_plugin_enabled("virtualmonitor", Some(false))?;
    store.set_setting("device_name", "Bench Workstation")?;
    store.set_setting("incoming_dir", "C:\\Users\\bench\\Downloads\\Handfast")?;

    let target_id = format!("{:032x}", 0u8);
    for _ in 0..10 {
        black_box(store.gui_state_snapshot()?);
        black_box(store.effective_plugin_overrides(&target_id, &plugin_names)?);
    }

    let start = Instant::now();
    for _ in 0..STORE_ITERS {
        let snap = store.gui_state_snapshot()?;
        let eff = store.effective_plugin_overrides(black_box(&target_id), &plugin_names)?;
        black_box((snap, eff));
    }
    let elapsed = start.elapsed();
    let us_per_op = elapsed.as_secs_f64() * 1_000_000.0 / STORE_ITERS as f64;
    let ops_per_sec = STORE_ITERS as f64 / elapsed.as_secs_f64();
    println!(
        "BENCH|store.gui_state_snapshot_and_overrides|iters={STORE_ITERS}|elapsed_ms={:.2}|us_per_op={:.1}|ops_per_sec={:.1}",
        elapsed.as_secs_f64() * 1_000.0,
        us_per_op,
        ops_per_sec,
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    println!("=== Handfast Performance Baseline & Hot-Path Benchmark ===");
    bench_packet_codec()?;

    let async_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let base_telemetry = async_rt.block_on(async {
        bench_tls_payload_streaming().await?;
        bench_runtime_hot_paths().await
    })?;

    bench_control_ipc(base_telemetry)?;
    bench_store_snapshot()?;
    Ok(())
}
