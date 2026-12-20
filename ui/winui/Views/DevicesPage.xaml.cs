using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Navigation;

namespace Handfast.WinUI.Views;

public sealed partial class DevicesPage : Page
{
    private readonly AppController _controller = App.Controller;
    private readonly RevisionGate _outboundGate = new();
    private readonly RevisionGate _pendingGate = new();
    private readonly RevisionGate _pairedGate = new();
    private readonly RevisionGate _nearbyGate = new();
    private bool _syncingInputs;
    private int _toolbarCols = 2;
    private bool _compactRows;

    public DevicesPage()
    {
        InitializeComponent();
        ActualThemeChanged += (_, _) => Render();
    }

    protected override void OnNavigatedTo(NavigationEventArgs e)
    {
        base.OnNavigatedTo(e);
        _syncingInputs = true;
        SearchBox.Text = _controller.DevicesSearch;
        CustomPingBox.Text = _controller.CustomPingMessage;
        _syncingInputs = false;

        _controller.StateChanged += Render;
        ApplyResponsiveLayout(PageScroller.ActualWidth > 0 ? PageScroller.ActualWidth : 900);
        Render();
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e)
    {
        _controller.StateChanged -= Render;
        base.OnNavigatedFrom(e);
    }

    private void OnPageSizeChanged(object sender, SizeChangedEventArgs e) =>
        ApplyResponsiveLayout(e.NewSize.Width);

    private void ApplyResponsiveLayout(double width)
    {
        if (width <= 0)
        {
            return;
        }

        PageScroller.Padding = width < 680
            ? new Thickness(16, 14, 16, 24)
            : new Thickness(24, 18, 24, 28);

        int nextCols = width >= 660 ? 2 : 1;
        if (nextCols != _toolbarCols || FilterToolbarGrid.RowDefinitions.Count == 0)
        {
            _toolbarCols = nextCols;
            FluentCardBuilder.ApplyResponsiveColumns(
                FilterToolbarGrid,
                [FilterSearchCell, FilterPingCell],
                _toolbarCols,
                columnSpacing: 16,
                rowSpacing: 12);
        }

        bool nextCompact = width < 720;
        if (nextCompact != _compactRows)
        {
            _compactRows = nextCompact;
            _outboundGate.Reset();
            _pendingGate.Reset();
            _pairedGate.Reset();
            _nearbyGate.Reset();
            Render();
        }
    }

    private void Render()
    {
        ClearSearchButton.Visibility = string.IsNullOrEmpty(_controller.DevicesSearch)
            ? Visibility.Collapsed
            : Visibility.Visible;
        ClearPingButton.Visibility = string.IsNullOrEmpty(_controller.CustomPingMessage)
            ? Visibility.Collapsed
            : Visibility.Visible;

        GuiSnapshot? snap = _controller.Snapshot;
        if (_controller.ConnectionKind != DaemonConnectionKind.Running || snap is null)
        {
            RunningContainer.Visibility = Visibility.Collapsed;
            OfflineEmptyCard.Visibility = Visibility.Visible;
            return;
        }

        OfflineEmptyCard.Visibility = Visibility.Collapsed;
        RunningContainer.Visibility = Visibility.Visible;

        bool advanced = _controller.AdvancedMode;
        DaemonStatus status = snap.Status;
        string needle = _controller.DevicesSearch.Trim().ToLowerInvariant();

        RenderOutboundSasBanners(snap, advanced);
        RenderPendingPairings(status.PendingPairings, advanced);
        RenderPairedDevices(snap, status.Paired, needle, advanced);
        RenderNearbyUnpaired(status, needle, advanced);
    }

