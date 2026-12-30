//! Clipboard plugin.
//!
//! Synchronizes plain UTF-8 clipboard text bidirectionally using KDE Connect's
//! `kdeconnect.clipboard` and `kdeconnect.clipboard.connect` packets.
//!
//! Reliability guarantees:
//! - Sequence cursors (`last_seq`) advance ONLY after a confirmed clipboard
//!   read or write so transient OS clipboard lock contention never drops a
//!   local copy.
//! - Transient local read failures and transient inbound write failures retry
//!   automatically on a bounded sub-second schedule (honored immediately even
//!   when an OS push watcher stretches idle polling to 60 s).
//! - Outbound `kdeconnect.clipboard.connect` packets carry the host's true
//!   modification timestamp (or `0` when unknown at startup) via
//!   `Desktop::clipboard_coordinator`, never forging `now()` to overwrite a
//!   newer peer clipboard on reconnect.
//! - Echo suppression covers direct re-reads, reconnects, `SharePlugin` text
//!   writes, and CRLF vs LF newline normalization across Windows/Android/Linux.
//! - Outbound payloads are checked against the TLS wire line limit so heavily
//!   escaped large strings can never trigger `LineTooLarge` and drop the link.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use handfast_desktop::{ClipboardOrigin, ClipboardSnapshot};
use handfast_proto::{types, Packet, ProtoError};
use handfast_runtime::{
    LogLevel, Plugin, PluginContext, PluginError, PluginEvent, PluginFactory, PluginMeta,
    PluginOutput,
};
use serde_json::{Map, Value};

use crate::roster;

const MAX_CLOCK_SKEW_MS: i64 = 5 * 60 * 1_000;
const MAX_CLIPBOARD_BYTES: usize = 512 * 1024;
/// Safe ceiling for a serialized `kdeconnect.clipboard*` JSON line (well below
/// `handfast_net::MAX_LINK_LINE` = 1 MiB) so heavily escaped payloads never
/// close the device link.
const MAX_CLIPBOARD_WIRE_BYTES: usize = 900 * 1024;
const PACKET_ENVELOPE_OVERHEAD_BYTES: usize = 256;

/// Sub-second retry schedule for transient local clipboard read failures.
/// Every delay stays strictly below `session::URGENT_TICK_THRESHOLD` (1 s) so
/// event-driven sessions retry promptly instead of waiting 60 s.
const READ_RETRY_DELAYS_MS: &[u64] = &[150, 250, 400, 600, 800, 900, 900, 900];

/// Sub-second retry schedule for transient inbound clipboard write failures.
const WRITE_RETRY_DELAYS_MS: &[u64] = &[150, 250, 450, 700, 900, 900];

fn now_ms() -> Option<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
}

fn is_out_of_order(
    timestamp: Option<i64>,
    last_applied_ms: i64,
    now: Option<i64>,
    reject_equal: bool,
) -> bool {
    let Some(timestamp) = timestamp else {
        return false;
    };
    if reject_equal {
        if timestamp <= last_applied_ms {
            return true;
        }
    } else if timestamp < last_applied_ms {
        return true;
    }
    let Some(now) = now else {
        return true;
    };
    timestamp > now.saturating_add(MAX_CLOCK_SKEW_MS)
}

