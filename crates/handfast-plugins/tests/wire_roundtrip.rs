//! End-to-end wire framing + `DeviceHost` round-trip tests across multi-file
//! Share batches, connectivity reports, desktop/remote system volume,
//! FindMyPhone/FindThisDevice, Ping, RunCommand/RemoteCommands, and MPRIS
//! SetPosition/LoopStatus/Shuffle controls.

use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, Instant};

use handfast_desktop::{MockDesktop, Urgency};
use handfast_proto::{
    frame, types, DeviceId, DeviceName, DeviceType, Packet, PayloadSize, ShareRequest,
};
use handfast_runtime::{Device, DeviceHost, PluginAction, PluginConfig, PluginEvent, Transfer};
use serde_json::{json, Value};

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

fn wire_roundtrip(packet: &Packet) -> Result<Packet, handfast_proto::ProtoError> {
    let encoded = frame::encode(packet)?;
    frame::decode(&encoded)
}

fn peer_device() -> Device {
    Device::new(
        DeviceId::generate(),
        DeviceName::new("InteropPeer"),
        DeviceType::Phone,
    )
}

fn build_host(desktop: handfast_desktop::Desktop, config: PluginConfig) -> DeviceHost {
    let registry = handfast_plugins::registry();
    DeviceHost::with_config(peer_device(), &registry, desktop, Arc::new(config))
}

#[tokio::test]
async fn multi_file_share_batch_and_outbound_text_url_round_trip_on_the_wire() -> TestResult {
    let mock = MockDesktop::with_files()?;
    let mut host = build_host(mock.desktop(), PluginConfig::new());
    let _ = host.on_connect().await;

    // 1. Multi-file batch announcement (`kdeconnect.share.request.update`) + 3 file offers.
    let update_pkt = wire_roundtrip(&Packet::new(
        types::SHARE_REQUEST_UPDATE,
        json!({
            "numberOfFiles": 3,
            "totalPayloadSize": 3_145_728_u64,
        }),
    )?)?;
    let batch_out = host.dispatch(&update_pkt).await;
    assert!(batch_out.events.iter().any(|ev| matches!(
        ev,
        PluginEvent::ShareBatch {
            number_of_files: 3,
            total_payload_size: 3_145_728,
        }
    )));

    let files = [
        ("photo_01.jpg", 1_048_576_i64, 1739_u16),
        (
            "notes/../report.pdf:Zone.Identifier",
            1_048_576_i64,
            1740_u16,
        ),
        ("CON.txt", 1_048_576_i64, 1741_u16),
    ];
    let mut sanitized_names = Vec::new();
    for (idx, (raw_name, size, port)) in files.iter().enumerate() {
        let pkt = Packet::new(
            types::SHARE_REQUEST,
            json!({
                "filename": raw_name,
                "numberOfFiles": 3,
                "totalPayloadSize": 3_145_728_u64,
                "lastModified": 1_700_000_000_000_i64 + idx as i64,
            }),
        )?
        .with_payload(*size, *port)?;
        let decoded = wire_roundtrip(&pkt)?;
        let out = host.dispatch(&decoded).await;
        assert_eq!(out.transfers.len(), 1);
        let Transfer::ReceiveFile {
            ref filename,
            size: parsed_size,
            offer,
        } = out.transfers[0];
        assert_eq!(parsed_size, PayloadSize::Known(*size as u64));
        assert_eq!(offer.ok_or("expected payload offer")?.port, *port);
        sanitized_names.push(filename.clone().ok_or("expected sanitized filename")?);
    }
    assert_eq!(
        sanitized_names,
        vec![
            "photo_01.jpg".to_string(),
            "report.pdf".to_string(),
            "_CON.txt".to_string()
        ]
    );

    // 2. Outbound ShareText & ShareUrl actions round-trip back through ShareRequest::from_packet.
    let text_out = host
        .act(&PluginAction::ShareText {
            text: "hello from desktop".to_string(),
        })
        .await;
    assert!(text_out.errors.is_empty());
    let decoded_text = wire_roundtrip(&text_out.packets[0])?;
    assert_eq!(
        ShareRequest::from_packet(&decoded_text)?,
        ShareRequest::Text("hello from desktop".to_string())
    );

    let url_out = host
        .act(&PluginAction::ShareUrl {
            url: "https://kdeconnect.kde.org/".to_string(),
        })
        .await;
    assert!(url_out.errors.is_empty());
    let decoded_url = wire_roundtrip(&url_out.packets[0])?;
    assert_eq!(
        ShareRequest::from_packet(&decoded_url)?,
        ShareRequest::Url("https://kdeconnect.kde.org/".to_string())
    );

    Ok(())
}

