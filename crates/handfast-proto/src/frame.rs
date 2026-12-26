//! Length-prefixed JSON framing and fast packet JSON codec.

use serde_json::{Map, Number, Value};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::error::{ProtoError, Result};
use crate::packet::Packet;

/// Maximum accepted frame size, including the header.
pub const MAX_FRAME_SIZE: usize = 1024 * 1024;

/// Maximum retained scratch buffer capacity across calls to [`read_frame_into`].
const MAX_RETAINED_SCRATCH: usize = 64 * 1024;

/// Maximum recursive nesting depth handled by the fast JSON writer before
/// delegating to `serde_json`.
const MAX_FAST_WRITE_DEPTH: usize = 64;

const DEC_DIGITS_LUT: &[u8; 200] = b"00010203040506070809\
10111213141516171819\
20212223242526272829\
30313233343536373839\
40414243444546474849\
50515253545556575859\
60616263646566676869\
70717273747576777879\
80818283848586878889\
90919293949596979899";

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

#[inline]
fn estimate_frame_capacity(packet: &Packet) -> usize {
    let payload_extra = if packet.payload_size.is_some() { 64 } else { 0 };
    (36 + packet.ptype.len() + packet.body.len().saturating_mul(20) + payload_extra).min(4096)
}

#[inline]
fn format_u64_into(buf: &mut [u8; 20], mut n: u64) -> usize {
    let mut idx = buf.len();
    while n >= 100 {
        let rem = ((n % 100) as usize) * 2;
        n /= 100;
        idx -= 2;
        buf[idx] = DEC_DIGITS_LUT[rem];
        buf[idx + 1] = DEC_DIGITS_LUT[rem + 1];
    }
    if n < 10 {
        idx -= 1;
        buf[idx] = b'0' + (n as u8);
    } else {
        let rem = (n as usize) * 2;
        idx -= 2;
        buf[idx] = DEC_DIGITS_LUT[rem];
        buf[idx + 1] = DEC_DIGITS_LUT[rem + 1];
    }
    idx
}

#[inline]
fn write_u64(out: &mut Vec<u8>, n: u64) {
    let mut buf = [0u8; 20];
    let idx = format_u64_into(&mut buf, n);
    out.extend_from_slice(&buf[idx..]);
}

#[inline]
fn write_i64(out: &mut Vec<u8>, n: i64) {
    let mut buf = [0u8; 21];
    let mut num = [0u8; 20];
    let idx = format_u64_into(&mut num, n.unsigned_abs());
    let digits = &num[idx..];
    if n < 0 {
        buf[0] = b'-';
        buf[1..1 + digits.len()].copy_from_slice(digits);
        out.extend_from_slice(&buf[..1 + digits.len()]);
    } else {
        out.extend_from_slice(digits);
    }
}

/// Fast exact formatter for common finite floats matching `serde_json` / Ryu
/// byte-for-byte. Returns `false` when the value should fall back to
/// `serde_json::to_writer`.
#[inline]
fn write_f64_fast(out: &mut Vec<u8>, f: f64) -> bool {
    if !f.is_finite() {
        return false;
    }
    if f == 0.0 {
        if f.is_sign_negative() {
            out.extend_from_slice(b"-0.0");
        } else {
            out.extend_from_slice(b"0.0");
        }
        return true;
    }
    let abs = f.abs();
    if !(0.0001..1_000_000.0).contains(&abs) {
        return false;
    }
    let scaled = (abs * 10_000.0).round() as u64;
    // Exact IEEE-754 round-trip check: any decimal with <= 10 significant
    // digits (scaled < 10^10 < 2^53) has a unique shortest decimal expansion.
    if ((scaled as f64) / 10_000.0).to_bits() != abs.to_bits() {
        return false;
    }
    // Max formatted length: '-' (1) + up to 7 int digits + '.' (1) + up to 4 frac digits = 13.
    let mut buf = [0u8; 16];
    let mut int_part = (scaled / 10_000) as u32;
    let frac = (scaled % 10_000) as u32;
    let mut start = 9usize;
    while int_part >= 100 {
        let rem = ((int_part % 100) as usize) * 2;
        int_part /= 100;
        start -= 2;
        buf[start] = DEC_DIGITS_LUT[rem];
        buf[start + 1] = DEC_DIGITS_LUT[rem + 1];
    }
    if int_part < 10 {
        start -= 1;
        buf[start] = b'0' + (int_part as u8);
    } else {
        let rem = (int_part as usize) * 2;
        start -= 2;
        buf[start] = DEC_DIGITS_LUT[rem];
        buf[start + 1] = DEC_DIGITS_LUT[rem + 1];
    }
    if f.is_sign_negative() {
        start -= 1;
        buf[start] = b'-';
    }
    buf[9] = b'.';
    let end = if frac == 0 {
        buf[10] = b'0';
        11
    } else {
        let hi = ((frac / 100) as usize) * 2;
        let lo = ((frac % 100) as usize) * 2;
        buf[10] = DEC_DIGITS_LUT[hi];
        buf[11] = DEC_DIGITS_LUT[hi + 1];
        buf[12] = DEC_DIGITS_LUT[lo];
        buf[13] = DEC_DIGITS_LUT[lo + 1];
        let mut end = 14usize;
        while end > 11 && buf[end - 1] == b'0' {
            end -= 1;
        }
        end
    };
    out.extend_from_slice(&buf[start..end]);
    true
}

