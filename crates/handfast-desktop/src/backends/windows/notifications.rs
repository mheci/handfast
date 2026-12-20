//! Desktop notification delivery on Windows via WinRT `ToastNotificationManager`.
//!
//! Notification text is XML-escaped in Rust and passed strictly through
//! environment variables to a static PowerShell script launched with
//! `CREATE_NO_WINDOW`, eliminating any command-injection surface.

use std::collections::HashMap;
use std::io;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::Mutex;

use crate::error::{DesktopError, Result};
use crate::model::Notification;
use crate::traits::Notifier;

const POWERSHELL: &str = "powershell.exe";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const APP_ID: &str = "Handfast";
const GROUP: &str = "handfast";
const MAX_TRACKED_IDS: usize = 1024;
const MAX_FIELD_BYTES: usize = 4 * 1024;
const TOAST_TIMEOUT: Duration = Duration::from_millis(2500);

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
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Strip illegal XML 1.0 control chars other than tab/LF/CR.
            c if c.is_control() && !matches!(c, '\t' | '\n' | '\r') => {}
            other => out.push(other),
        }
    }
    out
}

/// Build the WinRT ToastGeneric XML document for `notification`.
#[must_use]
pub fn build_toast_xml(notification: &Notification) -> String {
    let app = xml_escape(&truncate_utf8(&notification.app_name, MAX_FIELD_BYTES));
    let title = xml_escape(&truncate_utf8(&notification.title, MAX_FIELD_BYTES));
    let body = xml_escape(&truncate_utf8(&notification.text, MAX_FIELD_BYTES));
    let heading = if app.is_empty() {
        title
    } else if title.is_empty() {
        app
    } else {
        format!("{app}: {title}")
    };
    format!(
        "<toast><visual><binding template=\"ToastGeneric\">\
         <text>{heading}</text>\
         <text>{body}</text>\
         </binding></visual></toast>"
    )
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

fn truncate_utf8(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_string()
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

/// [`ToastRunner`] backed by `powershell.exe` with `CREATE_NO_WINDOW`.
#[derive(Debug, Clone, Copy, Default)]
pub struct PowerShellToastRunner;

#[async_trait]
impl ToastRunner for PowerShellToastRunner {
    async fn run(&self, script: &str, envs: &[(&str, &str)]) -> io::Result<(bool, String)> {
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
        Self::with_runner(Arc::new(PowerShellToastRunner))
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
}
