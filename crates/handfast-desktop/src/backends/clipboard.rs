//! Clipboard access through `wl-clipboard` on Wayland and `xclip`/`xsel` on X11.
//!
//! Requests explicit UTF-8 MIME/target formats (`text/plain;charset=utf-8` on
//! Wayland, `UTF8_STRING` on X11) with clean fallback to plain text so non-text
//! selections (images, files) never dump megabytes of binary stdout and
//! `wl-copy` never mis-guesses MIME types via `xdg-mime`.

use std::io;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use crate::error::{DesktopError, Result};
use crate::traits::Clipboard;

use super::process::{ProcessOutput, ProcessRunner, StdProcessRunner};
use super::program_available;

/// Per-command timeout for CLI clipboard tools, kept well below `DeviceHost`'s
/// 5 s `PLUGIN_TIMEOUT` so a stalled X11/Wayland selection owner cannot
/// permanently fault the clipboard plugin.
const CLIPBOARD_COMMAND_TIMEOUT: Duration = Duration::from_millis(1800);

/// Brief pause before retrying a transient clipboard command failure (for
/// example X11/Wayland selection ownership changing mid-read).
const TRANSIENT_RETRY_DELAY: Duration = Duration::from_millis(40);

/// Clipboard tool set selected from the session type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardFlavor {
    /// `wl-paste` and `wl-copy` from `wl-clipboard`.
    Wayland,
    /// `xclip` on the X11 clipboard selection.
    X11,
    /// `xsel` on the X11 clipboard selection.
    X11Xsel,
}

impl ClipboardFlavor {
    /// Pick Wayland when `WAYLAND_DISPLAY` is set, otherwise `xclip` or `xsel`
    /// on X11.
    #[must_use]
    pub fn detect() -> Self {
        Self::detect_with_probe(
            std::env::var_os("WAYLAND_DISPLAY").is_some(),
            program_available,
        )
    }

    /// Pick the clipboard flavor from session type and tool availability.
    #[must_use]
    pub(crate) fn detect_with_probe(wayland: bool, available: impl Fn(&str) -> bool) -> Self {
        if wayland {
            Self::Wayland
        } else if available("xclip") || !available("xsel") {
            Self::X11
        } else {
            Self::X11Xsel
        }
    }

    fn read_command(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::Wayland => (
                "wl-paste",
                &["--no-newline", "--type", "text/plain;charset=utf-8"],
            ),
            Self::X11 => (
                "xclip",
                &["-selection", "clipboard", "-o", "-t", "UTF8_STRING"],
            ),
            Self::X11Xsel => ("xsel", &["--clipboard", "--output"]),
        }
    }

    fn fallback_read_command(self) -> Option<(&'static str, &'static [&'static str])> {
        match self {
            Self::Wayland => Some(("wl-paste", &["--no-newline", "--type", "text/plain"])),
            Self::X11 => Some(("xclip", &["-selection", "clipboard", "-o"])),
            Self::X11Xsel => None,
        }
    }

    fn write_command(self) -> (&'static str, &'static [&'static str]) {
        match self {
            Self::Wayland => ("wl-copy", &["--type", "text/plain;charset=utf-8"]),
            Self::X11 => (
                "xclip",
                &["-selection", "clipboard", "-i", "-t", "UTF8_STRING"],
            ),
            Self::X11Xsel => ("xsel", &["--clipboard", "--input"]),
        }
    }

    /// Error substrings indicating the requested UTF-8 type is absent, so the
    /// plain-text fallback read should be tried before declaring no text.
    fn target_unavailable_markers(self) -> &'static [&'static str] {
        match self {
            Self::Wayland => &[
                "no suitable type of content copied",
                "clipboard content is not available",
            ],
            Self::X11 => &["target utf8_string not available"],
            Self::X11Xsel => &[],
        }
    }

    /// Empty-selection or non-text messages printed by supported tool versions.
    fn empty_selection_markers(self) -> &'static [&'static str] {
        match self {
            // wl-clipboard 2.1 prints "No selection"; 2.2 prints "Nothing is
            // copied"; non-text (e.g. PNG screenshot) prints "No suitable type
            // of content copied" or "Clipboard content is not available".
            Self::Wayland => &[
                "no selection",
                "nothing is copied",
                "no suitable type of content copied",
                "clipboard content is not available",
            ],
            Self::X11 => &[
                "target string not available",
                "target utf8_string not available",
            ],
            Self::X11Xsel => &[],
        }
    }

    fn reports_target_unavailable(self, output: &ProcessOutput) -> bool {
        if output.success || !output.stdout.is_empty() {
            return false;
        }
        let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
        self.target_unavailable_markers()
            .iter()
            .any(|marker| stderr.contains(marker))
    }

    /// Whether a failed read means the selection is empty or non-text rather
    /// than a broken backend.
    fn reports_empty_selection(self, output: &ProcessOutput) -> bool {
        if output.success || !output.stdout.is_empty() {
            return false;
        }
        let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
        self.empty_selection_markers()
            .iter()
            .any(|marker| stderr.contains(marker))
    }

    fn missing_tool(self) -> DesktopError {
        match self {
            Self::Wayland => DesktopError::Unsupported("wl-clipboard is not installed"),
            Self::X11 => DesktopError::Unsupported("xclip is not installed"),
            Self::X11Xsel => DesktopError::Unsupported("xsel is not installed"),
        }
    }
}

