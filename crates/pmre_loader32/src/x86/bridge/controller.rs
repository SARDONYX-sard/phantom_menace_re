//! Optional twin-stick controls, on the game thread only.
use super::super::gamepad::controls;
use super::{get, set, va};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
// The toggle survives a lost target. LOCKED means an actor is currently tracked.
pub static LOCK_MODE: AtomicBool = AtomicBool::new(false);
pub static LOCKED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Default)]
struct View {
    yaw: Option<f32>,
    locked: bool,
    target: u32,
    point: [f32; 3],
    held: bool,
    flick: i8,
}
thread_local! {static VIEW:Cell<View>=Cell::default();}

// Keep the player's vertical aim across temporary input handoffs (lifts,
// menus and dialogue), independently of the follow camera's zone presets.
thread_local! {static PITCH: Cell<f32> = const { Cell::new(332.) };}

// Keep the follow camera on a continuous arc across the horizon. The
// engine normalizes 360..420 to 0..60 when it builds the view matrix.
const MAX_UP: f32 = 60.;
const fn continuous_pitch(angle: f32) -> f32 {
    if angle < 180. { angle + 360. } else { angle }
}

const fn aim_pitch(previous: f32, stick: f32, dt: f32) -> f32 {
    (continuous_pitch(previous) - stick * 75. * dt).clamp(275., 360. + MAX_UP)
}

// A held takeoff or interact button is not a second request to jump off
// or drop the rope. Only the two queries inside the rope handler use this.
thread_local! {
    static ROPE_HELD: Cell<u32> = const {Cell::new(0)};
    static DETACH: Cell<Option<u32>> = const {Cell::new(None)};
}

pub(super) extern "C" fn vine_update() {
    // Hanging skips the normal steering callback. Orbit independently
    // here so the character stays aligned with the vine.
    if active() {
        let right = controls::sample().right;
        let mut view = VIEW.get();
        if view.locked || right != [0.; 2] {
            view.locked = false;
            view.target = 0;
            LOCKED.store(false, Relaxed);
            let yaw = view.yaw.unwrap_or_else(|| real(0x6d1fa0));
            orbit(&mut view, yaw, right, real(0x6d1d74).clamp(0., 0.1));
            VIEW.set(view);
        }
    }
    DETACH.set(None);
    invoke!(0x44f8e8);
    if DETACH.get().is_some() && get(0x6d1d60) == va(0x4b73b0) {
        // The forward clearance test rejected the leap. Leave the vine
        // using the game's fall state instead of jumping through the wall.
        invoke!(0x44ef21);
    }
}

pub(super) extern "C" fn try_grab() {
    // A failed leap can leave the player inside the same grip volume.
    // Skip the catch until the player has fallen clear of it.
    if DETACH
        .get()
        .is_some_and(|tick| get(0x4baf20).wrapping_sub(tick) < 8)
    {
        return;
    }
    DETACH.set(None);
    invoke!(0x44c5fe);
}
pub(super) extern "C" fn grab_rope() -> u32 {
    let held = [3, 6].into_iter().fold(0, |mask, action| {
        if invoke!(0x46524e, action, 0) != 0 {
            mask | (1 << action)
        } else {
            mask
        }
    });
    ROPE_HELD.set(held);
    invoke!(0x44f8b4)
}
pub(super) extern "C" fn rope_action(action: u32, count: u32) -> u32 {
    let down = invoke!(0x46524e, action, count);
    let pressed = ROPE_HELD.with(|held| filter_rope_action(held, action, down));
    if pressed != 0 && active() {
        DETACH.set(Some(get(0x4baf20)));
    }
    pressed
}
fn filter_rope_action(held: &Cell<u32>, action: u32, down: u32) -> u32 {
    let bit = 1u32.wrapping_shl(action);
    if down == 0 {
        held.set(held.get() & !bit);
    }
    if held.get() & bit == 0 { down } else { 0 }
}

fn real(at: u32) -> f32 {
    f32::from_bits(get(at))
}
fn active() -> bool {
    super::cheats::player_active() && get(0x6d841c) == 0 && controls::enabled()
}