#[tokio::test]
async fn connectivity_report_systemvolume_ping_and_findmyphone_round_trip_on_the_wire() -> TestResult
{
    let mock = MockDesktop::with_files()?;
    let mut host = build_host(mock.desktop(), PluginConfig::new());
    let connect_out = host.on_connect().await;

    // 1. Desktop `systemvolume` advertises `sinkList` on connect.
    let sink_pkt = connect_out
        .packets
        .iter()
        .find(|p| p.ptype == types::SYSTEMVOLUME)
        .ok_or("expected initial kdeconnect.systemvolume packet on connect")?;
    let sink_decoded = wire_roundtrip(sink_pkt)?;
    assert_eq!(sink_decoded.body["sinkList"][0]["name"], json!("default"));

    // Inbound `kdeconnect.systemvolume.request` adjusts desktop volume & mute.
    let set_vol_req = wire_roundtrip(&Packet::new(
        types::SYSTEMVOLUME_REQUEST,
        json!({ "name": "default", "volume": 35, "muted": true }),
    )?)?;
    let _ = host.dispatch(&set_vol_req).await;
    assert_eq!(mock.volume().percent, 35);
    assert!(mock.volume().muted);

    // Inbound `kdeconnect.systemvolume` from phone populates `remotesystemvolume` telemetry,
    // and outbound `RemoteVolumeSet` / `RemoteVolumeMute` / `RemoteVolumeRequestSinks` emit valid wire frames.
    let phone_sinks = wire_roundtrip(&Packet::new(
        types::SYSTEMVOLUME,
        json!({
            "sinkList": [{
                "name": "phone_media",
                "description": "Media Stream",
                "volume": 70,
                "maxVolume": 100,
                "muted": false,
                "enabled": true,
            }]
        }),
    )?)?;
    let _ = host.dispatch(&phone_sinks).await;
    let tel = host.telemetry();
    assert_eq!(tel.sinks.len(), 1);
    assert_eq!(tel.sinks[0].name, "phone_media");
    assert_eq!(tel.sinks[0].volume, Some(70));

    let rv_set_disp = host
        .act(&PluginAction::RemoteVolumeSet {
            name: "phone_media".to_string(),
            volume: 85,
        })
        .await;
    let rv_set = wire_roundtrip(&rv_set_disp.packets[0])?;
    assert_eq!(rv_set.ptype, types::SYSTEMVOLUME_REQUEST);
    assert_eq!(rv_set.body["name"], json!("phone_media"));
    assert_eq!(rv_set.body["volume"], json!(85));

    let rv_mute_disp = host
        .act(&PluginAction::RemoteVolumeMute {
            name: "phone_media".to_string(),
            muted: true,
        })
        .await;
    let rv_mute = wire_roundtrip(&rv_mute_disp.packets[0])?;
    assert_eq!(rv_mute.body["muted"], json!(true));

    let rv_req_disp = host.act(&PluginAction::RemoteVolumeRequestSinks).await;
    let rv_req = wire_roundtrip(&rv_req_disp.packets[0])?;
    assert_eq!(rv_req.body["requestSinks"], json!(true));

    // 2. `connectivity_report` dual-SIM report populates ordered telemetry and clears on disconnect.
    let conn_pkt = wire_roundtrip(&Packet::new(
        types::CONNECTIVITY_REPORT,
        json!({
            "signalStrengths": {
                "sub_2": { "networkType": "LTE", "signalStrength": 2 },
                "sub_1": { "networkType": "5G", "signalStrength": 4 },
            }
        }),
    )?)?;
    let _ = host.dispatch(&conn_pkt).await;
    let conn_tel = host
        .telemetry()
        .connectivity
        .ok_or("expected connectivity telemetry")?;
    assert_eq!(conn_tel.subscriptions.len(), 2);
    assert_eq!(conn_tel.subscriptions[0].slot_id, "sub_1");
    assert_eq!(conn_tel.subscriptions[0].network_type, "5G");
    assert_eq!(conn_tel.subscriptions[0].signal_strength, 4);
    assert_eq!(conn_tel.subscriptions[1].slot_id, "sub_2");
    assert_eq!(conn_tel.subscriptions[1].signal_strength, 2);

    // 3. `ping` outbound -> wire -> inbound emits typed `PluginEvent::Ping` + desktop notification.
    let ping_out = host
        .act(&PluginAction::Ping {
            message: Some("wire check".to_string()),
        })
        .await;
    let ping_wire = wire_roundtrip(&ping_out.packets[0])?;
    assert_eq!(ping_wire.ptype, types::PING);
    let ping_in = host.dispatch(&ping_wire).await;
    assert!(ping_in.events.iter().any(|ev| matches!(
        ev,
        PluginEvent::Ping {
            message: Some(ref msg),
        } if msg == "wire check"
    )));

    // 4. `findmyphone` outbound -> wire -> `findthisdevice` inbound emits critical ring notification.
    let before_notifs = mock.notifications().len();
    let ring_out = host.act(&PluginAction::FindMyPhone).await;
    let ring_wire = wire_roundtrip(&ring_out.packets[0])?;
    assert_eq!(ring_wire.ptype, types::FINDMYPHONE_REQUEST);
    let _ = host.dispatch(&ring_wire).await;
    let notifs = mock.notifications();
    assert!(notifs.len() > before_notifs);
    let last_notif = notifs.last().ok_or("expected ring notification")?;
    assert_eq!(last_notif.urgency, Urgency::Critical);

    let _ = host.on_disconnect().await;
    assert!(host.telemetry().connectivity.is_none());
    Ok(())
}

