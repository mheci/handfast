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
using Windows.ApplicationModel.DataTransfer;
using Windows.Storage;
using Windows.Storage.Pickers;
using Windows.System;
using Windows.UI.Core;

namespace Handfast.WinUI.Views;

public sealed partial class SharePage : Page
{
    private readonly AppController _controller = App.Controller;
    private readonly RevisionGate _transfersGate = new();
    private readonly RevisionGate _historyGate = new();
    private bool _syncingInputs;
    private bool _pickerOpen;
    private int _columnCount = 2;

    public SharePage()
    {
        InitializeComponent();
        ActualThemeChanged += (_, _) => Render();
    }

    protected override void OnNavigatedTo(NavigationEventArgs e)
    {
        base.OnNavigatedTo(e);
        _syncingInputs = true;
        TextPayloadBox.Text = _controller.ShareTextDraft;
        UrlPayloadBox.Text = _controller.ShareUrlDraft;
        _syncingInputs = false;

        _controller.StateChanged += Render;
        _controller.OpenShareFilePickerRequested += OnExternalFilePickerRequested;
        ApplyResponsiveLayout(PageScroller.ActualWidth > 0 ? PageScroller.ActualWidth : 900);
        Render();
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e)
    {
        _controller.StateChanged -= Render;
        _controller.OpenShareFilePickerRequested -= OnExternalFilePickerRequested;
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

        int nextCols = width >= 700 ? 2 : 1;
        if (nextCols != _columnCount || ShareColumnsGrid.RowDefinitions.Count == 0)
        {
            _columnCount = nextCols;
            FluentCardBuilder.ApplyResponsiveColumns(
                ShareColumnsGrid,
                [PushTextCard, OpenUrlCard],
                _columnCount,
                columnSpacing: 16,
                rowSpacing: 16);
        }
    }

    private void OnExternalFilePickerRequested(string deviceId)
    {
        _ = PickAndShareFilesAsync(deviceId);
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
        PairedDevice? target = _controller.ConnectedActiveDevice;
        bool hasTarget = target is not null;
        NoTargetWarningBar.IsOpen = !hasTarget;
        NoTargetWarningBar.Visibility = hasTarget ? Visibility.Collapsed : Visibility.Visible;

        PushTextSubText.Text = advanced
            ? "Dispatches kdeconnect.share.request { text } to the selected peer"
            : "Send plain text or clipboard snippets directly to your device";

        IReadOnlyList<string> hovered = _controller.HoveredDropFiles;
        var accent = SemanticPalette.Resolve(StatusTone.Accent, ActualTheme);
        if (hovered.Count > 0)
        {
            DropzoneBorder.BorderBrush = SemanticPalette.Brush(accent.Foreground);
            DropzoneBorder.BorderThickness = new Thickness(2);
            DropzoneTitleText.Text = $"Release to Send {hovered.Count} File(s)";
            DropzoneSubtitleText.Text = string.Join("  ·  ", hovered.Take(4));
        }
        else
        {
            DropzoneBorder.BorderBrush = SemanticPalette.CardStrokeBrush(ActualTheme);
            DropzoneBorder.BorderThickness = new Thickness(1);
            DropzoneTitleText.Text = "Drop Files, Folders, Links, or Text Anywhere";
            if (target is not null)
            {
                string targetLabel = advanced
                    ? $"{target.DeviceName} ({target.DeviceId})"
                    : target.DeviceName;
                DropzoneSubtitleText.Text = $"Ready to send encrypted files, links, or text directly to {targetLabel} (or press Ctrl+V)";
            }
            else
            {
                DropzoneSubtitleText.Text = "Connect a paired device to send files, links, or clipboard content immediately";
            }
        }

        BrowseFilesButton.IsEnabled = hasTarget && !_pickerOpen;
        BrowseFilesButton.Content = _pickerOpen ? "Choosing Files..." : "Choose Files...";
        QuickPasteShareButton.IsEnabled = hasTarget;
        CancelBatchButton.Visibility = _controller.CanCancelShareBatch ? Visibility.Visible : Visibility.Collapsed;

        if (TextPayloadBox.FocusState == FocusState.Unfocused
            && !string.Equals(TextPayloadBox.Text, _controller.ShareTextDraft, StringComparison.Ordinal))
        {
            _syncingInputs = true;
            TextPayloadBox.Text = _controller.ShareTextDraft;
            _syncingInputs = false;
        }

        UpdateInputButtonsState(hasTarget);
        RenderSendToQueue(snap);
        RenderInFlightTransfers(snap, snap.Status.Transfers, advanced);
        RenderHistory(snap, snap.Status.IncomingDir, advanced);
    }

