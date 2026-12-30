using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Handfast.WinUI.Views;
using Microsoft.UI.Composition.SystemBackdrops;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;
using Windows.ApplicationModel.DataTransfer;
using Windows.Storage;
using Windows.System;

namespace Handfast.WinUI;

public sealed partial class MainWindow : Window
{
    private sealed record DeviceComboOption(string DeviceId, string DisplayText)
    {
        public override string ToString() => DisplayText;
    }

    private readonly AppController _controller;
    private readonly AppWindow _appWindow;
    private readonly RevisionGate _comboGate = new();
    private bool _suppressNavCallback;
    private bool _suppressDeviceComboCallback;

    public MainWindow(AppController controller)
    {
        _controller = controller;
        InitializeComponent();

        if (!LaunchOptions.Current.StartMinimized)
        {
            EnsureBackdropConfigured();
        }
        ExtendsContentIntoTitleBar = true;
        SetTitleBar(CustomTitleBar);

        _appWindow = WindowInterop.GetAppWindow(this);
        WindowInterop.ApplyAppIcon(this);
#if SMOKE_VIEWS
        if (!LaunchOptions.Current.SmokeViews)
#endif
        {
            WindowInterop.SetInitialSizeAndCenter(this, 1180, 780);
        }
        WindowInterop.SetMinWindowSize(this, 640, 500);

        _appWindow.Closing += OnAppWindowClosing;
        Closed += OnWindowClosed;
        RootGrid.ActualThemeChanged += OnRootActualThemeChanged;
        RootGrid.Loaded += OnRootLoaded;
        SyncTitleBarTheme();

        _controller.StateChanged += RefreshShellChrome;
        _controller.UptimeChanged += RefreshUptimeOnly;
        _controller.ToastsChanged += RebuildToastStack;
        _controller.WorkspaceRequested += NavigateFrameToWorkspace;
        _controller.ThemeRequested += ApplyElementTheme;
        _controller.WindowVisibilityRequested += ApplyWindowVisibility;
        _controller.QuitRequested += Close;
    }

    public void InitializeLifecycle()
    {
        SelectNavItem(NavWorkspace.Overview);
#if SMOKE_VIEWS
        if (!LaunchOptions.Current.StartMinimized || LaunchOptions.Current.SmokeViews)
#else
        if (!LaunchOptions.Current.StartMinimized)
#endif
        {
            EnsureWorkspacePageLoaded(NavWorkspace.Overview);
            RefreshShellChrome();
#if SMOKE_VIEWS
            if (!LaunchOptions.Current.SmokeViews)
#endif
            {
                WindowInterop.ScheduleStartupHeapCompaction();
            }
        }
        _ = _controller.InitializeAsync(
            LaunchOptions.Current.StartMinimized,
            LaunchOptions.Current.SendToPaths);
    }

    public void AttachFromDeferredTrayStart()
    {
        ApplyElementTheme(FormattingHelpers.ThemeToElementTheme(_controller.Prefs.Theme));
        RootGrid.Visibility = Visibility.Visible;
        EnsureBackdropConfigured();
        SyncTitleBarTheme();
        SelectNavItem(_controller.ActiveWorkspace);
        SetTextIfChanged(HeaderTitleText, FormattingHelpers.WorkspaceTitle(_controller.ActiveWorkspace));
        SetTextIfChanged(HeaderSubtitleText, FormattingHelpers.WorkspaceSubtitle(_controller.ActiveWorkspace));
        EnsureWorkspacePageLoaded(_controller.ActiveWorkspace);
        RefreshShellChrome();
        RebuildToastStack();
        WindowInterop.ShowAndActivate(this);
    }

    private void EnsureBackdropConfigured()
    {
        if (SystemBackdrop is not null)
        {
            return;
        }
        if (MicaController.IsSupported())
        {
            SystemBackdrop = new MicaBackdrop { Kind = MicaKind.Base };
        }
        else if (DesktopAcrylicController.IsSupported())
        {
            SystemBackdrop = new DesktopAcrylicBackdrop();
        }
    }

