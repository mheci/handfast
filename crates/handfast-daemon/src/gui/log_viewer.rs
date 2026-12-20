//! Bounded, off-thread, virtualized live log tailer for `handfast.log`.
//!
//! Reads at most the trailing `64 KiB` (`400` lines) of `<data_dir>/handfast.log`
//! on a background thread so multi-megabyte log files never stall or bloat the
//! UI thread. Renders visible lines through `rune::El::virtual_rows` with level
//! filtering (`ALL`, `INFO+`, `WARN+`, `ERROR`), substring search, auto-scroll
//! stick-to-bottom, one-click clipboard export (`CopyButton`), and a data-folder
//! opener.

use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use rune::{col, row, text, Color, El, GrowthSpec, ScrollSpec, TextEdit, Tx};
use rune_kit::{
    glyphs, Button, ButtonVariant, ControlSize, CopyButton, CopyButtonState, Kit, SegmentedControl,
    Switch, TextInput,
};

pub use crate::log_tail::{
    read_log_tail, LogEntry, LogEntryLevel, LogTailSnapshot, MAX_TAIL_BYTES, MAX_TAIL_LINES,
};

use super::theme::{self, Tone, CONTROL_RADIUS, SPACE_SM};
use super::widgets;
use super::HandfastApp;

/// Minimum interval between automatic background metadata checks (`1s`).
const AUTO_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// Estimated row height in points for `El::virtual_rows`.
const LOG_ROW_HEIGHT: f32 = 22.0;

