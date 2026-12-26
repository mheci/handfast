//! Desktop notification delivery on Windows via WinRT `ToastNotificationManager`.
//!
//! Notification text is XML-escaped in Rust and delivered over UTF-8 JSON lines
//! to a lazily-spawned, idle-exiting hidden PowerShell worker launched with
//! `CREATE_NO_WINDOW`. No user text is ever interpolated into PowerShell source,
//! and the worker exits automatically after [`WORKER_IDLE_TIMEOUT`] of
//! inactivity so idle memory and thread overhead return to zero.

use std::collections::HashMap;
use std::io;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::Mutex;

use crate::error::{DesktopError, Result};
use crate::model::{Notification, Urgency};
use crate::traits::Notifier;

const POWERSHELL: &str = "powershell.exe";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const APP_ID: &str = "Handfast";
const GROUP: &str = "handfast";
const MAX_TRACKED_IDS: usize = 1024;
const MAX_FIELD_BYTES: usize = 4 * 1024;
const TOAST_TIMEOUT: Duration = Duration::from_millis(2500);
const TOAST_COLD_START_TIMEOUT: Duration = Duration::from_secs(5);
/// Inactivity window after which the persistent toast PowerShell worker exits
/// cleanly so resident memory returns to zero when notifications are idle.
pub const WORKER_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Static PowerShell script for the lazily-spawned persistent toast worker.
///
/// Registers the AUMID and loads WinRT assemblies once at worker boot, then
/// services newline-delimited JSON commands (`show` / `remove`) on stdin and
/// exits automatically after `HF_NOTIF_IDLE_MS` of inactivity.
const TOAST_WORKER_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = New-Object System.Text.UTF8Encoding($false)
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding($false)
$appId = if ($env:HF_NOTIF_APP_ID) { $env:HF_NOTIF_APP_ID } else { 'Handfast' }
$idleMs = 30000
if ($env:HF_NOTIF_IDLE_MS -and ([int]::TryParse($env:HF_NOTIF_IDLE_MS, [ref]$idleMs))) {
    if ($idleMs -lt 100) { $idleMs = 100 }
}
$aumidKey = "HKCU:\Software\Classes\AppUserModelId\$appId"
if (-not (Test-Path -LiteralPath $aumidKey)) {
    New-Item -Path $aumidKey -Force | Out-Null
    New-ItemProperty -Path $aumidKey -Name 'DisplayName' -Value $appId -PropertyType String -Force | Out-Null
}
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
[Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] | Out-Null
$notifier = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($appId)
$in = [Console]::In
while ($true) {
    $readTask = $in.ReadLineAsync()
    if (-not $readTask.Wait($idleMs)) {
        [Environment]::Exit(0)
    }
    $line = $readTask.Result
    if ($null -eq $line) {
        [Environment]::Exit(0)
    }
    if ([string]::IsNullOrWhiteSpace($line)) {
        continue
    }
    try {
        $cmd = $line | ConvertFrom-Json
        if ($cmd.op -eq 'show') {
            $xml = New-Object Windows.Data.Xml.Dom.XmlDocument
            $xml.LoadXml([string]$cmd.xml)
            $toast = New-Object Windows.UI.Notifications.ToastNotification $xml
            if ($cmd.tag) {
                $toast.Tag = [string]$cmd.tag
                $toast.Group = [string]$cmd.group
            }
            $notifier.Show($toast)
            [Console]::Out.WriteLine('OK')
        } elseif ($cmd.op -eq 'remove') {
            [Windows.UI.Notifications.ToastNotificationManager]::History.Remove([string]$cmd.tag, [string]$cmd.group, $appId)
            [Console]::Out.WriteLine('OK')
        } else {
            [Console]::Out.WriteLine('ERR:unknown toast worker op')
        }
    } catch {
        $msg = ($_.Exception.Message -replace '[\r\n]+', ' ')
        [Console]::Out.WriteLine("ERR:$msg")
    }
    [Console]::Out.Flush()
}
"#;