#[cold]
#[inline(never)]
fn write_json_str_escaped(out: &mut Vec<u8>, bytes: &[u8], first_esc: usize) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push(b'"');
    let mut start = 0;
    for i in first_esc..bytes.len() {
        let b = bytes[i];
        if b < 0x20 || b == b'"' || b == b'\\' {
            if start < i {
                out.extend_from_slice(&bytes[start..i]);
            }
            match b {
                b'"' => out.extend_from_slice(b"\\\""),
                b'\\' => out.extend_from_slice(b"\\\\"),
                0x08 => out.extend_from_slice(b"\\b"),
                0x0C => out.extend_from_slice(b"\\f"),
                b'\n' => out.extend_from_slice(b"\\n"),
                b'\r' => out.extend_from_slice(b"\\r"),
                b'\t' => out.extend_from_slice(b"\\t"),
                other => out.extend_from_slice(&[
                    b'\\',
                    b'u',
                    b'0',
                    b'0',
                    HEX[usize::from(other >> 4)],
                    HEX[usize::from(other & 0x0f)],
                ]),
            }
            start = i + 1;
        }
    }
    if start < bytes.len() {
        out.extend_from_slice(&bytes[start..]);
    }
    out.push(b'"');
}

#[inline]
fn write_json_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    if let Some(first_esc) = bytes
        .iter()
        .position(|&b| b < 0x20 || b == b'"' || b == b'\\')
    {
        write_json_str_escaped(out, bytes, first_esc);
    } else {
        out.reserve(bytes.len() + 2);
        out.push(b'"');
        out.extend_from_slice(bytes);
        out.push(b'"');
    }
}

#[inline]
fn write_json_key_colon(out: &mut Vec<u8>, key: &str, prepend_comma: bool) {
    let bytes = key.as_bytes();
    if bytes.len() <= 28 && !bytes.iter().any(|&b| b < 0x20 || b == b'"' || b == b'\\') {
        let mut buf = [0u8; 32];
        let mut idx = 0usize;
        if prepend_comma {
            buf[idx] = b',';
            idx += 1;
        }
        buf[idx] = b'"';
        idx += 1;
        buf[idx..idx + bytes.len()].copy_from_slice(bytes);
        idx += bytes.len();
        buf[idx] = b'"';
        buf[idx + 1] = b':';
        out.extend_from_slice(&buf[..idx + 2]);
    } else {
        if prepend_comma {
            out.push(b',');
        }
        write_json_str(out, key);
        out.push(b':');
    }
}

fn write_json_value(out: &mut Vec<u8>, value: &Value, depth: usize) -> Result<()> {
    if depth >= MAX_FAST_WRITE_DEPTH {
        serde_json::to_writer(&mut *out, value)?;
        return Ok(());
    }
    match value {
        Value::Null => out.extend_from_slice(b"null"),
        Value::Bool(true) => out.extend_from_slice(b"true"),
        Value::Bool(false) => out.extend_from_slice(b"false"),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                write_i64(out, i);
            } else if let Some(u) = n.as_u64() {
                write_u64(out, u);
            } else if let Some(f) = n.as_f64() {
                if !write_f64_fast(out, f) {
                    serde_json::to_writer(&mut *out, n)?;
                }
            } else {
                serde_json::to_writer(&mut *out, n)?;
            }
        }
        Value::String(s) => write_json_str(out, s),
        Value::Array(items) => {
            out.push(b'[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(b',');
                }
                write_json_value(out, item, depth + 1)?;
            }
            out.push(b']');
        }
        Value::Object(map) => {
            out.push(b'{');
            for (idx, (k, v)) in map.iter().enumerate() {
                if idx > 0 {
                    out.push(b',');
                }
                write_json_str(out, k);
                out.push(b':');
                write_json_value(out, v, depth + 1)?;
            }
            out.push(b'}');
        }
    }
    Ok(())
}

