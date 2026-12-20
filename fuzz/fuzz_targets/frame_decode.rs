#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(packet) = handfast_proto::frame::decode(data) {
        let _ = packet.validate();
        let _ = packet.payload();
        let _ = packet.payload_offer();
        let _ = packet.payload_offer_in_range(0, 0);
        if let Ok(encoded) = handfast_proto::frame::encode(&packet) {
            let _ = handfast_proto::frame::decode(&encoded);
        }
    }
});
