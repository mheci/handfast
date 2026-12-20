using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Navigation;
using Windows.System;

namespace Handfast.WinUI.Views;

public sealed partial class MessagingPage : Page
{
    private readonly AppController _controller = App.Controller;
    private readonly RevisionGate _notifsGate = new();
    private readonly RevisionGate _threadsGate = new();
    private readonly RevisionGate _timelineGate = new();
    private bool _syncingInputs;

    public MessagingPage()
    {
        InitializeComponent();
        ActualThemeChanged += (_, _) => Render();
    }

    protected override void OnNavigatedTo(NavigationEventArgs e)
    {
        base.OnNavigatedTo(e);
        SyncTextBoxesFromState(force: true);
        _controller.StateChanged += Render;
        Render();
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e)
    {
        _controller.StateChanged -= Render;
        base.OnNavigatedFrom(e);
    }

    private void SyncTextBoxesFromState(bool force)
    {
        _syncingInputs = true;
        if (force || NotifSearchBox.FocusState == FocusState.Unfocused)
        {
            NotifSearchBox.Text = _controller.NotifSearch;
        }
        if (force || SmsSearchBox.FocusState == FocusState.Unfocused)
        {
            SmsSearchBox.Text = _controller.SmsSearch;
        }
        if (force || SmsRecipientsBox.FocusState == FocusState.Unfocused)
        {
            SmsRecipientsBox.Text = _controller.SmsComposeAddresses;
        }
        if (force || SmsSubIdBox.FocusState == FocusState.Unfocused)
        {
            SmsSubIdBox.Text = _controller.SmsComposeSubId;
        }
        if (force || SmsBodyBox.FocusState == FocusState.Unfocused)
        {
            SmsBodyBox.Text = _controller.SmsComposeBody;
        }
        _syncingInputs = false;
    }

    private void Render()
    {
        GuiSnapshot? snap = _controller.Snapshot;
        if (_controller.ConnectionKind != DaemonConnectionKind.Running || snap is null)
        {
            WorkspaceContainer.Visibility = Visibility.Collapsed;
            EmptyGuardCard.Title = "Daemon Not Running";
            EmptyGuardCard.Description = "Start the daemon to mirror phone notifications and synchronize SMS conversations.";
            EmptyGuardCard.ActionText = "Start Daemon";
            EmptyGuardCard.Visibility = Visibility.Visible;
            return;
        }

        PairedDevice? device = _controller.ConnectedActiveDevice;
        if (device is null)
        {
            WorkspaceContainer.Visibility = Visibility.Collapsed;
            EmptyGuardCard.Title = "No Connected Peer Selected";
            EmptyGuardCard.Description = "Connect a paired phone in Devices & Pairing to view mirrored notifications and SMS threads.";
            EmptyGuardCard.ActionText = string.Empty;
            EmptyGuardCard.Visibility = Visibility.Visible;
            return;
        }

        EmptyGuardCard.Visibility = Visibility.Collapsed;
        WorkspaceContainer.Visibility = Visibility.Visible;
        SyncTextBoxesFromState(force: false);

        DeviceTelemetry? tel = snap.TelemetryFor(device.DeviceId);
        List<NotificationTelemetry> notifs = tel?.Notifications ?? [];
        List<SmsConversationSummary> convs = tel?.Sms.Conversations ?? [];
        List<SmsMessageItem> messages = tel?.Sms.Messages ?? [];

        bool isNotifsTab = _controller.ActiveMessagingTab == MessagingTab.Notifications;
        NotificationsTabButton.Content = $"Mirrored Notifications ({notifs.Count})";
        NotificationsTabButton.IsChecked = isNotifsTab;
        SmsTabButton.Content = $"SMS & Messaging ({convs.Count})";
        SmsTabButton.IsChecked = !isNotifsTab;
        HeaderSyncButton.Content = isNotifsTab ? "Refresh Active Notifications" : "Sync SMS Threads";

        NotificationsTabContainer.Visibility = isNotifsTab ? Visibility.Visible : Visibility.Collapsed;
        SmsTabContainer.Visibility = !isNotifsTab ? Visibility.Visible : Visibility.Collapsed;

        if (isNotifsTab)
        {
            RenderNotifications(device.DeviceId, notifs);
        }
        else
        {
            UpdateSmsComposerButtons();
            RenderSmsThreads(device.DeviceId, convs);
            RenderSmsTimeline(device.DeviceId, convs, messages);
        }
    }

