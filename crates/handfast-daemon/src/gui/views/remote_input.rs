//! View 6: Remote Input, Virtual Touchpad, Keyboard, Laser Presenter & Lock â€”
//! sub-pixel-accumulating virtual touchpad & normalized `[-1000..1000]` laser
//! presenter canvas, pointer sensitivity slider, mouse buttons/hold/scroll,
//! slide remote, remote keyboard with sticky `Ctrl`/`Alt`/`Shift`/`Super`
//! modifiers & `SpecialKeysMap` (`1..=32`), BigScreen TV D-pad, and peer lock.

use handfast_proto::DeviceId;
use handfast_runtime::{DeviceTelemetry, PluginAction, RemoteClickButton};
use rune::{col, el, row, text, El, TextEdit, Tx};
use rune_kit::{
    glyphs, Button, ButtonVariant, ControlSize, Kit, SegmentedControl, Slider, TextInput,
};

use crate::gui::prefs::{MAX_TOUCHPAD_SENSITIVITY, MIN_TOUCHPAD_SENSITIVITY};
use crate::gui::theme::{self, Tone, SPACE_MD, SPACE_SM, SPACE_XS};
use crate::gui::widgets::{self, TouchpadEvent, TouchpadState};
use crate::gui::worker::WorkerCommand;
use crate::gui::HandfastApp;

use super::{device_telemetry, resolve_active_device, running_snapshot, NavView, ViewJump};

