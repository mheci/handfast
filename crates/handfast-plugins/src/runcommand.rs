//! Execute configured commands when the paired phone asks.
//!
//! This is the only plugin in the roster that can change the host by running a
//! program, so its defaults are the point of it. A phone that is paired is
//! still a device in a pocket: it should not be able to name an arbitrary
//! command and have it run.
//!
//! Upstream stores a JSON map of `key -> {"name": ..., "command": ...}` in the
//! plugin config and executes the command for a matching key. Handfast keeps
//! the same wire format — `kdeconnect.runcommand` carries `commandList`, and
//! `kdeconnect.runcommand.request` carries `key` — but the allowlist lives in
//! `plugins.toml`:
//!
//! ```toml
//! [runcommand]
//! commands = "lock:loginctl lock-session,music:playerctl play-pause"
//! ```
//!
//! Each entry is `key:command`. The command is **not** run through a shell: it
//! is split on whitespace and executed directly, so a key can never become a
//! command-injection vector even if the allowlist is written loosely. A
//! missing or empty `commands` key means nothing is executable.
//!
//! Output is streamed back as `kdeconnect.runcommand.output` in the three
//! shapes upstream sends: `commandStarted`, `commandOutput` (batches of five
//! lines) and `commandFinished` with an exit code.

use std::collections::BTreeMap;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use handfast_proto::{types, Packet};
use handfast_runtime::{
    LogLevel, Plugin, PluginContext, PluginError, PluginEvent, PluginFactory, PluginMeta,
    PluginOutput,
};
use serde_json::{Map, Value};
use tokio::process::Command;
use tokio::sync::mpsc;

use crate::roster;

/// Lines per `commandOutput` packet. Upstream batches five at a time.
const OUTPUT_BATCH: usize = 5;

/// Largest accepted command key, in bytes.
const MAX_KEY_BYTES: usize = 128;

/// Longest single output line forwarded to the phone, in bytes.
///
/// A command that prints a megabyte on one line would otherwise produce a
/// packet the peer cannot decode.
const MAX_LINE_BYTES: usize = 1024;

/// Maximum number of commands executing concurrently for one paired peer.
const MAX_RUNNING_COMMANDS: usize = 8;

/// Maximum queued output packets buffered between ticks.
const MAX_QUEUED_OUTPUT: usize = 256;

/// One configured command, tokenized into an executable and direct arguments.
pub type ConfiguredCommand = handfast_runtime::TokenizedCommand;

/// Why a command request was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunCommandError {
    /// The key is not in the allowlist.
    NotAllowed,
    /// The key was empty or oversized.
    InvalidKey,
    /// The configured command could not be parsed into a program and arguments.
    InvalidCommand,
}

impl std::fmt::Display for RunCommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAllowed => f.write_str("command key is not in the allowlist"),
            Self::InvalidKey => f.write_str("unusable command key"),
            Self::InvalidCommand => f.write_str("configured command could not be parsed"),
        }
    }
}

impl std::error::Error for RunCommandError {}

/// Parse the `commands` allowlist value into tokenized commands via
/// [`handfast_runtime::PluginConfig`].
#[must_use]
pub fn parse_commands(configured: &str) -> Vec<ConfiguredCommand> {
    let mut config = handfast_runtime::PluginConfig::new();
    config.insert(roster::RUNCOMMAND.name, "commands", configured);
    config.tokenized_run_commands()
}

/// The `commandList` payload: a JSON object rendered as a string, exactly as
/// upstream's KConfig-backed plugin sends it.
fn command_list(commands: &[ConfiguredCommand]) -> Result<String, PluginError> {
    let mut map = Map::with_capacity(commands.len());
    for command in commands {
        let mut entry = Map::with_capacity(2);
        entry.insert("name".to_string(), Value::String(command.name.clone()));
        entry.insert(
            "command".to_string(),
            Value::String(
                format!("{} {}", command.program, command.args.join(" "))
                    .trim()
                    .to_string(),
            ),
        );
        map.insert(command.key.clone(), Value::Object(entry));
    }
    serde_json::to_string(&Value::Object(map))
        .map_err(|error| PluginError::InvalidPacket(error.to_string()))
}