/// Append a validated packet's compact JSON encoding into `out`.
///
/// On error `out` is truncated back to its length before the call.
///
/// # Errors
///
/// Fails when the packet fails validation or cannot be serialized.
pub fn write_json_into(packet: &Packet, out: &mut Vec<u8>) -> Result<()> {
    let start_len = out.len();
    if let Err(err) = write_json_inner(packet, out) {
        out.truncate(start_len);
        return Err(err);
    }
    Ok(())
}

fn write_json_inner(packet: &Packet, out: &mut Vec<u8>) -> Result<()> {
    packet.validate()?;
    // Batch `{"id":` + id + `,"type":"` into a single stack buffer write.
    let mut hdr = [0u8; 36];
    hdr[..6].copy_from_slice(b"{\"id\":");
    let mut hlen = 6usize;
    if packet.id < 0 {
        hdr[hlen] = b'-';
        hlen += 1;
    }
    let mut num = [0u8; 20];
    let nidx = format_u64_into(&mut num, packet.id.unsigned_abs());
    let ndigits = &num[nidx..];
    hdr[hlen..hlen + ndigits.len()].copy_from_slice(ndigits);
    hlen += ndigits.len();
    hdr[hlen..hlen + 9].copy_from_slice(b",\"type\":\"");
    hlen += 9;
    out.extend_from_slice(&hdr[..hlen]);
    // `packet.validate()` guarantees `ptype` contains only `[a-z0-9_.]`, so no
    // JSON escaping is ever required.
    out.extend_from_slice(packet.ptype.as_bytes());
    out.extend_from_slice(b"\",\"body\":{");
    for (idx, (key, value)) in packet.body.iter().enumerate() {
        write_json_key_colon(out, key, idx > 0);
        write_json_value(out, value, 1)?;
    }
    if packet.payload_size.is_none() && packet.payload_transfer_info.is_none() {
        out.extend_from_slice(b"}}");
        return Ok(());
    }
    out.push(b'}');
    if let Some(size) = packet.payload_size {
        out.extend_from_slice(b",\"payloadSize\":");
        write_i64(out, size);
    }
    if let Some(info) = &packet.payload_transfer_info {
        out.extend_from_slice(b",\"payloadTransferInfo\":{\"port\":");
        write_u64(out, u64::from(info.port));
        for (key, value) in &info.extra {
            if key != "port" {
                out.push(b',');
                write_json_str(out, key);
                out.push(b':');
                write_json_value(out, value, 1)?;
            }
        }
        out.push(b'}');
    }
    out.push(b'}');
    Ok(())
}

/// Encode a packet as compact JSON into `out`, clearing `out` first.
///
/// # Errors
///
/// Fails when the packet fails validation or cannot be serialized.
pub fn encode_json_into(packet: &Packet, out: &mut Vec<u8>) -> Result<()> {
    out.clear();
    write_json_into(packet, out)
}

