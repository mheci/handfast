//! Per-device plugin host with panic isolation.

use std::collections::{HashMap, HashSet};
use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use handfast_desktop::Desktop;
use handfast_proto::{Capabilities, Packet};

use crate::config::PluginConfig;
use crate::device::Device;
use crate::error::{PluginError, RuntimeError};
use crate::event::PluginEvent;
use crate::plugin::{
    desktop_available, slot_status_from_meta, Plugin, PluginAction, PluginContext, PluginOutput,
    PluginStatus, Registry,
};
use crate::telemetry::{DeviceTelemetry, SftpCredentials};
use crate::transfer::Transfer;

/// Maximum time one plugin call may run.
const PLUGIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Result of one host operation.
#[derive(Debug, Default)]
pub struct Dispatch {
    /// Outbound packets from all plugins.
    pub packets: Vec<Packet>,
    /// Events from all plugins.
    pub events: Vec<PluginEvent>,
    /// Transfer intents from all plugins.
    pub transfers: Vec<Transfer>,
    /// Failures. Failed plugins are skipped for connects and packets, but
    /// still receive disconnect cleanup.
    pub errors: Vec<RuntimeError>,
}

impl Dispatch {
    fn absorb(&mut self, output: PluginOutput) {
        self.packets.extend(output.packets);
        self.events.extend(output.events);
        self.transfers.extend(output.transfers);
    }
}

enum Call<'a> {
    Connect,
    Packet(&'a Packet),
    Disconnect,
    Tick,
    Action(&'a PluginAction),
}

/// Whether a runtime error represents an unrecoverable fault that must disable
/// the plugin for the remainder of the device session.
///
/// Panics, timeouts and missing required desktop adapters disable the plugin;
/// transient backend errors, malformed packets and rejected user actions do not.
const fn is_fatal_plugin_error(error: &RuntimeError) -> bool {
    matches!(
        error,
        RuntimeError::PluginPanicked { .. }
            | RuntimeError::PluginTimedOut { .. }
            | RuntimeError::PluginFailed {
                source: PluginError::UnsupportedDesktop(_),
                ..
            }
    )
}

async fn invoke(
    plugin: &mut dyn Plugin,
    device: &Device,
    desktop: &Desktop,
    config: &PluginConfig,
    call: Call<'_>,
) -> Result<PluginOutput, RuntimeError> {
    let meta = plugin.meta();
    let mut ctx = PluginContext {
        device,
        desktop,
        config,
    };
    let future: BoxFuture<'_, Result<PluginOutput, PluginError>> = match call {
        Call::Connect => Box::pin(plugin.on_connect(&mut ctx)),
        Call::Packet(packet) => Box::pin(plugin.on_packet(&mut ctx, packet)),
        Call::Disconnect => Box::pin(plugin.on_disconnect(&mut ctx)),
        Call::Tick => Box::pin(plugin.on_tick(&mut ctx)),
        Call::Action(action) => Box::pin(plugin.on_action(&mut ctx, action)),
    };
    match tokio::time::timeout(PLUGIN_TIMEOUT, AssertUnwindSafe(future).catch_unwind()).await {
        Ok(Ok(Ok(output))) => Ok(output),
        Ok(Ok(Err(source))) => Err(RuntimeError::PluginFailed {
            plugin: meta.name,
            source,
        }),
        Ok(Err(_)) => Err(RuntimeError::PluginPanicked { plugin: meta.name }),
        Err(_) => Err(RuntimeError::PluginTimedOut { plugin: meta.name }),
    }
}

/// Owns the plugin instances for one device.
pub struct DeviceHost {
    device: Device,
    desktop: Desktop,
    config: Arc<PluginConfig>,
    plugins: Vec<Box<dyn Plugin>>,
    enabled: HashSet<&'static str>,
    user_disabled: HashSet<&'static str>,
    failed: HashSet<&'static str>,
    failure_reasons: HashMap<&'static str, String>,
}

impl DeviceHost {
    /// Build a host from a registry.
    #[must_use]
    pub fn new(device: Device, registry: &Registry, desktop: Desktop) -> Self {
        Self::with_config(device, registry, desktop, Arc::new(PluginConfig::new()))
    }

    /// Build a host from a registry with explicit plugin settings.
    #[must_use]
    pub fn with_config(
        device: Device,
        registry: &Registry,
        desktop: Desktop,
        config: Arc<PluginConfig>,
    ) -> Self {
        let plugins = registry.create_all();
        let enabled = plugins
            .iter()
            .filter(|plugin| {
                plugin.meta().status == PluginStatus::Implemented
                    && desktop_available(&desktop, plugin.meta().desktop)
            })
            .map(|plugin| plugin.meta().name)
            .collect();
        Self {
            device,
            desktop,
            config,
            plugins,
            enabled,
            user_disabled: HashSet::new(),
            failed: HashSet::new(),
            failure_reasons: HashMap::new(),
        }
    }