/// One running command, tracked so `stop` can terminate it and output pipes
/// always flush before `commandFinished` is emitted.
struct Running {
    child: tokio::process::Child,
    exit_code: Option<i32>,
    readers: Vec<tokio::task::JoinHandle<()>>,
}

/// Runs allowlisted commands on request.
pub struct RunCommandPlugin {
    /// Allowlist, loaded once on connect.
    commands: BTreeMap<String, ConfiguredCommand>,
    /// Whether the allowlist has been loaded from the config yet.
    loaded: bool,
    /// Running children, by the id sent in `commandOutput`.
    running: Vec<(u64, Running)>,
    /// Next command id.
    next_id: u64,
    /// Output packets queued for the next tick.
    queued: Vec<Packet>,
    /// Receives streamed output from every running child.
    ///
    /// A shared channel rather than a drain at spawn time: the child writes
    /// after `on_packet` returns, so anything read eagerly would be lost.
    output: mpsc::Receiver<Packet>,
    /// The sending half, cloned into each output task.
    sink: mpsc::Sender<Packet>,
}

impl std::fmt::Debug for RunCommandPlugin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunCommandPlugin")
            .field("allowlist", &self.commands.keys().collect::<Vec<_>>())
            .field("running", &self.running.len())
            .finish()
    }
}

impl Default for RunCommandPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl RunCommandPlugin {
    /// Create a run command plugin with an empty allowlist.
    #[must_use]
    pub fn new() -> Self {
        let (sink, output) = mpsc::channel(64);
        Self {
            commands: BTreeMap::new(),
            loaded: false,
            running: Vec::new(),
            next_id: 1,
            queued: Vec::new(),
            output,
            sink,
        }
    }

    /// Load the allowlist from the host config, once.
    fn ensure_loaded(&mut self, ctx: &PluginContext<'_>) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        self.commands = ctx
            .config
            .tokenized_run_commands()
            .into_iter()
            .map(|command| (command.key.clone(), command))
            .collect();
    }

    /// Command keys that are executable, in sorted order.
    #[must_use]
    pub fn allowed_keys(&self) -> Vec<String> {
        self.commands.keys().cloned().collect()
    }

    /// Number of running children.
    #[must_use]
    pub fn running(&self) -> usize {
        self.running.len()
    }

    fn output_packet(id: u64, stdout: Vec<String>, stderr: Vec<String>) -> Option<Packet> {
        let mut body = Map::with_capacity(4);
        body.insert("commandOutput".to_string(), Value::Bool(true));
        body.insert(
            "stdout".to_string(),
            Value::Array(stdout.into_iter().map(Value::String).collect()),
        );
        body.insert(
            "stderr".to_string(),
            Value::Array(stderr.into_iter().map(Value::String).collect()),
        );
        body.insert("id".to_string(), Value::from(id));
        Packet::from_map(types::RUNCOMMAND_OUTPUT, body).ok()
    }

    fn finished_packet(id: u64, exit_code: i32) -> Option<Packet> {
        let mut body = Map::with_capacity(4);
        body.insert("commandFinished".to_string(), Value::Bool(true));
        body.insert("success".to_string(), Value::Bool(exit_code == 0));
        body.insert("exitCode".to_string(), Value::from(exit_code));
        body.insert("id".to_string(), Value::from(id));
        Packet::from_map(types::RUNCOMMAND_OUTPUT, body).ok()
    }

