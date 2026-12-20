//! View 3: Share & Drag-and-Drop Transfers â€” external file/folder/text/URL dropzone,
//! native XDG portal file & folder pickers, `Ctrl+V` quick-share clipboard, text &
//! validated URL push cards, active in-flight transfer progress with per-transfer
//! `CancelTransfer` & multi-file batch `Cancel Remaining`, and bounded 50-item history.

use handfast_proto::DeviceId;
use handfast_runtime::PluginAction;
use rune::{col, el, row, text, Align, El, TextEdit, Tx};
use rune_kit::{glyphs, Button, ButtonVariant, ControlSize, Kit, Progress, TextArea, TextInput};

use crate::control::{GuiSnapshot, TransferSummary};
use crate::gui::theme::{self, Tone, CARD_RADIUS, SPACE_MD, SPACE_SM, SPACE_XS};
use crate::gui::widgets;
use crate::gui::worker::{BatchTransferProgress, TransferHistoryItem, WorkerCommand};
use crate::gui::HandfastApp;

use super::{format_byte_size, resolve_active_device, running_snapshot, NavView, ViewJump};

/// Maximum outbound transfer entries retained in the bounded session ring.
pub const MAX_SHARE_HISTORY: usize = 50;

/// Validate whether `raw` is a non-empty `https://`, `http://`, or `mailto:` URL accepted by `ShareUrl`.
#[must_use]
pub fn is_safe_share_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.contains(char::is_whitespace) {
        return false;
    }
    (trimmed.starts_with("https://") && trimmed.len() > "https://".len())
        || (trimmed.starts_with("http://") && trimmed.len() > "http://".len())
        || (trimmed.starts_with("mailto:") && trimmed.len() > "mailto:".len())
}

/// Persistent UI state for the Share & Transfers workspace.
#[derive(Debug, Default)]
pub struct ShareViewState {
    /// Multiline text payload editor for `PluginAction::ShareText`.
    pub text_edit: TextEdit,
    /// Single-line URL payload editor for `PluginAction::ShareUrl`.
    pub url_edit: TextEdit,
    /// Whether an async native file or folder dialog is currently open.
    pub dialog_open: bool,
    /// Active multi-file batch progress (`Cancel Remaining` state).
    pub batch_progress: BatchTransferProgress,
    /// Completed transfers recorded during this GUI session (bounded to `<= 50` entries, newest last).
    pub history: Vec<TransferHistoryItem>,
    next_history_id: u64,
}

impl ShareViewState {
    /// Record a finished outbound file transfer in the bounded session history (`<= 50` entries).
    pub fn record_transfer(
        &mut self,
        device_id: DeviceId,
        file_name: String,
        outcome: Result<u64, String>,
    ) {
        self.next_history_id = self.next_history_id.wrapping_add(1);
        while self.history.len() >= MAX_SHARE_HISTORY {
            self.history.remove(0);
        }
        self.history.push(TransferHistoryItem {
            id: self.next_history_id,
            device_id,
            file_name,
            outcome,
        });
    }

    /// Populate the outbound text editor from clipboard content.
    pub fn set_text_payload(&mut self, text: impl Into<String>) {
        self.text_edit = TextEdit::new(text.into());
    }

    /// Clear the outbound text editor.
    pub fn clear_text_payload(&mut self) {
        self.text_edit = TextEdit::default();
    }

    /// Clear the outbound URL editor.
    pub fn clear_url_payload(&mut self) {
        self.url_edit = TextEdit::default();
    }
}

/// Render the Share & Transfers workspace.
#[must_use]
pub fn view(app: &HandfastApp, k: &Kit, _overlays: &mut Vec<El>) -> El {
    let Some(snapshot) = running_snapshot(&app.state) else {
        let start_btn = Button::new("Start Daemon")
            .variant(ButtonVariant::Submit)
            .on_press(|s: &mut HandfastApp, _tx: &mut Tx| s.send(WorkerCommand::Start))
            .build(k)
            .key("share-empty-start-daemon");
        return widgets::empty_state_card(
            k,
            "Daemon Not Running",
            "Start the daemon to transfer files, push clipboard snippets, or open URLs on paired devices.",
            Some(start_btn),
        );
    };

    let active_connected =
        resolve_active_device(snapshot, app.selected_device.as_ref()).filter(|d| d.connected);

    let mut stack = col().w_full().gap(SPACE_MD);

    if active_connected.is_none() {
        let open_devices = Button::new("Open Devices & Pairing")
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Regular)
            .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
                s.apply_jump(ViewJump::GoTo(NavView::Devices), tx);
            })
            .build(k)
            .key("share-open-devices-callout");
        stack = stack.child(widgets::tinted_callout(
            k,
            Tone::Warning,
            "No Connected Peer Selected",
            "Connect a paired peer in Devices & Pairing (or pick one in the top toolbar) to send files, text, or URLs. Incoming downloads still land in your Incoming Folder.",
            Some(open_devices),
        ));
    }

    let target_id = active_connected.map(|d| d.device_id.clone());
    let target_name = active_connected.map(|d| d.device_name.as_str());

    stack = stack
        .child(dropzone_and_pickers_card(
            app,
            k,
            target_id.clone(),
            target_name,
        ))
        .child(text_and_url_grid(app, k, target_id))
        .child(active_transfers_card(k, snapshot))
        .child(history_card(app, k, snapshot));

    stack
}

