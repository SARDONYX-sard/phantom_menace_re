//! Keyboard and mouse input from the launcher window, in the form
//! DirectInput reports it: DIK scan codes, relative mouse motion, and
//! buffered events with timestamps and sequence numbers.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};
use std::time::Instant;

use eframe::egui;

/// Events kept per device for buffered reads (DIPROP_BUFFERSIZE).
const QUEUE_LIMIT: usize = 256;

/// One buffered event (`DIDEVICEOBJECTDATA`).
#[derive(Clone, Copy, Debug)]
pub struct Event {
    pub offset: u32,
    pub data: u32,
    pub time: u32,
    pub sequence: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    Keyboard,
    Mouse,
}

struct State {
    client: bool,
    keys: [bool; 256],
    pad_keys: [u8; 256],
    buttons: [bool; 8],
    /// A complete click may fit between two remote snapshots.
    pressed: [bool; 8],
    /// Motion not yet reported by `GetDeviceState`.
    motion: [i32; 3],
    keyboard: VecDeque<Event>,
    mouse: VecDeque<Event>,
    sequence: u32,
    modifiers: GameModifiers,
}

const fn empty_state(client: bool) -> State {
    State {
        client,
        keys: [false; 256],
        pad_keys: [0; 256],
        buttons: [false; 8],
        pressed: [false; 8],
        motion: [0; 3],
        keyboard: VecDeque::new(),
        mouse: VecDeque::new(),
        sequence: 0,
        modifiers: GameModifiers::new(),
    }
}

static STATE: Mutex<State> = Mutex::new(empty_state(false));
static CLIENT: Mutex<State> = Mutex::new(empty_state(true));

pub type HeldKeys = arrayvec::ArrayVec<u8, 256>;

pub fn client_snapshot() -> (HeldKeys, [i32; 3], [bool; 8]) {
    let mut state = CLIENT.lock().unwrap();
    let keys = (0..=255u8)
        .filter(|&dik| state.keys[usize::from(dik)])
        .collect();
    let pressed = std::mem::take(&mut state.pressed);
    let buttons = std::array::from_fn(|i| state.buttons[i] || pressed[i]);
    (keys, std::mem::take(&mut state.motion), buttons)
}

pub fn menu_key(dik: u8, down: bool, client: bool) {
    if client {
        CLIENT.lock().unwrap().key(dik, down);
    } else {
        inject_key(dik, down);
    }
}

static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();

fn lock() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn now_ms() -> u32 {
    START.get_or_init(Instant::now).elapsed().as_millis() as u32
}

impl State {
    fn push(&mut self, device: Device, offset: u32, data: u32) {
        if self.client {
            return;
        }
        self.sequence = self.sequence.wrapping_add(1);
        let event = Event {
            offset,
            data,
            time: now_ms(),
            sequence: self.sequence,
        };
        let queue = match device {
            Device::Keyboard => &mut self.keyboard,
            Device::Mouse => &mut self.mouse,
        };
        if queue.len() >= QUEUE_LIMIT {
            queue.pop_front();
        }
        queue.push_back(event);
    }

    /// Queues relative motion on one axis, adding it to a queued motion
    /// event of the same axis behind the last button event: the game reads
    /// only 32 events a frame and needs just the buttons from the buffer,
    /// so raw mouse motion must not crowd them out.
    fn push_motion(&mut self, offset: u32, delta: i32) {
        for event in self.mouse.iter_mut().rev() {
            if event.offset > DIMOFS_Z {
                break;
            }
            if event.offset == offset {
                event.data = (event.data as i32).wrapping_add(delta) as u32;
                return;
            }
        }
        self.push(Device::Mouse, offset, delta as u32);
    }

    fn mouse_button(&mut self, index: usize, pressed: bool) {
        let Some(slot) = self.buttons.get_mut(index) else {
            return;
        };
        if *slot != pressed {
            *slot = pressed;
            if self.client && pressed {
                self.pressed[index] = true;
            }
            self.push(
                Device::Mouse,
                DIMOFS_BUTTON0.saturating_add(index as u32),
                if pressed { 0x80 } else { 0 },
            );
        }
    }

