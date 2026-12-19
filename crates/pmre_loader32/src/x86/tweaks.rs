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

/// The game's font table: 16 slots of 0x48 bytes. A slot holds the glyph
/// sprites (`+0`, from `SYSFONT.SPR`), a second sprite resource (`+4`),
/// the character data (`+8`, from `.NDX` and `.GCF`; zero when the slot
/// is free) and drawing state set by the game (`+0x0C` to `+0x44`).
const FONT_SLOTS: u32 = 0x006D_8440;
const FONT_SLOT_SIZE: usize = 0x48;
const FONT_SLOT_COUNT: usize = 16;
/// The selected slot's address, or zero.
const FONT_SELECTED: u32 = 0x006D_88C0;
/// `int font_open(const char *name)`: fills the first free slot.
const FONT_OPEN: u32 = 0x0046_AE5D;
/// `void font_close(int slot)`.
const FONT_CLOSE: u32 = 0x0046_B44C;
/// `node *resource_find(void *data)`: the resource cache entry of loaded
/// data. An entry keeps a reference count at `+0x1E`; flag 1 at `+0x1C`
/// makes the last release drop it from the cache (otherwise it stays).
const RESOURCE_FIND: u32 = 0x0047_3A08;
/// "sysfont", the only font the game opens.
const FONT_NAME: u32 = 0x004A_E8EC;

/// Reopens every open font from the (now replaced) font files, keeping
/// each in its slot with the game's drawing state, so text changes size
/// without a restart. Game thread only, between frames.
pub fn reload_fonts() -> Result<usize, String> {
    let base = BASE.load(Ordering::Relaxed);
    if base == 0 {
        return Err("the game is not loaded".into());
    }
    let at = |va: u32| base.wrapping_add(va.wrapping_sub(PREFERRED_BASE)) as usize;
    let slot_at = |i: usize| at(FONT_SLOTS).wrapping_add(i.wrapping_mul(FONT_SLOT_SIZE)) as *mut u8;
    type Open = unsafe extern "C" fn(*const u8) -> i32;
    type Close = unsafe extern "C" fn(i32);
    type Find = unsafe extern "C" fn(usize) -> *mut u8;
    // SAFETY: `write` verified the executable; these are its font
    // functions (cdecl) and its font table, used on the game thread
    // between frames, where the game itself opens and closes fonts.
    unsafe {
        let open: Open = std::mem::transmute(at(FONT_OPEN));
        let close: Close = std::mem::transmute(at(FONT_CLOSE));
        let find: Find = std::mem::transmute(at(RESOURCE_FIND));
        let selected = std::ptr::read_volatile(at(FONT_SELECTED) as *const usize);
        let mut saved = Vec::new();
        for i in 0..FONT_SLOT_COUNT {
            let slot = slot_at(i);
            if std::ptr::read_volatile(slot.add(8).cast::<u32>()) == 0 {
                continue;
            }
            let mut copy = [0u8; FONT_SLOT_SIZE];
            std::ptr::copy_nonoverlapping(slot, copy.as_mut_ptr(), FONT_SLOT_SIZE);
            // The second resource is kept as it is: not released here,
            // put back after the reopen.
            std::ptr::write_volatile(slot.add(4).cast::<u32>(), 0);
            // The cached glyphs must go with the last close, so the reopen
            // reads the new SYSFONT.SPR.
            let glyphs = std::ptr::read_volatile(slot.cast::<usize>());
            let node = if glyphs == 0 {
                std::ptr::null_mut()
            } else {
                find(glyphs)
            };
            if !node.is_null() {
                let flags = node.add(0x1C).cast::<u16>();
                std::ptr::write_volatile(flags, std::ptr::read_volatile(flags) | 1);
            }
            saved.push((i, copy));
        }
        for &(i, _) in &saved {
            close(i32::try_from(i).unwrap_or(-1));
        }
        let name = at(FONT_NAME) as *const u8;
        for (i, copy) in &saved {
            let got = open(name);
            if usize::try_from(got).ok() != Some(*i) {
                return Err(format!("font slot {i} reopened as {got}"));
            }
            // Keep the new glyphs (+0) and characters (+8); everything
            // else is the game's.
            let slot = slot_at(*i);
            std::ptr::copy_nonoverlapping(copy.as_ptr().add(4), slot.add(4), 4);
            std::ptr::copy_nonoverlapping(
                copy.as_ptr().add(12),
                slot.add(12),
                FONT_SLOT_SIZE.wrapping_sub(12),
            );
        }
        std::ptr::write_volatile(at(FONT_SELECTED) as *mut usize, selected);
        for (i, copy) in &saved {
            let old = usize::from_le_bytes([copy[0], copy[1], copy[2], copy[3]]);
            let new = std::ptr::read_volatile(slot_at(*i).cast::<usize>());
            if old == new && !find(new).is_null() {
                log!("font slot {i}: the glyphs stayed cached (still in use elsewhere)");
            }
        }
        Ok(saved.len())
    }
}
