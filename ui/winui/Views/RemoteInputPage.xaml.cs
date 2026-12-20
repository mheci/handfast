using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Navigation;
using Windows.System;

namespace Handfast.WinUI.Views;

public sealed partial class RemoteInputPage : Page
{
    private static readonly (string Label, int Code)[] SpecialKeysRow1 =
    [
        ("Esc", 14),
        ("Tab", 2),
        ("Backspace", 1),
        ("Enter", 12),
        ("Delete", 13),
        ("Home", 10),
        ("End", 11),
        ("PgUp", 8),
        ("PgDn", 9),
    ];

    private static readonly (string Label, int Code)[] SpecialKeysRow2 =
    [
        ("Left", 4),
        ("Up", 5),
        ("Down", 7),
        ("Right", 6),
        ("Linefeed", 3),
        ("SysReq", 15),
        ("ScrollLock", 16),
    ];

    private static readonly (string Label, int Code)[] FunctionKeysRow =
    [
        ("F1", 21), ("F2", 22), ("F3", 23), ("F4", 24),
        ("F5", 25), ("F6", 26), ("F7", 27), ("F8", 28),
        ("F9", 29), ("F10", 30), ("F11", 31), ("F12", 32),
    ];

    private readonly AppController _controller = App.Controller;
    private bool _syncingControls;

    public RemoteInputPage()
    {
        InitializeComponent();
        BuildSpecialKeyButtons();

        SensitivitySlider.AddHandler(
            UIElement.PointerReleasedEvent,
            new PointerEventHandler(OnSensitivityPointerReleased),
            handledEventsToo: true);
    }

    protected override void OnNavigatedTo(NavigationEventArgs e)
    {
        base.OnNavigatedTo(e);
        _syncingControls = true;
        RemoteKeyBox.Text = _controller.RemoteKeyText;
        SensitivitySlider.Value = Math.Clamp(_controller.Prefs.TouchpadSensitivity, 0.25f, 5.0f);
        _syncingControls = false;

        _controller.StateChanged += Render;
        Render();
    }

    protected override void OnNavigatedFrom(NavigationEventArgs e)
    {
        _controller.StateChanged -= Render;
        base.OnNavigatedFrom(e);
    }

    private void BuildSpecialKeyButtons()
    {
        PopulateSpecialRow(PrimarySpecialKeysPanel, SpecialKeysRow1);
        PopulateSpecialRow(SecondarySpecialKeysPanel, SpecialKeysRow2);
        PopulateSpecialRow(FunctionSpecialKeysPanel, FunctionKeysRow);
    }

    private void PopulateSpecialRow(StackPanel panel, (string Label, int Code)[] defs)
    {
        panel.Children.Clear();
        foreach ((string label, int code) in defs)
        {
            int capturedCode = code;
            var btn = new Button
            {
                Content = label,
                Padding = new Thickness(10, 5, 10, 5),
                FontSize = 12,
            };
            btn.Click += (_, _) => SendSpecialKey(capturedCode);
            panel.Children.Add(btn);
        }
    }

