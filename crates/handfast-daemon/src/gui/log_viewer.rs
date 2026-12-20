//! Bounded, off-thread live log tailer and filter widget for `handfast.log`.
//!
//! Reads at most the trailing `64 KiB` (`400` lines) of `<data_dir>/handfast.log`
//! on a background thread so multi-megabyte log files never stall or bloat the
//! UI thread. Supports level filtering (`ALL`, `INFO+`, `WARN+`, `ERROR`),
//! substring search, auto-scroll stick-to-bottom, and one-click copy of all
//! currently visible lines.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{
    self, Align, Color32, CornerRadius, Frame, Layout, Margin, RichText, ScrollArea, Stroke,
    TextStyle, Ui,
};

pub use crate::log_tail::{
    read_log_tail, LogEntry, LogEntryLevel, LogTailSnapshot, MAX_TAIL_BYTES, MAX_TAIL_LINES,
};

use super::theme::{self, Palette, Tone, CARD_CORNER_RADIUS, SPACE_SM, SPACE_XS};
use super::widgets;

/// Minimum interval between automatic background metadata checks (`1s`).
const AUTO_POLL_INTERVAL: Duration = Duration::from_secs(1);

const fn level_color(level: LogEntryLevel, palette: &Palette) -> Color32 {
    match level {
        LogEntryLevel::Trace | LogEntryLevel::Debug => palette.text_muted,
        LogEntryLevel::Info => palette.info.fg,
        LogEntryLevel::Warn => palette.warning.fg,
        LogEntryLevel::Error => palette.danger.fg,
    }
}

/// Interactive level threshold filter in the log viewer toolbar.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogLevelFilter {
    /// Every line, including untagged lines and `TRACE`/`DEBUG`.
    #[default]
    All,
    /// `INFO`, `WARN`, and `ERROR`.
    InfoPlus,
    /// `WARN` and `ERROR`.
    WarnPlus,
    /// `ERROR` only.
    ErrorOnly,
}

impl LogLevelFilter {
    /// All filter buttons in toolbar order.
    pub const ALL: [Self; 4] = [Self::All, Self::InfoPlus, Self::WarnPlus, Self::ErrorOnly];

