//! View 5: MPRIS Media, System Volume, Remote Commands, SFTP & Contacts.
//!
//! Full remote-control deck for peer playback (`mprisremote`), per-sink system
//! audio (`remotesystemvolume`), remote command execution (`remotecommands`),
//! on-demand secret-isolated SFTP browsing (`sftp`), and searchable synced
//! vCard contacts (`contacts`).

use std::collections::BTreeMap;

use eframe::egui::{self, ProgressBar, RichText, ScrollArea, Slider, Ui};
use handfast_proto::DeviceId;
use handfast_runtime::{PluginAction, SftpCredentials};

use crate::gui::theme::{self, Palette, Tone, SPACE_SM, SPACE_XS};
use crate::gui::widgets::{self, ToastManager};
use crate::gui::worker::{DaemonState, WorkerCommand};

use super::{
    device_telemetry, format_duration_ms, resolve_active_device, running_snapshot, ViewJump,
};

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
    const ALL_TABS: [Self; 6] = [
        Self::All,
        Self::Mpris,
        Self::Volume,
        Self::Commands,
        Self::Sftp,
        Self::Contacts,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::All => "All Controls",
            Self::Mpris => "MPRIS Media",
            Self::Volume => "System Volume",
            Self::Commands => "Remote Commands",
            Self::Sftp => "SFTP Storage",
            Self::Contacts => "Contacts",
        }
    }

    const fn includes(self, target: Self) -> bool {
        matches!(self, Self::All) || (self as u8 == target as u8)
    }
}

/// Persistent UI state for View 5.
#[derive(Debug, Default)]
pub struct MediaViewState {
    /// Active section filter pill.
    pub section: MediaSection,
    /// Selected remote MPRIS player identifier.
    pub selected_player: Option<String>,
    /// Local slider drag drafts for MPRIS player volumes.
    pub player_volumes: BTreeMap<String, u8>,
    /// Local slider drag drafts for remote audio sink volumes.
    pub sink_volumes: BTreeMap<String, u8>,
    /// On-demand SFTP credentials fetched explicitly by user action.
    pub sftp_credentials: Option<(DeviceId, SftpCredentials)>,
    /// Whether the SFTP password text is currently unmasked on screen.
    pub reveal_sftp_password: bool,
    /// Search query for synchronized contacts.
    pub contacts_search: String,
}

/// Render View 5.
pub fn show(
    ui: &mut Ui,
    daemon_state: &DaemonState,
    selected_device: Option<&DeviceId>,
    view_state: &mut MediaViewState,
    cmds: &mut Vec<WorkerCommand>,
    toasts: &mut ToastManager,
    jump: &mut Option<ViewJump>,
) {
    let palette = Palette::for_ui(ui);

    let Some(snapshot) = running_snapshot(daemon_state) else {
        view_state.sftp_credentials = None;
        view_state.reveal_sftp_password = false;
        if widgets::empty_state_card(
            ui,
            "Daemon Not Running",
            "Start the daemon to control remote media players, audio sinks, commands, SFTP, and contacts.",
            Some("Start Daemon"),
        ) {
            cmds.push(WorkerCommand::Start);
        }
        return;
    };

    let Some(device) = resolve_active_device(snapshot, selected_device).filter(|d| d.connected)
    else {
        view_state.sftp_credentials = None;
        view_state.reveal_sftp_password = false;
        widgets::empty_state_card(
            ui,
            "No Connected Peer Selected",
            "Connect a paired device to access remote media playback, volume sinks, commands, SFTP, and contacts.",
            None,
        );
        return;
    };

    let tel = device_telemetry(snapshot, &device.device_id);
    let sftp_active = tel.is_some_and(|t| t.sftp.running);

    // Clear cached SFTP secret automatically if the user switched devices or peer SFTP stopped.
    if !sftp_active
        || view_state
            .sftp_credentials
            .as_ref()
            .is_some_and(|(id, _)| id != &device.device_id)
    {
        view_state.sftp_credentials = None;
        view_state.reveal_sftp_password = false;
    }

    // Section filter pills
    widgets::show_card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            for tab in MediaSection::ALL_TABS {
                if ui
                    .selectable_label(view_state.section == tab, tab.label())
                    .clicked()
                {
                    view_state.section = tab;
                }
            }
        });
    });

    if view_state.section.includes(MediaSection::Mpris) {
        show_mpris_card(ui, &palette, &device.device_id, tel, view_state, cmds);
    }
    if view_state.section.includes(MediaSection::Volume) {
        show_volume_card(ui, &palette, &device.device_id, tel, view_state, cmds);
    }
    if view_state.section.includes(MediaSection::Commands) {
        show_commands_card(ui, &palette, &device.device_id, tel, cmds);
    }
    if view_state.section.includes(MediaSection::Sftp) {
        show_sftp_card(
            ui,
            &palette,
            &device.device_id,
            tel,
            view_state,
            cmds,
            toasts,
        );
    }
    if view_state.section.includes(MediaSection::Contacts) {
        show_contacts_card(
            ui,
            &palette,
            &device.device_id,
            tel,
            view_state,
            cmds,
            toasts,
            jump,
        );
    }
}

