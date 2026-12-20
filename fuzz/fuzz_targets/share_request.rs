#![no_main]

use handfast_plugins::share::{is_safe_share_url, sanitize_share_filename};
use libfuzzer_sys::fuzz_target;

fn assert_clean_filename(clean: &str) {
    assert!(!clean.is_empty());
    assert!(clean.len() <= 239);
    assert_ne!(clean, ".");
    assert_ne!(clean, "..");
    assert!(!clean.ends_with('.'));
    assert!(!clean.ends_with(char::is_whitespace));
    assert!(!clean.chars().any(|ch| {
        ch.is_control()
            || matches!(
                ch,
                '/' | '\\'
                    | ':'
                    | '<'
                    | '>'
                    | '"'
                    | '|'
                    | '?'
                    | '*'
                    | '\u{200E}'
                    | '\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2066}'..='\u{2069}'
            )
    }));
    let stem = clean
        .split('.')
        .next()
        .unwrap_or(clean)
        .trim_end_matches(char::is_whitespace)
        .to_ascii_uppercase();
    assert!(!matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "CLOCK$"
            | "CONIN$"
            | "CONOUT$"
            | "COM0"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT0"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ));
}

fn check_str_surfaces(candidate: &str) {
    if let Some(clean) = sanitize_share_filename(candidate) {
        assert_clean_filename(&clean);
    }
    if is_safe_share_url(candidate) {
        assert!(!candidate.is_empty());
        assert!(candidate.len() <= 8192);
        assert_eq!(candidate.trim(), candidate);
        assert!(!candidate.chars().any(char::is_control));
        let lower = candidate.to_ascii_lowercase();
        assert!(
            lower.starts_with("http://")
                || lower.starts_with("https://")
                || lower.starts_with("mailto:")
        );
    }
}

fuzz_target!(|data: &[u8]| {
    let lossy = String::from_utf8_lossy(data);
    check_str_surfaces(&lossy);

    if let Ok(packet) = serde_json::from_slice::<handfast_proto::Packet>(data) {
        if let Ok(req) = handfast_proto::ShareRequest::from_packet(&packet) {
            match req {
                handfast_proto::ShareRequest::File(file) => {
                    if let Some(ref raw) = file.filename {
                        check_str_surfaces(raw);
                    }
                }
                handfast_proto::ShareRequest::Url(ref url) => {
                    check_str_surfaces(url);
                }
                handfast_proto::ShareRequest::Text(_) => {}
            }
        }
        let _ = handfast_proto::ShareRequest::update_from_packet(&packet);
        let _ = packet.payload_offer();
        let _ = packet.payload_offer_in_range(0, 0);
    }
});