fn dropzone_and_pickers_card(
    app: &HandfastApp,
    k: &Kit,
    target_id: Option<DeviceId>,
    target_name: Option<&str>,
) -> El {
    let has_target = target_id.is_some();
    let hovering = app.file_drag_hover;
    let count = app.hovered_file_count.max(1);

    let accent = theme::tone_colors(k, Tone::Accent);
    let drop_border = if hovering {
        k.c.border_focus
    } else {
        k.c.border_strong
    };
    let drop_fill = if hovering { accent.bg } else { k.c.bg_deep };

    let drop_title = if hovering {
        match target_name {
            Some(peer) => format!("Release to Stream {count} Item(s) to {peer}"),
            None => format!("Drop {count} Item(s) â€” Connect a Peer First"),
        }
    } else {
        match target_name {
            Some(peer) => format!("Drop Files, Folders, Text, or URLs to Send to {peer}"),
            None => {
                "Drop Files, Folders (<= 100 Top-Level Files), Text, or URLs Anywhere".to_owned()
            }
        }
    };

    let dropzone = col()
        .w_full()
        .padding(20.0)
        .gap(SPACE_XS)
        .items_center()
        .radius(CARD_RADIUS)
        .fill(drop_fill)
        .border(if hovering { 2.0 } else { 1.0 }, drop_border)
        .border_dash(6.0, 4.0)
        .child(
            text(drop_title)
                .font(theme::card_title_style(k))
                .color(if hovering { accent.fg } else { k.c.text_base })
                .align(Align::Center)
                .wrap(),
        )
        .child(
            text(
                "Encrypted TLS 1.3 payload streaming  â€¢  Press Ctrl+V outside text fields to quick-share clipboard",
            )
            .font(k.ty.text_xsmall)
            .color(k.c.text_muted)
            .align(Align::Center)
            .wrap(),
        );

    let id_files = target_id.clone();
    let pick_files_btn = Button::new("Choose Filesâ€¦")
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_SHARE)
        .disabled(!has_target || app.share_view.dialog_open)
        .on_press(move |s: &mut HandfastApp, tx: &mut Tx| {
            if let Some(id) = &id_files {
                s.open_share_files_dialog(id.clone(), tx);
            }
        })
        .build(k)
        .key("share-choose-files");

    let id_folder = target_id;
    let pick_folder_btn = Button::new("Choose Folderâ€¦")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .icon(&glyphs::FOLDER_OPEN)
        .disabled(!has_target || app.share_view.dialog_open)
        .on_press(move |s: &mut HandfastApp, tx: &mut Tx| {
            if let Some(id) = &id_folder {
                s.open_share_folder_dialog(id.clone(), tx);
            }
        })
        .build(k)
        .key("share-choose-folder");

    let quick_clip_btn = Button::new("Quick-Share Clipboard")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .help("Share clipboard files, URL, or text immediately (Ctrl+V)")
        .disabled(!has_target)
        .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
            s.trigger_quick_share_clipboard(tx);
        })
        .build(k)
        .key("share-quick-clipboard");

    let open_incoming_btn = Button::new("Open Incoming Folder")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .icon(&glyphs::FOLDER_OPEN)
        .on_press(|s: &mut HandfastApp, tx: &mut Tx| {
            s.open_incoming_folder(tx);
        })
        .build(k)
        .key("share-open-incoming");

    let actions = row()
        .w_full()
        .gap(SPACE_SM)
        .center_y()
        .flex_wrap()
        .child(pick_files_btn)
        .child(pick_folder_btn)
        .child(quick_clip_btn)
        .child(open_incoming_btn);

    let mut body = col().w_full().gap(SPACE_SM).child(dropzone).child(actions);

    let bp = app.share_view.batch_progress;
    if bp.active && bp.total > 0 {
        let frac = (bp.completed as f32 / bp.total as f32).clamp(0.0, 1.0);
        let prog = Progress::new(Some(frac))
            .label("Multi-file batch progress")
            .show_value()
            .value_text(format!("{} / {} files", bp.completed, bp.total))
            .build(k);
        let cancel_batch_btn = Button::new("Cancel Remaining")
            .variant(ButtonVariant::Danger)
            .control_size(ControlSize::Regular)
            .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
                s.send(WorkerCommand::CancelRemainingBatch);
            })
            .build(k)
            .key("share-cancel-remaining-batch");

        body = body.child(
            row()
                .w_full()
                .gap(SPACE_SM)
                .center_y()
                .child(col().grow(1.0).shrink().min_w(0.0).child(prog))
                .child(cancel_batch_btn),
        );
    }

    widgets::section_card(
        k,
        "Files, Folders & Quick Clipboard",
        Some("Stream multiple files or top-level folder contents over pinned TLS 1.3"),
        None,
        body,
    )
}

