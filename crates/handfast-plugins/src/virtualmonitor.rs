//! Virtual monitor plugin (`kdeconnect.virtualmonitor` & `kdeconnect.virtualmonitor.request`).
//!
//! Upstream KDE Connect (`plugins/virtualmonitor/virtualmonitorplugin.cpp`)
//! exchanges capability/resolution packets on `kdeconnect.virtualmonitor`
//! (`resolutions: [{"resolution": "1920x1080", "scale": 1.0}]`,
//! `supports_rdp`, `supports_virt_mon`, `stop`, `failed`) and stream/session
//! requests on `kdeconnect.virtualmonitor.request`.
//!
//! Handfast supports both upstream `resolutions`/`stop`/`failed` schemas and
//! explicit `width`/`height`/`start` bodies, honestly reports
//! `supports_rdp: false` and `supports_virt_mon: false` when no compositor
//! display backend is installed, never logs credentials from request packets,
//! and tears down any active virtual display on `on_disconnect`.

use async_trait::async_trait;
use handfast_desktop::VirtualDisplay;
use handfast_proto::{types, Packet};
use handfast_runtime::{
    LogLevel, Plugin, PluginContext, PluginError, PluginEvent, PluginFactory, PluginMeta,
    PluginOutput,
};
use serde_json::{Map, Value};

use crate::roster;

/// Largest dimension accepted from a peer, matching the desktop backend's cap.
const MAX_DIMENSION: u32 = 8192;

/// The geometry the peer asked for, already validated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestedDisplay {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Scale percentage (`50..=400`), `100` when omitted.
    pub scale: u16,
}

fn parse_resolution_str(res: &str) -> Option<(u64, u64)> {
    let (w, h) = res.trim().split_once(['x', 'X'])?;
    Some((w.trim().parse::<u64>().ok()?, h.trim().parse::<u64>().ok()?))
}

fn parse_scale_value(value: Option<&Value>) -> u16 {
    let Some(val) = value else {
        return 100;
    };
    if let Some(int_scale) = val.as_u64() {
        if (50..=400).contains(&int_scale) {
            return u16::try_from(int_scale).unwrap_or(100);
        }
        if (1..=4).contains(&int_scale) {
            return u16::try_from(int_scale * 100).unwrap_or(100);
        }
        return 100;
    }
    if let Some(float_scale) = val.as_f64().filter(|f| f.is_finite()) {
        if (0.5..=4.0).contains(&float_scale) {
            let pct = (float_scale * 100.0).round() as i64;
            if (50..=400).contains(&pct) {
                return u16::try_from(pct).unwrap_or(100);
            }
        } else if (50.0..=400.0).contains(&float_scale) {
            return u16::try_from(float_scale.round() as i64).unwrap_or(100);
        }
    }
    100
}

impl RequestedDisplay {
    /// Read a request body (supporting upstream `resolutions: [{"resolution": "WxH", "scale": 1.0}]`,
    /// `"resolution": "WxH"`, or `"width"`/`"height"`), or `None` when unusable.
    #[must_use]
    pub fn from_body(body: &Map<String, Value>) -> Option<Self> {
        let (width, height, scale) = if let Some(first) = body
            .get("resolutions")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .and_then(Value::as_object)
        {
            let res_str = first.get("resolution")?.as_str()?;
            let (w, h) = parse_resolution_str(res_str)?;
            (w, h, parse_scale_value(first.get("scale")))
        } else if let Some(res_str) = body.get("resolution").and_then(Value::as_str) {
            let (w, h) = parse_resolution_str(res_str)?;
            (w, h, parse_scale_value(body.get("scale")))
        } else {
            let w = body.get("width")?.as_u64()?;
            let h = body.get("height")?.as_u64()?;
            (w, h, parse_scale_value(body.get("scale")))
        };

        let too_large = width > u64::from(MAX_DIMENSION) || height > u64::from(MAX_DIMENSION);
        if width == 0 || height == 0 || too_large {
            return None;
        }
        Some(Self {
            width: u32::try_from(width).ok()?,
            height: u32::try_from(height).ok()?,
            scale,
        })
    }

    fn to_desktop(self) -> VirtualDisplay {
        VirtualDisplay {
            width: self.width,
            height: self.height,
            scale: self.scale,
        }
    }
}

