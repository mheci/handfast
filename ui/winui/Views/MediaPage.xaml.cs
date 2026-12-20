using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Navigation;

namespace Handfast.WinUI.Views;

public sealed partial class MediaPage : Page
{
    private readonly AppController _controller = App.Controller;
    private readonly RevisionGate _playerPillsGate = new();
    private readonly RevisionGate _sinksGate = new();
    private readonly RevisionGate _commandsGate = new();
    private readonly RevisionGate _sftpPathsGate = new();
    private readonly RevisionGate _contactsGate = new();
    private bool _syncingInputs;
    private bool _draggingMprisSlider;
    private bool _draggingMprisSeekSlider;
    private string _activeContactsDeviceId = string.Empty;
    private int _draggingSinkSliders;
    private int _sectionCols = 6;
    private bool _compactSinks;
    private int _sftpBtnCols = 4;

    public MediaPage()
    {
        InitializeComponent();
        ActualThemeChanged += (_, _) => Render();

        MprisPositionSlider.AddHandler(
            UIElement.PointerPressedEvent,
            new PointerEventHandler(OnMprisSeekPointerPressed),
            handledEventsToo: true);
        MprisPositionSlider.AddHandler(
            UIElement.PointerReleasedEvent,
            new PointerEventHandler(OnMprisSeekPointerReleased),
            handledEventsToo: true);
        MprisPositionSlider.AddHandler(
            UIElement.PointerCaptureLostEvent,
            new PointerEventHandler(OnMprisSeekPointerCaptureLost),
            handledEventsToo: true);
        MprisPositionSlider.ValueChanged += (_, ve) =>
        {
            if (!_syncingInputs && CurrentMprisPlayer() is { LengthMs: > 0 } p)
            {
                long previewMs = (long)Math.Clamp(Math.Round(ve.NewValue / 1000.0 * p.LengthMs), 0, p.LengthMs);
                MprisTimeText.Text = $"{FormattingHelpers.FormatDurationMs(previewMs)} / {FormattingHelpers.FormatDurationMs(p.LengthMs)}";
            }
        };

        MprisVolumeSlider.AddHandler(
            UIElement.PointerPressedEvent,
            new PointerEventHandler(OnMprisSliderPointerPressed),
            handledEventsToo: true);
        MprisVolumeSlider.AddHandler(
            UIElement.PointerReleasedEvent,
            new PointerEventHandler(OnMprisSliderPointerReleased),
            handledEventsToo: true);
        MprisVolumeSlider.ValueChanged += (_, ve) =>
        {
            if (!_syncingInputs)
            {
                MprisVolumeLabel.Text = $"{(int)Math.Round(ve.NewValue)}%";
            }
        };
    }

    protected override void OnNavigatedTo(NavigationEventArgs e)
    {
        base.OnNavigatedTo(e);
        _syncingInputs = true;
        ContactsSearchBox.Text = _controller.ContactsSearch;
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

        int nextSecCols = width >= 820 ? 6 : (width >= 480 ? 3 : 2);
        if (nextSecCols != _sectionCols || SectionFilterGrid.ColumnDefinitions.Count == 0)
        {
            _sectionCols = nextSecCols;
            FluentCardBuilder.ApplyResponsiveColumns(
                SectionFilterGrid,
                [SecAllBtn, SecMprisBtn, SecVolumeBtn, SecCommandsBtn, SecSftpBtn, SecContactsBtn],
                _sectionCols,
                columnSpacing: 6,
                rowSpacing: 6);
        }

        // MPRIS transport & volume reflow below 820px (accommodates Shuffle & Loop buttons)
        if (width < 820)
        {
            Grid.SetRow(MprisTransportPanel, 0);
            Grid.SetColumn(MprisTransportPanel, 0);
            Grid.SetColumnSpan(MprisTransportPanel, 2);

            Grid.SetRow(MprisVolumePanel, 1);
            Grid.SetColumn(MprisVolumePanel, 0);
            Grid.SetColumnSpan(MprisVolumePanel, 2);
        }
        else
        {
            Grid.SetRow(MprisTransportPanel, 0);
            Grid.SetColumn(MprisTransportPanel, 0);
            Grid.SetColumnSpan(MprisTransportPanel, 1);

            Grid.SetRow(MprisVolumePanel, 0);
            Grid.SetColumn(MprisVolumePanel, 1);
            Grid.SetColumnSpan(MprisVolumePanel, 1);
        }

        int nextSftpCols = width >= 760 ? 4 : 2;
        if (nextSftpCols != _sftpBtnCols || SftpButtonsGrid.ColumnDefinitions.Count == 0)
        {
            _sftpBtnCols = nextSftpCols;
            LayoutSftpButtons();
        }

        bool nextCompactSinks = width < 620;
        if (nextCompactSinks != _compactSinks)
        {
            _compactSinks = nextCompactSinks;
            _sinksGate.Reset();
            Render();
        }
    }

