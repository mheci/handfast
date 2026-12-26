//! Report this host's calls to the paired phone.
//!
//! On a mobile build this is the important direction: the phone's own telephony
//! plugin is what rings the desktop. Here the host is a desktop, so the flow is
//! reversed — a desktop with a modem forwards its calls to the phone, and the
//! phone can mute the ringtone.
//!
//! Two packet families, matching upstream:
//!
//! - `kdeconnect.telephony` out, with `event` (`ringing`, `talking`,
//!   `missedCall`, `sms`), `phoneNumber`, `contactName` and `isCancel`.
//! - `kdeconnect.telephony.request_mute` in, which silences the current call.
//!
//! The mute request needs a [`handfast_desktop::Telephony`] adapter method that
//! a poll-only backend cannot provide, so muting is reported as unsupported
//! rather than silently ignored. That is honest: the phone's UI shows a mute
//! button, and a button that does nothing is worse than one that says why.

use async_trait::async_trait;
use handfast_proto::{types, Packet};
use handfast_runtime::{
    LogLevel, Plugin, PluginContext, PluginError, PluginEvent, PluginFactory, PluginMeta,
    PluginOutput,
};
use serde_json::{Map, Value};

use crate::helpers;
use crate::roster;

/// Longest accepted phone number, in bytes.
const MAX_NUMBER_BYTES: usize = 64;

/// Longest accepted contact name, in bytes.
const MAX_NAME_BYTES: usize = 256;

/// One event to send to the phone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MmTelephonyEvent {
    /// Wire event name: `ringing`, `talking`, `missedCall` or `sms`.
    pub event: String,
    /// Caller identifier.
    pub phone_number: Option<String>,
    /// Resolved contact name.
    pub contact_name: Option<String>,
    /// Whether this cancels the previously reported event.
    pub is_cancel: bool,
}

/// Wire event names Handfast will forward.
const EVENTS: [&str; 4] = ["ringing", "talking", "missedCall", "sms"];

impl MmTelephonyEvent {
    /// Validate the event and that its fields fit the wire limits.
    ///
    /// # Errors
    ///
    /// Fails for an unknown event name or an oversized field.
    pub fn validate(&self) -> Result<(), &'static str> {
        if !EVENTS.contains(&self.event.as_str()) {
            return Err("unknown telephony event");
        }
        if self
            .phone_number
            .as_ref()
            .is_some_and(|number| number.len() > MAX_NUMBER_BYTES)
        {
            return Err("phone number is too long");
        }
        if self
            .contact_name
            .as_ref()
            .is_some_and(|name| name.len() > MAX_NAME_BYTES)
        {
            return Err("contact name is too long");
        }
        Ok(())
    }

    fn to_map(&self) -> Map<String, Value> {
        let mut body = Map::with_capacity(4);
        body.insert("event".to_string(), Value::String(self.event.clone()));
        if let Some(number) = &self.phone_number {
            body.insert("phoneNumber".to_string(), Value::String(number.clone()));
        }
        if let Some(name) = &self.contact_name {
            body.insert("contactName".to_string(), Value::String(name.clone()));
        }
        if self.is_cancel {
            body.insert("isCancel".to_string(), Value::Bool(true));
        }
        body
    }
}

/// Forwards host telephony events to the phone.
#[derive(Debug, Default)]
pub struct MmTelephonyPlugin {
    /// Events queued for the next tick.
    pending: Vec<MmTelephonyEvent>,
    /// Whether the mute button should be offered.
    mute_available: bool,
    /// Telephony adapter is present.
    available: bool,
    /// Latched when the host lacks a desktop telephony adapter so idle ticks stop.
    adapter_missing: bool,
}

impl MmTelephonyPlugin {
    /// Create a telephony plugin.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            pending: Vec::new(),
            mute_available: false,
            available: false,
            adapter_missing: false,
        }
    }

    /// Queue an event for the peer.
    ///
    /// # Errors
    ///
    /// Fails when the event is not one of the four wire events, or a field is
    /// oversized.
    pub fn report(&mut self, event: MmTelephonyEvent) -> Result<(), &'static str> {
        event.validate()?;
        self.pending.push(event);
        Ok(())
    }

    /// Number of queued events.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Events queued so far, for a desktop UI.
    #[must_use]
    pub fn events(&self) -> &[MmTelephonyEvent] {
        &self.pending
    }

    fn drain_pending(&mut self, mut output: PluginOutput) -> Result<PluginOutput, PluginError> {
        for event in std::mem::take(&mut self.pending) {
            output =
                output.with_packet(helpers::packet_from_map(types::TELEPHONY, event.to_map())?);
        }
        Ok(output)
    }

    fn handle_packet(&self, packet: &Packet) -> PluginOutput {
        match packet.ptype.as_str() {
            // The phone asks us to silence the ringer.
            types::TELEPHONY_REQUEST_MUTE => PluginOutput::new().with_event(PluginEvent::Log {
                level: LogLevel::Warn,
                message: if self.mute_available {
                    "peer asked to mute the call; this backend cannot mute".to_string()
                } else {
                    "peer asked to mute the call but no telephony backend is active".to_string()
                },
            }),
            // The phone reports its own call state. Handfast is the desktop
            // side, so this is informational only.
            types::TELEPHONY => PluginOutput::new().with_event(PluginEvent::Log {
                level: LogLevel::Info,
                message: format!(
                    "peer telephony event: {}",
                    packet
                        .body
                        .get("event")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown")
                ),
            }),
            _ => PluginOutput::new(),
        }
    }
}

