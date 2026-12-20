//! Desktop session locking on Windows through `LockWorkStation`.

use std::io;
use std::sync::Arc;

use async_trait::async_trait;
use windows_sys::Win32::System::Shutdown::LockWorkStation;

use crate::error::{DesktopError, Result};
use crate::traits::Lock;

/// Abstraction over the Win32 lock call so tests never lock the host session.
pub trait LockOp: Send + Sync {
    /// Invoke the session lock operation.
    ///
    /// # Errors
    /// Fails with the OS error if locking is rejected.
    fn lock_workstation(&self) -> io::Result<()>;
}

/// Real `LockWorkStation` caller.
#[derive(Debug, Clone, Copy, Default)]
pub struct Win32LockOp;

impl LockOp for Win32LockOp {
    #[allow(unsafe_code)]
    fn lock_workstation(&self) -> io::Result<()> {
        // SAFETY: `LockWorkStation` takes no arguments and has no memory
        // preconditions.
        let ok = unsafe { LockWorkStation() };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// Session locking backed by Win32 `LockWorkStation`.
pub struct WindowsLock {
    op: Arc<dyn LockOp>,
}

impl WindowsLock {
    /// Build a lock adapter backed by `LockWorkStation`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            op: Arc::new(Win32LockOp),
        }
    }

    /// Build a lock adapter over a custom operation for testing.
    #[must_use]
    pub fn with_op(op: Arc<dyn LockOp>) -> Self {
        Self { op }
    }
}

impl Default for WindowsLock {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Lock for WindowsLock {
    async fn lock(&self) -> Result<()> {
        let op = Arc::clone(&self.op);
        tokio::task::spawn_blocking(move || op.lock_workstation())
            .await
            .map_err(|error| DesktopError::Backend(format!("lock task join: {error}")))?
            .map_err(|error| DesktopError::Backend(format!("LockWorkStation: {error}")))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct FakeLock {
        calls: AtomicUsize,
        fail: bool,
    }

    impl LockOp for FakeLock {
        fn lock_workstation(&self) -> io::Result<()> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                Err(io::Error::from(io::ErrorKind::PermissionDenied))
            } else {
                Ok(())
            }
        }
    }

    #[tokio::test]
    async fn lock_invokes_the_operation() {
        let fake = Arc::new(FakeLock {
            calls: AtomicUsize::new(0),
            fail: false,
        });
        let lock = WindowsLock::with_op(Arc::clone(&fake) as Arc<dyn LockOp>);
        lock.lock().await.unwrap();
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn lock_error_surfaces_as_backend_error() {
        let fake = Arc::new(FakeLock {
            calls: AtomicUsize::new(0),
            fail: true,
        });
        let lock = WindowsLock::with_op(Arc::clone(&fake) as Arc<dyn LockOp>);
        let err = lock.lock().await.unwrap_err();
        assert!(matches!(err, DesktopError::Backend(_)));
    }
}