/// Static PowerShell script that displays an XML toast payload read exclusively
/// from environment variables. No user text is ever interpolated into code.
const SHOW_TOAST_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$aumidKey = "HKCU:\Software\Classes\AppUserModelId\$($env:HF_NOTIF_APP_ID)"
if (-not (Test-Path -LiteralPath $aumidKey)) {
    New-Item -Path $aumidKey -Force | Out-Null
    New-ItemProperty -Path $aumidKey -Name 'DisplayName' -Value $env:HF_NOTIF_APP_ID -PropertyType String -Force | Out-Null
}
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
[Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] | Out-Null
$xml = New-Object Windows.Data.Xml.Dom.XmlDocument
$xml.LoadXml($env:HF_NOTIF_XML)
$toast = New-Object Windows.UI.Notifications.ToastNotification $xml
if ($env:HF_NOTIF_TAG) {
    $toast.Tag = $env:HF_NOTIF_TAG
    $toast.Group = $env:HF_NOTIF_GROUP
}
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($env:HF_NOTIF_APP_ID).Show($toast)
"#;

/// Static PowerShell script that removes a previously posted toast by tag/group.
const REMOVE_TOAST_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
[Windows.UI.Notifications.ToastNotificationManager]::History.Remove($env:HF_NOTIF_TAG, $env:HF_NOTIF_GROUP, $env:HF_NOTIF_APP_ID)
"#;

/// Escape text for inclusion inside an XML element body.
#[must_use]
pub fn xml_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    push_xml_escaped(&mut out, value);
    out
}

fn push_xml_escaped(out: &mut String, input: &str) {
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if c.is_control() && !matches!(c, '\t' | '\n' | '\r') => {}
            other => out.push(other),
        }
    }
}

/// Build the WinRT ToastGeneric XML document for `notification`.
///
/// Critical notifications (such as Find My Phone rings) set
/// `scenario="alarm"` so Windows keeps the banner prominent.
#[must_use]
pub fn build_toast_xml(notification: &Notification) -> String {
    let app = truncate_utf8(&notification.app_name, MAX_FIELD_BYTES);
    let title = truncate_utf8(&notification.title, MAX_FIELD_BYTES);
    let body = truncate_utf8(&notification.text, MAX_FIELD_BYTES);
    let open_tag = match notification.urgency {
        Urgency::Critical => "<toast scenario=\"alarm\">",
        Urgency::Low | Urgency::Normal => "<toast>",
    };
    let mut out = String::with_capacity(open_tag.len() + 96 + app.len() + title.len() + body.len());
    out.push_str(open_tag);
    out.push_str("<visual><binding template=\"ToastGeneric\"><text>");
    if app.is_empty() {
        push_xml_escaped(&mut out, title);
    } else if title.is_empty() {
        push_xml_escaped(&mut out, app);
    } else {
        push_xml_escaped(&mut out, app);
        out.push_str(": ");
        push_xml_escaped(&mut out, title);
    }
    out.push_str("</text><text>");
    push_xml_escaped(&mut out, body);
    out.push_str("</text></binding></visual></toast>");
    out
}

/// Produce a deterministic WinRT toast tag (<= 16 hex chars, well within the
/// WinRT 64-char Tag limit) for a peer notification ID.
#[must_use]
pub fn toast_tag(id: &str) -> String {
    // 64-bit FNV-1a hash: deterministic, collision-resistant enough for <=1024
    // active toast tags, and requires no extra crate dependency.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("hf{hash:016x}")
}

fn truncate_utf8(value: &str, max_bytes: usize) -> &str {
    if value.len() <= max_bytes {
        return value;
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    &value[..end]
}

/// Runs one toast script with explicit environment variables. Tests substitute
/// a fake.
#[async_trait]
pub trait ToastRunner: Send + Sync {
    /// Run `script` with `envs`, returning success status and stderr.
    ///
    /// # Errors
    /// Fails when the runner process cannot be spawned.
    async fn run(&self, script: &str, envs: &[(&str, &str)]) -> io::Result<(bool, String)>;
}

fn json_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn find_env<'a>(envs: &[(&str, &'a str)], key: &str) -> &'a str {
    envs.iter()
        .find_map(|&(k, v)| (k == key).then_some(v))
        .unwrap_or("")
}

