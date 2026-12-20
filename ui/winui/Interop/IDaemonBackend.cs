namespace Handfast.WinUI.Interop;

/// <summary>
/// Port seam between <see cref="State.AppController"/> and the daemon control channel,
/// host service/updater helpers, preferences store, bounded log tailer, and native system tray.
/// </summary>
public interface IDaemonBackend
{
    string DataDir { get; }

    bool TrayStart(TraySnapshotDto snapshot);
    void TrayUpdate(TraySnapshotDto snapshot);
    List<TrayEventDto> TrayDrainEvents();
    Task<TrayWaitResult> TrayWaitEventsAsync(ulong timeoutMs = 30_000, CancellationToken ct = default);
    void TrayShutdown();

    Task<GuiSnapshotResult> GetGuiSnapshotAsync(CancellationToken ct = default);
    ValueTask<GuiSnapshotIfChangedResult> GetGuiSnapshotIfChangedAsync(ulong? sinceRevision, CancellationToken ct = default);
    Task StartDaemonAsync(CancellationToken ct = default);
    Task StopDaemonAsync(CancellationToken ct = default);
    Task RestartDaemonAsync(CancellationToken ct = default);

    Task<string> PairRequestAsync(string deviceId, CancellationToken ct = default);
    Task PairingDecisionAsync(string deviceId, bool accept, string fingerprint, CancellationToken ct = default);
    Task UnpairAsync(string deviceId, CancellationToken ct = default);

    Task PluginActionAsync(string deviceId, PluginActionPayload action, CancellationToken ct = default);
    void SendRealtimePointer(string deviceId, RealtimePointerKind kind, int dx, int dy);
    Task<ulong> ShareFileAsync(string deviceId, string path, CancellationToken ct = default);
    Task CancelTransferAsync(string deviceId, ulong transferId, CancellationToken ct = default);

    Task SetGlobalPluginEnabledAsync(string plugin, bool? enabled, CancellationToken ct = default);
    Task SetDevicePluginEnabledAsync(string deviceId, string plugin, bool? enabled, CancellationToken ct = default);
    Task<bool> SaveConfigAsync(SaveConfigRequest config, CancellationToken ct = default);
    Task<SftpCredentials?> GetSftpCredentialsAsync(string deviceId, CancellationToken ct = default);

    Task<GuiPrefs> LoadGuiPrefsAsync(CancellationToken ct = default);
    Task SaveGuiPrefsAsync(GuiPrefs prefs, CancellationToken ct = default);
    Task<LogTailSnapshot> ReadLogTailAsync(ulong maxBytes = 65536, int maxLines = 400, CancellationToken ct = default);

    Task<ServiceStatusInfo> QueryServiceAsync(CancellationToken ct = default);
    Task<List<string>> InstallServiceAsync(CancellationToken ct = default);
    Task UninstallServiceAsync(CancellationToken ct = default);

    Task<UpdateCheckInfo> CheckUpdatesAsync(CancellationToken ct = default);
    Task<UpdateApplyInfo> ApplyUpdateAsync(CancellationToken ct = default);
    Task<DoctorReport> RunDoctorAsync(CancellationToken ct = default);
}

/// <summary>
/// Production <see cref="IDaemonBackend"/> adapter backed by the native Rust C-ABI bridge (<c>handfast_daemon.dll</c>).
/// </summary>
public sealed class HandfastBridgeBackend : IDaemonBackend
{
    private readonly object _trayWaitGate = new();
    private readonly AutoResetEvent _trayWaitSignal = new(false);
    private Thread? _trayWaitThread;
    private TaskCompletionSource<TrayWaitResult>? _pendingTrayWaitTcs;
    private ulong _pendingTrayTimeoutMs = 30_000;
    private volatile bool _trayShutDown;

    public HandfastBridgeBackend(string? overrideDataDir = null)
    {
        DataDir = HandfastBridge.EffectiveDataDir(overrideDataDir);
    }

    public string DataDir { get; }

    public bool TrayStart(TraySnapshotDto snapshot) => HandfastBridge.TrayStart(snapshot, DataDir);
    public void TrayUpdate(TraySnapshotDto snapshot) => HandfastBridge.TrayUpdate(snapshot, DataDir);
    public List<TrayEventDto> TrayDrainEvents() => HandfastBridge.TrayDrainEvents(DataDir);

