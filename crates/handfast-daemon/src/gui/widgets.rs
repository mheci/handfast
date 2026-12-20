//! Reusable Rune + `rune_kit` UI components for the Handfast Linux desktop client.
//!
//! Includes the flame brand emblem (`flame_brand_mark`) and pure-Rust RGBA8 PNG
//! encoder (`encode_rgba_png`) for native Wayland/X11 window icons, semantic
//! status pills, KPI metric cards, section cards, tinted callouts, accessible
//! vector battery gauges and cellular signal bars, empty-state cards, an
//! auto-expiring `ToastManager` backed by `rune_kit::ToastRegion`, and an
//! interactive sub-pixel-accumulating `virtual_touchpad` for remote input and
//! laser presentation pointer steering.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use rune::{
    col, el, icon, row, svg_rgba_with_options, text, Align, Cursor, Drag, El, Phase, Pixels,
    PointerPress, SurfaceFit, SvgRasterOptions, Tx,
};
use rune_kit::{Callout, ControlSize, IconButton, IconButtonVariant, Kit, ToastRegion};

use crate::icon::{self, RgbaImage};

use super::theme::{
    self, Tone, CARD_RADIUS, CONTROL_RADIUS, PILL_RADIUS, SPACE_MD, SPACE_SM, SPACE_XS,
    TOUCHPAD_RADIUS,
};

/// Maximum number of simultaneous toasts kept on screen.
pub const MAX_TOASTS: usize = 5;

/// Embedded Handfast flame brand SVG (`packaging/linux/handfast.svg`).
const HANDFAST_FLAME_SVG: &[u8] = include_bytes!("../../../../packaging/linux/handfast.svg");

/// Rasterize the Handfast flame brand SVG into GPU/CPU-ready [`Pixels`], falling
/// back to the procedural supersampled renderer if SVG decoding ever fails.
#[must_use]
pub fn load_flame_brand_pixels(size: u32) -> Pixels {
    let target = size.max(16);
    if let Ok((w, h, rgba)) =
        svg_rgba_with_options(HANDFAST_FLAME_SVG, &SvgRasterOptions::new(target))
    {
        if w > 0 && h > 0 && rgba.len() == (w as usize) * (h as usize) * 4 {
            return Pixels::from_rgba(w, h, rgba);
        }
    }
    let fallback = icon::render_app_icon(target);
    Pixels::from_rgba(fallback.width, fallback.height, fallback.rgba)
}

/// Render the Handfast flame brand emblem at `size x size` logical points.
#[must_use]
pub fn flame_brand_mark(logo: &Pixels, size: f32) -> El {
    el().size(size, size)
        .pixels_fit(logo, SurfaceFit::Fit)
        .a11y_hidden()
}