// Replace only the gameplay binding pass. Leave OBI.INI, its in-memory
// editor tables, menu navigation and the mouse setup untouched.
thread_local! {static APPLIED:Cell<Option<(bool,[u8;20])>>=const{Cell::new(None)};}
pub(super) extern "C" fn bindings() -> u32 {
    let p = controls::profile();
    APPLIED.set(Some((p.enabled, p.keys)));
    if !p.enabled {
        return invoke!(0x4654da);
    }
    // In the same order as the native keyboard options. Yaw and forward
    // are signed axes. The final key (target lock) is loader-only.
    let actions = [
        0, 0, 1, 1, 2, 3, 4, 5, 6, 7, 9, 11, 12, 13, 14, 15, 16, 20, 21,
    ];
    for (i, (action, key)) in actions.into_iter().zip(p.keys).enumerate() {
        let flags = if matches!(i, 1 | 3 | 7) { 4 } else { 0 };
        let bind = |k: u8| {
            let record = invoke!(0x464a73, action, u32::from(k), flags);
            if action == 0 && record != 0 {
                // SAFETY: the binding function returns a three-word
                // entry. Match the original keyboard yaw scale.
                unsafe {
                    (record as *mut u32).add(2).write(0.02f32.to_bits());
                }
            }
        };
        bind(key);
        if let Some(&alt) = [0xcb, 0xcd, 0xc8, 0xd0].get(i)
            && !p.keys.contains(&alt)
        {
            bind(alt);
        }
    }
    invoke!(0x4656ec)
}

pub(super) fn refresh() {
    if !controls::enabled() {
        LOCK_MODE.store(false, Relaxed);
        LOCKED.store(false, Relaxed);
    }
    if get(0x6d841c) != 0 {
        return;
    }
    let p = controls::profile();
    if APPLIED
        .get()
        .is_some_and(|prev| prev != (p.enabled, p.keys))
    {
        // Invalidate the cached mode so the game clears and rebuilds
        // the action table itself, at a frame boundary.
        set(0x6d841c, u32::MAX);
        invoke!(0x465741, 0);
        VIEW.set(View::default());
        LOCKED.store(false, Relaxed);
    }
}

// Use the dead-zoned stick before camera sensitivity. A direct reversal
// also counts as a new flick even when no frame sampled the center.
const fn switch_direction(held: &mut i8, [x, y]: [f32; 2]) -> i8 {
    if x.abs() < 0.25 {
        *held = 0;
    }
    if x.abs() >= 0.6 && x.abs() > y.abs() {
        let side = if x > 0. { 1 } else { -1 };
        if *held != side {
            *held = side;
            return side;
        }
    }
    0
}

// Rightward turns decrease yaw. Favor the next bearing on that side,
// breaking ties by distance, and never snap behind the player.
fn switch_rank(yaw: f32, angle: f32, side: i8, distance: f32) -> Option<(f32, f32)> {
    let turn = ((yaw - angle) * side as f32).rem_euclid(360.);
    (turn > 0. && turn <= 90.).then_some((turn, distance))
}

// Use the ranged attack search to acquire. Keep only an identity and
// look it up in the live combat list before reading its position again.
fn target(yaw: f32, identity: u32, cone: f32, side: i8) -> Option<(u32, f32, [f32; 3])> {
    let player = get(0x6d1d0c);
    let list = get(0x8a299c);
    if player == 0 || list == 0 {
        return None;
    }
    // SAFETY: only read the player or a current live combat object
    // during this game-thread search. Never dereference a cached identity.
    let position = |object: u32| unsafe {
        (object as *const f32)
            .add(6)
            .cast::<[f32; 3]>()
            .read_unaligned()
    };
    let [px, py, _] = position(player);
    let locate = |enemy| {
        let [x, y, z] = position(enemy);
        let (dx, dy) = (x - px, y - py);
        let distance = dx.hypot(dy);
        (0.001..=15.).contains(&distance).then(|| {
            let angle = (-dx).atan2(dy).to_degrees().rem_euclid(360.);
            ((enemy, angle, [x, y, z + 0.6]), distance)
        })
    };
    if identity == 0 {
        let enemy = invoke!(
            0x413932,
            player,
            2,
            yaw.to_bits(),
            cone.to_bits(),
            15f32.to_bits(),
            1
        );
        if enemy == 0 {
            return None;
        }
        return locate(enemy).map(|(hit, _)| hit);
    }

    let mut current = None;
    let mut next = None;
    let mut best = (f32::INFINITY, f32::INFINITY);
    invoke!(0x46e96c, list);
    loop {
        let object = invoke!(0x46e98f, list);
        if object == 0 {
            break;
        }
        if object != identity && side == 0 {
            continue;
        }
        // SAFETY: match the native search's active, class and model checks.
        let record = object as *const u32;
        if unsafe {
            record.read() & 1 == 0 || record.add(1).read() != 2 || record.add(5).read() == 0
        } {
            continue;
        }
        let Some((hit, distance)) = locate(object) else {
            continue;
        };
        if object == identity {
            current = Some(hit);
        } else if let Some(rank) = switch_rank(yaw, hit.1, side, distance)
            && rank < best
        {
            best = rank;
            next = Some(hit);
        }
    }
    next.or(current)
}

