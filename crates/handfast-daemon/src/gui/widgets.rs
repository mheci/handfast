//! Reusable enterprise UI components for the Handfast desktop client.
//!
//! Includes styled card containers, semantic status pills, battery charge gauges
//! with charging indicators, cellular signal-strength bars, an auto-expiring
//! toast notification stack, a search/filter input with clear button, empty-state
//! placeholder cards, and an interactive sub-pixel-accumulating Virtual Touchpad
//! canvas for remote pointer and scroll control.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, Frame, Id, InnerResponse, Layout,
    Margin, Order, Pos2, Rect, Response, RichText, Sense, Stroke, StrokeKind, TextEdit, TextStyle,
    Ui, Vec2,
};

use super::theme::{
    self, Palette, Tone, CARD_CORNER_RADIUS, CARD_PADDING, COMPACT_CARD_PADDING,
    CONTROL_CORNER_RADIUS, PILL_CORNER_RADIUS, SPACE_MD, SPACE_SM, SPACE_XS,
    TOUCHPAD_CORNER_RADIUS,
};

/// Maximum number of simultaneous toasts kept on screen.
pub const MAX_TOASTS: usize = 5;

/// Standard enterprise card [`Frame`] (`1px` subtle hairline border, rounded corners).
pub fn card_frame(palette: &Palette) -> Frame {
    Frame::new()
        .fill(palette.bg_card)
        .stroke(Stroke::new(1.0, palette.border_subtle))
        .corner_radius(CornerRadius::same(CARD_CORNER_RADIUS))
        .inner_margin(Margin::same(CARD_PADDING))
}

/// Compact card [`Frame`] for KPI tiles and dense list items.
pub fn compact_card_frame(palette: &Palette) -> Frame {
    Frame::new()
        .fill(palette.bg_card)
        .stroke(Stroke::new(1.0, palette.border_subtle))
        .corner_radius(CornerRadius::same(CARD_CORNER_RADIUS))
        .inner_margin(Margin::same(COMPACT_CARD_PADDING))
}

/// Semantic callout / alert card [`Frame`] tinted with `tone`.
pub fn tinted_card_frame(palette: &Palette, tone: Tone) -> Frame {
    let token = palette.token(tone);
    Frame::new()
        .fill(token.bg)
        .stroke(Stroke::new(1.0, token.border))
        .corner_radius(CornerRadius::same(CARD_CORNER_RADIUS))
        .inner_margin(Margin::same(CARD_PADDING))
}

/// Render `add_contents` inside a standard enterprise card container.
pub fn show_card<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R> {
    let palette = Palette::for_ui(ui);
    card_frame(&palette).show(ui, add_contents)
}

/// Render `add_contents` inside a semantically tinted callout card container.
pub fn show_tinted_card<R>(
    ui: &mut Ui,
    tone: Tone,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> InnerResponse<R> {
    let palette = Palette::for_ui(ui);
    tinted_card_frame(&palette, tone).show(ui, add_contents)
}

/// Render a card title row with optional subtitle on the left and actions/badges on the right.
pub fn card_header(
    ui: &mut Ui,
    title: &str,
    subtitle: Option<&str>,
    right_ui: impl FnOnce(&mut Ui),
) {
    let palette = Palette::for_ui(ui);
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(theme::card_title(&palette, title));
            if let Some(sub) = subtitle {
                ui.label(theme::muted_text(&palette, sub));
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Center), right_ui);
    });
}

/// Render a compact KPI metric card for dashboard summaries.
pub fn metric_card(ui: &mut Ui, label: &str, value: &str, detail: Option<&str>, tone: Tone) {
    let palette = Palette::for_ui(ui);
    let token = palette.token(tone);
    compact_card_frame(&palette).show(ui, |ui| {
        ui.set_min_width(136.0);
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                let (dot_rect, _) = ui.allocate_exact_size(vec2(7.0, 7.0), Sense::hover());
                ui.painter().circle_filled(dot_rect.center(), 3.5, token.fg);
                ui.label(theme::muted_text(&palette, label));
            });
            ui.add_space(2.0);
            ui.label(
                RichText::new(value)
                    .size(18.0)
                    .strong()
                    .color(palette.text_primary),
            );
            if let Some(extra) = detail {
                ui.label(theme::muted_text(&palette, extra));
            }
        });
    });
}

