using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using System.Diagnostics;
using System.Text;
using System.Text.Json;
using static Handfast.WinUI.Tests.TestAssert;

namespace Handfast.WinUI.Tests;

internal static class DaemonAndTrayTests
{
    // -----------------------------------------------------------------------
    // 7. Event-Driven System Tray, On-Demand Toast Timer & Conditional Snapshot Polls
    // -----------------------------------------------------------------------
    internal static async Task TestTrayLifecycleAndShutdownAsync()
    {
        var backend = new InMemoryDaemonBackend();
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        backend.SnapshotResult = RunningSnapshotWithPeers(("peer_idle_1", "Phone 1", true, sftpRunning: false));

        await ctrl.InitializeAsync(cliMinimized: true);
        Assert(!ctrl.WindowVisible, "cliMinimized starts hidden when tray is supported");

        ManualUiTimer toastTimer = dispatcher.Timers[1];
        Assert(!toastTimer.IsRunning, "On-demand toast timer MUST stay stopped at idle (0 ticks/hr)");

        // Unchanged polls while hidden in tray must emit 0 StateChanged broadcasts
        int stateBroadcasts = 0;
        int uptimeBroadcasts = 0;
        ctrl.StateChanged += () => stateBroadcasts++;
        ctrl.UptimeChanged += () => uptimeBroadcasts++;
        await ctrl.RefreshSnapshotAsync();
        await ctrl.RefreshSnapshotAsync();
        AssertEqual(0, stateBroadcasts, "Unchanged hidden polls must skip StateChanged broadcasts");
        AssertEqual(0, uptimeBroadcasts, "Hidden polls must skip UptimeChanged broadcasts");

        // Event-driven tray wakeup (zero 150ms timer polling!)
        backend.EnqueueTrayEvent(new TrayEventDto { Kind = "show_window" });
        backend.EnqueueTrayEvent(new TrayEventDto
        {
            Kind = "accept_pairing",
            DeviceId = "peer_99",
            Fingerprint = "FP_99",
        });

        Assert(ctrl.WindowVisible, "show_window tray event restores visibility immediately");
        AssertEqual(1, backend.PairingDecisions.Count, "accept_pairing tray event dispatched");
        Assert(backend.PairingDecisions[0] == ("peer_99", true, "FP_99"), "Pairing decision arguments match");

        // Dismiss toast emitted by accept_pairing and verify toast timer turns off immediately
        foreach (ToastNotification t in ctrl.Toasts.ToList())
        {
            ctrl.DismissToast(t.Id);
        }
        Assert(!toastTimer.IsRunning, "Toast timer stops immediately once last toast is dismissed");

        // Push an already-expired toast -> timer starts on-demand, then stops on first expiry tick
        ctrl.PushToast(ToastSeverity.Info, "Transient", "Auto-expire test", TimeSpan.FromMilliseconds(-10));
        Assert(toastTimer.IsRunning, "Toast timer starts when toast stack becomes non-empty");
        toastTimer.FireTick();
        Assert(ctrl.Toasts.Count == 0 && !toastTimer.IsRunning, "Toast timer stops once expired toast is pruned");

        bool quitEventFired = false;
        ctrl.QuitRequested += () => quitEventFired = true;
        backend.EnqueueTrayEvent(new TrayEventDto { Kind = "quit" });

        Assert(ctrl.IsQuitting && quitEventFired, "quit tray event triggers RequestQuit");
        ctrl.ShutdownOnWindowClosed();
        ctrl.ShutdownOnWindowClosed();
        AssertEqual(1, backend.TrayShutdownCount, "TrayShutdown must execute at most once");
    }

    // -----------------------------------------------------------------------
    // 9. GuiSnapshotIfChanged Revision Gating Skips StateChanged & SyncTray
    // -----------------------------------------------------------------------
    internal static async Task TestRevisionGatingSkipsRedundantWorkAsync()
    {
        var backend = new InMemoryDaemonBackend();
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        backend.SnapshotResult = RunningSnapshotWithPeers(("peer_rev_01", "Phone Alpha", true, false));
        await ctrl.InitializeAsync(cliMinimized: false);

        int trayCountAfterInit = backend.TraySnapshots.Count;
        int stateChanges = 0;
        ctrl.StateChanged += () => stateChanges++;

        // 5 unchanged polls at the same revision must emit 0 StateChanged and 0 TrayUpdate calls
        for (int i = 0; i < 5; i++)
        {
            await ctrl.RefreshSnapshotAsync();
        }
        AssertEqual(0, stateChanges, "Unchanged revision must emit 0 StateChanged broadcasts");
        AssertEqual(trayCountAfterInit, backend.TraySnapshots.Count, "Unchanged revision must emit 0 TrayUpdate calls");

        // Bumping SnapshotResult assigns a new revision -> must emit 1 StateChanged and 1 TrayUpdate
        backend.SnapshotResult = RunningSnapshotWithPeers(
            ("peer_rev_01", "Phone Alpha", true, false),
            ("peer_rev_02", "Tablet Beta", true, false));
        await ctrl.RefreshSnapshotAsync();
        AssertEqual(1, stateChanges, "New revision must emit exactly 1 StateChanged");
        AssertEqual(trayCountAfterInit + 1, backend.TraySnapshots.Count, "Changed peer count must update tray once");
    }

