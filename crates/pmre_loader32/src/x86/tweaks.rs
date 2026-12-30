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
    if !FIXED.swap(true, Ordering::Relaxed) {
        fix_frame_rate(exe.base);
    }
    let on = FPS60.load(Ordering::Relaxed);
    // SAFETY: see above; the game only reads this dword.
    unsafe { std::ptr::write_volatile(flag as usize as *mut u32, u32::from(on)) };
    patch(
        exe.base,
        EMITTER_DORMANCY,
        if on { &[DORMANCY_30] } else { &[DORMANCY_60] },
        if on { &[DORMANCY_60] } else { &[DORMANCY_30] },
    );
    log!("tweaks: frame rate {}", if on { 60 } else { 30 });
}

// The 60 fps fixes. The game's own 60 Hz mode (the "60fps" cheat) halves
// the simulation step as well as the frame time, and parts of the game
// count steps or frames rather than time, so characters drift off their
// paths and lines vanish early. These keep the simulation at its authored
// 1/32 s step and the frame-counted parts at their authored pace, as
// OpenPhantom's framerate_fix does (MIT; its English-build analysis, with
// the sites found again in this Japanese build). At 30 fps each is a no-op.

/// The simulation step chosen in 60 Hz mode (an f32 immediate in
/// `mov [dt], 1/64`): pinned to the normal 1/32 s. The world is then
/// still drawn between steps at 60 fps (the engine blends each object's
/// last two positions).
const STEP_60_IMMEDIATE: u32 = 0x0047_5622;
const STEP_64: [u8; 4] = 0x3C80_0000_u32.to_le_bytes();
const STEP_32: [u8; 4] = 0x3D00_0000_u32.to_le_bytes();
/// `je` that skips rebuilding a model's joint matrices when the step
/// counter has not moved since its last build. Above 32 fps that freezes
/// about every other frame's pose; at 30 fps it never fires.
const POSE_THROTTLE: u32 = 0x0041_001E;
/// The emitter draw's "culled for 30 frames, go dormant" count (imm8).
const EMITTER_DORMANCY: u32 = 0x0042_23B3;
const DORMANCY_30: u8 = 30;
const DORMANCY_60: u8 = 60;
/// The per-frame counter the water waves and effect trails read as a
/// clock (incremented once per drawn frame).
const FRAME_TICKS: u32 = 0x0086_AED0;
/// The simulation step counter (incremented once per step).
const STEP_COUNTER: u32 = 0x004B_AF20;
/// The scripted "turn to face" command's completion test, cdecl
/// `int (record, operand)`. Its prologue (`push ebp; mov ebp, esp;
/// mov eax, [ebp+8]`) is moved to a trampoline.
const FACE_COMPLETE: u32 = 0x0042_E3CD;
const FACE_PROLOGUE: [u8; 6] = [0x55, 0x8B, 0xEC, 0x8B, 0x45, 0x08];
/// Once in this many steps the test answers "still turning" for a clip
/// that holds its last frame. The game only ever took that branch when a
/// frame ran two steps (below 32 fps), and a script waiting on it stalls
/// above that: the swamp's opening scene never releases the player.
const FACE_YIELD_PERIOD: u32 = 16;

/// Set once the permanent fixes are written.
static FIXED: AtomicBool = AtomicBool::new(false);
/// The face test's trampoline (its moved prologue), once installed.
static FACE_ORIGINAL: AtomicU32 = AtomicU32::new(0);

/// Writes `new` at `va` when the bytes there are `expect` (or already
/// `new`); returns whether they now read `new`.
fn patch(base: u32, va: u32, expect: &[u8], new: &[u8]) -> bool {
    let address = base.wrapping_add(va.wrapping_sub(PREFERRED_BASE)) as usize as *mut u8;
    // SAFETY: callers pass sites inside the checked executable's code,
    // which stays writable (see `modules::protect`).
    unsafe {
        let now = std::slice::from_raw_parts(address, new.len());
        if now == new {
            return true;
        }
        if now != expect {
            log!("tweaks: unexpected bytes at {va:#x}, left alone");
            return false;
        }
        std::ptr::copy_nonoverlapping(new.as_ptr(), address, new.len());
    }
    true
}

fn fix_frame_rate(base: u32) {
    let step = patch(base, STEP_60_IMMEDIATE, &STEP_64, &STEP_32);
    let pose = patch(base, POSE_THROTTLE, &[0x74, 0x19], &[0x90, 0x90]);
    let face = install_face_latch(base);
    log!("tweaks: 60 fps fixes: step pinned {step}, pose every frame {pose}, face latch {face}");
}

fn install_face_latch(base: u32) -> bool {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc,
    };
    let site = base.wrapping_add(FACE_COMPLETE.wrapping_sub(PREFERRED_BASE));
    let resume = site.wrapping_add(FACE_PROLOGUE.len() as u32);
    // SAFETY: the site lies in the checked executable's writable code; it
    // is only rewritten when its bytes are the expected prologue, while
    // the game thread is not inside it (at load, before it runs).
    unsafe {
        let code = site as usize as *mut u8;
        if std::slice::from_raw_parts(code, FACE_PROLOGUE.len()) != FACE_PROLOGUE {
            log!("tweaks: unexpected bytes at {FACE_COMPLETE:#x}, face latch left alone");
            return false;
        }
        let trampoline = VirtualAlloc(
            std::ptr::null(),
            16,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_EXECUTE_READWRITE,
        )
        .cast::<u8>();
        if trampoline.is_null() {
            return false;
        }
        let jump = |from: *mut u8, to: u32| {
            from.write(0xE9);
            let next = (from as usize as u32).wrapping_add(5);
            from.add(1)
                .cast::<[u8; 4]>()
                .write_unaligned(to.wrapping_sub(next).to_le_bytes());
        };
        std::ptr::copy_nonoverlapping(FACE_PROLOGUE.as_ptr(), trampoline, FACE_PROLOGUE.len());
        jump(trampoline.add(FACE_PROLOGUE.len()), resume);
        FACE_ORIGINAL.store(trampoline as usize as u32, Ordering::Release);
        let hook: unsafe extern "C" fn(u32, i32) -> i32 = face_complete;
        jump(code, hook as usize as u32);
        code.add(5).write(0x90);
    }
    true
}

