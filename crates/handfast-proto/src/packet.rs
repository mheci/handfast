//! Packet model shared by every transport.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::{ProtoError, Result};
use crate::share::{PayloadOffer, PayloadSize, PAYLOAD_PORT_MAX, PAYLOAD_PORT_MIN};

/// A decoded KDE Connect packet.
///
/// `id` is deprecated by the protocol but must still be populated by senders.
/// `body` is always a JSON object; unknown fields are preserved.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Packet {
    /// Deprecated packet identifier. Senders populate it with a timestamp.
    #[serde(default, deserialize_with = "deserialize_packet_id")]
    pub id: i64,
    /// Packet type, for example `kdeconnect.ping`.
    #[serde(rename = "type")]
    pub ptype: String,
    /// Packet body. Always a JSON object.
    #[serde(default)]
    pub body: Map<String, Value>,
    /// Declared payload size in bytes.
    #[serde(
        rename = "payloadSize",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub payload_size: Option<i64>,
    /// Payload transfer channel information.
    #[serde(
        rename = "payloadTransferInfo",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub payload_transfer_info: Option<PayloadTransferInfo>,
}

/// Where a peer should connect to read a payload.
#[derive(Debug, Clone, PartialEq)]
pub struct PayloadTransferInfo {
    /// TCP port carrying the payload.
    pub port: u16,
    /// Unknown fields are preserved for forward compatibility.
    pub extra: Map<String, Value>,
}

impl Serialize for PayloadTransferInfo {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeMap;

        let mut map = serializer.serialize_map(Some(1 + self.extra.len()))?;
        map.serialize_entry("port", &self.port)?;
        for (key, value) in &self.extra {
            if key != "port" {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for PayloadTransferInfo {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct PayloadTransferInfoVisitor;

        impl<'de> serde::de::Visitor<'de> for PayloadTransferInfoVisitor {
            type Value = PayloadTransferInfo;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a payloadTransferInfo object with a port field")
            }

            fn visit_map<A>(self, mut map: A) -> std::result::Result<Self::Value, A::Error>
            where
                A: serde::de::MapAccess<'de>,
            {
                let mut port: Option<u16> = None;
                let mut extra = Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if key == "port" {
                        if port.is_some() {
                            return Err(serde::de::Error::duplicate_field("port"));
                        }
                        port = Some(map.next_value::<u16>()?);
                    } else {
                        let value = map.next_value::<Value>()?;
                        extra.insert(key, value);
                    }
                }
                let port = port.ok_or_else(|| serde::de::Error::missing_field("port"))?;
                Ok(PayloadTransferInfo { port, extra })
            }
        }

        deserializer.deserialize_map(PayloadTransferInfoVisitor)
    }
}

impl PayloadTransferInfo {
    /// Create transfer information with no extra fields.
    #[must_use]
    pub fn new(port: u16) -> Self {
        Self {
            port,
            extra: Map::new(),
        }
    }
}

impl Packet {
    /// Build a packet directly from a JSON object map without wrapping it in
    /// [`Value::Object`].
    ///
    /// # Errors
    ///
    /// Fails when the packet type is malformed.
    pub fn from_map(ptype: impl Into<String>, body: Map<String, Value>) -> Result<Self> {
        let ptype = ptype.into();
        if !is_valid_packet_type(&ptype) {
            return Err(ProtoError::InvalidPacketType(ptype));
        }
        Ok(Self {
            id: next_packet_id(),
            ptype,
            body,
            payload_size: None,
            payload_transfer_info: None,
        })
    }

    /// Build a packet with an object body.
    ///
    /// # Errors
    ///
    /// Fails when the packet type is malformed or the body is not an object.
    pub fn new(ptype: impl Into<String>, body: Value) -> Result<Self> {
        let ptype = ptype.into();
        if !is_valid_packet_type(&ptype) {
            return Err(ProtoError::InvalidPacketType(ptype));
        }
        let Value::Object(body) = body else {
            return Err(ProtoError::BodyNotObject);
        };
        Ok(Self {
            id: next_packet_id(),
            ptype,
            body,
            payload_size: None,
            payload_transfer_info: None,
        })
    }