    fn mouse_motion(&mut self, dx: i32, dy: i32, dz: i32) {
        for (axis, (offset, delta)) in [(DIMOFS_X, dx), (DIMOFS_Y, dy), (DIMOFS_Z, dz)]
            .into_iter()
            .enumerate()
        {
            if delta != 0 {
                if let Some(total) = self.motion.get_mut(axis) {
                    *total = total.saturating_add(delta);
                }
                self.push_motion(offset, delta);
            }
        }
    }

    fn key(&mut self, dik: u8, down: bool) {
        let slot = &mut self.keys[usize::from(dik)];
        if *slot != down {
            *slot = down;
            if self.pad_keys[usize::from(dik)] == 0 {
                self.key_event(dik, down);
            }
        }
    }

    fn key_event(&mut self, dik: u8, down: bool) {
        if !self.client {
            super::window::post_key(dik, down);
        }
        self.push(
            Device::Keyboard,
            u32::from(dik),
            if down { 0x80 } else { 0 },
        );
    }
}

// Preserve the union of physical and emulated keys for both buffered
// DirectInput and the game's window message handler.
pub fn poll_pad() {
    let mut keys = [0; 256];
    super::gamepad::controls::keyboard(&mut keys);
    let mut state = lock();
    if state.pad_keys == keys {
        return;
    }
    for dik in 0..=255u8 {
        let i = usize::from(dik);
        if state.pad_keys[i] != keys[i] && !state.keys[i] {
            state.key_event(dik, keys[i] != 0);
        }
    }
    state.pad_keys = keys;
}

/// Presses or releases a key from an automation script.
pub fn inject_key(dik: u8, down: bool) {
    lock().key(dik, down);
}

/// Moves the mouse from an automation script.
pub fn inject_mouse_motion(dx: i32, dy: i32) {
    lock().mouse_motion(dx, dy, 0);
}

/// Presses or releases a mouse button from an automation script.
pub fn inject_mouse_button(index: usize, down: bool) {
    lock().mouse_button(index, down);
}

/// Apply the peer's complete key/button state, including releases.
pub fn remote(keys: &[u8], buttons: [bool; 8], motion: [i32; 3]) {
    let mut state = lock();
    let mut held = [false; 256];
    for &dik in keys {
        held[usize::from(dik)] = true;
    }
    for dik in 0..=255u8 {
        state.key(dik, held[usize::from(dik)]);
    }
    for (index, down) in buttons.into_iter().enumerate() {
        // The host can drain a press and release before DirectInput polls.
        // Keep the rising edge for the next state read as well as the queue.
        if down && !state.buttons[index] {
            state.pressed[index] = true;
        }
        state.mouse_button(index, down);
    }
    let [x, y, z] = motion.map(|v| v.clamp(-32767, 32767));
    state.mouse_motion(x, y, z);
}

pub fn key_down(key: u8) -> bool {
    let state = lock();
    let index = usize::from(key);
    state.keys[index] || state.pad_keys[index] != 0
}

/// The keyboard as `GetDeviceState` reports it: 0x80 for keys held down.
pub fn keyboard_state() -> [u8; 256] {
    let state = lock();
    std::array::from_fn(|i| {
        if state.keys[i] {
            128
        } else {
            state.pad_keys[i]
        }
    })
}

/// Mouse motion since the previous call, and the buttons held down.
pub fn take_mouse_state() -> ([i32; 3], [bool; 8]) {
    let mut state = lock();
    let motion = std::mem::take(&mut state.motion);
    let pressed = std::mem::take(&mut state.pressed);
    (
        motion,
        std::array::from_fn(|i| state.buttons[i] || pressed[i]),
    )
}

pub fn disconnect_remote() {
    remote(&[], [false; 8], [0; 3]);
    let mut state = lock();
    state.pressed = [false; 8];
    state.motion = [0; 3];
}

/// Removes (or with `peek`, copies) up to `max` buffered events.
pub fn read_events(
    device: Device,
    max: usize,
    peek: bool,
    mut emit: impl FnMut(usize, &Event),
) -> usize {
    let mut state = lock();
    let queue = match device {
        Device::Keyboard => &mut state.keyboard,
        Device::Mouse => &mut state.mouse,
    };
    let n = max.min(queue.len());
    for (index, event) in queue.iter().take(n).enumerate() {
        emit(index, event);
    }
    if !peek {
        queue.drain(..n);
    }
    n
}

