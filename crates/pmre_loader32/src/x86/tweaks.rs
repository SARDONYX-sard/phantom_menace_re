//! Switches built into WMAIN.EXE that the loader can flip while the game
//! runs.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use super::log::log;
use super::modules;

/// WMAIN.EXE's flag for its 60 Hz mode (preferred-base address). The frame
/// limiter at 0x475A45 waits for 1/60 s instead of 1/30 s, and the update
/// at 0x475600 steps the world by 1/64 s instead of 1/32 s, so the game
/// keeps its speed at either rate.
const FPS60_FLAG: u32 = 0x0088_4A54;
/// The operand of `cmp dword ptr [FPS60_FLAG], 0` in the frame limiter,
/// checked before writing so another executable is never patched.
const FPS60_CHECK: u32 = 0x0047_5A4B;
const PREFERRED_BASE: u32 = 0x0040_0000;
/// The game's simulated time in seconds (an f32 the update at 0x475600
/// advances in fixed steps).
const GAME_CLOCK: u32 = 0x0086_AEE8;

/// Base of the checked executable; 0 until `write` has verified it.
static BASE: AtomicU32 = AtomicU32::new(0);

static FPS60: AtomicBool = AtomicBool::new(false);
/// Set once the executable is mapped; before that the switches are only
/// remembered.
static LOADED: AtomicBool = AtomicBool::new(false);

/// Chooses the game's frame rate; applies now if the game is loaded and
/// otherwise once it is.
pub fn set_fps60(on: bool) {
    let was = FPS60.swap(on, Ordering::Relaxed);
    if was != on && LOADED.load(Ordering::Relaxed) {
        write();
    }
}

/// Called once the executable is mapped: writes the switches into it.
pub fn loaded() {
    LOADED.store(true, Ordering::Relaxed);
    write();
}

fn write() {
    let Some(exe) = modules::executable() else {
        return;
    };
    let relocate = |va: u32| exe.base.wrapping_add(va.wrapping_sub(PREFERRED_BASE));
    let flag = relocate(FPS60_FLAG);
    let check = relocate(FPS60_CHECK);
    let end = exe.base.wrapping_add(exe.size);
    if !(exe.base..end.saturating_sub(4)).contains(&flag) || !(exe.base..end).contains(&check) {
        return;
    }
    // SAFETY: both addresses lie inside the mapped executable image; the
    // operand is in its code and the flag a dword in its data section.
    let operand = unsafe { std::ptr::read_unaligned(check as usize as *const u32) };
    if operand != flag {
        log!("tweaks: unexpected executable, 60 fps switch left alone");
        return;
    }
    BASE.store(exe.base, Ordering::Relaxed);
    let on = FPS60.load(Ordering::Relaxed);
    // SAFETY: see above; the game only reads this dword.
    unsafe { std::ptr::write_volatile(flag as usize as *mut u32, u32::from(on)) };
    log!("tweaks: frame rate {}", if on { 60 } else { 30 });
}

/// The game's simulated time in seconds, once the executable is checked.
pub fn game_clock() -> Option<f32> {
    let base = BASE.load(Ordering::Relaxed);
    if base == 0 {
        return None;
    }
    let address = base.wrapping_add(GAME_CLOCK.wrapping_sub(PREFERRED_BASE));
    // SAFETY: `write` verified the image at `base` is the expected
    // executable, whose data section holds this f32.
    Some(unsafe { std::ptr::read_volatile(address as usize as *const f32) })
}

/// The game's "read the mouse" switch (preferred-base address): set in
/// play, cleared in menus and cutscenes, whose input binds only keys and
/// the joystick.
const MOUSE_ENABLED: u32 = 0x004B_C19C;
/// The input mode the game last switched to.
const INPUT_MODE: u32 = 0x006D_841C;

/// Whether the game currently uses the mouse; `None` before the checked
/// executable is loaded.
pub fn game_uses_mouse() -> Option<bool> {
    let base = BASE.load(Ordering::Relaxed);
    if base == 0 {
        return None;
    }
    let address = base.wrapping_add(MOUSE_ENABLED.wrapping_sub(PREFERRED_BASE));
    // SAFETY: `write` verified the image at `base`; this is a dword in its
    // data section.
    let on = unsafe { std::ptr::read_volatile(address as usize as *const u32) } != 0;
    // Log each change, with the input mode, to see which screens read it.
    static LAST: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);
    if LAST.swap(u8::from(on), Ordering::Relaxed) != u8::from(on) {
        let mode_at = base.wrapping_add(INPUT_MODE.wrapping_sub(PREFERRED_BASE));
        // SAFETY: as above, a dword in the image's data section.
        let mode = unsafe { std::ptr::read_volatile(mode_at as usize as *const u32) };
        log!(
            "game mouse read {}, input mode {mode}",
            if on { "on" } else { "off" }
        );
    }
    Some(on)
}

/// The game's current message handler (its window procedure calls it).
const MESSAGE_HANDLER: u32 = 0x0086_47C8;
/// The menu screens' message handler: it moves the menus' own arrow by
/// each `WM_MOUSEMOVE`'s distance from (320, 240), then puts the cursor
/// back there, and clicks at the arrow on `WM_LBUTTONDOWN`/`UP`.
const MENU_HANDLER: u32 = 0x0046_08D4;
/// Top-left corner of the 640x480 menu area on the game's screen.
const MENU_ORIGIN: u32 = 0x006D_2418;

/// The point `WM_MOUSEMOVE` distances are measured from.
pub const MENU_CURSOR_HOME: (i32, i32) = (320, 240);
/// The menus' size in game pixels.
pub const MENU_SIZE: (i32, i32) = (640, 480);

/// The menu area's corner on the game's screen while a menu with an arrow
/// is up (title load screen, the in-game Esc menu and so on).
pub fn menu_pointer_origin() -> Option<(i32, i32)> {
    let base = BASE.load(Ordering::Relaxed);
    if base == 0 {
        return None;
    }
    let at = |va: u32| base.wrapping_add(va.wrapping_sub(PREFERRED_BASE)) as usize;
    // SAFETY: `write` verified the image at `base`; these are dwords in its
    // data section.
    unsafe {
        let handler = std::ptr::read_volatile(at(MESSAGE_HANDLER) as *const u32);
        if handler != at(MENU_HANDLER) as u32 {
            return None;
        }
        let x = std::ptr::read_volatile(at(MENU_ORIGIN) as *const i32);
        let y = std::ptr::read_volatile(at(MENU_ORIGIN.wrapping_add(4)) as *const i32);
        Some((x, y))
    }
}
