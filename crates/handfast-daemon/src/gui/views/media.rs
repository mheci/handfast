//! View 5: MPRIS Media, System Volume, Remote Commands, SFTP & Contacts Ã¢â‚¬â€
//! interactive MPRIS media deck with `can_seek`-gated position slider, loop &
//! shuffle controls, per-sink remote system volume sliders & mute switches,
//! one-click remote commands, zeroized on-demand SFTP credentials, and a
//! virtualized (`El::virtual_rows`) contact browser with SMS jump.

use std::borrow::Cow;
use std::collections::BTreeMap;

use handfast_proto::DeviceId;
use handfast_runtime::{
    ContactSummary, DeviceTelemetry, PluginAction, RemoteCommandItem, RemotePlayerTelemetry,
    RemoteSinkTelemetry, SftpCredentials,
};
use rune::{col, row, text, El, GrowthSpec, ScrollSpec, TextEdit, Tx};
use rune_kit::{
    glyphs, Button, ButtonVariant, ControlSize, CopyButton, CopyButtonState, Kit, ListRow,
    SegmentedControl, Slider, Switch, TextInput,
};

use crate::gui::theme::{self, Tone, CARD_RADIUS, CONTROL_RADIUS, SPACE_MD, SPACE_SM, SPACE_XS};
use crate::gui::widgets;
use crate::gui::worker::WorkerCommand;
use crate::gui::HandfastApp;

use super::{
    device_telemetry, format_duration_ms, resolve_active_device, running_snapshot, NavView,
    ViewJump,
};

/// Estimated row height in points for virtualized contact rows.
const CONTACT_ROW_HEIGHT: f32 = 58.0;

/// Filter tabs inside the Media, Volume, Commands, SFTP & Contacts studio.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum MediaSection {
    /// Show all 5 cards in one scrollable workspace.
    #[default]
    All,
    /// MPRIS remote media players.
    Mpris,
    /// Remote system volume sinks.
    Volume,
    /// Peer-advertised remote commands.
    Commands,
    /// Remote SFTP server status & on-demand credentials.
    Sftp,
    /// Synchronized vCard contacts directory.
    Contacts,
}

impl MediaSection {
    /// All 6 filter tabs in toolbar order.
    pub const ALL_TABS: [Self; 6] = [
        Self::All,
        Self::Mpris,
        Self::Volume,
        Self::Commands,
        Self::Sftp,
        Self::Contacts,
    ];

    /// Segment labels matching [`Self::ALL_TABS`].
    pub const LABELS: [&'static str; 6] = [
        "All Controls",
        "MPRIS Media",
        "System Volume",
        "Remote Commands",
        "SFTP Storage",
        "Contacts",
    ];

    /// Human-readable pill label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All Controls",
            Self::Mpris => "MPRIS Media",
            Self::Volume => "System Volume",
            Self::Commands => "Remote Commands",
            Self::Sftp => "SFTP Storage",
            Self::Contacts => "Contacts",
        }
    }

    /// 0-based segment index in [`Self::ALL_TABS`].
    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::All => 0,
            Self::Mpris => 1,
            Self::Volume => 2,
            Self::Commands => 3,
            Self::Sftp => 4,
            Self::Contacts => 5,
        }
    }

    /// Resolve a 0-based segment index into [`MediaSection`].
    #[must_use]
    pub const fn from_index(idx: usize) -> Self {
        match idx {
            1 => Self::Mpris,
            2 => Self::Volume,
            3 => Self::Commands,
            4 => Self::Sftp,
            5 => Self::Contacts,
            _ => Self::All,
        }
    }

    /// Return `true` when `target` is visible under `self`.
    #[must_use]
    pub const fn includes(self, target: Self) -> bool {
        matches!(self, Self::All) || (self as u8 == target as u8)
    }
}

/// Cycle MPRIS loop status (`"None"` -> `"Playlist"` -> `"Track"` -> `"None"`).
#[must_use]
pub fn next_mpris_loop_status(current: Option<&str>) -> &'static str {
    match current.map(str::trim) {
        Some("Playlist") => "Track",
        Some("Track") => "None",
        _ => "Playlist",
    }
}

/// Human-readable label for an MPRIS loop status token.
#[must_use]
pub fn format_mpris_loop_label(current: Option<&str>) -> &'static str {
    match current.map(str::trim) {
        Some("Playlist") => "Loop: All",
        Some("Track") => "Loop: One",
        _ => "Loop: Off",
    }
}

/// Build a non-secret `sftp://user@host:port/path` URI for file manager mounting/copying.
#[must_use]
pub fn build_sftp_uri(user: &str, host: &str, port: u16, remote_path: Option<&str>) -> String {
    let clean_host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    let suffix = match remote_path.map(str::trim).filter(|p| !p.is_empty()) {
        Some(p) if p.starts_with('/') => p.to_owned(),
        Some(p) => format!("/{p}"),
        None => String::new(),
    };
    format!("sftp://{user}@{clean_host}:{port}{suffix}")
}

