using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Navigation;

namespace Handfast.WinUI.Views;

public sealed partial class OverviewPage : Page
{
    private readonly AppController _controller = App.Controller;
    private readonly RevisionGate _peersGate = new();
    private readonly RevisionGate _adaptersGate = new();
    private readonly List<FrameworkElement> _adapterCells = [];
    private double _viewportWidth = 960;
    private int _kpiCols = 4;
    private int _adapterCols = 3;
    private bool _compactCards;

    public OverviewPage()
    {
        InitializeComponent();
        ActualThemeChanged += (_, _) => Render();
    }

    protected override void OnNavigatedTo(NavigationEventArgs e)
    {
        base.OnNavigatedTo(e);
        _controller.StateChanged += Render;
        _controller.UptimeChanged += RenderUptimeOnly;
        ApplyResponsiveLayout(PageScroller.ActualWidth > 0 ? PageScroller.ActualWidth : _viewportWidth);
        Render();
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e)
    {
        _controller.StateChanged -= Render;
        _controller.UptimeChanged -= RenderUptimeOnly;
        base.OnNavigatedFrom(e);
    }

    private void RenderUptimeOnly()
    {
        if (_controller.ConnectionKind != DaemonConnectionKind.Running
            || _controller.Snapshot is not { } snap)
        {
            return;
        }

        DaemonStatus status = snap.Status;
        string next = _controller.AdvancedMode
            ? $"v{status.Version} · PID {status.Pid} · up {FormattingHelpers.FormatUptime(status.UptimeSecs)}"
            : $"Version {status.Version} · Up {FormattingHelpers.FormatUptime(status.UptimeSecs)}";
        if (!string.Equals(KpiDaemonSub.Text, next, StringComparison.Ordinal))
        {
            KpiDaemonSub.Text = next;
        }
    }

    private void OnPageSizeChanged(object sender, SizeChangedEventArgs e)
    {
        ApplyResponsiveLayout(e.NewSize.Width);
    }

    private void ApplyResponsiveLayout(double width)
    {
        if (width <= 0)
        {
            return;
        }

        _viewportWidth = width;
        PageScroller.Padding = width < 680
            ? new Thickness(16, 14, 16, 24)
            : new Thickness(24, 18, 24, 28);

        int nextKpiCols = width >= 840 ? 4 : (width >= 440 ? 2 : 1);
        if (nextKpiCols != _kpiCols || KpiGrid.RowDefinitions.Count == 0)
        {
            _kpiCols = nextKpiCols;
            FluentCardBuilder.ApplyResponsiveColumns(
                KpiGrid,
                [KpiCard0, KpiCard1, KpiCard2, KpiCard3],
                _kpiCols,
                columnSpacing: 12,
                rowSpacing: 12);
        }

        bool stackCardHeaders = width < 560;
        PositionHeaderPair(IdentityHeaderGrid, IdentityHeaderLeft, OpenIncomingButton, stackCardHeaders);
        PositionHeaderPair(AdapterHeaderGrid, AdapterHeaderLeft, InspectPluginsButton, stackCardHeaders);

        int nextAdapterCols = width >= 900 ? 3 : (width >= 560 ? 2 : 1);
        if (nextAdapterCols != _adapterCols)
        {
            _adapterCols = nextAdapterCols;
            if (_adapterCells.Count > 0)
            {
                FluentCardBuilder.ApplyResponsiveColumns(
                    AdapterCoverageGrid,
                    _adapterCells,
                    _adapterCols,
                    columnSpacing: 10,
                    rowSpacing: 10);
            }
        }

        bool nextCompact = width < 620;
        if (nextCompact != _compactCards)
        {
            _compactCards = nextCompact;
            _peersGate.Reset();
            Render();
        }
    }

    private static void PositionHeaderPair(
        Grid grid,
        FrameworkElement left,
        FrameworkElement right,
        bool stacked)
    {
        if (stacked)
        {
            Grid.SetRow(left, 0);
            Grid.SetColumn(left, 0);
            Grid.SetColumnSpan(left, 2);

            Grid.SetRow(right, 1);
            Grid.SetColumn(right, 0);
            Grid.SetColumnSpan(right, 2);
            right.HorizontalAlignment = HorizontalAlignment.Left;
        }
        else
        {
            Grid.SetRow(left, 0);
            Grid.SetColumn(left, 0);
            Grid.SetColumnSpan(left, 1);

            Grid.SetRow(right, 0);
            Grid.SetColumn(right, 1);
            Grid.SetColumnSpan(right, 1);
            right.HorizontalAlignment = HorizontalAlignment.Right;
        }
    }

