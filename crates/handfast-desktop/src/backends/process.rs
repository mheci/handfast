//! Shared external-process execution seam for CLI-backed desktop adapters.
//!
//! Linux desktop adapters shell out to standard system utilities (`wl-copy`,
//! `xclip`, `notify-send`, `gdbus`, `wpctl`, `loginctl`, `mmcli`, `playerctl`,
//! `xdotool`, `xdg-open`, `wlay`, `weston`, `systemd-inhibit`). Routing all of
//! them through [`ProcessRunner`] keeps timeout handling, child reaping, and
//! test faking in one place.

use std::io;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use tokio::io::AsyncWriteExt;

/// Default upper bound for a single short-lived command invocation.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);

/// Captured result of a finished child process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessOutput {
    /// Whether the process exited with status zero.
    pub success: bool,
    /// Exit code, or `None` when the process was terminated by a signal.
    pub code: Option<i32>,
    /// Bytes written to standard output.
    pub stdout: Vec<u8>,
    /// Bytes written to standard error.
    pub stderr: Vec<u8>,
}

impl ProcessOutput {
    /// Build a successful output with exit code `0` and the given stdout bytes.
    #[must_use]
    pub fn ok(stdout: impl Into<Vec<u8>>) -> Self {
        Self {
            success: true,
            code: Some(0),
            stdout: stdout.into(),
            stderr: Vec::new(),
        }
    }

    /// Build a failed output with an optional exit code and stderr bytes.
    #[must_use]
    pub fn failed(code: Option<i32>, stderr: impl Into<Vec<u8>>) -> Self {
        Self {
            success: false,
            code,
            stdout: Vec::new(),
            stderr: stderr.into(),
        }
    }

    /// Borrow `stdout` as UTF-8 text.
    ///
    /// # Errors
    /// Fails when `stdout` contains invalid UTF-8 bytes.
    pub fn stdout_utf8(&self) -> std::result::Result<&str, std::str::Utf8Error> {
        std::str::from_utf8(&self.stdout)
    }

    /// Return `stderr` decoded lossily with leading and trailing whitespace removed.
    #[must_use]
    pub fn stderr_trimmed(&self) -> String {
        String::from_utf8_lossy(&self.stderr).trim().to_string()
    }
}

/// Handle to a long-lived child process managed by an adapter.
pub trait ProcessHandle: Send + Sync {
    /// Terminate the managed child process and release any held resources.
    fn kill(&self);
}

/// [`ProcessHandle`] backed by a [`std::process::Child`].
///
/// Holds the child's stdin pipe open until [`Self::kill`] or [`Drop`] runs, so
/// pipe-bound children (such as `systemd-inhibit ... cat`) exit automatically
/// even if the parent process is killed with `SIGKILL`.
pub struct StdProcessHandle {
    stdin: Mutex<Option<ChildStdin>>,
    child: Mutex<Option<Child>>,
}

impl StdProcessHandle {
    /// Wrap a spawned [`Child`] whose stdin may be piped.
    #[must_use]
    pub fn from_child(mut child: Child) -> Self {
        let stdin = child.stdin.take();
        Self {
            stdin: Mutex::new(stdin),
            child: Mutex::new(Some(child)),
        }
    }
}

impl ProcessHandle for StdProcessHandle {
    fn kill(&self) {
        if let Ok(mut guard) = self.stdin.lock() {
            guard.take();
        }
        if let Ok(mut guard) = self.child.lock() {
            if let Some(mut child) = guard.take() {
                if child.try_wait().ok().flatten().is_none() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        }
    }
}

impl Drop for StdProcessHandle {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Abstraction over running and spawning external processes.
#[async_trait]
pub trait ProcessRunner: Send + Sync {
    /// Run `program` with `args`, optionally writing `stdin`, and capture output.
    ///
    /// # Errors
    /// Fails when the process cannot be started, times out, or its streams
    /// cannot be driven.
    async fn run(
        &self,
        program: &str,
        args: &[String],
        stdin: Option<&[u8]>,
    ) -> io::Result<ProcessOutput>;

    /// Start `program` with `args` detached and return without waiting for exit.
    ///
    /// # Errors
    /// Fails when the process cannot be started.
    fn spawn_detached(&self, program: &str, args: &[String]) -> io::Result<()>;

