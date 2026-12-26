//! MPRIS remote plugin: control the phone's media player from the desktop.
//!
//! The peer phone advertises its players with `kdeconnect.mpris` and answers
//! requests sent as `kdeconnect.mpris.request`. This plugin caches that state so
//! a desktop front end can show what the phone is playing, then sends transport
//! and volume requests back. It never touches a local media adapter: the phone
//! owns the players, and the desktop only needs to remember what it was told.

use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use async_trait::async_trait;
use handfast_proto::{types, Packet};
use handfast_runtime::{
    DeviceTelemetry, LogLevel, Plugin, PluginAction, PluginContext, PluginError, PluginEvent,
    PluginFactory, PluginMeta, PluginOutput, RemotePlayerTelemetry,
};
use serde_json::{Map, Value};

use crate::helpers;
use crate::roster;

/// Longest accepted player name, in bytes.
///
/// MPRIS identities are short service suffixes. The cap keeps a hostile packet
/// from filling the cache with one oversized key.
const MAX_PLAYER_BYTES: usize = 256;
const MAX_PLAYERS: usize = 32;
const MAX_METADATA_BYTES: usize = 1024;
const LOOP_STATUSES: &[&str] = &["None", "Track", "Playlist"];

/// Transport actions the phone accepts, in wire spelling.
const ACTIONS: &[&str] = &[
    "Play",
    "Pause",
    "PlayPause",
    "Stop",
    "Next",
    "Previous",
    "FastForward",
    "Rewind",
];

/// Largest accepted seek offset, in milliseconds.
///
/// A seek is a relative jump. The bound keeps a hostile packet from asking the
/// phone to move a media position by an absurd amount.
const MAX_SEEK_MS: i64 = 24 * 60 * 60 * 1000;

/// What one `kdeconnect.mpris` packet told us about one player.
#[derive(Debug, Clone, PartialEq)]
struct RemotePlayer {
    /// Whether the phone reports the player as playing.
    playing: bool,
    /// Track title, when the phone sent one.
    title: Option<String>,
    /// Track artist, when the phone sent one.
    artist: Option<String>,
    /// Track album, when the phone sent one.
    album: Option<String>,
    /// Playback position, in milliseconds.
    position_ms: i64,
    /// Track length, in milliseconds.
    length_ms: i64,
    /// Player volume, 0-100.
    volume: Option<u8>,
    /// Transport capability flags (defaulting to `true` when omitted by peer).
    can_play: bool,
    can_pause: bool,
    can_go_next: bool,
    can_go_previous: bool,
    can_seek: bool,
    loop_status: Option<String>,
    shuffle: Option<bool>,
}

impl Default for RemotePlayer {
    fn default() -> Self {
        Self {
            playing: false,
            title: None,
            artist: None,
            album: None,
            position_ms: 0,
            length_ms: 0,
            volume: None,
            can_play: true,
            can_pause: true,
            can_go_next: true,
            can_go_previous: true,
            can_seek: true,
            loop_status: None,
            shuffle: None,
        }
    }
}

fn clean_metadata(raw: &str) -> String {
    let bounded = if raw.len() <= MAX_METADATA_BYTES {
        raw
    } else {
        let mut end = MAX_METADATA_BYTES;
        while end > 0 && !raw.is_char_boundary(end) {
            end -= 1;
        }
        &raw[..end]
    };
    bounded
        .chars()
        .filter(|ch| !ch.is_control() || *ch == '\t')
        .collect()
}

impl RemotePlayer {
    /// Merge the fields a peer sent into this player.
    ///
    /// A packet is partial by design: the phone answers a `requestNowPlaying`
    /// with a subset of the fields, so absent keys keep the cached value.
    /// `albumArtUrl` and `transferringAlbumArt` are intentionally not fetched
    /// so untrusted remote URLs are never dialed automatically.
    fn merge(&mut self, body: &Map<String, Value>) {
        if let Some(playing) = body.get("isPlaying").and_then(Value::as_bool) {
            self.playing = playing;
        }
        if let Some(title) = body.get("title").and_then(Value::as_str) {
            self.title = Some(clean_metadata(title));
        }
        if let Some(artist) = body.get("artist").and_then(Value::as_str) {
            self.artist = Some(clean_metadata(artist));
        }
        if let Some(album) = body.get("album").and_then(Value::as_str) {
            self.album = Some(clean_metadata(album));
        }
        if let Some(length) = body.get("length").and_then(Value::as_i64) {
            self.length_ms = length.max(0);
        }
        if let Some(position) = body.get("pos").and_then(Value::as_i64) {
            let clamped = position.max(0);
            self.position_ms = if self.length_ms > 0 {
                clamped.min(self.length_ms)
            } else {
                clamped
            };
        }
        if let Some(volume) = body.get("volume").and_then(Value::as_i64) {
            self.volume = Some(volume.clamp(0, 100) as u8);
        }
        if let Some(loop_status) = body.get("loopStatus").and_then(Value::as_str) {
            if LOOP_STATUSES.contains(&loop_status) {
                self.loop_status = Some(loop_status.to_string());
            }
        }
        if let Some(shuffle) = body.get("shuffle").and_then(Value::as_bool) {
            self.shuffle = Some(shuffle);
        }
        if let Some(can_play) = body.get("canPlay").and_then(Value::as_bool) {
            self.can_play = can_play;
        }
        if let Some(can_pause) = body.get("canPause").and_then(Value::as_bool) {
            self.can_pause = can_pause;
        }
        if let Some(can_next) = body.get("canGoNext").and_then(Value::as_bool) {
            self.can_go_next = can_next;
        }
        if let Some(can_prev) = body.get("canGoPrevious").and_then(Value::as_bool) {
            self.can_go_previous = can_prev;
        }
        if let Some(can_seek) = body.get("canSeek").and_then(Value::as_bool) {
            self.can_seek = can_seek;
        }
    }
}

