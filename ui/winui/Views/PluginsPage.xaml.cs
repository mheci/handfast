using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Navigation;

namespace Handfast.WinUI.Views;

public sealed partial class PluginsPage : Page
{
    private sealed record ScopeDeviceOption(string DeviceId, string Label);

    private readonly AppController _controller = App.Controller;
    private readonly RevisionGate _comboGate = new();
    private readonly RevisionGate _listGate = new();
    private bool _syncingControls;

    public PluginsPage()
    {
        InitializeComponent();
        ActualThemeChanged += (_, _) => Render();
    }

    protected override void OnNavigatedTo(NavigationEventArgs e)
    {
        base.OnNavigatedTo(e);
        _syncingControls = true;
        PluginSearchBox.Text = _controller.PluginsSearch;
        _syncingControls = false;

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
            return;
        }

        OfflineEmptyCard.Visibility = Visibility.Collapsed;
        RunningContainer.Visibility = Visibility.Visible;

        string? scopeDevId = _controller.PluginScopeDeviceId;
        bool isGlobal = string.IsNullOrEmpty(scopeDevId);

        GlobalScopeButton.IsChecked = isGlobal;
        UpdateDeviceScopeCombo(snap.Status.Paired, scopeDevId);

        if (isGlobal)
        {
            ResetOverridesButton.Content = "Reset Global Overrides";
            ResetOverridesButton.IsEnabled = snap.GlobalPluginOverrides.Count > 0;
        }
        else
        {
            ResetOverridesButton.Content = "Reset Device Overrides to Global";
            bool hasDevOverrides = snap.DevicePluginOverrides.Any(
                d => string.Equals(d.First, scopeDevId, StringComparison.Ordinal) && d.Second.Count > 0);
            ResetOverridesButton.IsEnabled = hasDevOverrides;
        }

        ClearPluginSearchBtn.Visibility = string.IsNullOrEmpty(_controller.PluginsSearch)
            ? Visibility.Collapsed
            : Visibility.Visible;

        PluginCategory cat = _controller.ActivePluginCategory;
        CatAllBtn.IsChecked = cat == PluginCategory.All;
        CatSharingBtn.IsChecked = cat == PluginCategory.SharingStorage;
        CatMessagingBtn.IsChecked = cat == PluginCategory.MessagingContacts;
        CatMediaBtn.IsChecked = cat == PluginCategory.MediaAudio;
        CatInputBtn.IsChecked = cat == PluginCategory.InputPresentation;
        CatSystemBtn.IsChecked = cat == PluginCategory.TelemetrySystem;

        PluginStatusFilter st = _controller.ActivePluginStatusFilter;
        StAllBtn.IsChecked = st == PluginStatusFilter.All;
        StEnabledBtn.IsChecked = st == PluginStatusFilter.Enabled;
        StDisabledBtn.IsChecked = st == PluginStatusFilter.Disabled;
        StUnsupportedBtn.IsChecked = st == PluginStatusFilter.HostUnsupported;
        StOverriddenBtn.IsChecked = st == PluginStatusFilter.Overridden;

        IReadOnlyList<ResolvedPluginRow> resolved = _controller.ResolvePluginRows(scopeDevId);
        string needle = _controller.PluginsSearch.Trim();

        List<ResolvedPluginRow> filtered = resolved
            .Where(row =>
            {
                PluginCategory rowCat = FormattingHelpers.ClassifyPlugin(row.Slot.Name);
                if (cat != PluginCategory.All && rowCat != cat)
                {
                    return false;
                }
                bool passesStatus = st switch
                {
                    PluginStatusFilter.Enabled => row.EffectiveEnabled,
                    PluginStatusFilter.Disabled => !row.EffectiveEnabled,
                    PluginStatusFilter.HostUnsupported => !row.Slot.DesktopSupported,
                    PluginStatusFilter.Overridden => row.ExplicitOverride.HasValue,
                    _ => true,
                };
                if (!passesStatus)
                {
                    return false;
                }
                if (!string.IsNullOrEmpty(needle))
                {
                    bool textMatch = row.Slot.Name.Contains(needle, StringComparison.OrdinalIgnoreCase)
                        || row.Slot.Summary.Contains(needle, StringComparison.OrdinalIgnoreCase)
                        || row.Slot.Requirement.Contains(needle, StringComparison.OrdinalIgnoreCase)
                        || row.Slot.Incoming.Any(p => p.Contains(needle, StringComparison.OrdinalIgnoreCase))
                        || row.Slot.Outgoing.Any(p => p.Contains(needle, StringComparison.OrdinalIgnoreCase));
                    if (!textMatch)
                    {
                        return false;
                    }
                }
                return true;
            })
            .ToList();

        if (filtered.Count == 0)
        {
            NoMatchingPluginsCard.Visibility = Visibility.Visible;
            PluginsListPanel.Children.Clear();
            _listGate.Reset();
            return;
        }