/// Describe a non-zero exit as a backend error.
fn failure(program: &str, output: &ProcessOutput) -> DesktopError {
    let stderr = output.stderr_trimmed();
    let code = match output.code {
        Some(code) => code.to_string(),
        None => "a signal".to_string(),
    };
    let detail = if stderr.is_empty() {
        format!("{program} exited with {code}")
    } else {
        format!("{program} exited with {code}: {stderr}")
    };
    DesktopError::Backend(detail)
}

/// Clipboard access through the session's command-line clipboard tools.
pub struct CommandClipboard {
    flavor: ClipboardFlavor,
    runner: Arc<dyn ProcessRunner>,
}

impl CommandClipboard {
    /// Build a clipboard adapter for an explicit tool set and runner.
    #[must_use]
    pub fn new(flavor: ClipboardFlavor, runner: Arc<dyn ProcessRunner>) -> Self {
        Self { flavor, runner }
    }

    /// Build a clipboard adapter for an explicit flavor using the bounded
    /// clipboard command timeout.
    #[must_use]
    pub fn with_flavor(flavor: ClipboardFlavor) -> Self {
        Self::new(
            flavor,
            Arc::new(StdProcessRunner::with_timeout(CLIPBOARD_COMMAND_TIMEOUT)),
        )
    }

    /// Build a clipboard adapter for the current session.
    #[must_use]
    pub fn detect() -> Self {
        Self::with_flavor(ClipboardFlavor::detect())
    }

    async fn execute(
        &self,
        program: &'static str,
        args: &'static [&'static str],
        stdin: Option<&[u8]>,
    ) -> Result<ProcessOutput> {
        let owned_args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
        self.runner
            .run(program, &owned_args, stdin)
            .await
            .map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    self.flavor.missing_tool()
                } else {
                    DesktopError::Backend(format!("failed to run {program}: {error}"))
                }
            })
    }

    async fn read_once(&self) -> Result<Option<String>> {
        let (program, args) = self.flavor.read_command();
        let output = self.execute(program, args, None).await?;
        if output.success {
            return decode_clipboard_stdout(program, output.stdout);
        }

        if self.flavor.reports_target_unavailable(&output) {
            if let Some((fb_program, fb_args)) = self.flavor.fallback_read_command() {
                let fb_output = self.execute(fb_program, fb_args, None).await?;
                if fb_output.success {
                    return decode_clipboard_stdout(fb_program, fb_output.stdout);
                }
                if self.flavor.reports_empty_selection(&fb_output) {
                    return Ok(None);
                }
                return Err(failure(fb_program, &fb_output));
            }
        }

        if self.flavor.reports_empty_selection(&output) {
            return Ok(None);
        }
        Err(failure(program, &output))
    }

    async fn write_once(&self, text: &str) -> Result<()> {
        let (program, args) = self.flavor.write_command();
        let output = self.execute(program, args, Some(text.as_bytes())).await?;
        if !output.success {
            return Err(failure(program, &output));
        }
        Ok(())
    }
}

