//! Bidirectional KDE Connect contact synchronization.
//!
//! Upstream KDE Connect (`plugins/contacts/contactsplugin.cpp`) uses a two-step
//! protocol in either direction:
//!
//! 1. Request: `kdeconnect.contacts.request_all_uids_timestamps` `{}`
//!    Reply:   `kdeconnect.contacts.response_uids_timestamps`
//!    `{"uids": ["id1", "id2"], "id1": 1700000000000, "id2": 1700000001000}`
//! 2. Request: `kdeconnect.contacts.request_vcards_by_uid`
//!    `{"uids": ["id1", "id2"]}`
//!    Reply:   `kdeconnect.contacts.response_vcards`
//!    `{"uids": ["id1", "id2"], "id1": "BEGIN:VCARD...", "id2": "BEGIN:VCARD..."}`
//!
//! Handfast supports both directions:
//! - **Phone -> Desktop sync**: [`PluginAction::ContactsSync`] (or
//!   [`ContactsPlugin::request_sync`]) asks the phone for its UID/timestamp
//!   table, automatically requests missing or updated vCards in bounded batches,
//!   and caches the received [`ContactRecord`]s in memory.
//! - **Desktop -> Phone serving**: When [`handfast_desktop::Desktop::contacts`]
//!   is configured, inbound requests from the peer are answered using the exact
//!   upstream single-packet `"uids"` array + top-level `<uid>` map layout.

use std::collections::BTreeMap;
use std::time::Duration;

use async_trait::async_trait;
use handfast_desktop::ContactRecord;
use handfast_proto::{types, Packet};
use handfast_runtime::{
    ContactSummary, ContactsTelemetry, DeviceTelemetry, LogLevel, Plugin, PluginAction,
    PluginContext, PluginError, PluginEvent, PluginFactory, PluginMeta, PluginOutput,
};
use serde_json::{Map, Value};

use crate::helpers;
use crate::roster;

/// Most uids honoured or requested in one batch.
const MAX_UIDS_PER_REQUEST: usize = 256;

/// Longest accepted uid, in bytes.
const MAX_UID_BYTES: usize = 256;

/// Largest single vCard accepted from a peer, in bytes.
const MAX_VCARD_BYTES: usize = 64 * 1024;

/// Maximum number of remote contacts cached per device session.
const MAX_SYNCED_CONTACTS: usize = 4096;

/// Maximum number of contact summaries serialized into one status snapshot.
const MAX_TELEMETRY_CONTACTS: usize = 512;

/// Maximum phone numbers or emails extracted per contact summary.
const MAX_CONTACT_ENDPOINTS: usize = 8;

/// Maximum unfolded property lines examined per vCard.
const MAX_VCARD_LINES: usize = 512;

/// Maximum byte length of a single extracted contact name, phone, or email.
const MAX_CONTACT_FIELD_BYTES: usize = 256;