    // -----------------------------------------------------------------------
    // 10. External Daemon PID Restart Detected via Uptime Rollback
    // -----------------------------------------------------------------------
    internal static async Task TestUptimeRollbackForcesFullResyncAsync()
    {
        var backend = new RollbackSimulatingBackend();
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        await ctrl.InitializeAsync(cliMinimized: false);
        AssertEqual("OLD-DAEMON", ctrl.Snapshot?.Status.Identity.DeviceName, "Initial daemon identity");
        AssertEqual(500UL, ctrl.Snapshot?.Status.UptimeSecs, "Initial uptime 500s");

        // Simulate external daemon restart that happens to carry same revision (e.g. rev=1) but uptime=2s
        backend.SimulateExternalRestartWithSameRevision();
        await ctrl.RefreshSnapshotAsync();

        Assert(backend.FullResyncRequested, "Uptime rollback must force sinceRevision=null full resync");
        AssertEqual("NEW-DAEMON", ctrl.Snapshot?.Status.Identity.DeviceName, "Resynced new daemon identity");
        AssertEqual(2UL, ctrl.Snapshot?.Status.UptimeSecs, "Updated to new daemon uptime");
    }

    // -----------------------------------------------------------------------
    // 11. Adaptive Idle Poll Backoff (Visible & Hidden) + Instant Snap-Back
    // -----------------------------------------------------------------------
    internal static async Task TestAdaptiveIdlePollBackoffAsync()
    {
        var backend = new InMemoryDaemonBackend
        {
            StoredPrefs = new GuiPrefs { PollMsVisible = 1000, PollMsHidden = 3000 },
            SnapshotResult = RunningSnapshotWithPeers(("peer_backoff_1", "Phone 1", true, false)),
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        await ctrl.InitializeAsync(cliMinimized: false);
        ManualUiTimer pollTimer = dispatcher.Timers[0];
        AssertEqual(TimeSpan.FromMilliseconds(1000), pollTimer.Interval, "Initial visible poll = 1000ms");

        // 3 consecutive unchanged polls widen visible cadence to 2500ms; 6 widen to 4000ms
        for (int i = 0; i < 3; i++) await ctrl.RefreshSnapshotAsync();
        AssertEqual(TimeSpan.FromMilliseconds(2500), pollTimer.Interval, "After 3 unchanged visible polls -> 2500ms");

        for (int i = 0; i < 3; i++) await ctrl.RefreshSnapshotAsync();
        AssertEqual(TimeSpan.FromMilliseconds(4000), pollTimer.Interval, "After 6 unchanged visible polls -> 4000ms");

        // Real daemon change snaps immediately back to 1000ms!
        backend.SnapshotResult = RunningSnapshotWithPeers(("peer_backoff_1", "Phone 1 Renamed", true, false));
        await ctrl.RefreshSnapshotAsync();
        AssertEqual(TimeSpan.FromMilliseconds(1000), pollTimer.Interval, "State change snaps visible cadence back to 1000ms");

        // Active transfer suppresses backoff completely
        GuiSnapshotResult withTransfer = RunningSnapshotWithPeers(("peer_backoff_1", "Phone 1 Renamed", true, false));
        withTransfer.Snapshot!.Status.Transfers.Add(new TransferSummary
        {
            DeviceId = "peer_backoff_1",
            TransferId = 1,
            Bytes = 1024,
            Total = 4096,
        });
        backend.SnapshotResult = withTransfer;
        for (int i = 0; i < 8; i++) await ctrl.RefreshSnapshotAsync();
        AssertEqual(TimeSpan.FromMilliseconds(1000), pollTimer.Interval, "Active file transfer keeps 1000ms cadence");

        // Hidden-in-tray adaptive backoff: 3000ms -> 10000ms (after 2) -> 15000ms (after 4), then restore -> 1000ms
        backend.SnapshotResult = RunningSnapshotWithPeers(("peer_backoff_1", "Phone 1", true, false));
        await ctrl.RefreshSnapshotAsync();
        ctrl.SetWindowVisible(false);
        AssertEqual(TimeSpan.FromMilliseconds(3000), pollTimer.Interval, "Initial hidden poll = 3000ms");

        await ctrl.RefreshSnapshotAsync();
        await ctrl.RefreshSnapshotAsync();
        AssertEqual(TimeSpan.FromMilliseconds(10_000), pollTimer.Interval, "After 2 unchanged hidden polls -> 10000ms");

        await ctrl.RefreshSnapshotAsync();
        await ctrl.RefreshSnapshotAsync();
        AssertEqual(TimeSpan.FromMilliseconds(15_000), pollTimer.Interval, "After 4 unchanged hidden polls -> 15000ms");

        ctrl.SetWindowVisible(true);
        AssertEqual(TimeSpan.FromMilliseconds(1000), pollTimer.Interval, "Restoring window snaps cadence back to 1000ms");
    }

    // -----------------------------------------------------------------------
    // 12. Minute-Bucket UptimeChanged Repaint Guard & FormatUptime Granularity
    // -----------------------------------------------------------------------
    internal static async Task TestMinuteBucketUptimeRepaintGuardAsync()
    {
        AssertEqual("< 1m", FormattingHelpers.FormatUptime(0), "0s formats as < 1m");
        AssertEqual("< 1m", FormattingHelpers.FormatUptime(59), "59s formats as < 1m");
        AssertEqual("1m", FormattingHelpers.FormatUptime(60), "60s formats as 1m");
        AssertEqual("14m", FormattingHelpers.FormatUptime(851), "851s formats as 14m");
        AssertEqual("2h 5m", FormattingHelpers.FormatUptime(7530), "7530s formats as 2h 5m");
        AssertEqual("3d 4h", FormattingHelpers.FormatUptime(3 * 86_400 + 4 * 3_600 + 59), "3d 4h formatting");

        var backend = new InMemoryDaemonBackend();
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        GuiSnapshotResult running = RunningSnapshotWithPeers(("peer_up_1", "Phone", true, false));
        running.Snapshot!.Status.UptimeSecs = 10;
        backend.SnapshotResult = running;

        await ctrl.InitializeAsync(cliMinimized: false);
        int uptimeEvents = 0;
        ctrl.UptimeChanged += () => uptimeEvents++;

        // Advancing uptime within the same 60s minute bucket (10s -> 59s) must fire 0 UptimeChanged repaints!
        for (ulong s = 11; s <= 59; s++)
        {
            running.Snapshot.Status.UptimeSecs = s;
            // Wait: InMemoryDaemonBackend reads Snapshot.Status.UptimeSecs, so restore previous before poll
        }

        // Use RollbackSimulatingBackend-style unchanged uptime stepping via UptimeSteppingBackend
        var stepBackend = new UptimeSteppingBackend(initialUptime: 50);
        using var stepGuard = CreateController(stepBackend, dispatcher, out AppController stepCtrl);
        await stepCtrl.InitializeAsync(cliMinimized: false);

        int minuteEvents = 0;
        stepCtrl.UptimeChanged += () => minuteEvents++;

        // 51..59 (9 seconds inside minute 0): 0 UI events
        for (ulong s = 51; s <= 59; s++)
        {
            stepBackend.CurrentUptime = s;
            await stepCtrl.RefreshSnapshotAsync();
        }
        AssertEqual(0, minuteEvents, "Sub-minute uptime ticks must emit 0 UptimeChanged repaints");

        // Crossing 59 -> 60 (minute 1): emits exactly 1 UptimeChanged!
        stepBackend.CurrentUptime = 60;
        await stepCtrl.RefreshSnapshotAsync();
        AssertEqual(1, minuteEvents, "Crossing 60s minute boundary emits 1 UptimeChanged");

        // On non-Overview workspace, crossing 119 -> 120 skips UptimeChanged
        stepCtrl.NavigateTo(NavWorkspace.Devices);
        stepBackend.CurrentUptime = 120;
        await stepCtrl.RefreshSnapshotAsync();
        AssertEqual(1, minuteEvents, "Non-Overview workspace suppresses UptimeChanged");
    }

    // -----------------------------------------------------------------------
    // 13. Daemon Unreachable Transition & Clean Reconnect Recovery
    // -----------------------------------------------------------------------
    internal static async Task TestUnreachableAndReconnectRecoveryAsync()
    {
        var backend = new InMemoryDaemonBackend();
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        const string peer = "peer_recover_1";
        backend.SftpSecretsByDevice[peer] = new SftpCredentials
        {
            Host = "192.168.1.90",
            Port = 1739,
            User = "kdeconnect",
            Password = "pw",
        };
        backend.SnapshotResult = RunningSnapshotWithPeers((peer, "Phone", true, sftpRunning: true));
        await ctrl.InitializeAsync(cliMinimized: false);
        await ctrl.LoadSftpCredentialsAsync(peer);
        AssertEqual(DaemonConnectionKind.Running, ctrl.ConnectionKind, "Initially Running");
        Assert(ctrl.CachedSftpCredentials is not null, "SFTP secret cached");

        // Pipe exception transitions to Unreachable, wipes SFTP secret, updates tray to stopped
        backend.SnapshotException = new HandfastBridgeException("Named pipe broken");
        await ctrl.RefreshSnapshotAsync();
        AssertEqual(DaemonConnectionKind.Unreachable, ctrl.ConnectionKind, "Transitioned to Unreachable");
        AssertEqual("Named pipe broken", ctrl.ConnectionError, "Recorded ConnectionError");
        Assert(ctrl.Snapshot is null && ctrl.CachedSftpCredentials is null, "Snapshot and SFTP secret wiped");
        AssertEqual("stopped", backend.TraySnapshots[^1].IconState, "Tray icon reflects stopped state");

        // Repeated identical pipe failures do not spam redundant StateChanged broadcasts
        int stateChanges = 0;
        ctrl.StateChanged += () => stateChanges++;
        await ctrl.RefreshSnapshotAsync();
        AssertEqual(0, stateChanges, "Repeated identical unreachable error suppresses duplicate StateChanged");

        // Daemon recovers -> clean full resync
        backend.SnapshotException = null;
        backend.SnapshotResult = RunningSnapshotWithPeers((peer, "Phone", true, sftpRunning: false));
        await ctrl.RefreshSnapshotAsync();
        AssertEqual(DaemonConnectionKind.Running, ctrl.ConnectionKind, "Recovered to Running");
        Assert(ctrl.ConnectionError is null && ctrl.Snapshot is not null, "Error cleared and Snapshot restored");
    }

    // -----------------------------------------------------------------------
    // 14. Daemon Lifecycle Actions (Start, Stop, Restart, AutoStartDaemon)
    // -----------------------------------------------------------------------
    internal static async Task TestDaemonLifecycleAndAutoStartAsync()
    {
        var backend = new InMemoryDaemonBackend
        {
            StoredPrefs = new GuiPrefs { AutoStartDaemon = true },
            SnapshotResult = new GuiSnapshotResult { DaemonState = "stopped" },
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        await ctrl.InitializeAsync(cliMinimized: false);
        AssertEqual(1, backend.StartDaemonCalls, "AutoStartDaemon=true starts stopped daemon on InitializeAsync");

        ctrl.RestartRequired = true;
        await ctrl.RestartDaemonAsync();
        AssertEqual(1, backend.RestartDaemonCalls, "RestartDaemonAsync invoked backend");
        Assert(!ctrl.RestartRequired, "RestartDaemonAsync clears RestartRequired latch");

        await ctrl.StopDaemonAsync();
        AssertEqual(1, backend.StopDaemonCalls, "StopDaemonAsync invoked backend");
        Assert(ctrl.DaemonExplicitlyStopped, "StopDaemonAsync latches DaemonExplicitlyStopped");
        AssertEqual(DaemonConnectionKind.Stopped, ctrl.ConnectionKind, "State reflects Stopped");
    }

    // -----------------------------------------------------------------------
    // 44. Default Daemon Supervision Unless Explicitly Stopped
    // -----------------------------------------------------------------------
    internal static async Task TestDefaultDaemonSupervisionAndExplicitStopAsync()
    {
        AssertEqual(TimeSpan.FromSeconds(3), AppController.ComputeAutoStartRetryDelay(0), "Initial cooldown 3s");
        AssertEqual(TimeSpan.FromSeconds(10), AppController.ComputeAutoStartRetryDelay(1), "First failure backoff 10s");
        AssertEqual(TimeSpan.FromSeconds(30), AppController.ComputeAutoStartRetryDelay(2), "Second+ failure backoff 30s");

        // Even with legacy gui.toml auto_start_daemon = false, launching the app starts a stopped daemon.
        var backend = new InMemoryDaemonBackend
        {
            StoredPrefs = new GuiPrefs { AutoStartDaemon = false },
            SnapshotResult = new GuiSnapshotResult { DaemonState = "stopped" },
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        await ctrl.InitializeAsync(cliMinimized: false);
        Assert(!ctrl.DaemonExplicitlyStopped, "DaemonExplicitlyStopped starts false");
        AssertEqual(1, backend.StartDaemonCalls, "Stopped daemon auto-starts on launch even with legacy AutoStartDaemon=false");

        // Daemon comes online, then unexpectedly stops while app is still running -> auto-restarts!
        backend.SnapshotResult = RunningSnapshotWithPeers(("peer_sup_01", "Phone", true, false));
        await ctrl.RefreshSnapshotAsync(forceFull: true);
        AssertEqual(DaemonConnectionKind.Running, ctrl.ConnectionKind, "Daemon running");

        backend.SnapshotResult = new GuiSnapshotResult { DaemonState = "stopped" };
        await ctrl.RefreshSnapshotAsync(forceFull: true);
        AssertEqual(2, backend.StartDaemonCalls, "Unexpected daemon stop while app is running triggers automatic restart");

        // User explicitly stops daemon -> stays stopped across subsequent polls!
        backend.SnapshotResult = RunningSnapshotWithPeers(("peer_sup_01", "Phone", true, false));
        await ctrl.RefreshSnapshotAsync(forceFull: true);

        backend.SnapshotResult = new GuiSnapshotResult { DaemonState = "stopped" };
        await ctrl.StopDaemonAsync();
        Assert(ctrl.DaemonExplicitlyStopped, "Explicit StopDaemonAsync latches DaemonExplicitlyStopped");
        AssertEqual(1, backend.StopDaemonCalls, "Backend StopDaemon called once");
        AssertEqual(2, backend.StartDaemonCalls, "Explicit StopDaemonAsync does NOT auto-restart daemon");

        await ctrl.RefreshSnapshotAsync(forceFull: true);
        await ctrl.RefreshSnapshotAsync(forceFull: true);
        AssertEqual(2, backend.StartDaemonCalls, "Subsequent polls while explicitly stopped never auto-restart daemon");

        // User explicitly starts again -> latch clears and unexpected stops auto-recover again!
        await ctrl.StartDaemonAsync();
        Assert(!ctrl.DaemonExplicitlyStopped, "StartDaemonAsync clears DaemonExplicitlyStopped");
        AssertEqual(3, backend.StartDaemonCalls, "StartDaemonAsync called backend StartDaemon");

        backend.SnapshotResult = RunningSnapshotWithPeers(("peer_sup_01", "Phone", true, false));
        await ctrl.RefreshSnapshotAsync(forceFull: true);
        backend.SnapshotResult = new GuiSnapshotResult { DaemonState = "stopped" };
        await ctrl.RefreshSnapshotAsync(forceFull: true);
        AssertEqual(4, backend.StartDaemonCalls, "After StartDaemonAsync, unexpected stops auto-restart again");

        // Tray stop_daemon also latches explicit stop and suppresses auto-restart.
        backend.SnapshotResult = RunningSnapshotWithPeers(("peer_sup_01", "Phone", true, false));
        await ctrl.RefreshSnapshotAsync(forceFull: true);
        backend.SnapshotResult = new GuiSnapshotResult { DaemonState = "stopped" };
        backend.EnqueueTrayEvent(new TrayEventDto { Kind = "stop_daemon" });
        Assert(ctrl.DaemonExplicitlyStopped, "Tray stop_daemon latches DaemonExplicitlyStopped");
        await ctrl.RefreshSnapshotAsync(forceFull: true);
        AssertEqual(4, backend.StartDaemonCalls, "Tray stop_daemon prevents auto-restart on subsequent polls");
    }

    // -----------------------------------------------------------------------
    // 15. All System Tray Event Kinds Routing
    // -----------------------------------------------------------------------
    internal static async Task TestAllTrayEventKindsRoutingAsync()
    {
        var backend = new InMemoryDaemonBackend
        {
            SnapshotResult = RunningSnapshotWithPeers(("peer_tray_01", "Tray Phone", true, false)),
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        await ctrl.InitializeAsync(cliMinimized: false);
        Assert(ctrl.WindowVisible, "Starts visible");

        backend.EnqueueTrayEvent(new TrayEventDto { Kind = "hide_window" });
        Assert(!ctrl.WindowVisible, "hide_window hides");

        backend.EnqueueTrayEvent(new TrayEventDto { Kind = "toggle_window" });
        Assert(ctrl.WindowVisible, "toggle_window shows when hidden");

        backend.EnqueueTrayEvent(new TrayEventDto { Kind = "toggle_window" });
        Assert(!ctrl.WindowVisible, "toggle_window hides when visible");

        backend.EnqueueTrayEvent(new TrayEventDto { Kind = "start_daemon" });
        AssertEqual(1, backend.StartDaemonCalls, "start_daemon routed");

        backend.EnqueueTrayEvent(new TrayEventDto { Kind = "reject_pairing", DeviceId = "p2", Fingerprint = "FP2" });
        Assert(backend.PairingDecisions.Contains(("p2", false, "FP2")), "reject_pairing routed");

        backend.EnqueueTrayEvent(new TrayEventDto { Kind = "ping_device", DeviceId = "peer_tray_01" });
        backend.EnqueueTrayEvent(new TrayEventDto { Kind = "ring_device", DeviceId = "peer_tray_01" });
        AssertEqual(2, backend.DispatchedActions.Count, "ping_device and ring_device dispatched");
        Assert(backend.DispatchedActions[0].ActionJson.Contains("Ping", StringComparison.Ordinal), "Ping payload");
        Assert(backend.DispatchedActions[1].ActionJson.Contains("FindMyPhone", StringComparison.Ordinal), "FindMyPhone payload");

        backend.EnqueueTrayEvent(new TrayEventDto { Kind = "stop_daemon" });
        AssertEqual(1, backend.StopDaemonCalls, "stop_daemon routed");
    }

    // -----------------------------------------------------------------------
    // 26. Log Tail Polling Gating & (FileSize, Count, LastRaw) Deduplication
    // -----------------------------------------------------------------------
    internal static async Task TestLogPollingGatingAndDedupAsync()
    {
        var backend = new CountingLogBackend();
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        // Boot on Overview with AdvancedMode=false -> 0 log reads
        await ctrl.InitializeAsync(cliMinimized: false);
        ManualUiTimer pollTimer = dispatcher.Timers[0];
        pollTimer.FireTick();
        AssertEqual(0, backend.LogReads, "Overview + AdvancedMode=false must perform 0 log reads");

        // Navigate to Settings while AdvancedMode=false -> STILL 0 log reads!
        ctrl.NavigateTo(NavWorkspace.Settings);
        pollTimer.FireTick();
        AssertEqual(0, backend.LogReads, "Settings + AdvancedMode=false must perform 0 log reads");

        int logsChangedEvents = 0;
        ctrl.LogsChanged += () => logsChangedEvents++;

        // Enable AdvancedMode on visible Settings -> immediately reads logs once and fires LogsChanged
        await ctrl.SetAdvancedModeAsync(true);
        AssertEqual(1, backend.LogReads, "Enabling AdvancedMode on Settings triggers initial log read");
        AssertEqual(1, logsChangedEvents, "Initial log load fires LogsChanged once");

        // Next poll with unchanged (FileSize, Count, LastRaw) reads tail metadata but skips LogsChanged UI rebuild!
        pollTimer.FireTick();
        AssertEqual(2, backend.LogReads, "Visible Settings + AdvancedMode polls log tail");
        AssertEqual(1, logsChangedEvents, "Unchanged log tail skips redundant LogsChanged XAML rebuild");

        // Hide window to tray -> log polling stops completely!
        ctrl.SetWindowVisible(false);
        pollTimer.FireTick();
        AssertEqual(2, backend.LogReads, "Hidden window in tray performs 0 log reads even when AdvancedMode=true");
    }

    // -----------------------------------------------------------------------
    // 27. Autostart Service & Signed Updater Transitions
    // -----------------------------------------------------------------------
    internal static async Task TestServiceAndUpdaterTransitionsAsync()
    {
        var backend = new InMemoryDaemonBackend
        {
            ServiceStatus = new ServiceStatusInfo { Installed = false, Running = false, FirewallOk = true },
            UpdateCheck = new UpdateCheckInfo
            {
                Current = "0.3.0",
                Latest = "0.3.1",
                Asset = "handfast-0.3.1-x64.msi",
                UpdateAvailable = true,
                Summary = "v0.3.1 ready",
            },
            UpdateApply = new UpdateApplyInfo
            {
                Version = "0.3.1",
                Asset = "handfast-0.3.1-x64.msi",
                Restarted = true,
                Summary = "Applied v0.3.1",
            },
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);

        await ctrl.InstallAutostartServiceAsync();
        Assert(ctrl.ServiceInfo?.Installed == true, "InstallAutostartServiceAsync sets Installed=true");

        await ctrl.UninstallAutostartServiceAsync();
        Assert(ctrl.ServiceInfo?.Installed == false, "UninstallAutostartServiceAsync sets Installed=false");

        await ctrl.CheckForUpdatesAsync();
        Assert(!ctrl.CheckingUpdates && ctrl.LastUpdateCheck?.UpdateAvailable == true, "CheckForUpdatesAsync records available update");

        await ctrl.ApplyUpdateAsync();
        Assert(!ctrl.ApplyingUpdate && ctrl.LastUpdateApplied?.Version == "0.3.1", "ApplyUpdateAsync records applied version");
    }

    // -----------------------------------------------------------------------
    // 45. MSI Installer Handoff Quits Cleanly & Missing-Asset Guard
    // -----------------------------------------------------------------------
    internal static async Task TestUpdaterMsiHandoffAndMissingAssetGuardAsync()
    {
        var backend = new InMemoryDaemonBackend
        {
            UpdateCheck = new UpdateCheckInfo
            {
                Current = "0.5.0",
                Latest = "0.5.1",
                Asset = "handfast-0.5.1-x64.msi",
                AssetAvailable = false,
                UpdateAvailable = true,
                Summary = "update available: 0.5.0 -> 0.5.1 (handfast-0.5.1-x64.msi)",
            },
            UpdateApply = new UpdateApplyInfo
            {
                Version = "0.5.1",
                Asset = "handfast-0.5.1-x64.msi",
                Restarted = true,
                InstallerLaunched = true,
                Summary = "launched installer for 0.5.1 (handfast-0.5.1-x64.msi)",
            },
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        ctrl.InstallerExitDelay = TimeSpan.Zero;
        await ctrl.InitializeAsync(cliMinimized: false);

        int quitCount = 0;
        ctrl.QuitRequested += () => quitCount++;

        // Missing asset blocks ApplyUpdateAsync cleanly without crashing or quitting
        await ctrl.CheckForUpdatesAsync();
        Assert(ctrl.LastUpdateCheck?.AssetAvailable == false, "Check records AssetAvailable=false");
        await ctrl.ApplyUpdateAsync();
        Assert(!string.IsNullOrWhiteSpace(ctrl.UpdateApplyError), "Missing asset sets UpdateApplyError");
        Assert(ctrl.LastUpdateApplied is null, "Missing asset does not invoke apply");
        AssertEqual(0, quitCount, "Missing asset does not quit");

        // Re-check once asset is published -> clears stale error, apply launches MSI and requests graceful quit
        backend.UpdateCheck = backend.UpdateCheck with { AssetAvailable = true };
        await ctrl.CheckForUpdatesAsync();
        Assert(ctrl.UpdateApplyError is null, "CheckForUpdatesAsync clears stale UpdateApplyError");
        Assert(ctrl.LastUpdateCheck?.AssetAvailable == true, "Updated check records AssetAvailable=true");

        await ctrl.ApplyUpdateAsync();
        Assert(ctrl.LastUpdateApplied?.InstallerLaunched == true, "Apply records InstallerLaunched=true");
        Assert(ctrl.InstallerHandoffPending, "MSI installer launch latches InstallerHandoffPending");
        Assert(ctrl.IsQuitting && quitCount == 1, "MSI installer launch requests graceful quit so msiexec has no file locks");

        // Verify delayed-quit window: poll stops, daemon supervision stays suppressed, and duplicate clicks are ignored.
        var delayedBackend = new InMemoryDaemonBackend
        {
            SnapshotResult = RunningSnapshotWithPeers(("peer_upd_1", "Phone", true, false)),
            UpdateCheck = new UpdateCheckInfo
            {
                Current = "0.5.0",
                Latest = "0.5.1",
                Asset = "handfast-0.5.1-x64.msi",
                AssetAvailable = true,
                UpdateAvailable = true,
                Summary = "update available",
            },
            UpdateApply = new UpdateApplyInfo
            {
                Version = "0.5.1",
                Asset = "handfast-0.5.1-x64.msi",
                Restarted = true,
                InstallerLaunched = true,
                Summary = "launched installer",
            },
        };
        var delayedDispatcher = new ImmediateUiDispatcher();
        using var delayedGuard = CreateController(delayedBackend, delayedDispatcher, out AppController delayedCtrl);
        delayedCtrl.InstallerExitDelay = TimeSpan.FromMilliseconds(80);
        await delayedCtrl.InitializeAsync(cliMinimized: false);

        int delayedQuits = 0;
        delayedCtrl.QuitRequested += () => delayedQuits++;

        await delayedCtrl.CheckForUpdatesAsync();
        await delayedCtrl.ApplyUpdateAsync();
        Assert(delayedCtrl.InstallerHandoffPending, "InstallerHandoffPending is active during delayed exit window");
        Assert(!delayedDispatcher.Timers[0].IsRunning, "Poll timer stops immediately on MSI handoff");

        // A stopped snapshot during handoff MUST NOT trigger daemon auto-restart supervision
        int startsBefore = delayedBackend.StartDaemonCalls;
        delayedBackend.SnapshotResult = new GuiSnapshotResult { DaemonState = "stopped" };
        await delayedCtrl.RefreshSnapshotAsync(forceFull: true);
        AssertEqual(startsBefore, delayedBackend.StartDaemonCalls, "Supervision suppressed while InstallerHandoffPending");

        // Close-to-tray check treats InstallerHandoffPending as real exit so WixCloseApplications is not hidden to tray
        Assert(
            !FormattingHelpers.ShouldInterceptCloseToTray(
                delayedCtrl.Prefs.CloseToTray,
                delayedCtrl.TraySupported,
                delayedCtrl.IsQuitting || delayedCtrl.InstallerHandoffPending),
            "WM_CLOSE during MSI handoff must close instead of hiding to tray");

        // Duplicate Check/Apply calls during handoff window are no-ops
        await delayedCtrl.CheckForUpdatesAsync();
        await delayedCtrl.ApplyUpdateAsync();

        for (int i = 0; i < 40 && delayedQuits == 0; i++)
        {
            await Task.Delay(10);
        }
        AssertEqual(1, delayedQuits, "Delayed MSI handoff fires RequestQuit cleanly");
        Assert(delayedCtrl.IsQuitting, "Controller enters IsQuitting after delay");
    }

    // -----------------------------------------------------------------------
    // 39. Zero-XAML --minimized Deferred Window Lifecycle
    // -----------------------------------------------------------------------
    internal static async Task TestMinimizedDeferredWindowLifecycleAsync()
    {
        var backend = new InMemoryDaemonBackend
        {
            TraySupported = true,
            SnapshotResult = RunningSnapshotWithPeers(("peer_min", "Phone", true, false)),
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        var visibilityEvents = new List<bool>();
        ctrl.WindowVisibilityRequested += v => visibilityEvents.Add(v);

        await ctrl.InitializeAsync(cliMinimized: true);
        Assert(!ctrl.WindowVisible, "WindowVisible stays false on --minimized startup");
        Assert(!visibilityEvents.Contains(true), "Zero WindowVisibilityRequested(true) fired during --minimized startup (0 XAML MainWindow constructed)");

        // Simulate user clicking the system tray icon -> wakes deferred MainWindow!
        backend.EnqueueTrayEvent(new TrayEventDto { Kind = "toggle_window" });
        await Task.Delay(25);
        Assert(ctrl.WindowVisible, "Tray toggle_window transitions WindowVisible to true");
        Assert(visibilityEvents.Contains(true), "WindowVisibilityRequested(true) fires on tray click to construct deferred MainWindow");
    }

    // -----------------------------------------------------------------------
    // 40. Tray Quit During --minimized Session Shuts Down Without Window
    // -----------------------------------------------------------------------
    internal static async Task TestMinimizedTrayOnlyQuitLifecycleAsync()
    {
        var backend = new InMemoryDaemonBackend { TraySupported = true };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        bool windowEverShown = false;
        int quitEvents = 0;
        ctrl.WindowVisibilityRequested += v =>
        {
            if (v) windowEverShown = true;
        };
        ctrl.QuitRequested += () => quitEvents++;

        await ctrl.InitializeAsync(cliMinimized: true);
        backend.EnqueueTrayEvent(new TrayEventDto { Kind = "quit" });
        for (int i = 0; i < 40 && quitEvents == 0; i++)
        {
            await Task.Delay(5);
        }

        Assert(!windowEverShown, "Window never instantiated before quit");
        Assert(ctrl.IsQuitting, "Controller entered IsQuitting state");
        AssertEqual(1, quitEvents, "QuitRequested fired cleanly to exit tray-only process");
        Assert(backend.TrayShutdownCount >= 1, "TrayShutdown invoked on tray-only quit");
    }

}
