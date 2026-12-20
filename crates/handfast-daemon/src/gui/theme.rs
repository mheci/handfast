//! Visual design system, OKLab theme builder, semantic tokens, contact phone
//! normalization, and PII-redacted diagnostics formatter for the Handfast Linux
//! Rune desktop client.

use handfast_runtime::ContactSummary;
use rune::{Color, ColorScheme, Icon, TextStyle};
use rune_kit::{legible_on_all, BadgeVariant, Kit, PaletteFocus, PaletteSeed, StateColors};

use crate::doctor::{CheckStatus, DoctorReport};
pub use crate::prefs::ThemeMode;

use super::worker::DaemonState;

/// Extra-small spacing unit (`4pt`).
pub const SPACE_XS: f32 = 4.0;
/// Small spacing unit (`8pt`).
pub const SPACE_SM: f32 = 8.0;
/// Medium spacing unit (`12pt`).
pub const SPACE_MD: f32 = 12.0;
/// Large spacing unit (`16pt`).
pub const SPACE_LG: f32 = 16.0;
/// Section-level extra-large spacing unit (`24pt`).
pub const SPACE_XL: f32 = 24.0;

/// Corner radius for surface cards (`10pt`).
pub const CARD_RADIUS: f32 = 10.0;
/// Corner radius for buttons, inputs, and controls (`6pt`).
pub const CONTROL_RADIUS: f32 = 6.0;
/// Corner radius for capsule badges and pills (`999pt`).
pub const PILL_RADIUS: f32 = 999.0;
/// Corner radius for the interactive virtual touchpad surface (`12pt`).
pub const TOUCHPAD_RADIUS: f32 = 12.0;

/// Default left navigation sidebar width (`236pt`).
pub const SIDEBAR_WIDTH: f32 = 236.0;
/// Minimum resizable left navigation sidebar width (`196pt`).
pub const SIDEBAR_MIN_WIDTH: f32 = 196.0;
/// Maximum resizable left navigation sidebar width (`320pt`).
pub const SIDEBAR_MAX_WIDTH: f32 = 320.0;

/// Handfast bright flame orange brand accent for dark surfaces (`#F97316`).
pub const FLAME_ACCENT_DARK_SRGB: u32 = 0xF97316;
/// Handfast deep ember flame orange accent for light surfaces (`#C2410C`, WCAG AA >= 4.5:1).
pub const FLAME_ACCENT_LIGHT_SRGB: u32 = 0xC2410C;

/// WCAG 2.1 Level AA contrast ratio floor for normal body text (`4.5:1`).
pub const WCAG_AA_NORMAL_CONTRAST: f32 = 4.5;
/// WCAG 2.1 Level AA contrast ratio floor for large text and non-text UI graphics (`3.0:1`).
pub const WCAG_AA_LARGE_CONTRAST: f32 = 3.0;

/// Monochrome inline SVG icon: Overview dashboard grid.
pub const ICON_OVERVIEW: Icon = Icon {
    name: "hf-overview",
    view: 24.0,
    body: r#"<rect x="3" y="3" width="8" height="8" rx="2" stroke="currentColor" stroke-width="2" fill="none"/><rect x="13" y="3" width="8" height="5" rx="2" stroke="currentColor" stroke-width="2" fill="none"/><rect x="13" y="10" width="8" height="11" rx="2" stroke="currentColor" stroke-width="2" fill="none"/><rect x="3" y="13" width="8" height="8" rx="2" stroke="currentColor" stroke-width="2" fill="none"/>"#,
};

/// Monochrome inline SVG icon: Devices & pairing smartphone/link.
pub const ICON_DEVICES: Icon = Icon {
    name: "hf-devices",
    view: 24.0,
    body: r#"<rect x="6" y="2" width="12" height="20" rx="2.5" stroke="currentColor" stroke-width="2" fill="none"/><circle cx="12" cy="18" r="1" fill="currentColor"/>"#,
};