    private void RenderOutboundSasBanners(GuiSnapshot snap, bool advanced)
    {
        if (_controller.OutboundSasKeys.Count == 0)
        {
            OutboundSasPanel.Visibility = Visibility.Collapsed;
            OutboundSasPanel.Children.Clear();
            _outboundGate.Reset();
            return;
        }

        OutboundSasPanel.Visibility = Visibility.Visible;
        string key = $"adv={advanced}#c={_compactRows}|"
            + string.Join("|", _controller.OutboundSasKeys.Select(kv => $"{kv.Key}:{kv.Value}"));
        if (!_outboundGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        OutboundSasPanel.Children.Clear();
        var infoColors = SemanticPalette.Resolve(StatusTone.Info, ActualTheme);

        foreach ((string devId, string sasKey) in _controller.OutboundSasKeys.ToList())
        {
            string peerLabel = FormattingHelpers.ResolvePeerDisplayName(snap, devId, includeRawId: advanced);

            var left = new StackPanel { Spacing = 2, VerticalAlignment = VerticalAlignment.Center };
            left.Children.Add(FluentCardBuilder.BodyStrongText($"Outbound pairing request sent to {peerLabel}"));
            left.Children.Add(FluentCardBuilder.CaptionText("Confirm this 8-character security key matches on the other device:"));

            var right = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 14,
                VerticalAlignment = VerticalAlignment.Center,
            };
            right.Children.Add(new TextBlock
            {
                Text = sasKey,
                FontFamily = FluentCardBuilder.MonoFontFamily(),
                FontSize = 20,
                FontWeight = Microsoft.UI.Text.FontWeights.Bold,
                Foreground = SemanticPalette.Brush(infoColors.Foreground),
                VerticalAlignment = VerticalAlignment.Center,
            });

            var dismissBtn = new Button { Content = "Dismiss", VerticalAlignment = VerticalAlignment.Center };
            dismissBtn.Click += (_, _) =>
            {
                _controller.OutboundSasKeys.Remove(devId);
                _controller.NotifyViewMutated();
            };
            right.Children.Add(dismissBtn);

            OutboundSasPanel.Children.Add(FluentCardBuilder.TintedCard(
                StatusTone.Info,
                ActualTheme,
                FluentCardBuilder.ResponsiveHeaderRow(left, right, stacked: _compactRows, spacing: 14)));
        }
    }

