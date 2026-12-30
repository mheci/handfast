//! Cohesive in-memory daemon state owning peer sessions, pending pairings,
//! connected summaries, active transfers, and the revision-gated GUI snapshot
//! cache.
//!
//! Every mutator automatically advances `state_revision` and invalidates
//! affected caches so callers cannot drift UI revisions from runtime state.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use handfast_net::{LinkHandle, PairingSession, PendingLink};
use handfast_proto::{DeviceId, Packet};
use handfast_runtime::{PluginConfig, PluginEvent, PluginSlotStatus};
use handfast_store::StoreError;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::control::{
    ControlResponse, DaemonStatus, DeviceSummary, IdentitySummary, PairedDevice, PairingSummary,
    RunCommandEntry, TransferSummary, MAX_STATUS_DEVICES,
};
use crate::pairing::PairingDecision;
use crate::peer_registry::PeerRegistry;
#[cfg(test)]
use crate::peer_registry::PendingPrompt;
use crate::session::DeviceSession;

/// Cached projections of `PluginConfig` used when assembling [`crate::control::GuiSnapshot`].
pub(crate) struct CachedPluginConfigFields {
    pub(crate) run_commands: Vec<RunCommandEntry>,
    pub(crate) send_notifications_apps: Vec<String>,
    pub(crate) contacts_directory: Option<PathBuf>,
    pub(crate) mmtelephony_enabled: bool,
}

impl CachedPluginConfigFields {
    pub(crate) fn from_config(config: &PluginConfig) -> Self {
        Self {
            run_commands: config
                .run_commands()
                .into_iter()
                .map(|spec| RunCommandEntry {
                    key: spec.key,
                    name: spec.name,
                    command: spec.command,
                })
                .collect(),
            send_notifications_apps: config.send_notifications_apps(),
            contacts_directory: config.contacts_directory(),
            mmtelephony_enabled: config.mmtelephony_enabled(),
        }
    }
}

/// Unified daemon runtime state + revision-gated snapshot cache.
pub(crate) struct DaemonState {
    peers: PeerRegistry,
    connected: HashMap<DeviceId, DeviceSummary>,
    transfers: HashMap<(DeviceId, u64), TransferSummary>,
    state_revision: u64,
    roster_revision: u64,
    last_session_rev_sum: u64,
    store_snapshot: Option<handfast_store::GuiStateSnapshot>,
    roster_plugins: Option<Vec<PluginSlotStatus>>,
    plugin_config_fields: Option<CachedPluginConfigFields>,
}

fn next_initial_roster_revision() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed).max(1)
}

impl Default for DaemonState {
    fn default() -> Self {
        Self {
            peers: PeerRegistry::default(),
            connected: HashMap::new(),
            transfers: HashMap::new(),
            state_revision: 1,
            roster_revision: next_initial_roster_revision(),
            last_session_rev_sum: 0,
            store_snapshot: None,
            roster_plugins: None,
            plugin_config_fields: None,
        }
    }
}

impl DaemonState {
    fn bump(&mut self) {
        self.state_revision = self.state_revision.wrapping_add(1).max(1);
    }

    /// Invalidate the cached store snapshot after an out-of-band `redb` write
    /// (for example, plugin enablement overrides) and advance the revision.
    pub(crate) fn invalidate_store(&mut self) {
        self.store_snapshot = None;
        self.bump();
    }

    /// Invalidate store, host roster, and plugin config caches after saving
    /// daemon configuration and advance the revision.
    pub(crate) fn invalidate_config(&mut self) {
        self.store_snapshot = None;
        self.roster_plugins = None;
        self.plugin_config_fields = None;
        self.roster_revision = self.roster_revision.wrapping_add(1).max(1);
        self.bump();
    }

    /// Monotonic generation counter for static host `roster_plugins` metadata.
    pub(crate) fn roster_revision(&self) -> u64 {
        self.roster_revision
    }