    private void RenderNotifications(string deviceId, List<NotificationTelemetry> notifs)
    {
        ClearNotifSearchButton.Visibility = string.IsNullOrEmpty(_controller.NotifSearch)
            ? Visibility.Collapsed
            : Visibility.Visible;

        string needle = _controller.NotifSearch.Trim();
        List<NotificationTelemetry> filtered = notifs
            .Where(n => string.IsNullOrEmpty(needle)
                || n.AppName.Contains(needle, StringComparison.OrdinalIgnoreCase)
                || n.Title.Contains(needle, StringComparison.OrdinalIgnoreCase)
                || n.Text.Contains(needle, StringComparison.OrdinalIgnoreCase))
            .ToList();

        if (filtered.Count == 0)
        {
            NoNotificationsEmptyCard.Title = notifs.Count == 0
                ? "No Active Mirrored Notifications"
                : "No Matching Notifications";
            NoNotificationsEmptyCard.Visibility = Visibility.Visible;
            NotificationsListPanel.Children.Clear();
            _notifsGate.Reset();
            return;
        }

        NoNotificationsEmptyCard.Visibility = Visibility.Collapsed;
        string key = $"{deviceId}||" + string.Join("|", filtered.Select(
            n => $"{n.Id}:{n.AppName}:{n.Title}:{n.Text}:{n.Dismissable}:{n.ReplyId}:{n.Silent}:{string.Join(",", n.Actions)}"));

        if (!_notifsGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        NotificationsListPanel.Children.Clear();
        foreach (NotificationTelemetry notif in filtered)
        {
            string notifId = notif.Id;
            var stack = new StackPanel { Spacing = 10 };

            TextBlock titleText = FluentCardBuilder.TitleText(
                string.IsNullOrWhiteSpace(notif.Title) ? notif.AppName : notif.Title,
                wrap: true);
            titleText.VerticalAlignment = VerticalAlignment.Center;

            var rightBadges = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 8,
                VerticalAlignment = VerticalAlignment.Center,
            };
            if (!string.IsNullOrWhiteSpace(notif.AppName))
            {
                rightBadges.Children.Add(new StatusPill { Text = notif.AppName, Tone = StatusTone.Info, ShowDot = false });
            }
            if (notif.Silent)
            {
                rightBadges.Children.Add(new StatusPill { Text = "Silent", Tone = StatusTone.Neutral, ShowDot = false });
            }
            if (notif.Dismissable)
            {
                var dismissBtn = new Button { Content = "Dismiss", Padding = new Thickness(10, 4, 10, 4) };
                dismissBtn.Click += (_, _) => _ = _controller.ExecutePluginActionAsync(
                    deviceId,
                    PluginActions.NotificationDismiss(notifId),
                    "Dismissed notification on peer.");
                rightBadges.Children.Add(dismissBtn);
            }

            stack.Children.Add(FluentCardBuilder.HeaderRow(titleText, rightBadges));

            if (!string.IsNullOrWhiteSpace(notif.Text))
            {
                stack.Children.Add(new TextBlock
                {
                    Text = notif.Text,
                    TextWrapping = TextWrapping.Wrap,
                    IsTextSelectionEnabled = true,
                });
            }

            if (notif.Actions.Count > 0)
            {
                var actPanel = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
                foreach (string actionLabel in notif.Actions)
                {
                    string capturedAction = actionLabel;
                    var actBtn = new Button { Content = capturedAction };
                    actBtn.Click += (_, _) => _ = _controller.ExecutePluginActionAsync(
                        deviceId,
                        PluginActions.NotificationAction(notifId, capturedAction),
                        $"Triggered '{capturedAction}' on peer.");
                    actPanel.Children.Add(actBtn);
                }
                stack.Children.Add(actPanel);
            }

            if (!string.IsNullOrWhiteSpace(notif.ReplyId))
            {
                string replyId = notif.ReplyId;
                _controller.ReplyDrafts.TryGetValue(notifId, out string? existingDraft);

                var replyBox = new TextBox
                {
                    PlaceholderText = "Write an inline reply...",
                    Text = existingDraft ?? string.Empty,
                };
                Button sendReplyBtn = FluentCardBuilder.AccentButton("Send Reply");
                sendReplyBtn.IsEnabled = !string.IsNullOrWhiteSpace(replyBox.Text);

                void SubmitReply()
                {
                    string msg = (replyBox.Text ?? string.Empty).Trim();
                    if (string.IsNullOrEmpty(msg))
                    {
                        return;
                    }
                    _controller.ReplyDrafts.Remove(notifId);
                    replyBox.Text = string.Empty;
                    _ = _controller.ExecutePluginActionAsync(
                        deviceId,
                        PluginActions.NotificationReply(replyId, msg),
                        "Sent inline reply.");
                }

                replyBox.TextChanged += (_, _) =>
                {
                    string val = replyBox.Text ?? string.Empty;
                    _controller.ReplyDrafts[notifId] = val;
                    sendReplyBtn.IsEnabled = !string.IsNullOrWhiteSpace(val);
                };
                replyBox.KeyDown += (_, ke) =>
                {
                    if (ke.Key == VirtualKey.Enter)
                    {
                        ke.Handled = true;
                        SubmitReply();
                    }
                };
                sendReplyBtn.Click += (_, _) => SubmitReply();

                stack.Children.Add(FluentCardBuilder.HeaderRow(replyBox, sendReplyBtn, columnSpacing: 8));
            }

            NotificationsListPanel.Children.Add(FluentCardBuilder.Card(stack));
        }
    }