fn show_mpris_card(
    ui: &mut Ui,
    palette: &Palette,
    device_id: &DeviceId,
    tel: Option<&handfast_runtime::DeviceTelemetry>,
    view_state: &mut MediaViewState,
    cmds: &mut Vec<WorkerCommand>,
) {
    let players = tel.map(|t| t.players.as_slice()).unwrap_or(&[]);

    widgets::show_card(ui, |ui| {
        widgets::card_header(
            ui,
            "MPRIS Remote Media Deck",
            Some("Control playback, seeking, and player volume on the peer"),
            |ui| {
                if ui.button("Refresh Players").clicked() {
                    cmds.push(WorkerCommand::PluginAction {
                        device_id: device_id.clone(),
                        action: PluginAction::MprisListPlayers,
                        quiet: false,
                    });
                }
            },
        );
        ui.add_space(SPACE_SM);

        if players.is_empty() {
            ui.label(theme::secondary_text(
                palette,
                "No active remote media players reported. Start music/video on your peer and click 'Refresh Players'.",
            ));
            return;
        }

        // Auto-select first player when unset or stale.
        if view_state
            .selected_player
            .as_ref()
            .is_none_or(|sel| !players.iter().any(|p| &p.player == sel))
        {
            view_state.selected_player = Some(players[0].player.clone());
        }

        ui.horizontal_wrapped(|ui| {
            ui.label(theme::secondary_text(palette, "Active Player:"));
            for p in players {
                ui.push_id(("mpris_player", &p.player), |ui| {
                    let selected = view_state.selected_player.as_deref() == Some(p.player.as_str());
                    if ui.selectable_label(selected, &p.player).clicked() {
                        view_state.selected_player = Some(p.player.clone());
                        cmds.push(WorkerCommand::PluginAction {
                            device_id: device_id.clone(),
                            action: PluginAction::MprisRequestNowPlaying {
                                player: p.player.clone(),
                            },
                            quiet: true,
                        });
                    }
                });
            }
        });

        let Some(active) = players
            .iter()
            .find(|p| Some(p.player.as_str()) == view_state.selected_player.as_deref())
        else {
            return;
        };

        ui.add_space(SPACE_SM);
        ui.horizontal(|ui| {
            widgets::status_pill(
                ui,
                if active.is_playing {
                    "Playing"
                } else {
                    "Paused"
                },
                if active.is_playing {
                    Tone::Success
                } else {
                    Tone::Neutral
                },
            );
            let title = active.title.as_deref().unwrap_or("Unknown Track");
            ui.label(theme::card_title(palette, title));
            if ui.small_button("Sync Track").clicked() {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device_id.clone(),
                    action: PluginAction::MprisRequestNowPlaying {
                        player: active.player.clone(),
                    },
                    quiet: true,
                });
            }
        });

        let meta_line = match (active.artist.as_deref(), active.album.as_deref()) {
            (Some(a), Some(b)) if !a.is_empty() && !b.is_empty() => format!("{a}  •  {b}"),
            (Some(a), _) if !a.is_empty() => a.to_string(),
            (_, Some(b)) if !b.is_empty() => b.to_string(),
            _ => String::new(),
        };
        if !meta_line.is_empty() {
            ui.label(theme::secondary_text(palette, meta_line));
        }

        // Progress bar + Seek -10s / +10s
        if active.length_ms > 0 {
            ui.add_space(SPACE_XS);
            let frac = (active.pos_ms as f32 / active.length_ms as f32).clamp(0.0, 1.0);
            let time_label = format!(
                "{} / {}",
                format_duration_ms(active.pos_ms),
                format_duration_ms(active.length_ms)
            );
            ui.add(ProgressBar::new(frac).text(time_label));
        }

        ui.add_space(SPACE_SM);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(active.can_go_previous, egui::Button::new("Prev"))
                .clicked()
            {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device_id.clone(),
                    action: PluginAction::MprisControl {
                        player: active.player.clone(),
                        action: "Previous".to_string(),
                    },
                    quiet: true,
                });
            }
            if ui
                .add_enabled(active.can_seek, egui::Button::new("-10s"))
                .clicked()
            {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device_id.clone(),
                    action: PluginAction::MprisSeek {
                        player: active.player.clone(),
                        offset_ms: -10_000,
                    },
                    quiet: true,
                });
            }
            if widgets::primary_button(ui, if active.is_playing { "Pause" } else { "Play" })
                .clicked()
            {
                let wire = if active.is_playing && active.can_pause {
                    "Pause"
                } else if !active.is_playing && active.can_play {
                    "Play"
                } else {
                    "PlayPause"
                };
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device_id.clone(),
                    action: PluginAction::MprisControl {
                        player: active.player.clone(),
                        action: wire.to_string(),
                    },
                    quiet: true,
                });
            }
            if ui.button("Stop").clicked() {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device_id.clone(),
                    action: PluginAction::MprisControl {
                        player: active.player.clone(),
                        action: "Stop".to_string(),
                    },
                    quiet: true,
                });
            }
            if ui
                .add_enabled(active.can_seek, egui::Button::new("+10s"))
                .clicked()
            {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device_id.clone(),
                    action: PluginAction::MprisSeek {
                        player: active.player.clone(),
                        offset_ms: 10_000,
                    },
                    quiet: true,
                });
            }
            if ui
                .add_enabled(active.can_go_next, egui::Button::new("Next"))
                .clicked()
            {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device_id.clone(),
                    action: PluginAction::MprisControl {
                        player: active.player.clone(),
                        action: "Next".to_string(),
                    },
                    quiet: true,
                });
            }

            ui.add_space(SPACE_SM);
            let draft_vol = view_state
                .player_volumes
                .entry(active.player.clone())
                .or_insert_with(|| active.volume.unwrap_or(80));
            let resp = ui.add(Slider::new(draft_vol, 0..=100).suffix("%").text("Vol"));
            if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device_id.clone(),
                    action: PluginAction::MprisSetVolume {
                        player: active.player.clone(),
                        volume: *draft_vol,
                    },
                    quiet: true,
                });
            } else if !resp.dragged() {
                if let Some(reported) = active.volume {
                    *draft_vol = reported;
                }
            }
        });
    });
}