    public Task<TrayWaitResult> TrayWaitEventsAsync(ulong timeoutMs = 30_000, CancellationToken ct = default)
    {
        TaskCompletionSource<TrayWaitResult> tcs;
        lock (_trayWaitGate)
        {
            if (_trayShutDown)
            {
                return Task.FromResult(new TrayWaitResult { Shutdown = true });
            }

            tcs = new TaskCompletionSource<TrayWaitResult>(TaskCreationOptions.RunContinuationsAsynchronously);
            _pendingTrayWaitTcs = tcs;
            _pendingTrayTimeoutMs = timeoutMs;

            if (_trayWaitThread is null)
            {
                _trayWaitThread = new Thread(TrayWaitThreadMain)
                {
                    IsBackground = true,
                    Name = "Handfast.TrayWait",
                };
                _trayWaitThread.Start();
            }

            _trayWaitSignal.Set();
        }

        return ct.CanBeCanceled ? AttachCancellationAsync(tcs.Task, ct) : tcs.Task;
    }

    public void TrayShutdown()
    {
        TaskCompletionSource<TrayWaitResult>? pending;
        lock (_trayWaitGate)
        {
            _trayShutDown = true;
            pending = _pendingTrayWaitTcs;
            _pendingTrayWaitTcs = null;
        }

        HandfastBridge.TrayShutdown(DataDir);
        _trayWaitSignal.Set();
        pending?.TrySetResult(new TrayWaitResult { Shutdown = true });
    }

    private void TrayWaitThreadMain()
    {
        while (!_trayShutDown)
        {
            _trayWaitSignal.WaitOne();
            if (_trayShutDown)
            {
                break;
            }

            TaskCompletionSource<TrayWaitResult>? tcs;
            ulong timeoutMs;
            lock (_trayWaitGate)
            {
                tcs = _pendingTrayWaitTcs;
                _pendingTrayWaitTcs = null;
                timeoutMs = _pendingTrayTimeoutMs;
            }

            if (tcs is null)
            {
                continue;
            }

            try
            {
                TrayWaitResult res = HandfastBridge.TrayWaitEvents(timeoutMs, DataDir);
                if (res.Shutdown)
                {
                    _trayShutDown = true;
                }
                tcs.TrySetResult(res);
            }
            catch (Exception ex)
            {
                tcs.TrySetException(ex);
            }
        }
    }

    private static async Task<TrayWaitResult> AttachCancellationAsync(Task<TrayWaitResult> task, CancellationToken ct)
    {
        var cancelTcs = new TaskCompletionSource<TrayWaitResult>(TaskCreationOptions.RunContinuationsAsynchronously);
        using CancellationTokenRegistration reg = ct.Register(
            static s => ((TaskCompletionSource<TrayWaitResult>)s!).TrySetCanceled(),
            cancelTcs);
        Task<TrayWaitResult> completed = await Task.WhenAny(task, cancelTcs.Task).ConfigureAwait(false);
        return await completed.ConfigureAwait(false);
    }

    public Task<GuiSnapshotResult> GetGuiSnapshotAsync(CancellationToken ct = default) =>
        HandfastBridge.GetGuiSnapshotAsync(DataDir, ct);

    public ValueTask<GuiSnapshotIfChangedResult> GetGuiSnapshotIfChangedAsync(
        ulong? sinceRevision,
        CancellationToken ct = default)
    {
        if (Thread.CurrentThread.IsBackground)
        {
            ct.ThrowIfCancellationRequested();
            return ValueTask.FromResult(HandfastBridge.GetGuiSnapshotIfChanged(sinceRevision, DataDir));
        }
        return new ValueTask<GuiSnapshotIfChangedResult>(
            HandfastBridge.GetGuiSnapshotIfChangedAsync(sinceRevision, DataDir, ct));
    }

    public Task StartDaemonAsync(CancellationToken ct = default) =>
        HandfastBridge.StartDaemonAsync(DataDir, ct);

    public Task StopDaemonAsync(CancellationToken ct = default) =>
        HandfastBridge.StopDaemonAsync(DataDir, ct);