/// Zero-unsafe fast-path parser for flat RFC 8259 KDE Connect JSON packets.
///
/// Returns `None` on any syntax outside the strict fast path (escapes, nested
/// body objects/arrays, `payloadTransferInfo`, unknown top-level keys,
/// scientific notation, duplicate keys, or invalid UTF-8) so callers seamlessly
/// fall back to `serde_json::from_slice`.
struct FastJson<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> FastJson<'a> {
    #[inline]
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    #[inline]
    fn skip_ws(&mut self) {
        if let Some(&b) = self.bytes.get(self.pos) {
            if b > b' ' {
                return;
            }
            self.skip_ws_slow();
        }
    }

    #[cold]
    #[inline(never)]
    fn skip_ws_slow(&mut self) {
        let bytes = self.bytes;
        let mut pos = self.pos;
        while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t' | b'\r' | b'\n') {
            pos += 1;
        }
        self.pos = pos;
    }

    #[inline]
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    #[inline]
    fn eat(&mut self, expected: u8) -> bool {
        if self.bytes.get(self.pos) == Some(&expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    #[inline]
    fn parse_simple_bytes(&mut self) -> Option<&'a [u8]> {
        if !self.eat(b'"') {
            return None;
        }
        let bytes = self.bytes;
        let start = self.pos;
        let mut i = start;
        while i < bytes.len() {
            let b = bytes[i];
            if b == b'"' {
                self.pos = i + 1;
                return Some(&bytes[start..i]);
            }
            if b < 0x20 || b == b'\\' {
                return None;
            }
            i += 1;
        }
        None
    }

    #[inline]
    fn parse_simple_str(&mut self) -> Option<&'a str> {
        let raw = self.parse_simple_bytes()?;
        std::str::from_utf8(raw).ok()
    }

    #[inline]
    fn parse_i64_raw(&mut self) -> Option<i64> {
        let bytes = self.bytes;
        let mut pos = self.pos;
        if pos >= bytes.len() {
            return None;
        }
        let neg = if bytes[pos] == b'-' {
            pos += 1;
            if pos >= bytes.len() {
                return None;
            }
            true
        } else {
            false
        };
        let first = bytes[pos];
        if !first.is_ascii_digit() {
            return None;
        }
        pos += 1;
        let mut acc = u64::from(first - b'0');
        if first == b'0' {
            if pos < bytes.len() && bytes[pos].is_ascii_digit() {
                return None;
            }
        } else {
            let mut digits = 1usize;
            while pos < bytes.len() {
                let b = bytes[pos];
                let d = b.wrapping_sub(b'0');
                if d > 9 {
                    break;
                }
                if digits < 18 {
                    acc = acc * 10 + u64::from(d);
                } else {
                    acc = acc.checked_mul(10)?.checked_add(u64::from(d))?;
                }
                digits += 1;
                pos += 1;
            }
        }
        if pos < bytes.len() && matches!(bytes[pos], b'.' | b'e' | b'E') {
            return None;
        }
        self.pos = pos;
        if neg {
            if acc == 0 {
                return None;
            }
            if acc <= i64::MAX as u64 {
                Some(-(acc as i64))
            } else if acc == (i64::MAX as u64) + 1 {
                Some(i64::MIN)
            } else {
                None
            }
        } else {
            i64::try_from(acc).ok()
        }
    }

    #[inline]
    fn parse_packet_id(&mut self) -> Option<i64> {
        if self.peek() == Some(b'"') {
            let text = self.parse_simple_str()?;
            if text.is_empty() {
                return None;
            }
            let digits = text.strip_prefix('-').unwrap_or(text);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            text.parse::<i64>().ok()
        } else {
            self.parse_i64_raw()
        }
    }

    #[inline]
    fn parse_number_value(&mut self) -> Option<Value> {
        const POW10: [f64; 16] = [
            1.0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15,
        ];

        let bytes = self.bytes;
        let mut pos = self.pos;
        if pos >= bytes.len() {
            return None;
        }
        let neg = if bytes[pos] == b'-' {
            pos += 1;
            if pos >= bytes.len() {
                return None;
            }
            true
        } else {
            false
        };
        let first = bytes[pos];
        let first_d = first.wrapping_sub(b'0');
        if first_d > 9 {
            return None;
        }
        pos += 1;
        let mut acc = u64::from(first_d);
        let mut digits: usize = 1;
        if first == b'0' {
            if pos < bytes.len() && bytes[pos].is_ascii_digit() {
                return None;
            }
        } else {
            while pos < bytes.len() {
                let d = bytes[pos].wrapping_sub(b'0');
                if d > 9 {
                    break;
                }
                if digits < 18 {
                    acc = acc * 10 + u64::from(d);
                } else {
                    acc = acc.checked_mul(10)?.checked_add(u64::from(d))?;
                }
                digits += 1;
                pos += 1;
            }
        }
        let next = bytes.get(pos).copied();
        match next {
            Some(b'.') => {
                pos += 1;
                let mut frac_digits: usize = 0;
                while pos < bytes.len() {
                    let d = bytes[pos].wrapping_sub(b'0');
                    if d > 9 {
                        break;
                    }
                    if digits >= 15 || frac_digits >= 15 {
                        return None;
                    }
                    acc = acc * 10 + u64::from(d);
                    digits += 1;
                    frac_digits += 1;
                    pos += 1;
                }
                if frac_digits == 0 || (pos < bytes.len() && matches!(bytes[pos], b'e' | b'E')) {
                    return None;
                }
                self.pos = pos;
                // Clinger's fast path: both `acc` (< 10^15 < 2^53) and
                // `POW10[frac_digits]` are exact in IEEE-754 f64, so a single
                // division yields the exact correctly-rounded result.
                let mut val = (acc as f64) / POW10[frac_digits];
                if neg {
                    val = -val;
                }
                Some(Value::Number(Number::from_f64(val)?))
            }
            Some(b'e' | b'E') => None,
            _ => {
                self.pos = pos;
                if neg {
                    if acc == 0 {
                        return None;
                    }
                    if acc <= i64::MAX as u64 {
                        Some(Value::Number(Number::from(-(acc as i64))))
                    } else if acc == (i64::MAX as u64) + 1 {
                        Some(Value::Number(Number::from(i64::MIN)))
                    } else {
                        None
                    }
                } else {
                    Some(Value::Number(Number::from(acc)))
                }
            }
        }
    }

    #[inline]
    fn parse_body_contents(&mut self) -> Option<Map<String, Value>> {
        self.skip_ws();
        let mut map = Map::new();
        if self.eat(b'}') {
            return Some(map);
        }
        loop {
            let key = self.parse_simple_str()?;
            self.skip_ws();
            if !self.eat(b':') {
                return None;
            }
            self.skip_ws();
            let value = match self.peek()? {
                b'"' => Value::String(self.parse_simple_str()?.to_owned()),
                b't' => {
                    if self.bytes[self.pos..].starts_with(b"true") {
                        self.pos += 4;
                        Value::Bool(true)
                    } else {
                        return None;
                    }
                }
                b'f' => {
                    if self.bytes[self.pos..].starts_with(b"false") {
                        self.pos += 5;
                        Value::Bool(false)
                    } else {
                        return None;
                    }
                }
                b'n' => {
                    if self.bytes[self.pos..].starts_with(b"null") {
                        self.pos += 4;
                        Value::Null
                    } else {
                        return None;
                    }
                }
                b'-' | b'0'..=b'9' => self.parse_number_value()?,
                _ => return None,
            };
            map.insert(key.to_owned(), value);
            self.skip_ws();
            if self.eat(b',') {
                self.skip_ws();
                continue;
            }
            if self.eat(b'}') {
                return Some(map);
            }
            return None;
        }
    }

    #[inline]
    fn parse_body(&mut self) -> Option<Map<String, Value>> {
        if !self.eat(b'{') {
            return None;
        }
        self.parse_body_contents()
    }
}

