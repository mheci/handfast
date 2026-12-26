using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using System.Runtime.CompilerServices;
using Windows.Foundation;
using Windows.System;
using Windows.UI;

namespace Handfast.WinUI.Controls;

/// <summary>
/// Logical remote mouse click actions emitted by <see cref="TouchpadSurface"/>.
/// </summary>
public enum TouchpadClickKind
{
    Single,
    Double,
    Middle,
    Right,
}

/// <summary>
/// Pure sub-pixel accumulator preserving fractional pointer and wheel remainders
/// across frames while suppressing tap-to-click after a drag gesture (&gt;= 4 DIPs).
/// </summary>
public sealed class TouchpadAccumulator
{
    private double _accumX;
    private double _accumY;
    private double _scrollAccumX;
    private double _scrollAccumY;

    public double DragDistance { get; private set; }

    public void BeginGesture()
    {
        DragDistance = 0.0;
        _accumX = 0.0;
        _accumY = 0.0;
    }

    public void EndGesture()
    {
        DragDistance = 0.0;
        _accumX = 0.0;
        _accumY = 0.0;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public (int Dx, int Dy)? AccumulateMove(double rawDx, double rawDy, double sensitivity)
    {
        if (!double.IsFinite(rawDx + rawDy))
        {
            return null;
        }

        double scale = (sensitivity >= 0.1 && sensitivity <= 10.0)
            ? sensitivity
            : (double.IsFinite(sensitivity) ? (sensitivity < 0.1 ? 0.1 : 10.0) : 1.5);

        double ax = _accumX + (rawDx * scale);
        double ay = _accumY + (rawDy * scale);
        if (DragDistance < 4.0)
        {
            DragDistance += Math.Sqrt((rawDx * rawDx) + (rawDy * rawDy));
        }

        int dx = (int)ax;
        int dy = (int)ay;
        _accumX = ax - dx;
        _accumY = ay - dy;

        return (dx != 0 || dy != 0) ? (dx, dy) : null;
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    public (int Dx, int Dy)? AccumulateScroll(double rawDx, double rawDy)
    {
        if (!double.IsFinite(rawDx + rawDy))
        {
            return null;
        }

        double sx = _scrollAccumX + rawDx;
        double sy = _scrollAccumY + rawDy;

        int dx = (int)sx;
        int dy = (int)sy;
        _scrollAccumX = sx - dx;
        _scrollAccumY = sy - dy;

        return (dx != 0 || dy != 0) ? (dx, dy) : null;
    }
}

/// <summary>
/// Pointer-captured sub-pixel virtual trackpad and presentation laser surface.
/// </summary>
public sealed partial class TouchpadSurface : UserControl
{
    public static readonly DependencyProperty SensitivityProperty =
        DependencyProperty.Register(
            nameof(Sensitivity),
            typeof(double),
            typeof(TouchpadSurface),
            new PropertyMetadata(1.5, OnVisualPropertyChanged));

    public static readonly DependencyProperty IsPresenterModeProperty =
        DependencyProperty.Register(
            nameof(IsPresenterMode),
            typeof(bool),
            typeof(TouchpadSurface),
            new PropertyMetadata(false, OnVisualPropertyChanged));

    private const long HudThrottleMs = 50; // 20 Hz max HUD text layout rate during drags/scrolls
    private readonly TouchpadAccumulator _accumulator = new();
    private uint? _capturedPointerId;
    private Point _lastPos;
    private (int Mx, int My)? _lastPresenterPos;
    private bool _hovered;
    private PointerUpdateKind _pressedKind = PointerUpdateKind.Other;
    private DateTimeOffset _lastPrimaryTapTime = DateTimeOffset.MinValue;
    private Point _lastPrimaryTapPos;
    private long _lastHudUpdateTickMs;

    public TouchpadSurface()
    {
        InitializeComponent();
        ActualThemeChanged += (_, _) => ApplyVisuals();
        Loaded += (_, _) => ApplyVisuals();
    }

    public event EventHandler<(int Dx, int Dy)>? PointerDeltaMoved;
    public event EventHandler<(int DxMilli, int DyMilli)>? PresenterDeltaMoved;
    public event EventHandler<TouchpadClickKind>? PadClicked;
    public event EventHandler<(int Dx, int Dy)>? ScrollDeltaMoved;

    public double Sensitivity
    {
        get => (double)GetValue(SensitivityProperty);
        set => SetValue(SensitivityProperty, value);
    }

    public bool IsPresenterMode
    {
        get => (bool)GetValue(IsPresenterModeProperty);
        set => SetValue(IsPresenterModeProperty, value);
    }

    private static void OnVisualPropertyChanged(DependencyObject d, DependencyPropertyChangedEventArgs e)
    {
        if (d is TouchpadSurface pad)
        {
            pad._lastPresenterPos = null;
            pad.ApplyVisuals();
        }
    }

    private void OnPadPointerEntered(object sender, PointerRoutedEventArgs e)
    {
        _hovered = true;
        UpdateReticle(e.GetCurrentPoint(PadBorder).Position, active: _capturedPointerId.HasValue);
        ApplyVisuals();
    }

    private void OnPadPointerExited(object sender, PointerRoutedEventArgs e)
    {
        _hovered = false;
        if (!_capturedPointerId.HasValue)
        {
            HideReticle();
        }
        ApplyVisuals();
    }

    private void OnPadPointerPressed(object sender, PointerRoutedEventArgs e)
    {
        PointerPoint pt = e.GetCurrentPoint(PadBorder);
        _capturedPointerId = e.Pointer.PointerId;
        _lastPos = pt.Position;
        _pressedKind = pt.Properties.PointerUpdateKind;
        _accumulator.BeginGesture();
        _lastHudUpdateTickMs = 0;
        _lastPresenterPos = ComputeNormalizedMilli(pt.Position);
        PadBorder.CapturePointer(e.Pointer);
        UpdateReticle(pt.Position, active: true);
        ApplyVisuals();
        e.Handled = true;
    }

    private void OnPadPointerMoved(object sender, PointerRoutedEventArgs e)
    {
        PointerPoint pt = e.GetCurrentPoint(PadBorder);
        Point pos = pt.Position;

        if (_capturedPointerId == e.Pointer.PointerId)
        {
            double rawDx = pos.X - _lastPos.X;
            double rawDy = pos.Y - _lastPos.Y;
            _lastPos = pos;

            if (IsPresenterMode)
            {
                _ = _accumulator.AccumulateMove(rawDx, rawDy, 1.0);
                (int mx, int my) = ComputeNormalizedMilli(pos);
                if (_lastPresenterPos is (int px, int py))
                {
                    int dxMilli = Math.Clamp(mx - px, -1000, 1000);
                    int dyMilli = Math.Clamp(my - py, -1000, 1000);
                    if (dxMilli != 0 || dyMilli != 0)
                    {
                        PresenterDeltaMoved?.Invoke(this, (dxMilli, dyMilli));
                    }
                }
                _lastPresenterPos = (mx, my);
                long now = Environment.TickCount64;
                if ((now - _lastHudUpdateTickMs) >= HudThrottleMs)
                {
                    _lastHudUpdateTickMs = now;
                    HudText.Text = $"LASER {mx / 10.0:0.0}%, {my / 10.0:0.0}%";
                }
            }
            else
            {
                if (_accumulator.AccumulateMove(rawDx, rawDy, Sensitivity) is (int dx, int dy))
                {
                    PointerDeltaMoved?.Invoke(this, (dx, dy));
                    long now = Environment.TickCount64;
                    if ((now - _lastHudUpdateTickMs) >= HudThrottleMs)
                    {
                        _lastHudUpdateTickMs = now;
                        HudText.Text = $"MOVE dx={dx:+#;-#;0} dy={dy:+#;-#;0}";
                    }
                }
            }

            UpdateReticle(pos, active: true);
            e.Handled = true;
        }
        else if (_hovered)
        {
            UpdateReticle(pos, active: false);
        }
    }

    private void OnPadPointerReleased(object sender, PointerRoutedEventArgs e)
    {
        if (_capturedPointerId != e.Pointer.PointerId)
        {
            return;
        }

        PointerPoint pt = e.GetCurrentPoint(PadBorder);
        double dragged = _accumulator.DragDistance;
        PadBorder.ReleasePointerCapture(e.Pointer);
        _capturedPointerId = null;
        _lastPresenterPos = null;
        _accumulator.EndGesture();

        if (!IsPresenterMode && dragged < 4.0)
        {
            PointerUpdateKind releaseKind = pt.Properties.PointerUpdateKind;
            if (_pressedKind == PointerUpdateKind.RightButtonPressed
                || releaseKind == PointerUpdateKind.RightButtonReleased)
            {
                PadClicked?.Invoke(this, TouchpadClickKind.Right);
                HudText.Text = "RIGHT CLICK";
            }
            else if (_pressedKind == PointerUpdateKind.MiddleButtonPressed
                || releaseKind == PointerUpdateKind.MiddleButtonReleased)
            {
                PadClicked?.Invoke(this, TouchpadClickKind.Middle);
                HudText.Text = "MIDDLE CLICK";
            }
            else
            {
                DateTimeOffset now = DateTimeOffset.UtcNow;
                double distFromLastTap = Math.Sqrt(
                    Math.Pow(pt.Position.X - _lastPrimaryTapPos.X, 2) +
                    Math.Pow(pt.Position.Y - _lastPrimaryTapPos.Y, 2));

                if ((now - _lastPrimaryTapTime).TotalMilliseconds <= 320.0 && distFromLastTap <= 8.0)
                {
                    _lastPrimaryTapTime = DateTimeOffset.MinValue;
                    PadClicked?.Invoke(this, TouchpadClickKind.Double);
                    HudText.Text = "DOUBLE CLICK";
                }
                else
                {
                    _lastPrimaryTapTime = now;
                    _lastPrimaryTapPos = pt.Position;
                    PadClicked?.Invoke(this, TouchpadClickKind.Single);
                    HudText.Text = "LEFT CLICK";
                }
            }
        }

        if (_hovered)
        {
            UpdateReticle(pt.Position, active: false);
        }
        else
        {
            HideReticle();
        }
        ApplyVisuals();
        e.Handled = true;
    }

    private void OnPadPointerCanceled(object sender, PointerRoutedEventArgs e) => ResetCapture();

    private void OnPadPointerCaptureLost(object sender, PointerRoutedEventArgs e) => ResetCapture();

    private void OnPadKeyDown(object sender, KeyRoutedEventArgs e)
    {
        bool shift = InputKeyboardSource
            .GetKeyStateForCurrentThread(VirtualKey.Shift)
            .HasFlag(Windows.UI.Core.CoreVirtualKeyStates.Down);
        int step = shift ? 32 : 10;

        switch (e.Key)
        {
            case VirtualKey.Left:
                EmitKeyboardMove(-step, 0);
                e.Handled = true;
                break;
            case VirtualKey.Right:
                EmitKeyboardMove(step, 0);
                e.Handled = true;
                break;
            case VirtualKey.Up:
                EmitKeyboardMove(0, -step);
                e.Handled = true;
                break;
            case VirtualKey.Down:
                EmitKeyboardMove(0, step);
                e.Handled = true;
                break;
            case VirtualKey.PageUp when !IsPresenterMode:
                ScrollDeltaMoved?.Invoke(this, (0, 3));
                HudText.Text = "SCROLL dy=+3";
                e.Handled = true;
                break;
            case VirtualKey.PageDown when !IsPresenterMode:
                ScrollDeltaMoved?.Invoke(this, (0, -3));
                HudText.Text = "SCROLL dy=-3";
                e.Handled = true;
                break;
            case VirtualKey.Enter or VirtualKey.Space when !IsPresenterMode:
                PadClicked?.Invoke(this, TouchpadClickKind.Single);
                HudText.Text = "LEFT CLICK";
                e.Handled = true;
                break;
            case VirtualKey.Application when !IsPresenterMode:
            case VirtualKey.F10 when shift && !IsPresenterMode:
                PadClicked?.Invoke(this, TouchpadClickKind.Right);
                HudText.Text = "RIGHT CLICK";
                e.Handled = true;
                break;
        }
    }

    private void EmitKeyboardMove(int dx, int dy)
    {
        if (IsPresenterMode)
        {
            int mx = dx * 2;
            int my = dy * 2;
            PresenterDeltaMoved?.Invoke(this, (mx, my));
            HudText.Text = $"LASER {mx:+#;-#;0}, {my:+#;-#;0}";
        }
        else
        {
            PointerDeltaMoved?.Invoke(this, (dx, dy));
            HudText.Text = $"MOVE dx={dx:+#;-#;0} dy={dy:+#;-#;0}";
        }
    }

    private void OnPadPointerWheelChanged(object sender, PointerRoutedEventArgs e)
    {
        if (IsPresenterMode)
        {
            return;
        }

        PointerPoint pt = e.GetCurrentPoint(PadBorder);
        int delta = pt.Properties.MouseWheelDelta;
        bool horizontal = pt.Properties.IsHorizontalMouseWheel;
        double steps = (delta / 120.0) * 3.0;
        double rawDx = horizontal ? steps : 0.0;
        double rawDy = horizontal ? 0.0 : steps;

        if (_accumulator.AccumulateScroll(rawDx, rawDy) is (int dx, int dy))
        {
            ScrollDeltaMoved?.Invoke(this, (dx, dy));
            long now = Environment.TickCount64;
            if ((now - _lastHudUpdateTickMs) >= HudThrottleMs)
            {
                _lastHudUpdateTickMs = now;
                HudText.Text = $"SCROLL dx={dx:+#;-#;0} dy={dy:+#;-#;0}";
            }
            e.Handled = true;
        }
    }

    private void ResetCapture()
    {
        _capturedPointerId = null;
        _lastPresenterPos = null;
        _accumulator.EndGesture();
        if (!_hovered)
        {
            HideReticle();
        }
        ApplyVisuals();
    }

    private (int Mx, int My) ComputeNormalizedMilli(Point pos)
    {
        double w = Math.Max(1.0, PadBorder.ActualWidth);
        double h = Math.Max(1.0, PadBorder.ActualHeight);
        double nx = Math.Clamp(pos.X / w, 0.0, 1.0);
        double ny = Math.Clamp(pos.Y / h, 0.0, 1.0);
        return ((int)Math.Round(nx * 1000.0), (int)Math.Round(ny * 1000.0));
    }

    private void UpdateReticle(Point pos, bool active)
    {
        double x = Math.Clamp(pos.X, 4.0, Math.Max(4.0, PadBorder.ActualWidth - 4.0));
        double y = Math.Clamp(pos.Y, 4.0, Math.Max(4.0, PadBorder.ActualHeight - 4.0));

        Canvas.SetLeft(ReticleDot, x - 4.0);
        Canvas.SetTop(ReticleDot, y - 4.0);
        ReticleDot.Visibility = Visibility.Visible;

        if (active || IsPresenterMode)
        {
            Canvas.SetLeft(ReticleRing, x - 13.0);
            Canvas.SetTop(ReticleRing, y - 13.0);
            ReticleRing.Visibility = Visibility.Visible;
        }
        else
        {
            ReticleRing.Visibility = Visibility.Collapsed;
        }
    }

    private void HideReticle()
    {
        ReticleDot.Visibility = Visibility.Collapsed;
        ReticleRing.Visibility = Visibility.Collapsed;
    }

    private void ApplyVisuals()
    {
        bool hc = SemanticPalette.IsHighContrast;
        bool dark = ActualTheme != ElementTheme.Light;
        bool active = _capturedPointerId.HasValue;
        StatusTone activeTone = IsPresenterMode ? StatusTone.Danger : StatusTone.Accent;
        var accent = SemanticPalette.Resolve(activeTone, ActualTheme);

        SolidColorBrush accentFg = SemanticPalette.Brush(accent.Foreground);
        SolidColorBrush accentBg = SemanticPalette.Brush(accent.Background);

        PadBorder.Background = hc
            ? SemanticPalette.LayerFillBrush(ActualTheme)
            : SemanticPalette.Brush(
                dark ? Color.FromArgb(185, 11, 16, 26) : Color.FromArgb(225, 241, 245, 249));
        PadBorder.BorderBrush = active
            ? accentFg
            : (hc
                ? SemanticPalette.CardStrokeBrush(ActualTheme)
                : SemanticPalette.Brush(_hovered
                    ? (dark ? Color.FromArgb(155, 148, 163, 184) : Color.FromArgb(165, 71, 85, 105))
                    : (dark ? Color.FromArgb(78, 148, 163, 184) : Color.FromArgb(105, 100, 116, 139))));

        SolidColorBrush gridBrush = hc
            ? SemanticPalette.CardStrokeBrush(ActualTheme)
            : SemanticPalette.Brush(
                dark ? Color.FromArgb(30, 148, 163, 184) : Color.FromArgb(36, 71, 85, 105));
        GridV1.BorderBrush = gridBrush;
        GridV2.BorderBrush = gridBrush;
        GridH1.BorderBrush = gridBrush;
        GridH2.BorderBrush = gridBrush;

        HintTitleText.Text = IsPresenterMode
            ? "Drag across pad to steer remote presentation laser"
            : "Drag to move remote cursor";
        HintSubText.Text = IsPresenterMode
            ? "Emits normalized milli-deltas (-1000..1000) via kdeconnect.presenter"
            : "Tap = Left Click   •   Double-Tap = Double Click   •   Right-Click   •   Mouse Wheel = Remote Scroll";

        HintTitleText.Foreground = hc
            ? SemanticPalette.PrimaryTextBrush(ActualTheme)
            : SemanticPalette.Brush(
                dark ? Color.FromArgb(215, 226, 232, 240) : Color.FromArgb(240, 15, 23, 42));
        HintSubText.Foreground = hc
            ? SemanticPalette.SecondaryTextBrush(ActualTheme)
            : SemanticPalette.Brush(
                dark ? Color.FromArgb(205, 148, 163, 184) : Color.FromArgb(230, 51, 65, 85));
        HintStack.Opacity = active ? 0.35 : 0.96;

        HudBadge.Background = accentBg;
        HudBadge.BorderBrush = SemanticPalette.Brush(accent.Border);
        HudText.Foreground = accentFg;
        if (!active && (HudText.Text == "IDLE" || string.IsNullOrEmpty(HudText.Text)))
        {
            HudText.Text = IsPresenterMode ? "LASER READY" : $"{Sensitivity:0.00}x TRACKPAD";
        }

        ReticleDot.Fill = accentFg;
        ReticleRing.Stroke = accentFg;
        ReticleRing.Fill = accentBg;

        string padName = IsPresenterMode
            ? "Presentation laser pointer surface (drag or use arrow keys to steer)"
            : "Virtual remote touchpad (drag or use arrow keys to move, Enter to click)";
        AutomationProperties.SetName(this, padName);
        ToolTipService.SetToolTip(this, padName);
    }
}
