//! Platform-neutral persistent desktop GUI preferences stored in `<data_dir>/gui.toml`.
//!
//! Shared between the Windows WinUI 3 desktop client (via the Rust C-ABI JSON
//! FFI bridge) and the Linux `eframe`/`egui` desktop client, using a
//! zero-dependency TOML subset parser and atomic writer.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Filename inside `data_dir` holding desktop GUI preferences.
pub const GUI_PREFS_FILE: &str = "gui.toml";

/// Default polling interval while the main window is visible (`1000ms`).
pub const DEFAULT_POLL_MS_VISIBLE: u64 = 1000;
/// Minimum allowed visible polling interval (`250ms`).
pub const MIN_POLL_MS_VISIBLE: u64 = 250;
/// Maximum allowed visible polling interval (`60_000ms`).
pub const MAX_POLL_MS_VISIBLE: u64 = 60_000;

/// Default polling interval while minimized / hidden to the system tray (`3000ms`).
pub const DEFAULT_POLL_MS_HIDDEN: u64 = 3000;
/// Minimum allowed hidden polling interval (`500ms`).
pub const MIN_POLL_MS_HIDDEN: u64 = 500;
/// Maximum allowed hidden polling interval (`120_000ms`).
pub const MAX_POLL_MS_HIDDEN: u64 = 120_000;

/// Default virtual touchpad pointer sensitivity multiplier (`1.5`).
pub const DEFAULT_TOUCHPAD_SENSITIVITY: f32 = 1.5;
/// Minimum allowed virtual touchpad pointer sensitivity (`0.1`).
pub const MIN_TOUCHPAD_SENSITIVITY: f32 = 0.1;
/// Maximum allowed virtual touchpad pointer sensitivity (`10.0`).
pub const MAX_TOUCHPAD_SENSITIVITY: f32 = 10.0;

/// User-selectable appearance mode persisted in `gui.toml`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    /// Dark theme surfaces (`ElementTheme.Dark` on WinUI 3, Enterprise Dark on Linux).
    #[default]
    #[serde(alias = "Dark", alias = "DARK")]
    Dark,
    /// Light theme surfaces (`ElementTheme.Light` on WinUI 3, Enterprise Light on Linux).
    #[serde(alias = "Light", alias = "LIGHT")]
    Light,
    /// Follow the operating system dark/light preference (`ElementTheme.Default` on WinUI 3).
    #[serde(
        alias = "System",
        alias = "SYSTEM",
        alias = "default",
        alias = "Default"
    )]
    System,
}

impl ThemeMode {
    /// All selectable modes in UI presentation order.
    pub const ALL: [Self; 3] = [Self::Dark, Self::Light, Self::System];

    /// Canonical lowercase serialization token for `gui.toml`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::Light => "light",
            Self::System => "system",
        }
    }

    /// Parse a theme token case-insensitively.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        let trimmed = value.trim();
        if trimmed.eq_ignore_ascii_case("dark") {
            Some(Self::Dark)
        } else if trimmed.eq_ignore_ascii_case("light") {
            Some(Self::Light)
        } else if trimmed.eq_ignore_ascii_case("system") {
            Some(Self::System)
        } else {
            None
        }
    }

    /// Full human-readable label for settings dropdowns.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Dark => "Enterprise Dark",
            Self::Light => "Enterprise Light",
            Self::System => "Follow System",
        }
    }

    /// Compact label for segmented header controls.
    #[must_use]
    pub const fn short_label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
            Self::System => "System",
        }
    }
}

/// User preferences for the Handfast desktop GUI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuiPrefs {
    /// Visual appearance mode (`dark`, `light`, or `system`).
    pub theme: ThemeMode,
    /// Hide the window to the system tray on close instead of exiting.
    pub close_to_tray: bool,
    /// Start hidden in the system tray when launched without explicit window focus.
    pub start_minimized: bool,
    /// Automatically spawn `handfast daemon` when the GUI starts and no daemon is running.
    pub auto_start_daemon: bool,
    /// Surface in-app / desktop alert notifications for incoming pairings and events.
    pub desktop_alerts: bool,
    /// Status poll cadence in milliseconds while the window is visible.
    pub poll_ms_visible: u64,
    /// Status poll cadence in milliseconds while hidden in the tray.
    pub poll_ms_hidden: u64,
    /// Pointer movement multiplier for the Remote Input virtual touchpad.
    pub touchpad_sensitivity: f32,
    /// Show verbose diagnostics, adapter coverage, raw IDs/fingerprints, wire packets, and logs.
    #[serde(default)]
    pub advanced_mode: bool,
}