fn show_volume_card(
    ui: &mut Ui,
    palette: &Palette,
    device_id: &DeviceId,
    tel: Option<&handfast_runtime::DeviceTelemetry>,
    view_state: &mut MediaViewState,
    cmds: &mut Vec<WorkerCommand>,
) {
    let sinks = tel.map(|t| t.sinks.as_slice()).unwrap_or(&[]);

    widgets::show_card(ui, |ui| {
        widgets::card_header(
            ui,
            "Remote System Audio Sinks",
            Some("Adjust per-stream or master volume and mute states on the peer"),
            |ui| {
                if ui.button("Request Sinks").clicked() {
                    cmds.push(WorkerCommand::PluginAction {
                        device_id: device_id.clone(),
                        action: PluginAction::RemoteVolumeRequestSinks,
                        quiet: false,
                    });
                }
            },
        );
        ui.add_space(SPACE_SM);

        if sinks.is_empty() {
            ui.label(theme::secondary_text(
                palette,
                "No remote audio sinks cached yet. Click 'Request Sinks' to query the peer.",
            ));
            return;
        }

        for sink in sinks {
            ui.push_id(("audio_sink", &sink.name), |ui| {
                ui.horizontal(|ui| {
                    let title = sink.description.as_deref().unwrap_or(&sink.name);
                    ui.label(theme::body_strong(palette, title));
                    let mut muted = sink.muted;
                    if ui.checkbox(&mut muted, "Mute").changed() {
                        cmds.push(WorkerCommand::PluginAction {
                            device_id: device_id.clone(),
                            action: PluginAction::RemoteVolumeMute {
                                name: sink.name.clone(),
                                muted,
                            },
                            quiet: true,
                        });
                    }
                    let draft = view_state
                        .sink_volumes
                        .entry(sink.name.clone())
                        .or_insert_with(|| sink.volume.unwrap_or(50));
                    let resp =
                        ui.add_enabled(sink.enabled, Slider::new(draft, 0..=100).suffix("%"));
                    if resp.drag_stopped() || (resp.changed() && !resp.dragged()) {
                        cmds.push(WorkerCommand::PluginAction {
                            device_id: device_id.clone(),
                            action: PluginAction::RemoteVolumeSet {
                                name: sink.name.clone(),
                                volume: *draft,
                            },
                            quiet: true,
                        });
                    } else if !resp.dragged() {
                        if let Some(v) = sink.volume {
                            *draft = v;
                        }
                    }
                });
            });
        }
    });
}