    /// Enable or disable a plugin synchronously (e.g. before [`Self::on_connect`]).
    ///
    /// Returns `false` for unknown, planned, or desktop-unsupported plugins when
    /// enabling. Use [`Self::set_plugin_enabled_live`] to hot-toggle a plugin on
    /// an already connected session so `on_disconnect` / `on_connect` hooks run.
    pub fn set_enabled(&mut self, name: &str, enabled: bool) -> bool {
        let Some(plugin) = self
            .plugins
            .iter()
            .find(|plugin| plugin.meta().name == name)
        else {
            return false;
        };
        let meta = plugin.meta();
        if meta.status != PluginStatus::Implemented {
            return false;
        }
        if enabled {
            if !desktop_available(&self.desktop, meta.desktop) {
                return false;
            }
            self.user_disabled.remove(meta.name);
            self.enabled.insert(meta.name);
            self.failed.remove(meta.name);
            self.failure_reasons.remove(meta.name);
        } else {
            self.user_disabled.insert(meta.name);
            self.enabled.remove(meta.name);
        }
        true
    }

    /// Hot-toggle a plugin on a live connected session.
    ///
    /// - Disabling an enabled plugin runs its `on_disconnect` cleanup hook (for
    ///   example releasing screensaver inhibition, closing mirrored
    ///   notifications, or stopping an SFTP server) and removes it from the
    ///   active set.
    /// - Re-enabling a desktop-supported plugin clears any previous fault state,
    ///   inserts it into the active set, and runs its `on_connect` hook so any
    ///   initial state/capability packets are returned immediately in
    ///   [`Dispatch::packets`].
    pub async fn set_plugin_enabled_live(&mut self, name: &str, enabled: bool) -> Dispatch {
        let mut result = Dispatch::default();
        let Self {
            device,
            desktop,
            config,
            plugins,
            enabled: enabled_set,
            user_disabled,
            failed,
            failure_reasons,
        } = self;

        let Some(plugin) = plugins.iter_mut().find(|plugin| plugin.meta().name == name) else {
            result.errors.push(RuntimeError::PluginFailed {
                plugin: "unknown",
                source: PluginError::InvalidAction(format!("unknown plugin {name}")),
            });
            return result;
        };
        let meta = plugin.meta();
        if meta.status != PluginStatus::Implemented {
            result.errors.push(RuntimeError::PluginFailed {
                plugin: meta.name,
                source: PluginError::UnsupportedAction(meta.name),
            });
            return result;
        }

        if !enabled {
            user_disabled.insert(meta.name);
            let was_enabled = enabled_set.remove(meta.name);
            failed.remove(meta.name);
            failure_reasons.remove(meta.name);
            if was_enabled {
                match invoke(plugin.as_mut(), device, desktop, config, Call::Disconnect).await {
                    Ok(output) => result.absorb(output),
                    Err(error) => result.errors.push(error),
                }
            }
            return result;
        }

        if !desktop_available(desktop, meta.desktop) {
            result.errors.push(RuntimeError::PluginFailed {
                plugin: meta.name,
                source: PluginError::UnsupportedDesktop(meta.desktop.as_str()),
            });
            return result;
        }

        user_disabled.remove(meta.name);
        let already_healthy = enabled_set.contains(meta.name) && !failed.contains(meta.name);
        enabled_set.insert(meta.name);
        failed.remove(meta.name);
        failure_reasons.remove(meta.name);
        if !already_healthy {
            match invoke(plugin.as_mut(), device, desktop, config, Call::Connect).await {
                Ok(output) => result.absorb(output),
                Err(error) => {
                    if is_fatal_plugin_error(&error) {
                        failed.insert(meta.name);
                        failure_reasons.insert(meta.name, error.to_string());
                    }
                    result.errors.push(error);
                }
            }
        }
        result
    }

    /// Whether a plugin is enabled.
    #[must_use]
    pub fn is_enabled(&self, name: &str) -> bool {
        self.enabled.contains(name)
    }

    /// Whether a plugin has faulted during this session.
    #[must_use]
    pub fn is_healthy(&self, name: &str) -> bool {
        !self.failed.contains(name)
    }

    /// Borrow the host's configured desktop adapters.
    #[must_use]
    pub const fn desktop(&self) -> &Desktop {
        &self.desktop
    }