    /// Compact toolbar pill label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "ALL",
            Self::InfoPlus => "INFO+",
            Self::WarnPlus => "WARN+",
            Self::ErrorOnly => "ERROR",
        }
    }

    /// Whether an entry with `level` passes this filter.
    #[must_use]
    pub fn matches(self, level: Option<LogEntryLevel>) -> bool {
        match self {
            Self::All => true,
            Self::InfoPlus => level.is_some_and(|lvl| lvl >= LogEntryLevel::Info),
            Self::WarnPlus => level.is_some_and(|lvl| lvl >= LogEntryLevel::Warn),
            Self::ErrorOnly => level == Some(LogEntryLevel::Error),
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum TailRequest {
    Poll { force: bool },
}

fn spawn_tail_worker(path: PathBuf) -> (Sender<TailRequest>, Receiver<LogTailSnapshot>) {
    let (req_tx, req_rx) = mpsc::channel::<TailRequest>();
    let (snap_tx, snap_rx) = mpsc::channel::<LogTailSnapshot>();

    std::thread::spawn(move || {
        let mut last_sig: Option<(bool, u64, Option<SystemTime>)> = None;

        while let Ok(TailRequest::Poll { force }) = req_rx.recv() {
            // Coalesce any queued poll bursts into a single disk check.
            let mut force_read = force;
            while let Ok(TailRequest::Poll { force: extra }) = req_rx.try_recv() {
                force_read |= extra;
            }

            let current_sig = match std::fs::metadata(&path) {
                Ok(meta) => (true, meta.len(), meta.modified().ok()),
                Err(_) => (false, 0, None),
            };

            if !force_read && last_sig == Some(current_sig) {
                continue;
            }
            last_sig = Some(current_sig);

            let snapshot = match read_log_tail(&path, MAX_TAIL_BYTES, MAX_TAIL_LINES) {
                Ok(snap) => snap,
                Err(error) => LogTailSnapshot {
                    exists: current_sig.0,
                    file_len: current_sig.1,
                    truncated_bytes: false,
                    truncated_lines: false,
                    entries: Vec::new(),
                    read_error: Some(error.to_string()),
                },
            };

            if snap_tx.send(snapshot).is_err() {
                break;
            }
        }
    });

    (req_tx, snap_rx)
}

/// Interactive bounded live log viewer component with off-thread tail updates.
pub struct LogViewer {
    log_path: PathBuf,
    worker_tx: Option<Sender<TailRequest>>,
    worker_rx: Option<Receiver<LogTailSnapshot>>,
    last_poll: Option<Instant>,
    snapshot: LogTailSnapshot,
    /// Active level threshold filter.
    pub level_filter: LogLevelFilter,
    /// Case-insensitive substring filter.
    pub search_query: String,
    /// Keep the scroll viewport pinned to the latest entry.
    pub auto_scroll: bool,
}

impl LogViewer {
    /// Create a live log viewer backed by an off-thread tail worker for `log_path`.
    #[must_use]
    pub fn new(log_path: PathBuf) -> Self {
        let (tx, rx) = spawn_tail_worker(log_path.clone());
        let _ = tx.send(TailRequest::Poll { force: true });
        Self {
            log_path,
            worker_tx: Some(tx),
            worker_rx: Some(rx),
            last_poll: Some(Instant::now()),
            snapshot: LogTailSnapshot::default(),
            level_filter: LogLevelFilter::All,
            search_query: String::new(),
            auto_scroll: true,
        }
    }

    /// Construct a viewer from an in-memory snapshot (used in deterministic unit tests).
    #[must_use]
    pub fn from_snapshot(log_path: PathBuf, snapshot: LogTailSnapshot) -> Self {
        Self {
            log_path,
            worker_tx: None,
            worker_rx: None,
            last_poll: None,
            snapshot,
            level_filter: LogLevelFilter::All,
            search_query: String::new(),
            auto_scroll: true,
        }
    }

    /// Path to `handfast.log` being tailed.
    #[must_use]
    pub fn log_path(&self) -> &Path {
        &self.log_path
    }

    /// Latest bounded snapshot received from the tail worker.
    #[must_use]
    pub fn snapshot(&self) -> &LogTailSnapshot {
        &self.snapshot
    }

    /// Trigger an immediate off-thread re-read of the log tail.
    pub fn request_refresh(&mut self, force: bool) {
        if let Some(tx) = &self.worker_tx {
            let _ = tx.send(TailRequest::Poll { force });
            self.last_poll = Some(Instant::now());
        }
    }

    /// Drain any completed off-thread snapshots and schedule periodic tail checks.
    pub fn poll(&mut self) {
        if let Some(rx) = &self.worker_rx {
            while let Ok(snapshot) = rx.try_recv() {
                self.snapshot = snapshot;
            }
        }
        let due = self
            .last_poll
            .is_none_or(|prev| prev.elapsed() >= AUTO_POLL_INTERVAL);
        if due {
            self.request_refresh(false);
        }
    }

    /// Return all entries in the current snapshot matching `level_filter` and `search_query`.
    #[must_use]
    pub fn visible_entries(&self) -> Vec<&LogEntry> {
        let needle = self.search_query.trim().to_ascii_lowercase();
        self.snapshot
            .entries
            .iter()
            .filter(|entry| self.level_filter.matches(entry.level))
            .filter(|entry| needle.is_empty() || entry.raw.to_ascii_lowercase().contains(&needle))
            .collect()
    }

    /// Concatenate all currently visible lines with `\n` for clipboard export.
    #[must_use]
    pub fn visible_text(&self) -> String {
        let visible = self.visible_entries();
        let mut out = String::new();
        for (idx, entry) in visible.iter().enumerate() {
            if idx > 0 {
                out.push('\n');
            }
            out.push_str(&entry.raw);
        }
        out
    }

    /// Render the log viewer card (filter pills, search bar, auto-scroll toggle,
    /// copy-visible button, and bounded scrollable log well).
    ///
    /// Returns `Some(copied_line_count)` when the user clicks **Copy visible**.
    pub fn ui(&mut self, ui: &mut Ui, desired_height: f32) -> Option<usize> {
        self.poll();
        let palette = Palette::for_ui(ui);
        let mut copied_lines: Option<usize> = None;

        widgets::show_card(ui, |ui| {
            let visible_count = self.visible_entries().len();
            let total_count = self.snapshot.entries.len();
            let subtitle = format_tail_summary(&self.snapshot, visible_count, total_count);

            widgets::card_header(ui, "Live Daemon Logs", Some(&subtitle), |ui| {
                if ui.button("Refresh").clicked() {
                    self.request_refresh(true);
                }
                if ui
                    .add_enabled(visible_count > 0, egui::Button::new("Copy visible"))
                    .clicked()
                {
                    let payload = self.visible_text();
                    ui.ctx().copy_text(payload);
                    copied_lines = Some(visible_count);
                }
                ui.checkbox(&mut self.auto_scroll, "Auto-scroll");
            });

            ui.add_space(SPACE_SM);

            // Level filter segmented buttons + search filter bar.
            ui.horizontal(|ui| {
                for filter in LogLevelFilter::ALL {
                    let selected = self.level_filter == filter;
                    let text = RichText::new(filter.label())
                        .text_style(TextStyle::Small)
                        .strong()
                        .color(if selected {
                            palette.accent
                        } else {
                            palette.text_secondary
                        });
                    let button = egui::Button::new(text)
                        .fill(if selected {
                            palette.accent_muted
                        } else {
                            palette.bg_subtle
                        })
                        .stroke(Stroke::new(
                            1.0,
                            if selected {
                                palette.border_focus
                            } else {
                                palette.border_subtle
                            },
                        ));
                    if ui.add(button).clicked() {
                        self.level_filter = filter;
                    }
                }

                ui.add_space(SPACE_XS);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    let _ = widgets::search_bar(
                        ui,
                        &mut self.search_query,
                        "Filter log lines by keyword, device ID, or plugin...",
                    );
                });
            });

            if let Some(error) = &self.snapshot.read_error {
                ui.add_space(SPACE_SM);
                widgets::show_tinted_card(ui, Tone::Danger, |ui| {
                    ui.label(
                        RichText::new(format!("Cannot read {}: {error}", self.log_path.display()))
                            .color(palette.danger.fg),
                    );
                });
            }

            ui.add_space(SPACE_SM);

            let entries = self.visible_entries();
            Frame::new()
                .fill(palette.bg_input)
                .stroke(Stroke::new(1.0, palette.border_subtle))
                .corner_radius(CornerRadius::same(CARD_CORNER_RADIUS))
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    let height = desired_height.max(160.0);
                    ui.set_min_height(height);
                    ui.set_width(ui.available_width());

                    if !self.snapshot.exists {
                        ui.vertical_centered(|ui| {
                            ui.add_space(32.0);
                            ui.label(theme::secondary_text(
                                &palette,
                                "No handfast.log file exists yet. Start the daemon to begin recording logs.",
                            ));
                        });
                        return;
                    }

                    if entries.is_empty() {
                        ui.vertical_centered(|ui| {
                            ui.add_space(32.0);
                            ui.label(theme::secondary_text(
                                &palette,
                                "No log entries match the active level and text filters.",
                            ));
                        });
                        return;
                    }

                    ScrollArea::vertical()
                        .id_salt("handfast_log_tail_scroll")
                        .max_height(height)
                        .auto_shrink([false, false])
                        .stick_to_bottom(self.auto_scroll)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            for entry in entries {
                                render_log_row(ui, &palette, entry);
                            }
                        });
                });
        });

        copied_lines
    }
}