    private void ApplyElementTheme(ElementTheme theme)
    {
        if (RootGrid.RequestedTheme != theme)
        {
            RootGrid.RequestedTheme = theme;
        }
        SyncTitleBarTheme(theme);
    }

    private void OnRootLoaded(object sender, RoutedEventArgs e) => SyncTitleBarTheme();

    private void OnRootActualThemeChanged(FrameworkElement sender, object args) => SyncTitleBarTheme();

    private void SyncTitleBarTheme(ElementTheme? requestedOverride = null)
    {
        ElementTheme requested = requestedOverride ?? RootGrid.RequestedTheme;
        WindowInterop.ApplyTitleBarTheme(this, requested, RootGrid.ActualTheme);
    }

    private void ApplyWindowVisibility(bool visible)
    {
#if SMOKE_VIEWS
        if (LaunchOptions.Current.SmokeViews)
        {
            return;
        }
#endif
        if (visible)
        {
            RootGrid.Visibility = Visibility.Visible;
            EnsureBackdropConfigured();
            SyncTitleBarTheme();
            EnsureWorkspacePageLoaded(_controller.ActiveWorkspace);
            RefreshShellChrome();
            WindowInterop.ShowAndActivate(this);
        }
        else
        {
            // Release active page XAML visual tree and Mica/Acrylic DirectComposition controller
            // while parked in the system tray so working set and DWM composition drop to minimum.
            WorkspaceFrame.Content = null;
            SystemBackdrop = null;
            RootGrid.Visibility = Visibility.Collapsed;
            WindowInterop.HideWindow(this);
        }
    }

    private void OnAppWindowClosing(AppWindow sender, AppWindowClosingEventArgs args)
    {
        if (FormattingHelpers.ShouldInterceptCloseToTray(
            _controller.Prefs.CloseToTray,
            _controller.TraySupported,
            _controller.IsQuitting || _controller.InstallerHandoffPending))
        {
            args.Cancel = true;
            _controller.SetWindowVisible(false);
            return;
        }

        _controller.ShutdownOnWindowClosed();
    }

    private void OnWindowClosed(object sender, WindowEventArgs args)
    {
        RootGrid.ActualThemeChanged -= OnRootActualThemeChanged;
        RootGrid.Loaded -= OnRootLoaded;
        _controller.StateChanged -= RefreshShellChrome;
        _controller.UptimeChanged -= RefreshUptimeOnly;
        _controller.ToastsChanged -= RebuildToastStack;
        _controller.WorkspaceRequested -= NavigateFrameToWorkspace;
        _controller.ThemeRequested -= ApplyElementTheme;
        _controller.WindowVisibilityRequested -= ApplyWindowVisibility;
        _controller.QuitRequested -= Close;
        _controller.ShutdownOnWindowClosed();
    }

    // -----------------------------------------------------------------------
    // Navigation & Keyboard Accelerators (Ctrl+R, Ctrl+1..8)
    // -----------------------------------------------------------------------

    private void OnNavSelectionChanged(NavigationView sender, NavigationViewSelectionChangedEventArgs args)
    {
        if (_suppressNavCallback)
        {
            return;
        }
        if (args.SelectedItemContainer?.Tag is string tag
            && Enum.TryParse(tag, out NavWorkspace workspace))
        {
            _controller.NavigateTo(workspace);
        }
    }

    private void NavigateFrameToWorkspace(NavWorkspace workspace)
    {
        SelectNavItem(workspace);
        SetTextIfChanged(HeaderTitleText, FormattingHelpers.WorkspaceTitle(workspace));
        SetTextIfChanged(HeaderSubtitleText, FormattingHelpers.WorkspaceSubtitle(workspace));

#if SMOKE_VIEWS
        if (!_controller.WindowVisible && !LaunchOptions.Current.SmokeViews)
#else
        if (!_controller.WindowVisible)
#endif
        {
            return;
        }
        EnsureWorkspacePageLoaded(workspace);
    }

