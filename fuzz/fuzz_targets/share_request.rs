#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(packet) = serde_json::from_slice::<handfast_proto::Packet>(data) {
        let _ = handfast_proto::ShareRequest::from_packet(&packet);
        let _ = handfast_proto::ShareRequest::update_from_packet(&packet);
        let _ = packet.payload_offer();
        let _ = packet.payload_offer_in_range(0, 0);
    }
});