/// Monochrome inline SVG icon: Share & payload transfer arrow.
pub const ICON_SHARE: Icon = Icon {
    name: "hf-share",
    view: 24.0,
    body: r#"<path d="M12 3v12m0-12 4.5 4.5M12 3 7.5 7.5M4 15v4a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-4" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Monochrome inline SVG icon: Mirrored notifications & SMS bubble.
pub const ICON_MESSAGING: Icon = Icon {
    name: "hf-messaging",
    view: 24.0,
    body: r#"<path d="M21 12a8 8 0 0 1-8 8H7l-4 3v-6.5A8 8 0 1 1 21 12Z" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Monochrome inline SVG icon: Media, volume, commands, SFTP & contacts.
pub const ICON_MEDIA: Icon = Icon {
    name: "hf-media",
    view: 24.0,
    body: r#"<path d="M9 18V6l11-2v12" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"/><circle cx="6" cy="18" r="3" stroke="currentColor" stroke-width="2" fill="none"/><circle cx="17" cy="16" r="3" stroke="currentColor" stroke-width="2" fill="none"/>"#,
};

/// Monochrome inline SVG icon: Remote touchpad, keyboard & laser presenter.
pub const ICON_REMOTE_INPUT: Icon = Icon {
    name: "hf-remote-input",
    view: 24.0,
    body: r#"<rect x="3" y="4" width="18" height="16" rx="3" stroke="currentColor" stroke-width="2" fill="none"/><path d="M3 15h18M12 15v5" stroke="currentColor" stroke-width="2" fill="none"/>"#,
};

/// Monochrome inline SVG icon: 31-plugin matrix puzzle/grid.
pub const ICON_PLUGINS: Icon = Icon {
    name: "hf-plugins",
    view: 24.0,
    body: r#"<path d="M12 2 3 7l9 5 9-5-9-5ZM3 12l9 5 9-5M3 17l9 5 9-5" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Monochrome inline SVG icon: Settings & diagnostics sliders.
pub const ICON_SETTINGS: Icon = Icon {
    name: "hf-settings",
    view: 24.0,
    body: r#"<path d="M4 6h10M18 6h2M4 12h4M12 12h8M4 18h12M20 18h0" stroke="currentColor" stroke-width="2" stroke-linecap="round" fill="none"/><circle cx="16" cy="6" r="2" stroke="currentColor" stroke-width="2" fill="none"/><circle cx="10" cy="12" r="2" stroke="currentColor" stroke-width="2" fill="none"/><circle cx="18" cy="18" r="2" stroke="currentColor" stroke-width="2" fill="none"/>"#,
};

/// Monochrome inline SVG icon: Refresh / resync cycle.
pub const ICON_REFRESH: Icon = Icon {
    name: "hf-refresh",
    view: 24.0,
    body: r#"<path d="M20 11a8 8 0 1 0 2 5.3M20 4v7h-7" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Monochrome inline SVG icon: Charging lightning bolt.
pub const ICON_BOLT: Icon = Icon {
    name: "hf-bolt",
    view: 24.0,
    body: r#"<path d="M13 2 4 14h7l-1 8 9-12h-7l1-8Z" fill="currentColor"/>"#,
};

/// Monochrome inline SVG icon: Send / dispatch paper plane.
pub const ICON_SEND: Icon = Icon {
    name: "hf-send",
    view: 24.0,
    body: r#"<path d="m22 2-7 20-4-9-9-4 20-7ZM22 2 11 13" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Monochrome inline SVG icon: Close / dismiss cross.
pub const ICON_CLOSE: Icon = Icon {
    name: "hf-close",
    view: 24.0,
    body: r#"<path d="M18 6 6 18M6 6l12 12" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Convert [`ThemeMode`] into Rune's window/application [`ColorScheme`].
#[must_use]
pub const fn to_color_scheme(mode: ThemeMode) -> ColorScheme {
    match mode {
        ThemeMode::Dark => ColorScheme::Dark,
        ThemeMode::Light => ColorScheme::Light,
        ThemeMode::System => ColorScheme::System,
    }
}

/// Resolve whether dark mode should be active given `mode` and the host's `system_dark` flag.
#[must_use]
pub const fn resolve_dark(mode: ThemeMode, system_dark: bool) -> bool {
    match mode {
        ThemeMode::Dark => true,
        ThemeMode::Light => false,
        ThemeMode::System => system_dark,
    }
}

/// Semantic visual intent for badges, gauges, callouts, and toasts.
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
    /// Primary Handfast flame orange highlight.
    Accent,
}

/// Matched foreground ink, surface tint, hairline border, and icon color for a [`Tone`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SemanticColors {
    /// High-contrast foreground text ink (`>= 4.5:1` against `bg_base` and `layer_01`).
    pub fg: Color,
    /// Subtle surface background tint.
    pub bg: Color,
    /// `1pt` hairline border color.
    pub border: Color,
    /// Accent dot / glyph color.
    pub icon: Color,
}

/// Build the Handfast OKLab [`Kit`] for dark (`true`) or light (`false`) appearance.
///
/// Uses Handfast's bright orange flame emblem palette (`#F97316` on dark obsidian,
/// `#C2410C` on light alabaster) and enforces WCAG 2.1 Level AA (`>= 4.5:1`) contrast
/// across text, submit buttons, and semantic status tokens.
#[must_use]
pub fn build_kit(dark: bool) -> Kit {
    let seed = if dark {
        PaletteSeed {
            bg: Color::srgb(0x0D1117),
            fg: Color::srgb(0xF1F5F9),
            accent: Color::srgb(FLAME_ACCENT_DARK_SRGB),
        }
    } else {
        PaletteSeed {
            bg: Color::srgb(0xF8FAFC),
            fg: Color::srgb(0x0F172A),
            accent: Color::srgb(FLAME_ACCENT_LIGHT_SRGB),
        }
    };

    let mut kit = Kit::from_palette_focus(seed, PaletteFocus::Accent);
    kit.segments_fit_labels = true;
    kit.popover_escape = true;
    // Keep TextInput and TextArea inner editors at >= 24pt line height for WCAG 2.2 AA touch targets.
    kit.ty.ui_compact = kit.ty.ui_compact.lh(24.0);
    kit.metrics.text_area = Some(rune_kit::TextAreaMetrics {
        style: kit.ty.ui.lh(24.0),
        padding: 8.0,
    });

    let surfaces = [kit.c.bg_base, kit.c.layer_01, kit.c.layer_02];
    kit.c.text_base = legible_on_all(kit.c.text_base, &surfaces, WCAG_AA_NORMAL_CONTRAST);
    kit.c.text_muted = legible_on_all(kit.c.text_muted, &surfaces, WCAG_AA_NORMAL_CONTRAST);
    kit.c.text_accent = legible_on_all(kit.c.text_accent, &surfaces, WCAG_AA_NORMAL_CONTRAST);
    kit.c.icon_accent = kit.c.text_accent;

    let submit_fg_seed = if dark {
        Color::srgb(0x0D1117)
    } else {
        Color::WHITE
    };
    kit.c.submit_fg = legible_on_all(submit_fg_seed, &[kit.c.bg_accent], WCAG_AA_NORMAL_CONTRAST);
    kit.c.submit_icon = kit.c.submit_fg;

    let enforce_state = |state: StateColors| -> StateColors {
        let fg = legible_on_all(state.fg, &surfaces, WCAG_AA_NORMAL_CONTRAST);
        StateColors {
            fg,
            icon: fg,
            ..state
        }
    };
    kit.c.success = enforce_state(kit.c.success);
    kit.c.warning = enforce_state(kit.c.warning);
    kit.c.danger = enforce_state(kit.c.danger);
    kit.c.info = enforce_state(kit.c.info);

    kit
}

/// Resolve semantic foreground, background, border, and icon colors for `tone` from `k`.
#[must_use]
pub fn tone_colors(k: &Kit, tone: Tone) -> SemanticColors {
    let from_state = |s: StateColors| SemanticColors {
        fg: s.fg,
        bg: s.bg,
        border: s.border,
        icon: s.icon,
    };
    match tone {
        Tone::Success => from_state(k.c.success),
        Tone::Warning => from_state(k.c.warning),
        Tone::Danger => from_state(k.c.danger),
        Tone::Info => from_state(k.c.info),
        Tone::Neutral => SemanticColors {
            fg: k.c.text_muted,
            bg: k.c.layer_02,
            border: k.c.border_base,
            icon: k.c.icon_muted,
        },
        Tone::Accent => SemanticColors {
            fg: k.c.text_accent,
            bg: k.c.bg_accent.mix(k.c.layer_01, 0.86),
            border: k.c.border_focus,
            icon: k.c.icon_accent,
        },
    }
}

/// Map [`Tone`] to a `rune_kit` [`BadgeVariant`].
#[must_use]
pub const fn tone_badge_variant(tone: Tone) -> BadgeVariant {
    match tone {
        Tone::Success => BadgeVariant::Success,
        Tone::Warning => BadgeVariant::Warning,
        Tone::Danger => BadgeVariant::Danger,
        Tone::Info | Tone::Neutral => BadgeVariant::Neutral,
        Tone::Accent => BadgeVariant::Accent,
    }
}

/// Page heading typography style (`20pt` semibold).
#[must_use]
pub fn heading_lg(k: &Kit) -> TextStyle {
    TextStyle {
        size: 20.0,
        weight: 600.0,
        line_height: 26.0,
        ..k.ty.body_medium
    }
}

/// Section heading typography style (`16pt` semibold).
#[must_use]
pub fn heading_md(k: &Kit) -> TextStyle {
    TextStyle {
        size: 16.0,
        weight: 600.0,
        line_height: 22.0,
        ..k.ty.body_medium
    }
}

/// Card title typography style (`14pt` medium/semibold).
#[must_use]
pub const fn card_title_style(k: &Kit) -> TextStyle {
    k.ty.body_medium
}

/// Compute WCAG 2.1 relative luminance (`0.0..=1.0`) of an opaque linear-sRGB [`Color`].
#[must_use]
pub fn relative_luminance(color: Color) -> f32 {
    color.map_gamut_srgb().luminance().clamp(0.0, 1.0)
}

/// Compute the WCAG 2.1 contrast ratio (`1.0..=21.0`) between two opaque colors.
#[must_use]
pub fn contrast_ratio(a: Color, b: Color) -> f32 {
    let la = relative_luminance(a);
    let lb = relative_luminance(b);
    let (lighter, darker) = if la >= lb { (la, lb) } else { (lb, la) };
    (lighter + 0.05) / (darker + 0.05)
}

/// Return `true` when `fg` over `bg` meets WCAG 2.1 AA normal-text contrast (`>= 4.5:1`).
#[must_use]
pub fn meets_wcag_aa(fg: Color, bg: Color) -> bool {
    contrast_ratio(fg, bg) >= WCAG_AA_NORMAL_CONTRAST
}

/// Return `true` when `fg` over `bg` meets WCAG 2.1 AA large-text/UI contrast (`>= 3.0:1`).
#[must_use]
pub fn meets_wcag_aa_large(fg: Color, bg: Color) -> bool {
    contrast_ratio(fg, bg) >= WCAG_AA_LARGE_CONTRAST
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

/// Format daemon uptime at minute granularity (`< 1m`, `14m`, `2h 14m`) so idle
/// status surfaces never force `1 Hz` UI redraws.
#[must_use]
pub fn format_uptime_minutes(secs: u64) -> String {
    if secs < 60 {
        return "< 1m".to_string();
    }
    let total_mins = secs / 60;
    let hours = total_mins / 60;
    let mins = total_mins % 60;
    if hours == 0 {
        format!("{mins}m")
    } else {
        format!("{hours}h {mins}m")
    }
}

/// Normalize a phone number / SMS address to its trailing `7..=10` ASCII digits
/// so national (`(555) 010-9999`) and international (`+1 555-010-9999`) forms match.
///
/// Returns `None` for non-numeric addresses (e.g. alphanumeric sender IDs or emails)
/// or short codes with fewer than 7 digits.
#[must_use]
pub fn normalize_phone_tail(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('@') {
        return None;
    }
    let digits: Vec<u8> = trimmed.bytes().filter(u8::is_ascii_digit).collect();
    if digits.len() < 7 {
        return None;
    }
    let start = digits.len().saturating_sub(10);
    String::from_utf8(digits[start..].to_vec()).ok()
}

/// Return `true` when two phone numbers match by normalized trailing digits (`>= 7` digits).
#[must_use]
pub fn phones_match(a: &str, b: &str) -> bool {
    if a.trim().eq_ignore_ascii_case(b.trim()) && !a.trim().is_empty() {
        return true;
    }
    let (Some(ta), Some(tb)) = (normalize_phone_tail(a), normalize_phone_tail(b)) else {
        return false;
    };
    if ta == tb {
        return true;
    }
    let min_len = ta.len().min(tb.len());
    min_len >= 7 && (ta.ends_with(&tb) || tb.ends_with(&ta))
}

/// Resolve a synced vCard contact's `full_name` for an SMS/notification `address`.
#[must_use]
pub fn resolve_contact_display_name<'a>(
    address: &str,
    contacts: &'a [ContactSummary],
) -> Option<&'a str> {
    let trimmed = address.trim();
    if trimmed.is_empty() {
        return None;
    }
    for contact in contacts {
        let name = contact.full_name.trim();
        if name.is_empty() {
            continue;
        }
        if contact.phones.iter().any(|p| phones_match(trimmed, p)) {
            return Some(name);
        }
        if trimmed.contains('@')
            && contact
                .emails
                .iter()
                .any(|e| e.trim().eq_ignore_ascii_case(trimmed))
        {
            return Some(name);
        }
    }
    None
}

/// Deterministic PII scrubber for support diagnostics and log excerpts.
///
/// Redacts SFTP URIs and password fields, 64-hex SHA-256 certificate fingerprints
/// (plain or colon-delimited), 32-hex device IDs and UUIDs, IPv4 and IPv6 addresses,
/// E.164 / formatted phone numbers, and user home directory paths (`$HOME`, `/home/<user>`,
/// `/Users/<user>`, `C:\Users\<user>`).
#[must_use]
pub fn scrub_pii(input: &str) -> String {
    let mut text = scrub_home_paths(input);
    text = scrub_sftp_and_passwords(&text);
    text = scrub_colon_fingerprints(&text);
    text = scrub_hex_ids_and_ips(&text);
    text = scrub_phone_numbers(&text);
    text
}

/// Build a deterministic, PII-redacted Markdown diagnostics report ready for
/// pasting into GitHub issues without leaking fingerprints, device IDs, peer IPs,
/// SFTP secrets, phone numbers, or local usernames.
#[must_use]
pub fn build_redacted_diagnostics(
    report: &DoctorReport,
    state: &DaemonState,
    log_tail: Option<&str>,
) -> String {
    use std::fmt::Write as _;

    let mut md = String::with_capacity(2048);
    let _ = writeln!(md, "## Handfast Diagnostics Report");
    let _ = writeln!(md);
    let _ = writeln!(md, "- **Version**: `{}`", scrub_pii(&report.version));
    let _ = writeln!(md, "- **Platform**: `{}`", scrub_pii(&report.platform));
    let _ = writeln!(
        md,
        "- **Overall Health**: `{}`",
        if report.healthy {
            "healthy"
        } else {
            "issues-detected"
        }
    );
    let _ = writeln!(
        md,
        "- **Daemon Running**: `{}`",
        if report.daemon_running { "yes" } else { "no" }
    );
    if let Some(uptime) = report.daemon_uptime_secs {
        let _ = writeln!(
            md,
            "- **Daemon Uptime**: `{}`",
            format_uptime_minutes(uptime)
        );
    }
    let _ = writeln!(
        md,
        "- **Autostart Installed**: `{}`",
        if report.autostart_installed {
            "yes"
        } else {
            "no"
        }
    );
    if let Some(fw) = report.firewall_ok {
        let _ = writeln!(
            md,
            "- **Firewall Rules Detected**: `{}`",
            if fw { "yes" } else { "no" }
        );
    }

    match state {
        DaemonState::Running(snap) => {
            let connected_paired = snap.status.paired.iter().filter(|d| d.connected).count();
            let _ = writeln!(
                md,
                "- **Session Counts**: `{connected_paired}` connected paired / `{}` total paired / `{}` pending pairings / `{}` active transfers",
                snap.status.paired.len(),
                snap.status.pending_pairings.len(),
                snap.status.transfers.len()
            );
        }
        DaemonState::Unreachable(err) => {
            let _ = writeln!(
                md,
                "- **GUI Control State**: `unreachable` ({})",
                scrub_pii(err)
            );
        }
        DaemonState::Stopped => {
            let _ = writeln!(md, "- **GUI Control State**: `stopped`");
        }
        DaemonState::Unknown => {
            let _ = writeln!(md, "- **GUI Control State**: `connecting`");
        }
    }

    if let Some(stats) = &report.store_stats {
        let _ = writeln!(
            md,
            "- **State Store (`state.db`)**: `{}` bytes, `{}` paired pins, `{}` plugin overrides, `{}` settings",
            stats.file_bytes,
            stats.paired_count,
            stats.plugin_override_count,
            stats.setting_count
        );
    }

    let caps = &report.capabilities;
    let _ = writeln!(md);
    let _ = writeln!(md, "### Desktop Adapter Capabilities");
    let _ = writeln!(
        md,
        "`clipboard={}` `notifications={}` `media={}` `volume={}` `input={}` `screensaver={}` `lock={}` `shell={}` `files={}` `battery={}` `presenter={}` `telephony={}` `contacts={}` `display={}`",
        caps.clipboard,
        caps.notifications,
        caps.media,
        caps.volume,
        caps.input,
        caps.screensaver,
        caps.lock,
        caps.shell,
        caps.files,
        caps.battery,
        caps.presenter,
        caps.telephony,
        caps.contacts,
        caps.display
    );

    let _ = writeln!(md);
    let _ = writeln!(md, "### Doctor Checks");
    for check in &report.checks {
        let badge = match check.status {
            CheckStatus::Ok => "OK",
            CheckStatus::Warn => "WARN",
            CheckStatus::Fail => "FAIL",
        };
        let _ = writeln!(
            md,
            "- **[{}]** `{}`: {}",
            badge,
            scrub_pii(&check.name),
            scrub_pii(&check.detail)
        );
    }

    if let Some(raw_logs) = log_tail.map(str::trim).filter(|s| !s.is_empty()) {
        let lines: Vec<&str> = raw_logs.lines().collect();
        let start = lines.len().saturating_sub(30);
        let _ = writeln!(md);
        let _ = writeln!(md, "### Recent Daemon Log Tail (Redacted)");
        let _ = writeln!(md, "```text");
        for line in &lines[start..] {
            let _ = writeln!(md, "{}", scrub_pii(line));
        }
        let _ = writeln!(md, "```");
    }

    md
}

fn scrub_home_paths(input: &str) -> String {
    let mut out = input.to_string();
    for var in ["HOME", "USERPROFILE"] {
        if let Some(val) = std::env::var_os(var) {
            let s = val.to_string_lossy();
            if s.len() >= 3 && s != "/" && s != "\\" {
                out = out.replace(s.as_ref(), "~");
            }
        }
    }
    for prefix in [
        "/home/",
        "/Users/",
        "C:\\Users\\",
        "c:\\Users\\",
        "C:/Users/",
        "c:/Users/",
    ] {
        out = replace_prefixed_user_segment(&out, prefix);
    }
    out
}

fn replace_prefixed_user_segment(input: &str, prefix: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find(prefix) {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + prefix.len()..];
        let user_len = after
            .find(|c: char| {
                matches!(
                    c,
                    '/' | '\\' | ' ' | '\t' | '\r' | '\n' | '"' | '\'' | ')' | ']' | '`' | ','
                )
            })
            .unwrap_or(after.len());
        if user_len > 0 {
            out.push('~');
            rest = &after[user_len..];
        } else {
            out.push_str(prefix);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn scrub_sftp_and_passwords(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = find_ascii_case_insensitive(rest, "sftp://") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let end = after
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | '>' | '`'))
            .unwrap_or(after.len());
        out.push_str("sftp://<redacted-sftp>");
        rest = &after[end..];
    }
    out.push_str(rest);

    // Scrub `password=...`, `password: ...`, or `"password": "..."` patterns.
    let mut cleaned = String::with_capacity(out.len());
    let mut cur = out.as_str();
    while let Some(pos) = find_ascii_case_insensitive(cur, "password") {
        cleaned.push_str(&cur[..pos]);
        let after_kw = &cur[pos + "password".len()..];
        let trimmed = after_kw.trim_start_matches(['"', '\'', ' ']);
        if let Some(after_sep) = trimmed
            .strip_prefix('=')
            .or_else(|| trimmed.strip_prefix(':'))
        {
            let ws_trimmed = after_sep.trim_start();
            cleaned.push_str("password=<redacted>");
            if let Some(quoted) = ws_trimmed.strip_prefix('"') {
                let end = quoted.find('"').map_or(quoted.len(), |i| i + 1);
                cur = &quoted[end..];
            } else if let Some(quoted) = ws_trimmed.strip_prefix('\'') {
                let end = quoted.find('\'').map_or(quoted.len(), |i| i + 1);
                cur = &quoted[end..];
            } else {
                let end = ws_trimmed
                    .find(|c: char| c.is_whitespace() || matches!(c, ',' | ')' | ']' | '}' | ';'))
                    .unwrap_or(ws_trimmed.len());
                cur = &ws_trimmed[end..];
            }
        } else {
            cleaned.push_str(&cur[pos..pos + "password".len()]);
            cur = after_kw;
        }
    }
    cleaned.push_str(cur);
    cleaned
}

fn find_ascii_case_insensitive(haystack: &str, needle_lower: &str) -> Option<usize> {
    let nlen = needle_lower.len();
    if nlen == 0 || haystack.len() < nlen {
        return None;
    }
    let hbytes = haystack.as_bytes();
    let nbytes = needle_lower.as_bytes();
    (0..=hbytes.len() - nlen).find(|&i| {
        haystack.is_char_boundary(i)
            && hbytes[i..i + nlen]
                .iter()
                .zip(nbytes)
                .all(|(a, b)| a.to_ascii_lowercase() == *b)
    })
}

fn scrub_colon_fingerprints(input: &str) -> String {
    // 32 colon-separated hex byte pairs = 95 ASCII chars: `AA:BB:...:FF`.
    const COLON_FP_LEN: usize = 95;
    if input.len() < COLON_FP_LEN {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    let mut copied = 0;
    while i + COLON_FP_LEN <= bytes.len() {
        let candidate = &bytes[i..i + COLON_FP_LEN];
        let valid = (0..32).all(|pair| {
            let base = pair * 3;
            candidate[base].is_ascii_hexdigit()
                && candidate[base + 1].is_ascii_hexdigit()
                && (pair == 31 || candidate[base + 2] == b':')
        });
        let left_ok = i == 0 || !bytes[i - 1].is_ascii_hexdigit();
        let right_ok =
            i + COLON_FP_LEN == bytes.len() || !bytes[i + COLON_FP_LEN].is_ascii_hexdigit();
        if valid && left_ok && right_ok && input.is_char_boundary(i) {
            out.push_str(&input[copied..i]);
            out.push_str("<redacted-sha256>");
            i += COLON_FP_LEN;
            copied = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&input[copied..]);
    out
}

fn scrub_hex_ids_and_ips(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let is_token_char =
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'-' | b'_' | b'%');
        if !is_token_char {
            let ch = input[i..].chars().next().unwrap_or('\u{fffd}');
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let start = i;
        while i < bytes.len()
            && (bytes[i].is_ascii_alphanumeric()
                || matches!(bytes[i], b'.' | b':' | b'-' | b'_' | b'%'))
        {
            i += 1;
        }
        let token = &input[start..i];
        // Trim trailing punctuation like `.` or `:` at end of sentence while preserving them in `out`.
        let trimmed = token.trim_end_matches(['.', ':']);
        let suffix = &token[trimmed.len()..];
        out.push_str(&classify_and_scrub_token(trimmed));
        out.push_str(suffix);
    }
    out
}

fn classify_and_scrub_token(token: &str) -> String {
    if token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return "<redacted-sha256>".to_string();
    }
    if is_uuid(token) || (token.len() == 32 && token.bytes().all(|b| b.is_ascii_hexdigit())) {
        return "<redacted-device-id>".to_string();
    }
    // Check IPv4 (`a.b.c.d` or `a.b.c.d:port`).
    if let Some((host, port_opt)) = split_host_optional_port(token) {
        if is_ipv4(host) {
            return match port_opt {
                Some(port) => format!("<redacted-ip>:{port}"),
                None => "<redacted-ip>".to_string(),
            };
        }
    }
    if is_ipv6(token) {
        return "<redacted-ipv6>".to_string();
    }
    token.to_string()
}

fn is_uuid(s: &str) -> bool {
    if s.len() != 36 {
        return false;
    }
    s.bytes().enumerate().all(|(idx, b)| match idx {
        8 | 13 | 18 | 23 => b == b'-',
        _ => b.is_ascii_hexdigit(),
    })
}

fn split_host_optional_port(token: &str) -> Option<(&str, Option<&str>)> {
    if let Some((host, port)) = token.rsplit_once(':') {
        if !host.contains(':') && !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) {
            return Some((host, Some(port)));
        }
        return None;
    }
    Some((token, None))
}

fn is_ipv4(s: &str) -> bool {
    let mut count = 0;
    for part in s.split('.') {
        count += 1;
        if part.is_empty() || part.len() > 3 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        if part.parse::<u16>().map_or(true, |n| n > 255) {
            return false;
        }
    }
    count == 4
}

fn is_ipv6(s: &str) -> bool {
    let core = s.split('%').next().unwrap_or(s);
    let colon_count = core.bytes().filter(|&b| b == b':').count();
    if colon_count < 2 {
        return false;
    }
    // Preserve `HH:MM:SS(.mmm)` wall-clock timestamps.
    if colon_count == 2 && !core.contains("::") {
        let parts: Vec<&str> = core.split(':').collect();
        if parts.len() == 3
            && parts[0].len() == 2
            && parts[1].len() == 2
            && parts[0].bytes().all(|b| b.is_ascii_digit())
            && parts[1].bytes().all(|b| b.is_ascii_digit())
            && parts[2]
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'.' || b == b'Z')
        {
            return false;
        }
    }
    core.bytes()
        .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        && core.bytes().any(|b| b.is_ascii_hexdigit())
}

