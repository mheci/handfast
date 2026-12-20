//! Enterprise visual design system for the Handfast desktop client.
//!
//! Provides two purpose-built, high-contrast palettes (**Enterprise Dark** and
//! **Enterprise Light**) plus **Follow System**, layered surface tokens with
//! `1px` hairline borders, crisp teal primary accents, semantic status tokens
//! (emerald, amber, rose, sky, neutral), spacing constants, and typography
//! hierarchy helpers.

use std::collections::BTreeMap;

use eframe::egui::{
    self, vec2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Margin, RichText, Stroke,
    Style, TextStyle, Theme, ThemePreference, Visuals,
};

/// Extra-small spacing unit (`4px`).
pub const SPACE_XS: f32 = 4.0;
/// Small spacing unit (`8px`).
pub const SPACE_SM: f32 = 8.0;
/// Medium spacing unit (`12px`).
pub const SPACE_MD: f32 = 12.0;
/// Large spacing unit (`16px`).
pub const SPACE_LG: f32 = 16.0;
/// Section-level extra-large spacing unit (`24px`).
pub const SPACE_XL: f32 = 24.0;

/// Corner radius for surface cards (`10px`).
pub const CARD_CORNER_RADIUS: u8 = 10;
/// Corner radius for buttons, inputs, and controls (`6px`).
pub const CONTROL_CORNER_RADIUS: u8 = 6;
/// Corner radius for capsule badges and pills.
pub const PILL_CORNER_RADIUS: u8 = 99;
/// Corner radius for the interactive touchpad surface (`12px`).
pub const TOUCHPAD_CORNER_RADIUS: u8 = 12;

/// Standard inner padding for enterprise cards (`14px`).
pub const CARD_PADDING: i8 = 14;
/// Compact inner padding for dense telemetry tiles (`10px`).
pub const COMPACT_CARD_PADDING: i8 = 10;
/// Navigation rail default width (`224px`).
pub const SIDEBAR_WIDTH: f32 = 224.0;

/// Named text style key for section headers (`15.5px`).
pub const TEXT_STYLE_SECTION: &str = "SectionHeading";
/// Named text style key for card titles (`14px`).
pub const TEXT_STYLE_CARD_TITLE: &str = "CardTitle";

pub use crate::prefs::ThemeMode;

/// Convert a platform-neutral [`ThemeMode`] into `egui`'s theme preference selector.
#[must_use]
pub const fn to_egui_preference(mode: ThemeMode) -> ThemePreference {
    match mode {
        ThemeMode::Dark => ThemePreference::Dark,
        ThemeMode::Light => ThemePreference::Light,
        ThemeMode::System => ThemePreference::System,
    }
}

/// Semantic visual intent for badges, gauges, alerts, and toasts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tone {
    /// Positive / connected / healthy state (emerald).
    Success,
    /// Degraded / pending pairing / low-battery state (amber).
    Warning,
    /// Error / critical / unreachable state (rose).
    Danger,
    /// Informational / active transfer / notice state (sky).
    Info,
    /// Offline / disabled / idle state (slate).
    Neutral,
    /// Primary brand highlight (teal/cyan).
    Accent,
}

/// Matched foreground ink, translucent surface tint, and hairline border for a [`Tone`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemanticToken {
    /// High-contrast foreground ink and indicator dot color.
    pub fg: Color32,
    /// Subtle surface background fill.
    pub bg: Color32,
    /// `1px` hairline border color.
    pub border: Color32,
}

