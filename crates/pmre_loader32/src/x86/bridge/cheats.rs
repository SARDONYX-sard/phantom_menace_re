//! Japanese build's cheat dialog. Keep history and input on the game thread.
use super::super::{input, log::log};
use super::{MENU, PAUSED, STATE, get, set, va};
use crate::x86::i18n::Msg;
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

pub static GOD: AtomicBool = AtomicBool::new(false);
pub static JUMP: AtomicBool = AtomicBool::new(false);
pub static NOCLIP: AtomicBool = AtomicBool::new(false);

// Keep infinite jumps available for getting back onto the map.
pub fn set_switch(flag: &AtomicBool, on: bool) {
    if on && std::ptr::eq(flag, &NOCLIP) {
        JUMP.store(true, Relaxed);
    } else if !on && std::ptr::eq(flag, &JUMP) {
        NOCLIP.store(false, Relaxed);
    }
    flag.store(on, Relaxed);
}

pub const CODES: &[(Msg, &str)] = &[
    (Msg::CheatGiveAll, "giveall"),
    (Msg::CheatWeapons, "allweapons"),
    (Msg::CheatItems, "allitems"),
    (Msg::CheatAmmo, "i like to cheat"),
    (Msg::CheatHeal, "give me life"),
    (Msg::CheatSlowMotion, "slowmo"),
    (Msg::CheatDeadlyForce, "perfection"),
    (Msg::CheatRedForce, "but i feel so good"),
    (Msg::CheatCamera, "naughty naughty"),
    (Msg::CheatOverhead, "from above"),
    (Msg::CheatLetterbox, "beyond cinema"),
    (Msg::CheatWireframe, "perf"),
    (Msg::CheatEasier, "i stink"),
    (Msg::CheatMinimum, "i really stink"),
    (Msg::CheatMaximum, "i rule the world"),
    (Msg::CheatObiWan, "iamobi"),
    (Msg::CheatQuiGon, "iamquigon"),
    (Msg::CheatPanaka, "iampanaka"),
    (Msg::CheatAmidala, "iamqueen"),
];

// Only the game thread touches the original edit control. Cancel an
// unanswered request so it cannot fire when the player later opens a menu.
static REQUEST: std::sync::Mutex<Option<(usize, std::time::Instant)>> = std::sync::Mutex::new(None);
static WAITING: AtomicBool = AtomicBool::new(false);
static PLAYING: AtomicBool = AtomicBool::new(false);

pub(super) fn update_availability() {
    PLAYING.store(player_active(), Relaxed);
}

pub fn available() -> bool {
    PLAYING.load(Relaxed) && !WAITING.load(Relaxed)
}

pub fn request(index: usize) {
    let mut request = REQUEST.lock().unwrap();
    if available() && request.is_none() && index < CODES.len() {
        *request = Some((index, std::time::Instant::now()));
        input::inject_key(0x0e, true);
        WAITING.store(true, Relaxed);
    }
}

pub fn expire_request() {
    if WAITING.load(Relaxed) {
        let mut request = REQUEST.lock().unwrap();
        if let Some((_, start)) = *request {
            if start.elapsed().as_millis() >= 120 {
                input::inject_key(0x0e, false);
            }
            if start.elapsed().as_secs() >= 1 {
                *request = None;
                WAITING.store(false, Relaxed);
            }
        }
    }
}

// The original dialog copies its text into a 32-byte local including NUL.
type Line = [u8; 32];

#[derive(Default)]
struct History {
    lines: arrayvec::ArrayVec<Line, 16>,
    draft: Line,
    depth: usize,
    held: i8,
}

impl History {
    fn finish(&mut self, line: Option<Line>) {
        self.depth = 0;
        self.held = 0;
        if let Some(line) = line
            && line[0] != 0
            && self.lines.last() != Some(&line)
        {
            if self.lines.is_full() {
                self.lines.remove(0);
            }
            self.lines.push(line);
        }
    }

    fn browse(&mut self, direction: i8, current: Line) -> Option<Line> {
        if std::mem::replace(&mut self.held, direction) == direction || direction == 0 {
            return None;
        }
        let next = self
            .depth
            .saturating_add_signed(isize::from(direction))
            .min(self.lines.len());
        if next == self.depth {
            return None;
        }
        if self.depth == 0 {
            self.draft = current;
        }
        self.depth = next;
        Some(if next == 0 {
            self.draft
        } else {
            self.lines[self.lines.len().saturating_sub(next)]
        })
    }
}

thread_local! {
    static HISTORY: RefCell<History> = RefCell::new(History::default());
}

fn text() -> Line {
    let mut line = [0; 32];
    invoke!(0x45e9aa, 0, line.as_mut_ptr() as u32);
    line
}

fn command(line: &Line) -> Option<&'static AtomicBool> {
    let end = line.iter().position(|&ch| ch == 0)?;
    match &line[..end] {
        b"god" | b"god mode" | b"god mod" | b"godmode" => Some(&GOD),
        b"noclip" => Some(&NOCLIP),
        b"infinite jump" | b"infjump" => Some(&JUMP),
        _ => None,
    }
}

