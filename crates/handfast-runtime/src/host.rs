//! Per-device plugin host with panic isolation.

use std::any::Any;
use std::collections::HashMap;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use handfast_desktop::Desktop;
use handfast_proto::{Capabilities, Packet};

use crate::config::PluginConfig;
use crate::device::Device;
use crate::error::{PluginError, RuntimeError};
use crate::event::PluginEvent;
use crate::plugin::{
    desktop_available, slot_status_from_meta, DesktopRequirement, Plugin, PluginAction,
    PluginContext, PluginMeta, PluginOutput, PluginStatus, Registry,
};
use crate::telemetry::{DeviceTelemetry, PluginSlotStatus, SftpCredentials};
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
        if !output.packets.is_empty() {
            if self.packets.is_empty() {
                self.packets = output.packets;
            } else {
                self.packets.extend(output.packets);
            }
        }
        if !output.events.is_empty() {
            if self.events.is_empty() {
                self.events = output.events;
            } else {
                self.events.extend(output.events);
            }
        }
        if !output.transfers.is_empty() {
            if self.transfers.is_empty() {
                self.transfers = output.transfers;
            } else {
                self.transfers.extend(output.transfers);
            }
        }
    }

    fn has_effects(&self) -> bool {
        !self.packets.is_empty()
            || !self.events.is_empty()
            || !self.transfers.is_empty()
            || !self.errors.is_empty()
    }
}

struct CatchUnwindFuture<F>(AssertUnwindSafe<F>);

impl<F: Future + Unpin> Future for CatchUnwindFuture<F> {
    type Output = Result<F::Output, Box<dyn Any + Send>>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        match std::panic::catch_unwind(AssertUnwindSafe(|| Pin::new(&mut *this.0).poll(cx))) {
            Ok(Poll::Ready(val)) => Poll::Ready(Ok(val)),
            Ok(Poll::Pending) => Poll::Pending,
            Err(payload) => Poll::Ready(Err(payload)),
        }
    }
}

enum FirstStep<'a> {
    Ready(Result<PluginOutput, PluginError>),
    Pending(Pin<Box<dyn Future<Output = Result<PluginOutput, PluginError>> + Send + 'a>>),
    Panicked,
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
    plugin_name: &'static str,
    device: &Device,
    desktop: &Desktop,
    config: &PluginConfig,
    call: Call<'_>,
) -> Result<PluginOutput, RuntimeError> {
    let mut ctx = PluginContext {
        device,
        desktop,
        config,
    };
    // Single `catch_unwind` frame covers:
    // 1. Synchronous `try_on_*` fast path (zero `Box::pin`, zero timer).
    // 2. Async future construction + first inline poll (zero timer when ready).
    // Only if the first poll yields `Poll::Pending` do we arm the 5s timeout.
    let mut state = Some((plugin, &mut ctx, call));
    let first = std::future::poll_fn(|cx| {
        let Some((p, c, call)) = state.take() else {
            return Poll::Ready(FirstStep::Panicked);
        };
        match std::panic::catch_unwind(AssertUnwindSafe(move || {
            let p = p;
            let c = c;
            let mut fut = match call {
                Call::Connect => p.on_connect(c),
                Call::Disconnect => p.on_disconnect(c),
                Call::Packet(packet) => {
                    if let Some(res) = p.try_on_packet(&mut *c, packet) {
                        return FirstStep::Ready(res);
                    }
                    p.on_packet(c, packet)
                }
                Call::Tick => {
                    if let Some(res) = p.try_on_tick(&mut *c) {
                        return FirstStep::Ready(res);
                    }
                    p.on_tick(c)
                }
                Call::Action(action) => {
                    if let Some(res) = p.try_on_action(&mut *c, action) {
                        return FirstStep::Ready(res);
                    }
                    p.on_action(c, action)
                }
            };
            match fut.as_mut().poll(cx) {
                Poll::Ready(res) => FirstStep::Ready(res),
                Poll::Pending => FirstStep::Pending(fut),
            }
        })) {
            Ok(step) => Poll::Ready(step),
            Err(_) => Poll::Ready(FirstStep::Panicked),
        }
    })
    .await;

    let future = match first {
        FirstStep::Ready(Ok(output)) => return Ok(output),
        FirstStep::Ready(Err(source)) => {
            return Err(RuntimeError::PluginFailed {
                plugin: plugin_name,
                source,
            })
        }
        FirstStep::Panicked => {
            return Err(RuntimeError::PluginPanicked {
                plugin: plugin_name,
            })
        }
        FirstStep::Pending(fut) => fut,
    };

    match tokio::time::timeout(PLUGIN_TIMEOUT, CatchUnwindFuture(AssertUnwindSafe(future))).await {
        Ok(Ok(Ok(output))) => Ok(output),
        Ok(Ok(Err(source))) => Err(RuntimeError::PluginFailed {
            plugin: plugin_name,
            source,
        }),
        Ok(Err(_)) => Err(RuntimeError::PluginPanicked {
            plugin: plugin_name,
        }),
        Err(_) => Err(RuntimeError::PluginTimedOut {
            plugin: plugin_name,
        }),
    }
}

#[inline]
const fn bit(idx: usize) -> u64 {
    if idx < 64 {
        1u64 << idx
    } else {
        0
    }
}

/// Fast non-cryptographic FNV-1a hasher for small static `&'static str` tables.
#[derive(Default, Clone, Copy)]
struct FnvBuildHasher;

struct FnvHasher(u64);

impl std::hash::BuildHasher for FnvBuildHasher {
    type Hasher = FnvHasher;

