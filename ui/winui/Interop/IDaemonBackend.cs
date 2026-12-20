using System.Text.Json.Nodes;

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
    void TrayShutdown();

    Task<GuiSnapshotResult> GetGuiSnapshotAsync(CancellationToken ct = default);
    Task StartDaemonAsync(CancellationToken ct = default);
    Task StopDaemonAsync(CancellationToken ct = default);
    Task RestartDaemonAsync(CancellationToken ct = default);

    Task<string> PairRequestAsync(string deviceId, CancellationToken ct = default);
    Task PairingDecisionAsync(string deviceId, bool accept, string fingerprint, CancellationToken ct = default);
    Task UnpairAsync(string deviceId, CancellationToken ct = default);

    Task PluginActionAsync(string deviceId, JsonNode action, CancellationToken ct = default);
    Task<ulong> ShareFileAsync(string deviceId, string path, CancellationToken ct = default);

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
}

/// <summary>
/// Production <see cref="IDaemonBackend"/> adapter backed by the native Rust C-ABI bridge (<c>handfast_daemon.dll</c>).
/// </summary>
public sealed class HandfastBridgeBackend : IDaemonBackend
{
    public HandfastBridgeBackend(string? overrideDataDir = null)
    {
        DataDir = HandfastBridge.EffectiveDataDir(overrideDataDir);
    }

    public string DataDir { get; }

    public bool TrayStart(TraySnapshotDto snapshot) => HandfastBridge.TrayStart(snapshot, DataDir);
    public void TrayUpdate(TraySnapshotDto snapshot) => HandfastBridge.TrayUpdate(snapshot, DataDir);
    public List<TrayEventDto> TrayDrainEvents() => HandfastBridge.TrayDrainEvents(DataDir);
    public void TrayShutdown() => HandfastBridge.TrayShutdown(DataDir);

    public Task<GuiSnapshotResult> GetGuiSnapshotAsync(CancellationToken ct = default) =>
        HandfastBridge.GetGuiSnapshotAsync(DataDir, ct);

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

    public Task PluginActionAsync(string deviceId, JsonNode action, CancellationToken ct = default) =>
        HandfastBridge.PluginActionAsync(deviceId, action, DataDir, ct);

    public Task<ulong> ShareFileAsync(string deviceId, string path, CancellationToken ct = default) =>
        HandfastBridge.ShareFileAsync(deviceId, path, DataDir, ct);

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
}

/// <summary>
/// Deterministic in-memory <see cref="IDaemonBackend"/> adapter for headless testing of
/// <see cref="State.AppController"/> without native DLLs, sockets, or Win32 system tray threads.
/// </summary>
public sealed class InMemoryDaemonBackend : IDaemonBackend
{
    public InMemoryDaemonBackend(string dataDir = @"C:\HandfastTest")
    {
        DataDir = dataDir;
    }

    public string DataDir { get; }

    // Programmable responses & error injection
    public bool TraySupported { get; set; } = true;
    public GuiSnapshotResult SnapshotResult { get; set; } = new() { DaemonState = "stopped" };
    public Exception? SnapshotException { get; set; }
    public GuiPrefs StoredPrefs { get; set; } = new();
    public LogTailSnapshot LogTail { get; set; } = new();
    public ServiceStatusInfo ServiceStatus { get; set; } = new();
    public UpdateCheckInfo UpdateCheck { get; set; } = new();
    public UpdateApplyInfo UpdateApply { get; set; } = new();
    public string NextPairVerificationKey { get; set; } = "A1B2C3D4";
    public ulong NextShareBytes { get; set; } = 4096;
    public Exception? ShareFileException { get; set; }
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
    public List<(string Plugin, bool? Enabled)> GlobalPluginUpdates { get; } = [];
    public List<(string DeviceId, string Plugin, bool? Enabled)> DevicePluginUpdates { get; } = [];
    public List<SaveConfigRequest> SavedConfigs { get; } = [];

    public bool TrayStart(TraySnapshotDto snapshot)
    {
        if (TraySupported)
        {
            TraySnapshots.Add(snapshot);
        }
        return TraySupported;
    }

    public void TrayUpdate(TraySnapshotDto snapshot) => TraySnapshots.Add(snapshot);

    public List<TrayEventDto> TrayDrainEvents()
    {
        var drained = new List<TrayEventDto>(PendingTrayEvents.Count);
        while (PendingTrayEvents.Count > 0)
        {
            drained.Add(PendingTrayEvents.Dequeue());
        }
        return drained;
    }

    public void TrayShutdown() => TrayShutdownCount++;

    public Task<GuiSnapshotResult> GetGuiSnapshotAsync(CancellationToken ct = default)
    {
        if (SnapshotException is not null)
        {
            return Task.FromException<GuiSnapshotResult>(SnapshotException);
        }
        return Task.FromResult(SnapshotResult);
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

    public Task PluginActionAsync(string deviceId, JsonNode action, CancellationToken ct = default)
    {
        DispatchedActions.Add((deviceId, action.ToJsonString()));
        return Task.CompletedTask;
    }

    public Task<ulong> ShareFileAsync(string deviceId, string path, CancellationToken ct = default)
    {
        SharedFiles.Add((deviceId, path));
        if (ShareFileException is not null)
        {
            return Task.FromException<ulong>(ShareFileException);
        }
        return Task.FromResult(NextShareBytes);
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

    public Task<List<string>> InstallServiceAsync(CancellationToken ct = default)
    {
        ServiceStatus = ServiceStatus with { Installed = true };
        return Task.FromResult<List<string>>(["Autostart registered."]);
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
}