impl Default for GuiPrefs {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Dark,
            close_to_tray: true,
            start_minimized: false,
            auto_start_daemon: false,
            desktop_alerts: true,
            poll_ms_visible: DEFAULT_POLL_MS_VISIBLE,
            poll_ms_hidden: DEFAULT_POLL_MS_HIDDEN,
            touchpad_sensitivity: DEFAULT_TOUCHPAD_SENSITIVITY,
            advanced_mode: false,
        }
    }
}

impl GuiPrefs {
    /// Resolve `<data_dir>/gui.toml`.
    #[must_use]
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join(GUI_PREFS_FILE)
    }

    /// Return a copy with numeric intervals and sensitivity clamped to safe bounds.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        self.poll_ms_visible = self
            .poll_ms_visible
            .clamp(MIN_POLL_MS_VISIBLE, MAX_POLL_MS_VISIBLE);
        self.poll_ms_hidden = self
            .poll_ms_hidden
            .clamp(MIN_POLL_MS_HIDDEN, MAX_POLL_MS_HIDDEN);
        if !self.touchpad_sensitivity.is_finite() {
            self.touchpad_sensitivity = DEFAULT_TOUCHPAD_SENSITIVITY;
        } else {
            self.touchpad_sensitivity = self
                .touchpad_sensitivity
                .clamp(MIN_TOUCHPAD_SENSITIVITY, MAX_TOUCHPAD_SENSITIVITY);
        }
        self
    }

    /// Clamped [`Duration`] for status polling while the window is visible.
    #[must_use]
    pub fn visible_poll_interval(&self) -> Duration {
        Duration::from_millis(
            self.poll_ms_visible
                .clamp(MIN_POLL_MS_VISIBLE, MAX_POLL_MS_VISIBLE),
        )
    }

    /// Clamped [`Duration`] for status polling while hidden to the system tray.
    #[must_use]
    pub fn hidden_poll_interval(&self) -> Duration {
        Duration::from_millis(
            self.poll_ms_hidden
                .clamp(MIN_POLL_MS_HIDDEN, MAX_POLL_MS_HIDDEN),
        )
    }

    /// Load preferences from an explicit file path.
    ///
    /// # Errors
    ///
    /// Fails if the file cannot be read or contains malformed TOML.
    pub fn load_from_path(path: &Path) -> io::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        Self::parse(&text).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    /// Load `<data_dir>/gui.toml`, returning defaults when absent and a non-fatal
    /// warning string alongside defaults when the file is unreadable or malformed.
    #[must_use]
    pub fn load_or_default(data_dir: &Path) -> (Self, Option<String>) {
        let path = Self::path(data_dir);
        match std::fs::read_to_string(&path) {
            Ok(text) => match Self::parse(&text) {
                Ok(prefs) => (prefs, None),
                Err(error) => (
                    Self::default(),
                    Some(format!(
                        "Ignored malformed {}: {error}; using default GUI preferences.",
                        path.display()
                    )),
                ),
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => (Self::default(), None),
            Err(error) => (
                Self::default(),
                Some(format!(
                    "Cannot read {}: {error}; using default GUI preferences.",
                    path.display()
                )),
            ),
        }
    }

    /// Atomically persist preferences to `<data_dir>/gui.toml`.
    ///
    /// # Errors
    ///
    /// Fails if `data_dir` cannot be created or the file cannot be written.
    pub fn save(&self, data_dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(data_dir)?;
        let clean = self.clone().sanitized();
        let contents = clean.to_toml();
        let target = Self::path(data_dir);
        let temp = data_dir.join("gui.toml.tmp");
        std::fs::write(&temp, contents.as_bytes())?;
        if let Err(rename_err) = std::fs::rename(&temp, &target) {
            // On Windows platforms where rename over an existing file can race
            // with virus scanners, fall back to direct write and clean up temp.
            let write_res = std::fs::write(&target, contents.as_bytes());
            let _ = std::fs::remove_file(&temp);
            if let Err(write_err) = write_res {
                return Err(io::Error::new(
                    write_err.kind(),
                    format!(
                        "cannot save {}: {rename_err}; fallback failed: {write_err}",
                        target.display()
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Serialize these preferences to clean, human-editable TOML.
    #[must_use]
    pub fn to_toml(&self) -> String {
        let clean = self.clone().sanitized();
        format!(
            "# Handfast desktop GUI preferences.\n\
             \n\
             [gui]\n\
             theme = \"{}\"\n\
             close_to_tray = {}\n\
             start_minimized = {}\n\
             auto_start_daemon = {}\n\
             desktop_alerts = {}\n\
             poll_ms_visible = {}\n\
             poll_ms_hidden = {}\n\
             touchpad_sensitivity = {:.2}\n\
             advanced_mode = {}\n",
            clean.theme.as_str(),
            clean.close_to_tray,
            clean.start_minimized,
            clean.auto_start_daemon,
            clean.desktop_alerts,
            clean.poll_ms_visible,
            clean.poll_ms_hidden,
            clean.touchpad_sensitivity,
            clean.advanced_mode,
        )
    }

    /// Parse preferences from TOML text.
    ///
    /// Accepts keys either at top level or inside `[gui]`, and clamps numeric
    /// fields to safe operational bounds after parsing.
    ///
    /// # Errors
    ///
    /// Returns a human-readable `"line N: ..."` message on malformed syntax,
    /// duplicate keys, unknown tables, or invalid value types.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut prefs = Self::default();
        let mut seen_keys = BTreeSet::new();
        let mut seen_gui_header = false;

        for (index, raw_line) in text.lines().enumerate() {
            let line_no = index + 1;
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix('[') {
                let header_body = match rest.split_once(']') {
                    Some((name, trailing)) => {
                        let trailing = trailing.trim();
                        if !trailing.is_empty() && !trailing.starts_with('#') {
                            return Err(format!(
                                "line {line_no}: trailing characters after table header"
                            ));
                        }
                        name.trim()
                    }
                    None => {
                        return Err(format!("line {line_no}: unterminated table header"));
                    }
                };
                if header_body != "gui" {
                    return Err(format!(
                        "line {line_no}: unsupported table [{header_body}]; expected [gui]"
                    ));
                }
                if seen_gui_header {
                    return Err(format!("line {line_no}: duplicate table [gui]"));
                }
                seen_gui_header = true;
                continue;
            }

            let Some((raw_key, raw_val)) = trimmed.split_once('=') else {
                return Err(format!("line {line_no}: expected key = value"));
            };
            let key = raw_key.trim();
            if key.is_empty() {
                return Err(format!("line {line_no}: empty key"));
            }
            if !seen_keys.insert(key.to_string()) {
                return Err(format!("line {line_no}: duplicate key '{key}'"));
            }

            let val_token = raw_val.trim();
            match key {
                "theme" => {
                    let s = parse_string(val_token, line_no)?;
                    prefs.theme = ThemeMode::parse(&s).ok_or_else(|| {
                        format!(
                            "line {line_no}: invalid theme '{s}'; expected \"dark\", \"light\", or \"system\""
                        )
                    })?;
                }
                "close_to_tray" => {
                    prefs.close_to_tray = parse_bool(val_token, line_no)?;
                }
                "start_minimized" => {
                    prefs.start_minimized = parse_bool(val_token, line_no)?;
                }
                "auto_start_daemon" => {
                    prefs.auto_start_daemon = parse_bool(val_token, line_no)?;
                }
                "desktop_alerts" => {
                    prefs.desktop_alerts = parse_bool(val_token, line_no)?;
                }
                "poll_ms_visible" => {
                    prefs.poll_ms_visible = parse_u64(val_token, line_no)?;
                }
                "poll_ms_hidden" => {
                    prefs.poll_ms_hidden = parse_u64(val_token, line_no)?;
                }
                "touchpad_sensitivity" => {
                    prefs.touchpad_sensitivity = parse_f32(val_token, line_no)?;
                }
                "advanced_mode" => {
                    prefs.advanced_mode = parse_bool(val_token, line_no)?;
                }
                unknown => {
                    validate_any_scalar(val_token, line_no).map_err(|err| {
                        format!("line {line_no}: invalid value for unknown key '{unknown}': {err}")
                    })?;
                }
            }
        }

        Ok(prefs.sanitized())
    }
}

fn strip_inline_comment(text: &str) -> &str {
    match text.find('#') {
        Some(idx) => text[..idx].trim(),
        None => text.trim(),
    }
}

fn parse_string(text: &str, line_no: usize) -> Result<String, String> {
    if let Some(rest) = text.strip_prefix('"') {
        let mut out = String::with_capacity(rest.len());
        let mut chars = rest.char_indices();
        while let Some((idx, ch)) = chars.next() {
            if ch == '"' {
                let trailing = rest[idx + 1..].trim();
                if !trailing.is_empty() && !trailing.starts_with('#') {
                    return Err(format!("line {line_no}: trailing text after string"));
                }
                return Ok(out);
            }
            if ch == '\\' {
                match chars.next().map(|(_, escaped)| escaped) {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => return Err(format!("line {line_no}: unterminated escape in string")),
                }
            } else {
                out.push(ch);
            }
        }
        Err(format!("line {line_no}: unterminated string"))
    } else if let Some(rest) = text.strip_prefix('\'') {
        let Some(end) = rest.find('\'') else {
            return Err(format!("line {line_no}: unterminated literal string"));
        };
        let trailing = rest[end + 1..].trim();
        if !trailing.is_empty() && !trailing.starts_with('#') {
            return Err(format!("line {line_no}: trailing text after string"));
        }
        Ok(rest[..end].to_string())
    } else {
        Err(format!("line {line_no}: expected a quoted string"))
    }
}

fn parse_bool(text: &str, line_no: usize) -> Result<bool, String> {
    match strip_inline_comment(text) {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(format!(
            "line {line_no}: expected boolean true or false, got '{other}'"
        )),
    }
}

fn parse_u64(text: &str, line_no: usize) -> Result<u64, String> {
    let clean = strip_inline_comment(text).replace('_', "");
    clean
        .parse::<u64>()
        .map_err(|_| format!("line {line_no}: expected non-negative integer"))
}

fn parse_f32(text: &str, line_no: usize) -> Result<f32, String> {
    let clean = strip_inline_comment(text).replace('_', "");
    let value = clean
        .parse::<f32>()
        .map_err(|_| format!("line {line_no}: expected number"))?;
    if !value.is_finite() {
        return Err(format!("line {line_no}: number must be finite"));
    }
    Ok(value)
}

fn validate_any_scalar(text: &str, line_no: usize) -> Result<(), String> {
    if text.starts_with('"') || text.starts_with('\'') {
        parse_string(text, line_no).map(|_| ())
    } else {
        let bare = strip_inline_comment(text);
        if bare == "true" || bare == "false" {
            Ok(())
        } else {
            let clean = bare.replace('_', "");
            clean
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .map(|_| ())
                .ok_or_else(|| "expected string, boolean, or finite number".to_string())
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_specification() {
        let prefs = GuiPrefs::default();
        assert_eq!(prefs.theme, ThemeMode::Dark);
        assert!(prefs.close_to_tray);
        assert!(!prefs.start_minimized);
        assert!(!prefs.auto_start_daemon);
        assert!(prefs.desktop_alerts);
        assert_eq!(prefs.poll_ms_visible, 1000);
        assert_eq!(prefs.poll_ms_hidden, 3000);
        assert!((prefs.touchpad_sensitivity - 1.5).abs() < f32::EPSILON);
        assert!(!prefs.advanced_mode);
    }

    #[test]
    fn serialize_toml_and_json_round_trip_all_fields() {
        let custom = GuiPrefs {
            theme: ThemeMode::System,
            close_to_tray: false,
            start_minimized: true,
            auto_start_daemon: true,
            desktop_alerts: false,
            poll_ms_visible: 750,
            poll_ms_hidden: 5000,
            touchpad_sensitivity: 2.25,
            advanced_mode: true,
        };
        let toml = custom.to_toml();
        let parsed = GuiPrefs::parse(&toml).expect("serialized gui.toml parses cleanly");
        assert_eq!(parsed, custom);

        let json = serde_json::to_string(&custom).expect("json serialize");
        assert!(json.contains("\"theme\":\"system\""));
        assert!(json.contains("\"advanced_mode\":true"));
        let from_json: GuiPrefs = serde_json::from_str(&json).expect("json deserialize");
        assert_eq!(from_json, custom);

        // Legacy JSON without advanced_mode defaults to false via #[serde(default)].
        let legacy_json = r#"{"theme":"dark","close_to_tray":true,"start_minimized":false,"auto_start_daemon":false,"desktop_alerts":true,"poll_ms_visible":1000,"poll_ms_hidden":3000,"touchpad_sensitivity":1.5}"#;
        let legacy: GuiPrefs = serde_json::from_str(legacy_json).expect("legacy json deserialize");
        assert!(!legacy.advanced_mode);
    }

    #[test]
    fn top_level_keys_comments_and_unknown_future_keys_parse() {
        let text = r#"
            # User-edited without [gui] header
            theme = 'light' # inline comment
            close_to_tray = true
            poll_ms_visible = 1_500
            touchpad_sensitivity = 3
            future_flag = true
        "#;
        let parsed = GuiPrefs::parse(text).expect("valid custom gui.toml");
        assert_eq!(parsed.theme, ThemeMode::Light);
        assert!(parsed.close_to_tray);
        assert_eq!(parsed.poll_ms_visible, 1500);
        assert!((parsed.touchpad_sensitivity - 3.0).abs() < f32::EPSILON);
    }

    #[test]
    fn numeric_bounds_are_clamped_safely() {
        let text = r#"
            [gui]
            poll_ms_visible = 0
            poll_ms_hidden = 999999
            touchpad_sensitivity = 0.0
        "#;
        let parsed = GuiPrefs::parse(text).expect("clamped numeric values");
        assert_eq!(parsed.poll_ms_visible, MIN_POLL_MS_VISIBLE);
        assert_eq!(parsed.poll_ms_hidden, MAX_POLL_MS_HIDDEN);
        assert!((parsed.touchpad_sensitivity - MIN_TOUCHPAD_SENSITIVITY).abs() < f32::EPSILON);
        assert_eq!(
            parsed.visible_poll_interval(),
            Duration::from_millis(MIN_POLL_MS_VISIBLE)
        );
        assert_eq!(
            parsed.hidden_poll_interval(),
            Duration::from_millis(MAX_POLL_MS_HIDDEN)
        );
    }

    #[test]
    fn malformed_toml_is_rejected_with_line_numbers() {
        assert!(GuiPrefs::parse("[other]\ntheme = \"dark\"\n").is_err());
        assert!(GuiPrefs::parse("[gui]\n[gui]\n").is_err());
        assert!(GuiPrefs::parse("[gui]\ntheme = \"neon\"\n").is_err());
        assert!(GuiPrefs::parse("[gui]\nclose_to_tray = \"yes\"\n").is_err());
        assert!(GuiPrefs::parse("[gui]\ntheme = \"dark\"\ntheme = \"light\"\n").is_err());
        assert!(GuiPrefs::parse("[gui]\ntheme = \"unterminated\n").is_err());
        assert!(GuiPrefs::parse("[gui]\ntouchpad_sensitivity = NaN\n").is_err());
    }

    #[test]
    fn disk_save_and_load_or_default_handle_missing_valid_and_corrupt_files() {
        let dir = tempfile::tempdir().expect("tempdir");

        let (initial, warning) = GuiPrefs::load_or_default(dir.path());
        assert_eq!(initial, GuiPrefs::default());
        assert!(warning.is_none());

        let updated = GuiPrefs {
            theme: ThemeMode::Light,
            auto_start_daemon: true,
            touchpad_sensitivity: 1.75,
            ..GuiPrefs::default()
        };
        updated.save(dir.path()).expect("save gui.toml");
        let (reloaded, warning) = GuiPrefs::load_or_default(dir.path());
        assert_eq!(reloaded, updated);
        assert!(warning.is_none());

        std::fs::write(GuiPrefs::path(dir.path()), b"[gui]\ntheme = broken\n")
            .expect("write corrupt toml");
        let (fallback, warning) = GuiPrefs::load_or_default(dir.path());
        assert_eq!(fallback, GuiPrefs::default());
        assert!(warning.is_some());
    }
}
