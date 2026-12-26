using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Navigation;
using Windows.System;
using Windows.UI.Core;

namespace Handfast.WinUI.Views;

public sealed partial class MessagingPage : Page
{
    private readonly AppController _controller = App.Controller;
    private readonly RevisionGate _notifsGate = new();
    private readonly RevisionGate _threadsGate = new();
    private readonly RevisionGate _timelineGate = new();
    private bool _syncingInputs;
    private bool _stackedSmsSplit;
    private string _activeThreadsDeviceId = string.Empty;
    private IReadOnlyList<ContactSummary>? _cachedContactsSource;
    private int _cachedContactsCount = -1;
    private FormattingHelpers.ContactLookupIndex _contactIndex = new(null);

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

        // Sub-tab bar reflow below 600px
        if (width < 600)
        {
            Grid.SetRow(SubTabButtonsPanel, 0);
            Grid.SetColumn(SubTabButtonsPanel, 0);
            Grid.SetColumnSpan(SubTabButtonsPanel, 2);

            Grid.SetRow(HeaderSyncButton, 1);
            Grid.SetColumn(HeaderSyncButton, 0);
            Grid.SetColumnSpan(HeaderSyncButton, 2);
            HeaderSyncButton.HorizontalAlignment = HorizontalAlignment.Left;
        }
        else
        {
            Grid.SetRow(SubTabButtonsPanel, 0);
            Grid.SetColumn(SubTabButtonsPanel, 0);
            Grid.SetColumnSpan(SubTabButtonsPanel, 1);

            Grid.SetRow(HeaderSyncButton, 0);
            Grid.SetColumn(HeaderSyncButton, 1);
            Grid.SetColumnSpan(HeaderSyncButton, 1);
            HeaderSyncButton.HorizontalAlignment = HorizontalAlignment.Right;
        }

        // Compose Recipients + SIM Slot reflow below 520px
        if (width < 520)
        {
            Grid.SetRow(SmsRecipientsBox, 0);
            Grid.SetColumn(SmsRecipientsBox, 0);
            Grid.SetColumnSpan(SmsRecipientsBox, 2);

            Grid.SetRow(SmsSubIdBox, 1);
            Grid.SetColumn(SmsSubIdBox, 0);
            Grid.SetColumnSpan(SmsSubIdBox, 2);
        }
        else
        {
            Grid.SetRow(SmsRecipientsBox, 0);
            Grid.SetColumn(SmsRecipientsBox, 0);
            Grid.SetColumnSpan(SmsRecipientsBox, 1);

            Grid.SetRow(SmsSubIdBox, 0);
            Grid.SetColumn(SmsSubIdBox, 1);
            Grid.SetColumnSpan(SmsSubIdBox, 1);
        }

        // Two-pane SMS Conversations + Timeline reflow below 760px
        bool stackSplit = width < 760;
        if (stackSplit != _stackedSmsSplit || SmsSplitGrid.ColumnDefinitions.Count == 0)
        {
            _stackedSmsSplit = stackSplit;
            if (stackSplit)
            {
                ThreadsColDef.Width = new GridLength(1, GridUnitType.Star);
                TimelineColDef.Width = new GridLength(0);
                SmsSplitGrid.ColumnSpacing = 0;

                Grid.SetRow(ThreadsPaneCard, 0);
                Grid.SetColumn(ThreadsPaneCard, 0);
                Grid.SetRow(TimelinePaneCard, 1);
                Grid.SetColumn(TimelinePaneCard, 0);
            }
            else
            {
                ThreadsColDef.Width = new GridLength(280);
                TimelineColDef.Width = new GridLength(1, GridUnitType.Star);
                SmsSplitGrid.ColumnSpacing = 16;

                Grid.SetRow(ThreadsPaneCard, 0);
                Grid.SetColumn(ThreadsPaneCard, 0);
                Grid.SetRow(TimelinePaneCard, 0);
                Grid.SetColumn(TimelinePaneCard, 1);
            }
        }