    private void RenderSendToQueue(GuiSnapshot snap)
    {
        IReadOnlyList<string> queued = _controller.PendingSendToFiles;
        if (queued.Count == 0)
        {
            SendToQueueCard.Visibility = Visibility.Collapsed;
            SendToDeviceButtonsPanel.Children.Clear();
            return;
        }

        SendToQueueCard.Visibility = Visibility.Visible;
        string noun = queued.Count == 1 ? "File" : "Files";
        SendToQueueTitleText.Text = $"Send to Device · {queued.Count} {noun} Queued";

        var previewNames = new List<string>(Math.Min(4, queued.Count));
        for (int i = 0; i < queued.Count && i < 4; i++)
        {
            string name = Path.GetFileName(queued[i]);
            previewNames.Add(string.IsNullOrEmpty(name) ? queued[i] : name);
        }
        string preview = string.Join("  ·  ", previewNames);
        if (queued.Count > 4)
        {
            preview += $"  (+{queued.Count - 4} more)";
        }
        SendToQueueSummaryText.Text = preview;

        SendToDeviceButtonsPanel.Children.Clear();
        int connectedCount = 0;
        for (int i = 0; i < snap.Status.Paired.Count; i++)
        {
            PairedDevice dev = snap.Status.Paired[i];
            if (!dev.Connected)
            {
                continue;
            }
            connectedCount++;
            string deviceId = dev.DeviceId;
            var btn = new Button
            {
                Content = $"Send to {dev.DeviceName}",
                Style = (Style)Application.Current.Resources["AccentButtonStyle"],
            };
            AutomationProperties.SetName(btn, $"Send queued files to {dev.DeviceName}");
            btn.Click += (_, _) => _ = _controller.SendPendingSendToFilesAsync(deviceId);
            SendToDeviceButtonsPanel.Children.Add(btn);
        }

        if (connectedCount == 0)
        {
            SendToDeviceButtonsPanel.Children.Add(
                FluentCardBuilder.CaptionText("Connect a paired device to send these files."));
        }
    }

    private void OnClearSendToQueueClicked(object sender, RoutedEventArgs e) =>
        _controller.ClearPendingSendToFiles();

    private void UpdateInputButtonsState(bool hasTarget)
    {
        string text = _controller.ShareTextDraft;
        SendTextButton.IsEnabled = hasTarget && !string.IsNullOrWhiteSpace(text);
        ClearTextButton.Visibility = string.IsNullOrEmpty(text) ? Visibility.Collapsed : Visibility.Visible;

        string trimmedUrl = (_controller.ShareUrlDraft ?? string.Empty).Trim();
        bool validScheme = AppController.IsAllowedShareUrl(trimmedUrl);
        UrlValidationText.Visibility = (!string.IsNullOrEmpty(trimmedUrl) && !validScheme)
            ? Visibility.Visible
            : Visibility.Collapsed;
        OpenUrlButton.IsEnabled = hasTarget && validScheme;
        ClearUrlButton.Visibility = string.IsNullOrEmpty(_controller.ShareUrlDraft)
            ? Visibility.Collapsed
            : Visibility.Visible;
    }