    private void LayoutSftpButtons()
    {
        var visibleButtons = new List<FrameworkElement> { LoadSftpCredsBtn };
        if (CopySftpUriBtn.Visibility == Visibility.Visible)
        {
            visibleButtons.Add(CopySftpUriBtn);
            visibleButtons.Add(CopySftpPasswordBtn);
            visibleButtons.Add(RevealSftpPasswordBtn);
        }
        FluentCardBuilder.ApplyResponsiveColumns(
            SftpButtonsGrid,
            visibleButtons,
            Math.Min(_sftpBtnCols, visibleButtons.Count),
            columnSpacing: 8,
            rowSpacing: 8);
    }

    private void Render()
    {
        GuiSnapshot? snap = _controller.Snapshot;
        if (_controller.ConnectionKind != DaemonConnectionKind.Running || snap is null)
        {
            _controller.ClearCachedSftpSecret(notify: false);
            WorkspaceContainer.Visibility = Visibility.Collapsed;
            EmptyGuardCard.Title = "Daemon Not Running";
            EmptyGuardCard.Description = "Start the daemon to control remote media playback, system volume, commands, SFTP files, and contacts.";
            EmptyGuardCard.ActionText = "Start Daemon";
            EmptyGuardCard.Visibility = Visibility.Visible;
            return;
        }

        PairedDevice? device = _controller.ConnectedActiveDevice;
        if (device is null)
        {
            _controller.ClearCachedSftpSecret(notify: false);
            WorkspaceContainer.Visibility = Visibility.Collapsed;
            EmptyGuardCard.Title = "No Connected Device Selected";
            EmptyGuardCard.Description = "Connect a paired device to access media playback, volume, commands, SFTP files, and contacts.";
            EmptyGuardCard.ActionText = string.Empty;
            EmptyGuardCard.Visibility = Visibility.Visible;
            return;
        }

        EmptyGuardCard.Visibility = Visibility.Collapsed;
        WorkspaceContainer.Visibility = Visibility.Visible;

        bool advanced = _controller.AdvancedMode;
        DeviceTelemetry? tel = snap.TelemetryFor(device.DeviceId);
        _controller.PruneStaleSftpCredentials();

        MediaSection sec = _controller.ActiveMediaSection;
        SecAllBtn.IsChecked = sec == MediaSection.All;
        SecMprisBtn.IsChecked = sec == MediaSection.Mpris;
        SecVolumeBtn.IsChecked = sec == MediaSection.Volume;
        SecCommandsBtn.IsChecked = sec == MediaSection.Commands;
        SecSftpBtn.IsChecked = sec == MediaSection.Sftp;
        SecContactsBtn.IsChecked = sec == MediaSection.Contacts;

        bool showMpris = sec is MediaSection.All or MediaSection.Mpris;
        bool showVolume = sec is MediaSection.All or MediaSection.Volume;
        bool showCommands = sec is MediaSection.All or MediaSection.Commands;
        bool showSftp = sec is MediaSection.All or MediaSection.Sftp;
        bool showContacts = sec is MediaSection.All or MediaSection.Contacts;

        MprisCard.Visibility = showMpris ? Visibility.Visible : Visibility.Collapsed;
        VolumeCard.Visibility = showVolume ? Visibility.Visible : Visibility.Collapsed;
        CommandsCard.Visibility = showCommands ? Visibility.Visible : Visibility.Collapsed;
        SftpCard.Visibility = showSftp ? Visibility.Visible : Visibility.Collapsed;
        ContactsCard.Visibility = showContacts ? Visibility.Visible : Visibility.Collapsed;

        if (showMpris)
        {
            RenderMprisCard(device.DeviceId, tel?.Players ?? []);
        }
        if (showVolume)
        {
            RenderVolumeCard(device.DeviceId, tel?.Sinks ?? []);
        }
        if (showCommands)
        {
            RenderCommandsCard(device.DeviceId, tel?.Commands ?? [], advanced);
        }
        if (showSftp)
        {
            RenderSftpCard(device.DeviceId, tel?.Sftp);
        }
        if (showContacts)
        {
            RenderContactsCard(device.DeviceId, tel?.Contacts, advanced);
        }
    }