    /// Build a packet with an empty body.
    ///
    /// # Errors
    ///
    /// Fails when the packet type is malformed.
    pub fn empty(ptype: impl Into<String>) -> Result<Self> {
        Self::from_map(ptype, Map::new())
    }

    /// Build a packet from a serializable body.
    ///
    /// # Errors
    ///
    /// Fails when the packet type is malformed or the body does not serialize to
    /// an object.
    pub fn from_body<T: Serialize>(ptype: impl Into<String>, body: &T) -> Result<Self> {
        Self::new(ptype, serde_json::to_value(body)?)
    }

    /// Attach payload transfer information.
    ///
    /// # Errors
    ///
    /// Fails when the payload size is negative other than the streaming marker
    /// `-1`, or when the port is missing.
    pub fn with_payload(mut self, size: i64, port: u16) -> Result<Self> {
        if size < -1 {
            return Err(ProtoError::InvalidPayload(format!(
                "invalid payload size {size}"
            )));
        }
        self.payload_size = Some(size);
        self.payload_transfer_info = Some(PayloadTransferInfo::new(port));
        Ok(self)
    }

    /// Whether this packet announces a payload.
    #[must_use]
    pub fn has_payload(&self) -> bool {
        self.payload_size.is_some()
    }

    /// Read the payload size and port.
    ///
    /// # Errors
    ///
    /// Fails when either field is missing or the size is invalid.
    pub fn payload(&self) -> Result<(u64, u16)> {
        let size = self.payload_size.ok_or(ProtoError::MissingPayloadInfo)?;
        let info = self
            .payload_transfer_info
            .as_ref()
            .ok_or(ProtoError::MissingPayloadInfo)?;
        if size < 0 {
            return Err(ProtoError::InvalidPayload(format!(
                "unsupported payload size {size}"
            )));
        }
        Ok((size as u64, info.port))
    }

    /// The validated payload offer, if this packet announces a real payload.
    ///
    /// Returns `None` when the packet has no payload fields or declares a
    /// zero-byte payload, matching the official clients' `hasPayload()` rule.
    ///
    /// # Errors
    ///
    /// Fails when only one of `payloadSize` and `payloadTransferInfo` is
    /// present, the size is below `-1`, or the port is outside 1739-1764.
    pub fn payload_offer(&self) -> Result<Option<PayloadOffer>> {
        self.payload_offer_in_range(PAYLOAD_PORT_MIN, PAYLOAD_PORT_MAX)
    }

    /// The validated payload offer restricted to `port_min..=port_max` (or any
    /// non-zero port when `port_min == 0 && port_max == 0`).
    ///
    /// # Errors
    ///
    /// Fails when only one of `payloadSize` and `payloadTransferInfo` is
    /// present, the size is below `-1`, or the port is outside the allowed range.
    pub fn payload_offer_in_range(
        &self,
        port_min: u16,
        port_max: u16,
    ) -> Result<Option<PayloadOffer>> {
        let (Some(size), Some(info)) = (self.payload_size, self.payload_transfer_info.as_ref())
        else {
            if self.payload_size.is_none() && self.payload_transfer_info.is_none() {
                return Ok(None);
            }
            return Err(ProtoError::InvalidPayload(
                "payloadSize and payloadTransferInfo must appear together".to_string(),
            ));
        };
        let size = match size {
            -1 => PayloadSize::Unknown,
            size if size >= 0 => PayloadSize::Known(size as u64),
            size => {
                return Err(ProtoError::InvalidPayload(format!(
                    "invalid payload size {size}"
                )))
            }
        };
        let port_valid = if port_min == 0 && port_max == 0 {
            info.port != 0
        } else {
            (port_min..=port_max).contains(&info.port)
        };
        if !port_valid {
            return Err(ProtoError::InvalidPayload(format!(
                "invalid payload port {}",
                info.port
            )));
        }
        if size == PayloadSize::Known(0) {
            return Ok(None);
        }
        Ok(Some(PayloadOffer {
            size,
            port: info.port,
        }))
    }