        NoMatchingPluginsCard.Visibility = Visibility.Collapsed;
        string key = $"scope={scopeDevId ?? "global"}#exp={string.Join(",", _controller.ExpandedPluginPackets)}||"
            + string.Join("|", filtered.Select(r =>
                $"{r.Slot.Name}:{r.EffectiveEnabled}:{r.ExplicitOverride}:{r.GlobalOverride}:{r.Slot.Healthy}:{r.Slot.DesktopSupported}:{r.Slot.FailureReason}"));

        if (!_listGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        PluginsListPanel.Children.Clear();
        foreach (ResolvedPluginRow row in filtered)
        {
            PluginsListPanel.Children.Add(BuildPluginCard(row, scopeDevId));
        }
    }

    private void UpdateDeviceScopeCombo(List<PairedDevice> paired, string? scopeDevId)
    {
        if (paired.Count == 0)
        {
            DeviceScopeCombo.Visibility = Visibility.Collapsed;
            _comboGate.Reset();
            return;
        }

        DeviceScopeCombo.Visibility = Visibility.Visible;
        string key = $"{scopeDevId ?? "<global>"}||"
            + string.Join("|", paired.Select(p => $"{p.DeviceId}:{p.DeviceName}:{p.Connected}"));
        if (!_comboGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        _syncingControls = true;
        DeviceScopeCombo.Items.Clear();
        DeviceScopeCombo.DisplayMemberPath = nameof(ScopeDeviceOption.Label);
        ScopeDeviceOption? selectedOpt = null;

        foreach (PairedDevice dev in paired)
        {
            string status = dev.Connected ? "online" : "offline";
            var opt = new ScopeDeviceOption(dev.DeviceId, $"Device: {dev.DeviceName} ({status})");
            DeviceScopeCombo.Items.Add(opt);
            if (string.Equals(dev.DeviceId, scopeDevId, StringComparison.Ordinal))
            {
                selectedOpt = opt;
            }
        }

        DeviceScopeCombo.SelectedItem = selectedOpt;
        _syncingControls = false;
    }

    private UIElement BuildPluginCard(ResolvedPluginRow row, string? scopeDevId)
    {
        PluginSlotStatus slot = row.Slot;
        string pluginName = slot.Name;
        PluginCategory cat = FormattingHelpers.ClassifyPlugin(pluginName);
        bool expanded = _controller.ExpandedPluginPackets.Contains(pluginName);

        var outerStack = new StackPanel { Spacing = 10 };

        var leftStack = new StackPanel { Spacing = 6 };
        var badgesRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        TextBlock nameTitle = FluentCardBuilder.TitleText(pluginName);
        nameTitle.VerticalAlignment = VerticalAlignment.Center;
        badgesRow.Children.Add(nameTitle);
        badgesRow.Children.Add(new StatusPill
        {
            Text = FormattingHelpers.PluginCategoryLabel(cat),
            Tone = StatusTone.Neutral,
            ShowDot = false,
        });

        string reqText = slot.Requirement == "none"
            ? "Adapter: protocol-core"
            : $"Adapter: {slot.Requirement}";
        badgesRow.Children.Add(new StatusPill
        {
            Text = reqText,
            Tone = slot.DesktopSupported ? StatusTone.Info : StatusTone.Warning,
            ShowDot = false,
        });

        if (!slot.DesktopSupported)
        {
            badgesRow.Children.Add(new StatusPill { Text = "OS Unsupported", Tone = StatusTone.Warning });
        }
        else if (!slot.Healthy)
        {
            badgesRow.Children.Add(new StatusPill { Text = "Faulted", Tone = StatusTone.Danger });
        }
        else if (row.EffectiveEnabled)
        {
            badgesRow.Children.Add(new StatusPill { Text = "Active", Tone = StatusTone.Success });
        }
        else
        {
            badgesRow.Children.Add(new StatusPill { Text = "Disabled", Tone = StatusTone.Neutral });
        }

        if (!string.IsNullOrEmpty(scopeDevId))
        {
            if (row.ExplicitOverride.HasValue)
            {
                badgesRow.Children.Add(new StatusPill { Text = "Device Override", Tone = StatusTone.Accent, ShowDot = false });
            }
            else if (row.GlobalOverride.HasValue)
            {
                badgesRow.Children.Add(new StatusPill { Text = "Inherited Global Override", Tone = StatusTone.Info, ShowDot = false });
            }
        }
        else if (row.ExplicitOverride.HasValue)
        {
            badgesRow.Children.Add(new StatusPill { Text = "Global Override", Tone = StatusTone.Accent, ShowDot = false });
        }

        leftStack.Children.Add(badgesRow);
        leftStack.Children.Add(FluentCardBuilder.CaptionText(slot.Summary));

        if (!string.IsNullOrWhiteSpace(slot.FailureReason))
        {
            var diagColors = SemanticPalette.Resolve(
                slot.Healthy ? StatusTone.Warning : StatusTone.Danger,
                ActualTheme);
            leftStack.Children.Add(new TextBlock
            {
                Text = $"Diagnostic: {slot.FailureReason}",
                FontSize = 12,
                Foreground = new SolidColorBrush(diagColors.Foreground),
                TextWrapping = TextWrapping.Wrap,
            });
        }

        var rightRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 10,
            VerticalAlignment = VerticalAlignment.Center,
        };

        int pktCount = slot.Incoming.Count + slot.Outgoing.Count;
        var pktBtn = new Button
        {
            Content = expanded ? $"Hide Packets ({pktCount})" : $"Packets ({pktCount})",
            Padding = new Thickness(10, 4, 10, 4),
            FontSize = 12,
        };
        pktBtn.Click += (_, _) =>
        {
            if (!_controller.ExpandedPluginPackets.Remove(pluginName))
            {
                _controller.ExpandedPluginPackets.Add(pluginName);
            }
            Render();
        };
        rightRow.Children.Add(pktBtn);

        if (row.ExplicitOverride.HasValue)
        {
            var resetBtn = new Button
            {
                Content = "Reset",
                Padding = new Thickness(10, 4, 10, 4),
                FontSize = 12,
            };
            resetBtn.Click += (_, _) => _ = _controller.SetPluginEnabledAsync(scopeDevId, pluginName, null);
            rightRow.Children.Add(resetBtn);
        }

        bool desiredState = row.EffectiveEnabled;
        var toggle = new ToggleSwitch
        {
            IsOn = desiredState,
            IsEnabled = slot.DesktopSupported || desiredState,
            OnContent = "Enabled",
            OffContent = "Disabled",
            MinWidth = 0,
            VerticalAlignment = VerticalAlignment.Center,
        };
        toggle.Toggled += (_, _) =>
        {
            if (toggle.IsOn == desiredState)
            {
                return;
            }
            desiredState = toggle.IsOn;
            _ = _controller.SetPluginEnabledAsync(scopeDevId, pluginName, desiredState);
        };
        rightRow.Children.Add(toggle);

        outerStack.Children.Add(FluentCardBuilder.HeaderRow(leftStack, rightRow, columnSpacing: 16));

        if (expanded)
        {
            var pktStack = new StackPanel { Spacing = 6 };
            string incText = slot.Incoming.Count > 0 ? string.Join("   ", slot.Incoming) : "(none)";
            string outText = slot.Outgoing.Count > 0 ? string.Join("   ", slot.Outgoing) : "(none)";

            pktStack.Children.Add(FluentCardBuilder.MonoText($"Incoming:  {incText}", wrap: true));
            pktStack.Children.Add(FluentCardBuilder.MonoText($"Outgoing:  {outText}", wrap: true));
            outerStack.Children.Add(FluentCardBuilder.CodeBox(pktStack));
        }

        return FluentCardBuilder.Card(outerStack, new Thickness(16, 14, 16, 14));
    }

