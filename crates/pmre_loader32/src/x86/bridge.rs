//! Run the campaign and original callbacks on the same x86 game thread.
use super::{log::log, modules::Module};
use crate::engine::{Op, drive};

pub fn verify(bytes: &[u8]) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    if Sha256::digest(bytes).as_slice()
        != [
            0x7d, 0x60, 0xaa, 0x79, 0xe7, 0xd8, 0x48, 0x39, 0xb8, 0xf1, 0xec, 0x9c, 0x36, 0x84,
            0x37, 0xc2, 0x72, 0xeb, 0x3d, 0xdd, 0x9a, 0xe6, 0x66, 0xdb, 0x1b, 0x86, 0xd1, 0x64,
            0xca, 0xda, 0x50, 0x89,
        ]
    {
        return Err("engine requires the supported Japanese WMAIN.EXE".into());
    }
    Ok(())
}

static BASE: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

fn va(preferred: u32) -> u32 {
    BASE.get()
        .unwrap()
        .wrapping_add(preferred.wrapping_sub(super::WMAIN_BASE))
}

pub fn install(exe: &Module) -> Result<(), String> {
    if exe.size != super::WMAIN_SIZE || exe.entry.wrapping_sub(exe.base) != 0x9cfd0 {
        return Err("engine: unexpected image layout".into());
    }
    BASE.set(exe.base).map_err(|_| "game already linked")?;
    expand_render_buffers()?;
    // Existing cdecl player callbacks, owned by the verified game.
    for (slot, original, replacement) in [
        (0x4b7210, 0x448d3f, cheats::check_life as *const () as u32),
        (0x4b722c, 0x44a40e, cheats::steer as *const () as u32),
        (0x4b7234, 0x44c1dd, cheats::ground_walls as *const () as u32),
        (
            0x4b7300,
            0x44e87f,
            controller::move_object as *const () as u32,
        ),
        (0x4b7344, 0x44c40d, cheats::air_walls as *const () as u32),
        (0x4b7374, 0x44c40d, cheats::air_walls as *const () as u32),
        (0x4b73a4, 0x44c40d, cheats::air_walls as *const () as u32),
        (0x4b7390, 0x44efd2, cheats::fall as *const () as u32),
        (0x4b73a0, 0x44c5fe, controller::try_grab as *const () as u32),
        (
            0x4b73c0,
            0x44f8e8,
            controller::vine_update as *const () as u32,
        ),
    ] {
        if get(slot) != va(original) {
            return Err(format!("unexpected player callback at {slot:#x}"));
        }
        set(slot, replacement);
    }
    // Verify every original call before installing game-thread callbacks.
    // SAFETY: the image was verified before mapping. Its code is writable
    // for compatibility fixes and the entry point has not run yet.
    unsafe {
        let damage = cheats::damage as *const () as u32;
        let border = subtitles::border as *const () as u32;
        for (address, original, target) in [
            (0x4048f3, 0x40e42a, draw_distance as *const () as u32),
            (0x404f29, 0x40e42a, draw_distance as *const () as u32),
            (
                0x430d91,
                0x4183fa,
                controller::dialogue_camera as *const () as u32,
            ),
            (0x4318f0, 0x46b255u32, subtitles::shadow as *const () as u32),
            (0x431983, 0x46b255, border),
            (0x4319b4, 0x46b255, border),
            (0x4319e9, 0x46b255, border),
            (0x431a2a, 0x46b255, border),
            (
                0x431a73,
                0x46b255,
                subtitles::foreground as *const () as u32,
            ),
            (0x498ff2, 0x43e660u32, driver as *const () as u32),
            (0x447c60, 0x4184bc, controller::follow as *const () as u32),
            (
                0x44adf3,
                0x44e800,
                controller::grab_object as *const () as u32,
            ),
            (
                0x4505b0,
                0x464efe,
                controller::turret_axis as *const () as u32,
            ),
            (
                0x450656,
                0x464efe,
                controller::turret_axis as *const () as u32,
            ),
            (0x465776, 0x4654da, controller::bindings as *const () as u32),
            (
                0x44f8f0,
                0x464efe,
                controller::vine_axis as *const () as u32,
            ),
            (
                0x44aced,
                0x464efe,
                controller::roll_axis as *const () as u32,
            ),
            (0x44907c, 0x4184bc, controller::follow as *const () as u32),
            (0x44cb02, 0x4184bc, controller::follow as *const () as u32),
            (0x44cb80, 0x4184bc, controller::follow as *const () as u32),
            (0x418b9f, 0x4944eb, controller::pitch as *const () as u32),
            (
                0x44c751,
                0x44f8b4,
                controller::grab_rope as *const () as u32,
            ),
            (
                0x44fbf2,
                0x46524e,
                controller::rope_action as *const () as u32,
            ),
            (
                0x44fc5b,
                0x46524e,
                controller::rope_action as *const () as u32,
            ),
            (
                0x418684,
                0x419057,
                controller::interpolate as *const () as u32,
            ),
            (0x42fe0b, 0x45e8d2, cheats::dialog as *const () as u32),
            (
                0x443034,
                0x4465a4,
                inventory::before_list as *const () as u32,
            ),
            (
                0x4430cf,
                0x462bdf,
                inventory::after_list as *const () as u32,
            ),
            (0x4431da, 0x43ea72, inventory::frame as *const () as u32),
            (0x4432e6, 0x443cac, inventory::weapons as *const () as u32),
            (
                0x444012,
                0x43ea72,
                inventory::weapon_frame as *const () as u32,
            ),
            (
                0x444019,
                0x45f4a9,
                inventory::paused_weapon_frame as *const () as u32,
            ),
            (
                0x4431e1,
                0x45f4a9,
                inventory::paused_frame as *const () as u32,
            ),
            (0x44865a, 0x459d3e, damage),
            (0x44912b, 0x459d3e, damage),
            (0x44f43e, 0x459d3e, damage),
            (0x448299, 0x44ff20, cheats::hazard as *const () as u32),
        ] {
            let call = std::slice::from_raw_parts_mut(va(address) as *mut u8, 5);
            let expected = original.wrapping_sub(address.wrapping_add(5));
            if call[0] != 0xe8 || call[1..] != expected.to_le_bytes() {
                return Err(format!("unexpected game call at {address:#x}"));
            }
            call[1..].copy_from_slice(
                &target
                    .wrapping_sub(va(address).wrapping_add(5))
                    .to_le_bytes(),
            );
            windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache(
                windows_sys::Win32::System::Threading::GetCurrentProcess(),
                call.as_ptr().cast(),
                call.len(),
            );
        }
    }
    log!("engine: linked game driver");
    Ok(())
}