    private void Render()
    {
        GuiSnapshot? snap = _controller.Snapshot;
        if (_controller.ConnectionKind != DaemonConnectionKind.Running || snap is null)
        {
            WorkspaceContainer.Visibility = Visibility.Collapsed;
            EmptyGuardCard.Title = "Daemon Not Running";
            EmptyGuardCard.Description = "Start the daemon to drive remote touchpad, keyboard, laser presenter, and lock controls.";
            EmptyGuardCard.ActionText = "Start Daemon";
            EmptyGuardCard.Visibility = Visibility.Visible;
            return;
        }

        PairedDevice? device = _controller.ConnectedActiveDevice;
        if (device is null)
        {
            WorkspaceContainer.Visibility = Visibility.Collapsed;
            EmptyGuardCard.Title = "No Connected Peer Selected";
            EmptyGuardCard.Description = "Connect a paired peer to send live mouse, keyboard, presentation, and lock commands.";
            EmptyGuardCard.ActionText = string.Empty;
            EmptyGuardCard.Visibility = Visibility.Visible;
            return;
        }

        EmptyGuardCard.Visibility = Visibility.Collapsed;
        WorkspaceContainer.Visibility = Visibility.Visible;

        DeviceTelemetry? tel = snap.TelemetryFor(device.DeviceId);

        bool laser = _controller.PresenterMode;
        PadCardTitleText.Text = laser ? "Laser Presentation Pointer Pad" : "Interactive Virtual Touchpad";
        PadCardSubText.Text = laser
            ? "Drag across the pad to steer the remote presentation laser pointer"
            : "Sub-pixel precision trackpad emitting RemoteMove, RemoteClick, and RemoteScroll";
        TrackpadModeButton.IsChecked = !laser;
        LaserModeButton.IsChecked = laser;
        StopLaserButton.Visibility = laser ? Visibility.Visible : Visibility.Collapsed;

        double sens = Math.Clamp(_controller.Prefs.TouchpadSensitivity, 0.25f, 5.0f);
        PadSurface.IsPresenterMode = laser;
        PadSurface.Sensitivity = sens;
        SensitivityValueText.Text = $"{sens:0.00}x";

        bool kbReady = tel?.RemoteKeyboardReady == true;
        KeyboardReadyPill.Text = kbReady ? "Keyboard Echo Ready" : "Ready to Type";
        KeyboardReadyPill.Tone = kbReady ? StatusTone.Success : StatusTone.Info;

        InputSharePill.Visibility = tel?.InputShareGranted == true
            ? Visibility.Visible
            : Visibility.Collapsed;

        ModCtrlBtn.IsChecked = _controller.ModCtrl;
        ModAltBtn.IsChecked = _controller.ModAlt;
        ModShiftBtn.IsChecked = _controller.ModShift;
        ModSuperBtn.IsChecked = _controller.ModSuper;
        ResetModsBtn.Visibility = (_controller.ModCtrl || _controller.ModAlt || _controller.ModShift || _controller.ModSuper)
            ? Visibility.Visible
            : Visibility.Collapsed;

        SendKeyTextBtn.IsEnabled = !string.IsNullOrEmpty(_controller.RemoteKeyText);

        switch (tel?.PeerLocked)
        {
            case true:
                LockStatusPill.Text = "Peer Locked";
                LockStatusPill.Tone = StatusTone.Warning;
                break;
            case false:
                LockStatusPill.Text = "Peer Unlocked";
                LockStatusPill.Tone = StatusTone.Success;
                break;
            default:
                LockStatusPill.Text = "Lock State Unreported";
                LockStatusPill.Tone = StatusTone.Neutral;
                break;
        }
    }

    private void OnStartDaemonClicked(object sender, RoutedEventArgs e) =>
        _ = _controller.StartDaemonAsync();