    #[inline]
    fn build_hasher(&self) -> Self::Hasher {
        FnvHasher(0xcbf2_9ce4_8422_2325)
    }
}

impl std::hash::Hasher for FnvHasher {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        let mut h = self.0;
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        self.0 = h;
    }

    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
}

/// Owns the plugin instances for one device.
pub struct DeviceHost {
    device: Device,
    desktop: Desktop,
    config: Arc<PluginConfig>,
    plugins: Vec<Box<dyn Plugin>>,
    metas: Vec<&'static PluginMeta>,
    name_index: HashMap<&'static str, usize, FnvBuildHasher>,
    incoming_mask: HashMap<&'static str, u64, FnvBuildHasher>,
    last_incoming: (&'static str, u64),
    telemetry_indices: Vec<usize>,
    telemetry_mask: u64,
    tick_mask: u64,
    implemented_mask: u64,
    desktop_supported_mask: u64,
    enabled_mask: u64,
    user_disabled_mask: u64,
    failed_mask: u64,
    failure_reasons: Vec<Option<String>>,
    slot_templates: Arc<[PluginSlotStatus]>,
    next_due: Vec<Option<Instant>>,
    telemetry_revision: u64,
    cached_telemetry: Mutex<Option<(u64, Arc<DeviceTelemetry>)>>,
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
        let len = plugins.len();
        let mut metas = Vec::with_capacity(len);
        let mut name_index = HashMap::with_capacity_and_hasher(len, FnvBuildHasher);
        let mut incoming_mask: HashMap<&'static str, u64, FnvBuildHasher> =
            HashMap::with_capacity_and_hasher(len * 2, FnvBuildHasher);
        let mut telemetry_indices = Vec::new();
        let mut telemetry_mask = 0u64;
        let mut tick_mask = 0u64;
        let mut implemented_mask = 0u64;
        let mut desktop_supported_mask = 0u64;
        let mut enabled_mask = 0u64;
        let mut slot_templates = Vec::with_capacity(len);

        for (idx, plugin) in plugins.iter().enumerate() {
            let meta = plugin.meta();
            metas.push(meta);
            name_index.insert(meta.name, idx);
            let mask = bit(idx);
            let implemented = meta.status == PluginStatus::Implemented;
            let supported = desktop_available(&desktop, meta.desktop);
            if implemented {
                implemented_mask |= mask;
                for &ptype in meta.incoming {
                    *incoming_mask.entry(ptype).or_insert(0) |= mask;
                }
            }
            if supported {
                desktop_supported_mask |= mask;
            }
            let is_enabled = implemented && supported;
            if is_enabled {
                enabled_mask |= mask;
            }
            if plugin.has_telemetry() {
                telemetry_indices.push(idx);
                telemetry_mask |= mask;
            }
            if plugin.has_tick_work() {
                tick_mask |= mask;
            }
            slot_templates.push(slot_status_from_meta(
                meta,
                &desktop,
                Some(is_enabled),
                None,
            ));
        }

        Self {
            device,
            desktop,
            config,
            plugins,
            metas,
            name_index,
            incoming_mask,
            last_incoming: ("", 0),
            telemetry_indices,
            telemetry_mask,
            tick_mask,
            implemented_mask,
            desktop_supported_mask,
            enabled_mask,
            user_disabled_mask: 0,
            failed_mask: 0,
            failure_reasons: vec![None; len],
            slot_templates: Arc::from(slot_templates),
            next_due: vec![None; len],
            telemetry_revision: 1,
            cached_telemetry: Mutex::new(None),
        }
    }

    #[inline]
    fn refresh_tick_bit(&mut self, idx: usize) {
        let mask = bit(idx);
        if idx < self.plugins.len() && self.plugins[idx].has_tick_work() {
            self.tick_mask |= mask;
        } else {
            self.tick_mask &= !mask;
        }
    }

    /// Reconcile `next_due[idx]` after `on_connect`, `dispatch`, or `act_on`
    /// without pushing an already-armed earlier deadline further into the
    /// future (or deferring a not-yet-ticked plugin), while immediately
    /// pulling in deadlines when a plugin shrinks its interval (for example
    /// entering sub-second retry mode).
    #[inline]
    fn reconcile_due(&mut self, idx: usize, now: Instant) {
        if idx >= self.plugins.len() || !self.plugins[idx].has_tick_work() {
            self.next_due[idx] = None;
            return;
        }
        let Some(interval) = self.plugins[idx].next_tick_interval() else {
            self.next_due[idx] = None;
            return;
        };
        if let Some(existing) = self.next_due[idx] {
            let candidate = now + interval;
            self.next_due[idx] = Some(existing.min(candidate));
        }
    }

    #[inline]
    fn bump_revision(&mut self) {
        self.telemetry_revision = self.telemetry_revision.wrapping_add(1);
    }

    fn sync_slot_template(&mut self, idx: usize) {
        let mask = bit(idx);
        let meta = self.metas[idx];
        let is_enabled = (self.enabled_mask & mask) != 0;
        let fault = self.failure_reasons[idx].as_deref();
        let updated = slot_status_from_meta(meta, &self.desktop, Some(is_enabled), fault);
        let mut slots = self.slot_templates.to_vec();
        slots[idx] = updated;
        self.slot_templates = Arc::from(slots);
    }

    fn record_fault(&mut self, idx: usize, reason: String) {
        self.failed_mask |= bit(idx);
        self.failure_reasons[idx] = Some(reason);
        self.sync_slot_template(idx);
    }

