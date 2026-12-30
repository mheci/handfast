//! End-to-end integration test for the in-process embedded daemon supervisor.
//!
//! Runs in its own integration-test process so starting a live embedded daemon
//! never contends with lib unit tests on process-global `XDG_RUNTIME_DIR`.

use handfast_daemon::control::{ControlClient, ControlError};
use handfast_daemon::embedded::{ensure_running, is_running_embedded, stop};

#[test]
fn embedded_daemon_starts_answers_status_and_stops_cleanly_in_process() {
    #[cfg(unix)]
    std::env::remove_var("XDG_RUNTIME_DIR");

    let temp = tempfile::tempdir().expect("tempdir");
    let data_dir = temp.path().join("data");
    // Intentionally do NOT pre-create `data_dir` so `canonical_key` is
    // exercised across pre-creation `ensure_running` and post-creation `stop`.
    assert!(!is_running_embedded(&data_dir));
    let started = ensure_running(&data_dir).expect("start embedded daemon");
    assert!(started, "first call starts the embedded daemon");
    assert!(is_running_embedded(&data_dir));

    // Second call sees the live Control Channel and is idempotent.
    let started_again = ensure_running(&data_dir).expect("idempotent ensure_running");
    assert!(!started_again, "second call attaches to existing daemon");

    let control = ControlClient::new(data_dir.clone()).expect("control client");
    let status = control.status().expect("embedded daemon answers status");
    assert_eq!(status.pid, std::process::id(), "daemon runs in-process");

    let stopped = stop(&data_dir).expect("stop embedded daemon");
    assert!(stopped);
    assert!(!is_running_embedded(&data_dir));
    assert!(matches!(control.status(), Err(ControlError::NotRunning)));
}
