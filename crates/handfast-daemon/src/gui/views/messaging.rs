//! View 4: Mirrored Phone Notifications & SMS Studio â€” active notification
//! stream with remote action buttons, dismiss, and inline replies, plus a
//! two-pane SMS/MMS studio with `resolve_contact_display_name` resolution,
//! virtualized conversation threads (`El::virtual_rows`), MMS attachment
//! downloads, and a `Ctrl+Enter` composer.

use std::borrow::Cow;
use std::collections::BTreeMap;

use handfast_proto::DeviceId;
use handfast_runtime::{
    ContactSummary, DeviceTelemetry, NotificationTelemetry, PluginAction, SmsConversationSummary,
    SmsMessageItem,
};
use rune::{col, el, row, text, El, GrowthSpec, ScrollSpec, TextEdit, Tx};
use rune_kit::{
    glyphs, Button, ButtonVariant, ControlSize, Kit, ListRow, SegmentedControl, TextArea, TextInput,
};

use crate::gui::theme::{self, Tone, CARD_RADIUS, CONTROL_RADIUS, SPACE_MD, SPACE_SM, SPACE_XS};
use crate::gui::widgets;
use crate::gui::worker::WorkerCommand;
use crate::gui::HandfastApp;

use super::{device_telemetry, resolve_active_device, running_snapshot, NavView, ViewJump};

/// Fixed row height in points for virtualized SMS conversation rows.
const SMS_THREAD_ROW_HEIGHT: f32 = 64.0;

/// Sub-tab inside the Notifications & SMS workspace.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum MessagingTab {
    /// Active mirrored notifications from the peer (`kdeconnect.notification`).
    #[default]
    Notifications,
    /// SMS/MMS threads, timeline, attachments, and composer (`kdeconnect.sms.*`).
    Sms,
}

/// Persistent UI state for the Notifications & SMS workspace.
#[derive(Debug, Default)]
pub struct MessagingViewState {
    /// Currently selected sub-tab.
    pub active_tab: MessagingTab,
    /// Substring filter input for mirrored notifications.
    pub notif_search_edit: TextEdit,
    /// Per-notification inline reply drafts keyed by notification `id`.
    pub reply_edits: BTreeMap<String, TextEdit>,
    /// Currently focused inline reply notification `id` (fallback slot for dynamically keyed rows).
    pub active_reply_id: Option<String>,
    /// Shared inline reply editor when editing one notification reply at a time.
    pub active_reply_edit: TextEdit,
    /// Substring filter input for SMS conversation threads.
    pub sms_search_edit: TextEdit,
    /// Currently open SMS conversation `thread_id`.
    pub selected_thread_id: Option<i64>,
    /// Comma-separated recipient phone numbers for `PluginAction::SmsSend`.
    pub compose_addresses_edit: TextEdit,
    /// Optional numeric SIM subscription ID (`subID`).
    pub compose_sub_id_edit: TextEdit,
    /// Outbound SMS message body (`TextArea` with `.indent_with_tab(false)`).
    pub compose_body_edit: TextEdit,
}

impl MessagingViewState {
    /// Switch to the SMS tab with `address` prefilled in the recipient field.
    pub fn prefill_sms(&mut self, address: impl Into<String>) {
        self.active_tab = MessagingTab::Sms;
        self.compose_addresses_edit = TextEdit::new(address.into());
    }
}

