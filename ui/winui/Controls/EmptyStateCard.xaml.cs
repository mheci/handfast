using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace Handfast.WinUI.Controls;

/// <summary>
/// Reusable centered Fluent empty-state card with glyph emblem and optional primary action CTA.
/// </summary>
public sealed partial class EmptyStateCard : UserControl
{
    public static readonly DependencyProperty TitleProperty =
        DependencyProperty.Register(
            nameof(Title),
            typeof(string),
            typeof(EmptyStateCard),
            new PropertyMetadata(string.Empty, OnVisualChanged));

    public static readonly DependencyProperty DescriptionProperty =
        DependencyProperty.Register(
            nameof(Description),
            typeof(string),
            typeof(EmptyStateCard),
            new PropertyMetadata(string.Empty, OnVisualChanged));

    public static readonly DependencyProperty ActionTextProperty =
        DependencyProperty.Register(
            nameof(ActionText),
            typeof(string),
            typeof(EmptyStateCard),
            new PropertyMetadata(string.Empty, OnVisualChanged));

    public static readonly DependencyProperty GlyphProperty =
        DependencyProperty.Register(
            nameof(Glyph),
            typeof(string),
            typeof(EmptyStateCard),
            new PropertyMetadata("\uE703", OnVisualChanged));

    public EmptyStateCard()
    {
        InitializeComponent();
        Loaded += (_, _) => ApplyVisuals();
    }

    public event RoutedEventHandler? ActionClicked;

    public string Title
    {
        get => (string)GetValue(TitleProperty);
        set => SetValue(TitleProperty, value);
    }

    public string Description
    {
        get => (string)GetValue(DescriptionProperty);
        set => SetValue(DescriptionProperty, value);
    }

    public string ActionText
    {
        get => (string)GetValue(ActionTextProperty);
        set => SetValue(ActionTextProperty, value);
    }

    public string Glyph
    {
        get => (string)GetValue(GlyphProperty);
        set => SetValue(GlyphProperty, value);
    }

    private static void OnVisualChanged(DependencyObject d, DependencyPropertyChangedEventArgs e)
    {
        if (d is EmptyStateCard card)
        {
            card.ApplyVisuals();
        }
    }

    private void ApplyVisuals()
    {
        TitleBlock.Text = Title ?? string.Empty;
        DescriptionBlock.Text = Description ?? string.Empty;
        GlyphIcon.Glyph = string.IsNullOrEmpty(Glyph) ? "\uE703" : Glyph;

        string cta = (ActionText ?? string.Empty).Trim();
        if (string.IsNullOrEmpty(cta))
        {
            ActionButton.Visibility = Visibility.Collapsed;
        }
        else
        {
            ActionButton.Content = cta;
            ActionButton.Visibility = Visibility.Visible;
        }
    }

    private void OnActionClicked(object sender, RoutedEventArgs e) =>
        ActionClicked?.Invoke(this, e);
}