    /// Start `program` with `args` and return a handle that stops it on kill or drop.
    ///
    /// # Errors
    /// Fails when the process cannot be started.
    fn spawn_managed(&self, program: &str, args: &[String]) -> io::Result<Arc<dyn ProcessHandle>>;
}

/// [`ProcessRunner`] backed by [`tokio::process::Command`] and [`std::process::Command`].
#[derive(Debug, Clone, Copy)]
pub struct StdProcessRunner {
    timeout: Duration,
}

impl StdProcessRunner {
    /// Build a runner with [`DEFAULT_TIMEOUT`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Build a runner with an explicit per-command timeout.
    #[must_use]
    pub const fn with_timeout(timeout: Duration) -> Self {
        Self { timeout }
    }
}

impl Default for StdProcessRunner {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ProcessRunner for StdProcessRunner {
    async fn run(
        &self,
        program: &str,
        args: &[String],
        stdin: Option<&[u8]>,
    ) -> io::Result<ProcessOutput> {
        let mut command = tokio::process::Command::new(program);
        command.args(args).kill_on_drop(true);
        let Some(input) = stdin else {
            command
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let output = tokio::time::timeout(self.timeout, command.spawn()?.wait_with_output())
                .await
                .map_err(|_| {
                    io::Error::new(io::ErrorKind::TimedOut, format!("{program} timed out"))
                })??;
            return Ok(ProcessOutput {
                success: output.status.success(),
                code: output.status.code(),
                stdout: output.stdout,
                stderr: output.stderr,
            });
        };

        // Tools such as wl-copy and xclip fork a selection owner that keeps
        // stderr open (and xclip also keeps stdout open), so wait_with_output()
        // would block on EOF. Discard stdout, capture stderr in a file, and
        // wait only for the direct child.
        let stderr_file = tempfile::NamedTempFile::new()?;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr_file.reopen()?));
        let mut child = command.spawn()?;
        let mut pipe = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other(format!("{program} stdin was not piped")))?;
        let status = tokio::time::timeout(self.timeout, async {
            pipe.write_all(input).await?;
            drop(pipe);
            child.wait().await
        })
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, format!("{program} timed out")))??;
        let stderr = tokio::fs::read(stderr_file.path()).await?;
        Ok(ProcessOutput {
            success: status.success(),
            code: status.code(),
            stdout: Vec::new(),
            stderr: stderr.trim_ascii().to_vec(),
        })
    }

    fn spawn_detached(&self, program: &str, args: &[String]) -> io::Result<()> {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let mut child = tokio::process::Command::new(program)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            handle.spawn(async move {
                let _ = child.wait().await;
            });
            return Ok(());
        }

        let mut child = std::process::Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let _ = std::thread::Builder::new()
            .name("handfast-reap".to_string())
            .spawn(move || {
                let _ = child.wait();
            });
        Ok(())
    }

    fn spawn_managed(&self, program: &str, args: &[String]) -> io::Result<Arc<dyn ProcessHandle>> {
        let child = std::process::Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(Arc::new(StdProcessHandle::from_child(child)))
    }
}

/// Recorded invocation and scripted fake runner for unit tests.
#[cfg(test)]
pub mod fake {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// One recorded invocation made against [`FakeProcessRunner`].
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct FakeCall {
        /// Program name passed to the runner.
        pub program: String,
        /// Arguments passed to the runner.
        pub args: Vec<String>,
        /// Optional stdin bytes passed to [`ProcessRunner::run`].
        pub stdin: Option<Vec<u8>>,
    }

    /// [`ProcessHandle`] that counts how many times [`ProcessHandle::kill`] was called.
    #[derive(Debug, Default)]
    pub struct CountingHandle {
        kills: AtomicUsize,
    }

    impl CountingHandle {
        /// Number of times [`ProcessHandle::kill`] was invoked.
        #[must_use]
        pub fn kills(&self) -> usize {
            self.kills.load(Ordering::SeqCst)
        }
    }