/// Creates and removes a virtual display for the peer.
#[derive(Debug, Default)]
pub struct VirtualMonitorPlugin {
    /// Current requested geometry, when a display is active.
    current: Option<RequestedDisplay>,
}

impl VirtualMonitorPlugin {
    /// Create a virtual monitor plugin.
    #[must_use]
    pub const fn new() -> Self {
        Self { current: None }
    }

    /// The geometry currently active, if any.
    #[must_use]
    pub const fn current(&self) -> Option<RequestedDisplay> {
        self.current
    }

    /// Reply describing the display state using upstream KDE Connect fields
    /// alongside Handfast's geometry summary.
    fn reply(
        enabled: bool,
        supports_virt_mon: bool,
        display: Option<RequestedDisplay>,
        failed: Option<&str>,
        stopped: bool,
    ) -> Option<Packet> {
        let mut body = Map::with_capacity(8);
        body.insert("enabled".to_string(), Value::Bool(enabled));
        body.insert("supports_rdp".to_string(), Value::Bool(false));
        body.insert(
            "supports_virt_mon".to_string(),
            Value::Bool(supports_virt_mon),
        );
        if stopped {
            body.insert("stop".to_string(), Value::Bool(true));
        }
        if let Some(reason) = failed {
            body.insert("failed".to_string(), Value::String(reason.to_string()));
        }
        if let Some(display) = display {
            let scale_ratio = f64::from(display.scale) / 100.0;
            let mut res_entry = Map::with_capacity(2);
            res_entry.insert(
                "resolution".to_string(),
                Value::String(format!("{}x{}", display.width, display.height)),
            );
            res_entry.insert("scale".to_string(), Value::from(scale_ratio));
            body.insert(
                "resolutions".to_string(),
                Value::Array(vec![Value::Object(res_entry)]),
            );
            body.insert("width".to_string(), Value::from(display.width));
            body.insert("height".to_string(), Value::from(display.height));
            body.insert("scale".to_string(), Value::from(display.scale));
        }
        Packet::from_map(types::VIRTUALMONITOR, body).ok()
    }
}

