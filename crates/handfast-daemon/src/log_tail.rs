//! Platform-neutral bounded log-file tailer and severity parser for `handfast.log`.
//!
//! Reads at most the trailing `64 KiB` (`400` lines) of `<data_dir>/handfast.log`
//! without UTF-8 mid-codepoint tearing so multi-megabyte log files never stall or
//! bloat either the Windows WinUI 3 client or the Linux Rune client.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Maximum trailing byte window read from `handfast.log` (`64 KiB`).
pub const MAX_TAIL_BYTES: u64 = 64 * 1024;

/// Maximum number of parsed log lines retained per snapshot (`400`).
pub const MAX_TAIL_LINES: usize = 400;

/// Parsed severity level of one log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogEntryLevel {
    /// `TRACE` diagnostics.
    Trace,
    /// `DEBUG` diagnostics.
    Debug,
    /// `INFO` operational lifecycle messages.
    Info,
    /// `WARN` recoverable anomalies.
    Warn,
    /// `ERROR` failures.
    Error,
}

impl LogEntryLevel {
    /// Short fixed-width badge text.
    #[must_use]
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Trace => "TRACE",
            Self::Debug => "DEBUG",
            Self::Info => "INFO ",
            Self::Warn => "WARN ",
            Self::Error => "ERROR",
        }
    }

    pub(crate) fn parse_token(token: &str) -> Option<Self> {
        let clean = token.trim_matches(|c: char| matches!(c, '[' | ']' | ':' | '(' | ')'));
        if clean.eq_ignore_ascii_case("TRACE") {
            Some(Self::Trace)
        } else if clean.eq_ignore_ascii_case("DEBUG") {
            Some(Self::Debug)
        } else if clean.eq_ignore_ascii_case("INFO") {
            Some(Self::Info)
        } else if clean.eq_ignore_ascii_case("WARN") || clean.eq_ignore_ascii_case("WARNING") {
            Some(Self::Warn)
        } else if clean.eq_ignore_ascii_case("ERROR") {
            Some(Self::Error)
        } else {
            None
        }
    }
}

/// One parsed line from the trailing window of `handfast.log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    /// Parsed severity level, if present on the line.
    pub level: Option<LogEntryLevel>,
    /// Optional leading ISO-8601 timestamp token from `tracing_subscriber`.
    pub timestamp: Option<String>,
    /// Trimmed message body after timestamp/level extraction.
    pub message: String,
    /// Complete original single line (without trailing `\r`/`\n`) for search and copy.
    pub raw: String,
}

impl LogEntry {
    /// Parse a single raw log line produced by `tracing_subscriber` or stderr diagnostics.
    #[must_use]
    pub fn parse(raw_line: &str) -> Self {
        let clean = raw_line.trim_end_matches(['\r', '\n']);
        let trimmed = clean.trim_start();

        // Format 1: `<ISO-timestamp> <LEVEL> <message>` (tracing_subscriber::fmt without ANSI).
        if let Some((first, rest)) = split_first_token(trimmed) {
            if looks_like_timestamp(first) {
                if let Some((second, after_level)) = split_first_token(rest) {
                    if let Some(level) = LogEntryLevel::parse_token(second) {
                        return Self {
                            level: Some(level),
                            timestamp: Some(first.to_string()),
                            message: after_level.trim_start().to_string(),
                            raw: clean.to_string(),
                        };
                    }
                }
            } else if let Some(level) = LogEntryLevel::parse_token(first) {
                // Format 2: `ERROR ...` or `[WARN] ...` at start of line.
                return Self {
                    level: Some(level),
                    timestamp: None,
                    message: rest.trim_start().to_string(),
                    raw: clean.to_string(),
                };
            }
        }

        Self {
            level: None,
            timestamp: None,
            message: clean.to_string(),
            raw: clean.to_string(),
        }
    }
}

fn split_first_token(s: &str) -> Option<(&str, &str)> {
    let trimmed = s.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.find(char::is_whitespace) {
        Some(idx) => Some((&trimmed[..idx], trimmed[idx..].trim_start())),
        None => Some((trimmed, "")),
    }
}

fn looks_like_timestamp(token: &str) -> bool {
    let bytes = token.as_bytes();
    bytes.len() >= 19
        && bytes[0].is_ascii_digit()
        && bytes[1].is_ascii_digit()
        && bytes[2].is_ascii_digit()
        && bytes[3].is_ascii_digit()
        && bytes[4] == b'-'
        && (token.contains('T') || token.contains(':'))
}

/// Immutable snapshot of the bounded log tail produced off-thread.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogTailSnapshot {
    /// Whether the log file currently exists on disk.
    pub exists: bool,
    /// Total file size on disk in bytes at read time.
    pub file_len: u64,
    /// Whether `file_len` exceeded `max_bytes` so older bytes were skipped.
    pub truncated_bytes: bool,
    /// Whether more than `max_lines` existed inside the byte window.
    pub truncated_lines: bool,
    /// Up to `max_lines` parsed trailing entries, oldest first.
    pub entries: Vec<LogEntry>,
    /// Non-fatal read error string if the file could not be read.
    pub read_error: Option<String>,
}

