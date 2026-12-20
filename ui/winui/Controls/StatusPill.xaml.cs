using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.UI;

namespace Handfast.WinUI.Controls;

/// <summary>
/// Semantic severity and accent tones shared across status pills, gauges, and callout banners.
/// </summary>
public enum StatusTone
{
    Neutral,
    Accent,
    Info,
    Success,
    Warning,
    Danger,
}

/// <summary>
/// Semantic palette colors resolved for Dark and Light Windows 11 themes.
/// </summary>
public static class SemanticPalette
{
    public readonly record struct ToneColors(Color Background, Color Border, Color Foreground);

    public static ToneColors Resolve(StatusTone tone, ElementTheme actualTheme)
    {
        bool dark = actualTheme != ElementTheme.Light;
        return (tone, dark) switch
        {
            (StatusTone.Accent, true) => new(
                Color.FromArgb(46, 20, 184, 166),
                Color.FromArgb(145, 45, 212, 191),
                Color.FromArgb(255, 94, 234, 212)),
            (StatusTone.Accent, false) => new(
                Color.FromArgb(32, 13, 148, 136),
                Color.FromArgb(135, 13, 148, 136),
                Color.FromArgb(255, 15, 118, 110)),

            (StatusTone.Info, true) => new(
                Color.FromArgb(44, 56, 189, 248),
                Color.FromArgb(135, 56, 189, 248),
                Color.FromArgb(255, 125, 211, 252)),
            (StatusTone.Info, false) => new(
                Color.FromArgb(30, 2, 132, 199),
                Color.FromArgb(125, 2, 132, 199),
                Color.FromArgb(255, 3, 105, 161)),

            (StatusTone.Success, true) => new(
                Color.FromArgb(44, 16, 185, 129),
                Color.FromArgb(140, 52, 211, 153),
                Color.FromArgb(255, 110, 231, 183)),
            (StatusTone.Success, false) => new(
                Color.FromArgb(32, 5, 150, 105),
                Color.FromArgb(135, 5, 150, 105),
                Color.FromArgb(255, 4, 120, 87)),

            (StatusTone.Warning, true) => new(
                Color.FromArgb(48, 245, 158, 11),
                Color.FromArgb(150, 251, 191, 36),
                Color.FromArgb(255, 252, 211, 77)),
            (StatusTone.Warning, false) => new(
                Color.FromArgb(36, 217, 119, 6),
                Color.FromArgb(140, 217, 119, 6),
                Color.FromArgb(255, 180, 83, 9)),

            (StatusTone.Danger, true) => new(
                Color.FromArgb(48, 244, 63, 94),
                Color.FromArgb(150, 251, 113, 133),
                Color.FromArgb(255, 253, 164, 175)),
            (StatusTone.Danger, false) => new(
                Color.FromArgb(32, 225, 29, 72),
                Color.FromArgb(135, 225, 29, 72),
                Color.FromArgb(255, 190, 18, 60)),

            (_, true) => new(
                Color.FromArgb(38, 148, 163, 184),
                Color.FromArgb(92, 148, 163, 184),
                Color.FromArgb(255, 203, 213, 225)),
            (_, false) => new(
                Color.FromArgb(28, 100, 116, 139),
                Color.FromArgb(92, 100, 116, 139),
                Color.FromArgb(255, 71, 85, 105)),
        };
    }

    public static StatusTone ConnectionTone(bool connected, bool paired)
    {
        if (connected && paired)
        {
            return StatusTone.Success;
        }
        if (connected)
        {
            return StatusTone.Info;
        }
        return StatusTone.Neutral;
    }

    public static StatusTone BatteryTone(int? charge, bool charging)
    {
        if (charging)
        {
            return StatusTone.Accent;
        }
        return charge switch
        {
            null or < 0 => StatusTone.Neutral,
            <= 15 => StatusTone.Danger,
            <= 35 => StatusTone.Warning,
            _ => StatusTone.Success,
        };
    }

    public static StatusTone SignalTone(int bars) =>
        bars switch
        {
            <= 0 => StatusTone.Neutral,
            1 => StatusTone.Danger,
            2 => StatusTone.Warning,
            _ => StatusTone.Success,
        };

    [ThreadStatic]
    private static Dictionary<uint, SolidColorBrush>? t_brushCache;

    /// <summary>
    /// Return a UI-thread cached <see cref="SolidColorBrush"/> singleton for <paramref name="color"/>,
    /// eliminating per-frame and per-pointer-event WinRT COM RCW allocations.
    /// </summary>
    public static SolidColorBrush Brush(Color color)
    {
        Dictionary<uint, SolidColorBrush> cache = t_brushCache ??= new Dictionary<uint, SolidColorBrush>(32);
        uint key = ((uint)color.A << 24) | ((uint)color.R << 16) | ((uint)color.G << 8) | color.B;
        if (!cache.TryGetValue(key, out SolidColorBrush? brush))
        {
            brush = new SolidColorBrush(color);
            cache[key] = brush;
        }
        return brush;
    }

