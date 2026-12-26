//! Notifications plugin.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use async_trait::async_trait;
use handfast_desktop::Notification;
use handfast_proto::{types, DeviceId, Packet};
use handfast_runtime::{
    DeviceTelemetry, LogLevel, NotificationTelemetry, Plugin, PluginAction, PluginContext,
    PluginError, PluginEvent, PluginFactory, PluginMeta, PluginOutput,
};
use serde_json::{Map, Value};

use crate::helpers;
use crate::roster;

const MAX_ID_BYTES: usize = 256;
const MAX_TEXT_BYTES: usize = 4 * 1024;
const MAX_ACTIONS: usize = 8;
// Bound memory and disconnect work even if a paired peer sends unbounded ids.
const MAX_POSTED: usize = 256;

/// A parsed `kdeconnect.notification` body.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Incoming {
    Post {
        notification: Notification,
        dismissable: bool,
        actions: Vec<String>,
        silent: bool,
        only_once: bool,
    },
    Cancel(String),
}

fn warn(message: String) -> PluginOutput {
    PluginOutput::new().with_event(PluginEvent::Log {
        level: LogLevel::Warn,
        message,
    })
}

fn str_field<'a>(packet: &'a Packet, key: &str) -> &'a str {
    packet
        .body
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
}

fn validate_field(
    name: &str,
    value: &str,
    max: usize,
    allow_newline_and_tab: bool,
) -> Result<(), String> {
    if value.len() > max {
        return Err(format!("{name} is longer than {max} bytes"));
    }
    let rejected = value.chars().any(|character| {
        character.is_control() && !(allow_newline_and_tab && matches!(character, '\n' | '\t'))
    });
    if rejected {
        return Err(format!("{name} contains control characters"));
    }
    Ok(())
}

fn parse(packet: &Packet, device_id: &DeviceId) -> Result<Incoming, String> {
    let is_cancel = match packet.body.get("isCancel") {
        None => false,
        Some(Value::Bool(value)) => *value,
        Some(_) => return Err("isCancel is not a boolean".to_string()),
    };
    let id = packet
        .body
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or("missing id")?;
    validate_field("id", id, MAX_ID_BYTES, false)?;
    let id = format!("{device_id}|{id}");
    if is_cancel {
        return Ok(Incoming::Cancel(id));
    }
    let app_name = str_field(packet, "appName");
    let title = str_field(packet, "title");
    let mut text = str_field(packet, "text");
    if title.is_empty() && text.is_empty() {
        let ticker = str_field(packet, "ticker");
        if !ticker.is_empty() {
            validate_field("ticker", ticker, MAX_TEXT_BYTES, true)?;
            text = ticker;
        }
    }
    validate_field("appName", app_name, MAX_TEXT_BYTES, false)?;
    validate_field("title", title, MAX_TEXT_BYTES, true)?;
    validate_field("text", text, MAX_TEXT_BYTES, true)?;
    let reply_id = packet
        .body
        .get("requestReplyId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty());
    if let Some(reply_id) = reply_id {
        validate_field("requestReplyId", reply_id, MAX_ID_BYTES, false)?;
    }
    let mut notification =
        Notification::new(app_name.to_string(), title.to_string(), text.to_string());
    notification.id = Some(id);
    notification.reply_id = reply_id.map(ToString::to_string);
    let dismissable = packet
        .body
        .get("isClearable")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let silent = packet
        .body
        .get("silent")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let only_once = packet
        .body
        .get("onlyOnce")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut actions = Vec::new();
    if let Some(items) = packet.body.get("actions").and_then(Value::as_array) {
        for label in items.iter().filter_map(Value::as_str) {
            if !label.is_empty()
                && label.len() <= MAX_ID_BYTES
                && !label.chars().any(char::is_control)
                && !actions.iter().any(|existing: &String| existing == label)
            {
                actions.push(label.to_string());
                if actions.len() >= MAX_ACTIONS {
                    break;
                }
            }
        }
    }
    Ok(Incoming::Post {
        notification,
        dismissable,
        actions,
        silent,
        only_once,
    })
}

/// Largest action/reply id accepted, matching the inbound id cap.
const MAX_KEY_BYTES: usize = 256;

/// Split a Handfast notification id back into the peer's raw id.
///
/// Inbound ids are namespaced `{device_id}|{raw}` so two phones cannot collide
/// in the desktop notification daemon. An id without the prefix is passed
/// through, which keeps a locally generated id working.
fn raw_id(id: &str) -> &str {
    id.split_once('|').map_or(id, |(_, raw)| raw)
}

/// Shows inbound phone notifications and closes them on cancel or disconnect.
///
/// The control direction is the other half of the plugin: a notification on
/// this desktop can be dismissed, answered or acted on. Those packets are
/// queued and released on the next tick, because a plugin hook is the only
/// place the session sends from.
#[derive(Debug, Default)]
pub struct NotificationsPlugin {
    posted: HashSet<String>,
    mirrored: BTreeMap<String, NotificationTelemetry>,
    pending: Vec<Packet>,
}

/// Why a control action was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlError {
    /// The id or key is empty or too long.
    InvalidId,
    /// The message is empty or too long.
    InvalidMessage,
}