    private void EnsureWorkspacePageLoaded(NavWorkspace workspace)
    {
        Type targetType = workspace switch
        {
            NavWorkspace.Overview => typeof(OverviewPage),
            NavWorkspace.Devices => typeof(DevicesPage),
            NavWorkspace.Share => typeof(SharePage),
            NavWorkspace.Messaging => typeof(MessagingPage),
            NavWorkspace.Media => typeof(MediaPage),
            NavWorkspace.RemoteInput => typeof(RemoteInputPage),
            NavWorkspace.Plugins => typeof(PluginsPage),
            NavWorkspace.Settings => typeof(SettingsPage),
            _ => typeof(OverviewPage),
        };

        if (WorkspaceFrame.Content?.GetType() != targetType)
        {
            WorkspaceFrame.Navigate(targetType, null, new SuppressNavigationTransitionInfo());
        }
    }

    private void SelectNavItem(NavWorkspace workspace)
    {
        NavigationViewItem target = workspace switch
        {
            NavWorkspace.Overview => NavOverview,
            NavWorkspace.Devices => NavDevices,
            NavWorkspace.Share => NavShare,
            NavWorkspace.Messaging => NavMessaging,
            NavWorkspace.Media => NavMedia,
            NavWorkspace.RemoteInput => NavRemoteInput,
            NavWorkspace.Plugins => NavPlugins,
            NavWorkspace.Settings => NavSettings,
            _ => NavOverview,
        };

        if (!ReferenceEquals(NavShell.SelectedItem, target))
        {
            _suppressNavCallback = true;
            NavShell.SelectedItem = target;
            _suppressNavCallback = false;
        }
    }

    private void OnRefreshAccelerator(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        args.Handled = true;
        _ = _controller.RefreshAllAsync();
    }

    private void OnWorkspaceAccelerator(KeyboardAccelerator sender, KeyboardAcceleratorInvokedEventArgs args)
    {
        NavWorkspace? target = sender.Key switch
        {
            VirtualKey.Number1 => NavWorkspace.Overview,
            VirtualKey.Number2 => NavWorkspace.Devices,
            VirtualKey.Number3 => NavWorkspace.Share,
            VirtualKey.Number4 => NavWorkspace.Messaging,
            VirtualKey.Number5 => NavWorkspace.Media,
            VirtualKey.Number6 => NavWorkspace.RemoteInput,
            VirtualKey.Number7 => NavWorkspace.Plugins,
            VirtualKey.Number8 => NavWorkspace.Settings,
            _ => null,
        };

        if (target is NavWorkspace ws)
        {
            args.Handled = true;
            _controller.NavigateTo(ws);
        }
    }

    // -----------------------------------------------------------------------
    // Shell Header, InfoBadges & Toast Overlay Rendering
    // -----------------------------------------------------------------------