fn dispatch_share_text(app: &mut HandfastApp) {
    let Some(device_id) = app.active_connected_device_id() else {
        app.toasts
            .warning("Connect and select a paired peer before sending text.");
        return;
    };
    let payload = app.share_view.text_edit.text.clone();
    if payload.trim().is_empty() {
        return;
    }
    app.send(WorkerCommand::PluginAction {
        device_id,
        action: PluginAction::ShareText { text: payload },
        quiet: false,
    });
    app.share_view.clear_text_payload();
}

fn dispatch_share_url(app: &mut HandfastApp) {
    let Some(device_id) = app.active_connected_device_id() else {
        app.toasts
            .warning("Connect and select a paired peer before opening a URL.");
        return;
    };
    let trimmed = app.share_view.url_edit.text.trim().to_owned();
    if !is_safe_share_url(&trimmed) {
        app.toasts
            .warning("URL must start with https://, http://, or mailto:.");
        return;
    }
    app.send(WorkerCommand::PluginAction {
        device_id,
        action: PluginAction::ShareUrl { url: trimmed },
        quiet: false,
    });
    app.share_view.clear_url_payload();
}

fn text_and_url_grid(app: &HandfastApp, k: &Kit, target_id: Option<DeviceId>) -> El {
    let has_target = target_id.is_some();
    let text_non_empty = !app.share_view.text_edit.text.trim().is_empty();

    let text_area = TextArea::new(&app.share_view.text_edit)
        .label("Text payload to send to peer")
        .placeholder("Type or paste text snippet (Ctrl+Enter to send to peer)â€¦")
        .width(None)
        .rows(4)
        .return_inserts_newline(true)
        .indent_with_tab(false)
        .on_edit(|s: &mut HandfastApp| &mut s.share_view.text_edit)
        .on_submit(|s: &mut HandfastApp, _tx: &mut Tx| {
            dispatch_share_text(s);
        })
        .build(k);

    let load_clip_btn = Button::new("Use Local Clipboard")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::ReadLocalClipboard);
        })
        .build(k)
        .key("share-load-clipboard");

    let send_text_btn = Button::new("Send Text")
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_SEND)
        .disabled(!has_target || !text_non_empty)
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            dispatch_share_text(s);
        })
        .build(k)
        .key("share-send-text");

    let clear_text_btn = Button::new("Clear")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .disabled(app.share_view.text_edit.text.is_empty())
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            s.share_view.clear_text_payload();
        })
        .build(k)
        .key("share-clear-text");

    let text_card = widgets::section_card(
        k,
        "Send Text Snippet",
        Some("Push plain text directly to the peer via kdeconnect.share.request"),
        None,
        col().w_full().gap(SPACE_SM).child(text_area).child(
            row()
                .w_full()
                .gap(SPACE_SM)
                .center_y()
                .flex_wrap()
                .child(load_clip_btn)
                .child(send_text_btn)
                .child(clear_text_btn),
        ),
    );

    let raw_url = app.share_view.url_edit.text.trim();
    let url_valid = is_safe_share_url(raw_url);
    let url_invalid = !raw_url.is_empty() && !url_valid;

    let url_input = TextInput::new(&app.share_view.url_edit)
        .label("URL to open on peer browser")
        .placeholder("https://example.com or mailto:hello@example.com")
        .width(None)
        .clear_button()
        .clear_button_label("Clear URL draft")
        .invalid(url_invalid)
        .on_edit(|s: &mut HandfastApp| &mut s.share_view.url_edit)
        .on_submit(|s: &mut HandfastApp, _tx: &mut Tx| {
            dispatch_share_url(s);
        })
        .build(k);

    let open_url_btn = Button::new("Open URL on Peer")
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_SEND)
        .disabled(!has_target || !url_valid)
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            dispatch_share_url(s);
        })
        .build(k)
        .key("share-send-url");

    let clear_url_btn = Button::new("Clear URL")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .disabled(app.share_view.url_edit.text.is_empty())
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            s.share_view.clear_url_payload();
        })
        .build(k)
        .key("share-clear-url");

    let mut url_body = col().w_full().gap(SPACE_SM).child(url_input);
    if url_invalid {
        url_body = url_body.child(
            text("Enter a valid https://, http://, or mailto: link without spaces.")
                .font(k.ty.text_xsmall)
                .color(k.c.danger.fg)
                .wrap(),
        );
    }
    url_body = url_body.child(
        row()
            .w_full()
            .gap(SPACE_SM)
            .center_y()
            .flex_wrap()
            .child(open_url_btn)
            .child(clear_url_btn),
    );

    let url_card = widgets::section_card(
        k,
        "Open Link on Peer",
        Some("Launch an https://, http://, or mailto: URI in the peer's browser"),
        None,
        url_body,
    );

    el().w_full()
        .auto_fit_columns(320.0)
        .gap(SPACE_MD)
        .child(text_card)
        .child(url_card)
}

