using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using System.Diagnostics;
using System.Text;
using System.Text.Json;
using static Handfast.WinUI.Tests.TestAssert;

namespace Handfast.WinUI.Tests;

internal static class PairingAndPluginsTests
{
    // -----------------------------------------------------------------------
    // 1. Ephemeral SFTP Secret Custody & Cross-View Wiping
    // -----------------------------------------------------------------------
    internal static async Task TestSftpSecretWipingAsync()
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
    // 3. Incoming Pairing Alert Deduplication
    // -----------------------------------------------------------------------
    internal static async Task TestPairingAlertDeduplicationAsync()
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
    internal static async Task TestPluginPrecedenceAndBulkGuardAsync()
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
    // 16. Outbound Pairing SAS Key Lifecycle
    // -----------------------------------------------------------------------
    internal static async Task TestOutboundSasKeyAutoClearAsync()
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
    internal static async Task TestUnpairStateCleanupAsync()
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
    // 20. Plugin Category Classification & Scoped ResetAllPluginOverrides
    // -----------------------------------------------------------------------
    internal static async Task TestPluginCategoriesAndResetOverridesAsync()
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
    internal static async Task TestSetPluginEnabledAndCacheRefreshAsync()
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

}
