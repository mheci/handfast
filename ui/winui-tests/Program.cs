using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using System.Diagnostics;
using System.Text;
using System.Text.Json;

namespace Handfast.WinUI.Tests;

public static class Program
{
    private static int _passed;

    public static async Task<int> Main(string[] args)
    {
        try
        {
            await RunAsync("SftpCredentials wiped across all 5 security boundaries", TestSftpSecretWipingAsync);
            await RunAsync("Dirty-latched ConfigDraft survives SaveConfig failure across polls", TestDirtyConfigDraftSurvivalAsync);
            await RunAsync("Incoming pairing alerts deduplicate and respect DesktopAlerts", TestPairingAlertDeduplicationAsync);
            await RunAsync("31-plugin ResolvePluginRows precedence and bulk EnableAllSupported guard", TestPluginPrecedenceAndBulkGuardAsync);
            Run("IsAllowedShareUrl and TryParseSmsCompose domain validation", TestUrlAndSmsValidation);
            Run("RevisionGate theme invalidation and TouchpadAccumulator sub-pixel math", TestRevisionGateAndTouchpadMath);
            await RunAsync("Tray event dispatch, poll cadence switching, and idempotent shutdown", TestTrayLifecycleAndShutdownAsync);
            await RunAsync("AdvancedMode default false, toggle persistence, and badge restraint", TestAdvancedModeAndVisualRestraintAsync);
            await RunAsync("GuiSnapshotIfChanged revision gating skips StateChanged and SyncTray when unchanged", TestRevisionGatingSkipsRedundantWorkAsync);
            await RunAsync("GuiSnapshotIfChanged detects external daemon PID restart via uptime rollback", TestUptimeRollbackForcesFullResyncAsync);
            await RunAsync("Adaptive idle poll backoff widens visible/hidden intervals and snaps back on change", TestAdaptiveIdlePollBackoffAsync);
            await RunAsync("UptimeChanged fires only at 60s minute rollovers on visible Overview", TestMinuteBucketUptimeRepaintGuardAsync);
            await RunAsync("Daemon error and unreachable transition recovery clears stale state cleanly", TestUnreachableAndReconnectRecoveryAsync);
            await RunAsync("Daemon lifecycle actions (Start, Stop, Restart, AutoStartDaemon) and RestartRequired", TestDaemonLifecycleAndAutoStartAsync);
            await RunAsync("All system tray event kinds route accurately across daemon, pairing, and peer actions", TestAllTrayEventKindsRoutingAsync);
            await RunAsync("Outbound pairing SAS key clears automatically once peer finishes pairing", TestOutboundSasKeyAutoClearAsync);
            await RunAsync("Unpair workflow clears ConfirmUnpairDeviceId, OutboundSasKeys, and stale PluginScopeDeviceId", TestUnpairStateCleanupAsync);
            Run("ConfigDraft structural equality skips redundant allocations when clean", TestConfigDraftStructuralEquality);
            Run("ConfigDraft notification app deduplication and command normalization", TestConfigDraftAppsAndCommandNormalization);
            await RunAsync("Plugin classification covers all 6 categories and ResetAllPluginOverrides scopes", TestPluginCategoriesAndResetOverridesAsync);
            await RunAsync("SetPluginEnabled dispatches global vs device overrides and refreshes memoized rows", TestSetPluginEnabledAndCacheRefreshAsync);
            await RunAsync("Notification (Dismiss, Reply, Action, RequestActive) and SMS wire action payloads", TestNotificationAndSmsWirePayloadsAsync);
            await RunAsync("MPRIS media controls, RemoteVolume, and RemoteCommand wire action payloads", TestMprisVolumeAndCommandWirePayloadsAsync);
            await RunAsync("Realtime trackpad pointer/scroll/presenter coalescing, clamping, and key/click/lock actions", TestRealtimeInputPumpAndRemoteActionsAsync);
            await RunAsync("File sharing outbound counter, bounded 50-item transfer history ring, and error capture", TestFileShareHistoryRingAndErrorsAsync);
            await RunAsync("Log tail polling strictly gated on (Visible && Settings && AdvancedMode) and deduplicated", TestLogPollingGatingAndDedupAsync);
            await RunAsync("Autostart service install/uninstall/query and updater check/apply transitions", TestServiceAndUpdaterTransitionsAsync);
            Run("Zero-allocation regression assertions on unchanged snapshot, empty tray wait, and memoized plugins", TestZeroAllocationHotPaths);
            Run("SemanticPalette WCAG AA (>= 4.5:1) foreground contrast across Dark and Light themes", TestSemanticPaletteContrastAcrossThemes);
            await RunAsync("Theme cycling (dark -> light -> system -> dark), ThemeRequested events, and minute uptime formatting", TestThemeCycleAndUptimeFormattingAsync);
            Run("PluginActionPayload zero-DOM UTF-8 wire shapes across all 34 variants", TestPluginActionPayloadAll34Variants);
            await RunAsync("MPRIS SetPosition, SetLoopStatus, SetShuffle wire actions and loop status cycling", TestMprisExtendedPositionLoopShuffleAsync);
            await RunAsync("CancelActiveTransferAsync (cancel_transfer) and enriched TransferSummary (filename/direction)", TestCancelTransferAndEnrichedSummaryAsync);
            await RunAsync("Multi-file ShareFilesAsync mid-batch cancellation halts remaining queued files cleanly", TestShareBatchMidStreamCancellationAsync);
            Run("Phone tail normalization and SMS contact display-name / group-thread resolution", TestPhoneNormalizationAndContactResolution);
            Run("DiagnosticsReportBuilder scrubs fingerprints, device IDs, IPs, SFTP secrets, phones, and user paths", TestDiagnosticsPiiScrubbing);
            await RunAsync("BuildRedactedDiagnosticsAsync includes doctor stats, faulted plugins, and WARN/ERROR logs with 0 PII leaks", TestBuildRedactedDiagnosticsEndToEndAsync);
            await RunAsync("RunDoctorAsync FFI envelope parsing and graceful degradation when daemon offline", TestRunDoctorEnvelopeAndFallbackAsync);
            await RunAsync("Zero-XAML --minimized startup suppresses WindowVisibilityRequested(true) until tray activation", TestMinimizedDeferredWindowLifecycleAsync);
            await RunAsync("Tray quit event during --minimized tray-only session shuts down cleanly without window", TestMinimizedTrayOnlyQuitLifecycleAsync);
            Run("Dropped/pasted text payload classification routes http/https/mailto URLs vs plain text", TestDroppedTextPayloadClassification);
            Run("Zero-allocation regression assertion on 1,000 PluginActionPayload UTF-8 FFI request formats", TestZeroAllocationPluginActionFormatting);
            Run("TitleBarPalette Light/Dark/System/High-Contrast caption button contrast", TestTitleBarPaletteLightDarkAndHighContrast);
            await RunAsync("Default daemon supervision keeps daemon running unless explicitly stopped", TestDefaultDaemonSupervisionAndExplicitStopAsync);
            await RunAsync("Toast sanitization strips CLI dumps, XAML internals, paths, and enforces concise single-line feedback", TestToastSanitizationAndFriendlyFeedbackAsync);

            Console.WriteLine($"PASS: {_passed} WinUI 3 headless interface test suites succeeded.");

            if (args.Any(a => string.Equals(a, "--bench", StringComparison.OrdinalIgnoreCase)))
            {
                await RunBenchmarksAsync();
            }

            return 0;
        }
        catch (Exception ex)
        {
            Console.Error.WriteLine($"FAIL: {ex}");
            return 1;
        }
    }

    private static void Run(string name, Action test)
    {
        test();
        _passed++;
        Console.WriteLine($"  [ok] {name}");
    }

    private static async Task RunAsync(string name, Func<Task> test)
    {
        await test();
        _passed++;
        Console.WriteLine($"  [ok] {name}");
    }

    private static void Assert(bool condition, string message)
    {
        if (!condition)
        {
            throw new InvalidOperationException($"Assertion failed: {message}");
        }
    }

    private static void AssertEqual<T>(T expected, T actual, string label)
    {
        if (!EqualityComparer<T>.Default.Equals(expected, actual))
        {
            throw new InvalidOperationException($"Assertion failed ({label}): expected '{expected}', got '{actual}'.");
        }
    }

    // -----------------------------------------------------------------------
    // 1. Ephemeral SFTP Secret Custody & Cross-View Wiping
    // -----------------------------------------------------------------------
    private static async Task TestSftpSecretWipingAsync()
    {
        var backend = new InMemoryDaemonBackend();
        var dispatcher = new ImmediateUiDispatcher();
        using var controllerGuard = CreateController(backend, dispatcher, out AppController ctrl);

        const string peerA = "peer_a_11111111";
        const string peerB = "peer_b_22222222";

        backend.StoredPrefs = new GuiPrefs { PollMsVisible = 1000, PollMsHidden = 3500 };
        backend.SftpSecretsByDevice[peerA] = new SftpCredentials
        {
            Host = "192.168.1.40",
            Port = 1739,
            User = "kdeconnect",
            Password = "ephemeral-secret-pw",
            Paths = [new Pair<string, string>("Internal", "/storage/emulated/0")],
        };
        backend.SnapshotResult = RunningSnapshotWithPeers(
            (peerA, "Phone A", true, sftpRunning: true),
            (peerB, "Phone B", true, sftpRunning: true));

        await ctrl.InitializeAsync(cliMinimized: false);
        ctrl.SelectDevice(peerA);
        await ctrl.LoadSftpCredentialsAsync(peerA);

        Assert(ctrl.CachedSftpCredentials is not null, "SFTP secret should load when peer SFTP is running");
        AssertEqual(peerA, ctrl.CachedSftpDeviceId, "CachedSftpDeviceId");
        Assert(!ctrl.RevealSftpPassword, "Password must start masked");

        // Trigger 1: Hide-to-tray immediately masks revealed password & switches poll interval
        ctrl.RevealSftpPassword = true;
        ctrl.SetWindowVisible(false);
        Assert(!ctrl.RevealSftpPassword, "Hiding to tray must immediately mask revealed SFTP password");
        AssertEqual(TimeSpan.FromMilliseconds(3500), dispatcher.Timers[0].Interval, "Hidden poll interval");
        ctrl.SetWindowVisible(true);
        AssertEqual(TimeSpan.FromMilliseconds(1000), dispatcher.Timers[0].Interval, "Visible poll interval");

        // Trigger 2: Switching selected device (including to an unpaired ID!) wipes cached secret
        ctrl.SelectDevice("unpaired_ghost_id");
        Assert(ctrl.CachedSftpCredentials is null, "Selecting an unpaired ID must wipe cached SFTP secret");

        ctrl.SelectDevice(peerA);
        await ctrl.LoadSftpCredentialsAsync(peerA);
        Assert(ctrl.CachedSftpCredentials is not null, "Reloaded SFTP secret on Peer A");
        ctrl.SelectDevice(peerB);
        Assert(ctrl.CachedSftpCredentials is null, "Switching from Peer A to Peer B must wipe Peer A's secret");

        // Trigger 3: Peer SFTP server stopping wipes cached secret on next poll
        ctrl.SelectDevice(peerA);
        await ctrl.LoadSftpCredentialsAsync(peerA);
        Assert(ctrl.CachedSftpCredentials is not null, "Reloaded before SFTP stop");
        backend.SnapshotResult = RunningSnapshotWithPeers(
            (peerA, "Phone A", true, sftpRunning: false),
            (peerB, "Phone B", true, sftpRunning: true));
        await ctrl.RefreshSnapshotAsync();
        Assert(ctrl.CachedSftpCredentials is null, "sftp.running == false must wipe cached SFTP secret");

        // Trigger 4: Peer disconnecting wipes cached secret
        backend.SnapshotResult = RunningSnapshotWithPeers((peerA, "Phone A", true, sftpRunning: true));
        await ctrl.RefreshSnapshotAsync();
        await ctrl.LoadSftpCredentialsAsync(peerA);
        Assert(ctrl.CachedSftpCredentials is not null, "Reloaded before peer disconnect");
        backend.SnapshotResult = RunningSnapshotWithPeers((peerA, "Phone A", false, sftpRunning: true));
        await ctrl.RefreshSnapshotAsync();
        Assert(ctrl.CachedSftpCredentials is null, "Peer disconnect must wipe cached SFTP secret");

        // Trigger 5: Daemon stopping wipes cached secret
        backend.SnapshotResult = RunningSnapshotWithPeers((peerA, "Phone A", true, sftpRunning: true));
        await ctrl.RefreshSnapshotAsync();
        await ctrl.LoadSftpCredentialsAsync(peerA);
        Assert(ctrl.CachedSftpCredentials is not null, "Reloaded before daemon stop");
        backend.SnapshotResult = new GuiSnapshotResult { DaemonState = "stopped" };
        await ctrl.RefreshSnapshotAsync();
        Assert(ctrl.CachedSftpCredentials is null, "Daemon stop must wipe cached SFTP secret");
    }

    // -----------------------------------------------------------------------
    // 2. Dirty-Latched ConfigDraft Error Survival Across Polls
    // -----------------------------------------------------------------------
    private static async Task TestDirtyConfigDraftSurvivalAsync()
    {
        var backend = new InMemoryDaemonBackend();
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        backend.SnapshotResult = new GuiSnapshotResult
        {
            DaemonState = "running",
            Snapshot = new GuiSnapshot
            {
                Config = new DaemonConfigSnapshot
                {
                    ConfiguredDeviceName = "OriginalHost",
                    ConfiguredIncomingDir = @"C:\Downloads",
                },
            },
        };

        await ctrl.InitializeAsync(cliMinimized: false);
        Assert(ctrl.Draft.Loaded && !ctrl.Draft.Dirty, "Initial clean draft loaded");
        AssertEqual("OriginalHost", ctrl.Draft.DeviceName, "Initial DeviceName");

        // User edits form and picks an executable with spaces (display name left blank initially)
        ctrl.Draft.DeviceName = "EditedStudioHost";
        ctrl.Draft.IncomingDir = "relative/invalid/path";
        ctrl.Draft.ApplyPickedExecutable(@"C:\Program Files\Tools\LockDesktop.exe");
        AssertEqual("\"C:\\Program Files\\Tools\\LockDesktop.exe\"", ctrl.Draft.NewCmdCommand, "Quoted executable path");
        AssertEqual("lockdesktop", ctrl.Draft.NewCmdKey, "Auto-filled command key");
        AssertEqual("LockDesktop", ctrl.Draft.NewCmdName, "Auto-filled display name");

        // Also verify optional display name fallback to key when blank
        ctrl.Draft.NewCmdName = "   ";
        Assert(ctrl.Draft.TryAddNewRunCommand(), "Should add command with optional display name");
        AssertEqual("lockdesktop", ctrl.Draft.RunCommands[0].Name, "Blank display name defaults to key");

        // Simulate SaveConfig validation failure on daemon
        backend.SaveConfigException = new HandfastBridgeException("incoming_dir must be an existing absolute path");
        await ctrl.SaveDaemonConfigAsync();

        Assert(ctrl.Draft.Dirty, "Draft.Dirty MUST remain latched true after SaveConfig failure");
        Assert(ctrl.Toasts.Any(t => t.Severity == ToastSeverity.Error), "Validation failure should push error toast");

        // Multiple 1s background snapshot polls arrive — user's unsaved edits must NOT be overwritten!
        await ctrl.RefreshSnapshotAsync();
        dispatcher.Timers[0].FireTick();
        AssertEqual("EditedStudioHost", ctrl.Draft.DeviceName, "Unsaved DeviceName preserved across polls");
        AssertEqual(1, ctrl.Draft.RunCommands.Count, "Unsaved RunCommand preserved across polls");

        // User fixes path and saves successfully
        ctrl.Draft.IncomingDir = @"C:\ValidIncoming";
        backend.SaveConfigException = null;
        backend.SaveConfigRequiresRestart = true;
        await ctrl.SaveDaemonConfigAsync();

        Assert(!ctrl.Draft.Dirty, "Draft.Dirty clears after successful SaveConfig");
        Assert(ctrl.RestartRequired, "RestartRequired latches when daemon signals restart_required");
        AssertEqual(1, backend.SavedConfigs.Count, "SavedConfigs count");
        AssertEqual("EditedStudioHost", backend.SavedConfigs[0].DeviceName, "Saved DeviceName");
    }