    private void OnTrackpadModeClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.PresenterMode && _controller.ConnectedActiveDevice is { } dev)
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.PresenterStop(),
                refreshAfter: false);
        }
        _controller.PresenterMode = false;
        Render();
    }

    private void OnLaserModeClicked(object sender, RoutedEventArgs e)
    {
        _controller.PresenterMode = true;
        Render();
    }

    private void OnStopLaserClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev)
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.PresenterStop(),
                "Stopped remote laser pointer overlay.",
                refreshAfter: false);
        }
    }

    private void OnSensitivityValueChanged(object sender, RangeBaseValueChangedEventArgs e)
    {
        if (_syncingControls)
        {
            return;
        }
        PadSurface.Sensitivity = e.NewValue;
        SensitivityValueText.Text = $"{e.NewValue:0.00}x";
    }

    private void OnSensitivityPointerReleased(object sender, PointerRoutedEventArgs e)
    {
        float next = (float)Math.Clamp(SensitivitySlider.Value, 0.25, 5.0);
        _ = _controller.UpdatePrefsAsync(_controller.Prefs with { TouchpadSensitivity = next });
    }

    private void OnPadPointerDeltaMoved(object? sender, (int Dx, int Dy) delta)
    {
        if (_controller.ConnectedActiveDevice is { } dev)
        {
            _controller.EnqueuePointerMove(dev.DeviceId, delta.Dx, delta.Dy);
        }
    }

    private void OnPadPresenterDeltaMoved(object? sender, (int DxMilli, int DyMilli) delta)
    {
        if (_controller.ConnectedActiveDevice is { } dev)
        {
            _controller.EnqueuePresenterMove(dev.DeviceId, delta.DxMilli, delta.DyMilli);
        }
    }

    private void OnPadScrollDeltaMoved(object? sender, (int Dx, int Dy) delta)
    {
        if (_controller.ConnectedActiveDevice is { } dev)
        {
            _controller.EnqueueScrollMove(dev.DeviceId, delta.Dx, delta.Dy);
        }
    }

    private void OnPadClicked(object? sender, TouchpadClickKind clickKind)
    {
        if (_controller.ConnectedActiveDevice is not { } dev)
        {
            return;
        }
        RemoteClickButton btn = clickKind switch
        {
            TouchpadClickKind.Double => RemoteClickButton.Double,
            TouchpadClickKind.Middle => RemoteClickButton.Middle,
            TouchpadClickKind.Right => RemoteClickButton.Right,
            _ => RemoteClickButton.Single,
        };
        _ = _controller.ExecutePluginActionAsync(
            dev.DeviceId,
            PluginActions.RemoteClick(btn),
            refreshAfter: false);
    }

    private void OnExplicitMouseClick(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev
            && sender is FrameworkElement { Tag: string tag }
            && Enum.TryParse(tag, out RemoteClickButton btn))
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.RemoteClick(btn),
                refreshAfter: false);
        }
    }

    private void OnScrollUpClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev)
        {
            _controller.EnqueueScrollMove(dev.DeviceId, 0, 3);
        }
    }

    private void OnScrollDownClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev)
        {
            _controller.EnqueueScrollMove(dev.DeviceId, 0, -3);
        }
    }

    private void OnPrevSlideClicked(object sender, RoutedEventArgs e) => SendSlideKey(8);
    private void OnNextSlideClicked(object sender, RoutedEventArgs e) => SendSlideKey(9);

    private void SendSlideKey(int specialCode)
    {
        if (_controller.ConnectedActiveDevice is { } dev)
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.RemoteKeyPress(string.Empty, specialCode, false, false, false, false),
                refreshAfter: false);
        }
    }

    private void OnModifierToggled(object sender, RoutedEventArgs e)
    {
        _controller.ModCtrl = ModCtrlBtn.IsChecked == true;
        _controller.ModAlt = ModAltBtn.IsChecked == true;
        _controller.ModShift = ModShiftBtn.IsChecked == true;
        _controller.ModSuper = ModSuperBtn.IsChecked == true;
        Render();
    }

    private void OnResetModifiersClicked(object sender, RoutedEventArgs e)
    {
        _controller.ModCtrl = false;
        _controller.ModAlt = false;
        _controller.ModShift = false;
        _controller.ModSuper = false;
        Render();
    }

    private void OnRemoteKeyTextChanged(object sender, TextChangedEventArgs e)
    {
        if (_syncingControls)
        {
            return;
        }
        _controller.RemoteKeyText = RemoteKeyBox.Text ?? string.Empty;
        SendKeyTextBtn.IsEnabled = !string.IsNullOrEmpty(_controller.RemoteKeyText);
    }

    private void OnRemoteKeyBoxKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Enter && !string.IsNullOrEmpty(_controller.RemoteKeyText))
        {
            e.Handled = true;
            SubmitRemoteKeyText();
        }
    }

    private void OnSendKeyTextClicked(object sender, RoutedEventArgs e) => SubmitRemoteKeyText();

    private void SubmitRemoteKeyText()
    {
        if (_controller.ConnectedActiveDevice is not { } dev
            || string.IsNullOrEmpty(_controller.RemoteKeyText))
        {
            return;
        }

        string text = _controller.RemoteKeyText;
        _controller.RemoteKeyText = string.Empty;
        _syncingControls = true;
        RemoteKeyBox.Text = string.Empty;
        _syncingControls = false;
        SendKeyTextBtn.IsEnabled = false;

        _ = _controller.ExecutePluginActionAsync(
            dev.DeviceId,
            PluginActions.RemoteKeyPress(
                text,
                null,
                _controller.ModShift,
                _controller.ModCtrl,
                _controller.ModAlt,
                _controller.ModSuper),
            refreshAfter: false);
    }

    private void SendSpecialKey(int specialCode)
    {
        if (_controller.ConnectedActiveDevice is not { } dev)
        {
            return;
        }
        _ = _controller.ExecutePluginActionAsync(
            dev.DeviceId,
            PluginActions.RemoteKeyPress(
                string.Empty,
                specialCode,
                _controller.ModShift,
                _controller.ModCtrl,
                _controller.ModAlt,
                _controller.ModSuper),
            refreshAfter: false);
    }

    private void OnLockPeerClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev)
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.RemoteLock(true),
                $"Sent screen lock request to {dev.DeviceName}.");
        }
    }

    private void OnUnlockPeerClicked(object sender, RoutedEventArgs e)
    {
        if (_controller.ConnectedActiveDevice is { } dev)
        {
            _ = _controller.ExecutePluginActionAsync(
                dev.DeviceId,
                PluginActions.RemoteLock(false),
                $"Sent screen unlock request to {dev.DeviceName}.");
        }
    }
}