/// Number of buffered events.
pub fn pending(device: Device) -> usize {
    let state = lock();
    match device {
        Device::Keyboard => state.keyboard.len(),
        Device::Mouse => state.mouse.len(),
    }
}

/// Mouse offsets in `DIMOUSESTATE`.
const DIMOFS_X: u32 = 0;
const DIMOFS_Y: u32 = 4;
const DIMOFS_Z: u32 = 8;
const DIMOFS_BUTTON0: u32 = 12;

// Ctrl and Alt are also attack and roll. Wait briefly for the mouse
// release chord while captured, then swallow both keys until neutral.
struct GameModifiers {
    blocked: u8,
    pending: Option<(u8, Instant)>,
    last: u8,
}
impl GameModifiers {
    const CTRL: u8 = 1;
    const ALT: u8 = 2;
    const SHIFT: u8 = 4;
    const CHORD: u8 = Self::CTRL | Self::ALT;
    const GRACE: std::time::Duration = std::time::Duration::from_millis(120);
    const fn new() -> Self {
        Self {
            blocked: 0,
            pending: None,
            last: 0,
        }
    }
    fn update(&mut self, held: u8, capture: bool, mouse: bool, now: Instant) -> u8 {
        if !capture {
            self.blocked = held;
            self.pending = None;
            self.last = 0;
            return 0;
        }
        self.blocked &= held;
        if held & Self::CHORD == Self::CHORD {
            self.blocked |= Self::CHORD;
            self.pending = None;
        }
        let mut result = held & !self.blocked;
        let key = result & Self::CHORD;
        if let Some((previous, start)) = self.pending {
            if key != previous {
                // A short solo tap gets one frame even if released during the grace period.
                result |= previous;
                self.pending = None;
            } else if now.saturating_duration_since(start) < Self::GRACE {
                result &= !key;
            } else {
                self.pending = None;
            }
        } else if mouse && key != 0 && self.last & key == 0 {
            self.pending = Some((key, now));
            result &= !key;
        }
        self.last = result;
        result
    }
}

/// Takes the window's input events for this frame. `capture` says whether
/// the game should receive the keyboard (the window is focused), `mouse`
/// whether it has the mouse (captured by a click).
pub fn feed(ctx: &egui::Context, capture: bool, mouse: bool, client: bool) {
    let mut state = if client {
        CLIENT.lock().unwrap()
    } else {
        lock()
    };
    if !mouse || !capture {
        state.motion = [0; 3];
        state.pressed = [false; 8];
        for index in 0..8 {
            state.mouse_button(index, false);
        }
    }
    ctx.input(|i| {
        let held = u8::from(i.modifiers.ctrl)
            | (u8::from(i.modifiers.alt) << 1)
            | (u8::from(i.modifiers.shift) << 2);
        let mods = state.modifiers.update(held, capture, mouse, Instant::now());
        if !capture {
            // Release everything so no key stays stuck while unfocused.
            for dik in 0..=255u8 {
                state.key(dik, false);
            }
            return;
        }
        for (held, dik) in [
            (mods & GameModifiers::SHIFT != 0, DIK_LSHIFT),
            (mods & GameModifiers::CTRL != 0, DIK_LCONTROL),
            (mods & GameModifiers::ALT != 0, DIK_LMENU),
        ] {
            state.key(dik, held);
        }
        // Some remote desktops and pointing devices only send cursor
        // positions. Prefer raw motion and never add the two sources.
        if mouse {
            let delta = i
                .pointer
                .motion()
                .filter(|v| *v != egui::Vec2::ZERO)
                .unwrap_or_else(|| i.pointer.delta());
            state.mouse_motion(delta.x.round() as i32, delta.y.round() as i32, 0);
        }
        for event in &i.events {
            match event {
                egui::Event::Key {
                    key,
                    physical_key,
                    pressed,
                    repeat: false,
                    ..
                } => {
                    if let Some(dik) = dik_for(physical_key.unwrap_or(*key)) {
                        state.key(dik, *pressed);
                    }
                }
                egui::Event::MouseWheel { .. } | egui::Event::PointerButton { .. } if !mouse => {}
                egui::Event::MouseWheel { delta, .. } => {
                    state.mouse_motion(0, 0, (delta.y * 120.0).round() as i32);
                }
                egui::Event::PointerButton {
                    button, pressed, ..
                } => {
                    let index = match button {
                        egui::PointerButton::Primary => 0,
                        egui::PointerButton::Secondary => 1,
                        egui::PointerButton::Middle => 2,
                        egui::PointerButton::Extra1 => 3,
                        egui::PointerButton::Extra2 => 4,
                    };
                    state.mouse_button(index, *pressed);
                }
                _ => {}
            }
        }
    });
}