    private void RenderPendingPairings(List<PairingSummary> pending, bool advanced)
    {
        PendingCountPill.Text = pending.Count == 0 ? "None pending" : $"{pending.Count} pending";
        PendingCountPill.Tone = pending.Count > 0 ? StatusTone.Warning : StatusTone.Neutral;
        PendingCountPill.ShowDot = pending.Count > 0;

        if (pending.Count == 0)
        {
            NoPendingText.Visibility = Visibility.Visible;
            PendingRequestsPanel.Children.Clear();
            _pendingGate.Reset();
            return;
        }

        NoPendingText.Visibility = Visibility.Collapsed;
        string key = $"adv={advanced}#c={_compactRows}|"
            + string.Join("|", pending.Select(p => $"{p.DeviceId}:{p.DeviceName}:{p.Fingerprint}:{p.VerificationKey}"));
        if (!_pendingGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        PendingRequestsPanel.Children.Clear();
        var warnColors = SemanticPalette.Resolve(StatusTone.Warning, ActualTheme);

        foreach (PairingSummary pairing in pending)
        {
            string devId = pairing.DeviceId;
            string fingerprint = pairing.Fingerprint;
            string sas = string.IsNullOrWhiteSpace(pairing.VerificationKey) ? "--------" : pairing.VerificationKey;

            var infoStack = new StackPanel { Spacing = 4 };
            infoStack.Children.Add(FluentCardBuilder.TitleText(pairing.DeviceName, wrap: true));
            infoStack.Children.Add(FluentCardBuilder.CaptionText("Verify the 8-character pairing key below before trusting this device."));

            if (advanced)
            {
                infoStack.Children.Add(FluentCardBuilder.MonoText(devId, wrap: true));

                var fpRow = new StackPanel { Spacing = 4 };
                fpRow.Children.Add(FluentCardBuilder.MonoText($"SHA-256: {fingerprint}", wrap: true, fontSize: 11.5));
                var copyFpBtn = new Button { Content = "Copy Fingerprint", Padding = new Thickness(8, 2, 8, 2), FontSize = 11.5 };
                copyFpBtn.Click += (_, _) => _controller.CopyToClipboard(fingerprint, "Copied peer certificate SHA-256 fingerprint.");
                fpRow.Children.Add(copyFpBtn);
                infoStack.Children.Add(fpRow);
            }

            var sasStack = new StackPanel { HorizontalAlignment = HorizontalAlignment.Center };
            SolidColorBrush warnFgBrush = SemanticPalette.Brush(warnColors.Foreground);
            sasStack.Children.Add(new TextBlock
            {
                Text = "PAIRING KEY",
                FontSize = 10,
                FontWeight = Microsoft.UI.Text.FontWeights.SemiBold,
                HorizontalAlignment = HorizontalAlignment.Center,
                Foreground = warnFgBrush,
            });
            sasStack.Children.Add(new TextBlock
            {
                Text = sas,
                FontFamily = FluentCardBuilder.MonoFontFamily(),
                FontSize = 20,
                FontWeight = Microsoft.UI.Text.FontWeights.Bold,
                HorizontalAlignment = HorizontalAlignment.Center,
                Foreground = warnFgBrush,
            });

            Border sasPlaque = FluentCardBuilder.CodeBox(sasStack, new Thickness(14, 6, 14, 6));
            sasPlaque.BorderBrush = SemanticPalette.Brush(warnColors.Border);
            sasPlaque.VerticalAlignment = VerticalAlignment.Center;

            Button acceptBtn = FluentCardBuilder.AccentButton(
                "Accept & Trust",
                (_, _) => _ = _controller.DecidePairingAsync(devId, accept: true, fingerprint));

            var rejectBtn = new Button { Content = "Reject" };
            rejectBtn.Click += (_, _) => _ = _controller.DecidePairingAsync(devId, accept: false, fingerprint);

            StackPanel rightStrip = FluentCardBuilder.BuildWrappedStrip(
                [sasPlaque, acceptBtn, rejectBtn],
                itemsPerRow: _compactRows ? 2 : 3,
                itemSpacing: 10);

            PendingRequestsPanel.Children.Add(FluentCardBuilder.TintedCard(
                StatusTone.Warning,
                ActualTheme,
                FluentCardBuilder.ResponsiveHeaderRow(infoStack, rightStrip, stacked: _compactRows, spacing: 14),
                new Thickness(16, 14, 16, 14)));
        }
    }

    private void RenderPairedDevices(
        GuiSnapshot snap,
        List<PairedDevice> paired,
        string needle,
        bool advanced)
    {
        PairedCountPill.Text = $"{paired.Count} paired";

        List<PairedDevice> filtered = paired
            .Where(d => string.IsNullOrEmpty(needle)
                || d.DeviceName.Contains(needle, StringComparison.OrdinalIgnoreCase)
                || d.DeviceId.Contains(needle, StringComparison.OrdinalIgnoreCase)
                || d.DeviceType.Contains(needle, StringComparison.OrdinalIgnoreCase))
            .ToList();

        if (filtered.Count == 0)
        {
            NoPairedText.Text = paired.Count == 0
                ? "No paired devices yet. Pair a nearby device below or initiate pairing from KDE Connect on your phone."
                : "No paired devices match your filter.";
            NoPairedText.Visibility = Visibility.Visible;
            PairedDevicesPanel.Children.Clear();
            _pairedGate.Reset();
            return;
        }

        NoPairedText.Visibility = Visibility.Collapsed;
        string key = $"adv={advanced}#c={_compactRows}|"
            + string.Join("|", filtered.Select(d =>
            {
                BatteryTelemetry? b = snap.TelemetryFor(d.DeviceId)?.Battery;
                return $"{d.DeviceId}:{d.DeviceName}:{d.DeviceType}:{d.Connected}:{b?.Charge}:{b?.Charging}";
            }))
            + $"#confirm={_controller.ConfirmUnpairDeviceId}";

        if (!_pairedGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        PairedDevicesPanel.Children.Clear();
        foreach (PairedDevice dev in filtered)
        {
            string devId = dev.DeviceId;
            DeviceTelemetry? tel = snap.TelemetryFor(devId);
            string typeLabel = FormattingHelpers.FriendlyDeviceType(dev.DeviceType);

            var left = new StackPanel { Spacing = 6 };
            var titleRow = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 10,
                VerticalAlignment = VerticalAlignment.Center,
            };
            TextBlock nameTitle = FluentCardBuilder.TitleText(dev.DeviceName, wrap: true);
            nameTitle.VerticalAlignment = VerticalAlignment.Center;
            titleRow.Children.Add(nameTitle);
            titleRow.Children.Add(new StatusPill
            {
                Text = dev.Connected ? $"Connected · {typeLabel}" : $"Offline · {typeLabel}",
                Tone = SemanticPalette.ConnectionTone(dev.Connected, paired: true),
            });
            left.Children.Add(titleRow);

            var metaRow = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 12,
                VerticalAlignment = VerticalAlignment.Center,
            };
            if (tel?.Battery is { Charge: not null } bat)
            {
                metaRow.Children.Add(new BatteryGauge
                {
                    Charge = bat.Charge.Value,
                    IsCharging = bat.Charging,
                });
            }
            if (advanced)
            {
                TextBlock idBlock = FluentCardBuilder.MonoText(devId, wrap: true);
                idBlock.VerticalAlignment = VerticalAlignment.Center;
                metaRow.Children.Add(idBlock);

                var copyIdBtn = new Button { Content = "Copy ID", Padding = new Thickness(8, 2, 8, 2), FontSize = 11 };
                copyIdBtn.Click += (_, _) => _controller.CopyToClipboard(devId, $"Copied Device ID for {dev.DeviceName}.");
                metaRow.Children.Add(copyIdBtn);
            }
            if (metaRow.Children.Count > 0)
            {
                left.Children.Add(metaRow);
            }

            var actionButtons = new List<FrameworkElement>();

            var pingBtn = new Button { Content = "Ping", IsEnabled = dev.Connected };
            pingBtn.Click += (_, _) =>
            {
                string? custom = string.IsNullOrWhiteSpace(_controller.CustomPingMessage)
                    ? null
                    : _controller.CustomPingMessage.Trim();
                _ = _controller.ExecutePluginActionAsync(
                    devId,
                    PluginActions.Ping(custom),
                    $"Sent Ping to {dev.DeviceName}.");
            };
            actionButtons.Add(pingBtn);

            var ringBtn = new Button { Content = "Ring", IsEnabled = dev.Connected };
            ringBtn.Click += (_, _) => _ = _controller.ExecutePluginActionAsync(
                devId,
                PluginActions.FindMyPhone(),
                $"Ringing {dev.DeviceName}...");
            actionButtons.Add(ringBtn);

            var shareBtn = new Button { Content = "Send File", IsEnabled = dev.Connected };
            shareBtn.Click += (_, _) => _controller.JumpToShareFiles(devId);
            actionButtons.Add(shareBtn);

            var pluginsBtn = new Button { Content = "Features" };
            pluginsBtn.Click += (_, _) => _controller.JumpToPluginsForDevice(devId);
            actionButtons.Add(pluginsBtn);

            bool confirming = string.Equals(_controller.ConfirmUnpairDeviceId, devId, StringComparison.Ordinal);
            if (confirming)
            {
                var dangerColors = SemanticPalette.Resolve(StatusTone.Danger, ActualTheme);
                var confirmBtn = new Button
                {
                    Content = "Confirm Unpair",
                    Background = SemanticPalette.Brush(dangerColors.Background),
                    BorderBrush = SemanticPalette.Brush(dangerColors.Border),
                    Foreground = SemanticPalette.Brush(dangerColors.Foreground),
                };
                confirmBtn.Click += (_, _) => _ = _controller.UnpairDeviceAsync(devId);
                actionButtons.Add(confirmBtn);

                var cancelBtn = new Button { Content = "Cancel" };
                cancelBtn.Click += (_, _) =>
                {
                    _controller.ConfirmUnpairDeviceId = null;
                    _controller.NotifyViewMutated();
                };
                actionButtons.Add(cancelBtn);
            }
            else
            {
                var unpairBtn = new Button { Content = "Unpair" };
                unpairBtn.Click += (_, _) =>
                {
                    _controller.ConfirmUnpairDeviceId = devId;
                    _controller.NotifyViewMutated();
                };
                actionButtons.Add(unpairBtn);
            }

            StackPanel actionsStrip = FluentCardBuilder.BuildWrappedStrip(
                actionButtons,
                itemsPerRow: _compactRows ? 3 : 6,
                itemSpacing: 6);

            PairedDevicesPanel.Children.Add(FluentCardBuilder.SubtleCard(
                FluentCardBuilder.ResponsiveHeaderRow(left, actionsStrip, stacked: _compactRows)));
        }
    }