/// High-emphasis primary action button filled with the brand teal accent.
pub fn primary_button(ui: &mut Ui, label: &str) -> Response {
    let palette = Palette::for_ui(ui);
    let button = egui::Button::new(RichText::new(label).strong().color(palette.on_accent))
        .fill(palette.accent_button_fill)
        .stroke(Stroke::new(1.0, palette.border_focus))
        .corner_radius(CornerRadius::same(CONTROL_CORNER_RADIUS));
    ui.add(button)
}

/// Destructive / danger action button styled with rose semantic tokens.
pub fn danger_button(ui: &mut Ui, label: &str) -> Response {
    let palette = Palette::for_ui(ui);
    let button = egui::Button::new(RichText::new(label).strong().color(palette.danger.fg))
        .fill(palette.danger.bg)
        .stroke(Stroke::new(1.0, palette.danger.border))
        .corner_radius(CornerRadius::same(CONTROL_CORNER_RADIUS));
    ui.add(button)
}

/// Render a capsule status badge/pill with a semantic status dot and strong label.
pub fn status_pill(ui: &mut Ui, label: &str, tone: Tone) -> Response {
    let palette = Palette::for_ui(ui);
    let token = palette.token(tone);
    Frame::new()
        .fill(token.bg)
        .stroke(Stroke::new(1.0, token.border))
        .corner_radius(CornerRadius::same(PILL_CORNER_RADIUS))
        .inner_margin(Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.horizontal(|ui| {
                let (dot_rect, _) = ui.allocate_exact_size(vec2(6.0, 6.0), Sense::hover());
                ui.painter().circle_filled(dot_rect.center(), 3.0, token.fg);
                ui.label(
                    RichText::new(label)
                        .text_style(TextStyle::Small)
                        .strong()
                        .color(token.fg),
                );
            });
        })
        .response
}

/// Render a vector battery gauge bar (`0..=100%` or unknown) with a charging bolt indicator.
pub fn battery_gauge(ui: &mut Ui, charge: Option<i32>, charging: bool) -> Response {
    let palette = Palette::for_ui(ui);
    let clamped = charge.map(|pct| pct.clamp(0, 100));
    let tone = theme::battery_tone(clamped, charging);
    let token = palette.token(tone);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (icon_rect, _) = ui.allocate_exact_size(vec2(32.0, 14.0), Sense::hover());
        let painter = ui.painter();

        let body_rect = Rect::from_min_size(
            pos2(icon_rect.left(), icon_rect.center().y - 6.0),
            vec2(27.0, 12.0),
        );
        let nub_rect = Rect::from_min_size(
            pos2(body_rect.right() + 1.0, icon_rect.center().y - 3.0),
            vec2(2.5, 6.0),
        );

        let outline_color = if charging {
            token.fg
        } else {
            palette.border_strong
        };
        painter.rect(
            body_rect,
            CornerRadius::same(3),
            palette.bg_input,
            Stroke::new(1.0, outline_color),
            StrokeKind::Inside,
        );
        painter.rect_filled(nub_rect, CornerRadius::same(1), outline_color);

        if let Some(pct) = clamped {
            let inner_max = (body_rect.width() - 4.0).max(0.0);
            let fill_w = (inner_max * (pct as f32 / 100.0)).clamp(0.0, inner_max);
            if fill_w > 0.5 {
                let fill_rect = Rect::from_min_size(
                    pos2(body_rect.left() + 2.0, body_rect.top() + 2.0),
                    vec2(fill_w, (body_rect.height() - 4.0).max(0.0)),
                );
                painter.rect_filled(fill_rect, CornerRadius::same(2), token.fg);
            }
        }

        if charging {
            // Crisp vector charging bolt over the battery center.
            let c = body_rect.center();
            let bolt_stroke = Stroke::new(1.5, palette.bg_canvas);
            let bolt_fg = Stroke::new(1.2, palette.text_primary);
            let p1 = pos2(c.x + 1.5, c.y - 4.2);
            let p2 = pos2(c.x - 2.0, c.y + 0.3);
            let p3 = pos2(c.x + 1.2, c.y - 0.3);
            let p4 = pos2(c.x - 1.5, c.y + 4.2);
            for stroke in [bolt_stroke, bolt_fg] {
                painter.line_segment([p1, p2], stroke);
                painter.line_segment([p2, p3], stroke);
                painter.line_segment([p3, p4], stroke);
            }
        }

        let label = match (clamped, charging) {
            (Some(pct), true) => format!("{pct}% Charging"),
            (Some(pct), false) => format!("{pct}%"),
            (None, true) => "Charging".to_string(),
            (None, false) => "No data".to_string(),
        };
        let label_color = if clamped.is_some() || charging {
            token.fg
        } else {
            palette.text_muted
        };
        ui.label(
            RichText::new(label)
                .text_style(TextStyle::Small)
                .strong()
                .color(label_color),
        );
    })
    .response
}