    private void Render()
    {
        GuiSnapshot? snap = _controller.Snapshot;
        if (_controller.ConnectionKind != DaemonConnectionKind.Running || snap is null)
        {
            RunningContainer.Visibility = Visibility.Collapsed;
            OfflineEmptyCard.Visibility = Visibility.Visible;

            (string title, string desc) = _controller.ConnectionKind switch
            {
                DaemonConnectionKind.Connecting => (
                    "Connecting to Handfast Daemon",
                    "Checking local background daemon status and device connections..."),
                DaemonConnectionKind.Unreachable => (
                    "Background Daemon Unreachable",
                    _controller.ConnectionError ?? "The local daemon control channel did not respond."),
                _ => (
                    "Background Daemon Stopped",
                    "Start the daemon to make this computer discoverable on your network and connect paired devices."),
            };
            OfflineEmptyCard.Title = title;
            OfflineEmptyCard.Description = desc;
            return;
        }

        OfflineEmptyCard.Visibility = Visibility.Collapsed;
        RunningContainer.Visibility = Visibility.Visible;

        bool advanced = _controller.AdvancedMode;
        DaemonStatus status = snap.Status;
        List<PairedDevice> connectedPaired = status.Paired.Where(d => d.Connected).ToList();
        int pendingCount = status.PendingPairings.Count;
        int transferCount = status.Transfers.Count + _controller.ActiveOutboundShares;

        // 1. Summary Metric Cards (restrained, no green pills)
        KpiDaemonValue.Text = "Running";
        KpiDaemonSub.Text = advanced
            ? $"v{status.Version} · PID {status.Pid} · up {FormattingHelpers.FormatUptime(status.UptimeSecs)}"
            : $"Version {status.Version} · Up {FormattingHelpers.FormatUptime(status.UptimeSecs)}";

        KpiPeersValue.Text = $"{connectedPaired.Count} / {status.Paired.Count}";
        KpiPeersSub.Text = connectedPaired.Count > 0
            ? "Connected on local network"
            : (status.Paired.Count > 0 ? "Paired devices offline" : "No paired devices yet");

        KpiPendingValue.Text = pendingCount.ToString();
        KpiPendingPill.Visibility = pendingCount > 0 ? Visibility.Visible : Visibility.Collapsed;
        KpiPendingSub.Text = pendingCount > 0 ? "Awaiting verification" : "No pending requests";

        KpiTransfersValue.Text = transferCount.ToString();
        KpiTransfersSub.Text = transferCount > 0 ? "Streaming files now" : "Idle";

        if (pendingCount > 0)
        {
            PendingPairingBanner.Message = $"{pendingCount} nearby device(s) waiting for 8-character pairing key verification.";
            PendingPairingBanner.IsOpen = true;
            PendingPairingBanner.Visibility = Visibility.Visible;
        }
        else
        {
            PendingPairingBanner.IsOpen = false;
            PendingPairingBanner.Visibility = Visibility.Collapsed;
        }

        // 2. Connected Paired Devices
        if (connectedPaired.Count == 0)
        {
            NoPeersEmptyCard.Visibility = Visibility.Visible;
            ConnectedDevicesPanel.Visibility = Visibility.Collapsed;
            _peersGate.Reset();
        }
        else
        {
            NoPeersEmptyCard.Visibility = Visibility.Collapsed;
            ConnectedDevicesPanel.Visibility = Visibility.Visible;
            RenderConnectedDevices(snap, connectedPaired, advanced);
        }

        // 3. This Computer Identity Card
        string devType = FormattingHelpers.FriendlyDeviceType(status.Identity.DeviceType);
        IdentityNameText.Text = $"{status.Identity.DeviceName} ({devType})";
        IdentityIncomingDirText.Text = status.IncomingDir;

        AdvancedIdentityPanel.Visibility = advanced ? Visibility.Visible : Visibility.Collapsed;
        if (advanced)
        {
            IdentityIdText.Text = status.Identity.DeviceId;
            IdentityFingerprintText.Text = status.Identity.Fingerprint;
            IdentityPortText.Text = $"TCP {status.Identity.TcpPort} (UDP 1716 discovery · TCP 1716–1764 dynamic listener)";
        }

        // 4. Host Platform Adapter Coverage (Hidden unless AdvancedMode is enabled)
        if (!advanced || snap.RosterPlugins.Count == 0)
        {
            AdapterCoverageCard.Visibility = Visibility.Collapsed;
            _adaptersGate.Reset();
        }
        else
        {
            AdapterCoverageCard.Visibility = Visibility.Visible;
            RenderAdapterCoverage(snap.RosterPlugins);
        }
    }

