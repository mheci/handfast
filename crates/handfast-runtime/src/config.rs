//! Plugin configuration shared by every plugin on this host.
//!
//! Upstream stores per-plugin settings in a KConfig file and lets each plugin
//! read its own keys. Handfast keeps the same model in one deep [`PluginConfig`]
//! module: the daemon loads it once at start, every plugin reads it through
//! [`PluginContext`](crate::PluginContext), and the control plane renders
//! validated `plugins.toml` updates through [`PluginConfig::render_toml`].
//!
//! The configuration is deliberately explicit rather than permissive. A plugin
//! that needs an allowlist — `runcommand`'s allowed commands,
//! `sendnotifications`'s application filter — gets an empty list when the key
//! is absent, so the safe behavior is the default and a user must opt in to
//! anything active.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Maximum byte length of a `runcommand` key.
const MAX_RUNCOMMAND_KEY_BYTES: usize = 128;

/// Maximum byte length of a `runcommand` command line.
const MAX_RUNCOMMAND_COMMAND_BYTES: usize = 4096;

/// One configured host command entry under `[runcommand]` in `plugins.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunCommandSpec {
    /// Stable identifier sent by a paired peer to trigger the command.
    pub key: String,
    /// Human-readable label advertised to paired peers.
    pub name: String,
    /// Raw command string (never passed to a shell).
    pub command: String,
}

/// One allowlisted host command split into an executable and direct arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenizedCommand {
    /// Stable identifier sent by a paired peer to trigger the command.
    pub key: String,
    /// Human-readable label advertised to paired peers.
    pub name: String,
    /// Executable name or path.
    pub program: String,
    /// Arguments passed directly to the process without a shell.
    pub args: Vec<String>,
}

/// Structured host-owned plugin settings rendered to `plugins.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginConfigSpec {
    /// Allowlisted `[runcommand]` entries.
    pub run_commands: Vec<RunCommandSpec>,
    /// Allowlisted `[sendnotifications]` desktop application names.
    pub send_notifications_apps: Vec<String>,
    /// Optional `[contacts]` vCard directory path.
    pub contacts_directory: Option<PathBuf>,
    /// Whether `[mmtelephony]` ModemManager integration is enabled.
    pub mmtelephony_enabled: bool,
}

/// Settings for every plugin, keyed by section then key.
///
/// Sections are plugin names, matching [`crate::PluginMeta::name`]. Keys inside
/// a section are plugin-defined strings.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PluginConfig {
    sections: BTreeMap<String, BTreeMap<String, String>>,
}

