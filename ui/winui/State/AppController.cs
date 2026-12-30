using Handfast.WinUI.Interop;
using Microsoft.UI.Xaml;
using System.IO;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Threading.Channels;
using Windows.ApplicationModel.DataTransfer;

namespace Handfast.WinUI.State;

/// <summary>
/// Resolved 31-plugin inclusion and override state for either Global Defaults or a specific Paired Device.
/// </summary>
public readonly record struct ResolvedPluginRow(
    PluginSlotStatus Slot,
    bool EffectiveEnabled,
    bool? ExplicitOverride,
    bool? GlobalOverride);

/// <summary>
/// Deep client state coordinator, non-blocking <see cref="IDaemonBackend"/> polling engine,
/// system-tray event dispatcher, 31-plugin override resolver, and ephemeral secret custodian.
/// </summary>
public sealed class AppController
{
    private const int MaxToasts = 5;
    private const int MaxTransferHistory = 50;

    private readonly record struct RealtimeInputEvent(
        RealtimePointerKind Kind,
        string DeviceId,
        int Dx,
        int Dy);

    private readonly IDaemonBackend _backend;
    private readonly IUiDispatcher _dispatcher;
    private readonly IUiTimer _pollTimer;
    private readonly IUiTimer _toastTimer;
    private Channel<RealtimeInputEvent>? _realtimeChannel;
    private readonly CancellationTokenSource _shutdownCts = new();
    private readonly HashSet<string> _seenPairingPrompts = new(StringComparer.Ordinal);
    private readonly Action _dispatchStateChanged;
    private readonly Action _dispatchUptimeChanged;
    private readonly Action _dispatchToastsChanged;
    private readonly Action _dispatchLogsChanged;

    private int _pollInFlightFlag;
    private int _autoStartInFlightFlag;
    private int _consecutiveAutoStartFailures;
    private long _nextAutoStartAllowedTickMs;
    private int _consecutiveUnchangedPolls;
    private bool _daemonSupervisionActive;
    private bool _logRefreshInFlight;
    private bool _hasLoadedLogs;
    private bool _hasShutDown;
    private bool _trayPumpStarted;
    private ulong? _lastDaemonRevision;
    private ulong _nextToastId;
    private ulong _nextTransferHistoryId;
    private TraySnapshotDto? _lastTraySnapshot;
    private CancellationTokenSource? _shareBatchCts;

    public AppController(IDaemonBackend? backend = null, IUiDispatcher? dispatcher = null)
    {
        _backend = backend ?? new HandfastBridge();
        _dispatcher = dispatcher ?? new WinUiDispatcher();
        DataDir = _backend.DataDir;

        _dispatchStateChanged = () => StateChanged?.Invoke();
        _dispatchUptimeChanged = () => UptimeChanged?.Invoke();
        _dispatchToastsChanged = () => ToastsChanged?.Invoke();
        _dispatchLogsChanged = () => LogsChanged?.Invoke();

        _pollTimer = _dispatcher.CreateBackgroundTimer(TimeSpan.FromMilliseconds(1000));
        _pollTimer.Tick += OnPollTimerTick;

        // On-demand toast expiry timer: stays STOPPED (0 ticks/hr) whenever _toasts.Count == 0.
        _toastTimer = _dispatcher.CreateRepeatingTimer(TimeSpan.FromMilliseconds(250));
        _toastTimer.Tick += OnToastTimerTick;
    }

    // -----------------------------------------------------------------------
    // Events
    // -----------------------------------------------------------------------

    public event Action? StateChanged;
    /// <summary>Lightweight 1-second uptime-only notification when daemon revision is unchanged.</summary>
    public event Action? UptimeChanged;
    public event Action? ToastsChanged;
    public event Action? LogsChanged;
    public event Action<NavWorkspace>? WorkspaceRequested;
    public event Action<ElementTheme>? ThemeRequested;
    public event Action<bool>? WindowVisibilityRequested;
    public event Action? QuitRequested;
    public event Action<string>? OpenShareFilePickerRequested;

    // -----------------------------------------------------------------------
    // Core Daemon, Device & Lifecycle Properties
    // -----------------------------------------------------------------------

    public string DataDir { get; }
    public DaemonConnectionKind ConnectionKind { get; private set; } = DaemonConnectionKind.Connecting;
    public string? ConnectionError { get; private set; }
    public GuiSnapshot? Snapshot { get; private set; }
    public GuiPrefs Prefs { get; private set; } = new();
    public bool AdvancedMode => Prefs.AdvancedMode;

    /// <summary>
    /// <see langword="true"/> only after the user explicitly stops the daemon from the UI or system tray;
    /// while <see langword="false"/>, the app keeps the background daemon running automatically.
    /// </summary>
    public bool DaemonExplicitlyStopped { get; private set; }

    public static TimeSpan ComputeAutoStartRetryDelay(int consecutiveFailures) =>
        consecutiveFailures switch
        {
            <= 0 => TimeSpan.FromSeconds(3),
            1 => TimeSpan.FromSeconds(10),
            _ => TimeSpan.FromSeconds(30),
        };

    public bool TraySupported { get; private set; }
    public bool WindowVisible { get; private set; } = true;
    public bool IsQuitting { get; private set; }

    public NavWorkspace ActiveWorkspace { get; private set; } = NavWorkspace.Overview;
    public string? SelectedDeviceId { get; private set; }

    private readonly List<ToastNotification> _toasts = [];
    public IReadOnlyList<ToastNotification> Toasts => _toasts;

    // -----------------------------------------------------------------------
    // Persistent Per-Workspace State
    // -----------------------------------------------------------------------

    // View 2: Devices & Pairing
    public string DevicesSearch { get; set; } = string.Empty;
    public string CustomPingMessage { get; set; } = string.Empty;
    public string? ConfirmUnpairDeviceId { get; set; }
    public Dictionary<string, string> OutboundSasKeys { get; } = new(StringComparer.Ordinal);

    // View 3: Share & Transfers
    public string ShareTextDraft { get; set; } = string.Empty;
    public string ShareUrlDraft { get; set; } = string.Empty;
    public int ActiveOutboundShares { get; private set; }
    public bool CanCancelShareBatch =>
        ActiveOutboundShares > 0 && _shareBatchCts is { IsCancellationRequested: false };
    private readonly List<TransferHistoryEntry> _transferHistory = [];
    public IReadOnlyList<TransferHistoryEntry> TransferHistory => _transferHistory;
    private readonly List<string> _hoveredDropFiles = [];
    public IReadOnlyList<string> HoveredDropFiles => _hoveredDropFiles;

    // View 4: Notifications & SMS
    public MessagingTab ActiveMessagingTab { get; set; } = MessagingTab.Notifications;
    public string NotifSearch { get; set; } = string.Empty;
    public Dictionary<string, string> ReplyDrafts { get; } = new(StringComparer.Ordinal);
    public string SmsSearch { get; set; } = string.Empty;
    public long? SelectedSmsThreadId { get; set; }
    public string SmsComposeAddresses { get; set; } = string.Empty;
    public string SmsComposeSubId { get; set; } = string.Empty;
    public string SmsComposeBody { get; set; } = string.Empty;

    // View 5: Media, Volume, Commands, SFTP & Contacts
    public MediaSection ActiveMediaSection { get; set; } = MediaSection.All;
    public string? SelectedMprisPlayer { get; set; }
    public string ContactsSearch { get; set; } = string.Empty;
    public string? CachedSftpDeviceId { get; private set; }
    public SftpCredentials? CachedSftpCredentials { get; private set; }
    public bool RevealSftpPassword { get; set; }

    // View 6: Remote Input & Presentation
    public bool PresenterMode { get; set; }
    public string RemoteKeyText { get; set; } = string.Empty;
    public bool ModCtrl { get; set; }
    public bool ModAlt { get; set; }
    public bool ModShift { get; set; }
    public bool ModSuper { get; set; }

    // View 7: 31-Plugin Feature Inclusions (`null` = Global Defaults)
    public string? PluginScopeDeviceId { get; set; }
    public string PluginsSearch { get; set; } = string.Empty;
    public PluginCategory ActivePluginCategory { get; set; } = PluginCategory.All;
    public PluginStatusFilter ActivePluginStatusFilter { get; set; } = PluginStatusFilter.All;
    public HashSet<string> ExpandedPluginPackets { get; } = new(StringComparer.Ordinal);

    // View 8: Settings, Service, Firewall, Updates & Live Logs
    public ConfigDraft Draft { get; } = new();
    public bool RestartRequired { get; set; }
    public ServiceStatusInfo? ServiceInfo { get; private set; }
    public string? ServiceError { get; private set; }
    public bool CheckingUpdates { get; private set; }
    public bool ApplyingUpdate { get; private set; }
    public UpdateCheckInfo? LastUpdateCheck { get; private set; }
    public string? UpdateCheckError { get; private set; }
    public UpdateApplyInfo? LastUpdateApplied { get; private set; }
    public string? UpdateApplyError { get; private set; }

    public LogTailSnapshot LogSnapshot { get; private set; } = new();
    public LogLevelFilter ActiveLogLevel { get; set; } = LogLevelFilter.All;
    private readonly List<string> _pendingSendToFiles = [];

    public IReadOnlyList<string> PendingSendToFiles => _pendingSendToFiles;

    public string LogSearch { get; set; } = string.Empty;
    public bool LogAutoScroll { get; set; } = true;

    // -----------------------------------------------------------------------
    // Domain Rules Consolidated on AppController's Deepened Interface
    // -----------------------------------------------------------------------