fn show_commands_card(
    ui: &mut Ui,
    palette: &Palette,
    device_id: &DeviceId,
    tel: Option<&handfast_runtime::DeviceTelemetry>,
    cmds: &mut Vec<WorkerCommand>,
) {
    let commands = tel.map(|t| t.commands.as_slice()).unwrap_or(&[]);

    widgets::show_card(ui, |ui| {
        widgets::card_header(
            ui,
            "Remote Commands",
            Some("Trigger pre-configured RunCommand entries advertised by the peer"),
            |ui| {
                if ui.button("Refresh Command List").clicked() {
                    cmds.push(WorkerCommand::PluginAction {
                        device_id: device_id.clone(),
                        action: PluginAction::RemoteCommandsList,
                        quiet: false,
                    });
                }
            },
        );
        ui.add_space(SPACE_SM);

        if commands.is_empty() {
            ui.label(theme::secondary_text(
                palette,
                "No remote commands advertised by this peer. Add commands in KDE Connect on the peer, then click 'Refresh Command List'.",
            ));
            return;
        }

        for item in commands {
            ui.push_id(("remote_cmd", &item.key), |ui| {
                ui.horizontal(|ui| {
                    ui.label(theme::body_strong(palette, &item.name));
                    if !item.command.is_empty() {
                        ui.label(theme::mono_text(palette, &item.command));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::primary_button(ui, "Run").clicked() {
                            cmds.push(WorkerCommand::PluginAction {
                                device_id: device_id.clone(),
                                action: PluginAction::RemoteCommandRun {
                                    key: item.key.clone(),
                                },
                                quiet: false,
                            });
                        }
                    });
                });
                ui.separator();
            });
        }
    });
}