fn active_transfers_card(k: &Kit, snapshot: &GuiSnapshot) -> El {
    let transfers = &snapshot.status.transfers;
    let badge = widgets::status_pill(
        k,
        format!("{} Active", transfers.len()),
        if transfers.is_empty() {
            Tone::Neutral
        } else {
            Tone::Info
        },
    );

    if transfers.is_empty() {
        return widgets::section_card(
            k,
            "In-Flight Payload Transfers",
            Some("Real-time inbound and outbound byte progress with per-transfer cancellation"),
            Some(badge),
            text("No active payload transfers right now.")
                .font(k.ty.ui)
                .color(k.c.text_muted),
        );
    }

    let mut list = col().w_full().gap(SPACE_SM);
    for tr in transfers {
        list = list.child(render_transfer_row(k, snapshot, tr));
    }

    widgets::section_card(
        k,
        "In-Flight Payload Transfers",
        Some("Real-time inbound and outbound byte progress with per-transfer cancellation"),
        Some(badge),
        list,
    )
}

fn render_transfer_row(k: &Kit, snapshot: &GuiSnapshot, tr: &TransferSummary) -> El {
    let (dir_label, dir_tone) = match tr.direction.as_deref() {
        Some("inbound") => ("Receiving", Tone::Info),
        Some("outbound") => ("Sending", Tone::Accent),
        _ => ("Transfer", Tone::Info),
    };
    let peer_name = snapshot
        .status
        .paired
        .iter()
        .find(|p| p.device_id == tr.device_id)
        .map_or_else(|| tr.device_id.to_string(), |p| p.device_name.clone());
    let file_title = tr
        .filename
        .clone()
        .unwrap_or_else(|| format!("Transfer #{}", tr.transfer_id));

    let (frac, val_text) = match tr.total {
        Some(total) if total > 0 => {
            let ratio = (tr.bytes as f32 / total as f32).clamp(0.0, 1.0);
            (
                Some(ratio),
                format!(
                    "{} / {} ({:.0}%)",
                    format_byte_size(tr.bytes),
                    format_byte_size(total),
                    ratio * 100.0
                ),
            )
        }
        _ => (None, format!("{} streamed", format_byte_size(tr.bytes))),
    };

    let prog = Progress::new(frac)
        .label(format!("{dir_label} {file_title}"))
        .show_value()
        .value_text(val_text)
        .build(k);

    let cancel_dev = tr.device_id.clone();
    let cancel_id = tr.transfer_id;
    let cancel_btn = Button::new("Cancel")
        .variant(ButtonVariant::Danger)
        .control_size(ControlSize::Regular)
        .help(format!("Cancel transfer {file_title}"))
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::CancelTransfer {
                device_id: cancel_dev.clone(),
                transfer_id: cancel_id,
            });
        })
        .build(k)
        .key(format!("share-cancel-tr-{cancel_id}"));

    col()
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
                        .child(widgets::status_pill(k, dir_label, dir_tone))
                        .child(
                            text(file_title)
                                .font(theme::card_title_style(k))
                                .color(k.c.text_base)
                                .shrink()
                                .truncate(),
                        )
                        .child(
                            text(format!("â€¢ {peer_name}"))
                                .font(k.ty.text_xsmall)
                                .color(k.c.text_muted)
                                .truncate(),
                        ),
                )
                .child(cancel_btn),
        )
        .child(prog)
}