impl std::fmt::Display for ControlError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidId => formatter.write_str("notification id is empty or too long"),
            Self::InvalidMessage => {
                formatter.write_str("notification message is empty or too long")
            }
        }
    }
}

fn valid_key(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_KEY_BYTES
        && !value.chars().any(|character| character.is_control())
}

fn valid_reply_message(message: &str) -> bool {
    !message.is_empty()
        && message.len() <= MAX_TEXT_BYTES
        && !message
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t'))
}

fn valid_action_label(action: &str) -> bool {
    !action.is_empty() && action.len() <= MAX_ID_BYTES && !action.chars().any(char::is_control)
}

impl NotificationsPlugin {
    /// Create a notifications plugin.
    #[must_use]
    pub fn new() -> Self {
        Self {
            posted: HashSet::new(),
            mirrored: BTreeMap::new(),
            pending: Vec::new(),
        }
    }

    fn is_non_dismissable(&self, id: &str, raw: &str) -> bool {
        if let Some(item) = self.mirrored.get(id) {
            return !item.dismissable;
        }
        self.mirrored
            .values()
            .any(|item| (item.id == id || raw_id(&item.id) == raw) && !item.dismissable)
    }

    /// Queue a dismissal of one of the peer's notifications.
    ///
    /// # Errors
    ///
    /// Fails when the id is unusable.
    pub fn dismiss(&mut self, id: &str) -> Result<(), ControlError> {
        if !valid_key(id) {
            return Err(ControlError::InvalidId);
        }
        let raw = raw_id(id);
        if self.is_non_dismissable(id, raw) {
            return Err(ControlError::InvalidId);
        }
        self.pending.push(
            helpers::packet_str(types::NOTIFICATION_REQUEST, "cancel", raw.to_string())
                .map_err(|_| ControlError::InvalidId)?,
        );
        Ok(())
    }

    /// Queue a request for the peer's list of active notifications.
    ///
    /// # Errors
    ///
    /// Fails only if the packet cannot be built, which cannot happen for a
    /// constant type and an object body.
    pub fn request_active(&mut self) -> Result<(), ControlError> {
        self.pending.push(
            helpers::packet_bool(types::NOTIFICATION_REQUEST, "request", true)
                .map_err(|_| ControlError::InvalidId)?,
        );
        Ok(())
    }

    /// Queue a reply to a notification that asked for one.
    ///
    /// # Errors
    ///
    /// Fails when the reply id or the message is unusable.
    pub fn reply(&mut self, request_reply_id: &str, message: &str) -> Result<(), ControlError> {
        if !valid_key(request_reply_id) {
            return Err(ControlError::InvalidId);
        }
        if !valid_reply_message(message) {
            return Err(ControlError::InvalidMessage);
        }
        let mut body = Map::with_capacity(2);
        body.insert(
            "requestReplyId".to_string(),
            Value::String(raw_id(request_reply_id).to_string()),
        );
        body.insert("message".to_string(), Value::String(message.to_string()));
        self.pending.push(
            helpers::packet_from_map(types::NOTIFICATION_REPLY, body)
                .map_err(|_| ControlError::InvalidMessage)?,
        );
        Ok(())
    }

