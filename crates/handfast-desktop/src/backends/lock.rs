//! Session locking through `loginctl`.

use std::io;
use std::sync::Arc;

use async_trait::async_trait;

use crate::error::{DesktopError, Result};
use crate::traits::Lock;

use super::process::{ProcessRunner, StdProcessRunner};

const PROGRAM: &str = "loginctl";

/// Session locking through `loginctl`.
pub struct LoginctlLock {
    runner: Arc<dyn ProcessRunner>,
}

impl LoginctlLock {
    /// Build a lock adapter that runs the real `loginctl`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            runner: Arc::new(StdProcessRunner::new()),
        }
    }

    /// Build a lock adapter over a custom runner.
    #[must_use]
    pub fn with_runner(runner: Arc<dyn ProcessRunner>) -> Self {
        Self { runner }
    }
}

impl Default for LoginctlLock {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Lock for LoginctlLock {
    async fn lock(&self) -> Result<()> {
        let output = self
            .runner
            .run(PROGRAM, &["lock-session".to_string()], None)
            .await
            .map_err(|error| {
                if error.kind() == io::ErrorKind::NotFound {
                    DesktopError::Unsupported("loginctl is not installed")
                } else {
                    DesktopError::Backend(format!("failed to run {PROGRAM}: {error}"))
                }
            })?;
        if !output.success {
            let stderr = output.stderr_trimmed();
            let code = match output.code {
                Some(code) => code.to_string(),
                None => "a signal".to_string(),
            };
            let detail = if stderr.is_empty() {
                format!("{PROGRAM} exited with {code}")
            } else {
                format!("{PROGRAM} exited with {code}: {stderr}")
            };
            return Err(DesktopError::Backend(detail));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backends::process::fake::FakeProcessRunner;
    use crate::backends::process::ProcessOutput;

    fn lock(result: io::Result<ProcessOutput>) -> (LoginctlLock, Arc<FakeProcessRunner>) {
        let runner = FakeProcessRunner::new();
        runner.push_run(result);
        let lock = LoginctlLock::with_runner(Arc::clone(&runner) as Arc<dyn ProcessRunner>);
        (lock, runner)
    }

    #[tokio::test]
    async fn lock_session_locks_the_current_session() {
        let (lock, runner) = lock(Ok(ProcessOutput::ok(Vec::new())));

        lock.lock().await.unwrap();
        let calls: Vec<Vec<String>> = runner.calls().into_iter().map(|call| call.args).collect();
        assert_eq!(calls, vec![vec!["lock-session".to_string()]]);
    }

    #[tokio::test]
    async fn missing_tool_is_unsupported() {
        let (lock, _) = lock(Err(io::Error::from(io::ErrorKind::NotFound)));

        let error = lock.lock().await.unwrap_err();
        assert!(
            matches!(&error, DesktopError::Unsupported(message) if message.contains("loginctl")),
            "unexpected error: {error}"
        );
    }

    #[tokio::test]
    async fn failed_command_reports_stderr() {
        let (lock, _) = lock(Ok(ProcessOutput::failed(
            Some(1),
            b"Failed to lock session: Access denied\n".as_slice(),
        )));

        let error = lock.lock().await.unwrap_err();
        assert!(
            matches!(
                &error,
                DesktopError::Backend(message)
                    if message.contains("loginctl exited with 1")
                        && message.contains("Access denied")
            ),
            "unexpected error: {error}"
        );
    }
}
