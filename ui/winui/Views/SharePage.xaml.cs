using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Navigation;
using Windows.Storage;
using Windows.Storage.Pickers;

namespace Handfast.WinUI.Views;

public sealed partial class SharePage : Page
{
    private readonly AppController _controller = App.Controller;
    private readonly RevisionGate _transfersGate = new();
    private readonly RevisionGate _historyGate = new();
    private bool _syncingInputs;
    private bool _pickerOpen;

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
        Render();
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e)
    {
        _controller.StateChanged -= Render;
        _controller.OpenShareFilePickerRequested -= OnExternalFilePickerRequested;
        base.OnNavigatedFrom(e);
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

        PairedDevice? target = _controller.ConnectedActiveDevice;
        bool hasTarget = target is not null;
        NoTargetWarningBar.IsOpen = !hasTarget;
        NoTargetWarningBar.Visibility = hasTarget ? Visibility.Collapsed : Visibility.Visible;

        IReadOnlyList<string> hovered = _controller.HoveredDropFiles;
        var accent = SemanticPalette.Resolve(StatusTone.Accent, ActualTheme);
        if (hovered.Count > 0)
        {
            DropzoneBorder.BorderBrush = new SolidColorBrush(accent.Foreground);
            DropzoneBorder.BorderThickness = new Thickness(2);
            DropzoneTitleText.Text = $"Release to Stream {hovered.Count} File(s)";
            DropzoneSubtitleText.Text = string.Join("   •   ", hovered.Take(4));
        }
        else
        {
            DropzoneBorder.BorderBrush = SemanticPalette.CardStrokeBrush(ActualTheme);
            DropzoneBorder.BorderThickness = new Thickness(1);
            DropzoneTitleText.Text = "Drag & Drop Files Anywhere on Window";
            DropzoneSubtitleText.Text = target is not null
                ? $"Encrypted TLS 1.3 payload stream ready for {target.DeviceName} ({target.DeviceId})"
                : "Connect a paired peer to enable instant file streaming";
        }

        BrowseFilesButton.IsEnabled = hasTarget && !_pickerOpen;
        BrowseFilesButton.Content = _pickerOpen ? "File Dialog Open..." : "Browse Files...";

        if (TextPayloadBox.FocusState == FocusState.Unfocused
            && !string.Equals(TextPayloadBox.Text, _controller.ShareTextDraft, StringComparison.Ordinal))
        {
            _syncingInputs = true;
            TextPayloadBox.Text = _controller.ShareTextDraft;
            _syncingInputs = false;
        }

        UpdateInputButtonsState(hasTarget);
        RenderInFlightTransfers(snap.Status.Transfers);
        RenderHistory(snap.Status.IncomingDir);
    }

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

    private void RenderInFlightTransfers(List<TransferSummary> transfers)
    {
        ActiveTransfersPill.Text = $"{transfers.Count} Active";
        ActiveTransfersPill.Tone = transfers.Count > 0 ? StatusTone.Info : StatusTone.Neutral;

        if (transfers.Count == 0)
        {
            NoTransfersText.Visibility = Visibility.Visible;
            TransfersListPanel.Children.Clear();
            _transfersGate.Reset();
            return;
        }

        NoTransfersText.Visibility = Visibility.Collapsed;
        string key = string.Join("|", transfers.Select(t => $"{t.DeviceId}:{t.TransferId}:{t.Bytes}:{t.Total}"));
        if (!_transfersGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        TransfersListPanel.Children.Clear();
        foreach (TransferSummary t in transfers)
        {
            var stack = new StackPanel { Spacing = 6 };
            bool hasTotal = t.Total is ulong tot && tot > 0;
            double pct = hasTotal ? Math.Clamp((double)t.Bytes / t.Total!.Value * 100.0, 0.0, 100.0) : 0.0;
            string label = hasTotal
                ? $"Transfer #{t.TransferId}  •  {t.DeviceId}  •  {FormattingHelpers.FormatByteSize(t.Bytes)} / {FormattingHelpers.FormatByteSize(t.Total!.Value)} ({pct:0}%)"
                : $"Transfer #{t.TransferId}  •  {t.DeviceId}  •  {FormattingHelpers.FormatByteSize(t.Bytes)} moved";

            stack.Children.Add(FluentCardBuilder.MonoText(label));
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

    private void RenderHistory(string incomingDir)
    {
        IncomingHintText.Text = $"Incoming files save automatically to {incomingDir}";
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
        string key = string.Join("|", history.Select(h => $"{h.Id}:{h.Succeeded}:{h.BytesSent}:{h.ErrorMessage}"));
        if (!_historyGate.TryAdvance(ActualTheme, key))
        {
            return;
        }

        HistoryListPanel.Children.Clear();
        foreach (TransferHistoryEntry item in history.Reverse())
        {
            string pillText = item.Succeeded
                ? $"Sent ({FormattingHelpers.FormatByteSize(item.BytesSent ?? 0)})"
                : "Failed";

            var leftRow = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 12,
                VerticalAlignment = VerticalAlignment.Center,
            };
            leftRow.Children.Add(new StatusPill
            {
                Text = pillText,
                Tone = item.Succeeded ? StatusTone.Success : StatusTone.Danger,
            });

            var detailStack = new StackPanel { Spacing = 2, VerticalAlignment = VerticalAlignment.Center };
            detailStack.Children.Add(FluentCardBuilder.BodyStrongText(item.FileName));
            detailStack.Children.Add(FluentCardBuilder.CaptionText(
                item.Succeeded ? $"Peer: {item.DeviceId}" : $"{item.DeviceId}  •  {item.ErrorMessage}"));
            leftRow.Children.Add(detailStack);

            TextBlock timeText = FluentCardBuilder.CaptionText(item.CompletedAt.ToString("HH:mm:ss"));
            timeText.VerticalAlignment = VerticalAlignment.Center;

            HistoryListPanel.Children.Add(FluentCardBuilder.SubtleCard(
                FluentCardBuilder.HeaderRow(leftRow, timeText),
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
            _controller.PushErrorToast("File Picker Failed", ex.Message);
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
            _controller.PushWarningToast("Cannot Open Folder", "Incoming downloads folder does not exist yet.");
        }
    }

    private async void OnUseClipboardClicked(object sender, RoutedEventArgs e)
    {
        string? clip = await _controller.ReadClipboardTextAsync();
        if (!string.IsNullOrEmpty(clip))
        {
            _controller.ShareTextDraft = clip;
            TextPayloadBox.Text = clip;
            _controller.PushInfoToast("Clipboard Loaded", "Loaded plain text from local clipboard.");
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
            $"Sent text snippet to {dev.DeviceName}.");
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
            $"Opened URL on {dev.DeviceName}.");
    }

    private void OnClearUrlClicked(object sender, RoutedEventArgs e)
    {
        UrlPayloadBox.Text = string.Empty;
    }

    private void OnClearHistoryClicked(object sender, RoutedEventArgs e) =>
        _controller.ClearTransferHistory();
}