fn show_sftp_card(
    ui: &mut Ui,
    palette: &Palette,
    device_id: &DeviceId,
    tel: Option<&handfast_runtime::DeviceTelemetry>,
    view_state: &mut MediaViewState,
    cmds: &mut Vec<WorkerCommand>,
    toasts: &mut ToastManager,
) {
    let sftp = tel.map(|t| &t.sftp);

    widgets::show_card(ui, |ui| {
        widgets::card_header(
            ui,
            "Remote SFTP Storage Browser",
            Some("On-demand SSHFS/SFTP session credentials (passwords never travel in background status polls)"),
            |ui| {
                if widgets::primary_button(ui, "Start SFTP Browse").clicked() {
                    cmds.push(WorkerCommand::PluginAction {
                        device_id: device_id.clone(),
                        action: PluginAction::SftpStartBrowsing,
                        quiet: false,
                    });
                }
            },
        );
        ui.add_space(SPACE_SM);

        let running = sftp.is_some_and(|s| s.running);
        ui.horizontal(|ui| {
            widgets::status_pill(
                ui,
                if running {
                    "SFTP Server Active"
                } else {
                    "Inactive"
                },
                if running {
                    Tone::Success
                } else {
                    Tone::Neutral
                },
            );
            if let Some(s) = sftp {
                if let (Some(host), Some(port), Some(user)) = (&s.host, s.port, &s.user) {
                    ui.label(theme::mono_text(
                        palette,
                        format!("sftp://{user}@{host}:{port}"),
                    ));
                }
            }
        });

        if let Some(err) = sftp.and_then(|s| s.last_error.as_deref()) {
            ui.add_space(SPACE_XS);
            ui.label(RichText::new(format!("Peer SFTP error: {err}")).color(palette.danger.fg));
        }

        if let Some(s) = sftp.filter(|s| !s.paths.is_empty()) {
            ui.add_space(SPACE_XS);
            for (label, remote_path) in &s.paths {
                ui.horizontal(|ui| {
                    ui.label(theme::secondary_text(palette, format!("{label}:")));
                    ui.label(theme::mono_text(palette, remote_path));
                });
            }
        }

        ui.add_space(SPACE_SM);
        ui.horizontal_wrapped(|ui| {
            if ui.button("Load Session Credentials").clicked() {
                cmds.push(WorkerCommand::GetSftpCredentials {
                    device_id: device_id.clone(),
                });
            }

            if let Some((_, creds)) = &view_state.sftp_credentials {
                let host = creds.host.as_deref().unwrap_or("<peer-ip>");
                let first_path = creds.paths.first().map_or("", |(_, p)| p.as_str());
                let uri = format!("sftp://{}@{host}:{}{first_path}", creds.user, creds.port);

                if ui.button("Copy SFTP URI").clicked() {
                    ui.ctx().copy_text(uri);
                    toasts.success("Copied SFTP URI to clipboard.");
                }
                if ui.button("Copy Ephemeral Password").clicked() {
                    ui.ctx().copy_text(creds.password.clone());
                    toasts.success("Copied ephemeral SFTP password to clipboard.");
                }
                let toggle_label = if view_state.reveal_sftp_password {
                    "Hide Password"
                } else {
                    "Reveal Password"
                };
                if ui.button(toggle_label).clicked() {
                    view_state.reveal_sftp_password = !view_state.reveal_sftp_password;
                }
            }
        });

        let mut clear_secret = false;
        if let Some((_, creds)) = &view_state.sftp_credentials {
            ui.add_space(SPACE_XS);
            ui.horizontal(|ui| {
                ui.label(theme::secondary_text(palette, "Ephemeral Password:"));
                let shown = if view_state.reveal_sftp_password {
                    creds.password.as_str()
                } else {
                    "••••••••••••••••"
                };
                ui.label(theme::mono_text(palette, shown));
                if ui.small_button("Clear Cached Secret").clicked() {
                    clear_secret = true;
                }
            });
        }
        if clear_secret {
            view_state.sftp_credentials = None;
            view_state.reveal_sftp_password = false;
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn show_contacts_card(
    ui: &mut Ui,
    palette: &Palette,
    device_id: &DeviceId,
    tel: Option<&handfast_runtime::DeviceTelemetry>,
    view_state: &mut MediaViewState,
    cmds: &mut Vec<WorkerCommand>,
    toasts: &mut ToastManager,
    jump: &mut Option<ViewJump>,
) {
    let contacts_tel = tel.map(|t| &t.contacts);
    let contacts = contacts_tel.map(|c| c.contacts.as_slice()).unwrap_or(&[]);
    let total_reported = contacts_tel.map_or(0, |c| c.total_reported);

    widgets::show_card(ui, |ui| {
        widgets::card_header(
            ui,
            "Synchronized Contacts",
            Some(&format!(
                "{} parsed contact cards ({total_reported} UIDs reported by peer)",
                contacts.len()
            )),
            |ui| {
                if ui.button("Sync Contacts").clicked() {
                    cmds.push(WorkerCommand::PluginAction {
                        device_id: device_id.clone(),
                        action: PluginAction::ContactsSync,
                        quiet: false,
                    });
                }
            },
        );
        ui.add_space(SPACE_SM);
        let _ = widgets::search_bar(
            ui,
            &mut view_state.contacts_search,
            "Search contacts by full name, phone number, or email...",
        );
        ui.add_space(SPACE_SM);

        let needle = view_state.contacts_search.trim().to_ascii_lowercase();
        let filtered: Vec<_> = contacts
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
            .collect();

        if filtered.is_empty() {
            ui.label(theme::secondary_text(
                palette,
                if contacts.is_empty() {
                    "No contacts synchronized yet. Click 'Sync Contacts' to pull vCards from the peer."
                } else {
                    "No contacts match your search query."
                },
            ));
            return;
        }

        ScrollArea::vertical()
            .id_salt("contacts_directory_scroll")
            .max_height(280.0)
            .show(ui, |ui| {
                for (c_idx, contact) in filtered.into_iter().enumerate() {
                    ui.push_id(("contact", &contact.uid, c_idx), |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(theme::body_strong(palette, &contact.full_name));
                            for (p_idx, phone) in contact.phones.iter().enumerate() {
                                ui.push_id(("phone", p_idx), |ui| {
                                    ui.label(theme::mono_text(palette, phone));
                                    if ui.small_button("Copy").clicked() {
                                        ui.ctx().copy_text(phone.clone());
                                        toasts.info(format!("Copied {phone}"));
                                    }
                                    if ui.small_button("Message in SMS").clicked() {
                                        *jump = Some(ViewJump::ComposeSms {
                                            device_id: device_id.clone(),
                                            address: phone.clone(),
                                        });
                                    }
                                });
                            }
                            for (e_idx, email) in contact.emails.iter().enumerate() {
                                ui.push_id(("email", e_idx), |ui| {
                                    ui.label(theme::muted_text(palette, email));
                                    if ui.small_button("Copy Email").clicked() {
                                        ui.ctx().copy_text(email.clone());
                                        toasts.info(format!("Copied {email}"));
                                    }
                                });
                            }
                        });
                        ui.separator();
                    });
                }
            });
    });
}
