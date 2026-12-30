using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Navigation;
using System.IO;
using Windows.Storage;
using Windows.Storage.Pickers;

namespace Handfast.WinUI.Views;

public sealed partial class SettingsPage : Page
{
    private sealed record LogLineItem(string RawLine, Brush Foreground);

    private readonly AppController _controller = App.Controller;
    private readonly RevisionGate _runCmdGate = new();
    private readonly RevisionGate _appsGate = new();
    private readonly RevisionGate _logsGate = new();
    private readonly List<string> _visibleLogRawLines = [];
    private readonly bool _initialized;
    private bool _syncingControls;
    private bool _pickerOpen;
    private double _viewportWidth = 900;
    private bool _compactCmdRows;

    public SettingsPage()
    {
        InitializeComponent();
        _initialized = true;
        ActualThemeChanged += (_, _) =>
        {
            Render();
            RenderLogs();
        };

        PrefAdvancedModeSwitch.Toggled += OnAdvancedModeSwitchToggled;
        PrefSensSlider.ValueChanged += OnPrefSliderValueChanged;
        VisiblePollSlider.ValueChanged += OnPrefSliderValueChanged;
        HiddenPollSlider.ValueChanged += OnPrefSliderValueChanged;

        PointerEventHandler releaseHandler = new(OnPrefSliderPointerReleased);
        VisiblePollSlider.AddHandler(UIElement.PointerReleasedEvent, releaseHandler, handledEventsToo: true);
        HiddenPollSlider.AddHandler(UIElement.PointerReleasedEvent, releaseHandler, handledEventsToo: true);
        PrefSensSlider.AddHandler(UIElement.PointerReleasedEvent, releaseHandler, handledEventsToo: true);
    }

    protected override void OnNavigatedTo(NavigationEventArgs e)
    {
        base.OnNavigatedTo(e);
        SyncInputsFromDraft(force: true);
        SyncPrefsControls(force: true);

        _controller.StateChanged += Render;
        _controller.LogsChanged += RenderLogs;
        ApplyResponsiveLayout(PageScroller.ActualWidth > 0 ? PageScroller.ActualWidth : _viewportWidth);
        Render();
        RenderLogs();
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e)
    {
        _controller.StateChanged -= Render;
        _controller.LogsChanged -= RenderLogs;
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

        LayoutPreferenceSliders();

        // Logs header & filter bar reflow below 820px
        if (width < 820)
        {
            Grid.SetRow(LogsTitlePanel, 0);
            Grid.SetColumn(LogsTitlePanel, 0);
            Grid.SetColumnSpan(LogsTitlePanel, 2);

            Grid.SetRow(LogsActionButtonsPanel, 1);
            Grid.SetColumn(LogsActionButtonsPanel, 0);
            Grid.SetColumnSpan(LogsActionButtonsPanel, 2);

            Grid.SetRow(LogLevelsPanel, 0);
            Grid.SetColumn(LogLevelsPanel, 0);
            Grid.SetColumnSpan(LogLevelsPanel, 2);

            Grid.SetRow(LogAutoScrollCheck, 0);
            Grid.SetColumn(LogAutoScrollCheck, 2);

            Grid.SetRow(LogSearchBox, 1);
            Grid.SetColumn(LogSearchBox, 0);
            Grid.SetColumnSpan(LogSearchBox, 3);
        }
        else
        {
            Grid.SetRow(LogsTitlePanel, 0);
            Grid.SetColumn(LogsTitlePanel, 0);
            Grid.SetColumnSpan(LogsTitlePanel, 1);

            Grid.SetRow(LogsActionButtonsPanel, 0);
            Grid.SetColumn(LogsActionButtonsPanel, 1);
            Grid.SetColumnSpan(LogsActionButtonsPanel, 1);

            Grid.SetRow(LogLevelsPanel, 0);
            Grid.SetColumn(LogLevelsPanel, 0);
            Grid.SetColumnSpan(LogLevelsPanel, 1);

            Grid.SetRow(LogSearchBox, 0);
            Grid.SetColumn(LogSearchBox, 1);
            Grid.SetColumnSpan(LogSearchBox, 1);

            Grid.SetRow(LogAutoScrollCheck, 0);
            Grid.SetColumn(LogAutoScrollCheck, 2);
        }

        bool nextCompactCmds = width < 660;
        if (nextCompactCmds != _compactCmdRows)
        {
            _compactCmdRows = nextCompactCmds;
            _runCmdGate.Reset();
            Render();
        }
    }

    private void LayoutPreferenceSliders()
    {
        bool adv = _controller.AdvancedMode;
        VisiblePollCell.Visibility = adv ? Visibility.Visible : Visibility.Collapsed;
        HiddenPollCell.Visibility = adv ? Visibility.Visible : Visibility.Collapsed;

        List<FrameworkElement> cells = adv
            ? [SensSliderCell, VisiblePollCell, HiddenPollCell]
            : [SensSliderCell];

        int cols = adv ? (_viewportWidth >= 780 ? 3 : 1) : 1;
        FluentCardBuilder.ApplyResponsiveColumns(
            SlidersGrid,
            cells,
            cols,
            columnSpacing: 20,
            rowSpacing: 12);
    }