extern "C" fn driver() -> u32 {
    let mut frames = 0u64;
    if let Err(e) = drive(&mut |op, arg| {
        if op == Op::Present {
            frames = frames.saturating_add(1);
            if frames == 1 || frames.is_multiple_of(300) {
                log!("engine: frame {frames}");
            }
        } else if (op as u8) < Op::BeginFrame as u8 && !matches!(op, Op::Playing | Op::Faded) {
            log!("engine: {op:?}");
        }
        Ok(perform(op, arg))
    }) {
        log!("engine: {e}");
        super::present::set_state(super::present::GameState::Failed(e.to_string()));
    }
    0
}

// The signatures below are the Japanese build's cdecl calls. Every argument
// occupies one word, including pointers and the bit patterns of floats.
macro_rules! invoke {
    ($address:literal $(, $arg:expr)* $(,)?) => {{
        // SAFETY: only fixed entry points in the verified module, called on
        // the game thread with their original argument lists.
        let f: extern "C" fn($(invoke!(@word $arg)),*) -> u32 =
            unsafe { std::mem::transmute(va($address) as usize) };
        f($($arg),*)
    }};
    (@word $arg:expr) => { u32 };
}

pub const DEFAULT_DISTANCE: u32 = 200;
pub const MAX_DISTANCE: u32 = 400;
static DISTANCE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(DEFAULT_DISTANCE);