fn scrub_phone_numbers(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < bytes.len() {
        // Match `+` international phone numbers (`+1 555-010-9999`, `+201001234567`, etc.)
        // or `(NNN) NNN-NNNN` formatted numbers, avoiding ISO-8601 timestamps (`2026-12-20T...`).
        if bytes[i] == b'+'
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
            && i + 1 < bytes.len()
            && (bytes[i + 1].is_ascii_digit() || bytes[i + 1] == b'(')
        {
            let mut end = i + 1;
            let mut digits = 0usize;
            while end < bytes.len()
                && (bytes[end].is_ascii_digit() || matches!(bytes[end], b' ' | b'-' | b'(' | b')'))
            {
                if bytes[end].is_ascii_digit() {
                    digits += 1;
                }
                end += 1;
            }
            // Trim trailing spaces/punctuation that aren't part of the number.
            while end > i + 1 && matches!(bytes[end - 1], b' ' | b'-' | b'(') {
                end -= 1;
            }
            if (7..=15).contains(&digits) {
                out.push_str("<redacted-phone>");
                i = end;
                continue;
            }
        } else if bytes[i] == b'('
            && i + 13 <= bytes.len()
            && bytes[i + 1..i + 4].iter().all(u8::is_ascii_digit)
            && bytes[i + 4] == b')'
        {
            let mut end = i + 5;
            let mut digits = 3usize;
            while end < bytes.len()
                && (bytes[end].is_ascii_digit() || matches!(bytes[end], b' ' | b'-'))
            {
                if bytes[end].is_ascii_digit() {
                    digits += 1;
                }
                end += 1;
            }
            while end > i + 5 && matches!(bytes[end - 1], b' ' | b'-') {
                end -= 1;
            }
            if (10..=12).contains(&digits) {
                out.push_str("<redacted-phone>");
                i = end;
                continue;
            }
        }

        let ch = input[i..].chars().next().unwrap_or('\u{fffd}');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doctor::{DoctorCheck, DoctorStoreStats};
    use handfast_desktop::DesktopCapabilities;

    #[test]
    fn theme_mode_round_trips_and_resolves_color_scheme() {
        for mode in ThemeMode::ALL {
            assert_eq!(ThemeMode::parse(mode.as_str()), Some(mode));
            assert_eq!(
                ThemeMode::parse(&mode.as_str().to_ascii_uppercase()),
                Some(mode)
            );
            assert!(!mode.label().is_empty());
            assert!(!mode.short_label().is_empty());
        }
        assert_eq!(to_color_scheme(ThemeMode::Dark), ColorScheme::Dark);
        assert_eq!(to_color_scheme(ThemeMode::Light), ColorScheme::Light);
        assert_eq!(to_color_scheme(ThemeMode::System), ColorScheme::System);
        assert!(resolve_dark(ThemeMode::Dark, false));
        assert!(!resolve_dark(ThemeMode::Light, true));
        assert!(resolve_dark(ThemeMode::System, true));
        assert!(!resolve_dark(ThemeMode::System, false));
    }

    #[test]
    fn dark_and_light_flame_kits_satisfy_wcag_aa_contrast() {
        for dark in [true, false] {
            let kit = build_kit(dark);
            assert_eq!(kit.dark, dark);

            for surface in [kit.c.bg_base, kit.c.layer_01, kit.c.layer_02] {
                assert!(
                    meets_wcag_aa(kit.c.text_base, surface),
                    "text_base contrast < 4.5 (dark={dark}): {}",
                    contrast_ratio(kit.c.text_base, surface)
                );
                assert!(
                    meets_wcag_aa(kit.c.text_muted, surface),
                    "text_muted contrast < 4.5 (dark={dark}): {}",
                    contrast_ratio(kit.c.text_muted, surface)
                );
                assert!(
                    meets_wcag_aa(kit.c.text_accent, surface),
                    "text_accent contrast < 4.5 (dark={dark}): {}",
                    contrast_ratio(kit.c.text_accent, surface)
                );

                for tone in [
                    Tone::Success,
                    Tone::Warning,
                    Tone::Danger,
                    Tone::Info,
                    Tone::Neutral,
                    Tone::Accent,
                ] {
                    let sc = tone_colors(&kit, tone);
                    assert!(
                        meets_wcag_aa(sc.fg, surface),
                        "tone {tone:?} fg contrast < 4.5 (dark={dark}): {}",
                        contrast_ratio(sc.fg, surface)
                    );
                }
            }

            assert!(
                meets_wcag_aa(kit.c.submit_fg, kit.c.bg_accent),
                "submit_fg on flame bg_accent contrast < 4.5 (dark={dark}): {}",
                contrast_ratio(kit.c.submit_fg, kit.c.bg_accent)
            );
        }
    }

    #[test]
    fn semantic_tone_mappers_and_minute_uptime_formatting_work() {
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

        assert_eq!(format_uptime_minutes(0), "< 1m");
        assert_eq!(format_uptime_minutes(59), "< 1m");
        assert_eq!(format_uptime_minutes(60), "1m");
        assert_eq!(format_uptime_minutes(14 * 60 + 45), "14m");
        assert_eq!(format_uptime_minutes(2 * 3600 + 14 * 60 + 19), "2h 14m");
    }

    #[test]
    fn phone_tail_normalization_resolves_synced_contacts() {
        assert_eq!(
            normalize_phone_tail("+1 (555) 010-9999").as_deref(),
            Some("5550109999")
        );
        assert_eq!(
            normalize_phone_tail("555-010-9999").as_deref(),
            Some("5550109999")
        );
        assert_eq!(normalize_phone_tail("12345"), None);
        assert_eq!(normalize_phone_tail("alice@example.com"), None);

        let contacts = vec![ContactSummary {
            uid: "c1".to_string(),
            full_name: "Alice Johnson".to_string(),
            phones: vec!["+1 (555) 010-9999".to_string()],
            emails: vec!["alice@example.com".to_string()],
        }];
        assert_eq!(
            resolve_contact_display_name("5550109999", &contacts),
            Some("Alice Johnson")
        );
        assert_eq!(
            resolve_contact_display_name("+15550109999", &contacts),
            Some("Alice Johnson")
        );
        assert_eq!(
            resolve_contact_display_name("alice@example.com", &contacts),
            Some("Alice Johnson")
        );
        assert_eq!(
            resolve_contact_display_name("+15559990000", &contacts),
            None
        );
    }

    #[test]
    fn redacted_diagnostics_scrubs_fingerprints_device_ids_ips_passwords_phones_and_home() {
        let report = DoctorReport {
            healthy: true,
            version: "0.3.0".to_string(),
            platform: "linux".to_string(),
            daemon_running: true,
            daemon_pid: Some(4242),
            daemon_uptime_secs: Some(7450),
            autostart_installed: true,
            firewall_ok: Some(true),
            store_stats: Some(DoctorStoreStats {
                file_bytes: 16_384,
                device_count: 2,
                paired_count: 1,
                plugin_override_count: 1,
                setting_count: 2,
                has_identity: true,
                compacted: false,
            }),
            capabilities: DesktopCapabilities::default(),
            checks: vec![DoctorCheck {
                name: "state_dir".to_string(),
                status: CheckStatus::Ok,
                detail: "writable at /home/alice/.local/share/handfast".to_string(),
            }],
        };

        let sample_fp = "ab".repeat(32);
        let sample_dev = "0123456789abcdef0123456789abcdef";
        let log_tail = format!(
            "2026-12-20T21:15:38.123Z INFO peer={sample_dev} fp={sample_fp} addr=192.168.1.44:1716 v6=fe80::1a2b:3c4d sftp://kdeconnect:TopSecret99@192.168.1.44:1739 password=MySecretPass sms=+1 (555) 010-9999 dir=/home/alice/Downloads"
        );

        let md = build_redacted_diagnostics(&report, &DaemonState::Stopped, Some(&log_tail));
        assert!(md.contains("`0.3.0`"), "version preserved: {md}");
        assert!(
            md.contains("2026-12-20T21:15:38.123Z"),
            "timestamp preserved: {md}"
        );
        assert!(!md.contains(&sample_fp), "fingerprint leaked: {md}");
        assert!(!md.contains(sample_dev), "device id leaked: {md}");
        assert!(!md.contains("192.168.1.44"), "IPv4 leaked: {md}");
        assert!(!md.contains("fe80::1a2b:3c4d"), "IPv6 leaked: {md}");
        assert!(
            !md.contains("TopSecret99"),
            "SFTP URI password leaked: {md}"
        );
        assert!(!md.contains("MySecretPass"), "password field leaked: {md}");
        assert!(!md.contains("010-9999"), "phone leaked: {md}");
        assert!(!md.contains("/home/alice"), "username path leaked: {md}");
        assert!(
            md.contains("~/.local/share/handfast"),
            "home tilde replacement: {md}"
        );
    }
}
