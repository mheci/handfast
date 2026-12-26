//! Browse files over KDE Connect SFTP (client & optional configured host server).
//!
//! Upstream KDE Connect desktop (`plugins/sftp/sftpplugin.cpp`) acts as an SFTP
//! **client**: it sends `kdeconnect.sftp.request {"startBrowsing": true}` and
//! the Android peer starts an internal SFTP server and replies with
//! `kdeconnect.sftp` carrying `ip`, `port`, `user`, `password`, `path`,
//! `multiPaths` and `pathNames` (or `errorMessage` on failure).
//!
//! Handfast supports both roles honestly:
//! - **Outbound client browsing**: [`PluginAction::SftpStartBrowsing`] (or
//!   [`SftpPlugin::request_browse`]) sends `{"startBrowsing": true}` and parses
//!   incoming `kdeconnect.sftp` responses into [`SftpRemoteSession`] with
//!   redacted credentials (never logged or printed in [`std::fmt::Debug`]).
//! - **Inbound host serving**: If a peer sends `kdeconnect.sftp.request` with
//!   `startBrowsing: true` (or legacy `start: true`), Handfast only starts a
//!   server when explicitly configured with `[sftp] root` and an [`SftpServer`]
//!   backend; otherwise it replies honestly with `serverRunning: false` and an
//!   `errorMessage`. On session disconnect, any running server is stopped and
//!   cached remote credentials are cleared.

use std::time::Duration;

use async_trait::async_trait;
use handfast_proto::{types, Packet};
use handfast_runtime::{
    DeviceTelemetry, LogLevel, Plugin, PluginAction, PluginContext, PluginError, PluginEvent,
    PluginFactory, PluginMeta, PluginOutput, SftpCredentials, SftpTelemetry,
};
use serde_json::{Map, Value};
use zeroize::Zeroize;

use crate::helpers;
use crate::roster;

/// Key under `[sftp]` naming the served directory.
pub const ROOT_KEY: &str = "root";

/// Key under `[sftp]` naming the login user reported to the phone.
pub const USER_KEY: &str = "user";

/// Longest accepted error message sent to or stored from the peer.
const MAX_ERROR_BYTES: usize = 512;

/// Maximum number of `multiPaths` accepted from a peer.
const MAX_MULTI_PATHS: usize = 32;

/// Maximum length of string fields accepted in an incoming `kdeconnect.sftp` body.
const MAX_FIELD_BYTES: usize = 512;

/// Remote SFTP connection details reported by the peer phone.
///
/// The session password is redacted from [`std::fmt::Debug`] and cleared on drop.
#[derive(Clone, PartialEq, Eq)]
pub struct SftpRemoteSession {
    /// IP address advertised by the peer, if provided in the packet body.
    pub ip: Option<String>,
    /// TCP port of the peer's SFTP server.
    pub port: u16,
    /// Login username for the peer's SFTP server.
    pub user: String,
    password: String,
    /// Root path advertised by the peer.
    pub path: String,
    /// Exposed root paths on the peer.
    pub multi_paths: Vec<String>,
    /// Display labels corresponding to `multi_paths`.
    pub path_names: Vec<String>,
}

impl SftpRemoteSession {
    /// Ephemeral one-session password supplied by the peer.
    #[must_use]
    pub fn password(&self) -> &str {
        &self.password
    }
}

impl std::fmt::Debug for SftpRemoteSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SftpRemoteSession")
            .field("ip", &self.ip)
            .field("port", &self.port)
            .field("user", &self.user)
            .field("password", &"<redacted>")
            .field("path", &self.path)
            .field("multi_paths", &self.multi_paths)
            .field("path_names", &self.path_names)
            .finish()
    }
}

impl Drop for SftpRemoteSession {
    fn drop(&mut self) {
        self.password.zeroize();
    }
}

/// Result of trying to start the local SFTP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SftpStart {
    /// The server is listening.
    Running {
        /// Login user.
        user: String,
        /// TCP port.
        port: u16,
        /// Directory served, as an absolute path.
        path: String,
    },
    /// The server could not be started; the reason is shown to the user.
    Failed(String),
}

/// Starts and stops the SFTP server. Tests substitute a fake.
#[async_trait]
pub trait SftpServer: Send + Sync {
    /// Start serving `root` as `user`.
    async fn start(&self, root: &str, user: &str) -> SftpStart;