fn render_log_row(ui: &mut Ui, palette: &Palette, entry: &LogEntry) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if let Some(ts) = &entry.timestamp {
            ui.label(
                RichText::new(short_timestamp(ts))
                    .text_style(TextStyle::Monospace)
                    .color(palette.text_muted),
            );
        }
        if let Some(level) = entry.level {
            ui.label(
                RichText::new(level.badge())
                    .text_style(TextStyle::Monospace)
                    .strong()
                    .color(level_color(level, palette)),
            );
        }
        let body_color = match entry.level {
            Some(LogEntryLevel::Error) => palette.danger.fg,
            Some(LogEntryLevel::Warn) => palette.warning.fg,
            _ => palette.text_primary,
        };
        ui.label(
            RichText::new(&entry.message)
                .text_style(TextStyle::Monospace)
                .color(body_color),
        );
    });
}

fn short_timestamp(ts: &str) -> &str {
    // Turn `2026-12-19T20:27:02.123456Z` into `20:27:02.123` when possible for crisp readability,
    // while keeping full raw timestamps intact in `visible_text()` copy output.
    if let Some((_, time_part)) = ts.split_once('T') {
        let trimmed = time_part.trim_end_matches('Z');
        if trimmed.len() > 12 {
            &trimmed[..12]
        } else {
            trimmed
        }
    } else {
        ts
    }
}