/// Split comma/semicolon-delimited SMS recipients into non-empty trimmed phone addresses.
#[must_use]
pub fn parse_recipient_addresses(raw: &str) -> Vec<String> {
    raw.split([',', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// Parse an optional SIM subscription ID (`Ok(None)` when blank, `Err` on non-integer input).
pub fn parse_optional_sub_id(raw: &str) -> Result<Option<i64>, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    trimmed
        .parse::<i64>()
        .map(Some)
        .map_err(|_| "SIM subID must be a whole integer (or blank for default SIM)")
}

/// Format an SMS conversation's participant title using synced contact names when available.
#[must_use]
pub fn format_thread_participants(addresses: &[String], contacts: &[ContactSummary]) -> String {
    if addresses.is_empty() {
        return "Unknown Sender".to_string();
    }
    let parts: Vec<String> = addresses
        .iter()
        .map(
            |addr| match theme::resolve_contact_display_name(addr, contacts) {
                Some(name) => format!("{name} ({addr})"),
                None => addr.clone(),
            },
        )
        .collect();
    parts.join(", ")
}

/// Check whether an SMS thread matches `query` across raw addresses, resolved contact names, or snippet.
#[must_use]
pub fn thread_matches_query(
    conv: &SmsConversationSummary,
    contacts: &[ContactSummary],
    query: &str,
) -> bool {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return true;
    }
    if conv
        .snippet
        .as_deref()
        .is_some_and(|s| s.to_ascii_lowercase().contains(&needle))
    {
        return true;
    }
    conv.addresses.iter().any(|addr| {
        addr.to_ascii_lowercase().contains(&needle)
            || theme::resolve_contact_display_name(addr, contacts)
                .is_some_and(|name| name.to_ascii_lowercase().contains(&needle))
    })
}

/// Format a Unix-millisecond SMS timestamp as compact `YYYY-MM-DD HH:MM` UTC.
#[must_use]
pub fn format_unix_ms_utc(ms: i64) -> String {
    if ms <= 0 {
        return String::new();
    }
    let total_secs = ms / 1000;
    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;

    // Howard Hinnant civil-from-days algorithm (proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02} {hour:02}:{minute:02}")
}

/// Render the Notifications & SMS workspace.
#[must_use]
pub fn view(app: &HandfastApp, k: &Kit, _overlays: &mut Vec<El>) -> El {
    let Some(snapshot) = running_snapshot(&app.state) else {
        let start_btn = Button::new("Start Daemon")
            .variant(ButtonVariant::Submit)
            .on_press(|s: &mut HandfastApp, _tx: &mut Tx| s.send(WorkerCommand::Start))
            .build(k)
            .key("messaging-empty-start-daemon");
        return widgets::empty_state_card(
            k,
            "Daemon Not Running",
            "Start the daemon to mirror phone notifications and synchronize SMS threads.",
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
            .key("messaging-empty-open-devices");
        return widgets::empty_state_card(
            k,
            "No Connected Peer Selected",
            "Connect a paired phone in Devices & Pairing to view mirrored notifications and SMS threads.",
            Some(open_devices),
        );
    };

    let default_tel = DeviceTelemetry::default();
    let tel = device_telemetry(snapshot, &device.device_id).unwrap_or(&default_tel);

    let notif_label = format!("Notifications ({})", tel.notifications.len());
    let sms_label = format!("SMS & MMS ({})", tel.sms.conversations.len());
    let tab_idx = match app.messaging_view.active_tab {
        MessagingTab::Notifications => 0,
        MessagingTab::Sms => 1,
    };

    let tab_seg = SegmentedControl::new(&[&notif_label, &sms_label], Some(tab_idx))
        .key("messaging-tab-seg")
        .label("Notifications or SMS sub-tab")
        .fit()
        .on_pick(|s: &mut HandfastApp, idx: usize, _tx: &mut Tx| {
            s.messaging_view.active_tab = if idx == 1 {
                MessagingTab::Sms
            } else {
                MessagingTab::Notifications
            };
        })
        .build(k);

    let sync_notifs_id = device.device_id.clone();
    let sync_notifs_btn = Button::new("Sync Notifications")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_REFRESH)
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::PluginAction {
                device_id: sync_notifs_id.clone(),
                action: PluginAction::NotificationRequestActive,
                quiet: false,
            });
        })
        .build(k)
        .key("messaging-sync-notifs");

    let sync_sms_id = device.device_id.clone();
    let sync_sms_btn = Button::new("Sync SMS Threads")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_REFRESH)
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::PluginAction {
                device_id: sync_sms_id.clone(),
                action: PluginAction::SmsRequestConversations,
                quiet: false,
            });
        })
        .build(k)
        .key("messaging-sync-sms");

    let open_incoming_btn = Button::new("Open Downloads")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .icon(&glyphs::FOLDER_OPEN)
        .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
            s.open_incoming_folder(tx);
        })
        .build(k)
        .key("messaging-open-incoming");

    let header_bar = row()
        .w_full()
        .gap(SPACE_SM)
        .center_y()
        .justify_between()
        .flex_wrap()
        .child(tab_seg)
        .child(
            row()
                .gap(SPACE_SM)
                .center_y()
                .flex_wrap()
                .child(sync_notifs_btn)
                .child(sync_sms_btn)
                .child(open_incoming_btn),
        );

    let body = match app.messaging_view.active_tab {
        MessagingTab::Notifications => {
            render_notifications_tab(app, k, &device.device_id, &tel.notifications)
        }
        MessagingTab::Sms => render_sms_tab(app, k, &device.device_id, tel),
    };

    col().w_full().gap(SPACE_MD).child(header_bar).child(body)
}