    /// Stop the server. Harmless when it is not running.
    async fn stop(&self);
}

/// Coordinates KDE Connect SFTP client browsing and optional host serving.
pub struct SftpPlugin {
    server: Option<std::sync::Arc<dyn SftpServer>>,
    running: Option<SftpStart>,
    browse_queued: bool,
    remote_session: Option<SftpRemoteSession>,
    remote_error: Option<String>,
}

impl std::fmt::Debug for SftpPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SftpPlugin")
            .field("configured", &self.server.is_some())
            .field("running", &self.running.is_some())
            .field("has_remote_session", &self.remote_session.is_some())
            .field("remote_error", &self.remote_error)
            .finish()
    }
}

impl SftpPlugin {
    /// Create an SFTP plugin with no local server backend.
    #[must_use]
    pub fn new() -> Self {
        Self {
            server: None,
            running: None,
            browse_queued: false,
            remote_session: None,
            remote_error: None,
        }
    }

    /// Create an SFTP plugin over a server backend.
    #[must_use]
    pub fn with_server(server: std::sync::Arc<dyn SftpServer>) -> Self {
        Self {
            server: Some(server),
            running: None,
            browse_queued: false,
            remote_session: None,
            remote_error: None,
        }
    }

    /// Whether a local server is currently running.
    #[must_use]
    pub fn is_running(&self) -> bool {
        matches!(self.running, Some(SftpStart::Running { .. }))
    }

    /// The port the local server is listening on, when it is running.
    #[must_use]
    pub fn port(&self) -> Option<u16> {
        match &self.running {
            Some(SftpStart::Running { port, .. }) => Some(*port),
            _ => None,
        }
    }

    /// Remote SFTP server details reported by the peer phone, if active.
    #[must_use]
    pub const fn remote_session(&self) -> Option<&SftpRemoteSession> {
        self.remote_session.as_ref()
    }

    /// Last `errorMessage` reported by the peer phone, if any.
    #[must_use]
    pub fn remote_error(&self) -> Option<&str> {
        self.remote_error.as_deref()
    }

    /// Queue an outbound `kdeconnect.sftp.request {"startBrowsing": true}`
    /// packet for the next tick.
    pub fn request_browse(&mut self) {
        self.browse_queued = true;
    }

    fn session_display_paths(session: &SftpRemoteSession) -> Vec<(String, String)> {
        if session.multi_paths.is_empty() {
            return vec![("Storage".to_string(), session.path.clone())];
        }
        session
            .multi_paths
            .iter()
            .enumerate()
            .map(|(idx, path)| {
                let label = session
                    .path_names
                    .get(idx)
                    .cloned()
                    .unwrap_or_else(|| path.clone());
                (label, path.clone())
            })
            .collect()
    }

    fn browse_request_packet() -> Result<Packet, PluginError> {
        helpers::packet_bool(types::SFTP_REQUEST, "startBrowsing", true)
    }

    /// Build the reply for an inbound start or stop request.
    fn reply(state: &Option<SftpStart>) -> Option<Packet> {
        let mut body = Map::with_capacity(6);
        match state {
            Some(SftpStart::Running { user, port, path }) => {
                body.insert("serverRunning".to_string(), Value::Bool(true));
                body.insert("user".to_string(), Value::String(user.clone()));
                body.insert("port".to_string(), Value::from(*port));
                body.insert("path".to_string(), Value::String(path.clone()));
                body.insert(
                    "multiPaths".to_string(),
                    Value::Array(vec![Value::String(path.clone())]),
                );
                body.insert(
                    "pathNames".to_string(),
                    Value::Array(vec![Value::String("Handfast".to_string())]),
                );
            }
            Some(SftpStart::Failed(message)) => {
                body.insert("serverRunning".to_string(), Value::Bool(false));
                let message: String = message.chars().take(MAX_ERROR_BYTES).collect();
                body.insert("errorMessage".to_string(), Value::String(message));
            }
            None => {
                body.insert("serverRunning".to_string(), Value::Bool(false));
            }
        }
        Packet::from_map(types::SFTP, body).ok()
    }