/// Ultra-fast canonical path for compact wire packets shaped as
/// `{"id":<i64>,"type":"kdeconnect.<seg>...","body":{...}}`.
///
/// Validates `ptype` inline in a single byte pass so `Packet::validate()` does
/// not need to re-scan the packet type. Returns `None` on any non-canonical
/// layout so the general fast path (and ultimately `serde_json`) handles it.
#[inline]
fn try_fast_decode_canonical(payload: &[u8]) -> Option<Packet> {
    if !payload.starts_with(b"{\"id\":") {
        return None;
    }
    let mut parser = FastJson {
        bytes: payload,
        pos: 6,
    };
    let id = parser.parse_i64_raw()?;
    if !payload[parser.pos..].starts_with(b",\"type\":\"kdeconnect.") {
        return None;
    }
    let ptype_start = parser.pos + 9;
    let mut pos = ptype_start + 11;
    let mut need_seg_char = true;
    while pos < payload.len() {
        let b = payload[pos];
        if b == b'"' {
            if need_seg_char {
                return None;
            }
            break;
        }
        if b == b'.' {
            if need_seg_char {
                return None;
            }
            need_seg_char = true;
        } else if VALID_PTYPE_SEG_BYTE[b as usize] {
            need_seg_char = false;
        } else {
            return None;
        }
        pos += 1;
    }
    if pos >= payload.len() || need_seg_char {
        return None;
    }
    let ptype_end = pos;
    pos += 1; // closing '"'
    if !payload[pos..].starts_with(b",\"body\":{") {
        return None;
    }
    parser.pos = pos + 9;
    let body = parser.parse_body_contents()?;
    if parser.pos + 1 != payload.len() || payload[parser.pos] != b'}' {
        return None;
    }
    let ptype = std::str::from_utf8(&payload[ptype_start..ptype_end])
        .ok()?
        .to_owned();
    Some(Packet {
        id,
        ptype,
        body,
        payload_size: None,
        payload_transfer_info: None,
    })
}