pub(super) extern "C" fn dialog() -> u32 {
    let mut event = invoke!(0x45e8d2);
    if WAITING.load(Relaxed)
        && let Some((index, start)) = REQUEST.lock().unwrap().take()
    {
        input::inject_key(0x0e, false);
        WAITING.store(false, Relaxed);
        if start.elapsed().as_secs() < 1 && !matches!(event, 5 | 6) {
            let code = CODES[index].1.as_bytes();
            let mut line = [0u8; 32];
            line[..code.len()].copy_from_slice(code);
            invoke!(0x45e94c, 0, line.as_ptr() as u32);
            event = 5; // Same submission and history path as pressing Enter.
            log!("cheat: submitted {}", CODES[index].1);
        }
    }
    HISTORY.with_borrow_mut(|history| {
        match event {
            5 => {
                let line = text();
                history.finish(Some(line));
                if super::inventory::grant(&line) {
                    return 6;
                }
                if let Some(flag) = command(&line) {
                    let enabled = !flag.load(Relaxed);
                    set_switch(flag, enabled);
                    log!(
                        "cheat: {} {enabled}",
                        if std::ptr::eq(flag, &GOD) {
                            "god"
                        } else if std::ptr::eq(flag, &NOCLIP) {
                            "noclip"
                        } else {
                            "infinite jump"
                        }
                    );
                    return 6; // Close without forwarding a custom command.
                }
            }
            6 => history.finish(None),
            _ => {
                let keys = input::keyboard_state();
                let direction = keys[0xc8].cmp(&keys[0xd0]) as i8;
                if direction == 0 {
                    history.held = 0;
                } else if history.held != direction
                    && let Some(line) = history.browse(direction, text())
                {
                    // The original setter also updates the edit cursor.
                    invoke!(0x45e94c, 0, line.as_ptr() as u32);
                }
            }
        }
        event
    })
}

// Suppress damage before the game's zero-HP/death checks run.
pub(super) extern "C" fn damage(amount: u32) {
    if !GOD.load(Relaxed) || amount.cast_signed() <= 0 {
        invoke!(0x459d3e, amount);
    }
}

pub(super) extern "C" fn hazard(reason: u32) {
    // Only the player hazard event. Campaign failure and scripted level
    // transitions use separate calls and must still be able to end play.
    if !GOD.load(Relaxed) {
        invoke!(0x44ff20, reason);
    }
}

// Also catch direct HP writes during the simulation before it decides death.
pub(super) extern "C" fn check_life() -> u32 {
    health();
    invoke!(0x448d3f)
}

pub(super) fn health() {
    if !GOD.load(Relaxed) || get(STATE) != 2 {
        return;
    }
    if let Some(hp) = super::inventory::current() {
        // The rope update (0x44fc04) treats any positive hit timer as
        // a forced drop. Clear even the protection left by the prior tick.
        let timer = get(0x6d1fa8);
        let next = protected_timer(get(0x6d1d60) == va(0x4b73b0), f32::from_bits(timer));
        if next.to_bits() != timer {
            set(0x6d1fa8, next.to_bits());
        }
        if get(hp).cast_signed() < 100 {
            // Update the inventory and the HUD together as the game's heal code does.
            invoke!(0x459cf5, 100);
        }
    }
}

fn protected_timer(on_rope: bool, current: f32) -> f32 {
    if on_rope { 0. } else { current.max(0.1) }
}

fn airborne() -> bool {
    matches!(get(0x6d1d60).wrapping_sub(va(0x4b7320)), 0 | 0x30 | 0x60)
}

pub(super) fn player_active() -> bool {
    get(STATE) == 2 && get(MENU) == 0 && get(PAUSED) == 0 && get(0x4b7208) == va(0x6d1d00)
}

// The walking state uses a separate horizontal sweep after floor and
// water handling. Reset its contact flag and bypass dynamic obstacles
// for one tick, leaving the native vertical update intact.
pub(super) extern "C" fn ground_walls() {
    if NOCLIP.load(Relaxed) && player_active() && get(0x6d1d60) == va(0x4b7248) {
        set(0x6d1e58, 0);
        set(0x6d2090, 1);
    } else {
        invoke!(0x44c1dd);
    }
}

// The jump, Jedi jump and fall tables share this horizontal wall test.
// Vertical movement and landing are handled earlier by each state's update.
pub(super) extern "C" fn air_walls() {
    if NOCLIP.load(Relaxed) && JUMP.load(Relaxed) && player_active() && airborne() {
        // The following dynamic obstacle test consumes this one-tick bypass.
        set(0x6d2090, 1);
    } else {
        invoke!(0x44c40d);
    }
}

pub(super) extern "C" fn fall() {
    if (GOD.load(Relaxed) || JUMP.load(Relaxed)) && player_active() {
        // The native fall handler checks distance independently of HP,
        // and locks controls on landings faster than 11 units/second.
        set(0x6d2060, 0); // accumulated fall distance
        if get(0x6d2058) == 2 {
            set(0x6d2058, 0); // cancel the pending fatal fall countdown
        }
        if f32::from_bits(get(0x6d1db4)) < -9.0 {
            set(0x6d1db4, (-9.0f32).to_bits());
        }
    }
    invoke!(0x44efd2);
}