/// Encode a straight-alpha [`RgbaImage`] into a valid, standards-compliant RGBA8
/// PNG container using stored DEFLATE blocks (zero external dependencies, zero `unsafe`),
/// suitable for `rune::set_app_icon` on Wayland (`xdg-toplevel-icon-v1`) and X11 (`_NET_WM_ICON`).
#[must_use]
pub fn encode_rgba_png(img: &RgbaImage) -> Vec<u8> {
    let width = img.width;
    let height = img.height;
    let row_bytes = (width as usize).saturating_mul(4);
    let expected_len = row_bytes.saturating_mul(height as usize);
    if width == 0 || height == 0 || img.rgba.len() != expected_len {
        return Vec::new();
    }

    // Raw PNG scanlines: 1 filter-type byte (0 = None) + width * 4 RGBA bytes per row.
    let mut raw = Vec::with_capacity((row_bytes + 1) * (height as usize));
    for y in 0..(height as usize) {
        raw.push(0u8);
        let start = y * row_bytes;
        raw.extend_from_slice(&img.rgba[start..start + row_bytes]);
    }

    // Wrap raw scanlines in a zlib stream (CMF=0x78, FLG=0x01) with stored DEFLATE blocks.
    let mut zlib = Vec::with_capacity(raw.len() + (raw.len() / 65_535 + 2) * 5 + 6);
    zlib.extend_from_slice(&[0x78, 0x01]);
    let chunks: Vec<&[u8]> = if raw.is_empty() {
        vec![&[]]
    } else {
        raw.chunks(65_535).collect()
    };
    for (idx, chunk) in chunks.iter().enumerate() {
        let is_last = idx + 1 == chunks.len();
        zlib.push(u8::from(is_last));
        let len = u16::try_from(chunk.len()).unwrap_or(u16::MAX);
        let nlen = !len;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&nlen.to_le_bytes());
        zlib.extend_from_slice(chunk);
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::with_capacity(zlib.len() + 64);
    png.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth = 8
    ihdr[9] = 6; // color type = 6 (RGBA)
    ihdr[10] = 0; // compression = deflate
    ihdr[11] = 0; // filter = adaptive
    ihdr[12] = 0; // interlace = none
    write_png_chunk(&mut png, *b"IHDR", &ihdr);
    write_png_chunk(&mut png, *b"IDAT", &zlib);
    write_png_chunk(&mut png, *b"IEND", &[]);
    png
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: [u8; 4], data: &[u8]) {
    let len = u32::try_from(data.len()).unwrap_or(u32::MAX);
    out.extend_from_slice(&len.to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(&chunk_type);
    out.extend_from_slice(data);
    let crc = crc32(&out[crc_start..]);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn adler32(bytes: &[u8]) -> u32 {
    const MOD_ADLER: u32 = 65_521;
    let mut s1: u32 = 1;
    let mut s2: u32 = 0;
    for &b in bytes {
        s1 = (s1 + u32::from(b)) % MOD_ADLER;
        s2 = (s2 + s1) % MOD_ADLER;
    }
    (s2 << 16) | s1
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

/// Render a capsule status badge/pill with a semantic status dot and strong label.
#[must_use]
pub fn status_pill(k: &Kit, label: impl Into<String>, tone: Tone) -> El {
    let sc = theme::tone_colors(k, tone);
    row()
        .h(22.0)
        .px(9.0)
        .gap(6.0)
        .center_y()
        .radius(PILL_RADIUS)
        .fill(sc.bg)
        .border(1.0, sc.border)
        .child(el().size(6.0, 6.0).radius(3.0).fill(sc.icon).a11y_hidden())
        .child(text(label.into()).font(k.ty.small_medium).color(sc.fg))
}

/// Render a responsive KPI metric card for dashboard summaries.
#[must_use]
pub fn kpi_card(
    k: &Kit,
    label: &str,
    value: impl Into<String>,
    detail: Option<&str>,
    tone: Tone,
) -> El {
    let sc = theme::tone_colors(k, tone);
    let mut card = col()
        .min_w(168.0)
        .padding(14.0)
        .gap(4.0)
        .radius(CARD_RADIUS)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(
            row()
                .gap(6.0)
                .center_y()
                .child(el().size(7.0, 7.0).radius(3.5).fill(sc.icon).a11y_hidden())
                .child(
                    text(label.to_owned())
                        .font(k.ty.small_medium)
                        .color(k.c.text_muted),
                ),
        )
        .child(
            text(value.into())
                .font(theme::heading_lg(k))
                .color(k.c.text_base),
        );

    if let Some(extra) = detail {
        card = card.child(
            text(extra.to_owned())
                .font(k.ty.caption())
                .color(k.c.text_muted)
                .wrap(),
        );
    }
    card
}

/// Render a standard elevated section card with a header row (title, optional subtitle,
/// optional trailing action/badge row) and body content.
#[must_use]
pub fn section_card(
    k: &Kit,
    title: &str,
    subtitle: Option<&str>,
    trailing: Option<El>,
    body: El,
) -> El {
    let mut heading = col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(
        text(title.to_owned())
            .font(theme::card_title_style(k))
            .color(k.c.text_base)
            .wrap(),
    );
    if let Some(sub) = subtitle {
        heading = heading.child(
            text(sub.to_owned())
                .font(k.ty.text_xsmall)
                .color(k.c.text_muted)
                .wrap(),
        );
    }

    let mut header = row().w_full().gap(SPACE_MD).items_center().child(heading);
    if let Some(right) = trailing {
        header = header.child(right);
    }

    col()
        .w_full()
        .padding(16.0)
        .gap(SPACE_MD)
        .radius(CARD_RADIUS)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(header)
        .child(body)
}

/// Render a semantically tinted callout banner (`Success`, `Warning`, `Danger`, `Info`, `Neutral`, `Accent`).
#[must_use]
pub fn tinted_callout(
    k: &Kit,
    tone: Tone,
    title: &str,
    description: &str,
    action: Option<El>,
) -> El {
    let mut callout = match tone {
        Tone::Success => Callout::success(),
        Tone::Warning => Callout::warning(),
        Tone::Danger => Callout::danger(),
        Tone::Info | Tone::Accent => Callout::info(),
        Tone::Neutral => Callout::neutral(),
    }
    .title(title.to_owned())
    .description(description.to_owned())
    .role(if tone == Tone::Danger {
        "alert"
    } else {
        "status"
    });

    if let Some(act) = action {
        callout = callout.action(act);
    }
    callout.build(k)
}

/// Render an accessible vector battery gauge (`0..=100%` or unknown) with a charging indicator.
#[must_use]
pub fn battery_gauge(k: &Kit, charge: Option<i32>, charging: bool) -> El {
    let clamped = charge.map(|pct| pct.clamp(0, 100));
    let tone = theme::battery_tone(clamped, charging);
    let sc = theme::tone_colors(k, tone);

    let (display_label, a11y_label) = match (clamped, charging) {
        (Some(pct), true) => (
            format!("{pct}% Charging"),
            format!("Battery {pct} percent, charging"),
        ),
        (Some(pct), false) => (format!("{pct}%"), format!("Battery {pct} percent")),
        (None, true) => ("Charging".to_string(), "Battery charging".to_string()),
        (None, false) => (
            "No data".to_string(),
            "Battery level unavailable".to_string(),
        ),
    };

    let outline = if charging { sc.fg } else { k.c.border_strong };
    let inner_max = 22.0_f32;
    let fill_w = clamped.map_or(0.0, |pct| {
        (inner_max * (pct as f32 / 100.0)).clamp(0.0, inner_max)
    });

    let mut body = row()
        .size(28.0, 13.0)
        .padding(2.0)
        .center_y()
        .radius(3.0)
        .fill(k.c.bg_deep)
        .border(1.0, outline)
        .a11y_hidden();
    if fill_w >= 1.0 {
        body = body.child(el().w(fill_w).h_full().radius(1.5).fill(sc.fg));
    }

    let nub = el().size(2.5, 6.0).radius(1.0).fill(outline).a11y_hidden();

    let label_color = if clamped.is_some() || charging {
        sc.fg
    } else {
        k.c.text_muted
    };

    let mut gauge = row()
        .gap(6.0)
        .center_y()
        .role("img")
        .label(a11y_label)
        .child(
            row()
                .gap(1.5)
                .center_y()
                .a11y_hidden()
                .child(body)
                .child(nub),
        );

    if charging {
        gauge = gauge.child(icon(&theme::ICON_BOLT, 12.0).color(sc.fg).a11y_hidden());
    }

    gauge.child(
        text(display_label)
            .font(k.ty.small_medium)
            .color(label_color)
            .a11y_hidden(),
    )
}

/// Render an accessible 4-bar cellular signal strength indicator (`0..=4` active bars) plus network badge.
#[must_use]
pub fn signal_bars(k: &Kit, strength: i32, network_type: Option<&str>) -> El {
    let active_bars = theme::clamp_signal_bars(strength);
    let tone = theme::signal_tone(strength);
    let sc = theme::tone_colors(k, tone);

    let net_text = match network_type.map(str::trim).filter(|s| !s.is_empty()) {
        Some(kind) => kind.to_owned(),
        None if active_bars == 0 => "No Signal".to_owned(),
        None => "Cellular".to_owned(),
    };
    let a11y_label = format!("Signal {active_bars} of 4 bars, {net_text}");

    let mut bars = row().h(14.0).gap(2.0).items_end().a11y_hidden();
    for (idx, bar_h) in [4.0_f32, 7.0, 10.0, 13.0].into_iter().enumerate() {
        let color = if (idx as u8) < active_bars {
            sc.fg
        } else {
            k.c.border_strong
        };
        bars = bars.child(el().size(3.2, bar_h).radius(1.0).fill(color));
    }

    row()
        .gap(6.0)
        .center_y()
        .role("img")
        .label(a11y_label)
        .child(bars)
        .child(
            text(net_text)
                .font(k.ty.small_medium)
                .color(if active_bars > 0 {
                    k.c.text_base
                } else {
                    k.c.text_muted
                })
                .a11y_hidden(),
        )
}

/// Render a centered empty-state placeholder card with an optional call-to-action button.
#[must_use]
pub fn empty_state_card(k: &Kit, title: &str, description: &str, action: Option<El>) -> El {
    let accent = theme::tone_colors(k, Tone::Accent);
    let emblem = row()
        .size(40.0, 40.0)
        .center()
        .radius(20.0)
        .fill(accent.bg)
        .border(1.0, accent.border)
        .a11y_hidden()
        .child(el().size(10.0, 10.0).radius(5.0).fill(accent.icon));

    let mut card = col()
        .w_full()
        .padding(24.0)
        .gap(SPACE_SM)
        .items_center()
        .radius(CARD_RADIUS)
        .fill(k.c.layer_01)
        .border(1.0, k.c.border_muted)
        .child(emblem)
        .child(
            text(title.to_owned())
                .font(theme::card_title_style(k))
                .color(k.c.text_base)
                .align(Align::Center)
                .wrap(),
        )
        .child(
            text(description.to_owned())
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .align(Align::Center)
                .max_w(520.0)
                .wrap(),
        );

    if let Some(cta) = action {
        card = card.child(row().pt(SPACE_XS).child(cta));
    }
    card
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
    /// Monotonic identifier used for dismissal and stable widget keys.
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

    /// Remaining duration before expiration at `now`, or `None` if already expired.
    #[must_use]
    pub fn remaining_duration(&self, now: Instant) -> Option<Duration> {
        let elapsed = now.saturating_duration_since(self.created_at);
        self.ttl.checked_sub(elapsed).filter(|d| !d.is_zero())
    }

    /// Whether this toast has expired at or after `now`.
    #[must_use]
    pub fn is_expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.created_at) >= self.ttl
    }
}

/// Maximum character length for a toast heading.
pub const MAX_TOAST_TITLE_CHARS: usize = 48;

/// Maximum character length for a toast body line.
pub const MAX_TOAST_MESSAGE_CHARS: usize = 110;

/// Collapse whitespace and cap a toast heading to a short single line.
#[must_use]
pub fn sanitize_toast_title(raw: &str) -> String {
    let flat = collapse_single_line(raw);
    truncate_on_word_boundary(&flat, MAX_TOAST_TITLE_CHARS)
}

/// Guarantee every user-facing toast body is a short, plain-English single line
/// free of raw CLI command dumps, OS error codes, IPC socket paths, or filesystem paths.
#[must_use]
pub fn sanitize_toast_message(raw: &str) -> String {
    let flat = collapse_single_line(raw);
    if flat.is_empty() {
        return String::new();
    }
    let lower = flat.to_ascii_lowercase();

    if [
        "netsh ",
        "advfirewall",
        "ufw ",
        "firewall-cmd",
        "systemctl ",
        "schtasks ",
        "reg add",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return if lower.contains("firewall") {
            "Allow Handfast in your firewall in Settings if devices can't connect.".to_string()
        } else {
            "Check Settings to finish setup.".to_string()
        };
    }

    if [
        "not running",
        "control pipe",
        "named pipe",
        "\\\\.\\pipe\\",
        "connection refused",
        "control.sock",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return "Handfast isn't running yet.".to_string();
    }

    if lower.contains("timed out") || lower.contains("timeout") {
        return "Request timed out. Make sure the device is nearby.".to_string();
    }

    if lower.contains("access is denied")
        || lower.contains("permission denied")
        || lower.contains("unauthorized")
    {
        return "Permission denied.".to_string();
    }

    if [
        "not connected",
        "disconnected",
        "broken pipe",
        "reset by peer",
        "unreachable",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return "Device isn't connected.".to_string();
    }

    if ["invalid json", "deserialize", "serde", "panic"]
        .iter()
        .any(|needle| lower.contains(needle))
    {
        return "Something went wrong. Please try again.".to_string();
    }

    let cleaned = if let Some(idx) = lower.find("(os error") {
        flat[..idx].trim().trim_end_matches([':', ';', ','])
    } else {
        flat.as_str()
    };

    if cleaned.is_empty() || contains_raw_path(cleaned) {
        return "Something went wrong. Please try again.".to_string();
    }

    truncate_on_word_boundary(cleaned, MAX_TOAST_MESSAGE_CHARS)
}

fn contains_raw_path(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    text.contains(":\\")
        || text.contains("\\\\")
        || lower.contains("/home/")
        || lower.contains("/users/")
        || lower.contains("/var/")
        || lower.contains("/tmp/")
        || lower.contains("/run/user/")
}

fn collapse_single_line(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(256));
    let mut prev_space = true;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn truncate_on_word_boundary(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let limit = max_chars.saturating_sub(1);
    let mut byte_end = text.len();
    for (idx, (b, _)) in text.char_indices().enumerate() {
        if idx == limit {
            byte_end = b;
            break;
        }
    }
    let prefix = &text[..byte_end];
    let cut = prefix
        .rfind(' ')
        .filter(|&pos| prefix[..pos].chars().count() >= max_chars / 2)
        .unwrap_or(byte_end);
    let trimmed = text[..cut].trim_end_matches([' ', ',', ';', ':']);
    format!("{trimmed}…")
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
        let clean_title = sanitize_toast_title(&title.into());
        let clean_message = sanitize_toast_message(&message.into());
        self.items.push_back(Toast {
            id,
            kind,
            title: clean_title,
            message: clean_message,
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

    /// Earliest delay until the next active toast expires after `now`.
    #[must_use]
    pub fn next_expiry_delay(&self, now: Instant) -> Option<Duration> {
        self.items
            .iter()
            .filter_map(|t| t.remaining_duration(now))
            .min()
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

    /// Build a `rune_kit` [`ToastRegion`] overlay element when at least one toast is active.
    #[must_use]
    pub fn build_overlay<S: 'static>(
        &self,
        k: &Kit,
        now: Instant,
        on_dismiss: impl Fn(&mut S, u64) + Copy + 'static,
    ) -> Option<El> {
        if self.items.is_empty() {
            return None;
        }
        let mut region = ToastRegion::new().pin(None, None, Some(20.0), Some(20.0));
        for item in &self.items {
            let id = item.id;
            let sc = theme::tone_colors(k, item.kind.tone());
            let heading = if item.title.trim().is_empty() {
                format!("[{}] Handfast", item.kind.label())
            } else {
                format!("[{}] {}", item.kind.label(), item.title)
            };
            let role = if item.kind == ToastKind::Error {
                "alert"
            } else {
                "status"
            };
            let lead_dot = el().size(8.0, 8.0).radius(4.0).fill(sc.icon).a11y_hidden();
            let close_btn = IconButton::new(&theme::ICON_CLOSE)
                .label("Dismiss notification")
                .variant(IconButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .on_press(move |s: &mut S, _tx: &mut Tx| on_dismiss(s, id))
                .build(k)
                .key(format!("hf-toast-close-{id}"));
            let frac = item.remaining_fraction(now).clamp(0.0, 1.0);
            let progress_bar = el()
                .w_full()
                .h(2.0)
                .radius(1.0)
                .fill(k.c.border_muted)
                .a11y_hidden()
                .child(el().w(frac * 320.0).h_full().radius(1.0).fill(sc.fg));
            let toast_el = col()
                .key(format!("hf-toast-{id}"))
                .role(role)
                .w(340.0)
                .padding(12.0)
                .gap(SPACE_XS)
                .radius(CARD_RADIUS)
                .fill(k.c.layer_02)
                .border(1.0, sc.border)
                .child(
                    row()
                        .w_full()
                        .gap(SPACE_SM)
                        .center_y()
                        .child(lead_dot)
                        .child(
                            col()
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .gap(2.0)
                                .child(
                                    text(heading)
                                        .font(k.ty.small_medium)
                                        .color(k.c.text_base)
                                        .wrap(),
                                )
                                .child(
                                    text(item.message.clone())
                                        .font(k.ty.caption())
                                        .color(k.c.text_muted)
                                        .wrap(),
                                ),
                        )
                        .child(close_btn),
                )
                .child(progress_bar);
            region = region.toast(toast_el);
        }
        Some(region.build(k))
    }
}

/// Incremental pointer and normalized presenter deltas produced by [`TouchpadState::step_drag`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TouchpadStepDelta {
    /// Whole-pixel cursor motion delta `(dx, dy)` in touchpad mode.
    pub move_delta: Option<(i32, i32)>,
    /// Normalized milli-unit delta `(dx_milli, dy_milli)` in laser presenter mode.
    pub presenter_delta: Option<(i32, i32)>,
}

/// Persistent sub-pixel accumulator state for [`virtual_touchpad`].
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct TouchpadState {
    accum_x: f32,
    accum_y: f32,
    scroll_accum_x: f32,
    scroll_accum_y: f32,
    drag_distance: f32,
    last_drag_dx: f32,
    last_drag_dy: f32,
    last_milli: Option<(i32, i32)>,
    dragging: bool,
}

impl TouchpadState {
    /// Reset accumulated sub-pixel remainders and active drag tracking.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Whether a pointer drag gesture is currently active on the touchpad.
    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        self.dragging
    }

    /// Begin a new drag gesture on `Phase::Down`.
    pub fn begin_drag(&mut self, norm_milli: Option<(i32, i32)>) {
        self.drag_distance = 0.0;
        self.last_drag_dx = 0.0;
        self.last_drag_dy = 0.0;
        self.accum_x = 0.0;
        self.accum_y = 0.0;
        self.last_milli = norm_milli;
        self.dragging = true;
    }

    /// Advance an active drag gesture from cumulative `Drag::{dx, dy}` and element-local
    /// coordinates, returning [`TouchpadStepDelta`].
    pub fn step_drag(
        &mut self,
        total_dx: f32,
        total_dy: f32,
        sensitivity: f32,
        norm_milli: Option<(i32, i32)>,
    ) -> TouchpadStepDelta {
        let step_dx = total_dx - self.last_drag_dx;
        let step_dy = total_dy - self.last_drag_dy;
        self.last_drag_dx = total_dx;
        self.last_drag_dy = total_dy;

        let move_delta = self.accumulate_move(step_dx, step_dy, sensitivity);
        let presenter_delta = match (self.last_milli, norm_milli) {
            (Some((px, py)), Some((mx, my))) => {
                let dx_m = (mx - px).clamp(-1000, 1000);
                let dy_m = (my - py).clamp(-1000, 1000);
                if dx_m != 0 || dy_m != 0 {
                    Some((dx_m, dy_m))
                } else {
                    None
                }
            }
            _ => None,
        };
        if norm_milli.is_some() {
            self.last_milli = norm_milli;
        }
        TouchpadStepDelta {
            move_delta,
            presenter_delta,
        }
    }

    /// Complete a drag gesture on `Phase::Up`, returning `true` when total pointer
    /// travel stayed within tap slop (`< 4.0pt`) and was not cancelled.
    pub fn end_drag(&mut self, cancelled: bool) -> bool {
        let was_tap = !cancelled && self.drag_distance < 4.0;
        self.dragging = false;
        self.drag_distance = 0.0;
        self.last_drag_dx = 0.0;
        self.last_drag_dy = 0.0;
        self.accum_x = 0.0;
        self.accum_y = 0.0;
        self.last_milli = None;
        was_tap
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

/// Discrete pointer/click/presenter event emitted by [`virtual_touchpad`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchpadEvent {
    /// Relative cursor move delta in pixels (`RemoteMove`).
    Move {
        /// Horizontal delta.
        dx: i32,
        /// Vertical delta.
        dy: i32,
    },
    /// Normalized `[-1000..=1000]` milli-unit laser presenter delta (`PresenterPointer`).
    Presenter {
        /// Normalized horizontal milli-delta.
        dx_milli: i32,
        /// Normalized vertical milli-delta.
        dy_milli: i32,
    },
    /// Tap-to-click or soft Left Click button.
    PrimaryClick,
    /// Double-click on the pad surface.
    DoubleClick,
    /// Right-click on the pad surface or soft Right Click button.
    SecondaryClick,
    /// Middle mouse button click on the pad surface.
    MiddleClick,
}

fn normalized_milli_from_drag(d: &Drag) -> Option<(i32, i32)> {
    if d.w <= 1.0 || d.h <= 1.0 || !d.x.is_finite() || !d.y.is_finite() {
        return None;
    }
    let nx = (d.x / d.w).clamp(0.0, 1.0);
    let ny = (d.y / d.h).clamp(0.0, 1.0);
    Some(((nx * 1000.0) as i32, (ny * 1000.0) as i32))
}

/// Render an interactive Virtual Touchpad / Laser Presenter canvas with sub-pixel
/// accumulation, tap-to-click, double-click, right-click, middle-click, and tactile
/// Left/Right soft-click buttons.
#[must_use]
pub fn virtual_touchpad<S: 'static>(
    k: &Kit,
    key: &str,
    presenter_mode: bool,
    dragging: bool,
    sensitivity: f32,
    state_lens: impl Fn(&mut S) -> &mut TouchpadState + 'static,
    on_event: impl Fn(&mut S, TouchpadEvent, &mut Tx) + 'static,
) -> El {
    let state_lens = std::rc::Rc::new(state_lens);
    let on_event = std::rc::Rc::new(on_event);
    let on_drag_ev = std::rc::Rc::clone(&on_event);
    let on_dbl_ev = std::rc::Rc::clone(&on_event);
    let on_sec_ev = std::rc::Rc::clone(&on_event);
    let on_mid_ev = std::rc::Rc::clone(&on_event);
    let on_left_ev = std::rc::Rc::clone(&on_event);
    let on_right_ev = on_event;

    let border_color = if dragging {
        k.c.border_focus
    } else {
        k.c.border_strong
    };
    let border_w = if dragging { 1.5 } else { 1.0 };

    let pad_label = if presenter_mode {
        "Laser presentation pointer trackpad"
    } else {
        "Remote cursor virtual touchpad"
    };
    let hint_copy = if presenter_mode {
        "Drag across pad to steer remote laser pointer"
    } else {
        "Drag to move  •  Tap to click  •  Double-click  •  Right-click"
    };

    let surface = col()
        .key(format!("{key}-surface"))
        .role("application")
        .label(pad_label)
        .w_full()
        .h(216.0)
        .center()
        .cursor(if presenter_mode {
            Cursor::Crosshair
        } else {
            Cursor::Pointer
        })
        .fill(k.c.bg_deep)
        .corners([TOUCHPAD_RADIUS, TOUCHPAD_RADIUS, 0.0, 0.0])
        .on_drag(move |s: &mut S, d: &mut Drag, tx: &mut Tx| {
            let norm = normalized_milli_from_drag(d);
            match d.phase {
                Phase::Down => {
                    state_lens(s).begin_drag(norm);
                }
                Phase::Move => {
                    let delta = state_lens(s).step_drag(d.dx, d.dy, sensitivity, norm);
                    if presenter_mode {
                        if let Some((dx_milli, dy_milli)) = delta.presenter_delta {
                            on_drag_ev(s, TouchpadEvent::Presenter { dx_milli, dy_milli }, tx);
                        }
                    } else if let Some((dx, dy)) = delta.move_delta {
                        on_drag_ev(s, TouchpadEvent::Move { dx, dy }, tx);
                    }
                }
                Phase::Up => {
                    let was_tap = state_lens(s).end_drag(d.cancelled());
                    if was_tap && !presenter_mode && d.clicks == 1 {
                        on_drag_ev(s, TouchpadEvent::PrimaryClick, tx);
                    }
                }
            }
        })
        .on_double_press(move |s: &mut S, tx: &mut Tx| {
            if !presenter_mode {
                on_dbl_ev(s, TouchpadEvent::DoubleClick, tx);
            }
        })
        .on_secondary_press(move |s: &mut S, _pt: PointerPress, tx: &mut Tx| {
            if !presenter_mode {
                on_sec_ev(s, TouchpadEvent::SecondaryClick, tx);
            }
        })
        .on_middle_press(move |s: &mut S, tx: &mut Tx| {
            if !presenter_mode {
                on_mid_ev(s, TouchpadEvent::MiddleClick, tx);
            }
        })
        .child(
            text(hint_copy)
                .font(k.ty.small_medium)
                .color(k.c.text_faint)
                .a11y_hidden(),
        );

    let left_btn = row()
        .key(format!("{key}-left-btn"))
        .grow(1.0)
        .h(34.0)
        .center()
        .fill(k.c.layer_02)
        .corners([0.0, 0.0, 0.0, TOUCHPAD_RADIUS])
        .cursor(Cursor::Pointer)
        .label("Touchpad Left Click")
        .on_press(move |s: &mut S, tx: &mut Tx| {
            on_left_ev(s, TouchpadEvent::PrimaryClick, tx);
        })
        .child(
            text("LEFT CLICK")
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .a11y_hidden(),
        );

    let right_btn = row()
        .key(format!("{key}-right-btn"))
        .grow(1.0)
        .h(34.0)
        .center()
        .fill(k.c.layer_02)
        .corners([0.0, 0.0, TOUCHPAD_RADIUS, 0.0])
        .cursor(Cursor::Pointer)
        .label("Touchpad Right Click")
        .on_press(move |s: &mut S, tx: &mut Tx| {
            on_right_ev(s, TouchpadEvent::SecondaryClick, tx);
        })
        .child(
            text("RIGHT CLICK")
                .font(k.ty.small_medium)
                .color(k.c.text_muted)
                .a11y_hidden(),
        );

    let footer = row()
        .w_full()
        .gap(1.0)
        .fill(k.c.border_muted)
        .pt(1.0)
        .child(left_btn)
        .child(right_btn);

    col()
        .key(key)
        .w_full()
        .radius(TOUCHPAD_RADIUS)
        .border(border_w, border_color)
        .fill(k.c.bg_deep)
        .child(surface)
        .child(footer)
}

/// Convenience helper wrapping an element in a recessed monospace well (`CONTROL_RADIUS`).
#[must_use]
pub fn code_well(k: &Kit, content: El) -> El {
    col()
        .w_full()
        .padding(10.0)
        .radius(CONTROL_RADIUS)
        .fill(k.c.bg_deep)
        .border(1.0, k.c.border_muted)
        .selection_group(true)
        .child(content)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rune::{Cx, Env, Runtime};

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

        assert_eq!(manager.prune_expired(t0 + Duration::from_secs(2)), 0);
        assert!(manager
            .next_expiry_delay(t0 + Duration::from_secs(2))
            .is_some());
        assert_eq!(
            manager.prune_expired(t0 + Duration::from_secs(4)),
            MAX_TOASTS - 1
        );
        assert!(manager.is_empty());
    }

    #[test]
    fn touchpad_state_accumulates_fractional_pointer_and_scroll_deltas() {
        let mut pad = TouchpadState::default();

        assert_eq!(pad.accumulate_move(0.3, -0.3, 1.5), None);
        assert_eq!(pad.accumulate_move(0.3, -0.3, 1.5), None);
        assert_eq!(pad.accumulate_move(0.3, -0.3, 1.5), Some((1, -1)));
        assert_eq!(pad.accumulate_move(f32::NAN, 1.0, 1.5), None);

        assert_eq!(pad.accumulate_scroll(0.0, 0.6), None);
        assert_eq!(pad.accumulate_scroll(0.0, 0.6), Some((0, 1)));

        pad.begin_drag(Some((500, 500)));
        assert!(pad.is_dragging());
        let delta = pad.step_drag(4.0, -2.0, 1.5, Some((550, 480)));
        assert_eq!(delta.move_delta, Some((6, -3)));
        assert_eq!(delta.presenter_delta, Some((50, -20)));
        assert!(!pad.end_drag(false));
    }

    #[test]
    fn png_encoder_and_flame_svg_produce_valid_app_icon_bytes() {
        let img = icon::render_app_icon(64);
        let png = encode_rgba_png(&img);
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(png.ends_with(b"IEND\xaeB`\x82"));
        assert_eq!(rune::set_app_icon(png), Ok(()));

        let pixels = load_flame_brand_pixels(64);
        assert_eq!(pixels.size(), (64, 64));
    }

    #[test]
    fn all_widgets_render_headlessly_and_pass_a11y_audit_in_dark_and_light_modes() {
        struct WidgetHarness {
            dark_kit: Kit,
            light_kit: Kit,
            logo: Pixels,
            pad: TouchpadState,
            toasts: ToastManager,
        }

        fn view(s: &WidgetHarness, cx: &mut Cx<WidgetHarness>) -> El {
            let k = if cx.system_dark() {
                &s.dark_kit
            } else {
                &s.light_kit
            };
            cx.foreground(k.c.text_base);
            cx.focus_ring(2.0, 2.0, k.c.border_focus);

            let mut overlays = Vec::new();
            if let Some(region) =
                s.toasts
                    .build_overlay(k, Instant::now(), |st: &mut WidgetHarness, id| {
                        st.toasts.dismiss(id);
                    })
            {
                overlays.push(region);
            }

            let body = col()
                .w_full()
                .padding(16.0)
                .gap(12.0)
                .fill(k.c.page)
                .child(
                    row()
                        .gap(8.0)
                        .center_y()
                        .child(flame_brand_mark(&s.logo, 28.0))
                        .child(status_pill(k, "Connected", Tone::Success))
                        .child(battery_gauge(k, Some(82), true))
                        .child(battery_gauge(k, None, false))
                        .child(signal_bars(k, 4, Some("5G")))
                        .child(signal_bars(k, 0, None)),
                )
                .child(kpi_card(
                    k,
                    "Daemon Engine",
                    "Running",
                    Some("up 2h 14m"),
                    Tone::Success,
                ))
                .child(section_card(
                    k,
                    "Touchpad",
                    Some("Interactive surface"),
                    None,
                    virtual_touchpad(
                        k,
                        "test-pad",
                        false,
                        s.pad.is_dragging(),
                        1.5,
                        |st: &mut WidgetHarness| &mut st.pad,
                        |_st, _ev, _tx| {},
                    ),
                ))
                .child(tinted_callout(
                    k,
                    Tone::Warning,
                    "SAS Verification",
                    "Compare code on both screens.",
                    None,
                ))
                .child(empty_state_card(
                    k,
                    "No Transfers",
                    "Drop files anywhere to stream.",
                    None,
                ));

            rune_kit::root(body, overlays)
        }

        for system_dark in [true, false] {
            let mut toasts = ToastManager::new();
            toasts.success("Paired device connected");
            let harness = WidgetHarness {
                dark_kit: theme::build_kit(true),
                light_kit: theme::build_kit(false),
                logo: load_flame_brand_pixels(64),
                pad: TouchpadState::default(),
                toasts,
            };
            let mut rt = Runtime::new(harness, view, (960.0, 760.0), Env::new(system_dark, 1.0));
            rt.frame(0.0);
            let issues = rt.a11y_audit();
            assert!(
                issues.is_empty(),
                "widget a11y issues (dark={system_dark}): {issues:#?}"
            );
        }
    }

    #[test]
    fn toast_sanitizer_strips_cli_dumps_paths_and_newlines() {
        let cli_dump = "registered tray autostart Handfast\nthe Windows firewall rules are missing; add them as an administrator with:\nnetsh advfirewall firewall add rule name=\"Handfast (UDP 1716)\" program=\"C:\\Users\\demo\\handfast.exe\"";
        let clean = sanitize_toast_message(cli_dump);
        assert!(!clean.contains("netsh"));
        assert!(!clean.contains("C:\\Users"));
        assert!(!clean.contains('\n'));
        assert!(clean.chars().count() <= MAX_TOAST_MESSAGE_CHARS);

        let pipe_err = sanitize_toast_message("cannot connect to control.sock (os error 111)");
        assert_eq!(pipe_err, "Handfast isn't running yet.");

        let mut mgr = ToastManager::new();
        mgr.push_at(
            ToastKind::Success,
            "Autostart Enabled",
            cli_dump,
            Duration::from_secs(4),
            Instant::now(),
        );
        let stored = mgr.iter().next().expect("toast stored");
        assert!(!stored.message.contains("netsh"));
        assert!(!stored.message.contains('\n'));
    }
}
