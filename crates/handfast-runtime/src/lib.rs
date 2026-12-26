//! Plugin runtime for Handfast.
//!
//! The runtime owns the per-device plugin set, dispatches decoded packets and
//! isolates plugin failures. It knows nothing about sockets or concrete
//! plugins.

#![deny(missing_docs)]

pub mod config;
pub mod device;
pub mod error;
pub mod event;
pub mod host;
pub mod plugin;
pub mod telemetry;
pub mod transfer;

pub use config::{PluginConfig, PluginConfigSpec, RunCommandSpec, TokenizedCommand};
pub use device::Device;
pub use error::{PluginError, RuntimeError};
pub use event::{BatteryState, Event, LogLevel, PluginEvent};
pub use handfast_desktop::Desktop;
pub use host::{DeviceHost, Dispatch};
pub use plugin::{
    plugin_slots_from_metas, DesktopRequirement, Plugin, PluginAction, PluginContext,
    PluginFactory, PluginMeta, PluginOutput, PluginStatus, Registry, RemoteClickButton,
};
pub use telemetry::{
    BatteryTelemetry, ConnectivityTelemetry, ContactSummary, ContactsTelemetry, DeviceTelemetry,
    NotificationTelemetry, PluginSlotStatus, RemoteCommandItem, RemotePlayerTelemetry,
    RemoteSinkTelemetry, SftpCredentials, SftpTelemetry, SignalSubscription,
    SmsAttachmentTelemetry, SmsConversationSummary, SmsMessageItem, SmsTelemetry,
};
pub use transfer::Transfer;