/// Decode RFC 2045 quoted-printable UTF-8 text commonly used in Android vCard 2.1.
fn decode_quoted_printable(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'=' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            ) {
                out.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

const QP_MARKER: &[u8] = b"ENCODING=QUOTED-PRINTABLE";

#[inline]
fn contains_ascii_ignore_case(haystack: &str, needle: &[u8]) -> bool {
    let bytes = haystack.as_bytes();
    if needle.is_empty() || bytes.len() < needle.len() {
        return false;
    }
    bytes
        .windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

/// Parse display fields (`FN`, fallback `N`, `TEL`, `EMAIL`) from a vCard payload.
#[must_use]
pub fn parse_vcard_summary(uid: &str, vcard: &str) -> ContactSummary {
    // Unfold RFC 2426 continuation lines (leading space/tab) and quoted-printable
    // soft line breaks (`=` at end of line).
    let mut lines: Vec<String> = Vec::new();
    let mut qp_continuation = false;
    for raw_line in vcard.lines() {
        let line = raw_line.trim_end_matches('\r');
        if qp_continuation {
            if let Some(prev) = lines.last_mut() {
                prev.push_str(line);
            }
            qp_continuation = line.ends_with('=');
            if qp_continuation {
                if let Some(prev) = lines.last_mut() {
                    prev.pop();
                }
            }
            continue;
        }
        if let Some(stripped) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
            if let Some(prev) = lines.last_mut() {
                prev.push_str(stripped);
                continue;
            }
        }
        let mut owned = line.to_string();
        if owned.ends_with('=') && contains_ascii_ignore_case(&owned, QP_MARKER) {
            owned.pop();
            qp_continuation = true;
        }
        if lines.len() >= MAX_VCARD_LINES {
            break;
        }
        lines.push(owned);
    }

    let mut fn_name: Option<String> = None;
    let mut n_fallback: Option<String> = None;
    let mut phones = Vec::new();
    let mut emails = Vec::new();

    for line in &lines {
        let Some((raw_prop, raw_val)) = line.split_once(':') else {
            continue;
        };
        let prop_name = raw_prop
            .split(';')
            .next()
            .unwrap_or_default()
            .rsplit('.')
            .next()
            .unwrap_or_default();
        let kind = if prop_name.eq_ignore_ascii_case("FN") {
            0u8
        } else if prop_name.eq_ignore_ascii_case("N") {
            1u8
        } else if prop_name.eq_ignore_ascii_case("TEL") {
            2u8
        } else if prop_name.eq_ignore_ascii_case("EMAIL") {
            3u8
        } else {
            continue;
        };
        let is_qp = contains_ascii_ignore_case(raw_prop, QP_MARKER);
        let val = if is_qp {
            decode_quoted_printable(raw_val.trim())
        } else {
            let trimmed = raw_val.trim();
            if trimmed.contains('\\') {
                trimmed.replace("\\,", ",").replace("\\;", ";")
            } else {
                trimmed.to_string()
            }
        };
        if val.is_empty()
            || val.len() > MAX_CONTACT_FIELD_BYTES
            || val.chars().any(char::is_control)
        {
            continue;
        }
        match kind {
            0 if fn_name.is_none() => {
                fn_name = Some(val);
            }
            1 if n_fallback.is_none() => {
                let parts: Vec<&str> = val
                    .split(';')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if !parts.is_empty() {
                    let display = if parts.len() >= 2 {
                        format!("{} {}", parts[1], parts[0])
                    } else {
                        parts[0].to_string()
                    };
                    n_fallback = Some(display);
                }
            }
            2 if phones.len() < MAX_CONTACT_ENDPOINTS && !phones.contains(&val) => {
                phones.push(val);
            }
            3 if emails.len() < MAX_CONTACT_ENDPOINTS && !emails.contains(&val) => {
                emails.push(val);
            }
            _ => {}
        }
    }

    let full_name = fn_name
        .or(n_fallback)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| uid.to_string());

    ContactSummary {
        uid: uid.to_string(),
        full_name,
        phones,
        emails,
    }
}

fn is_valid_uid(uid: &str) -> bool {
    !uid.is_empty()
        && uid != "uids"
        && uid.len() <= MAX_UID_BYTES
        && !uid.chars().any(char::is_control)
}

/// Synchronizes contacts with the paired peer and serves the local address book.
#[derive(Debug, Default)]
pub struct ContactsPlugin {
    /// vCards served to the peer so far.
    served: usize,
    /// Pending outbound sync request queued via [`Self::request_sync`].
    sync_queued: bool,
    /// Last timestamps reported by the peer (`uid -> timestamp_ms`).
    peer_timestamps: BTreeMap<String, i64>,
    /// Synced contacts received from the peer (`uid -> ContactRecord`).
    synced: BTreeMap<String, ContactRecord>,
    /// Pre-parsed summaries cached on vCard arrival so telemetry never re-parses vCards.
    summaries: BTreeMap<String, ContactSummary>,
}