    /// Monotonic counter incremented whenever plugin enablement, fault state,
    /// or session plugin state changes.
    #[inline]
    #[must_use]
    pub const fn telemetry_revision(&self) -> u64 {
        self.telemetry_revision
    }

    /// Enable or disable a plugin synchronously (e.g. before [`Self::on_connect`]).
    ///
    /// Returns `false` for unknown, planned, or desktop-unsupported plugins when
    /// enabling. Use [`Self::set_plugin_enabled_live`] to hot-toggle a plugin on
    /// an already connected session so `on_disconnect` / `on_connect` hooks run.
    pub fn set_enabled(&mut self, name: &str, enabled: bool) -> bool {
        let Some(&idx) = self.name_index.get(name) else {
            return false;
        };
        let mask = bit(idx);
        if (self.implemented_mask & mask) == 0 {
            return false;
        }
        if enabled {
            if (self.desktop_supported_mask & mask) == 0 {
                return false;
            }
            self.user_disabled_mask &= !mask;
            self.enabled_mask |= mask;
            self.failed_mask &= !mask;
            self.failure_reasons[idx] = None;
        } else {
            self.user_disabled_mask |= mask;
            self.enabled_mask &= !mask;
        }
        self.refresh_tick_bit(idx);
        self.sync_slot_template(idx);
        self.bump_revision();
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
        let Some(&idx) = self.name_index.get(name) else {
            result.errors.push(RuntimeError::PluginFailed {
                plugin: "unknown",
                source: PluginError::InvalidAction(format!("unknown plugin {name}")),
            });
            return result;
        };
        let meta = self.metas[idx];
        let mask = bit(idx);
        if (self.implemented_mask & mask) == 0 {
            result.errors.push(RuntimeError::PluginFailed {
                plugin: meta.name,
                source: PluginError::UnsupportedAction(meta.name),
            });
            return result;
        }

        if !enabled {
            let was_enabled = (self.enabled_mask & mask) != 0;
            self.user_disabled_mask |= mask;
            self.enabled_mask &= !mask;
            self.failed_mask &= !mask;
            self.failure_reasons[idx] = None;
            self.sync_slot_template(idx);
            self.bump_revision();
            if was_enabled {
                let outcome = invoke(
                    self.plugins[idx].as_mut(),
                    meta.name,
                    &self.device,
                    &self.desktop,
                    &self.config,
                    Call::Disconnect,
                )
                .await;
                match outcome {
                    Ok(output) => result.absorb(output),
                    Err(error) => result.errors.push(error),
                }
            }
            self.refresh_tick_bit(idx);
            return result;
        }

        if (self.desktop_supported_mask & mask) == 0 {
            result.errors.push(RuntimeError::PluginFailed {
                plugin: meta.name,
                source: PluginError::UnsupportedDesktop(meta.desktop.as_str()),
            });
            return result;
        }

        let already_healthy = (self.enabled_mask & mask) != 0 && (self.failed_mask & mask) == 0;
        self.user_disabled_mask &= !mask;
        self.enabled_mask |= mask;
        self.failed_mask &= !mask;
        self.failure_reasons[idx] = None;
        self.sync_slot_template(idx);
        self.bump_revision();

        if !already_healthy {
            let outcome = invoke(
                self.plugins[idx].as_mut(),
                meta.name,
                &self.device,
                &self.desktop,
                &self.config,
                Call::Connect,
            )
            .await;
            match outcome {
                Ok(output) => result.absorb(output),
                Err(error) => {
                    if is_fatal_plugin_error(&error) {
                        self.record_fault(idx, error.to_string());
                    }
                    result.errors.push(error);
                }
            }
        }
        self.refresh_tick_bit(idx);
        result
    }

    /// Whether a plugin is enabled.
    #[inline]
    #[must_use]
    pub fn is_enabled(&self, name: &str) -> bool {
        self.name_index
            .get(name)
            .is_some_and(|&idx| (self.enabled_mask & bit(idx)) != 0)
    }

    /// Whether a plugin has faulted during this session.
    #[inline]
    #[must_use]
    pub fn is_healthy(&self, name: &str) -> bool {
        self.name_index
            .get(name)
            .is_none_or(|&idx| (self.failed_mask & bit(idx)) == 0)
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
        let active = self.implemented_mask & self.enabled_mask & !self.failed_mask;
        let mut incoming = Vec::with_capacity(64);
        let mut outgoing = Vec::with_capacity(64);
        for (idx, &meta) in self.metas.iter().enumerate() {
            if (active & bit(idx)) == 0 {
                continue;
            }
            incoming.extend(meta.incoming.iter().copied());
            outgoing.extend(meta.outgoing.iter().copied());
        }
        Ok(Capabilities::new(incoming, outgoing)?)
    }

    /// Assemble a shared, cached [`DeviceTelemetry`] and 31-plugin health
    /// snapshot using this host's installed desktop adapters.
    ///
    /// Subsequent calls while [`Self::telemetry_revision`] is unchanged return
    /// an O(1) [`Arc::clone`] with zero heap allocations.
    #[must_use]
    pub fn telemetry_arc(&self) -> Arc<DeviceTelemetry> {
        if let Ok(guard) = self.cached_telemetry.lock() {
            if let Some((rev, ref cached)) = *guard {
                if rev == self.telemetry_revision {
                    return Arc::clone(cached);
                }
            }
        }
        let snapshot = Arc::new(self.build_own_telemetry());
        if let Ok(mut guard) = self.cached_telemetry.lock() {
            *guard = Some((self.telemetry_revision, Arc::clone(&snapshot)));
        }
        snapshot
    }