/// Complete semantic color token table for one active theme (`Dark` or `Light`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// Whether this palette is dark-mode (`true`) or light-mode (`false`).
    pub dark_mode: bool,
    /// Root window / central panel canvas background.
    pub bg_canvas: Color32,
    /// Left navigation rail surface background.
    pub bg_sidebar: Color32,
    /// Standard elevated card surface background.
    pub bg_card: Color32,
    /// Hovered or secondary elevated card surface background.
    pub bg_card_elevated: Color32,
    /// Recessed text input, log viewer, and virtual touchpad well background.
    pub bg_input: Color32,
    /// Faint alternating row / subtle container fill.
    pub bg_subtle: Color32,

    /// Standard `1px` card and divider hairline border.
    pub border_subtle: Color32,
    /// Interactive control border at rest / hover.
    pub border_strong: Color32,
    /// Active focus ring border.
    pub border_focus: Color32,

    /// Primary body and heading ink.
    pub text_primary: Color32,
    /// Secondary label and description ink.
    pub text_secondary: Color32,
    /// Muted caption, timestamp, and placeholder ink.
    pub text_muted: Color32,
    /// High-contrast ink drawn atop solid `accent_button_fill`.
    pub on_accent: Color32,

    /// Primary brand teal/cyan accent for links, active indicators, and strokes.
    pub accent: Color32,
    /// Hovered brand accent color.
    pub accent_hover: Color32,
    /// Solid fill for primary call-to-action buttons.
    pub accent_button_fill: Color32,
    /// Translucent tint for selected nav items and active chips.
    pub accent_muted: Color32,

    /// Emerald status token (connected / healthy / charging).
    pub success: SemanticToken,
    /// Amber status token (attention / pending / low battery).
    pub warning: SemanticToken,
    /// Rose status token (error / critical / rejected).
    pub danger: SemanticToken,
    /// Sky status token (informational / active sync).
    pub info: SemanticToken,
    /// Slate status token (offline / stopped / neutral).
    pub neutral: SemanticToken,
}

impl Palette {
    /// Enterprise Dark: deep obsidian canvas, layered slate cards, crisp teal accents.
    #[must_use]
    pub const fn dark() -> Self {
        Self {
            dark_mode: true,
            bg_canvas: Color32::from_rgb(11, 15, 23),
            bg_sidebar: Color32::from_rgb(14, 19, 29),
            bg_card: Color32::from_rgb(19, 26, 38),
            bg_card_elevated: Color32::from_rgb(26, 35, 51),
            bg_input: Color32::from_rgb(8, 11, 17),
            bg_subtle: Color32::from_rgb(22, 30, 44),

            border_subtle: Color32::from_rgb(31, 42, 61),
            border_strong: Color32::from_rgb(47, 62, 88),
            border_focus: Color32::from_rgb(20, 184, 166),

            text_primary: Color32::from_rgb(241, 245, 249),
            text_secondary: Color32::from_rgb(148, 163, 184),
            text_muted: Color32::from_rgb(100, 116, 139),
            on_accent: Color32::WHITE,

            accent: Color32::from_rgb(20, 184, 166),
            accent_hover: Color32::from_rgb(45, 212, 191),
            accent_button_fill: Color32::from_rgb(13, 148, 136),
            accent_muted: Color32::from_rgba_unmultiplied_const(20, 184, 166, 38),

            success: SemanticToken {
                fg: Color32::from_rgb(52, 211, 153),
                bg: Color32::from_rgba_unmultiplied_const(16, 185, 129, 34),
                border: Color32::from_rgba_unmultiplied_const(16, 185, 129, 102),
            },
            warning: SemanticToken {
                fg: Color32::from_rgb(251, 191, 36),
                bg: Color32::from_rgba_unmultiplied_const(245, 158, 11, 34),
                border: Color32::from_rgba_unmultiplied_const(245, 158, 11, 102),
            },
            danger: SemanticToken {
                fg: Color32::from_rgb(251, 113, 133),
                bg: Color32::from_rgba_unmultiplied_const(244, 63, 94, 34),
                border: Color32::from_rgba_unmultiplied_const(244, 63, 94, 106),
            },
            info: SemanticToken {
                fg: Color32::from_rgb(56, 189, 248),
                bg: Color32::from_rgba_unmultiplied_const(56, 189, 248, 32),
                border: Color32::from_rgba_unmultiplied_const(56, 189, 248, 96),
            },
            neutral: SemanticToken {
                fg: Color32::from_rgb(148, 163, 184),
                bg: Color32::from_rgba_unmultiplied_const(148, 163, 184, 26),
                border: Color32::from_rgba_unmultiplied_const(148, 163, 184, 72),
            },
        }
    }