/// Reads a non-zero dword at `address` if that memory is readable.
fn read_u32(address: u32) -> Option<u32> {
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery,
    };
    if address < 0x1_0000 {
        return None;
    }
    // SAFETY: VirtualQuery only reads the address space map; the read
    // happens when the dword lies in committed, accessible memory.
    unsafe {
        let mut info: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
        let size = std::mem::size_of::<MEMORY_BASIC_INFORMATION>();
        if VirtualQuery(address as usize as *const _, &mut info, size) == 0
            || info.State != MEM_COMMIT
            || info.Protect & (PAGE_NOACCESS | PAGE_GUARD) != 0
        {
            return None;
        }
        let end = (info.BaseAddress as usize).saturating_add(info.RegionSize);
        if (address as usize).saturating_add(4) > end {
            return None;
        }
        Some(std::ptr::read_unaligned(address as usize as *const u32))
    }
}

/// Whether the clip a facing command waits on holds its last frame, read
/// from its animation track: object = [record+0x34], puppet =
/// [[object+0x9C]+0x18], track = puppet + 8 + [object+0xEC] * 0x14C, flag
/// 1 of [track+0x13C]. Falls back to the command's own operand (zero sets
/// that flag).
fn clip_holds_at_end(record: u32, operand: i32) -> bool {
    let track = || {
        let object = read_u32(record.wrapping_add(0x34)).filter(|&v| v != 0)?;
        let thing = read_u32(object.wrapping_add(0x9C)).filter(|&v| v != 0)?;
        let puppet = read_u32(thing.wrapping_add(0x18)).filter(|&v| v != 0)?;
        let slot = read_u32(object.wrapping_add(0xEC)).filter(|&v| v <= 3)?;
        let track = puppet
            .wrapping_add(8)
            .wrapping_add(slot.wrapping_mul(0x14C));
        read_u32(track.wrapping_add(0x13C))
    };
    track().map_or(operand == 0, |flags| flags & 1 != 0)
}

unsafe extern "C" fn face_complete(record: u32, operand: i32) -> i32 {
    type Test = unsafe extern "C" fn(u32, i32) -> i32;
    let original = FACE_ORIGINAL.load(Ordering::Acquire);
    // SAFETY: the jump here is written only after the trampoline is
    // stored; the trampoline runs the moved prologue and the rest of the
    // game's own function, with the same arguments.
    let finished = unsafe {
        let test: Test = std::mem::transmute(original as usize);
        test(record, operand)
    };
    if finished == 0 || !FPS60.load(Ordering::Relaxed) {
        return finished;
    }
    let base = BASE.load(Ordering::Relaxed);
    let counter = base.wrapping_add(STEP_COUNTER.wrapping_sub(PREFERRED_BASE));
    // SAFETY: a dword in the checked executable's data section.
    let step = unsafe { std::ptr::read_volatile(counter as usize as *const u32) };
    if step % FACE_YIELD_PERIOD == 0 && clip_holds_at_end(record, operand) {
        return 0;
    }
    finished
}

/// The frame counter's 30 Hz clock while 60 fps is on, in ticks.
static TICKS: std::sync::Mutex<Option<(std::time::Instant, f64)>> = std::sync::Mutex::new(None);

/// Called once per presented frame (game thread): at 60 fps, keeps the
/// per-frame counter advancing 30 times a second, its authored rate.
pub fn frame() {
    let base = BASE.load(Ordering::Relaxed);
    let mut ticks = TICKS.lock().unwrap_or_else(|e| e.into_inner());
    if base == 0 || !FPS60.load(Ordering::Relaxed) {
        *ticks = None;
        return;
    }
    let cell = base.wrapping_add(FRAME_TICKS.wrapping_sub(PREFERRED_BASE)) as usize as *mut u32;
    let now = std::time::Instant::now();
    // SAFETY: a dword in the checked executable's data section, written
    // on the game thread between frames.
    unsafe {
        let (last, count) = ticks.get_or_insert_with(|| (now, f64::from(cell.read_volatile())));
        // A pause or a load is not played time.
        let seconds = now.duration_since(*last).as_secs_f64().min(0.1);
        *last = now;
        *count += seconds * 30.0;
        // Truncation is the counter's own resolution.
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        cell.write_volatile(*count as u32);
    }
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PadMode {
    Play,
    Dialogue,
    Menu,
}

pub fn pad_mode() -> PadMode {
    let base = BASE.load(Ordering::Relaxed);
    if base == 0 {
        return PadMode::Menu;
    }
    // The inventory runs a nested loop that may keep the dialogue input
    // mode. Its own active flag takes priority over that mode.
    let field = |at: u32| {
        // SAFETY: these aligned words are inside the verified image.
        unsafe {
            std::ptr::read_volatile(base.wrapping_add(at.wrapping_sub(PREFERRED_BASE)) as *const u32)
        }
    };
    if field(0x6cf6a0) != 0 {
        return PadMode::Menu;
    }
    match field(INPUT_MODE) {
        4 => PadMode::Dialogue,
        0 if field(MOUSE_ENABLED) != 0 => PadMode::Play,
        _ => PadMode::Menu,
    }
}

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