    fn handle_tick(&mut self) -> PluginOutput {
        // Poll running children; wait for stdout/stderr reader tasks to finish
        // pushing their final `commandOutput` batches before emitting `commandFinished`.
        let mut finished = Vec::new();
        let mut index = 0;
        while index < self.running.len() {
            if self.running[index].1.exit_code.is_none() {
                match self.running[index].1.child.try_wait() {
                    Ok(Some(status)) => {
                        self.running[index].1.exit_code = Some(status.code().unwrap_or(-1));
                    }
                    Ok(None) => {}
                    Err(_) => {
                        self.running[index].1.exit_code = Some(-1);
                    }
                }
            }
            let readers_done = self.running[index]
                .1
                .readers
                .iter()
                .all(tokio::task::JoinHandle::is_finished);
            if let (Some(code), true) = (self.running[index].1.exit_code, readers_done) {
                let (id, _) = self.running.remove(index);
                finished.push((id, code));
            } else {
                index += 1;
            }
        }
        // Drain whatever the child wrote since the last tick BEFORE appending
        // `commandFinished`, so output lines always precede completion on the wire.
        while self.queued.len() < MAX_QUEUED_OUTPUT {
            let Ok(packet) = self.output.try_recv() else {
                break;
            };
            self.queued.push(packet);
        }
        for (id, code) in finished {
            if let Some(packet) = RunCommandPlugin::finished_packet(id, code) {
                self.queued.push(packet);
            }
        }
        if self.queued.is_empty() {
            return PluginOutput::new();
        }
        let mut output = PluginOutput::new();
        output.packets = std::mem::take(&mut self.queued);
        output
    }
}

/// Read a command's output, batching lines into packets.
async fn stream_output(
    stream: impl tokio::io::AsyncRead + Unpin,
    is_stderr: bool,
    id: u64,
    tx: mpsc::Sender<Packet>,
) {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let mut lines = BufReader::new(stream).lines();
    let mut batch: Vec<String> = Vec::new();
    loop {
        match lines.next_line().await {
            Ok(Some(line)) => {
                let line = if line.len() > MAX_LINE_BYTES {
                    line.chars().take(MAX_LINE_BYTES).collect()
                } else {
                    line
                };
                batch.push(line);
                if batch.len() == OUTPUT_BATCH {
                    let taken = std::mem::take(&mut batch);
                    let packet = if is_stderr {
                        RunCommandPlugin::output_packet(id, Vec::new(), taken)
                    } else {
                        RunCommandPlugin::output_packet(id, taken, Vec::new())
                    };
                    match packet {
                        Some(packet) => {
                            if tx.send(packet).await.is_err() {
                                return;
                            }
                        }
                        // A malformed constant would silently truncate output;
                        // stop instead of looping over unusable packets.
                        None => return,
                    }
                }
            }
            Ok(None) => break,
            Err(_) => break,
        }
    }
    if !batch.is_empty() {
        let packet = if is_stderr {
            RunCommandPlugin::output_packet(id, Vec::new(), batch)
        } else {
            RunCommandPlugin::output_packet(id, batch, Vec::new())
        };
        if let Some(packet) = packet {
            let _ = tx.send(packet).await;
        }
    }
}