fn decode_clipboard_stdout(program: &str, stdout: Vec<u8>) -> Result<Option<String>> {
    if stdout.is_empty() {
        return Ok(None);
    }
    String::from_utf8(stdout)
        .map(Some)
        .map_err(|_| DesktopError::Backend(format!("{program} returned non-UTF-8 text")))
}

fn is_retryable_backend_error(error: &DesktopError) -> bool {
    matches!(
        error,
        DesktopError::Backend(msg) if !msg.contains("non-UTF-8") && !msg.contains("timed out")
    )
}

#[async_trait]
impl Clipboard for CommandClipboard {
    async fn read_text(&self) -> Result<Option<String>> {
        match self.read_once().await {
            Ok(text) => Ok(text),
            Err(error) if is_retryable_backend_error(&error) => {
                tokio::time::sleep(TRANSIENT_RETRY_DELAY).await;
                self.read_once().await
            }
            Err(error) => Err(error),
        }
    }

    async fn write_text(&self, text: &str) -> Result<()> {
        match self.write_once(text).await {
            Ok(()) => Ok(()),
            Err(error) if is_retryable_backend_error(&error) => {
                tokio::time::sleep(TRANSIENT_RETRY_DELAY).await;
                self.write_once(text).await
            }
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::process::fake::{FakeCall, FakeProcessRunner};

    enum Reply {
        Output {
            code: i32,
            stdout: Vec<u8>,
            stderr: Vec<u8>,
        },
        Missing,
    }

    fn clipboard(
        flavor: ClipboardFlavor,
        reply: Reply,
    ) -> (CommandClipboard, Arc<FakeProcessRunner>) {
        let runner = match reply {
            Reply::Missing => FakeProcessRunner::with_run_error(io::ErrorKind::NotFound, "missing"),
            Reply::Output {
                code,
                stdout,
                stderr,
            } => FakeProcessRunner::with_run_output(ProcessOutput {
                success: code == 0,
                code: Some(code),
                stdout,
                stderr,
            }),
        };
        let clipboard =
            CommandClipboard::new(flavor, Arc::clone(&runner) as Arc<dyn ProcessRunner>);
        (clipboard, runner)
    }

    fn call(program: &str, args: &[&str], stdin: Option<&[u8]>) -> FakeCall {
        FakeCall {
            program: program.to_string(),
            args: args.iter().map(|arg| (*arg).to_string()).collect(),
            stdin: stdin.map(<[u8]>::to_vec),
        }
    }

    #[tokio::test]
    async fn wayland_read_uses_wl_paste_utf8_type() {
        let (clipboard, runner) = clipboard(
            ClipboardFlavor::Wayland,
            Reply::Output {
                code: 0,
                stdout: b"hello".to_vec(),
                stderr: Vec::new(),
            },
        );

        assert_eq!(
            clipboard.read_text().await.unwrap(),
            Some("hello".to_string())
        );
        assert_eq!(
            runner.calls(),
            vec![call(
                "wl-paste",
                &["--no-newline", "--type", "text/plain;charset=utf-8"],
                None
            )]
        );
    }

    #[tokio::test]
    async fn wayland_read_falls_back_to_plain_text_when_utf8_type_absent() {
        let runner = FakeProcessRunner::new();
        runner.push_run(Ok(ProcessOutput::failed(
            Some(1),
            b"No suitable type of content copied".to_vec(),
        )));
        runner.push_run(Ok(ProcessOutput::ok(b"fallback text".to_vec())));
        let clipboard = CommandClipboard::new(
            ClipboardFlavor::Wayland,
            Arc::clone(&runner) as Arc<dyn ProcessRunner>,
        );

        assert_eq!(
            clipboard.read_text().await.unwrap(),
            Some("fallback text".to_string())
        );
        assert_eq!(
            runner.calls(),
            vec![
                call(
                    "wl-paste",
                    &["--no-newline", "--type", "text/plain;charset=utf-8"],
                    None
                ),
                call("wl-paste", &["--no-newline", "--type", "text/plain"], None),
            ]
        );
    }

    #[tokio::test]
    async fn wayland_write_uses_wl_copy_utf8_type() {
        let (clipboard, runner) = clipboard(
            ClipboardFlavor::Wayland,
            Reply::Output {
                code: 0,
                stdout: Vec::new(),
                stderr: Vec::new(),
            },
        );

        clipboard.write_text("hi").await.unwrap();
        assert_eq!(
            runner.calls(),
            vec![call(
                "wl-copy",
                &["--type", "text/plain;charset=utf-8"],
                Some(b"hi")
            )]
        );
    }

    #[tokio::test]
    async fn x11_read_uses_xclip_utf8_string_and_falls_back_to_string() {
        let (clipboard, runner) = clipboard(
            ClipboardFlavor::X11,
            Reply::Output {
                code: 0,
                stdout: b"hello".to_vec(),
                stderr: Vec::new(),
            },
        );

        assert_eq!(
            clipboard.read_text().await.unwrap(),
            Some("hello".to_string())
        );
        assert_eq!(
            runner.calls(),
            vec![call(
                "xclip",
                &["-selection", "clipboard", "-o", "-t", "UTF8_STRING"],
                None
            )]
        );

        let fallback_runner = FakeProcessRunner::new();
        fallback_runner.push_run(Ok(ProcessOutput::failed(
            Some(1),
            b"Error: target UTF8_STRING not available".to_vec(),
        )));
        fallback_runner.push_run(Ok(ProcessOutput::ok(b"ascii".to_vec())));
        let fallback_cb = CommandClipboard::new(
            ClipboardFlavor::X11,
            Arc::clone(&fallback_runner) as Arc<dyn ProcessRunner>,
        );
        assert_eq!(
            fallback_cb.read_text().await.unwrap(),
            Some("ascii".to_string())
        );
        assert_eq!(
            fallback_runner.calls(),
            vec![
                call(
                    "xclip",
                    &["-selection", "clipboard", "-o", "-t", "UTF8_STRING"],
                    None
                ),
                call("xclip", &["-selection", "clipboard", "-o"], None),
            ]
        );
    }

    #[tokio::test]
    async fn x11_write_uses_xclip_utf8_string() {
        let (clipboard, runner) = clipboard(
            ClipboardFlavor::X11,
            Reply::Output {
                code: 0,
                stdout: Vec::new(),
                stderr: Vec::new(),
            },
        );

        clipboard.write_text("hi").await.unwrap();
        assert_eq!(
            runner.calls(),
            vec![call(
                "xclip",
                &["-selection", "clipboard", "-i", "-t", "UTF8_STRING"],
                Some(b"hi")
            )]
        );
    }

    #[tokio::test]
    async fn x11_xsel_read_and_write_work() {
        let runner = FakeProcessRunner::new();
        runner.push_run(Ok(ProcessOutput::ok(b"from xsel".to_vec())));
        runner.push_run(Ok(ProcessOutput::ok(Vec::new())));
        let clipboard = CommandClipboard::new(
            ClipboardFlavor::X11Xsel,
            Arc::clone(&runner) as Arc<dyn ProcessRunner>,
        );

        assert_eq!(
            clipboard.read_text().await.unwrap(),
            Some("from xsel".to_string())
        );
        clipboard.write_text("to xsel").await.unwrap();
        assert_eq!(
            runner.calls(),
            vec![
                call("xsel", &["--clipboard", "--output"], None),
                call("xsel", &["--clipboard", "--input"], Some(b"to xsel")),
            ]
        );
    }

    #[tokio::test]
    async fn missing_tool_is_unsupported() {
        let (clipboard, _) = clipboard(ClipboardFlavor::X11, Reply::Missing);

        let error = clipboard.read_text().await.unwrap_err();
        assert!(
            matches!(&error, DesktopError::Unsupported(message) if message.contains("xclip")),
            "unexpected error: {error}"
        );
    }

    #[tokio::test]
    async fn wayland_empty_and_non_text_selections_are_none() {
        for stderr in [
            b"No selection".as_slice(),
            b"Nothing is copied".as_slice(),
            b"No suitable type of content copied".as_slice(),
            b"Clipboard content is not available as requested type".as_slice(),
        ] {
            let (clipboard, _) = clipboard(
                ClipboardFlavor::Wayland,
                Reply::Output {
                    code: 1,
                    stdout: Vec::new(),
                    stderr: stderr.to_vec(),
                },
            );
            assert_eq!(clipboard.read_text().await.unwrap(), None);
        }
    }

    #[tokio::test]
    async fn x11_missing_target_is_none() {
        let (clipboard, _) = clipboard(
            ClipboardFlavor::X11,
            Reply::Output {
                code: 1,
                stdout: Vec::new(),
                stderr: b"Error: target STRING not available".to_vec(),
            },
        );

        assert_eq!(clipboard.read_text().await.unwrap(), None);
    }

    #[tokio::test]
    async fn transient_failure_recovers_on_retry() {
        let runner = FakeProcessRunner::new();
        runner.push_run(Ok(ProcessOutput::failed(
            Some(1),
            b"temporary busy".to_vec(),
        )));
        runner.push_run(Ok(ProcessOutput::ok(b"recovered".to_vec())));
        let clipboard = CommandClipboard::new(
            ClipboardFlavor::Wayland,
            Arc::clone(&runner) as Arc<dyn ProcessRunner>,
        );

        assert_eq!(
            clipboard.read_text().await.unwrap(),
            Some("recovered".to_string())
        );
        assert_eq!(runner.calls().len(), 2);
    }

    #[tokio::test]
    async fn real_failure_is_backend_error() {
        let (clipboard, _) = clipboard(
            ClipboardFlavor::Wayland,
            Reply::Output {
                code: 1,
                stdout: Vec::new(),
                stderr: b"Failed to connect to a Wayland server".to_vec(),
            },
        );

        let error = clipboard.read_text().await.unwrap_err();
        assert!(
            matches!(
                &error,
                DesktopError::Backend(message)
                    if message.contains("wl-paste")
                        && message.contains("Failed to connect to a Wayland server")
            ),
            "unexpected error: {error}"
        );
    }

    #[tokio::test]
    async fn empty_selection_marker_with_output_is_backend_error() {
        let (clipboard, _) = clipboard(
            ClipboardFlavor::Wayland,
            Reply::Output {
                code: 1,
                stdout: b"partial".to_vec(),
                stderr: b"No selection".to_vec(),
            },
        );

        let error = clipboard.read_text().await.unwrap_err();
        assert!(
            matches!(&error, DesktopError::Backend(message) if message.contains("wl-paste")),
            "unexpected error: {error}"
        );
    }

    #[tokio::test]
    async fn non_utf8_output_is_backend_error() {
        let (clipboard, _) = clipboard(
            ClipboardFlavor::X11,
            Reply::Output {
                code: 0,
                stdout: vec![0xff, 0xfe],
                stderr: Vec::new(),
            },
        );

        let error = clipboard.read_text().await.unwrap_err();
        assert!(
            matches!(
                &error,
                DesktopError::Backend(message) if message.contains("non-UTF-8")
            ),
            "unexpected error: {error}"
        );
    }

    #[test]
    fn flavor_detection_prefers_xclip_then_xsel_on_x11() {
        assert_eq!(
            ClipboardFlavor::detect_with_probe(true, |_| true),
            ClipboardFlavor::Wayland
        );
        assert_eq!(
            ClipboardFlavor::detect_with_probe(false, |p| p == "xclip" || p == "xsel"),
            ClipboardFlavor::X11
        );
        assert_eq!(
            ClipboardFlavor::detect_with_probe(false, |p| p == "xsel"),
            ClipboardFlavor::X11Xsel
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn write_does_not_wait_for_a_grandchild_holding_stderr() {
        // The background sleep inherits stderr and outlives the shell, which
        // matches the wl-copy and xclip selection owner.
        let script = "(sleep 5) & cat >/dev/null".to_string();
        let output = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            StdProcessRunner::new().run("sh", &["-c".to_string(), script], Some(b"hi")),
        )
        .await
        .expect("write must return before the grandchild exits")
        .expect("runner");

        assert!(output.success);
        assert!(output.stderr.is_empty());
    }

    #[test]
    fn desktop_accepts_the_command_clipboard() {
        let desktop =
            crate::Desktop::default().with_clipboard(Arc::new(CommandClipboard::detect()));
        assert!(desktop.capabilities().clipboard);
    }
}