    private void RefreshShellChrome()
    {
#if SMOKE_VIEWS
        if (!_controller.WindowVisible && !LaunchOptions.Current.SmokeViews)
#else
        if (!_controller.WindowVisible)
#endif
        {
            return;
        }

        SetTextIfChanged(HeaderTitleText, FormattingHelpers.WorkspaceTitle(_controller.ActiveWorkspace));
        SetTextIfChanged(HeaderSubtitleText, FormattingHelpers.WorkspaceSubtitle(_controller.ActiveWorkspace));
        ThemeCycleButton.Content = $"Theme: {FormattingHelpers.ThemeDisplayLabel(_controller.Prefs.Theme)}";
        AdvancedModeButton.IsChecked = _controller.AdvancedMode;
        AdvancedModeButton.Content = _controller.AdvancedMode ? "Advanced: On" : "Advanced";
        HideToTrayButton.IsEnabled = _controller.TraySupported;
        UpdatePaneFooterVisibility();

        GuiSnapshot? snap = _controller.Snapshot;
        switch (_controller.ConnectionKind)
        {
            case DaemonConnectionKind.Running when snap is not null:
                int onlineCount = 0;
                for (int i = 0; i < snap.Status.Paired.Count; i++)
                {
                    if (snap.Status.Paired[i].Connected)
                    {
                        onlineCount++;
                    }
                }
                TitleDaemonPill.Text = _controller.AdvancedMode
                    ? $"Running · v{snap.Status.Version} · PID {snap.Status.Pid}"
                    : "Running";
                TitleDaemonPill.Tone = StatusTone.Success;
                SetTextIfChanged(
                    FooterStatusLine,
                    $"{onlineCount}/{snap.Status.Paired.Count} connected · up {FormattingHelpers.FormatUptime(snap.Status.UptimeSecs)}");
                DaemonToggleButton.Content = "Stop Daemon";
                DaemonRestartButton.Visibility = (_controller.RestartRequired || _controller.AdvancedMode)
                    ? Visibility.Visible
                    : Visibility.Collapsed;
                break;

            case DaemonConnectionKind.Connecting:
                TitleDaemonPill.Text = "Connecting...";
                TitleDaemonPill.Tone = StatusTone.Neutral;
                SetTextIfChanged(FooterStatusLine, "Connecting to daemon...");
                DaemonToggleButton.Content = "Start Daemon";
                DaemonRestartButton.Visibility = Visibility.Collapsed;
                break;

            case DaemonConnectionKind.Unreachable:
                TitleDaemonPill.Text = "Unreachable";
                TitleDaemonPill.Tone = StatusTone.Danger;
                SetTextIfChanged(FooterStatusLine, "Daemon unreachable");
                DaemonToggleButton.Content = "Start Daemon";
                DaemonRestartButton.Visibility = Visibility.Collapsed;
                break;

            default:
                TitleDaemonPill.Text = "Stopped";
                TitleDaemonPill.Tone = StatusTone.Warning;
                SetTextIfChanged(FooterStatusLine, "Daemon stopped");
                DaemonToggleButton.Content = "Start Daemon";
                DaemonRestartButton.Visibility = Visibility.Collapsed;
                break;
        }

        // InfoBadges on Sidebar NavigationViewItems
        int pendingCount = snap?.Status.PendingPairings.Count ?? 0;
        DevicesInfoBadge.Value = pendingCount;
        DevicesInfoBadge.Visibility = pendingCount > 0 ? Visibility.Visible : Visibility.Collapsed;

        int transferCount = (snap?.Status.Transfers.Count ?? 0) + _controller.ActiveOutboundShares;
        ShareInfoBadge.Value = transferCount;
        ShareInfoBadge.Visibility = transferCount > 0 ? Visibility.Visible : Visibility.Collapsed;

        int notifCount = _controller.ActiveTelemetry?.Notifications.Count ?? 0;
        MessagingInfoBadge.Value = notifCount;
        MessagingInfoBadge.Visibility = notifCount > 0 ? Visibility.Visible : Visibility.Collapsed;

        // Active Target Paired Device ComboBox
        UpdateTargetDeviceCombo(snap);

        // Top Bar Battery Gauge for connected active device
        BatteryTelemetry? bat = _controller.ConnectedActiveDevice is not null
            ? _controller.ActiveTelemetry?.Battery
            : null;
        if (bat is not null && bat.Charge.HasValue)
        {
            TopBarBatteryGauge.Charge = bat.Charge.Value;
            TopBarBatteryGauge.IsCharging = bat.Charging;
            TopBarBatteryGauge.Visibility = Visibility.Visible;
        }
        else
        {
            TopBarBatteryGauge.Visibility = Visibility.Collapsed;
        }
    }

