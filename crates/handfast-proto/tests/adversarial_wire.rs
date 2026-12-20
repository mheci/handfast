//! Adversarial wire framing, malformed JSON, UTF-8/NUL/nesting, and forward-compatibility tests.

use std::error::Error;
use std::pin::Pin;
use std::task::{Context, Poll};

use handfast_proto::{frame, types, Packet, ProtoError};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWriteExt, ReadBuf};

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

struct DripReader<'a> {
    bytes: &'a [u8],
    step: usize,
}

impl AsyncRead for DripReader<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.bytes.is_empty() || buf.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let take = self.bytes.len().min(buf.remaining()).min(self.step.max(1));
        buf.put_slice(&self.bytes[..take]);
        self.bytes = &self.bytes[take..];
        Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn slowloris_single_byte_drip_truncated_and_oversized_frames_are_resilient() -> TestResult {
    let valid = Packet::from_body(
        types::PING,
        &json!({ "message": "drip-frame", "extra": [1, 2, 3] }),
    )?;
    let encoded = frame::encode(&valid)?;

    // 1. 1-byte-at-a-time drip delivery succeeds cleanly and reuses scratch buffer.
    let mut drip = DripReader {
        bytes: &encoded,
        step: 1,
    };
    let mut scratch = Vec::new();
    let got = frame::read_frame_into(&mut drip, &mut scratch)
        .await?
        .ok_or("expected frame")?;
    assert_eq!(got, valid);
    assert!(frame::read_frame_into(&mut drip, &mut scratch)
        .await?
        .is_none());

    // 2. Truncated mid-header (1..=3 bytes) and mid-body fail with UnexpectedEof.
    for cut in [1usize, 2, 3, 5, encoded.len() - 1] {
        let mut partial = DripReader {
            bytes: &encoded[..cut],
            step: 1,
        };
        let res = frame::read_frame_into(&mut partial, &mut scratch).await;
        assert!(matches!(res, Err(ProtoError::Io(_))), "cut={cut}: {res:?}");
    }

    // 3. Declared header exceeding MAX_FRAME_SIZE is rejected immediately BEFORE allocating body.
    let over_len = u32::try_from(frame::MAX_FRAME_SIZE)?.to_be_bytes();
    let mut oversized_hdr = DripReader {
        bytes: &over_len,
        step: 2,
    };
    let cap_before = scratch.capacity();
    let res = frame::read_frame_into(&mut oversized_hdr, &mut scratch).await;
    assert!(matches!(res, Err(ProtoError::FrameTooLarge { .. })));
    assert_eq!(
        scratch.capacity(),
        cap_before,
        "oversized header must not allocate multi-megabyte buffer"
    );

    // 4. Zero-length header is rejected on both sync decode and async read.
    let zero_hdr = [0u8, 0, 0, 0];
    assert!(matches!(
        frame::decode(&zero_hdr),
        Err(ProtoError::EmptyFrame)
    ));
    let (mut writer, mut reader) = tokio::io::duplex(64);
    writer.write_all(&zero_hdr).await?;
    drop(writer);
    assert!(matches!(
        frame::read_frame_into(&mut reader, &mut scratch).await,
        Err(ProtoError::EmptyFrame)
    ));
    Ok(())
}

#[test]
fn invalid_utf8_nul_lone_surrogates_and_deeply_nested_json_never_panic() -> TestResult {
    // Raw invalid UTF-8 inside declared frame payload.
    let bad_utf8_body = b"{\"id\":1,\"type\":\"kdeconnect.ping\",\"body\":{\"msg\":\"\xff\xfe\"}}";
    let mut bad_frame = u32::try_from(bad_utf8_body.len())?.to_be_bytes().to_vec();
    bad_frame.extend_from_slice(bad_utf8_body);
    assert!(frame::decode(&bad_frame).is_err());

    // Lone UTF-16 surrogate escape (`\uD800`) is rejected by serde_json.
    let lone_surrogate = b"{\"id\":1,\"type\":\"kdeconnect.ping\",\"body\":{\"msg\":\"\\uD800\"}}";
    let mut surr_frame = u32::try_from(lone_surrogate.len())?.to_be_bytes().to_vec();
    surr_frame.extend_from_slice(lone_surrogate);
    assert!(frame::decode(&surr_frame).is_err());

    // Embedded NUL escape (`\u0000`) inside `type` is rejected by packet-type validation.
    let nul_in_type = b"{\"id\":1,\"type\":\"kdeconnect.ping\\u0000\",\"body\":{}}";
    let mut nul_type_frame = u32::try_from(nul_in_type.len())?.to_be_bytes().to_vec();
    nul_type_frame.extend_from_slice(nul_in_type);
    assert!(matches!(
        frame::decode(&nul_type_frame),
        Err(ProtoError::InvalidPacketType(_))
    ));

    // 300-level deeply nested JSON payload is stopped cleanly by serde_json's recursion limit.
    let depth = 300;
    let mut nested = String::from("{\"id\":1,\"type\":\"kdeconnect.ping\",\"body\":");
    for _ in 0..depth {
        nested.push_str("{\"a\":");
    }
    nested.push('1');
    for _ in 0..depth {
        nested.push('}');
    }
    nested.push('}');
    let mut nested_frame = u32::try_from(nested.len())?.to_be_bytes().to_vec();
    nested_frame.extend_from_slice(nested.as_bytes());
    assert!(
        frame::decode(&nested_frame).is_err(),
        "deeply nested JSON must hit recursion guard without stack overflow"
    );
    Ok(())
}

#[test]
fn forward_compatibility_preserves_unknown_future_packet_types_and_extra_fields() -> TestResult {
    let raw = br#"{
        "id": "9223372036854775807",
        "type": "kdeconnect.future_feature_v9.sync_state",
        "body": {
            "newFlag": true,
            "nested": { "version": 99, "tags": ["alpha", "beta"] }
        },
        "payloadSize": 4096,
        "payloadTransferInfo": {
            "port": 1739,
            "futureCipherHint": "tls13-quic",
            "experimentalChannel": 2
        },
        "ignoredTopLevelExtension": "tolerated"
    }"#;
    let mut framed = u32::try_from(raw.len())?.to_be_bytes().to_vec();
    framed.extend_from_slice(raw);

    let decoded = frame::decode(&framed)?;
    assert_eq!(decoded.id, i64::MAX);
    assert_eq!(decoded.ptype, "kdeconnect.future_feature_v9.sync_state");
    assert_eq!(decoded.body["newFlag"], json!(true));
    let info = decoded
        .payload_transfer_info
        .as_ref()
        .ok_or("missing transfer info")?;
    assert_eq!(info.port, 1739);
    assert_eq!(info.extra["futureCipherHint"], json!("tls13-quic"));

    // Round-trip re-encoding preserves unknown body and payloadTransferInfo fields.
    let reencoded = frame::encode(&decoded)?;
    let roundtripped = frame::decode(&reencoded)?;
    assert_eq!(roundtripped, decoded);
    Ok(())
}