    private void OnStartDaemonClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.StartDaemonAsync();

    private void OnGlobalScopeClicked(object sender, RoutedEventArgs e)
    {
        _controller.PluginScopeDeviceId = null;
        Render();
    }

    private void OnDeviceScopeSelectionChanged(object sender, SelectionChangedEventArgs e)
    {
        if (_syncingControls)
        {
            return;
        }
        if (DeviceScopeCombo.SelectedItem is ScopeDeviceOption opt)
        {
            _controller.PluginScopeDeviceId = opt.DeviceId;
            Render();
        }
    }

    private void OnEnableAllSupportedClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.EnableAllSupportedPluginsAsync(_controller.PluginScopeDeviceId);

    private void OnResetOverridesClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.ResetAllPluginOverridesAsync(_controller.PluginScopeDeviceId);

    private void OnPluginSearchChanged(object sender, TextChangedEventArgs e)
    {
        if (_syncingControls)
        {
            return;
        }
        _controller.PluginsSearch = PluginSearchBox.Text ?? string.Empty;
        Render();
    }

    private void OnClearPluginSearchClicked(object sender, RoutedEventArgs e)
    {
        PluginSearchBox.Text = string.Empty;
    }

    private void OnCategoryClicked(object sender, RoutedEventArgs e)
    {
        if (sender is FrameworkElement { Tag: string tag }
            && Enum.TryParse(tag, out PluginCategory cat))
        {
            _controller.ActivePluginCategory = cat;
            Render();
        }
    }

    private void OnStatusFilterClicked(object sender, RoutedEventArgs e)
    {
        if (sender is FrameworkElement { Tag: string tag }
            && Enum.TryParse(tag, out PluginStatusFilter st))
        {
            _controller.ActivePluginStatusFilter = st;
            Render();
        }
    }

    private void OnResetFiltersClicked(object sender, RoutedEventArgs e)
    {
        _controller.PluginsSearch = string.Empty;
        _controller.ActivePluginCategory = PluginCategory.All;
        _controller.ActivePluginStatusFilter = PluginStatusFilter.All;
        _syncingControls = true;
        PluginSearchBox.Text = string.Empty;
        _syncingControls = false;
        Render();
    }
}