/// Persistent UI state for View 5.
#[derive(Default)]
pub struct MediaViewState {
    /// Active section filter pill.
    pub section: MediaSection,
    /// Selected remote MPRIS player identifier.
    pub selected_player: Option<String>,
    /// Local slider drag drafts for MPRIS player volumes (`0..=100`).
    pub player_volumes: BTreeMap<String, u8>,
    /// Local slider drag drafts for MPRIS track seek position (`ms`) while dragging.
    pub player_seek_ms: BTreeMap<String, i64>,
    /// Local slider drag drafts for remote audio sink volumes (`0..=100`).
    pub sink_volumes: BTreeMap<String, u8>,
    /// On-demand SFTP credentials fetched explicitly by user action (zeroed on drop).
    pub sftp_credentials: Option<(DeviceId, SftpCredentials)>,
    /// Whether the SFTP password text is currently unmasked on screen.
    pub reveal_sftp_password: bool,
    /// Copy feedback state for SFTP URI copy button.
    pub copy_sftp_uri_state: CopyButtonState,
    /// Search query editor for synchronized contacts.
    pub contacts_search_edit: TextEdit,
}

impl MediaViewState {
    /// Wipe cached SFTP credentials (invoking `SftpCredentials::drop` zeroization) and mask password.
    pub fn wipe_sftp_secret(&mut self) {
        self.sftp_credentials = None;
        self.reveal_sftp_password = false;
    }

    /// Advance transient `CopyButtonState` timers.
    pub fn poll_clock(&mut self, clock_secs: f64) -> bool {
        self.copy_sftp_uri_state.poll(clock_secs)
    }
}

/// Render View 5.
#[must_use]
pub fn view(app: &HandfastApp, k: &Kit, _overlays: &mut Vec<El>) -> El {
    let Some(snapshot) = running_snapshot(&app.state) else {
        let start_btn = Button::new("Start Daemon")
            .variant(ButtonVariant::Submit)
            .on_press(|s: &mut HandfastApp, _tx: &mut Tx| s.send(WorkerCommand::Start))
            .build(k)
            .key("media-empty-start-daemon");
        return widgets::empty_state_card(
            k,
            "Daemon Not Running",
            "Start the daemon to control remote media players, audio sinks, commands, SFTP, and contacts.",
            Some(start_btn),
        );
    };

    let Some(device) =
        resolve_active_device(snapshot, app.selected_device.as_ref()).filter(|d| d.connected)
    else {
        let open_devices = Button::new("Open Devices & Pairing")
            .variant(ButtonVariant::Neutral)
            .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
                s.apply_jump(ViewJump::GoTo(NavView::Devices), tx);
            })
            .build(k)
            .key("media-empty-open-devices");
        return widgets::empty_state_card(
            k,
            "No Connected Peer Selected",
            "Connect a paired device to access remote media playback, volume sinks, commands, SFTP, and contacts.",
            Some(open_devices),
        );
    };

    let default_tel = DeviceTelemetry::default();
    let tel = device_telemetry(snapshot, &device.device_id).unwrap_or(&default_tel);
    let sec = app.media_view.section;

    let filter_seg = SegmentedControl::new(&MediaSection::LABELS, Some(sec.index()))
        .key("media-section-seg")
        .label("Media and remote files section filter")
        .fit()
        .on_pick(|s: &mut HandfastApp, idx: usize, _tx: &mut Tx| {
            s.media_view.section = MediaSection::from_index(idx);
        })
        .build(k);

    let mut stack = col()
        .w_full()
        .gap(SPACE_MD)
        .child(row().w_full().center_y().flex_wrap().child(filter_seg));

    if sec.includes(MediaSection::Mpris) {
        stack = stack.child(render_mpris_card(app, k, &device.device_id, &tel.players));
    }
    if sec.includes(MediaSection::Volume) {
        stack = stack.child(render_volume_card(app, k, &device.device_id, &tel.sinks));
    }
    if sec.includes(MediaSection::Commands) {
        stack = stack.child(render_commands_card(k, &device.device_id, &tel.commands));
    }
    if sec.includes(MediaSection::Sftp) {
        stack = stack.child(render_sftp_card(app, k, &device.device_id, tel));
    }
    if sec.includes(MediaSection::Contacts) {
        stack = stack.child(render_contacts_card(app, k, &device.device_id, tel));
    }

    stack
}