/// KDE Connect `SpecialKeysMap` (`1..=32`) primary navigation/editing button definitions.
pub const SPECIAL_KEYS_PRIMARY: &[(&str, i32)] = &[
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

/// KDE Connect `SpecialKeysMap` (`21..=32`) function key definitions.
pub const SPECIAL_KEYS_FN: &[(&str, i32)] = &[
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

/// Persistent UI state for the Remote Input & Presentation workspace.
#[derive(Debug, Default)]
pub struct RemoteInputViewState {
    /// Sub-pixel accumulator state for the interactive touchpad canvas.
    pub touchpad: TouchpadState,
    /// When `true`, dragging on the touchpad sends `PresenterPointer` laser deltas
    /// instead of `RemoteMove` cursor deltas.
    pub presenter_mode: bool,
    /// Direct text input buffer for `RemoteKeyPress`.
    pub text_input_edit: TextEdit,
    /// Sticky `Ctrl` modifier toggle.
    pub ctrl: bool,
    /// Sticky `Alt` modifier toggle.
    pub alt: bool,
    /// Sticky `Shift` modifier toggle.
    pub shift: bool,
    /// Sticky `Super` / Meta / Win modifier toggle.
    pub super_key: bool,
}

impl RemoteInputViewState {
    /// Reset all sticky modifier toggles.
    pub fn reset_modifiers(&mut self) {
        self.ctrl = false;
        self.alt = false;
        self.shift = false;
        self.super_key = false;
    }

    /// Return `true` when at least one sticky modifier toggle is engaged.
    #[must_use]
    pub const fn any_modifier_active(&self) -> bool {
        self.ctrl || self.alt || self.shift || self.super_key
    }

    /// Map a [`TouchpadEvent`] into the corresponding [`PluginAction`].
    #[must_use]
    pub const fn map_touchpad_event(event: TouchpadEvent) -> PluginAction {
        match event {
            TouchpadEvent::Move { dx, dy } => PluginAction::RemoteMove { dx, dy },
            TouchpadEvent::Presenter { dx_milli, dy_milli } => {
                PluginAction::PresenterPointer { dx_milli, dy_milli }
            }
            TouchpadEvent::PrimaryClick => PluginAction::RemoteClick {
                button: RemoteClickButton::Single,
            },
            TouchpadEvent::DoubleClick => PluginAction::RemoteClick {
                button: RemoteClickButton::Double,
            },
            TouchpadEvent::SecondaryClick => PluginAction::RemoteClick {
                button: RemoteClickButton::Right,
            },
            TouchpadEvent::MiddleClick => PluginAction::RemoteClick {
                button: RemoteClickButton::Middle,
            },
        }
    }
}

/// Render View 6.
#[must_use]
pub fn view(app: &HandfastApp, k: &Kit, _overlays: &mut Vec<El>) -> El {
    let Some(snapshot) = running_snapshot(&app.state) else {
        let start_btn = Button::new("Start Daemon")
            .variant(ButtonVariant::Submit)
            .on_press(|s: &mut HandfastApp, _tx: &mut Tx| s.send(WorkerCommand::Start))
            .build(k)
            .key("remote-empty-start-daemon");
        return widgets::empty_state_card(
            k,
            "Daemon Not Running",
            "Start the daemon to drive remote touchpad, keyboard, laser presenter, and lock controls.",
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
            .key("remote-empty-open-devices");
        return widgets::empty_state_card(
            k,
            "No Connected Peer Selected",
            "Connect a paired peer to send live mouse, keyboard, presentation, and lock commands.",
            Some(open_devices),
        );
    };

    let default_tel = DeviceTelemetry::default();
    let tel = device_telemetry(snapshot, &device.device_id).unwrap_or(&default_tel);

    let mode_bar = render_mode_and_readiness_bar(app, k, &device.device_id, tel);
    let touchpad_card =
        render_touchpad_and_slides_card(app, k, &device.device_id, &device.device_name);
    let keyboard_card = render_remote_keyboard_card(app, k, &device.device_id);

    let bottom_grid = el()
        .w_full()
        .auto_fit_columns(300.0)
        .gap(SPACE_MD)
        .child(render_bigscreen_dpad_card(k, &device.device_id))
        .child(render_screen_lock_card(
            k,
            &device.device_id,
            tel.peer_locked,
        ));

    col()
        .w_full()
        .gap(SPACE_MD)
        .child(mode_bar)
        .child(touchpad_card)
        .child(keyboard_card)
        .child(bottom_grid)
}

fn render_mode_and_readiness_bar(
    app: &HandfastApp,
    k: &Kit,
    device_id: &DeviceId,
    tel: &DeviceTelemetry,
) -> El {
    let mode_idx = usize::from(app.remote_input_view.presenter_mode);
    let mode_seg = SegmentedControl::new(&["Mouse Trackpad", "Laser Presenter"], Some(mode_idx))
        .key("remote-mode-seg")
        .label("Touchpad or laser presenter mode")
        .fit()
        .on_pick(|s: &mut HandfastApp, idx: usize, _tx: &mut Tx| {
            s.remote_input_view.presenter_mode = idx == 1;
            s.remote_input_view.touchpad.reset();
        })
        .build(k);

    let mut left = row().gap(SPACE_SM).center_y().flex_wrap().child(mode_seg);
    if app.remote_input_view.presenter_mode {
        let dev_stop = device_id.clone();
        left = left.child(
            Button::new("Stop Laser Overlay")
                .variant(ButtonVariant::Warning)
                .control_size(ControlSize::Regular)
                .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                    s.send(WorkerCommand::PluginAction {
                        device_id: dev_stop.clone(),
                        action: PluginAction::PresenterStop,
                        quiet: false,
                    });
                })
                .build(k)
                .key("remote-stop-laser"),
        );
    }

    let mut badges = row()
        .gap(SPACE_XS)
        .center_y()
        .flex_wrap()
        .child(widgets::status_pill(
            k,
            if tel.remote_keyboard_ready {
                "Keyboard Ready"
            } else {
                "Keyboard Standby"
            },
            if tel.remote_keyboard_ready {
                Tone::Success
            } else {
                Tone::Neutral
            },
        ));
    if tel.input_share_granted {
        badges = badges.child(widgets::status_pill(k, "Input Share Active", Tone::Accent));
    }

    row()
        .w_full()
        .gap(SPACE_SM)
        .center_y()
        .justify_between()
        .flex_wrap()
        .child(left)
        .child(badges)
}

fn render_touchpad_and_slides_card(
    app: &HandfastApp,
    k: &Kit,
    device_id: &DeviceId,
    device_name: &str,
) -> El {
    let sens = app
        .prefs
        .touchpad_sensitivity
        .clamp(MIN_TOUCHPAD_SENSITIVITY, MAX_TOUCHPAD_SENSITIVITY);
    let sens_slider = Slider::new("remote-sensitivity-slider", sens)
        .range(MIN_TOUCHPAD_SENSITIVITY..=MAX_TOUCHPAD_SENSITIVITY)
        .step(0.1)
        .label("Touchpad pointer sensitivity")
        .hide_label()
        .value_text(format!("{sens:.1}x"))
        .width(160.0)
        .on_change(|s: &mut HandfastApp, val: f32, done: bool| {
            s.prefs.touchpad_sensitivity = ((val * 10.0).round() / 10.0)
                .clamp(MIN_TOUCHPAD_SENSITIVITY, MAX_TOUCHPAD_SENSITIVITY);
            if done {
                s.save_prefs();
            }
        })
        .build(k);

    let trailing = row()
        .gap(SPACE_XS)
        .center_y()
        .child(
            text(format!("Sensitivity {sens:.1}x"))
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        )
        .child(sens_slider);

    let dev_pad = device_id.clone();
    let pad = widgets::virtual_touchpad(
        k,
        "remote-touchpad",
        app.remote_input_view.presenter_mode,
        app.remote_input_view.touchpad.is_dragging(),
        sens,
        |s: &mut HandfastApp| &mut s.remote_input_view.touchpad,
        move |s: &mut HandfastApp, ev: TouchpadEvent, _tx: &mut Tx| {
            let action = RemoteInputViewState::map_touchpad_event(ev);
            s.send(WorkerCommand::PluginAction {
                device_id: dev_pad.clone(),
                action,
                quiet: true,
            });
        },
    );

    let mk_click = |label: &'static str, btn: RemoteClickButton, key_id: &'static str| {
        let dev = device_id.clone();
        Button::new(label)
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Regular)
            .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                s.send(WorkerCommand::PluginAction {
                    device_id: dev.clone(),
                    action: PluginAction::RemoteClick { button: btn },
                    quiet: true,
                });
            })
            .build(k)
            .key(key_id)
    };

    let mk_scroll = |label: &'static str, dy: i32, key_id: &'static str| {
        let dev = device_id.clone();
        Button::new(label)
            .variant(ButtonVariant::Outline)
            .control_size(ControlSize::Regular)
            .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                s.send(WorkerCommand::PluginAction {
                    device_id: dev.clone(),
                    action: PluginAction::RemoteScroll { dx: 0, dy },
                    quiet: true,
                });
            })
            .build(k)
            .key(key_id)
    };

    let mk_slide =
        |label: &'static str, special: i32, variant: ButtonVariant, key_id: &'static str| {
            let dev = device_id.clone();
            Button::new(label)
                .variant(variant)
                .control_size(ControlSize::Regular)
                .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                    s.send(WorkerCommand::PluginAction {
                        device_id: dev.clone(),
                        action: PluginAction::RemoteKeyPress {
                            key: String::new(),
                            special_key: Some(special),
                            shift: false,
                            ctrl: false,
                            alt: false,
                            super_key: false,
                        },
                        quiet: true,
                    });
                })
                .build(k)
                .key(key_id)
        };

    let controls_row = row()
        .w_full()
        .gap(SPACE_XS)
        .center_y()
        .flex_wrap()
        .child(mk_click(
            "Double Click",
            RemoteClickButton::Double,
            "pad-dbl-click",
        ))
        .child(mk_click(
            "Middle Click",
            RemoteClickButton::Middle,
            "pad-mid-click",
        ))
        .child(mk_click(
            "Hold Drag",
            RemoteClickButton::Press,
            "pad-hold-press",
        ))
        .child(mk_click(
            "Release Drag",
            RemoteClickButton::Release,
            "pad-hold-release",
        ))
        .child(mk_scroll("Scroll Up", -3, "pad-scroll-up"))
        .child(mk_scroll("Scroll Down", 3, "pad-scroll-down"))
        .child(mk_slide(
            "Prev Slide",
            8,
            ButtonVariant::Submit,
            "slide-prev",
        ))
        .child(mk_slide(
            "Next Slide",
            9,
            ButtonVariant::Submit,
            "slide-next",
        ))
        .child(mk_slide(
            "Fullscreen (F5)",
            25,
            ButtonVariant::Outline,
            "slide-f5",
        ))
        .child(mk_slide(
            "Exit Slides (Esc)",
            14,
            ButtonVariant::Ghost,
            "slide-esc",
        ));

    widgets::section_card(
        k,
        if app.remote_input_view.presenter_mode {
            "Laser Presentation Pad & Slide Remote"
        } else {
            "Interactive Virtual Touchpad & Slide Remote"
        },
        Some(&format!("Active peer: {device_name}")),
        Some(trailing),
        col().w_full().gap(SPACE_SM).child(pad).child(controls_row),
    )
}