    public static SolidColorBrush TransparentBrush() =>
        Brush(Color.FromArgb(0, 0, 0, 0));

    public static SolidColorBrush CardStrokeBrush(ElementTheme actualTheme) =>
        Brush(actualTheme == ElementTheme.Light
            ? Color.FromArgb(32, 15, 23, 42)
            : Color.FromArgb(36, 255, 255, 255));

    public static SolidColorBrush LayerFillBrush(ElementTheme actualTheme) =>
        Brush(actualTheme == ElementTheme.Light
            ? Color.FromArgb(140, 255, 255, 255)
            : Color.FromArgb(20, 255, 255, 255));

    public static SolidColorBrush PrimaryTextBrush(ElementTheme actualTheme) =>
        Brush(actualTheme == ElementTheme.Light
            ? Color.FromArgb(255, 15, 23, 42)
            : Color.FromArgb(255, 241, 245, 249));

    public static SolidColorBrush SecondaryTextBrush(ElementTheme actualTheme) =>
        Brush(actualTheme == ElementTheme.Light
            ? Color.FromArgb(255, 71, 85, 105)
            : Color.FromArgb(255, 148, 163, 184));

    public static SolidColorBrush SuccessBrush(ElementTheme actualTheme) =>
        Brush(Resolve(StatusTone.Success, actualTheme).Foreground);

    public static SolidColorBrush CriticalBrush(ElementTheme actualTheme) =>
        Brush(Resolve(StatusTone.Danger, actualTheme).Foreground);

    /// <summary>
    /// Windows 11 Settings visual restraint: only actionable warnings and errors
    /// render a tinted badge capsule; healthy/normal/neutral states render as
    /// understated secondary text with an optional subtle 6px indicator dot.
    /// </summary>
    public static bool ShouldRenderBadgeBox(StatusTone tone) =>
        tone is StatusTone.Warning or StatusTone.Danger;
}

public sealed partial class StatusPill : UserControl
{
    public static readonly DependencyProperty TextProperty =
        DependencyProperty.Register(
            nameof(Text),
            typeof(string),
            typeof(StatusPill),
            new PropertyMetadata(string.Empty, OnVisualPropertyChanged));

    public static readonly DependencyProperty ToneProperty =
        DependencyProperty.Register(
            nameof(Tone),
            typeof(StatusTone),
            typeof(StatusPill),
            new PropertyMetadata(StatusTone.Neutral, OnVisualPropertyChanged));

    public static readonly DependencyProperty ShowDotProperty =
        DependencyProperty.Register(
            nameof(ShowDot),
            typeof(bool),
            typeof(StatusPill),
            new PropertyMetadata(true, OnVisualPropertyChanged));

    public StatusPill()
    {
        InitializeComponent();
        ActualThemeChanged += (_, _) => ApplyVisuals();
        Loaded += (_, _) => ApplyVisuals();
    }

    public string Text
    {
        get => (string)GetValue(TextProperty);
        set => SetValue(TextProperty, value);
    }

    public StatusTone Tone
    {
        get => (StatusTone)GetValue(ToneProperty);
        set => SetValue(ToneProperty, value);
    }

    public bool ShowDot
    {
        get => (bool)GetValue(ShowDotProperty);
        set => SetValue(ShowDotProperty, value);
    }

    private static void OnVisualPropertyChanged(DependencyObject d, DependencyPropertyChangedEventArgs e)
    {
        if (d is StatusPill pill)
        {
            pill.ApplyVisuals();
        }
    }

    private void ApplyVisuals()
    {
        var colors = SemanticPalette.Resolve(Tone, ActualTheme);
        bool boxed = SemanticPalette.ShouldRenderBadgeBox(Tone);

        if (boxed)
        {
            PillBorder.Background = SemanticPalette.Brush(colors.Background);
            PillBorder.BorderBrush = SemanticPalette.Brush(colors.Border);
            PillBorder.BorderThickness = new Thickness(1);
            PillBorder.Padding = new Thickness(9, 3, 9, 3);
            LabelBlock.Foreground = SemanticPalette.Brush(colors.Foreground);
            LabelBlock.FontWeight = Microsoft.UI.Text.FontWeights.SemiBold;
        }
        else
        {
            SolidColorBrush transparent = SemanticPalette.TransparentBrush();
            PillBorder.Background = transparent;
            PillBorder.BorderBrush = transparent;
            PillBorder.BorderThickness = new Thickness(0);
            PillBorder.Padding = new Thickness(1, 1, 2, 1);
            LabelBlock.Foreground = SemanticPalette.SecondaryTextBrush(ActualTheme);
            LabelBlock.FontWeight = Microsoft.UI.Text.FontWeights.Normal;
        }

        DotEllipse.Fill = SemanticPalette.Brush(colors.Foreground);
        DotEllipse.Visibility = ShowDot ? Visibility.Visible : Visibility.Collapsed;
        LabelBlock.Text = Text ?? string.Empty;
    }
}