// Free movement turns toward the stick and synthesizes forward. A held
// object fixes the actor's facing, so its two handlers need signed input.
const fn object_direction(flags: u32, [x, y]: [f32; 2]) -> u32 {
    if x == 0. && y == 0. {
        return flags;
    }
    let direction = if y.abs() < 0.1 || y.abs() < x.abs() * 0.5 {
        0
    } else if y > 0. {
        2
    } else {
        1
    };
    (flags & !3) | direction
}
fn object_input() {
    if active() {
        let flags = get(0x6d1e54);
        let directed = object_direction(flags, controls::sample().left);
        if flags != directed {
            set(0x6d1e54, directed);
        }
    }
}
pub(super) extern "C" fn grab_object() -> u32 {
    object_input();
    invoke!(0x44e800)
}
pub(super) extern "C" fn move_object() -> u32 {
    object_input();
    invoke!(0x44e87f)
}

fn native_axis(axis: u32) -> f32 {
    // SAFETY: both verified call sites use the original cdecl float reader.
    let read: extern "C" fn(u32) -> f32 = unsafe { std::mem::transmute(va(0x464efe) as usize) };
    read(axis)
}

// The mounted gun reads the same two axes as walking. Its elevation
// control must not receive the synthetic forward key from free movement.
const fn turret_aim([x, y]: [f32; 2]) -> Option<[f32; 2]> {
    if x == 0. && y == 0. {
        None
    } else {
        Some([-x.clamp(-1., 1.), y.clamp(-1., 1.)])
    }
}

pub(super) extern "C" fn turret_axis(axis: u32) -> f32 {
    if active() {
        let pad = controls::sample();
        if let Some(aim) = turret_aim(pad.left) {
            return aim[axis as usize];
        }
    }
    native_axis(axis)
}

// While hanging the game traverses the vine with the turn axis alone.
// Modern steering supplies forward for all stick directions, so feed the
// horizontal component here without turning the actor away from the vine.
pub(super) extern "C" fn vine_axis(axis: u32) -> f32 {
    let turn = native_axis(axis);
    if active() {
        lateral_axis(turn, controls::sample().left[0])
    } else {
        turn
    }
}

// The native side dodge queries the turn axis after
// checking action 5. Modern movement turns directly, leaving that axis
// at zero. Supply a direction only for this query, never for normal yaw.
const fn lateral_axis(turn: f32, stick_x: f32) -> f32 {
    if turn != 0. { turn } else { -stick_x }
}

pub(super) extern "C" fn roll_axis(axis: u32) -> f32 {
    let turn = native_axis(axis);
    if active() {
        let [x, y] = controls::sample().left;
        if let Some(longitudinal) = longitudinal_roll(turn, [x, y], get(0x6d1e54)) {
            // Neutral rolls follow the actor, even with an independent camera.
            if longitudinal != 0. {
                let yaw = VIEW.get().yaw.unwrap_or_else(|| real(0x6d1fa0));
                set(0x6d1fa0, facing([0., longitudinal], yaw).to_bits());
            }
            // Use the native landing roll along the requested heading.
            // Zero prevents the caller from starting a second side dodge.
            invoke!(0x44fd81, 0x3f);
            return 0.;
        }
        // A side dodge is relative to the actor. Undo the stick's turn
        // before the native dodge takes over, keeping screen left/right.
        if x.abs() > 0.1
            && let Some(yaw) = VIEW.get().yaw
        {
            set(0x6d1fa0, yaw.to_bits());
        }
        lateral_axis(turn, x)
    } else {
        turn
    }
}

const fn longitudinal_roll(turn: f32, [x, y]: [f32; 2], flags: u32) -> Option<f32> {
    if turn != 0. {
        return None;
    }
    if x != 0. || y != 0. {
        return if y.abs() > x.abs() { Some(y) } else { None };
    }
    Some(match flags & 3 {
        1 => -1.,
        2 => 1.,
        _ => 0.,
    })
}

fn facing([x, y]: [f32; 2], yaw: f32) -> f32 {
    (yaw - x.atan2(-y).to_degrees()).rem_euclid(360.)
}

