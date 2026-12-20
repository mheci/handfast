using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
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

    private (ElementTheme Theme, int Charge, bool IsCharging)? _appliedState;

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
        ElementTheme theme = ActualTheme;
        int rawCharge = Charge;
        bool charging = IsCharging;

        var stateKey = (theme, rawCharge, charging);
        if (_appliedState == stateKey)
        {
            return;
        }
        _appliedState = stateKey;

        int? validCharge = rawCharge is >= 0 and <= 100 ? rawCharge : (rawCharge > 100 ? 100 : null);
        StatusTone tone = SemanticPalette.BatteryTone(validCharge, charging);
        var colors = SemanticPalette.Resolve(tone, theme);
        bool dark = theme != ElementTheme.Light;

        Color frameColor = validCharge.HasValue
            ? colors.Border
            : (SemanticPalette.IsHighContrast
                ? colors.Foreground
                : (dark ? Color.FromArgb(135, 148, 163, 184) : Color.FromArgb(140, 71, 85, 105)));

        SolidColorBrush frameBrush = SemanticPalette.Brush(frameColor);
        SolidColorBrush fgBrush = SemanticPalette.Brush(colors.Foreground);
        ChassisBorder.BorderBrush = frameBrush;
        ChassisBorder.Background = SemanticPalette.IsHighContrast
            ? SemanticPalette.LayerFillBrush(theme)
            : SemanticPalette.Brush(
                dark ? Color.FromArgb(64, 15, 23, 42) : Color.FromArgb(36, 148, 163, 184));
        TerminalNub.Background = frameBrush;

        const double maxInnerWidth = 21.6;
        string a11yLabel;
        if (validCharge is int pct)
        {
            FillBar.Width = Math.Max(2.0, maxInnerWidth * (pct / 100.0));
            FillBar.Background = fgBrush;
            FillBar.Visibility = Visibility.Visible;
            ChargeText.Text = $"{pct}%";
            ChargeText.Foreground = SemanticPalette.PrimaryTextBrush(theme);
            a11yLabel = charging ? $"Battery {pct} percent, charging" : $"Battery {pct} percent";
        }
        else
        {
            FillBar.Width = 0;
            FillBar.Visibility = Visibility.Collapsed;
            ChargeText.Text = "Battery N/A";
            ChargeText.Foreground = fgBrush;
            a11yLabel = "Battery level not reported";
        }

        BoltIcon.Foreground = fgBrush;
        BoltIcon.Visibility = charging ? Visibility.Visible : Visibility.Collapsed;
        AutomationProperties.SetName(this, a11yLabel);
        ToolTipService.SetToolTip(this, a11yLabel);
    }
}
