//! View 4: Mirrored Phone Notifications & SMS Messaging Studio.
//!
//! Combines a live mirrored-notification center (search, dismiss, remote action
//! buttons, and inline reply composer) with a two-pane SMS/MMS conversation
//! browser, attachment downloader, and protocol v2 SMS composer.

use std::collections::BTreeMap;

use eframe::egui::{self, CornerRadius, Frame, Margin, RichText, ScrollArea, Stroke, Ui};
use handfast_proto::DeviceId;
use handfast_runtime::PluginAction;

use crate::gui::theme::{self, Palette, Tone, SPACE_MD, SPACE_SM, SPACE_XS};
use crate::gui::widgets;
use crate::gui::worker::{DaemonState, WorkerCommand};

use super::{device_telemetry, resolve_active_device, running_snapshot};

/// Sub-tab inside the Notifications & SMS view.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum MessagingTab {
    /// Active mirrored notifications from the peer (`kdeconnect.notification`).
    #[default]
    Notifications,
    /// SMS/MMS threads, timeline, attachments, and composer (`kdeconnect.sms.*`).
    Sms,
}

/// Persistent UI state for the Notifications & SMS view.
#[derive(Debug, Default)]
pub struct MessagingViewState {
    /// Currently selected sub-tab.
    pub active_tab: MessagingTab,
    /// Substring filter for mirrored notifications.
    pub notif_search: String,
    /// Per-notification inline reply drafts keyed by notification `id`.
    pub reply_drafts: BTreeMap<String, String>,
    /// Substring filter for SMS conversation threads.
    pub sms_search: String,
    /// Currently open SMS conversation `thread_id`.
    pub selected_thread_id: Option<i64>,
    /// Comma-separated recipient phone numbers for `PluginAction::SmsSend`.
    pub compose_addresses: String,
    /// Optional numeric SIM subscription ID (`subID`).
    pub compose_sub_id: String,
    /// Outbound SMS message body.
    pub compose_body: String,
}

/// Render the Notifications & SMS view.
pub fn show(
    ui: &mut Ui,
    daemon_state: &DaemonState,
    selected_device: Option<&DeviceId>,
    view_state: &mut MessagingViewState,
    cmds: &mut Vec<WorkerCommand>,
) {
    let palette = Palette::for_ui(ui);

    let Some(snapshot) = running_snapshot(daemon_state) else {
        if widgets::empty_state_card(
            ui,
            "Daemon Not Running",
            "Start the daemon to mirror phone notifications and synchronize SMS threads.",
            Some("Start Daemon"),
        ) {
            cmds.push(WorkerCommand::Start);
        }
        return;
    };

    let Some(device) = resolve_active_device(snapshot, selected_device).filter(|d| d.connected)
    else {
        widgets::empty_state_card(
            ui,
            "No Connected Peer Selected",
            "Connect a paired phone in Devices & Pairing to view mirrored notifications and SMS threads.",
            None,
        );
        return;
    };

    let telemetry = device_telemetry(snapshot, &device.device_id);
    let notif_count = telemetry.map_or(0, |t| t.notifications.len());
    let thread_count = telemetry.map_or(0, |t| t.sms.conversations.len());

    // Sub-tab switcher bar
    widgets::show_card(ui, |ui| {
        ui.horizontal(|ui| {
            let notif_label = format!("Mirrored Notifications ({notif_count})");
            let sms_label = format!("SMS & Messaging ({thread_count})");

            if ui
                .selectable_label(
                    view_state.active_tab == MessagingTab::Notifications,
                    RichText::new(notif_label).strong(),
                )
                .clicked()
            {
                view_state.active_tab = MessagingTab::Notifications;
            }
            if ui
                .selectable_label(
                    view_state.active_tab == MessagingTab::Sms,
                    RichText::new(sms_label).strong(),
                )
                .clicked()
            {
                view_state.active_tab = MessagingTab::Sms;
            }

            ui.with_layout(
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| match view_state.active_tab {
                    MessagingTab::Notifications => {
                        if ui.button("Refresh Active Notifications").clicked() {
                            cmds.push(WorkerCommand::PluginAction {
                                device_id: device.device_id.clone(),
                                action: PluginAction::NotificationRequestActive,
                                quiet: false,
                            });
                        }
                    }
                    MessagingTab::Sms => {
                        if ui.button("Sync SMS Threads").clicked() {
                            cmds.push(WorkerCommand::PluginAction {
                                device_id: device.device_id.clone(),
                                action: PluginAction::SmsRequestConversations,
                                quiet: false,
                            });
                        }
                    }
                },
            );
        });
    });

    match view_state.active_tab {
        MessagingTab::Notifications => {
            show_notifications_tab(ui, &palette, &device.device_id, telemetry, view_state, cmds);
        }
        MessagingTab::Sms => {
            show_sms_tab(ui, &palette, &device.device_id, telemetry, view_state, cmds);
        }
    }
}