    fn handle_incoming_sftp(&mut self, body: &Map<String, Value>) -> PluginOutput {
        if let Some(err) = body.get("errorMessage").and_then(Value::as_str) {
            let clean: String = err
                .chars()
                .filter(|ch| !ch.is_control())
                .take(MAX_ERROR_BYTES)
                .collect();
            self.remote_session = None;
            self.remote_error = Some(clean.clone());
            return PluginOutput::new().with_event(PluginEvent::Log {
                level: LogLevel::Warn,
                message: format!("peer SFTP server reported an error: {clean}"),
            });
        }
        if body.get("serverRunning").and_then(Value::as_bool) == Some(false) {
            self.remote_session = None;
            return PluginOutput::new().with_event(PluginEvent::Log {
                level: LogLevel::Info,
                message: "peer SFTP server is not running".to_string(),
            });
        }
        let Some(port) = body
            .get("port")
            .and_then(|val| {
                val.as_u64()
                    .or_else(|| val.as_str().and_then(|s| s.parse::<u64>().ok()))
            })
            .and_then(|p| u16::try_from(p).ok())
            .filter(|&p| p != 0)
        else {
            return PluginOutput::new().with_event(PluginEvent::Log {
                level: LogLevel::Warn,
                message: "discarding peer SFTP response without a valid port".to_string(),
            });
        };
        let Some(user) = body.get("user").and_then(Value::as_str).filter(|u| {
            !u.is_empty() && u.len() <= MAX_FIELD_BYTES && !u.chars().any(char::is_control)
        }) else {
            return PluginOutput::new().with_event(PluginEvent::Log {
                level: LogLevel::Warn,
                message: "discarding peer SFTP response without a valid user".to_string(),
            });
        };
        let password = body
            .get("password")
            .and_then(Value::as_str)
            .filter(|p| p.len() <= MAX_FIELD_BYTES && !p.chars().any(char::is_control))
            .unwrap_or_default()
            .to_string();
        let ip = body
            .get("ip")
            .and_then(Value::as_str)
            .filter(|s| {
                !s.is_empty() && s.len() <= MAX_FIELD_BYTES && !s.chars().any(char::is_control)
            })
            .map(str::to_string);
        let multi_paths: Vec<String> = body
            .get("multiPaths")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|s| {
                        !s.is_empty()
                            && s.len() <= MAX_FIELD_BYTES
                            && !s.chars().any(char::is_control)
                    })
                    .take(MAX_MULTI_PATHS)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let path_names: Vec<String> = body
            .get("pathNames")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|s| {
                        !s.is_empty()
                            && s.len() <= MAX_FIELD_BYTES
                            && !s.chars().any(char::is_control)
                    })
                    .take(MAX_MULTI_PATHS)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let path = body
            .get("path")
            .and_then(Value::as_str)
            .filter(|s| {
                !s.is_empty() && s.len() <= MAX_FIELD_BYTES && !s.chars().any(char::is_control)
            })
            .map(str::to_string)
            .or_else(|| multi_paths.first().cloned())
            .unwrap_or_else(|| "/".to_string());

        let roots = multi_paths.len().max(1);
        self.remote_error = None;
        self.remote_session = Some(SftpRemoteSession {
            ip,
            port,
            user: user.to_string(),
            password,
            path,
            multi_paths,
            path_names,
        });
        PluginOutput::new().with_event(PluginEvent::Log {
            level: LogLevel::Info,
            message: format!("peer SFTP server ready on port {port} ({roots} root(s))"),
        })
    }
}

impl Default for SftpPlugin {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Plugin for SftpPlugin {
    fn meta(&self) -> &'static PluginMeta {
        &roster::SFTP
    }

    fn has_tick_work(&self) -> bool {
        self.browse_queued
    }