    /// Queue an action on a notification.
    ///
    /// # Errors
    ///
    /// Fails when the key or the action label is unusable.
    pub fn action(&mut self, key: &str, action: &str) -> Result<(), ControlError> {
        if !valid_key(key) {
            return Err(ControlError::InvalidId);
        }
        if !valid_action_label(action) {
            return Err(ControlError::InvalidMessage);
        }
        let mut body = Map::with_capacity(2);
        body.insert("key".to_string(), Value::String(raw_id(key).to_string()));
        body.insert("action".to_string(), Value::String(action.to_string()));
        self.pending.push(
            helpers::packet_from_map(types::NOTIFICATION_ACTION, body)
                .map_err(|_| ControlError::InvalidMessage)?,
        );
        Ok(())
    }

    fn handle_tick(&mut self) -> PluginOutput {
        if self.pending.is_empty() {
            return PluginOutput::new();
        }
        let mut output = PluginOutput::new();
        output.packets = std::mem::take(&mut self.pending);
        output
    }

    fn handle_action(&mut self, action: &PluginAction) -> Result<PluginOutput, PluginError> {
        match action {
            PluginAction::NotificationDismiss { id } => {
                if !valid_key(id) {
                    return Err(PluginError::InvalidAction(
                        ControlError::InvalidId.to_string(),
                    ));
                }
                let raw = raw_id(id).to_string();
                if self.is_non_dismissable(id, &raw) {
                    return Err(PluginError::InvalidAction(
                        "notification is not dismissable".to_string(),
                    ));
                }
                if self.mirrored.remove(id).is_none() {
                    self.mirrored
                        .retain(|key, _| key != id && raw_id(key) != raw);
                }
                let packet = helpers::packet_str(types::NOTIFICATION_REQUEST, "cancel", raw)?;
                Ok(PluginOutput::new().with_packet(packet))
            }
            PluginAction::NotificationReply {
                request_reply_id,
                message,
            } => {
                if !valid_key(request_reply_id) {
                    return Err(PluginError::InvalidAction(
                        ControlError::InvalidId.to_string(),
                    ));
                }
                if !valid_reply_message(message) {
                    return Err(PluginError::InvalidAction(
                        ControlError::InvalidMessage.to_string(),
                    ));
                }
                let mut body = Map::with_capacity(2);
                body.insert(
                    "requestReplyId".to_string(),
                    Value::String(raw_id(request_reply_id).to_string()),
                );
                body.insert("message".to_string(), Value::String(message.clone()));
                let packet = helpers::packet_from_map(types::NOTIFICATION_REPLY, body)?;
                Ok(PluginOutput::new().with_packet(packet))
            }
            PluginAction::NotificationAction { key, action } => {
                if !valid_key(key) {
                    return Err(PluginError::InvalidAction(
                        ControlError::InvalidId.to_string(),
                    ));
                }
                if !valid_action_label(action) {
                    return Err(PluginError::InvalidAction(
                        ControlError::InvalidMessage.to_string(),
                    ));
                }
                let mut body = Map::with_capacity(2);
                body.insert("key".to_string(), Value::String(raw_id(key).to_string()));
                body.insert("action".to_string(), Value::String(action.clone()));
                let packet = helpers::packet_from_map(types::NOTIFICATION_ACTION, body)?;
                Ok(PluginOutput::new().with_packet(packet))
            }
            PluginAction::NotificationRequestActive => {
                let packet = helpers::packet_bool(types::NOTIFICATION_REQUEST, "request", true)?;
                Ok(PluginOutput::new().with_packet(packet))
            }
            _ => Err(PluginError::UnsupportedAction(self.meta().name)),
        }
    }

    /// How many control packets are waiting for the next tick.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// The queued control packets, for inspection in tests.
    #[must_use]
    pub fn pending_packets(&self) -> &[Packet] {
        &self.pending
    }