/// Render a 4-bar cellular signal strength indicator (`0..=4` active bars) plus network type badge.
pub fn signal_bars(ui: &mut Ui, strength: i32, network_type: Option<&str>) -> Response {
    let palette = Palette::for_ui(ui);
    let active_bars = theme::clamp_signal_bars(strength);
    let tone = theme::signal_tone(strength);
    let token = palette.token(tone);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (bars_rect, _) = ui.allocate_exact_size(vec2(19.0, 14.0), Sense::hover());
        let painter = ui.painter();

        let bar_heights = [4.0_f32, 7.0, 10.0, 13.0];
        let bar_width = 3.2_f32;
        let gap = 1.8_f32;

        for (idx, height) in bar_heights.into_iter().enumerate() {
            let x = bars_rect.left() + idx as f32 * (bar_width + gap);
            let rect = Rect::from_min_size(
                pos2(x, bars_rect.bottom() - height),
                vec2(bar_width, height),
            );
            let fill = if (idx as u8) < active_bars {
                token.fg
            } else {
                palette.border_strong
            };
            painter.rect_filled(rect, CornerRadius::same(1), fill);
        }

        let net_text = match network_type.map(str::trim).filter(|s| !s.is_empty()) {
            Some(kind) => kind,
            None if active_bars == 0 => "No Signal",
            None => "Cellular",
        };
        ui.label(
            RichText::new(net_text)
                .text_style(TextStyle::Small)
                .strong()
                .color(if active_bars > 0 {
                    palette.text_primary
                } else {
                    palette.text_muted
                }),
        );
    })
    .response
}

/// Severity classification for transient toast notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToastKind {
    /// Neutral/informational toast.
    Info,
    /// Positive action completion toast.
    Success,
    /// Degraded/warning toast.
    Warning,
    /// Failure/error toast.
    Error,
}

impl ToastKind {
    /// Semantic [`Tone`] corresponding to this severity.
    #[must_use]
    pub const fn tone(self) -> Tone {
        match self {
            Self::Info => Tone::Info,
            Self::Success => Tone::Success,
            Self::Warning => Tone::Warning,
            Self::Error => Tone::Danger,
        }
    }

    /// Short uppercase severity badge text.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Info => "INFO",
            Self::Success => "OK",
            Self::Warning => "WARN",
            Self::Error => "ERROR",
        }
    }

    /// Default auto-dismiss duration for this severity.
    #[must_use]
    pub const fn default_ttl(self) -> Duration {
        match self {
            Self::Info | Self::Success => Duration::from_secs(4),
            Self::Warning => Duration::from_secs(5),
            Self::Error => Duration::from_secs(7),
        }
    }
}

/// One active toast item in [`ToastManager`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    /// Monotonic identifier used for dismissal and stable widget IDs.
    pub id: u64,
    /// Severity level.
    pub kind: ToastKind,
    /// Optional bold heading line.
    pub title: String,
    /// Body text.
    pub message: String,
    /// Creation timestamp.
    pub created_at: Instant,
    /// Time-to-live before automatic expiration.
    pub ttl: Duration,
}

impl Toast {
    /// Remaining fraction (`0.0..=1.0`) of lifetime at `now`.
    #[must_use]
    pub fn remaining_fraction(&self, now: Instant) -> f32 {
        let ttl_secs = self.ttl.as_secs_f32();
        if ttl_secs <= f32::EPSILON {
            return 0.0;
        }
        let elapsed = now.saturating_duration_since(self.created_at).as_secs_f32();
        (1.0 - (elapsed / ttl_secs)).clamp(0.0, 1.0)
    }