    impl ProcessHandle for CountingHandle {
        fn kill(&self) {
            self.kills.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Scriptable [`ProcessRunner`] for unit tests.
    #[derive(Default)]
    pub struct FakeProcessRunner {
        run_queue: Mutex<VecDeque<io::Result<ProcessOutput>>>,
        default_run: Mutex<Option<io::Result<ProcessOutput>>>,
        detached_queue: Mutex<VecDeque<io::Result<()>>>,
        managed_queue: Mutex<VecDeque<io::Result<()>>>,
        calls: Mutex<Vec<FakeCall>>,
        handles: Mutex<Vec<Arc<CountingHandle>>>,
    }

    impl FakeProcessRunner {
        /// Build a fake runner whose `run` calls succeed with empty output unless configured.
        #[must_use]
        pub fn new() -> Arc<Self> {
            Arc::new(Self::default())
        }

        /// Configure a repeating result returned by every [`ProcessRunner::run`] call.
        pub fn with_run_output(output: ProcessOutput) -> Arc<Self> {
            let runner = Self::new();
            *runner.default_run.lock().unwrap() = Some(Ok(output));
            runner
        }

        /// Configure a repeating error kind returned by every [`ProcessRunner::run`] call.
        pub fn with_run_error(kind: io::ErrorKind, message: &str) -> Arc<Self> {
            let runner = Self::new();
            *runner.default_run.lock().unwrap() = Some(Err(io::Error::new(kind, message)));
            runner
        }

        /// Push a one-shot result for the next [`ProcessRunner::run`] call.
        pub fn push_run(&self, result: io::Result<ProcessOutput>) {
            self.run_queue.lock().unwrap().push_back(result);
        }

        /// Push a one-shot result for the next [`ProcessRunner::spawn_detached`] call.
        pub fn push_detached(&self, result: io::Result<()>) {
            self.detached_queue.lock().unwrap().push_back(result);
        }

        /// Push a one-shot result for the next [`ProcessRunner::spawn_managed`] call.
        pub fn push_managed(&self, result: io::Result<()>) {
            self.managed_queue.lock().unwrap().push_back(result);
        }

        /// All calls recorded across `run`, `spawn_detached`, and `spawn_managed`.
        #[must_use]
        pub fn calls(&self) -> Vec<FakeCall> {
            self.calls.lock().unwrap().clone()
        }

        /// All handles issued by [`ProcessRunner::spawn_managed`].
        #[must_use]
        pub fn handles(&self) -> Vec<Arc<CountingHandle>> {
            self.handles.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl ProcessRunner for FakeProcessRunner {
        async fn run(
            &self,
            program: &str,
            args: &[String],
            stdin: Option<&[u8]>,
        ) -> io::Result<ProcessOutput> {
            self.calls.lock().unwrap().push(FakeCall {
                program: program.to_string(),
                args: args.to_vec(),
                stdin: stdin.map(<[u8]>::to_vec),
            });
            if let Some(next) = self.run_queue.lock().unwrap().pop_front() {
                return next;
            }
            match self.default_run.lock().unwrap().as_ref() {
                Some(Ok(output)) => Ok(output.clone()),
                Some(Err(err)) => Err(io::Error::new(err.kind(), err.to_string())),
                None => Ok(ProcessOutput::ok(Vec::new())),
            }
        }

        fn spawn_detached(&self, program: &str, args: &[String]) -> io::Result<()> {
            self.calls.lock().unwrap().push(FakeCall {
                program: program.to_string(),
                args: args.to_vec(),
                stdin: None,
            });
            self.detached_queue
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(Ok(()))
        }

        fn spawn_managed(
            &self,
            program: &str,
            args: &[String],
        ) -> io::Result<Arc<dyn ProcessHandle>> {
            self.calls.lock().unwrap().push(FakeCall {
                program: program.to_string(),
                args: args.to_vec(),
                stdin: None,
            });
            if let Some(Err(err)) = self.managed_queue.lock().unwrap().pop_front() {
                return Err(err);
            }
            let handle = Arc::new(CountingHandle::default());
            self.handles.lock().unwrap().push(Arc::clone(&handle));
            Ok(handle as Arc<dyn ProcessHandle>)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_output_helpers_decode_utf8_and_trim_stderr() {
        let output = ProcessOutput {
            success: true,
            code: Some(0),
            stdout: b"hello\n".to_vec(),
            stderr: b"  warning line \r\n".to_vec(),
        };
        assert_eq!(output.stdout_utf8().unwrap(), "hello\n");
        assert_eq!(output.stderr_trimmed(), "warning line");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_with_stdin_does_not_wait_for_grandchild_holding_stderr() {
        let script = "(sleep 5) & cat >/dev/null".to_string();
        let output = tokio::time::timeout(
            Duration::from_secs(2),
            StdProcessRunner::new().run("sh", &["-c".to_string(), script], Some(b"hi")),
        )
        .await
        .expect("run must return before the grandchild exits")
        .expect("runner");

        assert!(output.success);
        assert!(output.stderr.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn managed_handle_holds_stdin_and_stops_child_on_kill() {
        let handle = StdProcessRunner::new()
            .spawn_managed("cat", &[])
            .expect("spawn cat");
        handle.kill();
        // Second kill is a safe no-op.
        handle.kill();
    }
}