fn dispatch_remote_text(app: &mut HandfastApp, device_id: DeviceId) {
    let typed = app.remote_input_view.text_input_edit.text.clone();
    if typed.is_empty() {
        return;
    }
    let shift = app.remote_input_view.shift;
    let ctrl = app.remote_input_view.ctrl;
    let alt = app.remote_input_view.alt;
    let super_key = app.remote_input_view.super_key;

    app.send(WorkerCommand::PluginAction {
        device_id,
        action: PluginAction::RemoteKeyPress {
            key: typed,
            special_key: None,
            shift,
            ctrl,
            alt,
            super_key,
        },
        quiet: true,
    });
    app.remote_input_view.text_input_edit = TextEdit::default();
    app.remote_input_view.reset_modifiers();
}

fn dispatch_special_key(app: &mut HandfastApp, device_id: DeviceId, code: i32) {
    let shift = app.remote_input_view.shift;
    let ctrl = app.remote_input_view.ctrl;
    let alt = app.remote_input_view.alt;
    let super_key = app.remote_input_view.super_key;

    app.send(WorkerCommand::PluginAction {
        device_id,
        action: PluginAction::RemoteKeyPress {
            key: String::new(),
            special_key: Some(code),
            shift,
            ctrl,
            alt,
            super_key,
        },
        quiet: true,
    });
    app.remote_input_view.reset_modifiers();
}