    public Task RestartDaemonAsync(CancellationToken ct = default) =>
        HandfastBridge.RestartDaemonAsync(DataDir, ct);

    public Task<string> PairRequestAsync(string deviceId, CancellationToken ct = default) =>
        HandfastBridge.PairRequestAsync(deviceId, DataDir, ct);

    public Task PairingDecisionAsync(string deviceId, bool accept, string fingerprint, CancellationToken ct = default) =>
        HandfastBridge.PairingDecisionAsync(deviceId, accept, fingerprint, DataDir, ct);

    public Task UnpairAsync(string deviceId, CancellationToken ct = default) =>
        HandfastBridge.UnpairAsync(deviceId, DataDir, ct);

    public Task PluginActionAsync(string deviceId, PluginActionPayload action, CancellationToken ct = default) =>
        HandfastBridge.PluginActionAsync(deviceId, action, DataDir, ct);

    public void SendRealtimePointer(string deviceId, RealtimePointerKind kind, int dx, int dy) =>
        HandfastBridge.SendRealtimePointer(deviceId, kind, dx, dy, DataDir);

    public Task<ulong> ShareFileAsync(string deviceId, string path, CancellationToken ct = default) =>
        HandfastBridge.ShareFileAsync(deviceId, path, DataDir, ct);

    public Task CancelTransferAsync(string deviceId, ulong transferId, CancellationToken ct = default) =>
        HandfastBridge.CancelTransferAsync(deviceId, transferId, DataDir, ct);

    public Task SetGlobalPluginEnabledAsync(string plugin, bool? enabled, CancellationToken ct = default) =>
        HandfastBridge.SetGlobalPluginEnabledAsync(plugin, enabled, DataDir, ct);

    public Task SetDevicePluginEnabledAsync(string deviceId, string plugin, bool? enabled, CancellationToken ct = default) =>
        HandfastBridge.SetDevicePluginEnabledAsync(deviceId, plugin, enabled, DataDir, ct);

    public Task<bool> SaveConfigAsync(SaveConfigRequest config, CancellationToken ct = default) =>
        HandfastBridge.SaveConfigAsync(config, DataDir, ct);

    public Task<SftpCredentials?> GetSftpCredentialsAsync(string deviceId, CancellationToken ct = default) =>
        HandfastBridge.GetSftpCredentialsAsync(deviceId, DataDir, ct);

    public Task<GuiPrefs> LoadGuiPrefsAsync(CancellationToken ct = default) =>
        HandfastBridge.LoadGuiPrefsAsync(DataDir, ct);

    public Task SaveGuiPrefsAsync(GuiPrefs prefs, CancellationToken ct = default) =>
        HandfastBridge.SaveGuiPrefsAsync(prefs, DataDir, ct);

    public Task<LogTailSnapshot> ReadLogTailAsync(ulong maxBytes = 65536, int maxLines = 400, CancellationToken ct = default) =>
        HandfastBridge.ReadLogTailAsync(maxBytes, maxLines, DataDir, ct);

    public Task<ServiceStatusInfo> QueryServiceAsync(CancellationToken ct = default) =>
        HandfastBridge.QueryServiceAsync(DataDir, ct);

    public Task<List<string>> InstallServiceAsync(CancellationToken ct = default) =>
        HandfastBridge.InstallServiceAsync(DataDir, ct);

    public Task UninstallServiceAsync(CancellationToken ct = default) =>
        HandfastBridge.UninstallServiceAsync(DataDir, ct);

    public Task<UpdateCheckInfo> CheckUpdatesAsync(CancellationToken ct = default) =>
        HandfastBridge.CheckUpdatesAsync(DataDir, ct);

    public Task<UpdateApplyInfo> ApplyUpdateAsync(CancellationToken ct = default) =>
        HandfastBridge.ApplyUpdateAsync(DataDir, ct);

    public Task<DoctorReport> RunDoctorAsync(CancellationToken ct = default) =>
        HandfastBridge.RunDoctorAsync(DataDir, ct);
}

/// <summary>
/// Deterministic in-memory <see cref="IDaemonBackend"/> adapter for headless testing of
/// <see cref="State.AppController"/> without native DLLs, sockets, or Win32 system tray threads.
/// </summary>
public sealed class InMemoryDaemonBackend : IDaemonBackend
{
    private readonly object _trayLock = new();
    private TaskCompletionSource? _trayWaiter;
    private bool _trayShutDown;
    private GuiSnapshotResult _snapshotResult = new() { DaemonState = "stopped" };
    private ulong _snapshotRevision = 1;