    /// Whether this toast has expired at or after `now`.
    #[must_use]
    pub fn is_expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.created_at) >= self.ttl
    }
}

/// Bounded, auto-expiring, dismissible toast notification stack manager.
#[derive(Debug, Default)]
pub struct ToastManager {
    next_id: u64,
    items: VecDeque<Toast>,
}

impl ToastManager {
    /// Create an empty toast stack.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueue a toast using `kind.default_ttl()` and the current wall-clock `Instant`.
    pub fn push(&mut self, kind: ToastKind, message: impl Into<String>) -> u64 {
        self.push_at(
            kind,
            String::new(),
            message.into(),
            kind.default_ttl(),
            Instant::now(),
        )
    }

    /// Enqueue a titled toast with custom `ttl` and explicit `now` timestamp.
    pub fn push_at(
        &mut self,
        kind: ToastKind,
        title: impl Into<String>,
        message: impl Into<String>,
        ttl: Duration,
        now: Instant,
    ) -> u64 {
        self.next_id = self.next_id.wrapping_add(1);
        let id = self.next_id;
        while self.items.len() >= MAX_TOASTS {
            self.items.pop_front();
        }
        self.items.push_back(Toast {
            id,
            kind,
            title: title.into(),
            message: message.into(),
            created_at: now,
            ttl,
        });
        id
    }

    /// Convenience helper for an informational toast.
    pub fn info(&mut self, message: impl Into<String>) -> u64 {
        self.push(ToastKind::Info, message)
    }

    /// Convenience helper for a success toast.
    pub fn success(&mut self, message: impl Into<String>) -> u64 {
        self.push(ToastKind::Success, message)
    }

    /// Convenience helper for a warning toast.
    pub fn warning(&mut self, message: impl Into<String>) -> u64 {
        self.push(ToastKind::Warning, message)
    }

    /// Convenience helper for an error toast.
    pub fn error(&mut self, message: impl Into<String>) -> u64 {
        self.push(ToastKind::Error, message)
    }

    /// Dismiss a single toast by ID, returning `true` if found.
    pub fn dismiss(&mut self, id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|toast| toast.id != id);
        self.items.len() != before
    }

    /// Clear every active toast.
    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// Remove all toasts expired as of `now`, returning the number evicted.
    pub fn prune_expired(&mut self, now: Instant) -> usize {
        let before = self.items.len();
        self.items.retain(|toast| !toast.is_expired(now));
        before.saturating_sub(self.items.len())
    }

    /// Number of active toasts.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether no toasts are currently active.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Iterate over active toasts in chronological order.
    pub fn iter(&self) -> impl Iterator<Item = &Toast> {
        self.items.iter()
    }

    /// Prune expired toasts and render the floating bottom-right overlay stack.
    pub fn show(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        self.prune_expired(now);
        if self.items.is_empty() {
            return;
        }

        let palette = Palette::for_ctx(ctx);
        let mut dismissed_id: Option<u64> = None;

        egui::Area::new(Id::unique("handfast_toast_stack"))
            .anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -16.0))
            .order(Order::Foreground)
            .role(egui::accesskit::Role::Alert)
            .show(ctx, |ui| {
                ui.set_max_width(340.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = SPACE_SM;
                    for toast in &self.items {
                        ui.push_id(toast.id, |ui| {
                            let token = palette.token(toast.kind.tone());
                            let remaining = toast.remaining_fraction(now);

                            let inner = Frame::new()
                                .fill(palette.bg_card_elevated)
                                .stroke(Stroke::new(1.0, token.border))
                                .corner_radius(CornerRadius::same(CARD_CORNER_RADIUS))
                                .inner_margin(Margin::symmetric(12, 10))
                                .show(ui, |ui| {
                                    ui.set_min_width(290.0);
                                    ui.set_max_width(332.0);
                                    ui.horizontal(|ui| {
                                        status_pill(ui, toast.kind.label(), toast.kind.tone());
                                        if !toast.title.is_empty() {
                                            ui.label(theme::body_strong(&palette, &toast.title));
                                        }
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if ui
                                                    .small_button(
                                                        RichText::new("Dismiss")
                                                            .color(palette.text_muted),
                                                    )
                                                    .clicked()
                                                {
                                                    dismissed_id = Some(toast.id);
                                                }
                                            },
                                        );
                                    });
                                    ui.add_space(SPACE_XS);
                                    ui.label(
                                        RichText::new(&toast.message).color(palette.text_primary),
                                    );
                                });

                            // Paint a crisp 2px remaining-lifetime progress bar along the bottom edge.
                            let rect = inner.response.rect;
                            let bar_w = ((rect.width() - 12.0) * remaining).max(0.0);
                            if bar_w > 0.5 {
                                let bar_rect = Rect::from_min_size(
                                    pos2(rect.left() + 6.0, rect.bottom() - 3.0),
                                    vec2(bar_w, 2.0),
                                );
                                ui.painter()
                                    .rect_filled(bar_rect, CornerRadius::same(1), token.fg);
                            }
                        });
                    }
                });
            });

        if let Some(id) = dismissed_id {
            self.dismiss(id);
        }
        ctx.request_repaint_after(Duration::from_millis(120));
    }
}