#[tokio::test]
async fn runcommand_and_mpris_wave3_actions_round_trip_end_to_end() -> TestResult {
    let mock = MockDesktop::with_files()?;
    let mut config = PluginConfig::new();
    #[cfg(windows)]
    let cmd_spec = "banner:Print banner:cmd /C echo handfast-wave3-ok";
    #[cfg(not(windows))]
    let cmd_spec = "banner:Print banner:echo handfast-wave3-ok";
    config.insert("runcommand", "commands", cmd_spec);

    let mut desktop_host = build_host(mock.desktop(), config);
    let mut peer_host = build_host(mock.desktop(), PluginConfig::new());

    // 1. Desktop advertises allowlisted `commandList` on connect; peer caches it in `remotecommands`.
    let desktop_connect = desktop_host.on_connect().await;
    let _ = peer_host.on_connect().await;
    let cmd_list_pkt = desktop_connect
        .packets
        .iter()
        .find(|p| p.ptype == types::RUNCOMMAND)
        .ok_or("expected kdeconnect.runcommand on connect")?;
    let cmd_list_wire = wire_roundtrip(cmd_list_pkt)?;
    let _ = peer_host.dispatch(&cmd_list_wire).await;

    let peer_cmds = peer_host.telemetry().commands;
    assert_eq!(peer_cmds.len(), 1);
    assert_eq!(peer_cmds[0].key, "banner");
    assert_eq!(peer_cmds[0].name, "Print banner");

    // Peer requests fresh command list (`requestCommandList: true`) -> desktop replies with `commandList`.
    let list_req_disp = peer_host.act(&PluginAction::RemoteCommandsList).await;
    let list_req_wire = wire_roundtrip(&list_req_disp.packets[0])?;
    assert_eq!(list_req_wire.body["requestCommandList"], json!(true));
    let list_reply = desktop_host.dispatch(&list_req_wire).await;
    assert_eq!(list_reply.packets.len(), 1);
    let parsed_list: Value = serde_json::from_str(
        list_reply.packets[0].body["commandList"]
            .as_str()
            .ok_or("commandList must be JSON string")?,
    )?;
    assert_eq!(parsed_list["banner"]["name"], json!("Print banner"));

    // Peer triggers execution (`RemoteCommandRun { key: "banner" }`) -> desktop runs allowlisted child
    // and streams `commandStarted`, `commandOutput`, and `commandFinished` (`exitCode: 0`) across ticks.
    let exec_req_disp = peer_host
        .act(&PluginAction::RemoteCommandRun {
            key: "banner".to_string(),
        })
        .await;
    let exec_req_wire = wire_roundtrip(&exec_req_disp.packets[0])?;
    let _ = desktop_host.dispatch(&exec_req_wire).await;
    assert_eq!(
        desktop_host.next_tick_interval(),
        Some(Duration::ZERO),
        "queued commandStarted packet arms immediate 0ns flush deadline"
    );

    let mut saw_started = false;
    let mut saw_output = false;
    let mut saw_finished_zero = false;
    for _ in 0..25 {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let (tick_out, _) = desktop_host
            .on_tick_scheduled(Instant::now() + Duration::from_secs(1))
            .await;
        for pkt in &tick_out.packets {
            let decoded = wire_roundtrip(pkt)?;
            if decoded.ptype == types::RUNCOMMAND_OUTPUT {
                if decoded.body.get("commandStarted") == Some(&json!(true)) {
                    saw_started = true;
                }
                if decoded.body.get("commandOutput") == Some(&json!(true)) {
                    if let Some(lines) = decoded.body.get("stdout").and_then(Value::as_array) {
                        if lines
                            .iter()
                            .any(|l| l.as_str().is_some_and(|s| s.contains("handfast-wave3-ok")))
                        {
                            assert!(
                                !saw_finished_zero,
                                "commandOutput must arrive before commandFinished"
                            );
                            saw_output = true;
                        }
                    }
                }
                if decoded.body.get("commandFinished") == Some(&json!(true))
                    && decoded.body.get("exitCode") == Some(&json!(0))
                {
                    saw_finished_zero = true;
                }
            }
        }
        if saw_started && saw_output && saw_finished_zero {
            break;
        }
    }
    assert!(saw_started, "expected commandStarted packet");
    assert!(saw_output, "expected commandOutput with banner text");
    assert!(
        saw_finished_zero,
        "expected commandFinished with exitCode 0"
    );

    // 2. Wave 3 MPRIS actions (`MprisSetPosition`, `MprisSetLoopStatus`, `MprisSetShuffle`) + telemetry.
    let pos_disp = peer_host
        .act(&PluginAction::MprisSetPosition {
            player: "Spotify".to_string(),
            position_ms: 120_000,
        })
        .await;
    let pos_wire = wire_roundtrip(&pos_disp.packets[0])?;
    assert_eq!(pos_wire.ptype, types::MPRIS_REQUEST);
    assert_eq!(pos_wire.body["SetPosition"], json!(120_000));

    let loop_disp = peer_host
        .act(&PluginAction::MprisSetLoopStatus {
            player: "Spotify".to_string(),
            loop_status: "Playlist".to_string(),
        })
        .await;
    let loop_wire = wire_roundtrip(&loop_disp.packets[0])?;
    assert_eq!(loop_wire.body["loopStatus"], json!("Playlist"));

    let shuf_disp = peer_host
        .act(&PluginAction::MprisSetShuffle {
            player: "Spotify".to_string(),
            shuffle: true,
        })
        .await;
    let shuf_wire = wire_roundtrip(&shuf_disp.packets[0])?;
    assert_eq!(shuf_wire.body["shuffle"], json!(true));

    let mpris_state = wire_roundtrip(&Packet::new(
        types::MPRIS,
        json!({
            "playerList": ["Spotify"],
            "player": "Spotify",
            "title": "Derezzed",
            "isPlaying": true,
            "pos": 120_000,
            "length": 164_000,
            "canSeek": true,
            "loopStatus": "Playlist",
            "shuffle": true,
        }),
    )?)?;
    let _ = peer_host.dispatch(&mpris_state).await;
    let mpris_tel = peer_host.telemetry();
    assert_eq!(mpris_tel.players.len(), 1);
    assert_eq!(mpris_tel.players[0].pos_ms, 120_000);
    assert_eq!(
        mpris_tel.players[0].loop_status.as_deref(),
        Some("Playlist")
    );
    assert_eq!(mpris_tel.players[0].shuffle, Some(true));

    Ok(())
}