#[async_trait]
impl Plugin for RunCommandPlugin {
    fn meta(&self) -> &'static PluginMeta {
        &roster::RUNCOMMAND
    }

    async fn on_connect(
        &mut self,
        ctx: &mut PluginContext<'_>,
    ) -> Result<PluginOutput, PluginError> {
        self.ensure_loaded(ctx);
        let list = command_list(&self.commands.values().cloned().collect::<Vec<_>>())?;
        let mut body = Map::with_capacity(2);
        body.insert("commandList".to_string(), Value::String(list));
        // Handfast cannot accept commands added from the phone, because the
        // allowlist is a file the user edits. Advertising the capability would
        // make the phone offer an editor that cannot work.
        body.insert("canAddCommand".to_string(), Value::Bool(false));
        Ok(PluginOutput::new()
            .with_optional_packet(Packet::from_map(types::RUNCOMMAND, body).ok())
            .with_event(PluginEvent::Log {
                level: LogLevel::Info,
                message: format!("{} command(s) available to the peer", self.commands.len()),
            }))
    }

    async fn on_disconnect(
        &mut self,
        _ctx: &mut PluginContext<'_>,
    ) -> Result<PluginOutput, PluginError> {
        for (_, mut running) in self.running.drain(..) {
            let _ = running.child.start_kill();
            for reader in running.readers {
                reader.abort();
            }
        }
        self.queued.clear();
        while self.output.try_recv().is_ok() {}
        Ok(PluginOutput::new())
    }

    fn has_tick_work(&self) -> bool {
        !self.running.is_empty() || !self.queued.is_empty() || !self.output.is_empty()
    }

    fn next_tick_interval(&self) -> Option<Duration> {
        if !self.queued.is_empty() || !self.output.is_empty() {
            Some(Duration::ZERO)
        } else if !self.running.is_empty() {
            Some(Duration::from_millis(200))
        } else {
            None
        }
    }

    fn is_tick_urgent(&self) -> bool {
        !self.queued.is_empty() || !self.output.is_empty() || !self.running.is_empty()
    }

    fn has_telemetry(&self) -> bool {
        false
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

    async fn on_packet(
        &mut self,
        ctx: &mut PluginContext<'_>,
        packet_in: &Packet,
    ) -> Result<PluginOutput, PluginError> {
        if packet_in.ptype != types::RUNCOMMAND_REQUEST {
            return Ok(PluginOutput::new());
        }
        self.ensure_loaded(ctx);

        // The phone asks for the list again.
        if packet_in
            .body
            .get("requestCommandList")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return self.on_connect(ctx).await;
        }

        // The phone asks the desktop to stop everything running.
        if packet_in
            .body
            .get("stop")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            let count = self.running.len();
            for (_, mut running) in self.running.drain(..) {
                let _ = running.child.start_kill();
            }
            return Ok(PluginOutput::new().with_event(PluginEvent::Log {
                level: LogLevel::Warn,
                message: format!("stopped {count} command(s) at the peer's request"),
            }));
        }

        let Some(key) = packet_in.body.get("key").and_then(Value::as_str) else {
            return Ok(PluginOutput::new().with_event(PluginEvent::Log {
                level: LogLevel::Warn,
                message: "runcommand request without a key".to_string(),
            }));
        };
        if key.is_empty() || key.len() > MAX_KEY_BYTES || key.chars().any(char::is_control) {
            return Ok(refuse("runcommand key is unusable"));
        }
        let Some(command) = self.commands.get(key).cloned() else {
            // This is the security boundary: an unknown key is logged loudly
            // and executed never.
            return Ok(refuse(&format!(
                "refused runcommand key {key:?}: not in the allowlist"
            )));
        };

        if self.running.len() >= MAX_RUNNING_COMMANDS {
            return Ok(refuse(
                "refused runcommand: maximum concurrent running commands reached",
            ));
        }

        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);

        let mut child = match Command::new(&command.program)
            .args(&command.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(child) => child,
            Err(error) => {
                if let Some(packet) = RunCommandPlugin::output_packet(
                    id,
                    Vec::new(),
                    vec![format!("could not start {}: {error}", command.program)],
                ) {
                    self.queued.push(packet);
                }
                if let Some(packet) = RunCommandPlugin::finished_packet(id, -1) {
                    self.queued.push(packet);
                }
                return Ok(PluginOutput::new().with_event(PluginEvent::Log {
                    level: LogLevel::Warn,
                    message: format!("command {key:?} failed to start: {error}"),
                }));
            }
        };

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let mut readers = Vec::with_capacity(2);
        if let Some(stdout) = stdout {
            readers.push(tokio::spawn(stream_output(
                stdout,
                false,
                id,
                self.sink.clone(),
            )));
        }
        if let Some(stderr) = stderr {
            readers.push(tokio::spawn(stream_output(
                stderr,
                true,
                id,
                self.sink.clone(),
            )));
        }

        self.running.push((
            id,
            Running {
                child,
                exit_code: None,
                readers,
            },
        ));
        let mut started = Map::with_capacity(3);
        started.insert("commandStarted".to_string(), Value::Bool(true));
        started.insert("command".to_string(), Value::String(command.name));
        started.insert("id".to_string(), Value::from(id));
        if let Ok(packet) = Packet::from_map(types::RUNCOMMAND_OUTPUT, started) {
            self.queued.push(packet);
        }

        Ok(PluginOutput::new().with_event(PluginEvent::Log {
            level: LogLevel::Info,
            message: format!("started allowed command {key:?}"),
        }))
    }
}