fn movement_heading([x, y]: [f32; 2], yaw: f32, backward: bool) -> f32 {
    if backward {
        facing([-x, -y], yaw)
    } else {
        facing([x, y], yaw)
    }
}

fn swim_heading(current: f32, target: f32, dt: f32) -> f32 {
    let delta = (target - current + 180.).rem_euclid(360.) - 180.;
    let step = 540. * dt;
    (current + delta.clamp(-step, step)).rem_euclid(360.)
}

fn orbit(view: &mut View, yaw: f32, [rx, ry]: [f32; 2], dt: f32) -> f32 {
    let yaw = if view.locked {
        yaw
    } else {
        (yaw - rx * 145. * dt).rem_euclid(360.)
    };
    view.yaw = Some(yaw);
    if ry != 0. {
        PITCH.set(aim_pitch(PITCH.get(), ry, dt));
    }
    yaw
}

fn acquire(yaw: f32, previous: u32, just_enabled: bool, side: i8) -> Option<(u32, f32, [f32; 3])> {
    // Prefer an actor in front on the first press. After a kill the native
    // search with a zero cone searches the entire 15-unit radius.
    if (previous != 0 || just_enabled)
        && let Some(hit) = target(yaw, previous, 90., side)
    {
        return Some(hit);
    }
    target(yaw, 0, 0., 0)
}

const fn toggle_lock(enabled: bool, held: bool, pressed: bool) -> bool {
    enabled ^ (pressed && !held)
}

pub(super) fn steer() -> bool {
    if !active() || mounted() {
        LOCKED.store(false, Relaxed);
        if !in_dialogue() {
            VIEW.set(View::default());
        }
        return false;
    }
    let pad = controls::sample();
    let mut view = VIEW.get();
    let dt = real(0x6d1d74).clamp(0., 0.1);
    let [rx, ry] = pad.right;
    let mode = toggle_lock(LOCK_MODE.load(Relaxed), view.held, pad.lock);
    LOCK_MODE.store(mode, Relaxed);
    let just_enabled = mode && pad.lock && !view.held;
    view.held = pad.lock;
    let side = switch_direction(&mut view.flick, pad.raw_right);
    let mut yaw = view.yaw.unwrap_or_else(|| real(0x6d1fa0));
    if mode && let Some((identity, angle, point)) = acquire(yaw, view.target, just_enabled, side) {
        view.point = point;
        view.target = identity;
        yaw = angle;
        view.yaw = Some(angle);
    } else {
        view.target = 0;
    }
    view.locked = view.target != 0;
    if rx != 0. || ry != 0. {
        yaw = orbit(&mut view, yaw, pad.right, dt);
    }
    let moving = pad.left != [0.; 2];
    if moving {
        // Keep the camera independent of the actor, even before the first orbit.
        view.yaw = Some(yaw);
    }
    if !moving && !view.locked && get(0x6d1e54) & 12 != 0 && rx == 0. && ry == 0. {
        view.yaw = None;
    }
    LOCKED.store(view.locked, Relaxed);
    VIEW.set(view);
    // Swimming uses its own stroke timing and buoyancy, but passes
    // through the same heading/speed integrator as walking and jumps.
    let state = get(0x6d1d60).wrapping_sub(va(0x4b7248));
    if !matches!(state, 0 | 0x18 | 0xd8 | 0x108 | 0x138) {
        return false;
    }
    let tracking = view.locked && state != 0x18;
    if moving || view.locked {
        // The signed native speed already reverses travel for backward
        // input. Turn only the movement vector for diagonal strafing.
        let mut heading = if moving {
            movement_heading(pad.left, yaw, tracking && get(0x6d1e54) & 2 != 0)
        } else {
            yaw
        };
        if state == 0x18 {
            heading = swim_heading(real(0x6d1fa0), heading, dt);
        }
        set(0x6d1fa0, heading.to_bits());
        set(0x6d1fa4, 0);
    }
    if !moving {
        return false;
    }
    // Preserve native acceleration, gait, collision and jump physics. The
    // game's forward action supplies the requested speed each input tick.
    let [x, y] = pad.left;
    set(0x6d1da4, (real(0x6d1da4) * x.hypot(y).min(1.)).to_bits());
    invoke!(0x44a40e);
    if tracking {
        // The native integrator has computed displacement and collision
        // destination. Face the opponent again for attacks and animation.
        set(0x6d1fa0, yaw.to_bits());
    }
    true
}