    private void RenderMprisCard(string deviceId, List<RemotePlayerTelemetry> players)
    {
        if (players.Count == 0)
        {
            NoPlayersText.Visibility = Visibility.Visible;
            MprisDeckPanel.Visibility = Visibility.Collapsed;
            _playerPillsGate.Reset();
            return;
        }

        NoPlayersText.Visibility = Visibility.Collapsed;
        MprisDeckPanel.Visibility = Visibility.Visible;

        if (string.IsNullOrEmpty(_controller.SelectedMprisPlayer)
            || !players.Any(p => string.Equals(p.Player, _controller.SelectedMprisPlayer, StringComparison.Ordinal)))
        {
            _controller.SelectedMprisPlayer = players[0].Player;
        }

        string pillsKey = $"{deviceId}#sel={_controller.SelectedMprisPlayer}||"
            + string.Join("|", players.Select(p => p.Player));
        if (_playerPillsGate.TryAdvance(ActualTheme, pillsKey))
        {
            PlayerPillsPanel.Children.Clear();
            var playerButtons = new List<FrameworkElement>(players.Count);
            foreach (RemotePlayerTelemetry p in players)
            {
                string playerName = p.Player;
                var pillBtn = new ToggleButton
                {
                    Content = playerName,
                    IsChecked = string.Equals(playerName, _controller.SelectedMprisPlayer, StringComparison.Ordinal),
                };
                pillBtn.Click += (_, _) =>
                {
                    _controller.SelectedMprisPlayer = playerName;
                    _playerPillsGate.Reset();
                    Render();
                    _ = _controller.ExecutePluginActionAsync(
                        deviceId,
                        PluginActions.MprisRequestNowPlaying(playerName));
                };
                playerButtons.Add(pillBtn);
            }
            PlayerPillsPanel.Children.Add(FluentCardBuilder.BuildWrappedStrip(playerButtons, itemsPerRow: 4, itemSpacing: 6));
        }

        RemotePlayerTelemetry active = players.FirstOrDefault(
            p => string.Equals(p.Player, _controller.SelectedMprisPlayer, StringComparison.Ordinal)) ?? players[0];

        MprisPlayStatePill.Text = active.IsPlaying ? "Playing" : "Paused";
        MprisPlayStatePill.Tone = active.IsPlaying ? StatusTone.Success : StatusTone.Neutral;
        MprisTitleText.Text = string.IsNullOrWhiteSpace(active.Title) ? "Unknown Track" : active.Title;

        string artist = active.Artist ?? string.Empty;
        string album = active.Album ?? string.Empty;
        MprisArtistAlbumText.Text = (!string.IsNullOrWhiteSpace(artist), !string.IsNullOrWhiteSpace(album)) switch
        {
            (true, true) => $"{artist} · {album}",
            (true, false) => artist,
            (false, true) => album,
            _ => active.Player,
        };

        if (active.LengthMs > 0)
        {
            MprisTimelinePanel.Visibility = Visibility.Visible;
            MprisPositionSlider.IsEnabled = active.CanSeek;
            if (!_draggingMprisSeekSlider)
            {
                double permille = Math.Clamp((double)active.PosMs / active.LengthMs * 1000.0, 0.0, 1000.0);
                _syncingInputs = true;
                MprisPositionSlider.Value = permille;
                _syncingInputs = false;
                MprisTimeText.Text = $"{FormattingHelpers.FormatDurationMs(active.PosMs)} / {FormattingHelpers.FormatDurationMs(active.LengthMs)}";
            }
        }
        else
        {
            MprisTimelinePanel.Visibility = Visibility.Collapsed;
        }

        MprisPrevBtn.IsEnabled = active.CanGoPrevious;
        MprisRewBtn.IsEnabled = active.CanSeek;
        MprisPlayPauseBtn.Content = active.IsPlaying ? "Pause" : "Play";
        MprisFwdBtn.IsEnabled = active.CanSeek;
        MprisNextBtn.IsEnabled = active.CanGoNext;
        MprisShuffleBtn.IsChecked = active.Shuffle == true;
        MprisLoopBtn.Content = FormattingHelpers.LoopStatusLabel(active.LoopStatus);

        if (!_draggingMprisSlider)
        {
            byte vol = active.Volume ?? 80;
            _syncingInputs = true;
            MprisVolumeSlider.Value = vol;
            _syncingInputs = false;
            MprisVolumeLabel.Text = $"{vol}%";
        }
    }

