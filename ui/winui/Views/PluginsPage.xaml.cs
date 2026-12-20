using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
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
    private double _viewportWidth = 900;
    private int _catCols = 6;
    private bool _compactRows;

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
        ApplyResponsiveLayout(PageScroller.ActualWidth > 0 ? PageScroller.ActualWidth : _viewportWidth);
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

        _viewportWidth = width;
        PageScroller.Padding = width < 680
            ? new Thickness(16, 14, 16, 24)
            : new Thickness(24, 18, 24, 28);

        // Scope header reflow below 820px
        if (width < 820)
        {
            Grid.SetRow(ScopeSelectorGrid, 0);
            Grid.SetColumn(ScopeSelectorGrid, 0);
            Grid.SetColumnSpan(ScopeSelectorGrid, 2);

            Grid.SetRow(BulkActionsPanel, 1);
            Grid.SetColumn(BulkActionsPanel, 0);
            Grid.SetColumnSpan(BulkActionsPanel, 2);
        }
        else
        {
            Grid.SetRow(ScopeSelectorGrid, 0);
            Grid.SetColumn(ScopeSelectorGrid, 0);
            Grid.SetColumnSpan(ScopeSelectorGrid, 1);

            Grid.SetRow(BulkActionsPanel, 0);
            Grid.SetColumn(BulkActionsPanel, 1);
            Grid.SetColumnSpan(BulkActionsPanel, 1);
        }

        // Device scope combo reflow below 540px
        if (width < 540)
        {
            Grid.SetRow(DeviceScopeCombo, 1);
            Grid.SetColumn(DeviceScopeCombo, 0);
            Grid.SetColumnSpan(DeviceScopeCombo, 3);
        }
        else
        {
            Grid.SetRow(DeviceScopeCombo, 0);
            Grid.SetColumn(DeviceScopeCombo, 2);
            Grid.SetColumnSpan(DeviceScopeCombo, 1);
        }

        int nextCatCols = width >= 840 ? 6 : (width >= 480 ? 3 : 2);
        if (nextCatCols != _catCols || CategoryFilterGrid.ColumnDefinitions.Count == 0)
        {
            _catCols = nextCatCols;
            FluentCardBuilder.ApplyResponsiveColumns(
                CategoryFilterGrid,
                [CatAllBtn, CatSharingBtn, CatMessagingBtn, CatMediaBtn, CatInputBtn, CatSystemBtn],
                _catCols,
                columnSpacing: 6,
                rowSpacing: 6);
        }

        LayoutStatusFilterButtons();

        bool nextCompact = width < 580;
        if (nextCompact != _compactRows)
        {
            _compactRows = nextCompact;
            _listGate.Reset();
            Render();
        }
    }

    private void LayoutStatusFilterButtons()
    {
        var items = new List<FrameworkElement> { StAllBtn, StEnabledBtn, StDisabledBtn, StOverriddenBtn };
        if (_controller.AdvancedMode)
        {
            StUnsupportedBtn.Visibility = Visibility.Visible;
            items.Add(StUnsupportedBtn);
        }
        else
        {
            StUnsupportedBtn.Visibility = Visibility.Collapsed;
        }

        int cols = _viewportWidth >= 700 ? items.Count : 2;
        FluentCardBuilder.ApplyResponsiveColumns(
            StatusFilterGrid,
            items,
            cols,
            columnSpacing: 6,
            rowSpacing: 6);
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

        bool advanced = _controller.AdvancedMode;
        LayoutStatusFilterButtons();

        if (!advanced && _controller.ActivePluginStatusFilter == PluginStatusFilter.HostUnsupported)
        {
            _controller.ActivePluginStatusFilter = PluginStatusFilter.All;
        }

        PluginSearchBox.PlaceholderText = advanced
            ? "Filter 31 plugins by slug, title, adapter requirement, or kdeconnect.* packet type..."
            : "Filter features by name or description...";

        string? scopeDevId = _controller.PluginScopeDeviceId;
        bool isGlobal = string.IsNullOrEmpty(scopeDevId);

        GlobalScopeButton.IsChecked = isGlobal;
        UpdateDeviceScopeCombo(snap.Status.Paired, scopeDevId);

        if (isGlobal)
        {
            ResetOverridesButton.Content = "Reset Overrides";
            ResetOverridesButton.IsEnabled = snap.GlobalPluginOverrides.Count > 0;
        }
        else
        {
            ResetOverridesButton.Content = "Use Global Defaults";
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
                // Hide unsupported OS-specific plugins (e.g. Linux ModemManager on Windows)
                // when AdvancedMode is OFF unless explicitly overridden.
                if (!advanced && !row.Slot.DesktopSupported && !row.ExplicitOverride.HasValue)
                {
                    return false;
                }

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
                    string friendlyTitle = FormattingHelpers.FriendlyPluginTitle(row.Slot.Name);
                    bool textMatch = friendlyTitle.Contains(needle, StringComparison.OrdinalIgnoreCase)
                        || row.Slot.Name.Contains(needle, StringComparison.OrdinalIgnoreCase)
                        || row.Slot.Summary.Contains(needle, StringComparison.OrdinalIgnoreCase)
                        || (advanced && (
                            row.Slot.Requirement.Contains(needle, StringComparison.OrdinalIgnoreCase)
                            || row.Slot.Incoming.Any(p => p.Contains(needle, StringComparison.OrdinalIgnoreCase))
                            || row.Slot.Outgoing.Any(p => p.Contains(needle, StringComparison.OrdinalIgnoreCase))));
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
        string key = $"adv={advanced}#c={_compactRows}#scope={scopeDevId ?? "global"}#exp={string.Join(",", _controller.ExpandedPluginPackets)}||"
            + string.Join("|", filtered.Select(r =>
                $"{r.Slot.Name}:{r.EffectiveEnabled}:{r.ExplicitOverride}:{r.GlobalOverride}:{r.Slot.Healthy}:{r.Slot.DesktopSupported}:{r.Slot.FailureReason}"));

        if (!_listGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        PluginsListPanel.Children.Clear();
        foreach (ResolvedPluginRow row in filtered)
        {
            PluginsListPanel.Children.Add(BuildPluginCard(row, scopeDevId, advanced));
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
            string status = dev.Connected ? "Connected" : "Offline";
            var opt = new ScopeDeviceOption(dev.DeviceId, $"{dev.DeviceName} ({status})");
            DeviceScopeCombo.Items.Add(opt);
            if (string.Equals(dev.DeviceId, scopeDevId, StringComparison.Ordinal))
            {
                selectedOpt = opt;
            }
        }

        DeviceScopeCombo.SelectedItem = selectedOpt;
        _syncingControls = false;
    }

    private UIElement BuildPluginCard(ResolvedPluginRow row, string? scopeDevId, bool advanced)
    {
        PluginSlotStatus slot = row.Slot;
        string pluginName = slot.Name;
        string friendlyTitle = FormattingHelpers.FriendlyPluginTitle(pluginName);
        bool expanded = advanced && _controller.ExpandedPluginPackets.Contains(pluginName);

        var outerStack = new StackPanel { Spacing = 10 };
        var leftStack = new StackPanel { Spacing = 4 };

        // Clean title line (no green Active pills, no blue Adapter pills, no grey Category pills)
        var titleRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 10,
            VerticalAlignment = VerticalAlignment.Center,
        };
        TextBlock nameTitle = FluentCardBuilder.TitleText(friendlyTitle, wrap: true);
        nameTitle.VerticalAlignment = VerticalAlignment.Center;
        titleRow.Children.Add(nameTitle);

        // Actionable badges strictly for faults or OS incompatibility
        if (!slot.DesktopSupported)
        {
            titleRow.Children.Add(new StatusPill { Text = "Unsupported on this OS", Tone = StatusTone.Warning });
        }
        else if (!slot.Healthy)
        {
            titleRow.Children.Add(new StatusPill { Text = "Faulted", Tone = StatusTone.Danger });
        }

        leftStack.Children.Add(titleRow);
        leftStack.Children.Add(FluentCardBuilder.CaptionText(slot.Summary));

        // Quiet secondary notes (overrides + optional advanced metadata)
        var metaNotes = new List<string>();
        if (!string.IsNullOrEmpty(scopeDevId))
        {
            if (row.ExplicitOverride.HasValue)
            {
                metaNotes.Add("Custom device setting");
            }
            else if (row.GlobalOverride.HasValue)
            {
                metaNotes.Add("Using customized global default");
            }
        }
        else if (row.ExplicitOverride.HasValue)
        {
            metaNotes.Add("Customized default");
        }

        if (advanced)
        {
            string reqKey = string.IsNullOrWhiteSpace(slot.Requirement) || slot.Requirement == "none"
                ? "protocol-core"
                : slot.Requirement;
            metaNotes.Add($"slug: {pluginName}");
            metaNotes.Add($"adapter: [{reqKey}] ({FormattingHelpers.FriendlyAdapterLabel(reqKey)})");
        }

        if (metaNotes.Count > 0)
        {
            leftStack.Children.Add(FluentCardBuilder.CaptionText(string.Join("  ·  ", metaNotes)));
        }

        if (!string.IsNullOrWhiteSpace(slot.FailureReason) && (!slot.Healthy || advanced))
        {
            var diagColors = SemanticPalette.Resolve(
                slot.Healthy ? StatusTone.Warning : StatusTone.Danger,
                ActualTheme);
            leftStack.Children.Add(new TextBlock
            {
                Text = slot.FailureReason,
                FontSize = 12,
                Foreground = SemanticPalette.Brush(diagColors.Foreground),
                TextWrapping = TextWrapping.Wrap,
            });
        }

        var rightRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 10,
            VerticalAlignment = VerticalAlignment.Center,
        };

        if (advanced)
        {
            int pktCount = slot.Incoming.Count + slot.Outgoing.Count;
            var pktBtn = new Button
            {
                Content = expanded ? $"Hide Wire Packets ({pktCount})" : $"Wire Packets ({pktCount})",
                Padding = new Thickness(10, 4, 10, 4),
                FontSize = 12,
            };
            AutomationProperties.SetName(pktBtn, $"{(expanded ? "Hide" : "Show")} wire packets for {friendlyTitle}");
            ToolTipService.SetToolTip(pktBtn, $"Toggle incoming and outgoing packet types for {friendlyTitle}");
            pktBtn.Click += (_, _) =>
            {
                if (!_controller.ExpandedPluginPackets.Remove(pluginName))
                {
                    _controller.ExpandedPluginPackets.Add(pluginName);
                }
                Render();
            };
            rightRow.Children.Add(pktBtn);
        }

        if (row.ExplicitOverride.HasValue)
        {
            var resetBtn = new Button
            {
                Content = "Reset",
                Padding = new Thickness(10, 4, 10, 4),
                FontSize = 12,
            };
            AutomationProperties.SetName(resetBtn, $"Reset {friendlyTitle} override to global default");
            ToolTipService.SetToolTip(resetBtn, $"Reset {friendlyTitle} to use global default");
            resetBtn.Click += (_, _) => _ = _controller.SetPluginEnabledAsync(scopeDevId, pluginName, null);
            rightRow.Children.Add(resetBtn);
        }

        bool desiredState = row.EffectiveEnabled;
        var toggle = new ToggleSwitch
        {
            IsOn = desiredState,
            IsEnabled = slot.DesktopSupported || desiredState,
            OnContent = string.Empty,
            OffContent = string.Empty,
            MinWidth = 0,
            VerticalAlignment = VerticalAlignment.Center,
        };
        AutomationProperties.SetName(toggle, $"Enable {friendlyTitle}");
        ToolTipService.SetToolTip(toggle, $"Enable or disable {friendlyTitle}");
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

        outerStack.Children.Add(FluentCardBuilder.ResponsiveHeaderRow(
            leftStack,
            rightRow,
            stacked: _compactRows && (advanced || row.ExplicitOverride.HasValue),
            spacing: 14));

        if (expanded)
        {
            var pktStack = new StackPanel { Spacing = 6 };
            string incText = slot.Incoming.Count > 0 ? string.Join("   ", slot.Incoming) : "(none)";
            string outText = slot.Outgoing.Count > 0 ? string.Join("   ", slot.Outgoing) : "(none)";

            pktStack.Children.Add(FluentCardBuilder.MonoText($"Incoming:  {incText}", wrap: true));
            pktStack.Children.Add(FluentCardBuilder.MonoText($"Outgoing:  {outText}", wrap: true));
            outerStack.Children.Add(FluentCardBuilder.CodeBox(pktStack));
        }

        return FluentCardBuilder.Card(outerStack, new Thickness(16, 13, 16, 13));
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
