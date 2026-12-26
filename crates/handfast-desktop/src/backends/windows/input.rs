//! Synthetic pointer and keyboard injection on Windows through `SendInput`.

use std::io;
use std::mem::size_of;
use std::sync::Arc;

use async_trait::async_trait;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
    MOUSEINPUT, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_F10, VK_F11,
    VK_F12, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8, VK_F9, VK_HOME, VK_LEFT, VK_LWIN,
    VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SCROLL, VK_SHIFT, VK_SNAPSHOT, VK_TAB,
    VK_UP,
};

use crate::error::{DesktopError, Result};
use crate::model::{KeyEvent, Modifiers, PointerAction, PointerButton, PointerEvent};
use crate::traits::Input;

/// Standard Windows scroll wheel detent (`WHEEL_DELTA`).
const WHEEL_DELTA: i32 = 120;

/// Abstraction over Win32 `SendInput` so tests verify encoded events without
/// injecting real input into the active desktop session.
pub trait InputInjector: Send + Sync {
    /// Submit `inputs` to Win32 `SendInput`.
    ///
    /// # Errors
    /// Fails when `SendInput` reports fewer sent events than requested.
    fn send(&self, inputs: &[INPUT]) -> io::Result<()>;
}

/// Real `SendInput` injector.
#[derive(Debug, Clone, Copy, Default)]
pub struct Win32SendInput;