const DIK_LCONTROL: u8 = 0x1D;
const DIK_LSHIFT: u8 = 0x2A;
const DIK_LMENU: u8 = 0x38;

/// DirectInput scan code of a key (US layout positions).
pub(super) fn dik_for(key: egui::Key) -> Option<u8> {
    use egui::Key as K;
    Some(match key {
        K::Escape => 0x01,
        K::Num1 => 0x02,
        K::Num2 => 0x03,
        K::Num3 => 0x04,
        K::Num4 => 0x05,
        K::Num5 => 0x06,
        K::Num6 => 0x07,
        K::Num7 => 0x08,
        K::Num8 => 0x09,
        K::Num9 => 0x0A,
        K::Num0 => 0x0B,
        K::Minus => 0x0C,
        K::Equals => 0x0D,
        K::Backspace => 0x0E,
        K::Tab => 0x0F,
        K::Q => 0x10,
        K::W => 0x11,
        K::E => 0x12,
        K::R => 0x13,
        K::T => 0x14,
        K::Y => 0x15,
        K::U => 0x16,
        K::I => 0x17,
        K::O => 0x18,
        K::P => 0x19,
        K::OpenBracket => 0x1A,
        K::CloseBracket => 0x1B,
        K::Enter => 0x1C,
        K::A => 0x1E,
        K::S => 0x1F,
        K::D => 0x20,
        K::F => 0x21,
        K::G => 0x22,
        K::H => 0x23,
        K::J => 0x24,
        K::K => 0x25,
        K::L => 0x26,
        K::Semicolon => 0x27,
        K::Quote => 0x28,
        K::Backtick => 0x29,
        K::Backslash => 0x2B,
        K::Z => 0x2C,
        K::X => 0x2D,
        K::C => 0x2E,
        K::V => 0x2F,
        K::B => 0x30,
        K::N => 0x31,
        K::M => 0x32,
        K::Comma => 0x33,
        K::Period => 0x34,
        K::Slash => 0x35,
        K::Space => 0x39,
        K::F1 => 0x3B,
        K::F2 => 0x3C,
        K::F3 => 0x3D,
        K::F4 => 0x3E,
        K::F5 => 0x3F,
        K::F6 => 0x40,
        K::F7 => 0x41,
        K::F8 => 0x42,
        K::F9 => 0x43,
        K::F10 => 0x44,
        K::F11 => 0x57,
        K::F12 => 0x58,
        K::Home => 0xC7,
        K::ArrowUp => 0xC8,
        K::PageUp => 0xC9,
        K::ArrowLeft => 0xCB,
        K::ArrowRight => 0xCD,
        K::End => 0xCF,
        K::ArrowDown => 0xD0,
        K::PageDown => 0xD1,
        K::Insert => 0xD2,
        K::Delete => 0xD3,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_chord_consumes_both_edges_and_preserves_single_taps() {
        let now = Instant::now();
        let mut m = GameModifiers::new();
        for key in [1, 2] {
            assert_eq!(m.update(key, true, true, now), 0);
            assert_eq!(m.update(3, true, false, now), 0);
            assert_eq!(m.update(key, true, false, now), 0);
            assert_eq!(m.update(0, true, false, now), 0);
            assert_eq!(m.update(key, true, true, now), 0);
            assert_eq!(m.update(0, true, true, now), key);
            assert_eq!(m.update(0, true, true, now), 0);
            assert_eq!(m.update(key, true, true, now), 0);
            assert_eq!(
                m.update(
                    key,
                    true,
                    true,
                    now.checked_add(GameModifiers::GRACE).unwrap()
                ),
                key
            );
            assert_eq!(m.update(key, false, false, now), 0);
            assert_eq!(m.update(key, true, false, now), 0);
            assert_eq!(m.update(0, true, false, now), 0);
        }
    }
}