pub fn set_draw_distance(percent: u32) {
    DISTANCE.store(
        percent.clamp(100, MAX_DISTANCE),
        std::sync::atomic::Ordering::Relaxed,
    );
}

// The native sector pass clamps its radius to 2..=64 before squaring it.
// Keep the same upper bound in both world traversal paths.
const fn scaled_radius(original: u32, percent: u32) -> u32 {
    if original >= 64 || percent <= 100 {
        return original;
    }
    let scaled = original
        .saturating_mul(percent)
        .saturating_add(50)
        .saturating_div(100);
    if scaled > 64 { 64 } else { scaled }
}

thread_local! {
    static FOG_RANGE: std::cell::Cell<(u32, u32)> = const { std::cell::Cell::new((100, 0)) };
}

// Table fog is also used by deferred draws. Read the current frame's
// range once per draw, keeping the Direct3D state unchanged.
pub(super) fn fog_range(start: f32, end: f32) -> [f32; 2] {
    let (percent, radius) = FOG_RANGE.get();
    if percent > 100 && start >= 0. && end > start && end < radius as f32 {
        let far = (end * percent as f32 / 100.).min(radius as f32);
        [start * (far / end), far]
    } else {
        [start, end]
    }
}

extern "C" fn draw_distance(world: u32, zone: u32) -> u32 {
    // Preserve zone transitions and leave the separate emitter query alone.
    let radius = invoke!(0x40e42a, world, zone);
    let percent = DISTANCE.load(std::sync::atomic::Ordering::Relaxed);
    if percent == 100 || !super::gamepad::controls::enabled() {
        return radius;
    }
    let extended = scaled_radius(radius, percent);
    FOG_RANGE.set((percent, extended));
    // 0x419800 rebuilds the vertex fog interval immediately before the
    // sector pass. Extend only this frame's copy, never the level data.
    // Otherwise newly visible geometry is already completely fogged.
    if get(0x5bdc7c) != 0 {
        let start = f32::from_bits(get(0x5bdcd4));
        let end = f32::from_bits(get(0x5bdcbc));
        let [near, far] = fog_range(start, end);
        if far > end {
            set(0x5bdcd4, near.to_bits());
            set(0x5bdcbc, far.to_bits());
            set(0x5bdccc, (far - near).to_bits());
        }
    }
    extended
}

