//! Share plugin.
//!
//! Parses share requests into text, URL and file transfer intents. The plugin
//! never opens a socket or a file: the session runs every transfer and the
//! desktop adapters own the side effects.

use std::collections::{HashSet, VecDeque};
use std::hash::{Hash, Hasher};

use async_trait::async_trait;
use handfast_proto::share::{text_request, url_request, ShareRequest};
use handfast_proto::{types, Packet};
use handfast_runtime::{
    LogLevel, Plugin, PluginAction, PluginContext, PluginError, PluginEvent, PluginFactory,
    PluginMeta, PluginOutput, Transfer,
};
use serde_json::{Map, Value};

use crate::roster;

const MALFORMED_REQUEST: &str = "discarding malformed share request";
const MALFORMED_UPDATE: &str = "discarding malformed share update";
const TEXT_NOT_COPIED: &str = "share text could not be copied to the clipboard";
const URL_NOT_OPENED: &str = "share url could not be opened";
const UNSAFE_URL: &str = "discarding share url with an unsafe scheme";
const RECENT_LIMIT: usize = 64;
const MAX_URL_BYTES: usize = 8 * 1024;
const MAX_SHARE_FILENAME_BYTES: usize = 239;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct DedupKey {
    id: i64,
    digest: u64,
}

struct FnvHasher(u64);

impl FnvHasher {
    const fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl Hasher for FnvHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        self.0 = h;
    }
}

fn hash_json_map(map: &Map<String, Value>, hasher: &mut FnvHasher) {
    map.len().hash(hasher);
    for (k, v) in map {
        k.hash(hasher);
        hash_json_value(v, hasher);
    }
}

fn hash_json_value(value: &Value, hasher: &mut FnvHasher) {
    match value {
        Value::Null => 0u8.hash(hasher),
        Value::Bool(b) => {
            1u8.hash(hasher);
            b.hash(hasher);
        }
        Value::Number(n) => {
            2u8.hash(hasher);
            if let Some(i) = n.as_i64() {
                0u8.hash(hasher);
                i.hash(hasher);
            } else if let Some(u) = n.as_u64() {
                1u8.hash(hasher);
                u.hash(hasher);
            } else if let Some(f) = n.as_f64() {
                2u8.hash(hasher);
                f.to_bits().hash(hasher);
            }
        }
        Value::String(s) => {
            3u8.hash(hasher);
            s.hash(hasher);
        }
        Value::Array(arr) => {
            4u8.hash(hasher);
            arr.len().hash(hasher);
            for item in arr {
                hash_json_value(item, hasher);
            }
        }
        Value::Object(map) => {
            5u8.hash(hasher);
            hash_json_map(map, hasher);
        }
    }
}

/// Applies inbound share requests and returns transfer intents.
#[derive(Debug, Default)]
pub struct SharePlugin {
    seen_order: VecDeque<DedupKey>,
    seen_set: HashSet<DedupKey>,
}

impl SharePlugin {
    /// Create a share plugin.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Only non-zero ids with identical wire content dedupe: `id` is a
    /// millisecond timestamp, so a remote KDE Connect batch sender legitimately
    /// emits multiple distinct files in the same millisecond.
    fn is_duplicate(&mut self, packet: &Packet) -> bool {
        if packet.id == 0
            || !matches!(
                packet.ptype.as_str(),
                types::SHARE_REQUEST | types::SHARE_REQUEST_UPDATE
            )
        {
            return false;
        }
        let mut hasher = FnvHasher::new();
        packet.ptype.hash(&mut hasher);
        packet.payload_size.hash(&mut hasher);
        packet
            .payload_transfer_info
            .as_ref()
            .map(|info| info.port)
            .hash(&mut hasher);
        hash_json_map(&packet.body, &mut hasher);
        let key = DedupKey {
            id: packet.id,
            digest: hasher.finish(),
        };
        if !self.seen_set.insert(key) {
            return true;
        }
        self.seen_order.push_back(key);
        if self.seen_order.len() > RECENT_LIMIT {
            if let Some(expired) = self.seen_order.pop_front() {
                self.seen_set.remove(&expired);
            }
        }
        false
    }
}

fn warn(message: &str) -> PluginEvent {
    PluginEvent::Log {
        level: LogLevel::Warn,
        message: message.to_string(),
    }
}

