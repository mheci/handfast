//! Event-driven Windows desktop change listener (`WM_CLIPBOARDUPDATE` and
//! `WM_POWERBROADCAST`).
//!
//! Backed by the unified hidden Win32 desktop host thread in [`super::desktop_host`]
//! so clipboard ownership and desktop change notifications share one OS thread
//! and one `HWND`.

use super::desktop_host;
use crate::DesktopChangeWatch;

/// Return the process-shared [`DesktopChangeWatch`] driven by the unified
/// hidden Win32 desktop host window listening for `WM_CLIPBOARDUPDATE` and
/// `WM_POWERBROADCAST`.
#[must_use]
pub fn shared_change_watch() -> Option<DesktopChangeWatch> {
    desktop_host::shared_host().ok().map(|host| host.watch())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::time::Duration;

    use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        PBT_APMPOWERSTATUSCHANGE, PBT_APMRESUMEAUTOMATIC, WM_CLIPBOARDUPDATE, WM_POWERBROADCAST,
    };

    use super::desktop_host::OwnedWin32DesktopHost;

    #[tokio::test]
    async fn win32_event_listener_wakes_on_clipboard_power_and_resume_messages() {
        let mut host = OwnedWin32DesktopHost::spawn().expect("spawn unified win32 desktop host");
        assert!(
            host.watch().is_active(),
            "host must report active after AddClipboardFormatListener succeeds"
        );
        let mut rx = host.watch().subscribe();
        assert_eq!(*rx.borrow(), 0);

        assert!(host.post_message(WM_CLIPBOARDUPDATE, 0, 0));
        tokio::time::timeout(Duration::from_secs(2), rx.changed())
            .await
            .expect("clipboard update wakes watcher within timeout")
            .expect("watch channel remains open");
        let after_clip = *rx.borrow_and_update();
        assert!(after_clip >= 1);

        #[allow(unsafe_code)]
        let current_seq = u64::from(unsafe { GetClipboardSequenceNumber() });
        if current_seq != 0 {
            let stamped = host.watch().clipboard_change_timestamp(current_seq);
            assert!(
                stamped.is_some_and(|ts| ts > 0),
                "expected recorded timestamp for seq {current_seq}, got {stamped:?}"
            );
        }

        assert!(host.post_message(WM_POWERBROADCAST, PBT_APMPOWERSTATUSCHANGE as usize, 0));
        tokio::time::timeout(Duration::from_secs(2), rx.changed())
            .await
            .expect("power broadcast wakes watcher within timeout")
            .expect("watch channel remains open");
        let after_power = *rx.borrow_and_update();
        assert!(after_power > after_clip);

        assert!(host.post_message(WM_POWERBROADCAST, PBT_APMRESUMEAUTOMATIC as usize, 0));
        tokio::time::timeout(Duration::from_secs(2), rx.changed())
            .await
            .expect("resume broadcast wakes watcher within timeout")
            .expect("watch channel remains open");
        assert!(*rx.borrow_and_update() > after_power);
        assert!(
            host.watch().is_active(),
            "host remains active after resume re-registration"
        );

        host.shutdown();
        assert!(
            !host.watch().is_active(),
            "host must mark watch inactive after shutdown"
        );
    }
}