impl PluginConfig {
    /// An empty config: every plugin sees no keys and takes its safe default.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// An empty config that lives as long as the process.
    ///
    /// Used by tests and by any call site that has no settings to pass, so a
    /// missing config never has to be modelled as an `Option`.
    #[must_use]
    pub fn empty() -> &'static Self {
        static EMPTY: std::sync::OnceLock<PluginConfig> = std::sync::OnceLock::new();
        EMPTY.get_or_init(PluginConfig::new)
    }

    /// Read the config from a TOML file.
    ///
    /// The format is a table per plugin:
    ///
    /// ```toml
    /// [runcommand]
    /// commands = "lock:Lock Session:loginctl lock-session"
    ///
    /// [sendnotifications]
    /// apps = "firefox,thunderbird"
    /// ```
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be read or is not valid TOML with scalar
    /// values. An absent file is an error: pass [`Self::new`] for no config.
    pub fn load(path: &Path) -> io::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        Self::parse(&text).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    /// Parse the config from TOML text.
    ///
    /// # Errors
    ///
    /// Fails when the text is not valid TOML, or a plugin table holds a value
    /// that is not a string, integer or boolean.
    pub fn parse(text: &str) -> Result<Self, String> {
        let value: toml_lite::Value = toml_lite::parse(text)?;
        let mut sections = BTreeMap::new();
        for (plugin, entries) in value.into_tables()? {
            let mut section = BTreeMap::new();
            for (key, value) in entries {
                section.insert(key, value.into_string());
            }
            sections.insert(plugin, section);
        }
        Ok(Self { sections })
    }

    /// Render a structured [`PluginConfigSpec`] into canonical `plugins.toml`
    /// text and verify that it round-trips cleanly through [`Self::parse`].
    ///
    /// Unquoted commas inside command tokens (such as Windows
    /// `rundll32.exe user32.dll,LockWorkStation`) are automatically wrapped in
    /// quotes, and every command entry is written in unambiguous 3-field
    /// `key:name:command` form so colons inside commands round-trip intact.
    ///
    /// # Errors
    ///
    /// Fails when any key, display name, command, application filter, or
    /// directory contains invalid characters, unclosed quotes, or duplicate
    /// command keys.
    pub fn render_toml(spec: &PluginConfigSpec) -> Result<String, String> {
        let mut sections = Vec::new();

        if !spec.run_commands.is_empty() {
            let prefer_double_quote = spec
                .run_commands
                .iter()
                .any(|entry| entry.command.contains('"'));
            let mut encoded = Vec::with_capacity(spec.run_commands.len());
            let mut seen_keys = HashSet::new();
            for entry in &spec.run_commands {
                let key = entry.key.trim();
                let name = entry.name.trim();
                let command = entry.command.trim();
                if key.is_empty() || command.is_empty() {
                    return Err(
                        "runcommand entries require a non-empty key and command".to_string()
                    );
                }
                if key.len() > MAX_RUNCOMMAND_KEY_BYTES {
                    return Err(format!(
                        "runcommand key '{key}' exceeds {MAX_RUNCOMMAND_KEY_BYTES} bytes"
                    ));
                }
                if command.len() > MAX_RUNCOMMAND_COMMAND_BYTES {
                    return Err(format!(
                        "runcommand command for '{key}' exceeds {MAX_RUNCOMMAND_COMMAND_BYTES} bytes"
                    ));
                }
                if key.contains([':', ',', '\n', '\r']) || key.chars().any(char::is_control) {
                    return Err(format!("invalid runcommand key '{key}'"));
                }
                if name.contains([':', ',', '\n', '\r']) || name.chars().any(char::is_control) {
                    return Err(format!("invalid runcommand display name '{name}'"));
                }
                if command.contains(['\n', '\r']) || command.chars().any(char::is_control) {
                    return Err(format!("invalid runcommand command for '{key}'"));
                }
                let safe_command = protect_unquoted_commas(command, prefer_double_quote);
                if tokenize_command(&safe_command).is_none() {
                    return Err(format!(
                        "runcommand command for '{key}' has unclosed quotes or no program"
                    ));
                }
                if !seen_keys.insert(key.to_string()) {
                    return Err(format!("duplicate runcommand key '{key}'"));
                }
                let effective_name = if name.is_empty() { key } else { name };
                encoded.push(format!("{key}:{effective_name}:{safe_command}"));
            }
            let literal = format_toml_string_literal(&encoded.join(","));
            sections.push(format!("[runcommand]\ncommands = {literal}\n"));
        }

        let apps: Vec<String> = spec
            .send_notifications_apps
            .iter()
            .map(|app| app.trim().to_string())
            .filter(|app| !app.is_empty())
            .collect();
        if !apps.is_empty() {
            for app in &apps {
                if app.contains([',', '\n', '\r']) || app.chars().any(char::is_control) {
                    return Err(format!("invalid notification app name '{app}'"));
                }
            }
            let literal = format_toml_string_literal(&apps.join(","));
            sections.push(format!("[sendnotifications]\napps = {literal}\n"));
        }

        if let Some(dir) = spec
            .contacts_directory
            .as_ref()
            .filter(|path| !path.as_os_str().is_empty())
        {
            let dir_str = dir
                .to_str()
                .ok_or_else(|| "contacts directory must be valid UTF-8".to_string())?;
            if dir_str.contains(['\n', '\r']) || dir_str.chars().any(char::is_control) {
                return Err("contacts directory contains control characters".to_string());
            }
            let literal = format_toml_string_literal(dir_str);
            sections.push(format!("[contacts]\ndirectory = {literal}\n"));
        }

        if spec.mmtelephony_enabled {
            sections.push("[mmtelephony]\nenabled = true\n".to_string());
        }

        let rendered = sections.join("\n");
        Self::parse(&rendered)
            .map_err(|error| format!("rendered plugins.toml failed validation: {error}"))?;
        Ok(rendered)
    }

    /// Add or replace one key.
    pub fn insert(&mut self, plugin: &str, key: &str, value: impl Into<String>) {
        self.sections
            .entry(plugin.to_string())
            .or_default()
            .insert(key.to_string(), value.into());
    }

    /// One key from one plugin section.
    #[must_use]
    pub fn get(&self, plugin: &str, key: &str) -> Option<&str> {
        self.sections
            .get(plugin)
            .and_then(|section| section.get(key))
            .map(String::as_str)
    }

    /// One key parsed as a boolean.
    ///
    /// `true`/`false` in any case, plus `1`/`0`. Anything else is `None`, so a
    /// typo cannot silently enable a feature.
    #[must_use]
    pub fn get_bool(&self, plugin: &str, key: &str) -> Option<bool> {
        match self.get(plugin, key)? {
            value if value.eq_ignore_ascii_case("true") || value == "1" => Some(true),
            value if value.eq_ignore_ascii_case("false") || value == "0" => Some(false),
            _ => None,
        }
    }

    /// One key parsed as a boolean with a default when it is absent or invalid.
    #[must_use]
    pub fn get_bool_or(&self, plugin: &str, key: &str, default: bool) -> bool {
        self.get_bool(plugin, key).unwrap_or(default)
    }

    /// One key split on commas into a set of trimmed, non-empty entries.
    ///
    /// Used for the allowlists that decide what a plugin may act on. An absent
    /// key yields an empty set, which every consumer treats as "nothing
    /// allowed", so forgetting the key is safe rather than open.
    #[must_use]
    pub fn get_list(&self, plugin: &str, key: &str) -> BTreeSet<String> {
        self.get(plugin, key)
            .map(|value| {
                value
                    .split(',')
                    .map(str::trim)
                    .filter(|entry| !entry.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Ordered `[runcommand]` entries parsed from `commands`.
    ///
    /// Supports both `key:command` and `key:name:command`, preserving Windows
    /// drive paths (`C:\...`, `"C:\Program Files\..."`), URI arguments
    /// (`https://...`), and quoted commas without invoking a shell.
    #[must_use]
    pub fn run_commands(&self) -> Vec<RunCommandSpec> {
        let Some(configured) = self.get("runcommand", "commands") else {
            return Vec::new();
        };
        let mut commands = Vec::new();
        for entry in split_unquoted_commas(configured) {
            let entry = entry.trim();
            if entry.is_empty() {
                continue;
            }
            let Some((raw_key, rest)) = entry.split_once(':') else {
                continue;
            };
            let key = raw_key.trim();
            if key.is_empty() || key.len() > MAX_RUNCOMMAND_KEY_BYTES {
                continue;
            }
            let (name, command) = split_name_and_command(key, rest);
            if command.is_empty() || command.len() > MAX_RUNCOMMAND_COMMAND_BYTES {
                continue;
            }
            commands.push(RunCommandSpec {
                key: key.to_string(),
                name: if name.is_empty() {
                    key.to_string()
                } else {
                    name.to_string()
                },
                command: command.to_string(),
            });
        }
        commands
    }

    /// Ordered `[runcommand]` entries tokenized into direct executable and
    /// argument lists. Entries with unclosed quotes or empty programs are
    /// skipped rather than guessed.
    #[must_use]
    pub fn tokenized_run_commands(&self) -> Vec<TokenizedCommand> {
        let mut tokenized = Vec::new();
        for spec in self.run_commands() {
            if let Some((program, args)) = tokenize_command(&spec.command) {
                tokenized.push(TokenizedCommand {
                    key: spec.key,
                    name: spec.name,
                    program,
                    args,
                });
            }
        }
        tokenized
    }

    /// Ordered `[sendnotifications]` desktop application allowlist.
    #[must_use]
    pub fn send_notifications_apps(&self) -> Vec<String> {
        self.get("sendnotifications", "apps")
            .map(|raw| {
                raw.split(',')
                    .map(str::trim)
                    .filter(|app| !app.is_empty())
                    .map(ToString::to_string)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Configured `[contacts]` vCard directory, if non-empty.
    #[must_use]
    pub fn contacts_directory(&self) -> Option<PathBuf> {
        self.get("contacts", "directory")
            .map(str::trim)
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
    }

    /// Whether `[mmtelephony]` ModemManager integration is opted in.
    #[must_use]
    pub fn mmtelephony_enabled(&self) -> bool {
        self.get_bool_or("mmtelephony", "enabled", false)
    }

    /// Whether a plugin has any configuration at all.
    #[must_use]
    pub fn has_section(&self, plugin: &str) -> bool {
        self.sections
            .get(plugin)
            .is_some_and(|section| !section.is_empty())
    }

    /// Every plugin name that has a section, for diagnostics.
    pub fn sections(&self) -> impl Iterator<Item = &str> {
        self.sections.keys().map(String::as_str)
    }
}

fn split_unquoted_commas(configured: &str) -> Vec<&str> {
    let mut entries = Vec::new();
    let mut quote: Option<char> = None;
    let mut start = 0usize;
    for (idx, ch) in configured.char_indices() {
        match quote {
            Some(active) if ch == active => quote = None,
            None if matches!(ch, '"' | '\'') => quote = Some(ch),
            None if ch == ',' => {
                entries.push(&configured[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    entries.push(&configured[start..]);
    entries
}

fn starts_with_windows_drive(text: &str) -> bool {
    let trimmed = text.trim_start();
    let unquoted = trimmed
        .strip_prefix('"')
        .or_else(|| trimmed.strip_prefix('\''))
        .unwrap_or(trimmed);
    let bytes = unquoted.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
}

fn split_name_and_command<'a>(key: &'a str, rest: &'a str) -> (&'a str, &'a str) {
    let rest = rest.trim();
    if starts_with_windows_drive(rest) {
        return (key, rest);
    }
    let mut quote: Option<char> = None;
    for (idx, ch) in rest.char_indices() {
        match quote {
            Some(active) if ch == active => quote = None,
            None if matches!(ch, '"' | '\'') => quote = Some(ch),
            None if ch == ':' => {
                let before = &rest[..idx];
                let after = &rest[idx + 1..];
                if after.starts_with("//") {
                    return (key, rest);
                }
                if after.starts_with(['\\', '/']) {
                    let bytes = before.as_bytes();
                    let is_drive_arg = bytes.last().is_some_and(u8::is_ascii_alphabetic)
                        && (bytes.len() == 1
                            || matches!(
                                bytes[bytes.len() - 2],
                                b' ' | b'\t' | b'"' | b'\'' | b'='
                            ));
                    if is_drive_arg {
                        return (key, rest);
                    }
                }
                let name = before.trim();
                return (if name.is_empty() { key } else { name }, after.trim());
            }
            _ => {}
        }
    }
    (key, rest)
}

fn tokenize_command(command: &str) -> Option<(String, Vec<String>)> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut quote: Option<char> = None;

    for ch in command.chars() {
        match quote {
            Some(active) if ch == active => {
                quote = None;
            }
            Some(_) => {
                current.push(ch);
            }
            None if matches!(ch, '"' | '\'') => {
                quote = Some(ch);
                in_token = true;
            }
            None if ch.is_whitespace() => {
                if in_token {
                    tokens.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            None => {
                current.push(ch);
                in_token = true;
            }
        }
    }
    if quote.is_some() {
        return None;
    }
    if in_token {
        tokens.push(current);
    }
    let mut iter = tokens.into_iter();
    let program = iter.next().filter(|prog| !prog.is_empty())?;
    Some((program, iter.collect()))
}

fn protect_unquoted_commas(command: &str, prefer_double_quote: bool) -> String {
    let mut tokens: Vec<(String, bool)> = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut token_has_unquoted_comma = false;
    let mut any_unquoted_comma = false;

    for ch in command.chars() {
        match quote {
            Some(active) if ch == active => {
                quote = None;
                current.push(ch);
            }
            Some(_) => {
                current.push(ch);
            }
            None if matches!(ch, '"' | '\'') => {
                quote = Some(ch);
                current.push(ch);
            }
            None if ch.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push((std::mem::take(&mut current), token_has_unquoted_comma));
                    token_has_unquoted_comma = false;
                }
            }
            None => {
                if ch == ',' {
                    token_has_unquoted_comma = true;
                    any_unquoted_comma = true;
                }
                current.push(ch);
            }
        }
    }
    if !current.is_empty() {
        tokens.push((current, token_has_unquoted_comma));
    }
    if !any_unquoted_comma {
        return command.to_string();
    }

    let wrapper = if prefer_double_quote { '"' } else { '\'' };
    let mut out = Vec::with_capacity(tokens.len());
    for (token, has_comma) in tokens {
        if has_comma && !token.contains(wrapper) {
            out.push(format!("{wrapper}{token}{wrapper}"));
        } else {
            out.push(token);
        }
    }
    out.join(" ")
}

fn format_toml_string_literal(raw: &str) -> String {
    if raw.contains('"') && !raw.contains('\'') {
        return format!("'{raw}'");
    }
    let mut out = String::with_capacity(raw.len() + 4);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_config_is_inert() {
        let config = PluginConfig::new();
        assert_eq!(config.get("runcommand", "commands"), None);
        assert!(!config.get_bool_or("runcommand", "enabled", false));
        assert!(config.get_list("runcommand", "commands").is_empty());
        assert!(config.run_commands().is_empty());
        assert!(config.tokenized_run_commands().is_empty());
        assert!(config.send_notifications_apps().is_empty());
        assert_eq!(config.contacts_directory(), None);
        assert!(!config.mmtelephony_enabled());
        assert!(!config.has_section("runcommand"));
    }

    #[test]
    fn a_missing_allowlist_is_empty_not_open() {
        let config = PluginConfig::parse("[runcommand]\nenabled = true\n").unwrap();
        assert_eq!(config.get_bool("runcommand", "enabled"), Some(true));
        assert!(
            config.get_list("runcommand", "commands").is_empty(),
            "a plugin with no allowlist must allow nothing"
        );
        assert!(config.tokenized_run_commands().is_empty());
    }

    #[test]
    fn lists_are_split_trimmed_and_deduplicated() {
        let config =
            PluginConfig::parse("[sendnotifications]\napps = \"firefox, kmail ,, firefox\"\n")
                .unwrap();
        let apps = config.get_list("sendnotifications", "apps");
        assert_eq!(apps.len(), 2);
        assert!(apps.contains("firefox"));
        assert!(apps.contains("kmail"));
    }

    #[test]
    fn booleans_accept_the_common_spellings_and_reject_typos() {
        let config = PluginConfig::parse(
            "[p]\na = \"true\"\nb = \"FALSE\"\nc = \"1\"\nd = \"0\"\ne = \"yes\"\n",
        )
        .unwrap();
        assert_eq!(config.get_bool("p", "a"), Some(true));
        assert_eq!(config.get_bool("p", "b"), Some(false));
        assert_eq!(config.get_bool("p", "c"), Some(true));
        assert_eq!(config.get_bool("p", "d"), Some(false));
        assert_eq!(config.get_bool("p", "e"), None);
    }

    #[test]
    fn integers_and_booleans_become_strings() {
        let config = PluginConfig::parse("[p]\ncount = 5\nflag = true\n").unwrap();
        assert_eq!(config.get("p", "count"), Some("5"));
        assert_eq!(config.get("p", "flag"), Some("true"));
    }

    #[test]
    fn sections_are_reported() {
        let config = PluginConfig::parse("[runcommand]\nenabled = true\n").unwrap();
        assert!(config.has_section("runcommand"));
        assert_eq!(config.sections().collect::<Vec<_>>(), vec!["runcommand"]);
    }

    #[test]
    fn insert_then_get_round_trips() {
        let mut config = PluginConfig::new();
        config.insert("sftp", "mount", "/tmp/x");
        assert_eq!(config.get("sftp", "mount"), Some("/tmp/x"));
        assert!(config.has_section("sftp"));
    }

    #[test]
    fn run_commands_parse_both_entry_shapes_and_skip_malformed_entries() {
        let mut config = PluginConfig::new();
        config.insert(
            "runcommand",
            "commands",
            ":oops, , nocommand:, lock:loginctl lock-session, music:Play music:playerctl play-pause, broken:\"unclosed",
        );

        let tokenized = config.tokenized_run_commands();
        assert_eq!(tokenized.len(), 2);
        assert_eq!(tokenized[0].key, "lock");
        assert_eq!(tokenized[0].name, "lock");
        assert_eq!(tokenized[0].program, "loginctl");
        assert_eq!(tokenized[0].args, vec!["lock-session"]);
        assert_eq!(tokenized[1].key, "music");
        assert_eq!(tokenized[1].name, "Play music");
        assert_eq!(tokenized[1].program, "playerctl");
        assert_eq!(tokenized[1].args, vec!["play-pause"]);
    }

    #[test]
    fn windows_drive_paths_quoted_spaces_uris_and_commas_tokenize_cleanly() {
        let mut config = PluginConfig::new();
        config.insert(
            "runcommand",
            "commands",
            concat!(
                r#"calc:C:\Windows\System32\calc.exe, "#,
                r#"app:"C:\Program Files\Handfast\tool.exe" --dir "D:\My Data\", "#,
                r#"lock:Lock Workstation:"C:\Windows\System32\rundll32.exe" "user32.dll,LockWorkStation", "#,
                r#"docs:xdg-open https://kdeconnect.kde.org"#
            ),
        );

        let commands = config.tokenized_run_commands();
        assert_eq!(commands.len(), 4);

        assert_eq!(commands[0].key, "calc");
        assert_eq!(commands[0].name, "calc");
        assert_eq!(commands[0].program, r"C:\Windows\System32\calc.exe");
        assert!(commands[0].args.is_empty());

        assert_eq!(commands[1].key, "app");
        assert_eq!(commands[1].name, "app");
        assert_eq!(commands[1].program, r"C:\Program Files\Handfast\tool.exe");
        assert_eq!(commands[1].args, vec!["--dir", r"D:\My Data\"]);

        assert_eq!(commands[2].key, "lock");
        assert_eq!(commands[2].name, "Lock Workstation");
        assert_eq!(commands[2].program, r"C:\Windows\System32\rundll32.exe");
        assert_eq!(commands[2].args, vec!["user32.dll,LockWorkStation"]);

        assert_eq!(commands[3].key, "docs");
        assert_eq!(commands[3].name, "docs");
        assert_eq!(commands[3].program, "xdg-open");
        assert_eq!(commands[3].args, vec!["https://kdeconnect.kde.org"]);
    }

    #[test]
    fn render_toml_round_trips_commands_apps_contacts_telephony_and_mixed_quotes() {
        let spec = PluginConfigSpec {
            run_commands: vec![
                RunCommandSpec {
                    key: "lock".to_string(),
                    name: "Lock Screen".to_string(),
                    command: r"C:\Windows\System32\rundll32.exe user32.dll,LockWorkStation"
                        .to_string(),
                },
                RunCommandSpec {
                    key: "sync".to_string(),
                    name: "sync".to_string(),
                    command: "scp a user@host:/tmp".to_string(),
                },
            ],
            send_notifications_apps: vec!["firefox".to_string(), "thunderbird".to_string()],
            contacts_directory: Some(PathBuf::from(r"C:\Users\alice\Contacts")),
            mmtelephony_enabled: true,
        };

        let toml_text = PluginConfig::render_toml(&spec).expect("valid config renders");
        let parsed = PluginConfig::parse(&toml_text).expect("rendered TOML parses cleanly");

        let round_tripped = parsed.run_commands();
        assert_eq!(round_tripped.len(), 2);
        assert_eq!(round_tripped[0].key, "lock");
        assert_eq!(round_tripped[0].name, "Lock Screen");
        assert_eq!(
            round_tripped[0].command,
            r"C:\Windows\System32\rundll32.exe 'user32.dll,LockWorkStation'"
        );
        assert_eq!(round_tripped[1], spec.run_commands[1]);
        assert_eq!(
            parsed.send_notifications_apps(),
            spec.send_notifications_apps
        );
        assert_eq!(
            parsed.contacts_directory(),
            Some(PathBuf::from(r"C:\Users\alice\Contacts"))
        );
        assert!(parsed.mmtelephony_enabled());

        // Commands containing both double quotes and single quotes also round-trip
        // through escape-aware basic TOML strings.
        let mixed = PluginConfigSpec {
            run_commands: vec![RunCommandSpec {
                key: "tool".to_string(),
                name: "Run Tool".to_string(),
                command:
                    r#""C:\Program Files\My App\tool.exe" ' O''Brien ' user32.dll,LockWorkStation"#
                        .to_string(),
            }],
            ..PluginConfigSpec::default()
        };
        let mixed_toml = PluginConfig::render_toml(&mixed).expect("mixed quotes render");
        let mixed_parsed = PluginConfig::parse(&mixed_toml).expect("mixed quotes parse");
        let tokenized = mixed_parsed.tokenized_run_commands();
        assert_eq!(tokenized.len(), 1);
        assert_eq!(tokenized[0].program, r"C:\Program Files\My App\tool.exe");
        assert_eq!(
            tokenized[0].args.last().map(String::as_str),
            Some("user32.dll,LockWorkStation")
        );
    }

    #[test]
    fn render_toml_rejects_duplicate_keys_invalid_characters_and_unclosed_quotes() {
        let duplicate = PluginConfigSpec {
            run_commands: vec![
                RunCommandSpec {
                    key: "dup".to_string(),
                    name: "A".to_string(),
                    command: "echo a".to_string(),
                },
                RunCommandSpec {
                    key: "dup".to_string(),
                    name: "B".to_string(),
                    command: "echo b".to_string(),
                },
            ],
            ..PluginConfigSpec::default()
        };
        assert!(PluginConfig::render_toml(&duplicate).is_err());

        let bad_key = PluginConfigSpec {
            run_commands: vec![RunCommandSpec {
                key: "bad:key".to_string(),
                name: "Bad".to_string(),
                command: "echo a".to_string(),
            }],
            ..PluginConfigSpec::default()
        };
        assert!(PluginConfig::render_toml(&bad_key).is_err());

        let unclosed_quote = PluginConfigSpec {
            run_commands: vec![RunCommandSpec {
                key: "bad".to_string(),
                name: "Bad".to_string(),
                command: "\"C:\\Program Files\\broken.exe".to_string(),
            }],
            ..PluginConfigSpec::default()
        };
        assert!(PluginConfig::render_toml(&unclosed_quote).is_err());
    }
}

/// A very small TOML subset: tables of scalar string values.
///
/// The workspace has no TOML dependency and adding one for a handful of
/// `key = "value"` lines is not worth the supply-chain surface. This parser
/// accepts exactly what a plugin config needs and rejects everything else with
/// a line number, so a malformed config fails at start rather than at runtime.
mod toml_lite {
    /// One scalar value as written in the file.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(super) enum Scalar {
        String(String),
        Integer(i64),
        Boolean(bool),
    }

    impl Scalar {
        pub(super) fn into_string(self) -> String {
            match self {
                Self::String(value) => value,
                Self::Integer(value) => value.to_string(),
                Self::Boolean(value) => value.to_string(),
            }
        }
    }

    /// One table in the document: its name and its ordered entries.
    pub(super) type Table = (String, Vec<(String, Scalar)>);

    /// A parsed document: tables in order, each holding scalar entries.
    #[derive(Debug, Default)]
    pub(super) struct Value {
        tables: Vec<Table>,
    }

    impl Value {
        pub(super) fn into_tables(self) -> Result<Vec<Table>, String> {
            Ok(self.tables)
        }
    }

    /// Parse the document.
    ///
    /// # Errors
    ///
    /// Fails on a duplicate table, a key outside a table, a line that is not a
    /// table header or an assignment, or an unterminated string.
    pub(super) fn parse(text: &str) -> Result<Value, String> {
        let mut value = Value::default();
        let mut current: Option<usize> = None;
        for (index, raw) in text.lines().enumerate() {
            let line_number = index + 1;
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix('[') {
                let Some(name) = rest.strip_suffix(']') else {
                    return Err(format!("line {line_number}: unterminated table header"));
                };
                let name = name.trim();
                if name.is_empty() {
                    return Err(format!("line {line_number}: empty table name"));
                }
                if value.tables.iter().any(|(existing, _)| existing == name) {
                    return Err(format!("line {line_number}: duplicate table [{name}]"));
                }
                value.tables.push((name.to_string(), Vec::new()));
                current = Some(value.tables.len() - 1);
                continue;
            }
            let Some(index) = current else {
                return Err(format!(
                    "line {line_number}: key outside a table; start with [plugin]"
                ));
            };
            let Some((key, rest)) = line.split_once('=') else {
                return Err(format!("line {line_number}: expected key = value"));
            };
            let key = key.trim();
            if key.is_empty() {
                return Err(format!("line {line_number}: empty key"));
            }
            let scalar = parse_scalar(rest.trim(), line_number)?;
            let table = &mut value.tables[index].1;
            if table.iter().any(|(existing, _)| existing == key) {
                return Err(format!("line {line_number}: duplicate key {key}"));
            }
            table.push((key.to_string(), scalar));
        }
        Ok(value)
    }

    fn find_unescaped_double_quote(text: &str) -> Option<usize> {
        let mut escaped = false;
        for (idx, ch) in text.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == '"' {
                return Some(idx);
            }
        }
        None
    }

    fn parse_scalar(text: &str, line_number: usize) -> Result<Scalar, String> {
        match text.as_bytes().first() {
            Some(b'"') => {
                let rest = &text[1..];
                let Some(end) = find_unescaped_double_quote(rest) else {
                    return Err(format!("line {line_number}: unterminated string"));
                };
                let trailing = rest[end + 1..].trim();
                if !trailing.is_empty() && !trailing.starts_with('#') {
                    return Err(format!("line {line_number}: trailing text after string"));
                }
                Ok(Scalar::String(unescape(&rest[..end])))
            }
            Some(b'\'') => {
                let rest = &text[1..];
                let Some(end) = rest.find('\'') else {
                    return Err(format!("line {line_number}: unterminated string"));
                };
                let trailing = rest[end + 1..].trim();
                if !trailing.is_empty() && !trailing.starts_with('#') {
                    return Err(format!("line {line_number}: trailing text after string"));
                }
                Ok(Scalar::String(rest[..end].to_string()))
            }
            _ => {
                let bare = match text.split_once(" #") {
                    Some((head, _)) => head.trim(),
                    None => text,
                };
                match bare {
                    "true" => Ok(Scalar::Boolean(true)),
                    "false" => Ok(Scalar::Boolean(false)),
                    other => other.parse::<i64>().map(Scalar::Integer).map_err(|_| {
                        format!("line {line_number}: expected a string, integer or boolean")
                    }),
                }
            }
        }
    }

    fn unescape(text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut chars = text.chars();
        while let Some(character) = chars.next() {
            if character != '\\' {
                out.push(character);
                continue;
            }
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        }
        out
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn parses_tables_and_scalars() {
            let value =
                parse("[a]\nx = \"one\"\ny = 2\nz = true\n# comment\n\n[b]\nq = 'lit'\n").unwrap();
            assert_eq!(value.tables.len(), 2);
            assert_eq!(value.tables[0].0, "a");
            assert_eq!(value.tables[0].1.len(), 3);
            assert_eq!(value.tables[1].0, "b");
        }

        #[test]
        fn rejects_malformed_input() {
            assert!(parse("x = 1\n").is_err(), "key outside a table");
            assert!(parse("[a\n").is_err(), "unterminated header");
            assert!(parse("[a]\n[a]\n").is_err(), "duplicate table");
            assert!(parse("[a]\nx = 1\nx = 2\n").is_err(), "duplicate key");
            assert!(parse("[a]\nx = \"open\n").is_err(), "unterminated string");
            assert!(parse("[a]\nx = 'lit' extra\n").is_err(), "trailing literal");
            assert!(parse("[a]\nx = nope\n").is_err(), "not a scalar");
        }

        #[test]
        fn escapes_including_embedded_double_quotes_are_decoded() {
            let value = parse("[a]\nx = \"a\\tb\\nc\\\\d\\\"quoted\\\"\"\n").unwrap();
            assert_eq!(
                value.tables[0].1[0].1,
                Scalar::String("a\tb\nc\\d\"quoted\"".to_string())
            );
        }
    }
}
