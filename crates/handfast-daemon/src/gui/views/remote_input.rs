//! View 6: Remote Input, Virtual Touchpad, Keyboard, Laser Presenter & Lock.
//!
//! Drives the remote peer's cursor and scroll wheel via [`widgets::virtual_touchpad`],
//! dispatches direct UTF-8 keystrokes, modifier combinations, and KDE Connect
//! `1..=32` special keys, toggles virtual laser presentation pointer mode, and
//! locks or unlocks the remote device screen.

use std::path::Path;

use eframe::egui::{self, vec2, Slider, Ui};
use handfast_proto::DeviceId;
use handfast_runtime::{PluginAction, RemoteClickButton};

use crate::gui::prefs::{GuiPrefs, MAX_TOUCHPAD_SENSITIVITY, MIN_TOUCHPAD_SENSITIVITY};
use crate::gui::theme::{self, Palette, Tone, SPACE_SM, SPACE_XS};
use crate::gui::widgets::{self, ToastManager, TouchpadState};
use crate::gui::worker::{DaemonState, WorkerCommand};

use super::{device_telemetry, resolve_active_device, running_snapshot};

/// KDE Connect `SpecialKeysMap` (`1..=32`) button definitions.
const SPECIAL_KEYS_PRIMARY: &[(&str, i32)] = &[
    ("Esc", 14),
    ("Tab", 2),
    ("Backspace", 1),
    ("Enter", 12),
    ("Delete", 13),
    ("Home", 10),
    ("End", 11),
    ("PgUp", 8),
    ("PgDn", 9),
    ("Left", 4),
    ("Up", 5),
    ("Down", 7),
    ("Right", 6),
];

const SPECIAL_KEYS_FN: &[(&str, i32)] = &[
    ("F1", 21),
    ("F2", 22),
    ("F3", 23),
    ("F4", 24),
    ("F5", 25),
    ("F6", 26),
    ("F7", 27),
    ("F8", 28),
    ("F9", 29),
    ("F10", 30),
    ("F11", 31),
    ("F12", 32),
];

/// Persistent UI state for the Remote Input & Presentation view.
#[derive(Debug, Default)]
pub struct RemoteInputViewState {
    /// Sub-pixel accumulator state for the interactive touchpad canvas.
    pub touchpad: TouchpadState,
    /// When `true`, dragging on the touchpad sends `PresenterPointer` laser deltas
    /// instead of `RemoteMove` cursor deltas.
    pub presenter_mode: bool,
    /// Last normalized `(0..=1000, 0..=1000)` pad position used to compute presenter deltas.
    pub last_presenter_pos: Option<(i32, i32)>,
    /// Direct text input buffer for `RemoteKeyPress`.
    pub text_input: String,
    /// Sticky `Ctrl` modifier toggle.
    pub ctrl: bool,
    /// Sticky `Alt` modifier toggle.
    pub alt: bool,
    /// Sticky `Shift` modifier toggle.
    pub shift: bool,
    /// Sticky `Super` / Meta / Win modifier toggle.
    pub super_key: bool,
}

