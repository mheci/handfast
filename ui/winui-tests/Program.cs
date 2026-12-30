namespace Handfast.WinUI.Tests;

public static class Program
{
    private static int _passed;

    public static async Task<int> Main(string[] args)
    {
        try
        {
            await RunAsync("SftpCredentials wiped across all 5 security boundaries", PairingAndPluginsTests.TestSftpSecretWipingAsync);
            await RunAsync("Dirty-latched ConfigDraft survives SaveConfig failure across polls", ConfigDraftTests.TestDirtyConfigDraftSurvivalAsync);
            await RunAsync("Incoming pairing alerts deduplicate and respect DesktopAlerts", PairingAndPluginsTests.TestPairingAlertDeduplicationAsync);
            await RunAsync("31-plugin ResolvePluginRows precedence and bulk EnableAllSupported guard", PairingAndPluginsTests.TestPluginPrecedenceAndBulkGuardAsync);
            Run("IsAllowedShareUrl and TryParseSmsCompose domain validation", FormattingAndUiTests.TestUrlAndSmsValidation);
            Run("RevisionGate theme invalidation and TouchpadAccumulator sub-pixel math", FormattingAndUiTests.TestRevisionGateAndTouchpadMath);
            await RunAsync("Tray event dispatch, poll cadence switching, and idempotent shutdown", DaemonAndTrayTests.TestTrayLifecycleAndShutdownAsync);
            await RunAsync("AdvancedMode default false, toggle persistence, and badge restraint", FormattingAndUiTests.TestAdvancedModeAndVisualRestraintAsync);
            await RunAsync("GuiSnapshotIfChanged revision gating skips StateChanged and SyncTray when unchanged", DaemonAndTrayTests.TestRevisionGatingSkipsRedundantWorkAsync);
            await RunAsync("GuiSnapshotIfChanged detects external daemon PID restart via uptime rollback", DaemonAndTrayTests.TestUptimeRollbackForcesFullResyncAsync);
            await RunAsync("Adaptive idle poll backoff widens visible/hidden intervals and snaps back on change", DaemonAndTrayTests.TestAdaptiveIdlePollBackoffAsync);
            await RunAsync("UptimeChanged fires only at 60s minute rollovers on visible Overview", DaemonAndTrayTests.TestMinuteBucketUptimeRepaintGuardAsync);
            await RunAsync("Daemon error and unreachable transition recovery clears stale state cleanly", DaemonAndTrayTests.TestUnreachableAndReconnectRecoveryAsync);
            await RunAsync("Daemon lifecycle actions (Start, Stop, Restart, AutoStartDaemon) and RestartRequired", DaemonAndTrayTests.TestDaemonLifecycleAndAutoStartAsync);
            await RunAsync("All system tray event kinds route accurately across daemon, pairing, and peer actions", DaemonAndTrayTests.TestAllTrayEventKindsRoutingAsync);
            await RunAsync("Outbound pairing SAS key clears automatically once peer finishes pairing", PairingAndPluginsTests.TestOutboundSasKeyAutoClearAsync);
            await RunAsync("Unpair workflow clears ConfirmUnpairDeviceId, OutboundSasKeys, and stale PluginScopeDeviceId", PairingAndPluginsTests.TestUnpairStateCleanupAsync);
            Run("ConfigDraft structural equality skips redundant allocations when clean", ConfigDraftTests.TestConfigDraftStructuralEquality);
            Run("ConfigDraft notification app deduplication and command normalization", ConfigDraftTests.TestConfigDraftAppsAndCommandNormalization);
            await RunAsync("Plugin classification covers all 6 categories and ResetAllPluginOverrides scopes", PairingAndPluginsTests.TestPluginCategoriesAndResetOverridesAsync);
            await RunAsync("SetPluginEnabled dispatches global vs device overrides and refreshes memoized rows", PairingAndPluginsTests.TestSetPluginEnabledAndCacheRefreshAsync);
            await RunAsync("Notification (Dismiss, Reply, Action, RequestActive) and SMS wire action payloads", WireActionsAndShareTests.TestNotificationAndSmsWirePayloadsAsync);
            await RunAsync("MPRIS media controls, RemoteVolume, and RemoteCommand wire action payloads", WireActionsAndShareTests.TestMprisVolumeAndCommandWirePayloadsAsync);
            await RunAsync("Realtime trackpad pointer/scroll/presenter coalescing, clamping, and key/click/lock actions", WireActionsAndShareTests.TestRealtimeInputPumpAndRemoteActionsAsync);
            await RunAsync("File sharing outbound counter, bounded 50-item transfer history ring, and error capture", WireActionsAndShareTests.TestFileShareHistoryRingAndErrorsAsync);
            await RunAsync("Log tail polling strictly gated on (Visible && Settings && AdvancedMode) and deduplicated", DaemonAndTrayTests.TestLogPollingGatingAndDedupAsync);
            await RunAsync("Autostart service install/uninstall/query and updater check/apply transitions", DaemonAndTrayTests.TestServiceAndUpdaterTransitionsAsync);
            Run("Zero-allocation regression assertions on unchanged snapshot, empty tray wait, and memoized plugins", FormattingAndUiTests.TestZeroAllocationHotPaths);
            Run("SemanticPalette WCAG AA (>= 4.5:1) foreground contrast across Dark and Light themes", FormattingAndUiTests.TestSemanticPaletteContrastAcrossThemes);
            await RunAsync("Theme cycling (dark -> light -> system -> dark), ThemeRequested events, and minute uptime formatting", FormattingAndUiTests.TestThemeCycleAndUptimeFormattingAsync);
            Run("PluginActionPayload zero-DOM UTF-8 wire shapes across all 34 variants", WireActionsAndShareTests.TestPluginActionPayloadAll34Variants);
            await RunAsync("MPRIS SetPosition, SetLoopStatus, SetShuffle wire actions and loop status cycling", WireActionsAndShareTests.TestMprisExtendedPositionLoopShuffleAsync);
            await RunAsync("CancelActiveTransferAsync (cancel_transfer) and enriched TransferSummary (filename/direction)", WireActionsAndShareTests.TestCancelTransferAndEnrichedSummaryAsync);
            await RunAsync("Multi-file ShareFilesAsync mid-batch cancellation halts remaining queued files cleanly", WireActionsAndShareTests.TestShareBatchMidStreamCancellationAsync);
            Run("Phone tail normalization and SMS contact display-name / group-thread resolution", FormattingAndUiTests.TestPhoneNormalizationAndContactResolution);
            Run("DiagnosticsReportBuilder scrubs fingerprints, device IDs, IPs, SFTP secrets, phones, and user paths", FormattingAndUiTests.TestDiagnosticsPiiScrubbing);
            await RunAsync("BuildRedactedDiagnosticsAsync includes doctor stats, faulted plugins, and WARN/ERROR logs with 0 PII leaks", FormattingAndUiTests.TestBuildRedactedDiagnosticsEndToEndAsync);
            await RunAsync("RunDoctorAsync FFI envelope parsing and graceful degradation when daemon offline", FormattingAndUiTests.TestRunDoctorEnvelopeAndFallbackAsync);
            await RunAsync("Zero-XAML --minimized startup suppresses WindowVisibilityRequested(true) until tray activation", DaemonAndTrayTests.TestMinimizedDeferredWindowLifecycleAsync);
            await RunAsync("Tray quit event during --minimized tray-only session shuts down cleanly without window", DaemonAndTrayTests.TestMinimizedTrayOnlyQuitLifecycleAsync);
            Run("Dropped/pasted text payload classification routes http/https/mailto URLs vs plain text", FormattingAndUiTests.TestDroppedTextPayloadClassification);
            Run("Zero-allocation regression assertion on 1,000 PluginActionPayload UTF-8 FFI request formats", FormattingAndUiTests.TestZeroAllocationPluginActionFormatting);
            Run("TitleBarPalette Light/Dark/System/High-Contrast caption button contrast", FormattingAndUiTests.TestTitleBarPaletteLightDarkAndHighContrast);
            await RunAsync("Default daemon supervision keeps daemon running unless explicitly stopped", DaemonAndTrayTests.TestDefaultDaemonSupervisionAndExplicitStopAsync);
            await RunAsync("Toast sanitization strips CLI dumps, XAML internals, paths, and enforces concise single-line feedback", FormattingAndUiTests.TestToastSanitizationAndFriendlyFeedbackAsync);
            await RunAsync("MSI installer handoff requests graceful quit and missing-asset guard blocks broken apply", DaemonAndTrayTests.TestUpdaterMsiHandoffAndMissingAssetGuardAsync);

            Console.WriteLine($"PASS: {_passed} WinUI 3 headless interface test suites succeeded.");

            if (args.Any(a => string.Equals(a, "--bench", StringComparison.OrdinalIgnoreCase)))
            {
                await Benchmarks.RunBenchmarksAsync();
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
}