/// A request the desktop asked this plugin to send.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Outgoing {
    /// Ask for the player list.
    PlayerList,
    /// Ask one player for its now-playing state and volume.
    NowPlaying { player: String },
    /// Run a transport action on one player.
    Action { player: String, action: String },
    /// Set one player's volume, 0-100.
    Volume { player: String, volume: u8 },
    /// Jump one player forward or back by this many milliseconds.
    Seek { player: String, offset_ms: i64 },
    /// Set one player's absolute playback position in milliseconds.
    SetPosition { player: String, position_ms: i64 },
    /// Set one player's loop status (`None`, `Track`, `Playlist`).
    LoopStatus { player: String, status: String },
    /// Set one player's shuffle mode.
    Shuffle { player: String, shuffle: bool },
}

impl Outgoing {
    /// Render the request as a `kdeconnect.mpris.request` packet.
    fn packet(&self) -> Result<Packet, PluginError> {
        match self {
            Self::PlayerList => {
                helpers::packet_bool(types::MPRIS_REQUEST, "requestPlayerList", true)
            }
            Self::NowPlaying { player } => {
                let mut body = Map::with_capacity(3);
                body.insert("player".to_string(), Value::String(player.clone()));
                body.insert("requestNowPlaying".to_string(), Value::Bool(true));
                body.insert("requestVolume".to_string(), Value::Bool(true));
                helpers::packet_from_map(types::MPRIS_REQUEST, body)
            }
            Self::Action { player, action } => {
                let mut body = Map::with_capacity(2);
                body.insert("player".to_string(), Value::String(player.clone()));
                body.insert("action".to_string(), Value::String(action.clone()));
                helpers::packet_from_map(types::MPRIS_REQUEST, body)
            }
            Self::Volume { player, volume } => {
                let mut body = Map::with_capacity(2);
                body.insert("player".to_string(), Value::String(player.clone()));
                body.insert("setVolume".to_string(), Value::from(*volume));
                helpers::packet_from_map(types::MPRIS_REQUEST, body)
            }
            Self::Seek { player, offset_ms } => {
                let mut body = Map::with_capacity(2);
                body.insert("player".to_string(), Value::String(player.clone()));
                body.insert("Seek".to_string(), Value::from(*offset_ms));
                helpers::packet_from_map(types::MPRIS_REQUEST, body)
            }
            Self::SetPosition {
                player,
                position_ms,
            } => {
                let mut body = Map::with_capacity(2);
                body.insert("player".to_string(), Value::String(player.clone()));
                body.insert("SetPosition".to_string(), Value::from(*position_ms));
                helpers::packet_from_map(types::MPRIS_REQUEST, body)
            }
            Self::LoopStatus { player, status } => {
                let mut body = Map::with_capacity(2);
                body.insert("player".to_string(), Value::String(player.clone()));
                body.insert("loopStatus".to_string(), Value::String(status.clone()));
                helpers::packet_from_map(types::MPRIS_REQUEST, body)
            }
            Self::Shuffle { player, shuffle } => {
                let mut body = Map::with_capacity(2);
                body.insert("player".to_string(), Value::String(player.clone()));
                body.insert("shuffle".to_string(), Value::Bool(*shuffle));
                helpers::packet_from_map(types::MPRIS_REQUEST, body)
            }
        }
    }
}

/// Why a remote-control request was rejected before it queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteError {
    /// The player name was empty, longer than 256 bytes, or held control
    /// characters.
    InvalidPlayer,
    /// The action is not one the phone accepts.
    UnsupportedAction,
    /// The seek offset was zero or larger than 24 hours.
    InvalidSeek,
}