fn level_color(level: LogEntryLevel, k: &Kit) -> Color {
    match level {
        LogEntryLevel::Trace | LogEntryLevel::Debug => k.c.text_muted,
        LogEntryLevel::Info => k.c.info.fg,
        LogEntryLevel::Warn => k.c.warning.fg,
        LogEntryLevel::Error => k.c.danger.fg,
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

    /// Segment labels matching [`Self::ALL`].
    pub const LABELS: [&'static str; 4] = ["ALL", "INFO+", "WARN+", "ERROR"];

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

    /// 0-based segment index in [`Self::ALL`].
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::All => 0,
            Self::InfoPlus => 1,
            Self::WarnPlus => 2,
            Self::ErrorOnly => 3,
        }
    }

    /// Resolve a 0-based segment index into [`LogLevelFilter`].
    #[must_use]
    pub const fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::InfoPlus,
            2 => Self::WarnPlus,
            3 => Self::ErrorOnly,
            _ => Self::All,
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

fn spawn_tail_worker(
    path: PathBuf,
    on_wake: Option<Arc<dyn Fn() + Send + Sync>>,
) -> (Sender<TailRequest>, Receiver<LogTailSnapshot>) {
    let (req_tx, req_rx) = mpsc::channel::<TailRequest>();
    let (snap_tx, snap_rx) = mpsc::channel::<LogTailSnapshot>();

    std::thread::Builder::new()
        .name("handfast-log-tailer".to_string())
        .spawn(move || {
            let mut last_sig: Option<(bool, u64, Option<SystemTime>)> = None;

            while let Ok(TailRequest::Poll { force }) = req_rx.recv() {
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
                if let Some(wake) = &on_wake {
                    wake();
                }
            }
        })
        .ok();

    (req_tx, snap_rx)
}

/// Interactive bounded live log viewer with off-thread tail updates and virtualized Rune rows.
pub struct LogViewer {
    log_path: PathBuf,
    worker_tx: Option<Sender<TailRequest>>,
    worker_rx: Option<Receiver<LogTailSnapshot>>,
    last_poll: Option<Instant>,
    snapshot: LogTailSnapshot,
    /// Active level threshold filter.
    pub level_filter: LogLevelFilter,
    /// Case-insensitive substring filter (kept synchronized with [`Self::search_edit`]).
    pub search_query: String,
    /// Rune text input buffer for the log search bar.
    pub search_edit: TextEdit,
    /// Transient `"Copied"` feedback state for `Copy Visible`.
    pub copy_state: CopyButtonState,
    /// Keep the scroll viewport pinned to the latest entry.
    pub auto_scroll: bool,
    filtered_indices: Vec<usize>,
    filter_revision: u64,
}

impl LogViewer {
    /// Create a live log viewer backed by an off-thread tail worker for `log_path`.
    #[must_use]
    pub fn new(log_path: PathBuf) -> Self {
        Self::new_with_wake(log_path, None)
    }

    /// Create a live log viewer that invokes `on_wake` whenever a new tail snapshot arrives.
    #[must_use]
    pub fn new_with_wake(log_path: PathBuf, on_wake: Option<Arc<dyn Fn() + Send + Sync>>) -> Self {
        let (tx, rx) = spawn_tail_worker(log_path.clone(), on_wake);
        let _ = tx.send(TailRequest::Poll { force: true });
        Self {
            log_path,
            worker_tx: Some(tx),
            worker_rx: Some(rx),
            last_poll: Some(Instant::now()),
            snapshot: LogTailSnapshot::default(),
            level_filter: LogLevelFilter::All,
            search_query: String::new(),
            search_edit: TextEdit::default(),
            copy_state: CopyButtonState::default(),
            auto_scroll: true,
            filtered_indices: Vec::new(),
            filter_revision: 1,
        }
    }

    /// Construct a viewer from an in-memory snapshot (used in deterministic unit tests).
    #[must_use]
    pub fn from_snapshot(log_path: PathBuf, snapshot: LogTailSnapshot) -> Self {
        let mut viewer = Self {
            log_path,
            worker_tx: None,
            worker_rx: None,
            last_poll: None,
            snapshot,
            level_filter: LogLevelFilter::All,
            search_query: String::new(),
            search_edit: TextEdit::default(),
            copy_state: CopyButtonState::default(),
            auto_scroll: true,
            filtered_indices: Vec::new(),
            filter_revision: 1,
        };
        viewer.rebuild_filter_cache();
        viewer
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

    /// Monotonic revision counter bumped whenever the filtered row set changes.
    #[must_use]
    pub const fn filter_revision(&self) -> u64 {
        self.filter_revision
    }

    /// Number of currently visible log entries in the cached index table.
    #[must_use]
    pub fn filtered_len(&self) -> usize {
        self.filtered_indices.len()
    }

    /// Update the level filter and refresh the virtualized row index cache.
    pub fn set_level_filter(&mut self, filter: LogLevelFilter) {
        if self.level_filter != filter {
            self.level_filter = filter;
            self.rebuild_filter_cache();
        }
    }

    /// Synchronize `search_query` from `search_edit.text` after user edits and rebuild the cache.
    pub fn sync_search_from_edit(&mut self) {
        if self.search_query != self.search_edit.text {
            self.search_query = self.search_edit.text.clone();
            self.rebuild_filter_cache();
        }
    }

    /// Set the search query programmatically, syncing `search_edit` and the row cache.
    pub fn set_search_query(&mut self, query: impl Into<String>) {
        let q = query.into();
        self.search_query = q.clone();
        self.search_edit = TextEdit::new(q);
        self.rebuild_filter_cache();
    }

    fn rebuild_filter_cache(&mut self) {
        let needle = self.effective_needle();
        self.filtered_indices.clear();
        for (idx, entry) in self.snapshot.entries.iter().enumerate() {
            if self.level_filter.matches(entry.level)
                && (needle.is_empty() || entry.raw.to_ascii_lowercase().contains(&needle))
            {
                self.filtered_indices.push(idx);
            }
        }
        self.filter_revision = self.filter_revision.wrapping_add(1);
    }

    fn effective_needle(&self) -> String {
        let active = if self.search_edit.text.is_empty() && !self.search_query.is_empty() {
            self.search_query.as_str()
        } else if !self.search_edit.text.is_empty() {
            self.search_edit.text.as_str()
        } else {
            self.search_query.as_str()
        };
        active.trim().to_ascii_lowercase()
    }

    /// Trigger an immediate off-thread re-read of the log tail.
    pub fn request_refresh(&mut self, force: bool) {
        if let Some(tx) = &self.worker_tx {
            let _ = tx.send(TailRequest::Poll { force });
            self.last_poll = Some(Instant::now());
        }
    }

    /// Drain any completed off-thread snapshots and schedule periodic tail checks.
    ///
    /// Returns `true` when visible log state changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(rx) = &self.worker_rx {
            while let Ok(snapshot) = rx.try_recv() {
                self.snapshot = snapshot;
                changed = true;
            }
        }
        if changed {
            self.rebuild_filter_cache();
        }
        let due = self
            .last_poll
            .is_none_or(|prev| prev.elapsed() >= AUTO_POLL_INTERVAL);
        if due {
            self.request_refresh(false);
        }
        changed
    }

    /// Advance transient `CopyButtonState` feedback timers.
    pub fn poll_clock(&mut self, clock_secs: f64) -> bool {
        self.copy_state.poll(clock_secs)
    }

    /// Return all entries in the current snapshot matching `level_filter` and `search_query`.
    #[must_use]
    pub fn visible_entries(&self) -> Vec<&LogEntry> {
        let needle = self.effective_needle();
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

    /// Stable virtualized row key for row `i`.
    #[must_use]
    pub fn virtual_row_key(&self, i: usize) -> Cow<'_, str> {
        let raw_idx = self.filtered_indices.get(i).copied().unwrap_or(i);
        Cow::Owned(format!("log-line-{raw_idx}"))
    }

    /// Render virtualized log row `i` safely (never panics even if `i` races bounds).
    #[must_use]
    pub fn render_virtual_row(&self, k: &Kit, i: usize) -> El {
        let Some(&entry_idx) = self.filtered_indices.get(i) else {
            return row().h(LOG_ROW_HEIGHT);
        };
        let Some(entry) = self.snapshot.entries.get(entry_idx) else {
            return row().h(LOG_ROW_HEIGHT);
        };

        let mut line = row()
            .w_full()
            .min_h(LOG_ROW_HEIGHT)
            .px(8.0)
            .py(2.0)
            .gap(8.0)
            .items_baseline();

        if let Some(ts) = &entry.timestamp {
            line = line.child(
                text(short_timestamp(ts).to_owned())
                    .font(k.ty.mono)
                    .color(k.c.text_faint)
                    .selectable(true),
            );
        }
        if let Some(level) = entry.level {
            line = line.child(
                text(level.badge())
                    .font(k.ty.mono)
                    .color(level_color(level, k))
                    .selectable(true),
            );
        }
        let body_color = match entry.level {
            Some(LogEntryLevel::Error) => k.c.danger.fg,
            Some(LogEntryLevel::Warn) => k.c.warning.fg,
            _ => k.c.text_base,
        };
        line.child(
            text(entry.message.clone())
                .font(k.ty.mono)
                .color(body_color)
                .grow(1.0)
                .shrink()
                .wrap_anywhere()
                .selectable(true),
        )
    }

    /// Build the complete live log viewer card inside [`HandfastApp`].
    #[must_use]
    pub fn view(app: &HandfastApp, k: &Kit) -> El {
        let viewer = &app.log_viewer;
        let visible_count = viewer.filtered_len();
        let total_count = viewer.snapshot.entries.len();
        let subtitle = format_tail_summary(&viewer.snapshot, visible_count, total_count);

        let refresh_btn = Button::new("Refresh")
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Regular)
            .icon(&theme::ICON_REFRESH)
            .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
                s.log_viewer.request_refresh(true);
            })
            .build(k);

        let copy_btn = CopyButton::new(viewer.visible_text())
            .bind(&viewer.copy_state, |s: &mut HandfastApp| {
                &mut s.log_viewer.copy_state
            })
            .show_label(true)
            .label("Copy Visible")
            .copied_label("Copied")
            .control_size(ControlSize::Regular)
            .disabled(visible_count == 0)
            .build(k);

        let open_folder_btn = Button::new("Open Data Folder")
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Regular)
            .icon(&glyphs::FOLDER_OPEN)
            .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
                s.open_data_folder(tx);
            })
            .build(k);

        let auto_scroll_switch = Switch::new(viewer.auto_scroll)
            .key("log-auto-scroll-switch")
            .label("Auto-scroll")
            .control_size(ControlSize::Regular)
            .on_toggle(|s: &mut HandfastApp| {
                s.log_viewer.auto_scroll = !s.log_viewer.auto_scroll;
            })
            .build(k);

        let trailing = row()
            .gap(SPACE_SM)
            .center_y()
            .flex_wrap()
            .child(auto_scroll_switch)
            .child(refresh_btn)
            .child(copy_btn)
            .child(open_folder_btn);

        let filter_bar = row()
            .w_full()
            .gap(SPACE_SM)
            .items_center()
            .flex_wrap()
            .child(
                SegmentedControl::new(&LogLevelFilter::LABELS, Some(viewer.level_filter.index()))
                    .key("log-level-seg")
                    .label("Log severity filter")
                    .fit()
                    .on_pick(|s: &mut HandfastApp, idx: usize, _tx: &mut Tx| {
                        s.log_viewer
                            .set_level_filter(LogLevelFilter::from_index(idx));
                    })
                    .build(k),
            )
            .child(
                col().grow(1.0).min_w(200.0).child(
                    TextInput::new(&viewer.search_edit)
                        .label("Filter daemon logs")
                        .placeholder("Filter log lines by keyword, plugin, or eventâ€¦")
                        .width(None)
                        .leading_icon(&glyphs::SEARCH)
                        .clear_button()
                        .on_edit(|s: &mut HandfastApp| &mut s.log_viewer.search_edit)
                        .on_change(|s: &mut HandfastApp, _tx: &mut Tx| {
                            s.log_viewer.sync_search_from_edit();
                        })
                        .build(k),
                ),
            );

        let mut body = col().w_full().gap(SPACE_SM).child(filter_bar);

        if let Some(error) = &viewer.snapshot.read_error {
            body = body.child(widgets::tinted_callout(
                k,
                Tone::Danger,
                "Log Read Error",
                &format!("Cannot read {}: {error}", viewer.log_path.display()),
                None,
            ));
        }

        let log_well = if !viewer.snapshot.exists {
            col()
                .w_full()
                .h(180.0)
                .center()
                .radius(CONTROL_RADIUS)
                .fill(k.c.bg_deep)
                .border(1.0, k.c.border_muted)
                .child(
                    text("No handfast.log file exists yet. Start the daemon to begin recording logs.")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                )
        } else if visible_count == 0 {
            col()
                .w_full()
                .h(180.0)
                .center()
                .radius(CONTROL_RADIUS)
                .fill(k.c.bg_deep)
                .border(1.0, k.c.border_muted)
                .child(
                    text("No log entries match the active level and search filters.")
                        .font(k.ty.ui)
                        .color(k.c.text_muted),
                )
        } else {
            col()
                .key("handfast-log-tail-scroll")
                .w_full()
                .h(260.0)
                .min_h(160.0)
                .radius(CONTROL_RADIUS)
                .fill(k.c.bg_deep)
                .border(1.0, k.c.border_muted)
                .scroll(ScrollSpec {
                    stick_bottom: viewer.auto_scroll,
                })
                .child(
                    col()
                        .key("handfast-log-tail-rows")
                        .w_full()
                        .selection_group(true)
                        .growth(GrowthSpec::default())
                        .virtual_rows(
                            visible_count,
                            LOG_ROW_HEIGHT,
                            |s: &HandfastApp, i| s.log_viewer.virtual_row_key(i),
                            |s: &HandfastApp, i| s.log_viewer.render_virtual_row(s.active_kit(), i),
                        )
                        .virtual_rows_version(viewer.filter_revision()),
                )
        };

        body = body.child(log_well);

        widgets::section_card(k, "Live Daemon Logs", Some(&subtitle), Some(trailing), body)
    }
}

fn short_timestamp(ts: &str) -> &str {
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
                "2026-12-19T20:27:02.000000Z {lvl:>5} line-{idx:04} device=Pixelâ€¢Î±Î²Î³ payload=ok\n"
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
        assert_eq!(viewer.filtered_len(), 5);

        viewer.set_level_filter(LogLevelFilter::InfoPlus);
        assert_eq!(viewer.visible_entries().len(), 3);
        assert_eq!(viewer.filtered_len(), 3);

        viewer.set_level_filter(LogLevelFilter::WarnPlus);
        assert_eq!(viewer.visible_entries().len(), 2);

        viewer.set_search_query("pixel");
        assert_eq!(viewer.visible_entries().len(), 1);
        assert!(viewer.visible_text().contains("WARN retry Pixel socket"));

        viewer.set_search_query("");
        viewer.set_level_filter(LogLevelFilter::ErrorOnly);
        assert_eq!(viewer.visible_entries().len(), 1);
        assert!(viewer.visible_text().contains("Tablet"));
    }
}