fn format_tail_summary(
    snapshot: &LogTailSnapshot,
    visible_count: usize,
    total_count: usize,
) -> String {
    if !snapshot.exists {
        return "Log file not yet created".to_string();
    }
    let size_label = format_bytes(snapshot.file_len);
    if snapshot.truncated_bytes || snapshot.truncated_lines {
        format!(
            "Showing {visible_count} of {total_count} tailed lines (last 64 KiB / 400-line cap; file size {size_label})"
        )
    } else {
        format!("Showing {visible_count} of {total_count} lines ({size_label})")
    }
}

fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= MIB {
        format!("{:.2} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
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

        // Missing file returns empty non-error snapshot.
        let missing = read_log_tail(&path, MAX_TAIL_BYTES, MAX_TAIL_LINES).expect("missing ok");
        assert!(!missing.exists);
        assert!(missing.entries.is_empty());

        // Write ~300 KiB (~3,500 lines) with multi-byte UTF-8 characters so seeking
        // 64 KiB from the end lands mid-file and potentially mid-codepoint.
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

        // First retained line must be complete (not torn mid-line) and last line must be 3499.
        assert!(snap.entries[0].message.starts_with("line-"));
        assert!(snap
            .entries
            .last()
            .expect("400 entries")
            .message
            .starts_with("line-3499 "));
    }

    #[test]
    fn level_and_search_filters_and_visible_copy_text_work() {
        let entries = vec![
            LogEntry::parse("2026-12-19T20:00:01.000Z DEBUG heartbeat"),
            LogEntry::parse("2026-12-19T20:00:02.000Z  INFO paired Pixel"),
            LogEntry::parse("2026-12-19T20:00:03.000Z  WARN retry Pixel socket"),
            LogEntry::parse("2026-12-19T20:00:04.000Z ERROR certificate mismatch on Tablet"),
            LogEntry::parse("stack trace continuation"),
        ];
        let snap = LogTailSnapshot {
            exists: true,
            file_len: 512,
            truncated_bytes: false,
            truncated_lines: false,
            entries,
            read_error: None,
        };
        let mut viewer = LogViewer::from_snapshot(PathBuf::from("handfast.log"), snap);

        assert_eq!(viewer.visible_entries().len(), 5);

        viewer.level_filter = LogLevelFilter::InfoPlus;
        assert_eq!(viewer.visible_entries().len(), 3);

        viewer.level_filter = LogLevelFilter::WarnPlus;
        assert_eq!(viewer.visible_entries().len(), 2);

        viewer.search_query = "pixel".to_string();
        assert_eq!(viewer.visible_entries().len(), 1);
        assert!(viewer.visible_text().contains("WARN retry Pixel socket"));

        viewer.search_query.clear();
        viewer.level_filter = LogLevelFilter::ErrorOnly;
        assert_eq!(viewer.visible_entries().len(), 1);
        assert!(viewer.visible_text().contains("Tablet"));

        // Headless UI render check.
        let ctx = egui::Context::default();
        theme::apply_theme(&ctx, theme::ThemeMode::Dark);
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = viewer.ui(ui, 220.0);
            });
        });
        out.textures_delta.clear();
    }
}