fn malformed(message: &str) -> PluginOutput {
    PluginOutput::new().with_event(warn(message))
}

fn is_bidi_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

fn is_windows_reserved_stem(stem: &str) -> bool {
    let trimmed = stem.trim_end_matches(|c: char| c.is_whitespace());
    if ["CON", "PRN", "AUX", "NUL", "CLOCK$", "CONIN$", "CONOUT$"]
        .iter()
        .any(|reserved| trimmed.eq_ignore_ascii_case(reserved))
    {
        return true;
    }
    let mut chars = trimmed.chars();
    let (Some(c0), Some(c1), Some(c2), Some(c3), None) = (
        chars.next(),
        chars.next(),
        chars.next(),
        chars.next(),
        chars.next(),
    ) else {
        return false;
    };
    let prefix = [
        c0.to_ascii_uppercase(),
        c1.to_ascii_uppercase(),
        c2.to_ascii_uppercase(),
    ];
    (prefix == ['C', 'O', 'M'] || prefix == ['L', 'P', 'T'])
        && (c3.is_ascii_digit() || matches!(c3, '\u{00b9}' | '\u{00b2}' | '\u{00b3}'))
}

fn truncate_utf8_boundary(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Sanitize an untrusted peer filename at the protocol boundary.
///
/// Strips directory components (`/` and `\`), Windows drive-relative prefixes
/// (`C:foo`), and NTFS Alternate Data Stream suffixes (`:stream`, `:$DATA`),
/// replaces control/bidi and Win32-invalid characters (`< > " | ? *`) with `_`,
/// strips trailing dots and whitespace, prefixes Windows reserved device names
/// (`CON`, `PRN`, `AUX`, `NUL`, `COM0`–`COM9`, `LPT0`–`LPT9`, including
/// superscript variants and extensions), and caps UTF-8 byte length while
/// preserving the file extension. Returns `None` when nothing usable remains.
#[must_use]
pub fn sanitize_share_filename(raw: &str) -> Option<String> {
    let mut base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    // Strip bare Windows drive prefix (`C:report.pdf` -> `report.pdf`).
    if base.len() >= 2 && base.as_bytes()[0].is_ascii_alphabetic() && base.as_bytes()[1] == b':' {
        base = &base[2..];
    }
    // Strip any NTFS Alternate Data Stream suffix (`file.txt:Zone.Identifier` -> `file.txt`).
    if let Some((before_ads, _)) = base.split_once(':') {
        base = before_ads;
    }

    let mut cleaned: String = base
        .chars()
        .map(|ch| {
            if ch.is_control()
                || is_bidi_control(ch)
                || matches!(ch, '<' | '>' | '"' | '|' | '?' | '*' | ':')
            {
                '_'
            } else {
                ch
            }
        })
        .collect();

    let trimmed_len = cleaned
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
        .len();
    cleaned.truncate(trimmed_len);

    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        return None;
    }

    let stem = cleaned.split('.').next().unwrap_or(&cleaned);
    if is_windows_reserved_stem(stem) {
        cleaned.insert(0, '_');
    }

    if cleaned.len() > MAX_SHARE_FILENAME_BYTES {
        cleaned = match cleaned.rfind('.') {
            Some(dot) if dot > 0 && cleaned.len() - dot <= 32 => {
                let ext = &cleaned[dot..];
                let stem_budget = MAX_SHARE_FILENAME_BYTES.saturating_sub(ext.len());
                let kept_stem = truncate_utf8_boundary(&cleaned[..dot], stem_budget)
                    .trim_end_matches(|c: char| c == '.' || c.is_whitespace());
                if kept_stem.is_empty() {
                    truncate_utf8_boundary(&cleaned, MAX_SHARE_FILENAME_BYTES).to_string()
                } else {
                    format!("{kept_stem}{ext}")
                }
            }
            _ => truncate_utf8_boundary(&cleaned, MAX_SHARE_FILENAME_BYTES).to_string(),
        };
        let retrimmed = cleaned
            .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
            .len();
        cleaned.truncate(retrimmed);
        if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
            return None;
        }
        let stem = cleaned.split('.').next().unwrap_or(&cleaned);
        if is_windows_reserved_stem(stem) {
            cleaned.insert(0, '_');
            if cleaned.len() > MAX_SHARE_FILENAME_BYTES {
                cleaned = truncate_utf8_boundary(&cleaned, MAX_SHARE_FILENAME_BYTES)
                    .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
                    .to_string();
            }
        }
    }

    if cleaned.is_empty() || cleaned == "." || cleaned == ".." {
        None
    } else {
        Some(cleaned)
    }
}