    // -----------------------------------------------------------------------
    // 3. Incoming Pairing Alert Deduplication
    // -----------------------------------------------------------------------
    private static async Task TestPairingAlertDeduplicationAsync()
    {
        var backend = new InMemoryDaemonBackend
        {
            StoredPrefs = new GuiPrefs { DesktopAlerts = true },
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        var promptA = new PairingSummary
        {
            DeviceId = "phone_12345678",
            DeviceName = "Demo Phone",
            Fingerprint = "SHA256_FP_1",
            VerificationKey = "CAFEBABE",
        };

        backend.SnapshotResult = new GuiSnapshotResult
        {
            DaemonState = "running",
            Snapshot = new GuiSnapshot
            {
                Status = new DaemonStatus { PendingPairings = [promptA] },
            },
        };

        await ctrl.InitializeAsync(cliMinimized: false);
        int alertsAfterFirst = ctrl.Toasts.Count(t => t.Title == "Incoming Pairing Request");
        AssertEqual(1, alertsAfterFirst, "First appearance of pairing prompt emits 1 alert");

        // Repeated 1s polls with same (deviceId, fingerprint) must not spam duplicate alerts
        await ctrl.RefreshSnapshotAsync();
        await ctrl.RefreshSnapshotAsync();
        int alertsAfterRepeats = ctrl.Toasts.Count(t => t.Title == "Incoming Pairing Request");
        AssertEqual(1, alertsAfterRepeats, "Repeated polls must deduplicate seen pairing prompt");

        // Rotated certificate fingerprint for same device ID MUST emit a new alert
        var promptRotated = promptA with { Fingerprint = "SHA256_FP_2", VerificationKey = "DEADBEEF" };
        backend.SnapshotResult = new GuiSnapshotResult
        {
            DaemonState = "running",
            Snapshot = new GuiSnapshot
            {
                Status = new DaemonStatus { PendingPairings = [promptRotated] },
            },
        };
        await ctrl.RefreshSnapshotAsync();
        int alertsAfterRotate = ctrl.Toasts.Count(t => t.Title == "Incoming Pairing Request");
        AssertEqual(2, alertsAfterRotate, "New certificate fingerprint must trigger a fresh alert");
    }

    // -----------------------------------------------------------------------
    // 4. 31-Plugin Override Precedence & Bulk Enable Guard
    // -----------------------------------------------------------------------
    private static async Task TestPluginPrecedenceAndBulkGuardAsync()
    {
        var backend = new InMemoryDaemonBackend();
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        var roster = new List<PluginSlotStatus>
        {
            new() { Name = "share", Enabled = true, Healthy = true, DesktopSupported = true, Requirement = "files" },
            new() { Name = "ping", Enabled = true, Healthy = true, DesktopSupported = true, Requirement = "none" },
            new() { Name = "runcommand", Enabled = false, Healthy = true, DesktopSupported = true, Requirement = "none" },
            new() { Name = "mmtelephony", Enabled = true, Healthy = true, DesktopSupported = false, Requirement = "telephony" },
        };

        backend.SnapshotResult = new GuiSnapshotResult
        {
            DaemonState = "running",
            Snapshot = new GuiSnapshot
            {
                Status = new DaemonStatus
                {
                    Paired = [new PairedDevice { DeviceId = "offline_peer", DeviceName = "Tablet", Connected = false }],
                },
                RosterPlugins = roster,
                GlobalPluginOverrides =
                [
                    new Pair<string, bool>("ping", false),
                    new Pair<string, bool>("mmtelephony", true),
                ],
                DevicePluginOverrides =
                [
                    new Pair<string, List<Pair<string, bool>>>(
                        "offline_peer",
                        [new Pair<string, bool>("ping", true)]),
                ],
            },
        };

        await ctrl.InitializeAsync(cliMinimized: false);

        // Global scope resolution
        IReadOnlyList<ResolvedPluginRow> globalRows = ctrl.ResolvePluginRows(scopeDeviceId: null);
        AssertEqual(true, globalRows.First(r => r.Slot.Name == "share").EffectiveEnabled, "share global enabled");
        AssertEqual(false, globalRows.First(r => r.Slot.Name == "ping").EffectiveEnabled, "ping global overridden false");
        AssertEqual(false, globalRows.First(r => r.Slot.Name == "mmtelephony").EffectiveEnabled, "OS-unsupported stays disabled");

        // Offline per-device scope resolution: device override beats global override
        IReadOnlyList<ResolvedPluginRow> deviceRows = ctrl.ResolvePluginRows("offline_peer");
        ResolvedPluginRow devPing = deviceRows.First(r => r.Slot.Name == "ping");
        AssertEqual(true, devPing.EffectiveEnabled, "Device override true beats global override false");
        AssertEqual(true, devPing.ExplicitOverride, "Device ExplicitOverride");
        AssertEqual(false, devPing.GlobalOverride, "Inherited GlobalOverride tracked");

        // Bulk Enable All Supported guard: MUST only enable slots where DesktopSupported && Enabled
        await ctrl.EnableAllSupportedPluginsAsync(scopeDeviceId: null);
        List<string> bulkEnabled = backend.GlobalPluginUpdates
            .Where(u => u.Enabled == true)
            .Select(u => u.Plugin)
            .ToList();
        Assert(bulkEnabled.Contains("share") && bulkEnabled.Contains("ping"), "Supported default-enabled plugins included");
        Assert(!bulkEnabled.Contains("mmtelephony"), "Must NOT force-enable OS-unsupported plugin");
        Assert(!bulkEnabled.Contains("runcommand"), "Must NOT force-enable opt-in default-disabled plugin");
    }

    // -----------------------------------------------------------------------
    // 5. Share URL & SMS Compose Validation
    // -----------------------------------------------------------------------
    private static void TestUrlAndSmsValidation()
    {
        Assert(AppController.IsAllowedShareUrl("https://kdeconnect.kde.org"), "https allowed");
        Assert(AppController.IsAllowedShareUrl("  HTTP://192.168.1.10:8000/test "), "uppercase http allowed");
        Assert(AppController.IsAllowedShareUrl("mailto:team@example.com"), "mailto allowed");

        Assert(!AppController.IsAllowedShareUrl(""), "empty rejected");
        Assert(!AppController.IsAllowedShareUrl("https://   "), "empty host rejected");
        Assert(!AppController.IsAllowedShareUrl("mailto:"), "empty mailto target rejected");
        Assert(!AppController.IsAllowedShareUrl("javascript:alert(1)"), "javascript scheme rejected");
        Assert(!AppController.IsAllowedShareUrl(@"file:///C:/Windows/System32/cmd.exe"), "file scheme rejected");

        bool okAuto = AppController.TryParseSmsCompose(
            " +15550101, , +15550102 ",
            "   ",
            "  Hello from Handfast  ",
            out List<string> addrs,
            out long? subId,
            out string body,
            out string? err);
        Assert(okAuto, "Valid multi-recipient auto-SIM SMS");
        AssertEqual(2, addrs.Count, "Parsed 2 trimmed recipients");
        Assert(subId is null && err is null, "Blank subID parses as null without error");
        AssertEqual("Hello from Handfast", body, "Trimmed SMS body");

        bool okSim2 = AppController.TryParseSmsCompose("+15550101", "2", "Hi", out _, out long? sim2, out _, out string? err2);
        Assert(okSim2 && sim2 == 2L && err2 is null, "Explicit integer SIM subID parses");

        bool badSim = AppController.TryParseSmsCompose("+15550101", "sim-two", "Hi", out _, out _, out _, out string? badErr);
        Assert(!badSim && !string.IsNullOrEmpty(badErr), "Non-integer SIM subID rejected with error message");
    }

    // -----------------------------------------------------------------------
    // 6. RevisionGate Theme Invalidation & TouchpadAccumulator Sub-Pixel Math
    // -----------------------------------------------------------------------
    private static void TestRevisionGateAndTouchpadMath()
    {
        var gate = new RevisionGate();
        Assert(gate.TryAdvance(ElementTheme.Dark, "rev-1"), "Initial advance returns true");
        Assert(!gate.TryAdvance(ElementTheme.Dark, "rev-1"), "Unchanged theme & key returns false");
        Assert(gate.TryAdvance(ElementTheme.Light, "rev-1"), "Theme change with identical key MUST invalidate");
        Assert(!gate.TryAdvance(ElementTheme.Light, "rev-1"), "Subsequent Light with same key returns false");
        gate.Reset();
        Assert(gate.TryAdvance(ElementTheme.Light, "rev-1"), "Reset forces next advance to return true");

        var pad = new TouchpadAccumulator();
        pad.BeginGesture();
        // 0.3 * 1.5 = 0.45 (< 1px)
        Assert(pad.AccumulateMove(0.3, 0.0, 1.5) is null, "0.45 sub-pixel step retained");
        // + 0.45 = 0.90 (< 1px)
        Assert(pad.AccumulateMove(0.3, 0.0, 1.5) is null, "0.90 sub-pixel step retained");
        // + 0.45 = 1.35 -> emits (1, 0) and retains 0.35!
        (int Dx, int Dy)? step3 = pad.AccumulateMove(0.3, 0.0, 1.5);
        Assert(step3 == (1, 0), "Third sub-pixel step crosses 1px threshold");
        Assert(pad.DragDistance < 4.0, "Tiny sub-pixel jitter stays below 4 DIP tap threshold");

        _ = pad.AccumulateMove(5.0, 0.0, 1.5);
        Assert(pad.DragDistance >= 4.0, "5 DIP drag exceeds tap suppression threshold");
        pad.EndGesture();
        AssertEqual(0.0, pad.DragDistance, "EndGesture resets DragDistance");
    }

    // -----------------------------------------------------------------------
    // 7. Event-Driven System Tray, On-Demand Toast Timer & Conditional Snapshot Polls
    // -----------------------------------------------------------------------
    private static async Task TestTrayLifecycleAndShutdownAsync()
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
    // 8. AdvancedMode Default=False, Persistence & Visual Restraint Rules
    // -----------------------------------------------------------------------
    private static async Task TestAdvancedModeAndVisualRestraintAsync()
    {
        var defaultPrefs = new GuiPrefs();
        Assert(!defaultPrefs.AdvancedMode, "GuiPrefs.AdvancedMode must default to false");

        var backend = new InMemoryDaemonBackend();
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        backend.SnapshotResult = RunningSnapshotWithPeers(("a1b2c3d4e5f60718293a4b5c6d7e8f90", "Demo Phone", true, false));
        await ctrl.InitializeAsync(cliMinimized: false);
        Assert(!ctrl.AdvancedMode, "AppController.AdvancedMode must start false by default");

        int stateChangeNotifications = 0;
        ctrl.StateChanged += () => stateChangeNotifications++;

        await ctrl.ToggleAdvancedModeAsync();
        Assert(ctrl.AdvancedMode, "ToggleAdvancedModeAsync enables AdvancedMode");
        Assert(backend.StoredPrefs.AdvancedMode, "AdvancedMode=true persisted via SaveGuiPrefsAsync");
        Assert(stateChangeNotifications > 0, "Toggling AdvancedMode notifies active views");

        string serialized = System.Text.Json.JsonSerializer.Serialize(backend.StoredPrefs, BridgeJson.Options);
        Assert(serialized.Contains("\"advanced_mode\":true", StringComparison.Ordinal), "JSON wire key is advanced_mode");

        await ctrl.SetAdvancedModeAsync(false);
        Assert(!ctrl.AdvancedMode && !backend.StoredPrefs.AdvancedMode, "SetAdvancedModeAsync(false) persists clean default");

        // Badge restraint: healthy/normal tones must NOT draw colored pill boxes; only Warning & Danger do.
        Assert(!SemanticPalette.ShouldRenderBadgeBox(StatusTone.Success), "Success must not draw green pill box");
        Assert(!SemanticPalette.ShouldRenderBadgeBox(StatusTone.Neutral), "Neutral must not draw pill box");
        Assert(!SemanticPalette.ShouldRenderBadgeBox(StatusTone.Info), "Info must not draw pill box");
        Assert(!SemanticPalette.ShouldRenderBadgeBox(StatusTone.Accent), "Accent must not draw pill box");
        Assert(SemanticPalette.ShouldRenderBadgeBox(StatusTone.Warning), "Warning draws actionable badge box");
        Assert(SemanticPalette.ShouldRenderBadgeBox(StatusTone.Danger), "Danger draws actionable badge box");

        // Clean vs Advanced peer label & human plugin/adapter titles
        AssertEqual(
            "Demo Phone",
            FormattingHelpers.ResolvePeerDisplayName(ctrl.Snapshot, "a1b2c3d4e5f60718293a4b5c6d7e8f90", includeRawId: false),
            "Default mode hides raw 32-hex DeviceId");
        Assert(
            FormattingHelpers.ResolvePeerDisplayName(ctrl.Snapshot, "a1b2c3d4e5f60718293a4b5c6d7e8f90", includeRawId: true)
                .Contains("a1b2c3d4e5f60718293a4b5c6d7e8f90", StringComparison.Ordinal),
            "Advanced mode includes raw DeviceId");
        AssertEqual("File, Text & Link Sharing", FormattingHelpers.FriendlyPluginTitle("share"), "Friendly plugin title");
        AssertEqual("Core KDE Connect protocol", FormattingHelpers.FriendlyAdapterLabel("none"), "Friendly adapter label");

        LaunchOptions parsed = LaunchOptions.Parse(["--data-dir", @"C:\Temp\Smoke", "--minimized", "--smoke-views"]);
        AssertEqual(@"C:\Temp\Smoke", parsed.DataDir, "LaunchOptions DataDir");
        Assert(parsed.StartMinimized, "LaunchOptions StartMinimized");
        Assert(parsed.SmokeViews, "LaunchOptions SmokeViews");
    }

    // -----------------------------------------------------------------------
    // 9. GuiSnapshotIfChanged Revision Gating Skips StateChanged & SyncTray
    // -----------------------------------------------------------------------
    private static async Task TestRevisionGatingSkipsRedundantWorkAsync()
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
    private static async Task TestUptimeRollbackForcesFullResyncAsync()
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
    private static async Task TestAdaptiveIdlePollBackoffAsync()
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
    private static async Task TestMinuteBucketUptimeRepaintGuardAsync()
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
    private static async Task TestUnreachableAndReconnectRecoveryAsync()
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
    private static async Task TestDaemonLifecycleAndAutoStartAsync()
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
    // 43. TitleBarPalette Light / Dark / System / High-Contrast Contrast
    // -----------------------------------------------------------------------
    private static void TestTitleBarPaletteLightDarkAndHighContrast()
    {
        AssertEqual(
            ElementTheme.Light,
            TitleBarPalette.ResolveEffectiveTheme(ElementTheme.Light, ElementTheme.Dark),
            "Explicit Light overrides dark OS actual theme");
        AssertEqual(
            ElementTheme.Dark,
            TitleBarPalette.ResolveEffectiveTheme(ElementTheme.Dark, ElementTheme.Light),
            "Explicit Dark overrides light OS actual theme");
        AssertEqual(
            ElementTheme.Light,
            TitleBarPalette.ResolveEffectiveTheme(ElementTheme.Default, ElementTheme.Light),
            "System theme follows Light OS actual theme");
        AssertEqual(
            ElementTheme.Dark,
            TitleBarPalette.ResolveEffectiveTheme(ElementTheme.Default, ElementTheme.Dark),
            "System theme follows Dark OS actual theme");

        TitleBarColors? light = TitleBarPalette.Resolve(ElementTheme.Light, highContrast: false);
        Assert(light is not null, "Light mode produces explicit caption button palette");
        TitleBarColors lc = light!.Value;
        AssertEqual((byte)0, lc.ButtonBackgroundColor.A, "Light resting button background stays transparent for Mica");
        AssertEqual((byte)0, lc.ButtonInactiveBackgroundColor.A, "Light inactive button background stays transparent");
        Assert(lc.ButtonHoverBackgroundColor.A > 0, "Light hover button has visible subtle tint");
        Assert(lc.ButtonPressedBackgroundColor.A > 0, "Light pressed button has visible subtle tint");
        double lightContrast = WcagContrastRatio(lc.ButtonForegroundColor, Windows.UI.Color.FromArgb(255, 243, 243, 243));
        Assert(lightContrast >= 12.0, $"Light mode caption buttons must contrast sharply against light titlebar (got {lightContrast:0.00}:1)");

        TitleBarColors? dark = TitleBarPalette.Resolve(ElementTheme.Dark, highContrast: false);
        Assert(dark is not null, "Dark mode produces explicit caption button palette");
        TitleBarColors dc = dark!.Value;
        AssertEqual((byte)0, dc.ButtonBackgroundColor.A, "Dark resting button background stays transparent for Mica");
        double darkContrast = WcagContrastRatio(dc.ButtonForegroundColor, Windows.UI.Color.FromArgb(255, 32, 32, 32));
        Assert(darkContrast >= 12.0, $"Dark mode caption buttons must contrast sharply against dark titlebar (got {darkContrast:0.00}:1)");

        Assert(TitleBarPalette.Resolve(ElementTheme.Light, highContrast: true) is null, "High Contrast defers to OS colors");
        Assert(TitleBarPalette.Resolve(ElementTheme.Dark, highContrast: true) is null, "High Contrast defers to OS colors");
    }

    // -----------------------------------------------------------------------
    // 44. Default Daemon Supervision Unless Explicitly Stopped
    // -----------------------------------------------------------------------
    private static async Task TestDefaultDaemonSupervisionAndExplicitStopAsync()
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
    // 45. Toast Sanitization & Minimal User-Friendly Feedback
    // -----------------------------------------------------------------------
    private static async Task TestToastSanitizationAndFriendlyFeedbackAsync()
    {
        string netshDump =
            "registered tray autostart Handfast\n"
            + "the Windows firewall rules are missing; add them as an administrator with:\n"
            + "netsh advfirewall firewall add rule name=\"Handfast (UDP 1716)\" program=\"C:\\Users\\demo\\AppData\\Local\\handfast\\handfast.exe\" enable=yes";

        string sanitizedCli = FormattingHelpers.SanitizeToastMessage(netshDump);
        Assert(!sanitizedCli.Contains("netsh", StringComparison.OrdinalIgnoreCase), "No raw netsh commands in toasts");
        Assert(!sanitizedCli.Contains("C:\\Users", StringComparison.OrdinalIgnoreCase), "No raw user file paths in toasts");
        Assert(!sanitizedCli.Contains('\n'), "Toasts are single-line");
        Assert(sanitizedCli.Length <= FormattingHelpers.MaxToastMessageLength, "Toast respects max length");

        string xamlErr = FormattingHelpers.SanitizeToastMessage(
            "Failed to assign to property 'Microsoft.UI.Xaml.Controls.Primitives.RangeBase.Minimum' [Line: 0 Position: 0]");
        Assert(!xamlErr.Contains("Microsoft.UI.Xaml", StringComparison.Ordinal), "No XAML internals in toasts");
        Assert(!xamlErr.Contains("[Line:", StringComparison.Ordinal), "No line/position jargon in toasts");

        string pipeErr = FormattingHelpers.SanitizeToastMessage(@"cannot open named pipe \\.\pipe\handfast-123 (os error 2)");
        AssertEqual("Handfast isn't running yet.", pipeErr, "Pipe error maps to plain English");

        // End-to-end: InstallAutostartServiceAsync with raw netsh note emits a clean, minimal toast.
        var backend = new InMemoryDaemonBackend
        {
            InstallServiceNotes = [netshDump],
            SnapshotResult = RunningSnapshotWithPeers(("peer_toast_1", "Phone", true, false)),
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);
        await ctrl.InstallAutostartServiceAsync();

        ToastNotification? toast = ctrl.Toasts.LastOrDefault();
        Assert(toast is not null, "Autostart install produced a toast");
        Assert(!toast!.Message.Contains("netsh", StringComparison.OrdinalIgnoreCase), "Autostart toast never dumps netsh commands");
        Assert(!toast.Message.Contains("registered tray autostart", StringComparison.OrdinalIgnoreCase), "Autostart toast never dumps raw service notes");
        Assert(!toast.Message.Contains('\n'), "Autostart toast has no newlines");
        Assert(toast.Message.Length <= FormattingHelpers.MaxToastMessageLength, "Autostart toast stays concise");
    }

    // -----------------------------------------------------------------------
    // 15. All System Tray Event Kinds Routing
    // -----------------------------------------------------------------------
    private static async Task TestAllTrayEventKindsRoutingAsync()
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
    // 16. Outbound Pairing SAS Key Lifecycle
    // -----------------------------------------------------------------------
    private static async Task TestOutboundSasKeyAutoClearAsync()
    {
        var backend = new InMemoryDaemonBackend
        {
            NextPairVerificationKey = "99887766",
            SnapshotResult = new GuiSnapshotResult
            {
                DaemonState = "running",
                Snapshot = new GuiSnapshot
                {
                    Status = new DaemonStatus
                    {
                        Connected = [new DeviceSummary { DeviceId = "unpaired_cand", DeviceName = "Candidate", Connected = true }],
                    },
                },
            },
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        await ctrl.InitializeAsync(cliMinimized: false);
        await ctrl.RequestPairingAsync("unpaired_cand", "Candidate");
        AssertEqual("99887766", ctrl.OutboundSasKeys["unpaired_cand"], "Outbound SAS key stored while pending");

        // Once peer completes pairing and moves to Paired list, OutboundSasKeys entry auto-clears
        backend.SnapshotResult = RunningSnapshotWithPeers(("unpaired_cand", "Candidate", true, false));
        await ctrl.RefreshSnapshotAsync();
        Assert(!ctrl.OutboundSasKeys.ContainsKey("unpaired_cand"), "Outbound SAS key auto-cleared after pairing");
    }

    // -----------------------------------------------------------------------
    // 17. Unpair State Cleanup Across Active Device & Plugin Scope
    // -----------------------------------------------------------------------
    private static async Task TestUnpairStateCleanupAsync()
    {
        var backend = new InMemoryDaemonBackend
        {
            SnapshotResult = RunningSnapshotWithPeers(
                ("peer_keep", "Keep Phone", true, false),
                ("peer_drop", "Drop Tablet", true, false)),
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        await ctrl.InitializeAsync(cliMinimized: false);
        ctrl.SelectDevice("peer_drop");
        ctrl.PluginScopeDeviceId = "peer_drop";
        ctrl.ConfirmUnpairDeviceId = "peer_drop";
        ctrl.OutboundSasKeys["peer_drop"] = "11223344";

        backend.SnapshotResult = RunningSnapshotWithPeers(("peer_keep", "Keep Phone", true, false));
        await ctrl.UnpairDeviceAsync("peer_drop");

        Assert(backend.UnpairedDevices.Contains("peer_drop"), "UnpairAsync called for peer_drop");
        Assert(ctrl.ConfirmUnpairDeviceId is null, "ConfirmUnpairDeviceId reset");
        Assert(!ctrl.OutboundSasKeys.ContainsKey("peer_drop"), "OutboundSasKeys cleaned");
        Assert(ctrl.PluginScopeDeviceId is null, "Stale PluginScopeDeviceId reset to Global Defaults");
        AssertEqual("peer_keep", ctrl.SelectedDeviceId, "SelectedDeviceId falls back to remaining connected peer");
    }

    // -----------------------------------------------------------------------
    // 18. ConfigDraft Structural Equality Skips Redundant Allocations
    // -----------------------------------------------------------------------
    private static void TestConfigDraftStructuralEquality()
    {
        var draft = new ConfigDraft();
        var cfg1 = new DaemonConfigSnapshot
        {
            ConfiguredDeviceName = "STUDIO-PC",
            ConfiguredIncomingDir = @"C:\Incoming",
            RunCommands = [new RunCommandEntry { Key = "k1", Name = "Cmd 1", Command = "cmd.exe" }],
            SendNotificationsApps = ["Slack", "Teams"],
        };
        var cfg1Clone = new DaemonConfigSnapshot
        {
            ConfiguredDeviceName = "STUDIO-PC",
            ConfiguredIncomingDir = @"C:\Incoming",
            RunCommands = [new RunCommandEntry { Key = "k1", Name = "Cmd 1", Command = "cmd.exe" }],
            SendNotificationsApps = ["Slack", "Teams"],
        };

        draft.SyncIfClean(cfg1);
        EditableRunCommand originalRowRef = draft.RunCommands[0];

        // Syncing an identical config clone when clean MUST preserve existing EditableRunCommand instances
        draft.SyncIfClean(cfg1Clone);
        Assert(ReferenceEquals(originalRowRef, draft.RunCommands[0]), "Unchanged config skips RunCommands rebuild");

        // Changing a command updates clean draft
        var cfg2 = cfg1Clone with
        {
            RunCommands = [new RunCommandEntry { Key = "k1", Name = "Cmd 1 Updated", Command = "pwsh.exe" }],
        };
        draft.SyncIfClean(cfg2);
        AssertEqual("pwsh.exe", draft.RunCommands[0].Command, "Changed config reloads clean draft");
    }

    // -----------------------------------------------------------------------
    // 19. ConfigDraft Notification App Deduplication & Command Normalization
    // -----------------------------------------------------------------------
    private static void TestConfigDraftAppsAndCommandNormalization()
    {
        var draft = new ConfigDraft();
        draft.NewNotifApp = "  Firefox  ";
        Assert(draft.TryAddNotificationApp(), "Adds trimmed notification app");
        Assert(draft.Dirty, "Adding app marks draft dirty");

        draft.Dirty = false;
        draft.NewNotifApp = "firefox";
        Assert(!draft.TryAddNotificationApp(), "Rejects case-insensitive duplicate app");
        AssertEqual(1, draft.SendNotificationsApps.Count, "Duplicate not added");
        Assert(!draft.Dirty, "Rejected duplicate does not mark clean draft dirty");

        // Blank or incomplete run command rows are filtered out in ToSaveRequest
        draft.RunCommands.Add(new EditableRunCommand { Key = "  ", Name = "Bad", Command = "calc.exe" });
        draft.RunCommands.Add(new EditableRunCommand { Key = "calc", Name = "  ", Command = " calc.exe " });
        SaveConfigRequest req = draft.ToSaveRequest();
        AssertEqual(1, req.RunCommands.Count, "Blank-key command filtered");
        AssertEqual("calc", req.RunCommands[0].Name, "Blank command name falls back to key");
        AssertEqual("calc.exe", req.RunCommands[0].Command, "Command trimmed");
    }

    // -----------------------------------------------------------------------
    // 20. Plugin Category Classification & Scoped ResetAllPluginOverrides
    // -----------------------------------------------------------------------
    private static async Task TestPluginCategoriesAndResetOverridesAsync()
    {
        AssertEqual(PluginCategory.SharingStorage, FormattingHelpers.ClassifyPlugin("share"), "share category");
        AssertEqual(PluginCategory.SharingStorage, FormattingHelpers.ClassifyPlugin("sftp"), "sftp category");
        AssertEqual(PluginCategory.MessagingContacts, FormattingHelpers.ClassifyPlugin("sms"), "sms category");
        AssertEqual(PluginCategory.MediaAudio, FormattingHelpers.ClassifyPlugin("mpriscontrol"), "mpris category");
        AssertEqual(PluginCategory.InputPresentation, FormattingHelpers.ClassifyPlugin("mousepad"), "mousepad category");
        AssertEqual(PluginCategory.TelemetrySystem, FormattingHelpers.ClassifyPlugin("battery"), "battery category");

        var backend = new InMemoryDaemonBackend
        {
            SnapshotResult = new GuiSnapshotResult
            {
                DaemonState = "running",
                Snapshot = new GuiSnapshot
                {
                    Status = new DaemonStatus
                    {
                        Paired = [new PairedDevice { DeviceId = "peer_ov_1", DeviceName = "Phone", Connected = true }],
                    },
                    GlobalPluginOverrides = [new Pair<string, bool>("ping", false), new Pair<string, bool>("share", true)],
                    DevicePluginOverrides =
                    [
                        new Pair<string, List<Pair<string, bool>>>(
                            "peer_ov_1",
                            [new Pair<string, bool>("sms", false)]),
                    ],
                },
            },
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        await ctrl.InitializeAsync(cliMinimized: false);
        await ctrl.ResetAllPluginOverridesAsync(scopeDeviceId: "peer_ov_1");
        AssertEqual(1, backend.DevicePluginUpdates.Count, "Device scope reset clears device overrides only");
        Assert(backend.DevicePluginUpdates[0] == ("peer_ov_1", "sms", null), "Device override set to null");
        AssertEqual(0, backend.GlobalPluginUpdates.Count, "Global overrides untouched during device reset");

        await ctrl.ResetAllPluginOverridesAsync(scopeDeviceId: null);
        AssertEqual(2, backend.GlobalPluginUpdates.Count, "Global scope reset clears all global overrides");
        Assert(backend.GlobalPluginUpdates.All(u => u.Enabled is null), "Global overrides cleared with null");
    }

    // -----------------------------------------------------------------------
    // 21. SetPluginEnabled Global vs Per-Device Dispatch & Cache Refresh
    // -----------------------------------------------------------------------
    private static async Task TestSetPluginEnabledAndCacheRefreshAsync()
    {
        GuiSnapshotResult snap1 = BuildFull31PluginBenchmarkSnapshot();
        var backend = new InMemoryDaemonBackend { SnapshotResult = snap1 };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        await ctrl.InitializeAsync(cliMinimized: false);
        IReadOnlyList<ResolvedPluginRow> cached1 = ctrl.ResolvePluginRows(scopeDeviceId: null);
        IReadOnlyList<ResolvedPluginRow> cached2 = ctrl.ResolvePluginRows(scopeDeviceId: null);
        Assert(ReferenceEquals(cached1, cached2), "ResolvePluginRows returns memoized array for same GuiSnapshot");

        await ctrl.SetPluginEnabledAsync(scopeDeviceId: null, "runcommand", true);
        Assert(backend.GlobalPluginUpdates.Contains(("runcommand", true)), "Global SetPluginEnabled dispatched");

        await ctrl.SetPluginEnabledAsync("peer_bench_0000000000000000000001", "sftp", false);
        Assert(backend.DevicePluginUpdates.Contains(("peer_bench_0000000000000000000001", "sftp", false)), "Device SetPluginEnabled dispatched");

        // New snapshot revision produces fresh resolved rows
        GuiSnapshotResult snap2 = BuildFull31PluginBenchmarkSnapshot();
        snap2.Snapshot!.GlobalPluginOverrides.Add(new Pair<string, bool>("runcommand", true));
        backend.SnapshotResult = snap2;
        await ctrl.RefreshSnapshotAsync();

        IReadOnlyList<ResolvedPluginRow> refreshed = ctrl.ResolvePluginRows(scopeDeviceId: null);
        Assert(!ReferenceEquals(cached1, refreshed), "New GuiSnapshot instance computes fresh memoized rows");
        Assert(refreshed.First(r => r.Slot.Name == "runcommand").EffectiveEnabled, "runcommand now effective enabled");
    }

    // -----------------------------------------------------------------------
    // 22. Notification & SMS PluginAction Wire Payloads
    // -----------------------------------------------------------------------
    private static async Task TestNotificationAndSmsWirePayloadsAsync()
    {
        var backend = new InMemoryDaemonBackend
        {
            SnapshotResult = RunningSnapshotWithPeers(("peer_msg", "Phone", true, false)),
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);

        await ctrl.ExecutePluginActionAsync("peer_msg", PluginActions.NotificationRequestActive(), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_msg", PluginActions.NotificationDismiss("n-42"), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_msg", PluginActions.NotificationReply("rep-9", "On my way!"), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_msg", PluginActions.NotificationAction("n-42", "Archive"), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_msg", PluginActions.SmsRequestConversations(), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_msg", PluginActions.SmsRequestConversation(101, 1700000, 50), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_msg", PluginActions.SmsSend(["+15550100"], "Hello", 2), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_msg", PluginActions.SmsRequestAttachment(7, "img_07.jpg"), refreshAfter: false);

        AssertEqual(8, backend.DispatchedActions.Count, "8 messaging/notification actions dispatched");
        AssertEqual("\"NotificationRequestActive\"", backend.DispatchedActions[0].ActionJson, "Unit enum string wire format");
        Assert(backend.DispatchedActions[2].ActionJson.Contains("\"request_reply_id\":\"rep-9\"", StringComparison.Ordinal), "Reply wire field");
        Assert(backend.DispatchedActions[6].ActionJson.Contains("\"message_body\":\"Hello\"", StringComparison.Ordinal), "SmsSend wire field");
        Assert(backend.DispatchedActions[7].ActionJson.Contains("\"unique_identifier\":\"img_07.jpg\"", StringComparison.Ordinal), "SmsAttachment wire field");
    }

    // -----------------------------------------------------------------------
    // 23. MPRIS Media, RemoteVolume & RemoteCommand Wire Payloads
    // -----------------------------------------------------------------------
    private static async Task TestMprisVolumeAndCommandWirePayloadsAsync()
    {
        var backend = new InMemoryDaemonBackend
        {
            SnapshotResult = RunningSnapshotWithPeers(("peer_media", "Phone", true, false)),
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);

        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.MprisListPlayers(), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.MprisRequestNowPlaying("Spotify"), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.MprisControl("Spotify", "PlayPause"), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.MprisSetVolume("Spotify", 80), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.MprisSeek("Spotify", 15_000), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.RemoteVolumeRequestSinks(), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.RemoteVolumeSet("speaker", 55), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.RemoteVolumeMute("speaker", true), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.RemoteCommandsList(), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.RemoteCommandRun("lock_screen"), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.SftpStartBrowsing(), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_media", PluginActions.ContactsSync(), refreshAfter: false);

        AssertEqual(12, backend.DispatchedActions.Count, "12 media/volume/command/sftp/contacts actions dispatched");
        Assert(backend.DispatchedActions[2].ActionJson.Contains("\"action\":\"PlayPause\"", StringComparison.Ordinal), "MprisControl action");
        Assert(backend.DispatchedActions[4].ActionJson.Contains("\"offset_ms\":15000", StringComparison.Ordinal), "MprisSeek offset_ms");
        Assert(backend.DispatchedActions[7].ActionJson.Contains("\"muted\":true", StringComparison.Ordinal), "RemoteVolumeMute muted");
        Assert(backend.DispatchedActions[9].ActionJson.Contains("\"key\":\"lock_screen\"", StringComparison.Ordinal), "RemoteCommandRun key");
    }

    // -----------------------------------------------------------------------
    // 24. Realtime Trackpad Pump Coalescing/Clamping & Remote Click/Key/Lock
    // -----------------------------------------------------------------------
    private static async Task TestRealtimeInputPumpAndRemoteActionsAsync()
    {
        var backend = new InMemoryDaemonBackend
        {
            SnapshotResult = RunningSnapshotWithPeers(("peer_input", "Phone", true, false)),
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);

        // Zero-delta moves are dropped; non-zero pointer, scroll, and clamped presenter moves dispatch via SendRealtimePointer
        ctrl.EnqueuePointerMove("peer_input", 0, 0);
        ctrl.EnqueuePointerMove("peer_input", 14, -7);
        ctrl.EnqueueScrollMove("peer_input", 0, 3);
        ctrl.EnqueuePresenterMove("peer_input", 1800, -2400);

        for (int wait = 0; wait < 100; wait++)
        {
            int count;
            lock (backend.DispatchedActions)
            {
                count = backend.DispatchedActions.Count;
            }
            if (count >= 3)
            {
                break;
            }
            await Task.Delay(5);
        }

        List<(string DeviceId, string ActionJson)> snapActions;
        lock (backend.DispatchedActions)
        {
            snapActions = [.. backend.DispatchedActions];
        }

        Assert(snapActions.Any(a => a.ActionJson == "{\"RemoteMove\":{\"dx\":14,\"dy\":-7}}"), "Direct UTF-8 RemoteMove format");
        Assert(snapActions.Any(a => a.ActionJson == "{\"RemoteScroll\":{\"dx\":0,\"dy\":3}}"), "Direct UTF-8 RemoteScroll format");
        Assert(snapActions.Any(a => a.ActionJson == "{\"PresenterPointer\":{\"dx_milli\":1000,\"dy_milli\":-1000}}"), "PresenterPointer clamped to [-1000..1000]");

        await ctrl.ExecutePluginActionAsync("peer_input", PluginActions.RemoteClick(RemoteClickButton.Right), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_input", PluginActions.RemoteKeyPress("c", null, ctrl: true), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_input", PluginActions.RemoteLock(true), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("peer_input", PluginActions.PresenterStop(), refreshAfter: false);

        lock (backend.DispatchedActions)
        {
            Assert(backend.DispatchedActions.Any(a => a.ActionJson.Contains("\"button\":\"Right\"", StringComparison.Ordinal)), "RemoteClick Right");
            Assert(backend.DispatchedActions.Any(a => a.ActionJson.Contains("\"ctrl\":true", StringComparison.Ordinal)), "RemoteKeyPress Ctrl+C");
            Assert(backend.DispatchedActions.Any(a => a.ActionJson.Contains("\"lock\":true", StringComparison.Ordinal)), "RemoteLock true");
        }
    }

    // -----------------------------------------------------------------------
    // 25. File Share Outbound Counter, Bounded 50-Item Ring & Error Recording
    // -----------------------------------------------------------------------
    private static async Task TestFileShareHistoryRingAndErrorsAsync()
    {
        var backend = new InMemoryDaemonBackend
        {
            NextShareBytes = 1048576,
            SnapshotResult = RunningSnapshotWithPeers(("peer_share", "Phone", true, false)),
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);

        // Stream 55 files -> TransferHistory MUST cap at MaxTransferHistory (50)
        var batch = Enumerable.Range(1, 55).Select(i => $@"C:\Temp\doc_{i:D2}.pdf").ToList();
        await ctrl.ShareFilesAsync("peer_share", batch);

        AssertEqual(0, ctrl.ActiveOutboundShares, "ActiveOutboundShares returns to 0 after batch");
        AssertEqual(50, ctrl.TransferHistory.Count, "TransferHistory bounded at 50 entries");
        AssertEqual("doc_06.pdf", ctrl.TransferHistory[0].FileName, "Oldest 5 entries evicted FIFO");
        AssertEqual("doc_55.pdf", ctrl.TransferHistory[^1].FileName, "Newest entry retained");
        Assert(ctrl.TransferHistory[^1].Succeeded, "Succeeded flag true on clean share");

        // Error during share records failed TransferHistoryEntry without crashing batch
        backend.ShareFileException = new HandfastBridgeException("TLS stream reset by peer");
        await ctrl.ShareFilesAsync("peer_share", [@"C:\Temp\broken.bin"]);
        Assert(!ctrl.TransferHistory[^1].Succeeded, "Failed share recorded with Succeeded == false");
        AssertEqual("TLS stream reset by peer", ctrl.TransferHistory[^1].ErrorMessage, "Error message captured");

        ctrl.ClearTransferHistory();
        AssertEqual(0, ctrl.TransferHistory.Count, "ClearTransferHistory empties list");
    }

    // -----------------------------------------------------------------------
    // 26. Log Tail Polling Gating & (FileSize, Count, LastRaw) Deduplication
    // -----------------------------------------------------------------------
    private static async Task TestLogPollingGatingAndDedupAsync()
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
    private static async Task TestServiceAndUpdaterTransitionsAsync()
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
    // 28. Zero-Allocation Regression Assertions on Steady-State Hot Paths
    // -----------------------------------------------------------------------
    private static void TestZeroAllocationHotPaths()
    {
        byte[] unchangedUtf8 = Encoding.UTF8.GetBytes(
            "{\"ok\":true,\"data\":{\"daemon_state\":\"running\",\"error\":null,\"revision\":99,\"uptime_secs\":3600,\"changed\":false,\"snapshot\":null,\"legacy_fallback\":false}}");
        byte[] emptyTrayUtf8 = Encoding.UTF8.GetBytes(
            "{\"ok\":true,\"data\":{\"events\":[],\"shutdown\":false}}");
        GuiSnapshot snap = BuildFull31PluginBenchmarkSnapshot().Snapshot!;

        // Warmup thread-static writers & memoized plugin caches
        for (int w = 0; w < 50; w++)
        {
            _ = HandfastBridge.FormatGuiSnapshotIfChangedRequestUtf8(@"C:\HandfastBench", 99);
            _ = HandfastBridge.ParseGuiSnapshotIfChangedEnvelope(unchangedUtf8);
            _ = HandfastBridge.ParseTrayWaitEnvelope(emptyTrayUtf8);
            _ = AppController.ResolvePluginRows(snap, null);
            _ = AppController.ResolvePluginRows(snap, "peer_bench_0000000000000000000001");
        }

        ForceCleanGc();
        long before = GC.GetAllocatedBytesForCurrentThread();
        for (int i = 0; i < 1_000; i++)
        {
            _ = HandfastBridge.FormatGuiSnapshotIfChangedRequestUtf8(@"C:\HandfastBench", 99);
            GuiSnapshotIfChangedResult r = HandfastBridge.ParseGuiSnapshotIfChangedEnvelope(unchangedUtf8);
            TrayWaitResult t = HandfastBridge.ParseTrayWaitEnvelope(emptyTrayUtf8);
            IReadOnlyList<ResolvedPluginRow> g = AppController.ResolvePluginRows(snap, null);
            IReadOnlyList<ResolvedPluginRow> d = AppController.ResolvePluginRows(snap, "peer_bench_0000000000000000000001");
            if (r.Changed || t.Shutdown || g.Count != 31 || d.Count != 31)
            {
                throw new InvalidOperationException("Unexpected hot-path result.");
            }
        }
        long allocated = GC.GetAllocatedBytesForCurrentThread() - before;
        AssertEqual(0L, allocated, "1,000 iterations of steady-state request format + unchanged parse + empty tray parse + memoized plugin rows MUST allocate 0 bytes");
    }

    // -----------------------------------------------------------------------
    // 29. SemanticPalette WCAG AA Contrast Across Dark & Light Themes
    // -----------------------------------------------------------------------
    private static void TestSemanticPaletteContrastAcrossThemes()
    {
        // Only run standard Dark/Light contrast checks when OS High-Contrast is off;
        // when High-Contrast is active on the test host, verify system color fallback resolves opaque colors.
        if (SemanticPalette.IsHighContrast)
        {
            foreach (StatusTone tone in Enum.GetValues<StatusTone>())
            {
                SemanticPalette.ToneColors hc = SemanticPalette.Resolve(tone, ElementTheme.Dark);
                AssertEqual((byte)255, hc.Foreground.A, $"High-contrast {tone} foreground opaque");
            }
            return;
        }

        Windows.UI.Color darkCardBase = Windows.UI.Color.FromArgb(255, 15, 23, 42);
        Windows.UI.Color lightCardBase = Windows.UI.Color.FromArgb(255, 255, 255, 255);

        foreach (StatusTone tone in Enum.GetValues<StatusTone>())
        {
            SemanticPalette.ToneColors darkColors = SemanticPalette.Resolve(tone, ElementTheme.Dark);
            double darkRatio = WcagContrastRatio(darkColors.Foreground, darkCardBase);
            Assert(darkRatio >= 4.5, $"Dark theme {tone} foreground contrast {darkRatio:F2}:1 must meet WCAG AA >= 4.5:1");

            SemanticPalette.ToneColors lightColors = SemanticPalette.Resolve(tone, ElementTheme.Light);
            double lightRatio = WcagContrastRatio(lightColors.Foreground, lightCardBase);
            Assert(lightRatio >= 4.5, $"Light theme {tone} foreground contrast {lightRatio:F2}:1 must meet WCAG AA >= 4.5:1");
        }

        AssertEqual(StatusTone.Accent, SemanticPalette.BatteryTone(42, charging: true), "Charging battery uses Accent tone");
        AssertEqual(StatusTone.Danger, SemanticPalette.BatteryTone(12, charging: false), "Low <=15% battery uses Danger tone");
        AssertEqual(StatusTone.Warning, SemanticPalette.BatteryTone(30, charging: false), "Medium <=35% battery uses Warning tone");
        AssertEqual(StatusTone.Success, SemanticPalette.BatteryTone(85, charging: false), "Healthy >35% battery uses Success tone");
        AssertEqual(StatusTone.Neutral, SemanticPalette.SignalTone(0), "0 signal bars uses Neutral tone");
        AssertEqual(StatusTone.Danger, SemanticPalette.SignalTone(1), "1 signal bar uses Danger tone");
        AssertEqual(StatusTone.Warning, SemanticPalette.SignalTone(2), "2 signal bars uses Warning tone");
        AssertEqual(StatusTone.Success, SemanticPalette.SignalTone(4), "4 signal bars uses Success tone");
    }

    private static double WcagContrastRatio(Windows.UI.Color a, Windows.UI.Color b)
    {
        double la = RelativeLuminance(a);
        double lb = RelativeLuminance(b);
        double lighter = Math.Max(la, lb);
        double darker = Math.Min(la, lb);
        return (lighter + 0.05) / (darker + 0.05);
    }

    private static double RelativeLuminance(Windows.UI.Color c)
    {
        static double Linearize(byte channel)
        {
            double s = channel / 255.0;
            return s <= 0.04045 ? s / 12.92 : Math.Pow((s + 0.055) / 1.055, 2.4);
        }

        return (0.2126 * Linearize(c.R)) + (0.7152 * Linearize(c.G)) + (0.0722 * Linearize(c.B));
    }

    // -----------------------------------------------------------------------
    // 30. Theme Cycling, ThemeRequested Events & Minute Uptime Formatting
    // -----------------------------------------------------------------------
    private static async Task TestThemeCycleAndUptimeFormattingAsync()
    {
        var backend = new InMemoryDaemonBackend();
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);

        var requestedThemes = new List<ElementTheme>();
        ctrl.ThemeRequested += t => requestedThemes.Add(t);

        AssertEqual("system", ctrl.Prefs.Theme, "Default theme starts as system");
        await ctrl.CycleThemeAsync();
        AssertEqual("dark", ctrl.Prefs.Theme, "First cycle transitions system -> dark");
        await ctrl.CycleThemeAsync();
        AssertEqual("light", ctrl.Prefs.Theme, "Second cycle transitions dark -> light");
        await ctrl.CycleThemeAsync();
        AssertEqual("system", ctrl.Prefs.Theme, "Third cycle transitions light -> system");

        AssertEqual(3, requestedThemes.Count, "3 ThemeRequested notifications emitted");
        AssertEqual(ElementTheme.Dark, requestedThemes[0], "First ThemeRequested == Dark");
        AssertEqual(ElementTheme.Light, requestedThemes[1], "Second ThemeRequested == Light");
        AssertEqual(ElementTheme.Default, requestedThemes[2], "Third ThemeRequested == Default (System)");

        AssertEqual("< 1m", FormattingHelpers.FormatUptime(0), "0s formats as < 1m");
        AssertEqual("< 1m", FormattingHelpers.FormatUptime(59), "59s formats as < 1m without second-level churn");
        AssertEqual("1m", FormattingHelpers.FormatUptime(60), "60s formats as 1m");
        AssertEqual("14m", FormattingHelpers.FormatUptime(899), "899s formats as 14m");
        AssertEqual("2h 14m", FormattingHelpers.FormatUptime(8040), "8040s formats as 2h 14m");
        AssertEqual("3d 4h", FormattingHelpers.FormatUptime(273600), "273600s formats as 3d 4h");
    }

    // -----------------------------------------------------------------------
    // 31. PluginActionPayload Zero-DOM UTF-8 Wire Shapes Across All 34 Variants
    // -----------------------------------------------------------------------
    private static void TestPluginActionPayloadAll34Variants()
    {
        PluginActionPayload[] samples =
        [
            PluginActions.Ping(null),
            PluginActions.Ping("hello"),
            PluginActions.FindMyPhone(),
            PluginActions.ShareText("snippet"),
            PluginActions.ShareUrl("https://example.org"),
            PluginActions.MprisListPlayers(),
            PluginActions.MprisRequestNowPlaying("Spotify"),
            PluginActions.MprisControl("Spotify", "PlayPause"),
            PluginActions.MprisSetVolume("Spotify", 70),
            PluginActions.MprisSeek("Spotify", -10_000),
            PluginActions.MprisSetPosition("Spotify", 128_500),
            PluginActions.MprisSetLoopStatus("Spotify", "Track"),
            PluginActions.MprisSetShuffle("Spotify", true),
            PluginActions.RemoteCommandRun("lock"),
            PluginActions.RemoteCommandsList(),
            PluginActions.RemoteVolumeRequestSinks(),
            PluginActions.RemoteVolumeSet("speaker", 45),
            PluginActions.RemoteVolumeMute("speaker", false),
            PluginActions.SmsRequestConversations(),
            PluginActions.SmsRequestConversation(42, null, 50),
            PluginActions.SmsSend(["+15550101", "+15550102"], "Group msg", null),
            PluginActions.SmsRequestAttachment(3, "att.png"),
            PluginActions.SftpStartBrowsing(),
            PluginActions.NotificationDismiss("n-1"),
            PluginActions.NotificationReply("r-1", "On my way"),
            PluginActions.NotificationAction("n-1", "Archive"),
            PluginActions.NotificationRequestActive(),
            PluginActions.ContactsSync(),
            PluginActions.RemoteMove(5, -3),
            PluginActions.RemoteClick(RemoteClickButton.Double),
            PluginActions.RemoteScroll(0, -2),
            PluginActions.RemoteKeyPress("v", 12, shift: true, ctrl: true, alt: false, superKey: true),
            PluginActions.RemoteLock(false),
            PluginActions.PresenterPointer(250, -500),
            PluginActions.PresenterStop(),
        ];

        AssertEqual(35, samples.Length, "35 representative samples covering all 34 PluginActionKind values");
        foreach (PluginActionPayload p in samples)
        {
            string json = p.ToJsonString();
            using JsonDocument doc = JsonDocument.Parse(json);
            Assert(doc.RootElement.ValueKind is JsonValueKind.Object or JsonValueKind.String, $"Valid JSON for {p.Kind}");
        }

        AssertEqual("{\"Ping\":{\"message\":null}}", samples[0].ToJsonString(), "Ping(null) exact serde JSON");
        AssertEqual("{\"MprisSetPosition\":{\"player\":\"Spotify\",\"position_ms\":128500}}", samples[10].ToJsonString(), "MprisSetPosition exact serde JSON");
        AssertEqual("{\"MprisSetLoopStatus\":{\"player\":\"Spotify\",\"loop_status\":\"Track\"}}", samples[11].ToJsonString(), "MprisSetLoopStatus exact serde JSON");
        AssertEqual("{\"MprisSetShuffle\":{\"player\":\"Spotify\",\"shuffle\":true}}", samples[12].ToJsonString(), "MprisSetShuffle exact serde JSON");
    }

    // -----------------------------------------------------------------------
    // 32. MPRIS SetPosition, SetLoopStatus, SetShuffle & Loop Cycling
    // -----------------------------------------------------------------------
    private static async Task TestMprisExtendedPositionLoopShuffleAsync()
    {
        AssertEqual("Playlist", FormattingHelpers.NextLoopStatusCycle(null), "null -> Playlist");
        AssertEqual("Playlist", FormattingHelpers.NextLoopStatusCycle("None"), "None -> Playlist");
        AssertEqual("Track", FormattingHelpers.NextLoopStatusCycle("Playlist"), "Playlist -> Track");
        AssertEqual("None", FormattingHelpers.NextLoopStatusCycle("Track"), "Track -> None");
        AssertEqual("Loop: Off", FormattingHelpers.LoopStatusLabel("None"), "Loop Off label");
        AssertEqual("Loop: All", FormattingHelpers.LoopStatusLabel("Playlist"), "Loop All label");
        AssertEqual("Loop: One", FormattingHelpers.LoopStatusLabel("Track"), "Loop One label");

        byte[] playerSnapUtf8 = Encoding.UTF8.GetBytes(
            "{\"ok\":true,\"data\":{\"daemon_state\":\"running\",\"error\":null,\"legacy_fallback\":false,\"snapshot\":{\"revision\":5,\"status\":{\"version\":\"0.3.0\",\"pid\":1,\"uptime_secs\":90,\"identity\":{\"device_id\":\"d1\",\"device_name\":\"Host\",\"device_type\":\"desktop\",\"fingerprint\":\"fp\",\"tcp_port\":1716},\"incoming_dir\":\"C:\\\\In\",\"connected\":[],\"paired\":[],\"pending_pairings\":[],\"transfers\":[],\"truncated\":false},\"telemetry\":[[\"p1\",{\"battery\":null,\"connectivity\":null,\"players\":[{\"player\":\"VLC\",\"title\":\"Song\",\"artist\":\"Band\",\"album\":\"LP\",\"is_playing\":true,\"pos_ms\":42000,\"length_ms\":180000,\"volume\":85,\"can_play\":true,\"can_pause\":true,\"can_go_next\":true,\"can_go_previous\":true,\"can_seek\":true,\"loop_status\":\"Track\",\"shuffle\":true}],\"sinks\":[],\"commands\":[],\"notifications\":[],\"sms\":{\"conversations\":[],\"messages\":[]},\"contacts\":{\"total_reported\":0,\"contacts\":[]},\"sftp\":{\"running\":false},\"peer_locked\":null,\"remote_keyboard_ready\":false,\"input_share_granted\":false,\"plugins\":[]}]],\"roster_plugins\":[],\"global_plugin_overrides\":[],\"device_plugin_overrides\":[],\"config\":{\"run_commands\":[],\"send_notifications_apps\":[],\"mmtelephony_enabled\":false,\"config_file\":\"\",\"log_file\":\"\"}}}}");
        GuiSnapshotResult parsed = HandfastBridge.ParseGuiSnapshotEnvelope(playerSnapUtf8);
        RemotePlayerTelemetry vlc = parsed.Snapshot!.TelemetryFor("p1")!.Players[0];
        AssertEqual("Track", vlc.LoopStatus, "Deserialized loop_status");
        AssertEqual(true, vlc.Shuffle, "Deserialized shuffle");

        var backend = new InMemoryDaemonBackend
        {
            SnapshotResult = RunningSnapshotWithPeers(("p1", "Phone", true, false)),
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);

        await ctrl.ExecutePluginActionAsync("p1", PluginActions.MprisSetPosition("VLC", 95_000), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("p1", PluginActions.MprisSetLoopStatus("VLC", "Playlist"), refreshAfter: false);
        await ctrl.ExecutePluginActionAsync("p1", PluginActions.MprisSetShuffle("VLC", false), refreshAfter: false);

        AssertEqual(3, backend.DispatchedActions.Count, "3 extended MPRIS actions dispatched");
        Assert(backend.DispatchedActions[0].ActionJson.Contains("\"position_ms\":95000", StringComparison.Ordinal), "position_ms dispatched");
        Assert(backend.DispatchedActions[1].ActionJson.Contains("\"loop_status\":\"Playlist\"", StringComparison.Ordinal), "loop_status dispatched");
        Assert(backend.DispatchedActions[2].ActionJson.Contains("\"shuffle\":false", StringComparison.Ordinal), "shuffle dispatched");
    }

    // -----------------------------------------------------------------------
    // 33. CancelActiveTransferAsync & Enriched TransferSummary Deserialization
    // -----------------------------------------------------------------------
    private static async Task TestCancelTransferAndEnrichedSummaryAsync()
    {
        byte[] snapUtf8 = Encoding.UTF8.GetBytes(
            "{\"ok\":true,\"data\":{\"daemon_state\":\"running\",\"error\":null,\"legacy_fallback\":false,\"snapshot\":{\"revision\":9,\"status\":{\"version\":\"0.3.0\",\"pid\":1,\"uptime_secs\":120,\"identity\":{\"device_id\":\"d1\",\"device_name\":\"Host\",\"device_type\":\"desktop\",\"fingerprint\":\"fp\",\"tcp_port\":1716},\"incoming_dir\":\"C:\\\\In\",\"connected\":[],\"paired\":[],\"pending_pairings\":[],\"transfers\":[{\"device_id\":\"p1\",\"transfer_id\":77,\"bytes\":1024,\"total\":4096,\"filename\":\"archive.tar.zst\",\"direction\":\"inbound\"}],\"truncated\":false},\"telemetry\":[],\"roster_plugins\":[],\"global_plugin_overrides\":[],\"device_plugin_overrides\":[],\"config\":{\"run_commands\":[],\"send_notifications_apps\":[],\"mmtelephony_enabled\":false,\"config_file\":\"\",\"log_file\":\"\"}}}}");
        GuiSnapshotResult parsed = HandfastBridge.ParseGuiSnapshotEnvelope(snapUtf8);
        TransferSummary tr = parsed.Snapshot!.Status.Transfers[0];
        AssertEqual(77UL, tr.TransferId, "TransferId deserialized");
        AssertEqual("archive.tar.zst", tr.Filename, "Filename deserialized");
        AssertEqual("inbound", tr.Direction, "Direction deserialized");

        var backend = new InMemoryDaemonBackend
        {
            SnapshotResult = parsed,
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);

        await ctrl.CancelActiveTransferAsync("p1", 77UL, "archive.tar.zst");
        AssertEqual(1, backend.CancelledTransfers.Count, "1 CancelTransferAsync call recorded");
        AssertEqual(("p1", 77UL), backend.CancelledTransfers[0], "Exact (device_id, transfer_id) cancelled");
    }

    // -----------------------------------------------------------------------
    // 34. Multi-File ShareFilesAsync Mid-Batch Cancellation
    // -----------------------------------------------------------------------
    private static async Task TestShareBatchMidStreamCancellationAsync()
    {
        var secondFileStarted = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var backend = new InMemoryDaemonBackend
        {
            SnapshotResult = RunningSnapshotWithPeers(("peer_cancel", "Phone", true, false)),
        };

        int callIndex = 0;
        backend.ShareFileHook = async (_, _, ct) =>
        {
            int idx = Interlocked.Increment(ref callIndex);
            if (idx == 1)
            {
                return 2048UL;
            }
            secondFileStarted.TrySetResult();
            await Task.Delay(5_000, ct);
            return 2048UL;
        };

        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);

        Task shareTask = ctrl.ShareFilesAsync("peer_cancel", [@"C:\Temp\f1.bin", @"C:\Temp\f2.bin", @"C:\Temp\f3.bin", @"C:\Temp\f4.bin"]);
        await secondFileStarted.Task;

        Assert(ctrl.CanCancelShareBatch, "CanCancelShareBatch is true while batch is active");
        ctrl.CancelRemainingShareBatch();
        await shareTask;

        AssertEqual(0, ctrl.ActiveOutboundShares, "ActiveOutboundShares returns cleanly to 0 after mid-batch cancellation");
        Assert(!ctrl.CanCancelShareBatch, "CanCancelShareBatch resets to false after batch ends");
        AssertEqual(2, backend.SharedFiles.Count, "Files 3 and 4 skipped completely after mid-batch cancel");
        AssertEqual(2, ctrl.TransferHistory.Count, "2 history entries recorded (1 sent, 1 cancelled)");
        Assert(ctrl.TransferHistory[0].Succeeded, "First file recorded as succeeded");
        Assert(!ctrl.TransferHistory[1].Succeeded, "Cancelled in-flight second file recorded as failed/cancelled");
        AssertEqual("Cancelled by user", ctrl.TransferHistory[1].ErrorMessage, "Cancellation reason recorded");
    }

    // -----------------------------------------------------------------------
    // 35. Phone Tail Normalization & SMS Contact Name Resolution
    // -----------------------------------------------------------------------
    private static void TestPhoneNormalizationAndContactResolution()
    {
        AssertEqual("5551234567", FormattingHelpers.NormalizePhoneTail("+1 (555) 123-4567"), "US E.164 normalizes to 10-digit tail");
        AssertEqual("5551234567", FormattingHelpers.NormalizePhoneTail("555.123.4567"), "Formatted 10-digit matches E.164");
        AssertEqual(string.Empty, FormattingHelpers.NormalizePhoneTail("12"), "Short <4-digit code does not false-match");

        List<ContactSummary> contacts =
        [
            new ContactSummary
            {
                Uid = "u1",
                FullName = "Alice Carter",
                Phones = ["+1 (555) 123-4567"],
                Emails = ["alice@example.org"],
            },
            new ContactSummary
            {
                Uid = "u2",
                FullName = "Omar Hassan",
                Phones = ["+20 100 987 6543"],
            },
        ];

        AssertEqual("Alice Carter", FormattingHelpers.ResolveContactDisplayName("15551234567", contacts), "Matches E.164 without plus");
        AssertEqual("Alice Carter (+15551234567)", FormattingHelpers.ResolveContactDisplayName("+15551234567", contacts, includeAddressWhenResolved: true), "Includes raw address when requested");
        AssertEqual("Alice Carter", FormattingHelpers.ResolveContactDisplayName("ALICE@example.org", contacts), "Case-insensitive email match");
        AssertEqual("Omar Hassan", FormattingHelpers.ResolveContactDisplayName("0100-987-6543", contacts), "Matches national trunk format against +20 E.164");
        AssertEqual("+15559990000", FormattingHelpers.ResolveContactDisplayName("+15559990000", contacts), "Unmatched number returns raw address");
        AssertEqual("Alice Carter, Omar Hassan", FormattingHelpers.ResolveConversationTitle(["555-123-4567", "+201009876543"], 88, contacts), "Group MMS resolves all matched participants");
        AssertEqual("Conversation #88", FormattingHelpers.ResolveConversationTitle([], 88, contacts), "Empty address list falls back to thread ID");
    }

    // -----------------------------------------------------------------------
    // 36. DiagnosticsReportBuilder Deterministic PII & Secret Scrubbing
    // -----------------------------------------------------------------------
    private static void TestDiagnosticsPiiScrubbing()
    {
        string raw =
            @"2026-12-20T07:55:02Z WARN handfast v0.3.0 peer=a1b2c3d4e5f60718293a4b5c6d7e8f90 "
            + @"uuid=550e8400-e29b-41d4-a716-446655440000 "
            + @"sha=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef "
            + @"fp=AA:BB:CC:DD:EE:FF:00:11:22:33 "
            + @"addr=192.168.1.42:1716 v6=[fe80::1ff:fe23:4567:890a]:1716 "
            + @"uri=sftp://kdeuser:MyTopSecret99@10.0.0.8:1739/storage "
            + @"sms=+1 (555) 867-5309 dir=C:\Users\alice_dev\AppData\Local\handfast\handfast.log";

        string scrubbed = DiagnosticsReportBuilder.ScrubSensitiveText(
            raw,
            @"C:\Users\alice_dev",
            ["MyTopSecret99"]);

        Assert(scrubbed.Contains("2026-12-20T07:55:02Z", StringComparison.Ordinal), "ISO timestamp preserved");
        Assert(scrubbed.Contains("v0.3.0", StringComparison.Ordinal), "Semantic version preserved");
        Assert(!scrubbed.Contains("a1b2c3d4e5f60718293a4b5c6d7e8f90", StringComparison.Ordinal), "32-hex device ID scrubbed");
        Assert(!scrubbed.Contains("550e8400-e29b-41d4-a716-446655440000", StringComparison.Ordinal), "UUID scrubbed");
        Assert(!scrubbed.Contains("0123456789abcdef0123456789abcdef", StringComparison.Ordinal), "64-hex SHA-256 scrubbed");
        Assert(!scrubbed.Contains("AA:BB:CC:DD:EE:FF:00:11:22:33", StringComparison.Ordinal), "Colon fingerprint scrubbed");
        Assert(!scrubbed.Contains("192.168.1.42", StringComparison.Ordinal), "IPv4 scrubbed");
        Assert(!scrubbed.Contains("10.0.0.8", StringComparison.Ordinal), "SFTP IPv4 scrubbed");
        Assert(!scrubbed.Contains("fe80::1ff:fe23:4567:890a", StringComparison.Ordinal), "IPv6 scrubbed");
        Assert(!scrubbed.Contains("MyTopSecret99", StringComparison.Ordinal), "SFTP password scrubbed");
        Assert(!scrubbed.Contains("867-5309", StringComparison.Ordinal), "Phone number scrubbed");
        Assert(!scrubbed.Contains("alice_dev", StringComparison.Ordinal), "Windows username path scrubbed");
        Assert(scrubbed.Contains("<USER_HOME>", StringComparison.Ordinal), "Replaced with <USER_HOME> placeholder");
    }

    // -----------------------------------------------------------------------
    // 37. BuildRedactedDiagnosticsAsync End-to-End Zero-PII Report
    // -----------------------------------------------------------------------
    private static async Task TestBuildRedactedDiagnosticsEndToEndAsync()
    {
        const string peerId = "feedfacecafebeef0123456789abcdef";
        var snap = RunningSnapshotWithPeers((peerId, "SecretPhone", true, true));
        snap.Snapshot!.Status.Identity.DeviceId = "deadbeefcafebabe0123456789abcdef";
        snap.Snapshot.Status.Identity.Fingerprint = "99887766554433221100ffeeddccbbaa99887766554433221100ffeeddccbbaa";
        snap.Snapshot.RosterPlugins =
        [
            new PluginSlotStatus
            {
                Name = "contacts",
                Enabled = true,
                Healthy = false,
                DesktopSupported = true,
                FailureReason = @"Failed to read C:\Users\secret_person\Contacts for 192.168.50.9",
            },
        ];

        var backend = new InMemoryDaemonBackend(@"C:\Users\secret_person\AppData\Local\handfast")
        {
            SnapshotResult = snap,
            DoctorResult = new DoctorReport
            {
                Healthy = false,
                StoreStats = new DoctorStoreStats { DeviceCount = 2, PairedCount = 1, FileBytes = 32_768, HasIdentity = true },
                Checks =
                [
                    new DoctorCheckItem { Name = "state_dir", Ok = true, Detail = @"ACL verified on C:\Users\secret_person\AppData\Local\handfast" },
                ],
            },
            LogTail = new LogTailSnapshot
            {
                FileSize = 512,
                Entries =
                [
                    new LogEntry { Level = "INFO", Raw = "12:00:00 INFO ignored info line 192.168.50.9" },
                    new LogEntry { Level = "ERROR", Raw = $"12:00:05 ERROR tls handshake failed for {peerId} at 192.168.50.9" },
                ],
            },
        };
        backend.SftpSecretsByDevice[peerId] = new SftpCredentials
        {
            Host = "192.168.50.9",
            Port = 1739,
            User = "sftp_secret_usr",
            Password = "UltraSecretPassword42!",
        };

        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);
        await ctrl.LoadSftpCredentialsAsync(peerId);

        string report = await ctrl.BuildRedactedDiagnosticsAsync();
        Assert(report.Contains("## Doctor Checks (`healthy=False`)", StringComparison.Ordinal), "Doctor section included");
        Assert(report.Contains("Faulted `contacts`", StringComparison.Ordinal), "Faulted plugin included");
        Assert(report.Contains("## Recent Warnings & Errors (1)", StringComparison.Ordinal), "Only WARN/ERROR log entries included");
        Assert(!report.Contains("secret_person", StringComparison.Ordinal), "User profile scrubbed everywhere");
        Assert(!report.Contains("192.168.50.9", StringComparison.Ordinal), "IPv4 scrubbed everywhere");
        Assert(!report.Contains(peerId, StringComparison.Ordinal), "Peer device ID scrubbed");
        Assert(!report.Contains("deadbeefcafebabe0123456789abcdef", StringComparison.Ordinal), "Host device ID scrubbed");
        Assert(!report.Contains("99887766554433221100ffeeddccbbaa", StringComparison.Ordinal), "Host fingerprint scrubbed");
        Assert(!report.Contains("UltraSecretPassword42!", StringComparison.Ordinal), "Cached SFTP password scrubbed");
        Assert(!report.Contains("sftp_secret_usr", StringComparison.Ordinal), "Cached SFTP user scrubbed");
    }

    // -----------------------------------------------------------------------
    // 38. RunDoctorAsync FFI Envelope Parsing & Offline Fallback
    // -----------------------------------------------------------------------
    private static async Task TestRunDoctorEnvelopeAndFallbackAsync()
    {
        byte[] doctorUtf8 = Encoding.UTF8.GetBytes(
            "{\"ok\":true,\"data\":{\"healthy\":true,\"version\":\"0.3.0\",\"platform\":\"windows\",\"daemon_running\":true,\"daemon_pid\":4242,\"daemon_uptime_secs\":900,\"autostart_installed\":true,\"firewall_ok\":false,\"store_stats\":{\"file_bytes\":131072,\"device_count\":4,\"paired_count\":2,\"plugin_override_count\":3,\"setting_count\":5,\"has_identity\":true,\"compacted\":false},\"checks\":[{\"name\":\"ipc\",\"status\":\"ok\",\"detail\":\"Pipe ready\"},{\"name\":\"fw\",\"status\":\"warn\",\"detail\":\"UDP 1716 blocked\"}]}}");
        DoctorReport doc = HandfastBridge.ParseDoctorReportEnvelope(doctorUtf8);
        Assert(doc.Healthy, "DoctorReport.Healthy parsed");
        AssertEqual("windows", doc.Platform, "DoctorReport.Platform parsed");
        AssertEqual(131072UL, doc.StoreStats!.FileBytes, "StoreStats.FileBytes parsed");
        AssertEqual(4UL, doc.StoreStats.DeviceCount, "StoreStats.DeviceCount parsed");
        AssertEqual(2UL, doc.StoreStats.PairedCount, "StoreStats.PairedCount parsed");
        AssertEqual(2, doc.Checks.Count, "2 doctor checks parsed");
        Assert(doc.Checks[0].IsHealthy, "status='ok' treated as healthy");
        AssertEqual("Pipe ready", doc.Checks[0].EffectiveDetail, "detail parsed");
        Assert(!doc.Checks[1].IsHealthy, "status='warn' treated as non-ok");

        var backend = new InMemoryDaemonBackend
        {
            DoctorException = new HandfastBridgeException("unknown op run_doctor"),
        };
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);
        await ctrl.InitializeAsync(cliMinimized: false);

        string fallbackReport = await ctrl.BuildRedactedDiagnosticsAsync();
        Assert(fallbackReport.Contains("# Handfast Redacted Diagnostics Report", StringComparison.Ordinal), "Report degrades gracefully when run_doctor is unsupported");
        Assert(!fallbackReport.Contains("## Doctor Checks", StringComparison.Ordinal), "Doctor section omitted cleanly on fallback");
    }

    // -----------------------------------------------------------------------
    // 39. Zero-XAML --minimized Deferred Window Lifecycle
    // -----------------------------------------------------------------------
    private static async Task TestMinimizedDeferredWindowLifecycleAsync()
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
    private static async Task TestMinimizedTrayOnlyQuitLifecycleAsync()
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

    // -----------------------------------------------------------------------
    // 41. Dropped / Pasted Text Payload Classification (URL vs Plain Text)
    // -----------------------------------------------------------------------
    private static void TestDroppedTextPayloadClassification()
    {
        AssertEqual(DroppedTextKind.Empty, FormattingHelpers.ClassifyDroppedTextPayload(null), "null -> Empty");
        AssertEqual(DroppedTextKind.Empty, FormattingHelpers.ClassifyDroppedTextPayload("   \r\n "), "whitespace -> Empty");
        AssertEqual(DroppedTextKind.Url, FormattingHelpers.ClassifyDroppedTextPayload("  https://github.com/mheci/handfast/pull/320 "), "https URL -> Url");
        AssertEqual(DroppedTextKind.Url, FormattingHelpers.ClassifyDroppedTextPayload("mailto:security@example.org"), "mailto -> Url");
        AssertEqual(DroppedTextKind.PlainText, FormattingHelpers.ClassifyDroppedTextPayload("file:///C:/Windows/System32/calc.exe"), "disallowed file:// scheme -> PlainText (not auto-opened as URL)");
        AssertEqual(DroppedTextKind.PlainText, FormattingHelpers.ClassifyDroppedTextPayload("Meeting notes from standup"), "normal text -> PlainText");
    }

    // -----------------------------------------------------------------------
    // 42. Zero-Allocation Regression on PluginActionPayload FFI Request Formatting
    // -----------------------------------------------------------------------
    private static void TestZeroAllocationPluginActionFormatting()
    {
        PluginActionPayload pos = PluginActions.MprisSetPosition("Spotify", 64_000);
        PluginActionPayload loop = PluginActions.MprisSetLoopStatus("Spotify", "Playlist");
        PluginActionPayload shuf = PluginActions.MprisSetShuffle("Spotify", true);
        PluginActionPayload click = PluginActions.RemoteClick(RemoteClickButton.Right);

        for (int w = 0; w < 50; w++)
        {
            _ = HandfastBridge.FormatPluginActionRequestUtf8(@"C:\HandfastBench", "peer_01", pos);
            _ = HandfastBridge.FormatPluginActionRequestUtf8(@"C:\HandfastBench", "peer_01", loop);
            _ = HandfastBridge.FormatPluginActionRequestUtf8(@"C:\HandfastBench", "peer_01", shuf);
            _ = HandfastBridge.FormatPluginActionRequestUtf8(@"C:\HandfastBench", "peer_01", click);
        }

        ForceCleanGc();
        long before = GC.GetAllocatedBytesForCurrentThread();
        int totalBytes = 0;
        for (int i = 0; i < 1_000; i++)
        {
            totalBytes += HandfastBridge.FormatPluginActionRequestUtf8(@"C:\HandfastBench", "peer_01", pos);
            totalBytes += HandfastBridge.FormatPluginActionRequestUtf8(@"C:\HandfastBench", "peer_01", loop);
            totalBytes += HandfastBridge.FormatPluginActionRequestUtf8(@"C:\HandfastBench", "peer_01", shuf);
            totalBytes += HandfastBridge.FormatPluginActionRequestUtf8(@"C:\HandfastBench", "peer_01", click);
        }
        long allocated = GC.GetAllocatedBytesForCurrentThread() - before;
        Assert(totalBytes > 400_000, "Formatted >400 KB of UTF-8 FFI requests");
        AssertEqual(0L, allocated, "4,000 PluginActionPayload UTF-8 FFI request serializations MUST allocate 0 bytes");
    }

    // Specialized test helper backends for Suites 10, 12, and 26
    private sealed class RollbackSimulatingBackend : IDaemonBackend
    {
        private readonly InMemoryDaemonBackend _inner = new();
        private bool _restarted;

        public RollbackSimulatingBackend()
        {
            _inner.SnapshotResult = MakeSnap("OLD-DAEMON", 500);
        }

        public bool FullResyncRequested { get; private set; }
        public string DataDir => _inner.DataDir;

        public void SimulateExternalRestartWithSameRevision() => _restarted = true;

        private static GuiSnapshotResult MakeSnap(string hostName, ulong uptime) =>
            new()
            {
                DaemonState = "running",
                Snapshot = new GuiSnapshot
                {
                    Revision = 7,
                    Status = new DaemonStatus
                    {
                        Version = "0.3.0",
                        UptimeSecs = uptime,
                        Identity = new IdentitySummary { DeviceName = hostName },
                    },
                },
            };

        public ValueTask<GuiSnapshotIfChangedResult> GetGuiSnapshotIfChangedAsync(ulong? sinceRevision, CancellationToken ct = default)
        {
            if (!_restarted)
            {
                GuiSnapshot snap = MakeSnap("OLD-DAEMON", 500).Snapshot!;
                return ValueTask.FromResult(new GuiSnapshotIfChangedResult
                {
                    DaemonState = "running",
                    Revision = 7,
                    UptimeSecs = 500,
                    Changed = sinceRevision != 7,
                    Snapshot = sinceRevision == 7 ? null : snap,
                });
            }

            if (sinceRevision == 7)
            {
                // External restart reset new PID to rev=7, uptime=2 (< 500!)
                return ValueTask.FromResult(new GuiSnapshotIfChangedResult
                {
                    DaemonState = "running",
                    Revision = 7,
                    UptimeSecs = 2,
                    Changed = false,
                    Snapshot = null,
                });
            }

            FullResyncRequested = sinceRevision is null;
            GuiSnapshot fresh = MakeSnap("NEW-DAEMON", 2).Snapshot!;
            return ValueTask.FromResult(new GuiSnapshotIfChangedResult
            {
                DaemonState = "running",
                Revision = 7,
                UptimeSecs = 2,
                Changed = true,
                Snapshot = fresh,
            });
        }

        public bool TrayStart(TraySnapshotDto snapshot) => _inner.TrayStart(snapshot);
        public void TrayUpdate(TraySnapshotDto snapshot) => _inner.TrayUpdate(snapshot);
        public List<TrayEventDto> TrayDrainEvents() => _inner.TrayDrainEvents();
        public Task<TrayWaitResult> TrayWaitEventsAsync(ulong timeoutMs = 30_000, CancellationToken ct = default) => _inner.TrayWaitEventsAsync(timeoutMs, ct);
        public void TrayShutdown() => _inner.TrayShutdown();
        public Task<GuiSnapshotResult> GetGuiSnapshotAsync(CancellationToken ct = default) => _inner.GetGuiSnapshotAsync(ct);
        public Task StartDaemonAsync(CancellationToken ct = default) => _inner.StartDaemonAsync(ct);
        public Task StopDaemonAsync(CancellationToken ct = default) => _inner.StopDaemonAsync(ct);
        public Task RestartDaemonAsync(CancellationToken ct = default) => _inner.RestartDaemonAsync(ct);
        public Task<string> PairRequestAsync(string deviceId, CancellationToken ct = default) => _inner.PairRequestAsync(deviceId, ct);
        public Task PairingDecisionAsync(string deviceId, bool accept, string fingerprint, CancellationToken ct = default) => _inner.PairingDecisionAsync(deviceId, accept, fingerprint, ct);
        public Task UnpairAsync(string deviceId, CancellationToken ct = default) => _inner.UnpairAsync(deviceId, ct);
        public Task PluginActionAsync(string deviceId, PluginActionPayload action, CancellationToken ct = default) => _inner.PluginActionAsync(deviceId, action, ct);
        public void SendRealtimePointer(string deviceId, RealtimePointerKind kind, int dx, int dy) => _inner.SendRealtimePointer(deviceId, kind, dx, dy);
        public Task<ulong> ShareFileAsync(string deviceId, string path, CancellationToken ct = default) => _inner.ShareFileAsync(deviceId, path, ct);
        public Task CancelTransferAsync(string deviceId, ulong transferId, CancellationToken ct = default) => _inner.CancelTransferAsync(deviceId, transferId, ct);
        public Task SetGlobalPluginEnabledAsync(string plugin, bool? enabled, CancellationToken ct = default) => _inner.SetGlobalPluginEnabledAsync(plugin, enabled, ct);
        public Task SetDevicePluginEnabledAsync(string deviceId, string plugin, bool? enabled, CancellationToken ct = default) => _inner.SetDevicePluginEnabledAsync(deviceId, plugin, enabled, ct);
        public Task<bool> SaveConfigAsync(SaveConfigRequest config, CancellationToken ct = default) => _inner.SaveConfigAsync(config, ct);
        public Task<SftpCredentials?> GetSftpCredentialsAsync(string deviceId, CancellationToken ct = default) => _inner.GetSftpCredentialsAsync(deviceId, ct);
        public Task<GuiPrefs> LoadGuiPrefsAsync(CancellationToken ct = default) => _inner.LoadGuiPrefsAsync(ct);
        public Task SaveGuiPrefsAsync(GuiPrefs prefs, CancellationToken ct = default) => _inner.SaveGuiPrefsAsync(prefs, ct);
        public Task<LogTailSnapshot> ReadLogTailAsync(ulong maxBytes = 65536, int maxLines = 400, CancellationToken ct = default) => _inner.ReadLogTailAsync(maxBytes, maxLines, ct);
        public Task<ServiceStatusInfo> QueryServiceAsync(CancellationToken ct = default) => _inner.QueryServiceAsync(ct);
        public Task<List<string>> InstallServiceAsync(CancellationToken ct = default) => _inner.InstallServiceAsync(ct);
        public Task UninstallServiceAsync(CancellationToken ct = default) => _inner.UninstallServiceAsync(ct);
        public Task<UpdateCheckInfo> CheckUpdatesAsync(CancellationToken ct = default) => _inner.CheckUpdatesAsync(ct);
        public Task<UpdateApplyInfo> ApplyUpdateAsync(CancellationToken ct = default) => _inner.ApplyUpdateAsync(ct);
        public Task<DoctorReport> RunDoctorAsync(CancellationToken ct = default) => _inner.RunDoctorAsync(ct);
    }

    private sealed class UptimeSteppingBackend : IDaemonBackend
    {
        private readonly InMemoryDaemonBackend _inner = new();

        public UptimeSteppingBackend(ulong initialUptime)
        {
            CurrentUptime = initialUptime;
        }

        public ulong CurrentUptime { get; set; }
        public string DataDir => _inner.DataDir;

        public ValueTask<GuiSnapshotIfChangedResult> GetGuiSnapshotIfChangedAsync(ulong? sinceRevision, CancellationToken ct = default)
        {
            if (sinceRevision == 11UL)
            {
                return ValueTask.FromResult(new GuiSnapshotIfChangedResult
                {
                    DaemonState = "running",
                    Revision = 11UL,
                    UptimeSecs = CurrentUptime,
                    Changed = false,
                });
            }
            return ValueTask.FromResult(new GuiSnapshotIfChangedResult
            {
                DaemonState = "running",
                Revision = 11UL,
                UptimeSecs = CurrentUptime,
                Changed = true,
                Snapshot = new GuiSnapshot
                {
                    Revision = 11UL,
                    Status = new DaemonStatus { Version = "0.3.0", UptimeSecs = CurrentUptime },
                },
            });
        }

        public bool TrayStart(TraySnapshotDto snapshot) => _inner.TrayStart(snapshot);
        public void TrayUpdate(TraySnapshotDto snapshot) => _inner.TrayUpdate(snapshot);
        public List<TrayEventDto> TrayDrainEvents() => _inner.TrayDrainEvents();
        public Task<TrayWaitResult> TrayWaitEventsAsync(ulong timeoutMs = 30_000, CancellationToken ct = default) => _inner.TrayWaitEventsAsync(timeoutMs, ct);
        public void TrayShutdown() => _inner.TrayShutdown();
        public Task<GuiSnapshotResult> GetGuiSnapshotAsync(CancellationToken ct = default) => _inner.GetGuiSnapshotAsync(ct);
        public Task StartDaemonAsync(CancellationToken ct = default) => _inner.StartDaemonAsync(ct);
        public Task StopDaemonAsync(CancellationToken ct = default) => _inner.StopDaemonAsync(ct);
        public Task RestartDaemonAsync(CancellationToken ct = default) => _inner.RestartDaemonAsync(ct);
        public Task<string> PairRequestAsync(string deviceId, CancellationToken ct = default) => _inner.PairRequestAsync(deviceId, ct);
        public Task PairingDecisionAsync(string deviceId, bool accept, string fingerprint, CancellationToken ct = default) => _inner.PairingDecisionAsync(deviceId, accept, fingerprint, ct);
        public Task UnpairAsync(string deviceId, CancellationToken ct = default) => _inner.UnpairAsync(deviceId, ct);
        public Task PluginActionAsync(string deviceId, PluginActionPayload action, CancellationToken ct = default) => _inner.PluginActionAsync(deviceId, action, ct);
        public void SendRealtimePointer(string deviceId, RealtimePointerKind kind, int dx, int dy) => _inner.SendRealtimePointer(deviceId, kind, dx, dy);
        public Task<ulong> ShareFileAsync(string deviceId, string path, CancellationToken ct = default) => _inner.ShareFileAsync(deviceId, path, ct);
        public Task CancelTransferAsync(string deviceId, ulong transferId, CancellationToken ct = default) => _inner.CancelTransferAsync(deviceId, transferId, ct);
        public Task SetGlobalPluginEnabledAsync(string plugin, bool? enabled, CancellationToken ct = default) => _inner.SetGlobalPluginEnabledAsync(plugin, enabled, ct);
        public Task SetDevicePluginEnabledAsync(string deviceId, string plugin, bool? enabled, CancellationToken ct = default) => _inner.SetDevicePluginEnabledAsync(deviceId, plugin, enabled, ct);
        public Task<bool> SaveConfigAsync(SaveConfigRequest config, CancellationToken ct = default) => _inner.SaveConfigAsync(config, ct);
        public Task<SftpCredentials?> GetSftpCredentialsAsync(string deviceId, CancellationToken ct = default) => _inner.GetSftpCredentialsAsync(deviceId, ct);
        public Task<GuiPrefs> LoadGuiPrefsAsync(CancellationToken ct = default) => _inner.LoadGuiPrefsAsync(ct);
        public Task SaveGuiPrefsAsync(GuiPrefs prefs, CancellationToken ct = default) => _inner.SaveGuiPrefsAsync(prefs, ct);
        public Task<LogTailSnapshot> ReadLogTailAsync(ulong maxBytes = 65536, int maxLines = 400, CancellationToken ct = default) => _inner.ReadLogTailAsync(maxBytes, maxLines, ct);
        public Task<ServiceStatusInfo> QueryServiceAsync(CancellationToken ct = default) => _inner.QueryServiceAsync(ct);
        public Task<List<string>> InstallServiceAsync(CancellationToken ct = default) => _inner.InstallServiceAsync(ct);
        public Task UninstallServiceAsync(CancellationToken ct = default) => _inner.UninstallServiceAsync(ct);
        public Task<UpdateCheckInfo> CheckUpdatesAsync(CancellationToken ct = default) => _inner.CheckUpdatesAsync(ct);
        public Task<UpdateApplyInfo> ApplyUpdateAsync(CancellationToken ct = default) => _inner.ApplyUpdateAsync(ct);
        public Task<DoctorReport> RunDoctorAsync(CancellationToken ct = default) => _inner.RunDoctorAsync(ct);
    }

    private sealed class CountingLogBackend : IDaemonBackend
    {
        private readonly InMemoryDaemonBackend _inner = new()
        {
            LogTail = new LogTailSnapshot
            {
                FileSize = 1024,
                Entries = [new LogEntry { Level = "INFO", Raw = "12:00:00 INFO boot ok" }],
            },
        };

        public int LogReads { get; private set; }
        public string DataDir => _inner.DataDir;

        public Task<LogTailSnapshot> ReadLogTailAsync(ulong maxBytes = 65536, int maxLines = 400, CancellationToken ct = default)
        {
            LogReads++;
            return _inner.ReadLogTailAsync(maxBytes, maxLines, ct);
        }

        public bool TrayStart(TraySnapshotDto snapshot) => _inner.TrayStart(snapshot);
        public void TrayUpdate(TraySnapshotDto snapshot) => _inner.TrayUpdate(snapshot);
        public List<TrayEventDto> TrayDrainEvents() => _inner.TrayDrainEvents();
        public Task<TrayWaitResult> TrayWaitEventsAsync(ulong timeoutMs = 30_000, CancellationToken ct = default) => _inner.TrayWaitEventsAsync(timeoutMs, ct);
        public void TrayShutdown() => _inner.TrayShutdown();
        public Task<GuiSnapshotResult> GetGuiSnapshotAsync(CancellationToken ct = default) => _inner.GetGuiSnapshotAsync(ct);
        public ValueTask<GuiSnapshotIfChangedResult> GetGuiSnapshotIfChangedAsync(ulong? sinceRevision, CancellationToken ct = default) => _inner.GetGuiSnapshotIfChangedAsync(sinceRevision, ct);
        public Task StartDaemonAsync(CancellationToken ct = default) => _inner.StartDaemonAsync(ct);
        public Task StopDaemonAsync(CancellationToken ct = default) => _inner.StopDaemonAsync(ct);
        public Task RestartDaemonAsync(CancellationToken ct = default) => _inner.RestartDaemonAsync(ct);
        public Task<string> PairRequestAsync(string deviceId, CancellationToken ct = default) => _inner.PairRequestAsync(deviceId, ct);
        public Task PairingDecisionAsync(string deviceId, bool accept, string fingerprint, CancellationToken ct = default) => _inner.PairingDecisionAsync(deviceId, accept, fingerprint, ct);
        public Task UnpairAsync(string deviceId, CancellationToken ct = default) => _inner.UnpairAsync(deviceId, ct);
        public Task PluginActionAsync(string deviceId, PluginActionPayload action, CancellationToken ct = default) => _inner.PluginActionAsync(deviceId, action, ct);
        public void SendRealtimePointer(string deviceId, RealtimePointerKind kind, int dx, int dy) => _inner.SendRealtimePointer(deviceId, kind, dx, dy);
        public Task<ulong> ShareFileAsync(string deviceId, string path, CancellationToken ct = default) => _inner.ShareFileAsync(deviceId, path, ct);
        public Task CancelTransferAsync(string deviceId, ulong transferId, CancellationToken ct = default) => _inner.CancelTransferAsync(deviceId, transferId, ct);
        public Task SetGlobalPluginEnabledAsync(string plugin, bool? enabled, CancellationToken ct = default) => _inner.SetGlobalPluginEnabledAsync(plugin, enabled, ct);
        public Task SetDevicePluginEnabledAsync(string deviceId, string plugin, bool? enabled, CancellationToken ct = default) => _inner.SetDevicePluginEnabledAsync(deviceId, plugin, enabled, ct);
        public Task<bool> SaveConfigAsync(SaveConfigRequest config, CancellationToken ct = default) => _inner.SaveConfigAsync(config, ct);
        public Task<SftpCredentials?> GetSftpCredentialsAsync(string deviceId, CancellationToken ct = default) => _inner.GetSftpCredentialsAsync(deviceId, ct);
        public Task<GuiPrefs> LoadGuiPrefsAsync(CancellationToken ct = default) => _inner.LoadGuiPrefsAsync(ct);
        public Task SaveGuiPrefsAsync(GuiPrefs prefs, CancellationToken ct = default) => _inner.SaveGuiPrefsAsync(prefs, ct);
        public Task<ServiceStatusInfo> QueryServiceAsync(CancellationToken ct = default) => _inner.QueryServiceAsync(ct);
        public Task<List<string>> InstallServiceAsync(CancellationToken ct = default) => _inner.InstallServiceAsync(ct);
        public Task UninstallServiceAsync(CancellationToken ct = default) => _inner.UninstallServiceAsync(ct);
        public Task<UpdateCheckInfo> CheckUpdatesAsync(CancellationToken ct = default) => _inner.CheckUpdatesAsync(ct);
        public Task<UpdateApplyInfo> ApplyUpdateAsync(CancellationToken ct = default) => _inner.ApplyUpdateAsync(ct);
        public Task<DoctorReport> RunDoctorAsync(CancellationToken ct = default) => _inner.RunDoctorAsync(ct);
    }

    // -----------------------------------------------------------------------
    // Helpers
    // -----------------------------------------------------------------------
    private static IDisposable CreateController(
        IDaemonBackend backend,
        ImmediateUiDispatcher dispatcher,
        out AppController controller)
    {
        var ctrl = new AppController(backend, dispatcher);
        controller = ctrl;
        return new ActionDisposable(() => ctrl.ShutdownOnWindowClosed());
    }

    private static GuiSnapshotResult RunningSnapshotWithPeers(
        params (string Id, string Name, bool Connected, bool sftpRunning)[] peers)
    {
        var paired = new List<PairedDevice>(peers.Length);
        var telemetry = new List<Pair<string, DeviceTelemetry>>(peers.Length);

        foreach ((string id, string name, bool connected, bool sftpRunning) in peers)
        {
            paired.Add(new PairedDevice
            {
                DeviceId = id,
                DeviceName = name,
                DeviceType = "phone",
                Connected = connected,
            });
            if (connected)
            {
                telemetry.Add(new Pair<string, DeviceTelemetry>(
                    id,
                    new DeviceTelemetry
                    {
                        Sftp = new SftpTelemetry { Running = sftpRunning },
                    }));
            }
        }

        return new GuiSnapshotResult
        {
            DaemonState = "running",
            Snapshot = new GuiSnapshot
            {
                Status = new DaemonStatus { Version = "0.3.0", Paired = paired },
                Telemetry = telemetry,
            },
        };
    }

    private sealed class ActionDisposable(Action onDispose) : IDisposable
    {
        public void Dispose() => onDispose();
    }

    // -----------------------------------------------------------------------
    // Repeatable Release x64 Baseline & Post-Optimization Benchmark Suite (--bench)
    // -----------------------------------------------------------------------
    private static async Task RunBenchmarksAsync()
    {
        Console.WriteLine();
        Console.WriteLine("=== Handfast WinUI 3 Release x64 Performance Benchmark (--bench) ===");

        GuiSnapshotResult richResult = BuildFull31PluginBenchmarkSnapshot();
        byte[] richEnvelopeUtf8 = BuildBridgeOkEnvelopeUtf8(richResult);
        byte[] unchangedEnvelopeUtf8 = Encoding.UTF8.GetBytes(
            "{\"ok\":true,\"data\":{\"daemon_state\":\"running\",\"error\":null,\"revision\":42,\"uptime_secs\":7201,\"changed\":false,\"snapshot\":null,\"legacy_fallback\":false}}");
        byte[] emptyTrayWaitEnvelopeUtf8 = Encoding.UTF8.GetBytes(
            "{\"ok\":true,\"data\":{\"events\":[],\"shutdown\":false}}");
        GuiSnapshot richSnap = richResult.Snapshot!;
        const string activePeerId = "peer_bench_0000000000000000000001";

        Console.WriteLine(
            $"Payload fixtures: full={richEnvelopeUtf8.Length:N0} UTF-8 B ({richSnap.RosterPlugins.Count} plugins, 2 peers, full telemetry) | " +
            $"unchanged={unchangedEnvelopeUtf8.Length:N0} UTF-8 B.");

        // 1A. 5,000 full 32 KB GuiSnapshot JSON deserializations (SourceGen BridgeJsonContext + zero-copy ReadOnlySpan<byte>)
        {
            const int iterations = 5_000;
            for (int w = 0; w < 200; w++)
            {
                _ = HandfastBridge.ParseGuiSnapshotEnvelope(richEnvelopeUtf8);
            }

            ForceCleanGc();
            long allocBefore = GC.GetAllocatedBytesForCurrentThread();
            var sw = Stopwatch.StartNew();
            int sink = 0;
            for (int i = 0; i < iterations; i++)
            {
                GuiSnapshotResult parsed = HandfastBridge.ParseGuiSnapshotEnvelope(richEnvelopeUtf8);
                sink += parsed.Snapshot?.RosterPlugins.Count ?? 0;
            }
            sw.Stop();
            long allocDelta = GC.GetAllocatedBytesForCurrentThread() - allocBefore;
            double usPerOp = (sw.Elapsed.TotalMilliseconds * 1000.0) / iterations;
            double opsPerSec = iterations / sw.Elapsed.TotalSeconds;
            long bytesPerOp = allocDelta / iterations;

            Console.WriteLine(
                $"[BENCH 1A] Full 32KB GuiSnapshot SourceGen span deserialize ({iterations:N0}x): {usPerOp:F2} us/op | {opsPerSec:N0} ops/s | {bytesPerOp:N0} B/op | total={sw.Elapsed.TotalMilliseconds:F1} ms, alloc={allocDelta / (1024.0 * 1024.0):F2} MiB (sink={sink})");
        }

        // 1B. 50,000 conditional GuiSnapshotIfChanged (changed=false) span deserializations
        {
            const int iterations = 50_000;
            for (int w = 0; w < 1_000; w++)
            {
                _ = HandfastBridge.ParseGuiSnapshotIfChangedEnvelope(unchangedEnvelopeUtf8);
            }

            ForceCleanGc();
            long allocBefore = GC.GetAllocatedBytesForCurrentThread();
            var sw = Stopwatch.StartNew();
            ulong sink = 0;
            for (int i = 0; i < iterations; i++)
            {
                GuiSnapshotIfChangedResult parsed = HandfastBridge.ParseGuiSnapshotIfChangedEnvelope(unchangedEnvelopeUtf8);
                sink += parsed.UptimeSecs;
            }
            sw.Stop();
            long allocDelta = GC.GetAllocatedBytesForCurrentThread() - allocBefore;
            double nsPerOp = (sw.Elapsed.TotalMilliseconds * 1_000_000.0) / iterations;
            double opsPerSec = iterations / sw.Elapsed.TotalSeconds;
            long bytesPerOp = allocDelta / iterations;

            Console.WriteLine(
                $"[BENCH 1B] GuiSnapshotIfChanged(unchanged) SourceGen span deserialize ({iterations:N0}x): {nsPerOp:F1} ns/op ({nsPerOp / 1000.0:F3} us/op) | {opsPerSec:N0} ops/s | {bytesPerOp:N0} B/op | total={sw.Elapsed.TotalMilliseconds:F2} ms, alloc={allocDelta / 1024.0:F1} KiB (sink={sink})");
        }

        // 2A. 10,000 AppController.ResolvePluginRows calls across 31 plugins (memoized hot path)
        {
            const int iterations = 10_000;
            for (int w = 0; w < 500; w++)
            {
                _ = AppController.ResolvePluginRows(richSnap, (w & 1) == 0 ? null : activePeerId);
            }

            ForceCleanGc();
            long allocBefore = GC.GetAllocatedBytesForCurrentThread();
            var sw = Stopwatch.StartNew();
            int sink = 0;
            for (int i = 0; i < iterations; i++)
            {
                string? scope = (i & 1) == 0 ? null : activePeerId;
                IReadOnlyList<ResolvedPluginRow> rows = AppController.ResolvePluginRows(richSnap, scope);
                sink += rows.Count;
            }
            sw.Stop();
            long allocDelta = GC.GetAllocatedBytesForCurrentThread() - allocBefore;
            double nsPerOp = (sw.Elapsed.TotalMilliseconds * 1_000_000.0) / iterations;
            double opsPerSec = iterations / sw.Elapsed.TotalSeconds;
            long bytesPerOp = allocDelta / iterations;

            Console.WriteLine(
                $"[BENCH 2A] AppController.ResolvePluginRows 31-plugin memoized ({iterations:N0}x): {nsPerOp:F2} ns/op ({nsPerOp / 1000.0:F4} us/op) | {opsPerSec:N0} ops/s | {bytesPerOp:N0} B/op | total={sw.Elapsed.TotalMilliseconds:F3} ms, alloc={allocDelta} B (sink={sink})");
        }

        // 2B. 10,000 AppController.ComputePluginRowsUncached calls across 31 plugins (cold zero-LINQ path)
        {
            const int iterations = 10_000;
            for (int w = 0; w < 500; w++)
            {
                _ = AppController.ComputePluginRowsUncached(richSnap, (w & 1) == 0 ? null : activePeerId);
            }

            ForceCleanGc();
            long allocBefore = GC.GetAllocatedBytesForCurrentThread();
            var sw = Stopwatch.StartNew();
            int sink = 0;
            for (int i = 0; i < iterations; i++)
            {
                string? scope = (i & 1) == 0 ? null : activePeerId;
                IReadOnlyList<ResolvedPluginRow> rows = AppController.ComputePluginRowsUncached(richSnap, scope);
                sink += rows.Count;
            }
            sw.Stop();
            long allocDelta = GC.GetAllocatedBytesForCurrentThread() - allocBefore;
            double usPerOp = (sw.Elapsed.TotalMilliseconds * 1000.0) / iterations;
            double opsPerSec = iterations / sw.Elapsed.TotalSeconds;
            long bytesPerOp = allocDelta / iterations;

            Console.WriteLine(
                $"[BENCH 2B] AppController.ComputePluginRowsUncached 31-plugin cold ({iterations:N0}x): {usPerOp:F3} us/op | {opsPerSec:N0} ops/s | {bytesPerOp:N0} B/op | total={sw.Elapsed.TotalMilliseconds:F2} ms, alloc={allocDelta / (1024.0 * 1024.0):F2} MiB (sink={sink})");
        }

        // 3. 50,000 TouchpadAccumulator pointer delta updates
        {
            const int iterations = 50_000;
            var pad = new TouchpadAccumulator();
            pad.BeginGesture();
            for (int w = 0; w < 1_000; w++)
            {
                _ = pad.AccumulateMove(0.45, -0.35, 1.5);
            }

            ForceCleanGc();
            long allocBefore = GC.GetAllocatedBytesForCurrentThread();
            var sw = Stopwatch.StartNew();
            int emitted = 0;
            for (int i = 0; i < iterations; i++)
            {
                double dx = ((i & 7) - 3) * 0.37;
                double dy = (((i >> 2) & 7) - 3) * 0.41;
                if (pad.AccumulateMove(dx, dy, 1.5) is (int mx, int my))
                {
                    emitted += mx ^ my;
                }
            }
            sw.Stop();
            pad.EndGesture();
            long allocDelta = GC.GetAllocatedBytesForCurrentThread() - allocBefore;
            double nsPerOp = (sw.Elapsed.TotalMilliseconds * 1_000_000.0) / iterations;
            double mopsPerSec = (iterations / sw.Elapsed.TotalSeconds) / 1_000_000.0;
            long bytesPerOp = allocDelta / iterations;

            Console.WriteLine(
                $"[BENCH 3]  TouchpadAccumulator.AccumulateMove ({iterations:N0}x): {nsPerOp:F2} ns/op | {mopsPerSec:F2} Mops/s | {bytesPerOp:N0} B/op | total={sw.Elapsed.TotalMilliseconds:F3} ms, alloc={allocDelta} B (sink={emitted})");
        }

        // 4A. 1,000 simulated AppController VISIBLE idle seconds (1,000s = ~16.7 min):
        //     - WindowVisible=true, Overview workspace
        //     - Poll timer fires 1x/sec using GuiSnapshotIfChanged (since_revision=42 -> changed=false)
        //     - Toast timer is STOPPED (0 ticks)
        //     - Event-driven tray Condvar wait wakes on its 30s timeout (1 wakeup every 30s = 33 wakeups / 1,000s)
        {
            const int idleSeconds = 1_000;

            var benchBackend = new BridgeSimulatingDaemonBackend(
                richEnvelopeUtf8,
                unchangedEnvelopeUtf8,
                emptyTrayWaitEnvelopeUtf8);
            var dispatcher = new ImmediateUiDispatcher();
            using var guard = CreateController(benchBackend, dispatcher, out AppController ctrl);

            int stateBroadcasts = 0;
            int uptimeBroadcasts = 0;
            ctrl.StateChanged += () => stateBroadcasts++;
            ctrl.UptimeChanged += () => uptimeBroadcasts++;

            await ctrl.InitializeAsync(cliMinimized: false);

            ManualUiTimer pollTimer = dispatcher.Timers[0];
            ManualUiTimer toastTimer = dispatcher.Timers[1];
            Assert(!toastTimer.IsRunning, "Benchmark invariant: toastTimer must be stopped at idle");

            for (int w = 0; w < 20; w++)
            {
                pollTimer.FireTick();
            }

            benchBackend.ResetCounters();
            stateBroadcasts = 0;
            uptimeBroadcasts = 0;

            ForceCleanGc();
            long allocBefore = GC.GetAllocatedBytesForCurrentThread();
            var sw = Stopwatch.StartNew();

            double pollAccumMs = 0;
            for (int sec = 1; sec <= idleSeconds; sec++)
            {
                benchBackend.AdvanceUptimeOnly();
                pollAccumMs += 1000.0;
                double intervalMs = Math.Max(250.0, pollTimer.Interval.TotalMilliseconds);
                while (pollAccumMs >= intervalMs)
                {
                    pollAccumMs -= intervalMs;
                    pollTimer.FireTick();
                    intervalMs = Math.Max(250.0, pollTimer.Interval.TotalMilliseconds);
                }
                for (int f = 0; f < 6; f++)
                {
                    toastTimer.FireTick();
                }
                if (sec % 30 == 0)
                {
                    benchBackend.Simulate30sTrayCondvarKeepalive();
                }
            }

            sw.Stop();
            long allocDelta = GC.GetAllocatedBytesForCurrentThread() - allocBefore;

            Console.WriteLine(
                $"[BENCH 4A] AppController VISIBLE idle steady-state ({idleSeconds:N0}s, adaptive {pollTimer.Interval.TotalMilliseconds:F0}ms): " +
                $"FFI calls={benchBackend.TotalFfiCalls:N0} (snapshots={benchBackend.SnapshotFfiCalls:N0}, tray_waits={benchBackend.TrayWaitFfiCalls:N0}, tray_updates={benchBackend.TrayUpdateFfiCalls:N0}, log_tails={benchBackend.LogTailFfiCalls:N0}) | " +
                $"UI StateChanged={stateBroadcasts:N0}, UptimeChanged={uptimeBroadcasts:N0} | total={sw.Elapsed.TotalMilliseconds:F2} ms | alloc={allocDelta:N0} B ({allocDelta / 1024.0:F1} KiB, {allocDelta / idleSeconds:N0} B/idle-sec)");
        }

        // 4B. 1,000 simulated AppController HIDDEN-IN-TRAY idle seconds (adaptive 3s -> 10s -> 15s hidden poll cadence):
        {
            const int idleSeconds = 1_000;

            var benchBackend = new BridgeSimulatingDaemonBackend(
                richEnvelopeUtf8,
                unchangedEnvelopeUtf8,
                emptyTrayWaitEnvelopeUtf8);
            var dispatcher = new ImmediateUiDispatcher();
            using var guard = CreateController(benchBackend, dispatcher, out AppController ctrl);

            int stateBroadcasts = 0;
            int uptimeBroadcasts = 0;
            ctrl.StateChanged += () => stateBroadcasts++;
            ctrl.UptimeChanged += () => uptimeBroadcasts++;

            await ctrl.InitializeAsync(cliMinimized: true);
            ManualUiTimer pollTimer = dispatcher.Timers[0];

            for (int w = 0; w < 10; w++)
            {
                pollTimer.FireTick();
            }

            benchBackend.ResetCounters();
            stateBroadcasts = 0;
            uptimeBroadcasts = 0;

            ForceCleanGc();
            long allocBefore = GC.GetAllocatedBytesForCurrentThread();
            var sw = Stopwatch.StartNew();

            double pollAccumMs = 0;
            for (int sec = 1; sec <= idleSeconds; sec++)
            {
                benchBackend.AdvanceUptimeOnly();
                pollAccumMs += 1000.0;
                double intervalMs = Math.Max(500.0, pollTimer.Interval.TotalMilliseconds);
                while (pollAccumMs >= intervalMs)
                {
                    pollAccumMs -= intervalMs;
                    pollTimer.FireTick();
                    intervalMs = Math.Max(500.0, pollTimer.Interval.TotalMilliseconds);
                }
                if (sec % 30 == 0)
                {
                    benchBackend.Simulate30sTrayCondvarKeepalive();
                }
            }

            sw.Stop();
            long allocDelta = GC.GetAllocatedBytesForCurrentThread() - allocBefore;

            Console.WriteLine(
                $"[BENCH 4B] AppController HIDDEN-TRAY idle steady-state ({idleSeconds:N0}s, adaptive {pollTimer.Interval.TotalMilliseconds:F0}ms): " +
                $"FFI calls={benchBackend.TotalFfiCalls:N0} (snapshots={benchBackend.SnapshotFfiCalls:N0}, tray_waits={benchBackend.TrayWaitFfiCalls:N0}, tray_updates={benchBackend.TrayUpdateFfiCalls:N0}, log_tails={benchBackend.LogTailFfiCalls:N0}) | " +
                $"UI StateChanged={stateBroadcasts:N0}, UptimeChanged={uptimeBroadcasts:N0} | total={sw.Elapsed.TotalMilliseconds:F2} ms | alloc={allocDelta:N0} B ({allocDelta / 1024.0:F1} KiB, {allocDelta / idleSeconds:N0} B/idle-sec)");
        }
    }

    private static void ForceCleanGc()
    {
        GC.Collect();
        GC.WaitForPendingFinalizers();
        GC.Collect();
    }

    private static byte[] BuildBridgeOkEnvelopeUtf8(GuiSnapshotResult result) =>
        HandfastBridge.SerializeGuiSnapshotEnvelopeUtf8(result);

    private static GuiSnapshotResult BuildFull31PluginBenchmarkSnapshot()
    {
        string[] all31Slugs =
        [
            "battery", "bigscreen", "clipboard", "connectivity_report", "contacts",
            "findmyphone", "findthisdevice", "lockdevice", "mmtelephony", "mousepad",
            "mpriscontrol", "mprisremote", "notifications", "pausemusic", "photo",
            "ping", "presenter", "remotecontrol", "remotecommands", "remotekeyboard",
            "remotesystemvolume", "runcommand", "screensaver_inhibit", "sendnotifications", "sftp",
            "share", "shareinputdevices", "shareinputdevicesremote", "sms", "systemvolume",
            "telephony",
        ];

        var roster = new List<PluginSlotStatus>(all31Slugs.Length);
        foreach (string slug in all31Slugs)
        {
            roster.Add(new PluginSlotStatus
            {
                Name = slug,
                Summary = $"KDE Connect {slug} protocol feature handler and desktop integration adapter",
                Enabled = slug is not ("mmtelephony" or "runcommand"),
                Healthy = true,
                DesktopSupported = slug != "mmtelephony",
                Requirement = slug switch
                {
                    "share" => "files",
                    "clipboard" => "clipboard",
                    "mmtelephony" => "telephony",
                    "contacts" => "contacts",
                    _ => "none",
                },
                Incoming = [$"kdeconnect.{slug}", $"kdeconnect.{slug}.request"],
                Outgoing = [$"kdeconnect.{slug}", $"kdeconnect.{slug}.request"],
            });
        }

        const string peer1 = "peer_bench_0000000000000000000001";
        const string peer2 = "peer_bench_0000000000000000000002";

        var notifs = new List<NotificationTelemetry>(5);
        for (int i = 0; i < 5; i++)
        {
            notifs.Add(new NotificationTelemetry
            {
                Id = $"notif-{i}",
                AppName = "Messages",
                Title = $"Contact {i}",
                Text = "Benchmark mirrored phone notification payload body for JSON deserialization measurement.",
                Dismissable = true,
                ReplyId = $"reply-{i}",
                Actions = ["Mark Read", "Archive"],
            });
        }

        var convs = new List<SmsConversationSummary>(5);
        var msgs = new List<SmsMessageItem>(20);
        for (int c = 0; c < 5; c++)
        {
            long tid = 100 + c;
            convs.Add(new SmsConversationSummary
            {
                ThreadId = tid,
                Addresses = [$"+1555010{c}"],
                LastMessageId = tid * 10,
                Snippet = "Latest cached SMS conversation snippet text",
                TimestampMs = 1_760_000_000_000 + c * 1000,
                Unread = c % 2,
            });
            for (int m = 0; m < 4; m++)
            {
                msgs.Add(new SmsMessageItem
                {
                    Id = tid * 10 + m,
                    ThreadId = tid,
                    Address = $"+1555010{c}",
                    Addresses = [$"+1555010{c}"],
                    Body = "Sample SMS message body stored inside compact session telemetry.",
                    DateMs = 1_760_000_000_000 + m * 500,
                    Sent = (m & 1) == 0,
                });
            }
        }

        var contacts = new List<ContactSummary>(10);
        for (int k = 0; k < 10; k++)
        {
            contacts.Add(new ContactSummary
            {
                Uid = $"contact-uid-{k}",
                FullName = $"Benchmark Contact {k}",
                Phones = [$"+1555099{k:D2}"],
                Emails = [$"contact{k}@example.com"],
            });
        }

        var tel = new DeviceTelemetry
        {
            Battery = new BatteryTelemetry { Charge = 82, Charging = true },
            Connectivity = new ConnectivityTelemetry
            {
                Subscriptions =
                [
                    new SignalSubscription { SlotId = "1", NetworkType = "5G", SignalStrength = 4 },
                    new SignalSubscription { SlotId = "2", NetworkType = "LTE", SignalStrength = 3 },
                ],
            },
            Players =
            [
                new RemotePlayerTelemetry
                {
                    Player = "MediaPlayer",
                    Title = "Benchmark Track",
                    Artist = "Benchmark Artist",
                    Album = "Benchmark Album",
                    IsPlaying = true,
                    PosMs = 42_000,
                    LengthMs = 210_000,
                    Volume = 75,
                    CanPlay = true,
                    CanPause = true,
                    CanGoNext = true,
                    CanGoPrevious = true,
                    CanSeek = true,
                },
            ],
            Sinks =
            [
                new RemoteSinkTelemetry { Name = "sink0", Description = "Main Speaker", Volume = 65, MaxVolume = 100, Enabled = true },
                new RemoteSinkTelemetry { Name = "sink1", Description = "Headset", Volume = 50, MaxVolume = 100, Enabled = true },
            ],
            Commands =
            [
                new RemoteCommandItem { Key = "cmd1", Name = "Lock Screen", Command = "lock" },
                new RemoteCommandItem { Key = "cmd2", Name = "Ring", Command = "ring" },
            ],
            Notifications = notifs,
            Sms = new SmsTelemetry { Conversations = convs, Messages = msgs },
            Contacts = new ContactsTelemetry { TotalReported = contacts.Count, Contacts = contacts },
            Sftp = new SftpTelemetry
            {
                Running = true,
                Host = "192.168.1.50",
                Port = 1739,
                User = "kdeconnect",
                Paths = [new Pair<string, string>("Storage", "/storage/emulated/0")],
            },
            RemoteKeyboardReady = true,
            Plugins = roster,
        };

        return new GuiSnapshotResult
        {
            DaemonState = "running",
            Snapshot = new GuiSnapshot
            {
                Revision = 42,
                Status = new DaemonStatus
                {
                    Version = "0.3.0",
                    Pid = 12345,
                    UptimeSecs = 7200,
                    IncomingDir = @"C:\HandfastBench\Incoming",
                    Identity = new IdentitySummary
                    {
                        DeviceId = "00000000000000000000000000000000",
                        DeviceName = "BENCH-HOST",
                        DeviceType = "desktop",
                        Fingerprint = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                        TcpPort = 1716,
                    },
                    Connected =
                    [
                        new DeviceSummary { DeviceId = peer1, DeviceName = "Bench Phone 1", DeviceType = "phone", Connected = true },
                    ],
                    Paired =
                    [
                        new PairedDevice { DeviceId = peer1, DeviceName = "Bench Phone 1", DeviceType = "phone", Connected = true },
                        new PairedDevice { DeviceId = peer2, DeviceName = "Bench Tablet 2", DeviceType = "tablet", Connected = false },
                    ],
                },
                Telemetry = [new Pair<string, DeviceTelemetry>(peer1, tel)],
                RosterPlugins = roster,
                GlobalPluginOverrides =
                [
                    new Pair<string, bool>("ping", true),
                    new Pair<string, bool>("clipboard", true),
                    new Pair<string, bool>("photo", false),
                    new Pair<string, bool>("bigscreen", false),
                ],
                DevicePluginOverrides =
                [
                    new Pair<string, List<Pair<string, bool>>>(
                        peer1,
                        [
                            new Pair<string, bool>("ping", true),
                            new Pair<string, bool>("sftp", true),
                            new Pair<string, bool>("sms", true),
                            new Pair<string, bool>("contacts", false),
                        ]),
                ],
                Config = new DaemonConfigSnapshot
                {
                    ConfiguredDeviceName = "BENCH-HOST",
                    ConfiguredIncomingDir = @"C:\HandfastBench\Incoming",
                    RunCommands =
                    [
                        new RunCommandEntry { Key = "lock", Name = "Lock Workstation", Command = "rundll32.exe user32.dll,LockWorkStation" },
                        new RunCommandEntry { Key = "mute", Name = "Mute Audio", Command = "mute.exe" },
                    ],
                    SendNotificationsApps = ["Firefox", "Slack", "Teams"],
                    ConfigFile = @"C:\HandfastBench\plugins.toml",
                    LogFile = @"C:\HandfastBench\handfast.log",
                },
            },
        };
    }

    /// <summary>
    /// Simulates the exact C# pooled UTF-8 request writer + zero-copy response span parser
    /// performed across <see cref="HandfastBridge"/> during steady-state idle operation.
    /// </summary>
    private sealed class BridgeSimulatingDaemonBackend : IDaemonBackend
    {
        private readonly byte[] _fullSnapshotEnvelopeUtf8;
        private readonly byte[] _unchangedEnvelopeUtf8;
        private readonly byte[] _emptyTrayWaitEnvelopeUtf8;
        private readonly int _uptimeDigitsIndex;
        private TaskCompletionSource<TrayWaitResult> _trayWaitTcs = new();
        private bool _shutDown;
        private uint _uptimeSecs = 7201;

        public BridgeSimulatingDaemonBackend(
            byte[] fullSnapshotEnvelopeUtf8,
            byte[] unchangedEnvelopeUtf8,
            byte[] emptyTrayWaitEnvelopeUtf8)
        {
            _fullSnapshotEnvelopeUtf8 = fullSnapshotEnvelopeUtf8;
            _unchangedEnvelopeUtf8 = (byte[])unchangedEnvelopeUtf8.Clone();
            _emptyTrayWaitEnvelopeUtf8 = emptyTrayWaitEnvelopeUtf8;
            _uptimeDigitsIndex = _unchangedEnvelopeUtf8.AsSpan()
                .IndexOf("7201"u8);
        }

        public string DataDir => @"C:\HandfastBench";

        public int SnapshotFfiCalls { get; private set; }
        public int TrayWaitFfiCalls { get; private set; }
        public int TrayUpdateFfiCalls { get; private set; }
        public int LogTailFfiCalls { get; private set; }
        public int TotalFfiCalls => SnapshotFfiCalls + TrayWaitFfiCalls + TrayUpdateFfiCalls + LogTailFfiCalls;

        public void ResetCounters()
        {
            SnapshotFfiCalls = 0;
            TrayWaitFfiCalls = 0;
            TrayUpdateFfiCalls = 0;
            LogTailFfiCalls = 0;
        }

        public void AdvanceUptimeOnly()
        {
            _uptimeSecs = (_uptimeSecs >= 9998) ? 7201 : (_uptimeSecs + 1);
            if (_uptimeDigitsIndex >= 0)
            {
                uint v = _uptimeSecs;
                _unchangedEnvelopeUtf8[_uptimeDigitsIndex + 3] = (byte)('0' + (v % 10));
                v /= 10;
                _unchangedEnvelopeUtf8[_uptimeDigitsIndex + 2] = (byte)('0' + (v % 10));
                v /= 10;
                _unchangedEnvelopeUtf8[_uptimeDigitsIndex + 1] = (byte)('0' + (v % 10));
                v /= 10;
                _unchangedEnvelopeUtf8[_uptimeDigitsIndex] = (byte)('0' + (v % 10));
            }
        }

        public void Simulate30sTrayCondvarKeepalive()
        {
            if (_shutDown)
            {
                return;
            }
            TrayWaitFfiCalls++;
            _ = HandfastBridge.FormatTrayWaitRequestUtf8(DataDir, 30_000);
            TrayWaitResult parsed = HandfastBridge.ParseTrayWaitEnvelope(_emptyTrayWaitEnvelopeUtf8);
            if (_trayWaitTcs.Task.IsCompleted)
            {
                _trayWaitTcs = new TaskCompletionSource<TrayWaitResult>();
            }
            // Note: on a real 30s Condvar timeout with 0 events & !shutdown, PumpTrayEventsAsync
            // immediately loops back into TrayWaitEventsAsync with 0 UI dispatch.
            _ = parsed;
        }

        public bool TrayStart(TraySnapshotDto snapshot) => true;

        public void TrayUpdate(TraySnapshotDto snapshot)
        {
            TrayUpdateFfiCalls++;
        }

        public List<TrayEventDto> TrayDrainEvents() => [];

        public Task<TrayWaitResult> TrayWaitEventsAsync(ulong timeoutMs = 30_000, CancellationToken ct = default)
        {
            if (_shutDown)
            {
                return Task.FromResult(new TrayWaitResult { Shutdown = true });
            }
            return _trayWaitTcs.Task;
        }

        public void TrayShutdown()
        {
            _shutDown = true;
            _trayWaitTcs.TrySetResult(new TrayWaitResult { Shutdown = true });
        }

        public Task<GuiSnapshotResult> GetGuiSnapshotAsync(CancellationToken ct = default)
        {
            SnapshotFfiCalls++;
            return Task.FromResult(HandfastBridge.ParseGuiSnapshotEnvelope(_fullSnapshotEnvelopeUtf8));
        }

        public ValueTask<GuiSnapshotIfChangedResult> GetGuiSnapshotIfChangedAsync(
            ulong? sinceRevision,
            CancellationToken ct = default)
        {
            SnapshotFfiCalls++;
            _ = HandfastBridge.FormatGuiSnapshotIfChangedRequestUtf8(DataDir, sinceRevision);

            if (sinceRevision == 42UL)
            {
                return ValueTask.FromResult(
                    HandfastBridge.ParseGuiSnapshotIfChangedEnvelope(_unchangedEnvelopeUtf8));
            }

            GuiSnapshotResult full = HandfastBridge.ParseGuiSnapshotEnvelope(_fullSnapshotEnvelopeUtf8);
            return ValueTask.FromResult(new GuiSnapshotIfChangedResult
            {
                DaemonState = full.DaemonState,
                Error = full.Error,
                Revision = 42UL,
                UptimeSecs = full.Snapshot?.Status.UptimeSecs ?? 7200UL,
                Changed = true,
                Snapshot = full.Snapshot,
                LegacyFallback = full.LegacyFallback,
            });
        }

        public Task StartDaemonAsync(CancellationToken ct = default) => Task.CompletedTask;
        public Task StopDaemonAsync(CancellationToken ct = default) => Task.CompletedTask;
        public Task RestartDaemonAsync(CancellationToken ct = default) => Task.CompletedTask;
        public Task<string> PairRequestAsync(string deviceId, CancellationToken ct = default) => Task.FromResult("00000000");
        public Task PairingDecisionAsync(string deviceId, bool accept, string fingerprint, CancellationToken ct = default) => Task.CompletedTask;
        public Task UnpairAsync(string deviceId, CancellationToken ct = default) => Task.CompletedTask;
        public Task PluginActionAsync(string deviceId, PluginActionPayload action, CancellationToken ct = default) => Task.CompletedTask;
        public void SendRealtimePointer(string deviceId, RealtimePointerKind kind, int dx, int dy) { }
        public Task<ulong> ShareFileAsync(string deviceId, string path, CancellationToken ct = default) => Task.FromResult(0UL);
        public Task CancelTransferAsync(string deviceId, ulong transferId, CancellationToken ct = default) => Task.CompletedTask;
        public Task SetGlobalPluginEnabledAsync(string plugin, bool? enabled, CancellationToken ct = default) => Task.CompletedTask;
        public Task SetDevicePluginEnabledAsync(string deviceId, string plugin, bool? enabled, CancellationToken ct = default) => Task.CompletedTask;
        public Task<bool> SaveConfigAsync(SaveConfigRequest config, CancellationToken ct = default) => Task.FromResult(false);
        public Task<SftpCredentials?> GetSftpCredentialsAsync(string deviceId, CancellationToken ct = default) => Task.FromResult<SftpCredentials?>(null);
        public Task<GuiPrefs> LoadGuiPrefsAsync(CancellationToken ct = default) => Task.FromResult(new GuiPrefs());
        public Task SaveGuiPrefsAsync(GuiPrefs prefs, CancellationToken ct = default) => Task.CompletedTask;

        public Task<LogTailSnapshot> ReadLogTailAsync(ulong maxBytes = 65536, int maxLines = 400, CancellationToken ct = default)
        {
            LogTailFfiCalls++;
            return Task.FromResult(new LogTailSnapshot());
        }

        public Task<ServiceStatusInfo> QueryServiceAsync(CancellationToken ct = default) => Task.FromResult(new ServiceStatusInfo());
        public Task<List<string>> InstallServiceAsync(CancellationToken ct = default) => Task.FromResult<List<string>>([]);
        public Task UninstallServiceAsync(CancellationToken ct = default) => Task.CompletedTask;
        public Task<UpdateCheckInfo> CheckUpdatesAsync(CancellationToken ct = default) => Task.FromResult(new UpdateCheckInfo());
        public Task<UpdateApplyInfo> ApplyUpdateAsync(CancellationToken ct = default) => Task.FromResult(new UpdateApplyInfo());
        public Task<DoctorReport> RunDoctorAsync(CancellationToken ct = default) => Task.FromResult(new DoctorReport { Healthy = true });
    }
}