    private void RenderConnectedDevices(
        GuiSnapshot snap,
        List<PairedDevice> connectedPaired,
        bool advanced)
    {
        var sigParts = new List<string>(connectedPaired.Count);
        foreach (PairedDevice dev in connectedPaired)
        {
            DeviceTelemetry? tel = snap.TelemetryFor(dev.DeviceId);
            int? bat = tel?.Battery?.Charge;
            bool chg = tel?.Battery?.Charging ?? false;
            string sims = tel?.Connectivity is { } c
                ? string.Join(",", c.Subscriptions.Select(s => $"{s.SlotId}:{s.NetworkType}:{s.SignalStrength}"))
                : "";
            int enabledCount = tel?.Plugins.Count(p => p.Enabled) ?? 0;
            int notifs = tel?.Notifications.Count ?? 0;
            string lockStr = tel?.PeerLocked?.ToString() ?? "";
            string track = tel?.Players.FirstOrDefault(p => p.IsPlaying)?.Title ?? "";
            sigParts.Add($"{dev.DeviceId}|{dev.DeviceName}|{dev.DeviceType}|{bat}|{chg}|{sims}|{enabledCount}|{notifs}|{lockStr}|{track}");
        }

        string sig = $"adv={advanced}#compact={_compactCards}||" + string.Join("||", sigParts);
        if (!_peersGate.TryAdvance(ActualTheme, sig))
        {
            return;
        }

        ConnectedDevicesPanel.Children.Clear();
        foreach (PairedDevice device in connectedPaired)
        {
            string deviceId = device.DeviceId;
            DeviceTelemetry? tel = snap.TelemetryFor(deviceId);

            var stack = new StackPanel { Spacing = 12 };

            var statusIndicators = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 10,
                VerticalAlignment = VerticalAlignment.Center,
            };
            statusIndicators.Children.Add(new StatusPill
            {
                Text = "Connected",
                Tone = StatusTone.Success,
            });
            if (tel?.PeerLocked == true)
            {
                statusIndicators.Children.Add(new StatusPill
                {
                    Text = "Screen Locked",
                    Tone = StatusTone.Warning,
                });
            }

            string typeLabel = FormattingHelpers.FriendlyDeviceType(device.DeviceType);
            string subtitle = advanced ? $"{typeLabel} · {deviceId}" : typeLabel;

            stack.Children.Add(FluentCardBuilder.ResponsiveHeaderRow(
                FluentCardBuilder.TitleBlock(device.DeviceName, subtitle),
                statusIndicators,
                stacked: _compactCards));

            // Telemetry line: battery + signal + plain secondary summary (no pill clutter)
            var metersRow = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 16,
                VerticalAlignment = VerticalAlignment.Center,
            };
            metersRow.Children.Add(new BatteryGauge
            {
                Charge = tel?.Battery?.Charge ?? -1,
                IsCharging = tel?.Battery?.Charging ?? false,
            });

            if (tel?.Connectivity is { } conn)
            {
                foreach (SignalSubscription sub in conn.Subscriptions)
                {
                    string label = conn.Subscriptions.Count > 1
                        ? $"SIM {sub.SlotId}: {sub.NetworkType}"
                        : sub.NetworkType;
                    metersRow.Children.Add(new SignalBarsControl
                    {
                        Bars = sub.SignalStrength,
                        NetworkLabel = label,
                    });
                }
            }
            stack.Children.Add(metersRow);

            if (tel is not null)
            {
                var summaryNotes = new List<string>();
                int enabledPlugins = tel.Plugins.Count(p => p.Enabled);
                if (enabledPlugins > 0)
                {
                    summaryNotes.Add($"{enabledPlugins} features active");
                }
                if (tel.Notifications.Count > 0)
                {
                    summaryNotes.Add(tel.Notifications.Count == 1
                        ? "1 active notification"
                        : $"{tel.Notifications.Count} active notifications");
                }
                RemotePlayerTelemetry? activeTrack = tel.Players.FirstOrDefault(
                    p => p.IsPlaying && !string.IsNullOrWhiteSpace(p.Title));
                if (activeTrack is not null)
                {
                    summaryNotes.Add($"Playing: {activeTrack.Title}");
                }

                if (summaryNotes.Count > 0)
                {
                    stack.Children.Add(FluentCardBuilder.CaptionText(string.Join("  ·  ", summaryNotes)));
                }
            }

            // Responsive wrapped action buttons
            var buttons = new List<FrameworkElement>();

            Button shareBtn = FluentCardBuilder.AccentButton(
                "Send Files...",
                (_, _) => _controller.JumpToShareFiles(deviceId));
            buttons.Add(shareBtn);