/// Check whether a shared URL is safe to open in a desktop browser or mail
/// client (`http://`, `https://`, or `mailto:` with a non-empty target, bounded
/// length, and zero control, bidi, or leading/trailing whitespace characters).
#[must_use]
pub fn is_safe_share_url(url: &str) -> bool {
    is_safe_url(url)
}

/// Only `http`, `https` and `mailto` are opened, with non-empty host/address
/// targets and zero control, bidi, or leading/trailing whitespace characters.
fn is_safe_url(url: &str) -> bool {
    if url.is_empty()
        || url.len() > MAX_URL_BYTES
        || url.trim() != url
        || url.chars().any(|ch| ch.is_control() || is_bidi_control(ch))
    {
        return false;
    }
    let Some((scheme, after_colon)) = url.split_once(':') else {
        return false;
    };
    if scheme.is_empty()
        || !scheme
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
    {
        return false;
    }
    if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
        let Some(rest) = after_colon.strip_prefix("//") else {
            return false;
        };
        let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
        !authority.is_empty()
            && !authority.starts_with('-')
            && !authority.chars().any(char::is_whitespace)
    } else if scheme.eq_ignore_ascii_case("mailto") {
        !after_colon.is_empty()
            && !after_colon.starts_with('-')
            && !after_colon.starts_with("//")
            && !after_colon.chars().any(char::is_whitespace)
    } else {
        false
    }
}

impl SharePlugin {
    fn handle_action(&self, action: &PluginAction) -> Result<PluginOutput, PluginError> {
        match action {
            PluginAction::ShareText { text } => {
                let packet = text_request(text)
                    .map_err(|error| PluginError::InvalidAction(error.to_string()))?;
                Ok(PluginOutput::new().with_packet(packet))
            }
            PluginAction::ShareUrl { url } => {
                if !is_safe_url(url) {
                    return Err(PluginError::InvalidAction(
                        "share url must use http, https or mailto".to_string(),
                    ));
                }
                let packet = url_request(url)
                    .map_err(|error| PluginError::InvalidAction(error.to_string()))?;
                Ok(PluginOutput::new().with_packet(packet))
            }
            _ => Err(PluginError::UnsupportedAction(self.meta().name)),
        }
    }
}