fn history_card(app: &HandfastApp, k: &Kit, snapshot: &GuiSnapshot) -> El {
    let history = &app.share_view.history;
    let trailing = if history.is_empty() {
        Some(widgets::status_pill(k, "0 Completed", Tone::Neutral))
    } else {
        Some(
            Button::new("Clear History")
                .variant(ButtonVariant::Ghost)
                .control_size(ControlSize::Regular)
                .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
                    s.share_view.history.clear();
                })
                .build(k)
                .key("share-clear-history"),
        )
    };

    let body = if history.is_empty() {
        text("Completed outbound transfers from this GUI session will appear here (up to 50 recent files).")
            .font(k.ty.ui)
            .color(k.c.text_muted)
            .wrap()
    } else {
        let mut rows = col().w_full().gap(SPACE_XS);
        for item in history.iter().rev() {
            let peer_name = snapshot
                .status
                .paired
                .iter()
                .find(|p| p.device_id == item.device_id)
                .map_or_else(|| item.device_id.to_string(), |p| p.device_name.clone());
            let (pill_text, tone) = match &item.outcome {
                Ok(bytes) => (format!("Sent {}", format_byte_size(*bytes)), Tone::Success),
                Err(err) => (format!("Failed: {err}"), Tone::Danger),
            };
            rows = rows.child(
                row()
                    .w_full()
                    .padding(8.0)
                    .gap(SPACE_SM)
                    .center_y()
                    .justify_between()
                    .flex_wrap()
                    .radius(theme::CONTROL_RADIUS)
                    .fill(k.c.layer_02)
                    .border(1.0, k.c.border_muted)
                    .child(
                        row()
                            .gap(SPACE_SM)
                            .center_y()
                            .grow(1.0)
                            .shrink()
                            .min_w(0.0)
                            .child(
                                text(format!("#{}", item.id))
                                    .font(k.ty.mono)
                                    .color(k.c.text_muted),
                            )
                            .child(
                                text(item.file_name.clone())
                                    .font(k.ty.ui_medium)
                                    .color(k.c.text_base)
                                    .shrink()
                                    .truncate(),
                            )
                            .child(
                                text(format!("â†’ {peer_name}"))
                                    .font(k.ty.text_xsmall)
                                    .color(k.c.text_muted)
                                    .truncate(),
                            ),
                    )
                    .child(widgets::status_pill(k, pill_text, tone)),
            );
        }
        rows
    };

    widgets::section_card(
        k,
        "Session Outbound History",
        Some("Bounded ring of recent file transfers completed during this session"),
        trailing,
        body,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_share_url_accepts_only_http_https_and_mailto_without_spaces() {
        assert!(is_safe_share_url("https://handfast.dev/docs"));
        assert!(is_safe_share_url("  http://192.168.1.10:8080/test  "));
        assert!(is_safe_share_url("mailto:team@example.com"));

        assert!(!is_safe_share_url(""));
        assert!(!is_safe_share_url("https://"));
        assert!(!is_safe_share_url("file:///etc/passwd"));
        assert!(!is_safe_share_url("javascript:alert(1)"));
        assert!(!is_safe_share_url("https://example.com with spaces"));
    }

    #[test]
    fn share_history_ring_evicts_oldest_beyond_fifty_entries() {
        let dev = DeviceId::new("0123456789abcdef0123456789abcdef").expect("valid id");
        let mut state = ShareViewState::default();
        for idx in 0..55_u64 {
            state.record_transfer(dev.clone(), format!("file-{idx}.bin"), Ok(idx * 100));
        }
        assert_eq!(state.history.len(), MAX_SHARE_HISTORY);
        assert_eq!(state.history[0].file_name, "file-5.bin");
        assert_eq!(
            state.history[MAX_SHARE_HISTORY - 1].file_name,
            "file-54.bin"
        );
    }
}