    /// Assemble a structured [`DeviceTelemetry`] and 31-plugin health snapshot
    /// using this host's installed desktop adapters.
    #[must_use]
    pub fn telemetry(&self) -> DeviceTelemetry {
        (*self.telemetry_arc()).clone()
    }

    fn build_own_telemetry(&self) -> DeviceTelemetry {
        let mut snapshot = DeviceTelemetry::default();
        let active = self.enabled_mask & !self.failed_mask;
        for &idx in &self.telemetry_indices {
            if (active & bit(idx)) != 0 {
                self.plugins[idx].telemetry(&mut snapshot);
            }
        }
        snapshot.plugins = Arc::clone(&self.slot_templates);
        snapshot
    }

    /// Assemble a structured [`DeviceTelemetry`] and 31-plugin health snapshot
    /// evaluated against `desktop`.
    #[must_use]
    pub fn telemetry_for(&self, desktop: &Desktop) -> DeviceTelemetry {
        if std::ptr::eq(desktop, &self.desktop) {
            return self.telemetry();
        }
        let mut snapshot = DeviceTelemetry::default();
        let active = self.enabled_mask & !self.failed_mask;
        for &idx in &self.telemetry_indices {
            if (active & bit(idx)) != 0 {
                self.plugins[idx].telemetry(&mut snapshot);
            }
        }
        let mut slots = Vec::with_capacity(self.plugins.len());
        for (idx, &meta) in self.metas.iter().enumerate() {
            let is_enabled = (self.enabled_mask & bit(idx)) != 0;
            let fault = self.failure_reasons[idx].as_deref();
            slots.push(slot_status_from_meta(
                meta,
                desktop,
                Some(is_enabled),
                fault,
            ));
        }
        snapshot.plugins = Arc::from(slots);
        snapshot
    }