fn encode_worker_command(script: &str, envs: &[(&str, &str)]) -> Option<String> {
    if script == SHOW_TOAST_SCRIPT {
        let xml = json_escape(find_env(envs, "HF_NOTIF_XML"));
        let tag = json_escape(find_env(envs, "HF_NOTIF_TAG"));
        let group = json_escape(find_env(envs, "HF_NOTIF_GROUP"));
        Some(format!(
            "{{\"op\":\"show\",\"xml\":{xml},\"tag\":{tag},\"group\":{group}}}"
        ))
    } else if script == REMOVE_TOAST_SCRIPT {
        let tag = json_escape(find_env(envs, "HF_NOTIF_TAG"));
        let group = json_escape(find_env(envs, "HF_NOTIF_GROUP"));
        Some(format!(
            "{{\"op\":\"remove\",\"tag\":{tag},\"group\":{group}}}"
        ))
    } else {
        None
    }
}

fn parse_worker_reply(line: &str) -> Option<(bool, String)> {
    let trimmed = line.trim();
    if trimmed == "OK" {
        Some((true, String::new()))
    } else {
        trimmed
            .strip_prefix("ERR:")
            .map(|msg| (false, msg.trim().to_string()))
    }
}

struct ToastWorkerProcess {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    app_id: String,
}

impl std::fmt::Debug for ToastWorkerProcess {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToastWorkerProcess")
            .field("app_id", &self.app_id)
            .field("pid", &self.child.id())
            .finish()
    }
}

impl ToastWorkerProcess {
    fn spawn(app_id: &str, idle_timeout: Duration) -> io::Result<Self> {
        let idle_ms = idle_timeout.as_millis().clamp(100, i32::MAX as u128);
        let mut command = tokio::process::Command::new(POWERSHELL);
        command
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                TOAST_WORKER_SCRIPT,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .kill_on_drop(true)
            .env("HF_NOTIF_APP_ID", app_id)
            .env("HF_NOTIF_IDLE_MS", idle_ms.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = command.spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| {
            io::Error::new(io::ErrorKind::BrokenPipe, "toast worker stdin missing")
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            io::Error::new(io::ErrorKind::BrokenPipe, "toast worker stdout missing")
        })?;
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            app_id: app_id.to_string(),
        })
    }

    async fn exchange(&mut self, json_line: &str, timeout: Duration) -> io::Result<(bool, String)> {
        let fut = async {
            self.stdin.write_all(json_line.as_bytes()).await?;
            self.stdin.write_all(b"\n").await?;
            self.stdin.flush().await?;
            let mut reply = String::new();
            let read = self.stdout.read_line(&mut reply).await?;
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Windows toast worker exited",
                ));
            }
            parse_worker_reply(&reply).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unexpected Windows toast worker reply: {}", reply.trim()),
                )
            })
        };
        tokio::time::timeout(timeout, fut).await.map_err(|_| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                "Windows toast PowerShell worker timed out",
            )
        })?
    }
}

/// [`ToastRunner`] backed by a lazily-spawned, idle-exiting `powershell.exe`
/// worker launched with `CREATE_NO_WINDOW`.
#[derive(Debug, Clone)]
pub struct PowerShellToastRunner {
    worker: Arc<Mutex<Option<ToastWorkerProcess>>>,
    idle_timeout: Duration,
}

impl PowerShellToastRunner {
    /// Build a PowerShell toast runner with the default [`WORKER_IDLE_TIMEOUT`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_idle_timeout(WORKER_IDLE_TIMEOUT)
    }

    /// Build a PowerShell toast runner with a custom idle exit duration.
    #[must_use]
    pub fn with_idle_timeout(idle_timeout: Duration) -> Self {
        Self {
            worker: Arc::new(Mutex::new(None)),
            idle_timeout,
        }
    }

    async fn run_oneshot(script: &str, envs: &[(&str, &str)]) -> io::Result<(bool, String)> {
        let mut command = tokio::process::Command::new(POWERSHELL);
        command
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                script,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        for &(key, value) in envs {
            command.env(key, value);
        }
        let output = tokio::time::timeout(TOAST_TIMEOUT, command.output())
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Windows toast PowerShell runner timed out after 2.5s",
                )
            })??;
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Ok((output.status.success(), stderr))
    }

    async fn run_via_worker(&self, app_id: &str, json_line: &str) -> io::Result<(bool, String)> {
        let mut guard = self.worker.lock().await;
        for attempt in 0..2u8 {
            let needs_spawn = match guard.as_mut() {
                Some(worker) if worker.app_id == app_id => {
                    matches!(worker.child.try_wait(), Ok(Some(_)))
                }
                _ => true,
            };
            let timeout = if needs_spawn {
                *guard = Some(ToastWorkerProcess::spawn(app_id, self.idle_timeout)?);
                TOAST_COLD_START_TIMEOUT
            } else {
                TOAST_TIMEOUT
            };
            let Some(worker) = guard.as_mut() else {
                return Err(io::Error::other("toast worker failed to initialize"));
            };
            match worker.exchange(json_line, timeout).await {
                Ok(result) => return Ok(result),
                Err(error)
                    if attempt == 0
                        && !needs_spawn
                        && matches!(
                            error.kind(),
                            io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof
                        ) =>
                {
                    // Cached worker exited cleanly after its idle window; respawn once.
                    *guard = None;
                }
                Err(error) => {
                    *guard = None;
                    return Err(error);
                }
            }
        }
        Err(io::Error::other("Windows toast worker retry exhausted"))
    }
}

