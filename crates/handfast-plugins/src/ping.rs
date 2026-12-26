//! Ping plugin.

use async_trait::async_trait;
use handfast_desktop::Notification;
use handfast_proto::{types, Packet};
use handfast_runtime::{
    LogLevel, Plugin, PluginAction, PluginContext, PluginError, PluginEvent, PluginFactory,
    PluginMeta, PluginOutput,
};
use serde_json::Value;

use crate::helpers;
use crate::roster;

/// Emits a typed event for every inbound ping.
#[derive(Debug, Default)]
pub struct PingPlugin;

impl PingPlugin {
    /// Create a ping plugin.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }

    fn handle_action(&self, action: &PluginAction) -> Result<PluginOutput, PluginError> {
        match action {
            PluginAction::Ping { message } => {
                let packet = helpers::packet_str_opt(types::PING, "message", message.as_deref())?;
                Ok(PluginOutput::new().with_packet(packet))
            }
            _ => Err(PluginError::UnsupportedAction(self.meta().name)),
        }
    }
}

#[async_trait]
impl Plugin for PingPlugin {
    fn meta(&self) -> &'static PluginMeta {
        &roster::PING
    }

    fn has_tick_work(&self) -> bool {
        false
    }

    fn has_telemetry(&self) -> bool {
        false
    }

    fn try_on_packet(
        &mut self,
        ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Option<Result<PluginOutput, PluginError>> {
        if packet.ptype != types::PING {
            return Some(Ok(PluginOutput::new()));
        }
        if ctx.desktop.notifier.is_none() {
            let message = packet
                .body
                .get("message")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            return Some(Ok(
                PluginOutput::new().with_event(PluginEvent::Ping { message })
            ));
        }
        None
    }

    async fn on_packet(
        &mut self,
        ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Result<PluginOutput, PluginError> {
        if packet.ptype != types::PING {
            return Ok(PluginOutput::new());
        }
        let message = packet
            .body
            .get("message")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let mut output = PluginOutput::new();
        if let Some(notifier) = ctx.desktop.notifier.as_ref() {
            let body = message
                .as_deref()
                .filter(|text| !text.is_empty())
                .unwrap_or("Ping!");
            let notification = Notification::new("Handfast", ctx.device.name.as_str(), body);
            if let Err(error) = notifier.notify(&notification).await {
                output.events.push(PluginEvent::Log {
                    level: LogLevel::Warn,
                    message: format!("ping notification failed: {error}"),
                });
            }
        }
        output.events.push(PluginEvent::Ping { message });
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

/// Builds ping plugin instances.
#[derive(Debug, Clone, Copy, Default)]
pub struct PingFactory;

impl PluginFactory for PingFactory {
    fn meta(&self) -> &'static PluginMeta {
        &roster::PING
    }

    fn create(&self) -> Box<dyn Plugin> {
        Box::new(PingPlugin::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handfast_desktop::MockDesktop;
    use handfast_proto::{DeviceId, DeviceName, DeviceType};
    use handfast_runtime::{Device, PluginConfig};
    use serde_json::json;

    fn context<'a>(
        desktop: &'a handfast_desktop::Desktop,
        device: &'a Device,
    ) -> PluginContext<'a> {
        PluginContext {
            device,
            desktop,
            config: PluginConfig::empty(),
        }
    }

    fn device() -> Device {
        Device::new(
            DeviceId::generate(),
            DeviceName::new("Test"),
            DeviceType::Desktop,
        )
    }

    #[tokio::test]
    async fn ping_emits_event() {
        let mock = MockDesktop::new();
        let device = device();
        let desktop = mock.desktop();
        let mut ctx = context(&desktop, &device);
        let packet = Packet::from_body(types::PING, &json!({"message": "hello"})).unwrap();
        let output = PingPlugin::new()
            .on_packet(&mut ctx, &packet)
            .await
            .unwrap();
        assert_eq!(
            output.events,
            vec![PluginEvent::Ping {
                message: Some("hello".to_string())
            }]
        );
        let notifications = mock.notifications();
        assert_eq!(notifications.len(), 1);
        assert_eq!(notifications[0].title, "Test");
        assert_eq!(notifications[0].text, "hello");
    }

    #[tokio::test]
    async fn ping_without_message_is_valid() {
        let desktop = MockDesktop::new();
        let device = device();
        let desktop = desktop.desktop();
        let mut ctx = context(&desktop, &device);
        let packet = Packet::empty(types::PING).unwrap();
        let output = PingPlugin::new()
            .on_packet(&mut ctx, &packet)
            .await
            .unwrap();
        assert_eq!(output.events, vec![PluginEvent::Ping { message: None }]);
    }

    #[tokio::test]
    async fn foreign_packets_are_ignored() {
        let desktop = MockDesktop::new();
        let device = device();
        let desktop = desktop.desktop();
        let mut ctx = context(&desktop, &device);
        let packet = Packet::empty(types::BATTERY).unwrap();
        let output = PingPlugin::new()
            .on_packet(&mut ctx, &packet)
            .await
            .unwrap();
        assert!(output.packets.is_empty());
        assert!(output.events.is_empty());
    }

    #[tokio::test]
    async fn outbound_ping_action_emits_packet() {
        let desktop = MockDesktop::new().desktop();
        let device = device();
        let mut ctx = context(&desktop, &device);
        let mut plugin = PingPlugin::new();

        let with_msg = plugin
            .on_action(
                &mut ctx,
                &PluginAction::Ping {
                    message: Some("hi".to_string()),
                },
            )
            .await
            .unwrap();
        assert_eq!(with_msg.packets.len(), 1);
        assert_eq!(with_msg.packets[0].ptype, types::PING);
        assert_eq!(with_msg.packets[0].body["message"], json!("hi"));

        let empty = plugin
            .on_action(&mut ctx, &PluginAction::Ping { message: None })
            .await
            .unwrap();
        assert_eq!(empty.packets.len(), 1);
        assert!(empty.packets[0].body.is_empty());
    }
}