fn render_mpris_card(
    app: &HandfastApp,
    k: &Kit,
    device_id: &DeviceId,
    players: &[RemotePlayerTelemetry],
) -> El {
    let active_player = app
        .media_view
        .selected_player
        .as_deref()
        .and_then(|sel| players.iter().find(|p| p.player == sel))
        .or_else(|| players.iter().find(|p| p.is_playing))
        .or_else(|| players.first());

    let dev_sync = device_id.clone();
    let sync_player_name = active_player.map(|p| p.player.clone());
    let sync_btn = Button::new("Sync Track")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_REFRESH)
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::PluginAction {
                device_id: dev_sync.clone(),
                action: PluginAction::MprisListPlayers,
                quiet: true,
            });
            if let Some(p_name) = &sync_player_name {
                s.send(WorkerCommand::PluginAction {
                    device_id: dev_sync.clone(),
                    action: PluginAction::MprisRequestNowPlaying {
                        player: p_name.clone(),
                    },
                    quiet: false,
                });
            }
        })
        .build(k)
        .key("media-mpris-sync");

    let Some(player) = active_player else {
        return widgets::section_card(
            k,
            "MPRIS Remote Media",
            Some("Control playback, track position, shuffle, loop, and player volume"),
            Some(sync_btn),
            text("No active MPRIS media players reported by this peer. Start playback on your phone and click Sync Track.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap(),
        );
    };

    let mut body = col().w_full().gap(SPACE_SM);

    if players.len() > 1 {
        let mut selector = row().w_full().gap(SPACE_XS).center_y().flex_wrap();
        for p in players {
            let is_sel = p.player == player.player;
            let p_name = p.player.clone();
            let dev_pick = device_id.clone();
            selector = selector.child(
                Button::new(p.player.clone())
                    .variant(if is_sel {
                        ButtonVariant::Submit
                    } else {
                        ButtonVariant::Outline
                    })
                    .control_size(ControlSize::Regular)
                    .pressed(is_sel)
                    .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                        s.media_view.selected_player = Some(p_name.clone());
                        s.send(WorkerCommand::PluginAction {
                            device_id: dev_pick.clone(),
                            action: PluginAction::MprisRequestNowPlaying {
                                player: p_name.clone(),
                            },
                            quiet: true,
                        });
                    })
                    .build(k)
                    .key(format!("mpris-pick-{}", p.player)),
            );
        }
        body = body.child(selector);
    }

    let title = player
        .title
        .clone()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| player.player.clone());
    let artist_album = match (
        player.artist.as_deref().filter(|s| !s.trim().is_empty()),
        player.album.as_deref().filter(|s| !s.trim().is_empty()),
    ) {
        (Some(ar), Some(al)) => format!("{ar}  Ã¢â‚¬Â¢  {al}"),
        (Some(ar), None) => ar.to_owned(),
        (None, Some(al)) => al.to_owned(),
        (None, None) => format!("Player: {}", player.player),
    };

    let state_pill = widgets::status_pill(
        k,
        if player.is_playing {
            "Playing"
        } else {
            "Paused"
        },
        if player.is_playing {
            Tone::Success
        } else {
            Tone::Neutral
        },
    );

    let now_playing_box = col()
        .w_full()
        .padding(12.0)
        .gap(SPACE_SM)
        .radius(CARD_RADIUS)
        .fill(k.c.layer_02)
        .border(1.0, k.c.border_muted)
        .child(
            row()
                .w_full()
                .gap(SPACE_SM)
                .center_y()
                .justify_between()
                .flex_wrap()
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .gap(2.0)
                        .child(
                            text(title)
                                .font(theme::heading_md(k))
                                .color(k.c.text_base)
                                .wrap(),
                        )
                        .child(
                            text(artist_album)
                                .font(k.ty.ui)
                                .color(k.c.text_muted)
                                .wrap(),
                        ),
                )
                .child(state_pill),
        );
    body = body.child(now_playing_box);

    // Interactive `can_seek`-gated timeline slider
    let max_ms = player.length_ms.max(1);
    let current_ms = app
        .media_view
        .player_seek_ms
        .get(&player.player)
        .copied()
        .unwrap_or(player.pos_ms)
        .clamp(0, max_ms);
    let can_scrub = player.can_seek && player.length_ms > 0;
    let p_seek = player.player.clone();
    let dev_seek = device_id.clone();

    let seek_slider = Slider::new(format!("mpris-seek-{}", player.player), current_ms as f32)
        .range(0.0..=(max_ms as f32))
        .step(1000.0)
        .label(format!("{} track position", player.player))
        .hide_label()
        .value_text(format!(
            "{} of {}",
            format_duration_ms(current_ms),
            format_duration_ms(player.length_ms)
        ))
        .fill()
        .disabled(!can_scrub)
        .on_change(move |s: &mut HandfastApp, val: f32, done: bool| {
            let target_ms = (val.round() as i64).clamp(0, max_ms);
            if done {
                s.media_view.player_seek_ms.remove(&p_seek);
                s.send(WorkerCommand::mpris_set_position(
                    dev_seek.clone(),
                    p_seek.clone(),
                    target_ms,
                ));
            } else {
                s.media_view
                    .player_seek_ms
                    .insert(p_seek.clone(), target_ms);
            }
        })
        .build(k);

    body = body.child(
        row()
            .w_full()
            .gap(SPACE_SM)
            .center_y()
            .child(
                text(format_duration_ms(current_ms))
                    .font(k.ty.mono)
                    .color(k.c.text_muted),
            )
            .child(col().grow(1.0).shrink().min_w(120.0).child(seek_slider))
            .child(
                text(format_duration_ms(player.length_ms))
                    .font(k.ty.mono)
                    .color(k.c.text_muted),
            ),
    );

    // Transport, seek +/-10s, shuffle, and loop controls
    let transport = build_mpris_transport_row(k, device_id, player);
    body = body.child(transport);

    // Per-player volume slider
    let cur_vol = app
        .media_view
        .player_volumes
        .get(&player.player)
        .copied()
        .or(player.volume)
        .unwrap_or(75)
        .min(100);
    let p_vol = player.player.clone();
    let dev_vol = device_id.clone();
    let vol_slider = Slider::new(format!("mpris-vol-{}", player.player), f32::from(cur_vol))
        .range(0.0..=100.0)
        .step(1.0)
        .label(format!("{} player volume", player.player))
        .hide_label()
        .value_text(format!("{cur_vol}%"))
        .fill()
        .on_change(move |s: &mut HandfastApp, val: f32, done: bool| {
            let pct = (val.round() as i32).clamp(0, 100) as u8;
            if done {
                s.media_view.player_volumes.remove(&p_vol);
                s.send(WorkerCommand::PluginAction {
                    device_id: dev_vol.clone(),
                    action: PluginAction::MprisSetVolume {
                        player: p_vol.clone(),
                        volume: pct,
                    },
                    quiet: true,
                });
            } else {
                s.media_view.player_volumes.insert(p_vol.clone(), pct);
            }
        })
        .build(k);

    body = body.child(
        row()
            .w_full()
            .gap(SPACE_SM)
            .center_y()
            .child(
                text("Player Volume")
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted),
            )
            .child(col().grow(1.0).shrink().min_w(120.0).child(vol_slider))
            .child(
                text(format!("{cur_vol}%"))
                    .font(k.ty.mono)
                    .color(k.c.text_base),
            ),
    );

    widgets::section_card(
        k,
        "MPRIS Remote Media",
        Some(&format!("Active player: {}", player.player)),
        Some(sync_btn),
        body,
    )
}