    public PairedDevice? ResolveActiveDevice()
    {
        GuiSnapshot? snap = Snapshot;
        if (snap is null)
        {
            return null;
        }
        List<PairedDevice> paired = snap.Status.Paired;
        if (paired.Count == 0)
        {
            return null;
        }
        if (!string.IsNullOrEmpty(SelectedDeviceId))
        {
            for (int i = 0; i < paired.Count; i++)
            {
                PairedDevice candidate = paired[i];
                if (string.Equals(candidate.DeviceId, SelectedDeviceId, StringComparison.Ordinal))
                {
                    return candidate;
                }
            }
        }
        for (int i = 0; i < paired.Count; i++)
        {
            if (paired[i].Connected)
            {
                return paired[i];
            }
        }
        return paired[0];
    }

    public PairedDevice? ConnectedActiveDevice
    {
        get
        {
            PairedDevice? dev = ResolveActiveDevice();
            return dev is { Connected: true } ? dev : null;
        }
    }

    public DeviceTelemetry? ActiveTelemetry
    {
        get
        {
            PairedDevice? dev = ResolveActiveDevice();
            return dev is not null ? Snapshot?.TelemetryFor(dev.DeviceId) : null;
        }
    }

    /// <summary>
    /// Resolve effective 31-plugin inclusion and override precedence for the active or specified scope.
    /// </summary>
    public IReadOnlyList<ResolvedPluginRow> ResolvePluginRows(string? scopeDeviceId = null) =>
        ResolvePluginRows(Snapshot, scopeDeviceId ?? PluginScopeDeviceId);

    /// <summary>
    /// Memoized 31-plugin override precedence resolver across Global Defaults, Per-Device overrides,
    /// live session telemetry, and host OS desktop adapter support.
    /// </summary>
    public static IReadOnlyList<ResolvedPluginRow> ResolvePluginRows(GuiSnapshot? snap, string? scopeDeviceId)
    {
        if (snap is null)
        {
            return [];
        }

        if (string.IsNullOrEmpty(scopeDeviceId))
        {
            IReadOnlyList<ResolvedPluginRow>? cachedGlobal = Volatile.Read(ref snap.CachedGlobalPluginRows);
            if (cachedGlobal is not null)
            {
                return cachedGlobal;
            }

            IReadOnlyList<ResolvedPluginRow> computedGlobal = ComputePluginRowsUncached(snap, null);
            Volatile.Write(ref snap.CachedGlobalPluginRows, computedGlobal);
            return computedGlobal;
        }

        CachedDevicePluginRowsEntry? cachedDev = Volatile.Read(ref snap.CachedDevicePluginRows);
        if (cachedDev is not null
            && string.Equals(cachedDev.ScopeDeviceId, scopeDeviceId, StringComparison.Ordinal))
        {
            return cachedDev.Rows;
        }

        IReadOnlyList<ResolvedPluginRow> computedDevice = ComputePluginRowsUncached(snap, scopeDeviceId);
        Volatile.Write(ref snap.CachedDevicePluginRows, new CachedDevicePluginRowsEntry(scopeDeviceId, computedDevice));
        return computedDevice;
    }

    /// <summary>
    /// Zero-LINQ direct 31-plugin resolution loop (also callable directly for cold-path benchmarking).
    /// </summary>
    [MethodImpl(MethodImplOptions.AggressiveOptimization)]
    public static ResolvedPluginRow[] ComputePluginRowsUncached(
        GuiSnapshot snap,
        string? scopeDeviceId)
    {
        ReadOnlySpan<Pair<string, bool>> globalOverrides = CollectionsMarshal.AsSpan(snap.GlobalPluginOverrides);

        if (string.IsNullOrEmpty(scopeDeviceId))
        {
            ReadOnlySpan<PluginSlotStatus> roster = CollectionsMarshal.AsSpan(snap.RosterPlugins);
            int count = roster.Length;
            if (count == 0)
            {
                return [];
            }

            var rows = new ResolvedPluginRow[count];
            for (int i = 0; i < count; i++)
            {
                PluginSlotStatus slot = roster[i];
                bool? globalOv = FindOverride(globalOverrides, slot.Name);
                bool effective = (globalOv ?? slot.Enabled) && slot.DesktopSupported;
                rows[i] = new ResolvedPluginRow(slot, effective, globalOv, globalOv);
            }
            return rows;
        }

        DeviceTelemetry? liveTel = snap.TelemetryFor(scopeDeviceId);
        List<PluginSlotStatus> baseSlots = liveTel is { Plugins.Count: > 0 }
            ? liveTel.Plugins
            : snap.RosterPlugins;
        ReadOnlySpan<PluginSlotStatus> slots = CollectionsMarshal.AsSpan(baseSlots);
        int slotCount = slots.Length;
        if (slotCount == 0)
        {
            return [];
        }

        List<Pair<string, bool>>? deviceOverridesList = snap.DeviceOverridesListFor(scopeDeviceId);
        ReadOnlySpan<Pair<string, bool>> deviceOverrides = deviceOverridesList is not null
            ? CollectionsMarshal.AsSpan(deviceOverridesList)
            : default;

        var resolved = new ResolvedPluginRow[slotCount];
        bool hasLiveTel = liveTel is not null;
        for (int i = 0; i < slotCount; i++)
        {
            PluginSlotStatus slot = slots[i];
            string name = slot.Name;
            bool? devOv = FindOverride(deviceOverrides, name);
            bool? globalOv = FindOverride(globalOverrides, name);
            bool effective = hasLiveTel
                ? slot.Enabled
                : ((devOv ?? globalOv ?? slot.Enabled) && slot.DesktopSupported);
            resolved[i] = new ResolvedPluginRow(slot, effective, devOv, globalOv);
        }
        return resolved;
    }

    private static bool? FindOverride(ReadOnlySpan<Pair<string, bool>> overrides, string pluginName)
    {
        for (int i = 0; i < overrides.Length; i++)
        {
            if (string.Equals(overrides[i].First, pluginName, StringComparison.Ordinal))
            {
                return overrides[i].Second;
            }
        }
        return null;
    }

    /// <summary>
    /// Validate that a share URL uses an allowed safe scheme (<c>https://</c>, <c>http://</c>, or <c>mailto:</c>)
    /// and carries a non-empty target after the scheme prefix.
    /// </summary>
    public static bool IsAllowedShareUrl(string? url)
    {
        string trimmed = (url ?? string.Empty).Trim();
        if (trimmed.StartsWith("https://", StringComparison.OrdinalIgnoreCase))
        {
            return !string.IsNullOrWhiteSpace(trimmed["https://".Length..]);
        }
        if (trimmed.StartsWith("http://", StringComparison.OrdinalIgnoreCase))
        {
            return !string.IsNullOrWhiteSpace(trimmed["http://".Length..]);
        }
        if (trimmed.StartsWith("mailto:", StringComparison.OrdinalIgnoreCase))
        {
            return !string.IsNullOrWhiteSpace(trimmed["mailto:".Length..]);
        }
        return false;
    }

    /// <summary>
    /// Parse and validate SMS compose fields (comma-separated recipients, optional integer SIM <c>subID</c>,
    /// and non-empty message body).
    /// </summary>
    public static bool TryParseSmsCompose(
        string? rawAddresses,
        string? rawSubId,
        string? rawBody,
        out List<string> addresses,
        out long? subId,
        out string trimmedBody,
        out string? subIdError)
    {
        addresses = (rawAddresses ?? string.Empty)
            .Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
            .Where(s => !string.IsNullOrEmpty(s))
            .ToList();

        trimmedBody = (rawBody ?? string.Empty).Trim();

        string subTrimmed = (rawSubId ?? string.Empty).Trim();
        if (string.IsNullOrEmpty(subTrimmed))
        {
            subId = null;
            subIdError = null;
        }
        else if (long.TryParse(subTrimmed, out long parsed))
        {
            subId = parsed;
            subIdError = null;
        }
        else
        {
            subId = null;
            subIdError = "SIM subID must be an integer or blank.";
        }

        return subIdError is null && addresses.Count > 0 && !string.IsNullOrEmpty(trimmedBody);
    }

    // -----------------------------------------------------------------------
    // Startup, Tray & Window Lifecycle
    // -----------------------------------------------------------------------

