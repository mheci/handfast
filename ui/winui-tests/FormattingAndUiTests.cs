using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using System.Diagnostics;
using System.Text;
using System.Text.Json;
using static Handfast.WinUI.Tests.TestAssert;

namespace Handfast.WinUI.Tests;

internal static class FormattingAndUiTests
{
    // -----------------------------------------------------------------------
    // 5. Share URL & SMS Compose Validation
    // -----------------------------------------------------------------------
    internal static void TestUrlAndSmsValidation()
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
    internal static void TestRevisionGateAndTouchpadMath()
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
    // 8. AdvancedMode Default=False, Persistence & Visual Restraint Rules
    // -----------------------------------------------------------------------
    internal static async Task TestAdvancedModeAndVisualRestraintAsync()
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

        // Unified single-binary CLI vs GUI routing (one Handfast.exe for GUI + daemon + CLI)
        Assert(!LaunchOptions.ShouldDispatchToCli([]), "Empty args launches WinUI GUI");
        Assert(!LaunchOptions.ShouldDispatchToCli(["--minimized"]), "--minimized launches WinUI GUI");
        Assert(!LaunchOptions.ShouldDispatchToCli(["--data-dir", @"C:\Temp\Data", "--tray"]), "--data-dir + --tray launches WinUI GUI");
        Assert(!LaunchOptions.ShouldDispatchToCli(["gui", "--minimized"]), "gui --minimized launches WinUI GUI");
        Assert(!LaunchOptions.ShouldDispatchToCli(["--data-dir=C:\\Temp", "gui", "--smoke-views"]), "gui --smoke-views launches WinUI GUI");
        Assert(LaunchOptions.ShouldDispatchToCli(["daemon", "--data-dir", @"C:\Temp"]), "daemon dispatches to CLI");
        Assert(LaunchOptions.ShouldDispatchToCli(["--data-dir", @"C:\Temp", "status", "--json"]), "--data-dir + status dispatches to CLI");
        Assert(LaunchOptions.ShouldDispatchToCli(["doctor", "--json"]), "doctor dispatches to CLI");
        Assert(LaunchOptions.ShouldDispatchToCli(["service", "install", "--no-start"]), "service install dispatches to CLI");
        Assert(LaunchOptions.ShouldDispatchToCli(["--version"]), "--version dispatches to CLI");
        Assert(LaunchOptions.ShouldDispatchToCli(["--help"]), "--help dispatches to CLI");
        Assert(LaunchOptions.ShouldDispatchToCli(["gui", "--help"]), "gui --help dispatches to CLI");
        Assert(LaunchOptions.ShouldDispatchToCli(["--data-dir"]), "dangling --data-dir dispatches to CLI for usage error");

        // Windows Explorer "Send to -> Handfast" (`--send-to <paths...>`) routing and auto-send vs device picker
        Assert(!LaunchOptions.ShouldDispatchToCli(["--send-to", @"C:\Desktop\photo.png", @"C:\Desktop\doc.pdf"]), "--send-to launches WinUI GUI");
        LaunchOptions sendToParsed = LaunchOptions.Parse(["--data-dir", @"C:\Data", "--minimized", "--send-to", @"C:\Desktop\photo.png", @"C:\Desktop\doc.pdf"]);
        AssertEqual(@"C:\Data", sendToParsed.DataDir, "SendTo DataDir preserved");
        Assert(!sendToParsed.StartMinimized, "SendTo overrides StartMinimized so window opens");
        Assert(sendToParsed.HasSendToPaths, "SendTo paths parsed");
        AssertEqual(2, sendToParsed.SendToPaths!.Count, "SendTo preserves all file paths");

        // 1 connected paired phone -> auto-sends immediately to that phone
        backend.SharedFiles.Clear();
        await ctrl.HandleSendToFilesAsync([@"C:\Desktop\photo.png"]);
        AssertEqual(NavWorkspace.Share, ctrl.ActiveWorkspace, "SendTo navigates to Share workspace");
        AssertEqual(0, ctrl.PendingSendToFiles.Count, "Single connected phone auto-sends without queueing");
        AssertEqual(1, backend.SharedFiles.Count, "Single connected phone received file immediately");
        AssertEqual("a1b2c3d4e5f60718293a4b5c6d7e8f90", backend.SharedFiles[0].DeviceId, "Auto-sent to the connected phone");

