//! Game controllers through gilrs, presented to the game as the winmm
//! joystick it reads (`joyGetNumDevs`, `joyGetDevCapsA`, `joyGetPosEx`).
//!
//! The first connected controller is joystick 0. Joystick 0 is always
//! reported as plugged in (centered while no controller is connected): the
//! game checks for it once at startup and never again, so a controller
//! connected later still works. The controller reaches the game only while
//! the window has focus. Mapping (XInput layout):
//! left stick X/Y, right stick R/U, triggers Z (left lowers, right raises),
//! buttons 1-12 = A, B, X, Y, LB, RB, Back, Start, L3, R3, LT, RT, and the
//! d-pad as the point-of-view hat.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gilrs::{Axis, Button, Gilrs};

use super::log::log;
use super::surface::wr;
pub mod controls;

const MMSYSERR_NOERROR: u32 = 0;
const MMSYSERR_INVALPARAM: u32 = 11;
const JOYERR_PARMS: u32 = 165;
const JOYERR_UNPLUGGED: u32 = 167;
const JOY_POVCENTERED: u32 = 0xFFFF;

/// Controller state as `JOYINFOEX` reports it.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct Pad {
    #[serde(skip)]
    name: [u8; 32],
    axes: [u32; 6],
    buttons: u32,
    pov: u32,
}

static PAD: Mutex<Option<Pad>> = Mutex::new(None);
static REMOTE: Mutex<Option<Pad>> = Mutex::new(None);

pub fn snapshot(focused: bool) -> Pad {
    if focused {
        PAD.lock()
            .unwrap_or_else(|e| e.into_inner())
            .unwrap_or(IDLE)
    } else {
        IDLE
    }
}

pub fn set_remote(pad: Option<Pad>) {
    *REMOTE.lock().unwrap() = pad.map(|mut p| {
        p.name = IDLE.name;
        p.axes = p.axes.map(|v| v.min(65535));
        p.buttons &= 0x3fff;
        p.pov = p.pov.min(JOY_POVCENTERED);
        p
    });
}
/// Whether the game receives the controller: only while the window has
/// focus, like the keyboard, and never in scripted runs.
static ACTIVE: AtomicBool = AtomicBool::new(false);

/// Lets the controller through to the game, or holds it centered.
pub fn set_active(active: bool) {
    ACTIVE.store(active, Ordering::Relaxed);
}
/// The first joyGetPosEx call was logged.
static POLLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Starts the thread that polls controllers.
pub fn start() {
    let spawned = std::thread::Builder::new()
        .name("gamepad".into())
        .spawn(poll_loop);
    if let Err(e) = spawned {
        log!("gamepad: cannot start the polling thread: {e}");
    }
}

fn poll_loop() {
    let mut gilrs = match Gilrs::new() {
        Ok(g) => g,
        Err(e) => {
            log!("gamepad: unavailable ({e})");
            return;
        }
    };
    let mut announced = None;
    loop {
        while gilrs.next_event().is_some() {}
        let current = gilrs.gamepads().find(|(_, g)| g.is_connected());
        let id = current.as_ref().map(|(id, _)| *id);
        if id != announced {
            match &current {
                Some((_, g)) => log!("gamepad: using {}", g.name()),
                None => log!("gamepad: none connected"),
            }
            announced = id;
        }
        let pad = current.map(|(_, g)| {
            let axis = |a: Axis, invert: bool| {
                let v = g.value(a).clamp(-1.0, 1.0);
                let v = if invert { -v } else { v };
                ((v + 1.0) * 32767.5) as u32
            };
            let trigger = |b: Button| g.button_data(b).map_or(0.0, |d| d.value());
            let z = ((trigger(Button::RightTrigger2) - trigger(Button::LeftTrigger2) + 1.0)
                * 32767.5) as u32;
            let order = [
                Button::South,
                Button::East,
                Button::West,
                Button::North,
                Button::LeftTrigger,
                Button::RightTrigger,
                Button::Select,
                Button::Start,
                Button::LeftThumb,
                Button::RightThumb,
                Button::LeftTrigger2,
                Button::RightTrigger2,
            ];
            let mut buttons = order
                .iter()
                .enumerate()
                .filter(|(_, b)| g.is_pressed(**b))
                .fold(0u32, |acc, (i, _)| acc | (1 << i));
            // The Windows raw DualShock 4 mapping exposes Guide and
            // touchpad click as buttons 12 and 13. gilrs has no named
            // touchpad button, but keeps the original WGI event codes.
            if matches!(
                (g.vendor_id(), g.product_id()),
                (Some(0x054c), Some(0x05c4 | 0x09cc | 0x0ba0))
            ) {
                for (code, data) in g.state().buttons() {
                    let index = code.into_u32();
                    if matches!(index, 12 | 13) && data.is_pressed() {
                        buttons |= 1 << index;
                    }
                }
            }
            if g.is_pressed(Button::Mode) {
                buttons |= 1 << 12;
            }
            let (up, down, left, right) = (
                g.is_pressed(Button::DPadUp),
                g.is_pressed(Button::DPadDown),
                g.is_pressed(Button::DPadLeft),
                g.is_pressed(Button::DPadRight),
            );
            let pov = match (up, right, down, left) {
                (true, false, _, false) => 0,
                (true, true, _, _) => 4500,
                (false, true, false, _) => 9000,
                (_, true, true, _) => 13500,
                (false, false, true, false) => 18000,
                (_, _, true, true) => 22500,
                (false, _, false, true) => 27000,
                (true, _, _, true) => 31500,
                _ => JOY_POVCENTERED,
            };
            let mut name = [0u8; 32];
            for (dst, src) in name.iter_mut().zip(g.name().bytes().take(31)) {
                *dst = if src.is_ascii() { src } else { b'?' };
            }
            Pad {
                name,
                // X, Y (down is positive), Z, R, U (down is positive), V.
                axes: [
                    axis(Axis::LeftStickX, false),
                    axis(Axis::LeftStickY, true),
                    z,
                    axis(Axis::RightStickX, false),
                    axis(Axis::RightStickY, true),
                    32767,
                ],
                buttons,
                pov,
            }
        });
        *PAD.lock().unwrap_or_else(|e| e.into_inner()) = pad;
        std::thread::sleep(Duration::from_millis(4));
    }
}