    public InMemoryDaemonBackend(string dataDir = @"C:\HandfastTest")
    {
        DataDir = dataDir;
    }

    public string DataDir { get; }

    // Programmable responses & error injection
    public bool TraySupported { get; set; } = true;

    public GuiSnapshotResult SnapshotResult
    {
        get => _snapshotResult;
        set
        {
            _snapshotResult = value;
            _snapshotRevision++;
        }
    }

    public ulong CurrentRevision => _snapshotRevision;
    public Exception? SnapshotException { get; set; }
    public GuiPrefs StoredPrefs { get; set; } = new();
    public LogTailSnapshot LogTail { get; set; } = new();
    public ServiceStatusInfo ServiceStatus { get; set; } = new();
    public UpdateCheckInfo UpdateCheck { get; set; } = new();
    public UpdateApplyInfo UpdateApply { get; set; } = new();
    public DoctorReport DoctorResult { get; set; } = new() { Healthy = true };
    public Exception? DoctorException { get; set; }
    public string NextPairVerificationKey { get; set; } = "A1B2C3D4";
    public ulong NextShareBytes { get; set; } = 4096;
    public Exception? ShareFileException { get; set; }
    public Func<string, string, CancellationToken, Task<ulong>>? ShareFileHook { get; set; }
    public bool SaveConfigRequiresRestart { get; set; }
    public Exception? SaveConfigException { get; set; }
    public Dictionary<string, SftpCredentials> SftpSecretsByDevice { get; } = new(StringComparer.Ordinal);
    public Queue<TrayEventDto> PendingTrayEvents { get; } = new();

    // Observable recorded mutations
    public List<TraySnapshotDto> TraySnapshots { get; } = [];
    public int TrayShutdownCount { get; private set; }
    public int StartDaemonCalls { get; private set; }
    public int StopDaemonCalls { get; private set; }
    public int RestartDaemonCalls { get; private set; }
    public List<(string DeviceId, bool Accept, string Fingerprint)> PairingDecisions { get; } = [];
    public List<string> UnpairedDevices { get; } = [];
    public List<(string DeviceId, string ActionJson)> DispatchedActions { get; } = [];
    public List<(string DeviceId, string Path)> SharedFiles { get; } = [];
    public List<(string DeviceId, ulong TransferId)> CancelledTransfers { get; } = [];
    public List<(string Plugin, bool? Enabled)> GlobalPluginUpdates { get; } = [];
    public List<(string DeviceId, string Plugin, bool? Enabled)> DevicePluginUpdates { get; } = [];
    public List<SaveConfigRequest> SavedConfigs { get; } = [];

    /// <summary>Enqueue a tray event and wake any parked <see cref="TrayWaitEventsAsync"/> listener immediately.</summary>
    public void EnqueueTrayEvent(TrayEventDto ev)
    {
        TaskCompletionSource? waiter;
        lock (_trayLock)
        {
            PendingTrayEvents.Enqueue(ev);
            waiter = _trayWaiter;
            _trayWaiter = null;
        }
        waiter?.TrySetResult();
    }

    public bool TrayStart(TraySnapshotDto snapshot)
    {
        lock (_trayLock)
        {
            _trayShutDown = false;
        }
        if (TraySupported)
        {
            TraySnapshots.Add(snapshot);
        }
        return TraySupported;
    }

    public void TrayUpdate(TraySnapshotDto snapshot) => TraySnapshots.Add(snapshot);

    public List<TrayEventDto> TrayDrainEvents()
    {
        lock (_trayLock)
        {
            return DrainPendingTrayEventsLocked();
        }
    }