    async fn apply(
        &mut self,
        ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Result<PluginOutput, PluginError> {
        let incoming = match parse(packet, &ctx.device.id) {
            Ok(incoming) => incoming,
            Err(reason) => {
                return Ok(warn(format!("discarding malformed notification: {reason}")));
            }
        };
        let notifier = ctx
            .desktop
            .notifier
            .as_ref()
            .ok_or(PluginError::UnsupportedDesktop("notifications"))?;
        let mut accepted_replies: Vec<String> = Vec::new();
        match incoming {
            Incoming::Post {
                notification,
                dismissable,
                actions,
                silent,
                only_once,
            } => {
                let already_known = notification
                    .id
                    .as_ref()
                    .is_some_and(|id| self.mirrored.contains_key(id) || self.posted.contains(id));
                if !already_known && self.mirrored.len().max(self.posted.len()) >= MAX_POSTED {
                    return Ok(warn(format!("notification limit of {MAX_POSTED} reached")));
                }
                let suppress_popup = silent
                    || (only_once
                        && notification
                            .id
                            .as_ref()
                            .is_some_and(|id| self.posted.contains(id)));
                if !suppress_popup {
                    if let Err(error) = notifier.notify(&notification).await {
                        return Ok(warn(format!("notification display failed: {error}")));
                    }
                    if let Some(id) = notification.id.as_ref() {
                        self.posted.insert(id.clone());
                    }
                }
                if let Some(id) = notification.id.clone() {
                    self.mirrored.insert(
                        id.clone(),
                        NotificationTelemetry {
                            id,
                            app_name: notification.app_name,
                            title: notification.title,
                            text: notification.text,
                            dismissable,
                            reply_id: notification.reply_id.clone(),
                            actions,
                            silent,
                        },
                    );
                }
                if notification.reply_id.is_some() {
                    // The notifier shows a reply prompt for this notification;
                    // the plugin answers it through [`Self::reply`].
                    accepted_replies.push(notification.id.unwrap_or_default());
                }
            }
            Incoming::Cancel(id) => {
                self.mirrored.remove(&id);
                if let Err(error) = notifier.close(&id).await {
                    self.posted.remove(&id);
                    return Ok(warn(format!("notification close failed: {error}")));
                }
                self.posted.remove(&id);
            }
        }
        let mut output = PluginOutput::new();
        for id in accepted_replies {
            output = output.with_event(PluginEvent::Log {
                level: LogLevel::Info,
                message: format!("notification {id} accepts a reply"),
            });
        }
        Ok(output)
    }
}

#[async_trait]
impl Plugin for NotificationsPlugin {
    fn meta(&self) -> &'static PluginMeta {
        &roster::NOTIFICATIONS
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
        Some(Ok(self.handle_tick()))
    }

    async fn on_tick(&mut self, _ctx: &mut PluginContext<'_>) -> Result<PluginOutput, PluginError> {
        Ok(self.handle_tick())
    }

