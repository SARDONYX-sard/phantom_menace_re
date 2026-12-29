//! Optional twin-stick controls, on the game thread only.
use super::super::gamepad::controls;
use super::{get, set, va};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
pub static LOCKED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Default)]
struct View {
    yaw: Option<f32>,
    pitch: f32,
    locked: bool,
    target: u32,
    held: bool,
}
thread_local! {static VIEW:Cell<View>=Cell::default();}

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

// Use the ranged attack search to acquire. Keep only an identity and
// look it up in the live combat list before reading its position again.
fn target(yaw: f32, identity: u32) -> Option<(u32, f32)> {
    let player = get(0x6d1d0c);
    let list = get(0x8a299c);
    if player == 0 || list == 0 {
        return None;
    }
    let enemy = if identity == 0 {
        invoke!(
            0x413932,
            player,
            2,
            yaw.to_bits(),
            90f32.to_bits(),
            15f32.to_bits(),
            1
        )
    } else {
        invoke!(0x46e96c, list);
        let mut found = 0;
        loop {
            let object = invoke!(0x46e98f, list);
            if object == 0 {
                break;
            }
            if object == identity {
                // SAFETY: the current live record's active, class and
                // model fields are the ones tested by the native search.
                let record = object as *const u32;
                if unsafe {
                    record.read() & 1 != 0 && record.add(1).read() == 2 && record.add(5).read() != 0
                } {
                    found = object;
                }
            }
        }
        found
    };
    if enemy == 0 {
        return None;
    }
    // SAFETY: the player and the returned live combat object are both
    // owned by the current level and no update runs during these reads.
    let delta = |offset: usize| unsafe {
        (enemy as *const f32).add(offset).read_unaligned()
            - (player as *const f32).add(offset).read_unaligned()
    };
    let (dx, dy) = (delta(6), delta(7));
    (0.001..=15.)
        .contains(&dx.hypot(dy))
        .then(|| (enemy, (-dx).atan2(dy).to_degrees().rem_euclid(360.)))
}

fn motion([x, y]: [f32; 2], yaw: f32, dt: f32) -> [f32; 2] {
    let (sin, cos) = yaw.to_radians().sin_cos();
    let speed = if y > 0.25 { 2.4 } else { 4. };
    [
        (x * cos + y * sin) * speed * dt,
        (x * sin - y * cos) * speed * dt,
    ]
}

pub(super) fn steer() -> bool {
    if !active() {
        LOCKED.store(false, Relaxed);
        VIEW.set(View::default());
        return false;
    }
    let pad = controls::sample();
    let mut view = VIEW.get();
    let dt = real(0x6d1d74).clamp(0., 0.1);
    let [rx, ry] = pad.right;
    if pad.lock && !view.held {
        view.locked = !view.locked;
        view.target = 0;
    }
    view.held = pad.lock;
    let mut yaw = view.yaw.unwrap_or_else(|| real(0x6d1fa0));
    if view.locked {
        if let Some((identity, angle)) = target(yaw, view.target) {
            view.target = identity;
            yaw = angle;
            view.yaw = Some(angle);
        } else {
            view.locked = false;
        }
    }
    if rx != 0. || ry != 0. {
        if !view.locked {
            yaw = (yaw - rx * 145. * dt).rem_euclid(360.);
        }
        view.yaw = Some(yaw);
        view.pitch = (view.pitch - ry * 75. * dt).clamp(-24., 32.);
    }
    let moving = pad.left != [0.; 2];
    if !moving && !view.locked && get(0x6d1e54) & 15 != 0 {
        view.yaw = None;
    }
    LOCKED.store(view.locked, Relaxed);
    VIEW.set(view);
    // Stand, normal jump, Jedi jump and falling. Keep native ladders,
    // attacks, swimming and scripted motion.
    if !matches!(
        get(0x6d1d60).wrapping_sub(va(0x4b7248)),
        0 | 0xd8 | 0x108 | 0x138
    ) {
        return false;
    }
    if moving || view.locked {
        set(0x6d1fa0, yaw.to_bits());
        set(0x6d1fa4, 0);
    }
    if !moving {
        return false;
    }
    let mut delta = motion(pad.left, yaw, dt);
    if !super::super::input::key_down(controls::profile().keys[9]) {
        delta = delta.map(|v| v * 0.5);
    }
    for (at, d) in [0x6d1dd0, 0x6d1dd4].into_iter().zip(delta) {
        set(at, (real(at) + d).to_bits());
    }
    // The native integrator consumes the extra vector before wall tests.
    // Avoid adding its forward component twice.
    set(0x6d1da4, 0);
    set(0x6d1db0, 0);
    invoke!(0x44a40e);
    true
}

// Only the player's follow camera passes through this call.
pub(super) extern "C" fn follow(context: u32, position: u32, heading: u32, turn: u32) -> u32 {
    if !active() {
        VIEW.set(View::default());
    }
    let angle = VIEW.get().yaw.map_or(heading, f32::to_bits);
    invoke!(0x4184bc, context, position, angle, turn)
}

pub(super) extern "C" fn pitch(angle: f32) -> f32 {
    let view = VIEW.get();
    if view.yaw.is_some() && view.pitch != 0. && active() {
        let pitch = view.pitch;
        // Orbit around a point above the feet while retaining the level's
        // camera distance and the original camera smoothing.
        let (s, c) = pitch.to_radians().sin_cos();
        let y = real(0x8a28d4);
        let z = real(0x8a28d8) - 1.;
        set(0x8a28d4, (y * c - z * s).to_bits());
        set(0x8a28d8, (1. + y * s + z * c).to_bits());
        set(
            0x8a28e0,
            (real(0x8a28e0) + pitch).rem_euclid(360.).to_bits(),
        );
    }
    // SAFETY: the verified cdecl angle normalizer returns a float in ST(0).
    let normalize: extern "C" fn(f32) -> f32 =
        unsafe { std::mem::transmute(va(0x4944eb) as usize) };
    normalize(angle)
}

#[test]
fn relative_motion() {
    assert_eq!(motion([0., 1.], 0., 1.), [0., -2.4]);
    assert_eq!(motion([1., 0.], 0., 1.), [4., 0.]);
    let [x, y] = motion([0., -1.], 90., 1.);
    assert!((x + 4.).abs() < 0.001 && y.abs() < 0.001);
}