/// Compare two strings treating Windows `\r\n` and Unix `\n` as equivalent,
/// preventing echo loops when a peer normalizes line endings.
fn crlf_eq(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    fn next_norm(bytes: &[u8], idx: &mut usize) -> Option<u8> {
        while *idx < bytes.len() {
            let byte = bytes[*idx];
            *idx += 1;
            if byte == b'\r' && bytes.get(*idx) == Some(&b'\n') {
                continue;
            }
            return Some(byte);
        }
        None
    }
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    let (mut ai, mut bi) = (0usize, 0usize);
    loop {
        match (next_norm(ab, &mut ai), next_norm(bb, &mut bi)) {
            (Some(x), Some(y)) if x == y => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

/// Whether `text` fits safely within both `MAX_CLIPBOARD_BYTES` and the TLS
/// JSON line frame limit after JSON string escaping.
fn fits_wire_limit(text: &str) -> bool {
    if text.len() > MAX_CLIPBOARD_BYTES {
        return false;
    }
    // Fast path: even worst-case 6x JSON escaping (`\u0001`) fits with room to spare.
    if text
        .len()
        .saturating_mul(6)
        .saturating_add(PACKET_ENVELOPE_OVERHEAD_BYTES)
        <= MAX_CLIPBOARD_WIRE_BYTES
    {
        return true;
    }
    let mut encoded_len = PACKET_ENVELOPE_OVERHEAD_BYTES;
    for byte in text.bytes() {
        encoded_len += match byte {
            b'"' | b'\\' | b'\x08' | b'\x0c' | b'\n' | b'\r' | b'\t' => 2,
            0x00..=0x1f => 6,
            _ => 1,
        };
        if encoded_len > MAX_CLIPBOARD_WIRE_BYTES {
            return false;
        }
    }
    true
}

#[derive(Debug, Clone)]
struct PendingInboundWrite {
    text: String,
    timestamp: Option<i64>,
    attempts: usize,
    /// OS clipboard sequence observed when this inbound write was queued; if
    /// the local sequence advances before retry succeeds, the user's newer
    /// local copy supersedes this stale inbound write.
    base_seq: Option<u64>,
}

/// Applies inbound clipboard text and publishes local clipboard changes.
#[derive(Debug, Default)]
pub struct ClipboardPlugin {
    last_timestamp_ms: i64,
    /// The text most recently published to this peer.
    last_sent: Option<String>,
    /// The text most recently applied from this peer.
    last_applied: Option<String>,
    /// Consecutive polls without a local clipboard change, driving adaptive backoff.
    unchanged_ticks: u32,
    /// Last confirmed OS clipboard sequence counter (updated ONLY after a
    /// successful read or write so transient failures never lose a copy).
    last_seq: Option<u64>,
    /// Consecutive transient local clipboard read failures awaiting retry.
    pending_read_retries: usize,
    /// True when `on_connect` failed to read the clipboard and the next
    /// successful read should emit `kdeconnect.clipboard.connect` (with true
    /// or `0` timestamp) instead of a live `kdeconnect.clipboard` packet.
    connect_probe_pending: bool,
    /// OS sequence number for which fast sub-second read retries were already
    /// exhausted, preventing repeated retry storms until the sequence changes
    /// or a slow-cadence read succeeds.
    exhausted_read_seq: Option<u64>,
    /// Same suppression flag when the backend does not expose a sequence number.
    exhausted_without_seq: bool,
    /// Latest-wins inbound peer clipboard text awaiting retry after a transient
    /// local write failure.
    pending_inbound: Option<PendingInboundWrite>,
    /// Latched when the host lacks a desktop clipboard adapter so ticks stop.
    adapter_missing: bool,
}

impl ClipboardPlugin {
    /// Create a clipboard plugin.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            last_timestamp_ms: 0,
            last_sent: None,
            last_applied: None,
            unchanged_ticks: 0,
            last_seq: None,
            pending_read_retries: 0,
            connect_probe_pending: false,
            exhausted_read_seq: None,
            exhausted_without_seq: false,
            pending_inbound: None,
            adapter_missing: false,
        }
    }

    /// Whether `text` is worth publishing to this peer.
    ///
    /// Empty text is not published: an empty selection is not a clipboard, and
    /// both official clients ignore it. Text that came from this peer, or that
    /// was already sent, is skipped so a link cannot echo unless
    /// `force_local_recopy` signals an explicit OS sequence advance by the user.
    fn should_publish(&self, text: Option<&str>, force_local_recopy: bool) -> bool {
        let Some(text) = text else {
            return false;
        };
        if text.is_empty() || !fits_wire_limit(text) {
            return false;
        }
        if !force_local_recopy
            && (self
                .last_sent
                .as_deref()
                .is_some_and(|sent| crlf_eq(text, sent))
                || self
                    .last_applied
                    .as_deref()
                    .is_some_and(|applied| crlf_eq(text, applied)))
        {
            return false;
        }
        true
    }

    fn is_from_this_peer(origin: &ClipboardOrigin, peer_id: &str) -> bool {
        match origin {
            ClipboardOrigin::Remote { device_id } | ClipboardOrigin::ShareText { device_id } => {
                device_id == peer_id
            }
            ClipboardOrigin::Unknown | ClipboardOrigin::Local => false,
        }
    }

    /// Reconcile a confirmed initial connect snapshot and build an outbound
    /// `kdeconnect.clipboard.connect` packet using the host's true timestamp
    /// (or `0` when unknown for pre-existing startup text).
    fn handle_connect_snapshot(
        &mut self,
        ctx: &PluginContext<'_>,
        snapshot: ClipboardSnapshot,
    ) -> Result<Option<Packet>, PluginError> {
        self.pending_read_retries = 0;
        self.connect_probe_pending = false;
        self.exhausted_read_seq = None;
        self.exhausted_without_seq = false;

        let os_ts = snapshot
            .sequence
            .and_then(|seq| ctx.desktop.clipboard_change_timestamp(seq));
        let state =
            ctx.desktop
                .clipboard_coordinator
                .observe_read(&snapshot, os_ts, now_ms(), true);
        if snapshot.sequence.is_some() {
            self.last_seq = snapshot.sequence;
        }

        let Some(text) = snapshot
            .text
            .filter(|text| !text.is_empty() && fits_wire_limit(text))
        else {
            return Ok(None);
        };

        // If this peer itself supplied the current clipboard text (for example
        // right before a brief Wi-Fi reconnect), seed echo suppression instead
        // of bouncing it straight back.
        if Self::is_from_this_peer(&state.origin, ctx.device.id.as_str())
            && state
                .text
                .as_deref()
                .is_some_and(|tracked| crlf_eq(tracked, &text))
        {
            self.last_applied = Some(text);
            self.last_sent = None;
            self.unchanged_ticks = 0;
            return Ok(None);
        }

        // Send the true modification timestamp (or `0` when unknown for
        // pre-existing startup clipboard text, matching official KDE Connect)
        // so reconnect never overwrites a newer peer clipboard.
        let timestamp = state.updated_at_ms;
        let packet = clipboard_connect_packet(&text, timestamp)
            .map_err(|error| PluginError::InvalidPacket(error.to_string()))?;
        self.last_sent = Some(text);
        self.last_applied = None;
        self.unchanged_ticks = 0;
        Ok(Some(packet))
    }

    /// Reconcile a confirmed local clipboard snapshot and build an outbound
    /// `kdeconnect.clipboard` packet if the text represents a fresh change.
    fn handle_local_snapshot(
        &mut self,
        ctx: &PluginContext<'_>,
        snapshot: ClipboardSnapshot,
    ) -> Result<Option<Packet>, PluginError> {
        self.pending_read_retries = 0;
        self.exhausted_read_seq = None;
        self.exhausted_without_seq = false;

        let prev_seq = self.last_seq;
        let os_ts = snapshot
            .sequence
            .and_then(|seq| ctx.desktop.clipboard_change_timestamp(seq));
        // Self-heal: if an OS push listener is supposedly active, the clipboard
        // sequence advanced to a brand-new value, and the push listener never
        // stamped that sequence, ask it to re-register its OS clipboard hook.
        if let Some(seq) = snapshot.sequence {
            if prev_seq.is_some()
                && prev_seq != Some(seq)
                && os_ts.is_none()
                && ctx.desktop.has_active_change_watch()
            {
                let tracked = ctx.desktop.clipboard_coordinator.snapshot();
                if tracked.sequence != Some(seq) {
                    ctx.desktop.request_change_watch_reregister();
                }
            }
        }
        let state =
            ctx.desktop
                .clipboard_coordinator
                .observe_read(&snapshot, os_ts, now_ms(), false);
        if snapshot.sequence.is_some() {
            self.last_seq = snapshot.sequence;
        }

        let Some(text) = snapshot.text.filter(|t| !t.is_empty()) else {
            // A cleared or non-text clipboard ends the previous selection.
            // Forget both markers so copying the same text again publishes.
            self.last_sent = None;
            self.last_applied = None;
            self.unchanged_ticks = self.unchanged_ticks.saturating_add(1);
            return Ok(None);
        };

        // Do not echo text that this exact peer just delivered via
        // `SharePlugin` (`kdeconnect.share.request { text }`) or an earlier
        // `kdeconnect.clipboard` packet.
        if Self::is_from_this_peer(&state.origin, ctx.device.id.as_str())
            && state
                .text
                .as_deref()
                .is_some_and(|tracked| crlf_eq(tracked, &text))
        {
            self.last_applied = Some(text);
            self.last_sent = None;
            self.unchanged_ticks = self.unchanged_ticks.saturating_add(1);
            return Ok(None);
        }

        let sequence_advanced =
            matches!((prev_seq, snapshot.sequence), (Some(prev), Some(curr)) if prev != curr);
        let force_local_recopy =
            sequence_advanced && matches!(state.origin, ClipboardOrigin::Local);
        if !self.should_publish(Some(&text), force_local_recopy) {
            self.unchanged_ticks = self.unchanged_ticks.saturating_add(1);
            return Ok(None);
        }

        let packet = clipboard_packet(&text)
            .map_err(|error| PluginError::InvalidPacket(error.to_string()))?;
        // A new local selection supersedes any earlier peer-applied marker so
        // copying A -> B -> A publishes the second A instead of suppressing it.
        self.last_sent = Some(text);
        self.last_applied = None;
        self.unchanged_ticks = 0;
        Ok(Some(packet))
    }

    fn handle_read_snapshot(
        &mut self,
        ctx: &PluginContext<'_>,
        snapshot: ClipboardSnapshot,
    ) -> Result<Option<Packet>, PluginError> {
        if self.connect_probe_pending {
            self.handle_connect_snapshot(ctx, snapshot)
        } else {
            self.handle_local_snapshot(ctx, snapshot)
        }
    }

    /// Record a successful inbound clipboard write into both per-session and
    /// host-wide coordinator state.
    fn finish_inbound_write(
        &mut self,
        ctx: &PluginContext<'_>,
        owned: String,
        timestamp: Option<i64>,
        written_seq: Option<u64>,
    ) -> PluginOutput {
        if let Some(value) = timestamp {
            self.last_timestamp_ms = self.last_timestamp_ms.max(value);
        }
        if written_seq.is_some() {
            self.last_seq = written_seq;
        }
        let effective_ts = timestamp.filter(|&ts| ts > 0).or_else(now_ms).unwrap_or(0);
        ctx.desktop.clipboard_coordinator.record_remote_write(
            ctx.device.id.as_str(),
            owned.clone(),
            written_seq,
            effective_ts,
        );
        self.last_applied = Some(owned.clone());
        self.last_sent = None;
        self.unchanged_ticks = 0;
        self.pending_inbound = None;
        self.pending_read_retries = 0;
        self.connect_probe_pending = false;
        self.exhausted_read_seq = None;
        self.exhausted_without_seq = false;

        PluginOutput::new().with_event(PluginEvent::Clipboard {
            text: owned,
            timestamp,
        })
    }

    /// Retry a previously failed inbound clipboard write, if one is pending.
    async fn flush_pending_inbound(
        &mut self,
        ctx: &PluginContext<'_>,
    ) -> Result<Option<PluginOutput>, PluginError> {
        let Some(pending) = self.pending_inbound.clone() else {
            return Ok(None);
        };
        let Some(clipboard) = ctx.desktop.clipboard.as_ref() else {
            self.pending_inbound = None;
            self.adapter_missing = true;
            return Ok(Some(PluginOutput::new()));
        };
        self.adapter_missing = false;

        // If the local user copied something while this inbound write was
        // waiting to retry, drop the stale inbound retry and fall through so
        // the newer local copy is published instead of being clobbered.
        if let (Some(base), Some(curr)) = (pending.base_seq, clipboard.sequence()) {
            if curr != base {
                self.pending_inbound = None;
                return Ok(None);
            }
        }

        match clipboard.write_text_snapshot(&pending.text).await {
            Ok(written_seq) => Ok(Some(self.finish_inbound_write(
                ctx,
                pending.text,
                pending.timestamp,
                written_seq,
            ))),
            Err(error) => {
                let next_attempts = pending.attempts + 1;
                if next_attempts > WRITE_RETRY_DELAYS_MS.len() {
                    self.pending_inbound = None;
                    return Ok(Some(PluginOutput::new().with_event(PluginEvent::Log {
                        level: LogLevel::Warn,
                        message: format!(
                            "clipboard write failed after {next_attempts} attempts: {error}"
                        ),
                    })));
                }
                self.pending_inbound = Some(PendingInboundWrite {
                    attempts: next_attempts,
                    ..pending
                });
                Ok(Some(PluginOutput::new()))
            }
        }
    }

    fn record_read_failure(
        &mut self,
        current_seq: Option<u64>,
        error: &dyn std::fmt::Display,
    ) -> PluginOutput {
        // Never advance `self.last_seq` on failure so the missed copy is
        // retried on the next tick.
        // If fast retries were already exhausted for this exact sequence (or
        // persistently on a sequenceless backend), stay on the slow fallback
        // cadence instead of entering another sub-second retry storm.
        let already_exhausted = match current_seq {
            Some(seq) => self.exhausted_read_seq == Some(seq),
            None => self.exhausted_without_seq,
        };
        if already_exhausted && self.pending_read_retries == 0 {
            self.unchanged_ticks = self.unchanged_ticks.saturating_add(1);
            return PluginOutput::new();
        }
        // A new sequence invalidates any prior exhaustion latch.
        if current_seq.is_some() && self.exhausted_read_seq != current_seq {
            self.exhausted_read_seq = None;
            self.exhausted_without_seq = false;
        }

        if self.pending_read_retries < READ_RETRY_DELAYS_MS.len() {
            self.pending_read_retries += 1;
            if self.pending_read_retries == 1 {
                return PluginOutput::new().with_event(PluginEvent::Log {
                    level: LogLevel::Warn,
                    message: format!("clipboard read transiently failed (will retry): {error}"),
                });
            }
            return PluginOutput::new();
        }
        // Exhausted fast sub-second retries; fall back to slow cadence and
        // log once so the issue is visible without flooding logs.
        self.pending_read_retries = 0;
        self.connect_probe_pending = false;
        match current_seq {
            Some(seq) => {
                self.exhausted_read_seq = Some(seq);
                self.exhausted_without_seq = false;
            }
            None => {
                self.exhausted_read_seq = None;
                self.exhausted_without_seq = true;
            }
        }
        self.unchanged_ticks = self.unchanged_ticks.saturating_add(1);
        PluginOutput::new().with_event(PluginEvent::Log {
            level: LogLevel::Warn,
            message: format!("clipboard read failed after retries: {error}"),
        })
    }

    /// Last applied peer timestamp in milliseconds.
    #[must_use]
    pub const fn last_timestamp_ms(&self) -> i64 {
        self.last_timestamp_ms
    }
}

#[async_trait]
impl Plugin for ClipboardPlugin {
    fn meta(&self) -> &'static PluginMeta {
        &roster::CLIPBOARD
    }

    async fn on_connect(
        &mut self,
        ctx: &mut PluginContext<'_>,
    ) -> Result<PluginOutput, PluginError> {
        let Some(clipboard) = ctx.desktop.clipboard.as_ref() else {
            self.adapter_missing = true;
            return Ok(PluginOutput::new());
        };
        self.adapter_missing = false;
        let snapshot = match clipboard.read_snapshot().await {
            Ok(snapshot) => snapshot,
            Err(error) => {
                self.pending_read_retries = 1;
                self.connect_probe_pending = true;
                return Ok(PluginOutput::new().with_event(PluginEvent::Log {
                    level: LogLevel::Warn,
                    message: format!("clipboard read failed on connect (will retry): {error}"),
                }));
            }
        };

        match self.handle_connect_snapshot(ctx, snapshot)? {
            Some(packet) => Ok(PluginOutput::new().with_packet(packet)),
            None => Ok(PluginOutput::new()),
        }
    }

    async fn on_disconnect(
        &mut self,
        _ctx: &mut PluginContext<'_>,
    ) -> Result<PluginOutput, PluginError> {
        self.pending_inbound = None;
        self.pending_read_retries = 0;
        self.connect_probe_pending = false;
        self.exhausted_read_seq = None;
        self.exhausted_without_seq = false;
        Ok(PluginOutput::new())
    }

    fn has_tick_work(&self) -> bool {
        !self.adapter_missing
    }

    fn next_tick_interval(&self) -> Option<Duration> {
        if self.adapter_missing {
            return None;
        }
        if let Some(pending) = &self.pending_inbound {
            let idx = pending
                .attempts
                .saturating_sub(1)
                .min(WRITE_RETRY_DELAYS_MS.len() - 1);
            return Some(Duration::from_millis(WRITE_RETRY_DELAYS_MS[idx]));
        }
        if self.pending_read_retries > 0 {
            let idx = (self.pending_read_retries - 1).min(READ_RETRY_DELAYS_MS.len() - 1);
            return Some(Duration::from_millis(READ_RETRY_DELAYS_MS[idx]));
        }
        let secs = match self.unchanged_ticks {
            0..=1 => 1,
            2..=5 => 2,
            _ => 5,
        };
        Some(Duration::from_secs(secs))
    }

    fn has_telemetry(&self) -> bool {
        false
    }

    fn try_on_tick(
        &mut self,
        ctx: &mut PluginContext<'_>,
    ) -> Option<Result<PluginOutput, PluginError>> {
        if self.pending_inbound.is_some() {
            return None;
        }
        let Some(clipboard) = ctx.desktop.clipboard.as_ref() else {
            self.adapter_missing = true;
            return Some(Ok(PluginOutput::new()));
        };
        self.adapter_missing = false;

        let current_seq = clipboard.sequence();
        // Non-mutating lock-free sequence check: if the OS sequence matches our
        // last confirmed observation and no retry is pending, skip work cleanly.
        if self.pending_read_retries == 0 && !self.connect_probe_pending {
            if let (Some(prev), Some(curr)) = (self.last_seq, current_seq) {
                if prev == curr {
                    self.unchanged_ticks = self.unchanged_ticks.saturating_add(1);
                    return Some(Ok(PluginOutput::new()));
                }
            }
        }

        let snapshot = match clipboard.try_read_snapshot()? {
            Ok(snapshot) => snapshot,
            Err(error) => return Some(Ok(self.record_read_failure(current_seq, &error))),
        };
        match self.handle_read_snapshot(ctx, snapshot) {
            Ok(Some(packet)) => Some(Ok(PluginOutput::new().with_packet(packet))),
            Ok(None) => Some(Ok(PluginOutput::new())),
            Err(error) => Some(Err(error)),
        }
    }

    async fn on_tick(&mut self, ctx: &mut PluginContext<'_>) -> Result<PluginOutput, PluginError> {
        if let Some(output) = self.flush_pending_inbound(ctx).await? {
            return Ok(output);
        }
        let Some(clipboard) = ctx.desktop.clipboard.as_ref() else {
            self.adapter_missing = true;
            return Ok(PluginOutput::new());
        };
        self.adapter_missing = false;

        let current_seq = clipboard.sequence();
        if self.pending_read_retries == 0 && !self.connect_probe_pending {
            if let (Some(prev), Some(curr)) = (self.last_seq, current_seq) {
                if prev == curr {
                    self.unchanged_ticks = self.unchanged_ticks.saturating_add(1);
                    return Ok(PluginOutput::new());
                }
            }
        }

        match clipboard.read_snapshot().await {
            Ok(snapshot) => match self.handle_read_snapshot(ctx, snapshot)? {
                Some(packet) => Ok(PluginOutput::new().with_packet(packet)),
                None => Ok(PluginOutput::new()),
            },
            Err(error) => Ok(self.record_read_failure(current_seq, &error)),
        }
    }

    async fn on_packet(
        &mut self,
        ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Result<PluginOutput, PluginError> {
        if !matches!(
            packet.ptype.as_str(),
            types::CLIPBOARD | types::CLIPBOARD_CONNECT
        ) {
            return Ok(PluginOutput::new());
        }

        if packet.body.get("isAutoSync").and_then(Value::as_bool) == Some(false) {
            return Ok(PluginOutput::new());
        }

        let raw_timestamp = packet.body.get("timestamp").and_then(Value::as_i64);
        let is_connect = packet.ptype == types::CLIPBOARD_CONNECT;

        // Official KDE Connect sends `timestamp: 0` on `clipboard.connect` when
        // the peer's clipboard modification timestamp is unknown; never overwrite
        // the local clipboard from an un-timestamped or zero-timestamp connect sync.
        if is_connect && raw_timestamp.is_none_or(|ts| ts <= 0) {
            return Ok(PluginOutput::new());
        }

        // On live `kdeconnect.clipboard` updates, `timestamp: 0` means
        // "unknown timestamp" rather than 1970-01-01; treat it as absent so
        // live copies are never dropped.
        let timestamp = if is_connect {
            raw_timestamp
        } else {
            raw_timestamp.filter(|&ts| ts > 0)
        };

        if is_out_of_order(timestamp, self.last_timestamp_ms, now_ms(), is_connect) {
            return Ok(PluginOutput::new());
        }

        if is_connect {
            let local_state = ctx.desktop.clipboard_coordinator.snapshot();
            if local_state.updated_at_ms > 0
                && local_state.text.is_some()
                && timestamp.is_some_and(|ts| ts < local_state.updated_at_ms)
            {
                return Ok(PluginOutput::new());
            }
        }

        let Some(content) = packet.body.get("content").and_then(Value::as_str) else {
            return Ok(PluginOutput::new().with_event(PluginEvent::Log {
                level: LogLevel::Warn,
                message: "clipboard packet without content".to_string(),
            }));
        };
        if content.len() > MAX_CLIPBOARD_BYTES {
            return Ok(PluginOutput::new().with_event(PluginEvent::Log {
                level: LogLevel::Warn,
                message: "discarding oversized clipboard packet".to_string(),
            }));
        }
        if content.is_empty() {
            return Ok(PluginOutput::new());
        }

        let Some(clipboard) = ctx.desktop.clipboard.as_ref() else {
            return Err(PluginError::UnsupportedDesktop("clipboard"));
        };

        // Suppress echo loops when the peer reflects content we just sent or
        // already applied (including CRLF vs LF normalization), without
        // touching the OS clipboard sequence counter.
        if self
            .last_sent
            .as_deref()
            .is_some_and(|sent| crlf_eq(content, sent))
            || self
                .last_applied
                .as_deref()
                .is_some_and(|applied| crlf_eq(content, applied))
        {
            self.pending_inbound = None;
            self.connect_probe_pending = false;
            if let Some(value) = timestamp {
                self.last_timestamp_ms = self.last_timestamp_ms.max(value);
            }
            return Ok(PluginOutput::new());
        }

        match clipboard.write_text_snapshot(content).await {
            Ok(written_seq) => {
                Ok(self.finish_inbound_write(ctx, content.to_string(), timestamp, written_seq))
            }
            Err(error) => {
                // Keep the latest inbound text for bounded sub-second retry so
                // brief Win32/X11/Wayland lock contention never drops a copy.
                // Capture the current OS sequence so a newer local copy cancels
                // this stale inbound write before it can clobber user data.
                self.pending_inbound = Some(PendingInboundWrite {
                    text: content.to_string(),
                    timestamp,
                    attempts: 1,
                    base_seq: clipboard.sequence(),
                });
                Ok(PluginOutput::new().with_event(PluginEvent::Log {
                    level: LogLevel::Warn,
                    message: format!("clipboard write failed (will retry): {error}"),
                }))
            }
        }
    }
}

/// Builds clipboard plugin instances.
#[derive(Debug, Clone, Copy, Default)]
pub struct ClipboardFactory;

impl PluginFactory for ClipboardFactory {
    fn meta(&self) -> &'static PluginMeta {
        &roster::CLIPBOARD
    }

    fn create(&self) -> Box<dyn Plugin> {
        Box::new(ClipboardPlugin::new())
    }
}