    fn next_tick_interval(&self) -> Option<Duration> {
        if self.browse_queued {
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
        if !self.browse_queued {
            return Some(Ok(PluginOutput::new()));
        }
        self.browse_queued = false;
        Some(Self::browse_request_packet().map(|p| PluginOutput::new().with_packet(p)))
    }

    async fn on_tick(&mut self, _ctx: &mut PluginContext<'_>) -> Result<PluginOutput, PluginError> {
        if !self.browse_queued {
            return Ok(PluginOutput::new());
        }
        self.browse_queued = false;
        Ok(PluginOutput::new().with_packet(Self::browse_request_packet()?))
    }

    fn try_on_action(
        &mut self,
        _ctx: &mut PluginContext<'_>,
        action: &PluginAction,
    ) -> Option<Result<PluginOutput, PluginError>> {
        Some(match action {
            PluginAction::SftpStartBrowsing => {
                Self::browse_request_packet().map(|p| PluginOutput::new().with_packet(p))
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
            PluginAction::SftpStartBrowsing => {
                Ok(PluginOutput::new().with_packet(Self::browse_request_packet()?))
            }
            _ => Err(PluginError::UnsupportedAction(self.meta().name)),
        }
    }

    async fn on_disconnect(
        &mut self,
        _ctx: &mut PluginContext<'_>,
    ) -> Result<PluginOutput, PluginError> {
        if self.is_running() {
            if let Some(server) = &self.server {
                server.stop().await;
            }
        }
        self.running = None;
        self.browse_queued = false;
        self.remote_session = None;
        self.remote_error = None;
        Ok(PluginOutput::new())
    }

    fn telemetry(&self, telemetry: &mut DeviceTelemetry) {
        if let Some(session) = &self.remote_session {
            let paths = Self::session_display_paths(session);
            telemetry.sftp = SftpTelemetry {
                running: true,
                host: session.ip.clone(),
                port: Some(session.port),
                user: Some(session.user.clone()),
                paths,
                last_error: self.remote_error.clone(),
            };
        } else {
            telemetry.sftp = SftpTelemetry {
                running: false,
                host: None,
                port: None,
                user: None,
                paths: Vec::new(),
                last_error: self.remote_error.clone(),
            };
        }
    }

    fn sftp_credentials(&self) -> Option<SftpCredentials> {
        let session = self.remote_session.as_ref()?;
        Some(SftpCredentials {
            host: session.ip.clone(),
            port: session.port,
            user: session.user.clone(),
            password: session.password().to_string(),
            paths: Self::session_display_paths(session),
        })
    }

    fn try_on_packet(
        &mut self,
        _ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Option<Result<PluginOutput, PluginError>> {
        if packet.ptype == types::SFTP {
            return Some(Ok(self.handle_incoming_sftp(&packet.body)));
        }
        if packet.ptype != types::SFTP_REQUEST {
            return Some(Ok(PluginOutput::new()));
        }
        None
    }

    async fn on_packet(
        &mut self,
        ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Result<PluginOutput, PluginError> {
        if packet.ptype == types::SFTP {
            return Ok(self.handle_incoming_sftp(&packet.body));
        }
        if packet.ptype != types::SFTP_REQUEST {
            return Ok(PluginOutput::new());
        }

        // Upstream sends `{"startBrowsing": true}`; also accept `{"start": bool}`.
        let start = packet
            .body
            .get("startBrowsing")
            .and_then(Value::as_bool)
            .or_else(|| packet.body.get("start").and_then(Value::as_bool))
            .unwrap_or(false);

        if !start {
            if let Some(server) = &self.server {
                server.stop().await;
            }
            let was_running = self.running.take().is_some();
            return Ok(PluginOutput::new()
                .with_optional_packet(SftpPlugin::reply(&None))
                .with_event(PluginEvent::Log {
                    level: LogLevel::Info,
                    message: if was_running {
                        "SFTP server stopped at the peer's request".to_string()
                    } else {
                        "peer asked to stop an SFTP server that was not running".to_string()
                    },
                }));
        }

        let Some(server) = &self.server else {
            let state = Some(SftpStart::Failed(
                "SFTP is not configured on this host: set [sftp] root in plugins.toml".to_string(),
            ));
            self.running = state.clone();
            return Ok(PluginOutput::new()
                .with_optional_packet(SftpPlugin::reply(&state))
                .with_event(PluginEvent::Log {
                    level: LogLevel::Warn,
                    message: "peer asked for SFTP but [sftp] root is not configured".to_string(),
                }));
        };

        let root = ctx.config.get(roster::SFTP.name, ROOT_KEY).unwrap_or("");
        let user = ctx
            .config
            .get(roster::SFTP.name, USER_KEY)
            .unwrap_or("handfast");
        if root.trim().is_empty() {
            let state = Some(SftpStart::Failed(
                "SFTP is not configured on this host: set [sftp] root in plugins.toml".to_string(),
            ));
            self.running = state.clone();
            return Ok(PluginOutput::new().with_optional_packet(SftpPlugin::reply(&state)));
        }

        let result = server.start(root, user).await;
        let mut output = PluginOutput::new();
        output = output.with_optional_packet(SftpPlugin::reply(&Some(result.clone())));
        match &result {
            SftpStart::Running { port, path, .. } => {
                output = output.with_event(PluginEvent::Log {
                    level: LogLevel::Info,
                    message: format!("SFTP serving {path} on port {port}"),
                });
            }
            SftpStart::Failed(message) => {
                output = output.with_event(PluginEvent::Log {
                    level: LogLevel::Warn,
                    message: format!("SFTP did not start: {message}"),
                });
            }
        }
        self.running = Some(result);
        Ok(output)
    }
}

/// Wraps a [`handfast_desktop::backends::sftp`] backend as an [`SftpServer`].
pub struct DesktopSftpServer {
    backend: std::sync::Arc<dyn handfast_desktop::backends::sftp::SftpServerBackend>,
}

impl std::fmt::Debug for DesktopSftpServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DesktopSftpServer")
    }
}

impl DesktopSftpServer {
    /// Wrap a backend.
    #[must_use]
    pub fn new(
        backend: std::sync::Arc<dyn handfast_desktop::backends::sftp::SftpServerBackend>,
    ) -> Self {
        Self { backend }
    }
}

#[async_trait]
impl SftpServer for DesktopSftpServer {
    async fn start(&self, root: &str, user: &str) -> SftpStart {
        let request = handfast_desktop::backends::sftp::ServerRequest {
            root: root.to_string(),
            user: user.to_string(),
        };
        match self.backend.start(&request).await {
            Ok(port) => SftpStart::Running {
                user: user.to_string(),
                port,
                path: root.to_string(),
            },
            Err(error) => SftpStart::Failed(error.to_string()),
        }
    }

    async fn stop(&self) {
        self.backend.stop().await;
    }
}

/// Builds [`SftpPlugin`] instances.
#[derive(Clone, Default)]
pub struct SftpFactory {
    server: Option<std::sync::Arc<dyn SftpServer>>,
}

impl std::fmt::Debug for SftpFactory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SftpFactory")
            .field("configured", &self.server.is_some())
            .finish()
    }
}

impl SftpFactory {
    /// A factory with no backend: inbound start requests are refused honestly,
    /// while outbound phone browsing (`startBrowsing`) works everywhere.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A factory that starts a real server when configured.
    #[must_use]
    pub fn with_server(server: std::sync::Arc<dyn SftpServer>) -> Self {
        Self {
            server: Some(server),
        }
    }
}

impl PluginFactory for SftpFactory {
    fn meta(&self) -> &'static PluginMeta {
        &roster::SFTP
    }