    private void SyncInputsFromDraft(bool force)
    {
        ConfigDraft draft = _controller.Draft;
        _syncingControls = true;

        if (force || CfgDeviceNameBox.FocusState == FocusState.Unfocused)
        {
            CfgDeviceNameBox.Text = draft.DeviceName;
        }
        if (force || CfgIncomingDirBox.FocusState == FocusState.Unfocused)
        {
            CfgIncomingDirBox.Text = draft.IncomingDir;
        }
        if (force || CfgContactsDirBox.FocusState == FocusState.Unfocused)
        {
            CfgContactsDirBox.Text = draft.ContactsDirectory;
        }
        CfgMmTelephonyCheck.IsChecked = draft.MmTelephonyEnabled;

        if (force || NewCmdKeyBox.FocusState == FocusState.Unfocused)
        {
            NewCmdKeyBox.Text = draft.NewCmdKey;
        }
        if (force || NewCmdNameBox.FocusState == FocusState.Unfocused)
        {
            NewCmdNameBox.Text = draft.NewCmdName;
        }
        if (force || NewCmdCommandBox.FocusState == FocusState.Unfocused)
        {
            NewCmdCommandBox.Text = draft.NewCmdCommand;
        }
        if (force || NewNotifAppBox.FocusState == FocusState.Unfocused)
        {
            NewNotifAppBox.Text = draft.NewNotifApp;
        }
        if (force || LogSearchBox.FocusState == FocusState.Unfocused)
        {
            LogSearchBox.Text = _controller.LogSearch;
        }

        _syncingControls = false;
    }

    private void SyncPrefsControls(bool force)
    {
        GuiPrefs p = _controller.Prefs;
        _syncingControls = true;

        string theme = FormattingHelpers.NormalizeThemeKey(p.Theme);
        ThemeDarkBtn.IsChecked = theme == "dark";
        ThemeLightBtn.IsChecked = theme == "light";
        ThemeSystemBtn.IsChecked = theme == "system";

        PrefCloseToTrayCheck.IsChecked = p.CloseToTray;
        PrefStartMinimizedCheck.IsChecked = p.StartMinimized;
        PrefDesktopAlertsCheck.IsChecked = p.DesktopAlerts;
        PrefAdvancedModeSwitch.IsOn = p.AdvancedMode;

        if (force)
        {
            VisiblePollSlider.Value = Math.Clamp(p.PollMsVisible, 250UL, 10_000UL);
            HiddenPollSlider.Value = Math.Clamp(p.PollMsHidden, 500UL, 30_000UL);
            PrefSensSlider.Value = Math.Clamp(p.TouchpadSensitivity, 0.25f, 5.0f);
        }

        VisiblePollLabel.Text = $"{(int)Math.Round(VisiblePollSlider.Value)} ms";
        HiddenPollLabel.Text = $"{(int)Math.Round(HiddenPollSlider.Value)} ms";
        PrefSensLabel.Text = $"{PrefSensSlider.Value:0.00}x";

        LogAutoScrollCheck.IsChecked = _controller.LogAutoScroll;
        _syncingControls = false;
    }

    private void Render()
    {
        bool advanced = _controller.AdvancedMode;

        GuiPrefsCardTitleText.Text = advanced
            ? "Appearance & Desktop Preferences (gui.toml)"
            : "Appearance & Desktop Preferences";
        DaemonCfgCardTitleText.Text = advanced
            ? "Device & Sharing Settings (plugins.toml)"
            : "Device & Sharing Settings";

        // Hide Linux-only ModemManager toggle on Windows unless AdvancedMode is enabled
        CfgMmTelephonyCheck.Visibility = (!OperatingSystem.IsWindows() || advanced)
            ? Visibility.Visible
            : Visibility.Collapsed;

        ConfigTargetFileText.Visibility = advanced ? Visibility.Visible : Visibility.Collapsed;
        DiagnosticsLogsCard.Visibility = advanced ? Visibility.Visible : Visibility.Collapsed;
        LayoutPreferenceSliders();

        RestartRecommendedBar.IsOpen = _controller.RestartRequired;
        RestartRecommendedBar.Visibility = _controller.RestartRequired ? Visibility.Visible : Visibility.Collapsed;

        GuiSnapshot? snap = _controller.Snapshot;
        bool running = _controller.ConnectionKind == DaemonConnectionKind.Running && snap is not null;

        ConfigOfflineNotice.Visibility = running ? Visibility.Collapsed : Visibility.Visible;
        ConfigFormContainer.Visibility = running ? Visibility.Visible : Visibility.Collapsed;

        ConfigDraft draft = _controller.Draft;
        UnsavedChangesPill.Visibility = (running && draft.Dirty) ? Visibility.Visible : Visibility.Collapsed;
        RevertDraftButton.Visibility = (running && draft.Dirty) ? Visibility.Visible : Visibility.Collapsed;

        if (running && snap is not null)
        {
            if (!draft.Dirty)
            {
                SyncInputsFromDraft(force: false);
            }
            ClearContactsDirBtn.Visibility = string.IsNullOrEmpty(draft.ContactsDirectory)
                ? Visibility.Collapsed
                : Visibility.Visible;
            AddRunCommandButton.IsEnabled = !string.IsNullOrWhiteSpace(draft.NewCmdKey)
                && !string.IsNullOrWhiteSpace(draft.NewCmdCommand);
            AddNotifAppButton.IsEnabled = !string.IsNullOrWhiteSpace(draft.NewNotifApp);
            ConfigTargetFileText.Text = $"Configuration file: {snap.Config.ConfigFile}";

            RenderRunCommandsTable(draft);
            RenderAllowedAppsChips(draft);
        }

        SyncPrefsControls(force: false);
        RenderServiceAndFirewallCard(advanced);
        RenderUpdaterCard(snap);

        if (advanced)
        {
            RenderLogs();
        }
    }