impl std::fmt::Display for RemoteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPlayer => f.write_str("unusable player name"),
            Self::UnsupportedAction => f.write_str("unsupported action"),
            Self::InvalidSeek => f.write_str("seek offset out of range"),
        }
    }
}

impl std::error::Error for RemoteError {}

fn valid_player(player: &str) -> Result<(), RemoteError> {
    if player.is_empty() || player.len() > MAX_PLAYER_BYTES {
        return Err(RemoteError::InvalidPlayer);
    }
    if player.chars().any(char::is_control) {
        return Err(RemoteError::InvalidPlayer);
    }
    Ok(())
}

/// A phone-to-desktop remote that caches the phone's player state.
#[derive(Debug, Default)]
pub struct MprisRemotePlugin {
    /// Player states, keyed by the phone's player identity.
    players: BTreeMap<String, RemotePlayer>,
    /// Requests queued for the next tick.
    pending: Vec<Outgoing>,
}

impl MprisRemotePlugin {
    /// Create an MPRIS remote plugin.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            players: BTreeMap::new(),
            pending: Vec::new(),
        }
    }

    /// Player names the phone has advertised, in sorted order.
    #[must_use]
    pub fn players(&self) -> Vec<String> {
        self.players.keys().cloned().collect()
    }

    /// Refresh the player list and every cached player's state.
    ///
    /// Cached keys were validated when they entered the map, so the requests
    /// are queued directly instead of going through the fallible builders.
    pub fn refresh(&mut self) {
        self.request_player_list();
        let players: Vec<String> = self.players.keys().cloned().collect();
        for player in players {
            self.pending.push(Outgoing::NowPlaying { player });
        }
    }

    /// Ask the phone for its player list.
    pub fn request_player_list(&mut self) {
        self.pending.push(Outgoing::PlayerList);
    }

    /// Ask one player for its now-playing state.
    ///
    /// # Errors
    ///
    /// Fails when the player name is empty, oversized or contains control
    /// characters.
    pub fn request_now_playing(&mut self, player: &str) -> Result<(), RemoteError> {
        valid_player(player)?;
        self.pending.push(Outgoing::NowPlaying {
            player: player.to_string(),
        });
        Ok(())
    }

    /// Run a transport action on one player.
    ///
    /// # Errors
    ///
    /// Fails for an unusable player name or an action the phone does not accept.
    pub fn control(&mut self, player: &str, action: &str) -> Result<(), RemoteError> {
        valid_player(player)?;
        let Some(action) = ACTIONS.iter().find(|known| **known == action) else {
            return Err(RemoteError::UnsupportedAction);
        };
        self.pending.push(Outgoing::Action {
            player: player.to_string(),
            action: (*action).to_string(),
        });
        Ok(())
    }

    /// Set one player's volume.
    ///
    /// # Errors
    ///
    /// Fails when the player name is unusable.
    pub fn set_volume(&mut self, player: &str, volume: u8) -> Result<(), RemoteError> {
        valid_player(player)?;
        self.pending.push(Outgoing::Volume {
            player: player.to_string(),
            volume: volume.min(100),
        });
        Ok(())
    }

    /// Seek one player by a relative offset, as the Android client does.
    ///
    /// # Errors
    ///
    /// Fails for an unusable player name or a zero or out-of-range offset.
    pub fn seek(&mut self, player: &str, offset_ms: i64) -> Result<(), RemoteError> {
        valid_player(player)?;
        if offset_ms == 0 || offset_ms.unsigned_abs() > MAX_SEEK_MS as u64 {
            return Err(RemoteError::InvalidSeek);
        }
        self.pending.push(Outgoing::Seek {
            player: player.to_string(),
            offset_ms,
        });
        Ok(())
    }

    /// Set one player's absolute playback position in milliseconds (`SetPosition`).
    ///
    /// # Errors
    ///
    /// Fails for an unusable player name or a negative/out-of-range position.
    pub fn set_position(&mut self, player: &str, position_ms: i64) -> Result<(), RemoteError> {
        valid_player(player)?;
        if !(0..=MAX_SEEK_MS).contains(&position_ms) {
            return Err(RemoteError::InvalidSeek);
        }
        self.pending.push(Outgoing::SetPosition {
            player: player.to_string(),
            position_ms,
        });
        Ok(())
    }

    /// Set one player's MPRIS loop status (`"None"`, `"Track"`, or `"Playlist"`).
    ///
    /// # Errors
    ///
    /// Fails for an unusable player name or an unrecognized loop status.
    pub fn set_loop_status(&mut self, player: &str, status: &str) -> Result<(), RemoteError> {
        valid_player(player)?;
        if !LOOP_STATUSES.contains(&status) {
            return Err(RemoteError::UnsupportedAction);
        }
        self.pending.push(Outgoing::LoopStatus {
            player: player.to_string(),
            status: status.to_string(),
        });
        Ok(())
    }

    /// Set one player's shuffle flag.
    ///
    /// # Errors
    ///
    /// Fails when the player name is unusable.
    pub fn set_shuffle(&mut self, player: &str, shuffle: bool) -> Result<(), RemoteError> {
        valid_player(player)?;
        self.pending.push(Outgoing::Shuffle {
            player: player.to_string(),
            shuffle,
        });
        Ok(())
    }

    /// Cached loop status reported by the peer for `player`, if any.
    #[must_use]
    pub fn loop_status(&self, player: &str) -> Option<&str> {
        self.players
            .get(player)
            .and_then(|p| p.loop_status.as_deref())
    }

    /// Cached shuffle state reported by the peer for `player`, if any.
    #[must_use]
    pub fn shuffle(&self, player: &str) -> Option<bool> {
        self.players.get(player).and_then(|p| p.shuffle)
    }

    /// Number of queued requests.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Apply a `kdeconnect.mpris` body to the cache.
    fn apply(&mut self, packet: &Packet) -> PluginOutput {
        let mut output = PluginOutput::new();
        if let Some(list) = packet.body.get("playerList").and_then(Value::as_array) {
            let mut announced: HashSet<&str> = HashSet::with_capacity(list.len().min(MAX_PLAYERS));
            for name in list.iter().filter_map(Value::as_str) {
                if valid_player(name).is_err() || announced.len() >= MAX_PLAYERS {
                    continue;
                }
                if !self.players.contains_key(name) {
                    self.players
                        .insert(name.to_string(), RemotePlayer::default());
                }
                announced.insert(name);
            }
            // A player list is authoritative: players missing from it are gone.
            self.players
                .retain(|name, _| announced.contains(name.as_str()));
            output = output.with_event(PluginEvent::Log {
                level: LogLevel::Info,
                message: format!("phone reports {} players", announced.len()),
            });
        }
        if let Some(name) = packet.body.get("player").and_then(Value::as_str) {
            if valid_player(name).is_err() {
                return output.with_event(PluginEvent::Log {
                    level: LogLevel::Warn,
                    message: "mpris state ignored: unusable player name".to_string(),
                });
            }
            if !self.players.contains_key(name) && self.players.len() >= MAX_PLAYERS {
                return output.with_event(PluginEvent::Log {
                    level: LogLevel::Warn,
                    message: format!("mpris player cache limit of {MAX_PLAYERS} reached"),
                });
            }
            if let Some(player) = self.players.get_mut(name) {
                player.merge(&packet.body);
            } else {
                let mut player = RemotePlayer::default();
                player.merge(&packet.body);
                self.players.insert(name.to_string(), player);
            }
        }
        output
    }

    fn handle_tick(&mut self) -> Result<PluginOutput, PluginError> {
        if self.pending.is_empty() {
            return Ok(PluginOutput::new());
        }
        let mut output = PluginOutput::new();
        for request in std::mem::take(&mut self.pending) {
            output = output.with_packet(request.packet()?);
        }
        Ok(output)
    }

    fn handle_packet(&mut self, packet: &Packet) -> PluginOutput {
        if packet.ptype != types::MPRIS {
            return PluginOutput::new();
        }
        self.apply(packet)
    }

    fn handle_action(&self, action: &PluginAction) -> Result<PluginOutput, PluginError> {
        let outgoing = match action {
            PluginAction::MprisListPlayers => Outgoing::PlayerList,
            PluginAction::MprisRequestNowPlaying { player } => {
                valid_player(player).map_err(|err| PluginError::InvalidAction(err.to_string()))?;
                Outgoing::NowPlaying {
                    player: player.clone(),
                }
            }
            PluginAction::MprisControl { player, action } => {
                valid_player(player).map_err(|err| PluginError::InvalidAction(err.to_string()))?;
                let Some(wire_action) = ACTIONS.iter().find(|known| **known == action.as_str())
                else {
                    return Err(PluginError::InvalidAction(
                        RemoteError::UnsupportedAction.to_string(),
                    ));
                };
                Outgoing::Action {
                    player: player.clone(),
                    action: (*wire_action).to_string(),
                }
            }
            PluginAction::MprisSetVolume { player, volume } => {
                valid_player(player).map_err(|err| PluginError::InvalidAction(err.to_string()))?;
                Outgoing::Volume {
                    player: player.clone(),
                    volume: (*volume).min(100),
                }
            }
            PluginAction::MprisSeek { player, offset_ms } => {
                valid_player(player).map_err(|err| PluginError::InvalidAction(err.to_string()))?;
                if *offset_ms == 0 || offset_ms.unsigned_abs() > MAX_SEEK_MS as u64 {
                    return Err(PluginError::InvalidAction(
                        RemoteError::InvalidSeek.to_string(),
                    ));
                }
                Outgoing::Seek {
                    player: player.clone(),
                    offset_ms: *offset_ms,
                }
            }
            PluginAction::MprisSetPosition {
                player,
                position_ms,
            } => {
                valid_player(player).map_err(|err| PluginError::InvalidAction(err.to_string()))?;
                if !(0..=MAX_SEEK_MS).contains(position_ms) {
                    return Err(PluginError::InvalidAction(
                        RemoteError::InvalidSeek.to_string(),
                    ));
                }
                Outgoing::SetPosition {
                    player: player.clone(),
                    position_ms: *position_ms,
                }
            }
            PluginAction::MprisSetLoopStatus {
                player,
                loop_status,
            } => {
                valid_player(player).map_err(|err| PluginError::InvalidAction(err.to_string()))?;
                if !LOOP_STATUSES.contains(&loop_status.as_str()) {
                    return Err(PluginError::InvalidAction(
                        RemoteError::UnsupportedAction.to_string(),
                    ));
                }
                Outgoing::LoopStatus {
                    player: player.clone(),
                    status: loop_status.clone(),
                }
            }
            PluginAction::MprisSetShuffle { player, shuffle } => {
                valid_player(player).map_err(|err| PluginError::InvalidAction(err.to_string()))?;
                Outgoing::Shuffle {
                    player: player.clone(),
                    shuffle: *shuffle,
                }
            }
            _ => return Err(PluginError::UnsupportedAction(self.meta().name)),
        };
        Ok(PluginOutput::new().with_packet(outgoing.packet()?))
    }
}