fn build_mpris_transport_row(k: &Kit, device_id: &DeviceId, player: &RemotePlayerTelemetry) -> El {
    let mk_ctrl = |label: &'static str,
                   wire_act: &'static str,
                   variant: ButtonVariant,
                   enabled: bool,
                   key_suffix: &'static str| {
        let dev = device_id.clone();
        let p_name = player.player.clone();
        Button::new(label)
            .variant(variant)
            .control_size(ControlSize::Regular)
            .disabled(!enabled)
            .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                s.send(WorkerCommand::PluginAction {
                    device_id: dev.clone(),
                    action: PluginAction::MprisControl {
                        player: p_name.clone(),
                        action: wire_act.to_owned(),
                    },
                    quiet: true,
                });
            })
            .build(k)
            .key(format!("mpris-{key_suffix}"))
    };

    let dev_rew = device_id.clone();
    let p_rew = player.player.clone();
    let rew_btn = Button::new("-10s")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Regular)
        .disabled(!player.can_seek)
        .help("Rewind 10 seconds")
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::PluginAction {
                device_id: dev_rew.clone(),
                action: PluginAction::MprisSeek {
                    player: p_rew.clone(),
                    offset_ms: -10_000,
                },
                quiet: true,
            });
        })
        .build(k)
        .key("mpris-seek-back-10");

    let dev_fwd = device_id.clone();
    let p_fwd = player.player.clone();
    let fwd_btn = Button::new("+10s")
        .variant(ButtonVariant::Outline)
        .control_size(ControlSize::Regular)
        .disabled(!player.can_seek)
        .help("Fast-forward 10 seconds")
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::PluginAction {
                device_id: dev_fwd.clone(),
                action: PluginAction::MprisSeek {
                    player: p_fwd.clone(),
                    offset_ms: 10_000,
                },
                quiet: true,
            });
        })
        .build(k)
        .key("mpris-seek-fwd-10");

    let play_pause_label = if player.is_playing { "Pause" } else { "Play" };
    let play_pause_wire = if player.is_playing { "Pause" } else { "Play" };
    let play_pause_ok = player.can_play || player.can_pause;

    let shuffle_on = player.shuffle.unwrap_or(false);
    let dev_shuf = device_id.clone();
    let p_shuf = player.player.clone();
    let shuffle_btn = Button::new(if shuffle_on {
        "Shuffle: On"
    } else {
        "Shuffle: Off"
    })
    .variant(if shuffle_on {
        ButtonVariant::Submit
    } else {
        ButtonVariant::Outline
    })
    .control_size(ControlSize::Regular)
    .pressed(shuffle_on)
    .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
        s.send(WorkerCommand::mpris_set_shuffle(
            dev_shuf.clone(),
            p_shuf.clone(),
            !shuffle_on,
        ));
    })
    .build(k)
    .key("mpris-shuffle-btn");

    let loop_label = format_mpris_loop_label(player.loop_status.as_deref());
    let next_loop = next_mpris_loop_status(player.loop_status.as_deref());
    let loop_active = next_loop != "Playlist";
    let dev_loop = device_id.clone();
    let p_loop = player.player.clone();
    let loop_btn = Button::new(loop_label)
        .variant(if loop_active {
            ButtonVariant::Submit
        } else {
            ButtonVariant::Outline
        })
        .control_size(ControlSize::Regular)
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::mpris_set_loop_status(
                dev_loop.clone(),
                p_loop.clone(),
                next_loop,
            ));
        })
        .build(k)
        .key("mpris-loop-btn");

    row()
        .w_full()
        .gap(SPACE_XS)
        .center_y()
        .flex_wrap()
        .child(mk_ctrl(
            "Previous",
            "Previous",
            ButtonVariant::Neutral,
            player.can_go_previous,
            "prev",
        ))
        .child(rew_btn)
        .child(mk_ctrl(
            play_pause_label,
            play_pause_wire,
            ButtonVariant::Submit,
            play_pause_ok,
            "play-pause",
        ))
        .child(mk_ctrl(
            "Stop",
            "Stop",
            ButtonVariant::Neutral,
            true,
            "stop",
        ))
        .child(fwd_btn)
        .child(mk_ctrl(
            "Next",
            "Next",
            ButtonVariant::Neutral,
            player.can_go_next,
            "next",
        ))
        .child(shuffle_btn)
        .child(loop_btn)
}