pub(super) fn lock_point() -> Option<[f32; 3]> {
    let view = VIEW.get();
    (view.locked && view.target != 0 && active() && !mounted()).then_some(view.point)
}

fn mounted() -> bool {
    get(0x6d1d60) == va(0x4b7468)
}

#[derive(Default, Clone, Copy)]
struct Look {
    mounted: bool,
    engaged: bool,
    yaw: f32,
    pitch: f32,
}

impl Look {
    fn update(
        &mut self,
        gun: bool,
        [x, y]: [f32; 2],
        dt: f32,
        [pitch, yaw]: [f32; 2],
    ) -> Option<[f32; 2]> {
        if gun != self.mounted {
            *self = Self {
                mounted: gun,
                ..Self::default()
            };
        }
        // Crossing the original angle must not cut back to the scripted
        // camera position for one frame when reversing the stick.
        self.engaged |= x != 0. || y != 0.;
        if !self.engaged {
            return None;
        }
        self.yaw = (self.yaw - x * 145. * dt) % 360.;
        self.pitch = (self.pitch - y * 75. * dt).clamp(-180., 180.);
        let angle = (pitch + 180.).rem_euclid(360.) - 180.;
        let tilt = (angle + self.pitch).clamp(-85., MAX_UP);
        self.pitch = tilt - angle;
        Some([tilt.rem_euclid(360.), (yaw + self.yaw).rem_euclid(360.)])
    }
}

thread_local! {
    static LOOK: Cell<Look> = Cell::default();
    static LAST_FOLLOW: Cell<Option<[f32; 2]>> = const { Cell::new(None) };
}

// The dialogue handler requests priority 1 for choices. Explicit scripted
// shots (including level openings) own the camera at priority 5 instead.
const fn conversation(mode: u32, priority: u32) -> bool {
    mode == 4 && priority <= 1
}

fn in_dialogue() -> bool {
    conversation(get(0x6d841c), get(0x6c744c)) && LAST_FOLLOW.get().is_some() && controls::enabled()
}

pub(super) extern "C" fn dialogue_camera(preset: u32) {
    // Only intercept the speaker's preset, not the script or gun callbacks.
    if get(0x6c744c) > 1 || LAST_FOLLOW.get().is_none() || !controls::enabled() {
        invoke!(0x4183fa, preset);
    }
}

pub(super) fn reset_camera() {
    LOCK_MODE.store(false, Relaxed);
    LAST_FOLLOW.set(None);
    VIEW.set(View::default());
    LOCKED.store(false, Relaxed);
    LOOK.set(Look::default());
}

// Input mode 4 covers in-engine shots and dialogue. Normal gameplay can
// skip a steering callback even while the stick is held, so a missed
// callback must never select the close-up camera.
const fn use_extra_look(gun: bool, input_mode: u32) -> bool {
    gun || input_mode == 4
}

fn extra_look() -> Option<[f32; 2]> {
    let gun = mounted();
    let mode = get(0x6d841c);
    if !controls::enabled() || gun {
        LAST_FOLLOW.set(None);
    } else if active() {
        LAST_FOLLOW.set(camera_angles());
    }
    if get(super::MENU) != 0
        || get(super::PAUSED) != 0
        || get(0x6cf6a0) != 0
        || get(super::STATE) != 2
        || !use_extra_look(gun, mode)
        || !controls::enabled()
    {
        LOOK.set(Look::default());
        return None;
    }
    if in_dialogue() {
        let [pitch, yaw] = LAST_FOLLOW.get()?;
        let mut view = View::default();
        let [x, y] = controls::sample().right;
        let dt = real(super::DT).clamp(0., 0.1);
        let pitch = aim_pitch(pitch, y, dt);
        let yaw = (yaw - x * 145. * dt).rem_euclid(360.);
        // Feed the same heading back into follow when input is released.
        view.yaw = Some(yaw);
        VIEW.set(view);
        PITCH.set(pitch);
        LOCKED.store(false, Relaxed);
        LOOK.set(Look::default());
        LAST_FOLLOW.set(Some([pitch, yaw]));
        return Some([pitch, yaw]);
    }
    let mut look = LOOK.get();
    let angles = look.update(
        gun,
        controls::sample().right,
        real(super::DT).clamp(0., 0.1),
        camera_angles()?,
    );
    LOOK.set(look);
    angles
}