    /// Compute advertised capabilities for the currently enabled and healthy
    /// plugins on this session.
    ///
    /// # Errors
    ///
    /// Fails only if a plugin metadata table contains a malformed packet type.
    pub fn active_capabilities(&self) -> Result<Capabilities, RuntimeError> {
        let mut incoming = Vec::new();
        let mut outgoing = Vec::new();
        for plugin in &self.plugins {
            let meta = plugin.meta();
            if meta.status != PluginStatus::Implemented
                || !self.enabled.contains(meta.name)
                || self.failed.contains(meta.name)
            {
                continue;
            }
            incoming.extend(meta.incoming.iter().copied());
            outgoing.extend(meta.outgoing.iter().copied());
        }
        Ok(Capabilities::new(incoming, outgoing)?)
    }

    /// Assemble a structured [`DeviceTelemetry`] and 31-plugin health snapshot
    /// using this host's installed desktop adapters.
    #[must_use]
    pub fn telemetry(&self) -> DeviceTelemetry {
        self.telemetry_for(&self.desktop)
    }

    /// Assemble a structured [`DeviceTelemetry`] and 31-plugin health snapshot
    /// evaluated against `desktop`.
    #[must_use]
    pub fn telemetry_for(&self, desktop: &Desktop) -> DeviceTelemetry {
        let mut snapshot = DeviceTelemetry::default();
        let mut slots = Vec::with_capacity(self.plugins.len());
        for plugin in &self.plugins {
            let meta = plugin.meta();
            let is_enabled = self.enabled.contains(meta.name);
            let fault = self.failure_reasons.get(meta.name).map(String::as_str);
            if is_enabled && !self.failed.contains(meta.name) {
                plugin.telemetry(&mut snapshot);
            }
            slots.push(slot_status_from_meta(
                meta,
                desktop,
                Some(is_enabled),
                fault,
            ));
        }
        snapshot.plugins = slots;
        snapshot
    }

    /// Retrieve on-demand remote SFTP credentials if the `sftp` plugin is
    /// currently enabled, healthy, and holds an active peer SFTP session.
    #[must_use]
    pub fn sftp_credentials(&self) -> Option<SftpCredentials> {
        for plugin in &self.plugins {
            let meta = plugin.meta();
            if self.enabled.contains(meta.name) && !self.failed.contains(meta.name) {
                if let Some(creds) = plugin.sftp_credentials() {
                    return Some(creds);
                }
            }
        }
        None
    }

    /// Call `on_connect` on every enabled plugin.
    pub async fn on_connect(&mut self) -> Dispatch {
        let mut result = Dispatch::default();
        let mut newly_failed = Vec::new();
        let Self {
            device,
            desktop,
            config,
            plugins,
            enabled,
            failed,
            failure_reasons,
            ..
        } = self;
        for plugin in plugins.iter_mut() {
            let meta = plugin.meta();
            if meta.status != PluginStatus::Implemented
                || !enabled.contains(meta.name)
                || failed.contains(meta.name)
            {
                continue;
            }
            match invoke(plugin.as_mut(), device, desktop, config, Call::Connect).await {
                Ok(output) => result.absorb(output),
                Err(error) => {
                    if is_fatal_plugin_error(&error) {
                        newly_failed.push((meta.name, error.to_string()));
                    }
                    result.errors.push(error);
                }
            }
        }
        for (name, reason) in newly_failed {
            failed.insert(name);
            failure_reasons.insert(name, reason);
        }
        result
    }

    /// Dispatch one packet to every matching plugin.
    pub async fn dispatch(&mut self, packet: &Packet) -> Dispatch {
        let mut result = Dispatch::default();
        let mut newly_failed = Vec::new();
        let Self {
            device,
            desktop,
            config,
            plugins,
            enabled,
            failed,
            failure_reasons,
            ..
        } = self;
        for plugin in plugins.iter_mut() {
            let meta = plugin.meta();
            if meta.status != PluginStatus::Implemented
                || !enabled.contains(meta.name)
                || failed.contains(meta.name)
            {
                continue;
            }
            if !meta.incoming.contains(&packet.ptype.as_str()) {
                continue;
            }
            match invoke(
                plugin.as_mut(),
                device,
                desktop,
                config,
                Call::Packet(packet),
            )
            .await
            {
                Ok(output) => result.absorb(output),
                Err(error) => {
                    if is_fatal_plugin_error(&error) {
                        newly_failed.push((meta.name, error.to_string()));
                    }
                    result.errors.push(error);
                }
            }
        }
        for (name, reason) in newly_failed {
            failed.insert(name);
            failure_reasons.insert(name, reason);
        }
        result
    }

