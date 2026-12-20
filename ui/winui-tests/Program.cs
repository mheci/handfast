using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using System.Diagnostics;
using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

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

            for (int sec = 1; sec <= idleSeconds; sec++)
            {
                benchBackend.AdvanceUptimeOnly();
                pollTimer.FireTick();
                // Even if 6x 150ms slots elapse, toastTimer is stopped (IsRunning == false -> no-op)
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
                $"[BENCH 4A] AppController VISIBLE idle steady-state ({idleSeconds:N0}s): " +
                $"FFI calls={benchBackend.TotalFfiCalls:N0} (snapshots={benchBackend.SnapshotFfiCalls:N0}, tray_waits={benchBackend.TrayWaitFfiCalls:N0}, tray_updates={benchBackend.TrayUpdateFfiCalls:N0}, log_tails={benchBackend.LogTailFfiCalls:N0}) | " +
                $"UI StateChanged={stateBroadcasts:N0}, UptimeChanged={uptimeBroadcasts:N0} | total={sw.Elapsed.TotalMilliseconds:F2} ms | alloc={allocDelta:N0} B ({allocDelta / 1024.0:F1} KiB, {allocDelta / idleSeconds:N0} B/idle-sec)");
        }

        // 4B. 1,000 simulated AppController HIDDEN-IN-TRAY idle seconds (3s hidden poll cadence = 333 polls / 1,000s):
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

            for (int sec = 1; sec <= idleSeconds; sec++)
            {
                benchBackend.AdvanceUptimeOnly();
                if (sec % 3 == 0)
                {
                    pollTimer.FireTick();
                }
                if (sec % 30 == 0)
                {
                    benchBackend.Simulate30sTrayCondvarKeepalive();
                }
            }

            sw.Stop();
            long allocDelta = GC.GetAllocatedBytesForCurrentThread() - allocBefore;

            Console.WriteLine(
                $"[BENCH 4B] AppController HIDDEN-TRAY idle steady-state ({idleSeconds:N0}s @ 3s hidden cadence): " +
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
        public Task PluginActionAsync(string deviceId, JsonNode action, CancellationToken ct = default) => Task.CompletedTask;
        public void SendRealtimePointer(string deviceId, RealtimePointerKind kind, int dx, int dy) { }
        public Task<ulong> ShareFileAsync(string deviceId, string path, CancellationToken ct = default) => Task.FromResult(0UL);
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
    }
}