    /// Compute the current monotonic GUI snapshot revision, folding in live
    /// per-session telemetry revisions.
    pub(crate) fn effective_revision(&mut self) -> u64 {
        let session_rev_sum = self.peers.session_telemetry_revision_sum();
        if session_rev_sum != self.last_session_rev_sum {
            self.last_session_rev_sum = session_rev_sum;
            self.bump();
        }
        self.state_revision
    }

    pub(crate) fn has_connected(&self) -> bool {
        !self.connected.is_empty()
    }

    pub(crate) fn record_connected(&mut self, summary: DeviceSummary) {
        self.connected.insert(summary.device_id.clone(), summary);
        self.invalidate_store();
    }

    pub(crate) fn install_paired(
        &mut self,
        device_id: DeviceId,
        session: DeviceSession,
        link: LinkHandle,
        queued: VecDeque<Packet>,
    ) {
        self.peers.install_paired(device_id, session, link, queued);
        self.invalidate_store();
    }

    pub(crate) fn install_pending(&mut self, pending: PendingLink) {
        self.peers.install_pending(pending);
        self.invalidate_store();
    }

    /// Remove a disconnected device, clearing its active transfers and peer slot.
    pub(crate) fn record_disconnected(&mut self, device_id: &DeviceId, reason: &str) {
        self.connected.remove(device_id);
        // A mid-transfer disconnect aborts the session without a ShareFailed,
        // so the row would otherwise stay forever.
        self.transfers.retain(|(id, _), _| id != device_id);
        self.peers.remove_peer(device_id, reason);
        self.bump();
    }

    pub(crate) fn record_unpaired(&mut self, device_id: &DeviceId) {
        self.peers.remove_peer(device_id, "unpaired");
        self.invalidate_store();
    }

    pub(crate) fn stop_session(&mut self, device_id: &DeviceId, reason: &str) {
        self.peers.stop_session(device_id, reason);
    }

    pub(crate) fn pending(&self, device_id: &DeviceId) -> Option<&PendingLink> {
        self.peers.pending(device_id)
    }

    pub(crate) fn take_pending(&mut self, device_id: &DeviceId) -> Option<PendingLink> {
        self.peers.take_pending(device_id)
    }

    pub(crate) fn reset_unpaired(&mut self, device_id: DeviceId) {
        self.peers.reset_unpaired(device_id);
        self.bump();
    }

    pub(crate) fn session(&self, device_id: &DeviceId) -> Option<&DeviceSession> {
        self.peers.session(device_id)
    }

    pub(crate) fn has_session(&self, device_id: &DeviceId) -> bool {
        self.peers.has_session(device_id)
    }

    pub(crate) fn has_sessions(&self) -> bool {
        self.peers.has_sessions()
    }

    pub(crate) fn sorted_session_ids(&self) -> Vec<DeviceId> {
        self.peers.sorted_session_ids()
    }

    pub(crate) fn active_link(&self, device_id: &DeviceId) -> Option<LinkHandle> {
        self.peers.active_link(device_id)
    }

    pub(crate) fn pairing_mut(
        &mut self,
        device_id: &DeviceId,
        default_paired: bool,
    ) -> &mut PairingSession {
        self.peers.pairing_mut(device_id, default_paired)
    }

    pub(crate) fn reject_pairing_if_present(&mut self, device_id: &DeviceId) {
        self.peers.reject_pairing_if_present(device_id);
        self.bump();
    }

    pub(crate) fn queue_pending(&mut self, device_id: &DeviceId, packet: Packet) -> bool {
        self.peers.queue_pending(device_id, packet)
    }

    pub(crate) fn deliver_or_queue(&mut self, device_id: &DeviceId, packet: Packet) -> bool {
        self.peers.deliver_or_queue(device_id, packet)
    }

    pub(crate) fn has_prompt(&self, device_id: &DeviceId) -> bool {
        self.peers.has_prompt(device_id)
    }