    private void RenderInFlightTransfers(
        GuiSnapshot snap,
        List<TransferSummary> transfers,
        bool advanced)
    {
        ActiveTransfersPill.Text = transfers.Count == 0 ? "Idle" : $"{transfers.Count} active";
        ActiveTransfersPill.Tone = transfers.Count > 0 ? StatusTone.Info : StatusTone.Neutral;
        ActiveTransfersPill.ShowDot = transfers.Count > 0;

        if (transfers.Count == 0)
        {
            NoTransfersText.Visibility = Visibility.Visible;
            TransfersListPanel.Children.Clear();
            _transfersGate.Reset();
            return;
        }

        NoTransfersText.Visibility = Visibility.Collapsed;
        string key = $"adv={advanced}|" + string.Join("|", transfers.Select(
            t => $"{t.DeviceId}:{t.TransferId}:{t.Bytes}:{t.Total}:{t.Filename}:{t.Direction}"));
        if (!_transfersGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        TransfersListPanel.Children.Clear();
        foreach (TransferSummary t in transfers)
        {
            string transferDevId = t.DeviceId;
            ulong transferId = t.TransferId;
            string? transferFile = t.Filename;

            var stack = new StackPanel { Spacing = 6 };
            string peerLabel = FormattingHelpers.ResolvePeerDisplayName(snap, transferDevId, includeRawId: advanced);
            bool hasTotal = t.Total is ulong tot && tot > 0;
            double pct = hasTotal ? Math.Clamp((double)t.Bytes / t.Total!.Value * 100.0, 0.0, 100.0) : 0.0;
            string progressText = hasTotal
                ? $"{FormattingHelpers.FormatByteSize(t.Bytes)} / {FormattingHelpers.FormatByteSize(t.Total!.Value)} ({pct:0}%)"
                : $"{FormattingHelpers.FormatByteSize(t.Bytes)} transferred";

            string verb = (t.Direction ?? string.Empty).ToLowerInvariant() switch
            {
                "inbound" => "Receiving",
                "outbound" => "Sending",
                _ => "Streaming",
            };
            string prep = string.Equals(verb, "Receiving", StringComparison.Ordinal) ? "from" : "to";
            string titleLine = !string.IsNullOrWhiteSpace(transferFile)
                ? $"{verb} {transferFile} {prep} {peerLabel}"
                : $"{verb} {prep} {peerLabel}";
            if (advanced)
            {
                titleLine = $"#{transferId} · {titleLine}";
            }

            var cancelBtn = new Button
            {
                Content = "Cancel",
                Padding = new Thickness(10, 3, 10, 3),
                FontSize = 11.5,
                VerticalAlignment = VerticalAlignment.Center,
            };
            AutomationProperties.SetName(cancelBtn, $"Cancel transfer {transferFile ?? $"#{transferId}"}");
            ToolTipService.SetToolTip(cancelBtn, "Abort this in-flight transfer cleanly");
            cancelBtn.Click += (_, _) => _ = _controller.CancelActiveTransferAsync(transferDevId, transferId, transferFile);

            var rightMeta = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 10,
                VerticalAlignment = VerticalAlignment.Center,
            };
            rightMeta.Children.Add(FluentCardBuilder.CaptionText(progressText));
            rightMeta.Children.Add(cancelBtn);

            stack.Children.Add(FluentCardBuilder.HeaderRow(
                FluentCardBuilder.BodyStrongText(titleLine),
                rightMeta));
            stack.Children.Add(new ProgressBar
            {
                Minimum = 0,
                Maximum = 100,
                Value = pct,
                IsIndeterminate = !hasTotal,
            });

            TransfersListPanel.Children.Add(FluentCardBuilder.SubtleCard(stack));
        }
    }

    private void RenderHistory(GuiSnapshot snap, string incomingDir, bool advanced)
    {
        IncomingHintText.Text = advanced
            ? $"Incoming files save automatically to {incomingDir}"
            : "Received files save automatically to your Incoming Downloads folder";

        IReadOnlyList<TransferHistoryEntry> history = _controller.TransferHistory;
        ClearHistoryButton.Visibility = history.Count > 0 ? Visibility.Visible : Visibility.Collapsed;

        if (history.Count == 0)
        {
            NoHistoryText.Visibility = Visibility.Visible;
            HistoryListPanel.Children.Clear();
            _historyGate.Reset();
            return;
        }

        NoHistoryText.Visibility = Visibility.Collapsed;
        string key = $"adv={advanced}|" + string.Join("|", history.Select(h => $"{h.Id}:{h.Succeeded}:{h.BytesSent}:{h.ErrorMessage}"));
        if (!_historyGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        HistoryListPanel.Children.Clear();
        foreach (TransferHistoryEntry item in history.Reverse())
        {
            string peerName = FormattingHelpers.ResolvePeerDisplayName(snap, item.DeviceId, includeRawId: advanced);
            var detailStack = new StackPanel { Spacing = 2, VerticalAlignment = VerticalAlignment.Center };
            TextBlock fileTitle = FluentCardBuilder.BodyStrongText(item.FileName);
            fileTitle.TextWrapping = TextWrapping.Wrap;
            detailStack.Children.Add(fileTitle);

            string subtitle = item.Succeeded
                ? $"To {peerName} · {FormattingHelpers.FormatByteSize(item.BytesSent ?? 0)}"
                : $"To {peerName} · {item.ErrorMessage}";
            detailStack.Children.Add(FluentCardBuilder.CaptionText(subtitle));

            var rightMeta = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 10,
                VerticalAlignment = VerticalAlignment.Center,
            };
            rightMeta.Children.Add(new StatusPill
            {
                Text = item.Succeeded ? "Sent" : "Failed",
                Tone = item.Succeeded ? StatusTone.Success : StatusTone.Danger,
            });
            rightMeta.Children.Add(FluentCardBuilder.CaptionText(item.CompletedAt.ToString("HH:mm")));

            HistoryListPanel.Children.Add(FluentCardBuilder.SubtleCard(
                FluentCardBuilder.HeaderRow(detailStack, rightMeta),
                new Thickness(12, 8, 12, 8)));
        }
    }

    private async Task PickAndShareFilesAsync(string targetDeviceId)
    {
        if (_pickerOpen || App.MainWindowInstance is not { } window)
        {
            return;
        }

        _pickerOpen = true;
        Render();
        try
        {
            var picker = new FileOpenPicker
            {
                SuggestedStartLocation = PickerLocationId.DocumentsLibrary,
            };
            picker.FileTypeFilter.Add("*");
            WindowInterop.InitializePicker(picker, window);

            IReadOnlyList<StorageFile>? picked = await picker.PickMultipleFilesAsync();
            if (picked is { Count: > 0 })
            {
                List<string> paths = picked
                    .Select(f => f.Path)
                    .Where(p => !string.IsNullOrWhiteSpace(p))
                    .ToList();
                if (paths.Count > 0)
                {
                    await _controller.ShareFilesAsync(targetDeviceId, paths);
                }
            }
        }
        catch (Exception ex)
        {
            _controller.PushErrorToast("Couldn't Pick Files", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't open the file picker."));
        }
        finally
        {
            _pickerOpen = false;
            Render();
        }
    }

    private void OnStartDaemonClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.StartDaemonAsync();

    private void OnBrowseFilesClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev)
        {
            _ = PickAndShareFilesAsync(dev.DeviceId);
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

    private async void OnUseClipboardClicked(object sender, RoutedEventArgs e)
    {
        string? clip = await _controller.ReadClipboardTextAsync();
        if (!string.IsNullOrEmpty(clip))
        {
            _controller.ShareTextDraft = clip;
            TextPayloadBox.Text = clip;
            _controller.PushInfoToast("Pasted", "Loaded text from your clipboard.");
        }
    }

    private void OnTextPayloadChanged(object sender, TextChangedEventArgs e)
    {
        if (_syncingInputs)
        {
            return;
        }
        _controller.ShareTextDraft = TextPayloadBox.Text ?? string.Empty;
        UpdateInputButtonsState(_controller.ConnectedActiveDevice is not null);
    }

    private void OnSendTextClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is not { } dev)
        {
            return;
        }
        string payload = _controller.ShareTextDraft;
        if (string.IsNullOrWhiteSpace(payload))
        {
            return;
        }
        _controller.ShareTextDraft = string.Empty;
        TextPayloadBox.Text = string.Empty;
        _ = _controller.ExecutePluginActionAsync(
            dev.DeviceId,
            PluginActions.ShareText(payload),
            $"Sent text to {dev.DeviceName}.");
    }

