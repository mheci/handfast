using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace Handfast.WinUI.Controls;

/// <summary>
/// Theme-aware revision gate preventing redundant dynamic XAML subtree rebuilds during
/// 1-second snapshot polls (preserving focus and active slider drags), while automatically
/// invalidating whenever <see cref="ElementTheme"/> changes.
/// </summary>
public sealed class RevisionGate
{
    private ElementTheme? _lastTheme;
    private string? _lastKey;

    /// <summary>
    /// Returns <c>true</c> and records <paramref name="theme"/> + <paramref name="key"/>
    /// when either differs from the last committed revision; returns <c>false</c> when unchanged.
    /// </summary>
    public bool TryAdvance(ElementTheme theme, string key)
    {
        if (_lastTheme == theme && string.Equals(_lastKey, key, StringComparison.Ordinal))
        {
            return false;
        }
        _lastTheme = theme;
        _lastKey = key;
        return true;
    }

    /// <summary>Clear the stored revision so the next <see cref="TryAdvance"/> call returns <c>true</c>.</summary>
    public void Reset()
    {
        _lastTheme = null;
        _lastKey = null;
    }
}

/// <summary>
/// Deep builder module for Fluent card containers, Star/Auto header grids, and styled typography,
/// concentrating all <see cref="Application.Resources"/> style lookups in one implementation.
/// </summary>
public static class FluentCardBuilder
{
    public static Border Card(UIElement? child = null, Thickness? padding = null)
    {
        var border = new Border
        {
            Style = LookupStyle("FluentCardStyle"),
            Child = child,
        };
        if (padding is Thickness p)
        {
            border.Padding = p;
        }
        return border;
    }

    public static Border SubtleCard(UIElement? child = null, Thickness? padding = null)
    {
        var border = new Border
        {
            Style = LookupStyle("SubtleItemCardStyle"),
            Child = child,
        };
        if (padding is Thickness p)
        {
            border.Padding = p;
        }
        return border;
    }

    public static Border CodeBox(UIElement? child = null, Thickness? padding = null)
    {
        var border = new Border
        {
            Style = LookupStyle("CodeBoxBorderStyle"),
            Child = child,
        };
        if (padding is Thickness p)
        {
            border.Padding = p;
        }
        return border;
    }

    public static Border TintedCard(
        StatusTone tone,
        ElementTheme actualTheme,
        UIElement? child = null,
        Thickness? padding = null)
    {
        var colors = SemanticPalette.Resolve(tone, actualTheme);
        return new Border
        {
            Background = new SolidColorBrush(colors.Background),
            BorderBrush = new SolidColorBrush(colors.Border),
            BorderThickness = new Thickness(1),
            CornerRadius = new CornerRadius(8),
            Padding = padding ?? new Thickness(16, 12, 16, 12),
            Child = child,
        };
    }

    public static Grid HeaderRow(FrameworkElement left, FrameworkElement? right = null, double columnSpacing = 12)
    {
        var grid = new Grid { ColumnSpacing = columnSpacing };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        grid.Children.Add(left);
        if (right is not null)
        {
            Grid.SetColumn(right, 1);
            grid.Children.Add(right);
        }
        return grid;
    }

    public static StackPanel TitleBlock(string title, string? subtitle = null)
    {
        var stack = new StackPanel { Spacing = 2 };
        stack.Children.Add(TitleText(title));
        if (!string.IsNullOrWhiteSpace(subtitle))
        {
            stack.Children.Add(CaptionText(subtitle));
        }
        return stack;
    }

    public static TextBlock TitleText(string text, bool wrap = false) =>
        new()
        {
            Text = text ?? string.Empty,
            Style = LookupStyle("CardTitleTextStyle"),
            TextWrapping = wrap ? TextWrapping.Wrap : TextWrapping.NoWrap,
        };

    public static TextBlock BodyStrongText(string text) =>
        new()
        {
            Text = text ?? string.Empty,
            Style = LookupStyle("BodyStrongTextStyle"),
        };

    public static TextBlock CaptionText(string text, double? maxWidth = null)
    {
        var tb = new TextBlock
        {
            Text = text ?? string.Empty,
            Style = LookupStyle("CaptionSecondaryTextStyle"),
        };
        if (maxWidth is double mw)
        {
            tb.MaxWidth = mw;
            tb.TextTrimming = TextTrimming.CharacterEllipsis;
        }
        return tb;
    }

    public static TextBlock MonoText(string text, bool wrap = false, double? fontSize = null)
    {
        var tb = new TextBlock
        {
            Text = text ?? string.Empty,
            Style = LookupStyle("MonoTextStyle"),
            TextWrapping = wrap ? TextWrapping.Wrap : TextWrapping.NoWrap,
        };
        if (fontSize is double fs)
        {
            tb.FontSize = fs;
        }
        return tb;
    }

    public static FontFamily MonoFontFamily() =>
        (FontFamily)Application.Current.Resources["HandfastMonoFont"];

    public static Button AccentButton(string content, RoutedEventHandler? onClick = null)
    {
        var btn = new Button
        {
            Content = content,
            Style = LookupStyle("AccentButtonStyle"),
        };
        if (onClick is not null)
        {
            btn.Click += onClick;
        }
        return btn;
    }

    private static Style LookupStyle(string key) =>
        (Style)Application.Current.Resources[key];
}