    /// Give every enabled plugin a chance to originate packets.
    ///
    /// Called once per session tick. A failing plugin is marked failed exactly
    /// as a failed packet call would be, so a broken timer path cannot spin.
    pub async fn on_tick(&mut self) -> Dispatch {
        let mut result = Dispatch::default();
        let mut newly_failed = Vec::new();
        let Self {
            device,
            desktop,
            config,
            plugins,
            enabled,
            failed,
            failure_reasons,
            ..
        } = self;
        for plugin in plugins.iter_mut() {
            let meta = plugin.meta();
            if meta.status != PluginStatus::Implemented
                || !enabled.contains(meta.name)
                || failed.contains(meta.name)
            {
                continue;
            }
            match invoke(plugin.as_mut(), device, desktop, config, Call::Tick).await {
                Ok(output) => result.absorb(output),
                Err(error) => {
                    if is_fatal_plugin_error(&error) {
                        newly_failed.push((meta.name, error.to_string()));
                    }
                    result.errors.push(error);
                }
            }
        }
        for (name, reason) in newly_failed {
            failed.insert(name);
            failure_reasons.insert(name, reason);
        }
        result
    }

    /// Call `on_disconnect` on every enabled plugin, including plugins that
    /// failed earlier. A failed plugin still holds cleanup state, such as
    /// players it paused.
    pub async fn on_disconnect(&mut self) -> Dispatch {
        let mut result = Dispatch::default();
        let Self {
            device,
            desktop,
            config,
            plugins,
            enabled,
            ..
        } = self;
        for plugin in plugins.iter_mut() {
            let meta = plugin.meta();
            if meta.status != PluginStatus::Implemented || !enabled.contains(meta.name) {
                continue;
            }
            match invoke(plugin.as_mut(), device, desktop, config, Call::Disconnect).await {
                Ok(output) => result.absorb(output),
                Err(error) => result.errors.push(error),
            }
        }
        result
    }

    /// Execute an outbound user/CLI/GUI action on its owning plugin.
    ///
    /// Routes via [`PluginAction::target_plugin`]. If the target plugin is
    /// missing, disabled or previously faulted, `Dispatch.errors` records a
    /// [`RuntimeError::PluginFailed`] with [`PluginError::UnsupportedAction`].
    pub async fn act(&mut self, action: &PluginAction) -> Dispatch {
        self.act_on(action.target_plugin(), action).await
    }