    /// Validate structural invariants after deserialization.
    ///
    /// # Errors
    ///
    /// Fails when the packet type is malformed or a payload size is impossible.
    #[inline]
    pub fn validate(&self) -> Result<()> {
        if !is_valid_packet_type(&self.ptype) {
            return Err(ProtoError::InvalidPacketType(self.ptype.clone()));
        }
        if let Some(size) = self.payload_size {
            if size < -1 {
                return Err(ProtoError::InvalidPayload(format!(
                    "invalid payload size {size}"
                )));
            }
        }
        if self.payload_size.is_some() != self.payload_transfer_info.is_some() {
            return Err(ProtoError::InvalidPayload(
                "payloadSize and payloadTransferInfo must appear together".to_string(),
            ));
        }
        Ok(())
    }
}

/// Next outbound packet identifier: Unix timestamp in milliseconds, strictly
/// monotonic across back-to-back calls within the same OS clock tick.
fn next_packet_id() -> i64 {
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::OnceLock;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    static EPOCH_ANCHOR: OnceLock<(i64, Instant)> = OnceLock::new();
    static LAST_PACKET_ID: AtomicI64 = AtomicI64::new(0);

    let (base_ms, base_instant) = *EPOCH_ANCHOR.get_or_init(|| {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|duration| i64::try_from(duration.as_millis()).ok())
            .unwrap_or(0);
        (now_ms, Instant::now())
    });
    let elapsed_ms = i64::try_from(base_instant.elapsed().as_millis()).unwrap_or(0);
    let wall_ms = base_ms.saturating_add(elapsed_ms);

    loop {
        let prev = LAST_PACKET_ID.load(Ordering::Relaxed);
        let next = wall_ms.max(prev.saturating_add(1));
        if LAST_PACKET_ID
            .compare_exchange_weak(prev, next, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return next;
        }
    }
}

/// Deserialize `Packet.id` from either a JSON integer (`kdeconnect-android`)
/// or a base-10 numeric JSON string (`kdeconnect-kde` `QString`).
pub(crate) fn deserialize_packet_id<'de, D>(deserializer: D) -> std::result::Result<i64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct IdVisitor;

    impl serde::de::Visitor<'_> for IdVisitor {
        type Value = i64;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a 64-bit integer or base-10 integer string")
        }

        fn visit_i64<E>(self, value: i64) -> std::result::Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            Ok(value)
        }

        fn visit_u64<E>(self, value: u64) -> std::result::Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            i64::try_from(value).map_err(|_| E::custom("packet id overflows i64"))
        }

        fn visit_str<E>(self, value: &str) -> std::result::Result<Self::Value, E>
        where
            E: serde::de::Error,
        {
            if value.is_empty()
                || !value
                    .strip_prefix('-')
                    .unwrap_or(value)
                    .bytes()
                    .all(|byte| byte.is_ascii_digit())
            {
                return Err(E::custom("packet id string is not a base-10 integer"));
            }
            value
                .parse::<i64>()
                .map_err(|_| E::custom("packet id string overflows i64"))
        }
    }

    deserializer.deserialize_any(IdVisitor)
}

const VALID_PTYPE_SEG_BYTE: [bool; 256] = {
    let mut table = [false; 256];
    let mut b = b'a';
    while b <= b'z' {
        table[b as usize] = true;
        b += 1;
    }
    let mut d = b'0';
    while d <= b'9' {
        table[d as usize] = true;
        d += 1;
    }
    table[b'_' as usize] = true;
    table
};