fn render_volume_card(
    app: &HandfastApp,
    k: &Kit,
    device_id: &DeviceId,
    sinks: &[RemoteSinkTelemetry],
) -> El {
    let dev_req = device_id.clone();
    let req_btn = Button::new("Request Sinks")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_REFRESH)
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::PluginAction {
                device_id: dev_req.clone(),
                action: PluginAction::RemoteVolumeRequestSinks,
                quiet: false,
            });
        })
        .build(k)
        .key("media-request-sinks");

    if sinks.is_empty() {
        return widgets::section_card(
            k,
            "Remote System Volume",
            Some("Per-sink audio levels and mute switches"),
            Some(req_btn),
            text("No remote audio sinks advertised yet. Click Request Sinks to query the peer.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap(),
        );
    }

    let mut list = col().w_full().gap(SPACE_SM);
    for sink in sinks {
        let title = sink
            .description
            .clone()
            .filter(|d| !d.trim().is_empty())
            .unwrap_or_else(|| sink.name.clone());
        let cur_pct = app
            .media_view
            .sink_volumes
            .get(&sink.name)
            .copied()
            .or(sink.volume)
            .unwrap_or(50)
            .min(100);

        let dev_mute = device_id.clone();
        let name_mute = sink.name.clone();
        let next_muted = !sink.muted;
        let mute_switch = Switch::new(sink.muted)
            .key(format!("sink-mute-{}", sink.name))
            .label(format!("Mute {title}"))
            .hide_label()
            .control_size(ControlSize::Regular)
            .disabled(!sink.enabled)
            .on_toggle(move |s: &mut HandfastApp| {
                s.send(WorkerCommand::PluginAction {
                    device_id: dev_mute.clone(),
                    action: PluginAction::RemoteVolumeMute {
                        name: name_mute.clone(),
                        muted: next_muted,
                    },
                    quiet: true,
                });
            })
            .build(k);

        let dev_vol = device_id.clone();
        let name_vol = sink.name.clone();
        let slider = Slider::new(format!("sink-slider-{}", sink.name), f32::from(cur_pct))
            .range(0.0..=100.0)
            .step(1.0)
            .label(format!("{title} volume"))
            .hide_label()
            .value_text(format!("{cur_pct}%"))
            .fill()
            .disabled(!sink.enabled)
            .on_change(move |s: &mut HandfastApp, val: f32, done: bool| {
                let pct = (val.round() as i32).clamp(0, 100) as u8;
                if done {
                    s.media_view.sink_volumes.remove(&name_vol);
                    s.send(WorkerCommand::PluginAction {
                        device_id: dev_vol.clone(),
                        action: PluginAction::RemoteVolumeSet {
                            name: name_vol.clone(),
                            volume: pct,
                        },
                        quiet: true,
                    });
                } else {
                    s.media_view.sink_volumes.insert(name_vol.clone(), pct);
                }
            })
            .build(k);

        let sink_row = col()
            .w_full()
            .padding(12.0)
            .gap(SPACE_XS)
            .radius(CARD_RADIUS)
            .fill(k.c.layer_02)
            .border(1.0, k.c.border_muted)
            .child(
                row()
                    .w_full()
                    .gap(SPACE_SM)
                    .center_y()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        text(title)
                            .font(theme::card_title_style(k))
                            .color(k.c.text_base),
                    )
                    .child(
                        row()
                            .gap(SPACE_XS)
                            .center_y()
                            .child(
                                text(if sink.muted { "Muted" } else { "Mute" })
                                    .font(k.ty.small_medium)
                                    .color(if sink.muted {
                                        k.c.warning.fg
                                    } else {
                                        k.c.text_muted
                                    }),
                            )
                            .child(mute_switch),
                    ),
            )
            .child(
                row()
                    .w_full()
                    .gap(SPACE_SM)
                    .center_y()
                    .child(col().grow(1.0).shrink().min_w(120.0).child(slider))
                    .child(
                        text(format!("{cur_pct}%"))
                            .font(k.ty.mono)
                            .color(k.c.text_base),
                    ),
            );
        list = list.child(sink_row);
    }

    widgets::section_card(
        k,
        "Remote System Volume",
        Some("Per-sink audio levels and mute switches"),
        Some(req_btn),
        list,
    )
}