#[async_trait]
impl Plugin for SharePlugin {
    fn meta(&self) -> &'static PluginMeta {
        &roster::SHARE
    }

    fn has_tick_work(&self) -> bool {
        false
    }

    fn has_telemetry(&self) -> bool {
        false
    }

    fn try_on_packet(
        &mut self,
        _ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Option<Result<PluginOutput, PluginError>> {
        match packet.ptype.as_str() {
            types::SHARE_REQUEST_UPDATE => {
                if self.is_duplicate(packet) {
                    return Some(Ok(PluginOutput::new()));
                }
                let output = match ShareRequest::update_from_packet(packet) {
                    Ok(batch) => PluginOutput::new().with_event(PluginEvent::ShareBatch {
                        number_of_files: batch.number_of_files,
                        total_payload_size: batch.total_payload_size,
                    }),
                    Err(_) => malformed(MALFORMED_UPDATE),
                };
                Some(Ok(output))
            }
            types::SHARE_REQUEST => {
                // Text and URL shares may await clipboard or shell adapters;
                // handle file shares and malformed bodies synchronously.
                if packet.body.contains_key("text") || packet.body.contains_key("url") {
                    return None;
                }
                if self.is_duplicate(packet) {
                    return Some(Ok(PluginOutput::new()));
                }
                let output = match ShareRequest::from_packet(packet) {
                    Ok(ShareRequest::File(file)) => match packet.payload_offer() {
                        Ok(offer) => PluginOutput::new().with_transfer(Transfer::ReceiveFile {
                            filename: file.filename.as_deref().and_then(sanitize_share_filename),
                            size: file.size,
                            offer,
                        }),
                        Err(_) => malformed(MALFORMED_REQUEST),
                    },
                    _ => malformed(MALFORMED_REQUEST),
                };
                Some(Ok(output))
            }
            _ => Some(Ok(PluginOutput::new())),
        }
    }

    async fn on_packet(
        &mut self,
        ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Result<PluginOutput, PluginError> {
        if self.is_duplicate(packet) {
            return Ok(PluginOutput::new());
        }
        let output = match packet.ptype.as_str() {
            types::SHARE_REQUEST => match ShareRequest::from_packet(packet) {
                Ok(ShareRequest::File(file)) => match packet.payload_offer() {
                    Ok(offer) => PluginOutput::new().with_transfer(Transfer::ReceiveFile {
                        filename: file.filename.as_deref().and_then(sanitize_share_filename),
                        size: file.size,
                        offer,
                    }),
                    Err(_) => malformed(MALFORMED_REQUEST),
                },
                Ok(ShareRequest::Text(text)) => {
                    let copied = match ctx.desktop.clipboard.as_ref() {
                        Some(clipboard) => match clipboard.write_text_snapshot(&text).await {
                            Ok(written_seq) => {
                                let ts = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .ok()
                                    .and_then(|d| i64::try_from(d.as_millis()).ok())
                                    .unwrap_or(0);
                                ctx.desktop.clipboard_coordinator.record_share_write(
                                    ctx.device.id.as_str(),
                                    text.clone(),
                                    written_seq,
                                    ts,
                                );
                                true
                            }
                            Err(_) => false,
                        },
                        None => false,
                    };
                    let output = PluginOutput::new();
                    let output = if copied {
                        output
                    } else {
                        output.with_event(warn(TEXT_NOT_COPIED))
                    };
                    output.with_event(PluginEvent::ShareText { text })
                }
                Ok(ShareRequest::Url(url)) => {
                    if !is_safe_url(&url) {
                        return Ok(malformed(UNSAFE_URL));
                    }
                    let opened = match ctx.desktop.shell.as_ref() {
                        Some(shell) => shell.open_url(&url).await.is_ok(),
                        None => false,
                    };
                    let output = PluginOutput::new();
                    let output = if opened {
                        output
                    } else {
                        output.with_event(warn(URL_NOT_OPENED))
                    };
                    output.with_event(PluginEvent::ShareUrl { url })
                }
                Err(_) => malformed(MALFORMED_REQUEST),
            },
            types::SHARE_REQUEST_UPDATE => match ShareRequest::update_from_packet(packet) {
                Ok(batch) => PluginOutput::new().with_event(PluginEvent::ShareBatch {
                    number_of_files: batch.number_of_files,
                    total_payload_size: batch.total_payload_size,
                }),
                Err(_) => malformed(MALFORMED_UPDATE),
            },
            _ => PluginOutput::new(),
        };
        Ok(output)
    }

    fn try_on_action(
        &mut self,
        _ctx: &mut PluginContext<'_>,
        action: &PluginAction,
    ) -> Option<Result<PluginOutput, PluginError>> {
        Some(self.handle_action(action))
    }

    async fn on_action(
        &mut self,
        _ctx: &mut PluginContext<'_>,
        action: &PluginAction,
    ) -> Result<PluginOutput, PluginError> {
        self.handle_action(action)
    }
}

/// Builds share plugin instances.
#[derive(Debug, Clone, Copy, Default)]
pub struct ShareFactory;

impl PluginFactory for ShareFactory {
    fn meta(&self) -> &'static PluginMeta {
        &roster::SHARE
    }

    fn create(&self) -> Box<dyn Plugin> {
        Box::new(SharePlugin::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handfast_desktop::{Desktop, MockDesktop};
    use handfast_proto::share::{
        file_request, text_request, update_request, url_request, PayloadOffer, PayloadSize,
        ShareBatch, ShareFile,
    };
    use handfast_proto::{DeviceId, DeviceName, DeviceType, PayloadTransferInfo};
    use handfast_runtime::{Device, PluginConfig};
    use serde_json::json;

    fn device() -> Device {
        Device::new(
            DeviceId::generate(),
            DeviceName::new("Test"),
            DeviceType::Desktop,
        )
    }

    async fn run(desktop: &Desktop, packet: &Packet) -> PluginOutput {
        run_plugin(&mut SharePlugin::new(), desktop, packet).await
    }

    async fn run_plugin(
        plugin: &mut SharePlugin,
        desktop: &Desktop,
        packet: &Packet,
    ) -> PluginOutput {
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop,
            config: PluginConfig::empty(),
        };
        plugin.on_packet(&mut ctx, packet).await.unwrap()
    }

    fn file() -> ShareFile {
        ShareFile {
            filename: Some("report.pdf".to_string()),
            size: PayloadSize::Known(882),
            created_ms: None,
            modified_ms: None,
            open: false,
            batch: None,
        }
    }

    #[tokio::test]
    async fn text_is_copied_and_emitted() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let output = run(&desktop, &text_request("Some text").unwrap()).await;
        assert_eq!(mock.clipboard().as_deref(), Some("Some text"));
        assert_eq!(
            output.events,
            vec![PluginEvent::ShareText {
                text: "Some text".to_string(),
            }]
        );
        assert!(output.transfers.is_empty());
    }

    #[tokio::test]
    async fn text_without_clipboard_logs_and_still_emits() {
        let output = run(&Desktop::default(), &text_request("Some text").unwrap()).await;
        assert!(matches!(
            output.events.as_slice(),
            [
                PluginEvent::Log {
                    level: LogLevel::Warn,
                    message,
                },
                PluginEvent::ShareText { text },
            ] if message == TEXT_NOT_COPIED && text == "Some text"
        ));
    }

    #[tokio::test]
    async fn url_opens_http_https_and_mailto() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let urls = [
            "http://example.com/a",
            "https://example.com/b",
            "mailto:user@example.com",
        ];
        let mut events = Vec::new();
        for url in urls {
            let output = run(&desktop, &url_request(url).unwrap()).await;
            events.extend(output.events);
        }
        assert_eq!(mock.shell_urls(), urls);
        assert_eq!(
            events,
            urls.map(|url| PluginEvent::ShareUrl {
                url: url.to_string(),
            })
            .to_vec()
        );
    }

    #[tokio::test]
    async fn unsafe_url_schemes_are_dropped() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let urls = [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "data:text/plain,hi",
            "ftp://example.com",
            " https://example.com",
            "example.com",
        ];
        for url in urls {
            let output = run(&desktop, &url_request(url).unwrap()).await;
            assert!(
                matches!(
                    output.events.as_slice(),
                    [PluginEvent::Log {
                        level: LogLevel::Warn,
                        message,
                    }] if message == UNSAFE_URL
                ),
                "{url}"
            );
            assert!(output.transfers.is_empty(), "{url}");
        }
        assert!(mock.shell_urls().is_empty());
    }

    #[tokio::test]
    async fn url_without_shell_logs_and_still_emits() {
        let output = run(
            &Desktop::default(),
            &url_request("https://example.com").unwrap(),
        )
        .await;
        assert!(matches!(
            output.events.as_slice(),
            [
                PluginEvent::Log {
                    level: LogLevel::Warn,
                    message,
                },
                PluginEvent::ShareUrl { url },
            ] if message == URL_NOT_OPENED && url == "https://example.com"
        ));
    }

    #[tokio::test]
    async fn file_returns_receive_intent() {
        let output = run(
            &Desktop::default(),
            &file_request(&file(), Some(1739)).unwrap(),
        )
        .await;
        assert_eq!(
            output.transfers,
            vec![Transfer::ReceiveFile {
                filename: Some("report.pdf".to_string()),
                size: PayloadSize::Known(882),
                offer: Some(PayloadOffer {
                    size: PayloadSize::Known(882),
                    port: 1739,
                }),
            }]
        );
        assert!(output.events.is_empty());
        assert!(output.packets.is_empty());
    }

    #[tokio::test]
    async fn empty_file_is_known_zero_without_offer() {
        let empty = ShareFile {
            size: PayloadSize::Known(0),
            ..file()
        };
        let output = run(&Desktop::default(), &file_request(&empty, None).unwrap()).await;
        assert_eq!(
            output.transfers,
            vec![Transfer::ReceiveFile {
                filename: Some("report.pdf".to_string()),
                size: PayloadSize::Known(0),
                offer: None,
            }]
        );
    }

    #[tokio::test]
    async fn unknown_size_keeps_unknown_offer() {
        let unknown = ShareFile {
            size: PayloadSize::Unknown,
            ..file()
        };
        let output = run(
            &Desktop::default(),
            &file_request(&unknown, Some(1764)).unwrap(),
        )
        .await;
        assert_eq!(
            output.transfers,
            vec![Transfer::ReceiveFile {
                filename: Some("report.pdf".to_string()),
                size: PayloadSize::Unknown,
                offer: Some(PayloadOffer {
                    size: PayloadSize::Unknown,
                    port: 1764,
                }),
            }]
        );
    }

    #[tokio::test]
    async fn update_emits_share_batch() {
        let output = run(
            &Desktop::default(),
            &update_request(ShareBatch {
                number_of_files: 3,
                total_payload_size: 1_048_576,
            })
            .unwrap(),
        )
        .await;
        assert_eq!(
            output.events,
            vec![PluginEvent::ShareBatch {
                number_of_files: 3,
                total_payload_size: 1_048_576,
            }]
        );
        assert!(output.transfers.is_empty());
    }

    #[tokio::test]
    async fn malformed_packets_log_and_do_not_fail() {
        let mixed = Packet::new(
            types::SHARE_REQUEST,
            json!({"filename": "a.png", "text": "b"}),
        )
        .unwrap();
        let mut bad_port = file_request(&file(), Some(1739)).unwrap();
        bad_port.payload_transfer_info = Some(PayloadTransferInfo::new(1765));
        let bad_update = Packet::new(
            types::SHARE_REQUEST_UPDATE,
            json!({"numberOfFiles": 0, "totalPayloadSize": 1}),
        )
        .unwrap();
        let cases = [
            (
                Packet::empty(types::SHARE_REQUEST).unwrap(),
                MALFORMED_REQUEST,
            ),
            (mixed, MALFORMED_REQUEST),
            (bad_port, MALFORMED_REQUEST),
            (bad_update, MALFORMED_UPDATE),
        ];
        for (packet, message) in cases {
            let output = run(&Desktop::default(), &packet).await;
            assert_eq!(
                output.events,
                vec![PluginEvent::Log {
                    level: LogLevel::Warn,
                    message: message.to_string(),
                }],
                "{}",
                packet.ptype
            );
            assert!(output.transfers.is_empty(), "{}", packet.ptype);
            assert!(output.packets.is_empty(), "{}", packet.ptype);
        }
    }

    #[tokio::test]
    async fn non_share_packet_is_ignored() {
        let output = run(&Desktop::default(), &Packet::empty(types::PING).unwrap()).await;
        assert_eq!(output, PluginOutput::new());
    }

    #[tokio::test]
    async fn duplicate_packets_are_dropped() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let mut plugin = SharePlugin::new();

        let mut url = url_request("https://example.com").unwrap();
        url.id = 1;
        assert_eq!(
            run_plugin(&mut plugin, &desktop, &url).await.events.len(),
            1
        );
        assert_eq!(
            run_plugin(&mut plugin, &desktop, &url).await,
            PluginOutput::new()
        );
        assert_eq!(mock.shell_urls(), ["https://example.com"]);

        let mut file_packet = file_request(&file(), Some(1739)).unwrap();
        file_packet.id = 2;
        assert_eq!(
            run_plugin(&mut plugin, &desktop, &file_packet)
                .await
                .transfers
                .len(),
            1
        );
        assert!(run_plugin(&mut plugin, &desktop, &file_packet)
            .await
            .transfers
            .is_empty());

        let mut text = text_request("again").unwrap();
        text.id = 3;
        assert_eq!(
            run_plugin(&mut plugin, &desktop, &text).await.events.len(),
            1
        );
        assert!(run_plugin(&mut plugin, &desktop, &text)
            .await
            .events
            .is_empty());

        let mut update = update_request(ShareBatch {
            number_of_files: 2,
            total_payload_size: 4096,
        })
        .unwrap();
        update.id = 4;
        assert_eq!(
            run_plugin(&mut plugin, &desktop, &update)
                .await
                .events
                .len(),
            1
        );
        assert!(run_plugin(&mut plugin, &desktop, &update)
            .await
            .events
            .is_empty());
    }

    #[tokio::test]
    async fn different_ids_and_types_are_applied() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let mut plugin = SharePlugin::new();

        let mut first = url_request("https://example.com/a").unwrap();
        first.id = 1;
        let mut second = url_request("https://example.com/b").unwrap();
        second.id = 2;
        run_plugin(&mut plugin, &desktop, &first).await;
        run_plugin(&mut plugin, &desktop, &second).await;
        assert_eq!(
            mock.shell_urls(),
            ["https://example.com/a", "https://example.com/b"]
        );

        let mut update = update_request(ShareBatch {
            number_of_files: 1,
            total_payload_size: 10,
        })
        .unwrap();
        update.id = 1;
        assert_eq!(
            run_plugin(&mut plugin, &desktop, &update)
                .await
                .events
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn zero_id_packets_are_applied_again() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let mut plugin = SharePlugin::new();
        let mut url = url_request("https://example.com").unwrap();
        url.id = 0;
        assert_eq!(
            run_plugin(&mut plugin, &desktop, &url).await.events.len(),
            1
        );
        assert_eq!(
            run_plugin(&mut plugin, &desktop, &url).await.events.len(),
            1
        );
        assert_eq!(mock.shell_urls().len(), 2);
    }

    #[tokio::test]
    async fn same_millisecond_batch_files_with_distinct_names_or_ports_are_accepted() {
        let desktop = Desktop::default();
        let mut plugin = SharePlugin::new();
        let mut first = file_request(&file(), Some(1739)).unwrap();
        first.id = 1_731_691_234_567;
        let mut second_file = file();
        second_file.filename = Some("second.pdf".to_string());
        let mut second = file_request(&second_file, Some(1740)).unwrap();
        second.id = 1_731_691_234_567;

        assert_eq!(
            run_plugin(&mut plugin, &desktop, &first)
                .await
                .transfers
                .len(),
            1
        );
        assert_eq!(
            run_plugin(&mut plugin, &desktop, &second)
                .await
                .transfers
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn outbound_share_text_and_url_actions_emit_packets_and_validate_scheme() {
        let desktop = Desktop::default();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = SharePlugin::new();

        let text_out = plugin
            .on_action(
                &mut ctx,
                &PluginAction::ShareText {
                    text: "clip".to_string(),
                },
            )
            .await
            .unwrap();
        assert_eq!(text_out.packets.len(), 1);
        assert_eq!(text_out.packets[0].ptype, types::SHARE_REQUEST);
        assert_eq!(text_out.packets[0].body["text"], json!("clip"));

        let url_out = plugin
            .on_action(
                &mut ctx,
                &PluginAction::ShareUrl {
                    url: "https://kdeconnect.kde.org".to_string(),
                },
            )
            .await
            .unwrap();
        assert_eq!(url_out.packets.len(), 1);
        assert_eq!(
            url_out.packets[0].body["url"],
            json!("https://kdeconnect.kde.org")
        );

        assert!(plugin
            .on_action(
                &mut ctx,
                &PluginAction::ShareUrl {
                    url: "file:///etc/passwd".to_string(),
                },
            )
            .await
            .is_err());
    }

    #[tokio::test]
    async fn duplicate_ids_are_forgotten_after_the_bound() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let mut plugin = SharePlugin::new();
        let mut url = url_request("https://example.com").unwrap();

        url.id = 1;
        run_plugin(&mut plugin, &desktop, &url).await;
        assert!(run_plugin(&mut plugin, &desktop, &url)
            .await
            .events
            .is_empty());

        for id in 2..=RECENT_LIMIT as i64 {
            url.id = id;
            run_plugin(&mut plugin, &desktop, &url).await;
        }
        assert!(run_plugin(&mut plugin, &desktop, &url)
            .await
            .events
            .is_empty());

        url.id = RECENT_LIMIT as i64 + 1;
        run_plugin(&mut plugin, &desktop, &url).await;
        url.id = 1;
        assert_eq!(
            run_plugin(&mut plugin, &desktop, &url).await.events.len(),
            1
        );
        assert_eq!(mock.shell_urls().len(), RECENT_LIMIT + 2);
    }

    #[tokio::test]
    async fn structural_digest_distinguishes_same_id_different_urls_and_matches_reordered_keys() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let mut plugin = SharePlugin::new();

        let mut first = Packet::new(
            types::SHARE_REQUEST,
            json!({"url": "https://example.com/a", "open": false}),
        )
        .unwrap();
        first.id = 42;

        let mut reordered_same = Packet::new(
            types::SHARE_REQUEST,
            json!({"open": false, "url": "https://example.com/a"}),
        )
        .unwrap();
        reordered_same.id = 42;

        let mut different_body_same_id = Packet::new(
            types::SHARE_REQUEST,
            json!({"url": "https://example.com/b", "open": false}),
        )
        .unwrap();
        different_body_same_id.id = 42;

        assert_eq!(
            run_plugin(&mut plugin, &desktop, &first).await.events.len(),
            1
        );
        assert!(
            run_plugin(&mut plugin, &desktop, &reordered_same)
                .await
                .events
                .is_empty(),
            "identical id + structurally equal JSON body must deduplicate"
        );
        assert_eq!(
            run_plugin(&mut plugin, &desktop, &different_body_same_id)
                .await
                .events
                .len(),
            1,
            "same timestamp id with different URL must not collide"
        );
    }

    #[tokio::test]
    async fn sanitize_share_filename_hardens_windows_reserved_trailing_dots_spaces_and_ntfs_ads() {
        for (raw, expected) in [
            ("CON", Some("_CON")),
            ("prn.txt", Some("_prn.txt")),
            ("Aux.tar.gz", Some("_Aux.tar.gz")),
            ("NUL .txt", Some("_NUL .txt")),
            ("com1.log", Some("_com1.log")),
            ("COM9", Some("_COM9")),
            ("COM\u{00b9}.dat", Some("_COM\u{00b9}.dat")),
            ("lpt1", Some("_lpt1")),
            ("LPT9.pdf", Some("_LPT9.pdf")),
            ("LPT\u{00b3}", Some("_LPT\u{00b3}")),
            ("report.pdf. . .", Some("report.pdf")),
            ("invoice.pdf:Zone.Identifier", Some("invoice.pdf")),
            ("photo.jpg:evil.exe:$DATA", Some("photo.jpg")),
            ("../../etc/passwd", Some("passwd")),
            (r"C:\Users\alice\NUL.txt", Some("_NUL.txt")),
            ("D:notes.md", Some("notes.md")),
            ("bad\0name<test>?.txt", Some("bad_name_test__.txt")),
            (":only_ads_stream", None),
            ("...", None),
            ("   ", None),
            ("..", None),
            (".", None),
        ] {
            assert_eq!(
                sanitize_share_filename(raw).as_deref(),
                expected,
                "raw={raw:?}"
            );
        }

        // Long UTF-8 filename preserves extension within 239-byte budget.
        let long = format!("{}.pdf", "é".repeat(200));
        let clean = sanitize_share_filename(&long).expect("truncated utf-8 filename");
        assert!(clean.len() <= MAX_SHARE_FILENAME_BYTES);
        assert!(clean.ends_with(".pdf"));

        // Inbound file packet sanitizes Transfer::ReceiveFile.filename at plugin boundary.
        let mut nasty = file();
        nasty.filename = Some(r"..\..\CON.txt:Zone.Identifier".to_string());
        let out = run(
            &Desktop::default(),
            &file_request(&nasty, Some(1739)).unwrap(),
        )
        .await;
        assert_eq!(
            out.transfers,
            vec![Transfer::ReceiveFile {
                filename: Some("_CON.txt".to_string()),
                size: PayloadSize::Known(882),
                offer: Some(PayloadOffer {
                    size: PayloadSize::Known(882),
                    port: 1739,
                }),
            }]
        );
    }

    #[tokio::test]
    async fn is_safe_url_rejects_control_chars_empty_hosts_and_flag_authorities() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        for bad in [
            "https://",
            "http:///only-path",
            "https://-flag.example.com/a",
            "https://example.com/\nboom",
            "https://example.com/\0nul",
            "mailto:",
            "mailto:-option@example.com",
            "mailto://user@example.com",
            "mailto:user@example.com\r\nBCC:other@example.com",
        ] {
            let out = run(&desktop, &url_request(bad).unwrap()).await;
            assert!(
                matches!(
                    out.events.as_slice(),
                    [PluginEvent::Log {
                        level: LogLevel::Warn,
                        message,
                    }] if message == UNSAFE_URL
                ),
                "must reject unsafe URL: {bad:?}"
            );
        }
        assert!(mock.shell_urls().is_empty());
    }
}