    /// Enterprise Light: clean alabaster canvas, crisp white cards, deep teal accents.
    #[must_use]
    pub const fn light() -> Self {
        Self {
            dark_mode: false,
            bg_canvas: Color32::from_rgb(243, 246, 250),
            bg_sidebar: Color32::from_rgb(235, 240, 247),
            bg_card: Color32::from_rgb(255, 255, 255),
            bg_card_elevated: Color32::from_rgb(248, 250, 252),
            bg_input: Color32::from_rgb(255, 255, 255),
            bg_subtle: Color32::from_rgb(238, 242, 247),

            border_subtle: Color32::from_rgb(214, 222, 233),
            border_strong: Color32::from_rgb(180, 193, 210),
            border_focus: Color32::from_rgb(13, 148, 136),

            text_primary: Color32::from_rgb(15, 23, 42),
            text_secondary: Color32::from_rgb(71, 85, 105),
            text_muted: Color32::from_rgb(100, 116, 139),
            on_accent: Color32::WHITE,

            accent: Color32::from_rgb(15, 118, 110),
            accent_hover: Color32::from_rgb(13, 148, 136),
            accent_button_fill: Color32::from_rgb(15, 118, 110),
            accent_muted: Color32::from_rgba_unmultiplied_const(13, 148, 136, 28),

            success: SemanticToken {
                fg: Color32::from_rgb(4, 120, 87),
                bg: Color32::from_rgba_unmultiplied_const(16, 185, 129, 28),
                border: Color32::from_rgba_unmultiplied_const(5, 150, 105, 96),
            },
            warning: SemanticToken {
                fg: Color32::from_rgb(180, 83, 9),
                bg: Color32::from_rgba_unmultiplied_const(245, 158, 11, 30),
                border: Color32::from_rgba_unmultiplied_const(217, 119, 6, 98),
            },
            danger: SemanticToken {
                fg: Color32::from_rgb(190, 18, 60),
                bg: Color32::from_rgba_unmultiplied_const(244, 63, 94, 26),
                border: Color32::from_rgba_unmultiplied_const(225, 29, 72, 94),
            },
            info: SemanticToken {
                fg: Color32::from_rgb(3, 105, 161),
                bg: Color32::from_rgba_unmultiplied_const(14, 165, 233, 26),
                border: Color32::from_rgba_unmultiplied_const(2, 132, 199, 94),
            },
            neutral: SemanticToken {
                fg: Color32::from_rgb(71, 85, 105),
                bg: Color32::from_rgba_unmultiplied_const(100, 116, 139, 24),
                border: Color32::from_rgba_unmultiplied_const(100, 116, 139, 76),
            },
        }
    }

    /// Select the palette matching an active `egui::Theme`.
    #[must_use]
    pub const fn for_theme(theme: Theme) -> Self {
        match theme {
            Theme::Dark => Self::dark(),
            Theme::Light => Self::light(),
        }
    }

    /// Resolve the active palette from an `egui::Context`.
    #[must_use]
    pub fn for_ctx(ctx: &egui::Context) -> Self {
        Self::for_theme(ctx.theme())
    }

    /// Resolve the active palette from an `egui::Ui`.
    #[must_use]
    pub fn for_ui(ui: &egui::Ui) -> Self {
        if ui.visuals().dark_mode {
            Self::dark()
        } else {
            Self::light()
        }
    }

    /// Look up the semantic foreground/background/border triplet for `tone`.
    #[must_use]
    pub const fn token(&self, tone: Tone) -> SemanticToken {
        match tone {
            Tone::Success => self.success,
            Tone::Warning => self.warning,
            Tone::Danger => self.danger,
            Tone::Info => self.info,
            Tone::Neutral => self.neutral,
            Tone::Accent => SemanticToken {
                fg: self.accent,
                bg: self.accent_muted,
                border: self.border_focus,
            },
        }
    }
}