    private void RefreshUptimeOnly()
    {
        if (PaneFooterPanel.Visibility != Visibility.Visible
            || _controller.ConnectionKind != DaemonConnectionKind.Running
            || _controller.Snapshot is not { } snap)
        {
            return;
        }

        int onlineCount = 0;
        List<PairedDevice> paired = snap.Status.Paired;
        for (int i = 0; i < paired.Count; i++)
        {
            if (paired[i].Connected)
            {
                onlineCount++;
            }
        }
        SetTextIfChanged(
            FooterStatusLine,
            $"{onlineCount}/{paired.Count} connected · up {FormattingHelpers.FormatUptime(snap.Status.UptimeSecs)}");
    }

    private static void SetTextIfChanged(TextBlock block, string value)
    {
        if (!string.Equals(block.Text, value, StringComparison.Ordinal))
        {
            block.Text = value;
        }
    }

    private void UpdateTargetDeviceCombo(GuiSnapshot? snap)
    {
        List<PairedDevice> paired = snap?.Status.Paired ?? [];
        if (paired.Count == 0)
        {
            if (_comboGate.TryAdvance(RootGrid.ActualTheme, "<empty>"))
            {
                _suppressDeviceComboCallback = true;
                TargetDeviceCombo.Items.Clear();
                TargetDeviceCombo.IsEnabled = false;
                _suppressDeviceComboCallback = false;
            }
            return;
        }

        string activeId = _controller.ResolveActiveDevice()?.DeviceId ?? paired[0].DeviceId;
        string key = string.Join("|", paired.Select(p => $"{p.DeviceId}:{p.DeviceName}:{p.Connected}"))
            + $"#{activeId}";

        if (!_comboGate.TryAdvance(RootGrid.ActualTheme, key))
        {
            return;
        }

        _suppressDeviceComboCallback = true;
        TargetDeviceCombo.Items.Clear();
        DeviceComboOption? selectedOption = null;

        foreach (PairedDevice dev in paired)
        {
            string stateLabel = dev.Connected ? "Online" : "Offline";
            var opt = new DeviceComboOption(dev.DeviceId, $"{dev.DeviceName} ({stateLabel})");
            TargetDeviceCombo.Items.Add(opt);
            if (string.Equals(dev.DeviceId, activeId, StringComparison.Ordinal))
            {
                selectedOption = opt;
            }
        }

        TargetDeviceCombo.IsEnabled = true;
        TargetDeviceCombo.SelectedItem = selectedOption ?? TargetDeviceCombo.Items.FirstOrDefault();
        _suppressDeviceComboCallback = false;
    }

    private void RebuildToastStack()
    {
        UpdateToastStackWidth(RootGrid.ActualWidth);
        ToastStackPanel.Children.Clear();
        foreach (ToastNotification toast in _controller.Toasts)
        {
            ulong toastId = toast.Id;
            var bar = new InfoBar
            {
                IsOpen = true,
                IsClosable = true,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                Title = toast.Title ?? string.Empty,
                Severity = toast.Severity switch
                {
                    ToastSeverity.Success => InfoBarSeverity.Success,
                    ToastSeverity.Warning => InfoBarSeverity.Warning,
                    ToastSeverity.Error => InfoBarSeverity.Error,
                    _ => InfoBarSeverity.Informational,
                },
            };
            if (!string.IsNullOrWhiteSpace(toast.Message))
            {
                bar.Content = new TextBlock
                {
                    Text = toast.Message,
                    TextWrapping = TextWrapping.Wrap,
                    FontSize = 12.5,
                    Margin = new Thickness(0, 0, 0, 12),
                    IsTextSelectionEnabled = true,
                };
            }
            bar.CloseButtonClick += (_, _) => _controller.DismissToast(toastId);
            ToastStackPanel.Children.Add(bar);
        }
    }

    private void UpdateToastStackWidth(double windowWidth)
    {
        double targetWidth = windowWidth > 0
            ? Math.Clamp(windowWidth - 36, 260, 388)
            : 360;
        ToastStackPanel.Width = targetWidth;
        ToastStackPanel.MaxWidth = targetWidth;
    }