#[async_trait]
impl Plugin for MprisRemotePlugin {
    fn meta(&self) -> &'static PluginMeta {
        &roster::MPRISREMOTE
    }

    fn has_tick_work(&self) -> bool {
        !self.pending.is_empty()
    }

    fn next_tick_interval(&self) -> Option<Duration> {
        if self.pending.is_empty() {
            None
        } else {
            Some(Duration::ZERO)
        }
    }

    fn has_telemetry(&self) -> bool {
        true
    }

    fn try_on_tick(
        &mut self,
        _ctx: &mut PluginContext<'_>,
    ) -> Option<Result<PluginOutput, PluginError>> {
        Some(self.handle_tick())
    }

    async fn on_tick(&mut self, _ctx: &mut PluginContext<'_>) -> Result<PluginOutput, PluginError> {
        self.handle_tick()
    }

    fn try_on_packet(
        &mut self,
        _ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Option<Result<PluginOutput, PluginError>> {
        Some(Ok(self.handle_packet(packet)))
    }

    async fn on_packet(
        &mut self,
        _ctx: &mut PluginContext<'_>,
        packet: &Packet,
    ) -> Result<PluginOutput, PluginError> {
        Ok(self.handle_packet(packet))
    }

    async fn on_disconnect(
        &mut self,
        _ctx: &mut PluginContext<'_>,
    ) -> Result<PluginOutput, PluginError> {
        self.players.clear();
        self.pending.clear();
        Ok(PluginOutput::new())
    }

    fn telemetry(&self, telemetry: &mut DeviceTelemetry) {
        telemetry.players = self
            .players
            .iter()
            .map(|(name, player)| RemotePlayerTelemetry {
                player: name.clone(),
                title: player.title.clone(),
                artist: player.artist.clone(),
                album: player.album.clone(),
                is_playing: player.playing,
                pos_ms: player.position_ms,
                length_ms: player.length_ms,
                volume: player.volume,
                can_play: player.can_play,
                can_pause: player.can_pause,
                can_go_next: player.can_go_next,
                can_go_previous: player.can_go_previous,
                can_seek: player.can_seek,
                loop_status: player.loop_status.clone(),
                shuffle: player.shuffle,
            })
            .collect();
    }

    fn try_on_action(
        &mut self,
        _ctx: &mut PluginContext<'_>,
        action: &PluginAction,
    ) -> Option<Result<PluginOutput, PluginError>> {
        Some(self.handle_action(action))
    }

    async fn on_action(
        &mut self,
        _ctx: &mut PluginContext<'_>,
        action: &PluginAction,
    ) -> Result<PluginOutput, PluginError> {
        self.handle_action(action)
    }
}