/// Build custom enterprise [`Visuals`] for `theme`.
#[must_use]
pub fn build_visuals(theme: Theme) -> Visuals {
    let palette = Palette::for_theme(theme);
    let mut visuals = match theme {
        Theme::Dark => Visuals::dark(),
        Theme::Light => Visuals::light(),
    };

    visuals.dark_mode = palette.dark_mode;
    visuals.override_text_color = None;
    visuals.weak_text_color = Some(palette.text_secondary);
    visuals.panel_fill = palette.bg_canvas;
    visuals.window_fill = palette.bg_card;
    visuals.window_stroke = Stroke::new(1.0, palette.border_subtle);
    visuals.window_corner_radius = CornerRadius::same(CARD_CORNER_RADIUS);
    visuals.menu_corner_radius = CornerRadius::same(8);

    visuals.faint_bg_color = palette.bg_subtle;
    visuals.extreme_bg_color = palette.bg_input;
    visuals.text_edit_bg_color = Some(palette.bg_input);
    visuals.hyperlink_color = palette.accent;
    visuals.warn_fg_color = palette.warning.fg;
    visuals.error_fg_color = palette.danger.fg;

    visuals.selection.bg_fill = palette.accent_muted;
    visuals.selection.stroke = Stroke::new(1.0, palette.accent);

    visuals.grid.striped = false;
    visuals.grid.stripe_fill = Some(palette.bg_subtle);
    visuals.table.striped = true;
    visuals.table.stripe_fill = Some(palette.bg_subtle);
    visuals.table.hovered_row_fill = Some(palette.bg_card_elevated);
    visuals.table.selected_row_fill = Some(palette.accent_muted);

    visuals.button_frame = true;
    visuals.collapsing_header_frame = false;
    visuals.indent_has_left_vline = true;
    visuals.slider_trailing_fill = true;
    visuals.interact_cursor = Some(CursorIcon::PointingHand);
    visuals.disabled_alpha = 0.45;

    let control_radius = CornerRadius::same(CONTROL_CORNER_RADIUS);

    visuals.widgets.noninteractive.bg_fill = palette.bg_card;
    visuals.widgets.noninteractive.weak_bg_fill = palette.bg_card;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, palette.border_subtle);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, palette.text_primary);
    visuals.widgets.noninteractive.corner_radius = control_radius;
    visuals.widgets.noninteractive.expansion = 0.0;

    visuals.widgets.inactive.bg_fill = palette.bg_card_elevated;
    visuals.widgets.inactive.weak_bg_fill = palette.bg_card_elevated;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, palette.border_strong);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, palette.text_primary);
    visuals.widgets.inactive.corner_radius = control_radius;
    visuals.widgets.inactive.expansion = 0.0;

    visuals.widgets.hovered.bg_fill = if palette.dark_mode {
        Color32::from_rgb(33, 45, 65)
    } else {
        Color32::from_rgb(236, 242, 249)
    };
    visuals.widgets.hovered.weak_bg_fill = visuals.widgets.hovered.bg_fill;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, palette.accent);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.2, palette.text_primary);
    visuals.widgets.hovered.corner_radius = control_radius;
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = palette.accent_muted;
    visuals.widgets.active.weak_bg_fill = palette.accent_muted;
    visuals.widgets.active.bg_stroke = Stroke::new(1.5, palette.border_focus);
    visuals.widgets.active.fg_stroke = Stroke::new(1.5, palette.text_primary);
    visuals.widgets.active.corner_radius = control_radius;
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = palette.bg_card_elevated;
    visuals.widgets.open.weak_bg_fill = palette.bg_card_elevated;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, palette.border_focus);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, palette.text_primary);
    visuals.widgets.open.corner_radius = control_radius;
    visuals.widgets.open.expansion = 0.0;

    visuals
}

