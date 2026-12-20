using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.UI;

namespace Handfast.WinUI.Controls;

/// <summary>
/// Four-bar cellular signal strength meter paired with a SIM / network type label.
/// </summary>
public sealed partial class SignalBarsControl : UserControl
{
    public static readonly DependencyProperty BarsProperty =
        DependencyProperty.Register(
            nameof(Bars),
            typeof(int),
            typeof(SignalBarsControl),
            new PropertyMetadata(0, OnVisualPropertyChanged));

    public static readonly DependencyProperty NetworkLabelProperty =
        DependencyProperty.Register(
            nameof(NetworkLabel),
            typeof(string),
            typeof(SignalBarsControl),
            new PropertyMetadata(string.Empty, OnVisualPropertyChanged));

    private (ElementTheme Theme, int Bars, string Label)? _appliedState;

    public SignalBarsControl()
    {
        InitializeComponent();
        ActualThemeChanged += (_, _) => ApplyVisuals();
        Loaded += (_, _) => ApplyVisuals();
    }

    public int Bars
    {
        get => (int)GetValue(BarsProperty);
        set => SetValue(BarsProperty, value);
    }

    public string NetworkLabel
    {
        get => (string)GetValue(NetworkLabelProperty);
        set => SetValue(NetworkLabelProperty, value);
    }

    private static void OnVisualPropertyChanged(DependencyObject d, DependencyPropertyChangedEventArgs e)
    {
        if (d is SignalBarsControl control)
        {
            control.ApplyVisuals();
        }
    }

    private void ApplyVisuals()
    {
        ElementTheme theme = ActualTheme;
        int clamped = Math.Clamp(Bars, 0, 4);
        string trimmed = (NetworkLabel ?? string.Empty).Trim();

        var stateKey = (theme, clamped, trimmed);
        if (_appliedState == stateKey)
        {
            return;
        }
        _appliedState = stateKey;

        StatusTone tone = SemanticPalette.SignalTone(clamped);
        var colors = SemanticPalette.Resolve(tone, theme);
        bool dark = theme != ElementTheme.Light;

        SolidColorBrush activeBrush = SemanticPalette.Brush(colors.Foreground);
        SolidColorBrush inactiveBrush = SemanticPalette.IsHighContrast
            ? SemanticPalette.LayerFillBrush(theme)
            : SemanticPalette.Brush(
                dark ? Color.FromArgb(72, 148, 163, 184) : Color.FromArgb(88, 71, 85, 105));

        Bar1.Background = clamped >= 1 ? activeBrush : inactiveBrush;
        Bar2.Background = clamped >= 2 ? activeBrush : inactiveBrush;
        Bar3.Background = clamped >= 3 ? activeBrush : inactiveBrush;
        Bar4.Background = clamped >= 4 ? activeBrush : inactiveBrush;

        string label = !string.IsNullOrEmpty(trimmed)
            ? trimmed
            : (clamped == 0 ? "No Signal" : "Cellular");
        NetworkText.Text = label;
        NetworkText.Foreground = clamped > 0
            ? SemanticPalette.PrimaryTextBrush(theme)
            : activeBrush;

        string a11yLabel = $"{label}, {clamped} of 4 signal bars";
        AutomationProperties.SetName(this, a11yLabel);
        ToolTipService.SetToolTip(this, a11yLabel);
    }
}
