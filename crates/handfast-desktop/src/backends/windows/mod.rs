//! Native Windows desktop backends using Win32 APIs.
//!
//! Every `windows-sys` FFI call is isolated inside narrow `#[allow(unsafe_code)]`
//! functions with explicit safety invariants.

pub mod battery;
pub mod clipboard;
pub(crate) mod desktop_host;
pub mod events;
pub mod input;
pub mod lock;
pub mod notifications;
pub mod screensaver;
pub mod shell;