    pub(crate) fn open_prompt(
        &mut self,
        device_id: DeviceId,
        summary: PairingSummary,
    ) -> (
        u64,
        oneshot::Receiver<()>,
        oneshot::Receiver<PairingDecision>,
    ) {
        let out = self.peers.open_prompt(device_id, summary);
        self.bump();
        out
    }

    pub(crate) fn cancel_prompt(&mut self, device_id: &DeviceId) {
        if self.peers.cancel_prompt(device_id) {
            self.bump();
        }
    }

    pub(crate) fn take_prompt(&mut self, device_id: &DeviceId, token: u64) -> bool {
        let taken = self.peers.take_prompt(device_id, token);
        if taken {
            self.bump();
        }
        taken
    }

    pub(crate) fn decide_prompt(
        &mut self,
        device_id: &DeviceId,
        accept: bool,
        fingerprint: &str,
    ) -> ControlResponse {
        let response = self.peers.decide_prompt(device_id, accept, fingerprint);
        if matches!(response, ControlResponse::Decided) {
            self.bump();
        }
        response
    }

    pub(crate) fn record_transfer_started(
        &mut self,
        device_id: DeviceId,
        transfer_id: u64,
        filename: Option<String>,
        direction: &'static str,
        total: Option<u64>,
    ) {
        let entry = self
            .transfers
            .entry((device_id.clone(), transfer_id))
            .or_insert_with(|| TransferSummary {
                device_id,
                transfer_id,
                bytes: 0,
                total,
                filename: None,
                direction: None,
            });
        if filename.is_some() {
            entry.filename = filename;
        }
        entry.direction = Some(direction.to_string());
        if entry.total.is_none() {
            entry.total = total;
        }
        self.bump();
    }

    pub(crate) fn record_transfer_finished(&mut self, device_id: DeviceId, transfer_id: u64) {
        if self.transfers.remove(&(device_id, transfer_id)).is_some() {
            self.bump();
        }
    }

    pub(crate) fn record_transfer_events(&mut self, device_id: &DeviceId, events: &[PluginEvent]) {
        let mut changed = false;
        for event in events {
            match event {
                PluginEvent::ShareProgress {
                    transfer_id,
                    bytes,
                    total,
                } => {
                    let entry = self
                        .transfers
                        .entry((device_id.clone(), *transfer_id))
                        .or_insert_with(|| TransferSummary {
                            device_id: device_id.clone(),
                            transfer_id: *transfer_id,
                            bytes: *bytes,
                            total: *total,
                            filename: None,
                            direction: None,
                        });
                    entry.bytes = *bytes;
                    if total.is_some() {
                        entry.total = *total;
                    }
                    changed = true;
                }
                PluginEvent::ShareCompleted { transfer_id, .. }
                | PluginEvent::ShareFailed { transfer_id, .. } => {
                    changed |= self
                        .transfers
                        .remove(&(device_id.clone(), *transfer_id))
                        .is_some();
                }
                _ => {}
            }
        }
        if changed {
            self.bump();
        }
    }

    pub(crate) fn cached_store_snapshot(&self) -> Option<&handfast_store::GuiStateSnapshot> {
        self.store_snapshot.as_ref()
    }

    pub(crate) fn set_store_snapshot(&mut self, snapshot: handfast_store::GuiStateSnapshot) {
        self.store_snapshot = Some(snapshot);
    }

    pub(crate) fn roster_plugins_or_init(
        &mut self,
        init: impl FnOnce() -> Vec<PluginSlotStatus>,
    ) -> &[PluginSlotStatus] {
        self.roster_plugins.get_or_insert_with(init).as_slice()
    }

    pub(crate) fn plugin_config_fields_or_init(
        &mut self,
        config: &PluginConfig,
    ) -> &CachedPluginConfigFields {
        self.plugin_config_fields
            .get_or_insert_with(|| CachedPluginConfigFields::from_config(config))
    }