fn render_notifications_tab(
    app: &HandfastApp,
    k: &Kit,
    device_id: &DeviceId,
    notifications: &[NotificationTelemetry],
) -> El {
    let query = app
        .messaging_view
        .notif_search_edit
        .text
        .trim()
        .to_ascii_lowercase();
    let filtered: Vec<&NotificationTelemetry> = notifications
        .iter()
        .filter(|n| {
            query.is_empty()
                || n.app_name.to_ascii_lowercase().contains(&query)
                || n.title.to_ascii_lowercase().contains(&query)
                || n.text.to_ascii_lowercase().contains(&query)
        })
        .collect();

    let search_input = TextInput::new(&app.messaging_view.notif_search_edit)
        .label("Filter mirrored phone notifications")
        .placeholder("Filter notifications by app, sender, or body textâ€¦")
        .width(None)
        .leading_icon(&glyphs::SEARCH)
        .clear_button()
        .clear_button_label("Clear notification filter")
        .on_edit(|s: &mut HandfastApp| &mut s.messaging_view.notif_search_edit)
        .build(k);

    let mut content = col().w_full().gap(SPACE_SM).child(search_input);

    if filtered.is_empty() {
        let msg = if notifications.is_empty() {
            "No active notifications mirrored from this phone right now. Click Sync Notifications to query active alerts."
        } else {
            "No mirrored notifications match the active filter."
        };
        content = content.child(text(msg).font(k.ty.ui).color(k.c.text_muted).wrap());
    } else {
        for notif in filtered {
            content = content.child(render_notification_card(app, k, device_id, notif));
        }
    }

    widgets::section_card(
        k,
        "Mirrored Phone Notifications",
        Some("Dismiss alerts, trigger remote notification actions, or send inline replies"),
        Some(widgets::status_pill(
            k,
            format!("{} Active", notifications.len()),
            if notifications.is_empty() {
                Tone::Neutral
            } else {
                Tone::Accent
            },
        )),
        content,
    )
}

fn dispatch_notification_reply(
    app: &mut HandfastApp,
    device_id: DeviceId,
    notif_id: &str,
    reply_token: String,
) {
    let message = app
        .messaging_view
        .reply_edits
        .get(notif_id)
        .map(|e| e.text.trim().to_owned())
        .unwrap_or_default();
    if message.is_empty() {
        return;
    }
    app.send(WorkerCommand::PluginAction {
        device_id,
        action: PluginAction::NotificationReply {
            request_reply_id: reply_token,
            message,
        },
        quiet: false,
    });
    app.messaging_view.reply_edits.remove(notif_id);
}