impl InputInjector for Win32SendInput {
    #[allow(unsafe_code)]
    fn send(&self, inputs: &[INPUT]) -> io::Result<()> {
        if inputs.is_empty() {
            return Ok(());
        }
        let count = u32::try_from(inputs.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "too many input events"))?;
        let cb_size = i32::try_from(size_of::<INPUT>())
            .map_err(|_| io::Error::other("INPUT size overflow"))?;
        // SAFETY: `inputs` is a live slice of `count` properly initialized
        // `INPUT` structs whose byte stride equals `cb_size`.
        let sent = unsafe { SendInput(count, inputs.as_ptr(), cb_size) };
        if sent != count {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

fn mouse_input(dx: i32, dy: i32, mouse_data: u32, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: mouse_data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn key_vk_input(vk: u16, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if key_up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn key_unicode_input(unit: u16, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: 0,
                wScan: unit,
                dwFlags: KEYEVENTF_UNICODE | if key_up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn button_flags(button: PointerButton) -> (u32, u32) {
    match button {
        PointerButton::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        PointerButton::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        PointerButton::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
    }
}

/// Map a KDE Connect `specialKey` code (1..=32) to a Win32 virtual key code.
#[must_use]
pub fn special_key_vk(code: u8) -> Option<u16> {
    match code {
        1 => Some(VK_BACK),
        2 => Some(VK_TAB),
        3 | 12 => Some(VK_RETURN),
        4 => Some(VK_LEFT),
        5 => Some(VK_UP),
        6 => Some(VK_RIGHT),
        7 => Some(VK_DOWN),
        8 => Some(VK_PRIOR),
        9 => Some(VK_NEXT),
        10 => Some(VK_HOME),
        11 => Some(VK_END),
        13 => Some(VK_DELETE),
        14 => Some(VK_ESCAPE),
        15 => Some(VK_SNAPSHOT),
        16 => Some(VK_SCROLL),
        17 => Some(VK_CONTROL),
        18 => Some(VK_MENU),
        19 => Some(VK_SHIFT),
        20 => Some(VK_LWIN),
        21 => Some(VK_F1),
        22 => Some(VK_F2),
        23 => Some(VK_F3),
        24 => Some(VK_F4),
        25 => Some(VK_F5),
        26 => Some(VK_F6),
        27 => Some(VK_F7),
        28 => Some(VK_F8),
        29 => Some(VK_F9),
        30 => Some(VK_F10),
        31 => Some(VK_F11),
        32 => Some(VK_F12),
        _ => None,
    }
}

fn modifier_vks(modifiers: Modifiers) -> ([u16; 4], usize) {
    let mut vks = [0u16; 4];
    let mut len = 0usize;
    if modifiers.ctrl {
        vks[len] = VK_CONTROL;
        len += 1;
    }
    if modifiers.alt {
        vks[len] = VK_MENU;
        len += 1;
    }
    if modifiers.shift {
        vks[len] = VK_SHIFT;
        len += 1;
    }
    if modifiers.sup {
        vks[len] = VK_LWIN;
        len += 1;
    }
    (vks, len)
}

/// Encode a [`PointerEvent`] into Win32 `INPUT` structs.
#[must_use]
pub fn build_pointer_inputs(event: PointerEvent) -> Vec<INPUT> {
    match event.action {
        PointerAction::Move => {
            let dx = event.dx.round().clamp(-32768.0, 32767.0) as i32;
            let dy = event.dy.round().clamp(-32768.0, 32767.0) as i32;
            if dx == 0 && dy == 0 {
                return Vec::new();
            }
            vec![mouse_input(dx, dy, 0, MOUSEEVENTF_MOVE)]
        }
        PointerAction::Scroll => {
            let mut inputs = Vec::new();
            if event.dy != 0.0 {
                let notches = event.dy.round().clamp(-100.0, 100.0) as i32;
                let notches = if notches == 0 {
                    if event.dy < 0.0 {
                        -1
                    } else {
                        1
                    }
                } else {
                    notches
                };
                let delta = notches.saturating_mul(WHEEL_DELTA) as u32;
                inputs.push(mouse_input(0, 0, delta, MOUSEEVENTF_WHEEL));
            }
            if event.dx != 0.0 {
                let notches = event.dx.round().clamp(-100.0, 100.0) as i32;
                let notches = if notches == 0 {
                    if event.dx < 0.0 {
                        -1
                    } else {
                        1
                    }
                } else {
                    notches
                };
                let delta = notches.saturating_mul(WHEEL_DELTA) as u32;
                inputs.push(mouse_input(0, 0, delta, MOUSEEVENTF_HWHEEL));
            }
            inputs
        }
        PointerAction::Click { button, count } => {
            let (down, up) = button_flags(button);
            let repeats = count.clamp(1, 2);
            let mut inputs = Vec::with_capacity(usize::from(repeats) * 2);
            for _ in 0..repeats {
                inputs.push(mouse_input(0, 0, 0, down));
                inputs.push(mouse_input(0, 0, 0, up));
            }
            inputs
        }
        PointerAction::Press(button) => {
            let (down, _) = button_flags(button);
            vec![mouse_input(0, 0, 0, down)]
        }
        PointerAction::Release(button) => {
            let (_, up) = button_flags(button);
            vec![mouse_input(0, 0, 0, up)]
        }
    }
}

/// Encode an absolute pointer position (normalised `0.0..=1.0`) into Win32
/// `INPUT` structs.
#[must_use]
pub fn build_absolute_pointer_inputs(x: f64, y: f64, pressed: bool) -> Vec<INPUT> {
    let nx = (x.clamp(0.0, 1.0) * 65535.0).round() as i32;
    let ny = (y.clamp(0.0, 1.0) * 65535.0).round() as i32;
    let mut flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
    flags |= if pressed {
        MOUSEEVENTF_LEFTDOWN
    } else {
        MOUSEEVENTF_LEFTUP
    };
    vec![mouse_input(nx, ny, 0, flags)]
}

/// Encode a [`KeyEvent`] into Win32 `INPUT` structs.
///
/// # Errors
/// Fails when a special key code is unknown or text is empty.
pub fn build_key_inputs(event: &KeyEvent) -> Result<Vec<INPUT>> {
    match event {
        KeyEvent::Special { code, modifiers } => {
            let Some(vk) = special_key_vk(*code) else {
                return Err(DesktopError::Backend(format!(
                    "unknown special key code {code}"
                )));
            };
            let (held_arr, held_len) = modifier_vks(*modifiers);
            let held = &held_arr[..held_len];
            let mut inputs = Vec::with_capacity(held.len() * 2 + 2);
            for &m in held {
                inputs.push(key_vk_input(m, false));
            }
            inputs.push(key_vk_input(vk, false));
            inputs.push(key_vk_input(vk, true));
            for &m in held.iter().rev() {
                inputs.push(key_vk_input(m, true));
            }
            Ok(inputs)
        }
        KeyEvent::Text { text, modifiers } => {
            if text.is_empty() {
                return Err(DesktopError::Backend("empty key text".to_string()));
            }
            let (held_arr, held_len) = modifier_vks(*modifiers);
            let held = &held_arr[..held_len];
            let mut inputs = Vec::with_capacity(held.len() * 2 + text.len() * 2);
            for &m in held {
                inputs.push(key_vk_input(m, false));
            }
            // When Ctrl/Alt/Super is held and the text is a single ASCII
            // alphanumeric character (e.g. Ctrl+C), send its virtual key code
            // so Windows shortcut handlers receive it.
            let shortcut_vk = if modifiers.ctrl || modifiers.alt || modifiers.sup {
                let mut chars = text.chars();
                match (chars.next(), chars.next()) {
                    (Some(ch), None) if ch.is_ascii_alphanumeric() => {
                        Some(u16::from(ch.to_ascii_uppercase() as u8))
                    }
                    _ => None,
                }
            } else {
                None
            };
            if let Some(vk) = shortcut_vk {
                inputs.push(key_vk_input(vk, false));
                inputs.push(key_vk_input(vk, true));
            } else {
                for unit in text.encode_utf16() {
                    inputs.push(key_unicode_input(unit, false));
                    inputs.push(key_unicode_input(unit, true));
                }
            }
            for &m in held.iter().rev() {
                inputs.push(key_vk_input(m, true));
            }
            Ok(inputs)
        }
    }
}

/// Synthetic input adapter backed by Win32 `SendInput`.
pub struct WindowsInput {
    injector: Arc<dyn InputInjector>,
}

impl WindowsInput {
    /// Build an input adapter backed by `SendInput`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            injector: Arc::new(Win32SendInput),
        }
    }

    /// Build an input adapter over a custom injector for testing.
    #[must_use]
    pub fn with_injector(injector: Arc<dyn InputInjector>) -> Self {
        Self { injector }
    }

    fn send_inline(&self, inputs: &[INPUT]) -> Result<()> {
        if inputs.is_empty() {
            return Ok(());
        }
        // `SendInput` is a non-blocking Win32 input-queue append (~2 us);
        // invoking inline avoids per-delta `spawn_blocking` thread wakeups at
        // 60-120 Hz touchpad motion.
        self.injector
            .send(inputs)
            .map_err(|error| DesktopError::Backend(format!("SendInput: {error}")))
    }
}

impl Default for WindowsInput {
    fn default() -> Self {
        Self::new()
    }
}

/// Encode a [`PointerEvent`] directly into a stack buffer of up to 4 `INPUT`
/// structs (zero heap allocation on the 120 Hz mouse-move hot path).
fn encode_pointer_stack(event: PointerEvent) -> ([INPUT; 4], usize) {
    let dummy = mouse_input(0, 0, 0, 0);
    let mut buf = [dummy; 4];
    let mut len = 0usize;
    match event.action {
        PointerAction::Move => {
            let dx = event.dx.round().clamp(-32768.0, 32767.0) as i32;
            let dy = event.dy.round().clamp(-32768.0, 32767.0) as i32;
            if dx != 0 || dy != 0 {
                buf[0] = mouse_input(dx, dy, 0, MOUSEEVENTF_MOVE);
                len = 1;
            }
        }
        PointerAction::Scroll => {
            if event.dy != 0.0 {
                let notches = event.dy.round().clamp(-100.0, 100.0) as i32;
                let notches = if notches == 0 {
                    if event.dy < 0.0 {
                        -1
                    } else {
                        1
                    }
                } else {
                    notches
                };
                let delta = notches.saturating_mul(WHEEL_DELTA) as u32;
                buf[len] = mouse_input(0, 0, delta, MOUSEEVENTF_WHEEL);
                len += 1;
            }
            if event.dx != 0.0 {
                let notches = event.dx.round().clamp(-100.0, 100.0) as i32;
                let notches = if notches == 0 {
                    if event.dx < 0.0 {
                        -1
                    } else {
                        1
                    }
                } else {
                    notches
                };
                let delta = notches.saturating_mul(WHEEL_DELTA) as u32;
                buf[len] = mouse_input(0, 0, delta, MOUSEEVENTF_HWHEEL);
                len += 1;
            }
        }
        PointerAction::Click { button, count } => {
            let (down, up) = button_flags(button);
            let repeats = usize::from(count.clamp(1, 2));
            for _ in 0..repeats {
                buf[len] = mouse_input(0, 0, 0, down);
                buf[len + 1] = mouse_input(0, 0, 0, up);
                len += 2;
            }
        }
        PointerAction::Press(button) => {
            let (down, _) = button_flags(button);
            buf[0] = mouse_input(0, 0, 0, down);
            len = 1;
        }
        PointerAction::Release(button) => {
            let (_, up) = button_flags(button);
            buf[0] = mouse_input(0, 0, 0, up);
            len = 1;
        }
    }
    (buf, len)
}

#[async_trait]
impl Input for WindowsInput {
    fn supports_sync(&self) -> bool {
        true
    }

    fn try_pointer(&self, event: PointerEvent) -> Option<Result<()>> {
        let (buf, len) = encode_pointer_stack(event);
        Some(self.send_inline(&buf[..len]))
    }

    fn try_key(&self, event: &KeyEvent) -> Option<Result<()>> {
        Some(build_key_inputs(event).and_then(|inputs| self.send_inline(&inputs)))
    }

    async fn pointer(&self, event: PointerEvent) -> Result<()> {
        let (buf, len) = encode_pointer_stack(event);
        self.send_inline(&buf[..len])
    }

    async fn key(&self, event: KeyEvent) -> Result<()> {
        let inputs = build_key_inputs(&event)?;
        self.send_inline(&inputs)
    }

    async fn pointer_absolute(&self, x: f64, y: f64, pressed: bool) -> Result<()> {
        if !x.is_finite() || !y.is_finite() {
            return Err(DesktopError::Backend(
                "non-finite absolute pointer coordinates".to_string(),
            ));
        }
        let nx = (x.clamp(0.0, 1.0) * 65535.0).round() as i32;
        let ny = (y.clamp(0.0, 1.0) * 65535.0).round() as i32;
        let mut flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
        flags |= if pressed {
            MOUSEEVENTF_LEFTDOWN
        } else {
            MOUSEEVENTF_LEFTUP
        };
        let input = [mouse_input(nx, ny, 0, flags)];
        self.send_inline(&input)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    struct FakeInjector {
        batches: Mutex<Vec<usize>>,
    }

    impl InputInjector for FakeInjector {
        fn send(&self, inputs: &[INPUT]) -> io::Result<()> {
            self.batches.lock().unwrap().push(inputs.len());
            Ok(())
        }
    }

    #[test]
    fn special_key_table_covers_all_thirty_two_codes() {
        assert_eq!(special_key_vk(0), None);
        for code in 1..=32 {
            assert!(special_key_vk(code).is_some(), "missing code {code}");
        }
        assert_eq!(special_key_vk(33), None);
    }

    #[test]
    fn pointer_events_encode_expected_input_counts() {
        assert_eq!(
            build_pointer_inputs(PointerEvent::movement(10.0, -5.0)).len(),
            1
        );
        assert_eq!(
            build_pointer_inputs(PointerEvent::click(PointerButton::Left, 1)).len(),
            2
        );
        assert_eq!(
            build_pointer_inputs(PointerEvent::click(PointerButton::Left, 2)).len(),
            4
        );
        assert_eq!(
            build_pointer_inputs(PointerEvent::scroll(0.0, -2.0)).len(),
            1
        );
    }

    #[test]
    fn ctrl_shortcut_uses_vk_and_plain_text_uses_unicode() {
        let ctrl_c = build_key_inputs(&KeyEvent::Text {
            text: "c".to_string(),
            modifiers: Modifiers {
                ctrl: true,
                ..Modifiers::default()
            },
        })
        .unwrap();
        // Ctrl down, 'C' down, 'C' up, Ctrl up
        assert_eq!(ctrl_c.len(), 4);

        let unicode = build_key_inputs(&KeyEvent::Text {
            text: "hi".to_string(),
            modifiers: Modifiers::default(),
        })
        .unwrap();
        // 'h' down/up, 'i' down/up
        assert_eq!(unicode.len(), 4);
    }

    #[tokio::test]
    async fn adapter_dispatches_to_injector() {
        let fake = Arc::new(FakeInjector {
            batches: Mutex::new(Vec::new()),
        });
        let input = WindowsInput::with_injector(Arc::clone(&fake) as Arc<dyn InputInjector>);
        input
            .pointer(PointerEvent::click(PointerButton::Right, 1))
            .await
            .unwrap();
        input
            .key(KeyEvent::Special {
                code: 12,
                modifiers: Modifiers::default(),
            })
            .await
            .unwrap();
        input.pointer_absolute(0.5, 0.5, true).await.unwrap();
        assert_eq!(*fake.batches.lock().unwrap(), vec![2, 2, 1]);
    }
}
