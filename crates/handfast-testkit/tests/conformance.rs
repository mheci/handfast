//! Cross-checks between the independent peer and the production codec.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;

use handfast_testkit::frame::{decode as testkit_decode, encode as testkit_encode, WirePacket};
use handfast_testkit::peer::run_self_test;
use handfast_testkit::vectors::load_dir;
use serde_json::json;

fn vector_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/vectors")
}

#[test]
fn production_codec_decodes_every_golden_vector() {
    let vectors = load_dir(vector_dir()).unwrap();
    assert!(vectors.len() >= 10);
    for vector in vectors {
        let packet: handfast_proto::Packet = serde_json::from_value(vector.packet.clone())
            .unwrap_or_else(|error| panic!("{}: {error}", vector.name));
        packet
            .validate()
            .unwrap_or_else(|error| panic!("{}: {error}", vector.name));
        let frame = handfast_proto::frame::encode(&packet).unwrap();
        let decoded = handfast_proto::frame::decode(&frame).unwrap();
        assert_eq!(decoded, packet, "{}", vector.name);
    }
}

#[test]
fn every_implemented_plugin_has_at_least_one_golden_vector() {
    // The parity doc requires a golden vector per plugin. This ties the
    // requirement to the roster so a new plugin cannot be added without one.
    let vectors = load_dir(vector_dir()).unwrap();
    let covered: std::collections::HashSet<&str> = vectors
        .iter()
        .filter_map(|vector| vector.packet.get("type")?.as_str())
        .collect();

    let mut missing = Vec::new();
    for meta in handfast_plugins::metas()
        .iter()
        .filter(|meta| meta.status == handfast_runtime::PluginStatus::Implemented)
    {
        let packets: Vec<&str> = meta
            .incoming
            .iter()
            .chain(meta.outgoing.iter())
            .copied()
            .collect();
        // A connection-driven plugin (screensaver_inhibit) speaks no packets.
        if packets.is_empty() {
            continue;
        }
        if !packets.iter().any(|packet| covered.contains(packet)) {
            missing.push(meta.name);
        }
    }
    assert!(
        missing.is_empty(),
        "plugins with no golden vector: {missing:?}"
    );
}

#[test]
fn independent_and_production_frames_agree() {
    let wire = WirePacket {
        id: 0,
        ptype: "kdeconnect.ping".to_string(),
        body: json!({"message": "cross-check"})
            .as_object()
            .cloned()
            .unwrap(),
        payload_size: None,
        payload_transfer_info: None,
    };

    let testkit_frame = testkit_encode(&wire).unwrap();
    let production = handfast_proto::frame::decode(&testkit_frame).unwrap();
    assert_eq!(production.ptype, "kdeconnect.ping");
    assert_eq!(production.body["message"], json!("cross-check"));

    let production_frame = handfast_proto::frame::encode(&production).unwrap();
    let back = testkit_decode(&production_frame).unwrap();
    assert_eq!(back.ptype, wire.ptype);
    assert_eq!(back.body, wire.body);
}

#[test]
fn production_codec_rejects_independent_length_errors() {
    let wire = WirePacket {
        id: 0,
        ptype: "kdeconnect.ping".to_string(),
        body: serde_json::Map::new(),
        payload_size: None,
        payload_transfer_info: None,
    };
    let mut frame = testkit_encode(&wire).unwrap();
    frame.push(0);
    assert!(handfast_proto::frame::decode(&frame).is_err());
}

#[tokio::test]
async fn rust_peer_self_test_passes() {
    let report = run_self_test().await.unwrap();
    assert!(report.paired);
    assert!(report.ping_received);
    assert_eq!(report.client_sent, 3);
    assert_eq!(report.server_sent, 2);
}

#[tokio::test]
async fn every_golden_vector_dispatches_through_device_host_without_runtime_error() {
    let vectors = load_dir(vector_dir()).unwrap();
    let registry = handfast_plugins::registry();
    let device = handfast_runtime::Device::new(
        handfast_proto::DeviceId::generate(),
        handfast_proto::DeviceName::new("Vector Peer"),
        handfast_proto::DeviceType::Phone,
    );
    let mut host =
        handfast_runtime::DeviceHost::new(device, &registry, handfast_runtime::Desktop::default());

    for vector in vectors {
        let packet: handfast_proto::Packet = serde_json::from_value(vector.packet.clone())
            .unwrap_or_else(|error| panic!("{}: {error}", vector.name));
        let dispatch = host.dispatch(&packet).await;
        assert!(
            dispatch.errors.is_empty(),
            "golden vector {} produced runtime errors: {:?}",
            vector.name,
            dispatch.errors
        );
    }
}

#[tokio::test]
async fn golden_vectors_round_trip_through_streaming_read_frame_into() {
    let vectors = load_dir(vector_dir()).unwrap();
    let mut stream_bytes = Vec::new();
    let mut expected = Vec::with_capacity(vectors.len());

    for vector in &vectors {
        let packet: handfast_proto::Packet = serde_json::from_value(vector.packet.clone())
            .unwrap_or_else(|error| panic!("{}: {error}", vector.name));
        let frame = handfast_proto::frame::encode(&packet).unwrap();
        stream_bytes.extend_from_slice(&frame);
        expected.push((vector.name.clone(), packet));
    }

    let mut reader = tokio::io::BufReader::new(stream_bytes.as_slice());
    let mut reusable_buf = Vec::new();
    for (name, packet) in expected {
        let decoded = handfast_proto::frame::read_frame_into(&mut reader, &mut reusable_buf)
            .await
            .unwrap_or_else(|error| panic!("{name}: {error}"))
            .unwrap_or_else(|| panic!("{name}: unexpected EOF"));
        assert_eq!(decoded, packet, "{name}");
    }
    assert!(
        handfast_proto::frame::read_frame_into(&mut reader, &mut reusable_buf)
            .await
            .unwrap()
            .is_none(),
        "stream must end cleanly at EOF"
    );
}

#[tokio::test]
async fn unknown_future_packet_types_and_extra_fields_are_tolerated() {
    let raw = json!({
        "id": 999999,
        "type": "kdeconnect.future_plugin.v2",
        "body": {
            "unknownFlag": true,
            "nested": { "items": [1, 2, 3] }
        },
        "extraTopLevelField": "ignored"
    });
    let mut line_bytes = serde_json::to_vec(&raw).unwrap();
    line_bytes.push(b'\n');

    let from_json: handfast_proto::Packet =
        serde_json::from_slice(&line_bytes).expect("forward-compatible JSON decode");
    let mut framed = (line_bytes.len() as u32).to_be_bytes().to_vec();
    framed.extend_from_slice(&line_bytes);
    let packet = handfast_proto::frame::decode(&framed).expect("forward-compatible frame decode");
    assert_eq!(packet, from_json);
    assert_eq!(packet.ptype, "kdeconnect.future_plugin.v2");

    let registry = handfast_plugins::registry();
    let device = handfast_runtime::Device::new(
        handfast_proto::DeviceId::generate(),
        handfast_proto::DeviceName::new("Future Peer"),
        handfast_proto::DeviceType::Phone,
    );
    let mut host =
        handfast_runtime::DeviceHost::new(device, &registry, handfast_runtime::Desktop::default());
    let dispatch = host.dispatch(&packet).await;
    assert!(dispatch.errors.is_empty());
    assert!(dispatch.packets.is_empty());
}