/// Builds MPRIS remote plugin instances.
#[derive(Debug, Clone, Copy, Default)]
pub struct MprisRemoteFactory;

impl PluginFactory for MprisRemoteFactory {
    fn meta(&self) -> &'static PluginMeta {
        &roster::MPRISREMOTE
    }

    fn create(&self) -> Box<dyn Plugin> {
        Box::new(MprisRemotePlugin::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use handfast_desktop::MockDesktop;
    use handfast_proto::{DeviceId, DeviceName, DeviceType};
    use handfast_runtime::{Device, PluginConfig, PluginStatus};
    use serde_json::json;

    fn device() -> Device {
        Device::new(
            DeviceId::generate(),
            DeviceName::new("Phone"),
            DeviceType::Phone,
        )
    }

    fn state_packet(body: Value) -> Packet {
        Packet::from_body(types::MPRIS, &body).unwrap()
    }

    async fn feed(plugin: &mut MprisRemotePlugin, packet: &Packet) -> PluginOutput {
        let desktop = MockDesktop::new().desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        plugin.on_packet(&mut ctx, packet).await.unwrap()
    }

    async fn tick(plugin: &mut MprisRemotePlugin) -> PluginOutput {
        let desktop = MockDesktop::new().desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        plugin.on_tick(&mut ctx).await.unwrap()
    }

    #[test]
    fn the_roster_entry_is_implemented_and_matches_the_wire() {
        assert_eq!(roster::MPRISREMOTE.status, PluginStatus::Implemented);
        assert_eq!(roster::MPRISREMOTE.incoming, &[types::MPRIS]);
        assert_eq!(roster::MPRISREMOTE.outgoing, &[types::MPRIS_REQUEST]);
    }

    #[tokio::test]
    async fn a_player_list_replaces_the_cache() {
        let mut plugin = MprisRemotePlugin::new();
        feed(
            &mut plugin,
            &state_packet(json!({ "playerList": ["vlc", "spotify"] })),
        )
        .await;
        assert_eq!(plugin.players(), vec!["spotify", "vlc"]);

        feed(&mut plugin, &state_packet(json!({ "playerList": ["vlc"] }))).await;
        assert_eq!(plugin.players(), vec!["vlc"]);
    }

    #[tokio::test]
    async fn now_playing_state_is_cached_and_merged() {
        let mut plugin = MprisRemotePlugin::new();
        feed(
            &mut plugin,
            &state_packet(json!({
                "player": "vlc",
                "isPlaying": true,
                "title": "Song",
                "artist": "Band",
                "pos": 1000,
                "length": 200_000,
                "volume": 40,
            })),
        )
        .await;

        let vlc = plugin.players.get("vlc").unwrap().clone();
        assert!(vlc.playing);
        assert_eq!(vlc.title.as_deref(), Some("Song"));
        assert_eq!(vlc.artist.as_deref(), Some("Band"));
        assert_eq!(vlc.position_ms, 1000);
        assert_eq!(vlc.length_ms, 200_000);

        // A later, partial packet keeps the fields it did not mention.
        feed(
            &mut plugin,
            &state_packet(json!({ "player": "vlc", "isPlaying": false, "pos": 2000 })),
        )
        .await;
        let vlc = plugin.players.get("vlc").unwrap().clone();
        assert!(!vlc.playing);
        assert_eq!(vlc.title.as_deref(), Some("Song"));
        assert_eq!(vlc.position_ms, 2000);
    }

    #[tokio::test]
    async fn unusable_player_names_are_dropped() {
        let mut plugin = MprisRemotePlugin::new();
        feed(
            &mut plugin,
            &state_packet(json!({ "playerList": ["ok", "", "bad\u{7}name"] })),
        )
        .await;
        assert_eq!(plugin.players(), vec!["ok"]);

        feed(
            &mut plugin,
            &state_packet(json!({ "player": "bad\u{7}", "isPlaying": true })),
        )
        .await;
        assert!(!plugin.players.contains_key("bad\u{7}"));
    }

    #[tokio::test]
    async fn requests_become_packets_on_the_next_tick() {
        let mut plugin = MprisRemotePlugin::new();
        plugin.request_player_list();
        plugin.request_now_playing("vlc").unwrap();
        plugin.control("vlc", "PlayPause").unwrap();
        plugin.set_volume("vlc", 120).unwrap();
        plugin.seek("vlc", -5000).unwrap();
        assert_eq!(plugin.pending(), 5);

        let output = tick(&mut plugin).await;
        assert_eq!(plugin.pending(), 0);
        assert_eq!(output.packets.len(), 5);
        assert!(output
            .packets
            .iter()
            .all(|p| p.ptype == types::MPRIS_REQUEST));
        assert_eq!(
            output.packets[0].body,
            *json!({ "requestPlayerList": true }).as_object().unwrap()
        );
        assert_eq!(
            output.packets[1].body.get("player"),
            Some(&json!("vlc")),
            "the now-playing request names the player"
        );
        assert_eq!(
            output.packets[1].body.get("requestVolume"),
            Some(&json!(true))
        );
        assert_eq!(
            output.packets[2].body.get("action"),
            Some(&json!("PlayPause"))
        );
        // Volume above 100 is clamped to the wire range.
        assert_eq!(output.packets[3].body.get("setVolume"), Some(&json!(100)));
        // Seek keeps the signed millisecond offset and the wire spelling.
        assert_eq!(output.packets[4].body.get("Seek"), Some(&json!(-5000)));

        // An empty queue sends nothing.
        assert!(tick(&mut plugin).await.packets.is_empty());
    }

    #[test]
    fn bad_requests_are_rejected_before_they_queue() {
        let mut plugin = MprisRemotePlugin::new();
        assert!(plugin.request_now_playing("").is_err());
        assert!(plugin.control("vlc", "Shuffle").is_err());
        assert!(plugin
            .set_volume(&"x".repeat(MAX_PLAYER_BYTES + 1), 10)
            .is_err());
        assert!(plugin.seek("vlc", 0).is_err());
        assert!(plugin.seek("vlc", MAX_SEEK_MS + 1).is_err());
        assert_eq!(plugin.pending(), 0);
    }

    #[tokio::test]
    async fn connecting_asks_for_the_player_list() {
        let mut plugin = MprisRemotePlugin::new();
        assert!(tick(&mut plugin).await.packets.is_empty());

        // Upstream refreshes on connect through its D-Bus surface; the plugin
        // exposes that as an explicit call and sends it on the next tick.
        plugin.refresh();
        let output = tick(&mut plugin).await;
        assert_eq!(output.packets.len(), 1);
        assert_eq!(
            output.packets[0].body.get("requestPlayerList"),
            Some(&json!(true))
        );
    }

    #[tokio::test]
    async fn other_packets_are_ignored() {
        let mut plugin = MprisRemotePlugin::new();
        let packet =
            Packet::from_body(types::MPRIS_REQUEST, &json!({ "requestPlayerList": true })).unwrap();
        assert!(feed(&mut plugin, &packet).await.packets.is_empty());
        assert!(plugin.players().is_empty());
    }

    #[tokio::test]
    async fn on_action_emits_mpris_requests_immediately() {
        let desktop = MockDesktop::new().desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = MprisRemotePlugin::new();

        let list = plugin
            .on_action(&mut ctx, &PluginAction::MprisListPlayers)
            .await
            .unwrap();
        assert_eq!(list.packets.len(), 1);
        assert_eq!(list.packets[0].body["requestPlayerList"], json!(true));

        let ctrl = plugin
            .on_action(
                &mut ctx,
                &PluginAction::MprisControl {
                    player: "vlc".to_string(),
                    action: "PlayPause".to_string(),
                },
            )
            .await
            .unwrap();
        assert_eq!(ctrl.packets[0].body["player"], json!("vlc"));
        assert_eq!(ctrl.packets[0].body["action"], json!("PlayPause"));

        assert!(plugin
            .on_action(
                &mut ctx,
                &PluginAction::MprisControl {
                    player: "vlc".to_string(),
                    action: "BadAction".to_string(),
                },
            )
            .await
            .is_err());
    }

    #[tokio::test]
    async fn set_position_loop_shuffle_album_art_clamping_and_player_cap_are_enforced() {
        let mut plugin = MprisRemotePlugin::new();
        feed(
            &mut plugin,
            &state_packet(json!({
                "player": "Spotify",
                "title": "Track\u{0000}One",
                "length": 180_000,
                "pos": 250_000,
                "loopStatus": "Playlist",
                "shuffle": true,
                "albumArtUrl": "http://192.168.1.2:9999/cover.jpg",
                "transferringAlbumArt": true,
            })),
        )
        .await;

        assert_eq!(plugin.loop_status("Spotify"), Some("Playlist"));
        assert_eq!(plugin.shuffle("Spotify"), Some(true));
        let sp = plugin.players.get("Spotify").unwrap();
        assert_eq!(sp.title.as_deref(), Some("TrackOne"));
        assert_eq!(sp.position_ms, 180_000, "pos is clamped to length");

        // Invalid loopStatus is ignored on wire and rejected outbound.
        feed(
            &mut plugin,
            &state_packet(json!({ "player": "Spotify", "loopStatus": "Forever" })),
        )
        .await;
        assert_eq!(plugin.loop_status("Spotify"), Some("Playlist"));
        assert!(plugin.set_loop_status("Spotify", "Forever").is_err());
        assert!(plugin.set_position("Spotify", -1).is_err());

        plugin.set_position("Spotify", 42_000).unwrap();
        plugin.set_loop_status("Spotify", "Track").unwrap();
        plugin.set_shuffle("Spotify", false).unwrap();
        assert_eq!(plugin.next_tick_interval(), Some(Duration::ZERO));
        let out = tick(&mut plugin).await;
        assert_eq!(out.packets.len(), 3);
        assert_eq!(out.packets[0].body["SetPosition"], json!(42_000));
        assert_eq!(out.packets[1].body["loopStatus"], json!("Track"));
        assert_eq!(out.packets[2].body["shuffle"], json!(false));
        assert_eq!(plugin.next_tick_interval(), None);

        // Player cache cap holds against unannounced player floods.
        for i in 0..64 {
            feed(
                &mut plugin,
                &state_packet(json!({ "player": format!("flood-{i}"), "isPlaying": false })),
            )
            .await;
        }
        assert_eq!(plugin.players().len(), MAX_PLAYERS);
    }

    #[tokio::test]
    async fn on_action_and_telemetry_expose_set_position_loop_status_and_shuffle() {
        let desktop = MockDesktop::new().desktop();
        let device = device();
        let mut ctx = PluginContext {
            device: &device,
            desktop: &desktop,
            config: PluginConfig::empty(),
        };
        let mut plugin = MprisRemotePlugin::new();

        // Verify exact serde wire representations for GUI/FFI interop.
        let pos_action: PluginAction = serde_json::from_value(json!({
            "MprisSetPosition": { "player": "Spotify", "position_ms": 95_000 }
        }))
        .unwrap();
        assert_eq!(pos_action.target_plugin(), "mprisremote");
        let loop_action: PluginAction = serde_json::from_value(json!({
            "MprisSetLoopStatus": { "player": "Spotify", "loop_status": "Track" }
        }))
        .unwrap();
        assert_eq!(loop_action.target_plugin(), "mprisremote");
        let shuf_action: PluginAction = serde_json::from_value(json!({
            "MprisSetShuffle": { "player": "Spotify", "shuffle": true }
        }))
        .unwrap();
        assert_eq!(shuf_action.target_plugin(), "mprisremote");

        let pos_out = plugin.on_action(&mut ctx, &pos_action).await.unwrap();
        assert_eq!(pos_out.packets[0].ptype, types::MPRIS_REQUEST);
        assert_eq!(
            pos_out.packets[0].body,
            json!({ "player": "Spotify", "SetPosition": 95_000 })
                .as_object()
                .unwrap()
                .clone()
        );

        let loop_out = plugin.on_action(&mut ctx, &loop_action).await.unwrap();
        assert_eq!(
            loop_out.packets[0].body,
            json!({ "player": "Spotify", "loopStatus": "Track" })
                .as_object()
                .unwrap()
                .clone()
        );

        let shuf_out = plugin.on_action(&mut ctx, &shuf_action).await.unwrap();
        assert_eq!(
            shuf_out.packets[0].body,
            json!({ "player": "Spotify", "shuffle": true })
                .as_object()
                .unwrap()
                .clone()
        );

        // Invalid position and loop_status are rejected cleanly.
        assert!(plugin
            .on_action(
                &mut ctx,
                &PluginAction::MprisSetPosition {
                    player: "Spotify".to_string(),
                    position_ms: -1,
                },
            )
            .await
            .is_err());
        assert!(plugin
            .on_action(
                &mut ctx,
                &PluginAction::MprisSetLoopStatus {
                    player: "Spotify".to_string(),
                    loop_status: "Invalid".to_string(),
                },
            )
            .await
            .is_err());

        // Inbound player state populates RemotePlayerTelemetry.{loop_status, shuffle}.
        feed(
            &mut plugin,
            &state_packet(json!({
                "player": "Spotify",
                "title": "Solar Sailer",
                "isPlaying": true,
                "pos": 95_000,
                "length": 162_000,
                "loopStatus": "Track",
                "shuffle": true,
            })),
        )
        .await;
        let mut tel = DeviceTelemetry::default();
        plugin.telemetry(&mut tel);
        assert_eq!(tel.players.len(), 1);
        assert_eq!(tel.players[0].loop_status.as_deref(), Some("Track"));
        assert_eq!(tel.players[0].shuffle, Some(true));

        let serialized = serde_json::to_value(&tel.players[0]).unwrap();
        assert_eq!(serialized["loop_status"], json!("Track"));
        assert_eq!(serialized["shuffle"], json!(true));

        // Backward-compatible `#[serde(default)]` when older payloads omit loop_status/shuffle.
        let legacy: RemotePlayerTelemetry = serde_json::from_value(json!({
            "player": "VLC",
            "title": null,
            "artist": null,
            "album": null,
            "is_playing": false,
            "pos_ms": 0,
            "length_ms": 0,
            "volume": null,
            "can_play": true,
            "can_pause": true,
            "can_go_next": true,
            "can_go_previous": true,
            "can_seek": false
        }))
        .unwrap();
        assert_eq!(legacy.loop_status, None);
        assert_eq!(legacy.shuffle, None);
    }
}