    pub(crate) fn build_status_from_records(
        &self,
        identity: &IdentitySummary,
        incoming_dir: &Path,
        started_at: Instant,
        records: &[handfast_store::DeviceRecord],
    ) -> Result<DaemonStatus, StoreError> {
        let mut paired = Vec::with_capacity(records.len());
        for record in records {
            let device_id =
                DeviceId::new(&record.id).map_err(|error| StoreError::Data(error.to_string()))?;
            paired.push(PairedDevice {
                connected: self.connected.contains_key(&device_id),
                device_id,
                device_name: record.name.clone(),
                device_type: record.device_type.clone(),
            });
        }
        paired.sort_by(|left, right| left.device_id.as_str().cmp(right.device_id.as_str()));

        let mut connected: Vec<DeviceSummary> = self.connected.values().cloned().collect();
        connected.sort_by(|left, right| left.device_id.as_str().cmp(right.device_id.as_str()));

        let mut pending_pairings = self.peers.pending_pairings();

        let mut transfers: Vec<TransferSummary> = self.transfers.values().cloned().collect();
        transfers.sort_by(|left, right| {
            left.device_id
                .as_str()
                .cmp(right.device_id.as_str())
                .then(left.transfer_id.cmp(&right.transfer_id))
        });

        let truncated = connected.len() > MAX_STATUS_DEVICES
            || paired.len() > MAX_STATUS_DEVICES
            || pending_pairings.len() > MAX_STATUS_DEVICES;
        connected.truncate(MAX_STATUS_DEVICES);
        paired.truncate(MAX_STATUS_DEVICES);
        pending_pairings.truncate(MAX_STATUS_DEVICES);

        Ok(DaemonStatus {
            version: env!("CARGO_PKG_VERSION").to_string(),
            pid: std::process::id(),
            uptime_secs: started_at.elapsed().as_secs(),
            identity: identity.clone(),
            incoming_dir: incoming_dir.to_path_buf(),
            connected,
            paired,
            pending_pairings,
            transfers,
            truncated,
        })
    }

    pub(crate) fn shutdown_all(self) -> Vec<JoinHandle<()>> {
        self.peers.shutdown_all()
    }

    #[cfg(test)]
    pub(crate) fn has_pending(&self, device_id: &DeviceId) -> bool {
        self.peers.has_pending(device_id)
    }

    #[cfg(test)]
    pub(crate) fn has_any_prompts(&self) -> bool {
        self.peers.has_any_prompts()
    }

    #[cfg(test)]
    pub(crate) fn prompt_summary(&self, device_id: &DeviceId) -> Option<&PairingSummary> {
        self.peers.prompt_summary(device_id)
    }

    #[cfg(test)]
    pub(crate) fn insert_prompt_for_test(&mut self, device_id: DeviceId, prompt: PendingPrompt) {
        self.peers.insert_prompt_for_test(device_id, prompt);
        self.bump();
    }

    #[cfg(test)]
    pub(crate) fn take_session_for_test(&mut self, device_id: &DeviceId) -> Option<DeviceSession> {
        let session = self.peers.take_session_for_test(device_id);
        if session.is_some() {
            self.bump();
        }
        session
    }

    #[cfg(test)]
    pub(crate) fn transfers_is_empty(&self) -> bool {
        self.transfers.is_empty()
    }
}