        // Timeline header buttons reflow
        if (width < 880)
        {
            Grid.SetRow(TimelineTitleStack, 0);
            Grid.SetColumn(TimelineTitleStack, 0);
            Grid.SetColumnSpan(TimelineTitleStack, 2);

            Grid.SetRow(TimelineButtonsStack, 1);
            Grid.SetColumn(TimelineButtonsStack, 0);
            Grid.SetColumnSpan(TimelineButtonsStack, 2);
        }
        else
        {
            Grid.SetRow(TimelineTitleStack, 0);
            Grid.SetColumn(TimelineTitleStack, 0);
            Grid.SetColumnSpan(TimelineTitleStack, 1);

            Grid.SetRow(TimelineButtonsStack, 0);
            Grid.SetColumn(TimelineButtonsStack, 1);
            Grid.SetColumnSpan(TimelineButtonsStack, 1);
        }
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
            EmptyGuardCard.Description = "Start the daemon to mirror phone notifications and read or send SMS conversations.";
            EmptyGuardCard.ActionText = "Start Daemon";
            EmptyGuardCard.Visibility = Visibility.Visible;
            return;
        }

        PairedDevice? device = _controller.ConnectedActiveDevice;
        if (device is null)
        {
            WorkspaceContainer.Visibility = Visibility.Collapsed;
            EmptyGuardCard.Title = "No Connected Device Selected";
            EmptyGuardCard.Description = "Connect a paired phone in Devices & Pairing to view notifications and SMS conversations.";
            EmptyGuardCard.ActionText = string.Empty;
            EmptyGuardCard.Visibility = Visibility.Visible;
            return;
        }

        EmptyGuardCard.Visibility = Visibility.Collapsed;
        WorkspaceContainer.Visibility = Visibility.Visible;
        SyncTextBoxesFromState(force: false);

        bool advanced = _controller.AdvancedMode;
        DeviceTelemetry? tel = snap.TelemetryFor(device.DeviceId);
        List<NotificationTelemetry> notifs = tel?.Notifications ?? [];
        List<SmsConversationSummary> convs = tel?.Sms.Conversations ?? [];
        List<SmsMessageItem> messages = tel?.Sms.Messages ?? [];
        List<ContactSummary> contacts = tel?.Contacts.Contacts ?? [];

        bool isNotifsTab = _controller.ActiveMessagingTab == MessagingTab.Notifications;
        NotificationsTabButton.Content = $"Notifications ({notifs.Count})";
        NotificationsTabButton.IsChecked = isNotifsTab;
        SmsTabButton.Content = $"SMS & MMS ({convs.Count})";
        SmsTabButton.IsChecked = !isNotifsTab;
        HeaderSyncButton.Content = isNotifsTab ? "Sync Notifications" : "Sync SMS Threads";

        SmsComposeSubtitleText.Text = advanced
            ? "Dispatches protocol v2 kdeconnect.sms.request through your connected phone (Ctrl+Enter to send)"
            : "Send an SMS or group MMS through your connected phone (Ctrl+Enter to send)";

        NotificationsTabContainer.Visibility = isNotifsTab ? Visibility.Visible : Visibility.Collapsed;
        SmsTabContainer.Visibility = !isNotifsTab ? Visibility.Visible : Visibility.Collapsed;

        if (isNotifsTab)
        {
            RenderNotifications(device.DeviceId, notifs, advanced);
        }
        else
        {
            UpdateSmsComposerButtons();
            RenderSmsThreads(device.DeviceId, convs, contacts);
            RenderSmsTimeline(device.DeviceId, convs, messages, contacts, advanced);
        }
    }

    private void RenderNotifications(string deviceId, List<NotificationTelemetry> notifs, bool advanced)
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
                ? "No Active Notifications"
                : "No Matching Notifications";
            NoNotificationsEmptyCard.Visibility = Visibility.Visible;
            NotificationsListPanel.Children.Clear();
            _notifsGate.Reset();
            return;
        }

        NoNotificationsEmptyCard.Visibility = Visibility.Collapsed;
        string key = $"{deviceId}#adv={advanced}||" + string.Join("|", filtered.Select(
            n => $"{n.Id}:{n.AppName}:{n.Title}:{n.Text}:{n.Dismissable}:{n.ReplyId}:{n.Silent}:{string.Join(",", n.Actions)}"));

        if (!_notifsGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        NotificationsListPanel.Children.Clear();
        foreach (NotificationTelemetry notif in filtered)
        {
            string notifId = notif.Id;
            var stack = new StackPanel { Spacing = 8 };

            var titleStack = new StackPanel { Spacing = 2 };
            var appParts = new List<string>();
            if (!string.IsNullOrWhiteSpace(notif.AppName))
            {
                appParts.Add(notif.AppName);
            }
            if (notif.Silent)
            {
                appParts.Add("Silent");
            }
            if (advanced && !string.IsNullOrWhiteSpace(notif.Id))
            {
                appParts.Add($"id={notif.Id}");
            }
            if (appParts.Count > 0)
            {
                titleStack.Children.Add(FluentCardBuilder.CaptionText(string.Join(" · ", appParts)));
            }
            titleStack.Children.Add(FluentCardBuilder.TitleText(
                string.IsNullOrWhiteSpace(notif.Title) ? notif.AppName : notif.Title,
                wrap: true));

            FrameworkElement? dismissControl = null;
            if (notif.Dismissable)
            {
                var dismissBtn = new Button
                {
                    Content = "Dismiss",
                    Padding = new Thickness(10, 4, 10, 4),
                    VerticalAlignment = VerticalAlignment.Top,
                };
                AutomationProperties.SetName(dismissBtn, $"Dismiss notification from {notif.AppName}");
                dismissBtn.Click += (_, _) => _ = _controller.ExecutePluginActionAsync(
                    deviceId,
                    PluginActions.NotificationDismiss(notifId),
                    "Dismissed notification on phone.");
                dismissControl = dismissBtn;
            }

            stack.Children.Add(FluentCardBuilder.HeaderRow(titleStack, dismissControl));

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
                var actionButtons = new List<FrameworkElement>(notif.Actions.Count);
                foreach (string actionLabel in notif.Actions)
                {
                    string capturedAction = actionLabel;
                    var actBtn = new Button { Content = capturedAction };
                    actBtn.Click += (_, _) => _ = _controller.ExecutePluginActionAsync(
                        deviceId,
                        PluginActions.NotificationAction(notifId, capturedAction),
                        $"Triggered '{capturedAction}' on phone.");
                    actionButtons.Add(actBtn);
                }
                stack.Children.Add(FluentCardBuilder.BuildWrappedStrip(actionButtons, itemsPerRow: 4, itemSpacing: 8));
            }

            if (!string.IsNullOrWhiteSpace(notif.ReplyId))
            {
                string replyId = notif.ReplyId;
                _controller.ReplyDrafts.TryGetValue(notifId, out string? existingDraft);

                var replyBox = new TextBox
                {
                    PlaceholderText = "Write an inline reply... (Enter to send)",
                    Text = existingDraft ?? string.Empty,
                };
                AutomationProperties.SetName(replyBox, $"Inline reply to {notif.AppName} notification");
                Button sendReplyBtn = FluentCardBuilder.AccentButton("Reply");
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

    private FormattingHelpers.ContactLookupIndex GetContactIndex(List<ContactSummary> contacts)
    {
        if (!ReferenceEquals(_cachedContactsSource, contacts) || _cachedContactsCount != contacts.Count)
        {
            _cachedContactsSource = contacts;
            _cachedContactsCount = contacts.Count;
            _contactIndex = new FormattingHelpers.ContactLookupIndex(contacts);
        }
        return _contactIndex;
    }

    private void RenderSmsThreads(
        string deviceId,
        List<SmsConversationSummary> convs,
        List<ContactSummary> contacts)
    {
        _activeThreadsDeviceId = deviceId;
        FormattingHelpers.ContactLookupIndex contactIndex = GetContactIndex(contacts);

        string needle = _controller.SmsSearch.Trim();
        List<SmsConversationSummary> filtered = convs
            .Where(c =>
            {
                if (string.IsNullOrEmpty(needle))
                {
                    return true;
                }
                if (c.Addresses.Any(a => a.Contains(needle, StringComparison.OrdinalIgnoreCase))
                    || (c.Snippet is not null && c.Snippet.Contains(needle, StringComparison.OrdinalIgnoreCase)))
                {
                    return true;
                }
                string resolved = contactIndex.ResolveConversationTitle(c.Addresses, c.ThreadId);
                return resolved.Contains(needle, StringComparison.OrdinalIgnoreCase);
            })
            .ToList();

        if (filtered.Count == 0)
        {
            NoThreadsText.Visibility = Visibility.Visible;
            ThreadsListView.Visibility = Visibility.Collapsed;
            ThreadsListView.ItemsSource = null;
            _threadsGate.Reset();
            return;
        }

        NoThreadsText.Visibility = Visibility.Collapsed;
        ThreadsListView.Visibility = Visibility.Visible;

        string key = $"{deviceId}#sel={_controller.SelectedSmsThreadId}#c={contacts.Count}||"
            + string.Join("|", filtered.Select(c =>
                $"{c.ThreadId}:{contactIndex.ResolveConversationTitle(c.Addresses, c.ThreadId)}:{c.Snippet}:{c.Unread}:{c.TimestampMs}"));

        if (!_threadsGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        ThreadsListView.ItemsSource = filtered;
    }

    private void OnThreadContainerContentChanging(ListViewBase sender, ContainerContentChangingEventArgs args)
    {
        if (args.InRecycleQueue)
        {
            args.ItemContainer.Content = null;
            return;
        }

        if (args.Item is not SmsConversationSummary conv)
        {
            return;
        }

        args.ItemContainer.HorizontalContentAlignment = HorizontalAlignment.Stretch;
        args.ItemContainer.Padding = new Thickness(0, 3, 0, 3);

        string deviceId = _activeThreadsDeviceId;
        long threadId = conv.ThreadId;
        bool selected = _controller.SelectedSmsThreadId == threadId;
        string title = _contactIndex.ResolveConversationTitle(conv.Addresses, threadId);
        var accent = SemanticPalette.Resolve(StatusTone.Accent, ActualTheme);

        var rowBtn = new Button
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch,
            Padding = new Thickness(12, 10, 12, 10),
        };
        AutomationProperties.SetName(rowBtn, $"Open SMS conversation with {title}");
        if (selected)
        {
            rowBtn.Background = SemanticPalette.Brush(accent.Background);
            rowBtn.BorderBrush = SemanticPalette.Brush(accent.Border);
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
            trailing = new StatusPill { Text = $"{unread} new", Tone = StatusTone.Accent, ShowDot = true };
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
            _threadsGate.Reset();
            _controller.NotifyViewMutated();
            _ = _controller.ExecutePluginActionAsync(
                deviceId,
                PluginActions.SmsRequestConversation(threadId, null, 50));
        };

        args.ItemContainer.Content = rowBtn;
        args.Handled = true;
    }

    private void RenderSmsTimeline(
        string deviceId,
        List<SmsConversationSummary> convs,
        List<SmsMessageItem> allMessages,
        List<ContactSummary> contacts,
        bool advanced)
    {
        if (_controller.SelectedSmsThreadId is not long threadId)
        {
            TimelineHeaderText.Text = "Messages";
            TimelineSubText.Text = "Select a conversation to read messages and download MMS attachments.";
            LoadThreadMessagesButton.Visibility = Visibility.Collapsed;
            TimelineMessagesPanel.Children.Clear();
            _timelineGate.Reset();
            return;
        }

        LoadThreadMessagesButton.Visibility = Visibility.Visible;
        FormattingHelpers.ContactLookupIndex contactIndex = GetContactIndex(contacts);
        SmsConversationSummary? conv = convs.FirstOrDefault(c => c.ThreadId == threadId);
        IReadOnlyList<string> convAddrs = conv?.Addresses ?? [];
        string resolvedHeader = contactIndex.ResolveConversationTitle(convAddrs, threadId);
        TimelineHeaderText.Text = resolvedHeader;

        List<SmsMessageItem> threadMsgs = allMessages
            .Where(m => m.ThreadId == threadId)
            .OrderBy(m => m.DateMs ?? 0)
            .ToList();

        string rawJoined = convAddrs.Count > 0 ? string.Join(", ", convAddrs) : string.Empty;
        string addrNote = (!string.IsNullOrEmpty(rawJoined) && !string.Equals(rawJoined, resolvedHeader, StringComparison.Ordinal))
            ? $"{rawJoined} · "
            : string.Empty;
        string threadTag = advanced ? $" (thread #{threadId})" : string.Empty;
        TimelineSubText.Text = threadMsgs.Count > 0
            ? $"{addrNote}{threadMsgs.Count} message(s){threadTag}"
            : $"{addrNote}No messages cached{threadTag}. Click 'Load Latest 50' to query phone.";

        string key = $"{deviceId}#{threadId}#adv={advanced}#c={contacts.Count}||" + string.Join("|", threadMsgs.Select(
            m => $"{m.Id}:{m.Sent}:{m.DateMs}:{m.Address}:{m.Body}:{m.Attachments.Count}"));

        if (!_timelineGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        TimelineMessagesPanel.Children.Clear();
        var sentColors = SemanticPalette.Resolve(StatusTone.Accent, ActualTheme);
        SolidColorBrush sentBg = SemanticPalette.Brush(sentColors.Background);
        SolidColorBrush sentBorder = SemanticPalette.Brush(sentColors.Border);
        SolidColorBrush recvBg = SemanticPalette.LayerFillBrush(ActualTheme);
        SolidColorBrush recvBorder = SemanticPalette.CardStrokeBrush(ActualTheme);

        foreach (SmsMessageItem msg in threadMsgs)
        {
            var bubble = new Border
            {
                CornerRadius = new CornerRadius(10),
                Padding = new Thickness(14, 10, 14, 10),
                BorderThickness = new Thickness(1),
                MaxWidth = 520,
                HorizontalAlignment = msg.Sent ? HorizontalAlignment.Right : HorizontalAlignment.Left,
                Background = msg.Sent ? sentBg : recvBg,
                BorderBrush = msg.Sent ? sentBorder : recvBorder,
            };

            var bStack = new StackPanel { Spacing = 6 };
            string who = msg.Sent
                ? "You"
                : (!string.IsNullOrWhiteSpace(msg.Address)
                    ? contactIndex.ResolveDisplayName(msg.Address)
                    : "Received");
            string when = FormattingHelpers.FormatTimestampMs(msg.DateMs);
            bStack.Children.Add(FluentCardBuilder.CaptionText(
                string.IsNullOrEmpty(when) ? who : $"{who} · {when}"));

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
                "Requested active notifications from phone.");
        }
        else
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.SmsRequestConversations(),
                "Requested SMS conversation list from phone.");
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

    private void OnSmsBodyPreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key != VirtualKey.Enter)
        {
            return;
        }

        bool ctrl = InputKeyboardSource.GetKeyStateForCurrentThread(VirtualKey.Control)
            .HasFlag(CoreVirtualKeyStates.Down);
        if (ctrl)
        {
            e.Handled = true;
            SendSmsNow();
        }
    }

    private void OnSendSmsClicked(object sender, RoutedEventArgs e) => SendSmsNow();

    private void SendSmsNow()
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
            _controller.PushWarningToast("Folder Not Ready", "Downloads folder hasn't been created yet.");
        }
    }
}
