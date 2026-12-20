using Microsoft.UI.Xaml;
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
        int clamped = Math.Clamp(Bars, 0, 4);
        StatusTone tone = SemanticPalette.SignalTone(clamped);
        var colors = SemanticPalette.Resolve(tone, ActualTheme);
        bool dark = ActualTheme != ElementTheme.Light;

        var activeBrush = new SolidColorBrush(colors.Foreground);
        var inactiveBrush = new SolidColorBrush(
            dark ? Color.FromArgb(72, 148, 163, 184) : Color.FromArgb(72, 100, 116, 139));

        Bar1.Background = clamped >= 1 ? activeBrush : inactiveBrush;
        Bar2.Background = clamped >= 2 ? activeBrush : inactiveBrush;
        Bar3.Background = clamped >= 3 ? activeBrush : inactiveBrush;
        Bar4.Background = clamped >= 4 ? activeBrush : inactiveBrush;

        string trimmed = (NetworkLabel ?? string.Empty).Trim();
        NetworkText.Text = !string.IsNullOrEmpty(trimmed)
            ? trimmed
            : (clamped == 0 ? "No Signal" : "Cellular");
        NetworkText.Foreground = new SolidColorBrush(
            clamped > 0
                ? (dark ? Color.FromArgb(255, 241, 245, 249) : Color.FromArgb(255, 15, 23, 42))
                : colors.Foreground);
    }
}