    /// Retrieve on-demand remote SFTP credentials if the `sftp` plugin is
    /// currently enabled, healthy, and holds an active peer SFTP session.
    #[must_use]
    pub fn sftp_credentials(&self) -> Option<SftpCredentials> {
        if let Some(&idx) = self.name_index.get("sftp") {
            let active = self.enabled_mask & !self.failed_mask;
            if (active & bit(idx)) != 0 {
                return self.plugins[idx].sftp_credentials();
            }
            return None;
        }
        let active = self.enabled_mask & !self.failed_mask;
        for (idx, plugin) in self.plugins.iter().enumerate() {
            if (active & bit(idx)) != 0 {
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
        let mut active = self.implemented_mask & self.enabled_mask & !self.failed_mask;
        while active != 0 {
            let idx = active.trailing_zeros() as usize;
            active &= active - 1;
            if idx >= self.plugins.len() {
                continue;
            }
            let name = self.metas[idx].name;
            let outcome = invoke(
                self.plugins[idx].as_mut(),
                name,
                &self.device,
                &self.desktop,
                &self.config,
                Call::Connect,
            )
            .await;
            match outcome {
                Ok(output) => {
                    result.absorb(output);
                    self.reconcile_due(idx, Instant::now());
                }
                Err(error) => {
                    if is_fatal_plugin_error(&error) {
                        self.record_fault(idx, error.to_string());
                        self.next_due[idx] = None;
                    } else {
                        self.reconcile_due(idx, Instant::now());
                    }
                    result.errors.push(error);
                }
            }
            self.refresh_tick_bit(idx);
        }
        self.bump_revision();
        result
    }

    /// Dispatch one packet to every matching plugin.
    pub async fn dispatch(&mut self, packet: &Packet) -> Dispatch {
        let ptype = packet.ptype.as_str();
        let registered = if self.last_incoming.0 == ptype {
            self.last_incoming.1
        } else {
            let Some((&key, &mask)) = self.incoming_mask.get_key_value(ptype) else {
                return Dispatch::default();
            };
            self.last_incoming = (key, mask);
            mask
        };
        let matched_targets =
            registered & self.implemented_mask & self.enabled_mask & !self.failed_mask;
        if matched_targets == 0 {
            return Dispatch::default();
        }
        // Single-target fast path (99%+ of packet types): move `PluginOutput`
        // vectors straight into `Dispatch` with zero intermediate `Vec` merges.
        if matched_targets & (matched_targets - 1) == 0 {
            let idx = matched_targets.trailing_zeros() as usize;
            if idx >= self.plugins.len() {
                return Dispatch::default();
            }
            let name = self.metas[idx].name;
            let outcome = invoke(
                self.plugins[idx].as_mut(),
                name,
                &self.device,
                &self.desktop,
                &self.config,
                Call::Packet(packet),
            )
            .await;
            self.refresh_tick_bit(idx);
            return match outcome {
                Ok(output) => {
                    self.reconcile_due(idx, Instant::now());
                    if (matched_targets & self.telemetry_mask) != 0 {
                        self.bump_revision();
                    }
                    Dispatch {
                        packets: output.packets,
                        events: output.events,
                        transfers: output.transfers,
                        errors: Vec::new(),
                    }
                }
                Err(error) => {
                    let fatal = is_fatal_plugin_error(&error);
                    if fatal {
                        self.record_fault(idx, error.to_string());
                        self.next_due[idx] = None;
                    } else {
                        self.reconcile_due(idx, Instant::now());
                    }
                    if fatal || (matched_targets & self.telemetry_mask) != 0 {
                        self.bump_revision();
                    }
                    Dispatch {
                        packets: Vec::new(),
                        events: Vec::new(),
                        transfers: Vec::new(),
                        errors: vec![error],
                    }
                }
            };
        }

        let mut result = Dispatch::default();
        let mut targets = matched_targets;
        let mut had_fault = false;
        while targets != 0 {
            let idx = targets.trailing_zeros() as usize;
            targets &= targets - 1;
            if idx >= self.plugins.len() {
                continue;
            }
            let name = self.metas[idx].name;
            match invoke(
                self.plugins[idx].as_mut(),
                name,
                &self.device,
                &self.desktop,
                &self.config,
                Call::Packet(packet),
            )
            .await
            {
                Ok(output) => {
                    result.absorb(output);
                    self.reconcile_due(idx, Instant::now());
                }
                Err(error) => {
                    if is_fatal_plugin_error(&error) {
                        had_fault = true;
                        self.record_fault(idx, error.to_string());
                        self.next_due[idx] = None;
                    } else {
                        self.reconcile_due(idx, Instant::now());
                    }
                    result.errors.push(error);
                }
            }
            self.refresh_tick_bit(idx);
        }
        if had_fault || (matched_targets & self.telemetry_mask) != 0 {
            self.bump_revision();
        }
        result
    }

    /// Whether at least one active plugin currently has tick work.
    #[must_use]
    pub fn has_tick_work(&self) -> bool {
        let mut active =
            self.implemented_mask & self.enabled_mask & !self.failed_mask & self.tick_mask;
        while active != 0 {
            let idx = active.trailing_zeros() as usize;
            active &= active - 1;
            if idx < self.plugins.len() && self.plugins[idx].has_tick_work() {
                return true;
            }
        }
        false
    }

    /// Minimum adaptive tick interval across all active plugins, or `None` when
    /// every active plugin is completely event-driven and can sleep until the
    /// next inbound packet or outbound action.
    #[must_use]
    pub fn next_tick_interval(&self) -> Option<Duration> {
        let mut min_interval: Option<Duration> = None;
        let mut active =
            self.implemented_mask & self.enabled_mask & !self.failed_mask & self.tick_mask;
        while active != 0 {
            let idx = active.trailing_zeros() as usize;
            active &= active - 1;
            if idx >= self.plugins.len() {
                continue;
            }
            if let Some(interval) = self.plugins[idx].next_tick_interval() {
                if interval.is_zero() {
                    return Some(Duration::ZERO);
                }
                min_interval = Some(match min_interval {
                    Some(cur) => cur.min(interval),
                    None => interval,
                });
            }
        }
        min_interval
    }

    /// Compute the remaining delay until the earliest active plugin tick is due
    /// relative to `now`, or `None` when no active plugin requires periodic ticks.
    #[must_use]
    pub fn next_tick_delay_at(&self, now: Instant) -> Option<Duration> {
        let mut earliest: Option<Duration> = None;
        let mut active =
            self.implemented_mask & self.enabled_mask & !self.failed_mask & self.tick_mask;
        while active != 0 {
            let idx = active.trailing_zeros() as usize;
            active &= active - 1;
            if idx >= self.plugins.len() {
                continue;
            }
            let Some(interval) = self.plugins[idx].next_tick_interval() else {
                continue;
            };
            let wait = match self.next_due[idx] {
                Some(due) if interval > Duration::ZERO => {
                    due.saturating_duration_since(now).min(interval)
                }
                _ => interval,
            };
            if wait.is_zero() {
                return Some(Duration::ZERO);
            }
            earliest = Some(match earliest {
                Some(cur) => cur.min(wait),
                None => wait,
            });
        }
        earliest
    }

    /// Whether any active plugin currently has an urgent tick deadline (such
    /// as retry backoff or active child-process output polling) that must not
    /// be stretched by an event-driven desktop change watch.
    #[must_use]
    pub fn has_urgent_tick_work(&self) -> bool {
        let mut active =
            self.implemented_mask & self.enabled_mask & !self.failed_mask & self.tick_mask;
        while active != 0 {
            let idx = active.trailing_zeros() as usize;
            active &= active - 1;
            if idx < self.plugins.len() && self.plugins[idx].is_tick_urgent() {
                return true;
            }
        }
        false
    }

    /// Deadline-aware adaptive tick runner: invokes only active plugins whose
    /// per-plugin deadline has elapsed at `now` (or that request immediate
    /// `Duration::ZERO` flushing), advances their `next_due` deadlines from
    /// [`Plugin::next_tick_interval`], and returns the resulting [`Dispatch`]
    /// together with the delay until the next scheduled wakeup (`None` to sleep
    /// indefinitely until an event arrives).
    pub async fn on_tick_scheduled(&mut self, now: Instant) -> (Dispatch, Option<Duration>) {
        let mut result = Dispatch::default();
        let mut had_fault = false;
        let mut active =
            self.implemented_mask & self.enabled_mask & !self.failed_mask & self.tick_mask;
        while active != 0 {
            let idx = active.trailing_zeros() as usize;
            active &= active - 1;
            if idx >= self.plugins.len() || !self.plugins[idx].has_tick_work() {
                self.next_due[idx] = None;
                self.tick_mask &= !bit(idx);
                continue;
            }
            let Some(pre_interval) = self.plugins[idx].next_tick_interval() else {
                self.next_due[idx] = None;
                self.tick_mask &= !bit(idx);
                continue;
            };
            if !pre_interval.is_zero() {
                if let Some(due) = self.next_due[idx] {
                    // Only skip when `due` is still in the future AND within
                    // the plugin's current `pre_interval`. If the plugin
                    // shrunk its interval below the remaining wait, run now
                    // instead of spinning at `pre_interval`.
                    if now < due && due.saturating_duration_since(now) <= pre_interval {
                        continue;
                    }
                }
            }
            let name = self.metas[idx].name;
            match invoke(
                self.plugins[idx].as_mut(),
                name,
                &self.device,
                &self.desktop,
                &self.config,
                Call::Tick,
            )
            .await
            {
                Ok(output) => {
                    result.absorb(output);
                    self.next_due[idx] = self.plugins[idx]
                        .next_tick_interval()
                        .map(|next| now + next);
                    self.refresh_tick_bit(idx);
                }
                Err(error) => {
                    if is_fatal_plugin_error(&error) {
                        had_fault = true;
                        self.record_fault(idx, error.to_string());
                        self.next_due[idx] = None;
                    } else {
                        self.next_due[idx] = self.plugins[idx]
                            .next_tick_interval()
                            .map(|next| now + next);
                    }
                    result.errors.push(error);
                    self.refresh_tick_bit(idx);
                }
            }
        }
        if had_fault || result.has_effects() {
            self.bump_revision();
        }
        let next_delay = self.next_tick_delay_at(now);
        (result, next_delay)
    }

    /// Give every enabled plugin with active tick work a chance to originate
    /// packets immediately.
    ///
    /// Called once per session tick. A failing plugin is marked failed exactly
    /// as a failed packet call would be, so a broken timer path cannot spin.
    pub async fn on_tick(&mut self) -> Dispatch {
        let mut result = Dispatch::default();
        let mut had_fault = false;
        let mut active =
            self.implemented_mask & self.enabled_mask & !self.failed_mask & self.tick_mask;
        while active != 0 {
            let idx = active.trailing_zeros() as usize;
            active &= active - 1;
            if idx >= self.plugins.len() || !self.plugins[idx].has_tick_work() {
                self.next_due[idx] = None;
                self.tick_mask &= !bit(idx);
                continue;
            }
            let name = self.metas[idx].name;
            match invoke(
                self.plugins[idx].as_mut(),
                name,
                &self.device,
                &self.desktop,
                &self.config,
                Call::Tick,
            )
            .await
            {
                Ok(output) => {
                    result.absorb(output);
                    let finished = Instant::now();
                    self.next_due[idx] = self.plugins[idx]
                        .next_tick_interval()
                        .map(|next| finished + next);
                    self.refresh_tick_bit(idx);
                }
                Err(error) => {
                    if is_fatal_plugin_error(&error) {
                        had_fault = true;
                        self.record_fault(idx, error.to_string());
                        self.next_due[idx] = None;
                    } else {
                        let finished = Instant::now();
                        self.next_due[idx] = self.plugins[idx]
                            .next_tick_interval()
                            .map(|next| finished + next);
                    }
                    result.errors.push(error);
                    self.refresh_tick_bit(idx);
                }
            }
        }
        if had_fault || result.has_effects() {
            self.bump_revision();
        }
        result
    }

    /// Call `on_disconnect` on every enabled plugin, including plugins that
    /// failed earlier. A failed plugin still holds cleanup state, such as
    /// players it paused.
    pub async fn on_disconnect(&mut self) -> Dispatch {
        let mut result = Dispatch::default();
        let mut active = self.implemented_mask & self.enabled_mask;
        while active != 0 {
            let idx = active.trailing_zeros() as usize;
            active &= active - 1;
            if idx >= self.plugins.len() {
                continue;
            }
            let name = self.metas[idx].name;
            match invoke(
                self.plugins[idx].as_mut(),
                name,
                &self.device,
                &self.desktop,
                &self.config,
                Call::Disconnect,
            )
            .await
            {
                Ok(output) => result.absorb(output),
                Err(error) => result.errors.push(error),
            }
        }
        self.bump_revision();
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
        let Some(&idx) = self.name_index.get(plugin_name) else {
            result.errors.push(RuntimeError::PluginFailed {
                plugin: "unknown",
                source: PluginError::InvalidAction(format!("unknown plugin {plugin_name}")),
            });
            return result;
        };
        let meta = self.metas[idx];
        let mask = bit(idx);
        // Outbound actions require an implemented, non-faulted plugin that the
        // user has not explicitly disabled. Purely outbound sender actions on
        // asymmetric plugins (such as sending presenter pointer packets from a
        // host without a local presentation overlay) are permitted unless the
        // plugin was explicitly disabled.
        let is_enabled = (self.enabled_mask & mask) != 0;
        let is_user_disabled = (self.user_disabled_mask & mask) != 0;
        let is_failed = (self.failed_mask & mask) != 0;
        let allowed_outbound_sender =
            !is_enabled && !is_user_disabled && meta.desktop == DesktopRequirement::Presenter;
        if (self.implemented_mask & mask) == 0
            || is_failed
            || is_user_disabled
            || (!is_enabled && !allowed_outbound_sender)
        {
            result.errors.push(RuntimeError::PluginFailed {
                plugin: meta.name,
                source: PluginError::UnsupportedAction(meta.name),
            });
            return result;
        }
        let mut had_fault = false;
        match invoke(
            self.plugins[idx].as_mut(),
            meta.name,
            &self.device,
            &self.desktop,
            &self.config,
            Call::Action(action),
        )
        .await
        {
            Ok(output) => {
                result.absorb(output);
                self.reconcile_due(idx, Instant::now());
            }
            Err(error) => {
                if is_fatal_plugin_error(&error) {
                    had_fault = true;
                    self.record_fault(idx, error.to_string());
                    self.next_due[idx] = None;
                } else {
                    self.reconcile_due(idx, Instant::now());
                }
                result.errors.push(error);
            }
        }
        self.refresh_tick_bit(idx);
        if had_fault || (mask & self.telemetry_mask) != 0 {
            self.bump_revision();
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

    struct TelemetryAndTickProbe {
        meta: &'static PluginMeta,
        has_tick: bool,
        has_telem: bool,
        emit_on_next_tick: bool,
        tick_calls: Arc<Mutex<u32>>,
        telem_calls: Arc<Mutex<u32>>,
        charge: i32,
    }

    #[async_trait]
    impl Plugin for TelemetryAndTickProbe {
        fn meta(&self) -> &'static PluginMeta {
            self.meta
        }

        fn has_tick_work(&self) -> bool {
            self.has_tick
        }

        fn has_telemetry(&self) -> bool {
            self.has_telem
        }

        async fn on_packet(
            &mut self,
            _ctx: &mut PluginContext<'_>,
            _packet: &Packet,
        ) -> Result<PluginOutput, PluginError> {
            self.charge += 1;
            Ok(PluginOutput::new())
        }

        async fn on_tick(
            &mut self,
            _ctx: &mut PluginContext<'_>,
        ) -> Result<PluginOutput, PluginError> {
            *self.tick_calls.lock().unwrap() += 1;
            if self.emit_on_next_tick {
                self.charge += 10;
                Ok(PluginOutput::new().with_packet(ping()))
            } else {
                self.emit_on_next_tick = true;
                Ok(PluginOutput::new())
            }
        }

        fn telemetry(&self, out: &mut DeviceTelemetry) {
            *self.telem_calls.lock().unwrap() += 1;
            out.battery = Some(crate::telemetry::BatteryTelemetry {
                charge: Some(self.charge),
                charging: true,
                threshold_event: 0,
            });
        }
    }

    struct ProbeFactory {
        meta: &'static PluginMeta,
        has_tick: bool,
        has_telem: bool,
        tick_calls: Arc<Mutex<u32>>,
        telem_calls: Arc<Mutex<u32>>,
    }

    impl PluginFactory for ProbeFactory {
        fn meta(&self) -> &'static PluginMeta {
            self.meta
        }

        fn create(&self) -> Box<dyn Plugin> {
            Box::new(TelemetryAndTickProbe {
                meta: self.meta,
                has_tick: self.has_tick,
                has_telem: self.has_telem,
                emit_on_next_tick: false,
                tick_calls: Arc::clone(&self.tick_calls),
                telem_calls: Arc::clone(&self.telem_calls),
                charge: 50,
            })
        }
    }

    #[tokio::test]
    async fn telemetry_revision_caches_until_state_mutates_and_skips_inert_plugins() {
        let active_ticks = Arc::new(Mutex::new(0));
        let active_telem = Arc::new(Mutex::new(0));
        let inert_ticks = Arc::new(Mutex::new(0));
        let inert_telem = Arc::new(Mutex::new(0));

        let mut host = host(vec![
            Box::new(ProbeFactory {
                meta: meta("battery", PluginStatus::Implemented, &[types::PING]),
                has_tick: true,
                has_telem: true,
                tick_calls: Arc::clone(&active_ticks),
                telem_calls: Arc::clone(&active_telem),
            }),
            Box::new(ProbeFactory {
                meta: meta("inert", PluginStatus::Implemented, &[]),
                has_tick: false,
                has_telem: false,
                tick_calls: Arc::clone(&inert_ticks),
                telem_calls: Arc::clone(&inert_telem),
            }),
        ]);

        let rev0 = host.telemetry_revision();
        let snap1 = host.telemetry();
        let snap2 = host.telemetry();
        assert_eq!(snap1, snap2);
        assert_eq!(
            snap1.battery.as_ref().and_then(|b| b.charge),
            Some(50),
            "active telemetry plugin populates snapshot"
        );
        assert_eq!(
            *active_telem.lock().unwrap(),
            1,
            "second telemetry() call hits cached snapshot"
        );
        assert_eq!(
            *inert_telem.lock().unwrap(),
            0,
            "has_telemetry() == false is excluded from telemetry_indices"
        );

        // Idle tick with no effects keeps telemetry_revision stable and skips inert plugins.
        host.on_tick().await;
        assert_eq!(host.telemetry_revision(), rev0);
        assert_eq!(*active_ticks.lock().unwrap(), 1);
        assert_eq!(
            *inert_ticks.lock().unwrap(),
            0,
            "has_tick_work() == false is skipped during on_tick"
        );
        let _ = host.telemetry();
        assert_eq!(*active_telem.lock().unwrap(), 1);

        // Tick that emits an effect bumps telemetry_revision and invalidates cache.
        host.on_tick().await;
        assert!(host.telemetry_revision() > rev0);
        assert_eq!(*active_ticks.lock().unwrap(), 2);

        let snap3 = host.telemetry();
        assert_eq!(snap3.battery.as_ref().and_then(|b| b.charge), Some(60));
        assert_eq!(*active_telem.lock().unwrap(), 2);

        let rev1 = host.telemetry_revision();
        host.dispatch(&ping()).await;
        assert!(host.telemetry_revision() > rev1);
        let snap4 = host.telemetry();
        assert_eq!(snap4.battery.as_ref().and_then(|b| b.charge), Some(61));
    }

    struct AdaptiveTickPlugin {
        meta: &'static PluginMeta,
        interval: Arc<Mutex<Option<Duration>>>,
        ticks: Arc<Mutex<u32>>,
    }

    #[async_trait]
    impl Plugin for AdaptiveTickPlugin {
        fn meta(&self) -> &'static PluginMeta {
            self.meta
        }

        fn has_tick_work(&self) -> bool {
            self.interval.lock().unwrap().is_some()
        }

        fn next_tick_interval(&self) -> Option<Duration> {
            *self.interval.lock().unwrap()
        }

        async fn on_packet(
            &mut self,
            _ctx: &mut PluginContext<'_>,
            _packet: &Packet,
        ) -> Result<PluginOutput, PluginError> {
            Ok(PluginOutput::new().with_event(PluginEvent::Ping { message: None }))
        }

        async fn on_tick(
            &mut self,
            _ctx: &mut PluginContext<'_>,
        ) -> Result<PluginOutput, PluginError> {
            *self.ticks.lock().unwrap() += 1;
            Ok(PluginOutput::new())
        }
    }

    struct AdaptiveTickFactory {
        meta: &'static PluginMeta,
        interval: Arc<Mutex<Option<Duration>>>,
        ticks: Arc<Mutex<u32>>,
    }

    impl PluginFactory for AdaptiveTickFactory {
        fn meta(&self) -> &'static PluginMeta {
            self.meta
        }

        fn create(&self) -> Box<dyn Plugin> {
            Box::new(AdaptiveTickPlugin {
                meta: self.meta,
                interval: Arc::clone(&self.interval),
                ticks: Arc::clone(&self.ticks),
            })
        }
    }