    public async Task InitializeAsync(
        bool cliMinimized,
        IReadOnlyList<string>? initialSendToPaths = null)
    {
        try
        {
            Prefs = await _backend.LoadGuiPrefsAsync();
        }
        catch (Exception ex)
        {
            Prefs = new GuiPrefs();
            PushWarningToast("Default Settings Loaded", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't read saved preferences, using defaults."));
        }

        RaiseOnUi(ThemeRequested, FormattingHelpers.ThemeToElementTheme(Prefs.Theme));

        try
        {
            TraySupported = _backend.TrayStart(BuildTraySnapshot());
        }
        catch
        {
            TraySupported = false;
            PushWarningToast("System Tray Unavailable", "Window controls will be used instead of the tray icon.");
        }

        bool hasSendTo = initialSendToPaths is { Count: > 0 };
        bool startHidden = !hasSendTo && (cliMinimized || Prefs.StartMinimized) && TraySupported;
        WindowVisible = !startHidden;
        RaiseOnUi(WindowVisibilityRequested, WindowVisible);
        UpdatePollTimerCadence();
        SyncTray();

        _pollTimer.Start();
        if (TraySupported && !_trayPumpStarted)
        {
            _trayPumpStarted = true;
            _ = PumpTrayEventsAsync(_shutdownCts.Token);
        }

        await RefreshSnapshotAsync();
        if (ShouldPollLogsNow())
        {
            _ = RefreshLogsAsync();
        }
        if (WindowVisible && ActiveWorkspace == NavWorkspace.Settings)
        {
            _ = RefreshServiceStatusAsync();
        }

        _daemonSupervisionActive = true;
        if (!DaemonExplicitlyStopped && ConnectionKind == DaemonConnectionKind.Stopped)
        {
            await EnsureDaemonRunningAsync();
        }

        if (hasSendTo && initialSendToPaths is not null)
        {
            await HandleSendToFilesAsync(initialSendToPaths);
        }
    }

    public void SetWindowVisible(bool visible)
    {
        if (!visible)
        {
            // Mask revealed SFTP password immediately upon hiding to tray.
            RevealSftpPassword = false;
        }

        WindowVisible = visible;
        ResetIdlePollBackoff();
        RaiseOnUi(WindowVisibilityRequested, visible);
        SyncTray();
        if (visible)
        {
            RaiseStateChanged();
            _ = RefreshSnapshotAsync();
            if (ShouldPollLogsNow())
            {
                _ = RefreshLogsAsync();
            }
        }
    }

    private bool ShouldPollLogsNow() =>
        WindowVisible && ActiveWorkspace == NavWorkspace.Settings && AdvancedMode;

    private void RaiseStateChanged()
    {
        if (StateChanged is not null)
        {
            _dispatcher.Enqueue(_dispatchStateChanged);
        }
    }

    private void RaiseUptimeChanged()
    {
        if (UptimeChanged is not null)
        {
            _dispatcher.Enqueue(_dispatchUptimeChanged);
        }
    }

    private void RaiseToastsChanged()
    {
        if (ToastsChanged is not null)
        {
            _dispatcher.Enqueue(_dispatchToastsChanged);
        }
    }

    private void RaiseLogsChanged()
    {
        if (LogsChanged is not null)
        {
            _dispatcher.Enqueue(_dispatchLogsChanged);
        }
    }

    private void RaiseOnUi<T>(Action<T>? handler, T arg)
    {
        if (handler is null)
        {
            return;
        }
        _dispatcher.Enqueue(() => handler(arg));
    }

    public void RequestQuit()
    {
        if (IsQuitting)
        {
            return;
        }
        IsQuitting = true;
        ShutdownOnWindowClosed();
        if (QuitRequested is not null)
        {
            _dispatcher.Enqueue(QuitRequested);
        }
    }

    public void ShutdownOnWindowClosed()
    {
        if (_hasShutDown)
        {
            return;
        }
        _hasShutDown = true;
        _pollTimer.Stop();
        _toastTimer.Stop();
        Volatile.Read(ref _realtimeChannel)?.Writer.TryComplete();
        _shareBatchCts?.Cancel();
        _shutdownCts.Cancel();
        ClearCachedSftpSecret(notify: false);
        _backend.TrayShutdown();
    }

    private void ResetIdlePollBackoff()
    {
        Volatile.Write(ref _consecutiveUnchangedPolls, 0);
        UpdatePollTimerCadence();
    }

    private void AdvanceIdlePollBackoff(GuiSnapshot snap)
    {
        if (snap.Status.Transfers.Count > 0 || ActiveOutboundShares > 0)
        {
            if (Volatile.Read(ref _consecutiveUnchangedPolls) != 0)
            {
                ResetIdlePollBackoff();
            }
            return;
        }

        int streak = Interlocked.Increment(ref _consecutiveUnchangedPolls);
        if (streak is 2 or 3 or 4 or 6)
        {
            UpdatePollTimerCadence();
        }
    }

    private void UpdatePollTimerCadence()
    {
        int streak = Volatile.Read(ref _consecutiveUnchangedPolls);
        ulong ms;
        if (WindowVisible)
        {
            ulong baseMs = Math.Clamp(Prefs.PollMsVisible, 250UL, 10_000UL);
            ms = streak >= 6
                ? Math.Max(baseMs, Math.Min(4_000UL, baseMs * 4UL))
                : (streak >= 3
                    ? Math.Max(baseMs, Math.Min(2_500UL, (baseMs * 5UL) / 2UL))
                    : baseMs);
        }
        else
        {
            ulong baseMs = Math.Clamp(Prefs.PollMsHidden, 500UL, 30_000UL);
            ms = streak >= 4
                ? Math.Max(baseMs, Math.Min(15_000UL, baseMs * 5UL))
                : (streak >= 2
                    ? Math.Max(baseMs, Math.Min(10_000UL, (baseMs * 10UL) / 3UL))
                    : baseMs);
        }

        TimeSpan desired = TimeSpan.FromMilliseconds(ms);
        if (_pollTimer.Interval != desired)
        {
            _pollTimer.Interval = desired;
        }
    }

    // -----------------------------------------------------------------------
    // Navigation, Device Selection & Drag-Drop Hover
    // -----------------------------------------------------------------------

    public void NavigateTo(NavWorkspace workspace)
    {
        bool changed = ActiveWorkspace != workspace;
        ActiveWorkspace = workspace;
        if (changed && WindowVisible)
        {
            ResetIdlePollBackoff();
        }
        RaiseOnUi(WorkspaceRequested, workspace);
        if (changed)
        {
            RaiseStateChanged();
        }
        if (workspace == NavWorkspace.Settings)
        {
            if (ShouldPollLogsNow())
            {
                _ = RefreshLogsAsync();
            }
            if (ServiceInfo is null)
            {
                _ = RefreshServiceStatusAsync();
            }
        }
    }

    public void SelectDevice(string? deviceId)
    {
        if (string.Equals(SelectedDeviceId, deviceId, StringComparison.Ordinal))
        {
            return;
        }
        SelectedDeviceId = deviceId;
        PruneStaleSftpCredentials();
        RaiseStateChanged();
    }

    public void JumpToShareFiles(string deviceId)
    {
        SelectDevice(deviceId);
        NavigateTo(NavWorkspace.Share);
        RaiseOnUi(OpenShareFilePickerRequested, deviceId);
    }

    public void JumpToPluginsForDevice(string deviceId)
    {
        SelectDevice(deviceId);
        PluginScopeDeviceId = deviceId;
        NavigateTo(NavWorkspace.Plugins);
        RaiseStateChanged();
    }

    public void JumpToComposeSms(string deviceId, string address)
    {
        SelectDevice(deviceId);
        ActiveMessagingTab = MessagingTab.Sms;
        SmsComposeAddresses = address;
        NavigateTo(NavWorkspace.Messaging);
        RaiseStateChanged();
    }

    public void SetHoveredDropFiles(IEnumerable<string>? fileNames)
    {
        _hoveredDropFiles.Clear();
        if (fileNames is not null)
        {
            foreach (string name in fileNames)
            {
                if (!string.IsNullOrWhiteSpace(name))
                {
                    _hoveredDropFiles.Add(name);
                }
            }
        }
        RaiseStateChanged();
    }

    public void NotifyViewMutated() => RaiseStateChanged();

    // -----------------------------------------------------------------------
    // Clipboard Helper
    // -----------------------------------------------------------------------

    public void CopyToClipboard(string text, string? toastConfirmation = null)
    {
        try
        {
            var pkg = new DataPackage();
            pkg.SetText(text ?? string.Empty);
            Clipboard.SetContent(pkg);
            Clipboard.Flush();
            if (!string.IsNullOrWhiteSpace(toastConfirmation))
            {
                PushSuccessToast("Copied", toastConfirmation);
            }
        }
        catch (Exception ex)
        {
            PushErrorToast("Clipboard Error", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't copy to clipboard."));
        }
    }

    public async Task<string?> ReadClipboardTextAsync()
    {
        try
        {
            DataPackageView view = Clipboard.GetContent();
            if (view.Contains(StandardDataFormats.Text))
            {
                string text = await view.GetTextAsync();
                return text;
            }
            PushWarningToast("Clipboard Empty", "Nothing to paste from your clipboard.");
            return null;
        }
        catch (Exception ex)
        {
            PushErrorToast("Clipboard Error", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't read your clipboard."));
            return null;
        }
    }

    // -----------------------------------------------------------------------
    // Periodic Snapshot Polling, On-Demand Toast Timer & Event-Driven Tray Pump
    // -----------------------------------------------------------------------

    private void OnPollTimerTick()
    {
        _ = RefreshSnapshotAsync();
        if (ShouldPollLogsNow())
        {
            _ = RefreshLogsAsync();
        }
    }

    private void OnToastTimerTick() => PruneExpiredToasts();

    private async Task PumpTrayEventsAsync(CancellationToken ct)
    {
        while (!ct.IsCancellationRequested && !IsQuitting && !_hasShutDown)
        {
            TrayWaitResult waitResult;
            try
            {
                waitResult = await _backend.TrayWaitEventsAsync(30_000, ct);
            }
            catch (OperationCanceledException)
            {
                break;
            }
            catch
            {
                try
                {
                    await Task.Delay(500, ct);
                }
                catch (OperationCanceledException)
                {
                    break;
                }
                continue;
            }

            if (waitResult.Events.Count > 0)
            {
                List<TrayEventDto> batch = waitResult.Events;
                _dispatcher.Enqueue(() =>
                {
                    for (int i = 0; i < batch.Count; i++)
                    {
                        HandleTrayEvent(batch[i]);
                    }
                });
            }

            if (waitResult.Shutdown)
            {
                break;
            }
        }
    }

    private void HandleTrayEvent(TrayEventDto ev)
    {
        switch (ev.Kind)
        {
            case "toggle_window":
                SetWindowVisible(!WindowVisible);
                break;
            case "show_window":
                SetWindowVisible(true);
                break;
            case "hide_window":
                SetWindowVisible(false);
                break;
            case "start_daemon":
                _ = StartDaemonAsync();
                break;
            case "stop_daemon":
                _ = StopDaemonAsync();
                break;
            case "open_incoming":
                string? dir = Snapshot?.Status.IncomingDir;
                if (!WindowInterop.OpenFolderInExplorer(dir))
                {
                    PushWarningToast("Folder Not Ready", "Downloads folder hasn't been created yet.");
                }
                break;
            case "accept_pairing":
                if (!string.IsNullOrEmpty(ev.DeviceId) && !string.IsNullOrEmpty(ev.Fingerprint))
                {
                    _ = DecidePairingAsync(ev.DeviceId, accept: true, ev.Fingerprint);
                }
                break;
            case "reject_pairing":
                if (!string.IsNullOrEmpty(ev.DeviceId) && !string.IsNullOrEmpty(ev.Fingerprint))
                {
                    _ = DecidePairingAsync(ev.DeviceId, accept: false, ev.Fingerprint);
                }
                break;
            case "ping_device":
                if (!string.IsNullOrEmpty(ev.DeviceId))
                {
                    _ = ExecutePluginActionAsync(ev.DeviceId, PluginActions.Ping(), "Sent Ping from system tray.");
                }
                break;
            case "ring_device":
                if (!string.IsNullOrEmpty(ev.DeviceId))
                {
                    _ = ExecutePluginActionAsync(ev.DeviceId, PluginActions.FindMyPhone(), "Ringing device...");
                }
                break;
            case "send_to_files":
                if (ev.Paths is { Count: > 0 })
                {
                    _ = HandleSendToFilesAsync(ev.Paths);
                }
                break;
            case "quit":
                RequestQuit();
                break;
        }
    }

    public async Task RefreshAllAsync()
    {
        ResetIdlePollBackoff();
        await RefreshSnapshotAsync(forceFull: true);
        if (ShouldPollLogsNow())
        {
            await RefreshLogsAsync();
        }
        if (ActiveWorkspace == NavWorkspace.Settings)
        {
            await RefreshServiceStatusAsync();
        }
    }

    public Task RefreshSnapshotAsync() => RefreshSnapshotAsync(forceFull: false);

    public async Task RefreshSnapshotAsync(bool forceFull)
    {
        if (IsQuitting || Interlocked.CompareExchange(ref _pollInFlightFlag, 1, 0) != 0)
        {
            return;
        }
        try
        {
            GuiSnapshot? currentSnap = Snapshot;
            ulong? sinceRev = (!forceFull
                && ConnectionKind == DaemonConnectionKind.Running
                && currentSnap is not null)
                ? _lastDaemonRevision
                : null;

            GuiSnapshotIfChangedResult res = await _backend
                .GetGuiSnapshotIfChangedAsync(sinceRev, _shutdownCts.Token)
                .ConfigureAwait(false);

            // Detect external daemon restart where a new PID reset its revision counter to the same number.
            if (!res.Changed
                && string.Equals(res.DaemonState, "running", StringComparison.OrdinalIgnoreCase)
                && currentSnap is not null
                && res.UptimeSecs < currentSnap.Status.UptimeSecs)
            {
                _lastDaemonRevision = null;
                res = await _backend
                    .GetGuiSnapshotIfChangedAsync(null, _shutdownCts.Token)
                    .ConfigureAwait(false);
            }

            if (!res.Changed
                && string.Equals(res.DaemonState, "running", StringComparison.OrdinalIgnoreCase)
                && currentSnap is not null
                && ConnectionKind == DaemonConnectionKind.Running)
            {
                // Zero-deserialization, zero-UI-thread-wakeup steady-state idle fast path!
                if (res.Revision > 0)
                {
                    _lastDaemonRevision = res.Revision;
                }
                ulong prevUptime = currentSnap.Status.UptimeSecs;
                if (prevUptime != res.UptimeSecs)
                {
                    currentSnap.Status.UptimeSecs = res.UptimeSecs;
                    if ((prevUptime / 60UL) != (res.UptimeSecs / 60UL)
                        && WindowVisible
                        && ActiveWorkspace == NavWorkspace.Overview)
                    {
                        RaiseUptimeChanged();
                    }
                }
                AdvanceIdlePollBackoff(currentSnap);
                return;
            }

            if (_dispatcher.HasThreadAccess)
            {
                ApplySnapshotChangedOnUi(res);
            }
            else
            {
                GuiSnapshotIfChangedResult captured = res;
                _dispatcher.Enqueue(() => ApplySnapshotChangedOnUi(captured));
            }
        }
        catch (OperationCanceledException)
        {
            // Shutting down.
        }
        catch (Exception ex)
        {
            string message = ex.Message;
            if (_dispatcher.HasThreadAccess)
            {
                ApplyPollExceptionOnUi(message);
            }
            else
            {
                _dispatcher.Enqueue(() => ApplyPollExceptionOnUi(message));
            }
        }
        finally
        {
            Volatile.Write(ref _pollInFlightFlag, 0);
        }
    }

    private void ApplyPollExceptionOnUi(string message)
    {
        bool wasUnreachableSameError = ConnectionKind == DaemonConnectionKind.Unreachable
            && Snapshot is null
            && string.Equals(ConnectionError, message, StringComparison.Ordinal);

        ConnectionKind = DaemonConnectionKind.Unreachable;
        ConnectionError = message;
        Snapshot = null;
        _lastDaemonRevision = null;
        _seenPairingPrompts.Clear();
        ResetIdlePollBackoff();
        PruneStaleSftpCredentials();
        SyncTray();
        if (WindowVisible && !wasUnreachableSameError)
        {
            RaiseStateChanged();
        }
    }

    private void ApplySnapshotChangedOnUi(GuiSnapshotIfChangedResult res)
    {
        ResetIdlePollBackoff();
        string daemonState = res.DaemonState ?? "stopped";
        if (string.Equals(daemonState, "running", StringComparison.OrdinalIgnoreCase))
        {
            if (res.Snapshot is not null)
            {
                ConnectionKind = DaemonConnectionKind.Running;
                ConnectionError = null;
                Snapshot = res.Snapshot;
                Volatile.Write(ref _consecutiveAutoStartFailures, 0);
                Volatile.Write(ref _nextAutoStartAllowedTickMs, 0);
                ulong effectiveRev = res.Revision > 0 ? res.Revision : res.Snapshot.Revision;
                _lastDaemonRevision = effectiveRev > 0 ? effectiveRev : null;

                List<PairedDevice> pairedList = Snapshot.Status.Paired;

                // Keep SelectedDeviceId valid or auto-select a connected paired peer.
                bool selectedValid = false;
                if (!string.IsNullOrEmpty(SelectedDeviceId))
                {
                    for (int i = 0; i < pairedList.Count; i++)
                    {
                        if (string.Equals(pairedList[i].DeviceId, SelectedDeviceId, StringComparison.Ordinal))
                        {
                            selectedValid = true;
                            break;
                        }
                    }
                }
                if (!selectedValid)
                {
                    SelectedDeviceId = ResolveActiveDevice()?.DeviceId;
                }

                // Clear outbound SAS banners once a peer finishes pairing.
                if (OutboundSasKeys.Count > 0)
                {
                    for (int i = 0; i < pairedList.Count; i++)
                    {
                        OutboundSasKeys.Remove(pairedList[i].DeviceId);
                    }
                }

                // Reset stale per-device plugin scope if that peer was unpaired.
                if (!string.IsNullOrEmpty(PluginScopeDeviceId))
                {
                    bool scopeExists = false;
                    for (int i = 0; i < pairedList.Count; i++)
                    {
                        if (string.Equals(pairedList[i].DeviceId, PluginScopeDeviceId, StringComparison.Ordinal))
                        {
                            scopeExists = true;
                            break;
                        }
                    }
                    if (!scopeExists)
                    {
                        PluginScopeDeviceId = null;
                    }
                }

                // Sync settings draft ONLY when clean (!Dirty) and config structurally changed.
                Draft.SyncIfClean(Snapshot.Config);

                // Desktop toast alerts for newly arrived pending pairing requests.
                DetectNewPairingAlerts(Snapshot.Status.PendingPairings);

                PruneStaleSftpCredentials();
                SyncTray();
                if (WindowVisible)
                {
                    RaiseStateChanged();
                }
                return;
            }
        }

        if (string.Equals(daemonState, "unreachable", StringComparison.OrdinalIgnoreCase))
        {
            bool wasUnreachable = ConnectionKind == DaemonConnectionKind.Unreachable && Snapshot is null;
            ConnectionKind = DaemonConnectionKind.Unreachable;
            ConnectionError = string.IsNullOrWhiteSpace(res.Error)
                ? "Local daemon control pipe did not respond."
                : res.Error;
            Snapshot = null;
            _lastDaemonRevision = null;
            _seenPairingPrompts.Clear();
            PruneStaleSftpCredentials();
            SyncTray();
            if (WindowVisible || !wasUnreachable)
            {
                RaiseStateChanged();
            }
            return;
        }

        bool wasStopped = ConnectionKind == DaemonConnectionKind.Stopped && Snapshot is null;
        ConnectionKind = DaemonConnectionKind.Stopped;
        ConnectionError = res.Error;
        Snapshot = null;
        _lastDaemonRevision = null;
        _seenPairingPrompts.Clear();
        PruneStaleSftpCredentials();
        SyncTray();
        if (WindowVisible || !wasStopped)
        {
            RaiseStateChanged();
        }
        if (_daemonSupervisionActive
            && !DaemonExplicitlyStopped
            && !ApplyingUpdate
            && !InstallerHandoffPending
            && !IsQuitting
            && !_hasShutDown)
        {
            _ = EnsureDaemonRunningAsync();
        }
    }

    private void DetectNewPairingAlerts(List<PairingSummary> pending)
    {
        if (pending.Count == 0)
        {
            if (_seenPairingPrompts.Count > 0)
            {
                _seenPairingPrompts.Clear();
            }
            return;
        }

        var activeKeys = new HashSet<string>(pending.Count, StringComparer.Ordinal);
        for (int i = 0; i < pending.Count; i++)
        {
            PairingSummary item = pending[i];
            string key = $"{item.DeviceId}|{item.Fingerprint}";
            activeKeys.Add(key);
            if (_seenPairingPrompts.Add(key) && Prefs.DesktopAlerts)
            {
                string sas = string.IsNullOrWhiteSpace(item.VerificationKey) ? "--------" : item.VerificationKey;
                PushWarningToast(
                    "Incoming Pairing Request",
                    $"{item.DeviceName} wants to pair (code {sas}).");
            }
        }
        _seenPairingPrompts.IntersectWith(activeKeys);
    }

    // -----------------------------------------------------------------------
    // Ephemeral SFTP Secret Custody & Automatic Wiping
    // -----------------------------------------------------------------------

    public void PruneStaleSftpCredentials()
    {
        if (CachedSftpCredentials is null || string.IsNullOrEmpty(CachedSftpDeviceId))
        {
            return;
        }

        bool keep = false;
        if (ConnectionKind == DaemonConnectionKind.Running && Snapshot is not null)
        {
            bool selectedMatches = !string.IsNullOrEmpty(SelectedDeviceId)
                ? string.Equals(SelectedDeviceId, CachedSftpDeviceId, StringComparison.Ordinal)
                : string.Equals(ResolveActiveDevice()?.DeviceId, CachedSftpDeviceId, StringComparison.Ordinal);

            bool peerConnected = Snapshot.Status.Paired.Any(
                d => d.Connected && string.Equals(d.DeviceId, CachedSftpDeviceId, StringComparison.Ordinal));

            bool sftpRunning = Snapshot.TelemetryFor(CachedSftpDeviceId)?.Sftp.Running == true;
            keep = selectedMatches && peerConnected && sftpRunning;
        }

        if (!keep)
        {
            CachedSftpDeviceId = null;
            CachedSftpCredentials = null;
            RevealSftpPassword = false;
        }
    }

    public void ClearCachedSftpSecret(bool notify = true)
    {
        CachedSftpDeviceId = null;
        CachedSftpCredentials = null;
        RevealSftpPassword = false;
        if (notify)
        {
            RaiseStateChanged();
        }
    }

    // -----------------------------------------------------------------------
    // System Tray Snapshot Sync (Zero-JSON-Serialization Structural Diff)
    // -----------------------------------------------------------------------

    private TraySnapshotDto BuildTraySnapshot()
    {
        if (ConnectionKind != DaemonConnectionKind.Running || Snapshot is null)
        {
            return new TraySnapshotDto
            {
                IconState = "stopped",
                DaemonRunning = false,
                WindowVisible = WindowVisible,
                ConnectedCount = 0,
                Devices = [],
                PendingPairings = [],
                IncomingDir = null,
            };
        }

        DaemonStatus status = Snapshot.Status;
        int connectedCount = 0;
        for (int i = 0; i < status.Paired.Count; i++)
        {
            if (status.Paired[i].Connected)
            {
                connectedCount++;
            }
        }

        string iconState = status.PendingPairings.Count > 0
            ? "attention"
            : (connectedCount > 0 ? "connected" : "idle");

        var devices = new List<TrayDeviceDto>(status.Paired.Count);
        for (int i = 0; i < status.Paired.Count; i++)
        {
            PairedDevice dev = status.Paired[i];
            BatteryTelemetry? bat = Snapshot.TelemetryFor(dev.DeviceId)?.Battery;
            byte? pct = bat?.Charge is int c and >= 0 and <= 100 ? (byte)c : null;
            devices.Add(new TrayDeviceDto
            {
                DeviceId = dev.DeviceId,
                Name = dev.DeviceName,
                Paired = true,
                Connected = dev.Connected,
                BatteryCharge = pct,
                BatteryCharging = bat?.Charging ?? false,
            });
        }

        var pending = new List<TrayPendingPairingDto>(status.PendingPairings.Count);
        for (int i = 0; i < status.PendingPairings.Count; i++)
        {
            PairingSummary p = status.PendingPairings[i];
            pending.Add(new TrayPendingPairingDto
            {
                DeviceId = p.DeviceId,
                Name = p.DeviceName,
                Fingerprint = p.Fingerprint,
                VerificationKey = p.VerificationKey ?? "--------",
            });
        }

        return new TraySnapshotDto
        {
            IconState = iconState,
            DaemonRunning = true,
            WindowVisible = WindowVisible,
            ConnectedCount = connectedCount,
            Devices = devices,
            PendingPairings = pending,
            IncomingDir = string.IsNullOrWhiteSpace(status.IncomingDir) ? null : status.IncomingDir,
        };
    }

    private void SyncTray()
    {
        if (!TraySupported || IsQuitting)
        {
            return;
        }
        try
        {
            TraySnapshotDto next = BuildTraySnapshot();
            if (!next.ContentEquals(_lastTraySnapshot))
            {
                _backend.TrayUpdate(next);
                _lastTraySnapshot = next;
            }
        }
        catch
        {
            // Ignore transient tray sync errors.
        }
    }

    // -----------------------------------------------------------------------
    // Daemon Lifecycle, Pairing, Actions, Transfers, Plugins & Settings Mutations
    // -----------------------------------------------------------------------

    private async Task EnsureDaemonRunningAsync()
    {
        if (IsQuitting || _hasShutDown || DaemonExplicitlyStopped || ApplyingUpdate || InstallerHandoffPending)
        {
            return;
        }

        long now = Environment.TickCount64;
        long allowedAt = Volatile.Read(ref _nextAutoStartAllowedTickMs);
        if (allowedAt != 0 && now < allowedAt)
        {
            return;
        }

        if (Interlocked.CompareExchange(ref _autoStartInFlightFlag, 1, 0) != 0)
        {
            return;
        }

        try
        {
            if (IsQuitting || _hasShutDown || DaemonExplicitlyStopped || ApplyingUpdate || InstallerHandoffPending)
            {
                return;
            }

            Volatile.Write(
                ref _nextAutoStartAllowedTickMs,
                Environment.TickCount64 + (long)ComputeAutoStartRetryDelay(0).TotalMilliseconds);
            await _backend.StartDaemonAsync(_shutdownCts.Token).ConfigureAwait(false);
            Volatile.Write(ref _consecutiveAutoStartFailures, 0);
            await RefreshSnapshotAsync(forceFull: true).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            // Shutting down.
        }
        catch (Exception ex)
        {
            int failures = Interlocked.Increment(ref _consecutiveAutoStartFailures);
            TimeSpan delay = ComputeAutoStartRetryDelay(failures);
            Volatile.Write(
                ref _nextAutoStartAllowedTickMs,
                Environment.TickCount64 + (long)delay.TotalMilliseconds);
            if (failures == 1)
            {
                PushErrorToast("Couldn't Start", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't start the background service."));
            }
        }
        finally
        {
            Volatile.Write(ref _autoStartInFlightFlag, 0);
        }
    }

    public async Task StartDaemonAsync()
    {
        DaemonExplicitlyStopped = false;
        Volatile.Write(ref _consecutiveAutoStartFailures, 0);
        Volatile.Write(
            ref _nextAutoStartAllowedTickMs,
            Environment.TickCount64 + (long)ComputeAutoStartRetryDelay(0).TotalMilliseconds);
        try
        {
            await _backend.StartDaemonAsync();
            PushSuccessToast("Handfast Started", "Running in the background.");
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Couldn't Start", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't start the background service."));
        }
    }

    public async Task StopDaemonAsync()
    {
        DaemonExplicitlyStopped = true;
        Volatile.Write(ref _consecutiveAutoStartFailures, 0);
        Volatile.Write(ref _nextAutoStartAllowedTickMs, 0);
        try
        {
            await _backend.StopDaemonAsync();
            PushInfoToast("Handfast Stopped", "Background service stopped.");
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Couldn't Stop", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't stop the background service."));
        }
    }

    public async Task RestartDaemonAsync()
    {
        DaemonExplicitlyStopped = false;
        Volatile.Write(ref _consecutiveAutoStartFailures, 0);
        Volatile.Write(
            ref _nextAutoStartAllowedTickMs,
            Environment.TickCount64 + (long)ComputeAutoStartRetryDelay(0).TotalMilliseconds);
        try
        {
            await _backend.RestartDaemonAsync();
            RestartRequired = false;
            PushSuccessToast("Handfast Restarted", "Background service is running.");
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Couldn't Restart", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't restart the background service."));
        }
    }

    public async Task RequestPairingAsync(string deviceId, string deviceName)
    {
        try
        {
            string sasKey = await _backend.PairRequestAsync(deviceId);
            if (!string.IsNullOrWhiteSpace(sasKey))
            {
                OutboundSasKeys[deviceId] = sasKey;
            }
            PushInfoToast("Pairing Requested", $"Confirm code {sasKey} on {deviceName}.");
            RaiseStateChanged();
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Pairing Failed", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't send pairing request."));
        }
    }

    public async Task DecidePairingAsync(string deviceId, bool accept, string fingerprint)
    {
        try
        {
            await _backend.PairingDecisionAsync(deviceId, accept, fingerprint);
            PushSuccessToast(
                accept ? "Device Paired" : "Pairing Declined",
                accept ? "This device is now trusted." : "Pairing request declined.");
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Pairing Failed", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't complete pairing."));
        }
    }

