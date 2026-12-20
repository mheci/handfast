using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;

namespace Handfast.WinUI.Tests;

public static class Program
{
    private static int _passed;

    public static async Task<int> Main()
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

            Console.WriteLine($"PASS: {_passed} WinUI 3 headless interface test suites succeeded.");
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
    // 7. System Tray Event Dispatch & Idempotent Shutdown
    // -----------------------------------------------------------------------
    private static async Task TestTrayLifecycleAndShutdownAsync()
    {
        var backend = new InMemoryDaemonBackend();
        var dispatcher = new ImmediateUiDispatcher();
        using var guard = CreateController(backend, dispatcher, out AppController ctrl);

        await ctrl.InitializeAsync(cliMinimized: true);
        Assert(!ctrl.WindowVisible, "cliMinimized starts hidden when tray is supported");

        ManualUiTimer fastTimer = dispatcher.Timers[1];
        backend.PendingTrayEvents.Enqueue(new TrayEventDto { Kind = "show_window" });
        backend.PendingTrayEvents.Enqueue(new TrayEventDto
        {
            Kind = "accept_pairing",
            DeviceId = "peer_99",
            Fingerprint = "FP_99",
        });
        fastTimer.FireTick();

        Assert(ctrl.WindowVisible, "show_window tray event restores visibility");
        AssertEqual(1, backend.PairingDecisions.Count, "accept_pairing tray event dispatched");
        Assert(backend.PairingDecisions[0] == ("peer_99", true, "FP_99"), "Pairing decision arguments match");

        bool quitEventFired = false;
        ctrl.QuitRequested += () => quitEventFired = true;
        backend.PendingTrayEvents.Enqueue(new TrayEventDto { Kind = "quit" });
        fastTimer.FireTick();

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
    // Helpers
    // -----------------------------------------------------------------------
    private static IDisposable CreateController(
        InMemoryDaemonBackend backend,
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
}