impl ContactsPlugin {
    /// Create a contacts plugin.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            served: 0,
            sync_queued: false,
            peer_timestamps: BTreeMap::new(),
            synced: BTreeMap::new(),
            summaries: BTreeMap::new(),
        }
    }

    /// vCards served to the peer so far.
    #[must_use]
    pub const fn served(&self) -> usize {
        self.served
    }

    /// Contacts synchronized from the remote peer, ordered by UID.
    #[must_use]
    pub fn synced_contacts(&self) -> Vec<ContactRecord> {
        self.synced.values().cloned().collect()
    }

    /// Queue a `kdeconnect.contacts.request_all_uids_timestamps` request for the
    /// next tick.
    pub fn request_sync(&mut self) {
        self.sync_queued = true;
    }

    fn build_sync_request() -> Result<Packet, PluginError> {
        helpers::packet_empty(types::CONTACTS_REQUEST_ALL_UIDS_TIMESTAMPS)
    }

    /// Read the requested uid list out of a request body.
    ///
    /// Upstream sends `{"uids": [...]}`; an object keyed by uid is accepted too
    /// for tolerance.
    fn requested_uids(body: &Map<String, Value>) -> Vec<String> {
        let uids: Vec<String> = match body.get("uids") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(Value::as_str)
                .filter(|uid| is_valid_uid(uid))
                .map(str::to_string)
                .collect(),
            Some(Value::Object(map)) => map
                .keys()
                .map(String::as_str)
                .filter(|uid| is_valid_uid(uid))
                .map(str::to_string)
                .collect(),
            _ => Vec::new(),
        };
        uids.into_iter().take(MAX_UIDS_PER_REQUEST).collect()
    }

    /// Parse `kdeconnect.contacts.response_uids_timestamps` from either the
    /// upstream shape (`{"uids": ["a"], "a": 123}`) or a nested map
    /// (`{"uids": {"a": 123}}`).
    fn parse_peer_uids_timestamps(body: &Map<String, Value>) -> BTreeMap<String, i64> {
        let mut parsed = BTreeMap::new();
        match body.get("uids") {
            Some(Value::Array(items)) => {
                for uid in items.iter().filter_map(Value::as_str) {
                    if !is_valid_uid(uid) || parsed.len() >= MAX_SYNCED_CONTACTS {
                        continue;
                    }
                    let timestamp = body
                        .get(uid)
                        .and_then(|val| {
                            val.as_i64()
                                .or_else(|| val.as_str().and_then(|s| s.parse::<i64>().ok()))
                        })
                        .unwrap_or(0);
                    parsed.insert(uid.to_string(), timestamp);
                }
            }
            Some(Value::Object(map)) => {
                for (uid, val) in map {
                    if !is_valid_uid(uid) || parsed.len() >= MAX_SYNCED_CONTACTS {
                        continue;
                    }
                    let timestamp = val
                        .as_i64()
                        .or_else(|| val.as_str().and_then(|s| s.parse::<i64>().ok()))
                        .unwrap_or(0);
                    parsed.insert(uid.clone(), timestamp);
                }
            }
            None => {
                // Some older Android builds omit the `uids` array and emit only
                // top-level `<uid>: <timestamp>` entries.
                for (uid, val) in body {
                    if !is_valid_uid(uid) || parsed.len() >= MAX_SYNCED_CONTACTS {
                        continue;
                    }
                    if let Some(timestamp) = val
                        .as_i64()
                        .or_else(|| val.as_str().and_then(|s| s.parse::<i64>().ok()))
                    {
                        parsed.insert(uid.clone(), timestamp);
                    }
                }
            }
            _ => {}
        }
        parsed
    }

    fn handle_response_uids(
        &mut self,
        body: &Map<String, Value>,
    ) -> Result<PluginOutput, PluginError> {
        let reported = Self::parse_peer_uids_timestamps(body);
        self.synced.retain(|uid, _| reported.contains_key(uid));
        self.summaries.retain(|uid, _| reported.contains_key(uid));

        let mut needed = Vec::new();
        for (uid, &timestamp) in &reported {
            let up_to_date = self
                .synced
                .get(uid)
                .is_some_and(|existing| timestamp > 0 && existing.timestamp_ms >= timestamp);
            if !up_to_date && needed.len() < MAX_UIDS_PER_REQUEST {
                needed.push(uid.clone());
            }
        }
        self.peer_timestamps = reported;

        let mut output = PluginOutput::new().with_event(PluginEvent::Log {
            level: LogLevel::Info,
            message: format!(
                "peer reported {} contact UID(s), requesting {} vCard(s)",
                self.peer_timestamps.len(),
                needed.len()
            ),
        });
        if !needed.is_empty() {
            let mut req_body = Map::with_capacity(1);
            req_body.insert(
                "uids".to_string(),
                Value::Array(needed.into_iter().map(Value::String).collect()),
            );
            let request =
                helpers::packet_from_map(types::CONTACTS_REQUEST_VCARDS_BY_UID, req_body)?;
            output = output.with_packet(request);
        }
        Ok(output)
    }

    fn handle_response_vcards(&mut self, body: &Map<String, Value>) -> PluginOutput {
        let mut stored = 0usize;
        if let Some(Value::Array(items)) = body.get("uids") {
            for uid in items
                .iter()
                .filter_map(Value::as_str)
                .take(MAX_UIDS_PER_REQUEST)
            {
                if !is_valid_uid(uid) || self.synced.len() >= MAX_SYNCED_CONTACTS {
                    continue;
                }
                let Some(vcard) = body.get(uid).and_then(Value::as_str) else {
                    continue;
                };
                if vcard.is_empty() || vcard.len() > MAX_VCARD_BYTES {
                    continue;
                }
                let timestamp_ms = self.peer_timestamps.get(uid).copied().unwrap_or(0);
                let summary = parse_vcard_summary(uid, vcard);
                self.summaries.insert(uid.to_string(), summary);
                self.synced.insert(
                    uid.to_string(),
                    ContactRecord {
                        uid: uid.to_string(),
                        timestamp_ms,
                        vcard: vcard.to_string(),
                    },
                );
                stored += 1;
            }
        } else if let (Some(uid), Some(vcard)) = (
            body.get("uid").and_then(Value::as_str),
            body.get("vcard").and_then(Value::as_str),
        ) {
            // Tolerance for single-object `{uid, vcard}` payloads.
            if is_valid_uid(uid)
                && !vcard.is_empty()
                && vcard.len() <= MAX_VCARD_BYTES
                && (self.synced.contains_key(uid) || self.synced.len() < MAX_SYNCED_CONTACTS)
            {
                let timestamp_ms = self.peer_timestamps.get(uid).copied().unwrap_or(0);
                let summary = parse_vcard_summary(uid, vcard);
                self.summaries.insert(uid.to_string(), summary);
                self.synced.insert(
                    uid.to_string(),
                    ContactRecord {
                        uid: uid.to_string(),
                        timestamp_ms,
                        vcard: vcard.to_string(),
                    },
                );
                stored += 1;
            }
        }

        PluginOutput::new().with_event(PluginEvent::Log {
            level: LogLevel::Info,
            message: format!(
                "received {stored} vCard(s) from peer ({} total cached)",
                self.synced.len()
            ),
        })
    }
}