fn render_commands_card(k: &Kit, device_id: &DeviceId, commands: &[RemoteCommandItem]) -> El {
    let dev_req = device_id.clone();
    let refresh_btn = Button::new("Refresh")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_REFRESH)
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::PluginAction {
                device_id: dev_req.clone(),
                action: PluginAction::RemoteCommandsList,
                quiet: false,
            });
        })
        .build(k)
        .key("media-refresh-commands");

    let edit_local_btn = Button::new("Configure Host Commands")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_SETTINGS)
        .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
            s.apply_jump(ViewJump::GoTo(NavView::Settings), tx);
        })
        .build(k)
        .key("media-configure-host-commands");

    let trailing = row()
        .gap(SPACE_XS)
        .center_y()
        .flex_wrap()
        .child(edit_local_btn)
        .child(refresh_btn);

    if commands.is_empty() {
        return widgets::section_card(
            k,
            "Remote Commands",
            Some("Trigger allowlisted commands advertised by the remote device"),
            Some(trailing),
            text("The connected peer has not advertised any remote commands. Configure commands in KDE Connect on the remote device, or click Configure Host Commands to expose commands from this Linux PC.")
                .font(k.ty.ui)
                .color(k.c.text_muted)
                .wrap(),
        );
    }

    let mut list = col().w_full().gap(SPACE_XS);
    for cmd in commands {
        let dev_run = device_id.clone();
        let key_run = cmd.key.clone();
        let run_btn = Button::new("Run")
            .variant(ButtonVariant::Submit)
            .control_size(ControlSize::Regular)
            .icon(&theme::ICON_SEND)
            .help(format!("Execute {} on remote peer", cmd.name))
            .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                s.send(WorkerCommand::PluginAction {
                    device_id: dev_run.clone(),
                    action: PluginAction::RemoteCommandRun {
                        key: key_run.clone(),
                    },
                    quiet: false,
                });
            })
            .build(k)
            .key(format!("media-run-cmd-{}", cmd.key));

        let mut details = col().grow(1.0).shrink().min_w(0.0).gap(2.0).child(
            text(cmd.name.clone())
                .font(theme::card_title_style(k))
                .color(k.c.text_base)
                .wrap(),
        );
        if !cmd.command.trim().is_empty() {
            details = details.child(
                text(cmd.command.clone())
                    .font(k.ty.mono)
                    .color(k.c.text_muted)
                    .wrap_anywhere()
                    .selectable(true),
            );
        }

        list = list.child(
            row()
                .w_full()
                .padding(10.0)
                .gap(SPACE_SM)
                .center_y()
                .justify_between()
                .radius(CARD_RADIUS)
                .fill(k.c.layer_02)
                .border(1.0, k.c.border_muted)
                .child(details)
                .child(run_btn),
        );
    }

    widgets::section_card(
        k,
        "Remote Commands",
        Some("Trigger allowlisted commands advertised by the remote device"),
        Some(trailing),
        list,
    )
}

fn render_sftp_card(app: &HandfastApp, k: &Kit, device_id: &DeviceId, tel: &DeviceTelemetry) -> El {
    let sftp = &tel.sftp;
    let status_pill = widgets::status_pill(
        k,
        if sftp.running {
            "SFTP Server Active"
        } else {
            "SFTP Stopped"
        },
        if sftp.running {
            Tone::Success
        } else {
            Tone::Neutral
        },
    );

    let dev_start = device_id.clone();
    let start_btn = Button::new("Start SFTP Browse")
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Regular)
        .icon(&glyphs::FOLDER_OPEN)
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::PluginAction {
                device_id: dev_start.clone(),
                action: PluginAction::SftpStartBrowsing,
                quiet: false,
            });
        })
        .build(k)
        .key("sftp-start-browse");

    let dev_creds = device_id.clone();
    let load_creds_btn = Button::new("Load Session Credentials")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .disabled(!sftp.running)
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::GetSftpCredentials {
                device_id: dev_creds.clone(),
            });
        })
        .build(k)
        .key("sftp-load-creds");

    let mut body = col().w_full().gap(SPACE_SM).child(
        row()
            .w_full()
            .gap(SPACE_SM)
            .center_y()
            .flex_wrap()
            .child(start_btn)
            .child(load_creds_btn),
    );

    if let Some(err) = &sftp.last_error {
        body = body.child(widgets::tinted_callout(
            k,
            Tone::Danger,
            "SFTP Error Reported by Peer",
            err,
            None,
        ));
    }

    if sftp.running {
        let host = sftp.host.as_deref().unwrap_or("<peer-ip>");
        let port = sftp.port.unwrap_or(1739);
        let user = sftp.user.as_deref().unwrap_or("kdeconnect");
        let base_uri = build_sftp_uri(user, host, port, None);

        let copy_uri_btn = CopyButton::new(base_uri.clone())
            .bind(
                &app.media_view.copy_sftp_uri_state,
                |s: &mut HandfastApp| &mut s.media_view.copy_sftp_uri_state,
            )
            .show_label(true)
            .label("Copy SFTP URI")
            .copied_label("Copied URI")
            .control_size(ControlSize::Regular)
            .build(k);

        body = body.child(
            row()
                .w_full()
                .gap(SPACE_SM)
                .center_y()
                .justify_between()
                .flex_wrap()
                .child(
                    text(format!("Endpoint: {base_uri}"))
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .selectable(true),
                )
                .child(copy_uri_btn),
        );

        if !sftp.paths.is_empty() {
            let mut roots = col().w_full().gap(SPACE_XS);
            for (idx, (display_name, remote_path)) in sftp.paths.iter().enumerate() {
                let path_uri = build_sftp_uri(user, host, port, Some(remote_path));
                let open_uri = path_uri.clone();
                let mount_btn = Button::new("Open in File Manager")
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Regular)
                    .icon(&glyphs::FOLDER_OPEN)
                    .help(format!("Open {display_name} via GIO/KIO SFTP"))
                    .on_press(move |s: &mut HandfastApp, tx: &mut Tx| {
                        if let Err(err) = tx.open_url(&open_uri) {
                            s.toasts
                                .error(format!("Cannot open SFTP URI in file manager: {err}"));
                        }
                    })
                    .build(k)
                    .key(format!("sftp-open-root-{idx}"));

                roots = roots.child(
                    row()
                        .w_full()
                        .padding(8.0)
                        .gap(SPACE_SM)
                        .center_y()
                        .justify_between()
                        .flex_wrap()
                        .radius(CONTROL_RADIUS)
                        .fill(k.c.layer_02)
                        .border(1.0, k.c.border_muted)
                        .child(
                            col()
                                .grow(1.0)
                                .shrink()
                                .min_w(0.0)
                                .child(
                                    text(display_name.clone())
                                        .font(k.ty.ui_medium)
                                        .color(k.c.text_base),
                                )
                                .child(
                                    text(path_uri)
                                        .font(k.ty.mono)
                                        .color(k.c.text_muted)
                                        .wrap_anywhere()
                                        .selectable(true),
                                ),
                        )
                        .child(mount_btn),
                );
            }
            body = body.child(roots);
        }
    }

    if let Some((cred_dev, creds)) = &app.media_view.sftp_credentials {
        if cred_dev == device_id {
            let revealed = app.media_view.reveal_sftp_password;
            let pw_display = if revealed {
                creds.password.clone()
            } else {
                "Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢Ã¢â‚¬Â¢".to_string()
            };
            let pw_copy = creds.password.clone();

            let toggle_reveal_btn = Button::new(if revealed {
                "Hide Password"
            } else {
                "Reveal Password"
            })
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Regular)
            .icon(if revealed {
                &glyphs::EYE_OFF
            } else {
                &glyphs::EYE
            })
            .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
                s.media_view.reveal_sftp_password = !s.media_view.reveal_sftp_password;
            })
            .build(k)
            .key("sftp-toggle-reveal");

            let copy_pw_btn = Button::new("Copy Password")
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .icon(&glyphs::COPY)
                .on_press(move |s: &mut HandfastApp, tx: &mut Tx| {
                    tx.copy(pw_copy.clone());
                    s.toasts
                        .info("Copied ephemeral SFTP password to clipboard.");
                })
                .build(k)
                .key("sftp-copy-pw");

            let wipe_btn = Button::new("Clear Secret")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
                    s.media_view.wipe_sftp_secret();
                })
                .build(k)
                .key("sftp-wipe-secret");

            body = body.child(widgets::code_well(
                k,
                row()
                    .w_full()
                    .gap(SPACE_SM)
                    .center_y()
                    .justify_between()
                    .flex_wrap()
                    .child(
                        text(format!(
                            "User: {}  Ã¢â‚¬Â¢  Password: {pw_display}",
                            creds.user
                        ))
                        .font(k.ty.mono)
                        .color(k.c.text_base)
                        .selectable(revealed),
                    )
                    .child(
                        row()
                            .gap(SPACE_XS)
                            .center_y()
                            .flex_wrap()
                            .child(toggle_reveal_btn)
                            .child(copy_pw_btn)
                            .child(wipe_btn),
                    ),
            ));
        }
    }

    widgets::section_card(
        k,
        "SFTP Remote Storage",
        Some("Mount phone storage in Files/Dolphin via GIO/KIO SFTP (secrets auto-wipe on hide or disconnect)"),
        Some(status_pill),
        body,
    )
}