/// Joystick 0 while no controller is connected: centered, nothing pressed.
const IDLE: Pad = Pad {
    name: *b"No controller\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0",
    axes: [32767, 32767, 32767, 32767, 32767, 32767],
    buttons: 0,
    pov: JOY_POVCENTERED,
};

fn pad(id: u32) -> Option<Pad> {
    if id != 0 {
        return None;
    }
    if let Some(remote) = *REMOTE.lock().unwrap() {
        return Some(remote);
    }
    if !ACTIVE.load(Ordering::Relaxed) {
        return Some(IDLE);
    }
    Some(snapshot(true))
}

pub unsafe extern "system" fn joy_get_num_devs() -> u32 {
    16
}

pub unsafe extern "system" fn joy_get_dev_caps_a(id: usize, caps: *mut u8, size: u32) -> u32 {
    if caps.is_null() || size < 404 {
        return MMSYSERR_INVALPARAM;
    }
    if id >= 16 {
        return JOYERR_PARMS;
    }
    let Some(p) = pad(id as u32) else {
        return JOYERR_UNPLUGGED;
    };
    // SAFETY: the game passes a JOYCAPSA (404 bytes).
    unsafe {
        std::ptr::write_bytes(caps, 0, 404);
        caps.cast::<u16>().write_unaligned(0x045E); // wMid
        caps.add(2).cast::<u16>().write_unaligned(0x028E); // wPid
        std::ptr::copy_nonoverlapping(p.name.as_ptr(), caps.add(4), 32);
        for off in [40, 48, 56, 76, 84, 92] {
            wr(caps, off, 65535); // axis maxima (minima stay 0)
        }
        wr(caps, 60, 12); // wNumButtons
        wr(caps, 64, 10); // wPeriodMin
        wr(caps, 68, 1000); // wPeriodMax
        wr(caps, 96, 0x1 | 0x2 | 0x4 | 0x10 | 0x40); // Z, R, U, POV (continuous)
        wr(caps, 100, 6); // wMaxAxes
        wr(caps, 104, 5); // wNumAxes
        wr(caps, 108, 32); // wMaxButtons
    }
    MMSYSERR_NOERROR
}

pub unsafe extern "system" fn joy_get_pos_ex(id: u32, info: *mut u8) -> u32 {
    if info.is_null() {
        return MMSYSERR_INVALPARAM;
    }
    if !POLLED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        log!("gamepad: the game reads joystick {id}");
    }
    let Some(p) = pad(id) else {
        return JOYERR_UNPLUGGED;
    };
    let p = if controls::enabled() { IDLE } else { p };
    // SAFETY: the game passes a JOYINFOEX (52 bytes) with dwSize set.
    unsafe {
        for (i, v) in p.axes.iter().enumerate() {
            wr(info, 8usize.saturating_add(i.saturating_mul(4)), *v);
        }
        wr(info, 32, p.buttons & 0xfff);
        wr(info, 36, (p.buttons & 0xfff).count_ones());
        wr(info, 40, p.pov);
    }
    MMSYSERR_NOERROR
}