fn render_notification_card(
    app: &HandfastApp,
    k: &Kit,
    device_id: &DeviceId,
    notif: &NotificationTelemetry,
) -> El {
    let mut badges = row()
        .gap(SPACE_XS)
        .center_y()
        .flex_wrap()
        .child(widgets::status_pill(
            k,
            notif.app_name.clone(),
            Tone::Accent,
        ));
    if notif.silent {
        badges = badges.child(widgets::status_pill(k, "Silent", Tone::Neutral));
    }

    let mut top_right = row().gap(SPACE_XS).center_y();
    if notif.dismissable {
        let dev_dismiss = device_id.clone();
        let id_dismiss = notif.id.clone();
        top_right = top_right.child(
            Button::new("Dismiss")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .help(format!("Dismiss {} notification", notif.app_name))
                .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                    s.send(WorkerCommand::PluginAction {
                        device_id: dev_dismiss.clone(),
                        action: PluginAction::NotificationDismiss {
                            id: id_dismiss.clone(),
                        },
                        quiet: false,
                    });
                })
                .build(k)
                .key(format!("notif-dismiss-{}", notif.id)),
        );
    }

    let mut card = col()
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
                    row()
                        .gap(SPACE_SM)
                        .center_y()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .flex_wrap()
                        .child(badges)
                        .child(
                            text(notif.title.clone())
                                .font(theme::card_title_style(k))
                                .color(k.c.text_base)
                                .shrink()
                                .wrap(),
                        ),
                )
                .child(top_right),
        );

    if !notif.text.trim().is_empty() {
        card = card.child(
            text(notif.text.clone())
                .font(k.ty.ui)
                .color(k.c.text_base)
                .wrap()
                .selectable(true),
        );
    }

    if !notif.actions.is_empty() {
        let mut act_row = row().w_full().gap(SPACE_XS).center_y().flex_wrap();
        for (idx, act_label) in notif.actions.iter().enumerate() {
            let dev_act = device_id.clone();
            let key_act = notif.id.clone();
            let label_owned = act_label.clone();
            act_row = act_row.child(
                Button::new(act_label.clone())
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Regular)
                    .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                        s.send(WorkerCommand::PluginAction {
                            device_id: dev_act.clone(),
                            action: PluginAction::NotificationAction {
                                key: key_act.clone(),
                                action: label_owned.clone(),
                            },
                            quiet: false,
                        });
                    })
                    .build(k)
                    .key(format!("notif-act-{}-{idx}", notif.id)),
            );
        }
        card = card.child(act_row);
    }

    if let Some(reply_token) = &notif.reply_id {
        let empty_edit = TextEdit::default();
        let current_edit = app
            .messaging_view
            .reply_edits
            .get(&notif.id)
            .unwrap_or(&empty_edit);
        let can_send = !current_edit.text.trim().is_empty();

        let id_for_edit = notif.id.clone();
        let id_for_submit = notif.id.clone();
        let dev_for_submit = device_id.clone();
        let tok_for_submit = reply_token.clone();

        let reply_input = TextInput::new(current_edit)
            .label(format!("Inline reply to {}", notif.title))
            .placeholder(format!("Reply to {}â€¦", notif.title))
            .width(None)
            .on_edit(move |s: &mut HandfastApp| {
                s.messaging_view
                    .reply_edits
                    .entry(id_for_edit.clone())
                    .or_default()
            })
            .on_submit(move |s: &mut HandfastApp, _tx: &mut Tx| {
                dispatch_notification_reply(
                    s,
                    dev_for_submit.clone(),
                    &id_for_submit,
                    tok_for_submit.clone(),
                );
            })
            .build(k);

        let id_for_btn = notif.id.clone();
        let dev_for_btn = device_id.clone();
        let tok_for_btn = reply_token.clone();
        let reply_btn = Button::new("Reply")
            .variant(ButtonVariant::Submit)
            .control_size(ControlSize::Regular)
            .icon(&theme::ICON_SEND)
            .disabled(!can_send)
            .help(format!("Send reply to {}", notif.title))
            .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                dispatch_notification_reply(
                    s,
                    dev_for_btn.clone(),
                    &id_for_btn,
                    tok_for_btn.clone(),
                );
            })
            .build(k)
            .key(format!("notif-reply-btn-{}", notif.id));

        card = card.child(
            row()
                .w_full()
                .gap(SPACE_SM)
                .center_y()
                .child(col().grow(1.0).shrink().min_w(0.0).child(reply_input))
                .child(reply_btn),
        );
    }

    card
}

fn dispatch_sms_send(app: &mut HandfastApp) {
    let Some(device_id) = app.active_connected_device_id() else {
        app.toasts
            .warning("Connect and select a paired phone before sending SMS.");
        return;
    };
    let addresses = parse_recipient_addresses(&app.messaging_view.compose_addresses_edit.text);
    if addresses.is_empty() {
        app.toasts
            .warning("Enter at least one recipient phone number.");
        return;
    }
    let sub_id = match parse_optional_sub_id(&app.messaging_view.compose_sub_id_edit.text) {
        Ok(val) => val,
        Err(msg) => {
            app.toasts.warning(msg);
            return;
        }
    };
    let body = app.messaging_view.compose_body_edit.text.clone();
    if body.trim().is_empty() {
        return;
    }
    app.send(WorkerCommand::PluginAction {
        device_id,
        action: PluginAction::SmsSend {
            addresses,
            message_body: body,
            sub_id,
        },
        quiet: false,
    });
    app.messaging_view.compose_body_edit = TextEdit::default();
}

