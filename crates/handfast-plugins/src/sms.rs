//! KDE Connect SMS and MMS integration (`kdeconnect.sms.*`).
//!
//! Matches upstream `kdeconnect-kde` (`plugins/sms/smsplugin.cpp`) and
//! `kdeconnect-android` (`SMSPlugin.kt`):
//!
//! | Outbound (desktop -> phone)            | Wire body                                                                                     |
//! |----------------------------------------|-----------------------------------------------------------------------------------------------|
//! | `kdeconnect.sms.request_conversations` | `{}`                                                                                          |
//! | `kdeconnect.sms.request_conversation`  | `{"threadID": <i64>, "rangeStartTimestamp"?: <i64>, "numberToRequest"?: <i64>}`               |
//! | `kdeconnect.sms.request`               | `{"version": 2, "sendSms": true, "addresses": [{"address": "..."}], "messageBody": "..."}`    |
//! | `kdeconnect.sms.request_attachment`    | `{"part_id": <i64>, "unique_identifier": "..."}`                                              |
//!
//! | Inbound (phone -> desktop)             | Handling                                                                                      |
//! |----------------------------------------|-----------------------------------------------------------------------------------------------|
//! | `kdeconnect.sms.messages`              | Parses `messages` (`addresses: [{"address": ...}]`, structured `attachments`, legacy fallbacks) and updates `conversations` |
//! | `kdeconnect.sms.attachment_file`       | Validates `filename` and emits [`Transfer::ReceiveFile`] when a payload offer is attached      |
//!
//! Log events report counts and sizes only — never phone numbers or SMS message text.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use async_trait::async_trait;
use handfast_proto::share::PayloadSize;
use handfast_proto::{types, Packet};
use handfast_runtime::{
    DeviceTelemetry, LogLevel, Plugin, PluginAction, PluginContext, PluginError, PluginEvent,
    PluginFactory, PluginMeta, PluginOutput, SmsAttachmentTelemetry, SmsConversationSummary,
    SmsMessageItem, SmsTelemetry, Transfer,
};
use serde_json::{Map, Value};

use crate::helpers;
use crate::roster;

/// Most messages accepted in one reply or retained in cache.
const MAX_MESSAGES: usize = 512;

/// Most attachment parts honoured per message.
const MAX_ATTACHMENTS: usize = 32;

/// Longest accepted message body, in bytes.
const MAX_BODY_BYTES: usize = 64 * 1024;

/// Longest accepted recipient phone number / address, in bytes.
const MAX_ADDRESS_BYTES: usize = 128;

/// Maximum recipients in a single outgoing SMS/MMS send request.
const MAX_RECIPIENTS: usize = 32;

/// Longest accepted attachment identifier / filename, in bytes.
const MAX_ATTACHMENT_ID_BYTES: usize = 256;

/// Longest accepted conversation snippet, in bytes.
const MAX_SNIPPET_BYTES: usize = 1024;

/// Metadata for one MMS/SMS attachment reported by the phone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SmsAttachment {
    /// Numeric part identifier expected in `kdeconnect.sms.request_attachment`.
    pub part_id: i64,
    /// MIME type reported by the phone, when present.
    pub mime_type: Option<String>,
    /// Unique filename/identifier expected in `kdeconnect.sms.request_attachment`.
    pub unique_identifier: String,
}

/// One conversation summary, as a UI needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conversation {
    /// Thread identifier the phone uses.
    pub thread_id: i64,
    /// Highest message id in the thread, from the phone.
    pub last_message_id: Option<i64>,
    /// Display snippet the phone chose or latest message body.
    pub snippet: Option<String>,
    /// Number of unread messages, when reported.
    pub unread: Option<i64>,
}

/// One SMS/MMS message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// Phone-side message id, used for deduplication.
    pub id: Option<i64>,
    /// Thread it belongs to.
    pub thread_id: i64,
    /// Primary sender or recipient address (first entry of `addresses`).
    pub address: Option<String>,
    /// All participant addresses reported on the message.
    pub addresses: Vec<String>,
    /// Message body.
    pub body: String,
    /// Milliseconds since the Unix epoch.
    pub date: Option<i64>,
    /// Whether it was sent (`type == 2`) rather than received (`type == 1`).
    pub sent: bool,
    /// Attachment unique identifiers referenced by the message.
    pub attachments: Vec<String>,
    /// Structured attachment metadata (`part_id`, `mime_type`, `unique_identifier`).
    pub attachment_parts: Vec<SmsAttachment>,
}