#[async_trait]
impl Plugin for VirtualMonitorPlugin {
    fn meta(&self) -> &'static PluginMeta {
        &roster::VIRTUALMONITOR
    }

    fn has_tick_work(&self) -> bool {
        false
    }

    fn has_telemetry(&self) -> bool {
        false
    }

    async fn on_disconnect(
        &mut self,
        ctx: &mut PluginContext<'_>,
    ) -> Result<PluginOutput, PluginError> {
        if self.current.take().is_some() {
            if let Some(display) = &ctx.desktop.display {
                if let Err(error) = display.disable().await {
                    return Ok(PluginOutput::new().with_event(PluginEvent::Log {
                        level: LogLevel::Warn,
                        message: format!("could not remove virtual display on disconnect: {error}"),
                    }));
                }
            }
        }
        Ok(PluginOutput::new())
    }

    async fn on_packet(
        &mut self,
        ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Result<PluginOutput, PluginError> {
        if !matches!(
            packet.ptype.as_str(),
            types::VIRTUALMONITOR_REQUEST | types::VIRTUALMONITOR
        ) {
            return Ok(PluginOutput::new());
        }

        let explicit_stop = packet
            .body
            .get("stop")
            .and_then(Value::as_bool)
            .unwrap_or(false)
            || packet.body.get("start").and_then(Value::as_bool) == Some(false)
            || packet.body.contains_key("failed");

        // On `kdeconnect.virtualmonitor`, an incoming packet without `resolutions`/`width`
        // that is neither a stop nor a failure is just a peer capability report.
        if packet.ptype == types::VIRTUALMONITOR
            && !explicit_stop
            && RequestedDisplay::from_body(&packet.body).is_none()
        {
            return Ok(PluginOutput::new());
        }

        let Some(display) = &ctx.desktop.display else {
            self.current = None;
            return Ok(PluginOutput::new()
                .with_optional_packet(VirtualMonitorPlugin::reply(
                    false,
                    false,
                    None,
                    Some("virtual display backend unavailable"),
                    false,
                ))
                .with_event(PluginEvent::Log {
                    level: LogLevel::Warn,
                    message: "peer asked for a virtual display but the host has no \
                              compositor backend"
                        .to_string(),
                }));
        };

        let start = if explicit_stop {
            false
        } else {
            packet
                .body
                .get("start")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| RequestedDisplay::from_body(&packet.body).is_some())
        };

        if !start {
            let was_active = self.current.take().is_some();
            let result = display.disable().await;
            let mut output = PluginOutput::new();
            if let Err(error) = result {
                output = output.with_event(PluginEvent::Log {
                    level: LogLevel::Warn,
                    message: format!("could not remove the virtual display: {error}"),
                });
            }
            return Ok(output
                .with_optional_packet(VirtualMonitorPlugin::reply(false, true, None, None, true))
                .with_event(PluginEvent::Log {
                    level: LogLevel::Info,
                    message: if was_active {
                        "virtual display removed at the peer's request".to_string()
                    } else {
                        "peer asked to remove a display that was not active".to_string()
                    },
                }));
        }

        let Some(requested) = RequestedDisplay::from_body(&packet.body) else {
            return Ok(PluginOutput::new()
                .with_optional_packet(VirtualMonitorPlugin::reply(
                    false,
                    true,
                    None,
                    Some("unusable geometry"),
                    false,
                ))
                .with_event(PluginEvent::Log {
                    level: LogLevel::Warn,
                    message: "peer asked for a virtual display with an unusable geometry"
                        .to_string(),
                }));
        };

        match display.enable(requested.to_desktop()).await {
            Ok(()) => {
                self.current = Some(requested);
                Ok(PluginOutput::new()
                    .with_optional_packet(VirtualMonitorPlugin::reply(
                        true,
                        true,
                        Some(requested),
                        None,
                        false,
                    ))
                    .with_event(PluginEvent::Log {
                        level: LogLevel::Info,
                        message: format!(
                            "virtual display enabled at {}x{} @{}%",
                            requested.width, requested.height, requested.scale
                        ),
                    }))
            }
            Err(error) => {
                self.current = None;
                Ok(PluginOutput::new()
                    .with_optional_packet(VirtualMonitorPlugin::reply(
                        false,
                        true,
                        None,
                        Some("virtual display creation failed"),
                        false,
                    ))
                    .with_event(PluginEvent::Log {
                        level: LogLevel::Warn,
                        message: format!("virtual display failed: {error}"),
                    }))
            }
        }
    }
}

/// Builds [`VirtualMonitorPlugin`] instances.
#[derive(Debug, Clone, Copy, Default)]
pub struct VirtualMonitorFactory;