fn render_sms_tab(app: &HandfastApp, k: &Kit, device_id: &DeviceId, tel: &DeviceTelemetry) -> El {
    let composer = render_sms_composer_card(app, k);

    let contacts = &tel.contacts.contacts;
    let query = &app.messaging_view.sms_search_edit.text;
    let filtered_threads: Vec<&SmsConversationSummary> = tel
        .sms
        .conversations
        .iter()
        .filter(|c| thread_matches_query(c, contacts, query))
        .collect();

    let active_thread_id = app
        .messaging_view
        .selected_thread_id
        .filter(|sel| tel.sms.conversations.iter().any(|c| c.thread_id == *sel))
        .or_else(|| filtered_threads.first().map(|c| c.thread_id));

    let threads_pane = render_threads_pane(app, k, filtered_threads.len(), active_thread_id);
    let timeline_pane = render_timeline_pane(k, device_id, tel, active_thread_id);

    let split_grid = el()
        .w_full()
        .auto_fit_columns(320.0)
        .gap(SPACE_MD)
        .child(threads_pane)
        .child(timeline_pane);

    col()
        .w_full()
        .gap(SPACE_MD)
        .child(composer)
        .child(split_grid)
}

fn render_sms_composer_card(app: &HandfastApp, k: &Kit) -> El {
    let recipients = parse_recipient_addresses(&app.messaging_view.compose_addresses_edit.text);
    let sub_id_res = parse_optional_sub_id(&app.messaging_view.compose_sub_id_edit.text);
    let sub_id_invalid = sub_id_res.is_err();
    let body_non_empty = !app.messaging_view.compose_body_edit.text.trim().is_empty();
    let can_send = !recipients.is_empty() && !sub_id_invalid && body_non_empty;

    let addr_input = TextInput::new(&app.messaging_view.compose_addresses_edit)
        .label("SMS recipient phone numbers")
        .placeholder("Recipient phone number(s), comma-separated (e.g. +15550109999)â€¦")
        .width(None)
        .clear_button()
        .clear_button_label("Clear SMS recipients")
        .on_edit(|s: &mut HandfastApp| &mut s.messaging_view.compose_addresses_edit)
        .build(k);

    let sub_input = TextInput::new(&app.messaging_view.compose_sub_id_edit)
        .label("Optional SIM subscription ID")
        .placeholder("SIM subID (optional)")
        .width(None)
        .invalid(sub_id_invalid)
        .on_edit(|s: &mut HandfastApp| &mut s.messaging_view.compose_sub_id_edit)
        .build(k);

    let body_area = TextArea::new(&app.messaging_view.compose_body_edit)
        .label("SMS message body")
        .placeholder("Write SMS message (Ctrl+Enter to send)â€¦")
        .width(None)
        .rows(3)
        .return_inserts_newline(true)
        .indent_with_tab(false)
        .on_edit(|s: &mut HandfastApp| &mut s.messaging_view.compose_body_edit)
        .on_submit(|s: &mut HandfastApp, _tx: &mut Tx| {
            dispatch_sms_send(s);
        })
        .build(k);

    let send_btn = Button::new("Send SMS")
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_SEND)
        .disabled(!can_send)
        .help("Send SMS via paired phone (Ctrl+Enter)")
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            dispatch_sms_send(s);
        })
        .build(k)
        .key("sms-send-btn");

    let mut form = col().w_full().gap(SPACE_SM).child(
        row()
            .w_full()
            .gap(SPACE_SM)
            .center_y()
            .flex_wrap()
            .child(col().grow(2.0).min_w(220.0).child(addr_input))
            .child(col().grow(1.0).min_w(150.0).child(sub_input)),
    );

    if let Err(err_msg) = sub_id_res {
        form = form.child(
            text(err_msg)
                .font(k.ty.text_xsmall)
                .color(k.c.danger.fg)
                .wrap(),
        );
    }

    form = form.child(body_area).child(
        row()
            .w_full()
            .justify_between()
            .center_y()
            .flex_wrap()
            .gap(SPACE_SM)
            .child(
                text("Press Ctrl+Enter inside the message editor to dispatch immediately.")
                    .font(k.ty.text_xsmall)
                    .color(k.c.text_muted)
                    .wrap(),
            )
            .child(send_btn),
    );

    widgets::section_card(
        k,
        "Compose SMS",
        Some("Send single-recipient or group SMS messages over KDE Connect SMS v2"),
        None,
        form,
    )
}