fn try_fast_decode_packet(payload: &[u8]) -> Option<Result<Packet>> {
    if let Some(packet) = try_fast_decode_canonical(payload) {
        return Some(Ok(packet));
    }

    const SEEN_ID: u8 = 1 << 0;
    const SEEN_TYPE: u8 = 1 << 1;
    const SEEN_BODY: u8 = 1 << 2;
    const SEEN_PAYLOAD_SIZE: u8 = 1 << 3;

    let mut parser = FastJson::new(payload);
    parser.skip_ws();
    if !parser.eat(b'{') {
        return None;
    }
    parser.skip_ws();
    if parser.eat(b'}') {
        return None;
    }

    let mut seen: u8 = 0;
    let mut id: i64 = 0;
    let mut ptype = String::new();
    let mut body = Map::new();
    let mut payload_size: Option<i64> = None;

    loop {
        let key = parser.parse_simple_bytes()?;
        parser.skip_ws();
        if !parser.eat(b':') {
            return None;
        }
        parser.skip_ws();
        match key {
            b"id" => {
                if seen & SEEN_ID != 0 {
                    return None;
                }
                seen |= SEEN_ID;
                id = parser.parse_packet_id()?;
            }
            b"type" => {
                if seen & SEEN_TYPE != 0 {
                    return None;
                }
                seen |= SEEN_TYPE;
                ptype = parser.parse_simple_str()?.to_owned();
            }
            b"body" => {
                if seen & SEEN_BODY != 0 {
                    return None;
                }
                seen |= SEEN_BODY;
                body = parser.parse_body()?;
            }
            b"payloadSize" => {
                if seen & SEEN_PAYLOAD_SIZE != 0 {
                    return None;
                }
                seen |= SEEN_PAYLOAD_SIZE;
                payload_size = Some(parser.parse_i64_raw()?);
            }
            _ => return None,
        }
        parser.skip_ws();
        if parser.eat(b',') {
            parser.skip_ws();
            continue;
        }
        if parser.eat(b'}') {
            break;
        }
        return None;
    }

    parser.skip_ws();
    if parser.pos != payload.len() || (seen & SEEN_TYPE) == 0 {
        return None;
    }

    let packet = Packet {
        id,
        ptype,
        body,
        payload_size,
        payload_transfer_info: None,
    };
    Some(packet.validate().map(|()| packet))
}

/// Decode and validate one JSON packet payload without a length prefix.
///
/// Uses a strict fast-path parser for common flat packets and falls back to
/// `serde_json` for nested bodies, escapes, or extension fields.
///
/// # Errors
///
/// Fails on malformed JSON or structural packet validation errors.
#[inline]
pub fn decode_json(payload: &[u8]) -> Result<Packet> {
    if let Some(res) = try_fast_decode_packet(payload) {
        return res;
    }
    let packet: Packet = serde_json::from_slice(payload)?;
    packet.validate()?;
    Ok(packet)
}

/// Encode a packet into a complete frame.
///
/// # Errors
///
/// Fails when the packet cannot be serialized or exceeds the frame limit.
pub fn encode(packet: &Packet) -> Result<Vec<u8>> {
    let mut frame = Vec::with_capacity(estimate_frame_capacity(packet));
    encode_into(packet, &mut frame)?;
    Ok(frame)
}

/// Encode a packet into a complete frame, reusing `frame`.
///
/// The buffer is cleared first. On success it holds exactly the bytes
/// [`encode`] returns. On error it is empty. A frame rejected as too large
/// also restores the buffer's capacity from before the call.
///
/// # Errors
///
/// Fails when the packet cannot be serialized or exceeds the frame limit.
pub fn encode_into(packet: &Packet, frame: &mut Vec<u8>) -> Result<()> {
    let capacity = frame.capacity();
    frame.clear();
    if capacity == 0 {
        frame.reserve(estimate_frame_capacity(packet));
    }
    frame.extend_from_slice(&[0u8; 4]);
    if let Err(error) = write_json_inner(packet, frame) {
        frame.clear();
        return Err(error);
    }
    let size = frame.len() - 4;
    if size == 0 {
        frame.clear();
        return Err(ProtoError::EmptyFrame);
    }
    if size + 4 > MAX_FRAME_SIZE {
        // clear() keeps the capacity the oversized body grew, so drop it.
        *frame = Vec::with_capacity(capacity);
        return Err(ProtoError::FrameTooLarge {
            size: size + 4,
            max: MAX_FRAME_SIZE,
        });
    }
    frame[..4].copy_from_slice(&(size as u32).to_be_bytes());
    Ok(())
}

