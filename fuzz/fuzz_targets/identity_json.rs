#![no_main]

use handfast_net::{PairingSession, PairingState};
use handfast_proto::PairingRequest;
use libfuzzer_sys::fuzz_target;

fn drive_pairing_trace(data: &[u8]) {
    let mut session = PairingSession::with_paired(data.first().copied().unwrap_or(0) & 1 == 1);
    for chunk in data.chunks(18) {
        if chunk.len() < 2 {
            break;
        }
        let op = chunk[0] % 6;
        let ver = if chunk[1] & 1 == 0 { 8 } else { 7 };
        let ts = if chunk.len() >= 10 {
            i64::from_le_bytes([
                chunk[2], chunk[3], chunk[4], chunk[5], chunk[6], chunk[7], chunk[8], chunk[9],
            ])
        } else {
            0
        };
        let now = if chunk.len() >= 18 {
            i64::from_le_bytes([
                chunk[10], chunk[11], chunk[12], chunk[13], chunk[14], chunk[15], chunk[16],
                chunk[17],
            ])
        } else {
            1_700_000_000
        };
        match op {
            0 => {
                let _ = session.request(ts);
            }
            1 => {
                let _ = session.accept();
            }
            2 => {
                let _ = session.reject();
                assert_eq!(session.state(), PairingState::Unpaired);
            }
            3 => {
                let _ = session.unpair();
                assert_eq!(session.state(), PairingState::Unpaired);
            }
            4 => {
                let req = PairingRequest::request(ts);
                let _ = session.handle_at_for_version(&req, ver, now);
            }
            _ => {
                let req = if chunk[1] & 2 == 0 {
                    PairingRequest::accept()
                } else {
                    PairingRequest::reject()
                };
                let _ = session.handle_at_for_version(&req, ver, now);
            }
        }
        let _ = session.is_expired(now);
        if let PairingState::Requested { timestamp } = session.state() {
            assert!(
                timestamp >= 0,
                "pending pairing timestamp must never be negative"
            );
        }
    }
}

fuzz_target!(|data: &[u8]| {
    drive_pairing_trace(data);
    if let Ok(packet) = serde_json::from_slice::<handfast_proto::Packet>(data) {
        let _ = handfast_proto::Identity::from_packet(&packet);
        if let Ok(req) = handfast_proto::PairingRequest::from_packet(&packet) {
            let mut session = PairingSession::new();
            let _ = session.handle_at_for_version(&req, 8, 1_700_000_000);
            let _ = session.handle_at_for_version(&req, 7, 1_700_000_000);
        }
    }
});