// The verified Japanese renderer uses fixed pools with independent limits.
fn expand_render_buffers() -> Result<(), String> {
    let patch = |at, old, new| {
        let operand = va(at) as *mut u32;
        // SAFETY: immediate operands in the verified writable image,
        // before any native thread is started.
        unsafe {
            if operand.read_unaligned() != old {
                return Err(format!("unexpected renderer operand at {at:#x}"));
            }
            operand.write_unaligned(new);
        }
        Ok(())
    };
    // The live model list (8a299c) feeds an unchecked pointer array in
    // the draw pass. Move that array below the original locals, keeping
    // the stack frame within one page. Update insert, sort and read.
    const MODELS: u32 = 512;
    const FRAME: u32 = 0x4d8 + 4 * MODELS;
    const _: () = assert!(FRAME < 4096);
    patch(0x410891, 255, MODELS)?;
    patch(0x41101d, 0x4d8, FRAME)?;
    for at in [0x4110c8, 0x4110ed, 0x41113a] {
        patch(at, 0x408u32.wrapping_neg(), FRAME.wrapping_neg())?;
    }

    // The deferred renderer allocates 184-byte draw records and groups
    // their linked lists by material. One model can emit several records.
    // The group limit is a sign-extended imm8. Keep it positive.
    const DRAWS: u32 = 16384;
    const GROUPS: u8 = 127;
    const POINTS: u32 = 32768;
    static mut QUEUE: [[u32; 46]; DRAWS as usize] = [[0; 46]; DRAWS as usize];
    static mut HEADS: [[u32; 3]; GROUPS as usize] = [[0; 3]; GROUPS as usize];
    static mut POSITIONS: [[u32; 4]; POINTS as usize] = [[0; 4]; POINTS as usize];
    static mut COLORS: [u32; POINTS as usize] = [0; POINTS as usize];
    patch(0x402040, va(0x4dfdb0), (&raw mut QUEUE) as u32)?;
    patch(0x40202a, 4096, DRAWS)?;
    for at in [0x401f56, 0x401f8c, 0x4021b1] {
        patch(at, va(0x597db8), (&raw mut HEADS) as u32)?;
    }
    // SAFETY: the immediate follows the relocated count in cmp [5980b8],64.
    unsafe {
        let limit = va(0x401fa8) as *mut u8;
        if limit.read() != 64 {
            return Err("unexpected material group limit".into());
        }
        limit.write(GROUPS);
    }
    let positions = (&raw mut POSITIONS) as u32;
    for at in [0x40214f, 0x402437] {
        patch(at, va(0x4bfd80), positions)?;
    }
    for at in [0x40208d, 0x4020ad, 0x4020c6] {
        patch(at, va(0x4bfd88), positions.wrapping_add(8))?;
    }
    for at in [0x40210f, 0x40244a] {
        patch(at, va(0x5980c0), (&raw mut COLORS) as u32)?;
    }
    patch(0x40213c, 8192, POINTS)?;

    // World and model clipping share a separate array of transformed
    // vertices. The renderer caches their indices in 16-bit fields.
    static mut TRANSFORMED: [[u32; 16]; POINTS as usize] = [[0; 16]; POINTS as usize];
    let vertices = (&raw mut TRANSFORMED) as u32;
    for at in [
        0x419e3a, 0x41a110, 0x41a1a8, 0x41a225, 0x41b505, 0x41b72a, 0x41b804, 0x41bf35, 0x41c12e,
        0x41c1c6,
    ] {
        patch(at, va(0x5c20b0), vertices)?;
    }
    patch(0x41a302, va(0x5c20b1), vertices.wrapping_add(1))?;
    for at in [0x41ba97, 0x41c4a5] {
        patch(at, va(0x5c20b2), vertices.wrapping_add(2))?;
    }
    for at in [0x41a0f1, 0x41b6ee, 0x41c0f7] {
        patch(at, 16384, POINTS)?;
    }
    // The stock 8192 x 12-byte face array ends at the material heads.
    // Some sectors append a whole batch after a single capacity check.
    // Keep extra space for that last batch, outside the image.
    const LIMIT: u32 = 32768;
    static mut FACES: [[u32; 3]; 65536] = [[0; 3]; 65536];
    let base = (&raw mut FACES) as u32;
    for at in [
        0x405773, 0x405891, 0x405a3b, 0x405ccc, 0x405ef3, 0x4061bb, 0x406481, 0x4067de, 0x406968,
        0x4079a1,
    ] {
        patch(at, va(0x8a7040), base)?;
    }
    for at in [0x405a41, 0x405eed, 0x4061b5, 0x40647b, 0x4067d8] {
        patch(at, va(0x8a7044), base.wrapping_add(4))?;
    }
    // Preserve the separate flush threshold in the model renderer.
    for at in [
        0x404b41, 0x404ca2, 0x404e29, 0x405738, 0x405856, 0x405a58, 0x4064b9,
    ] {
        patch(at, 8192, LIMIT)?;
    }
    Ok(())
}

pub mod camera;
pub mod cheats;
pub mod controller;
mod inventory;
pub mod subtitles;

fn get(address: u32) -> u32 {
    // SAFETY: these fields are aligned words in the verified game image.
    unsafe { std::ptr::read_volatile(va(address) as *const u32) }
}

fn set(address: u32, value: u32) {
    // SAFETY: only fixed game-owned globals are written by the game thread.
    unsafe { std::ptr::write_volatile(va(address) as *mut u32, value) }
}

const LEVEL: u32 = 0x883b2c;
const STATE: u32 = 0x883b28;
const MENU: u32 = 0x6cf698;
const PAUSED: u32 = 0x883b04;
const DT: u32 = 0x86aed4;

fn movie(path: u32, skippable: u32) {
    let mut buffer = [0u8; 132];
    let out = buffer.as_mut_ptr() as u32;
    invoke!(0x43fa4b, out, path);
    invoke!(0x46c22a, out, 1, skippable);
}