fn refuse(reason: &str) -> PluginOutput {
    PluginOutput::new().with_event(PluginEvent::Log {
        level: LogLevel::Warn,
        message: reason.to_string(),
    })
}

/// Builds [`RunCommandPlugin`] instances.
#[derive(Debug, Clone, Copy, Default)]
pub struct RunCommandFactory;

impl PluginFactory for RunCommandFactory {
    fn meta(&self) -> &'static PluginMeta {
        &roster::RUNCOMMAND
    }

    fn create(&self) -> Box<dyn Plugin> {
        Box::new(RunCommandPlugin::new())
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

    struct Harness {
        plugin: RunCommandPlugin,
        desktop: handfast_desktop::Desktop,
        device: Device,
        config: PluginConfig,
    }

    impl Harness {
        fn new(commands: &str) -> Self {
            let mut config = PluginConfig::new();
            if !commands.is_empty() {
                config.insert("runcommand", "commands", commands);
            }
            Self {
                plugin: RunCommandPlugin::new(),
                desktop: MockDesktop::new().desktop(),
                device: device(),
                config,
            }
        }

        /// Run `body` through the plugin with a context borrowed from `self`.
        ///
        /// The destructure keeps the context borrow distinct from the mutable
        /// borrow of `plugin` that `on_packet` needs.
        async fn send(&mut self, body: Value) -> PluginOutput {
            let Self {
                plugin,
                desktop,
                device,
                config,
            } = self;
            let packet = Packet::from_body(types::RUNCOMMAND_REQUEST, &body).unwrap();
            let mut ctx = PluginContext {
                device,
                desktop,
                config,
            };
            plugin.on_packet(&mut ctx, &packet).await.unwrap()
        }

        async fn tick(&mut self) -> PluginOutput {
            let Self {
                plugin,
                desktop,
                device,
                config,
            } = self;
            let mut ctx = PluginContext {
                device,
                desktop,
                config,
            };
            plugin.on_tick(&mut ctx).await.unwrap()
        }

        async fn connect(&mut self) -> PluginOutput {
            let Self {
                plugin,
                desktop,
                device,
                config,
            } = self;
            let mut ctx = PluginContext {
                device,
                desktop,
                config,
            };
            plugin.on_connect(&mut ctx).await.unwrap()
        }
    }

    #[test]
    fn the_roster_entry_matches_upstream() {
        assert_eq!(roster::RUNCOMMAND.status, PluginStatus::Implemented);
        assert_eq!(roster::RUNCOMMAND.incoming, &[types::RUNCOMMAND_REQUEST]);
        assert_eq!(
            roster::RUNCOMMAND.outgoing,
            &[types::RUNCOMMAND, types::RUNCOMMAND_OUTPUT]
        );
    }

    #[tokio::test]
    async fn no_config_means_no_executable_commands() {
        let mut harness = Harness::new("");
        let output = harness.connect().await;
        assert!(harness.plugin.allowed_keys().is_empty());
        let list = &output.packets[0];
        assert_eq!(list.ptype, types::RUNCOMMAND);
        let command_list = list
            .body
            .get("commandList")
            .and_then(Value::as_str)
            .unwrap();
        assert_eq!(command_list, "{}");
        // The desktop cannot accept new commands from the phone.
        assert_eq!(list.body.get("canAddCommand"), Some(&json!(false)));
    }

    #[tokio::test]
    async fn the_allowlist_is_advertised_on_connect() {
        let mut harness = Harness::new("lock:Shut the screen:true");
        let output = harness.connect().await;
        let list = output.packets[0]
            .body
            .get("commandList")
            .and_then(Value::as_str)
            .unwrap();
        let parsed: Value = serde_json::from_str(list).unwrap();
        assert_eq!(parsed["lock"]["name"], json!("Shut the screen"));
        assert_eq!(parsed["lock"]["command"], json!("true"));
    }

    #[tokio::test]
    async fn an_unknown_key_is_refused() {
        let mut harness = Harness::new("lock:true");
        harness.connect().await;
        let output = harness.send(json!({ "key": "rm" })).await;
        assert!(output.packets.is_empty(), "nothing is executed or reported");
        assert_eq!(output.events.len(), 1);
        assert_eq!(harness.plugin.running(), 0);
    }

    #[tokio::test]
    async fn a_missing_key_is_refused() {
        let mut harness = Harness::new("lock:true");
        harness.connect().await;
        let output = harness.send(json!({})).await;
        assert_eq!(output.events.len(), 1);
        assert_eq!(harness.plugin.running(), 0);
    }

    #[tokio::test]
    async fn an_allowed_key_runs_and_reports_started() {
        let mut harness = Harness::new("noop:true");
        harness.connect().await;
        let output = harness.send(json!({ "key": "noop" })).await;
        assert_eq!(output.events.len(), 1);
        assert_eq!(harness.plugin.running(), 1);

        // Let the child exit, then the tick reports the exit code.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let tick = harness.tick().await;
        let finished: Vec<&Packet> = tick
            .packets
            .iter()
            .filter(|packet| packet.body.contains_key("commandFinished"))
            .collect();
        assert_eq!(finished.len(), 1, "one commandFinished packet");
        assert_eq!(finished[0].body.get("success"), Some(&json!(true)));
        assert_eq!(finished[0].body.get("exitCode"), Some(&json!(0)));
        assert_eq!(harness.plugin.running(), 0);
    }

    #[tokio::test]
    async fn the_command_list_can_be_requested_again() {
        let mut harness = Harness::new("noop:true");
        let output = harness.send(json!({ "requestCommandList": true })).await;
        assert_eq!(output.packets.len(), 1);
        assert_eq!(output.packets[0].ptype, types::RUNCOMMAND);
    }

    #[tokio::test]
    async fn stop_with_nothing_running_is_harmless() {
        let mut harness = Harness::new("noop:true");
        harness.connect().await;
        let output = harness.send(json!({ "stop": true })).await;
        assert!(output.packets.is_empty());
        assert_eq!(harness.plugin.running(), 0);
    }

    #[tokio::test]
    async fn running_cap_is_enforced_and_disconnect_terminates_children() {
        let slow_cmd = if cfg!(windows) {
            "hold:ping -n 30 127.0.0.1"
        } else {
            "hold:sleep 30"
        };
        let mut harness = Harness::new(slow_cmd);
        harness.connect().await;

        for _ in 0..MAX_RUNNING_COMMANDS {
            harness.send(json!({ "key": "hold" })).await;
        }
        assert_eq!(harness.plugin.running(), MAX_RUNNING_COMMANDS);

        let refused = harness.send(json!({ "key": "hold" })).await;
        assert_eq!(harness.plugin.running(), MAX_RUNNING_COMMANDS);
        assert!(matches!(
            refused.events.as_slice(),
            [PluginEvent::Log {
                level: LogLevel::Warn,
                ..
            }]
        ));

        let Harness {
            plugin,
            desktop,
            device,
            config,
        } = &mut harness;
        let mut ctx = PluginContext {
            device,
            desktop,
            config,
        };
        plugin.on_disconnect(&mut ctx).await.unwrap();
        assert_eq!(plugin.running(), 0);
    }

    #[tokio::test]
    async fn control_character_key_is_refused() {
        let mut harness = Harness::new("");
        let out = harness.send(json!({ "key": "lock\ninjected" })).await;
        assert_eq!(harness.plugin.running(), 0);
        assert!(matches!(
            out.events.as_slice(),
            [PluginEvent::Log {
                level: LogLevel::Warn,
                ..
            }]
        ));
    }
}