/// Interaction result emitted by [`search_bar`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SearchBarOutput {
    /// Query text changed during this frame (typing or clearing).
    pub changed: bool,
    /// The clear button was clicked this frame.
    pub cleared: bool,
    /// Enter was pressed while editing the query.
    pub submitted: bool,
}

/// Render a styled search/filter input bar with a vector magnifying glass and clear button.
pub fn search_bar(ui: &mut Ui, query: &mut String, hint: &str) -> SearchBarOutput {
    let palette = Palette::for_ui(ui);
    let mut output = SearchBarOutput::default();

    Frame::new()
        .fill(palette.bg_input)
        .stroke(Stroke::new(1.0, palette.border_strong))
        .corner_radius(CornerRadius::same(CONTROL_CORNER_RADIUS))
        .inner_margin(Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                // Vector magnifying-glass glyph so no Unicode font fallback is needed.
                let (icon_rect, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                let lens_center = pos2(icon_rect.left() + 5.5, icon_rect.top() + 5.5);
                let icon_stroke = Stroke::new(1.4, palette.text_muted);
                ui.painter().circle_stroke(lens_center, 4.0, icon_stroke);
                ui.painter().line_segment(
                    [
                        pos2(lens_center.x + 2.9, lens_center.y + 2.9),
                        pos2(icon_rect.right() - 1.5, icon_rect.bottom() - 1.5),
                    ],
                    icon_stroke,
                );

                let reserve_clear = if query.is_empty() { 4.0 } else { 52.0 };
                let edit_width = (ui.available_width() - reserve_clear).max(80.0);
                let response = ui.add(
                    TextEdit::singleline(query)
                        .hint_text(RichText::new(hint).color(palette.text_muted))
                        .frame(Frame::NONE)
                        .desired_width(edit_width),
                );
                if response.changed() {
                    output.changed = true;
                }
                if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    output.submitted = true;
                }

                if !query.is_empty()
                    && ui
                        .small_button(RichText::new("Clear").color(palette.text_secondary))
                        .clicked()
                {
                    query.clear();
                    output.changed = true;
                    output.cleared = true;
                }
            });
        });

    output
}

/// Render a centered enterprise empty-state card with an optional call-to-action button.
///
/// Returns `true` when `action_label` was provided and clicked.
pub fn empty_state_card(
    ui: &mut Ui,
    title: &str,
    description: &str,
    action_label: Option<&str>,
) -> bool {
    let palette = Palette::for_ui(ui);
    let mut clicked = false;

    Frame::new()
        .fill(palette.bg_card)
        .stroke(Stroke::new(1.0, palette.border_subtle))
        .corner_radius(CornerRadius::same(CARD_CORNER_RADIUS))
        .inner_margin(Margin::symmetric(24, 22))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.vertical_centered(|ui| {
                // Concentric vector emblem circle.
                let (badge_rect, _) = ui.allocate_exact_size(vec2(38.0, 38.0), Sense::hover());
                ui.painter()
                    .circle_filled(badge_rect.center(), 18.0, palette.accent_muted);
                ui.painter().circle_stroke(
                    badge_rect.center(),
                    18.0,
                    Stroke::new(1.0, palette.border_focus),
                );
                ui.painter()
                    .circle_filled(badge_rect.center(), 4.5, palette.accent);

                ui.add_space(SPACE_SM);
                ui.label(theme::card_title(&palette, title));
                ui.add_space(SPACE_XS);
                ui.label(theme::secondary_text(&palette, description));

                if let Some(cta) = action_label {
                    ui.add_space(SPACE_MD);
                    if primary_button(ui, cta).clicked() {
                        clicked = true;
                    }
                }
            });
        });

    clicked
}