fn filtered_contacts(app: &HandfastApp) -> Vec<(DeviceId, ContactSummary)> {
    let Some(snap) = running_snapshot(&app.state) else {
        return Vec::new();
    };
    let Some(dev) =
        resolve_active_device(snap, app.selected_device.as_ref()).filter(|d| d.connected)
    else {
        return Vec::new();
    };
    let Some(tel) = device_telemetry(snap, &dev.device_id) else {
        return Vec::new();
    };
    let needle = app
        .media_view
        .contacts_search_edit
        .text
        .trim()
        .to_ascii_lowercase();
    tel.contacts
        .contacts
        .iter()
        .filter(|c| {
            needle.is_empty()
                || c.full_name.to_ascii_lowercase().contains(&needle)
                || c.phones
                    .iter()
                    .any(|p| p.to_ascii_lowercase().contains(&needle))
                || c.emails
                    .iter()
                    .any(|e| e.to_ascii_lowercase().contains(&needle))
        })
        .map(|c| (dev.device_id.clone(), c.clone()))
        .collect()
}

fn render_virtual_contact_row(app: &HandfastApp, is_dark: bool, idx: usize) -> El {
    let k = if is_dark {
        &app.dark_kit
    } else {
        &app.light_kit
    };
    let list = filtered_contacts(app);
    let Some((dev_id, contact)) = list.get(idx).cloned() else {
        return row().h(CONTACT_ROW_HEIGHT);
    };

    let mut details = Vec::new();
    if !contact.phones.is_empty() {
        details.push(contact.phones.join(" Ã¢â‚¬Â¢ "));
    }
    if !contact.emails.is_empty() {
        details.push(contact.emails.join(" Ã¢â‚¬Â¢ "));
    }
    let subtitle = if details.is_empty() {
        format!("UID: {}", contact.uid)
    } else {
        details.join("  |  ")
    };

    let mut row_builder = ListRow::new(contact.full_name.clone())
        .key(format!("contact-row-{}", contact.uid))
        .description(subtitle);

    if let Some(primary_phone) = contact.phones.first().cloned() {
        let phone_copy = primary_phone.clone();
        let copy_btn = Button::new("Copy Phone")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Regular)
            .help(format!("Copy phone for {}", contact.full_name))
            .on_press(move |s: &mut HandfastApp, tx: &mut Tx| {
                tx.copy(phone_copy.clone());
                s.toasts.info("Copied contact phone number.");
            })
            .build(k)
            .key(format!("contact-copy-{}", contact.uid));

        let sms_btn = Button::new("Send SMS")
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Regular)
            .help(format!("Compose SMS to {}", contact.full_name))
            .on_press(move |s: &mut HandfastApp, tx: &mut Tx| {
                s.apply_jump(
                    ViewJump::ComposeSms {
                        device_id: dev_id.clone(),
                        address: primary_phone.clone(),
                    },
                    tx,
                );
            })
            .build(k)
            .key(format!("contact-sms-{}", contact.uid));

        row_builder = row_builder.trailing(copy_btn).trailing(sms_btn);
    } else if let Some(primary_email) = contact.emails.first().cloned() {
        let copy_email = Button::new("Copy Email")
            .variant(ButtonVariant::Ghost)
            .control_size(ControlSize::Regular)
            .help(format!("Copy email for {}", contact.full_name))
            .on_press(move |s: &mut HandfastApp, tx: &mut Tx| {
                tx.copy(primary_email.clone());
                s.toasts.info("Copied contact email address.");
            })
            .build(k)
            .key(format!("contact-email-{}", contact.uid));
        row_builder = row_builder.trailing(copy_email);
    }

    row_builder.build(k)
}