fn filtered_sms_conversations(app: &HandfastApp) -> Vec<(DeviceId, SmsConversationSummary)> {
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
    let query = &app.messaging_view.sms_search_edit.text;
    tel.sms
        .conversations
        .iter()
        .filter(|c| thread_matches_query(c, &tel.contacts.contacts, query))
        .map(|c| (dev.device_id.clone(), c.clone()))
        .collect()
}

fn render_virtual_sms_thread_row(app: &HandfastApp, is_dark: bool, idx: usize) -> El {
    let k = if is_dark {
        &app.dark_kit
    } else {
        &app.light_kit
    };
    let rows = filtered_sms_conversations(app);
    let Some((dev_id, conv)) = rows.get(idx).cloned() else {
        return row().h(SMS_THREAD_ROW_HEIGHT);
    };
    let contacts: &[ContactSummary] = running_snapshot(&app.state)
        .and_then(|snap| device_telemetry(snap, &dev_id))
        .map_or(&[], |t| t.contacts.contacts.as_slice());

    let selected = app.messaging_view.selected_thread_id == Some(conv.thread_id)
        || (app.messaging_view.selected_thread_id.is_none() && idx == 0);
    let title = format_thread_participants(&conv.addresses, contacts);
    let snippet = conv
        .snippet
        .clone()
        .unwrap_or_else(|| "Tap to request conversation history".to_string());
    let addr_prefill = conv.addresses.join(", ");
    let tid = conv.thread_id;

    let mut row_builder = ListRow::new(title)
        .key(format!("sms-thread-item-{tid}"))
        .description(snippet)
        .selected(selected)
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            s.messaging_view.selected_thread_id = Some(tid);
            if !addr_prefill.is_empty() {
                s.messaging_view.compose_addresses_edit = TextEdit::new(addr_prefill.clone());
            }
            s.send(WorkerCommand::PluginAction {
                device_id: dev_id.clone(),
                action: PluginAction::SmsRequestConversation {
                    thread_id: tid,
                    range_start_timestamp_ms: None,
                    number_to_request: Some(50),
                },
                quiet: true,
            });
        });

    if let Some(unread) = conv.unread.filter(|u| *u > 0) {
        row_builder = row_builder.trailing_accessory(widgets::status_pill(
            k,
            format!("{unread} new"),
            Tone::Accent,
        ));
    } else if let Some(ts) = conv.timestamp_ms {
        row_builder = row_builder.trailing_accessory(
            text(format_unix_ms_utc(ts))
                .font(k.ty.caption())
                .color(k.c.text_muted),
        );
    }

    row_builder.build(k)
}

fn render_threads_pane(
    app: &HandfastApp,
    k: &Kit,
    visible_count: usize,
    active_thread_id: Option<i64>,
) -> El {
    let search = TextInput::new(&app.messaging_view.sms_search_edit)
        .label("Search SMS threads by contact name, phone number, or snippet")
        .placeholder("Filter threads by contact name, number, or textâ€¦")
        .width(None)
        .leading_icon(&glyphs::SEARCH)
        .clear_button()
        .clear_button_label("Clear SMS thread filter")
        .on_edit(|s: &mut HandfastApp| &mut s.messaging_view.sms_search_edit)
        .build(k);

    let list_el = if visible_count == 0 {
        col()
            .w_full()
            .h(220.0)
            .center()
            .radius(CONTROL_RADIUS)
            .fill(k.c.bg_deep)
            .border(1.0, k.c.border_muted)
            .padding(12.0)
            .child(
                text("No cached SMS conversations. Click Sync SMS Threads to fetch threads from your phone.")
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .wrap(),
            )
    } else {
        let is_dark = k.dark;
        let version = (visible_count as u64)
            .wrapping_mul(31)
            .wrapping_add(active_thread_id.unwrap_or(-1) as u64);
        col()
            .key("sms-threads-scroll")
            .w_full()
            .h(340.0)
            .min_h(200.0)
            .padding(4.0)
            .radius(CONTROL_RADIUS)
            .fill(k.c.bg_deep)
            .border(1.0, k.c.border_muted)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(
                col()
                    .key("sms-threads-virtual")
                    .role("list")
                    .label("SMS conversation threads")
                    .w_full()
                    .gap(4.0)
                    .growth(GrowthSpec::default())
                    .virtual_rows(
                        visible_count,
                        SMS_THREAD_ROW_HEIGHT,
                        |s: &HandfastApp, i| -> Cow<'_, str> {
                            let tid = filtered_sms_conversations(s)
                                .get(i)
                                .map_or(i as i64, |(_, c)| c.thread_id);
                            Cow::Owned(format!("sms-vrow-{tid}"))
                        },
                        move |s: &HandfastApp, i| render_virtual_sms_thread_row(s, is_dark, i),
                    )
                    .virtual_rows_version(version),
            )
    };

    widgets::section_card(
        k,
        "Conversations",
        Some("Contact-resolved SMS & MMS threads"),
        Some(widgets::status_pill(
            k,
            format!("{visible_count} Threads"),
            Tone::Neutral,
        )),
        col().w_full().gap(SPACE_SM).child(search).child(list_el),
    )
}

