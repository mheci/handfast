using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.UI;

namespace Handfast.WinUI.Controls;

/// <summary>
/// Vector battery level gauge with semantic low-battery and charging indicators.
/// </summary>
public sealed partial class BatteryGauge : UserControl
{
    public static readonly DependencyProperty ChargeProperty =
        DependencyProperty.Register(
            nameof(Charge),
            typeof(int),
            typeof(BatteryGauge),
            new PropertyMetadata(-1, OnVisualPropertyChanged));

    public static readonly DependencyProperty IsChargingProperty =
        DependencyProperty.Register(
            nameof(IsCharging),
            typeof(bool),
            typeof(BatteryGauge),
            new PropertyMetadata(false, OnVisualPropertyChanged));

    public BatteryGauge()
    {
        InitializeComponent();
        ActualThemeChanged += (_, _) => ApplyVisuals();
        Loaded += (_, _) => ApplyVisuals();
    }

    /// <summary>
    /// Charge percentage (<c>0..100</c>), or <c>-1</c> when unreported.
    /// </summary>
    public int Charge
    {
        get => (int)GetValue(ChargeProperty);
        set => SetValue(ChargeProperty, value);
    }

    public bool IsCharging
    {
        get => (bool)GetValue(IsChargingProperty);
        set => SetValue(IsChargingProperty, value);
    }

    private static void OnVisualPropertyChanged(DependencyObject d, DependencyPropertyChangedEventArgs e)
    {
        if (d is BatteryGauge gauge)
        {
            gauge.ApplyVisuals();
        }
    }

    private void ApplyVisuals()
    {
        int? validCharge = Charge is >= 0 and <= 100 ? Charge : (Charge > 100 ? 100 : null);
        StatusTone tone = SemanticPalette.BatteryTone(validCharge, IsCharging);
        var colors = SemanticPalette.Resolve(tone, ActualTheme);
        bool dark = ActualTheme != ElementTheme.Light;

        Color frameColor = validCharge.HasValue
            ? colors.Border
            : (dark ? Color.FromArgb(120, 148, 163, 184) : Color.FromArgb(120, 100, 116, 139));

        SolidColorBrush frameBrush = SemanticPalette.Brush(frameColor);
        SolidColorBrush fgBrush = SemanticPalette.Brush(colors.Foreground);
        ChassisBorder.BorderBrush = frameBrush;
        ChassisBorder.Background = SemanticPalette.Brush(
            dark ? Color.FromArgb(64, 15, 23, 42) : Color.FromArgb(30, 148, 163, 184));
        TerminalNub.Background = frameBrush;

        const double maxInnerWidth = 21.6;
        if (validCharge is int pct)
        {
            FillBar.Width = Math.Max(2.0, maxInnerWidth * (pct / 100.0));
            FillBar.Background = fgBrush;
            FillBar.Visibility = Visibility.Visible;
            ChargeText.Text = $"{pct}%";
            ChargeText.Foreground = SemanticPalette.PrimaryTextBrush(ActualTheme);
        }
        else
        {
            FillBar.Width = 0;
            FillBar.Visibility = Visibility.Collapsed;
            ChargeText.Text = "Battery N/A";
            ChargeText.Foreground = fgBrush;
        }

        BoltIcon.Foreground = fgBrush;
        BoltIcon.Visibility = IsCharging ? Visibility.Visible : Visibility.Collapsed;
    }
}