/// Build a clipboard update packet.
///
/// # Errors
///
/// Fails only if the packet body cannot be constructed.
pub fn clipboard_packet(text: &str) -> Result<Packet, ProtoError> {
    let mut body = Map::with_capacity(1);
    body.insert("content".to_string(), Value::String(text.to_string()));
    Packet::from_map(types::CLIPBOARD, body)
}

/// Build a clipboard connect packet with a millisecond timestamp.
///
/// # Errors
///
/// Fails only if the packet body cannot be constructed.
pub fn clipboard_connect_packet(text: &str, timestamp_ms: i64) -> Result<Packet, ProtoError> {
    let mut body = Map::with_capacity(2);
    body.insert("content".to_string(), Value::String(text.to_string()));
    body.insert("timestamp".to_string(), Value::from(timestamp_ms));
    Packet::from_map(types::CLIPBOARD_CONNECT, body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use handfast_desktop::{Clipboard, Desktop, DesktopChangeWatch, DesktopError, MockDesktop};
    use handfast_proto::{DeviceId, DeviceName, DeviceType};
    use handfast_runtime::{Device, PluginConfig};
    use serde_json::json;

    fn device() -> Device {
        Device::new(
            DeviceId::generate(),
            DeviceName::new("Test"),
            DeviceType::Desktop,
        )
    }

    async fn write_clipboard(desktop: &Desktop, text: &str) {
        desktop
            .clipboard
            .as_ref()
            .expect("the mock clipboard")
            .write_text(text)
            .await
            .unwrap();
    }

    /// Flaky clipboard test double with controllable read/write failure budgets
    /// and a real monotonic sequence counter (simulating Win32 `OpenClipboard`
    /// contention right after `WM_CLIPBOARDUPDATE`).
    struct FlakyClipboard {
        text: Mutex<Option<String>>,
        seq: AtomicU64,
        fail_reads: AtomicUsize,
        fail_writes: AtomicUsize,
        write_calls: AtomicUsize,
    }

    impl FlakyClipboard {
        fn new(initial: Option<&str>) -> Arc<Self> {
            Arc::new(Self {
                text: Mutex::new(initial.map(str::to_string)),
                seq: AtomicU64::new(if initial.is_some() { 1 } else { 0 }),
                fail_reads: AtomicUsize::new(0),
                fail_writes: AtomicUsize::new(0),
                write_calls: AtomicUsize::new(0),
            })
        }

        fn set_local(&self, text: Option<&str>) -> u64 {
            *self.text.lock().unwrap() = text.map(str::to_string);
            self.seq.fetch_add(1, Ordering::AcqRel) + 1
        }

        fn fail_next_reads(&self, count: usize) {
            self.fail_reads.store(count, Ordering::Release);
        }

        fn fail_next_writes(&self, count: usize) {
            self.fail_writes.store(count, Ordering::Release);
        }

        fn current_text(&self) -> Option<String> {
            self.text.lock().unwrap().clone()
        }

        fn write_calls(&self) -> usize {
            self.write_calls.load(Ordering::Acquire)
        }
    }

    #[async_trait]
    impl Clipboard for FlakyClipboard {
        fn sequence(&self) -> Option<u64> {
            let seq = self.seq.load(Ordering::Acquire);
            (seq != 0).then_some(seq)
        }

        async fn read_text(&self) -> handfast_desktop::Result<Option<String>> {
            Ok(self.read_snapshot().await?.text)
        }

        async fn read_snapshot(&self) -> handfast_desktop::Result<ClipboardSnapshot> {
            let remaining = self.fail_reads.load(Ordering::Acquire);
            if remaining > 0 {
                self.fail_reads.store(remaining - 1, Ordering::Release);
                return Err(DesktopError::Backend(
                    "Win32 clipboard read: Access is denied".to_string(),
                ));
            }
            let text = self.text.lock().unwrap().clone();
            Ok(ClipboardSnapshot {
                text,
                sequence: self.sequence(),
            })
        }

        async fn write_text(&self, text: &str) -> handfast_desktop::Result<()> {
            let _ = self.write_text_snapshot(text).await?;
            Ok(())
        }

        async fn write_text_snapshot(&self, text: &str) -> handfast_desktop::Result<Option<u64>> {
            self.write_calls.fetch_add(1, Ordering::AcqRel);
            let remaining = self.fail_writes.load(Ordering::Acquire);
            if remaining > 0 {
                self.fail_writes.store(remaining - 1, Ordering::Release);
                return Err(DesktopError::Backend(
                    "Win32 clipboard write: Access is denied".to_string(),
                ));
            }
            *self.text.lock().unwrap() = Some(text.to_string());
            let seq = self.seq.fetch_add(1, Ordering::AcqRel) + 1;
            Ok(Some(seq))
        }
    }

    #[tokio::test]
    async fn inbound_clipboard_is_applied() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();
        let packet = clipboard_packet("copied").unwrap();
        let output = plugin.on_packet(&mut ctx, &packet).await.unwrap();
        assert_eq!(mock.clipboard().as_deref(), Some("copied"));
        assert_eq!(
            output.events,
            vec![PluginEvent::Clipboard {
                text: "copied".to_string(),
                timestamp: None,
            }]
        );
    }

    #[tokio::test]
    async fn older_connect_state_is_ignored() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();

        let newer = clipboard_connect_packet("new", 2_000).unwrap();
        plugin.on_packet(&mut ctx, &newer).await.unwrap();
        let older = clipboard_connect_packet("old", 1_000).unwrap();
        let output = plugin.on_packet(&mut ctx, &older).await.unwrap();

        assert_eq!(mock.clipboard().as_deref(), Some("new"));
        assert!(output.events.is_empty());
        assert_eq!(plugin.last_timestamp_ms(), 2_000);
    }

    #[tokio::test]
    async fn stale_clipboard_packet_is_ignored() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();

        let newer = clipboard_connect_packet("new", 2_000).unwrap();
        plugin.on_packet(&mut ctx, &newer).await.unwrap();
        let stale = Packet::from_body(
            types::CLIPBOARD,
            &json!({"content": "old", "timestamp": 1_000}),
        )
        .unwrap();
        let output = plugin.on_packet(&mut ctx, &stale).await.unwrap();

        assert_eq!(mock.clipboard().as_deref(), Some("new"));
        assert!(output.events.is_empty());
        assert_eq!(plugin.last_timestamp_ms(), 2_000);
    }

    #[tokio::test]
    async fn live_clipboard_packet_with_zero_or_same_timestamp_is_applied() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();

        let connect = clipboard_connect_packet("first", 5_000).unwrap();
        plugin.on_packet(&mut ctx, &connect).await.unwrap();

        // Live `kdeconnect.clipboard` carrying `timestamp: 0` (unknown) must NOT be dropped.
        let zero_ts_live = Packet::from_body(
            types::CLIPBOARD,
            &json!({"content": "live-zero-ts", "timestamp": 0}),
        )
        .unwrap();
        let out = plugin.on_packet(&mut ctx, &zero_ts_live).await.unwrap();
        assert_eq!(out.events.len(), 1);
        assert_eq!(mock.clipboard().as_deref(), Some("live-zero-ts"));

        // Two distinct live copies in the same millisecond must both apply.
        let same_ms = Packet::from_body(
            types::CLIPBOARD,
            &json!({"content": "same-ms-second", "timestamp": 5_000}),
        )
        .unwrap();
        let out2 = plugin.on_packet(&mut ctx, &same_ms).await.unwrap();
        assert_eq!(out2.events.len(), 1);
        assert_eq!(mock.clipboard().as_deref(), Some("same-ms-second"));
    }

    #[tokio::test]
    async fn future_timestamp_is_ignored_and_does_not_poison_later_packets() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();

        let poisoned = clipboard_connect_packet("poison", i64::MAX).unwrap();
        let output = plugin.on_packet(&mut ctx, &poisoned).await.unwrap();
        assert!(output.events.is_empty());
        assert!(mock.clipboard().is_none());
        assert_eq!(plugin.last_timestamp_ms(), 0);

        let later = clipboard_connect_packet("later", 1_000).unwrap();
        plugin.on_packet(&mut ctx, &later).await.unwrap();
        assert_eq!(mock.clipboard().as_deref(), Some("later"));
        assert_eq!(plugin.last_timestamp_ms(), 1_000);
    }

    #[tokio::test]
    async fn missing_clock_rejects_future_timestamps() {
        assert!(is_out_of_order(Some(i64::MAX), 0, None, true));

        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();

        let poisoned = clipboard_connect_packet("poison", i64::MAX).unwrap();
        let output = plugin.on_packet(&mut ctx, &poisoned).await.unwrap();
        assert!(output.events.is_empty());
        assert!(mock.clipboard().is_none());
        assert_eq!(plugin.last_timestamp_ms(), 0);

        let later = clipboard_connect_packet("later", 1_000).unwrap();
        plugin.on_packet(&mut ctx, &later).await.unwrap();
        assert_eq!(mock.clipboard().as_deref(), Some("later"));
        assert_eq!(plugin.last_timestamp_ms(), 1_000);
    }

    #[tokio::test]
    async fn missing_content_is_logged() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let packet = Packet::empty(types::CLIPBOARD).unwrap();
        let output = ClipboardPlugin::new()
            .on_packet(&mut ctx, &packet)
            .await
            .unwrap();
        assert!(mock.clipboard().is_none());
        assert!(matches!(
            output.events.as_slice(),
            [PluginEvent::Log {
                level: LogLevel::Warn,
                ..
            }]
        ));
    }

    #[tokio::test]
    async fn missing_desktop_adapter_is_an_error() {
        let desktop = Desktop::default();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let packet = clipboard_packet("x").unwrap();
        assert!(ClipboardPlugin::new()
            .on_packet(&mut ctx, &packet)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn connect_publishes_the_local_clipboard_with_true_timestamp_or_zero_when_unknown() {
        // 1. Pre-existing startup text with unknown copy time -> timestamp 0.
        let mock = MockDesktop::new();
        mock.desktop()
            .clipboard
            .as_ref()
            .unwrap()
            .write_text("local")
            .await
            .unwrap();
        let desktop = mock.desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let output = ClipboardPlugin::new().on_connect(&mut ctx).await.unwrap();
        assert_eq!(output.packets.len(), 1);
        assert_eq!(output.packets[0].ptype, types::CLIPBOARD_CONNECT);
        assert_eq!(output.packets[0].body["content"], json!("local"));
        assert_eq!(output.packets[0].body["timestamp"], json!(0));

        // 2. Copy observed by the OS change watch carries its real copy timestamp!
        let watch = DesktopChangeWatch::new();
        let desktop = mock.desktop().with_change_watch(watch.clone());
        let seq = mock.set_clipboard(Some("copied-while-offline"));
        watch.record_clipboard_change(seq, 1_700_000_123_456);
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let output = ClipboardPlugin::new().on_connect(&mut ctx).await.unwrap();
        assert_eq!(output.packets.len(), 1);
        assert_eq!(
            output.packets[0].body["content"],
            json!("copied-while-offline")
        );
        assert_eq!(
            output.packets[0].body["timestamp"],
            json!(1_700_000_123_456_i64)
        );
    }

    #[tokio::test]
    async fn reconnect_does_not_echo_peers_own_text_back() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut session1 = ClipboardPlugin::new();
        session1
            .on_packet(&mut ctx, &clipboard_packet("from-phone").unwrap())
            .await
            .unwrap();
        assert_eq!(mock.clipboard().as_deref(), Some("from-phone"));

        // Peer disconnects and reconnects -> fresh ClipboardPlugin instance on
        // the same Desktop must NOT bounce "from-phone" back to the phone.
        let mut session2 = ClipboardPlugin::new();
        let connect_out = session2.on_connect(&mut ctx).await.unwrap();
        assert!(connect_out.packets.is_empty());
        let tick_out = session2.on_tick(&mut ctx).await.unwrap();
        assert!(tick_out.packets.is_empty());
    }

    #[tokio::test]
    async fn share_text_written_to_clipboard_is_not_echoed_back_to_sender() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut share = crate::SharePlugin::new();
        let mut clip = ClipboardPlugin::new();
        clip.on_connect(&mut ctx).await.unwrap();

        let share_pkt = handfast_proto::text_request("shared snippet").unwrap();
        share.on_packet(&mut ctx, &share_pkt).await.unwrap();
        assert_eq!(mock.clipboard().as_deref(), Some("shared snippet"));

        // Subsequent clipboard ticks must NOT echo the shared text back to the sender.
        assert!(clip
            .try_on_tick(&mut ctx)
            .unwrap()
            .unwrap()
            .packets
            .is_empty());
        assert!(clip.on_tick(&mut ctx).await.unwrap().packets.is_empty());
    }

    #[tokio::test]
    async fn transient_read_failure_does_not_advance_seq_and_retries_until_delivered() {
        let flaky = FlakyClipboard::new(Some("initial"));
        let desktop = Desktop::default().with_clipboard(Arc::clone(&flaky) as Arc<dyn Clipboard>);
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();
        let conn = plugin.on_connect(&mut ctx).await.unwrap();
        assert_eq!(conn.packets.len(), 1);

        // User copies new text on Windows, incrementing seq, while another app
        // momentarily holds OpenClipboard for 2 read attempts.
        flaky.set_local(Some("copied-under-contention"));
        flaky.fail_next_reads(2);

        // First tick: try_on_tick sees seq changed (WITHOUT mutating last_seq!),
        // falls back to async on_tick which fails transiently and schedules
        // a sub-second retry.
        assert!(plugin.try_on_tick(&mut ctx).is_none());
        let first = plugin.on_tick(&mut ctx).await.unwrap();
        assert!(first.packets.is_empty());
        assert!(
            plugin.next_tick_interval().unwrap() < Duration::from_secs(1),
            "transient read failure must schedule sub-second retry"
        );

        // Second tick: still locked -> still does NOT lose the copy!
        assert!(plugin.try_on_tick(&mut ctx).is_none());
        let second = plugin.on_tick(&mut ctx).await.unwrap();
        assert!(second.packets.is_empty());
        assert!(plugin.next_tick_interval().unwrap() < Duration::from_secs(1));

        // Third tick: lock released -> copy is read and published!
        assert!(plugin.try_on_tick(&mut ctx).is_none());
        let third = plugin.on_tick(&mut ctx).await.unwrap();
        assert_eq!(third.packets.len(), 1);
        assert_eq!(
            third.packets[0].body["content"],
            json!("copied-under-contention")
        );

        // Fourth tick: sequence matches confirmed seq -> zero-alloc no-op!
        let fourth = plugin.try_on_tick(&mut ctx).unwrap().unwrap();
        assert!(fourth.packets.is_empty());
    }

    #[tokio::test]
    async fn transient_inbound_write_failure_retries_and_latest_wins() {
        let flaky = FlakyClipboard::new(None);
        let desktop = Desktop::default().with_clipboard(Arc::clone(&flaky) as Arc<dyn Clipboard>);
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();

        // Fail the first 2 writes (initial packet + first retry).
        flaky.fail_next_writes(2);
        let out = plugin
            .on_packet(&mut ctx, &clipboard_packet("older-phone-copy").unwrap())
            .await
            .unwrap();
        assert!(flaky.current_text().is_none());
        assert!(matches!(
            out.events.as_slice(),
            [PluginEvent::Log {
                level: LogLevel::Warn,
                ..
            }]
        ));
        assert!(
            plugin.next_tick_interval().unwrap() < Duration::from_secs(1),
            "transient write failure must schedule sub-second retry"
        );

        // Newer inbound packet supersedes the pending older retry.
        flaky.fail_next_writes(1);
        let _ = plugin
            .on_packet(&mut ctx, &clipboard_packet("newer-phone-copy").unwrap())
            .await
            .unwrap();
        assert!(flaky.current_text().is_none());

        // Next tick retries and applies "newer-phone-copy" cleanly!
        assert!(plugin.try_on_tick(&mut ctx).is_none());
        let retry_out = plugin.on_tick(&mut ctx).await.unwrap();
        assert_eq!(flaky.current_text().as_deref(), Some("newer-phone-copy"));
        assert_eq!(
            retry_out.events,
            vec![PluginEvent::Clipboard {
                text: "newer-phone-copy".to_string(),
                timestamp: None,
            }]
        );

        // Must not echo back on subsequent ticks.
        let idle = plugin.try_on_tick(&mut ctx).unwrap().unwrap();
        assert!(idle.packets.is_empty());
    }

    #[tokio::test]
    async fn crlf_newline_normalization_from_peer_does_not_bounce_or_overwrite() {
        let flaky = FlakyClipboard::new(Some("line1\r\nline2"));
        let desktop = Desktop::default().with_clipboard(Arc::clone(&flaky) as Arc<dyn Clipboard>);
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();
        let _ = plugin.on_connect(&mut ctx).await.unwrap();

        let writes_before = flaky.write_calls();
        // Peer normalizes `\r\n` -> `\n` and reflects it back.
        let reflected = clipboard_packet("line1\nline2").unwrap();
        let out = plugin.on_packet(&mut ctx, &reflected).await.unwrap();
        assert!(out.events.is_empty());
        assert_eq!(
            flaky.write_calls(),
            writes_before,
            "reflected LF echo must not rewrite Windows clipboard"
        );
    }

    #[tokio::test]
    async fn heavily_escaped_payload_exceeding_wire_limit_is_skipped_safely() {
        let mock = MockDesktop::new();
        // 200 KiB of NUL-free control char `\x01` expands 6x to 1.2 MiB in JSON (> 1 MiB link limit).
        let evil = "\x01".repeat(200 * 1024);
        assert!(evil.len() <= MAX_CLIPBOARD_BYTES);
        assert!(!fits_wire_limit(&evil));
        mock.set_clipboard(Some(&evil));

        let desktop = mock.desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();
        assert!(plugin
            .on_connect(&mut ctx)
            .await
            .unwrap()
            .packets
            .is_empty());
        assert!(plugin.on_tick(&mut ctx).await.unwrap().packets.is_empty());
    }

    #[tokio::test]
    async fn a_local_change_is_published_once() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();

        let quiet = plugin.on_tick(&mut ctx).await.unwrap();
        assert!(quiet.packets.is_empty(), "an empty clipboard is not sent");

        mock.desktop()
            .clipboard
            .as_ref()
            .unwrap()
            .write_text("local")
            .await
            .unwrap();
        let sent = plugin.on_tick(&mut ctx).await.unwrap();
        assert_eq!(sent.packets.len(), 1);
        assert_eq!(sent.packets[0].ptype, types::CLIPBOARD);
        assert_eq!(sent.packets[0].body["content"], json!("local"));

        let repeat = plugin.on_tick(&mut ctx).await.unwrap();
        assert!(
            repeat.packets.is_empty(),
            "an unchanged clipboard is not resent"
        );
    }

    #[tokio::test]
    async fn inbound_text_is_not_echoed_back() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();
        plugin
            .on_packet(&mut ctx, &clipboard_packet("from peer").unwrap())
            .await
            .unwrap();

        let output = plugin.on_tick(&mut ctx).await.unwrap();
        assert!(output.packets.is_empty(), "the applied text is not echoed");
    }

    #[tokio::test]
    async fn local_change_before_first_tick_after_inbound_is_sent() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();
        plugin
            .on_packet(&mut ctx, &clipboard_packet("remote").unwrap())
            .await
            .unwrap();
        write_clipboard(&desktop, "new local text").await;
        let output = plugin.on_tick(&mut ctx).await.unwrap();
        assert_eq!(output.packets.len(), 1);
        assert_eq!(output.packets[0].body["content"], json!("new local text"));
        assert!(plugin.on_tick(&mut ctx).await.unwrap().packets.is_empty());
    }

    #[tokio::test]
    async fn returning_to_previous_text_after_empty_selection_is_sent() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        write_clipboard(&desktop, "original").await;
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();
        plugin.on_connect(&mut ctx).await.unwrap();
        write_clipboard(&desktop, "").await;
        assert!(plugin.on_tick(&mut ctx).await.unwrap().packets.is_empty());
        write_clipboard(&desktop, "original").await;
        let output = plugin.on_tick(&mut ctx).await.unwrap();
        assert_eq!(output.packets.len(), 1);
        assert_eq!(output.packets[0].body["content"], json!("original"));
    }

    #[test]
    fn helpers_build_expected_packets() {
        let packet = clipboard_packet("x").unwrap();
        assert_eq!(packet.ptype, types::CLIPBOARD);
        let packet = clipboard_connect_packet("y", 42).unwrap();
        assert_eq!(packet.ptype, types::CLIPBOARD_CONNECT);
        assert_eq!(packet.body["timestamp"], json!(42));
    }

    #[tokio::test]
    async fn zero_timestamp_connect_autosync_false_echo_and_aba_recopy_are_hardened() {
        let mock = MockDesktop::new();
        let desktop = mock.desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();

        // 1. Official KDE Connect `clipboard.connect` with timestamp 0 or missing timestamp is ignored.
        let zero_ts = clipboard_connect_packet("stale-unknown", 0).unwrap();
        assert!(plugin
            .on_packet(&mut ctx, &zero_ts)
            .await
            .unwrap()
            .events
            .is_empty());
        assert!(mock.clipboard().is_none());

        let no_ts =
            Packet::from_body(types::CLIPBOARD_CONNECT, &json!({"content": "no-ts"})).unwrap();
        assert!(plugin
            .on_packet(&mut ctx, &no_ts)
            .await
            .unwrap()
            .events
            .is_empty());
        assert!(mock.clipboard().is_none());

        // 2. `isAutoSync: false` is ignored.
        let no_autosync = Packet::from_body(
            types::CLIPBOARD,
            &json!({"content": "manual-only", "isAutoSync": false}),
        )
        .unwrap();
        assert!(plugin
            .on_packet(&mut ctx, &no_autosync)
            .await
            .unwrap()
            .events
            .is_empty());
        assert!(mock.clipboard().is_none());

        // 3. Peer sends "alpha", then echoes "alpha" again -> second packet emits no duplicate event.
        let first = plugin
            .on_packet(&mut ctx, &clipboard_packet("alpha").unwrap())
            .await
            .unwrap();
        assert_eq!(first.events.len(), 1);
        let echo = plugin
            .on_packet(&mut ctx, &clipboard_packet("alpha").unwrap())
            .await
            .unwrap();
        assert!(echo.events.is_empty());

        // 4. Local user copies "beta", then re-copies "alpha" (A -> B -> A must publish second "alpha"!).
        write_clipboard(&desktop, "beta").await;
        let out_b = plugin.on_tick(&mut ctx).await.unwrap();
        assert_eq!(out_b.packets.len(), 1);
        assert_eq!(out_b.packets[0].body["content"], json!("beta"));

        write_clipboard(&desktop, "alpha").await;
        let out_a2 = plugin.on_tick(&mut ctx).await.unwrap();
        assert_eq!(out_a2.packets.len(), 1);
        assert_eq!(out_a2.packets[0].body["content"], json!("alpha"));

        // 5. Adaptive tick interval backs off from 1s -> 2s -> 5s across idle ticks.
        assert_eq!(plugin.next_tick_interval(), Some(Duration::from_secs(1)));
        for _ in 0..6 {
            let _ = plugin.on_tick(&mut ctx).await.unwrap();
        }
        assert_eq!(plugin.next_tick_interval(), Some(Duration::from_secs(5)));
    }

    #[tokio::test]
    async fn concurrent_local_copy_cancels_stale_pending_inbound_retry_and_publishes() {
        let flaky = FlakyClipboard::new(Some("initial"));
        let desktop = Desktop::default().with_clipboard(Arc::clone(&flaky) as Arc<dyn Clipboard>);
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();
        let _ = plugin.on_connect(&mut ctx).await.unwrap();

        // Inbound packet write fails transiently and queues a pending retry.
        flaky.fail_next_writes(1);
        let _ = plugin
            .on_packet(&mut ctx, &clipboard_packet("stale-phone-text").unwrap())
            .await
            .unwrap();
        assert!(plugin.pending_inbound.is_some());

        // Before the retry fires, the local user copies new text on PC!
        flaky.set_local(Some("newer-local-text"));

        // Retry tick must detect the sequence advance, drop the stale inbound
        // write instead of clobbering the user's clipboard, and publish the
        // newer local copy immediately.
        let out = plugin.on_tick(&mut ctx).await.unwrap();
        assert_eq!(flaky.current_text().as_deref(), Some("newer-local-text"));
        assert!(plugin.pending_inbound.is_none());
        assert_eq!(out.packets.len(), 1);
        assert_eq!(out.packets[0].ptype, types::CLIPBOARD);
        assert_eq!(out.packets[0].body["content"], json!("newer-local-text"));
    }

    #[tokio::test]
    async fn connect_read_failure_retries_as_connect_packet_with_zero_timestamp() {
        let flaky = FlakyClipboard::new(Some("preexisting-startup"));
        flaky.fail_next_reads(1);
        let desktop = Desktop::default().with_clipboard(Arc::clone(&flaky) as Arc<dyn Clipboard>);
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();

        // Initial connect read fails transiently.
        let conn = plugin.on_connect(&mut ctx).await.unwrap();
        assert!(conn.packets.is_empty());
        assert!(plugin.connect_probe_pending);
        assert!(plugin.next_tick_interval().unwrap() < Duration::from_secs(1));

        // Retry tick succeeds: must emit `kdeconnect.clipboard.connect` with
        // `timestamp: 0` (NOT a live `kdeconnect.clipboard` packet that would
        // clobber a newer phone clipboard!).
        let retry = plugin.on_tick(&mut ctx).await.unwrap();
        assert!(!plugin.connect_probe_pending);
        assert_eq!(retry.packets.len(), 1);
        assert_eq!(retry.packets[0].ptype, types::CLIPBOARD_CONNECT);
        assert_eq!(
            retry.packets[0].body["content"],
            json!("preexisting-startup")
        );
        assert_eq!(retry.packets[0].body["timestamp"], json!(0));
    }

    #[tokio::test]
    async fn explicit_local_recopy_of_same_text_publishes_when_sequence_advances() {
        let flaky = FlakyClipboard::new(Some("same-text"));
        let desktop = Desktop::default().with_clipboard(Arc::clone(&flaky) as Arc<dyn Clipboard>);
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();

        // Initial connect sends startup text with timestamp 0 (which peers ignore).
        let conn = plugin.on_connect(&mut ctx).await.unwrap();
        assert_eq!(conn.packets[0].ptype, types::CLIPBOARD_CONNECT);
        assert_eq!(conn.packets[0].body["timestamp"], json!(0));

        // User explicitly presses Ctrl+C on the exact same text -> OS sequence advances.
        flaky.set_local(Some("same-text"));
        let out = plugin.on_tick(&mut ctx).await.unwrap();
        assert_eq!(out.packets.len(), 1);
        assert_eq!(out.packets[0].ptype, types::CLIPBOARD);
        assert_eq!(out.packets[0].body["content"], json!("same-text"));

        // Without another sequence advance, subsequent polls stay quiet.
        let idle = plugin.on_tick(&mut ctx).await.unwrap();
        assert!(idle.packets.is_empty());
    }

    #[tokio::test]
    async fn persistent_read_failure_exhausts_fast_retries_without_restorming() {
        let flaky = FlakyClipboard::new(Some("stuck"));
        let desktop = Desktop::default().with_clipboard(Arc::clone(&flaky) as Arc<dyn Clipboard>);
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();

        // Exhaust every fast retry on the same sequence.
        flaky.fail_next_reads(READ_RETRY_DELAYS_MS.len() + 5);
        for _ in 0..READ_RETRY_DELAYS_MS.len() {
            let _ = plugin.on_tick(&mut ctx).await.unwrap();
            assert!(plugin.next_tick_interval().unwrap() < Duration::from_secs(1));
        }
        // Final failure exhausts fast retries and returns to slow cadence (>= 1s).
        let exhausted = plugin.on_tick(&mut ctx).await.unwrap();
        assert!(matches!(
            exhausted.events.as_slice(),
            [PluginEvent::Log {
                level: LogLevel::Warn,
                ..
            }]
        ));
        assert!(plugin.next_tick_interval().unwrap() >= Duration::from_secs(1));

        // Another failure on the same sequence stays on slow cadence with no log spam.
        let next_fail = plugin.on_tick(&mut ctx).await.unwrap();
        assert!(next_fail.events.is_empty());
        assert!(plugin.next_tick_interval().unwrap() >= Duration::from_secs(1));

        // A brand-new local copy advances the sequence and gets fresh fast retries.
        flaky.set_local(Some("fresh-copy"));
        flaky.fail_next_reads(1);
        let fresh_fail = plugin.on_tick(&mut ctx).await.unwrap();
        assert_eq!(fresh_fail.events.len(), 1);
        assert!(plugin.next_tick_interval().unwrap() < Duration::from_secs(1));

        // Next tick succeeds and publishes the fresh copy.
        let ok = plugin.on_tick(&mut ctx).await.unwrap();
        assert_eq!(ok.packets.len(), 1);
        assert_eq!(ok.packets[0].body["content"], json!("fresh-copy"));
    }

    #[tokio::test]
    async fn post_write_os_sequence_bump_does_not_echo_inbound_text_back() {
        let flaky = FlakyClipboard::new(None);
        let desktop = Desktop::default().with_clipboard(Arc::clone(&flaky) as Arc<dyn Clipboard>);
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = ClipboardPlugin::new();

        // Phone sends clipboard text -> PC writes it at seq = 1.
        let out = plugin
            .on_packet(&mut ctx, &clipboard_packet("from-android").unwrap())
            .await
            .unwrap();
        assert_eq!(out.events.len(), 1);

        // Simulate Windows 11 CloseClipboard / ClipboardSvc bumping sequence
        // from 1 -> 2 milliseconds later while keeping the exact same text.
        flaky.set_local(Some("from-android"));

        // Event-driven tick must adopt seq = 2 and emit ZERO echo packets.
        let tick_out = plugin.on_tick(&mut ctx).await.unwrap();
        assert!(
            tick_out.packets.is_empty(),
            "post-write OS sequence bump must not echo inbound text back to sender"
        );
    }
}