/// Persistent sub-pixel accumulator state for [`virtual_touchpad`].
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct TouchpadState {
    accum_x: f32,
    accum_y: f32,
    scroll_accum_x: f32,
    scroll_accum_y: f32,
    drag_distance: f32,
}

impl TouchpadState {
    /// Reset accumulated sub-pixel remainders.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Accumulate a raw pointer drag delta scaled by `sensitivity`, returning
    /// non-zero integer `(dx, dy)` steps while retaining fractional remainders.
    pub fn accumulate_move(
        &mut self,
        raw_dx: f32,
        raw_dy: f32,
        sensitivity: f32,
    ) -> Option<(i32, i32)> {
        if !raw_dx.is_finite() || !raw_dy.is_finite() {
            return None;
        }
        let scale = if sensitivity.is_finite() {
            sensitivity.clamp(0.1, 10.0)
        } else {
            1.5
        };
        self.accum_x += raw_dx * scale;
        self.accum_y += raw_dy * scale;
        self.drag_distance += raw_dx.hypot(raw_dy);

        let dx = self.accum_x.trunc() as i32;
        let dy = self.accum_y.trunc() as i32;
        self.accum_x -= dx as f32;
        self.accum_y -= dy as f32;

        if dx != 0 || dy != 0 {
            Some((dx, dy))
        } else {
            None
        }
    }

    /// Accumulate raw scroll wheel deltas into non-zero integer `(dx, dy)` steps.
    pub fn accumulate_scroll(&mut self, raw_dx: f32, raw_dy: f32) -> Option<(i32, i32)> {
        if !raw_dx.is_finite() || !raw_dy.is_finite() {
            return None;
        }
        self.scroll_accum_x += raw_dx;
        self.scroll_accum_y += raw_dy;

        let dx = self.scroll_accum_x.trunc() as i32;
        let dy = self.scroll_accum_y.trunc() as i32;
        self.scroll_accum_x -= dx as f32;
        self.scroll_accum_y -= dy as f32;

        if dx != 0 || dy != 0 {
            Some((dx, dy))
        } else {
            None
        }
    }
}

/// Events emitted by one frame of [`virtual_touchpad`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TouchpadOutput {
    /// Non-zero integer `(dx, dy)` pointer movement delta when dragged.
    pub pointer_delta: Option<(i32, i32)>,
    /// Tap-to-click (left mouse click without dragging).
    pub primary_click: bool,
    /// Double-tap / double-click on the pad.
    pub double_click: bool,
    /// Secondary click (right mouse button) on the pad.
    pub secondary_click: bool,
    /// Middle mouse button click on the pad.
    pub middle_click: bool,
    /// Non-zero integer `(dx, dy)` scroll wheel delta while hovering the pad.
    pub scroll_delta: Option<(i32, i32)>,
    /// Normalized `(0..=1000, 0..=1000)` pointer position inside the pad when active/hovered,
    /// useful for virtual laser presenter mode.
    pub normalized_milli_pos: Option<(i32, i32)>,
    /// Whether the pointer is actively dragging across the touchpad.
    pub active: bool,
}