// During a scripted shot or mounted gun sequence the normal player steering
// callback may never run. Rebuild the matrix for visibility and rendering,
// then give the script its original camera back before it advances.
pub(super) fn draw_world() {
    let angles = extra_look();
    let Some([pitch, yaw]) = angles else {
        invoke!(0x43f689);
        return;
    };
    let camera = get(0x8a28dc);
    let cam = camera as *mut [u32; 16];
    // SAFETY: the live camera checked by camera_angles contains the mode,
    // offset, pivot, eye and rotation in its first 16 words.
    let original = unsafe { cam.read_unaligned() };
    let mut orbit_cam = original;
    // Scripted close-ups often place the original camera outside a
    // window. Keep the orbit close to its subject in confined rooms.
    let radius = if mounted() || in_dialogue() {
        FOLLOW_RADIUS
    } else {
        1.05
    };
    // Use the same actor pivot as the follow callback at 0x449070.
    if original[0] > 1 && get(0x4b7208) == va(0x6d1d00) {
        orbit_cam[5..8].copy_from_slice(&[get(0x6d1e18), get(0x6d1e1c), get(0x6d1e20)]);
    }
    let [y, z] = camera_offset(pitch, radius);
    orbit_cam[0] = 0;
    orbit_cam[1] = 0;
    orbit_cam[2] = y.to_bits();
    orbit_cam[3] = z.to_bits();
    orbit_cam[13] = pitch.to_bits();
    orbit_cam[14] = yaw.to_bits();
    // SAFETY: both calls are synchronous on the game thread. The camera
    // belongs to the level and stays live during the visibility pass.
    unsafe { cam.write_unaligned(orbit_cam) };
    invoke!(0x4181a9, camera);
    invoke!(0x43f689);
    // SAFETY: restore the scripted camera before the next simulation pass.
    unsafe { cam.write_unaligned(original) };
}

// Only the player's follow camera passes through this call.
pub(super) extern "C" fn follow(context: u32, position: u32, heading: u32, turn: u32) -> u32 {
    if !active() && !in_dialogue() {
        VIEW.set(View::default());
    }
    let angle = VIEW.get().yaw.map_or(heading, f32::to_bits);
    invoke!(0x4184bc, context, position, angle, turn)
}

// The native follow camera updates its pitch before it selects the next
// offset. Use the actual interpolated pitch for the orbit and sky alike.
fn camera_angles() -> Option<[f32; 2]> {
    let cam = get(0x8a28dc) as *const f32;
    if cam.is_null() {
        return None;
    }
    // SAFETY: on the game thread this is the live follow camera. The
    // engine reads its Euler angles at +0x34 and +0x38 in this same pass.
    Some(unsafe { [cam.add(13).read_unaligned(), cam.add(14).read_unaligned()] })
}

pub(super) extern "C" fn interpolate(weight: f32, previous: f32, target: f32) -> f32 {
    let (weight, previous, target) = if active() || in_dialogue() {
        let weight = (-14. * real(0x6d1d74).clamp(0., 0.1)).exp();
        (weight, continuous_pitch(previous), PITCH.get())
    } else {
        (weight, previous, target)
    };
    // SAFETY: the verified camera interpolation call uses three cdecl floats.
    let blend: extern "C" fn(f32, f32, f32) -> f32 =
        unsafe { std::mem::transmute(va(0x419057) as usize) };
    blend(weight, previous, target)
}

// Orbit a point one unit above the feet. Keeping the framing offset
// angular makes the radius independent of pitch, speed and level.
const FOLLOW_RADIUS: f32 = 2.95;
fn follow_offset(pitch: f32) -> [f32; 2] {
    camera_offset(pitch, FOLLOW_RADIUS)
}

fn camera_offset(pitch: f32, radius: f32) -> [f32; 2] {
    // Stop lowering the eye before it reaches the floor. The lens can
    // continue to tilt upward without changing the orbit radius.
    let arm = continuous_pitch(pitch).min(366.);
    let (s, c) = (arm + 6.).to_radians().sin_cos();
    [-radius * c, 1. - radius * s]
}

pub(super) extern "C" fn pitch(angle: f32) -> f32 {
    if (active() || in_dialogue())
        && let Some([current, _]) = camera_angles()
    {
        // Zone transitions can snap directly to this field, bypassing
        // interpolation. Both paths must use the same absolute pitch.
        let desired = PITCH.get();
        let [y, z] = follow_offset(continuous_pitch(current).clamp(275., 360. + MAX_UP));
        set(0x8a28d4, y.to_bits());
        set(0x8a28d8, z.to_bits());
        set(0x8a28e0, desired.to_bits());
    }
    // SAFETY: the verified cdecl angle normalizer returns a float in ST(0).
    let normalize: extern "C" fn(f32) -> f32 =
        unsafe { std::mem::transmute(va(0x4944eb) as usize) };
    normalize(angle)
}