    public async Task UnpairDeviceAsync(string deviceId)
    {
        try
        {
            string label = FormattingHelpers.ResolvePeerDisplayName(Snapshot, deviceId);
            await _backend.UnpairAsync(deviceId);
            ConfirmUnpairDeviceId = null;
            OutboundSasKeys.Remove(deviceId);
            PruneStaleSftpCredentials();
            PushInfoToast("Device Unpaired", $"Removed {label}.");
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Unpair Failed", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't unpair device."));
        }
    }

    public async Task ExecutePluginActionAsync(
        string deviceId,
        PluginActionPayload action,
        string? successToast = null,
        bool refreshAfter = true)
    {
        try
        {
            await _backend.PluginActionAsync(deviceId, action);
            if (!string.IsNullOrWhiteSpace(successToast))
            {
                PushSuccessToast("Done", successToast);
            }
            if (refreshAfter)
            {
                await RefreshSnapshotAsync();
            }
        }
        catch (Exception ex)
        {
            PushErrorToast("Action Failed", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't send that action."));
        }
    }

    private Channel<RealtimeInputEvent> EnsureRealtimeChannel()
    {
        Channel<RealtimeInputEvent>? existing = Volatile.Read(ref _realtimeChannel);
        if (existing is not null)
        {
            return existing;
        }

        Channel<RealtimeInputEvent> created = Channel.CreateUnbounded<RealtimeInputEvent>(new UnboundedChannelOptions
        {
            SingleReader = true,
            SingleWriter = false,
        });
        Channel<RealtimeInputEvent>? raced = Interlocked.CompareExchange(ref _realtimeChannel, created, null);
        if (raced is not null)
        {
            return raced;
        }

        if (!_hasShutDown && !_shutdownCts.IsCancellationRequested)
        {
            _ = Task.Run(() => PumpRealtimeInputAsync(created, _shutdownCts.Token));
        }
        else
        {
            created.Writer.TryComplete();
        }
        return created;
    }

    public void EnqueuePointerMove(string deviceId, int dx, int dy) =>
        EnsureRealtimeChannel().Writer.TryWrite(new RealtimeInputEvent(RealtimePointerKind.Move, deviceId, dx, dy));

    public void EnqueueScrollMove(string deviceId, int dx, int dy) =>
        EnsureRealtimeChannel().Writer.TryWrite(new RealtimeInputEvent(RealtimePointerKind.Scroll, deviceId, dx, dy));

    public void EnqueuePresenterMove(string deviceId, int dxMilli, int dyMilli) =>
        EnsureRealtimeChannel().Writer.TryWrite(new RealtimeInputEvent(RealtimePointerKind.Presenter, deviceId, dxMilli, dyMilli));

    private async Task PumpRealtimeInputAsync(Channel<RealtimeInputEvent> channel, CancellationToken ct)
    {
        ChannelReader<RealtimeInputEvent> reader = channel.Reader;
        try
        {
            while (await reader.WaitToReadAsync(ct))
            {
                while (reader.TryRead(out RealtimeInputEvent item))
                {
                    int totalDx = item.Dx;
                    int totalDy = item.Dy;

                    while (reader.TryPeek(out RealtimeInputEvent next)
                        && next.Kind == item.Kind
                        && string.Equals(next.DeviceId, item.DeviceId, StringComparison.Ordinal))
                    {
                        if (item.Kind == RealtimePointerKind.Presenter
                            && (Math.Abs(totalDx + next.Dx) > 1000 || Math.Abs(totalDy + next.Dy) > 1000))
                        {
                            break;
                        }
                        reader.TryRead(out _);
                        totalDx += next.Dx;
                        totalDy += next.Dy;
                    }

                    if (totalDx == 0 && totalDy == 0)
                    {
                        continue;
                    }

                    int outDx = item.Kind == RealtimePointerKind.Presenter
                        ? Math.Clamp(totalDx, -1000, 1000)
                        : totalDx;
                    int outDy = item.Kind == RealtimePointerKind.Presenter
                        ? Math.Clamp(totalDy, -1000, 1000)
                        : totalDy;

                    try
                    {
                        // Direct synchronous UTF-8 fast path on this dedicated pump thread:
                        // zero Task.Run dispatches and zero JsonNode heap allocations!
                        _backend.SendRealtimePointer(item.DeviceId, item.Kind, outDx, outDy);
                    }
                    catch
                    {
                        // Suppress noisy per-frame errors during rapid trackpad movement.
                    }
                }
            }
        }
        catch (OperationCanceledException)
        {
            // Exiting.
        }
    }

    public void CancelRemainingShareBatch()
    {
        CancellationTokenSource? cts = _shareBatchCts;
        if (cts is not null && !cts.IsCancellationRequested)
        {
            cts.Cancel();
            PushInfoToast("Cancelled", "Stopped remaining file transfers.");
            RaiseStateChanged();
        }
    }

    public async Task CancelActiveTransferAsync(string deviceId, ulong transferId, string? fileName = null)
    {
        try
        {
            await _backend.CancelTransferAsync(deviceId, transferId);
            string label = string.IsNullOrWhiteSpace(fileName) ? "transfer" : fileName;
            PushInfoToast("Transfer Cancelled", $"Cancelled {label}.");
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Couldn't Cancel", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't cancel that transfer."));
        }
    }

    public async Task ShareFilesAsync(string deviceId, IReadOnlyList<string> filePaths)
    {
        if (filePaths.Count == 0)
        {
            return;
        }

        using var batchCts = CancellationTokenSource.CreateLinkedTokenSource(_shutdownCts.Token);
        CancellationTokenSource? prevCts = Interlocked.Exchange(ref _shareBatchCts, batchCts);
        CancellationToken batchCt = batchCts.Token;

        string noun = filePaths.Count == 1 ? "file" : "files";
        PushInfoToast("Sending Files", $"Sending {filePaths.Count} {noun}...");
        ActiveOutboundShares += filePaths.Count;
        RaiseStateChanged();

        int processed = 0;
        try
        {
            for (int i = 0; i < filePaths.Count; i++)
            {
                if (batchCt.IsCancellationRequested)
                {
                    break;
                }

                string path = filePaths[i];
                string fileName = Path.GetFileName(path);
                if (string.IsNullOrEmpty(fileName))
                {
                    fileName = path;
                }

                processed++;
                try
                {
                    ulong bytes = await _backend.ShareFileAsync(deviceId, path, batchCt);
                    RecordTransferHistory(deviceId, fileName, bytes, null);
                    PushSuccessToast("Transfer Complete", $"Sent {fileName} ({FormattingHelpers.FormatByteSize(bytes)}).");
                }
                catch (OperationCanceledException)
                {
                    RecordTransferHistory(deviceId, fileName, null, "Cancelled by user");
                    break;
                }
                catch (Exception ex)
                {
                    RecordTransferHistory(deviceId, fileName, null, ex.Message);
                    PushErrorToast("Transfer Failed", $"Couldn't send {fileName}.");
                }
                finally
                {
                    ActiveOutboundShares = Math.Max(0, ActiveOutboundShares - 1);
                    RaiseStateChanged();
                }
            }
        }
        finally
        {
            int skipped = filePaths.Count - processed;
            if (skipped > 0)
            {
                ActiveOutboundShares = Math.Max(0, ActiveOutboundShares - skipped);
            }
            Interlocked.CompareExchange(ref _shareBatchCts, prevCts, batchCts);
            RaiseStateChanged();
        }

        await RefreshSnapshotAsync();
    }

    /// <summary>
    /// Handle file/folder paths passed from Windows Explorer <c>Send to -&gt; Handfast</c>.
    /// Shows the window on the Share workspace and immediately sends when exactly one
    /// paired device is connected, or queues the files for one-click device selection
    /// when zero or multiple paired devices are connected.
    /// </summary>
    public async Task HandleSendToFilesAsync(IReadOnlyList<string> rawPaths)
    {
        List<string> expanded = ExpandSendToPaths(rawPaths);
        if (expanded.Count == 0)
        {
            return;
        }

        if (!WindowVisible)
        {
            SetWindowVisible(true);
        }
        NavigateTo(NavWorkspace.Share);

        if (ConnectionKind == DaemonConnectionKind.Stopped)
        {
            await EnsureDaemonRunningAsync();
        }
        else if (Snapshot is null)
        {
            await RefreshSnapshotAsync();
        }

        List<PairedDevice> connected = GetConnectedPairedDevices();
        if (connected.Count == 1)
        {
            PairedDevice target = connected[0];
            _pendingSendToFiles.Clear();
            SelectDevice(target.DeviceId);
            await ShareFilesAsync(target.DeviceId, expanded);
            return;
        }

        _pendingSendToFiles.Clear();
        _pendingSendToFiles.AddRange(expanded);
        string noun = expanded.Count == 1 ? "file" : "files";
        if (connected.Count > 1)
        {
            PushInfoToast(
                "Choose a Device",
                $"{expanded.Count} {noun} ready — pick which connected device should receive them.");
        }
        else
        {
            PushWarningToast(
                "No Connected Device",
                $"{expanded.Count} {noun} queued — connect your phone to send.");
        }
        RaiseStateChanged();
    }

    /// <summary>
    /// Send all queued <see cref="PendingSendToFiles"/> to <paramref name="deviceId"/>.
    /// </summary>
    public async Task SendPendingSendToFilesAsync(string deviceId)
    {
        if (_pendingSendToFiles.Count == 0 || string.IsNullOrWhiteSpace(deviceId))
        {
            return;
        }
        string[] batch = [.. _pendingSendToFiles];
        _pendingSendToFiles.Clear();
        SelectDevice(deviceId);
        RaiseStateChanged();
        await ShareFilesAsync(deviceId, batch);
    }

    /// <summary>
    /// Dismiss any queued Explorer <c>Send to</c> files without sending.
    /// </summary>
    public void ClearPendingSendToFiles()
    {
        if (_pendingSendToFiles.Count == 0)
        {
            return;
        }
        _pendingSendToFiles.Clear();
        RaiseStateChanged();
    }

    private List<PairedDevice> GetConnectedPairedDevices()
    {
        var result = new List<PairedDevice>();
        List<PairedDevice>? paired = Snapshot?.Status.Paired;
        if (paired is null)
        {
            return result;
        }
        for (int i = 0; i < paired.Count; i++)
        {
            if (paired[i].Connected)
            {
                result.Add(paired[i]);
            }
        }
        return result;
    }

    private static List<string> ExpandSendToPaths(IReadOnlyList<string> rawPaths)
    {
        const int MaxSendToFiles = 100;
        var results = new List<string>(rawPaths.Count);
        var seen = new HashSet<string>(StringComparer.OrdinalIgnoreCase);

        for (int i = 0; i < rawPaths.Count && results.Count < MaxSendToFiles; i++)
        {
            string trimmed = (rawPaths[i] ?? string.Empty).Trim();
            if (string.IsNullOrEmpty(trimmed))
            {
                continue;
            }
            if (Directory.Exists(trimmed))
            {
                try
                {
                    if ((File.GetAttributes(trimmed) & FileAttributes.ReparsePoint) != 0)
                    {
                        continue;
                    }
                    var dirFiles = new List<string>();
                    foreach (string entry in Directory.EnumerateFiles(trimmed, "*", SearchOption.TopDirectoryOnly))
                    {
                        if ((File.GetAttributes(entry) & FileAttributes.ReparsePoint) == 0)
                        {
                            dirFiles.Add(entry);
                        }
                    }
                    dirFiles.Sort(StringComparer.OrdinalIgnoreCase);
                    for (int j = 0; j < dirFiles.Count && results.Count < MaxSendToFiles; j++)
                    {
                        if (seen.Add(dirFiles[j]))
                        {
                            results.Add(dirFiles[j]);
                        }
                    }
                }
                catch
                {
                    // Skip unreadable directory entries cleanly.
                }
            }
            else
            {
                try
                {
                    if (File.Exists(trimmed)
                        && (File.GetAttributes(trimmed) & FileAttributes.ReparsePoint) != 0)
                    {
                        continue;
                    }
                }
                catch
                {
                    // Keep virtual/mock test paths that do not exist on disk.
                }
                if (seen.Add(trimmed))
                {
                    results.Add(trimmed);
                }
            }
        }

        return results;
    }

    private void RecordTransferHistory(string deviceId, string fileName, ulong? bytes, string? error)
    {
        _nextTransferHistoryId++;
        while (_transferHistory.Count >= MaxTransferHistory)
        {
            _transferHistory.RemoveAt(0);
        }
        _transferHistory.Add(new TransferHistoryEntry(
            _nextTransferHistoryId,
            deviceId,
            fileName,
            bytes,
            error,
            DateTimeOffset.Now));
    }

    public void ClearTransferHistory()
    {
        _transferHistory.Clear();
        RaiseStateChanged();
    }

    public async Task SetPluginEnabledAsync(string? scopeDeviceId, string pluginName, bool? enabled)
    {
        try
        {
            if (string.IsNullOrEmpty(scopeDeviceId))
            {
                await _backend.SetGlobalPluginEnabledAsync(pluginName, enabled);
            }
            else
            {
                await _backend.SetDevicePluginEnabledAsync(scopeDeviceId, pluginName, enabled);
            }
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            string title = FormattingHelpers.FriendlyPluginTitle(pluginName);
            PushErrorToast("Update Failed", FormattingHelpers.FriendlyErrorMessage(ex, $"Couldn't update {title}."));
        }
    }

    /// <summary>
    /// Bulk-enable all supported &amp; default-enabled plugins for the active scope.
    /// Explicitly checks <c>slot.DesktopSupported &amp;&amp; slot.Enabled</c> on <c>RosterPlugins</c>
    /// so unimplemented or unsupported-adapter plugins are never force-enabled.
    /// </summary>
    public async Task EnableAllSupportedPluginsAsync(string? scopeDeviceId)
    {
        if (Snapshot is null)
        {
            return;
        }
        try
        {
            foreach (PluginSlotStatus slot in Snapshot.RosterPlugins)
            {
                if (slot.DesktopSupported && slot.Enabled)
                {
                    if (string.IsNullOrEmpty(scopeDeviceId))
                    {
                        await _backend.SetGlobalPluginEnabledAsync(slot.Name, true);
                    }
                    else
                    {
                        await _backend.SetDevicePluginEnabledAsync(scopeDeviceId, slot.Name, true);
                    }
                }
            }
            PushSuccessToast("Features Enabled", "Turned on all available features.");
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Update Failed", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't enable all features."));
        }
    }

    public async Task ResetAllPluginOverridesAsync(string? scopeDeviceId)
    {
        if (Snapshot is null)
        {
            return;
        }
        try
        {
            if (string.IsNullOrEmpty(scopeDeviceId))
            {
                foreach (Pair<string, bool> ov in Snapshot.GlobalPluginOverrides.ToList())
                {
                    await _backend.SetGlobalPluginEnabledAsync(ov.First, null);
                }
                PushInfoToast("Defaults Restored", "Using default feature settings.");
            }
            else
            {
                List<Pair<string, bool>>? devOverrides = Snapshot.DeviceOverridesListFor(scopeDeviceId);
                if (devOverrides is not null)
                {
                    foreach (Pair<string, bool> ov in devOverrides.ToList())
                    {
                        await _backend.SetDevicePluginEnabledAsync(scopeDeviceId, ov.First, null);
                    }
                }
                PushInfoToast("Defaults Restored", "Device now uses your default settings.");
            }
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Reset Failed", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't restore defaults."));
        }
    }

    public async Task SaveDaemonConfigAsync()
    {
        SaveConfigRequest req = Draft.ToSaveRequest();
        // Keep Draft.Dirty = true until SaveConfigAsync succeeds so a validation error
        // never lets the next 1s snapshot poll overwrite unsaved user edits!
        Draft.Dirty = true;
        RaiseStateChanged();

        try
        {
            bool restartNeeded = await _backend.SaveConfigAsync(req);
            Draft.Dirty = false;
            if (restartNeeded)
            {
                RestartRequired = true;
            }
            PushSuccessToast(
                "Settings Saved",
                restartNeeded
                    ? "Restart Handfast to apply all changes."
                    : "Your changes are active.");
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Couldn't Save", FormattingHelpers.FriendlyErrorMessage(ex, "Please check your settings and try again."));
            RaiseStateChanged();
        }
    }

    public async Task LoadSftpCredentialsAsync(string deviceId)
    {
        try
        {
            SftpCredentials? creds = await _backend.GetSftpCredentialsAsync(deviceId);
            if (creds is null)
            {
                ClearCachedSftpSecret();
                PushWarningToast("File Access Not Ready", "Start file browsing on the device first.");
                return;
            }
            CachedSftpDeviceId = deviceId;
            CachedSftpCredentials = creds;
            RevealSftpPassword = false;
            PruneStaleSftpCredentials();
            if (CachedSftpCredentials is not null)
            {
                PushSuccessToast("File Access Ready", "Connection details loaded.");
            }
            RaiseStateChanged();
        }
        catch (Exception ex)
        {
            PushErrorToast("File Access Error", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't load file access details."));
        }
    }

    public async Task UpdatePrefsAsync(GuiPrefs updated)
    {
        bool prevAdvanced = Prefs.AdvancedMode;
        string prevTheme = FormattingHelpers.NormalizeThemeKey(Prefs.Theme);
        string nextTheme = FormattingHelpers.NormalizeThemeKey(updated.Theme);
        Prefs = updated with { Theme = nextTheme };

        if (!string.Equals(prevTheme, nextTheme, StringComparison.Ordinal))
        {
            RaiseOnUi(ThemeRequested, FormattingHelpers.ThemeToElementTheme(nextTheme));
        }

        ResetIdlePollBackoff();
        RaiseStateChanged();

        if (!prevAdvanced && Prefs.AdvancedMode && ShouldPollLogsNow())
        {
            _ = RefreshLogsAsync();
        }

        try
        {
            await _backend.SaveGuiPrefsAsync(Prefs);
        }
        catch (Exception ex)
        {
            PushErrorToast("Couldn't Save Settings", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't save your preferences."));
        }
    }

    public async Task CycleThemeAsync()
    {
        string next = FormattingHelpers.NextThemeCycle(Prefs.Theme);
        await UpdatePrefsAsync(Prefs with { Theme = next });
    }

    public Task SetAdvancedModeAsync(bool enabled) =>
        UpdatePrefsAsync(Prefs with { AdvancedMode = enabled });

    public Task ToggleAdvancedModeAsync() =>
        SetAdvancedModeAsync(!Prefs.AdvancedMode);

    public async Task RefreshServiceStatusAsync()
    {
        try
        {
            ServiceInfo = await _backend.QueryServiceAsync();
            ServiceError = null;
        }
        catch (Exception ex)
        {
            ServiceError = FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't check startup status.");
        }
        RaiseStateChanged();
    }

    public async Task InstallAutostartServiceAsync()
    {
        try
        {
            List<string> notes = await _backend.InstallServiceAsync();
            bool firewallMissing = notes.Any(n =>
                n.Contains("firewall", StringComparison.OrdinalIgnoreCase));
            string msg = firewallMissing
                ? "Handfast will start when you sign in. Allow Handfast in your firewall if devices can't connect."
                : "Handfast will start automatically when you sign in.";
            PushSuccessToast("Autostart Enabled", msg);
            await RefreshServiceStatusAsync();
        }
        catch (Exception ex)
        {
            string friendly = FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't enable autostart.");
            ServiceError = friendly;
            PushErrorToast("Autostart Failed", friendly);
            RaiseStateChanged();
        }
    }

    public async Task UninstallAutostartServiceAsync()
    {
        try
        {
            await _backend.UninstallServiceAsync();
            PushInfoToast("Autostart Off", "Handfast will no longer start on sign-in.");
            await RefreshServiceStatusAsync();
        }
        catch (Exception ex)
        {
            string friendly = FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't turn off autostart.");
            ServiceError = friendly;
            PushErrorToast("Autostart Failed", friendly);
            RaiseStateChanged();
        }
    }

    public bool InstallerHandoffPending { get; private set; }
    public TimeSpan InstallerExitDelay { get; set; } = TimeSpan.FromMilliseconds(500);

    public async Task CheckForUpdatesAsync()
    {
        if (CheckingUpdates || ApplyingUpdate || InstallerHandoffPending)
        {
            return;
        }
        CheckingUpdates = true;
        UpdateCheckError = null;
        UpdateApplyError = null;
        LastUpdateApplied = null;
        RaiseStateChanged();

        try
        {
            LastUpdateCheck = await _backend.CheckUpdatesAsync();
            if (LastUpdateCheck.UpdateAvailable)
            {
                string msg = LastUpdateCheck.AssetAvailable
                    ? $"Handfast v{LastUpdateCheck.Latest} is ready to install."
                    : $"Handfast v{LastUpdateCheck.Latest} is out, but no automatic installer was found for this platform.";
                PushWarningToast("Update Available", msg);
            }
            else
            {
                PushSuccessToast("Up to Date", $"You have the latest version (v{LastUpdateCheck.Current}).");
            }
        }
        catch (Exception ex)
        {
            string friendly = FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't check for updates right now.");
            UpdateCheckError = friendly;
            PushErrorToast("Update Check Failed", friendly);
        }
        finally
        {
            CheckingUpdates = false;
            RaiseStateChanged();
        }
    }

    public async Task ApplyUpdateAsync()
    {
        if (ApplyingUpdate || CheckingUpdates || InstallerHandoffPending)
        {
            return;
        }
        if (LastUpdateCheck is { UpdateAvailable: true, AssetAvailable: false } missing)
        {
            UpdateApplyError = $"Release v{missing.Latest} does not include {missing.Asset} for automatic install.";
            PushErrorToast("Update Unavailable", UpdateApplyError);
            RaiseStateChanged();
            return;
        }
        ApplyingUpdate = true;
        UpdateApplyError = null;
        LastUpdateApplied = null;
        RaiseStateChanged();

        bool shouldQuitForInstaller = false;
        try
        {
            LastUpdateApplied = await _backend.ApplyUpdateAsync();
            if (LastUpdateApplied.InstallerLaunched)
            {
                InstallerHandoffPending = true;
                _pollTimer.Stop();
                string ver = !string.IsNullOrWhiteSpace(LastUpdateApplied.Version)
                    ? $"Launching Handfast v{LastUpdateApplied.Version} installer. Handfast will restart automatically."
                    : "Launching installer. Handfast will restart automatically.";
                PushSuccessToast("Installer Launching", ver);
                shouldQuitForInstaller = true;
            }
            else
            {
                string ver = !string.IsNullOrWhiteSpace(LastUpdateApplied.Version)
                    ? $"Updated to Handfast v{LastUpdateApplied.Version}."
                    : "Update installed.";
                PushSuccessToast("Update Installed", ver);
            }
        }
        catch (Exception ex)
        {
            string friendly = FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't install the update.");
            UpdateApplyError = friendly;
            PushErrorToast("Update Failed", friendly);
        }
        finally
        {
            ApplyingUpdate = false;
            RaiseStateChanged();
        }

        if (shouldQuitForInstaller)
        {
            ScheduleInstallerQuit();
        }
    }

    private void ScheduleInstallerQuit()
    {
        TimeSpan delay = InstallerExitDelay;
        if (delay <= TimeSpan.Zero)
        {
            _dispatcher.Enqueue(RequestQuit);
            return;
        }

        _ = Task.Run(async () =>
        {
            try
            {
                await Task.Delay(delay, _shutdownCts.Token).ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
                return;
            }
            _dispatcher.Enqueue(RequestQuit);
        });
    }

    public async Task RefreshLogsAsync()
    {
        if (_logRefreshInFlight || IsQuitting)
        {
            return;
        }
        _logRefreshInFlight = true;
        try
        {
            LogTailSnapshot next = await _backend.ReadLogTailAsync(65536, 400, _shutdownCts.Token);
            string nextLastRaw = next.Entries.Count > 0 ? next.Entries[^1].Raw : string.Empty;
            string prevLastRaw = LogSnapshot.Entries.Count > 0 ? LogSnapshot.Entries[^1].Raw : string.Empty;

            bool changed = !_hasLoadedLogs
                || next.FileSize != LogSnapshot.FileSize
                || next.Entries.Count != LogSnapshot.Entries.Count
                || !string.Equals(nextLastRaw, prevLastRaw, StringComparison.Ordinal);

            _hasLoadedLogs = true;
            if (changed)
            {
                LogSnapshot = next;
                RaiseLogsChanged();
            }
        }
        catch
        {
            // Log file may not exist yet before first daemon run.
        }
        finally
        {
            _logRefreshInFlight = false;
        }
    }

    public async Task<string> BuildRedactedDiagnosticsAsync()
    {
        if (!_hasLoadedLogs)
        {
            await RefreshLogsAsync();
        }

        DoctorReport? doctor = null;
        try
        {
            doctor = await _backend.RunDoctorAsync(_shutdownCts.Token);
        }
        catch
        {
            // Older daemon or offline daemon may not support run_doctor yet; report degrades gracefully.
        }

        return DiagnosticsReportBuilder.BuildRedactedMarkdown(this, doctor);
    }

    public async Task CopyRedactedDiagnosticsAsync()
    {
        try
        {
            string markdown = await BuildRedactedDiagnosticsAsync();
            CopyToClipboard(markdown, "Diagnostics report copied.");
        }
        catch (Exception ex)
        {
            PushErrorToast("Diagnostics Failed", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't create diagnostics report."));
        }
    }

    // -----------------------------------------------------------------------
    // Toast Notification Stack (On-Demand Expiry Timer)
    // -----------------------------------------------------------------------

    public void PushInfoToast(string title, string message) =>
        PushToast(ToastSeverity.Info, title, message, TimeSpan.FromSeconds(4));

    public void PushSuccessToast(string title, string message) =>
        PushToast(ToastSeverity.Success, title, message, TimeSpan.FromSeconds(4));

    public void PushWarningToast(string title, string message) =>
        PushToast(ToastSeverity.Warning, title, message, TimeSpan.FromSeconds(6));

    public void PushErrorToast(string title, string message) =>
        PushToast(ToastSeverity.Error, title, message, TimeSpan.FromSeconds(8));

    public void PushToast(ToastSeverity severity, string title, string message, TimeSpan ttl)
    {
        string cleanTitle = FormattingHelpers.SanitizeToastTitle(title);
        string cleanMessage = FormattingHelpers.SanitizeToastMessage(message);
        _dispatcher.Enqueue(() =>
        {
            _nextToastId++;
            while (_toasts.Count >= MaxToasts)
            {
                _toasts.RemoveAt(0);
            }
            _toasts.Add(new ToastNotification(
                _nextToastId,
                severity,
                cleanTitle,
                cleanMessage,
                DateTimeOffset.UtcNow + ttl));
            if (!_hasShutDown && !_toastTimer.IsRunning)
            {
                _toastTimer.Start();
            }
            RaiseToastsChanged();
        });
    }

    public void DismissToast(ulong id)
    {
        int removed = _toasts.RemoveAll(t => t.Id == id);
        if (_toasts.Count == 0 && _toastTimer.IsRunning)
        {
            _toastTimer.Stop();
        }
        if (removed > 0)
        {
            RaiseToastsChanged();
        }
    }

    private void PruneExpiredToasts()
    {
        if (_toasts.Count == 0)
        {
            if (_toastTimer.IsRunning)
            {
                _toastTimer.Stop();
            }
            return;
        }
        DateTimeOffset now = DateTimeOffset.UtcNow;
        int removed = _toasts.RemoveAll(t => now >= t.ExpiresAt);
        if (_toasts.Count == 0 && _toastTimer.IsRunning)
        {
            _toastTimer.Stop();
        }
        if (removed > 0)
        {
            RaiseToastsChanged();
        }
    }
}
