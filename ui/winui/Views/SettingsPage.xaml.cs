using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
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
    private readonly AppController _controller = App.Controller;
    private readonly RevisionGate _runCmdGate = new();
    private readonly RevisionGate _appsGate = new();
    private readonly RevisionGate _logsGate = new();
    private readonly List<string> _visibleLogRawLines = [];
    private bool _syncingControls;
    private bool _pickerOpen;

    public SettingsPage()
    {
        InitializeComponent();
        ActualThemeChanged += (_, _) =>
        {
            Render();
            RenderLogs();
        };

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
        Render();
        RenderLogs();
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e)
    {
        _controller.StateChanged -= Render;
        _controller.LogsChanged -= RenderLogs;
        base.OnNavigatedFrom(e);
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
        PrefAutoStartDaemonCheck.IsChecked = p.AutoStartDaemon;
        PrefDesktopAlertsCheck.IsChecked = p.DesktopAlerts;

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
            ConfigTargetFileText.Text = $"Target file: {snap.Config.ConfigFile}";

            RenderRunCommandsTable(draft);
            RenderAllowedAppsChips(draft);
        }

        SyncPrefsControls(force: false);
        RenderServiceAndFirewallCard();
        RenderUpdaterCard(snap);
    }

    private void RenderRunCommandsTable(ConfigDraft draft)
    {
        // Rebuild rows only when structural row count or clean snapshot load changes,
        // preserving keyboard focus during inline row edits.
        string key = $"{draft.RunCommands.Count}#"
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

            var rowGrid = new Grid { ColumnSpacing = 8 };
            rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(130) });
            rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(170) });
            rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            var keyBox = new TextBox { Text = entry.Key, PlaceholderText = "key" };
            keyBox.TextChanged += (_, _) =>
            {
                entry.Key = keyBox.Text ?? string.Empty;
                draft.Dirty = true;
                UnsavedChangesPill.Visibility = Visibility.Visible;
                RevertDraftButton.Visibility = Visibility.Visible;
            };
            rowGrid.Children.Add(keyBox);

            var nameBox = new TextBox { Text = entry.Name, PlaceholderText = "Display Name" };
            nameBox.TextChanged += (_, _) =>
            {
                entry.Name = nameBox.Text ?? string.Empty;
                draft.Dirty = true;
                UnsavedChangesPill.Visibility = Visibility.Visible;
                RevertDraftButton.Visibility = Visibility.Visible;
            };
            Grid.SetColumn(nameBox, 1);
            rowGrid.Children.Add(nameBox);

            var cmdBox = new TextBox { Text = entry.Command, PlaceholderText = "Executable & args" };
            cmdBox.TextChanged += (_, _) =>
            {
                entry.Command = cmdBox.Text ?? string.Empty;
                draft.Dirty = true;
                UnsavedChangesPill.Visibility = Visibility.Visible;
                RevertDraftButton.Visibility = Visibility.Visible;
            };
            Grid.SetColumn(cmdBox, 2);
            rowGrid.Children.Add(cmdBox);

            var removeBtn = new Button { Content = "Remove" };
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
            Grid.SetColumn(removeBtn, 3);
            rowGrid.Children.Add(removeBtn);

            RunCommandsRowsPanel.Children.Add(rowGrid);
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
                Content = "×",
                Padding = new Thickness(6, 0, 6, 1),
                FontSize = 12,
            };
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
            chip.CornerRadius = new CornerRadius(14);
            AllowedAppsChipsPanel.Children.Add(chip);
        }
    }

    private void RenderServiceAndFirewallCard()
    {
        ServiceStatusInfo? info = _controller.ServiceInfo;
        if (info is null)
        {
            AutostartInstalledPill.Text = "Querying Service...";
            AutostartInstalledPill.Tone = StatusTone.Neutral;
            AutostartRunningPill.Visibility = Visibility.Collapsed;
            FirewallStatusPill.Visibility = Visibility.Collapsed;
        }
        else
        {
            AutostartRunningPill.Visibility = Visibility.Visible;
            AutostartInstalledPill.Text = info.Installed ? "Autostart Installed" : "Autostart Not Installed";
            AutostartInstalledPill.Tone = info.Installed ? StatusTone.Success : StatusTone.Neutral;

            AutostartRunningPill.Text = info.Running ? "Service Daemon Running" : "Service Daemon Stopped";
            AutostartRunningPill.Tone = info.Running ? StatusTone.Success : StatusTone.Neutral;

            if (info.FirewallOk is bool fwOk)
            {
                FirewallStatusPill.Visibility = Visibility.Visible;
                FirewallStatusPill.Text = fwOk ? "Firewall Rules Present" : "Firewall Rules Not Detected";
                FirewallStatusPill.Tone = fwOk ? StatusTone.Success : StatusTone.Warning;
            }
            else
            {
                FirewallStatusPill.Visibility = Visibility.Collapsed;
            }

            bool hasFwCmds = !string.IsNullOrWhiteSpace(info.FirewallCommands);
            CopyFirewallBtn.Visibility = hasFwCmds ? Visibility.Visible : Visibility.Collapsed;
            FirewallCommandsBox.Visibility = hasFwCmds ? Visibility.Visible : Visibility.Collapsed;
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

    private void RenderUpdaterCard(GuiSnapshot? snap)
    {
        string ver = !string.IsNullOrWhiteSpace(snap?.Status.Version) ? snap.Status.Version : "0.3.0";
        InstalledVersionPill.Text = $"Installed v{ver}";

        CheckUpdatesBtn.IsEnabled = !_controller.CheckingUpdates;
        CheckUpdatesBtn.Content = _controller.CheckingUpdates ? "Checking GitHub Releases..." : "Check for Updates";

        if (_controller.LastUpdateCheck is { } check)
        {
            UpdateCheckStatusPill.Visibility = Visibility.Visible;
            if (check.UpdateAvailable)
            {
                UpdateCheckStatusPill.Text = $"Update Available: v{check.Latest} ({check.Asset})";
                UpdateCheckStatusPill.Tone = StatusTone.Warning;
                ApplyUpdateBtn.Visibility = Visibility.Visible;
                ApplyUpdateBtn.IsEnabled = !_controller.ApplyingUpdate;
                ApplyUpdateBtn.Content = _controller.ApplyingUpdate
                    ? "Downloading & Verifying..."
                    : "Download, Verify & Install Update";
            }
            else
            {
                UpdateCheckStatusPill.Text = $"Up to Date (v{check.Current})";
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
            UpdaterResultText.Text = $"Installed: {applied.Summary}";
            UpdaterResultText.Foreground = SemanticPalette.SuccessBrush(ActualTheme);
            UpdaterResultText.Visibility = Visibility.Visible;
        }
        else if (!string.IsNullOrWhiteSpace(_controller.UpdateCheckError))
        {
            UpdaterResultText.Text = _controller.UpdateCheckError;
            UpdaterResultText.Foreground = SemanticPalette.CriticalBrush(ActualTheme);
            UpdaterResultText.Visibility = Visibility.Visible;
        }
        else
        {
            UpdaterResultText.Visibility = Visibility.Collapsed;
        }
    }

    private void RenderLogs()
    {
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

        string truncTag = logSnap.Truncated ? "  •  tail truncated to latest 64 KiB / 400 lines" : string.Empty;
        LogMetaSubtitle.Text = $"{filtered.Count} / {logSnap.Entries.Count} lines visible  •  {FormattingHelpers.FormatByteSize(logSnap.FileSize)}{truncTag}";

        string key = $"{lvl}#{needle}#{logSnap.FileSize}#{filtered.Count}#"
            + (filtered.Count > 0 ? filtered[^1].Raw : "<empty>");

        if (!_logsGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        _visibleLogRawLines.Clear();
        LogEntriesPanel.Children.Clear();

        if (filtered.Count == 0)
        {
            LogEntriesPanel.Children.Add(FluentCardBuilder.CaptionText(
                logSnap.Entries.Count == 0
                    ? "No log entries recorded in handfast.log yet."
                    : "No log lines match the active level or search filter."));
            return;
        }

        var errColors = SemanticPalette.Resolve(StatusTone.Danger, ActualTheme);
        var warnColors = SemanticPalette.Resolve(StatusTone.Warning, ActualTheme);
        var infoColors = SemanticPalette.Resolve(StatusTone.Info, ActualTheme);
        var mutedColors = SemanticPalette.Resolve(StatusTone.Neutral, ActualTheme);

        foreach (LogEntry entry in filtered)
        {
            string rawLine = !string.IsNullOrWhiteSpace(entry.Raw)
                ? entry.Raw
                : $"{entry.Timestamp} {entry.Level} {entry.Target}: {entry.Message}".Trim();
            _visibleLogRawLines.Add(rawLine);

            Brush fg = (entry.Level ?? string.Empty).ToUpperInvariant() switch
            {
                "ERROR" => new SolidColorBrush(errColors.Foreground),
                "WARN" or "WARNING" => new SolidColorBrush(warnColors.Foreground),
                "DEBUG" or "TRACE" => new SolidColorBrush(mutedColors.Foreground),
                "INFO" => SemanticPalette.PrimaryTextBrush(ActualTheme),
                _ => new SolidColorBrush(infoColors.Foreground),
            };

            TextBlock lineText = FluentCardBuilder.MonoText(rawLine, wrap: false);
            lineText.Foreground = fg;
            LogEntriesPanel.Children.Add(lineText);
        }

        if (_controller.LogAutoScroll)
        {
            DispatcherQueue.TryEnqueue(() =>
            {
                LogScrollViewer.ChangeView(null, LogScrollViewer.ScrollableHeight, null, disableAnimation: true);
            });
        }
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
            _controller.PushErrorToast("Executable Picker Failed", ex.Message);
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
            _controller.PushErrorToast("Folder Picker Failed", ex.Message);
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
            AutoStartDaemon = PrefAutoStartDaemonCheck.IsChecked == true,
            DesktopAlerts = PrefDesktopAlertsCheck.IsChecked == true,
        };
        _ = _controller.UpdatePrefsAsync(next);
    }

    private void OnPrefSliderValueChanged(object sender, RangeBaseValueChangedEventArgs e)
    {
        if (_syncingControls)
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
            _controller.CopyToClipboard(cmds, "Copied elevated firewall setup commands to clipboard.");
        }
    }

    private void OnCheckUpdatesClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.CheckForUpdatesAsync();

    private void OnApplyUpdateClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.ApplyUpdateAsync();

    private void OnRefreshLogsClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.RefreshLogsAsync();

    private void OnCopyVisibleLogsClicked(object sender, RoutedEventArgs e)
    {
        if (_visibleLogRawLines.Count == 0)
        {
            _controller.PushWarningToast("No Visible Logs", "No log lines match the current filter.");
            return;
        }
        string text = string.Join(Environment.NewLine, _visibleLogRawLines);
        _controller.CopyToClipboard(text, $"Copied {_visibleLogRawLines.Count} visible log line(s) to clipboard.");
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
            _controller.PushErrorToast("Cannot Open Folder", $"Unable to open {_controller.DataDir}");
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
        if (_controller.LogAutoScroll)
        {
            LogScrollViewer.ChangeView(null, LogScrollViewer.ScrollableHeight, null, disableAnimation: true);
        }
    }
}