/// Synchronously read at most the trailing `max_bytes` and `max_lines` from `path`.
///
/// Missing files (`ErrorKind::NotFound`) return an empty snapshot with
/// `exists = false` rather than an error, because `handfast.log` is created
/// lazily on first daemon start.
///
/// # Errors
///
/// Returns `io::Error` if opening, seeking, or reading an existing file fails.
pub fn read_log_tail(path: &Path, max_bytes: u64, max_lines: usize) -> io::Result<LogTailSnapshot> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(LogTailSnapshot::default());
        }
        Err(err) => return Err(err),
    };

    let file_len = file.metadata()?.len();
    if file_len == 0 || max_bytes == 0 || max_lines == 0 {
        return Ok(LogTailSnapshot {
            exists: true,
            file_len,
            truncated_bytes: file_len > max_bytes,
            truncated_lines: false,
            entries: Vec::new(),
            read_error: None,
        });
    }

    let start_offset = file_len.saturating_sub(max_bytes);
    let to_read = file_len.saturating_sub(start_offset);
    let mut reader = file;
    if start_offset > 0 {
        reader.seek(SeekFrom::Start(start_offset))?;
    }

    let cap = usize::try_from(to_read).unwrap_or(64 * 1024);
    let mut buf = Vec::with_capacity(cap);
    reader.take(to_read).read_to_end(&mut buf)?;

    let text = String::from_utf8_lossy(&buf);
    // When we sought into the middle of a multi-KB/MB file, drop the torn
    // partial first line (which may also start mid-UTF-8 codepoint).
    let aligned_slice: &str = if start_offset > 0 {
        match text.find('\n') {
            Some(idx) => &text[idx + 1..],
            None => &text,
        }
    } else {
        &text
    };

    let mut kept: Vec<&str> = Vec::with_capacity(max_lines.min(64));
    let mut truncated_lines = false;
    for raw_line in aligned_slice.rsplit('\n') {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        if kept.len() == max_lines {
            truncated_lines = true;
            break;
        }
        kept.push(line);
    }
    kept.reverse();
    let entries = kept.into_iter().map(LogEntry::parse).collect();

    Ok(LogTailSnapshot {
        exists: true,
        file_len,
        truncated_bytes: start_offset > 0,
        truncated_lines,
        entries,
        read_error: None,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn parses_tracing_subscriber_and_plain_log_lines() {
        let info = LogEntry::parse("2026-12-19T20:27:02.123456Z  INFO listening on 0.0.0.0:1716");
        assert_eq!(info.level, Some(LogEntryLevel::Info));
        assert_eq!(
            info.timestamp.as_deref(),
            Some("2026-12-19T20:27:02.123456Z")
        );
        assert_eq!(info.message, "listening on 0.0.0.0:1716");

        let err = LogEntry::parse("2026-12-19T20:28:00.000000Z ERROR session failed: eof");
        assert_eq!(err.level, Some(LogEntryLevel::Error));
        assert_eq!(err.message, "session failed: eof");

        let plain_warn = LogEntry::parse("[WARN] fallback path used");
        assert_eq!(plain_warn.level, Some(LogEntryLevel::Warn));
        assert!(plain_warn.timestamp.is_none());
        assert_eq!(plain_warn.message, "fallback path used");

        let raw = LogEntry::parse("unstructured note");
        assert_eq!(raw.level, None);
        assert_eq!(raw.message, "unstructured note");
    }

    #[test]
    fn read_log_tail_bounds_multi_megabyte_file_to_64kib_and_400_lines() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("handfast.log");

        let missing = read_log_tail(&path, MAX_TAIL_BYTES, MAX_TAIL_LINES).expect("missing ok");
        assert!(!missing.exists);
        assert!(missing.entries.is_empty());

        let mut big = String::with_capacity(320 * 1024);
        for idx in 0..3500 {
            let lvl = match idx % 4 {
                0 => "DEBUG",
                1 => "INFO",
                2 => "WARN",
                _ => "ERROR",
            };
            big.push_str(&format!(
                "2026-12-19T20:27:02.000000Z {lvl:>5} line-{idx:04} device=Pixel•αβγ payload=ok\n"
            ));
        }
        std::fs::write(&path, big.as_bytes()).expect("write large log");

        let snap = read_log_tail(&path, MAX_TAIL_BYTES, MAX_TAIL_LINES).expect("tail read");
        assert!(snap.exists);
        assert!(snap.file_len > 250 * 1024);
        assert!(snap.truncated_bytes);
        assert!(snap.truncated_lines);
        assert_eq!(snap.entries.len(), MAX_TAIL_LINES);
        assert!(snap.entries[0].message.starts_with("line-"));
        assert!(snap
            .entries
            .last()
            .expect("400 entries")
            .message
            .starts_with("line-3499 "));
    }
}