fn render_remote_keyboard_card(app: &HandfastApp, k: &Kit, device_id: &DeviceId) -> El {
    let r = &app.remote_input_view;

    let ctrl_btn = Button::new("Ctrl")
        .variant(if r.ctrl {
            ButtonVariant::Submit
        } else {
            ButtonVariant::Outline
        })
        .control_size(ControlSize::Regular)
        .pressed(r.ctrl)
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            s.remote_input_view.ctrl = !s.remote_input_view.ctrl;
        })
        .build(k)
        .key("rk-mod-ctrl");

    let alt_btn = Button::new("Alt")
        .variant(if r.alt {
            ButtonVariant::Submit
        } else {
            ButtonVariant::Outline
        })
        .control_size(ControlSize::Regular)
        .pressed(r.alt)
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            s.remote_input_view.alt = !s.remote_input_view.alt;
        })
        .build(k)
        .key("rk-mod-alt");

    let shift_btn = Button::new("Shift")
        .variant(if r.shift {
            ButtonVariant::Submit
        } else {
            ButtonVariant::Outline
        })
        .control_size(ControlSize::Regular)
        .pressed(r.shift)
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            s.remote_input_view.shift = !s.remote_input_view.shift;
        })
        .build(k)
        .key("rk-mod-shift");

    let super_btn = Button::new("Super")
        .variant(if r.super_key {
            ButtonVariant::Submit
        } else {
            ButtonVariant::Outline
        })
        .control_size(ControlSize::Regular)
        .pressed(r.super_key)
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            s.remote_input_view.super_key = !s.remote_input_view.super_key;
        })
        .build(k)
        .key("rk-mod-super");

    let reset_mods_btn = Button::new("Clear Modifiers")
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .disabled(!r.any_modifier_active())
        .on_press(|s: &mut HandfastApp, _tx: &mut Tx| {
            s.remote_input_view.reset_modifiers();
        })
        .build(k)
        .key("rk-mod-reset");

    let mod_bar = row()
        .w_full()
        .gap(SPACE_XS)
        .center_y()
        .flex_wrap()
        .child(
            text("Sticky Modifiers:")
                .font(k.ty.small_medium)
                .color(k.c.text_muted),
        )
        .child(ctrl_btn)
        .child(alt_btn)
        .child(shift_btn)
        .child(super_btn)
        .child(reset_mods_btn);

    let dev_submit = device_id.clone();
    let text_input = TextInput::new(&r.text_input_edit)
        .label("Text string to type on remote peer")
        .placeholder("Type text or shortcut letter and press Enter to dispatchâ€¦")
        .width(None)
        .leading_icon(&glyphs::KEYBOARD)
        .clear_button()
        .clear_button_label("Clear remote keyboard text")
        .on_edit(|s: &mut HandfastApp| &mut s.remote_input_view.text_input_edit)
        .on_submit(move |s: &mut HandfastApp, _tx: &mut Tx| {
            dispatch_remote_text(s, dev_submit.clone());
        })
        .build(k);

    let dev_send_btn = device_id.clone();
    let send_btn = Button::new("Send Keys")
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::Regular)
        .icon(&theme::ICON_SEND)
        .disabled(r.text_input_edit.text.is_empty())
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            dispatch_remote_text(s, dev_send_btn.clone());
        })
        .build(k)
        .key("rk-send-keys");

    let mut primary_keys = row().w_full().gap(SPACE_XS).center_y().flex_wrap();
    for &(label, code) in SPECIAL_KEYS_PRIMARY {
        let dev_k = device_id.clone();
        primary_keys = primary_keys.child(
            Button::new(label)
                .variant(ButtonVariant::Neutral)
                .control_size(ControlSize::Regular)
                .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                    dispatch_special_key(s, dev_k.clone(), code);
                })
                .build(k)
                .key(format!("rk-special-{code}")),
        );
    }

    let mut fn_keys = row().w_full().gap(SPACE_XS).center_y().flex_wrap();
    for &(label, code) in SPECIAL_KEYS_FN {
        let dev_fn = device_id.clone();
        fn_keys = fn_keys.child(
            Button::new(label)
                .variant(ButtonVariant::Outline)
                .control_size(ControlSize::Regular)
                .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                    dispatch_special_key(s, dev_fn.clone(), code);
                })
                .build(k)
                .key(format!("rk-fn-{code}")),
        );
    }

    let body = col()
        .w_full()
        .gap(SPACE_SM)
        .child(mod_bar)
        .child(
            row()
                .w_full()
                .gap(SPACE_SM)
                .center_y()
                .child(col().grow(1.0).shrink().min_w(0.0).child(text_input))
                .child(send_btn),
        )
        .child(primary_keys)
        .child(fn_keys);

    widgets::section_card(
        k,
        "Remote Keyboard & Special Keys",
        Some("Send UTF-8 text, sticky modifier combinations, navigation keys, and F1â€“F12"),
        None,
        body,
    )
}