/// Match known outdoor clears only during player-controlled views.
pub fn outdoor_sky(color: u32) -> Option<[f32; 4]> {
    if ((VIEW.get().yaw.is_none() || !(active() || in_dialogue())) && !LOOK.get().engaged)
        || !matches!(
            (get(super::LEVEL), color),
            (1, 0xffba792c)
                | (3, 0xff349dff)
                | (4 | 9, 0xffffc864)
                | (5 | 7, 0xffc2aa59)
                | (6, 0xffbe9d69)
                | (8, 0xffd69d65)
        )
    {
        return None;
    }
    let [pitch, yaw] = camera_angles()?;
    let (sp, cp) = pitch.to_radians().sin_cos();
    let (sy, cy) = yaw.to_radians().sin_cos();
    Some([sp, cp, sy, cy])
}

// Vertical aim only changes with vertical input.
const _: () = {
    assert!(aim_pitch(332., -1., 0.1) == 339.5);
    assert!(aim_pitch(359., -1., 0.1) == 366.5);
    assert!(aim_pitch(6.5, 1., 0.1) == 359.);
    assert!(aim_pitch(0., 0., 0.1) == 360.);
    assert!(aim_pitch(59., -1., 0.1) == 420.);
    assert!(aim_pitch(276., 1., 0.1) == 275.);
};

// Object input keeps the grip and keyboard direction.
const _: () = {
    assert!(object_direction(0x81, [0., 1.]) == 0x82);
    assert!(object_direction(0x82, [0., -1.]) == 0x81);
    assert!(object_direction(0x82, [0., 0.]) == 0x82);
    assert!(object_direction(0x81, [1., 0.]) == 0x80);
};

// Stick direction overrides synthetic forward during roll.
const _: () = {
    assert!(matches!(longitudinal_roll(0., [0., 1.], 1), Some(1.)));
    assert!(longitudinal_roll(0., [1., 0.], 1).is_none());
    assert!(matches!(longitudinal_roll(0., [0., 0.], 1), Some(-1.)));
    assert!(matches!(longitudinal_roll(0., [0., 0.], 2), Some(1.)));
    assert!(matches!(longitudinal_roll(0., [0., 0.], 0), Some(0.)));
    assert!(longitudinal_roll(1., [0., 0.], 0).is_none());
};

// Vines and rolls use keyboard then horizontal stick.
const _: () = {
    assert!(lateral_axis(0.02, 1.) == 0.02);
    assert!(lateral_axis(-0.02, -1.) == -0.02);
    assert!(lateral_axis(0., -1.) == 1.);
    assert!(lateral_axis(0., 0.5) == -0.5);
    assert!(lateral_axis(0., 0.) == 0.);
};

const _: () = {
    assert!(turret_aim([0.; 2]).is_none());
    let up = turret_aim([0., -1.]).unwrap();
    let down = turret_aim([0., 1.]).unwrap();
    let right = turret_aim([1., 0.]).unwrap();
    assert!(up[1] < 0. && down[1] > 0.);
    assert!(right[0] < 0. && right[1] == 0.);
};

