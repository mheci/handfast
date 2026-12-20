using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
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
    [ThreadStatic]
    private static Dictionary<string, Style>? t_styleCache;

    [ThreadStatic]
    private static FontFamily? t_monoFontFamily;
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
            Background = SemanticPalette.Brush(colors.Background),
            BorderBrush = SemanticPalette.Brush(colors.Border),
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

    /// <summary>
    /// Responsive header/action split: side-by-side <c>(*, Auto)</c> when <paramref name="stacked"/>
    /// is <c>false</c>, and cleanly stacked vertically across two rows when <c>true</c>.
    /// </summary>
    public static Grid ResponsiveHeaderRow(
        FrameworkElement left,
        FrameworkElement? right,
        bool stacked,
        double spacing = 12)
    {
        if (!stacked || right is null)
        {
            return HeaderRow(left, right, spacing);
        }

        var grid = new Grid { RowSpacing = Math.Max(8, spacing - 2) };
        grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
        grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });

        Grid.SetRow(left, 0);
        grid.Children.Add(left);
        Grid.SetRow(right, 1);
        grid.Children.Add(right);
        return grid;
    }

    /// <summary>
    /// Reflows <paramref name="cells"/> inside <paramref name="grid"/> into <paramref name="columns"/>
    /// equal star columns and the required number of <c>Auto</c> rows without recreating child controls.
    /// </summary>
    public static void ApplyResponsiveColumns(
        Grid grid,
        List<FrameworkElement> cells,
        int columns,
        double columnSpacing = 12,
        double rowSpacing = 12) =>
        ApplyResponsiveColumns(grid, CollectionsMarshal.AsSpan(cells), columns, columnSpacing, rowSpacing);

    /// <summary>
    /// Reflows <paramref name="cells"/> inside <paramref name="grid"/> into <paramref name="columns"/>
    /// equal star columns and the required number of <c>Auto</c> rows without recreating child controls.
    /// </summary>
    [OverloadResolutionPriority(1)]
    public static void ApplyResponsiveColumns(
        Grid grid,
        ReadOnlySpan<FrameworkElement> cells,
        int columns,
        double columnSpacing = 12,
        double rowSpacing = 12)
    {
        int colCount = Math.Max(1, columns);
        int rowCount = cells.Length == 0 ? 1 : (cells.Length + colCount - 1) / colCount;

        grid.ColumnSpacing = colCount > 1 ? columnSpacing : 0;
        grid.RowSpacing = rowCount > 1 ? rowSpacing : 0;

        if (grid.ColumnDefinitions.Count != colCount)
        {
            grid.ColumnDefinitions.Clear();
            for (int c = 0; c < colCount; c++)
            {
                grid.ColumnDefinitions.Add(new ColumnDefinition
                {
                    Width = new GridLength(1, GridUnitType.Star),
                });
            }
        }

        if (grid.RowDefinitions.Count != rowCount)
        {
            grid.RowDefinitions.Clear();
            for (int r = 0; r < rowCount; r++)
            {
                grid.RowDefinitions.Add(new RowDefinition { Height = GridLength.Auto });
            }
        }

        for (int i = 0; i < cells.Length; i++)
        {
            FrameworkElement cell = cells[i];
            Grid.SetRow(cell, i / colCount);
            Grid.SetColumn(cell, i % colCount);
            Grid.SetColumnSpan(cell, 1);
            if (!grid.Children.Contains(cell))
            {
                grid.Children.Add(cell);
            }
        }
    }

    /// <summary>
    /// Groups horizontal controls into multi-row wrapped horizontal strips so action toolbars
    /// and keyboard/filter strips never overflow or clip at narrow window widths.
    /// </summary>
    public static StackPanel BuildWrappedStrip(
        List<FrameworkElement> items,
        int itemsPerRow,
        double itemSpacing = 8,
        double rowSpacing = 6) =>
        BuildWrappedStrip(CollectionsMarshal.AsSpan(items), itemsPerRow, itemSpacing, rowSpacing);

    /// <summary>
    /// Groups horizontal controls into multi-row wrapped horizontal strips so action toolbars
    /// and keyboard/filter strips never overflow or clip at narrow window widths.
    /// </summary>
    [OverloadResolutionPriority(1)]
    public static StackPanel BuildWrappedStrip(
        ReadOnlySpan<FrameworkElement> items,
        int itemsPerRow,
        double itemSpacing = 8,
        double rowSpacing = 6)
    {
        int perRow = Math.Max(1, itemsPerRow);
        var outer = new StackPanel { Spacing = rowSpacing };
        for (int idx = 0; idx < items.Length; idx += perRow)
        {
            var row = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = itemSpacing,
            };
            int end = Math.Min(items.Length, idx + perRow);
            for (int j = idx; j < end; j++)
            {
                row.Children.Add(items[j]);
            }
            outer.Children.Add(row);
        }
        return outer;
    }

    public static StackPanel TitleBlock(string title, string? subtitle = null)
    {
        var stack = new StackPanel { Spacing = 2 };
        stack.Children.Add(TitleText(title, wrap: true));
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
        t_monoFontFamily ??= (FontFamily)Application.Current.Resources["HandfastMonoFont"];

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

    private static Style LookupStyle(string key)
    {
        Dictionary<string, Style> cache = t_styleCache ??= new Dictionary<string, Style>(8, StringComparer.Ordinal);
        if (!cache.TryGetValue(key, out Style? style))
        {
            style = (Style)Application.Current.Resources[key];
            cache[key] = style;
        }
        return style;
    }
}