    // -----------------------------------------------------------------------
    // Top Bar & Footer Click Handlers
    // -----------------------------------------------------------------------

    private void OnTargetDeviceSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_suppressDeviceComboCallback)
        {
            return;
        }
        if (TargetDeviceCombo.SelectedItem is DeviceComboOption opt)
        {
            _controller.SelectDevice(opt.DeviceId);
        }
    }

    private void OnDaemonToggleClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectionKind == DaemonConnectionKind.Running)
        {
            _ = _controller.StopDaemonAsync();
        }
        else
        {
            _ = _controller.StartDaemonAsync();
        }
    }

    private void OnDaemonRestartClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.RestartDaemonAsync();

    private void OnRefreshClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.RefreshAllAsync();

    private void OnThemeCycleClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.CycleThemeAsync();

    private void OnAdvancedModeClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.SetAdvancedModeAsync(AdvancedModeButton.IsChecked == true);

    private void OnRootSizeChanged(object sender, SizeChangedEventArgs e)
    {
        double w = e.NewSize.Width;
        CustomTitleBar.Padding = w < 720
            ? new Thickness(48, 0, 148, 0)
            : new Thickness(14, 0, 152, 0);
        HeaderBarBorder.Padding = w < 720
            ? new Thickness(16, 12, 16, 12)
            : new Thickness(24, 14, 24, 14);
        GlobalDropBanner.Margin = w < 720
            ? new Thickness(16, 12, 16, 0)
            : new Thickness(24, 14, 24, 0);
        UpdateToastStackWidth(w);
        UpdatePaneFooterVisibility();
    }

    private void OnHeaderBarSizeChanged(object sender, SizeChangedEventArgs e)
    {
        double width = e.NewSize.Width;
        bool stackHeader = width < 860;
        bool wrapActionGroups = width < 640;

        if (stackHeader)
        {
            Grid.SetRow(HeaderTitlePanel, 0);
            Grid.SetColumn(HeaderTitlePanel, 0);
            Grid.SetColumnSpan(HeaderTitlePanel, 2);

            Grid.SetRow(HeaderActionsGrid, 1);
            Grid.SetColumn(HeaderActionsGrid, 0);
            Grid.SetColumnSpan(HeaderActionsGrid, 2);
            HeaderActionsGrid.HorizontalAlignment = HorizontalAlignment.Left;
        }
        else
        {
            Grid.SetRow(HeaderTitlePanel, 0);
            Grid.SetColumn(HeaderTitlePanel, 0);
            Grid.SetColumnSpan(HeaderTitlePanel, 1);

            Grid.SetRow(HeaderActionsGrid, 0);
            Grid.SetColumn(HeaderActionsGrid, 1);
            Grid.SetColumnSpan(HeaderActionsGrid, 1);
            HeaderActionsGrid.HorizontalAlignment = HorizontalAlignment.Right;
        }

        if (wrapActionGroups)
        {
            Grid.SetRow(HeaderPeerGroup, 0);
            Grid.SetColumn(HeaderPeerGroup, 0);
            Grid.SetRow(HeaderButtonsGroup, 1);
            Grid.SetColumn(HeaderButtonsGroup, 0);
        }
        else
        {
            Grid.SetRow(HeaderPeerGroup, 0);
            Grid.SetColumn(HeaderPeerGroup, 0);
            Grid.SetRow(HeaderButtonsGroup, 0);
            Grid.SetColumn(HeaderButtonsGroup, 1);
        }
    }

    private void OnNavPaneStateChanged(NavigationView sender, object args) =>
        UpdatePaneFooterVisibility();

    private void OnNavDisplayModeChanged(NavigationView sender, NavigationViewDisplayModeChangedEventArgs args) =>
        UpdatePaneFooterVisibility();

    private void UpdatePaneFooterVisibility()
    {
        bool showFullFooter = NavShell.IsPaneOpen
            || NavShell.DisplayMode == NavigationViewDisplayMode.Expanded;
        PaneFooterPanel.Visibility = showFullFooter ? Visibility.Visible : Visibility.Collapsed;
    }

    private void OnHideToTrayClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.TraySupported)
        {
            _controller.SetWindowVisible(false);
        }
    }

    private void OnQuitAppClicked(object sender, RoutedEventArgs e) =>
        _controller.RequestQuit();

    // -----------------------------------------------------------------------
    // Window-Wide File, Folder, URL & Text Drag & Drop
    // -----------------------------------------------------------------------

    private const int MaxExpandedDropFiles = 100;

    private static async Task<List<IStorageFile>> ExpandDroppedStorageFilesAsync(IReadOnlyList<IStorageItem> items)
    {
        var files = new List<IStorageFile>(items.Count);
        foreach (IStorageItem item in items)
        {
            if (files.Count >= MaxExpandedDropFiles)
            {
                break;
            }
            if (item is IStorageFile file)
            {
                files.Add(file);
            }
            else if (item is IStorageFolder folder)
            {
                try
                {
                    IReadOnlyList<IStorageFile> children = await folder.GetFilesAsync();
                    foreach (IStorageFile child in children)
                    {
                        if (files.Count >= MaxExpandedDropFiles)
                        {
                            break;
                        }
                        files.Add(child);
                    }
                }
                catch
                {
                    // Skip unreadable folder cleanly.
                }
            }
        }
        return files;
    }

    private async void OnRootDragOver(object sender, DragEventArgs e)
    {
        bool hasStorage = e.DataView.Contains(StandardDataFormats.StorageItems);
        bool hasWebLink = !hasStorage && e.DataView.Contains(StandardDataFormats.WebLink);
        bool hasText = !hasStorage && !hasWebLink && e.DataView.Contains(StandardDataFormats.Text);
        if (!hasStorage && !hasWebLink && !hasText)
        {
            return;
        }

        DragOperationDeferral deferral = e.GetDeferral();
        try
        {
            PairedDevice? target = _controller.ConnectedActiveDevice;
            if (hasStorage)
            {
                IReadOnlyList<IStorageItem> items = await e.DataView.GetStorageItemsAsync();
                List<IStorageFile> storageFiles = await ExpandDroppedStorageFilesAsync(items);
                List<string> fileNames = storageFiles.Select(f => f.Name).ToList();
                if (fileNames.Count == 0)
                {
                    e.AcceptedOperation = DataPackageOperation.None;
                    return;
                }

                e.AcceptedOperation = DataPackageOperation.Copy;
                e.DragUIOverride.Caption = target is not null
                    ? $"Send {fileNames.Count} file(s) to {target.DeviceName}"
                    : "Connect a paired peer to stream files";

                _controller.SetHoveredDropFiles(fileNames);
                if (_controller.ActiveWorkspace != NavWorkspace.Share)
                {
                    GlobalDropBannerText.Text = target is not null
                        ? $"Drop {fileNames.Count} file(s) anywhere to stream immediately to {target.DeviceName}."
                        : $"Drop {fileNames.Count} file(s) — connect and select a paired peer first.";
                    GlobalDropBanner.Visibility = Visibility.Visible;
                }
                else
                {
                    GlobalDropBanner.Visibility = Visibility.Collapsed;
                }
                return;
            }

            e.AcceptedOperation = DataPackageOperation.Copy;
            string payloadNoun = hasWebLink ? "link" : "text";
            e.DragUIOverride.Caption = target is not null
                ? $"Share {payloadNoun} with {target.DeviceName}"
                : $"Connect a paired peer to share {payloadNoun}";
            if (_controller.ActiveWorkspace != NavWorkspace.Share)
            {
                GlobalDropBannerText.Text = target is not null
                    ? $"Drop {payloadNoun} anywhere to send immediately to {target.DeviceName}."
                    : $"Drop {payloadNoun} — connect and select a paired peer first.";
                GlobalDropBanner.Visibility = Visibility.Visible;
            }
            else
            {
                GlobalDropBanner.Visibility = Visibility.Collapsed;
            }
        }
        catch
        {
            e.AcceptedOperation = DataPackageOperation.Copy;
        }
        finally
        {
            deferral.Complete();
        }
    }

    private void OnRootDragLeave(object sender, DragEventArgs e)
    {
        GlobalDropBanner.Visibility = Visibility.Collapsed;
        _controller.SetHoveredDropFiles(null);
    }

    private async void OnRootDrop(object sender, DragEventArgs e)
    {
        GlobalDropBanner.Visibility = Visibility.Collapsed;
        _controller.SetHoveredDropFiles(null);

        try
        {
            PairedDevice? target = _controller.ConnectedActiveDevice;

            if (e.DataView.Contains(StandardDataFormats.StorageItems))
            {
                IReadOnlyList<IStorageItem> items = await e.DataView.GetStorageItemsAsync();
                List<IStorageFile> storageFiles = await ExpandDroppedStorageFilesAsync(items);
                List<string> paths = storageFiles
                    .Select(f => f.Path)
                    .Where(p => !string.IsNullOrWhiteSpace(p))
                    .ToList();

                if (paths.Count == 0)
                {
                    return;
                }

                if (target is null)
                {
                    _controller.PushWarningToast(
                        "No Device Connected",
                        "Connect a paired device before dropping files.");
                    return;
                }

                _controller.NavigateTo(NavWorkspace.Share);
                await _controller.ShareFilesAsync(target.DeviceId, paths);
                return;
            }

            if (e.DataView.Contains(StandardDataFormats.WebLink))
            {
                Uri uri = await e.DataView.GetWebLinkAsync();
                string url = uri?.ToString() ?? string.Empty;
                if (!AppController.IsAllowedShareUrl(url))
                {
                    _controller.PushWarningToast("Unsupported Link", "Only web and email links can be opened on your device.");
                    return;
                }

                _controller.ShareUrlDraft = url;
                _controller.NavigateTo(NavWorkspace.Share);
                if (target is null)
                {
                    _controller.PushWarningToast("No Device Connected", "Connect a paired device to open this link.");
                    return;
                }
                await _controller.ExecutePluginActionAsync(
                    target.DeviceId,
                    PluginActions.ShareUrl(url),
                    $"Opened link on {target.DeviceName}.");
                return;
            }

            if (e.DataView.Contains(StandardDataFormats.Text))
            {
                string droppedText = await e.DataView.GetTextAsync();
                DroppedTextKind kind = FormattingHelpers.ClassifyDroppedTextPayload(droppedText);
                if (kind == DroppedTextKind.Empty)
                {
                    return;
                }

                _controller.NavigateTo(NavWorkspace.Share);
                if (kind == DroppedTextKind.Url)
                {
                    string trimmedUrl = droppedText.Trim();
                    _controller.ShareUrlDraft = trimmedUrl;
                    if (target is null)
                    {
                        _controller.PushWarningToast("No Device Connected", "Connect a paired device to open this link.");
                        return;
                    }
                    await _controller.ExecutePluginActionAsync(
                        target.DeviceId,
                        PluginActions.ShareUrl(trimmedUrl),
                        $"Opened link on {target.DeviceName}.");
                }
                else
                {
                    _controller.ShareTextDraft = droppedText;
                    if (target is null)
                    {
                        _controller.PushWarningToast("No Device Connected", "Connect a paired device to send this text.");
                        return;
                    }
                    await _controller.ExecutePluginActionAsync(
                        target.DeviceId,
                        PluginActions.ShareText(droppedText),
                        $"Sent text to {target.DeviceName}.");
                }
            }
        }
        catch (Exception ex)
        {
            _controller.PushErrorToast("Couldn't Send", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't read the dropped item."));
        }
    }
}