fn level_field(field: u32) -> Option<u32> {
    let level = get(LEVEL);
    (level < 11).then(|| get(field.wrapping_add(level.wrapping_mul(12))))
}

const TIMER_INDEX: u32 = 0x86ba58;
const TIMER_COUNT: u32 = 0x86aee0;
const TIMER_CONTEXT: u32 = 0x86aee4;

fn timer_slot(index: u32) -> Option<u32> {
    (index < 64).then(|| 0x86af00u32.wrapping_add(index.wrapping_mul(44)))
}

fn next_timer(mut index: u32) -> u32 {
    while let Some(slot) = timer_slot(index) {
        if get(slot.wrapping_add(20)) != 0 {
            break;
        }
        index = index.wrapping_add(1);
    }
    set(TIMER_INDEX, index);
    index
}

fn timer_op(op: Op, arg: u32) -> u32 {
    let index = get(TIMER_INDEX);
    let Some(slot) = timer_slot(index) else {
        return 64;
    };
    let callback = get(slot.wrapping_add(20));
    if callback == 0 {
        return next_timer(index.wrapping_add(1));
    }
    let delay = slot.wrapping_add(36);
    match op {
        Op::TimerDelay => return get(delay),
        Op::FireTimer => {
            set(delay, arg);
            set(TIMER_CONTEXT, va(slot));
            let dest = get(slot.wrapping_add(28));
            // SAFETY: the game's active timer owns its optional context
            // destination and no-argument cdecl callback. Both are already
            // relocated by the loader.
            unsafe {
                if dest != 0 {
                    std::ptr::write_unaligned(dest as *mut u32, get(slot.wrapping_add(32)));
                }
                let fire: extern "C" fn() -> u32 = std::mem::transmute(callback as usize);
                return fire();
            }
        }
        Op::SaveTimer => set(delay, arg),
        Op::CancelTimer => {
            set(TIMER_COUNT, get(TIMER_COUNT).wrapping_sub(1));
            if get(slot.wrapping_add(28)) != 0 {
                invoke!(0x495892, get(slot.wrapping_add(32)));
            }
            set(slot.wrapping_add(20), 0);
        }
        _ => unreachable!(),
    }
    next_timer(index.wrapping_add(1))
}