    #[tokio::test]
    async fn adaptive_tick_scheduling_respects_deadlines_and_broadcast_incoming_mask() {
        let fast_interval = Arc::new(Mutex::new(Some(Duration::from_secs(1))));
        let slow_interval = Arc::new(Mutex::new(Some(Duration::from_secs(30))));
        let fast_ticks = Arc::new(Mutex::new(0));
        let slow_ticks = Arc::new(Mutex::new(0));

        let mut host = host(vec![
            Box::new(AdaptiveTickFactory {
                meta: meta("fast", PluginStatus::Implemented, &[types::PING]),
                interval: Arc::clone(&fast_interval),
                ticks: Arc::clone(&fast_ticks),
            }),
            Box::new(AdaptiveTickFactory {
                meta: meta("slow", PluginStatus::Implemented, &[types::PING]),
                interval: Arc::clone(&slow_interval),
                ticks: Arc::clone(&slow_ticks),
            }),
        ]);

        // Both plugins share incoming type `PING`; bitmask dispatch delivers to both.
        let dispatched = host.dispatch(&ping()).await;
        assert_eq!(dispatched.events.len(), 2);
        assert!(host.has_tick_work());
        assert_eq!(host.next_tick_interval(), Some(Duration::from_secs(1)));

        let t0 = Instant::now();
        let (_, delay0) = host.on_tick_scheduled(t0).await;
        assert_eq!(*fast_ticks.lock().unwrap(), 1);
        assert_eq!(*slow_ticks.lock().unwrap(), 1);
        assert_eq!(delay0, Some(Duration::from_secs(1)));

        // At t0 + 1s, only `fast` is due; `slow` (30s) must stay asleep.
        let (_, delay1) = host.on_tick_scheduled(t0 + Duration::from_secs(1)).await;
        assert_eq!(*fast_ticks.lock().unwrap(), 2);
        assert_eq!(*slow_ticks.lock().unwrap(), 1);
        assert_eq!(delay1, Some(Duration::from_secs(1)));

        // Once both become completely event-driven (`None`), host sleeps indefinitely.
        *fast_interval.lock().unwrap() = None;
        *slow_interval.lock().unwrap() = None;
        assert!(!host.has_tick_work());
        assert_eq!(host.next_tick_interval(), None);
        let (_, delay_idle) = host.on_tick_scheduled(t0 + Duration::from_secs(2)).await;
        assert_eq!(delay_idle, None);
    }

