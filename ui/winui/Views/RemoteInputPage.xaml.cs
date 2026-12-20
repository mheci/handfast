using Handfast.WinUI.Controls;
using Handfast.WinUI.Interop;
using Handfast.WinUI.State;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Navigation;
using Windows.System;

namespace Handfast.WinUI.Views;

public sealed partial class RemoteInputPage : Page
{
    private static readonly (string Label, int Code)[] NavigationKeyDefs =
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
        ("Left", 4),
        ("Up", 5),
        ("Down", 7),
        ("Right", 6),
        ("Linefeed", 3),
        ("SysReq", 15),
        ("ScrollLock", 16),
    ];

    private static readonly (string Label, int Code)[] FunctionKeyDefs =
    [
        ("F1", 21), ("F2", 22), ("F3", 23), ("F4", 24),
        ("F5", 25), ("F6", 26), ("F7", 27), ("F8", 28),
        ("F9", 29), ("F10", 30), ("F11", 31), ("F12", 32),
    ];

    private readonly AppController _controller = App.Controller;
    private readonly List<FrameworkElement> _navKeyButtons = [];
    private readonly List<FrameworkElement> _fnKeyButtons = [];
    private readonly bool _initialized;
    private bool _syncingControls;
    private int _mouseCols = 6;
    private int _slideCols = 4;
    private int _navKeyCols = 8;
    private int _fnKeyCols = 12;

    public RemoteInputPage()
    {
        InitializeComponent();
        _initialized = true;
        BuildSpecialKeyButtons();

        SensitivitySlider.ValueChanged += OnSensitivityValueChanged;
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

        // Pad header mode toggles reflow below 680px
        if (width < 680)
        {
            Grid.SetRow(PadTitlePanel, 0);
            Grid.SetColumn(PadTitlePanel, 0);
            Grid.SetColumnSpan(PadTitlePanel, 2);

            Grid.SetRow(PadModeButtonsPanel, 1);
            Grid.SetColumn(PadModeButtonsPanel, 0);
            Grid.SetColumnSpan(PadModeButtonsPanel, 2);
        }
        else
        {
            Grid.SetRow(PadTitlePanel, 0);
            Grid.SetColumn(PadTitlePanel, 0);
            Grid.SetColumnSpan(PadTitlePanel, 1);

            Grid.SetRow(PadModeButtonsPanel, 0);
            Grid.SetColumn(PadModeButtonsPanel, 1);
            Grid.SetColumnSpan(PadModeButtonsPanel, 1);
        }

        int nextMouseCols = width >= 720 ? 6 : 3;
        if (nextMouseCols != _mouseCols || MouseButtonsGrid.ColumnDefinitions.Count == 0)
        {
            _mouseCols = nextMouseCols;
            FluentCardBuilder.ApplyResponsiveColumns(
                MouseButtonsGrid,
                [BtnLeftClick, BtnDoubleClick, BtnMiddleClick, BtnRightClick, BtnDragHold, BtnReleaseHold],
                _mouseCols,
                columnSpacing: 6,
                rowSpacing: 6);
        }

        int nextSlideCols = width >= 540 ? 4 : 2;
        if (nextSlideCols != _slideCols || SlideButtonsGrid.ColumnDefinitions.Count == 0)
        {
            _slideCols = nextSlideCols;
            FluentCardBuilder.ApplyResponsiveColumns(
                SlideButtonsGrid,
                [BtnScrollUp, BtnScrollDown, BtnPrevSlide, BtnNextSlide],
                _slideCols,
                columnSpacing: 6,
                rowSpacing: 6);
        }

        int nextNavCols = width >= 780 ? 8 : 4;
        if (nextNavCols != _navKeyCols || NavigationKeysGrid.ColumnDefinitions.Count == 0)
        {
            _navKeyCols = nextNavCols;
            FluentCardBuilder.ApplyResponsiveColumns(
                NavigationKeysGrid,
                _navKeyButtons,
                _navKeyCols,
                columnSpacing: 6,
                rowSpacing: 6);
        }

        int nextFnCols = width >= 780 ? 12 : 6;
        if (nextFnCols != _fnKeyCols || FunctionKeysGrid.ColumnDefinitions.Count == 0)
        {
            _fnKeyCols = nextFnCols;
            FluentCardBuilder.ApplyResponsiveColumns(
                FunctionKeysGrid,
                _fnKeyButtons,
                _fnKeyCols,
                columnSpacing: 6,
                rowSpacing: 6);
        }

        // Screen lock card reflow below 640px
        if (width < 640)
        {
            Grid.SetRow(LockTitlePanel, 0);
            Grid.SetColumn(LockTitlePanel, 0);
            Grid.SetColumnSpan(LockTitlePanel, 2);

            Grid.SetRow(LockButtonsPanel, 1);
            Grid.SetColumn(LockButtonsPanel, 0);
            Grid.SetColumnSpan(LockButtonsPanel, 2);
        }
        else
        {
            Grid.SetRow(LockTitlePanel, 0);
            Grid.SetColumn(LockTitlePanel, 0);
            Grid.SetColumnSpan(LockTitlePanel, 1);

            Grid.SetRow(LockButtonsPanel, 0);
            Grid.SetColumn(LockButtonsPanel, 1);
            Grid.SetColumnSpan(LockButtonsPanel, 1);
        }
    }

    private void BuildSpecialKeyButtons()
    {
        _navKeyButtons.Clear();
        foreach ((string label, int code) in NavigationKeyDefs)
        {
            int capturedCode = code;
            var btn = new Button
            {
                Content = label,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                Padding = new Thickness(8, 5, 8, 5),
                FontSize = 12,
            };
            AutomationProperties.SetName(btn, $"Send {label} key");
            ToolTipService.SetToolTip(btn, $"Send remote {label} key");
            btn.Click += (_, _) => SendSpecialKey(capturedCode);
            _navKeyButtons.Add(btn);
        }

        _fnKeyButtons.Clear();
        foreach ((string label, int code) in FunctionKeyDefs)
        {
            int capturedCode = code;
            var btn = new Button
            {
                Content = label,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                Padding = new Thickness(6, 5, 6, 5),
                FontSize = 12,
            };
            AutomationProperties.SetName(btn, $"Send {label} function key");
            ToolTipService.SetToolTip(btn, $"Send remote {label} key");
            btn.Click += (_, _) => SendSpecialKey(capturedCode);
            _fnKeyButtons.Add(btn);
        }
    }

    private void Render()
    {
        GuiSnapshot? snap = _controller.Snapshot;
        if (_controller.ConnectionKind != DaemonConnectionKind.Running || snap is null)
        {
            WorkspaceContainer.Visibility = Visibility.Collapsed;
            EmptyGuardCard.Title = "Daemon Not Running";
            EmptyGuardCard.Description = "Start the daemon to control a remote cursor, keyboard, presentation slides, or screen lock.";
            EmptyGuardCard.ActionText = "Start Daemon";
            EmptyGuardCard.Visibility = Visibility.Visible;
            return;
        }

        PairedDevice? device = _controller.ConnectedActiveDevice;
        if (device is null)
        {
            WorkspaceContainer.Visibility = Visibility.Collapsed;
            EmptyGuardCard.Title = "No Connected Device Selected";
            EmptyGuardCard.Description = "Connect a paired device to send mouse, keyboard, presentation, and screen lock commands.";
            EmptyGuardCard.ActionText = string.Empty;
            EmptyGuardCard.Visibility = Visibility.Visible;
            return;
        }

        EmptyGuardCard.Visibility = Visibility.Collapsed;
        WorkspaceContainer.Visibility = Visibility.Visible;

        bool advanced = _controller.AdvancedMode;
        DeviceTelemetry? tel = snap.TelemetryFor(device.DeviceId);

        bool laser = _controller.PresenterMode;
        PadCardTitleText.Text = laser ? "Presentation Laser Pointer" : "Virtual Touchpad";
        PadCardSubText.Text = laser
            ? "Drag across the pad to steer the presentation laser pointer on the remote screen"
            : "Drag to move the remote cursor, tap to click, or two-finger / wheel scroll";
        TrackpadModeButton.IsChecked = !laser;
        LaserModeButton.IsChecked = laser;
        StopLaserButton.Visibility = laser ? Visibility.Visible : Visibility.Collapsed;

        KeyboardSubtitleText.Text = advanced
            ? "Send UTF-8 text, modifier chords, and KDE Connect SpecialKeysMap (1..32)"
            : "Type text, hold modifier keys, or send navigation and function keys";
        LockSubtitleText.Text = advanced
            ? "Lock or unlock the remote session screen via kdeconnect.lock.request"
            : "Lock or unlock the remote session screen";

        double sens = Math.Clamp(_controller.Prefs.TouchpadSensitivity, 0.25f, 5.0f);
        PadSurface.IsPresenterMode = laser;
        PadSurface.Sensitivity = sens;
        SensitivityValueText.Text = $"{sens:0.00}x";

        bool kbReady = tel?.RemoteKeyboardReady == true;
        KeyboardReadyPill.Text = kbReady ? "Keyboard active" : "Ready";
        KeyboardReadyPill.Tone = kbReady ? StatusTone.Success : StatusTone.Neutral;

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
                LockStatusPill.Text = "Locked";
                LockStatusPill.Tone = StatusTone.Warning;
                break;
            case false:
                LockStatusPill.Text = "Unlocked";
                LockStatusPill.Tone = StatusTone.Success;
                break;
            default:
                LockStatusPill.Text = "Unreported";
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
                "Stopped remote laser pointer.",
                refreshAfter: false);
        }
    }

    private void OnSensitivityValueChanged(object sender, RangeBaseValueChangedEventArgs e)
    {
        if (!_initialized || _syncingControls)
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