    private void RenderVolumeCard(string deviceId, List<RemoteSinkTelemetry> sinks)
    {
        if (sinks.Count == 0)
        {
            NoSinksText.Visibility = Visibility.Visible;
            SinksListPanel.Children.Clear();
            _sinksGate.Reset();
            return;
        }

        if (_draggingSinkSliders > 0)
        {
            return;
        }

        NoSinksText.Visibility = Visibility.Collapsed;
        string key = $"{deviceId}#c={_compactSinks}||" + string.Join("|", sinks.Select(
            s => $"{s.Name}:{s.Description}:{s.Volume}:{s.Muted}:{s.Enabled}"));

        if (!_sinksGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        SinksListPanel.Children.Clear();
        foreach (RemoteSinkTelemetry sink in sinks)
        {
            string sinkName = sink.Name;
            string sinkDisplay = string.IsNullOrWhiteSpace(sink.Description) ? sink.Name : sink.Description;
            TextBlock titleText = FluentCardBuilder.BodyStrongText(sinkDisplay);
            titleText.TextWrapping = TextWrapping.Wrap;
            titleText.VerticalAlignment = VerticalAlignment.Center;

            var muteCheck = new CheckBox
            {
                Content = "Mute",
                IsChecked = sink.Muted,
                MinWidth = 0,
                VerticalAlignment = VerticalAlignment.Center,
            };
            AutomationProperties.SetName(muteCheck, $"Mute {sinkDisplay}");
            muteCheck.Click += (_, _) => _ = _controller.ExecutePluginActionAsync(
                deviceId,
                PluginActions.RemoteVolumeMute(sinkName, muteCheck.IsChecked == true));

            byte currentVol = sink.Volume ?? 50;
            TextBlock volLabel = FluentCardBuilder.MonoText($"{currentVol}%");
            volLabel.Width = 44;
            volLabel.VerticalAlignment = VerticalAlignment.Center;

            var slider = new Slider
            {
                Minimum = 0,
                Maximum = 100,
                StepFrequency = 1,
                Value = currentVol,
                IsEnabled = sink.Enabled,
                VerticalAlignment = VerticalAlignment.Center,
            };
            AutomationProperties.SetName(slider, $"{sinkDisplay} volume");
            bool sinkDragging = false;
            slider.ValueChanged += (_, ve) => volLabel.Text = $"{(int)Math.Round(ve.NewValue)}%";
            slider.AddHandler(
                UIElement.PointerPressedEvent,
                new PointerEventHandler((_, _) =>
                {
                    if (!sinkDragging)
                    {
                        sinkDragging = true;
                        _draggingSinkSliders++;
                    }
                }),
                handledEventsToo: true);
            slider.AddHandler(
                UIElement.PointerCaptureLostEvent,
                new PointerEventHandler((_, _) =>
                {
                    if (sinkDragging)
                    {
                        sinkDragging = false;
                        _draggingSinkSliders = Math.Max(0, _draggingSinkSliders - 1);
                    }
                }),
                handledEventsToo: true);
            slider.AddHandler(
                UIElement.PointerReleasedEvent,
                new PointerEventHandler((_, _) =>
                {
                    if (sinkDragging)
                    {
                        sinkDragging = false;
                        _draggingSinkSliders = Math.Max(0, _draggingSinkSliders - 1);
                    }
                    byte v = (byte)Math.Clamp((int)Math.Round(slider.Value), 0, 100);
                    _ = _controller.ExecutePluginActionAsync(
                        deviceId,
                        PluginActions.RemoteVolumeSet(sinkName, v));
                }),
                handledEventsToo: true);

            if (_compactSinks)
            {
                var stack = new StackPanel { Spacing = 8 };
                stack.Children.Add(FluentCardBuilder.HeaderRow(titleText, muteCheck));
                stack.Children.Add(FluentCardBuilder.HeaderRow(slider, volLabel, columnSpacing: 10));
                SinksListPanel.Children.Add(FluentCardBuilder.SubtleCard(stack));
            }
            else
            {
                var grid = new Grid { ColumnSpacing = 14 };
                grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
                grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(180) });
                grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(44) });