/// Outgoing request queued for the next tick or executed immediately via `on_action`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Request {
    Conversations,
    Conversation {
        thread_id: i64,
        range_start_timestamp_ms: Option<i64>,
        number_to_request: Option<i64>,
    },
    SendSms {
        addresses: Vec<String>,
        message_body: String,
        sub_id: Option<i64>,
    },
    Attachment {
        part_id: i64,
        unique_identifier: String,
    },
}

impl Request {
    fn to_packet(&self) -> Result<Packet, PluginError> {
        match self {
            Self::Conversations => helpers::packet_empty(types::SMS_REQUEST_CONVERSATIONS),
            Self::Conversation {
                thread_id,
                range_start_timestamp_ms,
                number_to_request,
            } => {
                let mut map = Map::with_capacity(3);
                map.insert("threadID".to_string(), Value::from(*thread_id));
                if let Some(start_ts) = range_start_timestamp_ms {
                    map.insert("rangeStartTimestamp".to_string(), Value::from(*start_ts));
                }
                if let Some(count) = number_to_request {
                    map.insert("numberToRequest".to_string(), Value::from(*count));
                }
                helpers::packet_from_map(types::SMS_REQUEST_CONVERSATION, map)
            }
            Self::SendSms {
                addresses,
                message_body,
                sub_id,
            } => {
                let addr_objs: Vec<Value> = addresses
                    .iter()
                    .map(|addr| {
                        let mut entry = Map::with_capacity(1);
                        entry.insert("address".to_string(), Value::String(addr.clone()));
                        Value::Object(entry)
                    })
                    .collect();
                let mut map = Map::with_capacity(5);
                map.insert("version".to_string(), Value::from(2u8));
                map.insert("sendSms".to_string(), Value::Bool(true));
                map.insert("addresses".to_string(), Value::Array(addr_objs));
                map.insert(
                    "messageBody".to_string(),
                    Value::String(message_body.clone()),
                );
                if let Some(sub) = sub_id.filter(|&id| id >= 0) {
                    map.insert("subID".to_string(), Value::from(sub));
                }
                helpers::packet_from_map(types::SMS_REQUEST, map)
            }
            Self::Attachment {
                part_id,
                unique_identifier,
            } => {
                let mut map = Map::with_capacity(2);
                map.insert("part_id".to_string(), Value::from(*part_id));
                map.insert(
                    "unique_identifier".to_string(),
                    Value::String(unique_identifier.clone()),
                );
                helpers::packet_from_map(types::SMS_REQUEST_ATTACHMENT, map)
            }
        }
    }
}

fn validate_addresses(addresses: &[String]) -> Result<(), &'static str> {
    if addresses.is_empty() || addresses.len() > MAX_RECIPIENTS {
        return Err("sms recipients must contain 1..=32 addresses");
    }
    for addr in addresses {
        if addr.trim().is_empty()
            || addr.len() > MAX_ADDRESS_BYTES
            || addr.chars().any(char::is_control)
        {
            return Err("unusable sms recipient address");
        }
    }
    Ok(())
}

fn validate_message_body(body: &str) -> Result<(), &'static str> {
    if body.is_empty() || body.len() > MAX_BODY_BYTES {
        return Err("sms body must be non-empty and within 64 KiB");
    }
    Ok(())
}

fn validate_attachment_identifier(identifier: &str) -> Result<(), &'static str> {
    if identifier.is_empty()
        || identifier.len() > MAX_ATTACHMENT_ID_BYTES
        || identifier.chars().any(char::is_control)
    {
        return Err("unusable attachment id");
    }
    Ok(())
}

/// Mirrors the KDE Connect SMS request/reply protocol.
#[derive(Debug, Default)]
pub struct SmsPlugin {
    conversations: Vec<Conversation>,
    messages: Vec<Message>,
    pending: Vec<Request>,
    /// Replies received, for the log and tests.
    replies: usize,
}