fn show_notifications_tab(
    ui: &mut Ui,
    palette: &Palette,
    device_id: &DeviceId,
    telemetry: Option<&handfast_runtime::DeviceTelemetry>,
    view_state: &mut MessagingViewState,
    cmds: &mut Vec<WorkerCommand>,
) {
    widgets::show_card(ui, |ui| {
        let _ = widgets::search_bar(
            ui,
            &mut view_state.notif_search,
            "Filter notifications by app, title, or content...",
        );
    });

    let notifications = telemetry.map(|t| t.notifications.as_slice()).unwrap_or(&[]);
    let needle = view_state.notif_search.trim().to_ascii_lowercase();
    let filtered: Vec<_> = notifications
        .iter()
        .filter(|n| {
            needle.is_empty()
                || n.app_name.to_ascii_lowercase().contains(&needle)
                || n.title.to_ascii_lowercase().contains(&needle)
                || n.text.to_ascii_lowercase().contains(&needle)
        })
        .collect();

    if filtered.is_empty() {
        if widgets::empty_state_card(
            ui,
            if notifications.is_empty() {
                "No Active Mirrored Notifications"
            } else {
                "No Matching Notifications"
            },
            "Click 'Refresh Active Notifications' to query current alerts from your phone.",
            Some("Request Active Notifications"),
        ) {
            cmds.push(WorkerCommand::PluginAction {
                device_id: device_id.clone(),
                action: PluginAction::NotificationRequestActive,
                quiet: false,
            });
        }
        return;
    }

    for notif in filtered {
        ui.push_id(("notif", &notif.id), |ui| {
            widgets::show_card(ui, |ui| {
                widgets::card_header(ui, &notif.title, None, |ui| {
                    if notif.dismissable && widgets::danger_button(ui, "Dismiss").clicked() {
                        cmds.push(WorkerCommand::PluginAction {
                            device_id: device_id.clone(),
                            action: PluginAction::NotificationDismiss {
                                id: notif.id.clone(),
                            },
                            quiet: false,
                        });
                    }
                    if notif.silent {
                        widgets::status_pill(ui, "Silent", Tone::Neutral);
                    }
                    if !notif.app_name.is_empty() {
                        widgets::status_pill(ui, &notif.app_name, Tone::Info);
                    }
                });

                if !notif.text.is_empty() {
                    ui.add_space(SPACE_XS);
                    ui.label(RichText::new(&notif.text).color(palette.text_primary));
                }

                if !notif.actions.is_empty() {
                    ui.add_space(SPACE_SM);
                    ui.horizontal_wrapped(|ui| {
                        for (act_idx, action_name) in notif.actions.iter().enumerate() {
                            ui.push_id(("notif_action", act_idx), |ui| {
                                if ui.button(action_name).clicked() {
                                    cmds.push(WorkerCommand::PluginAction {
                                        device_id: device_id.clone(),
                                        action: PluginAction::NotificationAction {
                                            key: notif.id.clone(),
                                            action: action_name.clone(),
                                        },
                                        quiet: false,
                                    });
                                }
                            });
                        }
                    });
                }

                if let Some(reply_id) = &notif.reply_id {
                    ui.add_space(SPACE_SM);
                    let draft = view_state.reply_drafts.entry(notif.id.clone()).or_default();
                    let mut send_reply = false;
                    ui.horizontal(|ui| {
                        let resp = ui.add(
                            egui::TextEdit::singleline(draft)
                                .hint_text("Write an inline reply...")
                                .desired_width((ui.available_width() - 96.0).max(120.0)),
                        );
                        if resp.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                            && !draft.trim().is_empty()
                        {
                            send_reply = true;
                        }
                        if ui
                            .add_enabled(!draft.trim().is_empty(), egui::Button::new("Send Reply"))
                            .clicked()
                        {
                            send_reply = true;
                        }
                    });
                    if send_reply {
                        let msg = draft.trim().to_string();
                        draft.clear();
                        cmds.push(WorkerCommand::PluginAction {
                            device_id: device_id.clone(),
                            action: PluginAction::NotificationReply {
                                request_reply_id: reply_id.clone(),
                                message: msg,
                            },
                            quiet: false,
                        });
                    }
                }
            });
        });
    }
}