/// Build the complete [`Style`] (typography scale, spacing rhythm, and [`Visuals`]) for `theme`.
#[must_use]
pub fn build_style(theme: Theme) -> Style {
    let mut style = Style {
        visuals: build_visuals(theme),
        ..Style::default()
    };

    let mut text_styles = BTreeMap::new();
    text_styles.insert(
        TextStyle::Heading,
        FontId::new(20.0, FontFamily::Proportional),
    );
    text_styles.insert(
        TextStyle::Name(TEXT_STYLE_SECTION.into()),
        FontId::new(15.5, FontFamily::Proportional),
    );
    text_styles.insert(
        TextStyle::Name(TEXT_STYLE_CARD_TITLE.into()),
        FontId::new(14.0, FontFamily::Proportional),
    );
    text_styles.insert(TextStyle::Body, FontId::new(13.5, FontFamily::Proportional));
    text_styles.insert(
        TextStyle::Button,
        FontId::new(13.0, FontFamily::Proportional),
    );
    text_styles.insert(
        TextStyle::Monospace,
        FontId::new(12.5, FontFamily::Monospace),
    );
    text_styles.insert(
        TextStyle::Small,
        FontId::new(11.5, FontFamily::Proportional),
    );
    style.text_styles = text_styles;

    style.spacing.item_spacing = vec2(SPACE_SM, 6.0);
    style.spacing.window_margin = Margin::same(CARD_PADDING);
    style.spacing.menu_margin = Margin::same(8);
    style.spacing.button_padding = vec2(10.0, 5.0);
    style.spacing.interact_size = vec2(44.0, 28.0);
    style.spacing.slider_width = 160.0;
    style.spacing.slider_rail_height = 6.0;
    style.spacing.combo_width = 140.0;
    style.spacing.text_edit_width = 260.0;
    style.spacing.icon_width = 16.0;
    style.spacing.icon_width_inner = 9.0;
    style.spacing.icon_spacing = 6.0;
    style.animation_time = 0.14;

    style
}

/// Install both custom Dark and Light styles into `ctx` and activate `mode`.
pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) {
    ctx.set_style_of(Theme::Dark, build_style(Theme::Dark));
    ctx.set_style_of(Theme::Light, build_style(Theme::Light));
    ctx.set_theme(to_egui_preference(mode));
}

/// Format top-level view title text (`20px` bold primary ink).
#[must_use]
pub fn page_title(palette: &Palette, text: impl Into<String>) -> RichText {
    RichText::new(text)
        .text_style(TextStyle::Heading)
        .strong()
        .color(palette.text_primary)
}

/// Format section header text (`15.5px` strong primary ink).
#[must_use]
pub fn section_title(palette: &Palette, text: impl Into<String>) -> RichText {
    RichText::new(text)
        .size(15.5)
        .strong()
        .color(palette.text_primary)
}

/// Format card header title text (`14px` strong primary ink).
#[must_use]
pub fn card_title(palette: &Palette, text: impl Into<String>) -> RichText {
    RichText::new(text)
        .size(14.0)
        .strong()
        .color(palette.text_primary)
}

/// Format emphasized body text in primary ink.
#[must_use]
pub fn body_strong(palette: &Palette, text: impl Into<String>) -> RichText {
    RichText::new(text).strong().color(palette.text_primary)
}

/// Format secondary descriptive copy (`13.5px` secondary slate ink).
#[must_use]
pub fn secondary_text(palette: &Palette, text: impl Into<String>) -> RichText {
    RichText::new(text).color(palette.text_secondary)
}

/// Format small muted metadata or caption text (`11.5px` muted ink).
#[must_use]
pub fn muted_text(palette: &Palette, text: impl Into<String>) -> RichText {
    RichText::new(text)
        .text_style(TextStyle::Small)
        .color(palette.text_muted)
}

/// Format technical identifiers, fingerprints, ports, and paths in monospace.
#[must_use]
pub fn mono_text(palette: &Palette, text: impl Into<String>) -> RichText {
    RichText::new(text)
        .text_style(TextStyle::Monospace)
        .color(palette.text_primary)
}

/// Map daemon health state to a semantic [`Tone`].
#[must_use]
pub const fn daemon_state_tone(running: bool, unreachable: bool) -> Tone {
    if running {
        Tone::Success
    } else if unreachable {
        Tone::Danger
    } else {
        Tone::Neutral
    }
}

/// Map peer link and pairing state to a semantic [`Tone`].
#[must_use]
pub const fn connection_tone(connected: bool, paired: bool) -> Tone {
    match (connected, paired) {
        (true, true) => Tone::Success,
        (true, false) => Tone::Info,
        (false, true) => Tone::Neutral,
        (false, false) => Tone::Warning,
    }
}