    public async Task<TrayWaitResult> TrayWaitEventsAsync(ulong timeoutMs = 30_000, CancellationToken ct = default)
    {
        TaskCompletionSource waiter;
        lock (_trayLock)
        {
            if (PendingTrayEvents.Count > 0)
            {
                return new TrayWaitResult
                {
                    Events = DrainPendingTrayEventsLocked(),
                    Shutdown = _trayShutDown,
                };
            }
            if (_trayShutDown)
            {
                return new TrayWaitResult { Shutdown = true };
            }
            waiter = _trayWaiter ??= new TaskCompletionSource();
        }

        using CancellationTokenRegistration reg = ct.CanBeCanceled
            ? ct.Register(static s => ((TaskCompletionSource)s!).TrySetCanceled(), waiter)
            : default;

        await waiter.Task;

        lock (_trayLock)
        {
            return new TrayWaitResult
            {
                Events = DrainPendingTrayEventsLocked(),
                Shutdown = _trayShutDown,
            };
        }
    }

    public void TrayShutdown()
    {
        TrayShutdownCount++;
        TaskCompletionSource? waiter;
        lock (_trayLock)
        {
            _trayShutDown = true;
            waiter = _trayWaiter;
            _trayWaiter = null;
        }
        waiter?.TrySetResult();
    }

    private List<TrayEventDto> DrainPendingTrayEventsLocked()
    {
        var drained = new List<TrayEventDto>(PendingTrayEvents.Count);
        while (PendingTrayEvents.Count > 0)
        {
            drained.Add(PendingTrayEvents.Dequeue());
        }
        return drained;
    }

    public Task<GuiSnapshotResult> GetGuiSnapshotAsync(CancellationToken ct = default)
    {
        if (SnapshotException is not null)
        {
            return Task.FromException<GuiSnapshotResult>(SnapshotException);
        }
        return Task.FromResult(_snapshotResult);
    }

    public ValueTask<GuiSnapshotIfChangedResult> GetGuiSnapshotIfChangedAsync(
        ulong? sinceRevision,
        CancellationToken ct = default)
    {
        if (SnapshotException is not null)
        {
            return ValueTask.FromException<GuiSnapshotIfChangedResult>(SnapshotException);
        }

        ulong rev = _snapshotRevision;
        ulong uptime = _snapshotResult.Snapshot?.Status.UptimeSecs ?? 0;

        if (sinceRevision.HasValue
            && sinceRevision.Value == rev
            && string.Equals(_snapshotResult.DaemonState, "running", StringComparison.OrdinalIgnoreCase)
            && _snapshotResult.Snapshot is not null)
        {
            return ValueTask.FromResult(new GuiSnapshotIfChangedResult
            {
                DaemonState = "running",
                Revision = rev,
                UptimeSecs = uptime,
                Changed = false,
                Snapshot = null,
                LegacyFallback = _snapshotResult.LegacyFallback,
            });
        }

        return ValueTask.FromResult(new GuiSnapshotIfChangedResult
        {
            DaemonState = _snapshotResult.DaemonState,
            Error = _snapshotResult.Error,
            Revision = rev,
            UptimeSecs = uptime,
            Changed = true,
            Snapshot = _snapshotResult.Snapshot,
            LegacyFallback = _snapshotResult.LegacyFallback,
        });
    }

    public Task StartDaemonAsync(CancellationToken ct = default)
    {
        StartDaemonCalls++;
        return Task.CompletedTask;
    }

    public Task StopDaemonAsync(CancellationToken ct = default)
    {
        StopDaemonCalls++;
        SnapshotResult = new GuiSnapshotResult { DaemonState = "stopped" };
        return Task.CompletedTask;
    }

    public Task RestartDaemonAsync(CancellationToken ct = default)
    {
        RestartDaemonCalls++;
        return Task.CompletedTask;
    }

    public Task<string> PairRequestAsync(string deviceId, CancellationToken ct = default) =>
        Task.FromResult(NextPairVerificationKey);

    public Task PairingDecisionAsync(string deviceId, bool accept, string fingerprint, CancellationToken ct = default)
    {
        PairingDecisions.Add((deviceId, accept, fingerprint));
        return Task.CompletedTask;
    }

    public Task UnpairAsync(string deviceId, CancellationToken ct = default)
    {
        UnpairedDevices.Add(deviceId);
        return Task.CompletedTask;
    }

    public Task PluginActionAsync(string deviceId, PluginActionPayload action, CancellationToken ct = default)
    {
        string json = action.ToJsonString();
        lock (DispatchedActions)
        {
            DispatchedActions.Add((deviceId, json));
        }
        return Task.CompletedTask;
    }