/// Decode a complete frame.
///
/// # Errors
///
/// Fails on a short header, a declared length that does not match the buffer,
/// an oversized frame or malformed JSON.
pub fn decode(frame: &[u8]) -> Result<Packet> {
    if frame.len() < 4 {
        return Err(ProtoError::EmptyFrame);
    }
    if frame.len() > MAX_FRAME_SIZE {
        return Err(ProtoError::FrameTooLarge {
            size: frame.len(),
            max: MAX_FRAME_SIZE,
        });
    }
    let declared = u32::from_be_bytes([frame[0], frame[1], frame[2], frame[3]]) as usize;
    let payload = &frame[4..];
    if declared == 0 {
        return Err(ProtoError::EmptyFrame);
    }
    if declared != payload.len() {
        return Err(ProtoError::Identity(format!(
            "frame length mismatch: header says {declared}, got {}",
            payload.len()
        )));
    }
    decode_json(payload)
}

/// Read one frame from an async stream.
///
/// Returns `Ok(None)` on a clean EOF before the header.
///
/// # Errors
///
/// Fails on a truncated header or body, an oversized frame or malformed JSON.
pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Option<Packet>> {
    let mut scratch = Vec::new();
    read_frame_into(reader, &mut scratch).await
}

/// Read one frame from an async stream, reusing `scratch` to avoid per-frame
/// heap allocations.
///
/// Returns `Ok(None)` on a clean EOF before the header.
///
/// # Errors
///
/// Fails on a truncated header or body, an oversized frame or malformed JSON.
pub async fn read_frame_into<R: AsyncRead + Unpin>(
    reader: &mut R,
    scratch: &mut Vec<u8>,
) -> Result<Option<Packet>> {
    let mut header = [0u8; 4];
    let first = reader.read(&mut header).await?;
    if first == 0 {
        return Ok(None);
    }
    if first < 4 {
        reader.read_exact(&mut header[first..]).await?;
    }
    let size = u32::from_be_bytes(header) as usize;
    if size == 0 {
        return Err(ProtoError::EmptyFrame);
    }
    if size + 4 > MAX_FRAME_SIZE {
        return Err(ProtoError::FrameTooLarge {
            size: size + 4,
            max: MAX_FRAME_SIZE,
        });
    }
    scratch.clear();
    if scratch.capacity() < size {
        scratch.reserve(size);
    }
    let mut limited = (&mut *reader).take(size as u64);
    while scratch.len() < size {
        let read = limited.read_buf(scratch).await?;
        if read == 0 {
            return Err(ProtoError::Io(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "early eof while reading frame payload",
            )));
        }
    }
    let result = decode_json(scratch);
    if scratch.capacity() > MAX_RETAINED_SCRATCH {
        *scratch = Vec::with_capacity(4096);
    }
    let packet = result?;
    Ok(Some(packet))
}