const _: () = {
    let mut held = 0;
    assert!(switch_direction(&mut held, [0.65, 0.75]) == 0);
    assert!(switch_direction(&mut held, [0.7, 0.]) == 1);
    assert!(switch_direction(&mut held, [0.4, 0.]) == 0);
    assert!(switch_direction(&mut held, [1., 0.]) == 0);
    assert!(switch_direction(&mut held, [-1., 0.]) == -1);
    assert!(switch_direction(&mut held, [0., 0.]) == 0);
    assert!(switch_direction(&mut held, [-1., 0.]) == -1);
    assert!(toggle_lock(false, false, true));
    assert!(toggle_lock(true, true, true));
    assert!(toggle_lock(true, true, false));
    assert!(!toggle_lock(true, false, true));
    assert!(conversation(4, 1));
    assert!(!conversation(4, 5));
    assert!(!conversation(0, 0));
    assert!(!use_extra_look(false, 0));
    assert!(!use_extra_look(false, u32::MAX));
    assert!(use_extra_look(false, 4));
    assert!(use_extra_look(true, 0));
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripted_and_mounted_views_can_tilt_through_level_and_back() {
        for gun in [false, true] {
            let mut look = Look::default();
            let base = [358., 10.];
            assert_eq!(look.update(gun, [0., -1.], 0.1, base), Some([5.5, 10.]));
            assert_eq!(look.update(gun, [0., 1.], 0.1, base), Some(base));
        }
    }

    #[test]
    fn reversing_the_stick_keeps_the_same_camera_at_zero_offset() {
        for gun in [false, true] {
            let mut look = Look::default();
            let base = [340., 10.];
            look.update(gun, [1., -1.], 0.1, base);
            assert_eq!(look.update(gun, [-1., 1.], 0.1, base), Some(base));
            assert_eq!(look.update(gun, [0.; 2], 0.1, base), Some(base));
        }
    }

    #[test]
    fn look_tracks_the_script_and_resets_on_mount_and_dismount() {
        let mut look = Look::default();
        let base = [340., 10.];
        assert_eq!(look.update(false, [0.; 2], 0.1, base), None);
        assert_eq!(
            look.update(false, [1., -1.], 0.1, base),
            Some([347.5, 355.5])
        );
        assert_eq!(
            look.update(false, [0.; 2], 0.1, [345., 20.]),
            Some([352.5, 5.5])
        );
        assert_eq!(look.update(true, [0.; 2], 0.1, base), None);
        assert_eq!(look.update(true, [-1., 1.], 0.1, base), Some([332.5, 24.5]));
        assert_eq!(look.update(false, [0.; 2], 0.1, base), None);
    }

    #[test]
    fn rope_release_requires_a_new_press() {
        let held = Cell::new((1 << 3) | (1 << 6));
        assert_eq!(filter_rope_action(&held, 3, 1), 0);
        assert_eq!(filter_rope_action(&held, 6, 1), 0);
        assert_eq!(filter_rope_action(&held, 3, 0), 0);
        assert_eq!(filter_rope_action(&held, 3, 1), 1);
        assert_eq!(filter_rope_action(&held, 6, 1), 0);
        assert_eq!(filter_rope_action(&held, 6, 0), 0);
        assert_eq!(filter_rope_action(&held, 6, 1), 1);
    }

    #[test]
    fn backpedal_keeps_target_heading_and_reverses_diagonal_travel() {
        assert_eq!(movement_heading([0., 1.], 30., true), 30.);
        assert_eq!(movement_heading([1., 1.], 0., true), 45.);
        assert_eq!(movement_heading([0., 1.], 30., false), 210.);
    }

    #[test]
    fn swim_turn_takes_short_path_across_zero() {
        assert_eq!(swim_heading(355., 4., 1. / 30.), 4.);
        assert_eq!(swim_heading(5., 320., 1. / 30.), 347.);
        assert_eq!(swim_heading(80., 170., 1. / 60.), 89.);
    }

    #[test]
    fn orbit_keeps_the_selected_heading_after_stick_release() {
        let mut view = View::default();
        let yaw = orbit(&mut view, 5., [1., 0.], 0.1);
        assert_eq!(yaw, 350.5);
        assert_eq!(orbit(&mut view, yaw, [0.; 2], 0.1), yaw);
        assert_eq!(view.yaw, Some(yaw));
    }

    #[test]
    fn switch_across_north_respects_screen_side_and_distance() {
        assert_eq!(switch_rank(5., 355., 1, 4.), Some((10., 4.)));
        assert_eq!(switch_rank(355., 5., -1, 4.), Some((10., 4.)));
        assert_eq!(switch_rank(5., 355., -1, 4.), None);
        assert_eq!(switch_rank(5., 185., 1, 4.), None);
        assert_eq!(switch_rank(5., 5., 1, 4.), None);
    }

    #[test]
    fn modern_follow_distance_is_constant() {
        for pitch in 275..=420 {
            let [y, z] = follow_offset(pitch as f32);
            assert!((y.hypot(z - 1.) - FOLLOW_RADIUS).abs() < 1e-5);
            assert!(y < 0. && z > 0.);
        }
    }

    #[test]
    fn relative_motion() {
        assert_eq!(facing([0., 1.], 0.), 180.);
        assert_eq!(facing([1., 0.], 0.), 270.);
        assert_eq!(facing([-1., 0.], 0.), 90.);
        assert_eq!(facing([0., -1.], 90.), 90.);
        assert_eq!(facing([1., -1.], 45.), 0.);
    }
}