    /// Execute an outbound action on a named plugin.
    pub async fn act_on(&mut self, plugin_name: &str, action: &PluginAction) -> Dispatch {
        let mut result = Dispatch::default();
        let Self {
            device,
            desktop,
            config,
            plugins,
            enabled,
            user_disabled,
            failed,
            failure_reasons,
        } = self;
        let Some(plugin) = plugins
            .iter_mut()
            .find(|plugin| plugin.meta().name == plugin_name)
        else {
            result.errors.push(RuntimeError::PluginFailed {
                plugin: "unknown",
                source: PluginError::InvalidAction(format!("unknown plugin {plugin_name}")),
            });
            return result;
        };
        let meta = plugin.meta();
        // Outbound actions require an implemented, non-faulted plugin that the
        // user has not explicitly disabled. Purely outbound sender actions on
        // asymmetric plugins (such as sending presenter pointer packets from a
        // host without a local presentation overlay) are permitted unless the
        // plugin was explicitly disabled.
        let allowed_outbound_sender = !enabled.contains(meta.name)
            && !user_disabled.contains(meta.name)
            && meta.desktop == crate::plugin::DesktopRequirement::Presenter;
        if meta.status != PluginStatus::Implemented
            || failed.contains(meta.name)
            || user_disabled.contains(meta.name)
            || (!enabled.contains(meta.name) && !allowed_outbound_sender)
        {
            result.errors.push(RuntimeError::PluginFailed {
                plugin: meta.name,
                source: PluginError::UnsupportedAction(meta.name),
            });
            return result;
        }
        match invoke(
            plugin.as_mut(),
            device,
            desktop,
            config,
            Call::Action(action),
        )
        .await
        {
            Ok(output) => result.absorb(output),
            Err(error) => {
                if is_fatal_plugin_error(&error) {
                    failed.insert(meta.name);
                    failure_reasons.insert(meta.name, error.to_string());
                }
                result.errors.push(error);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::PluginEvent;
    use crate::plugin::{
        DesktopRequirement, PluginFactory, PluginMeta, PluginOutput, PluginStatus,
    };
    use crate::transfer::Transfer;
    use async_trait::async_trait;
    use handfast_desktop::MockDesktop;
    use handfast_proto::{types, DeviceId, DeviceName, DeviceType, PayloadOffer, PayloadSize};
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    fn meta_with_requirement(
        name: &'static str,
        status: PluginStatus,
        incoming: &'static [&'static str],
        desktop: DesktopRequirement,
    ) -> &'static PluginMeta {
        Box::leak(Box::new(PluginMeta {
            name,
            title: name,
            status,
            incoming,
            outgoing: &[],
            desktop,
        }))
    }

    fn meta(
        name: &'static str,
        status: PluginStatus,
        incoming: &'static [&'static str],
    ) -> &'static PluginMeta {
        meta_with_requirement(name, status, incoming, DesktopRequirement::None)
    }

    struct TestPlugin {
        meta: &'static PluginMeta,
        calls: Arc<Mutex<Vec<String>>>,
        panic_on_packet: bool,
        hang_on_packet: bool,
    }

    #[async_trait]
    impl Plugin for TestPlugin {
        fn meta(&self) -> &'static PluginMeta {
            self.meta
        }

        async fn on_connect(
            &mut self,
            _ctx: &mut PluginContext<'_>,
        ) -> Result<PluginOutput, PluginError> {
            self.calls.lock().unwrap().push("connect".to_string());
            Ok(PluginOutput::new())
        }

        async fn on_packet(
            &mut self,
            _ctx: &mut PluginContext<'_>,
            packet: &Packet,
        ) -> Result<PluginOutput, PluginError> {
            self.calls.lock().unwrap().push(packet.ptype.clone());
            if self.panic_on_packet {
                panic!("test panic");
            }
            if self.hang_on_packet {
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
            Ok(PluginOutput::new().with_event(PluginEvent::Ping {
                message: Some("pong".to_string()),
            }))
        }

        async fn on_disconnect(
            &mut self,
            _ctx: &mut PluginContext<'_>,
        ) -> Result<PluginOutput, PluginError> {
            self.calls.lock().unwrap().push("disconnect".to_string());
            Ok(PluginOutput::new())
        }
    }

    struct TestFactory {
        meta: &'static PluginMeta,
        calls: Arc<Mutex<Vec<String>>>,
        panic_on_packet: bool,
        hang_on_packet: bool,
    }

    impl PluginFactory for TestFactory {
        fn meta(&self) -> &'static PluginMeta {
            self.meta
        }

        fn create(&self) -> Box<dyn Plugin> {
            Box::new(TestPlugin {
                meta: self.meta,
                calls: Arc::clone(&self.calls),
                panic_on_packet: self.panic_on_packet,
                hang_on_packet: self.hang_on_packet,
            })
        }
    }

    fn device() -> Device {
        Device::new(
            DeviceId::generate(),
            DeviceName::new("Test device"),
            DeviceType::Desktop,
        )
    }

    fn host(factories: Vec<Box<dyn PluginFactory>>) -> DeviceHost {
        let registry = Registry::new(factories);
        DeviceHost::new(device(), &registry, MockDesktop::new().desktop())
    }

    fn ping() -> Packet {
        Packet::from_body(types::PING, &json!({"message": "hi"})).unwrap()
    }

    #[tokio::test]
    async fn dispatch_only_calls_matching_plugins() {
        let ping_calls = Arc::new(Mutex::new(Vec::new()));
        let battery_calls = Arc::new(Mutex::new(Vec::new()));
        let mut host = host(vec![
            Box::new(TestFactory {
                meta: meta("ping", PluginStatus::Implemented, &[types::PING]),
                calls: Arc::clone(&ping_calls),
                panic_on_packet: false,
                hang_on_packet: false,
            }),
            Box::new(TestFactory {
                meta: meta("battery", PluginStatus::Implemented, &[types::BATTERY]),
                calls: Arc::clone(&battery_calls),
                panic_on_packet: false,
                hang_on_packet: false,
            }),
        ]);

        let result = host.dispatch(&ping()).await;
        assert!(result.errors.is_empty());
        assert_eq!(result.events.len(), 1);
        assert_eq!(*ping_calls.lock().unwrap(), vec![types::PING.to_string()]);
        assert!(battery_calls.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn planned_plugins_are_not_dispatched_or_advertised() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let registry = Registry::new(vec![Box::new(TestFactory {
            meta: meta("planned", PluginStatus::Planned, &[types::PING]),
            calls: Arc::clone(&calls),
            panic_on_packet: false,
            hang_on_packet: false,
        })]);
        let desktop = MockDesktop::new().desktop();
        let capabilities = registry.capabilities(&desktop).unwrap();
        assert!(!capabilities.accepts(types::PING));

        let mut host = DeviceHost::new(device(), &registry, MockDesktop::new().desktop());
        let result = host.dispatch(&ping()).await;
        assert!(result.errors.is_empty());
        assert!(calls.lock().unwrap().is_empty());
        assert!(!host.set_enabled("planned", true));
    }

    #[tokio::test]
    async fn enable_and_disable_plugins() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut host = host(vec![Box::new(TestFactory {
            meta: meta("ping", PluginStatus::Implemented, &[types::PING]),
            calls: Arc::clone(&calls),
            panic_on_packet: false,
            hang_on_packet: false,
        })]);
        assert!(host.is_enabled("ping"));
        assert!(host.set_enabled("ping", false));
        host.dispatch(&ping()).await;
        assert!(calls.lock().unwrap().is_empty());
        assert!(host.set_enabled("ping", true));
        host.dispatch(&ping()).await;
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert!(!host.set_enabled("missing", true));
    }

    #[tokio::test]
    async fn panicking_plugin_is_isolated_and_disabled() {
        let panic_calls = Arc::new(Mutex::new(Vec::new()));
        let good_calls = Arc::new(Mutex::new(Vec::new()));
        let mut host = host(vec![
            Box::new(TestFactory {
                meta: meta("panics", PluginStatus::Implemented, &[types::PING]),
                calls: Arc::clone(&panic_calls),
                panic_on_packet: true,
                hang_on_packet: false,
            }),
            Box::new(TestFactory {
                meta: meta("ping", PluginStatus::Implemented, &[types::PING]),
                calls: Arc::clone(&good_calls),
                panic_on_packet: false,
                hang_on_packet: false,
            }),
        ]);

        let first = host.dispatch(&ping()).await;
        assert_eq!(first.errors.len(), 1);
        assert_eq!(first.events.len(), 1);
        assert_eq!(panic_calls.lock().unwrap().len(), 1);
        assert_eq!(good_calls.lock().unwrap().len(), 1);

        let second = host.dispatch(&ping()).await;
        assert!(second.errors.is_empty());
        assert_eq!(panic_calls.lock().unwrap().len(), 1);
        assert_eq!(good_calls.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn lifecycle_calls_reach_enabled_plugins() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut host = host(vec![Box::new(TestFactory {
            meta: meta("ping", PluginStatus::Implemented, &[types::PING]),
            calls: Arc::clone(&calls),
            panic_on_packet: false,
            hang_on_packet: false,
        })]);
        host.on_connect().await;
        host.on_disconnect().await;
        assert_eq!(
            *calls.lock().unwrap(),
            vec!["connect".to_string(), "disconnect".to_string()]
        );
    }

    #[tokio::test]
    async fn disconnect_reaches_a_plugin_that_failed_dispatch() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut host = host(vec![Box::new(TestFactory {
            meta: meta("panics", PluginStatus::Implemented, &[types::PING]),
            calls: Arc::clone(&calls),
            panic_on_packet: true,
            hang_on_packet: false,
        })]);

        let failed = host.dispatch(&ping()).await;
        assert_eq!(failed.errors.len(), 1);
        let disconnect = host.on_disconnect().await;
        assert!(disconnect.errors.is_empty());
        assert_eq!(
            *calls.lock().unwrap(),
            vec![types::PING.to_string(), "disconnect".to_string()]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn hanging_plugin_times_out_and_is_disabled() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let mut host = host(vec![Box::new(TestFactory {
            meta: meta("slow", PluginStatus::Implemented, &[types::PING]),
            calls: Arc::clone(&calls),
            panic_on_packet: false,
            hang_on_packet: true,
        })]);

        let first = host.dispatch(&ping()).await;
        assert_eq!(first.errors.len(), 1);
        assert!(matches!(
            &first.errors[0],
            RuntimeError::PluginTimedOut { plugin } if *plugin == "slow"
        ));

        let second = host.dispatch(&ping()).await;
        assert!(second.errors.is_empty());
        assert_eq!(calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn capabilities_require_the_desktop_adapter() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let registry = Registry::new(vec![Box::new(TestFactory {
            meta: meta_with_requirement(
                "clipboard",
                PluginStatus::Implemented,
                &[types::CLIPBOARD],
                DesktopRequirement::Clipboard,
            ),
            calls,
            panic_on_packet: false,
            hang_on_packet: false,
        })]);

        let empty = Desktop::default();
        assert!(!registry
            .capabilities(&empty)
            .unwrap()
            .accepts(types::CLIPBOARD));

        let mock = MockDesktop::new();
        assert!(registry
            .capabilities(&mock.desktop())
            .unwrap()
            .accepts(types::CLIPBOARD));

        let host = DeviceHost::new(device(), &registry, Desktop::default());
        assert!(!host.is_enabled("clipboard"));

        let host = DeviceHost::new(device(), &registry, MockDesktop::new().desktop());
        assert!(host.is_enabled("clipboard"));
    }

    #[test]
    fn capabilities_require_the_files_adapter() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let registry = Registry::new(vec![Box::new(TestFactory {
            meta: meta_with_requirement(
                "share",
                PluginStatus::Implemented,
                &[types::SHARE_REQUEST],
                DesktopRequirement::Files,
            ),
            calls,
            panic_on_packet: false,
            hang_on_packet: false,
        })]);

        let without_files = MockDesktop::new();
        assert!(!registry
            .capabilities(&without_files.desktop())
            .unwrap()
            .accepts(types::SHARE_REQUEST));
        let host = DeviceHost::new(device(), &registry, without_files.desktop());
        assert!(!host.is_enabled("share"));

        let with_files = MockDesktop::with_files().unwrap();
        assert!(registry
            .capabilities(&with_files.desktop())
            .unwrap()
            .accepts(types::SHARE_REQUEST));
        let host = DeviceHost::new(device(), &registry, with_files.desktop());
        assert!(host.is_enabled("share"));
    }

    #[test]
    fn absorb_keeps_packets_events_and_transfers() {
        let transfer = Transfer::ReceiveFile {
            filename: Some("photo.jpg".to_string()),
            size: PayloadSize::Known(3),
            offer: Some(PayloadOffer {
                size: PayloadSize::Known(3),
                port: 1739,
            }),
        };
        let event = PluginEvent::ShareText {
            text: "hello".to_string(),
        };
        let packet = ping();
        let mut dispatch = Dispatch::default();
        dispatch.absorb(
            PluginOutput::new()
                .with_packet(packet.clone())
                .with_event(event.clone())
                .with_transfer(transfer.clone()),
        );

        assert_eq!(dispatch.packets, vec![packet]);
        assert_eq!(dispatch.events, vec![event]);
        assert_eq!(dispatch.transfers, vec![transfer]);
    }

    struct ActionAndBackendPlugin {
        meta: &'static PluginMeta,
        fail_backend_once: bool,
        fail_unsupported_desktop: bool,
    }

    #[async_trait]
    impl Plugin for ActionAndBackendPlugin {
        fn meta(&self) -> &'static PluginMeta {
            self.meta
        }

        async fn on_packet(
            &mut self,
            _ctx: &mut PluginContext<'_>,
            _packet: &Packet,
        ) -> Result<PluginOutput, PluginError> {
            if self.fail_unsupported_desktop {
                return Err(PluginError::UnsupportedDesktop("test"));
            }
            if self.fail_backend_once {
                self.fail_backend_once = false;
                return Err(PluginError::Backend("transient failure".to_string()));
            }
            Ok(PluginOutput::new().with_event(PluginEvent::Ping { message: None }))
        }

        async fn on_action(
            &mut self,
            _ctx: &mut PluginContext<'_>,
            action: &PluginAction,
        ) -> Result<PluginOutput, PluginError> {
            match action {
                PluginAction::Ping { message } => {
                    let body = match message {
                        Some(msg) => json!({ "message": msg }),
                        None => json!({}),
                    };
                    let packet = Packet::new(types::PING, body)
                        .map_err(|error| PluginError::InvalidPacket(error.to_string()))?;
                    Ok(PluginOutput::new().with_packet(packet))
                }
                _ => Err(PluginError::UnsupportedAction(self.meta.name)),
            }
        }
    }

    struct ActionFactory {
        meta: &'static PluginMeta,
        fail_backend_once: bool,
        fail_unsupported_desktop: bool,
    }

    impl PluginFactory for ActionFactory {
        fn meta(&self) -> &'static PluginMeta {
            self.meta
        }

        fn create(&self) -> Box<dyn Plugin> {
            Box::new(ActionAndBackendPlugin {
                meta: self.meta,
                fail_backend_once: self.fail_backend_once,
                fail_unsupported_desktop: self.fail_unsupported_desktop,
            })
        }
    }

    #[tokio::test]
    async fn transient_backend_error_does_not_permanently_disable_plugin() {
        let mut host = host(vec![Box::new(ActionFactory {
            meta: meta("ping", PluginStatus::Implemented, &[types::PING]),
            fail_backend_once: true,
            fail_unsupported_desktop: false,
        })]);

        let first = host.dispatch(&ping()).await;
        assert_eq!(first.errors.len(), 1);
        assert!(first.events.is_empty());

        let second = host.dispatch(&ping()).await;
        assert!(second.errors.is_empty());
        assert_eq!(second.events, vec![PluginEvent::Ping { message: None }]);
    }

    #[tokio::test]
    async fn unsupported_desktop_error_still_disables_plugin() {
        let mut host = host(vec![Box::new(ActionFactory {
            meta: meta("ping", PluginStatus::Implemented, &[types::PING]),
            fail_backend_once: false,
            fail_unsupported_desktop: true,
        })]);

        let first = host.dispatch(&ping()).await;
        assert_eq!(first.errors.len(), 1);

        let second = host.dispatch(&ping()).await;
        assert!(second.errors.is_empty());
        assert!(second.events.is_empty());
    }

    #[tokio::test]
    async fn act_routes_outbound_action_and_handles_disabled_or_unknown() {
        let mut host = host(vec![Box::new(ActionFactory {
            meta: meta("ping", PluginStatus::Implemented, &[types::PING]),
            fail_backend_once: false,
            fail_unsupported_desktop: false,
        })]);

        let action = PluginAction::Ping {
            message: Some("hi".to_string()),
        };
        let dispatched = host.act(&action).await;
        assert!(dispatched.errors.is_empty());
        assert_eq!(dispatched.packets.len(), 1);
        assert_eq!(dispatched.packets[0].ptype, types::PING);
        assert_eq!(dispatched.packets[0].body["message"], json!("hi"));

        // Unsupported action on a registered plugin returns Non-Fatal error.
        let unsupported = host.act_on("ping", &PluginAction::FindMyPhone).await;
        assert_eq!(unsupported.errors.len(), 1);
        assert!(host.act(&action).await.errors.is_empty());

        // Disabled plugin refuses actions.
        host.set_enabled("ping", false);
        assert_eq!(host.act(&action).await.errors.len(), 1);

        // Missing plugin refuses actions.
        assert_eq!(host.act(&PluginAction::FindMyPhone).await.errors.len(), 1);
    }

    #[tokio::test]
    async fn live_hot_toggle_runs_disconnect_and_connect_and_checks_desktop_adapter() {
        let ping_calls = Arc::new(Mutex::new(Vec::new()));
        let clip_calls = Arc::new(Mutex::new(Vec::new()));
        let registry = Registry::new(vec![
            Box::new(TestFactory {
                meta: meta("ping", PluginStatus::Implemented, &[types::PING]),
                calls: Arc::clone(&ping_calls),
                panic_on_packet: false,
                hang_on_packet: false,
            }),
            Box::new(TestFactory {
                meta: meta_with_requirement(
                    "clipboard",
                    PluginStatus::Implemented,
                    &[types::CLIPBOARD],
                    DesktopRequirement::Clipboard,
                ),
                calls: Arc::clone(&clip_calls),
                panic_on_packet: false,
                hang_on_packet: false,
            }),
        ]);
        let mut host = DeviceHost::new(device(), &registry, Desktop::default());
        assert!(host.is_enabled("ping"));
        assert!(!host.is_enabled("clipboard"));

        // Disabling an active plugin runs on_disconnect.
        let disabled = host.set_plugin_enabled_live("ping", false).await;
        assert!(disabled.errors.is_empty());
        assert!(!host.is_enabled("ping"));
        assert_eq!(*ping_calls.lock().unwrap(), vec!["disconnect".to_string()]);

        // Re-enabling runs on_connect.
        let reenabled = host.set_plugin_enabled_live("ping", true).await;
        assert!(reenabled.errors.is_empty());
        assert!(host.is_enabled("ping"));
        assert_eq!(
            *ping_calls.lock().unwrap(),
            vec!["disconnect".to_string(), "connect".to_string()]
        );

        // Enabling a plugin without its required desktop adapter reports UnsupportedDesktop.
        let unsupported = host.set_plugin_enabled_live("clipboard", true).await;
        assert_eq!(unsupported.errors.len(), 1);
        assert!(!host.is_enabled("clipboard"));

        // Telemetry reflects both healthy enabled and missing-adapter disabled slots.
        let snapshot = host.telemetry();
        assert_eq!(snapshot.plugins.len(), 2);
        assert!(snapshot.plugins[0].enabled);
        assert!(snapshot.plugins[0].healthy);
        assert!(!snapshot.plugins[1].enabled);
        assert!(!snapshot.plugins[1].desktop_supported);
    }

    #[test]
    fn sftp_credentials_redact_password_in_debug() {
        let creds = SftpCredentials {
            host: Some("192.168.1.2".to_string()),
            port: 1739,
            user: "kdeconnect".to_string(),
            password: "TOP_SECRET_PASSWORD".to_string(),
            paths: vec![("Storage".to_string(), "/storage/emulated/0".to_string())],
        };
        let debug_str = format!("{creds:?}");
        assert!(!debug_str.contains("TOP_SECRET_PASSWORD"));
        assert!(debug_str.contains("<redacted>"));
    }
}