impl SmsPlugin {
    /// Create an SMS plugin.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            conversations: Vec::new(),
            messages: Vec::new(),
            pending: Vec::new(),
            replies: 0,
        }
    }

    /// Conversations the phone has reported.
    #[must_use]
    pub fn conversations(&self) -> &[Conversation] {
        &self.conversations
    }

    /// Messages the phone has reported.
    #[must_use]
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// Replies received.
    #[must_use]
    pub const fn replies(&self) -> usize {
        self.replies
    }

    /// Ask the phone for its conversation list (`kdeconnect.sms.request_conversations`).
    pub fn request_conversations(&mut self) {
        self.pending.push(Request::Conversations);
    }

    /// Ask the phone for one conversation's messages (`kdeconnect.sms.request_conversation`).
    pub fn request_conversation(&mut self, thread_id: i64) {
        self.request_conversation_range(thread_id, None, None);
    }

    /// Ask the phone for a bounded window of messages in one thread.
    pub fn request_conversation_range(
        &mut self,
        thread_id: i64,
        range_start_timestamp_ms: Option<i64>,
        number_to_request: Option<i64>,
    ) {
        self.pending.push(Request::Conversation {
            thread_id,
            range_start_timestamp_ms,
            number_to_request,
        });
    }

    /// Queue an outbound SMS/MMS send request (`kdeconnect.sms.request` v2).
    ///
    /// # Errors
    ///
    /// Fails when `addresses` or `message_body` violate protocol bounds.
    pub fn send_sms(
        &mut self,
        addresses: Vec<String>,
        message_body: impl Into<String>,
        sub_id: Option<i64>,
    ) -> Result<(), &'static str> {
        let message_body = message_body.into();
        validate_addresses(&addresses)?;
        validate_message_body(&message_body)?;
        self.pending.push(Request::SendSms {
            addresses,
            message_body,
            sub_id,
        });
        Ok(())
    }

    /// Ask the phone for messages in an optional thread.
    pub fn request_messages(&mut self, thread_id: Option<i64>) {
        match thread_id {
            Some(thread_id) => self.request_conversation(thread_id),
            None => self.pending.push(Request::Conversations),
        }
    }

    /// Ask the phone for one attachment by numeric `part_id` and `unique_identifier`.
    ///
    /// # Errors
    ///
    /// Fails when `unique_identifier` is empty, oversized or contains control characters.
    pub fn request_attachment_part(
        &mut self,
        part_id: i64,
        unique_identifier: &str,
    ) -> Result<(), &'static str> {
        validate_attachment_identifier(unique_identifier)?;
        self.pending.push(Request::Attachment {
            part_id,
            unique_identifier: unique_identifier.to_string(),
        });
        Ok(())
    }

    /// Ask the phone for one attachment using a legacy single-string identifier.
    ///
    /// If `part_id` parses as an `i64`, both `part_id` and `unique_identifier`
    /// carry that value; otherwise `part_id` defaults to `0`.
    ///
    /// # Errors
    ///
    /// Fails for an empty or oversized identifier.
    pub fn request_attachment(&mut self, part_id: &str) -> Result<(), &'static str> {
        validate_attachment_identifier(part_id)?;
        let numeric = part_id.parse::<i64>().unwrap_or(0);
        self.request_attachment_part(numeric, part_id)
    }

    /// Number of queued requests.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    fn parse_addresses(entry: &Value) -> Vec<String> {
        if let Some(items) = entry.get("addresses").and_then(Value::as_array) {
            let parsed: Vec<String> = items
                .iter()
                .filter_map(|item| {
                    item.get("address")
                        .and_then(Value::as_str)
                        .or_else(|| item.as_str())
                })
                .filter(|addr| {
                    !addr.is_empty()
                        && addr.len() <= MAX_ADDRESS_BYTES
                        && !addr.chars().any(char::is_control)
                })
                .take(MAX_RECIPIENTS)
                .map(str::to_string)
                .collect();
            if !parsed.is_empty() {
                return parsed;
            }
        }
        entry
            .get("address")
            .and_then(Value::as_str)
            .filter(|addr| {
                !addr.is_empty()
                    && addr.len() <= MAX_ADDRESS_BYTES
                    && !addr.chars().any(char::is_control)
            })
            .map(|addr| vec![addr.to_string()])
            .unwrap_or_default()
    }

    fn parse_attachments(entry: &Value) -> (Vec<String>, Vec<SmsAttachment>) {
        if let Some(items) = entry.get("attachments").and_then(Value::as_array) {
            let mut ids = Vec::new();
            let mut parts = Vec::new();
            for item in items.iter().take(MAX_ATTACHMENTS) {
                if let Some(obj) = item.as_object() {
                    let part_id = obj
                        .get("part_id")
                        .and_then(|v| {
                            v.as_i64()
                                .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                        })
                        .unwrap_or(0);
                    let unique_identifier = obj
                        .get("unique_identifier")
                        .and_then(Value::as_str)
                        .filter(|s| {
                            !s.is_empty()
                                && s.len() <= MAX_ATTACHMENT_ID_BYTES
                                && !s.chars().any(char::is_control)
                        })
                        .map(str::to_string)
                        .unwrap_or_else(|| part_id.to_string());
                    let mime_type = obj
                        .get("mime_type")
                        .and_then(Value::as_str)
                        .filter(|s| {
                            !s.is_empty()
                                && s.len() <= MAX_ATTACHMENT_ID_BYTES
                                && !s.chars().any(char::is_control)
                        })
                        .map(str::to_string);
                    ids.push(unique_identifier.clone());
                    parts.push(SmsAttachment {
                        part_id,
                        mime_type,
                        unique_identifier,
                    });
                } else if let Some(s) = item.as_str().filter(|s| {
                    !s.is_empty()
                        && s.len() <= MAX_ATTACHMENT_ID_BYTES
                        && !s.chars().any(char::is_control)
                }) {
                    ids.push(s.to_string());
                }
            }
            return (ids, parts);
        }
        if let Some(joined) = entry.get("attachments").and_then(Value::as_str) {
            let ids: Vec<String> = joined
                .split(',')
                .map(str::trim)
                .filter(|part| {
                    !part.is_empty()
                        && part.len() <= MAX_ATTACHMENT_ID_BYTES
                        && !part.chars().any(char::is_control)
                })
                .take(MAX_ATTACHMENTS)
                .map(str::to_string)
                .collect();
            return (ids, Vec::new());
        }
        (Vec::new(), Vec::new())
    }

    /// Merge an explicit conversation list into the cache, returning whether
    /// an explicit `conversations` array was present.
    fn merge_conversations(&mut self, body: &Map<String, Value>) -> bool {
        let Some(list) = body.get("conversations").and_then(Value::as_array) else {
            return false;
        };
        self.conversations = list
            .iter()
            .take(MAX_MESSAGES)
            .filter_map(|entry| {
                Some(Conversation {
                    thread_id: entry.get("thread_id")?.as_i64()?,
                    last_message_id: entry.get("last_message_id").and_then(Value::as_i64),
                    snippet: entry.get("snippet").and_then(Value::as_str).map(|s| {
                        if s.len() <= MAX_SNIPPET_BYTES {
                            s.to_string()
                        } else {
                            s.chars().take(MAX_SNIPPET_BYTES).collect()
                        }
                    }),
                    unread: entry.get("unread").and_then(Value::as_i64),
                })
            })
            .collect();
        true
    }

    /// Merge a message list into the cache, newest id winning, and synthesize
    /// conversation summaries when the peer omitted `conversations` (matching
    /// upstream `kdeconnect-android`, which answers `request_conversations`
    /// with a `messages` array containing one head message per thread).
    fn merge_messages(&mut self, body: &Map<String, Value>, synthesize_conversations: bool) {
        let Some(list) = body.get("messages").and_then(Value::as_array) else {
            return;
        };
        let mut id_index: HashMap<i64, usize> = self
            .messages
            .iter()
            .enumerate()
            .filter_map(|(idx, msg)| msg.id.map(|id| (id, idx)))
            .collect();
        for entry in list.iter().take(MAX_MESSAGES) {
            let Some(body_text) = entry.get("body").and_then(Value::as_str) else {
                continue;
            };
            let Some(thread_id) = entry.get("thread_id").and_then(Value::as_i64) else {
                continue;
            };
            if body_text.len() > MAX_BODY_BYTES {
                continue;
            }
            let addresses = Self::parse_addresses(entry);
            let address = addresses.first().cloned();
            let (attachments, attachment_parts) = Self::parse_attachments(entry);
            let message = Message {
                id: entry.get("_id").and_then(Value::as_i64),
                thread_id,
                address,
                addresses,
                body: body_text.to_string(),
                date: entry.get("date").and_then(Value::as_i64),
                sent: entry
                    .get("type")
                    .and_then(Value::as_i64)
                    .is_some_and(|kind| kind == 2),
                attachments,
                attachment_parts,
            };
            if let Some(&index) = message.id.and_then(|id| id_index.get(&id)) {
                self.messages[index] = message;
            } else {
                let idx = self.messages.len();
                if let Some(id) = message.id {
                    id_index.insert(id, idx);
                }
                self.messages.push(message);
            }
        }
        if self.messages.len() > MAX_MESSAGES {
            let excess = self.messages.len() - MAX_MESSAGES;
            self.messages.drain(..excess);
        }

        if synthesize_conversations {
            let mut by_thread: BTreeMap<i64, (&Message, i64)> = BTreeMap::new();
            for msg in &self.messages {
                let rank = msg.date.or(msg.id).unwrap_or(0);
                match by_thread.get(&msg.thread_id) {
                    Some((_, best_rank)) if *best_rank > rank => {}
                    _ => {
                        by_thread.insert(msg.thread_id, (msg, rank));
                    }
                }
            }
            self.conversations = by_thread
                .into_iter()
                .map(|(thread_id, (latest, _))| Conversation {
                    thread_id,
                    last_message_id: latest.id,
                    snippet: Some(latest.body.clone()),
                    unread: None,
                })
                .collect();
        }
    }

    fn handle_tick(&mut self) -> Result<PluginOutput, PluginError> {
        if self.pending.is_empty() {
            return Ok(PluginOutput::new());
        }
        let mut output = PluginOutput::new();
        for request in std::mem::take(&mut self.pending) {
            output = output.with_packet(request.to_packet()?);
        }
        Ok(output)
    }

    fn handle_action(&self, action: &PluginAction) -> Result<PluginOutput, PluginError> {
        let request = match action {
            PluginAction::SmsRequestConversations => Request::Conversations,
            PluginAction::SmsRequestConversation {
                thread_id,
                range_start_timestamp_ms,
                number_to_request,
            } => Request::Conversation {
                thread_id: *thread_id,
                range_start_timestamp_ms: *range_start_timestamp_ms,
                number_to_request: *number_to_request,
            },
            PluginAction::SmsSend {
                addresses,
                message_body,
                sub_id,
            } => {
                validate_addresses(addresses)
                    .map_err(|err| PluginError::InvalidAction(err.to_string()))?;
                validate_message_body(message_body)
                    .map_err(|err| PluginError::InvalidAction(err.to_string()))?;
                Request::SendSms {
                    addresses: addresses.clone(),
                    message_body: message_body.clone(),
                    sub_id: *sub_id,
                }
            }
            PluginAction::SmsRequestAttachment {
                part_id,
                unique_identifier,
            } => {
                validate_attachment_identifier(unique_identifier)
                    .map_err(|err| PluginError::InvalidAction(err.to_string()))?;
                Request::Attachment {
                    part_id: *part_id,
                    unique_identifier: unique_identifier.clone(),
                }
            }
            _ => return Err(PluginError::UnsupportedAction(self.meta().name)),
        };
        Ok(PluginOutput::new().with_packet(request.to_packet()?))
    }

    fn handle_packet(&mut self, packet: &Packet) -> PluginOutput {
        match packet.ptype.as_str() {
            types::SMS_MESSAGES => {
                self.replies += 1;
                let had_explicit_conversations = self.merge_conversations(&packet.body);
                self.merge_messages(
                    &packet.body,
                    !had_explicit_conversations && self.conversations.is_empty(),
                );
                PluginOutput::new().with_event(PluginEvent::Log {
                    level: LogLevel::Info,
                    message: format!(
                        "phone reported {} conversation(s) and {} message(s)",
                        self.conversations.len(),
                        self.messages.len()
                    ),
                })
            }
            types::SMS_ATTACHMENT_FILE => {
                self.replies += 1;
                let filename = packet
                    .body
                    .get("filename")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty() && s.len() <= MAX_ATTACHMENT_ID_BYTES)
                    .and_then(crate::share::sanitize_share_filename);
                let mut output = PluginOutput::new();
                if packet.has_payload() {
                    match packet.payload_offer() {
                        Ok(offer) => {
                            let size = offer
                                .as_ref()
                                .map_or(PayloadSize::Known(0), |offer| offer.size);
                            output = output.with_transfer(Transfer::ReceiveFile {
                                filename,
                                size,
                                offer,
                            });
                        }
                        Err(_) => {
                            return PluginOutput::new().with_event(PluginEvent::Log {
                                level: LogLevel::Warn,
                                message: "discarding malformed sms attachment payload offer"
                                    .to_string(),
                            });
                        }
                    }
                }
                let size = packet
                    .payload_size
                    .or_else(|| packet.body.get("size").and_then(Value::as_i64))
                    .unwrap_or(0);
                output.with_event(PluginEvent::Log {
                    level: LogLevel::Info,
                    message: format!("phone offered an attachment of {size} bytes"),
                })
            }
            _ => PluginOutput::new(),
        }
    }
}

