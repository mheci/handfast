//! Screensaver and sleep inhibition on Windows through `SetThreadExecutionState`.
//!
//! `SetThreadExecutionState` is per-thread in Win32, so inhibition runs on one
//! dedicated background OS thread while at least one holder is active. Dropping
//! the last holder (or dropping the adapter) wakes that thread so it restores
//! `ES_CONTINUOUS` on the exact same OS thread before exiting.

use std::sync::{mpsc, Mutex};
use std::thread::JoinHandle;

use async_trait::async_trait;
use windows_sys::Win32::System::Power::{
    SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
    EXECUTION_STATE,
};

use crate::error::{DesktopError, Result};
use crate::traits::Screensaver;

const INHIBIT_FLAGS: EXECUTION_STATE = ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED;

/// Trait over the Win32 execution-state call so tests can verify refcounting
/// and cleanup without perturbing the host power state.
pub trait ExecutionStateOp: Send + Sync + 'static {
    /// Apply `flags`, returning `true` when Win32 accepted them.
    fn set(&self, flags: EXECUTION_STATE) -> bool;
}

/// Real Win32 `SetThreadExecutionState` caller.
#[derive(Debug, Clone, Copy, Default)]
pub struct Win32ExecutionState;

impl ExecutionStateOp for Win32ExecutionState {
    #[allow(unsafe_code)]
    fn set(&self, flags: EXECUTION_STATE) -> bool {
        // SAFETY: `SetThreadExecutionState` accepts a bitmask value and has no
        // pointer or memory preconditions.
        unsafe { SetThreadExecutionState(flags) != 0 }
    }
}

struct ActiveInhibition {
    holders: usize,
    release_tx: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl ActiveInhibition {
    fn stop(&mut self) {
        self.release_tx.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Screensaver inhibition backed by `SetThreadExecutionState`.
pub struct WindowsScreensaver {
    op: std::sync::Arc<dyn ExecutionStateOp>,
    active: Mutex<Option<ActiveInhibition>>,
}

impl WindowsScreensaver {
    /// Build a screensaver inhibitor backed by Win32 `SetThreadExecutionState`.
    #[must_use]
    pub fn new() -> Self {
        Self::with_op(std::sync::Arc::new(Win32ExecutionState))
    }

    /// Build a screensaver inhibitor over a custom operation for testing.
    #[must_use]
    pub fn with_op(op: std::sync::Arc<dyn ExecutionStateOp>) -> Self {
        Self {
            op,
            active: Mutex::new(None),
        }
    }
}

impl Default for WindowsScreensaver {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for WindowsScreensaver {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.active.lock() {
            if let Some(mut active) = guard.take() {
                active.stop();
            }
        }
    }
}

#[async_trait]
impl Screensaver for WindowsScreensaver {
    async fn inhibit(&self, _reason: &str) -> Result<()> {
        let mut guard = self
            .active
            .lock()
            .map_err(|_| DesktopError::Backend("screensaver lock poisoned".to_string()))?;
        if let Some(active) = guard.as_mut() {
            active.holders = active.holders.saturating_add(1);
            return Ok(());
        }

        let op = std::sync::Arc::clone(&self.op);
        let (ready_tx, ready_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("handfast-screensaver".to_string())
            .spawn(move || {
                let ok = op.set(INHIBIT_FLAGS);
                let _ = ready_tx.send(ok);
                if ok {
                    let _ = release_rx.recv();
                    let _ = op.set(ES_CONTINUOUS);
                }
            })
            .map_err(|error| {
                DesktopError::Backend(format!("failed to start screensaver thread: {error}"))
            })?;

        let started = ready_rx.recv().unwrap_or(false);
        if !started {
            let _ = thread.join();
            return Err(DesktopError::Backend(
                "SetThreadExecutionState failed".to_string(),
            ));
        }

        *guard = Some(ActiveInhibition {
            holders: 1,
            release_tx: Some(release_tx),
            thread: Some(thread),
        });
        Ok(())
    }

    async fn release(&self) -> Result<()> {
        let to_stop = {
            let mut guard = self
                .active
                .lock()
                .map_err(|_| DesktopError::Backend("screensaver lock poisoned".to_string()))?;
            let Some(mut active) = guard.take() else {
                return Ok(());
            };
            active.holders = active.holders.saturating_sub(1);
            if active.holders > 0 {
                *guard = Some(active);
                return Ok(());
            }
            active
        };
        tokio::task::spawn_blocking(move || {
            let mut active = to_stop;
            active.stop();
        })
        .await
        .map_err(|error| DesktopError::Backend(format!("screensaver release join: {error}")))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    struct FakeExecState {
        calls: Mutex<Vec<EXECUTION_STATE>>,
        ok: bool,
    }

    impl ExecutionStateOp for FakeExecState {
        fn set(&self, flags: EXECUTION_STATE) -> bool {
            self.calls.lock().unwrap().push(flags);
            self.ok
        }
    }

    #[tokio::test]
    async fn refcounted_inhibit_and_release_restore_es_continuous() {
        let fake = Arc::new(FakeExecState {
            calls: Mutex::new(Vec::new()),
            ok: true,
        });
        let saver = WindowsScreensaver::with_op(Arc::clone(&fake) as Arc<dyn ExecutionStateOp>);

        saver.inhibit("phone-1").await.unwrap();
        saver.inhibit("phone-2").await.unwrap();
        assert_eq!(*fake.calls.lock().unwrap(), vec![INHIBIT_FLAGS]);

        saver.release().await.unwrap();
        assert_eq!(*fake.calls.lock().unwrap(), vec![INHIBIT_FLAGS]);

        saver.release().await.unwrap();
        assert_eq!(
            *fake.calls.lock().unwrap(),
            vec![INHIBIT_FLAGS, ES_CONTINUOUS]
        );
    }

    #[tokio::test]
    async fn drop_releases_an_active_inhibition() {
        let fake = Arc::new(FakeExecState {
            calls: Mutex::new(Vec::new()),
            ok: true,
        });
        {
            let saver = WindowsScreensaver::with_op(Arc::clone(&fake) as Arc<dyn ExecutionStateOp>);
            saver.inhibit("phone-1").await.unwrap();
        }
        assert_eq!(
            *fake.calls.lock().unwrap(),
            vec![INHIBIT_FLAGS, ES_CONTINUOUS]
        );
    }

    #[tokio::test]
    async fn failure_reports_backend_error() {
        let fake = Arc::new(FakeExecState {
            calls: Mutex::new(Vec::new()),
            ok: false,
        });
        let saver = WindowsScreensaver::with_op(Arc::clone(&fake) as Arc<dyn ExecutionStateOp>);
        let err = saver.inhibit("phone-1").await.unwrap_err();
        assert!(matches!(err, DesktopError::Backend(_)));
    }
}