    fn try_on_packet(
        &mut self,
        _ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Option<Result<PluginOutput, PluginError>> {
        if packet.ptype == types::NOTIFICATION {
            None
        } else {
            Some(Ok(PluginOutput::new()))
        }
    }

    async fn on_packet(
        &mut self,
        ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Result<PluginOutput, PluginError> {
        match packet.ptype.as_str() {
            types::NOTIFICATION => self.apply(ctx, packet).await,
            // These travel from the desktop to the phone; a peer sending them
            // is confused rather than hostile, so note it at debug level.
            types::NOTIFICATION_REQUEST
            | types::NOTIFICATION_ACTION
            | types::NOTIFICATION_REPLY => Ok(PluginOutput::new()),
            _ => Ok(PluginOutput::new()),
        }
    }

    async fn on_disconnect(
        &mut self,
        ctx: &mut PluginContext<'_>,
    ) -> Result<PluginOutput, PluginError> {
        self.mirrored.clear();
        self.pending.clear();
        let posted = std::mem::take(&mut self.posted);
        if posted.is_empty() {
            return Ok(PluginOutput::new());
        }
        let Some(notifier) = ctx.desktop.notifier.as_ref() else {
            return Ok(warn("notification adapter unavailable".to_string()));
        };
        let mut output = PluginOutput::new();
        for id in posted {
            if let Err(error) = notifier.close(&id).await {
                output = output.with_event(PluginEvent::Log {
                    level: LogLevel::Warn,
                    message: format!("failed to close notification: {error}"),
                });
            }
        }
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

    fn telemetry(&self, telemetry: &mut DeviceTelemetry) {
        telemetry.notifications = self.mirrored.values().cloned().collect();
    }
}

/// Builds notifications plugin instances.
#[derive(Debug, Clone, Copy, Default)]
pub struct NotificationsFactory;

impl PluginFactory for NotificationsFactory {
    fn meta(&self) -> &'static PluginMeta {
        &roster::NOTIFICATIONS
    }

    fn create(&self) -> Box<dyn Plugin> {
        Box::new(NotificationsPlugin::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handfast_desktop::MockDesktop;
    use handfast_proto::{DeviceId, DeviceName, DeviceType};
    use handfast_runtime::{Device, PluginConfig};
    use serde_json::json;

    const RAW_ID: &str = "0|com.example|1|null|1000";

    fn device() -> Device {
        Device::new(
            DeviceId::generate(),
            DeviceName::new("Test"),
            DeviceType::Phone,
        )
    }

    async fn dispatch(
        plugin: &mut NotificationsPlugin,
        device: &Device,
        mock: &MockDesktop,
        packet: &Packet,
    ) -> PluginOutput {
        let desktop = mock.desktop();
        let mut ctx = PluginContext {
            device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        plugin.on_packet(&mut ctx, packet).await.unwrap()
    }

    fn post_with(id: &str) -> Packet {
        Packet::from_body(
            types::NOTIFICATION,
            &json!({
                "id": id,
                "appName": "Messages",
                "title": "Ada",
                "text": "See you at six",
            }),
        )
        .unwrap()
    }

    fn post() -> Packet {
        post_with(RAW_ID)
    }

    fn cancel(id: &str) -> Packet {
        Packet::from_body(types::NOTIFICATION, &json!({"isCancel": true, "id": id})).unwrap()
    }

    fn namespaced(device: &Device, raw_id: &str) -> String {
        format!("{}|{raw_id}", device.id)
    }

    #[tokio::test]
    async fn new_notification_reaches_the_notifier() {
        let mock = MockDesktop::new();
        let device = device();
        let output = dispatch(&mut NotificationsPlugin::new(), &device, &mock, &post()).await;
        let mut expected = Notification::new("Messages", "Ada", "See you at six");
        expected.id = Some(namespaced(&device, RAW_ID));
        assert_eq!(mock.notifications(), vec![expected]);
        assert!(output.events.is_empty());
    }

    #[tokio::test]
    async fn cancel_closes_the_notification() {
        let mock = MockDesktop::new();
        let device = device();
        let mut plugin = NotificationsPlugin::new();
        dispatch(&mut plugin, &device, &mock, &post()).await;
        assert_eq!(mock.notifications().len(), 1);

        dispatch(&mut plugin, &device, &mock, &cancel(RAW_ID)).await;
        assert!(mock.notifications().is_empty());
    }

    #[tokio::test]
    async fn control_packets_from_the_peer_are_ignored() {
        let mock = MockDesktop::new();
        let device = device();
        let mut plugin = NotificationsPlugin::new();
        let packets = [
            Packet::from_body(types::NOTIFICATION_REQUEST, &json!({"request": true})).unwrap(),
            Packet::from_body(
                types::NOTIFICATION_ACTION,
                &json!({"key": RAW_ID, "action": "Reply"}),
            )
            .unwrap(),
            Packet::from_body(
                types::NOTIFICATION_REPLY,
                &json!({"requestReplyId": "reply-1", "message": "On my way"}),
            )
            .unwrap(),
        ];
        for packet in packets {
            let output = dispatch(&mut plugin, &device, &mock, &packet).await;
            assert!(
                output.events.is_empty(),
                "a control packet from the peer is not an event"
            );
            assert!(output.packets.is_empty());
        }
        assert!(mock.notifications().is_empty());
    }

    #[tokio::test]
    async fn notification_tracking_is_bounded_and_cancel_frees_capacity() {
        let mock = MockDesktop::new();
        let device = device();
        let mut plugin = NotificationsPlugin::new();
        for index in 0..MAX_POSTED {
            dispatch(
                &mut plugin,
                &device,
                &mock,
                &post_with(&format!("id-{index}")),
            )
            .await;
        }
        // Repeated updates to an existing notification do not consume slots.
        dispatch(&mut plugin, &device, &mock, &post_with("id-0")).await;
        assert_eq!(plugin.posted.len(), MAX_POSTED);
        let output = dispatch(&mut plugin, &device, &mock, &post_with("overflow")).await;
        assert!(matches!(
            output.events.as_slice(),
            [PluginEvent::Log {
                level: LogLevel::Warn,
                ..
            }]
        ));
        assert_eq!(plugin.posted.len(), MAX_POSTED);
        dispatch(&mut plugin, &device, &mock, &cancel("id-0")).await;
        assert_eq!(plugin.posted.len(), MAX_POSTED - 1);
        dispatch(&mut plugin, &device, &mock, &post_with("overflow")).await;
        assert_eq!(plugin.posted.len(), MAX_POSTED);
        assert!(plugin.posted.contains(&namespaced(&device, "overflow")));
    }

    #[test]
    fn a_dismissal_targets_the_raw_id() {
        let mut plugin = NotificationsPlugin::new();
        plugin.dismiss("device|0|com.example|1|null|1000").unwrap();
        let packet = &plugin.pending_packets()[0];
        assert_eq!(packet.ptype, types::NOTIFICATION_REQUEST);
        assert_eq!(packet.body["cancel"], json!("0|com.example|1|null|1000"));
    }

    #[test]
    fn a_reply_targets_the_raw_reply_id() {
        let mut plugin = NotificationsPlugin::new();
        plugin.reply("device|reply-7", "on my way").unwrap();
        let packet = &plugin.pending_packets()[0];
        assert_eq!(packet.ptype, types::NOTIFICATION_REPLY);
        assert_eq!(packet.body["requestReplyId"], json!("reply-7"));
        assert_eq!(packet.body["message"], json!("on my way"));
    }

    #[test]
    fn an_action_carries_the_key_and_label() {
        let mut plugin = NotificationsPlugin::new();
        plugin.action("device|key-1", "Mark as read").unwrap();
        let packet = &plugin.pending_packets()[0];
        assert_eq!(packet.ptype, types::NOTIFICATION_ACTION);
        assert_eq!(packet.body["key"], json!("key-1"));
        assert_eq!(packet.body["action"], json!("Mark as read"));
    }

    #[test]
    fn an_empty_control_field_is_rejected() {
        let mut plugin = NotificationsPlugin::new();
        assert_eq!(plugin.dismiss(""), Err(ControlError::InvalidId));
        assert_eq!(plugin.reply("id", ""), Err(ControlError::InvalidMessage));
        assert_eq!(plugin.action("id", ""), Err(ControlError::InvalidMessage));
        assert_eq!(plugin.pending(), 0, "nothing was queued");
    }

    #[tokio::test]
    async fn queued_controls_are_released_on_the_next_tick() {
        let mock = MockDesktop::new();
        let device = device();
        let desktop = mock.desktop();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = NotificationsPlugin::new();
        plugin.request_active().unwrap();
        plugin.dismiss("device|id").unwrap();
        assert_eq!(plugin.pending(), 2);
        let output = plugin.on_tick(&mut ctx).await.unwrap();
        assert_eq!(output.packets.len(), 2);
        assert_eq!(plugin.pending(), 0);
        let again = plugin.on_tick(&mut ctx).await.unwrap();
        assert!(again.packets.is_empty());
    }

    #[tokio::test]
    async fn on_action_emits_notification_controls_immediately() {
        let mock = MockDesktop::new();
        let device = device();
        let desktop = mock.desktop();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = NotificationsPlugin::new();

        let active = plugin
            .on_action(&mut ctx, &PluginAction::NotificationRequestActive)
            .await
            .unwrap();
        assert_eq!(active.packets[0].ptype, types::NOTIFICATION_REQUEST);
        assert_eq!(active.packets[0].body["request"], json!(true));

        let dismiss = plugin
            .on_action(
                &mut ctx,
                &PluginAction::NotificationDismiss {
                    id: "dev|raw-1".to_string(),
                },
            )
            .await
            .unwrap();
        assert_eq!(dismiss.packets[0].body["cancel"], json!("raw-1"));

        let reply = plugin
            .on_action(
                &mut ctx,
                &PluginAction::NotificationReply {
                    request_reply_id: "dev|rep-1".to_string(),
                    message: "ok".to_string(),
                },
            )
            .await
            .unwrap();
        assert_eq!(reply.packets[0].ptype, types::NOTIFICATION_REPLY);
        assert_eq!(reply.packets[0].body["requestReplyId"], json!("rep-1"));

        let act = plugin
            .on_action(
                &mut ctx,
                &PluginAction::NotificationAction {
                    key: "dev|key-1".to_string(),
                    action: "Open".to_string(),
                },
            )
            .await
            .unwrap();
        assert_eq!(act.packets[0].ptype, types::NOTIFICATION_ACTION);
        assert_eq!(act.packets[0].body["key"], json!("key-1"));
    }

    #[tokio::test]
    async fn silent_only_once_ticker_dedup_actions_and_non_dismissable_guard_work() {
        let mock = MockDesktop::new();
        let device = device();
        let desktop = mock.desktop();
        let mut plugin = NotificationsPlugin::new();

        // 1. `silent: true` + `ticker` fallback + duplicate actions: mirrors into telemetry without popping toast!
        let silent_pkt = Packet::from_body(
            types::NOTIFICATION,
            &json!({
                "id": "silent-1",
                "appName": "Clock",
                "ticker": "Alarm set for 07:00",
                "silent": true,
                "isClearable": false,
                "actions": ["Snooze", "Snooze", "Dismiss\0Bad", "Stop"],
            }),
        )
        .unwrap();
        dispatch(&mut plugin, &device, &mock, &silent_pkt).await;
        assert!(
            mock.notifications().is_empty(),
            "silent notification must not trigger desktop toast popup"
        );
        let mut telem = DeviceTelemetry::default();
        plugin.telemetry(&mut telem);
        assert_eq!(telem.notifications.len(), 1);
        assert_eq!(telem.notifications[0].text, "Alarm set for 07:00");
        assert_eq!(telem.notifications[0].actions, vec!["Snooze", "Stop"]);
        assert!(!telem.notifications[0].dismissable);

        // Non-dismissable (`isClearable: false`) notification refuses dismiss.
        assert!(plugin.dismiss("silent-1").is_err());
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        assert!(plugin
            .on_action(
                &mut ctx,
                &PluginAction::NotificationDismiss {
                    id: "silent-1".to_string(),
                },
            )
            .await
            .is_err());

        // 2. `onlyOnce: true` shows desktop popup once and updates telemetry silently on repeat.
        let once_pkt = Packet::from_body(
            types::NOTIFICATION,
            &json!({
                "id": "dl-1",
                "appName": "Browser",
                "title": "Downloading",
                "text": "10%",
                "onlyOnce": true,
            }),
        )
        .unwrap();
        let once_update = Packet::from_body(
            types::NOTIFICATION,
            &json!({
                "id": "dl-1",
                "appName": "Browser",
                "title": "Downloading",
                "text": "80%",
                "onlyOnce": true,
            }),
        )
        .unwrap();
        dispatch(&mut plugin, &device, &mock, &once_pkt).await;
        assert_eq!(mock.notifications().len(), 1);
        dispatch(&mut plugin, &device, &mock, &once_update).await;
        assert_eq!(
            mock.notifications().len(),
            1,
            "onlyOnce update must not pop a second toast"
        );

        // 3. Control characters in reply message (`\0`) and action label are rejected.
        assert!(plugin.reply("rep-1", "bad\0msg").is_err());
        assert!(plugin.action("dl-1", "Open\nInjected").is_err());
    }
}