            var pingBtn = new Button { Content = "Ping" };
            pingBtn.Click += (_, _) => _ = _controller.ExecutePluginActionAsync(
                deviceId,
                PluginActions.Ping(),
                $"Sent Ping to {device.DeviceName}.");
            buttons.Add(pingBtn);

            var ringBtn = new Button { Content = "Ring Device" };
            ringBtn.Click += (_, _) => _ = _controller.ExecutePluginActionAsync(
                deviceId,
                PluginActions.FindMyPhone(),
                $"Ringing {device.DeviceName}...");
            buttons.Add(ringBtn);

            var pluginsBtn = new Button { Content = "Configure Features" };
            pluginsBtn.Click += (_, _) => _controller.JumpToPluginsForDevice(deviceId);
            buttons.Add(pluginsBtn);

            stack.Children.Add(FluentCardBuilder.BuildWrappedStrip(
                buttons,
                itemsPerRow: _compactCards ? 2 : 4));

            ConnectedDevicesPanel.Children.Add(FluentCardBuilder.Card(stack));
        }
    }

    private void RenderAdapterCoverage(List<PluginSlotStatus> roster)
    {
        int supported = roster.Count(p => p.DesktopSupported);
        AdapterSubtitleText.Text = $"{supported} of {roster.Count} KDE Connect plugins supported natively on this host";

        var byReq = new SortedDictionary<string, (int Ok, int Total)>(StringComparer.Ordinal);
        foreach (PluginSlotStatus slot in roster)
        {
            string key = string.IsNullOrWhiteSpace(slot.Requirement) || slot.Requirement == "none"
                ? "protocol-core"
                : slot.Requirement;
            byReq.TryGetValue(key, out (int Ok, int Total) counts);
            counts.Total++;
            if (slot.DesktopSupported)
            {
                counts.Ok++;
            }
            byReq[key] = counts;
        }

        string sig = $"cols={_adapterCols}|" + string.Join("|", byReq.Select(kv => $"{kv.Key}:{kv.Value.Ok}/{kv.Value.Total}"));
        if (!_adaptersGate.TryAdvance(ActualTheme, sig))
        {
            return;
        }

        _adapterCells.Clear();
        AdapterCoverageGrid.Children.Clear();

        foreach ((string reqSlug, (int okCount, int totalCount)) in byReq)
        {
            bool allSupported = okCount == totalCount;
            bool noneSupported = okCount == 0;

            var left = new StackPanel { Spacing = 2 };
            TextBlock friendlyTitle = FluentCardBuilder.BodyStrongText(
                FormattingHelpers.FriendlyAdapterLabel(reqSlug));
            friendlyTitle.TextWrapping = TextWrapping.Wrap;
            left.Children.Add(friendlyTitle);
            left.Children.Add(FluentCardBuilder.MonoText($"[{reqSlug}]", wrap: true, fontSize: 11));

            var status = new StatusPill
            {
                Text = noneSupported
                    ? $"0/{totalCount} on this OS"
                    : $"{okCount}/{totalCount} ready",
                Tone = noneSupported
                    ? StatusTone.Neutral
                    : (allSupported ? StatusTone.Success : StatusTone.Warning),
                ShowDot = true,
            };

            Border tile = FluentCardBuilder.SubtleCard(
                FluentCardBuilder.HeaderRow(left, status, columnSpacing: 10),
                new Thickness(12, 10, 12, 10));
            _adapterCells.Add(tile);
        }

        FluentCardBuilder.ApplyResponsiveColumns(
            AdapterCoverageGrid,
            _adapterCells,
            _adapterCols,
            columnSpacing: 10,
            rowSpacing: 10);
    }

    private void OnStartDaemonClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.StartDaemonAsync();

    private void OnReviewPairingsClicked(object sender, RoutedEventArgs e) =>
        _controller.NavigateTo(NavWorkspace.Devices);

    private void OnInspectPluginsClicked(object sender, RoutedEventArgs e) =>
        _controller.NavigateTo(NavWorkspace.Plugins);

    private void OnOpenIncomingClicked(object sender, RoutedEventArgs e)
    {
        string? dir = _controller.Snapshot?.Status.IncomingDir;
        if (!WindowInterop.OpenFolderInExplorer(dir))
        {
            _controller.PushWarningToast("Cannot Open Folder", "Incoming downloads folder does not exist yet.");
        }
    }

    private void OnCopyLocalIdClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.Snapshot is { } snap)
        {
            _controller.CopyToClipboard(snap.Status.Identity.DeviceId, "Copied local Device ID to clipboard.");
        }
    }

    private void OnCopyLocalFingerprintClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.Snapshot is { } snap)
        {
            _controller.CopyToClipboard(snap.Status.Identity.Fingerprint, "Copied local certificate SHA-256 fingerprint.");
        }
    }
}