fn perform(op: Op, arg: u32) -> u32 {
    use Op::*;
    match op {
        Initialize => return invoke!(0x43e693),
        Interactive => return get(0x6cf6cc),
        Shutdown => {
            invoke!(0x43eb34);
        }
        Done => {}
        Begin => {
            set(0x883b08, 1);
            set(STATE, 0);
            set(LEVEL, get(0x6cf69c));
            invoke!(0x49919e, va(0x43f712));
            set(PAUSED, 0);
            return get(0x6cf6d4);
        }
        Menu => {
            set(0x883b00, 0);
            set(LEVEL, get(0x6cf69c));
            invoke!(0x46f293, 0, 23);
            set(MENU, 1);
            cheats::update_availability();
            return invoke!(0x440425);
        }
        Custom => return get(0x6cf6c8),
        LoadCustom => {
            set(LEVEL, u32::MAX);
            invoke!(0x43f819, va(0x883b34));
        }
        LoadLevel => {
            let Some(path) = level_field(0x4b0380) else {
                return 0;
            };
            if invoke!(0x4a7c30, va(0x5bd3ac), path) != 0 {
                return invoke!(0x43f819, path);
            }
            return 1;
        }
        LevelError => {
            invoke!(0x43f6f2, invoke!(0x43de0f, 311));
        }
        Movie => {
            if let Some(path) = level_field(0x4b0388)
                && invoke!(0x4a7c30, va(0x5bd3ac), path) != 0
            {
                movie(path, 1);
            }
        }
        StartMusic => {
            invoke!(0x46f293, 0, 5);
            invoke!(
                0x43dc05,
                15,
                0.5f32.to_bits(),
                0.3f32.to_bits(),
                get(LEVEL).wrapping_add(100),
                0.5f32.to_bits(),
                0
            );
        }
        FadeIn => {
            controller::reset_camera();
            invoke!(0x439440, 1, 4f32.to_bits(), 0, 0, 0, 0);
            set(MENU, 0);
            set(STATE, 2);
        }
        Playing => return get(STATE),
        FadeOut | FastFade => {
            let duration = if op == FadeOut { 0.5f32 } else { 0.01 };
            invoke!(0x439440, 2, duration.to_bits(), 1, 0, 0, 0);
        }
        Faded => return get(0x6c753c),
        NextLevel => {
            invoke!(0x46f293, 0, 6);
            set(LEVEL, get(LEVEL).wrapping_add(1));
        }
        Back => {
            invoke!(0x46f293, 0, 6);
            invoke!(0x46bd0d, 640, 480);
            set(MENU, 1);
            invoke!(0x446f6d);
        }
        Resolve => return invoke!(0x43fc50, get(STATE).wrapping_sub(4)),
        Retry => {
            invoke!(0x46f293, 0, 6);
            invoke!(0x46f293, 0, 7);
            set(0x8756c0, get(0x8756c0).wrapping_add(1));
            set(MENU, 1);
        }
        ExitLevel => {
            invoke!(0x46f293, 0, 6);
            set(MENU, 1);
            set(0x883b00, 1);
        }
        CheckEnd => {
            set(0x6cf69c, 0);
            if get(0x883b00) != 0 {
                return 1;
            }
            if get(LEVEL).cast_signed() >= 11 {
                return 2;
            }
        }
        Ending => {
            invoke!(0x46bd0d, 640, 480);
            movie(va(0x4b0970), 0);
            invoke!(0x446f6d);
            invoke!(0x446b60);
        }
        Leave => {
            invoke!(0x46f293, 0, 4);
        }
        BeginFrame => {
            controller::refresh();
            cheats::update_availability();
            invoke!(0x475a45);
            invoke!(0x4181a9, get(0x8a28dc));
            invoke!(0x401d30);
            invoke!(0x46bfd8);
            return get(PAUSED) | get(MENU);
        }
        Delta => return get(DT),
        Target => return get(0x86ba54),
        StartTick => {
            set(0x86ba54, arg);
            set(DT, (1.0f32 / 32.0).to_bits());
            return get(0x86aee8);
        }
        Tick => {
            invoke!(0x41f0e9, get(0x8a2820), arg);
            return if get(TIMER_COUNT) == 0 {
                64
            } else {
                next_timer(0)
            };
        }
        TimerDelay | FireTimer | SaveTimer | CancelTimer => return timer_op(op, arg),
        FinishTick => {
            cheats::health();
            cheats::jump();
            invoke!(0x46f379, 0, 14, get(DT));
            cheats::health();
            set(0x4baf20, get(0x4baf20).wrapping_add(1));
            return get(0x86aee8);
        }
        SetClock => set(0x86aee8, arg),
        Blend => set(0x86aedc, arg),
        RestoreDelta => set(DT, arg),
        Events => {
            FOG_RANGE.set((100, 0));
            camera::begin();
            controller::draw_world();
            camera::project_target();
            return get(PAUSED);
        }
        Simulate => {
            invoke!(0x46f379, 0, 13, get(DT));
            cheats::health();
        }
        Render => {
            invoke!(0x402155);
            invoke!(0x46f379, 0, 17, get(DT));
            camera::finish();
            return u32::from(get(0x6cf6d8) == 1 || get(0x884a48) != 0);
        }
        Delay => {
            for _ in 0..200_000 {
                invoke!(0x475ab1);
            }
            invoke!(0x475a45);
        }
        Present => {
            FOG_RANGE.set((100, 0));
            invoke!(0x484d41);
            invoke!(0x46c009);
            invoke!(0x475ab1);
        }
    }
    0
}

const _: () = {
    assert!(scaled_radius(17, 100) == 17);
    assert!(scaled_radius(17, 150) == 26);
    assert!(scaled_radius(17, 200) == 34);
    assert!(scaled_radius(32, 400) == 64);
    assert!(scaled_radius(0, 200) == 0);
};
