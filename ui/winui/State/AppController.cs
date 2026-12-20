using Handfast.WinUI.Interop;
using Microsoft.UI.Xaml;
using System.IO;
using System.Text.Json.Nodes;
using System.Threading.Channels;
using Windows.ApplicationModel.DataTransfer;

namespace Handfast.WinUI.State;

/// <summary>
/// Resolved 31-plugin inclusion and override state for either Global Defaults or a specific Paired Device.
/// </summary>
public sealed record ResolvedPluginRow(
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

    private enum RealtimeKind
    {
        Move,
        Scroll,
        Presenter,
    }

    private readonly record struct RealtimeInputEvent(
        RealtimeKind Kind,
        string DeviceId,
        int Dx,
        int Dy);

    private readonly IDaemonBackend _backend;
    private readonly IUiDispatcher _dispatcher;
    private readonly IUiTimer _pollTimer;
    private readonly IUiTimer _fastTimer;
    private readonly Channel<RealtimeInputEvent> _realtimeChannel;
    private readonly CancellationTokenSource _shutdownCts = new();
    private readonly HashSet<string> _seenPairingPrompts = [];

    private bool _pollInFlight;
    private bool _logRefreshInFlight;
    private bool _hasShutDown;
    private ulong _nextToastId;
    private ulong _nextTransferHistoryId;
    private TraySnapshotDto? _lastTraySnapshot;

    public AppController(IDaemonBackend? backend = null, IUiDispatcher? dispatcher = null)
    {
        _backend = backend ?? new HandfastBridgeBackend();
        _dispatcher = dispatcher ?? new WinUiDispatcher();
        DataDir = _backend.DataDir;

        _pollTimer = _dispatcher.CreateRepeatingTimer(TimeSpan.FromMilliseconds(1000));
        _pollTimer.Tick += OnPollTimerTick;

        _fastTimer = _dispatcher.CreateRepeatingTimer(TimeSpan.FromMilliseconds(150));
        _fastTimer.Tick += OnFastTimerTick;

        _realtimeChannel = Channel.CreateUnbounded<RealtimeInputEvent>(new UnboundedChannelOptions
        {
            SingleReader = true,
            SingleWriter = false,
        });
        _ = Task.Run(() => PumpRealtimeInputAsync(_shutdownCts.Token));
    }

    // -----------------------------------------------------------------------
    // Events
    // -----------------------------------------------------------------------

    public event Action? StateChanged;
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
    public string LogSearch { get; set; } = string.Empty;
    public bool LogAutoScroll { get; set; } = true;

    // -----------------------------------------------------------------------
    // Domain Rules Consolidated on AppController's Deepened Interface
    // -----------------------------------------------------------------------

    public PairedDevice? ResolveActiveDevice()
    {
        if (Snapshot is null)
        {
            return null;
        }
        List<PairedDevice> paired = Snapshot.Status.Paired;
        if (!string.IsNullOrEmpty(SelectedDeviceId))
        {
            PairedDevice? match = paired.FirstOrDefault(
                d => string.Equals(d.DeviceId, SelectedDeviceId, StringComparison.Ordinal));
            if (match is not null)
            {
                return match;
            }
        }
        return paired.FirstOrDefault(d => d.Connected) ?? paired.FirstOrDefault();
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
    /// Pure 31-plugin override precedence resolver across Global Defaults, Per-Device overrides,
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
            return snap.RosterPlugins
                .Select(slot =>
                {
                    bool? globalOv = snap.GlobalOverrideFor(slot.Name);
                    bool effective = (globalOv ?? slot.Enabled) && slot.DesktopSupported;
                    return new ResolvedPluginRow(slot, effective, globalOv, globalOv);
                })
                .ToList();
        }

        DeviceTelemetry? liveTel = snap.TelemetryFor(scopeDeviceId);
        List<PluginSlotStatus> baseSlots = liveTel is { Plugins.Count: > 0 }
            ? liveTel.Plugins
            : snap.RosterPlugins;

        return baseSlots
            .Select(slot =>
            {
                bool? devOv = snap.DeviceOverrideFor(scopeDeviceId, slot.Name);
                bool? globalOv = snap.GlobalOverrideFor(slot.Name);
                bool effective = liveTel is not null
                    ? slot.Enabled
                    : ((devOv ?? globalOv ?? slot.Enabled) && slot.DesktopSupported);
                return new ResolvedPluginRow(slot, effective, devOv, globalOv);
            })
            .ToList();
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

    public async Task InitializeAsync(bool cliMinimized)
    {
        try
        {
            Prefs = await _backend.LoadGuiPrefsAsync();
        }
        catch (Exception ex)
        {
            Prefs = new GuiPrefs();
            PushWarningToast("Preferences Fallback", ex.Message);
        }

        RaiseOnUi(ThemeRequested, FormattingHelpers.ThemeToElementTheme(Prefs.Theme));

        try
        {
            TraySupported = _backend.TrayStart(BuildTraySnapshot());
        }
        catch (Exception ex)
        {
            TraySupported = false;
            PushWarningToast("System Tray Unavailable", ex.Message);
        }

        bool startHidden = (cliMinimized || Prefs.StartMinimized) && TraySupported;
        WindowVisible = !startHidden;
        RaiseOnUi(WindowVisibilityRequested, WindowVisible);
        UpdatePollTimerCadence();
        SyncTray();

        _pollTimer.Start();
        _fastTimer.Start();

        await RefreshSnapshotAsync();
        _ = RefreshLogsAsync();
        _ = RefreshServiceStatusAsync();

        if (Prefs.AutoStartDaemon && ConnectionKind == DaemonConnectionKind.Stopped)
        {
            await StartDaemonAsync();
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
        UpdatePollTimerCadence();
        RaiseOnUi(WindowVisibilityRequested, visible);
        SyncTray();
        RaiseOnUi(StateChanged);

        if (visible)
        {
            _ = RefreshSnapshotAsync();
            if (ActiveWorkspace == NavWorkspace.Settings)
            {
                _ = RefreshLogsAsync();
            }
        }
    }

    private void RaiseOnUi(Action? handler)
    {
        if (handler is null)
        {
            return;
        }
        _dispatcher.Enqueue(handler);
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
        RaiseOnUi(QuitRequested);
    }

    public void ShutdownOnWindowClosed()
    {
        if (_hasShutDown)
        {
            return;
        }
        _hasShutDown = true;
        _pollTimer.Stop();
        _fastTimer.Stop();
        _realtimeChannel.Writer.TryComplete();
        _shutdownCts.Cancel();
        ClearCachedSftpSecret(notify: false);
        _backend.TrayShutdown();
    }

    private void UpdatePollTimerCadence()
    {
        ulong ms = WindowVisible
            ? Math.Clamp(Prefs.PollMsVisible, 250UL, 10_000UL)
            : Math.Clamp(Prefs.PollMsHidden, 500UL, 30_000UL);
        _pollTimer.Interval = TimeSpan.FromMilliseconds(ms);
    }

    // -----------------------------------------------------------------------
    // Navigation, Device Selection & Drag-Drop Hover
    // -----------------------------------------------------------------------

    public void NavigateTo(NavWorkspace workspace)
    {
        bool changed = ActiveWorkspace != workspace;
        ActiveWorkspace = workspace;
        RaiseOnUi(WorkspaceRequested, workspace);
        if (changed)
        {
            RaiseOnUi(StateChanged);
        }
        if (workspace == NavWorkspace.Settings)
        {
            _ = RefreshLogsAsync();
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
        RaiseOnUi(StateChanged);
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
        RaiseOnUi(StateChanged);
    }

    public void JumpToComposeSms(string deviceId, string address)
    {
        SelectDevice(deviceId);
        ActiveMessagingTab = MessagingTab.Sms;
        SmsComposeAddresses = address;
        NavigateTo(NavWorkspace.Messaging);
        RaiseOnUi(StateChanged);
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
        RaiseOnUi(StateChanged);
    }

    public void NotifyViewMutated() => RaiseOnUi(StateChanged);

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
            PushErrorToast("Clipboard Error", ex.Message);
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
            PushWarningToast("Clipboard Empty", "Local clipboard does not contain plain text.");
            return null;
        }
        catch (Exception ex)
        {
            PushErrorToast("Clipboard Read Failed", ex.Message);
            return null;
        }
    }

    // -----------------------------------------------------------------------
    // Periodic Snapshot Polling & Tray Event Pump
    // -----------------------------------------------------------------------

    private void OnPollTimerTick()
    {
        _ = RefreshSnapshotAsync();
        if (WindowVisible && ActiveWorkspace == NavWorkspace.Settings)
        {
            _ = RefreshLogsAsync();
        }
    }

    private void OnFastTimerTick()
    {
        PruneExpiredToasts();

        if (!TraySupported)
        {
            return;
        }

        try
        {
            List<TrayEventDto> events = _backend.TrayDrainEvents();
            foreach (TrayEventDto ev in events)
            {
                HandleTrayEvent(ev);
            }
        }
        catch
        {
            // Keep UI responsive if tray drain transiently fails during shutdown.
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
                    PushWarningToast("Incoming Folder", "Start the daemon or verify the incoming folder exists.");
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
            case "quit":
                RequestQuit();
                break;
        }
    }

    public async Task RefreshAllAsync()
    {
        await RefreshSnapshotAsync();
        await RefreshLogsAsync();
        if (ActiveWorkspace == NavWorkspace.Settings)
        {
            await RefreshServiceStatusAsync();
        }
    }

    public async Task RefreshSnapshotAsync()
    {
        if (_pollInFlight || IsQuitting)
        {
            return;
        }
        _pollInFlight = true;
        try
        {
            GuiSnapshotResult res = await _backend.GetGuiSnapshotAsync(_shutdownCts.Token);
            ApplySnapshotResult(res);
        }
        catch (OperationCanceledException)
        {
            // Shutting down.
        }
        catch (Exception ex)
        {
            ConnectionKind = DaemonConnectionKind.Unreachable;
            ConnectionError = ex.Message;
            Snapshot = null;
            _seenPairingPrompts.Clear();
            PruneStaleSftpCredentials();
            SyncTray();
            RaiseOnUi(StateChanged);
        }
        finally
        {
            _pollInFlight = false;
        }
    }

    private void ApplySnapshotResult(GuiSnapshotResult res)
    {
        switch ((res.DaemonState ?? "stopped").ToLowerInvariant())
        {
            case "running" when res.Snapshot is not null:
                ConnectionKind = DaemonConnectionKind.Running;
                ConnectionError = null;
                Snapshot = res.Snapshot;

                // Keep SelectedDeviceId valid or auto-select a connected paired peer.
                bool selectedValid = !string.IsNullOrEmpty(SelectedDeviceId)
                    && Snapshot.Status.Paired.Any(
                        p => string.Equals(p.DeviceId, SelectedDeviceId, StringComparison.Ordinal));
                if (!selectedValid)
                {
                    SelectedDeviceId = ResolveActiveDevice()?.DeviceId;
                }

                // Clear outbound SAS banners once a peer finishes pairing.
                foreach (PairedDevice paired in Snapshot.Status.Paired)
                {
                    OutboundSasKeys.Remove(paired.DeviceId);
                }

                // Reset stale per-device plugin scope if that peer was unpaired.
                if (!string.IsNullOrEmpty(PluginScopeDeviceId)
                    && !Snapshot.Status.Paired.Any(
                        p => string.Equals(p.DeviceId, PluginScopeDeviceId, StringComparison.Ordinal)))
                {
                    PluginScopeDeviceId = null;
                }

                // Sync settings draft ONLY when clean (!Dirty) so 1s polls never clobber edits.
                Draft.SyncIfClean(Snapshot.Config);

                // Desktop toast alerts for newly arrived pending pairing requests.
                DetectNewPairingAlerts(Snapshot.Status.PendingPairings);
                break;

            case "unreachable":
                ConnectionKind = DaemonConnectionKind.Unreachable;
                ConnectionError = string.IsNullOrWhiteSpace(res.Error)
                    ? "Local daemon control pipe did not respond."
                    : res.Error;
                Snapshot = null;
                _seenPairingPrompts.Clear();
                break;

            default:
                ConnectionKind = DaemonConnectionKind.Stopped;
                ConnectionError = res.Error;
                Snapshot = null;
                _seenPairingPrompts.Clear();
                break;
        }

        PruneStaleSftpCredentials();
        SyncTray();
        RaiseOnUi(StateChanged);
    }

    private void DetectNewPairingAlerts(List<PairingSummary> pending)
    {
        var activeKeys = new HashSet<string>(StringComparer.Ordinal);
        foreach (PairingSummary item in pending)
        {
            string key = $"{item.DeviceId}|{item.Fingerprint}";
            activeKeys.Add(key);
            if (_seenPairingPrompts.Add(key) && Prefs.DesktopAlerts)
            {
                string sas = string.IsNullOrWhiteSpace(item.VerificationKey) ? "--------" : item.VerificationKey;
                PushWarningToast(
                    "Incoming Pairing Request",
                    $"{item.DeviceName} requests pairing (SAS key: {sas}).");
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
            RaiseOnUi(StateChanged);
        }
    }

    // -----------------------------------------------------------------------
    // System Tray Snapshot Sync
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
        int connectedCount = status.Paired.Count(p => p.Connected);
        string iconState = status.PendingPairings.Count > 0
            ? "attention"
            : (connectedCount > 0 ? "connected" : "idle");

        var devices = new List<TrayDeviceDto>(status.Paired.Count);
        foreach (PairedDevice dev in status.Paired)
        {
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
        foreach (PairingSummary p in status.PendingPairings)
        {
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
            string nextJson = System.Text.Json.JsonSerializer.Serialize(next, BridgeJson.Options);
            string? prevJson = _lastTraySnapshot is null
                ? null
                : System.Text.Json.JsonSerializer.Serialize(_lastTraySnapshot, BridgeJson.Options);

            if (!string.Equals(nextJson, prevJson, StringComparison.Ordinal))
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

    public async Task StartDaemonAsync()
    {
        try
        {
            await _backend.StartDaemonAsync();
            PushSuccessToast("Daemon Started", "Handfast background daemon is running.");
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Cannot Start Daemon", ex.Message);
        }
    }

    public async Task StopDaemonAsync()
    {
        try
        {
            await _backend.StopDaemonAsync();
            PushInfoToast("Daemon Stopped", "Handfast daemon shut down cleanly.");
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Cannot Stop Daemon", ex.Message);
        }
    }

    public async Task RestartDaemonAsync()
    {
        try
        {
            await _backend.RestartDaemonAsync();
            RestartRequired = false;
            PushSuccessToast("Daemon Restarted", "Handfast daemon restarted with updated settings.");
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Cannot Restart Daemon", ex.Message);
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
            PushInfoToast("Pairing Requested", $"Compare SAS key {sasKey} on {deviceName}.");
            RaiseOnUi(StateChanged);
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Pairing Request Failed", ex.Message);
        }
    }

    public async Task DecidePairingAsync(string deviceId, bool accept, string fingerprint)
    {
        try
        {
            await _backend.PairingDecisionAsync(deviceId, accept, fingerprint);
            PushSuccessToast(
                accept ? "Device Paired" : "Pairing Rejected",
                accept ? "TLS 1.3 certificate pinned to trust store." : "Rejected incoming pairing prompt.");
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Pairing Decision Failed", ex.Message);
        }
    }

    public async Task UnpairDeviceAsync(string deviceId)
    {
        try
        {
            await _backend.UnpairAsync(deviceId);
            ConfirmUnpairDeviceId = null;
            OutboundSasKeys.Remove(deviceId);
            PruneStaleSftpCredentials();
            PushInfoToast("Device Unpaired", $"Removed trusted certificate pin for {deviceId}.");
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Unpair Failed", ex.Message);
        }
    }

    public async Task ExecutePluginActionAsync(
        string deviceId,
        JsonNode action,
        string? successToast = null,
        bool refreshAfter = true)
    {
        try
        {
            await _backend.PluginActionAsync(deviceId, action);
            if (!string.IsNullOrWhiteSpace(successToast))
            {
                PushSuccessToast("Action Sent", successToast);
            }
            if (refreshAfter)
            {
                await RefreshSnapshotAsync();
            }
        }
        catch (Exception ex)
        {
            PushErrorToast("Action Failed", ex.Message);
        }
    }

    public void EnqueuePointerMove(string deviceId, int dx, int dy) =>
        _realtimeChannel.Writer.TryWrite(new RealtimeInputEvent(RealtimeKind.Move, deviceId, dx, dy));

    public void EnqueueScrollMove(string deviceId, int dx, int dy) =>
        _realtimeChannel.Writer.TryWrite(new RealtimeInputEvent(RealtimeKind.Scroll, deviceId, dx, dy));

    public void EnqueuePresenterMove(string deviceId, int dxMilli, int dyMilli) =>
        _realtimeChannel.Writer.TryWrite(new RealtimeInputEvent(RealtimeKind.Presenter, deviceId, dxMilli, dyMilli));

    private async Task PumpRealtimeInputAsync(CancellationToken ct)
    {
        ChannelReader<RealtimeInputEvent> reader = _realtimeChannel.Reader;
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
                        if (item.Kind == RealtimeKind.Presenter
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

                    JsonNode payload = item.Kind switch
                    {
                        RealtimeKind.Move => PluginActions.RemoteMove(totalDx, totalDy),
                        RealtimeKind.Scroll => PluginActions.RemoteScroll(totalDx, totalDy),
                        RealtimeKind.Presenter => PluginActions.PresenterPointer(
                            Math.Clamp(totalDx, -1000, 1000),
                            Math.Clamp(totalDy, -1000, 1000)),
                        _ => PluginActions.RemoteMove(totalDx, totalDy),
                    };

                    try
                    {
                        await _backend.PluginActionAsync(item.DeviceId, payload, ct);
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

    public async Task ShareFilesAsync(string deviceId, IReadOnlyList<string> filePaths)
    {
        if (filePaths.Count == 0)
        {
            return;
        }

        PushInfoToast("Streaming Files", $"Sending {filePaths.Count} file(s) to peer over TLS 1.3...");
        ActiveOutboundShares += filePaths.Count;
        RaiseOnUi(StateChanged);

        foreach (string path in filePaths)
        {
            string fileName = Path.GetFileName(path);
            if (string.IsNullOrEmpty(fileName))
            {
                fileName = path;
            }

            try
            {
                ulong bytes = await _backend.ShareFileAsync(deviceId, path);
                RecordTransferHistory(deviceId, fileName, bytes, null);
                PushSuccessToast("Transfer Complete", $"Sent {fileName} ({FormattingHelpers.FormatByteSize(bytes)}).");
            }
            catch (Exception ex)
            {
                RecordTransferHistory(deviceId, fileName, null, ex.Message);
                PushErrorToast($"Failed: {fileName}", ex.Message);
            }
            finally
            {
                ActiveOutboundShares = Math.Max(0, ActiveOutboundShares - 1);
                RaiseOnUi(StateChanged);
            }
        }

        await RefreshSnapshotAsync();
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
        RaiseOnUi(StateChanged);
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
            PushErrorToast($"Plugin Update Failed ({pluginName})", ex.Message);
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
            PushSuccessToast("Plugins Enabled", "Enabled all host-supported default plugins.");
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Bulk Enable Failed", ex.Message);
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
                PushInfoToast("Global Overrides Reset", "Restored default plugin inclusions.");
            }
            else
            {
                Pair<string, List<Pair<string, bool>>>? devList = Snapshot.DevicePluginOverrides
                    .FirstOrDefault(p => string.Equals(p.First, scopeDeviceId, StringComparison.Ordinal));
                if (devList is not null)
                {
                    foreach (Pair<string, bool> ov in devList.Second.ToList())
                    {
                        await _backend.SetDevicePluginEnabledAsync(scopeDeviceId, ov.First, null);
                    }
                }
                PushInfoToast("Device Overrides Reset", "Device now inherits global plugin defaults.");
            }
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Reset Overrides Failed", ex.Message);
        }
    }

    public async Task SaveDaemonConfigAsync()
    {
        SaveConfigRequest req = Draft.ToSaveRequest();
        // Keep Draft.Dirty = true until SaveConfigAsync succeeds so a validation error
        // never lets the next 1s snapshot poll overwrite unsaved user edits!
        Draft.Dirty = true;
        RaiseOnUi(StateChanged);

        try
        {
            bool restartNeeded = await _backend.SaveConfigAsync(req);
            Draft.Dirty = false;
            if (restartNeeded)
            {
                RestartRequired = true;
            }
            PushSuccessToast(
                "Configuration Saved",
                restartNeeded
                    ? "Saved plugins.toml. Restart the daemon to apply identity or folder changes."
                    : "Saved and hot-applied daemon configuration.");
            await RefreshSnapshotAsync();
        }
        catch (Exception ex)
        {
            PushErrorToast("Configuration Validation Failed", ex.Message);
            RaiseOnUi(StateChanged);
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
                PushWarningToast("SFTP Inactive", "Peer has not reported active SFTP session credentials yet. Click 'Start SFTP Browse' first.");
                return;
            }
            CachedSftpDeviceId = deviceId;
            CachedSftpCredentials = creds;
            RevealSftpPassword = false;
            PruneStaleSftpCredentials();
            if (CachedSftpCredentials is not null)
            {
                PushSuccessToast("SFTP Credentials Loaded", "On-demand ephemeral SFTP credentials retrieved.");
            }
            RaiseOnUi(StateChanged);
        }
        catch (Exception ex)
        {
            PushErrorToast("SFTP Credentials Error", ex.Message);
        }
    }

    public async Task UpdatePrefsAsync(GuiPrefs updated)
    {
        string prevTheme = FormattingHelpers.NormalizeThemeKey(Prefs.Theme);
        string nextTheme = FormattingHelpers.NormalizeThemeKey(updated.Theme);
        Prefs = updated with { Theme = nextTheme };

        if (!string.Equals(prevTheme, nextTheme, StringComparison.Ordinal))
        {
            RaiseOnUi(ThemeRequested, FormattingHelpers.ThemeToElementTheme(nextTheme));
        }

        UpdatePollTimerCadence();
        RaiseOnUi(StateChanged);

        try
        {
            await _backend.SaveGuiPrefsAsync(Prefs);
        }
        catch (Exception ex)
        {
            PushErrorToast("Cannot Save gui.toml", ex.Message);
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
            ServiceError = ex.Message;
        }
        RaiseOnUi(StateChanged);
    }

    public async Task InstallAutostartServiceAsync()
    {
        try
        {
            List<string> notes = await _backend.InstallServiceAsync();
            string msg = notes.Count > 0
                ? string.Join(" ", notes)
                : "Registered Handfast logon autostart task.";
            PushSuccessToast("Autostart Installed", msg);
            await RefreshServiceStatusAsync();
        }
        catch (Exception ex)
        {
            ServiceError = ex.Message;
            PushErrorToast("Autostart Install Failed", ex.Message);
            RaiseOnUi(StateChanged);
        }
    }

    public async Task UninstallAutostartServiceAsync()
    {
        try
        {
            await _backend.UninstallServiceAsync();
            PushInfoToast("Autostart Removed", "Removed Handfast logon autostart registration.");
            await RefreshServiceStatusAsync();
        }
        catch (Exception ex)
        {
            ServiceError = ex.Message;
            PushErrorToast("Autostart Removal Failed", ex.Message);
            RaiseOnUi(StateChanged);
        }
    }

    public async Task CheckForUpdatesAsync()
    {
        if (CheckingUpdates)
        {
            return;
        }
        CheckingUpdates = true;
        UpdateCheckError = null;
        RaiseOnUi(StateChanged);

        try
        {
            LastUpdateCheck = await _backend.CheckUpdatesAsync();
            if (LastUpdateCheck.UpdateAvailable)
            {
                PushWarningToast(
                    "Update Available",
                    $"Handfast v{LastUpdateCheck.Latest} ({LastUpdateCheck.Asset}) is available.");
            }
            else
            {
                PushSuccessToast("Up to Date", $"Installed Handfast v{LastUpdateCheck.Current} is current.");
            }
        }
        catch (Exception ex)
        {
            UpdateCheckError = ex.Message;
            PushErrorToast("Update Check Failed", ex.Message);
        }
        finally
        {
            CheckingUpdates = false;
            RaiseOnUi(StateChanged);
        }
    }

    public async Task ApplyUpdateAsync()
    {
        if (ApplyingUpdate)
        {
            return;
        }
        ApplyingUpdate = true;
        UpdateApplyError = null;
        RaiseOnUi(StateChanged);

        try
        {
            LastUpdateApplied = await _backend.ApplyUpdateAsync();
            PushSuccessToast("Update Installed", LastUpdateApplied.Summary);
        }
        catch (Exception ex)
        {
            UpdateApplyError = ex.Message;
            PushErrorToast("Update Install Failed", ex.Message);
        }
        finally
        {
            ApplyingUpdate = false;
            RaiseOnUi(StateChanged);
        }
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
            LogSnapshot = await _backend.ReadLogTailAsync(65536, 400, _shutdownCts.Token);
            RaiseOnUi(LogsChanged);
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

    // -----------------------------------------------------------------------
    // Toast Notification Stack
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
                title ?? string.Empty,
                message ?? string.Empty,
                DateTimeOffset.UtcNow + ttl));
            RaiseOnUi(ToastsChanged);
        });
    }

    public void DismissToast(ulong id)
    {
        int removed = _toasts.RemoveAll(t => t.Id == id);
        if (removed > 0)
        {
            RaiseOnUi(ToastsChanged);
        }
    }

    private void PruneExpiredToasts()
    {
        if (_toasts.Count == 0)
        {
            return;
        }
        DateTimeOffset now = DateTimeOffset.UtcNow;
        int removed = _toasts.RemoveAll(t => now >= t.ExpiresAt);
        if (removed > 0)
        {
            RaiseOnUi(ToastsChanged);
        }
    }
}