    fn create(&self) -> Box<dyn Plugin> {
        match &self.server {
            Some(server) => Box::new(SftpPlugin::with_server(std::sync::Arc::clone(server))),
            None => Box::new(SftpPlugin::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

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

    struct FakeServer {
        result: SftpStart,
        starts: Mutex<Vec<(String, String)>>,
        stops: AtomicUsize,
    }

    #[async_trait]
    impl SftpServer for FakeServer {
        async fn start(&self, root: &str, user: &str) -> SftpStart {
            self.starts
                .lock()
                .unwrap()
                .push((root.to_string(), user.to_string()));
            self.result.clone()
        }

        async fn stop(&self) {
            self.stops.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn fake(result: SftpStart) -> Arc<FakeServer> {
        Arc::new(FakeServer {
            result,
            starts: Mutex::new(Vec::new()),
            stops: AtomicUsize::new(0),
        })
    }

    async fn send_ptype(
        plugin: &mut SftpPlugin,
        config: &PluginConfig,
        ptype: &str,
        body: Value,
    ) -> PluginOutput {
        let desktop = MockDesktop::new().desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config,
        };
        let packet = Packet::from_body(ptype, &body).unwrap();
        plugin.on_packet(&mut ctx, &packet).await.unwrap()
    }

    async fn send(plugin: &mut SftpPlugin, config: &PluginConfig, body: Value) -> PluginOutput {
        send_ptype(plugin, config, types::SFTP_REQUEST, body).await
    }

    fn configured() -> PluginConfig {
        let mut config = PluginConfig::new();
        config.insert("sftp", "root", "/home/alice/Public");
        config.insert("sftp", "user", "alice");
        config
    }

    #[test]
    fn the_roster_entry_supports_client_and_server_directions() {
        assert_eq!(roster::SFTP.status, PluginStatus::Implemented);
        assert!(roster::SFTP.incoming.contains(&types::SFTP));
        assert!(roster::SFTP.incoming.contains(&types::SFTP_REQUEST));
        assert!(roster::SFTP.outgoing.contains(&types::SFTP_REQUEST));
        assert!(roster::SFTP.outgoing.contains(&types::SFTP));
    }

    #[tokio::test]
    async fn start_browsing_action_sends_upstream_request_and_parses_redacted_session() {
        let desktop = MockDesktop::new().desktop();
        let device = device();
        let config = PluginConfig::new();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: &config,
        };
        let mut plugin = SftpPlugin::new();

        let req = plugin
            .on_action(&mut ctx, &PluginAction::SftpStartBrowsing)
            .await
            .unwrap();
        assert_eq!(req.packets.len(), 1);
        assert_eq!(req.packets[0].ptype, types::SFTP_REQUEST);
        assert_eq!(req.packets[0].body.get("startBrowsing"), Some(&json!(true)));

        let reply = send_ptype(
            &mut plugin,
            &config,
            types::SFTP,
            json!({
                "ip": "192.168.1.42",
                "port": 1739,
                "user": "kdeconnect",
                "password": "top-secret-ephemeral-pw",
                "multiPaths": ["/storage/emulated/0"],
                "pathNames": ["Primary storage"],
            }),
        )
        .await;

        let session = plugin.remote_session().expect("parsed session");
        assert_eq!(session.port, 1739);
        assert_eq!(session.user, "kdeconnect");
        assert_eq!(session.password(), "top-secret-ephemeral-pw");
        assert_eq!(session.path, "/storage/emulated/0");
        assert!(!format!("{session:?}").contains("top-secret-ephemeral-pw"));
        for event in &reply.events {
            if let PluginEvent::Log { message, .. } = event {
                assert!(!message.contains("top-secret-ephemeral-pw"));
            }
        }

        // Disconnect clears cached remote credentials.
        plugin.on_disconnect(&mut ctx).await.unwrap();
        assert!(plugin.remote_session().is_none());
    }

    #[tokio::test]
    async fn start_browsing_or_start_serves_the_configured_root_and_disconnect_stops() {
        let server = fake(SftpStart::Running {
            user: "alice".to_string(),
            port: 51234,
            path: "/home/alice/Public".to_string(),
        });
        let mut plugin = SftpPlugin::with_server(Arc::clone(&server) as Arc<dyn SftpServer>);
        let config = configured();

        let output = send(&mut plugin, &config, json!({ "startBrowsing": true })).await;
        assert_eq!(output.packets.len(), 1);
        let body = &output.packets[0].body;
        assert_eq!(body.get("serverRunning"), Some(&json!(true)));
        assert_eq!(body.get("user"), Some(&json!("alice")));
        assert_eq!(body.get("port"), Some(&json!(51234)));
        assert_eq!(body.get("path"), Some(&json!("/home/alice/Public")));
        assert_eq!(body.get("multiPaths"), Some(&json!(["/home/alice/Public"])));
        assert_eq!(body.get("pathNames"), Some(&json!(["Handfast"])));
        assert!(plugin.is_running());

        let desktop = MockDesktop::new().desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: &config,
        };
        plugin.on_disconnect(&mut ctx).await.unwrap();
        assert_eq!(server.stops.load(Ordering::SeqCst), 1);
        assert!(!plugin.is_running());
    }

    #[tokio::test]
    async fn an_unconfigured_root_is_refused_with_a_reason() {
        let mut plugin = SftpPlugin::new();
        let output = send(
            &mut plugin,
            &PluginConfig::new(),
            json!({ "startBrowsing": true }),
        )
        .await;
        let body = &output.packets[0].body;
        assert_eq!(body.get("serverRunning"), Some(&json!(false)));
        assert!(body
            .get("errorMessage")
            .and_then(Value::as_str)
            .unwrap()
            .contains("not configured"));
        assert!(!plugin.is_running());
    }

    #[tokio::test]
    async fn a_backend_without_sshd_reports_failure() {
        let server = fake(SftpStart::Failed("sshd is not installed".to_string()));
        let mut plugin = SftpPlugin::with_server(Arc::clone(&server) as Arc<dyn SftpServer>);
        let config = configured();
        let output = send(&mut plugin, &config, json!({ "start": true })).await;

        let body = &output.packets[0].body;
        assert_eq!(body.get("serverRunning"), Some(&json!(false)));
        assert_eq!(
            body.get("errorMessage"),
            Some(&json!("sshd is not installed"))
        );
        assert!(!plugin.is_running());
    }

    #[tokio::test]
    async fn a_root_present_in_config_but_empty_is_refused() {
        let server = fake(SftpStart::Running {
            user: "alice".to_string(),
            port: 1,
            path: "/".to_string(),
        });
        let mut plugin = SftpPlugin::with_server(Arc::clone(&server) as Arc<dyn SftpServer>);
        let mut config = PluginConfig::new();
        config.insert("sftp", "root", "   ");
        let output = send(&mut plugin, &config, json!({ "start": true })).await;
        assert_eq!(
            output.packets[0].body.get("serverRunning"),
            Some(&json!(false))
        );
        assert!(server.starts.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_stop_request_stops_the_server() {
        let server = fake(SftpStart::Running {
            user: "alice".to_string(),
            port: 51234,
            path: "/home/alice/Public".to_string(),
        });
        let mut plugin = SftpPlugin::with_server(Arc::clone(&server) as Arc<dyn SftpServer>);
        let config = configured();
        send(&mut plugin, &config, json!({ "start": true })).await;

        let output = send(&mut plugin, &config, json!({ "start": false })).await;
        assert_eq!(
            output.packets[0].body.get("serverRunning"),
            Some(&json!(false))
        );
        assert_eq!(server.stops.load(Ordering::SeqCst), 1);
        assert!(!plugin.is_running());
    }

    #[tokio::test]
    async fn every_reply_states_whether_the_server_is_running() {
        for body in [
            json!({ "startBrowsing": true }),
            json!({ "start": true }),
            json!({ "start": false }),
            json!({}),
        ] {
            let mut plugin = SftpPlugin::new();
            let output = send(&mut plugin, &PluginConfig::new(), body).await;
            assert_eq!(output.packets.len(), 1);
            assert!(output.packets[0].body.contains_key("serverRunning"));
        }
    }

    #[tokio::test]
    async fn sftp_rejects_control_chars_and_accepts_numeric_string_ports() {
        let mut plugin = SftpPlugin::new();
        let desktop = MockDesktop::new().desktop();
        let dev = device();
        let mut ctx = PluginContext {
            device: &dev,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };

        // Control chars in user or port out of range are rejected.
        for bad in [
            json!({ "ip": "192.168.1.2", "port": 1739, "user": "root\ninject" }),
            json!({ "ip": "192.168.1.2", "port": 0, "user": "kdeconnect" }),
            json!({ "ip": "192.168.1.2", "port": 70000, "user": "kdeconnect" }),
        ] {
            let pkt = Packet::from_body(types::SFTP, &bad).unwrap();
            plugin.on_packet(&mut ctx, &pkt).await.unwrap();
            assert!(plugin.remote_session().is_none());
        }

        // String-encoded valid u16 port is accepted, and control-char multiPaths are filtered.
        let ok_pkt = Packet::from_body(
            types::SFTP,
            &json!({
                "ip": "192.168.1.2",
                "port": "1739",
                "user": "kdeconnect",
                "password": "pw",
                "multiPaths": ["/storage/emulated/0", "/bad\0path"],
                "pathNames": ["Storage", "Bad\nLabel"],
            }),
        )
        .unwrap();
        plugin.on_packet(&mut ctx, &ok_pkt).await.unwrap();
        let sess = plugin.remote_session().expect("valid session");
        assert_eq!(sess.port, 1739);
        assert_eq!(sess.multi_paths, vec!["/storage/emulated/0"]);
        assert_eq!(sess.path_names, vec!["Storage"]);
    }
}