/// Interactive Virtual Touchpad Canvas using `Sense::click_and_drag()`.
///
/// Emits integer `(dx, dy)` pointer movement deltas, tap-to-click, double-click,
/// right-click, middle-click, and mouse-wheel scroll deltas for remote input.
pub fn virtual_touchpad(
    ui: &mut Ui,
    state: &mut TouchpadState,
    desired_size: Vec2,
    sensitivity: f32,
) -> TouchpadOutput {
    let palette = Palette::for_ui(ui);
    let size = vec2(desired_size.x.max(180.0), desired_size.y.max(140.0));
    let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let mut output = TouchpadOutput::default();

    if response.drag_started() {
        state.drag_distance = 0.0;
    }
    if response.dragged() {
        output.active = true;
        let delta = response.drag_delta();
        output.pointer_delta = state.accumulate_move(delta.x, delta.y, sensitivity);
    }

    // Distinguish tap-to-click from the release at the end of a drag gesture.
    if response.double_clicked() {
        output.double_click = true;
    } else if response.clicked() && state.drag_distance < 4.0 {
        output.primary_click = true;
    }
    if response.secondary_clicked() {
        output.secondary_click = true;
    }
    if response.middle_clicked() {
        output.middle_click = true;
    }
    if response.drag_stopped() {
        state.drag_distance = 0.0;
        state.accum_x = 0.0;
        state.accum_y = 0.0;
    }

    if response.hovered() {
        let scroll = ui.input(|i| i.smooth_scroll_delta);
        if scroll.x.abs() > 0.01 || scroll.y.abs() > 0.01 {
            output.scroll_delta = state.accumulate_scroll(scroll.x, scroll.y);
        }
    }

    let pointer_pos = response
        .interact_pointer_pos()
        .or_else(|| response.hover_pos())
        .filter(|pos| rect.contains(*pos));

    if let Some(pos) = pointer_pos {
        let nx = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
        let ny = ((pos.y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0);
        output.normalized_milli_pos = Some(((nx * 1000.0) as i32, (ny * 1000.0) as i32));
    }

    // Paint the recessed precision touchpad surface.
    let painter = ui.painter_at(rect);
    let border_color = if output.active {
        palette.accent
    } else if response.hovered() {
        palette.border_strong
    } else {
        palette.border_subtle
    };
    let border_width = if output.active { 1.5 } else { 1.0 };

    painter.rect(
        rect,
        CornerRadius::same(TOUCHPAD_CORNER_RADIUS),
        palette.bg_input,
        Stroke::new(border_width, border_color),
        StrokeKind::Inside,
    );

    // Subtle rule-of-thirds precision grid hairlines.
    let grid_color = if palette.dark_mode {
        Color32::from_rgba_unmultiplied_const(148, 163, 184, 18)
    } else {
        Color32::from_rgba_unmultiplied_const(100, 116, 139, 22)
    };
    let grid_stroke = Stroke::new(1.0, grid_color);
    for frac in [0.333_f32, 0.667_f32] {
        let x = rect.left() + rect.width() * frac;
        let y = rect.top() + rect.height() * frac;
        painter.vline(x, (rect.top() + 10.0)..=(rect.bottom() - 30.0), grid_stroke);
        painter.hline((rect.left() + 10.0)..=(rect.right() - 10.0), y, grid_stroke);
    }

    // Corner L-brackets for tactile framing.
    paint_corner_brackets(&painter, rect.shrink(10.0), palette.border_strong);

    // Bottom soft-button zone divider hairline and caption.
    let footer_y = rect.bottom() - 26.0;
    painter.hline(
        (rect.left() + 14.0)..=(rect.right() - 14.0),
        footer_y,
        Stroke::new(1.0, palette.border_subtle),
    );
    painter.vline(
        rect.center().x,
        (footer_y + 4.0)..=(rect.bottom() - 6.0),
        Stroke::new(1.0, palette.border_subtle),
    );
    painter.text(
        pos2(rect.center().x, footer_y - 10.0),
        Align2::CENTER_BOTTOM,
        "Drag to move  •  Tap to click  •  Right-click  •  Scroll wheel",
        egui::FontId::proportional(11.5),
        palette.text_muted,
    );
    painter.text(
        pos2(rect.left() + rect.width() * 0.25, footer_y + 13.0),
        Align2::CENTER_CENTER,
        "LEFT CLICK",
        egui::FontId::proportional(10.0),
        palette.text_muted,
    );
    painter.text(
        pos2(rect.left() + rect.width() * 0.75, footer_y + 13.0),
        Align2::CENTER_CENTER,
        "RIGHT CLICK",
        egui::FontId::proportional(10.0),
        palette.text_muted,
    );

    // Live cursor tracking reticle inside the canvas.
    if let Some(pos) = pointer_pos {
        let ring_radius = if output.active { 13.0 } else { 9.0 };
        painter.circle_filled(pos, ring_radius, palette.accent_muted);
        painter.circle_stroke(pos, ring_radius, Stroke::new(1.2, palette.accent));
        painter.circle_filled(pos, 2.5, palette.accent);
    }

    output
}

fn paint_corner_brackets(painter: &egui::Painter, rect: Rect, color: Color32) {
    let arm = 8.0_f32;
    let stroke = Stroke::new(1.2, color);
    let corners = [
        (rect.left_top(), vec2(arm, 0.0), vec2(0.0, arm)),
        (rect.right_top(), vec2(-arm, 0.0), vec2(0.0, arm)),
        (rect.left_bottom(), vec2(arm, 0.0), vec2(0.0, -arm)),
        (rect.right_bottom(), vec2(-arm, 0.0), vec2(0.0, -arm)),
    ];
    for (origin, dx, dy) in corners {
        let p_x: Pos2 = origin + dx;
        let p_y: Pos2 = origin + dy;
        painter.line_segment([origin, p_x], stroke);
        painter.line_segment([origin, p_y], stroke);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_manager_bounds_capacity_dismisses_and_expires() {
        let mut manager = ToastManager::new();
        let t0 = Instant::now();

        for idx in 0..8 {
            manager.push_at(
                ToastKind::Info,
                "Update",
                format!("msg {idx}"),
                Duration::from_secs(4),
                t0,
            );
        }
        assert_eq!(manager.len(), MAX_TOASTS);
        let first_kept = manager.iter().next().expect("non-empty").message.clone();
        assert_eq!(first_kept, "msg 3", "oldest 3 toasts evicted");

        let target_id = manager.iter().next().expect("non-empty").id;
        assert!(manager.dismiss(target_id));
        assert!(!manager.dismiss(target_id));
        assert_eq!(manager.len(), MAX_TOASTS - 1);

        // Before TTL: nothing pruned.
        assert_eq!(manager.prune_expired(t0 + Duration::from_secs(2)), 0);
        // At TTL: all pruned.
        assert_eq!(
            manager.prune_expired(t0 + Duration::from_secs(4)),
            MAX_TOASTS - 1
        );
        assert!(manager.is_empty());
    }

    #[test]
    fn touchpad_state_accumulates_fractional_pointer_and_scroll_deltas() {
        let mut pad = TouchpadState::default();

        // Three small 0.3px moves at 1.5x sensitivity (= 0.45px each -> 1.35px total).
        assert_eq!(pad.accumulate_move(0.3, -0.3, 1.5), None);
        assert_eq!(pad.accumulate_move(0.3, -0.3, 1.5), None);
        assert_eq!(pad.accumulate_move(0.3, -0.3, 1.5), Some((1, -1)));

        // Non-finite inputs never poison the accumulator.
        assert_eq!(pad.accumulate_move(f32::NAN, 1.0, 1.5), None);

        // Scroll accumulation handles fractional smooth wheel steps cleanly.
        assert_eq!(pad.accumulate_scroll(0.0, 0.6), None);
        assert_eq!(pad.accumulate_scroll(0.0, 0.6), Some((0, 1)));
    }

    #[test]
    fn all_widgets_render_headlessly_in_dark_and_light_themes() {
        for mode in [theme::ThemeMode::Dark, theme::ThemeMode::Light] {
            let ctx = egui::Context::default();
            theme::apply_theme(&ctx, mode);

            let mut query = "pixel".to_string();
            let mut pad_state = TouchpadState::default();
            let mut toasts = ToastManager::new();
            toasts.success("Paired device connected");

            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    show_card(ui, |ui| {
                        card_header(ui, "Telemetry", Some("Live link"), |ui| {
                            status_pill(ui, "Connected", Tone::Success);
                        });
                        metric_card(ui, "Latency", "4 ms", Some("LAN TLS 1.3"), Tone::Info);
                        battery_gauge(ui, Some(82), true);
                        battery_gauge(ui, Some(12), false);
                        battery_gauge(ui, None, false);
                        signal_bars(ui, 4, Some("5G"));
                        signal_bars(ui, 0, None);
                        let _ = primary_button(ui, "Ping");
                        let _ = danger_button(ui, "Unpair");
                        let _ = search_bar(ui, &mut query, "Filter devices...");
                        let _ = empty_state_card(
                            ui,
                            "No transfers",
                            "Drop files onto the window to share.",
                            Some("Browse files"),
                        );
                        let _ = virtual_touchpad(ui, &mut pad_state, vec2(260.0, 180.0), 1.5);
                    });
                });
                toasts.show(ui.ctx());
            });
            out.textures_delta.clear();
        }
    }
}