#[async_trait]
impl Plugin for MmTelephonyPlugin {
    fn meta(&self) -> &'static PluginMeta {
        &roster::MMTELEPHONY
    }

    async fn on_connect(
        &mut self,
        ctx: &mut PluginContext<'_>,
    ) -> Result<PluginOutput, PluginError> {
        if ctx.desktop.telephony.is_none() {
            self.adapter_missing = true;
            self.available = false;
        } else {
            self.adapter_missing = false;
            self.available = true;
        }
        Ok(PluginOutput::new())
    }

    fn has_tick_work(&self) -> bool {
        !self.pending.is_empty() || !self.adapter_missing
    }

    fn next_tick_interval(&self) -> Option<std::time::Duration> {
        if !self.pending.is_empty() {
            Some(std::time::Duration::ZERO)
        } else if self.adapter_missing {
            None
        } else {
            Some(std::time::Duration::from_secs(2))
        }
    }

    fn has_telemetry(&self) -> bool {
        false
    }

    fn try_on_tick(
        &mut self,
        ctx: &mut PluginContext<'_>,
    ) -> Option<Result<PluginOutput, PluginError>> {
        let Some(telephony) = ctx.desktop.telephony.as_ref() else {
            self.adapter_missing = true;
            self.available = false;
            return Some(self.drain_pending(PluginOutput::new()));
        };
        let events = match telephony.try_poll()? {
            Ok(events) => events,
            Err(error) => {
                let output = PluginOutput::new().with_event(PluginEvent::Log {
                    level: LogLevel::Warn,
                    message: format!("telephony poll failed: {error}"),
                });
                return Some(self.drain_pending(output));
            }
        };
        self.available = true;
        self.adapter_missing = false;
        for event in events {
            let reported = MmTelephonyEvent {
                event: event.event,
                phone_number: event.phone_number,
                contact_name: event.contact_name,
                is_cancel: event.is_cancel,
            };
            if reported.validate().is_ok() {
                self.pending.push(reported);
            }
        }
        Some(self.drain_pending(PluginOutput::new()))
    }

    async fn on_tick(&mut self, ctx: &mut PluginContext<'_>) -> Result<PluginOutput, PluginError> {
        let mut output = PluginOutput::new();

        // Pull anything the host modem reported since the last tick. A host
        // without a modem simply never has events, which is why the plugin is
        // requirement-gated rather than erroring here.
        if let Some(telephony) = &ctx.desktop.telephony {
            self.available = true;
            self.adapter_missing = false;
            match telephony.poll().await {
                Ok(events) => {
                    for event in events {
                        let reported = MmTelephonyEvent {
                            event: event.event,
                            phone_number: event.phone_number,
                            contact_name: event.contact_name,
                            is_cancel: event.is_cancel,
                        };
                        // A backend is not trusted to produce a valid event;
                        // drop the bad ones rather than failing the tick.
                        if reported.validate().is_ok() {
                            self.pending.push(reported);
                        }
                    }
                }
                Err(error) => {
                    output = output.with_event(PluginEvent::Log {
                        level: LogLevel::Warn,
                        message: format!("telephony poll failed: {error}"),
                    });
                }
            }
        } else {
            self.adapter_missing = true;
            self.available = false;
        }

        self.drain_pending(output)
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

/// Builds [`MmTelephonyPlugin`] instances.
#[derive(Debug, Clone, Copy, Default)]
pub struct MmTelephonyFactory;

impl PluginFactory for MmTelephonyFactory {
    fn meta(&self) -> &'static PluginMeta {
        &roster::MMTELEPHONY
    }

    fn create(&self) -> Box<dyn Plugin> {
        Box::new(MmTelephonyPlugin::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handfast_desktop::{CallEvent, MockDesktop};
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

    fn ringing() -> MmTelephonyEvent {
        MmTelephonyEvent {
            event: "ringing".to_string(),
            phone_number: Some("5551234".to_string()),
            contact_name: Some("Alice".to_string()),
            is_cancel: false,
        }
    }

    async fn tick(
        plugin: &mut MmTelephonyPlugin,
        desktop: &handfast_desktop::Desktop,
    ) -> PluginOutput {
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop,
            config: PluginConfig::empty(),
        };
        plugin.on_tick(&mut ctx).await.unwrap()
    }

    #[test]
    fn the_roster_entry_matches_upstream() {
        assert_eq!(roster::MMTELEPHONY.status, PluginStatus::Implemented);
        assert_eq!(
            roster::MMTELEPHONY.incoming,
            &[types::TELEPHONY_REQUEST_MUTE]
        );
        assert_eq!(roster::MMTELEPHONY.outgoing, &[types::TELEPHONY]);
    }

    #[tokio::test]
    async fn a_queued_event_is_sent_with_the_upstream_fields() {
        let mock = MockDesktop::new();
        let mut plugin = MmTelephonyPlugin::new();
        plugin.report(ringing()).unwrap();

        let output = tick(&mut plugin, &mock.desktop()).await;
        assert_eq!(output.packets.len(), 1);
        let body = &output.packets[0].body;
        assert_eq!(output.packets[0].ptype, types::TELEPHONY);
        assert_eq!(body.get("event"), Some(&json!("ringing")));
        assert_eq!(body.get("phoneNumber"), Some(&json!("5551234")));
        assert_eq!(body.get("contactName"), Some(&json!("Alice")));
        // Upstream omits isCancel when it is false.
        assert!(!body.contains_key("isCancel"));
    }

    #[tokio::test]
    async fn a_backend_event_is_forwarded() {
        let mock = MockDesktop::new();
        mock.push_call(CallEvent {
            event: "talking".to_string(),
            phone_number: Some("5559999".to_string()),
            contact_name: None,
            is_cancel: false,
        });
        let mut plugin = MmTelephonyPlugin::new();

        let output = tick(&mut plugin, &mock.desktop()).await;
        assert_eq!(output.packets.len(), 1);
        assert_eq!(output.packets[0].body.get("event"), Some(&json!("talking")));
    }

    #[tokio::test]
    async fn polling_consumes_the_backend_queue() {
        let mock = MockDesktop::new();
        mock.push_call(CallEvent {
            event: "ringing".to_string(),
            phone_number: None,
            contact_name: None,
            is_cancel: false,
        });
        let mut plugin = MmTelephonyPlugin::new();
        assert_eq!(tick(&mut plugin, &mock.desktop()).await.packets.len(), 1);
        // Nothing new reported, nothing sent.
        assert!(tick(&mut plugin, &mock.desktop()).await.packets.is_empty());
    }

    #[tokio::test]
    async fn a_backend_event_with_a_bad_name_is_dropped() {
        let mock = MockDesktop::new();
        mock.push_call(CallEvent {
            event: "nonsense".to_string(),
            phone_number: None,
            contact_name: None,
            is_cancel: false,
        });
        let mut plugin = MmTelephonyPlugin::new();
        assert!(tick(&mut plugin, &mock.desktop()).await.packets.is_empty());
    }

    #[test]
    fn unknown_events_and_oversized_fields_are_refused() {
        let mut plugin = MmTelephonyPlugin::new();
        let mut event = ringing();
        event.event = "nonsense".to_string();
        assert!(plugin.report(event).is_err());

        let mut event = ringing();
        event.phone_number = Some("1".repeat(MAX_NUMBER_BYTES + 1));
        assert!(plugin.report(event).is_err());

        let mut event = ringing();
        event.contact_name = Some("n".repeat(MAX_NAME_BYTES + 1));
        assert!(plugin.report(event).is_err());
        assert_eq!(plugin.pending(), 0);
    }

    #[tokio::test]
    async fn a_cancel_event_sets_the_flag() {
        let mock = MockDesktop::new();
        let mut plugin = MmTelephonyPlugin::new();
        let mut event = ringing();
        event.is_cancel = true;
        plugin.report(event).unwrap();
        let output = tick(&mut plugin, &mock.desktop()).await;
        assert_eq!(output.packets[0].body.get("isCancel"), Some(&json!(true)));
    }

    #[tokio::test]
    async fn a_mute_request_is_reported_not_ignored() {
        let mock = MockDesktop::new();
        let mut plugin = MmTelephonyPlugin::new();
        tick(&mut plugin, &mock.desktop()).await;

        let device = device();
        let desktop = mock.desktop();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let packet = Packet::from_body(types::TELEPHONY_REQUEST_MUTE, &json!({})).unwrap();
        let output = plugin.on_packet(&mut ctx, &packet).await.unwrap();
        assert_eq!(output.events.len(), 1);
    }
}