impl Default for PowerShellToastRunner {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ToastRunner for PowerShellToastRunner {
    async fn run(&self, script: &str, envs: &[(&str, &str)]) -> io::Result<(bool, String)> {
        if let Some(json_line) = encode_worker_command(script, envs) {
            let app_id = find_env(envs, "HF_NOTIF_APP_ID");
            let app_id = if app_id.is_empty() { APP_ID } else { app_id };
            return self.run_via_worker(app_id, &json_line).await;
        }
        Self::run_oneshot(script, envs).await
    }
}

/// Windows notification adapter backed by WinRT toast notifications.
#[derive(Clone)]
pub struct WindowsNotifier {
    runner: Arc<dyn ToastRunner>,
    tags: Arc<Mutex<HashMap<String, String>>>,
}

impl WindowsNotifier {
    /// Build a Windows toast notifier.
    #[must_use]
    pub fn new() -> Self {
        Self::with_runner(Arc::new(PowerShellToastRunner::new()))
    }

    /// Build a notifier over a custom runner for testing.
    #[must_use]
    pub fn with_runner(runner: Arc<dyn ToastRunner>) -> Self {
        Self {
            runner,
            tags: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl Default for WindowsNotifier {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Notifier for WindowsNotifier {
    async fn notify(&self, notification: &Notification) -> Result<()> {
        let xml = build_toast_xml(notification);
        let tag = notification
            .id
            .as_deref()
            .map(toast_tag)
            .unwrap_or_default();
        let envs = [
            ("HF_NOTIF_XML", xml.as_str()),
            ("HF_NOTIF_TAG", tag.as_str()),
            ("HF_NOTIF_GROUP", GROUP),
            ("HF_NOTIF_APP_ID", APP_ID),
        ];
        let (ok, stderr) = self
            .runner
            .run(SHOW_TOAST_SCRIPT, &envs)
            .await
            .map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    DesktopError::Unsupported("powershell.exe is not available")
                } else {
                    DesktopError::Backend(format!("Windows toast failed to spawn: {error}"))
                }
            })?;
        if !ok {
            return Err(DesktopError::Backend(format!(
                "Windows toast notification failed: {stderr}"
            )));
        }
        if let Some(peer_id) = notification.id.as_deref() {
            let mut tags = self.tags.lock().await;
            if tags.len() >= MAX_TRACKED_IDS {
                tags.clear();
            }
            tags.insert(peer_id.to_string(), tag);
        }
        Ok(())
    }

    async fn close(&self, id: &str) -> Result<()> {
        let tag = {
            let tags = self.tags.lock().await;
            let Some(tag) = tags.get(id).cloned() else {
                return Ok(());
            };
            tag
        };
        let envs = [
            ("HF_NOTIF_TAG", tag.as_str()),
            ("HF_NOTIF_GROUP", GROUP),
            ("HF_NOTIF_APP_ID", APP_ID),
        ];
        let (ok, stderr) = self
            .runner
            .run(REMOVE_TOAST_SCRIPT, &envs)
            .await
            .map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    DesktopError::Unsupported("powershell.exe is not available")
                } else {
                    DesktopError::Backend(format!("Windows toast close spawn failed: {error}"))
                }
            })?;
        if !ok {
            return Err(DesktopError::Backend(format!(
                "Windows toast close failed: {stderr}"
            )));
        }
        self.tags.lock().await.remove(id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;

    use super::*;

    struct FakeToastRunner {
        calls: StdMutex<Vec<(String, HashMap<String, String>)>>,
        ok: bool,
    }

    #[async_trait]
    impl ToastRunner for FakeToastRunner {
        async fn run(&self, script: &str, envs: &[(&str, &str)]) -> io::Result<(bool, String)> {
            let map = envs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect();
            self.calls.lock().unwrap().push((script.to_string(), map));
            Ok((
                self.ok,
                if self.ok {
                    String::new()
                } else {
                    "headless".to_string()
                },
            ))
        }
    }

    #[test]
    fn xml_escapes_special_and_control_characters() {
        let mut notif = Notification::new("App&<1>", "Hi \"there\" 'x'", "Body <script>\0end");
        notif.id = Some("peer|42".to_string());
        let xml = build_toast_xml(&notif);
        assert!(xml.contains("App&amp;&lt;1&gt;: Hi &quot;there&quot; &apos;x&apos;"));
        assert!(xml.contains("Body &lt;script&gt;end"));
        assert!(!xml.contains('\0'));
    }

    #[tokio::test]
    async fn notify_and_close_pass_payload_via_env_vars_only() {
        let runner = Arc::new(FakeToastRunner {
            calls: StdMutex::new(Vec::new()),
            ok: true,
        });
        let notifier = WindowsNotifier::with_runner(Arc::clone(&runner) as Arc<dyn ToastRunner>);
        let mut notif = Notification::new("Phone", "$(calc.exe)", "Hello `whoami`");
        notif.id = Some("dev|1".to_string());

        notifier.notify(&notif).await.unwrap();
        notifier.close("dev|1").await.unwrap();

        let calls = runner.calls.lock().unwrap();
        assert_eq!(calls.len(), 2);
        assert!(!calls[0].0.contains("calc.exe"));
        assert!(calls[0]
            .1
            .get("HF_NOTIF_XML")
            .unwrap()
            .contains("$(calc.exe)"));
        assert_eq!(
            calls[0].1.get("HF_NOTIF_TAG"),
            calls[1].1.get("HF_NOTIF_TAG")
        );
    }

    #[test]
    fn critical_urgency_sets_alarm_toast_scenario() {
        let normal = Notification::new("Handfast", "Ping", "Hello");
        assert!(build_toast_xml(&normal).starts_with("<toast><visual>"));

        let mut low = Notification::new("Handfast", "Battery", "90%");
        low.urgency = Urgency::Low;
        assert!(build_toast_xml(&low).starts_with("<toast><visual>"));

        let mut critical = Notification::new("Handfast", "Find My Device", "Ringing");
        critical.urgency = Urgency::Critical;
        let xml = build_toast_xml(&critical);
        assert!(xml.starts_with("<toast scenario=\"alarm\"><visual>"));
        assert!(xml.contains("Find My Device"));
    }

    #[test]
    fn worker_command_encoding_stays_single_line_json_and_parses_replies() {
        let xml = "<toast><text>Line 1\nLine 2 \"quoted\" \\ $(calc.exe)</text></toast>";
        let encoded = encode_worker_command(
            SHOW_TOAST_SCRIPT,
            &[
                ("HF_NOTIF_XML", xml),
                ("HF_NOTIF_TAG", "hf0123"),
                ("HF_NOTIF_GROUP", GROUP),
            ],
        )
        .expect("show command encodes");
        assert!(!encoded.contains('\n'));
        assert!(!encoded.contains('\r'));
        assert!(encoded.contains("\"op\":\"show\""));
        assert!(encoded.contains("\\n"));
        assert!(encoded.contains("\\\"quoted\\\""));
        assert!(encoded.contains("\\\\"));

        let remove = encode_worker_command(
            REMOVE_TOAST_SCRIPT,
            &[("HF_NOTIF_TAG", "hf0123"), ("HF_NOTIF_GROUP", GROUP)],
        )
        .expect("remove command encodes");
        assert!(remove.contains("\"op\":\"remove\""));
        assert!(encode_worker_command("Write-Output 1", &[]).is_none());

        assert_eq!(parse_worker_reply("OK\r\n"), Some((true, String::new())));
        assert_eq!(
            parse_worker_reply("ERR:access denied\n"),
            Some((false, "access denied".to_string()))
        );
        assert_eq!(parse_worker_reply("unexpected"), None);
    }
}