#[async_trait]
impl Plugin for SmsPlugin {
    fn meta(&self) -> &'static PluginMeta {
        &roster::SMS
    }

    fn has_tick_work(&self) -> bool {
        !self.pending.is_empty()
    }

    fn next_tick_interval(&self) -> Option<Duration> {
        if self.pending.is_empty() {
            None
        } else {
            Some(Duration::ZERO)
        }
    }

    fn has_telemetry(&self) -> bool {
        true
    }

    fn try_on_tick(
        &mut self,
        _ctx: &mut PluginContext<'_>,
    ) -> Option<Result<PluginOutput, PluginError>> {
        Some(self.handle_tick())
    }

    async fn on_tick(&mut self, _ctx: &mut PluginContext<'_>) -> Result<PluginOutput, PluginError> {
        self.handle_tick()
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

    async fn on_disconnect(
        &mut self,
        _ctx: &mut PluginContext<'_>,
    ) -> Result<PluginOutput, PluginError> {
        self.conversations.clear();
        self.messages.clear();
        self.pending.clear();
        Ok(PluginOutput::new())
    }

    fn telemetry(&self, telemetry: &mut DeviceTelemetry) {
        let mut latest_by_thread: BTreeMap<i64, (&Message, i64)> = BTreeMap::new();
        for msg in &self.messages {
            let rank = msg.date.or(msg.id).unwrap_or(0);
            match latest_by_thread.get(&msg.thread_id) {
                Some((_, best)) if *best > rank => {}
                _ => {
                    latest_by_thread.insert(msg.thread_id, (msg, rank));
                }
            }
        }
        let conversations = self
            .conversations
            .iter()
            .map(|conv| {
                let latest = latest_by_thread.get(&conv.thread_id).map(|(msg, _)| *msg);
                SmsConversationSummary {
                    thread_id: conv.thread_id,
                    addresses: latest.map(|m| m.addresses.clone()).unwrap_or_default(),
                    last_message_id: conv.last_message_id.or_else(|| latest.and_then(|m| m.id)),
                    snippet: conv
                        .snippet
                        .clone()
                        .or_else(|| latest.map(|m| m.body.clone())),
                    timestamp_ms: latest.and_then(|m| m.date),
                    unread: conv.unread,
                }
            })
            .collect();
        let messages = self
            .messages
            .iter()
            .map(|msg| SmsMessageItem {
                id: msg.id,
                thread_id: msg.thread_id,
                address: msg.address.clone(),
                addresses: msg.addresses.clone(),
                body: msg.body.clone(),
                date_ms: msg.date,
                sent: msg.sent,
                attachments: msg
                    .attachment_parts
                    .iter()
                    .map(|part| SmsAttachmentTelemetry {
                        part_id: part.part_id,
                        mime_type: part.mime_type.clone(),
                        unique_identifier: part.unique_identifier.clone(),
                    })
                    .collect(),
            })
            .collect();
        telemetry.sms = SmsTelemetry {
            conversations,
            messages,
        };
    }

    fn try_on_packet(
        &mut self,
        _ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Option<Result<PluginOutput, PluginError>> {
        Some(Ok(self.handle_packet(packet)))
    }

    async fn on_packet(
        &mut self,
        _ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Result<PluginOutput, PluginError> {
        Ok(self.handle_packet(packet))
    }
}

/// Builds [`SmsPlugin`] instances.
#[derive(Debug, Clone, Copy, Default)]
pub struct SmsFactory;

impl PluginFactory for SmsFactory {
    fn meta(&self) -> &'static PluginMeta {
        &roster::SMS
    }

    fn create(&self) -> Box<dyn Plugin> {
        Box::new(SmsPlugin::new())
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

    async fn tick(plugin: &mut SmsPlugin) -> PluginOutput {
        let desktop = MockDesktop::new().desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        plugin.on_tick(&mut ctx).await.unwrap()
    }

    async fn feed_packet(plugin: &mut SmsPlugin, packet: &Packet) -> PluginOutput {
        let desktop = MockDesktop::new().desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        plugin.on_packet(&mut ctx, packet).await.unwrap()
    }

    async fn feed(plugin: &mut SmsPlugin, ptype: &str, body: Value) -> PluginOutput {
        let packet = Packet::from_body(ptype, &body).unwrap();
        feed_packet(plugin, &packet).await
    }

    #[test]
    fn the_roster_entry_covers_every_sms_type() {
        assert_eq!(roster::SMS.status, PluginStatus::Implemented);
        for ptype in [
            types::SMS_MESSAGES,
            types::SMS_ATTACHMENT_FILE,
            types::SMS_REQUEST,
            types::SMS_REQUEST_CONVERSATION,
            types::SMS_REQUEST_CONVERSATIONS,
            types::SMS_REQUEST_ATTACHMENT,
        ] {
            assert!(
                roster::SMS.incoming.contains(&ptype) || roster::SMS.outgoing.contains(&ptype),
                "{ptype} is missing from the roster"
            );
        }
    }

    #[tokio::test]
    async fn every_request_kind_uses_upstream_field_names() {
        let mut plugin = SmsPlugin::new();
        plugin.request_conversations();
        plugin.request_conversation_range(7, Some(1_700_000_000_000), Some(25));
        plugin
            .send_sms(vec!["+15551234".to_string()], "on my way", Some(1))
            .unwrap();
        plugin.request_attachment_part(9, "IMG_001.jpg").unwrap();
        assert_eq!(plugin.pending(), 4);

        let output = tick(&mut plugin).await;
        assert_eq!(plugin.pending(), 0);
        let types_sent: Vec<&str> = output
            .packets
            .iter()
            .map(|packet| packet.ptype.as_str())
            .collect();
        assert_eq!(
            types_sent,
            vec![
                types::SMS_REQUEST_CONVERSATIONS,
                types::SMS_REQUEST_CONVERSATION,
                types::SMS_REQUEST,
                types::SMS_REQUEST_ATTACHMENT,
            ]
        );
        assert!(output.packets[0].body.is_empty());
        assert_eq!(output.packets[1].body.get("threadID"), Some(&json!(7)));
        assert_eq!(
            output.packets[1].body.get("rangeStartTimestamp"),
            Some(&json!(1_700_000_000_000i64))
        );
        assert_eq!(
            output.packets[1].body.get("numberToRequest"),
            Some(&json!(25))
        );
        assert_eq!(output.packets[2].body.get("version"), Some(&json!(2)));
        assert_eq!(output.packets[2].body.get("sendSms"), Some(&json!(true)));
        assert_eq!(
            output.packets[2].body.get("addresses"),
            Some(&json!([{ "address": "+15551234" }]))
        );
        assert_eq!(
            output.packets[2].body.get("messageBody"),
            Some(&json!("on my way"))
        );
        assert_eq!(output.packets[2].body.get("subID"), Some(&json!(1)));
        assert_eq!(output.packets[3].body.get("part_id"), Some(&json!(9)));
        assert_eq!(
            output.packets[3].body.get("unique_identifier"),
            Some(&json!("IMG_001.jpg"))
        );
    }

    #[tokio::test]
    async fn upstream_messages_reply_parses_addresses_attachments_and_synthesizes_threads() {
        let mut plugin = SmsPlugin::new();
        let output = feed(
            &mut plugin,
            types::SMS_MESSAGES,
            json!({
                "version": 2,
                "messages": [
                    {
                        "_id": 42,
                        "thread_id": 7,
                        "addresses": [{ "address": "+15551234" }],
                        "body": "private sms content",
                        "date": 1_700_000_000_000i64,
                        "type": 1,
                        "read": 0,
                        "attachments": [
                            {
                                "part_id": 9,
                                "mime_type": "image/jpeg",
                                "unique_identifier": "cat.jpg"
                            }
                        ]
                    },
                    {
                        "_id": 43,
                        "thread_id": 7,
                        "addresses": [{ "address": "+15551234" }],
                        "body": "on my way",
                        "date": 1_700_000_005_000i64,
                        "type": 2
                    }
                ]
            }),
        )
        .await;

        assert_eq!(output.events.len(), 1);
        for event in &output.events {
            if let PluginEvent::Log { message, .. } = event {
                assert!(!message.contains("+15551234"));
                assert!(!message.contains("private sms content"));
            }
        }
        assert_eq!(plugin.conversations().len(), 1);
        assert_eq!(plugin.conversations()[0].thread_id, 7);
        assert_eq!(plugin.conversations()[0].last_message_id, Some(43));
        assert_eq!(plugin.messages().len(), 2);
        assert_eq!(plugin.messages()[0].address.as_deref(), Some("+15551234"));
        assert_eq!(plugin.messages()[0].attachments, vec!["cat.jpg"]);
        assert_eq!(plugin.messages()[0].attachment_parts.len(), 1);
        assert_eq!(plugin.messages()[0].attachment_parts[0].part_id, 9);
        assert!(!plugin.messages()[0].sent);
        assert!(plugin.messages()[1].sent);
    }

    #[tokio::test]
    async fn on_action_sends_sms_and_attachment_file_emits_receive_transfer() {
        let desktop = MockDesktop::new().desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = SmsPlugin::new();

        let sent = plugin
            .on_action(
                &mut ctx,
                &PluginAction::SmsSend {
                    addresses: vec!["+15550001".to_string()],
                    message_body: "hello".to_string(),
                    sub_id: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(sent.packets.len(), 1);
        assert_eq!(sent.packets[0].ptype, types::SMS_REQUEST);
        assert_eq!(sent.packets[0].body["version"], json!(2));

        let att_packet = Packet::from_body(
            types::SMS_ATTACHMENT_FILE,
            &json!({ "filename": "cat.jpg" }),
        )
        .unwrap()
        .with_payload(2048, 1739)
        .unwrap();
        let received = feed_packet(&mut plugin, &att_packet).await;
        assert_eq!(received.transfers.len(), 1);
        assert!(matches!(
            &received.transfers[0],
            Transfer::ReceiveFile {
                filename: Some(name),
                size: PayloadSize::Known(2048),
                ..
            } if name == "cat.jpg"
        ));
    }

    #[tokio::test]
    async fn a_repeated_message_id_replaces_rather_than_duplicates() {
        let mut plugin = SmsPlugin::new();
        for body_text in ["first", "edited"] {
            feed(
                &mut plugin,
                types::SMS_MESSAGES,
                json!({ "messages": [{"_id": 1, "thread_id": 1, "body": body_text}] }),
            )
            .await;
        }
        assert_eq!(plugin.messages().len(), 1);
        assert_eq!(plugin.messages()[0].body, "edited");
    }

    #[tokio::test]
    async fn incomplete_messages_are_skipped() {
        let mut plugin = SmsPlugin::new();
        feed(
            &mut plugin,
            types::SMS_MESSAGES,
            json!({
                "messages": [
                    {"_id": 1, "thread_id": 1},
                    {"_id": 2, "body": "no thread"},
                    {"_id": 3, "thread_id": 1, "body": "kept"}
                ]
            }),
        )
        .await;
        assert_eq!(plugin.messages().len(), 1);
        assert_eq!(plugin.messages()[0].body, "kept");
    }

    #[test]
    fn bad_attachment_ids_and_sms_inputs_are_refused() {
        let mut plugin = SmsPlugin::new();
        assert!(plugin.request_attachment("").is_err());
        assert!(plugin.request_attachment(&"x".repeat(300)).is_err());
        assert!(plugin.send_sms(vec![], "hi", None).is_err());
        assert!(plugin
            .send_sms(vec!["+1555".to_string()], "", None)
            .is_err());
        assert_eq!(plugin.pending(), 0);
    }

    #[tokio::test]
    async fn attachment_filename_is_sanitized_and_message_cap_keeps_newest() {
        let mut plugin = SmsPlugin::new();
        let att = Packet::from_body(
            types::SMS_ATTACHMENT_FILE,
            &json!({ "filename": r"..\..\CON.jpg:Zone.Identifier" }),
        )
        .unwrap()
        .with_payload(128, 1739)
        .unwrap();
        let out = feed_packet(&mut plugin, &att).await;
        assert_eq!(out.transfers.len(), 1);
        let Transfer::ReceiveFile { ref filename, .. } = out.transfers[0];
        assert_eq!(filename.as_deref(), Some("_CON.jpg"));

        // Fill MAX_MESSAGES and confirm the 513th message evicts the oldest rather than itself.
        let batch1: Vec<Value> = (1..=MAX_MESSAGES as i64)
            .map(|id| json!({"_id": id, "thread_id": 1, "body": format!("msg-{id}"), "addresses": [{"address": "+1555"}]}))
            .collect();
        feed_packet(
            &mut plugin,
            &Packet::from_body(types::SMS_MESSAGES, &json!({ "messages": batch1 })).unwrap(),
        )
        .await;
        assert_eq!(plugin.messages().len(), MAX_MESSAGES);

        let newest_id = MAX_MESSAGES as i64 + 1;
        feed_packet(
            &mut plugin,
            &Packet::from_body(
                types::SMS_MESSAGES,
                &json!({ "messages": [{"_id": newest_id, "thread_id": 1, "body": "newest-kept", "address": "bad\naddr"}] }),
            )
            .unwrap(),
        )
        .await;
        assert_eq!(plugin.messages().len(), MAX_MESSAGES);
        assert_eq!(plugin.messages().last().unwrap().body, "newest-kept");
        assert!(
            plugin.messages().last().unwrap().addresses.is_empty(),
            "control-char address is filtered"
        );
        assert_eq!(plugin.messages().first().unwrap().id, Some(2));
    }
}