/// Bound per-device telemetry collections and preview strings so a serialized
/// [`crate::control::GuiSnapshot`] always stays comfortably within
/// [`crate::control::MAX_FRAME`].
pub(crate) fn compact_telemetry(
    mut telemetry: handfast_runtime::DeviceTelemetry,
) -> handfast_runtime::DeviceTelemetry {
    const MAX_NOTIFICATIONS: usize = 64;
    const MAX_NOTIF_TITLE_CHARS: usize = 160;
    const MAX_NOTIF_TEXT_CHARS: usize = 512;
    const MAX_SMS_CONVERSATIONS: usize = 64;
    const MAX_SMS_SNIPPET_CHARS: usize = 240;
    const MAX_SMS_MESSAGES: usize = 128;
    const MAX_SMS_BODY_CHARS: usize = 1024;
    const MAX_CONTACTS: usize = 256;
    const MAX_COMMANDS: usize = 64;
    const MAX_PLAYERS: usize = 16;
    const MAX_SINKS: usize = 32;

    if telemetry.notifications.len() > MAX_NOTIFICATIONS {
        let drop_count = telemetry.notifications.len() - MAX_NOTIFICATIONS;
        telemetry.notifications.drain(..drop_count);
    }
    for notif in &mut telemetry.notifications {
        truncate_in_place(&mut notif.title, MAX_NOTIF_TITLE_CHARS);
        truncate_in_place(&mut notif.text, MAX_NOTIF_TEXT_CHARS);
    }

    telemetry.sms.conversations.truncate(MAX_SMS_CONVERSATIONS);
    for conv in &mut telemetry.sms.conversations {
        if let Some(ref mut snippet) = conv.snippet {
            truncate_in_place(snippet, MAX_SMS_SNIPPET_CHARS);
        }
    }
    if telemetry.sms.messages.len() > MAX_SMS_MESSAGES {
        let drop_count = telemetry.sms.messages.len() - MAX_SMS_MESSAGES;
        telemetry.sms.messages.drain(..drop_count);
    }
    for msg in &mut telemetry.sms.messages {
        truncate_in_place(&mut msg.body, MAX_SMS_BODY_CHARS);
    }

    telemetry.contacts.contacts.truncate(MAX_CONTACTS);
    telemetry.commands.truncate(MAX_COMMANDS);
    telemetry.players.truncate(MAX_PLAYERS);
    telemetry.sinks.truncate(MAX_SINKS);
    telemetry
}

fn truncate_in_place(text: &mut String, max_chars: usize) {
    if let Some((byte_idx, _)) = text.char_indices().nth(max_chars) {
        text.truncate(byte_idx);
        text.push('…');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(hex: char) -> DeviceId {
        DeviceId::new(hex.to_string().repeat(32)).expect("valid device id")
    }

    #[test]
    fn mutators_automatically_advance_revision_and_clear_disconnected_transfers() {
        let mut state = DaemonState::default();
        let initial = state.effective_revision();
        assert_eq!(initial, 1);

        let a = device('a');
        let b = device('b');
        state.record_connected(DeviceSummary {
            device_id: a.clone(),
            device_name: "Phone A".to_string(),
            device_type: "phone".to_string(),
            connected: true,
        });
        let r1 = state.effective_revision();
        assert!(r1 > initial, "record_connected must bump revision");
        assert!(state.has_connected());

        state.record_transfer_started(
            a.clone(),
            1,
            Some("a.bin".to_string()),
            "inbound",
            Some(100),
        );
        state.record_transfer_started(
            b.clone(),
            2,
            Some("b.bin".to_string()),
            "outbound",
            Some(200),
        );
        let r2 = state.effective_revision();
        assert!(r2 > r1, "transfer start must bump revision");

        state.record_transfer_events(
            &a,
            &[PluginEvent::ShareProgress {
                transfer_id: 1,
                bytes: 50,
                total: Some(100),
            }],
        );
        let r3 = state.effective_revision();
        assert!(r3 > r2, "transfer progress must bump revision");

        // Disconnecting A drops A's transfer while keeping B's transfer intact.
        state.record_disconnected(&a, "closed");
        let r4 = state.effective_revision();
        assert!(r4 > r3, "disconnect must bump revision");
        assert!(!state.has_connected());
        assert!(!state.transfers_is_empty(), "device B transfer remains");

        state.record_transfer_finished(b, 2);
        let r5 = state.effective_revision();
        assert!(r5 > r4, "transfer finish must bump revision");
        assert!(state.transfers_is_empty());

        // Cancelling a non-existent prompt is a no-op and does not bump.
        state.cancel_prompt(&a);
        assert_eq!(state.effective_revision(), r5);
    }
}
