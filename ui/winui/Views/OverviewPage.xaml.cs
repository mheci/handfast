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

    public OverviewPage()
    {
        InitializeComponent();
        ActualThemeChanged += (_, _) => Render();
    }

    protected override void OnNavigatedTo(NavigationEventArgs e)
    {
        base.OnNavigatedTo(e);
        _controller.StateChanged += Render;
        Render();
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e)
    {
        _controller.StateChanged -= Render;
        base.OnNavigatedFrom(e);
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
                    "Querying the local control channel for status and live telemetry..."),
                DaemonConnectionKind.Unreachable => (
                    "Control Channel Unreachable",
                    _controller.ConnectionError ?? "Local daemon named pipe did not respond."),
                _ => (
                    "Handfast Daemon is Stopped",
                    "Start the background daemon to advertise this desktop on your LAN, answer pairing prompts, and sync telemetry."),
            };
            OfflineEmptyCard.Title = title;
            OfflineEmptyCard.Description = desc;
            return;
        }

        OfflineEmptyCard.Visibility = Visibility.Collapsed;
        RunningContainer.Visibility = Visibility.Visible;

        DaemonStatus status = snap.Status;
        List<PairedDevice> connectedPaired = status.Paired.Where(d => d.Connected).ToList();
        int pendingCount = status.PendingPairings.Count;
        int transferCount = status.Transfers.Count + _controller.ActiveOutboundShares;

        // 1. KPI Metric Cards
        KpiDaemonValue.Text = "Running";
        KpiDaemonSub.Text = $"v{status.Version}  •  PID {status.Pid}  •  up {FormattingHelpers.FormatUptime(status.UptimeSecs)}";

        KpiPeersValue.Text = $"{connectedPaired.Count} / {status.Paired.Count}";
        KpiPeersPill.Text = connectedPaired.Count > 0 ? "Active" : "Standby";
        KpiPeersPill.Tone = connectedPaired.Count > 0 ? StatusTone.Success : StatusTone.Neutral;

        KpiPendingValue.Text = pendingCount.ToString();
        KpiPendingPill.Text = pendingCount > 0 ? "Action Needed" : "Clear";
        KpiPendingPill.Tone = pendingCount > 0 ? StatusTone.Warning : StatusTone.Neutral;
        KpiPendingSub.Text = pendingCount > 0 ? "Verify SAS key in Devices" : "No open SAS prompts";

        KpiTransfersValue.Text = transferCount.ToString();
        KpiTransfersPill.Text = transferCount > 0 ? "Streaming" : "Idle";
        KpiTransfersPill.Tone = transferCount > 0 ? StatusTone.Info : StatusTone.Neutral;
        KpiTransfersSub.Text = transferCount > 0 ? "Streaming encrypted TLS payload" : "Idle payload channel";

        // Pending Pairing Callout
        if (pendingCount > 0)
        {
            PendingPairingBanner.Message = $"{pendingCount} device(s) waiting for SAS pairing verification.";
            PendingPairingBanner.IsOpen = true;
            PendingPairingBanner.Visibility = Visibility.Visible;
        }
        else
        {
            PendingPairingBanner.IsOpen = false;
            PendingPairingBanner.Visibility = Visibility.Collapsed;
        }

        // 2. Identity Card
        IdentityNameText.Text = status.Identity.DeviceName;
        IdentityTypePill.Text = status.Identity.DeviceType;
        IdentityIdText.Text = status.Identity.DeviceId;
        IdentityFingerprintText.Text = status.Identity.Fingerprint;
        IdentityPortText.Text = $"{status.Identity.TcpPort} (UDP 1716 + TCP 1716..1764)";
        IdentityIncomingDirText.Text = status.IncomingDir;

        // 3. Connected Paired Devices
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
            RenderConnectedDevices(snap, connectedPaired);
        }

        // 4. Host Platform Adapter Coverage
        RenderAdapterCoverage(snap.RosterPlugins);
    }

    private void RenderConnectedDevices(GuiSnapshot snap, List<PairedDevice> connectedPaired)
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

        if (!_peersGate.TryAdvance(ActualTheme, string.Join("||", sigParts)))
        {
            return;
        }

        ConnectedDevicesPanel.Children.Clear();
        foreach (PairedDevice device in connectedPaired)
        {
            string deviceId = device.DeviceId;
            DeviceTelemetry? tel = snap.TelemetryFor(deviceId);

            var stack = new StackPanel { Spacing = 12 };

            var badgesRow = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 8,
                VerticalAlignment = VerticalAlignment.Center,
            };
            badgesRow.Children.Add(new StatusPill { Text = "Connected", Tone = StatusTone.Success });
            if (tel?.PeerLocked is bool locked)
            {
                badgesRow.Children.Add(new StatusPill
                {
                    Text = locked ? "Peer Locked" : "Unlocked",
                    Tone = locked ? StatusTone.Warning : StatusTone.Neutral,
                });
            }

            stack.Children.Add(FluentCardBuilder.HeaderRow(
                FluentCardBuilder.TitleBlock(device.DeviceName, $"{device.DeviceType}  •  {deviceId}"),
                badgesRow));

            var telRow = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 16,
                VerticalAlignment = VerticalAlignment.Center,
            };
            telRow.Children.Add(new BatteryGauge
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
                    telRow.Children.Add(new SignalBarsControl
                    {
                        Bars = sub.SignalStrength,
                        NetworkLabel = label,
                    });
                }
            }

            if (tel is not null)
            {
                int enabledPlugins = tel.Plugins.Count(p => p.Enabled);
                int totalPlugins = tel.Plugins.Count > 0 ? tel.Plugins.Count : snap.RosterPlugins.Count;
                telRow.Children.Add(new StatusPill
                {
                    Text = $"{enabledPlugins}/{totalPlugins} Plugins",
                    Tone = StatusTone.Accent,
                    ShowDot = false,
                });

                if (tel.Notifications.Count > 0)
                {
                    telRow.Children.Add(new StatusPill
                    {
                        Text = $"{tel.Notifications.Count} Notifications",
                        Tone = StatusTone.Info,
                    });
                }

                RemotePlayerTelemetry? activeTrack = tel.Players.FirstOrDefault(p => p.IsPlaying && !string.IsNullOrWhiteSpace(p.Title));
                if (activeTrack is not null)
                {
                    telRow.Children.Add(new StatusPill
                    {
                        Text = $"Playing: {activeTrack.Title}",
                        Tone = StatusTone.Success,
                    });
                }
            }
            stack.Children.Add(telRow);

            var actionsRow = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 8,
            };

            var pingBtn = new Button { Content = "Ping" };
            pingBtn.Click += (_, _) => _ = _controller.ExecutePluginActionAsync(
                deviceId,
                PluginActions.Ping(),
                $"Sent Ping to {device.DeviceName}.");
            actionsRow.Children.Add(pingBtn);

            var ringBtn = new Button { Content = "Ring Phone" };
            ringBtn.Click += (_, _) => _ = _controller.ExecutePluginActionAsync(
                deviceId,
                PluginActions.FindMyPhone(),
                $"Ringing {device.DeviceName}...");
            actionsRow.Children.Add(ringBtn);

            actionsRow.Children.Add(FluentCardBuilder.AccentButton(
                "Share File...",
                (_, _) => _controller.JumpToShareFiles(deviceId)));

            var pluginsBtn = new Button { Content = "31-Plugin Inclusions" };
            pluginsBtn.Click += (_, _) => _controller.JumpToPluginsForDevice(deviceId);
            actionsRow.Children.Add(pluginsBtn);

            stack.Children.Add(actionsRow);
            ConnectedDevicesPanel.Children.Add(FluentCardBuilder.Card(stack));
        }
    }

    private void RenderAdapterCoverage(List<PluginSlotStatus> roster)
    {
        if (roster.Count == 0)
        {
            AdapterCoverageCard.Visibility = Visibility.Collapsed;
            return;
        }

        AdapterCoverageCard.Visibility = Visibility.Visible;
        int supported = roster.Count(p => p.DesktopSupported);
        AdapterSubtitleText.Text = $"{supported} of {roster.Count} KDE Connect plugins supported natively on this Windows host";

        var byReq = new SortedDictionary<string, (int Ok, int Total)>(StringComparer.Ordinal);
        foreach (PluginSlotStatus slot in roster)
        {
            string key = slot.Requirement == "none" ? "protocol-core" : slot.Requirement;
            byReq.TryGetValue(key, out (int Ok, int Total) counts);
            counts.Total++;
            if (slot.DesktopSupported)
            {
                counts.Ok++;
            }
            byReq[key] = counts;
        }

        string sig = string.Join("|", byReq.Select(kv => $"{kv.Key}:{kv.Value.Ok}/{kv.Value.Total}"));
        if (!_adaptersGate.TryAdvance(ActualTheme, sig))
        {
            return;
        }

        AdapterPillsPanel.Children.Clear();
        foreach ((string reqTitle, (int okCount, int totalCount)) in byReq)
        {
            StatusTone tone = okCount == totalCount
                ? StatusTone.Success
                : (okCount > 0 ? StatusTone.Warning : StatusTone.Neutral);
            AdapterPillsPanel.Children.Add(new StatusPill
            {
                Text = $"{reqTitle}: {okCount}/{totalCount}",
                Tone = tone,
            });
        }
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