fn render_bigscreen_dpad_card(k: &Kit, device_id: &DeviceId) -> El {
    let mk_dpad = |label: &'static str, code: i32, variant: ButtonVariant, key_id: &'static str| {
        let dev = device_id.clone();
        Button::new(label)
            .variant(variant)
            .control_size(ControlSize::Regular)
            .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
                s.send(WorkerCommand::PluginAction {
                    device_id: dev.clone(),
                    action: PluginAction::RemoteKeyPress {
                        key: String::new(),
                        special_key: Some(code),
                        shift: false,
                        ctrl: false,
                        alt: false,
                        super_key: false,
                    },
                    quiet: true,
                });
            })
            .build(k)
            .key(key_id)
    };

    let dpad_layout = col()
        .w_full()
        .items_center()
        .gap(SPACE_XS)
        .child(
            row()
                .center()
                .child(mk_dpad("D-Pad Up", 5, ButtonVariant::Neutral, "dpad-up")),
        )
        .child(
            row()
                .gap(SPACE_XS)
                .center()
                .flex_wrap()
                .child(mk_dpad(
                    "D-Pad Left",
                    4,
                    ButtonVariant::Neutral,
                    "dpad-left",
                ))
                .child(mk_dpad("Select / OK", 12, ButtonVariant::Submit, "dpad-ok"))
                .child(mk_dpad(
                    "D-Pad Right",
                    6,
                    ButtonVariant::Neutral,
                    "dpad-right",
                )),
        )
        .child(row().center().child(mk_dpad(
            "D-Pad Down",
            7,
            ButtonVariant::Neutral,
            "dpad-down",
        )))
        .child(
            row()
                .pt(SPACE_XS)
                .gap(SPACE_SM)
                .center()
                .flex_wrap()
                .child(mk_dpad("TV Back", 14, ButtonVariant::Outline, "dpad-back"))
                .child(mk_dpad("TV Home", 10, ButtonVariant::Outline, "dpad-home")),
        );

    widgets::section_card(
        k,
        "BigScreen & TV D-Pad",
        Some("Directional navigation for Plasma Bigscreen and media centers"),
        None,
        dpad_layout,
    )
}