/// Write one packet as a frame and flush it.
///
/// # Errors
///
/// Fails when the packet cannot be encoded or the stream rejects the write.
pub async fn write_frame<W: AsyncWrite + Unpin>(writer: &mut W, packet: &Packet) -> Result<()> {
    let frame = encode(packet)?;
    writer.write_all(&frame).await?;
    writer.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types;
    use serde_json::json;
    use tokio::io::duplex;

    fn ping() -> Packet {
        Packet::from_body(types::PING, &json!({"message": "hello"})).unwrap()
    }

    #[test]
    fn encode_decode_round_trip() {
        let packet = ping();
        let frame = encode(&packet).unwrap();
        assert_eq!(
            &frame[..4],
            &u32::try_from(frame.len() - 4).unwrap().to_be_bytes()
        );
        assert_eq!(decode(&frame).unwrap(), packet);
    }

    #[test]
    fn decode_rejects_length_mismatch() {
        let mut frame = encode(&ping()).unwrap();
        frame.push(0);
        assert!(decode(&frame).is_err());
    }

    #[test]
    fn decode_rejects_empty_payload() {
        assert!(decode(&[0, 0, 0, 0]).is_err());
    }

    #[test]
    fn decode_rejects_oversized_frame() {
        let frame = vec![0u8; MAX_FRAME_SIZE + 1];
        assert!(decode(&frame).is_err());
    }

    #[test]
    fn rejects_oversized_packet() {
        let packet = Packet::new(types::PING, json!({"blob": "x".repeat(MAX_FRAME_SIZE)})).unwrap();
        assert!(encode(&packet).is_err());
    }

    #[test]
    fn oversized_packet_restores_frame_capacity() {
        let mut frame = Vec::with_capacity(64);
        let packet = Packet::new(types::PING, json!({"blob": "x".repeat(MAX_FRAME_SIZE)})).unwrap();
        let error = encode_into(&packet, &mut frame).unwrap_err();
        assert!(matches!(error, ProtoError::FrameTooLarge { .. }));
        assert!(frame.is_empty());
        assert_eq!(frame.capacity(), 64);
    }

    #[tokio::test]
    async fn async_round_trip() {
        let (mut client, mut server) = duplex(4096);
        let packet = ping();
        write_frame(&mut client, &packet).await.unwrap();
        let received = read_frame(&mut server).await.unwrap().unwrap();
        assert_eq!(received, packet);
    }

    #[tokio::test]
    async fn async_eof_is_none() {
        let (client, mut server) = duplex(64);
        drop(client);
        assert!(read_frame(&mut server).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn read_frame_into_reuses_scratch_across_split_header_and_multi_field_packets() {
        let (mut client, mut server) = duplex(4096);
        let rich = Packet::from_body(
            types::PING,
            &json!({
                "a": "alpha",
                "b": "bravo",
                "c": "charlie",
                "d": [1, 2, 3, 4],
            }),
        )
        .unwrap();
        let ping_pkt = ping();
        let raw = encode(&rich).unwrap();
        client.write_all(&raw[..2]).await.unwrap();
        client.flush().await.unwrap();
        client.write_all(&raw[2..]).await.unwrap();
        write_frame(&mut client, &ping_pkt).await.unwrap();
        drop(client);

        let mut scratch = Vec::with_capacity(512);
        let first = read_frame_into(&mut server, &mut scratch)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first, rich);
        let cap_after_first = scratch.capacity();
        let second = read_frame_into(&mut server, &mut scratch)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(second, ping_pkt);
        assert_eq!(scratch.capacity(), cap_after_first);
        assert!(read_frame_into(&mut server, &mut scratch)
            .await
            .unwrap()
            .is_none());
    }

    #[test]
    fn fast_codec_matches_serde_json_across_floats_ints_strings_and_escapes() {
        let samples = [
            Packet::from_body(types::MOUSEPAD_REQUEST, &json!({"dx": 4.5, "dy": -3.25})).unwrap(),
            Packet::from_body(
                types::MOUSEPAD_REQUEST,
                &json!({"dx": 0.0, "dy": -0.0, "scroll": true, "singleclick": false, "nul": null}),
            )
            .unwrap(),
            Packet::from_body(
                types::PING,
                &json!({
                    "i_min": i64::MIN,
                    "i_max": i64::MAX,
                    "u_max": u64::MAX,
                    "tiny": 0.0001,
                    "pi": std::f64::consts::PI,
                    "sci": 1.25e-9,
                    "escaped": "line1\nline2\t\"q\"\\b\x08\x0c\x01",
                    "utf8": "héllo 🚀",
                }),
            )
            .unwrap(),
        ];

        for packet in samples {
            let expected = serde_json::to_vec(&packet).unwrap();
            let mut fast = Vec::new();
            encode_json_into(&packet, &mut fast).unwrap();
            assert_eq!(fast, expected, "fast JSON writer must match serde_json");
            let decoded = decode_json(&fast).unwrap();
            assert_eq!(decoded, packet);
        }
    }

    #[test]
    fn fast_decoder_rejects_invalid_json_and_falls_back_cleanly() {
        for bad in [
            r#"{"id":01,"type":"kdeconnect.ping","body":{}}"#,
            r#"{"id":1,"type":"kdeconnect.ping","body":{"x":01}}"#,
            r#"{"id":1,"type":"kdeconnect.ping","body":{"x":1.}}"#,
            r#"{"id":1,"type":"kdeconnect.ping","body":{"x":1},}"#,
            r#"{"id":1,"type":"kdeconnect.ping","body":{}} trailing"#,
            r#"{"id":1,"type":"kdeconnect.ping","id":2,"body":{}}"#,
            r#"{"id":1,"body":{}}"#,
        ] {
            assert!(decode_json(bad.as_bytes()).is_err(), "must reject {bad}");
        }
    }
}