fn render_timeline_pane(
    k: &Kit,
    device_id: &DeviceId,
    tel: &DeviceTelemetry,
    active_thread_id: Option<i64>,
) -> El {
    let Some(tid) = active_thread_id else {
        return widgets::section_card(
            k,
            "Message Timeline",
            Some("Select a conversation to inspect messages and MMS attachments"),
            None,
            text("Select a thread on the left to view messages.")
                .font(k.ty.ui)
                .color(k.c.text_muted),
        );
    };

    let contacts = &tel.contacts.contacts;
    let conv_opt = tel.sms.conversations.iter().find(|c| c.thread_id == tid);
    let header_subtitle = conv_opt.map_or_else(
        || format!("Thread #{tid}"),
        |c| format_thread_participants(&c.addresses, contacts),
    );

    let dev_fetch = device_id.clone();
    let fetch_btn = Button::new("Load Latest 50")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_REFRESH)
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::PluginAction {
                device_id: dev_fetch.clone(),
                action: PluginAction::SmsRequestConversation {
                    thread_id: tid,
                    range_start_timestamp_ms: None,
                    number_to_request: Some(50),
                },
                quiet: false,
            });
        })
        .build(k)
        .key("sms-timeline-fetch-50");

    let mut messages: Vec<&SmsMessageItem> = tel
        .sms
        .messages
        .iter()
        .filter(|m| m.thread_id == tid)
        .collect();
    messages.sort_by_key(|m| (m.date_ms.unwrap_or(0), m.id.unwrap_or(0)));

    let body = if messages.is_empty() {
        col()
            .w_full()
            .h(220.0)
            .center()
            .radius(CONTROL_RADIUS)
            .fill(k.c.bg_deep)
            .border(1.0, k.c.border_muted)
            .padding(12.0)
            .child(
                text("No messages cached for this thread yet. Click Load Latest 50 to fetch from the phone.")
                    .font(k.ty.ui)
                    .color(k.c.text_muted)
                    .wrap(),
            )
    } else {
        let mut stack = col().w_full().gap(SPACE_SM);
        for (m_idx, msg) in messages.iter().enumerate() {
            stack = stack.child(render_sms_message_bubble(
                k, device_id, contacts, msg, m_idx,
            ));
        }
        col()
            .key("sms-timeline-scroll")
            .w_full()
            .h(340.0)
            .min_h(200.0)
            .padding(10.0)
            .radius(CONTROL_RADIUS)
            .fill(k.c.bg_deep)
            .border(1.0, k.c.border_muted)
            .scroll(ScrollSpec { stick_bottom: true })
            .child(stack)
    };

    widgets::section_card(
        k,
        "Message Timeline",
        Some(&header_subtitle),
        Some(fetch_btn),
        body,
    )
}