    private void UpdateSmsComposerButtons()
    {
        bool ready = AppController.TryParseSmsCompose(
            _controller.SmsComposeAddresses,
            _controller.SmsComposeSubId,
            _controller.SmsComposeBody,
            out _,
            out _,
            out _,
            out string? subIdError);

        if (!string.IsNullOrEmpty(subIdError))
        {
            SmsSubIdErrorText.Text = subIdError;
            SmsSubIdErrorText.Visibility = Visibility.Visible;
        }
        else
        {
            SmsSubIdErrorText.Visibility = Visibility.Collapsed;
        }
        SendSmsButton.IsEnabled = ready;
    }

    private void RenderSmsThreads(string deviceId, List<SmsConversationSummary> convs)
    {
        string needle = _controller.SmsSearch.Trim();
        List<SmsConversationSummary> filtered = convs
            .Where(c => string.IsNullOrEmpty(needle)
                || c.Addresses.Any(a => a.Contains(needle, StringComparison.OrdinalIgnoreCase))
                || (c.Snippet is not null && c.Snippet.Contains(needle, StringComparison.OrdinalIgnoreCase)))
            .ToList();

        if (filtered.Count == 0)
        {
            NoThreadsText.Visibility = Visibility.Visible;
            ThreadsListPanel.Children.Clear();
            _threadsGate.Reset();
            return;
        }

        NoThreadsText.Visibility = Visibility.Collapsed;
        string key = $"{deviceId}#sel={_controller.SelectedSmsThreadId}||"
            + string.Join("|", filtered.Select(c => $"{c.ThreadId}:{string.Join(",", c.Addresses)}:{c.Snippet}:{c.Unread}:{c.TimestampMs}"));

        if (!_threadsGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        ThreadsListPanel.Children.Clear();
        var accent = SemanticPalette.Resolve(StatusTone.Accent, ActualTheme);

        foreach (SmsConversationSummary conv in filtered)
        {
            long threadId = conv.ThreadId;
            bool selected = _controller.SelectedSmsThreadId == threadId;
            string title = conv.Addresses.Count > 0
                ? string.Join(", ", conv.Addresses)
                : $"Thread #{threadId}";

            var rowBtn = new Button
            {
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Stretch,
                Padding = new Thickness(12, 10, 12, 10),
            };
            if (selected)
            {
                rowBtn.Background = new SolidColorBrush(accent.Background);
                rowBtn.BorderBrush = new SolidColorBrush(accent.Border);
            }

            var titleText = new TextBlock
            {
                Text = title,
                FontWeight = Microsoft.UI.Text.FontWeights.SemiBold,
                TextTrimming = TextTrimming.CharacterEllipsis,
            };

            FrameworkElement? trailing = null;
            if (conv.Unread is long unread and > 0)
            {
                trailing = new StatusPill { Text = $"{unread} new", Tone = StatusTone.Accent, ShowDot = false };
            }
            else if (conv.TimestampMs.HasValue)
            {
                trailing = FluentCardBuilder.CaptionText(FormattingHelpers.FormatTimestampMs(conv.TimestampMs));
            }

            var rowStack = new StackPanel { Spacing = 4 };
            rowStack.Children.Add(FluentCardBuilder.HeaderRow(titleText, trailing, columnSpacing: 8));

            if (!string.IsNullOrWhiteSpace(conv.Snippet))
            {
                TextBlock snippet = FluentCardBuilder.CaptionText(conv.Snippet);
                snippet.MaxLines = 2;
                snippet.TextTrimming = TextTrimming.CharacterEllipsis;
                rowStack.Children.Add(snippet);
            }

            rowBtn.Content = rowStack;
            rowBtn.Click += (_, _) =>
            {
                _controller.SelectedSmsThreadId = threadId;
                if (conv.Addresses.Count > 0)
                {
                    string joined = string.Join(", ", conv.Addresses);
                    _controller.SmsComposeAddresses = joined;
                    _syncingInputs = true;
                    SmsRecipientsBox.Text = joined;
                    _syncingInputs = false;
                }
                _controller.NotifyViewMutated();
                _ = _controller.ExecutePluginActionAsync(
                    deviceId,
                    PluginActions.SmsRequestConversation(threadId, null, 50));
            };

            ThreadsListPanel.Children.Add(rowBtn);
        }
    }

    private void RenderSmsTimeline(
        string deviceId,
        List<SmsConversationSummary> convs,
        List<SmsMessageItem> allMessages)
    {
        if (_controller.SelectedSmsThreadId is not long threadId)
        {
            TimelineHeaderText.Text = "Message Timeline";
            TimelineSubText.Text = "Select a conversation on the left to read messages and download MMS attachments.";
            LoadThreadMessagesButton.Visibility = Visibility.Collapsed;
            TimelineMessagesPanel.Children.Clear();
            _timelineGate.Reset();
            return;
        }

        LoadThreadMessagesButton.Visibility = Visibility.Visible;
        SmsConversationSummary? conv = convs.FirstOrDefault(c => c.ThreadId == threadId);
        TimelineHeaderText.Text = conv is { Addresses.Count: > 0 }
            ? string.Join(", ", conv.Addresses)
            : $"Thread #{threadId}";

        List<SmsMessageItem> threadMsgs = allMessages
            .Where(m => m.ThreadId == threadId)
            .OrderBy(m => m.DateMs ?? 0)
            .ToList();

        TimelineSubText.Text = threadMsgs.Count > 0
            ? $"{threadMsgs.Count} cached message(s) in thread #{threadId}"
            : $"Loading messages for thread #{threadId}... Click 'Load Latest 50' to query peer.";

        string key = $"{deviceId}#{threadId}||" + string.Join("|", threadMsgs.Select(
            m => $"{m.Id}:{m.Sent}:{m.DateMs}:{m.Body}:{m.Attachments.Count}"));

        if (!_timelineGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        TimelineMessagesPanel.Children.Clear();
        var sentColors = SemanticPalette.Resolve(StatusTone.Accent, ActualTheme);

        foreach (SmsMessageItem msg in threadMsgs)
        {
            var bubble = new Border
            {
                CornerRadius = new CornerRadius(10),
                Padding = new Thickness(14, 10, 14, 10),
                BorderThickness = new Thickness(1),
                MaxWidth = 520,
                HorizontalAlignment = msg.Sent ? HorizontalAlignment.Right : HorizontalAlignment.Left,
                Background = msg.Sent
                    ? new SolidColorBrush(sentColors.Background)
                    : SemanticPalette.LayerFillBrush(ActualTheme),
                BorderBrush = msg.Sent
                    ? new SolidColorBrush(sentColors.Border)
                    : SemanticPalette.CardStrokeBrush(ActualTheme),
            };

            var bStack = new StackPanel { Spacing = 6 };
            string who = msg.Sent ? "You (Phone)" : (msg.Address ?? "Received");
            string when = FormattingHelpers.FormatTimestampMs(msg.DateMs);
            bStack.Children.Add(FluentCardBuilder.CaptionText(
                string.IsNullOrEmpty(when) ? who : $"{who}  •  {when}"));

            if (!string.IsNullOrEmpty(msg.Body))
            {
                bStack.Children.Add(new TextBlock
                {
                    Text = msg.Body,
                    TextWrapping = TextWrapping.Wrap,
                    IsTextSelectionEnabled = true,
                });
            }

            if (msg.Attachments.Count > 0)
            {
                var attPanel = new StackPanel { Spacing = 4 };
                foreach (SmsAttachmentTelemetry att in msg.Attachments)
                {
                    long partId = att.PartId;
                    string uid = att.UniqueIdentifier;
                    string mime = string.IsNullOrWhiteSpace(att.MimeType) ? "attachment" : att.MimeType;
                    var dlBtn = new Button
                    {
                        Content = $"Download {uid} ({mime})",
                        FontSize = 11.5,
                    };
                    dlBtn.Click += (_, _) => _ = _controller.ExecutePluginActionAsync(
                        deviceId,
                        PluginActions.SmsRequestAttachment(partId, uid),
                        $"Requested attachment '{uid}' to Incoming folder.");
                    attPanel.Children.Add(dlBtn);
                }
                bStack.Children.Add(attPanel);
            }

            bubble.Child = bStack;
            TimelineMessagesPanel.Children.Add(bubble);
        }
    }

    private void OnStartDaemonClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.StartDaemonAsync();

    private void OnNotificationsTabClicked(object sender, RoutedEventArgs e)
    {
        _controller.ActiveMessagingTab = MessagingTab.Notifications;
        Render();
    }

    private void OnSmsTabClicked(object sender, RoutedEventArgs e)
    {
        _controller.ActiveMessagingTab = MessagingTab.Sms;
        Render();
    }

    private void OnHeaderSyncClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is not { } dev)
        {
            return;
        }
        if (_controller.ActiveMessagingTab == MessagingTab.Notifications)
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.NotificationRequestActive(),
                "Requested active notifications from peer.");
        }
        else
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.SmsRequestConversations(),
                "Requested SMS conversation list from peer.");
        }
    }

    private void OnNotifSearchChanged(object sender, TextChangedEventArgs e)
    {
        if (_syncingInputs)
        {
            return;
        }
        _controller.NotifSearch = NotifSearchBox.Text ?? string.Empty;
        Render();
    }

    private void OnClearNotifSearchClicked(object sender, RoutedEventArgs e)
    {
        NotifSearchBox.Text = string.Empty;
    }

    private void OnSmsComposeChanged(object sender, TextChangedEventArgs e)
    {
        if (_syncingInputs)
        {
            return;
        }
        _controller.SmsComposeAddresses = SmsRecipientsBox.Text ?? string.Empty;
        _controller.SmsComposeSubId = SmsSubIdBox.Text ?? string.Empty;
        _controller.SmsComposeBody = SmsBodyBox.Text ?? string.Empty;
        UpdateSmsComposerButtons();
    }

    private void OnSendSmsClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is not { } dev)
        {
            return;
        }
        if (!AppController.TryParseSmsCompose(
            _controller.SmsComposeAddresses,
            _controller.SmsComposeSubId,
            _controller.SmsComposeBody,
            out List<string> addrs,
            out long? subId,
            out string body,
            out _))
        {
            return;
        }

        _controller.SmsComposeBody = string.Empty;
        _syncingInputs = true;
        SmsBodyBox.Text = string.Empty;
        _syncingInputs = false;
        UpdateSmsComposerButtons();

        _ = _controller.ExecutePluginActionAsync(
            dev.DeviceId,
            PluginActions.SmsSend(addrs, body, subId),
            $"Queued SMS to {string.Join(", ", addrs)}.");
    }

    private void OnSyncSmsThreadsClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev)
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.SmsRequestConversations(),
                "Requested SMS conversation list.");
        }
    }

    private void OnSmsSearchChanged(object sender, TextChangedEventArgs e)
    {
        if (_syncingInputs)
        {
            return;
        }
        _controller.SmsSearch = SmsSearchBox.Text ?? string.Empty;
        Render();
    }

    private void OnLoadThreadMessagesClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev
            && _controller.SelectedSmsThreadId is long threadId)
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.SmsRequestConversation(threadId, null, 50));
        }
    }

    private void OnOpenIncomingClicked(object sender, RoutedEventArgs e)
    {
        string? dir = _controller.Snapshot?.Status.IncomingDir;
        if (!WindowInterop.OpenFolderInExplorer(dir))
        {
            _controller.PushWarningToast("Cannot Open Folder", "Incoming downloads folder does not exist yet.");
        }
    }
}