                grid.Children.Add(titleText);
                Grid.SetColumn(muteCheck, 1);
                grid.Children.Add(muteCheck);
                Grid.SetColumn(slider, 2);
                grid.Children.Add(slider);
                Grid.SetColumn(volLabel, 3);
                grid.Children.Add(volLabel);

                SinksListPanel.Children.Add(FluentCardBuilder.SubtleCard(grid));
            }
        }
    }

    private void RenderCommandsCard(string deviceId, List<RemoteCommandItem> commands, bool advanced)
    {
        if (commands.Count == 0)
        {
            NoCommandsText.Visibility = Visibility.Visible;
            CommandsListPanel.Children.Clear();
            _commandsGate.Reset();
            return;
        }

        NoCommandsText.Visibility = Visibility.Collapsed;
        string key = $"{deviceId}#adv={advanced}||" + string.Join("|", commands.Select(c => $"{c.Key}:{c.Name}:{c.Command}"));
        if (!_commandsGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        CommandsListPanel.Children.Clear();
        foreach (RemoteCommandItem item in commands)
        {
            string cmdKey = item.Key;
            string cmdName = item.Name;

            var stack = new StackPanel { Spacing = 2, VerticalAlignment = VerticalAlignment.Center };
            TextBlock title = FluentCardBuilder.BodyStrongText(cmdName);
            title.TextWrapping = TextWrapping.Wrap;
            stack.Children.Add(title);
            if (advanced && !string.IsNullOrWhiteSpace(item.Command))
            {
                stack.Children.Add(FluentCardBuilder.MonoText(item.Command, wrap: true));
            }

            Button runBtn = FluentCardBuilder.AccentButton(
                "Run",
                (_, _) => _ = _controller.ExecutePluginActionAsync(
                    deviceId,
                    PluginActions.RemoteCommandRun(cmdKey),
                    $"Triggered remote command '{cmdName}'."));
            runBtn.VerticalAlignment = VerticalAlignment.Center;

            CommandsListPanel.Children.Add(FluentCardBuilder.SubtleCard(
                FluentCardBuilder.HeaderRow(stack, runBtn),
                new Thickness(14, 10, 14, 10)));
        }
    }

    private void RenderSftpCard(string deviceId, SftpTelemetry? sftp)
    {
        bool running = sftp?.Running == true;
        SftpStatusPill.Text = running ? "SFTP Session Active" : "Inactive";
        SftpStatusPill.Tone = running ? StatusTone.Success : StatusTone.Neutral;

        if (sftp is { Host: not null, Port: not null, User: not null })
        {
            SftpEndpointText.Text = $"sftp://{sftp.User}@{sftp.Host}:{sftp.Port}";
        }
        else
        {
            SftpEndpointText.Text = string.Empty;
        }

        if (!string.IsNullOrWhiteSpace(sftp?.LastError))
        {
            SftpErrorText.Text = $"SFTP error: {sftp.LastError}";
            SftpErrorText.Visibility = Visibility.Visible;
        }
        else
        {
            SftpErrorText.Visibility = Visibility.Collapsed;
        }

        List<Pair<string, string>> paths = sftp?.Paths ?? [];
        if (paths.Count == 0)
        {
            SftpPathsPanel.Visibility = Visibility.Collapsed;
            SftpPathsPanel.Children.Clear();
            _sftpPathsGate.Reset();
        }
        else
        {
            SftpPathsPanel.Visibility = Visibility.Visible;
            string pKey = string.Join("|", paths.Select(p => $"{p.First}:{p.Second}"));
            if (_sftpPathsGate.TryAdvance(ActualTheme, pKey))
            {
                SftpPathsPanel.Children.Clear();
                foreach (Pair<string, string> pair in paths)
                {
                    var line = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
                    line.Children.Add(FluentCardBuilder.CaptionText($"{pair.First}:"));
                    line.Children.Add(FluentCardBuilder.MonoText(pair.Second, wrap: true));
                    SftpPathsPanel.Children.Add(line);
                }
            }
        }

        SftpCredentials? creds = string.Equals(_controller.CachedSftpDeviceId, deviceId, StringComparison.Ordinal)
            ? _controller.CachedSftpCredentials
            : null;

        Visibility secretVis = creds is not null ? Visibility.Visible : Visibility.Collapsed;
        CopySftpUriBtn.Visibility = secretVis;
        CopySftpPasswordBtn.Visibility = secretVis;
        RevealSftpPasswordBtn.Visibility = secretVis;
        SftpSecretBox.Visibility = secretVis;
        LayoutSftpButtons();

        if (creds is not null)
        {
            RevealSftpPasswordBtn.Content = _controller.RevealSftpPassword ? "Hide Password" : "Show Password";
            SftpSecretValueText.Text = _controller.RevealSftpPassword
                ? creds.Password
                : "••••••••••••••••";
        }
        else
        {
            SftpSecretValueText.Text = string.Empty;
        }
    }

    private void RenderContactsCard(string deviceId, ContactsTelemetry? contactsTel, bool advanced)
    {
        List<ContactSummary> contacts = contactsTel?.Contacts ?? [];
        int totalReported = contactsTel?.TotalReported ?? 0;
        ContactsSubtitleText.Text = advanced
            ? $"{contacts.Count} contacts synced ({totalReported} UIDs reported by peer)"
            : $"{contacts.Count} contacts synced";

        string needle = _controller.ContactsSearch.Trim();
        List<ContactSummary> filtered = contacts
            .Where(c => string.IsNullOrEmpty(needle)
                || c.FullName.Contains(needle, StringComparison.OrdinalIgnoreCase)
                || c.Phones.Any(p => p.Contains(needle, StringComparison.OrdinalIgnoreCase))
                || c.Emails.Any(em => em.Contains(needle, StringComparison.OrdinalIgnoreCase)))
            .ToList();

        if (filtered.Count == 0)
        {
            NoContactsText.Text = contacts.Count == 0
                ? "No contacts synced yet. Click 'Sync Contacts' to pull contacts from your device."
                : "No contacts match your search.";
            NoContactsText.Visibility = Visibility.Visible;
            ContactsListView.Visibility = Visibility.Collapsed;
            ContactsListView.ItemsSource = null;
            _contactsGate.Reset();
            return;
        }

        NoContactsText.Visibility = Visibility.Collapsed;
        ContactsListView.Visibility = Visibility.Visible;
        _activeContactsDeviceId = deviceId;

        string key = $"{deviceId}||" + string.Join("|", filtered.Select(
            c => $"{c.Uid}:{c.FullName}:{string.Join(",", c.Phones)}:{string.Join(",", c.Emails)}"));

        if (!_contactsGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        ContactsListView.ItemsSource = filtered;
    }

    private void OnContactContainerContentChanging(ListViewBase sender, ContainerContentChangingEventArgs args)
    {
        if (args.InRecycleQueue)
        {
            args.ItemContainer.Content = null;
            return;
        }

        if (args.Item is not ContactSummary contact)
        {
            return;
        }

        args.ItemContainer.HorizontalContentAlignment = HorizontalAlignment.Stretch;
        args.ItemContainer.Padding = new Thickness(0, 4, 0, 4);

        string deviceId = _activeContactsDeviceId;
        var stack = new StackPanel { Spacing = 6 };
        stack.Children.Add(FluentCardBuilder.BodyStrongText(contact.FullName));

        foreach (string phone in contact.Phones)
        {
            string capturedPhone = phone;
            TextBlock phoneText = FluentCardBuilder.MonoText(capturedPhone, wrap: true);
            phoneText.VerticalAlignment = VerticalAlignment.Center;

            var copyBtn = new Button { Content = "Copy", Padding = new Thickness(8, 2, 8, 2), FontSize = 11.5 };
            AutomationProperties.SetName(copyBtn, $"Copy phone number {capturedPhone} for {contact.FullName}");
            copyBtn.Click += (_, _) => _controller.CopyToClipboard(capturedPhone, $"Copied {capturedPhone}.");

            var smsBtn = new Button { Content = "Send SMS", Padding = new Thickness(8, 2, 8, 2), FontSize = 11.5 };
            AutomationProperties.SetName(smsBtn, $"Compose SMS to {contact.FullName}");
            smsBtn.Click += (_, _) => _controller.JumpToComposeSms(deviceId, capturedPhone);

            var btnRow = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 6 };
            btnRow.Children.Add(copyBtn);
            btnRow.Children.Add(smsBtn);

            stack.Children.Add(FluentCardBuilder.HeaderRow(phoneText, btnRow, columnSpacing: 8));
        }

        foreach (string email in contact.Emails)
        {
            string capturedEmail = email;
            TextBlock emailText = FluentCardBuilder.CaptionText(capturedEmail);
            emailText.VerticalAlignment = VerticalAlignment.Center;

            var copyEmBtn = new Button { Content = "Copy Email", Padding = new Thickness(8, 2, 8, 2), FontSize = 11.5 };
            AutomationProperties.SetName(copyEmBtn, $"Copy email {capturedEmail} for {contact.FullName}");
            copyEmBtn.Click += (_, _) => _controller.CopyToClipboard(capturedEmail, $"Copied {capturedEmail}.");

            stack.Children.Add(FluentCardBuilder.HeaderRow(emailText, copyEmBtn, columnSpacing: 8));
        }

        args.ItemContainer.Content = FluentCardBuilder.SubtleCard(stack, new Thickness(14, 10, 14, 10));
        args.Handled = true;
    }

    private RemotePlayerTelemetry? CurrentMprisPlayer()
    {
        List<RemotePlayerTelemetry> players = _controller.ActiveTelemetry?.Players ?? [];
        if (players.Count == 0)
        {
            return null;
        }
        return players.FirstOrDefault(
            p => string.Equals(p.Player, _controller.SelectedMprisPlayer, StringComparison.Ordinal)) ?? players[0];
    }

    private void OnStartDaemonClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.StartDaemonAsync();

    private void OnSectionFilterClicked(object sender, RoutedEventArgs e)
    {
        if (sender is FrameworkElement { Tag: string tag }
            && Enum.TryParse(tag, out MediaSection section))
        {
            _controller.ActiveMediaSection = section;
            Render();
        }
    }

    private void OnRefreshPlayersClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev)
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.MprisListPlayers(),
                "Requested active media players.");
        }
    }

    private void OnSyncTrackClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev && CurrentMprisPlayer() is { } p)
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.MprisRequestNowPlaying(p.Player));
        }
    }

    private void OnMprisPrevClicked(object sender, RoutedEventArgs e) => SendMprisControl("Previous");
    private void OnMprisStopClicked(object sender, RoutedEventArgs e) => SendMprisControl("Stop");
    private void OnMprisNextClicked(object sender, RoutedEventArgs e) => SendMprisControl("Next");

    private void OnMprisPlayPauseClicked(object sender, RoutedEventArgs e)
    {
        if (CurrentMprisPlayer() is not { } p)
        {
            return;
        }
        string wire = (p.IsPlaying && p.CanPause)
            ? "Pause"
            : (!p.IsPlaying && p.CanPlay ? "Play" : "PlayPause");
        SendMprisControl(wire);
    }

    private void SendMprisControl(string actionName)
    {
        if (_controller.ConnectedActiveDevice is { } dev && CurrentMprisPlayer() is { } p)
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.MprisControl(p.Player, actionName));
        }
    }

    private void OnMprisRewClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev && CurrentMprisPlayer() is { } p)
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.MprisSeek(p.Player, -10_000));
        }
    }

    private void OnMprisFwdClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev && CurrentMprisPlayer() is { } p)
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.MprisSeek(p.Player, 10_000));
        }
    }

    private void OnMprisShuffleClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev && CurrentMprisPlayer() is { } p)
        {
            bool desired = MprisShuffleBtn.IsChecked == true;
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.MprisSetShuffle(p.Player, desired));
        }
    }

    private void OnMprisLoopClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev && CurrentMprisPlayer() is { } p)
        {
            string next = FormattingHelpers.NextLoopStatusCycle(p.LoopStatus);
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.MprisSetLoopStatus(p.Player, next));
        }
    }

    private void OnMprisSeekPointerPressed(object sender, PointerRoutedEventArgs e) =>
        _draggingMprisSeekSlider = true;

    private void OnMprisSeekPointerCaptureLost(object sender, PointerRoutedEventArgs e) =>
        _draggingMprisSeekSlider = false;

    private void OnMprisSeekPointerReleased(object sender, PointerRoutedEventArgs e)
    {
        _draggingMprisSeekSlider = false;
        if (_controller.ConnectedActiveDevice is { } dev
            && CurrentMprisPlayer() is { LengthMs: > 0, CanSeek: true } p)
        {
            long targetMs = (long)Math.Clamp(
                Math.Round(MprisPositionSlider.Value / 1000.0 * p.LengthMs),
                0,
                p.LengthMs);
            MprisTimeText.Text = $"{FormattingHelpers.FormatDurationMs(targetMs)} / {FormattingHelpers.FormatDurationMs(p.LengthMs)}";
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.MprisSetPosition(p.Player, targetMs));
        }
    }

    private void OnMprisSliderPointerPressed(object sender, PointerRoutedEventArgs e) =>
        _draggingMprisSlider = true;

    private void OnMprisSliderPointerCaptureLost(object sender, PointerRoutedEventArgs e) =>
        _draggingMprisSlider = false;

    private void OnMprisSliderPointerReleased(object sender, PointerRoutedEventArgs e)
    {
        _draggingMprisSlider = false;
        byte vol = (byte)Math.Clamp((int)Math.Round(MprisVolumeSlider.Value), 0, 100);
        MprisVolumeLabel.Text = $"{vol}%";
        if (_controller.ConnectedActiveDevice is { } dev && CurrentMprisPlayer() is { } p)
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.MprisSetVolume(p.Player, vol));
        }
    }

    private void OnRequestSinksClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev)
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.RemoteVolumeRequestSinks(),
                "Requested remote system audio outputs.");
        }
    }

    private void OnRefreshCommandsClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev)
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.RemoteCommandsList(),
                "Requested remote command list.");
        }
    }

    private void OnStartSftpClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev)
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.SftpStartBrowsing(),
                "Requested device to start SFTP session.");
        }
    }

    private void OnLoadSftpCredsClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev)
        {
            _ = _controller.LoadSftpCredentialsAsync(dev.DeviceId);
        }
    }

    private void OnCopySftpUriClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.CachedSftpCredentials is { } creds)
        {
            _controller.CopyToClipboard(creds.BuildSftpUri(), "Copied SFTP URI to clipboard.");
        }
    }

    private void OnCopySftpPasswordClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.CachedSftpCredentials is { } creds)
        {
            _controller.CopyToClipboard(creds.Password, "Copied session SFTP password to clipboard.");
        }
    }

    private void OnToggleRevealSftpPasswordClicked(object sender, RoutedEventArgs e)
    {
        _controller.RevealSftpPassword = !_controller.RevealSftpPassword;
        Render();
    }

    private void OnClearSftpSecretClicked(object sender, RoutedEventArgs e) =>
        _controller.ClearCachedSftpSecret();

    private void OnSyncContactsClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev)
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.ContactsSync(),
                "Requested contact synchronization.");
        }
    }

    private void OnContactsSearchChanged(object sender, TextChangedEventArgs e)
    {
        if (_syncingInputs)
        {
            return;
        }
        _controller.ContactsSearch = ContactsSearchBox.Text ?? string.Empty;
        Render();
    }
}