/// Render View 6.
#[allow(clippy::too_many_arguments)]
pub fn show(
    ui: &mut Ui,
    daemon_state: &DaemonState,
    selected_device: Option<&DeviceId>,
    view_state: &mut RemoteInputViewState,
    prefs: &mut GuiPrefs,
    data_dir: &Path,
    cmds: &mut Vec<WorkerCommand>,
    toasts: &mut ToastManager,
) {
    let palette = Palette::for_ui(ui);

    let Some(snapshot) = running_snapshot(daemon_state) else {
        if widgets::empty_state_card(
            ui,
            "Daemon Not Running",
            "Start the daemon to drive remote touchpad, keyboard, laser presenter, and lock controls.",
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
            "Connect a paired peer to send live mouse, keyboard, presentation, and lock commands.",
            None,
        );
        return;
    };

    let tel = device_telemetry(snapshot, &device.device_id);

    // 1. Virtual Touchpad & Laser Presenter Studio Card
    widgets::show_card(ui, |ui| {
        widgets::card_header(
            ui,
            if view_state.presenter_mode {
                "Laser Presentation Pointer Pad"
            } else {
                "Interactive Virtual Touchpad"
            },
            Some(if view_state.presenter_mode {
                "Drag across the pad to steer the remote presentation laser pointer"
            } else {
                "Sub-pixel precision trackpad emitting RemoteMove, RemoteClick, and RemoteScroll"
            }),
            |ui| {
                if view_state.presenter_mode && ui.button("Stop Laser Overlay").clicked() {
                    cmds.push(WorkerCommand::PluginAction {
                        device_id: device.device_id.clone(),
                        action: PluginAction::PresenterStop,
                        quiet: false,
                    });
                }
                if ui
                    .selectable_label(view_state.presenter_mode, "Laser Presenter")
                    .clicked()
                {
                    view_state.presenter_mode = true;
                    view_state.last_presenter_pos = None;
                }
                if ui
                    .selectable_label(!view_state.presenter_mode, "Mouse Trackpad")
                    .clicked()
                {
                    if view_state.presenter_mode {
                        cmds.push(WorkerCommand::PluginAction {
                            device_id: device.device_id.clone(),
                            action: PluginAction::PresenterStop,
                            quiet: true,
                        });
                    }
                    view_state.presenter_mode = false;
                    view_state.last_presenter_pos = None;
                }
            },
        );

        ui.add_space(SPACE_XS);
        ui.horizontal(|ui| {
            ui.label(theme::secondary_text(&palette, "Pointer Sensitivity:"));
            let slider_resp = ui.add(
                Slider::new(
                    &mut prefs.touchpad_sensitivity,
                    MIN_TOUCHPAD_SENSITIVITY..=MAX_TOUCHPAD_SENSITIVITY,
                )
                .step_by(0.05)
                .suffix("x"),
            );
            if slider_resp.drag_stopped() || (slider_resp.changed() && !slider_resp.dragged()) {
                if let Err(err) = prefs.save(data_dir) {
                    toasts.error(format!("Cannot save touchpad sensitivity: {err}"));
                }
            }
        });

        ui.add_space(SPACE_SM);
        let pad_width = ui.available_width().max(240.0);
        let pad_out = widgets::virtual_touchpad(
            ui,
            &mut view_state.touchpad,
            vec2(pad_width, 240.0),
            prefs.touchpad_sensitivity,
        );

        if view_state.presenter_mode {
            if pad_out.active {
                if let Some((mx, my)) = pad_out.normalized_milli_pos {
                    if let Some((px, py)) = view_state.last_presenter_pos {
                        let dx_milli = (mx - px).clamp(-1000, 1000);
                        let dy_milli = (my - py).clamp(-1000, 1000);
                        if dx_milli != 0 || dy_milli != 0 {
                            cmds.push(WorkerCommand::PluginAction {
                                device_id: device.device_id.clone(),
                                action: PluginAction::PresenterPointer { dx_milli, dy_milli },
                                quiet: true,
                            });
                        }
                    }
                    view_state.last_presenter_pos = Some((mx, my));
                }
            } else {
                view_state.last_presenter_pos = None;
            }
        } else {
            if let Some((dx, dy)) = pad_out.pointer_delta {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device.device_id.clone(),
                    action: PluginAction::RemoteMove { dx, dy },
                    quiet: true,
                });
            }
            if pad_out.double_click {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device.device_id.clone(),
                    action: PluginAction::RemoteClick {
                        button: RemoteClickButton::Double,
                    },
                    quiet: true,
                });
            } else if pad_out.primary_click {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device.device_id.clone(),
                    action: PluginAction::RemoteClick {
                        button: RemoteClickButton::Single,
                    },
                    quiet: true,
                });
            }
            if pad_out.secondary_click {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device.device_id.clone(),
                    action: PluginAction::RemoteClick {
                        button: RemoteClickButton::Right,
                    },
                    quiet: true,
                });
            }
            if pad_out.middle_click {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device.device_id.clone(),
                    action: PluginAction::RemoteClick {
                        button: RemoteClickButton::Middle,
                    },
                    quiet: true,
                });
            }
            if let Some((dx, dy)) = pad_out.scroll_delta {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device.device_id.clone(),
                    action: PluginAction::RemoteScroll { dx, dy },
                    quiet: true,
                });
            }
        }

        ui.add_space(SPACE_SM);

        // Explicit mouse click / hold / scroll / slide-navigation buttons
        ui.horizontal_wrapped(|ui| {
            for (label, button) in [
                ("Left Click", RemoteClickButton::Single),
                ("Double Click", RemoteClickButton::Double),
                ("Middle Click", RemoteClickButton::Middle),
                ("Right Click", RemoteClickButton::Right),
                ("Drag Hold", RemoteClickButton::Press),
                ("Release Hold", RemoteClickButton::Release),
            ] {
                if ui.button(label).clicked() {
                    cmds.push(WorkerCommand::PluginAction {
                        device_id: device.device_id.clone(),
                        action: PluginAction::RemoteClick { button },
                        quiet: true,
                    });
                }
            }
            if ui.button("Scroll Up").clicked() {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device.device_id.clone(),
                    action: PluginAction::RemoteScroll { dx: 0, dy: 3 },
                    quiet: true,
                });
            }
            if ui.button("Scroll Down").clicked() {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device.device_id.clone(),
                    action: PluginAction::RemoteScroll { dx: 0, dy: -3 },
                    quiet: true,
                });
            }
            if ui.button("Prev Slide").clicked() {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device.device_id.clone(),
                    action: PluginAction::RemoteKeyPress {
                        key: String::new(),
                        special_key: Some(8), // PageUp / Prior
                        shift: false,
                        ctrl: false,
                        alt: false,
                        super_key: false,
                    },
                    quiet: true,
                });
            }
            if widgets::primary_button(ui, "Next Slide").clicked() {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device.device_id.clone(),
                    action: PluginAction::RemoteKeyPress {
                        key: String::new(),
                        special_key: Some(9), // PageDown / Next
                        shift: false,
                        ctrl: false,
                        alt: false,
                        super_key: false,
                    },
                    quiet: true,
                });
            }
        });
    });

    // 2. Remote Keyboard & Special Key Deck
    widgets::show_card(ui, |ui| {
        widgets::card_header(
            ui,
            "Remote Keyboard & Shortcut Deck",
            Some(
                "Send typed text, modifier chords, and special keys (kdeconnect.mousepad.request)",
            ),
            |ui| {
                let kb_ready = tel.is_some_and(|t| t.remote_keyboard_ready);
                widgets::status_pill(
                    ui,
                    if kb_ready {
                        "Keyboard Echo Ready"
                    } else {
                        "Ready to Type"
                    },
                    if kb_ready { Tone::Success } else { Tone::Info },
                );
            },
        );
        ui.add_space(SPACE_SM);

        // Sticky Modifier Toggles
        ui.horizontal_wrapped(|ui| {
            ui.label(theme::secondary_text(&palette, "Modifiers:"));
            ui.toggle_value(&mut view_state.ctrl, "Ctrl");
            ui.toggle_value(&mut view_state.alt, "Alt");
            ui.toggle_value(&mut view_state.shift, "Shift");
            ui.toggle_value(&mut view_state.super_key, "Super / Win");
            if (view_state.ctrl || view_state.alt || view_state.shift || view_state.super_key)
                && ui.small_button("Reset Modifiers").clicked()
            {
                view_state.ctrl = false;
                view_state.alt = false;
                view_state.shift = false;
                view_state.super_key = false;
            }
        });

        ui.add_space(SPACE_XS);
        let mut send_text = false;
        ui.horizontal(|ui| {
            let resp = ui.add(
                egui::TextEdit::singleline(&mut view_state.text_input)
                    .hint_text("Type text or key chord character (press Enter to send)...")
                    .desired_width((ui.available_width() - 104.0).max(140.0)),
            );
            if resp.lost_focus()
                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                && !view_state.text_input.is_empty()
            {
                send_text = true;
            }
            if ui
                .add_enabled(
                    !view_state.text_input.is_empty(),
                    egui::Button::new("Send Text"),
                )
                .clicked()
            {
                send_text = true;
            }
        });
        if send_text {
            let payload = std::mem::take(&mut view_state.text_input);
            cmds.push(WorkerCommand::PluginAction {
                device_id: device.device_id.clone(),
                action: PluginAction::RemoteKeyPress {
                    key: payload,
                    special_key: None,
                    shift: view_state.shift,
                    ctrl: view_state.ctrl,
                    alt: view_state.alt,
                    super_key: view_state.super_key,
                },
                quiet: true,
            });
        }

        ui.add_space(SPACE_SM);
        ui.label(theme::muted_text(&palette, "Navigation & Editing Keys"));
        ui.horizontal_wrapped(|ui| {
            for &(label, code) in SPECIAL_KEYS_PRIMARY {
                if ui.button(label).clicked() {
                    cmds.push(WorkerCommand::PluginAction {
                        device_id: device.device_id.clone(),
                        action: PluginAction::RemoteKeyPress {
                            key: String::new(),
                            special_key: Some(code),
                            shift: view_state.shift,
                            ctrl: view_state.ctrl,
                            alt: view_state.alt,
                            super_key: view_state.super_key,
                        },
                        quiet: true,
                    });
                }
            }
        });

        ui.add_space(SPACE_XS);
        ui.label(theme::muted_text(&palette, "Function Keys (F1 – F12)"));
        ui.horizontal_wrapped(|ui| {
            for &(label, code) in SPECIAL_KEYS_FN {
                if ui.small_button(label).clicked() {
                    cmds.push(WorkerCommand::PluginAction {
                        device_id: device.device_id.clone(),
                        action: PluginAction::RemoteKeyPress {
                            key: String::new(),
                            special_key: Some(code),
                            shift: view_state.shift,
                            ctrl: view_state.ctrl,
                            alt: view_state.alt,
                            super_key: view_state.super_key,
                        },
                        quiet: true,
                    });
                }
            }
        });
    });

    // 3. Remote Peer Screen Lock Card
    widgets::show_card(ui, |ui| {
        let lock_state = tel.and_then(|t| t.peer_locked);
        widgets::card_header(
            ui,
            "Remote Device Screen Lock",
            Some("Lock or unlock the peer desktop/session via kdeconnect.lock.request"),
            |ui| {
                let (label, tone) = match lock_state {
                    Some(true) => ("Peer Locked", Tone::Warning),
                    Some(false) => ("Peer Unlocked", Tone::Success),
                    None => ("Lock State Unknown", Tone::Neutral),
                };
                widgets::status_pill(ui, label, tone);
            },
        );
        ui.add_space(SPACE_SM);
        ui.horizontal(|ui| {
            if widgets::primary_button(ui, "Lock Remote Device").clicked() {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device.device_id.clone(),
                    action: PluginAction::RemoteLock { lock: true },
                    quiet: false,
                });
            }
            if ui.button("Unlock Remote Device").clicked() {
                cmds.push(WorkerCommand::PluginAction {
                    device_id: device.device_id.clone(),
                    action: PluginAction::RemoteLock { lock: false },
                    quiet: false,
                });
            }
        });
    });
}