    private void OnClearTextClicked(object sender, RoutedEventArgs e)
    {
        TextPayloadBox.Text = string.Empty;
    }

    private void OnUrlPayloadChanged(object sender, TextChangedEventArgs e)
    {
        if (_syncingInputs)
        {
            return;
        }
        _controller.ShareUrlDraft = UrlPayloadBox.Text ?? string.Empty;
        UpdateInputButtonsState(_controller.ConnectedActiveDevice is not null);
    }

    private void OnOpenUrlClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is not { } dev)
        {
            return;
        }
        string url = (_controller.ShareUrlDraft ?? string.Empty).Trim();
        if (!AppController.IsAllowedShareUrl(url))
        {
            return;
        }
        _controller.ShareUrlDraft = string.Empty;
        UrlPayloadBox.Text = string.Empty;
        _ = _controller.ExecutePluginActionAsync(
            dev.DeviceId,
            PluginActions.ShareUrl(url),
            $"Opened link on {dev.DeviceName}.");
    }

    private void OnClearUrlClicked(object sender, RoutedEventArgs e)
    {
        UrlPayloadBox.Text = string.Empty;
    }

    private void OnClearHistoryClicked(object sender, RoutedEventArgs e) =>
        _controller.ClearTransferHistory();

    private void OnCancelBatchClicked(object sender, RoutedEventArgs e) =>
        _controller.CancelRemainingShareBatch();

    private void OnPageKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key != VirtualKey.V
            || TextPayloadBox.FocusState != FocusState.Unfocused
            || UrlPayloadBox.FocusState != FocusState.Unfocused)
        {
            return;
        }

        bool ctrl = InputKeyboardSource.GetKeyStateForCurrentThread(VirtualKey.Control)
            .HasFlag(CoreVirtualKeyStates.Down);
        if (ctrl)
        {
            e.Handled = true;
            _ = QuickShareClipboardAsync();
        }
    }

    private void OnQuickShareClipboardClicked(object sender, RoutedEventArgs e) =>
        _ = QuickShareClipboardAsync();

    private async Task QuickShareClipboardAsync()
    {
        if (_controller.ConnectedActiveDevice is not { } dev)
        {
            _controller.PushWarningToast("No Device Connected", "Connect a paired device before sharing from your clipboard.");
            return;
        }

        try
        {
            DataPackageView view = Clipboard.GetContent();
            if (view.Contains(StandardDataFormats.StorageItems))
            {
                IReadOnlyList<IStorageItem> items = await view.GetStorageItemsAsync();
                var paths = new List<string>(items.Count);
                foreach (IStorageItem item in items)
                {
                    if (paths.Count >= 100)
                    {
                        break;
                    }
                    if (item is IStorageFile f && !string.IsNullOrWhiteSpace(f.Path))
                    {
                        paths.Add(f.Path);
                    }
                    else if (item is IStorageFolder folder)
                    {
                        try
                        {
                            IReadOnlyList<IStorageFile> children = await folder.GetFilesAsync();
                            foreach (IStorageFile child in children)
                            {
                                if (paths.Count >= 100)
                                {
                                    break;
                                }
                                if (!string.IsNullOrWhiteSpace(child.Path))
                                {
                                    paths.Add(child.Path);
                                }
                            }
                        }
                        catch
                        {
                            // Skip unreadable folder cleanly.
                        }
                    }
                }

                if (paths.Count > 0)
                {
                    await _controller.ShareFilesAsync(dev.DeviceId, paths);
                    return;
                }
            }

            if (view.Contains(StandardDataFormats.WebLink))
            {
                Uri uri = await view.GetWebLinkAsync();
                string url = uri?.ToString() ?? string.Empty;
                if (AppController.IsAllowedShareUrl(url))
                {
                    await _controller.ExecutePluginActionAsync(
                        dev.DeviceId,
                        PluginActions.ShareUrl(url),
                        $"Opened clipboard link on {dev.DeviceName}.");
                    return;
                }
            }

            if (view.Contains(StandardDataFormats.Text))
            {
                string clipText = await view.GetTextAsync();
                DroppedTextKind kind = FormattingHelpers.ClassifyDroppedTextPayload(clipText);
                if (kind == DroppedTextKind.Url)
                {
                    string url = clipText.Trim();
                    await _controller.ExecutePluginActionAsync(
                        dev.DeviceId,
                        PluginActions.ShareUrl(url),
                        $"Opened clipboard link on {dev.DeviceName}.");
                    return;
                }
                if (kind == DroppedTextKind.PlainText)
                {
                    await _controller.ExecutePluginActionAsync(
                        dev.DeviceId,
                        PluginActions.ShareText(clipText),
                        $"Sent clipboard text to {dev.DeviceName}.");
                    return;
                }
            }

            _controller.PushInfoToast("Clipboard Empty", "Nothing shareable on your clipboard.");
        }
        catch (Exception ex)
        {
            _controller.PushErrorToast("Share Failed", FormattingHelpers.FriendlyErrorMessage(ex, "Couldn't share from your clipboard."));
        }
    }
}