fn render_screen_lock_card(k: &Kit, device_id: &DeviceId, peer_locked: Option<bool>) -> El {
    let (pill_label, pill_tone) = match peer_locked {
        Some(true) => ("Peer Locked", Tone::Warning),
        Some(false) => ("Peer Unlocked", Tone::Success),
        None => ("State Unknown", Tone::Neutral),
    };

    let dev_lock = device_id.clone();
    let lock_btn = Button::new("Lock Remote Screen")
        .variant(ButtonVariant::Warning)
        .control_size(ControlSize::Regular)
        .icon(&glyphs::LOCK)
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::PluginAction {
                device_id: dev_lock.clone(),
                action: PluginAction::RemoteLock { lock: true },
                quiet: false,
            });
        })
        .build(k)
        .key("remote-lock-btn");

    let dev_unlock = device_id.clone();
    let unlock_btn = Button::new("Request Unlock")
        .variant(ButtonVariant::Neutral)
        .control_size(ControlSize::Regular)
        .on_press(move |s: &mut HandfastApp, _tx: &mut Tx| {
            s.send(WorkerCommand::PluginAction {
                device_id: dev_unlock.clone(),
                action: PluginAction::RemoteLock { lock: false },
                quiet: false,
            });
        })
        .build(k)
        .key("remote-unlock-btn");

    widgets::section_card(
        k,
        "Remote Screen Lock",
        Some("Lock or request unlock on the remote desktop or phone session"),
        Some(widgets::status_pill(k, pill_label, pill_tone)),
        row()
            .w_full()
            .gap(SPACE_SM)
            .center_y()
            .flex_wrap()
            .child(lock_btn)
            .child(unlock_btn),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touchpad_events_map_to_expected_plugin_actions() {
        assert_eq!(
            RemoteInputViewState::map_touchpad_event(TouchpadEvent::Move { dx: 12, dy: -4 }),
            PluginAction::RemoteMove { dx: 12, dy: -4 }
        );
        assert_eq!(
            RemoteInputViewState::map_touchpad_event(TouchpadEvent::Presenter {
                dx_milli: 120,
                dy_milli: -80
            }),
            PluginAction::PresenterPointer {
                dx_milli: 120,
                dy_milli: -80
            }
        );
        assert_eq!(
            RemoteInputViewState::map_touchpad_event(TouchpadEvent::PrimaryClick),
            PluginAction::RemoteClick {
                button: RemoteClickButton::Single
            }
        );
        assert_eq!(
            RemoteInputViewState::map_touchpad_event(TouchpadEvent::SecondaryClick),
            PluginAction::RemoteClick {
                button: RemoteClickButton::Right
            }
        );
    }

    #[test]
    fn sticky_modifiers_reset_and_special_keys_are_within_protocol_bounds() {
        let mut state = RemoteInputViewState {
            ctrl: true,
            alt: true,
            shift: true,
            super_key: true,
            ..RemoteInputViewState::default()
        };
        assert!(state.any_modifier_active());
        state.reset_modifiers();
        assert!(!state.any_modifier_active());

        for &(_, code) in SPECIAL_KEYS_PRIMARY.iter().chain(SPECIAL_KEYS_FN.iter()) {
            assert!((1..=32).contains(&code), "special key {code} out of range");
        }
    }
}