fn show_sms_tab(
    ui: &mut Ui,
    palette: &Palette,
    device_id: &DeviceId,
    telemetry: Option<&handfast_runtime::DeviceTelemetry>,
    view_state: &mut MessagingViewState,
    cmds: &mut Vec<WorkerCommand>,
) {
    let conversations = telemetry
        .map(|t| t.sms.conversations.as_slice())
        .unwrap_or(&[]);
    let messages = telemetry.map(|t| t.sms.messages.as_slice()).unwrap_or(&[]);

    // Compose / Send SMS Card at top for instant accessibility
    widgets::show_card(ui, |ui| {
        widgets::card_header(
            ui,
            "Compose & Send SMS",
            Some("Dispatches protocol v2 kdeconnect.sms.request"),
            |_| {},
        );
        ui.add_space(SPACE_SM);
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::secondary_text(palette, "Recipient(s):"));
            ui.add(
                egui::TextEdit::singleline(&mut view_state.compose_addresses)
                    .hint_text("+15551234567 (comma-separated for group MMS)")
                    .desired_width(280.0),
            );
            ui.label(theme::secondary_text(palette, "SIM subID:"));
            ui.add(
                egui::TextEdit::singleline(&mut view_state.compose_sub_id)
                    .hint_text("Auto")
                    .desired_width(72.0),
            );
        });
        ui.add_space(SPACE_XS);
        ui.add(
            egui::TextEdit::multiline(&mut view_state.compose_body)
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .hint_text("Type SMS message body..."),
        );
        ui.add_space(SPACE_XS);
        let addresses: Vec<String> = view_state
            .compose_addresses
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let parsed_sub_id = if view_state.compose_sub_id.trim().is_empty() {
            Ok(None)
        } else {
            view_state.compose_sub_id.trim().parse::<i64>().map(Some)
        };
        let can_send = !addresses.is_empty()
            && !view_state.compose_body.trim().is_empty()
            && parsed_sub_id.is_ok();

        ui.horizontal(|ui| {
            if ui
                .add_enabled(can_send, egui::Button::new("Send SMS"))
                .clicked()
            {
                if let Ok(sub_id) = parsed_sub_id {
                    cmds.push(WorkerCommand::PluginAction {
                        device_id: device_id.clone(),
                        action: PluginAction::SmsSend {
                            addresses,
                            message_body: view_state.compose_body.trim().to_string(),
                            sub_id,
                        },
                        quiet: false,
                    });
                    view_state.compose_body.clear();
                }
            }
            if parsed_sub_id.is_err() {
                ui.label(
                    RichText::new("SIM subID must be an integer or blank")
                        .size(11.5)
                        .color(palette.danger.fg),
                );
            }
        });
    });

    ui.add_space(SPACE_XS);

    // Two-pane Thread List + Active Conversation Timeline
    ui.columns(2, |cols| {
        // Left Pane: Thread List
        widgets::show_card(&mut cols[0], |ui| {
            widgets::card_header(
                ui,
                "Conversations",
                Some("Select a thread to load messages"),
                |ui| {
                    if ui.small_button("Sync").clicked() {
                        cmds.push(WorkerCommand::PluginAction {
                            device_id: device_id.clone(),
                            action: PluginAction::SmsRequestConversations,
                            quiet: false,
                        });
                    }
                },
            );
            ui.add_space(SPACE_XS);
            let _ = widgets::search_bar(
                ui,
                &mut view_state.sms_search,
                "Filter threads by phone or text...",
            );
            ui.add_space(SPACE_SM);

            let needle = view_state.sms_search.trim().to_ascii_lowercase();
            let filtered_threads: Vec<_> = conversations
                .iter()
                .filter(|c| {
                    needle.is_empty()
                        || c.addresses
                            .iter()
                            .any(|a| a.to_ascii_lowercase().contains(&needle))
                        || c.snippet
                            .as_deref()
                            .is_some_and(|s| s.to_ascii_lowercase().contains(&needle))
                })
                .collect();

            if filtered_threads.is_empty() {
                ui.label(theme::secondary_text(
                    palette,
                    "No cached conversations. Click 'Sync SMS Threads' to fetch from your phone.",
                ));
            } else {
                ScrollArea::vertical()
                    .id_salt("sms_threads_scroll")
                    .max_height(360.0)
                    .show(ui, |ui| {
                        for conv in filtered_threads {
                            ui.push_id(("sms_thread", conv.thread_id), |ui| {
                                let is_selected =
                                    view_state.selected_thread_id == Some(conv.thread_id);
                                let title = if conv.addresses.is_empty() {
                                    format!("Thread #{}", conv.thread_id)
                                } else {
                                    conv.addresses.join(", ")
                                };
                                let fill = if is_selected {
                                    palette.accent_muted
                                } else {
                                    palette.bg_subtle
                                };
                                let stroke = if is_selected {
                                    Stroke::new(1.0, palette.border_focus)
                                } else {
                                    Stroke::new(1.0, palette.border_subtle)
                                };

                                let resp = Frame::new()
                                    .fill(fill)
                                    .stroke(stroke)
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Margin::same(10))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            ui.label(theme::body_strong(palette, &title));
                                            if let Some(unread) = conv.unread.filter(|u| *u > 0) {
                                                widgets::status_pill(
                                                    ui,
                                                    &format!("{unread} new"),
                                                    Tone::Accent,
                                                );
                                            }
                                        });
                                        if let Some(snippet) = &conv.snippet {
                                            ui.label(theme::muted_text(palette, snippet));
                                        }
                                    })
                                    .response
                                    .interact(egui::Sense::click());

                                if resp.clicked() {
                                    view_state.selected_thread_id = Some(conv.thread_id);
                                    if !conv.addresses.is_empty() {
                                        view_state.compose_addresses = conv.addresses.join(", ");
                                    }
                                    cmds.push(WorkerCommand::PluginAction {
                                        device_id: device_id.clone(),
                                        action: PluginAction::SmsRequestConversation {
                                            thread_id: conv.thread_id,
                                            range_start_timestamp_ms: None,
                                            number_to_request: Some(50),
                                        },
                                        quiet: true,
                                    });
                                }
                                ui.add_space(SPACE_XS);
                            });
                        }
                    });
            }
        });

        // Right Pane: Selected Thread Timeline
        widgets::show_card(&mut cols[1], |ui| {
            let Some(thread_id) = view_state.selected_thread_id else {
                ui.label(theme::card_title(palette, "Message Timeline"));
                ui.add_space(SPACE_MD);
                ui.label(theme::secondary_text(
                    palette,
                    "Select a conversation on the left to read messages and download MMS attachments.",
                ));
                return;
            };

            widgets::card_header(
                ui,
                &format!("Thread #{thread_id}"),
                Some("Cached SMS & MMS timeline"),
                |ui| {
                    if ui.small_button("Load Messages").clicked() {
                        cmds.push(WorkerCommand::PluginAction {
                            device_id: device_id.clone(),
                            action: PluginAction::SmsRequestConversation {
                                thread_id,
                                range_start_timestamp_ms: None,
                                number_to_request: Some(50),
                            },
                            quiet: false,
                        });
                    }
                },
            );
            ui.add_space(SPACE_SM);

            let thread_msgs: Vec<_> = messages
                .iter()
                .filter(|m| m.thread_id == thread_id)
                .collect();

            if thread_msgs.is_empty() {
                ui.label(theme::secondary_text(
                    palette,
                    "Waiting for peer to deliver messages for this thread (or click 'Load Messages').",
                ));
            } else {
                ScrollArea::vertical()
                    .id_salt(("sms_timeline_scroll", thread_id))
                    .max_height(380.0)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for (msg_idx, msg) in thread_msgs.into_iter().enumerate() {
                            ui.push_id(("sms_msg", msg.id, msg.date_ms, msg_idx), |ui| {
                                let bubble_fill = if msg.sent {
                                    palette.accent_muted
                                } else {
                                    palette.bg_subtle
                                };
                                let bubble_border = if msg.sent {
                                    palette.border_focus
                                } else {
                                    palette.border_subtle
                                };
                                Frame::new()
                                    .fill(bubble_fill)
                                    .stroke(Stroke::new(1.0, bubble_border))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(Margin::same(10))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            let who = if msg.sent {
                                                "You"
                                            } else {
                                                msg.address.as_deref().unwrap_or("Peer")
                                            };
                                            ui.label(theme::muted_text(palette, who));
                                        });
                                        if !msg.body.is_empty() {
                                            ui.label(
                                                RichText::new(&msg.body)
                                                    .color(palette.text_primary),
                                            );
                                        }
                                        if !msg.attachments.is_empty() {
                                            ui.add_space(SPACE_XS);
                                            ui.horizontal_wrapped(|ui| {
                                                for (att_idx, att) in
                                                    msg.attachments.iter().enumerate()
                                                {
                                                    ui.push_id(
                                                        (
                                                            "sms_att",
                                                            att.part_id,
                                                            &att.unique_identifier,
                                                            att_idx,
                                                        ),
                                                        |ui| {
                                                            let mime = att
                                                                .mime_type
                                                                .as_deref()
                                                                .unwrap_or("attachment");
                                                            let btn_label = format!(
                                                                "Download {} ({mime})",
                                                                att.unique_identifier
                                                            );
                                                            if ui.small_button(btn_label).clicked()
                                                            {
                                                                cmds.push(
                                                                    WorkerCommand::PluginAction {
                                                                        device_id: device_id
                                                                            .clone(),
                                                                        action: PluginAction::SmsRequestAttachment {
                                                                            part_id: att.part_id,
                                                                            unique_identifier: att
                                                                                .unique_identifier
                                                                                .clone(),
                                                                        },
                                                                        quiet: false,
                                                                    },
                                                                );
                                                            }
                                                        },
                                                    );
                                                }
                                            });
                                        }
                                    });
                                ui.add_space(SPACE_XS);
                            });
                        }
                    });
            }
        });
    });
}