    private void RenderNearbyUnpaired(DaemonStatus status, string needle, bool advanced)
    {
        List<DeviceSummary> unpaired = status.Connected
            .Where(c => !status.Paired.Any(p => string.Equals(p.DeviceId, c.DeviceId, StringComparison.Ordinal)))
            .Where(c => string.IsNullOrEmpty(needle)
                || c.DeviceName.Contains(needle, StringComparison.OrdinalIgnoreCase)
                || c.DeviceId.Contains(needle, StringComparison.OrdinalIgnoreCase)
                || c.DeviceType.Contains(needle, StringComparison.OrdinalIgnoreCase))
            .ToList();

        NearbyCountPill.Text = $"{unpaired.Count} nearby";

        if (unpaired.Count == 0)
        {
            NoNearbyText.Visibility = Visibility.Visible;
            NearbyDevicesPanel.Children.Clear();
            _nearbyGate.Reset();
            return;
        }

        NoNearbyText.Visibility = Visibility.Collapsed;
        string key = $"adv={advanced}#c={_compactRows}|"
            + string.Join("|", unpaired.Select(u => $"{u.DeviceId}:{u.DeviceName}:{u.DeviceType}"));
        if (!_nearbyGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        NearbyDevicesPanel.Children.Clear();
        foreach (DeviceSummary peer in unpaired)
        {
            string devId = peer.DeviceId;
            string devName = peer.DeviceName;
            string typeLabel = FormattingHelpers.FriendlyDeviceType(peer.DeviceType);

            var left = new StackPanel { Spacing = 4 };
            left.Children.Add(FluentCardBuilder.TitleBlock(
                devName,
                advanced ? $"{typeLabel} · {devId}" : typeLabel));

            Button pairBtn = FluentCardBuilder.AccentButton(
                "Request Pairing",
                (_, _) => _ = _controller.RequestPairingAsync(devId, devName));
            pairBtn.VerticalAlignment = VerticalAlignment.Center;

            NearbyDevicesPanel.Children.Add(FluentCardBuilder.SubtleCard(
                FluentCardBuilder.ResponsiveHeaderRow(left, pairBtn, stacked: _compactRows)));
        }
    }

    private void OnStartDaemonClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.StartDaemonAsync();

    private void OnSearchTextChanged(object sender, TextChangedEventArgs e)
    {
        if (_syncingInputs)
        {
            return;
        }
        _controller.DevicesSearch = SearchBox.Text ?? string.Empty;
        Render();
    }

    private void OnClearSearchClicked(object sender, RoutedEventArgs e)
    {
        SearchBox.Text = string.Empty;
    }

    private void OnCustomPingTextChanged(object sender, TextChangedEventArgs e)
    {
        if (_syncingInputs)
        {
            return;
        }
        _controller.CustomPingMessage = CustomPingBox.Text ?? string.Empty;
        ClearPingButton.Visibility = string.IsNullOrEmpty(_controller.CustomPingMessage)
            ? Visibility.Collapsed
            : Visibility.Visible;
    }

    private void OnClearPingClicked(object sender, RoutedEventArgs e)
    {
        CustomPingBox.Text = string.Empty;
    }
}
