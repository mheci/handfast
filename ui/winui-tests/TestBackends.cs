using Handfast.WinUI.Interop;
using Handfast.WinUI.State;

namespace Handfast.WinUI.Tests;

// Specialized test helper backends for Suites 10, 12, and 26
internal sealed class RollbackSimulatingBackend : IDaemonBackend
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

internal sealed class UptimeSteppingBackend : IDaemonBackend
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

internal sealed class CountingLogBackend : IDaemonBackend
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


/// </summary>
internal sealed class BridgeSimulatingDaemonBackend : IDaemonBackend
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