/// Check a packet type against `kdeconnect.<lowercase>[.<lowercase>]...`.
#[inline]
#[must_use]
pub fn is_valid_packet_type(ptype: &str) -> bool {
    let bytes = ptype.as_bytes();
    if bytes.len() <= 11 || !ptype.starts_with("kdeconnect.") {
        return false;
    }
    let rest = &bytes[11..];
    let mut need_seg_char = true;
    let mut idx = 0;
    while idx < rest.len() {
        let byte = rest[idx];
        if byte == b'.' {
            if need_seg_char {
                return false;
            }
            need_seg_char = true;
        } else if VALID_PTYPE_SEG_BYTE[byte as usize] {
            need_seg_char = false;
        } else {
            return false;
        }
        idx += 1;
    }
    !need_seg_char
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::share::{PayloadOffer, PayloadSize};
    use serde_json::json;

    #[test]
    fn valid_types_pass() {
        for ty in crate::types::ALL {
            assert!(is_valid_packet_type(ty), "{ty}");
        }
    }

    #[test]
    fn invalid_types_are_rejected() {
        for ty in [
            "",
            "kdeconnect",
            "kdeconnect.",
            "kdeconnect..ping",
            "kdeconnect.Ping",
            "kdeconnect.ping!",
            "other.ping",
        ] {
            assert!(!is_valid_packet_type(ty), "{ty}");
        }
    }

    #[test]
    fn packet_requires_object_body() {
        assert!(Packet::new(crate::types::PING, json!(null)).is_err());
        assert!(Packet::new(crate::types::PING, json!([])).is_err());
        assert!(Packet::new(crate::types::PING, json!("text")).is_err());
        assert!(Packet::new(crate::types::PING, json!({})).is_ok());
    }

    #[test]
    fn payload_round_trip() {
        let packet = Packet::new(crate::types::SHARE_REQUEST, json!({"filename": "a.png"}))
            .unwrap()
            .with_payload(882, 1739)
            .unwrap();
        assert_eq!(packet.payload().unwrap(), (882, 1739));
        assert!(packet.has_payload());
    }

    #[test]
    fn negative_payload_is_rejected() {
        let packet = Packet::empty(crate::types::PING).unwrap();
        assert!(packet.with_payload(-2, 1).is_err());
    }

    #[test]
    fn missing_transfer_info_is_rejected() {
        let mut packet = Packet::empty(crate::types::PING).unwrap();
        packet.payload_size = Some(10);
        assert!(packet.payload().is_err());
        assert!(packet.validate().is_err());
    }

    #[test]
    fn transfer_info_without_size_is_rejected() {
        let mut packet = Packet::empty(crate::types::PING).unwrap();
        packet.payload_transfer_info = Some(PayloadTransferInfo::new(42));
        assert!(packet.validate().is_err());
    }

    #[test]
    fn unknown_transfer_fields_are_preserved() {
        let value = json!({
            "type": "kdeconnect.share.request",
            "body": {},
            "payloadSize": 4,
            "payloadTransferInfo": {"port": 42, "future": true}
        });
        let packet: Packet = serde_json::from_value(value).unwrap();
        packet.validate().unwrap();
        let back = serde_json::to_value(&packet).unwrap();
        assert_eq!(back["payloadTransferInfo"]["future"], json!(true));
    }

    #[test]
    fn payload_offer_is_none_for_a_zero_size_payload() {
        let packet = Packet::empty(crate::types::SHARE_REQUEST)
            .unwrap()
            .with_payload(0, 1739)
            .unwrap();
        assert_eq!(packet.payload_offer().unwrap(), None);
    }

    #[test]
    fn payload_offer_accepts_the_stream_marker() {
        let packet = Packet::empty(crate::types::SHARE_REQUEST)
            .unwrap()
            .with_payload(-1, 1739)
            .unwrap();
        assert_eq!(
            packet.payload_offer().unwrap(),
            Some(PayloadOffer {
                size: PayloadSize::Unknown,
                port: 1739,
            })
        );
    }

    #[test]
    fn payload_offer_rejects_bad_ports_and_sizes() {
        let packet = Packet::empty(crate::types::SHARE_REQUEST)
            .unwrap()
            .with_payload(4, 0)
            .unwrap();
        assert!(packet.payload_offer().is_err());

        let packet = Packet::empty(crate::types::SHARE_REQUEST)
            .unwrap()
            .with_payload(4, 1765)
            .unwrap();
        assert!(packet.payload_offer().is_err());

        let mut packet = Packet::empty(crate::types::SHARE_REQUEST).unwrap();
        packet.payload_size = Some(-2);
        packet.payload_transfer_info = Some(PayloadTransferInfo::new(1739));
        assert!(packet.payload_offer().is_err());
    }

    #[test]
    fn packet_new_stamps_positive_epoch_milliseconds() {
        let first = Packet::empty(crate::types::PING).unwrap();
        let second = Packet::empty(crate::types::PING).unwrap();
        assert!(
            first.id > 1_700_000_000_000,
            "expected ms epoch id, got {}",
            first.id
        );
        assert!(
            second.id > first.id,
            "expected strictly monotonic ids across back-to-back calls: {} vs {}",
            first.id,
            second.id
        );
    }

    #[test]
    fn packet_id_deserializes_integer_string_and_absent_fields() {
        let android: Packet =
            serde_json::from_str(r#"{"id":1731691234567,"type":"kdeconnect.ping","body":{}}"#)
                .unwrap();
        assert_eq!(android.id, 1_731_691_234_567);

        let desktop: Packet =
            serde_json::from_str(r#"{"id":"1731691234567","type":"kdeconnect.ping","body":{}}"#)
                .unwrap();
        assert_eq!(desktop.id, 1_731_691_234_567);

        let negative_str: Packet =
            serde_json::from_str(r#"{"id":"-42","type":"kdeconnect.ping","body":{}}"#).unwrap();
        assert_eq!(negative_str.id, -42);

        let omitted: Packet =
            serde_json::from_str(r#"{"type":"kdeconnect.ping","body":{}}"#).unwrap();
        assert_eq!(omitted.id, 0);
    }

    #[test]
    fn packet_id_rejects_malformed_values() {
        for bad in [
            r#"{"id":"","type":"kdeconnect.ping","body":{}}"#,
            r#"{"id":"abc","type":"kdeconnect.ping","body":{}}"#,
            r#"{"id":"+123","type":"kdeconnect.ping","body":{}}"#,
            r#"{"id":" 123 ","type":"kdeconnect.ping","body":{}}"#,
            r#"{"id":"9999999999999999999999999","type":"kdeconnect.ping","body":{}}"#,
            r#"{"id":9223372036854775808,"type":"kdeconnect.ping","body":{}}"#,
            r#"{"id":1.5,"type":"kdeconnect.ping","body":{}}"#,
            r#"{"id":true,"type":"kdeconnect.ping","body":{}}"#,
            r#"{"id":null,"type":"kdeconnect.ping","body":{}}"#,
            r#"{"id":{},"type":"kdeconnect.ping","body":{}}"#,
            r#"{"id":[],"type":"kdeconnect.ping","body":{}}"#,
        ] {
            assert!(
                serde_json::from_str::<Packet>(bad).is_err(),
                "expected error for {bad}"
            );
        }
    }

    #[test]
    fn from_map_constructs_packet_and_rejects_invalid_type() {
        let mut body = Map::new();
        body.insert("dx".to_string(), json!(4.5));
        let packet = Packet::from_map(crate::types::MOUSEPAD_REQUEST, body).unwrap();
        assert_eq!(packet.ptype, crate::types::MOUSEPAD_REQUEST);
        assert_eq!(packet.body["dx"], json!(4.5));
        assert!(Packet::from_map("invalid", Map::new()).is_err());
    }

    #[test]
    fn payload_transfer_info_rejects_missing_or_duplicate_port() {
        assert!(serde_json::from_str::<PayloadTransferInfo>(r#"{"future":true}"#).is_err());
        assert!(
            serde_json::from_str::<PayloadTransferInfo>(r#"{"port":1739,"port":1740}"#).is_err()
        );
    }
}