    private void RenderRunCommandsTable(ConfigDraft draft)
    {
        string key = $"c={_compactCmdRows}#{draft.RunCommands.Count}#"
            + (draft.Dirty ? "dirty" : string.Join("|", draft.RunCommands.Select(r => $"{r.Key}:{r.Name}:{r.Command}")));

        if (!_runCmdGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        RunCommandsRowsPanel.Children.Clear();
        for (int i = 0; i < draft.RunCommands.Count; i++)
        {
            int rowIndex = i;
            EditableRunCommand entry = draft.RunCommands[i];

            var keyBox = new TextBox { Text = entry.Key, PlaceholderText = "key" };
            AutomationProperties.SetName(keyBox, $"Command {rowIndex + 1} key");
            keyBox.TextChanged += (_, _) =>
            {
                entry.Key = keyBox.Text ?? string.Empty;
                draft.Dirty = true;
                UnsavedChangesPill.Visibility = Visibility.Visible;
                RevertDraftButton.Visibility = Visibility.Visible;
            };

            var nameBox = new TextBox { Text = entry.Name, PlaceholderText = "Display name" };
            AutomationProperties.SetName(nameBox, $"Command {rowIndex + 1} display name");
            nameBox.TextChanged += (_, _) =>
            {
                entry.Name = nameBox.Text ?? string.Empty;
                draft.Dirty = true;
                UnsavedChangesPill.Visibility = Visibility.Visible;
                RevertDraftButton.Visibility = Visibility.Visible;
            };

            var cmdBox = new TextBox { Text = entry.Command, PlaceholderText = "Executable & args" };
            AutomationProperties.SetName(cmdBox, $"Command {rowIndex + 1} executable path and arguments");
            cmdBox.TextChanged += (_, _) =>
            {
                entry.Command = cmdBox.Text ?? string.Empty;
                draft.Dirty = true;
                UnsavedChangesPill.Visibility = Visibility.Visible;
                RevertDraftButton.Visibility = Visibility.Visible;
            };

            var removeBtn = new Button { Content = "Remove" };
            AutomationProperties.SetName(removeBtn, $"Remove command {entry.Key}");
            removeBtn.Click += (_, _) =>
            {
                if (rowIndex >= 0 && rowIndex < draft.RunCommands.Count)
                {
                    draft.RunCommands.RemoveAt(rowIndex);
                    draft.Dirty = true;
                    _runCmdGate.Reset();
                    Render();
                }
            };

            if (_compactCmdRows)
            {
                var topPair = new Grid { ColumnSpacing = 8 };
                topPair.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                topPair.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                topPair.Children.Add(keyBox);
                Grid.SetColumn(nameBox, 1);
                topPair.Children.Add(nameBox);

                var bottomPair = FluentCardBuilder.HeaderRow(cmdBox, removeBtn, columnSpacing: 8);
                var stack = new StackPanel { Spacing = 6 };
                stack.Children.Add(topPair);
                stack.Children.Add(bottomPair);
                RunCommandsRowsPanel.Children.Add(FluentCardBuilder.SubtleCard(stack, new Thickness(10, 8, 10, 8)));
            }
            else
            {
                var rowGrid = new Grid { ColumnSpacing = 8 };
                rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(120) });
                rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(160) });
                rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

                rowGrid.Children.Add(keyBox);
                Grid.SetColumn(nameBox, 1);
                rowGrid.Children.Add(nameBox);
                Grid.SetColumn(cmdBox, 2);
                rowGrid.Children.Add(cmdBox);
                Grid.SetColumn(removeBtn, 3);
                rowGrid.Children.Add(removeBtn);