    #[tokio::test]
    async fn on_tick_and_shrunk_interval_clamp_next_tick_delay_immediately() {
        let interval = Arc::new(Mutex::new(Some(Duration::from_secs(30))));
        let ticks = Arc::new(Mutex::new(0));
        let mut host = host(vec![Box::new(AdaptiveTickFactory {
            meta: meta("clip", PluginStatus::Implemented, &[types::PING]),
            interval: Arc::clone(&interval),
            ticks: Arc::clone(&ticks),
        })]);

        let t0 = Instant::now();
        let (_, delay0) = host.on_tick_scheduled(t0).await;
        assert_eq!(delay0, Some(Duration::from_secs(30)));

        // Plugin shrinks its interval (e.g. entering 150ms urgent retry mode
        // after an event-driven tick): `next_tick_delay_at` must clamp to 150ms
        // immediately instead of returning the stale 30s deadline.
        *interval.lock().unwrap() = Some(Duration::from_millis(150));
        let delay_shrunk = host.next_tick_delay_at(t0);
        assert_eq!(delay_shrunk, Some(Duration::from_millis(150)));

        // Calling `on_tick_scheduled` at `t0 + 150ms` must actually execute
        // the plugin instead of spinning on a stale 30s `next_due`.
        let ticks_before = *ticks.lock().unwrap();
        let (_, delay_after_scheduled) = host
            .on_tick_scheduled(t0 + Duration::from_millis(150))
            .await;
        assert_eq!(*ticks.lock().unwrap(), ticks_before + 1);
        assert_eq!(delay_after_scheduled, Some(Duration::from_millis(150)));

        // `on_tick()` must also advance `next_due` using the new 150ms interval.
        let _ = host.on_tick().await;
        let delay_after = host.next_tick_delay_at(Instant::now());
        assert!(
            delay_after.is_some_and(|d| d <= Duration::from_millis(150)),
            "expected <=150ms after on_tick, got {delay_after:?}"
        );
    }
}
