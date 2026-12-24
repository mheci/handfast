//! Revision-gated in-memory cache and telemetry compaction for daemon GUI
//! snapshots.

use std::path::PathBuf;

use handfast_runtime::PluginConfig;

use crate::control::RunCommandEntry;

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

/// Monotonic revision + lazily populated in-memory cache for `GuiSnapshot` and
/// `GuiSnapshotIfChanged`, eliminating steady-state `redb` read transactions,
/// roster rebuilding, and 30 KB JSON serialization when idle.
pub(crate) struct DaemonGuiCache {
    pub(crate) state_revision: u64,
    pub(crate) last_session_rev_sum: u64,
    pub(crate) store_snapshot: Option<handfast_store::GuiStateSnapshot>,
    pub(crate) roster_plugins: Option<Vec<handfast_runtime::PluginSlotStatus>>,
    pub(crate) plugin_config_fields: Option<CachedPluginConfigFields>,
}

impl Default for DaemonGuiCache {
    fn default() -> Self {
        Self {
            state_revision: 1,
            last_session_rev_sum: 0,
            store_snapshot: None,
            roster_plugins: None,
            plugin_config_fields: None,
        }
    }
}

impl DaemonGuiCache {
    pub(crate) fn bump(&mut self) {
        self.state_revision = self.state_revision.wrapping_add(1).max(1);
    }

    pub(crate) fn invalidate_store(&mut self) {
        self.store_snapshot = None;
        self.bump();
    }

    pub(crate) fn invalidate_config(&mut self) {
        self.store_snapshot = None;
        self.roster_plugins = None;
        self.plugin_config_fields = None;
        self.bump();
    }

    pub(crate) fn effective_revision(&mut self, session_rev_sum: u64) -> u64 {
        if session_rev_sum != self.last_session_rev_sum {
            self.last_session_rev_sum = session_rev_sum;
            self.bump();
        }
        self.state_revision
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