fn render_contacts_card(
    app: &HandfastApp,
    k: &Kit,
    device_id: &DeviceId,
    tel: &DeviceTelemetry,
) -> El {
    let visible_contacts = filtered_contacts(app);
    let visible_count = visible_contacts.len();
    let total_reported = tel.contacts.total_reported.max(tel.contacts.contacts.len());

    let dev_sync = device_id.clone();
    let sync_btn = Button::new("Sync Contacts")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_REFRESH)
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::PluginAction {
                device_id: dev_sync.clone(),
                action: PluginAction::ContactsSync,
                quiet: false,
            });
        })
        .build(k)
        .key("contacts-sync-btn");

    let trailing = row()
        .gap(SPACE_XS)
        .center_y()
        .child(widgets::status_pill(
            k,
            format!("{visible_count} / {total_reported}"),
            Tone::Neutral,
        ))
        .child(sync_btn);

    let search = TextInput::new(&app.media_view.contacts_search_edit)
        .label("Search synchronized contacts by name, phone, or email")
        .placeholder("Filter contacts by name, phone number, or emailÃ¢â‚¬Â¦")
        .width(None)
        .leading_icon(&glyphs::SEARCH)
        .on_edit(|s: &mut HandfastApp| &mut s.media_view.contacts_search_edit)
        .build(k);

    let list_well = if visible_count == 0 {
        let msg = if tel.contacts.contacts.is_empty() {
            "No vCard contacts cached from this peer yet. Click Sync Contacts to synchronize."
        } else {
            "No contacts match the active search query."
        };
        col()
            .w_full()
            .h(180.0)
            .center()
            .radius(CONTROL_RADIUS)
            .fill(k.c.bg_deep)
            .border(1.0, k.c.border_muted)
            .padding(12.0)
            .child(text(msg).font(k.ty.ui).color(k.c.text_muted).wrap())
    } else {
        let is_dark = k.dark;
        col()
            .key("contacts-scroll")
            .w_full()
            .h(280.0)
            .min_h(180.0)
            .padding(4.0)
            .radius(CONTROL_RADIUS)
            .fill(k.c.bg_deep)
            .border(1.0, k.c.border_muted)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(
                col()
                    .key("contacts-virtual-rows")
                    .role("list")
                    .label("Synchronized contacts")
                    .w_full()
                    .growth(GrowthSpec::default())
                    .virtual_rows(
                        visible_count,
                        CONTACT_ROW_HEIGHT,
                        |s: &HandfastApp, i| -> Cow<'_, str> {
                            let uid = filtered_contacts(s)
                                .get(i)
                                .map_or_else(|| i.to_string(), |(_, c)| c.uid.clone());
                            Cow::Owned(format!("contact-vrow-{uid}"))
                        },
                        move |s: &HandfastApp, i| render_virtual_contact_row(s, is_dark, i),
                    )
                    .virtual_rows_version(visible_count as u64),
            )
    };

    widgets::section_card(
        k,
        "Synchronized Contacts",
        Some("vCard 2.1/3.0/4.0 contacts with one-click clipboard copy and SMS prefill"),
        Some(trailing),
        col().w_full().gap(SPACE_SM).child(search).child(list_well),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_section_filter_and_mpris_loop_cycle_behave_deterministically() {
        for (idx, sec) in MediaSection::ALL_TABS.into_iter().enumerate() {
            assert_eq!(sec.index(), idx);
            assert_eq!(MediaSection::from_index(idx), sec);
            assert!(MediaSection::All.includes(sec));
            if sec != MediaSection::All {
                assert!(sec.includes(sec));
                assert!(!sec.includes(MediaSection::All));
            }
        }

        assert_eq!(next_mpris_loop_status(None), "Playlist");
        assert_eq!(next_mpris_loop_status(Some("None")), "Playlist");
        assert_eq!(next_mpris_loop_status(Some("Playlist")), "Track");
        assert_eq!(next_mpris_loop_status(Some("Track")), "None");
    }

    #[test]
    fn sftp_uri_builder_formats_ipv4_ipv6_and_paths_cleanly() {
        assert_eq!(
            build_sftp_uri("kdeconnect", "192.168.1.44", 1739, None),
            "sftp://kdeconnect@192.168.1.44:1739"
        );
        assert_eq!(
            build_sftp_uri(
                "kdeconnect",
                "fe80::1a2b",
                1739,
                Some("/storage/emulated/0")
            ),
            "sftp://kdeconnect@[fe80::1a2b]:1739/storage/emulated/0"
        );
    }
}