/// Map peer battery charge (`0..=100`) and charging state to a semantic [`Tone`].
#[must_use]
pub const fn battery_tone(charge: Option<i32>, charging: bool) -> Tone {
    let Some(pct) = charge else {
        return Tone::Neutral;
    };
    if charging {
        Tone::Success
    } else if pct <= 15 {
        Tone::Danger
    } else if pct <= 30 {
        Tone::Warning
    } else {
        Tone::Success
    }
}

/// Clamp a raw cellular signal strength report (`-1..=4` or out-of-range) into `0..=4` bars.
#[must_use]
pub const fn clamp_signal_bars(raw: i32) -> u8 {
    if raw <= 0 {
        0
    } else if raw >= 4 {
        4
    } else {
        raw as u8
    }
}

/// Map cellular signal bar count (`0..=4`) to a semantic [`Tone`].
#[must_use]
pub const fn signal_tone(raw_bars: i32) -> Tone {
    match clamp_signal_bars(raw_bars) {
        0 => Tone::Neutral,
        1 => Tone::Danger,
        2 => Tone::Warning,
        _ => Tone::Success,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_mode_round_trips_and_parses_case_insensitively() {
        for mode in ThemeMode::ALL {
            assert_eq!(ThemeMode::parse(mode.as_str()), Some(mode));
            assert_eq!(
                ThemeMode::parse(&mode.as_str().to_ascii_uppercase()),
                Some(mode)
            );
            assert!(!mode.label().is_empty());
            assert!(!mode.short_label().is_empty());
        }
        assert_eq!(ThemeMode::parse("  System  "), Some(ThemeMode::System));
        assert_eq!(ThemeMode::parse("sepia"), None);
    }

    #[test]
    fn dark_and_light_palettes_are_distinct_and_non_default() {
        let dark = Palette::dark();
        let light = Palette::light();

        assert!(dark.dark_mode);
        assert!(!light.dark_mode);
        assert_ne!(dark.bg_canvas, Visuals::dark().panel_fill);
        assert_ne!(light.bg_canvas, Visuals::light().panel_fill);
        assert_ne!(dark.bg_canvas, dark.bg_card);
        assert_ne!(light.bg_canvas, light.bg_card);
        assert_ne!(dark.text_primary, light.text_primary);
    }

    #[test]
    fn apply_theme_installs_custom_styles_and_switches_modes() {
        let ctx = egui::Context::default();
        apply_theme(&ctx, ThemeMode::Light);
        assert_eq!(ctx.theme(), Theme::Light);
        assert_eq!(
            ctx.style_of(Theme::Light).visuals.panel_fill,
            Palette::light().bg_canvas
        );
        assert_eq!(
            ctx.style_of(Theme::Dark).visuals.panel_fill,
            Palette::dark().bg_canvas
        );

        apply_theme(&ctx, ThemeMode::Dark);
        assert_eq!(ctx.theme(), Theme::Dark);
    }

    #[test]
    fn semantic_tone_mappers_cover_battery_signal_and_connection_states() {
        assert_eq!(daemon_state_tone(true, false), Tone::Success);
        assert_eq!(daemon_state_tone(false, true), Tone::Danger);
        assert_eq!(daemon_state_tone(false, false), Tone::Neutral);

        assert_eq!(connection_tone(true, true), Tone::Success);
        assert_eq!(connection_tone(true, false), Tone::Info);
        assert_eq!(connection_tone(false, true), Tone::Neutral);

        assert_eq!(battery_tone(None, false), Tone::Neutral);
        assert_eq!(battery_tone(Some(10), false), Tone::Danger);
        assert_eq!(battery_tone(Some(10), true), Tone::Success);
        assert_eq!(battery_tone(Some(25), false), Tone::Warning);
        assert_eq!(battery_tone(Some(85), false), Tone::Success);

        assert_eq!(clamp_signal_bars(-1), 0);
        assert_eq!(clamp_signal_bars(2), 2);
        assert_eq!(clamp_signal_bars(9), 4);
        assert_eq!(signal_tone(0), Tone::Neutral);
        assert_eq!(signal_tone(1), Tone::Danger);
        assert_eq!(signal_tone(2), Tone::Warning);
        assert_eq!(signal_tone(3), Tone::Success);
        assert_eq!(signal_tone(4), Tone::Success);
    }
}
