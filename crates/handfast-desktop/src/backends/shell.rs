//! URL opening through `xdg-open`.

use std::io;
use std::sync::Arc;

use async_trait::async_trait;

use crate::error::{DesktopError, Result};
use crate::traits::Shell;

use super::process::{ProcessRunner, StdProcessRunner};

const PROGRAM: &str = "xdg-open";

/// URL opening through `xdg-open`.
pub struct XdgOpenShell {
    runner: Arc<dyn ProcessRunner>,
}

impl XdgOpenShell {
    /// Build a shell adapter that runs the real `xdg-open`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            runner: Arc::new(StdProcessRunner::new()),
        }
    }

    /// Build a shell adapter over a custom runner.
    #[must_use]
    pub fn with_runner(runner: Arc<dyn ProcessRunner>) -> Self {
        Self { runner }
    }
}

impl Default for XdgOpenShell {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Shell for XdgOpenShell {
    async fn open_url(&self, url: &str) -> Result<()> {
        // Defense-in-depth validation: never pass empty, option-like, control-
        // character-bearing, or unsafe-scheme URLs (such as file://) to xdg-open.
        if url.is_empty() || url.starts_with('-') || url.chars().any(char::is_control) {
            return Err(DesktopError::Backend(
                "refusing to open an empty, option-like, or control-char URL".to_string(),
            ));
        }
        let Some((scheme, _)) = url.split_once(':') else {
            return Err(DesktopError::Backend(
                "refusing to open a URL without a scheme".to_string(),
            ));
        };
        if !matches!(
            scheme.to_ascii_lowercase().as_str(),
            "http" | "https" | "mailto"
        ) {
            return Err(DesktopError::Backend(format!(
                "refusing to open disallowed URL scheme: {scheme}"
            )));
        }
        self.runner
            .spawn_detached(PROGRAM, &[url.to_string()])
            .map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    DesktopError::Unsupported("xdg-open is not installed")
                } else {
                    DesktopError::Backend(format!("failed to run {PROGRAM}: {error}"))
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::process::fake::FakeProcessRunner;

    fn shell(failure: Option<io::ErrorKind>) -> (XdgOpenShell, Arc<FakeProcessRunner>) {
        let runner = FakeProcessRunner::new();
        if let Some(kind) = failure {
            runner.push_detached(Err(io::Error::from(kind)));
        }
        let shell = XdgOpenShell::with_runner(Arc::clone(&runner) as Arc<dyn ProcessRunner>);
        (shell, runner)
    }

    #[tokio::test]
    async fn open_url_passes_the_url_as_one_argument() {
        let (shell, runner) = shell(None);

        shell.open_url("https://example.com/a b").await.unwrap();
        let calls: Vec<(String, Vec<String>)> = runner
            .calls()
            .into_iter()
            .map(|call| (call.program, call.args))
            .collect();
        assert_eq!(
            calls,
            vec![(
                "xdg-open".to_string(),
                vec!["https://example.com/a b".to_string()]
            )]
        );
    }

    #[tokio::test]
    async fn option_like_url_is_refused() {
        let (shell, runner) = shell(None);

        let error = shell.open_url("--help").await.unwrap_err();
        assert!(
            matches!(&error, DesktopError::Backend(message) if message.contains("refusing")),
            "unexpected error: {error}"
        );
        assert!(runner.calls().is_empty());
    }

    #[tokio::test]
    async fn missing_tool_is_unsupported() {
        let (shell, _) = shell(Some(io::ErrorKind::NotFound));

        let error = shell.open_url("https://example.com").await.unwrap_err();
        assert!(
            matches!(&error, DesktopError::Unsupported(message) if message.contains("xdg-open")),
            "unexpected error: {error}"
        );
    }

    #[tokio::test]
    async fn unsafe_scheme_and_control_chars_are_refused() {
        let (shell, runner) = shell(None);
        assert!(shell.open_url("file:///etc/passwd").await.is_err());
        assert!(shell.open_url("javascript:alert(1)").await.is_err());
        assert!(shell.open_url("https://example.com/\nfoo").await.is_err());
        assert!(runner.calls().is_empty());
    }
}