                RunCommandsRowsPanel.Children.Add(rowGrid);
            }
        }
    }

    private void RenderAllowedAppsChips(ConfigDraft draft)
    {
        string key = string.Join("|", draft.SendNotificationsApps);
        if (!_appsGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        AllowedAppsChipsPanel.Children.Clear();
        if (draft.SendNotificationsApps.Count == 0)
        {
            AllowedAppsChipsPanel.Children.Add(
                FluentCardBuilder.CaptionText("No desktop applications allowlisted yet."));
            return;
        }

        var chips = new List<FrameworkElement>(draft.SendNotificationsApps.Count);
        for (int i = 0; i < draft.SendNotificationsApps.Count; i++)
        {
            int idx = i;
            string appName = draft.SendNotificationsApps[i];

            var hStack = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6 };
            TextBlock label = FluentCardBuilder.BodyStrongText(appName);
            label.VerticalAlignment = VerticalAlignment.Center;
            hStack.Children.Add(label);

            var delBtn = new Button
            {
                Content = "Remove",
                Padding = new Thickness(8, 2, 8, 2),
                FontSize = 11,
            };
            AutomationProperties.SetName(delBtn, $"Remove allowed notification app {appName}");
            delBtn.Click += (_, _) =>
            {
                if (idx >= 0 && idx < draft.SendNotificationsApps.Count)
                {
                    draft.SendNotificationsApps.RemoveAt(idx);
                    draft.Dirty = true;
                    _appsGate.Reset();
                    Render();
                }
            };
            hStack.Children.Add(delBtn);

            Border chip = FluentCardBuilder.SubtleCard(hStack, new Thickness(10, 4, 6, 4));
            chips.Add(chip);
        }

        AllowedAppsChipsPanel.Children.Add(FluentCardBuilder.BuildWrappedStrip(chips, itemsPerRow: 3, itemSpacing: 8));
    }

    private void RenderServiceAndFirewallCard(bool advanced)
    {
        ServiceStatusInfo? info = _controller.ServiceInfo;
        if (info is null)
        {
            AutostartInstalledPill.Text = "Checking autostart status...";
            AutostartInstalledPill.Tone = StatusTone.Neutral;
            AutostartRunningPill.Visibility = Visibility.Collapsed;
            FirewallStatusPill.Visibility = Visibility.Collapsed;
            CopyFirewallBtn.Visibility = Visibility.Collapsed;
            FirewallCommandsBox.Visibility = Visibility.Collapsed;
        }
        else
        {
            AutostartRunningPill.Visibility = Visibility.Visible;
            AutostartInstalledPill.Text = info.Installed
                ? "Logon autostart: Enabled"
                : "Logon autostart: Not enabled";
            AutostartInstalledPill.Tone = info.Installed ? StatusTone.Success : StatusTone.Neutral;

            AutostartRunningPill.Text = info.Running
                ? "Background service: Running"
                : "Background service: Stopped";
            AutostartRunningPill.Tone = info.Running ? StatusTone.Success : StatusTone.Neutral;

            bool firewallMissing = info.FirewallOk == false;
            if (info.FirewallOk is bool fwOk)
            {
                FirewallStatusPill.Visibility = Visibility.Visible;
                FirewallStatusPill.Text = fwOk
                    ? "Windows Firewall: Local discovery & link ports allowed"
                    : "Windows Firewall: Rules missing (UDP 1716, TCP 1716–1764)";
                FirewallStatusPill.Tone = fwOk ? StatusTone.Success : StatusTone.Warning;
            }
            else
            {
                FirewallStatusPill.Visibility = Visibility.Collapsed;
            }

            bool hasFwCmds = !string.IsNullOrWhiteSpace(info.FirewallCommands);
            bool showFwHelp = hasFwCmds && (firewallMissing || advanced);
            CopyFirewallBtn.Visibility = showFwHelp ? Visibility.Visible : Visibility.Collapsed;
            FirewallCommandsBox.Visibility = (hasFwCmds && advanced) ? Visibility.Visible : Visibility.Collapsed;
            FirewallCommandsText.Text = info.FirewallCommands;
        }

        if (!string.IsNullOrWhiteSpace(_controller.ServiceError))
        {
            ServiceErrorText.Text = _controller.ServiceError;
            ServiceErrorText.Visibility = Visibility.Visible;
        }
        else
        {
            ServiceErrorText.Visibility = Visibility.Collapsed;
        }
    }

    private static string? AssemblyVersionFallback()
    {
        Version? v = typeof(SettingsPage).Assembly.GetName().Version;
        if (v is null)
        {
            return null;
        }
        int build = Math.Max(0, v.Build);
        return (v.Major == 0 && v.Minor == 0 && build == 0)
            ? null
            : $"{v.Major}.{v.Minor}.{build}";
    }

    private void RenderUpdaterCard(GuiSnapshot? snap)
    {
        string? ver = !string.IsNullOrWhiteSpace(snap?.Status.Version)
            ? snap.Status.Version
            : (!string.IsNullOrWhiteSpace(_controller.LastUpdateCheck?.Current)
                ? _controller.LastUpdateCheck.Current
                : AssemblyVersionFallback());
        InstalledVersionPill.Text = !string.IsNullOrWhiteSpace(ver)
            ? $"Installed v{ver}"
            : "Installed";

        bool handoff = _controller.InstallerHandoffPending || _controller.IsQuitting;
        CheckUpdatesBtn.IsEnabled = !_controller.CheckingUpdates && !_controller.ApplyingUpdate && !handoff;
        CheckUpdatesBtn.Content = _controller.CheckingUpdates ? "Checking..." : "Check for Updates";

        if (_controller.LastUpdateCheck is { } check)
        {
            UpdateCheckStatusPill.Visibility = Visibility.Visible;
            if (check.UpdateAvailable)
            {
                UpdateCheckStatusPill.Text = $"Update available: v{check.Latest}";
                UpdateCheckStatusPill.Tone = StatusTone.Warning;
                ApplyUpdateBtn.Visibility = Visibility.Visible;
                if (check.AssetAvailable)
                {
                    ApplyUpdateBtn.IsEnabled = !_controller.ApplyingUpdate && !_controller.CheckingUpdates && !handoff;
                    bool isMsi = check.Asset.EndsWith(".msi", StringComparison.OrdinalIgnoreCase);
                    ApplyUpdateBtn.Content = handoff
                        ? "Launching Installer..."
                        : (_controller.ApplyingUpdate
                            ? "Downloading & Verifying..."
                            : (isMsi
                                ? $"Download & Install v{check.Latest}"
                                : "Download, Verify & Install Update"));
                }
                else
                {
                    ApplyUpdateBtn.IsEnabled = false;
                    ApplyUpdateBtn.Content = "Automatic Update Unavailable";
                }
            }
            else
            {
                UpdateCheckStatusPill.Text = $"Up to date (v{check.Current})";
                UpdateCheckStatusPill.Tone = StatusTone.Success;
                ApplyUpdateBtn.Visibility = Visibility.Collapsed;
            }
        }
        else
        {
            UpdateCheckStatusPill.Visibility = Visibility.Collapsed;
            ApplyUpdateBtn.Visibility = Visibility.Collapsed;
        }

        if (!string.IsNullOrWhiteSpace(_controller.UpdateApplyError))
        {
            UpdaterResultText.Text = $"Install error: {_controller.UpdateApplyError}";
            UpdaterResultText.Foreground = SemanticPalette.CriticalBrush(ActualTheme);
            UpdaterResultText.Visibility = Visibility.Visible;
        }
        else if (_controller.LastUpdateApplied is { } applied)
        {
            UpdaterResultText.Text = applied.InstallerLaunched
                ? $"Launching installer for v{applied.Version} ({applied.Asset}). Handfast will close and restart automatically."
                : $"Installed: {applied.Summary}";
            UpdaterResultText.Foreground = SemanticPalette.SuccessBrush(ActualTheme);
            UpdaterResultText.Visibility = Visibility.Visible;
        }
        else if (!string.IsNullOrWhiteSpace(_controller.UpdateCheckError))
        {
            UpdaterResultText.Text = _controller.UpdateCheckError;
            UpdaterResultText.Foreground = SemanticPalette.CriticalBrush(ActualTheme);
            UpdaterResultText.Visibility = Visibility.Visible;
        }
        else if (_controller.LastUpdateCheck is { UpdateAvailable: true, AssetAvailable: false } missing)
        {
            UpdaterResultText.Text = $"Release v{missing.Latest} does not include {missing.Asset} for automatic install. Download it from GitHub Releases.";
            UpdaterResultText.Foreground = SemanticPalette.Brush(
                SemanticPalette.Resolve(StatusTone.Warning, ActualTheme).Foreground);
            UpdaterResultText.Visibility = Visibility.Visible;
        }
        else
        {
            UpdaterResultText.Visibility = Visibility.Collapsed;
        }
    }

    private void RenderLogs()
    {
        if (!_controller.AdvancedMode)
        {
            return;
        }

        LogLevelFilter lvl = _controller.ActiveLogLevel;
        LogLvlAllBtn.IsChecked = lvl == LogLevelFilter.All;
        LogLvlInfoBtn.IsChecked = lvl == LogLevelFilter.InfoPlus;
        LogLvlWarnBtn.IsChecked = lvl == LogLevelFilter.WarnPlus;
        LogLvlErrBtn.IsChecked = lvl == LogLevelFilter.ErrorOnly;

        LogTailSnapshot logSnap = _controller.LogSnapshot;
        string needle = _controller.LogSearch.Trim();

        List<LogEntry> filtered = logSnap.Entries
            .Where(e => FormattingHelpers.MatchesLogLevel(e.Level, lvl))
            .Where(e => string.IsNullOrEmpty(needle)
                || e.Raw.Contains(needle, StringComparison.OrdinalIgnoreCase)
                || e.Message.Contains(needle, StringComparison.OrdinalIgnoreCase)
                || e.Target.Contains(needle, StringComparison.OrdinalIgnoreCase))
            .ToList();

        string truncTag = logSnap.Truncated ? " · tail truncated to latest 64 KiB / 400 lines" : string.Empty;
        LogMetaSubtitle.Text = $"{filtered.Count} / {logSnap.Entries.Count} lines visible · {FormattingHelpers.FormatByteSize(logSnap.FileSize)}{truncTag}";

        string key = $"{lvl}#{needle}#{logSnap.FileSize}#{filtered.Count}#"
            + (filtered.Count > 0 ? filtered[^1].Raw : "<empty>");

        if (!_logsGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        _visibleLogRawLines.Clear();

        if (filtered.Count == 0)
        {
            EmptyLogNoticeText.Text = logSnap.Entries.Count == 0
                ? "No log entries recorded in handfast.log yet."
                : "No log lines match the active level or search filter.";
            EmptyLogNoticeText.Visibility = Visibility.Visible;
            LogEntriesListView.Visibility = Visibility.Collapsed;
            LogEntriesListView.ItemsSource = null;
            return;
        }

        EmptyLogNoticeText.Visibility = Visibility.Collapsed;
        LogEntriesListView.Visibility = Visibility.Visible;

        Brush errBrush = SemanticPalette.Brush(SemanticPalette.Resolve(StatusTone.Danger, ActualTheme).Foreground);
        Brush warnBrush = SemanticPalette.Brush(SemanticPalette.Resolve(StatusTone.Warning, ActualTheme).Foreground);
        Brush infoBrush = SemanticPalette.Brush(SemanticPalette.Resolve(StatusTone.Info, ActualTheme).Foreground);
        Brush mutedBrush = SemanticPalette.Brush(SemanticPalette.Resolve(StatusTone.Neutral, ActualTheme).Foreground);
        Brush primaryBrush = SemanticPalette.PrimaryTextBrush(ActualTheme);

        var items = new List<LogLineItem>(filtered.Count);
        foreach (LogEntry entry in filtered)
        {
            string rawLine = !string.IsNullOrWhiteSpace(entry.Raw)
                ? entry.Raw
                : $"{entry.Timestamp} {entry.Level} {entry.Target}: {entry.Message}".Trim();
            _visibleLogRawLines.Add(rawLine);

            Brush fg = (entry.Level ?? string.Empty).ToUpperInvariant() switch
            {
                "ERROR" => errBrush,
                "WARN" or "WARNING" => warnBrush,
                "DEBUG" or "TRACE" => mutedBrush,
                "INFO" => primaryBrush,
                _ => infoBrush,
            };

            items.Add(new LogLineItem(rawLine, fg));
        }

        LogEntriesListView.ItemsSource = items;

        if (_controller.LogAutoScroll && items.Count > 0)
        {
            LogLineItem tail = items[^1];
            DispatcherQueue.TryEnqueue(() =>
            {
                LogEntriesListView.ScrollIntoView(tail);
            });
        }
    }

    private void OnLogContainerContentChanging(ListViewBase sender, ContainerContentChangingEventArgs args)
    {
        if (args.InRecycleQueue)
        {
            if (args.ItemContainer.Content is TextBlock recycled)
            {
                recycled.Text = string.Empty;
            }
            return;
        }

        if (args.Item is not LogLineItem line)
        {
            return;
        }

        args.ItemContainer.MinHeight = 20;
        args.ItemContainer.Padding = new Thickness(2, 1, 2, 1);
        args.ItemContainer.HorizontalContentAlignment = HorizontalAlignment.Stretch;

        if (args.ItemContainer.Content is TextBlock existing)
        {
            existing.Text = line.RawLine;
            existing.Foreground = line.Foreground;
        }
        else
        {
            TextBlock lineText = FluentCardBuilder.MonoText(line.RawLine, wrap: false);
            lineText.Foreground = line.Foreground;
            args.ItemContainer.Content = lineText;
        }

        args.Handled = true;
    }

    // -----------------------------------------------------------------------
    // Daemon Configuration Handlers
    // -----------------------------------------------------------------------

    private void OnRestartDaemonNowClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.RestartDaemonAsync();

    private void OnRevertDraftClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.Snapshot is { } snap)
        {
            _controller.Draft.LoadFrom(snap.Config);
            _runCmdGate.Reset();
            _appsGate.Reset();
            SyncInputsFromDraft(force: true);
            Render();
        }
    }

    private void OnCfgFieldTextChanged(object sender, TextChangedEventArgs e)
    {
        if (_syncingControls)
        {
            return;
        }
        ConfigDraft draft = _controller.Draft;
        draft.DeviceName = CfgDeviceNameBox.Text ?? string.Empty;
        draft.IncomingDir = CfgIncomingDirBox.Text ?? string.Empty;
        draft.ContactsDirectory = CfgContactsDirBox.Text ?? string.Empty;
        draft.Dirty = true;
        ClearContactsDirBtn.Visibility = string.IsNullOrEmpty(draft.ContactsDirectory)
            ? Visibility.Collapsed
            : Visibility.Visible;
        UnsavedChangesPill.Visibility = Visibility.Visible;
        RevertDraftButton.Visibility = Visibility.Visible;
    }

    private void OnCfgMmTelephonyClicked(object sender, RoutedEventArgs e)
    {
        if (_syncingControls)
        {
            return;
        }
        _controller.Draft.MmTelephonyEnabled = CfgMmTelephonyCheck.IsChecked == true;
        _controller.Draft.Dirty = true;
        Render();
    }

    private async void OnBrowseIncomingFolderClicked(object sender, RoutedEventArgs e)
    {
        string? folder = await PickFolderAsync();
        if (!string.IsNullOrEmpty(folder))
        {
            _controller.Draft.IncomingDir = folder;
            _controller.Draft.Dirty = true;
            SyncInputsFromDraft(force: true);
            Render();
        }
    }

    private async void OnBrowseContactsFolderClicked(object sender, RoutedEventArgs e)
    {
        string? folder = await PickFolderAsync();
        if (!string.IsNullOrEmpty(folder))
        {
            _controller.Draft.ContactsDirectory = folder;
            _controller.Draft.Dirty = true;
            SyncInputsFromDraft(force: true);
            Render();
        }
    }

    private void OnClearContactsDirClicked(object sender, RoutedEventArgs e)
    {
        _controller.Draft.ContactsDirectory = string.Empty;
        _controller.Draft.Dirty = true;
        SyncInputsFromDraft(force: true);
        Render();
    }

    private async void OnBrowseExecutableClicked(object sender, RoutedEventArgs e)
    {
        if (_pickerOpen || App.MainWindowInstance is not { } win)
        {
            return;
        }
        _pickerOpen = true;
        try
        {
            var picker = new FileOpenPicker
            {
                SuggestedStartLocation = PickerLocationId.ComputerFolder,
            };
            picker.FileTypeFilter.Add(".exe");
            picker.FileTypeFilter.Add(".bat");
            picker.FileTypeFilter.Add(".cmd");
            picker.FileTypeFilter.Add("*");
            WindowInterop.InitializePicker(picker, win);

            StorageFile? file = await picker.PickSingleFileAsync();
            if (file is not null && !string.IsNullOrWhiteSpace(file.Path))
            {
                _controller.Draft.ApplyPickedExecutable(file.Path);
                SyncInputsFromDraft(force: true);
                Render();
            }
        }
        catch (Exception ex)
        {
            _controller.PushErrorToast("Couldn't Pick File", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't open the file picker."));
        }
        finally
        {
            _pickerOpen = false;
        }
    }

    private async Task<string?> PickFolderAsync()
    {
        if (_pickerOpen || App.MainWindowInstance is not { } win)
        {
            return null;
        }
        _pickerOpen = true;
        try
        {
            var picker = new FolderPicker
            {
                SuggestedStartLocation = PickerLocationId.Downloads,
            };
            picker.FileTypeFilter.Add("*");
            WindowInterop.InitializePicker(picker, win);

            StorageFolder? folder = await picker.PickSingleFolderAsync();
            return folder?.Path;
        }
        catch (Exception ex)
        {
            _controller.PushErrorToast("Couldn't Pick Folder", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't open the folder picker."));
            return null;
        }
        finally
        {
            _pickerOpen = false;
        }
    }

    private void OnNewCmdDraftChanged(object sender, TextChangedEventArgs e)
    {
        if (_syncingControls)
        {
            return;
        }
        ConfigDraft draft = _controller.Draft;
        draft.NewCmdKey = NewCmdKeyBox.Text ?? string.Empty;
        draft.NewCmdName = NewCmdNameBox.Text ?? string.Empty;
        draft.NewCmdCommand = NewCmdCommandBox.Text ?? string.Empty;
        AddRunCommandButton.IsEnabled = !string.IsNullOrWhiteSpace(draft.NewCmdKey)
            && !string.IsNullOrWhiteSpace(draft.NewCmdCommand);
    }

    private void OnAddRunCommandClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.Draft.TryAddNewRunCommand())
        {
            _runCmdGate.Reset();
            SyncInputsFromDraft(force: true);
            Render();
        }
    }

    private void OnNewNotifAppTextChanged(object sender, TextChangedEventArgs e)
    {
        if (_syncingControls)
        {
            return;
        }
        _controller.Draft.NewNotifApp = NewNotifAppBox.Text ?? string.Empty;
        AddNotifAppButton.IsEnabled = !string.IsNullOrWhiteSpace(_controller.Draft.NewNotifApp);
    }

    private void OnAddNotifAppClicked(object sender, RoutedEventArgs e)
    {
        _ = _controller.Draft.TryAddNotificationApp();
        _appsGate.Reset();
        SyncInputsFromDraft(force: true);
        Render();
    }

    private void OnSaveConfigClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.SaveDaemonConfigAsync();

    // -----------------------------------------------------------------------
    // GUI & Tray Preferences (gui.toml) Handlers
    // -----------------------------------------------------------------------

    private void OnThemeOptionClicked(object sender, RoutedEventArgs e)
    {
        if (sender is FrameworkElement { Tag: string themeKey })
        {
            _ = _controller.UpdatePrefsAsync(_controller.Prefs with { Theme = themeKey });
        }
    }

    private void OnPrefCheckboxClicked(object sender, RoutedEventArgs e)
    {
        if (_syncingControls)
        {
            return;
        }
        GuiPrefs next = _controller.Prefs with
        {
            CloseToTray = PrefCloseToTrayCheck.IsChecked == true,
            StartMinimized = PrefStartMinimizedCheck.IsChecked == true,
            AutoStartDaemon = true,
            DesktopAlerts = PrefDesktopAlertsCheck.IsChecked == true,
        };
        _ = _controller.UpdatePrefsAsync(next);
    }

    private void OnAdvancedModeSwitchToggled(object sender, RoutedEventArgs e)
    {
        if (!_initialized || _syncingControls)
        {
            return;
        }
        bool desired = PrefAdvancedModeSwitch.IsOn;
        if (desired == _controller.AdvancedMode)
        {
            return;
        }
        _logsGate.Reset();
        _ = _controller.SetAdvancedModeAsync(desired);
    }

    private void OnPrefSliderValueChanged(object sender, RangeBaseValueChangedEventArgs e)
    {
        if (!_initialized || _syncingControls)
        {
            return;
        }
        VisiblePollLabel.Text = $"{(int)Math.Round(VisiblePollSlider.Value)} ms";
        HiddenPollLabel.Text = $"{(int)Math.Round(HiddenPollSlider.Value)} ms";
        PrefSensLabel.Text = $"{PrefSensSlider.Value:0.00}x";
    }

    private void OnPrefSliderPointerReleased(object sender, PointerRoutedEventArgs e)
    {
        GuiPrefs next = _controller.Prefs with
        {
            PollMsVisible = (ulong)Math.Clamp((long)Math.Round(VisiblePollSlider.Value), 250L, 10_000L),
            PollMsHidden = (ulong)Math.Clamp((long)Math.Round(HiddenPollSlider.Value), 500L, 30_000L),
            TouchpadSensitivity = (float)Math.Clamp(PrefSensSlider.Value, 0.25, 5.0),
        };
        _ = _controller.UpdatePrefsAsync(next);
    }

    // -----------------------------------------------------------------------
    // Service, Firewall, Updater & Live Logs Handlers
    // -----------------------------------------------------------------------

    private void OnRefreshServiceClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.RefreshServiceStatusAsync();

    private void OnInstallServiceClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.InstallAutostartServiceAsync();

    private void OnUninstallServiceClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.UninstallAutostartServiceAsync();

    private void OnCopyFirewallCommandsClicked(object sender, RoutedEventArgs e)
    {
        string? cmds = _controller.ServiceInfo?.FirewallCommands;
        if (!string.IsNullOrWhiteSpace(cmds))
        {
            _controller.CopyToClipboard(cmds, "Copied administrator firewall commands to clipboard.");
        }
    }

    private void OnCheckUpdatesClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.CheckForUpdatesAsync();

    private void OnApplyUpdateClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.ApplyUpdateAsync();

    private void OnRefreshLogsClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.RefreshLogsAsync();

    private void OnCopyRedactedDiagnosticsClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.CopyRedactedDiagnosticsAsync();

    private void OnCopyVisibleLogsClicked(object sender, RoutedEventArgs e)
    {
        if (_visibleLogRawLines.Count == 0)
        {
            _controller.PushWarningToast("No Logs", "No log lines match your filter.");
            return;
        }
        string text = string.Join(Environment.NewLine, _visibleLogRawLines);
        _controller.CopyToClipboard(text, $"Copied {_visibleLogRawLines.Count} log lines.");
    }

    private void OnOpenDataFolderClicked(object sender, RoutedEventArgs e)
    {
        try
        {
            Directory.CreateDirectory(_controller.DataDir);
        }
        catch
        {
            // Best-effort create before opening.
        }
        if (!WindowInterop.OpenFolderInExplorer(_controller.DataDir))
        {
            _controller.PushErrorToast("Couldn't Open Folder", "Unable to open the Handfast data folder.");
        }
    }

    private void OnLogLevelClicked(object sender, RoutedEventArgs e)
    {
        if (sender is FrameworkElement { Tag: string tag }
            && Enum.TryParse(tag, out LogLevelFilter lvl))
        {
            _controller.ActiveLogLevel = lvl;
            RenderLogs();
        }
    }

    private void OnLogSearchTextChanged(object sender, TextChangedEventArgs e)
    {
        if (_syncingControls)
        {
            return;
        }
        _controller.LogSearch = LogSearchBox.Text ?? string.Empty;
        RenderLogs();
    }

    private void OnLogAutoScrollClicked(object sender, RoutedEventArgs e)
    {
        _controller.LogAutoScroll = LogAutoScrollCheck.IsChecked == true;
        if (_controller.LogAutoScroll
            && LogEntriesListView.ItemsSource is IReadOnlyList<LogLineItem> { Count: > 0 } items)
        {
            LogEntriesListView.ScrollIntoView(items[^1]);
        }
    }
}