#[async_trait]
impl Plugin for ContactsPlugin {
    fn meta(&self) -> &'static PluginMeta {
        &roster::CONTACTS
    }

    fn has_tick_work(&self) -> bool {
        self.sync_queued
    }

    fn next_tick_interval(&self) -> Option<Duration> {
        if self.sync_queued {
            Some(Duration::ZERO)
        } else {
            None
        }
    }

    fn has_telemetry(&self) -> bool {
        true
    }

    fn try_on_tick(
        &mut self,
        _ctx: &mut PluginContext<'_>,
    ) -> Option<Result<PluginOutput, PluginError>> {
        if !self.sync_queued {
            return Some(Ok(PluginOutput::new()));
        }
        self.sync_queued = false;
        Some(Self::build_sync_request().map(|packet| PluginOutput::new().with_packet(packet)))
    }

    async fn on_tick(&mut self, _ctx: &mut PluginContext<'_>) -> Result<PluginOutput, PluginError> {
        if !self.sync_queued {
            return Ok(PluginOutput::new());
        }
        self.sync_queued = false;
        Ok(PluginOutput::new().with_packet(Self::build_sync_request()?))
    }

    fn try_on_action(
        &mut self,
        _ctx: &mut PluginContext<'_>,
        action: &PluginAction,
    ) -> Option<Result<PluginOutput, PluginError>> {
        Some(match action {
            PluginAction::ContactsSync => {
                Self::build_sync_request().map(|packet| PluginOutput::new().with_packet(packet))
            }
            _ => Err(PluginError::UnsupportedAction(self.meta().name)),
        })
    }

    async fn on_action(
        &mut self,
        _ctx: &mut PluginContext<'_>,
        action: &PluginAction,
    ) -> Result<PluginOutput, PluginError> {
        match action {
            PluginAction::ContactsSync => {
                Ok(PluginOutput::new().with_packet(Self::build_sync_request()?))
            }
            _ => Err(PluginError::UnsupportedAction(self.meta().name)),
        }
    }

    fn try_on_packet(
        &mut self,
        ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Option<Result<PluginOutput, PluginError>> {
        match packet.ptype.as_str() {
            types::CONTACTS_RESPONSE_UIDS_TIMESTAMPS => {
                Some(self.handle_response_uids(&packet.body))
            }
            types::CONTACTS_RESPONSE_VCARDS => Some(Ok(self.handle_response_vcards(&packet.body))),
            types::CONTACTS_REQUEST_ALL_UIDS_TIMESTAMPS if ctx.desktop.contacts.is_none() => {
                Some(Ok(PluginOutput::new().with_event(PluginEvent::Log {
                    level: LogLevel::Warn,
                    message: "peer asked for contacts but no address book is configured"
                        .to_string(),
                })))
            }
            types::CONTACTS_REQUEST_VCARDS_BY_UID if ctx.desktop.contacts.is_none() => {
                Some(Ok(PluginOutput::new().with_event(PluginEvent::Log {
                    level: LogLevel::Warn,
                    message: "peer asked for vCards but no address book is configured".to_string(),
                })))
            }
            types::CONTACTS_REQUEST_ALL_UIDS_TIMESTAMPS | types::CONTACTS_REQUEST_VCARDS_BY_UID => {
                None
            }
            _ => Some(Ok(PluginOutput::new())),
        }
    }

    async fn on_packet(
        &mut self,
        ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Result<PluginOutput, PluginError> {
        match packet.ptype.as_str() {
            types::CONTACTS_RESPONSE_UIDS_TIMESTAMPS => self.handle_response_uids(&packet.body),
            types::CONTACTS_RESPONSE_VCARDS => Ok(self.handle_response_vcards(&packet.body)),
            types::CONTACTS_REQUEST_ALL_UIDS_TIMESTAMPS => {
                let Some(contacts) = &ctx.desktop.contacts else {
                    return Ok(PluginOutput::new().with_event(PluginEvent::Log {
                        level: LogLevel::Warn,
                        message: "peer asked for contacts but no address book is configured"
                            .to_string(),
                    }));
                };
                let list = match contacts.list().await {
                    Ok(list) => list,
                    Err(error) => {
                        return Ok(PluginOutput::new().with_event(PluginEvent::Log {
                            level: LogLevel::Warn,
                            message: format!("address book listing failed: {error}"),
                        }));
                    }
                };
                let mut uids = Vec::new();
                let mut body = Map::with_capacity(list.len().min(MAX_SYNCED_CONTACTS) + 1);
                for (uid, timestamp) in list {
                    if !is_valid_uid(&uid) {
                        continue;
                    }
                    if uids.len() >= MAX_SYNCED_CONTACTS {
                        break;
                    }
                    body.insert(uid.clone(), Value::from(timestamp));
                    uids.push(Value::String(uid));
                }
                let count = uids.len();
                body.insert("uids".to_string(), Value::Array(uids));
                Ok(PluginOutput::new()
                    .with_packet(helpers::packet_from_map(
                        types::CONTACTS_RESPONSE_UIDS_TIMESTAMPS,
                        body,
                    )?)
                    .with_event(PluginEvent::Log {
                        level: LogLevel::Info,
                        message: format!("offered {count} contact(s) to the peer"),
                    }))
            }
            types::CONTACTS_REQUEST_VCARDS_BY_UID => {
                let Some(contacts) = &ctx.desktop.contacts else {
                    return Ok(PluginOutput::new().with_event(PluginEvent::Log {
                        level: LogLevel::Warn,
                        message: "peer asked for vCards but no address book is configured"
                            .to_string(),
                    }));
                };
                let uids = ContactsPlugin::requested_uids(&packet.body);
                if uids.is_empty() {
                    return Ok(PluginOutput::new());
                }
                let records = match contacts.vcards(&uids).await {
                    Ok(records) => records,
                    Err(error) => {
                        return Ok(PluginOutput::new().with_event(PluginEvent::Log {
                            level: LogLevel::Warn,
                            message: format!("vCard read failed: {error}"),
                        }));
                    }
                };
                let mut sent_uids = Vec::with_capacity(records.len());
                let mut body = Map::with_capacity(records.len() + 1);
                for record in records {
                    if !is_valid_uid(&record.uid) {
                        continue;
                    }
                    self.served += 1;
                    body.insert(record.uid.clone(), Value::String(record.vcard));
                    sent_uids.push(Value::String(record.uid));
                }
                let batch_count = sent_uids.len();
                body.insert("uids".to_string(), Value::Array(sent_uids));
                let packet = helpers::packet_from_map(types::CONTACTS_RESPONSE_VCARDS, body)?;
                Ok(PluginOutput::new()
                    .with_packet(packet)
                    .with_event(PluginEvent::Log {
                        level: LogLevel::Info,
                        message: format!(
                            "sent {batch_count} vCard(s) ({} total), {} requested",
                            self.served,
                            uids.len()
                        ),
                    }))
            }
            _ => Ok(PluginOutput::new()),
        }
    }

    async fn on_disconnect(
        &mut self,
        _ctx: &mut PluginContext<'_>,
    ) -> Result<PluginOutput, PluginError> {
        self.sync_queued = false;
        self.peer_timestamps.clear();
        self.synced.clear();
        self.summaries.clear();
        Ok(PluginOutput::new())
    }

    fn telemetry(&self, telemetry: &mut DeviceTelemetry) {
        let total_reported = self.peer_timestamps.len().max(self.synced.len());
        let contacts = self
            .summaries
            .values()
            .take(MAX_TELEMETRY_CONTACTS)
            .cloned()
            .collect();
        telemetry.contacts = ContactsTelemetry {
            total_reported,
            contacts,
        };
    }
}

/// Builds [`ContactsPlugin`] instances.
#[derive(Debug, Clone, Copy, Default)]
pub struct ContactsFactory;

impl PluginFactory for ContactsFactory {
    fn meta(&self) -> &'static PluginMeta {
        &roster::CONTACTS
    }

    fn create(&self) -> Box<dyn Plugin> {
        Box::new(ContactsPlugin::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handfast_desktop::MockDesktop;
    use handfast_proto::{DeviceId, DeviceName, DeviceType};
    use handfast_runtime::{Device, PluginConfig, PluginStatus};
    use serde_json::json;

    fn device() -> Device {
        Device::new(
            DeviceId::generate(),
            DeviceName::new("Phone"),
            DeviceType::Phone,
        )
    }

    fn book() -> MockDesktop {
        let mock = MockDesktop::new();
        mock.set_contacts(vec![
            ContactRecord {
                uid: "alice".to_string(),
                timestamp_ms: 1_700_000_000_000,
                vcard: "BEGIN:VCARD\nFN:Alice\nEND:VCARD\n".to_string(),
            },
            ContactRecord {
                uid: "bob".to_string(),
                timestamp_ms: 1_700_000_001_000,
                vcard: "BEGIN:VCARD\nFN:Bob\nEND:VCARD\n".to_string(),
            },
        ]);
        mock
    }

    async fn send(
        plugin: &mut ContactsPlugin,
        desktop: &handfast_desktop::Desktop,
        ptype: &str,
        body: Value,
    ) -> PluginOutput {
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop,
            config: PluginConfig::empty(),
        };
        let packet = Packet::from_body(ptype, &body).unwrap();
        plugin.on_packet(&mut ctx, &packet).await.unwrap()
    }

    #[test]
    fn the_roster_entry_matches_upstream() {
        assert_eq!(roster::CONTACTS.status, PluginStatus::Implemented);
        for ptype in [
            types::CONTACTS_REQUEST_ALL_UIDS_TIMESTAMPS,
            types::CONTACTS_REQUEST_VCARDS_BY_UID,
            types::CONTACTS_RESPONSE_UIDS_TIMESTAMPS,
            types::CONTACTS_RESPONSE_VCARDS,
        ] {
            assert!(roster::CONTACTS.incoming.contains(&ptype));
            assert!(roster::CONTACTS.outgoing.contains(&ptype));
        }
    }

    #[tokio::test]
    async fn the_uid_handshake_emits_upstream_uids_array_and_top_level_timestamps() {
        let mock = book();
        let mut plugin = ContactsPlugin::new();
        let output = send(
            &mut plugin,
            &mock.desktop(),
            types::CONTACTS_REQUEST_ALL_UIDS_TIMESTAMPS,
            json!({}),
        )
        .await;

        assert_eq!(output.packets.len(), 1);
        let body = &output.packets[0].body;
        assert_eq!(body.get("uids"), Some(&json!(["alice", "bob"])));
        assert_eq!(body.get("alice"), Some(&json!(1_700_000_000_000i64)));
        assert_eq!(body.get("bob"), Some(&json!(1_700_000_001_000i64)));
    }

    #[tokio::test]
    async fn requested_vcards_are_sent_in_upstream_single_packet_shape() {
        let mock = book();
        let mut plugin = ContactsPlugin::new();
        let output = send(
            &mut plugin,
            &mock.desktop(),
            types::CONTACTS_REQUEST_VCARDS_BY_UID,
            json!({ "uids": ["bob", "alice"] }),
        )
        .await;

        assert_eq!(output.packets.len(), 1);
        let body = &output.packets[0].body;
        let uids = body.get("uids").and_then(Value::as_array).unwrap();
        assert_eq!(uids.len(), 2);
        assert!(body
            .get("bob")
            .and_then(Value::as_str)
            .unwrap()
            .contains("FN:Bob"));
        assert!(body
            .get("alice")
            .and_then(Value::as_str)
            .unwrap()
            .contains("FN:Alice"));
        assert_eq!(plugin.served(), 2);
    }

    #[tokio::test]
    async fn phone_to_desktop_sync_fetches_and_caches_vcards_without_local_adapter() {
        let desktop = handfast_desktop::Desktop::default();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ContactsPlugin::new();

        let sync = plugin
            .on_action(&mut ctx, &PluginAction::ContactsSync)
            .await
            .unwrap();
        assert_eq!(sync.packets.len(), 1);
        assert_eq!(
            sync.packets[0].ptype,
            types::CONTACTS_REQUEST_ALL_UIDS_TIMESTAMPS
        );

        // Phone responds with upstream UIDs + top-level timestamps.
        let uids_reply = send(
            &mut plugin,
            &desktop,
            types::CONTACTS_RESPONSE_UIDS_TIMESTAMPS,
            json!({
                "uids": ["u1", "u2"],
                "u1": 1_700_000_000_000i64,
                "u2": 1_700_000_005_000i64,
            }),
        )
        .await;
        assert_eq!(uids_reply.packets.len(), 1);
        assert_eq!(
            uids_reply.packets[0].ptype,
            types::CONTACTS_REQUEST_VCARDS_BY_UID
        );
        assert_eq!(
            uids_reply.packets[0].body.get("uids"),
            Some(&json!(["u1", "u2"]))
        );

        // Phone responds with upstream single-packet vCards map.
        send(
            &mut plugin,
            &desktop,
            types::CONTACTS_RESPONSE_VCARDS,
            json!({
                "uids": ["u1", "u2"],
                "u1": "BEGIN:VCARD\nFN:One\nEND:VCARD",
                "u2": "BEGIN:VCARD\nFN:Two\nEND:VCARD",
            }),
        )
        .await;

        let cached = plugin.synced_contacts();
        assert_eq!(cached.len(), 2);
        assert_eq!(cached[0].uid, "u1");
        assert_eq!(cached[0].timestamp_ms, 1_700_000_000_000);
        assert!(cached[1].vcard.contains("FN:Two"));

        // Repeating the same timestamps requests 0 vCards.
        let repeat = send(
            &mut plugin,
            &desktop,
            types::CONTACTS_RESPONSE_UIDS_TIMESTAMPS,
            json!({
                "uids": ["u1", "u2"],
                "u1": 1_700_000_000_000i64,
                "u2": 1_700_000_005_000i64,
            }),
        )
        .await;
        assert!(repeat.packets.is_empty());
    }

    #[tokio::test]
    async fn an_object_uid_list_is_accepted() {
        let mock = book();
        let mut plugin = ContactsPlugin::new();
        let output = send(
            &mut plugin,
            &mock.desktop(),
            types::CONTACTS_REQUEST_VCARDS_BY_UID,
            json!({ "uids": { "alice": 1 } }),
        )
        .await;
        assert_eq!(output.packets.len(), 1);
        assert_eq!(output.packets[0].body.get("uids"), Some(&json!(["alice"])));
    }

    #[tokio::test]
    async fn no_requested_uids_means_no_reply() {
        let mock = book();
        let mut plugin = ContactsPlugin::new();
        let output = send(
            &mut plugin,
            &mock.desktop(),
            types::CONTACTS_REQUEST_VCARDS_BY_UID,
            json!({}),
        )
        .await;
        assert!(output.packets.is_empty());
    }

    #[tokio::test]
    async fn an_unconfigured_address_book_is_reported() {
        let desktop = handfast_desktop::Desktop::default();
        let mut plugin = ContactsPlugin::new();
        let output = send(
            &mut plugin,
            &desktop,
            types::CONTACTS_REQUEST_ALL_UIDS_TIMESTAMPS,
            json!({}),
        )
        .await;
        assert!(output.packets.is_empty());
        assert_eq!(output.events.len(), 1);
    }

    #[test]
    fn the_uid_batch_is_bounded() {
        let uids: Vec<String> = (0..1000).map(|index| format!("uid{index}")).collect();
        let body = json!({ "uids": uids });
        let requested = ContactsPlugin::requested_uids(body.as_object().unwrap());
        assert_eq!(requested.len(), MAX_UIDS_PER_REQUEST);
    }

    #[tokio::test]
    async fn cached_vcard_summaries_prune_deleted_uids_and_bound_pathological_vcards() {
        let desktop = handfast_desktop::Desktop::default();
        let mut plugin = ContactsPlugin::new();
        send(
            &mut plugin,
            &desktop,
            types::CONTACTS_RESPONSE_UIDS_TIMESTAMPS,
            json!({ "uids": ["u1", "u2"], "u1": 100, "u2": 100 }),
        )
        .await;
        let many_lines = format!(
            "BEGIN:VCARD\r\nFN:Grace Hopper\r\n{}TEL:+15550101\r\nEND:VCARD",
            "X-JUNK:pad\r\n".repeat(700)
        );
        send(
            &mut plugin,
            &desktop,
            types::CONTACTS_RESPONSE_VCARDS,
            json!({
                "uids": ["u1", "u2"],
                "u1": many_lines,
                "u2": "BEGIN:VCARD\r\nFN:Alan\0Bad\r\nEMAIL:alan@example.org\r\nEND:VCARD",
            }),
        )
        .await;
        let mut telem = DeviceTelemetry::default();
        plugin.telemetry(&mut telem);
        assert_eq!(telem.contacts.contacts.len(), 2);
        assert_eq!(telem.contacts.contacts[0].full_name, "Grace Hopper");
        // Control-char FN falls back cleanly to UID while preserving clean EMAIL.
        assert_eq!(telem.contacts.contacts[1].full_name, "u2");
        assert_eq!(telem.contacts.contacts[1].emails, vec!["alan@example.org"]);

        // Peer deletes u1 in subsequent UID table -> cached summary is pruned too.
        send(
            &mut plugin,
            &desktop,
            types::CONTACTS_RESPONSE_UIDS_TIMESTAMPS,
            json!({ "uids": ["u2"], "u2": 100 }),
        )
        .await;
        plugin.telemetry(&mut telem);
        assert_eq!(telem.contacts.contacts.len(), 1);
        assert_eq!(telem.contacts.contacts[0].uid, "u2");
    }
}