impl PluginFactory for VirtualMonitorFactory {
    fn meta(&self) -> &'static PluginMeta {
        &roster::VIRTUALMONITOR
    }

    fn create(&self) -> Box<dyn Plugin> {
        Box::new(VirtualMonitorPlugin::new())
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

    async fn send_ptype(
        plugin: &mut VirtualMonitorPlugin,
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

    async fn send(
        plugin: &mut VirtualMonitorPlugin,
        desktop: &handfast_desktop::Desktop,
        body: Value,
    ) -> PluginOutput {
        send_ptype(plugin, desktop, types::VIRTUALMONITOR_REQUEST, body).await
    }

    #[test]
    fn the_roster_entry_is_symmetric() {
        assert_eq!(roster::VIRTUALMONITOR.status, PluginStatus::Implemented);
        assert!(roster::VIRTUALMONITOR
            .incoming
            .contains(&types::VIRTUALMONITOR_REQUEST));
        assert!(roster::VIRTUALMONITOR
            .incoming
            .contains(&types::VIRTUALMONITOR));
        assert!(roster::VIRTUALMONITOR
            .outgoing
            .contains(&types::VIRTUALMONITOR));
    }

    #[tokio::test]
    async fn upstream_resolutions_body_creates_display_and_disconnect_cleans_up() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let mut plugin = VirtualMonitorPlugin::new();
        let output = send_ptype(
            &mut plugin,
            &desktop,
            types::VIRTUALMONITOR,
            json!({
                "resolutions": [{ "resolution": "1920x1080", "scale": 1.25 }],
                "password": "rdp-secret-never-logged",
            }),
        )
        .await;

        assert_eq!(output.packets.len(), 1);
        let body = &output.packets[0].body;
        assert_eq!(body.get("enabled"), Some(&json!(true)));
        assert_eq!(body.get("supports_virt_mon"), Some(&json!(true)));
        assert_eq!(body.get("supports_rdp"), Some(&json!(false)));
        assert_eq!(
            body.get("resolutions"),
            Some(&json!([{ "resolution": "1920x1080", "scale": 1.25 }]))
        );
        for event in &output.events {
            if let PluginEvent::Log { message, .. } = event {
                assert!(!message.contains("rdp-secret-never-logged"));
            }
        }
        assert_eq!(
            mock.virtual_display(),
            Some(VirtualDisplay {
                width: 1920,
                height: 1080,
                scale: 125
            })
        );

        let dev = device();
        let mut ctx = PluginContext {
            device: &dev,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        plugin.on_disconnect(&mut ctx).await.unwrap();
        assert!(mock.virtual_display().is_none());
        assert!(plugin.current().is_none());
    }

    #[tokio::test]
    async fn a_start_request_creates_the_display_and_reports_it() {
        let mock = MockDesktop::new();
        let mut plugin = VirtualMonitorPlugin::new();
        let output = send(
            &mut plugin,
            &mock.desktop(),
            json!({ "start": true, "width": 1280, "height": 720 }),
        )
        .await;

        assert_eq!(output.packets.len(), 1);
        let body = &output.packets[0].body;
        assert_eq!(output.packets[0].ptype, types::VIRTUALMONITOR);
        assert_eq!(body.get("enabled"), Some(&json!(true)));
        assert_eq!(body.get("width"), Some(&json!(1280)));
        assert_eq!(body.get("height"), Some(&json!(720)));
        assert_eq!(body.get("scale"), Some(&json!(100)));
    }

    #[tokio::test]
    async fn a_stop_request_removes_the_display() {
        let mock = MockDesktop::new();
        let mut plugin = VirtualMonitorPlugin::new();
        send(
            &mut plugin,
            &mock.desktop(),
            json!({ "start": true, "width": 800, "height": 600 }),
        )
        .await;

        let output = send(&mut plugin, &mock.desktop(), json!({ "stop": true })).await;
        assert_eq!(output.packets[0].body.get("enabled"), Some(&json!(false)));
        assert_eq!(output.packets[0].body.get("stop"), Some(&json!(true)));
        assert!(mock.virtual_display().is_none());
        assert!(plugin.current().is_none());
    }

    #[tokio::test]
    async fn an_unusable_geometry_is_refused_with_a_reply() {
        let mock = MockDesktop::new();
        let mut plugin = VirtualMonitorPlugin::new();

        for body in [
            json!({ "start": true }),
            json!({ "start": true, "width": 0, "height": 720 }),
            json!({ "start": true, "width": 99999, "height": 720 }),
        ] {
            let output = send(&mut plugin, &mock.desktop(), body.clone()).await;
            assert_eq!(
                output.packets[0].body.get("enabled"),
                Some(&json!(false)),
                "body {body} must be answered, not dropped"
            );
            assert!(mock.virtual_display().is_none());
        }
    }

    #[tokio::test]
    async fn a_host_without_a_display_backend_still_answers() {
        let desktop = handfast_desktop::Desktop::default();
        let mut plugin = VirtualMonitorPlugin::new();
        let output = send(
            &mut plugin,
            &desktop,
            json!({ "start": true, "width": 1280, "height": 720 }),
        )
        .await;

        assert_eq!(output.packets.len(), 1);
        assert_eq!(output.packets[0].body.get("enabled"), Some(&json!(false)));
        assert_eq!(
            output.packets[0].body.get("supports_virt_mon"),
            Some(&json!(false))
        );
        assert_eq!(output.events.len(), 1);
    }

    #[test]
    fn scale_is_validated_but_optional() {
        assert_eq!(
            RequestedDisplay::from_body(
                json!({ "width": 100, "height": 100, "scale": 200 })
                    .as_object()
                    .unwrap()
            )
            .unwrap()
            .scale,
            200
        );
        assert_eq!(
            RequestedDisplay::from_body(
                json!({ "width": 100, "height": 100, "scale": 900 })
                    .as_object()
                    .unwrap()
            )
            .unwrap()
            .scale,
            100
        );
        assert!(
            RequestedDisplay::from_body(json!({ "width": 100 }).as_object().unwrap()).is_none()
        );
    }
}