    public void SendRealtimePointer(string deviceId, RealtimePointerKind kind, int dx, int dy)
    {
        string json = kind switch
        {
            RealtimePointerKind.Scroll => $"{{\"RemoteScroll\":{{\"dx\":{dx},\"dy\":{dy}}}}}",
            RealtimePointerKind.Presenter => $"{{\"PresenterPointer\":{{\"dx_milli\":{dx},\"dy_milli\":{dy}}}}}",
            _ => $"{{\"RemoteMove\":{{\"dx\":{dx},\"dy\":{dy}}}}}",
        };
        lock (DispatchedActions)
        {
            DispatchedActions.Add((deviceId, json));
        }
    }

    public Task<ulong> ShareFileAsync(string deviceId, string path, CancellationToken ct = default)
    {
        if (ct.IsCancellationRequested)
        {
            return Task.FromCanceled<ulong>(ct);
        }
        if (ShareFileHook is not null)
        {
            SharedFiles.Add((deviceId, path));
            return ShareFileHook(deviceId, path, ct);
        }
        SharedFiles.Add((deviceId, path));
        if (ShareFileException is not null)
        {
            return Task.FromException<ulong>(ShareFileException);
        }
        return Task.FromResult(NextShareBytes);
    }

    public Task CancelTransferAsync(string deviceId, ulong transferId, CancellationToken ct = default)
    {
        CancelledTransfers.Add((deviceId, transferId));
        return Task.CompletedTask;
    }

    public Task SetGlobalPluginEnabledAsync(string plugin, bool? enabled, CancellationToken ct = default)
    {
        GlobalPluginUpdates.Add((plugin, enabled));
        return Task.CompletedTask;
    }

    public Task SetDevicePluginEnabledAsync(string deviceId, string plugin, bool? enabled, CancellationToken ct = default)
    {
        DevicePluginUpdates.Add((deviceId, plugin, enabled));
        return Task.CompletedTask;
    }

    public Task<bool> SaveConfigAsync(SaveConfigRequest config, CancellationToken ct = default)
    {
        if (SaveConfigException is not null)
        {
            return Task.FromException<bool>(SaveConfigException);
        }
        SavedConfigs.Add(config);
        return Task.FromResult(SaveConfigRequiresRestart);
    }

    public Task<SftpCredentials?> GetSftpCredentialsAsync(string deviceId, CancellationToken ct = default)
    {
        SftpSecretsByDevice.TryGetValue(deviceId, out SftpCredentials? creds);
        return Task.FromResult(creds);
    }

    public Task<GuiPrefs> LoadGuiPrefsAsync(CancellationToken ct = default) =>
        Task.FromResult(StoredPrefs);

    public Task SaveGuiPrefsAsync(GuiPrefs prefs, CancellationToken ct = default)
    {
        StoredPrefs = prefs;
        return Task.CompletedTask;
    }

    public Task<LogTailSnapshot> ReadLogTailAsync(ulong maxBytes = 65536, int maxLines = 400, CancellationToken ct = default) =>
        Task.FromResult(LogTail);

    public Task<ServiceStatusInfo> QueryServiceAsync(CancellationToken ct = default) =>
        Task.FromResult(ServiceStatus);

    public List<string> InstallServiceNotes { get; set; } = ["Autostart registered."];

    public Task<List<string>> InstallServiceAsync(CancellationToken ct = default)
    {
        ServiceStatus = ServiceStatus with { Installed = true };
        return Task.FromResult(new List<string>(InstallServiceNotes));
    }

    public Task UninstallServiceAsync(CancellationToken ct = default)
    {
        ServiceStatus = ServiceStatus with { Installed = false };
        return Task.CompletedTask;
    }

    public Task<UpdateCheckInfo> CheckUpdatesAsync(CancellationToken ct = default) =>
        Task.FromResult(UpdateCheck);

    public Task<UpdateApplyInfo> ApplyUpdateAsync(CancellationToken ct = default) =>
        Task.FromResult(UpdateApply);

    public Task<DoctorReport> RunDoctorAsync(CancellationToken ct = default) =>
        DoctorException is not null
            ? Task.FromException<DoctorReport>(DoctorException)
            : Task.FromResult(DoctorResult);
}