fn render_sms_message_bubble(
    k: &Kit,
    device_id: &DeviceId,
    contacts: &[ContactSummary],
    msg: &SmsMessageItem,
    m_idx: usize,
) -> El {
    let sender_label = if msg.sent {
        "You".to_string()
    } else {
        let raw_addr = msg
            .address
            .as_deref()
            .or_else(|| msg.addresses.first().map(String::as_str))
            .unwrap_or("Sender");
        match theme::resolve_contact_display_name(raw_addr, contacts) {
            Some(name) => format!("{name} ({raw_addr})"),
            None => raw_addr.to_owned(),
        }
    };

    let accent = theme::tone_colors(k, Tone::Accent);
    let bubble_fill = if msg.sent { accent.bg } else { k.c.layer_02 };
    let bubble_border = if msg.sent {
        accent.border
    } else {
        k.c.border_muted
    };

    let mut meta = row()
        .w_full()
        .gap(SPACE_SM)
        .center_y()
        .justify_between()
        .child(
            text(sender_label)
                .font(k.ty.small_medium)
                .color(if msg.sent { accent.fg } else { k.c.text_base })
                .shrink()
                .truncate(),
        );
    if let Some(ts) = msg.date_ms {
        meta = meta.child(
            text(format_unix_ms_utc(ts))
                .font(k.ty.caption())
                .color(k.c.text_muted),
        );
    }

    let mut bubble = col()
        .w_full()
        .padding(10.0)
        .gap(SPACE_XS)
        .radius(CARD_RADIUS)
        .fill(bubble_fill)
        .border(1.0, bubble_border)
        .child(meta);

    if !msg.body.is_empty() {
        bubble = bubble.child(
            text(msg.body.clone())
                .font(k.ty.ui)
                .color(k.c.text_base)
                .wrap()
                .selectable(true),
        );
    }

    if !msg.attachments.is_empty() {
        let mut att_row = row().w_full().gap(SPACE_XS).center_y().flex_wrap();
        for (a_idx, att) in msg.attachments.iter().enumerate() {
            let dev_att = device_id.clone();
            let part_id = att.part_id;
            let uid = att.unique_identifier.clone();
            let label = match &att.mime_type {
                Some(mime) => format!("Download {} ({mime})", att.unique_identifier),
                None => format!("Download {}", att.unique_identifier),
            };
            att_row = att_row.child(
                Button::new(label)
                    .variant(ButtonVariant::Outline)
                    .control_size(ControlSize::Regular)
                    .icon(&theme::ICON_SHARE)
                    .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                        s.send(WorkerCommand::PluginAction {
                            device_id: dev_att.clone(),
                            action: PluginAction::SmsRequestAttachment {
                                part_id,
                                unique_identifier: uid.clone(),
                            },
                            quiet: false,
                        });
                    })
                    .build(k)
                    .key(format!("sms-att-{m_idx}-{a_idx}-{part_id}")),
            );
        }
        bubble = bubble.child(att_row);
    }

    bubble
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_recipients_and_optional_sub_id_validate_cleanly() {
        assert_eq!(
            parse_recipient_addresses(" +15550109999, 555-010-8888 ; ; "),
            vec!["+15550109999".to_string(), "555-010-8888".to_string()]
        );
        assert!(parse_recipient_addresses("   ").is_empty());

        assert_eq!(parse_optional_sub_id("  "), Ok(None));
        assert_eq!(parse_optional_sub_id(" 2 "), Ok(Some(2)));
        assert!(parse_optional_sub_id("sim-a").is_err());
    }

    #[test]
    fn contact_aware_thread_formatting_and_search_match_synced_names() {
        let contacts = vec![ContactSummary {
            uid: "u1".to_string(),
            full_name: "Alice Johnson".to_string(),
            phones: vec!["+1 (555) 010-9999".to_string()],
            emails: Vec::new(),
        }];
        let conv = SmsConversationSummary {
            thread_id: 42,
            addresses: vec!["5550109999".to_string()],
            last_message_id: Some(1),
            snippet: Some("Lunch tomorrow?".to_string()),
            timestamp_ms: Some(1_700_000_000_000),
            unread: Some(1),
        };

        assert_eq!(
            format_thread_participants(&conv.addresses, &contacts),
            "Alice Johnson (5550109999)"
        );
        assert!(thread_matches_query(&conv, &contacts, "alice"));
        assert!(thread_matches_query(&conv, &contacts, "0109999"));
        assert!(thread_matches_query(&conv, &contacts, "tomorrow"));
        assert!(!thread_matches_query(&conv, &contacts, "charlie"));

        let mut state = MessagingViewState::default();
        state.prefill_sms("+15550109999");
        assert_eq!(state.active_tab, MessagingTab::Sms);
        assert_eq!(state.compose_addresses_edit.text, "+15550109999");
        assert_eq!(format_unix_ms_utc(1_700_000_000_000), "2023-11-14 22:13");
    }
}