        // 2 connected paired phones -> queues files for one-click device choice, then sends on pick
        backend.SnapshotResult = RunningSnapshotWithPeers(
            ("a1b2c3d4e5f60718293a4b5c6d7e8f90", "Phone A", true, false),
            ("b2c3d4e5f60718293a4b5c6d7e8f90a1", "Phone B", true, false));
        await ctrl.RefreshSnapshotAsync(forceFull: true);
        backend.SharedFiles.Clear();
        await ctrl.HandleSendToFilesAsync([@"C:\Desktop\a.png", @"C:\Desktop\b.pdf"]);
        AssertEqual(2, ctrl.PendingSendToFiles.Count, "Multiple connected phones queue SendTo files");
        AssertEqual(0, backend.SharedFiles.Count, "Does not guess between multiple connected phones");
        await ctrl.SendPendingSendToFilesAsync("b2c3d4e5f60718293a4b5c6d7e8f90a1");
        AssertEqual(0, ctrl.PendingSendToFiles.Count, "Queue cleared after sending to chosen phone");
        AssertEqual(2, backend.SharedFiles.Count, "Both queued files sent to chosen phone");
        AssertEqual("b2c3d4e5f60718293a4b5c6d7e8f90a1", backend.SharedFiles[0].DeviceId, "Sent to Phone B");
    }

    // -----------------------------------------------------------------------
    // 43. TitleBarPalette Light / Dark / System / High-Contrast Contrast
    // -----------------------------------------------------------------------
    internal static void TestTitleBarPaletteLightDarkAndHighContrast()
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
    // 45. Toast Sanitization & Minimal User-Friendly Feedback
    // -----------------------------------------------------------------------
    internal static async Task TestToastSanitizationAndFriendlyFeedbackAsync()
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
    // 28. Zero-Allocation Regression Assertions on Steady-State Hot Paths
    // -----------------------------------------------------------------------
    internal static void TestZeroAllocationHotPaths()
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

        // Verify direct Utf8JsonReader GuiSnapshotFastParser round-trip fidelity against original fixture
        GuiSnapshotResult original = BuildFull31PluginBenchmarkSnapshot();
        byte[] richUtf8 = BuildBridgeOkEnvelopeUtf8(original);
        GuiSnapshotResult parsed = HandfastBridge.ParseGuiSnapshotEnvelope(richUtf8);
        byte[] reserialized = BuildBridgeOkEnvelopeUtf8(parsed);
        Assert(richUtf8.AsSpan().SequenceEqual(reserialized), "GuiSnapshotFastParser must preserve 100% byte-identical JSON round-trip fidelity");

        // Verify non-canonical key order & whitespace fallback path in ParseGuiSnapshotIfChangedEnvelope
        byte[] reorderedIfChanged = Encoding.UTF8.GetBytes(
            "{ \"data\" : { \"legacy_fallback\" : true , \"uptime_secs\" : 77 , \"changed\" : false , \"revision\" : 19 , \"daemon_state\" : \"running\" , \"error\" : null , \"snapshot\" : null } , \"ok\" : true }");
        GuiSnapshotIfChangedResult reordered = HandfastBridge.ParseGuiSnapshotIfChangedEnvelope(reorderedIfChanged);
        AssertEqual("running", reordered.DaemonState, "Reordered daemon_state");
        AssertEqual(19UL, reordered.Revision, "Reordered revision");
        AssertEqual(77UL, reordered.UptimeSecs, "Reordered uptime_secs");
        Assert(!reordered.Changed && reordered.LegacyFallback && reordered.Snapshot is null, "Reordered flags");
    }

    // -----------------------------------------------------------------------
    // 29. SemanticPalette WCAG AA Contrast Across Dark & Light Themes
    // -----------------------------------------------------------------------
    internal static void TestSemanticPaletteContrastAcrossThemes()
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
    internal static async Task TestThemeCycleAndUptimeFormattingAsync()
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
    // 35. Phone Tail Normalization & SMS Contact Name Resolution
    // -----------------------------------------------------------------------
    internal static void TestPhoneNormalizationAndContactResolution()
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

        var idx = new FormattingHelpers.ContactLookupIndex(contacts);
        AssertEqual("Alice Carter", idx.ResolveDisplayName("15551234567"), "ContactLookupIndex matches E.164 without plus");
        AssertEqual("Alice Carter (+15551234567)", idx.ResolveDisplayName("+15551234567", includeAddressWhenResolved: true), "ContactLookupIndex includes raw address when requested");
        AssertEqual("Alice Carter", idx.ResolveDisplayName("ALICE@example.org"), "ContactLookupIndex case-insensitive email match");
        AssertEqual("Omar Hassan", idx.ResolveDisplayName("0100-987-6543"), "ContactLookupIndex matches national trunk format");
        AssertEqual("+15559990000", idx.ResolveDisplayName("+15559990000"), "ContactLookupIndex unmatched returns raw address");
        AssertEqual("Alice Carter, Omar Hassan", idx.ResolveConversationTitle(["555-123-4567", "+201009876543"], 88), "ContactLookupIndex group MMS resolves all participants");
        AssertEqual("Conversation #88", idx.ResolveConversationTitle([], 88), "ContactLookupIndex empty addresses fallback");
    }

    // -----------------------------------------------------------------------
    // 36. DiagnosticsReportBuilder Deterministic PII & Secret Scrubbing
    // -----------------------------------------------------------------------
    internal static void TestDiagnosticsPiiScrubbing()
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
    internal static async Task TestBuildRedactedDiagnosticsEndToEndAsync()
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
    internal static async Task TestRunDoctorEnvelopeAndFallbackAsync()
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
    // 41. Dropped / Pasted Text Payload Classification (URL vs Plain Text)
    // -----------------------------------------------------------------------
    internal static void TestDroppedTextPayloadClassification()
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
    internal static void TestZeroAllocationPluginActionFormatting()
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

}