// Translate a sideways input into the game's extra displacement vector.
// The original movement routine consumes it before world collision tests.
fn lateral(flags: u32, heading: f32, dt: f32) -> Option<[f32; 2]> {
    let speed = match flags & 15 {
        8 => -2.0,
        4 => 2.0,
        _ => return None, // preserve normal forward/backward steering
    };
    let (sin, cos) = heading.to_radians().sin_cos();
    Some([cos * speed * dt, sin * speed * dt])
}

pub(super) extern "C" fn steer() {
    if super::controller::steer() {
        return;
    }
    if JUMP.load(Relaxed) && player_active() && airborne() {
        let heading = f32::from_bits(get(0x6d1fa0));
        let dt = f32::from_bits(get(0x6d1d74));
        if let Some(delta) = lateral(get(0x6d1e54), heading, dt) {
            // A side key alone strafes without also turning the player.
            set(0x6d1fa4, 0);
            for (axis, d) in [0x6d1dd0, 0x6d1dd4].into_iter().zip(delta) {
                set(axis, (f32::from_bits(get(axis)) + d).to_bits());
            }
        }
    }
    invoke!(0x44a40e);
}

#[derive(Default)]
struct Jump {
    airborne: bool,
    held: bool,
}

impl Jump {
    fn update(&mut self, airborne: bool, down: bool) -> bool {
        // The normal input handler may already have switched to the Jedi
        // jump on this press. Leave the initial takeoff alone.
        let launch = self.airborne && airborne && down && !self.held;
        self.airborne = airborne;
        self.held = down;
        launch
    }
}

pub(super) fn jump() {
    thread_local! {
        static LAST: RefCell<Jump> = RefCell::new(Jump::default());
    }
    if !JUMP.load(Relaxed) || !player_active() {
        LAST.set(Jump::default());
        return;
    }
    // Action 3 uses the game's bindings for keyboard, mouse and joystick.
    let down = invoke!(0x46524e, 3, 0) != 0;
    // Normal jump, Jedi jump and falling. Leave climbing, swimming and death alone.
    if LAST.with_borrow_mut(|last| last.update(airborne(), down)) {
        invoke!(0x44eaf0);
        log!("cheat: air jump");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn god_mode_does_not_force_a_rope_drop() {
        let timer = protected_timer(false, 0.);
        assert!(timer > 0.);
        assert_eq!(protected_timer(true, timer), 0.);
        assert_eq!(protected_timer(true, 0.25), 0.);
        assert_eq!(protected_timer(false, 0.25), 0.25);
    }
    #[test]
    fn noclip_enables_jump_and_switching_jump_off_clears_both() {
        let mut line = [0; 32];
        line[..6].copy_from_slice(b"noclip");
        let flag = command(&line).unwrap();
        set_switch(flag, true);
        assert!(JUMP.load(Relaxed) && NOCLIP.load(Relaxed));
        set_switch(flag, false);
        assert!(JUMP.load(Relaxed) && !NOCLIP.load(Relaxed));
        set_switch(flag, true);
        set_switch(&JUMP, false);
        assert!(!JUMP.load(Relaxed) && !NOCLIP.load(Relaxed));
    }

    #[test]
    fn air_strafe_uses_heading_and_leaves_forward_steering_alone() {
        assert_eq!(lateral(0, 0.0, 0.5), None);
        assert_eq!(lateral(8 | 1, 0.0, 0.5), None);
        assert_eq!(lateral(8, 0.0, 0.5), Some([-1.0, 0.0]));
        assert_eq!(lateral(4, 0.0, 0.5), Some([1.0, 0.0]));
        let [x, y] = lateral(4, 90.0, 0.5).unwrap();
        assert!(x.abs() < 1e-6 && (y - 1.0).abs() < 1e-6);
    }

    #[test]
    fn jump_only_on_airborne_repress() {
        let mut jump = Jump::default();
        assert!(!jump.update(false, false));
        assert!(!jump.update(true, true));
        assert!(!jump.update(true, true));
        assert!(!jump.update(true, false));
        assert!(jump.update(true, true));
        assert!(!jump.update(true, true));
        assert!(!jump.update(false, false));
        assert!(!jump.update(false, true));
    }
    fn line(n: u8) -> Line {
        let mut v = [0; 32];
        v[0] = n;
        v
    }
    #[test]
    fn history_restores_draft_and_ignores_repeats() {
        let mut h = History::default();
        for i in 1..=17 {
            h.finish(Some(line(i)));
        }
        h.finish(Some(line(17)));
        assert_eq!(h.lines[0], line(2));
        assert_eq!(h.browse(1, line(30)), Some(line(17)));
        assert_eq!(h.browse(1, line(17)), None);
        assert_eq!(h.browse(-1, line(17)), Some(line(30)));
        assert_eq!(h.browse(-1, line(30)), None);
        h.finish(None);
        assert_eq!(h.browse(1, line(0)), Some(line(17)));
    }
}
