//! Host-side controller layout. Local and remote pads use the same mapping.
use super::super::input;
use super::super::{i18n::tr, tweaks};
use super::{IDLE, pad};
use crate::x86::i18n::Msg;
use eframe::egui;
use std::fmt::Write;
use std::sync::Mutex;
const KEY_LABELS: [Msg; 20] = [
    Msg::ControlsLeft,
    Msg::ControlsRight,
    Msg::ControlsForward,
    Msg::ControlsBackward,
    Msg::ControlsAttack,
    Msg::ControlsJump,
    Msg::ControlsForce,
    Msg::ControlsRoll,
    Msg::ControlsInteract,
    Msg::ControlsRun,
    Msg::ControlsQuickSave,
    Msg::ControlsWeapon1,
    Msg::ControlsWeapon2,
    Msg::ControlsWeapon3,
    Msg::ControlsWeapon4,
    Msg::ControlsWeapon5,
    Msg::ControlsWeapon6,
    Msg::ControlsPreviousWeapon,
    Msg::ControlsNextWeapon,
    Msg::ControlsLock,
];

mod bindings;
const NAMES: [&str; 18] = [
    "A / ×",
    "B / ○",
    "X / □",
    "Y / △",
    "LB / L1",
    "RB / R1",
    "Back / Share",
    "Start / Options",
    "L3",
    "R3",
    "LT / L2",
    "RT / R2",
    "↑",
    "→",
    "↓",
    "←",
    "PS / Guide",
    "Touchpad",
];
const ACTIONS: [(Msg, usize); 23] = [
    (Msg::ControlsUnassigned, 0),
    (Msg::ControlsJump, 0x2d),
    (Msg::ControlsAttack, 0x1d),
    (Msg::ControlsForce, 0x2c),
    (Msg::ControlsInteract, 0x39),
    (Msg::ControlsPreviousWeapon, 0x1a),
    (Msg::ControlsNextWeapon, 0x1b),
    (Msg::ControlsInventory, 1),
    (Msg::ControlsRun, 0x2a),
    (Msg::ControlsLock, 0x10),
    (Msg::ControlsRoll, 0x38),
    (Msg::DialogConfirm, 0x1c),
    (Msg::ControlsQuickSave, 0x3f),
    (Msg::ControlsWeapon1, 2),
    (Msg::ControlsWeapon2, 3),
    (Msg::ControlsWeapon3, 4),
    (Msg::ControlsWeapon4, 5),
    (Msg::ControlsWeapon5, 6),
    (Msg::ControlsWeapon6, 7),
    (Msg::ControlsLeft, 0x1e),
    (Msg::ControlsRight, 0x20),
    (Msg::ControlsForward, 0x11),
    (Msg::ControlsBackward, 0x1f),
];
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunMode {
    Auto,
    Toggle,
    Hold,
}
impl RunMode {
    pub fn parse(value: &str) -> Self {
        match value {
            "toggle" => Self::Toggle,
            "hold" => Self::Hold,
            _ => Self::Auto,
        }
    }
}

const DEFAULT: Profile = Profile {
    run_mode: RunMode::Auto,
    run_threshold: 75,
    keys: [
        0x1e, 0x20, 0x11, 0x1f, 0x1d, 0x2d, 0x2c, 0x38, 0x39, 0x2a, 0x3f, 2, 3, 4, 5, 6, 7, 0x1a,
        0x1b, 0x10,
    ],
    enabled: true,
    sensitivity: 100,
    invert: false,
    dpad: [21, 20, 22, 19],
    extra: [0; 2],
    navigation: [[1, 0], [2, 128], [1, 2], [128, 0]],
    chords: [0; ACTIONS.len()],
    buttons: [1, 4, 2, 3, 5, 6, 11, 7, 8, 9, 10, 2],
};
static PROFILE: Mutex<Profile> = Mutex::new(DEFAULT);

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Profile {
    pub keys: [u8; 20],
    #[serde(skip)]
    pub enabled: bool,
    pub sensitivity: u32,
    pub run_mode: RunMode,
    pub run_threshold: u8,
    pub invert: bool,
    buttons: [u8; 12],
    dpad: [u8; 4],
    extra: [u8; 2],
    navigation: [[u32; 2]; 4],
    chords: [u32; ACTIONS.len()],
}
impl Default for Profile {
    fn default() -> Self {
        DEFAULT
    }
}
impl Profile {
    fn assign(&mut self, index: usize, key: u8) {
        if let Some(other) = self.keys.iter().position(|&k| k == key) {
            self.keys.swap(other, index);
        } else {
            self.keys[index] = key;
        }
    }
    pub fn parse_keys(&mut self, value: &str) {
        for (i, word) in value.split_whitespace().take(self.keys.len()).enumerate() {
            if let Ok(key) = word.parse::<u8>()
                && allowed(key)
            {
                self.assign(i, key);
            }
        }
    }
    fn output(&self, code: usize) -> usize {
        DEFAULT
            .keys
            .iter()
            .position(|&k| usize::from(k) == code)
            .map_or(code, |i| usize::from(self.keys[i]))
    }
    pub fn save(self, out: &mut String) {
        out.push_str("keyboard=");
        for key in self.keys {
            let _ = write!(out, "{key} ");
        }
        out.push('\n');
        let _ = writeln!(
            out,
            "pad_sensitivity={}\npad_invert={}",
            self.sensitivity,
            u8::from(self.invert)
        );
        let mode = match self.run_mode {
            RunMode::Auto => "auto",
            RunMode::Toggle => "toggle",
            RunMode::Hold => "hold",
        };
        let _ = writeln!(
            out,
            "pad_run={mode}\npad_run_threshold={}",
            self.run_threshold
        );
        let _ = write!(out, "modern_pad={}\npad_buttons=", u8::from(self.enabled));
        for b in self.buttons.into_iter().chain(self.dpad).chain(self.extra) {
            let _ = write!(out, "{b} ");
        }
        out.push_str("\npad_navigation=");
        for mask in self.navigation.into_iter().flatten() {
            let _ = write!(out, "{mask} ");
        }
        out.push_str("\npad_chords=");
        for mask in self.chords {
            let _ = write!(out, "{mask} ");
        }
        out.push('\n');
    }
    pub fn parse_navigation(&mut self, value: &str) {
        let mut nav = self.navigation;
        let mut words = value.split_whitespace();
        for slot in nav.iter_mut().flatten() {
            let Some(mask) = words.next().and_then(|w| w.parse::<u32>().ok()) else {
                return;
            };
            *slot = mask;
        }
        if words.next().is_none() && bindings::valid_navigation(&nav) {
            self.navigation = nav;
        }
    }
    pub fn parse_chords(&mut self, value: &str) {
        let mut chords = [0; ACTIONS.len()];
        for (i, word) in value.split_whitespace().take(chords.len()).enumerate() {
            if let Ok(mask) = word.parse::<u32>()
                && i != 0
                && mask < (1 << NAMES.len())
                && mask.count_ones() >= 2
                && !chords.contains(&mask)
            {
                chords[i] = mask;
            }
        }
        self.chords = chords;
    }
    pub fn parse(&mut self, value: &str) {
        for (slot, v) in self
            .buttons
            .iter_mut()
            .chain(&mut self.dpad)
            .chain(&mut self.extra)
            .zip(value.split_whitespace())
        {
            if let Ok(b) = v.parse::<u8>()
                && usize::from(b) < ACTIONS.len()
            {
                *slot = b;
            }
        }
    }
}
pub fn configure(p: Profile) {
    *PROFILE.lock().unwrap() = p;
}
pub fn enabled() -> bool {
    PROFILE.lock().unwrap().enabled
}
pub fn profile() -> Profile {
    *PROFILE.lock().unwrap()
}
fn key_name(key: u8) -> Option<&'static str> {
    match key {
        0x1d => Some("Ctrl"),
        0x2a => Some("Shift"),
        0x38 => Some("Alt"),
        _ => egui::Key::ALL
            .iter()
            .find(|&&k| input::dik_for(k) == Some(key))
            .map(|k| k.symbol_or_name()),
    }
}
fn allowed(key: u8) -> bool {
    !matches!(key, 1 | 0x0e | 0x1c | 0xc9 | 0xd1) && key_name(key).is_some()
}
fn capture_key(ui: &egui::Ui) -> Option<u8> {
    ui.input(|i| {
        for event in &i.events {
            if let egui::Event::Key {
                key,
                physical_key,
                pressed: true,
                repeat: false,
                ..
            } = event
                && let Some(k) = input::dik_for(physical_key.unwrap_or(*key))
            {
                return Some(k);
            }
        }
        if i.modifiers.ctrl {
            Some(0x1d)
        } else if i.modifiers.shift {
            Some(0x2a)
        } else if i.modifiers.alt {
            Some(0x38)
        } else {
            None
        }
    })
}
fn keyboard_settings(ui: &mut egui::Ui, p: &mut Profile, capture: &mut Option<usize>) {
    ui.small(tr(Msg::ControlsCapture));
    if let Some(index) = *capture
        && let Some(key) = capture_key(ui)
    {
        if allowed(key) {
            p.assign(index, key);
            *capture = None;
        }
        if key == 1 {
            *capture = None;
        }
    }
    egui::Grid::new("keyboard-layout")
        .num_columns(4)
        .striped(true)
        .show(ui, |ui| {
            for (i, label) in KEY_LABELS.iter().enumerate() {
                ui.label(tr(*label));
                let waiting = *capture == Some(i);
                let text = if waiting {
                    "…"
                } else {
                    key_name(p.keys[i]).unwrap_or("?")
                };
                if ui
                    .add_sized([100., 20.], egui::Button::new(text).selected(waiting))
                    .clicked()
                {
                    *capture = (!waiting).then_some(i);
                }
                if i % 2 == 1 {
                    ui.end_row();
                }
            }
        });
    ui.horizontal(|ui| {
        if ui.button(tr(Msg::ControlsResetKeys)).clicked() {
            p.keys = DEFAULT.keys;
            *capture = None;
        }
        if ui.button(tr(Msg::ControlsArrows)).clicked() {
            for (i, k) in [0xcb, 0xcd, 0xc8, 0xd0].into_iter().enumerate() {
                p.assign(i, k);
            }
            *capture = None;
        }
    });
}

#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Presets(std::collections::BTreeMap<String, Profile>);

impl Presets {
    fn store(&mut self, name: &str, profile: Profile) {
        let name = name.trim();
        if !name.is_empty() {
            self.0.insert(
                name.to_owned(),
                Profile {
                    enabled: true,
                    ..profile
                },
            );
        }
    }
    fn load(&self, name: &str, profile: &mut Profile) {
        if let Some(saved) = self.0.get(name) {
            *profile = Profile {
                enabled: profile.enabled,
                ..*saved
            };
        }
    }
    pub fn parse(&mut self, line: &str) {
        if let Ok((name, p)) = serde_json::from_str::<(String, Profile)>(line)
            && (25..=250).contains(&p.sensitivity)
            && (35..=95).contains(&p.run_threshold)
            && p.valid_chords()
            && bindings::valid_navigation(&p.navigation)
            && p.buttons
                .iter()
                .chain(&p.dpad)
                .chain(&p.extra)
                .all(|&id| usize::from(id) < ACTIONS.len())
            && p.keys
                .iter()
                .enumerate()
                .all(|(i, &k)| allowed(k) && !p.keys[..i].contains(&k))
        {
            self.store(&name, p);
        }
    }
    pub fn save(&self, out: &mut String) {
        for entry in &self.0 {
            if let Ok(json) = serde_json::to_string(&entry) {
                let _ = writeln!(out, "control_preset={json}");
            }
        }
    }
}

mod presets;
pub use presets::PresetPicker;

pub fn settings(
    ui: &mut egui::Ui,
    p: &mut Profile,
    picker: &mut PresetPicker,
    capture: &mut Option<usize>,
    keyboard_tab: &mut bool,
) {
    ui.checkbox(&mut p.enabled, tr(Msg::ControlsOverride));
    if !p.enabled {
        *capture = None;
        picker.deleting = false;
        picker.recording = None;
        return;
    }
    if picker.recording.is_none() {
        picker.show(ui, p, capture);
    } else {
        ui.add_enabled_ui(false, |ui| picker.show(ui, p, capture));
    }
    ui.horizontal(|ui| {
        ui.selectable_value(keyboard_tab, false, tr(Msg::ControlsController));
        ui.selectable_value(keyboard_tab, true, tr(Msg::ControlsKeyboard));
    });
    if *keyboard_tab {
        picker.recording = None;
        keyboard_settings(ui, p, capture);
        return;
    }
    *capture = None;
    ui.label(tr(Msg::ControlsSticks));
    ui.label(tr(Msg::ControlsMenuHint));
    ui.horizontal(|ui| {
        ui.label(tr(Msg::ControlsSensitivity));
        ui.add(egui::Slider::new(&mut p.sensitivity, 25..=250).suffix("%"));
        ui.checkbox(&mut p.invert, tr(Msg::ControlsInvertY));
    });
    ui.horizontal_wrapped(|ui| {
        ui.label(tr(Msg::ControlsRun));
        ui.selectable_value(&mut p.run_mode, RunMode::Auto, tr(Msg::ControlsRunAuto));
        ui.selectable_value(&mut p.run_mode, RunMode::Toggle, tr(Msg::ControlsRunToggle));
        ui.selectable_value(&mut p.run_mode, RunMode::Hold, tr(Msg::ControlsRunHold));
    });
    if p.run_mode == RunMode::Auto {
        ui.horizontal(|ui| {
            ui.label(tr(Msg::ControlsRunThreshold));
            ui.add(egui::Slider::new(&mut p.run_threshold, 35..=95).suffix("%"));
            let pad = super::snapshot(true);
            let tilt = travel(stick(pad.axes[0], pad.axes[1]));
            ui.add(
                egui::ProgressBar::new(tilt)
                    .desired_width(100.)
                    .show_percentage(),
            );
        });
    }
    bindings::editor(ui, p, &mut picker.recording);
    if ui.button(tr(Msg::ControlsResetPad)).clicked() {
        picker.recording = None;
        p.dpad = DEFAULT.dpad;
        p.chords = DEFAULT.chords;
        p.buttons = DEFAULT.buttons;
        p.extra = DEFAULT.extra;
        p.navigation = DEFAULT.navigation;
        p.sensitivity = DEFAULT.sensitivity;
        p.run_mode = DEFAULT.run_mode;
        p.run_threshold = DEFAULT.run_threshold;
        p.invert = false;
    }
}

const DEAD_ZONE: f32 = 0.18;
// Radial dead zone keeps cardinal and diagonal travel at the same maximum speed.
fn stick(x: u32, y: u32) -> [f32; 2] {
    let x = (x as f32 - 32767.5) / 32767.5;
    let y = (y as f32 - 32767.5) / 32767.5;
    let len = x.hypot(y);
    if len <= DEAD_ZONE {
        return [0.; 2];
    }
    let scale = (len.min(1.) - DEAD_ZONE) / ((1. - DEAD_ZONE) * len);
    [x * scale, y * scale]
}
#[derive(Default, Clone, Copy)]
pub struct Sample {
    pub left: [f32; 2],
    pub right: [f32; 2],
    pub lock: bool,
    pub raw_right: [f32; 2],
}
fn travel([x, y]: [f32; 2]) -> f32 {
    if x == 0. && y == 0. {
        0.
    } else {
        DEAD_ZONE + (1. - DEAD_ZONE) * x.hypot(y)
    }
}
pub fn sample() -> Sample {
    let profile = *PROFILE.lock().unwrap();
    if !profile.enabled {
        return Sample::default();
    }
    let p = pad(0).unwrap_or(IDLE);
    let [rx, ry] = stick(p.axes[3], p.axes[4]);
    let speed = profile.sensitivity as f32 / 100.;
    Sample {
        left: stick(p.axes[0], p.axes[1]),
        right: [
            rx * speed,
            if profile.invert {
                -ry * speed
            } else {
                ry * speed
            },
        ],
        lock: input::key_down(profile.keys[19]),
        raw_right: [rx, ry],
    }
}
use tweaks::PadMode;

#[derive(Default)]
struct PadInput {
    mode: Option<PadMode>,
    previous: u32,
    blocked: u32,
    stick_held: bool,
    wait_center: bool,
    resolver: bindings::Resolver,
    running: bool,
    run_pressed: bool,
    run_mode: Option<RunMode>,
}

thread_local! {static INPUT:std::cell::RefCell<PadInput>=std::cell::RefCell::default();}

impl PadInput {
    fn actions(&mut self, p: &Profile, held: u32, tilt: f32) -> u32 {
        const RUN: u32 = 1 << 8;
        const MOVE: u32 = 0b1111 << 19;
        let mut active = self.resolver.update(p, held, std::time::Instant::now());
        let down = active & RUN != 0;
        if self.run_mode != Some(p.run_mode) {
            self.running = false;
            self.run_pressed = false;
            self.run_mode = Some(p.run_mode);
        }
        match p.run_mode {
            RunMode::Auto => {
                // Compare physical travel (before dead-zone rescaling).
                // Release eight percentage points lower to avoid flicker.
                let threshold =
                    f32::from(p.run_threshold) * 0.01 - if self.running { 0.08 } else { 0. };
                self.running = tilt >= threshold;
                if self.running {
                    active |= RUN;
                }
            }
            RunMode::Toggle => {
                if down && !self.run_pressed {
                    self.running = !self.running;
                }
                active &= !RUN;
                // Remember the toggle at rest without holding Shift over keyboard play.
                if self.running && (tilt > 0. || active & MOVE != 0) {
                    active |= RUN;
                }
            }
            RunMode::Hold => {}
        }
        self.run_pressed = down;
        active
    }

    fn write(&mut self, profile: &Profile, mode: PadMode, p: super::Pad, keys: &mut [u8; 256]) {
        let raw = bindings::mask(p);
        let mut left = stick(p.axes[0], p.axes[1]);
        let moving = left != [0.; 2];
        if self.mode != Some(mode) {
            // Do not reinterpret a held interact button as Escape when
            // dialogue starts, or a menu confirm as jump on the way back.
            self.blocked = self.previous;
            self.wait_center = self.stick_held;
            self.resolver = bindings::Resolver::default();
            self.run_mode = None;
            self.mode = Some(mode);
        }
        self.previous = raw;
        self.blocked &= raw;
        let held = raw & !self.blocked;
        self.stick_held = moving;
        self.wait_center &= moving;
        if self.wait_center {
            left = [0.; 2];
        }
        let [x, y] = left;
        if mode == PadMode::Play {
            let tilt = travel(left);
            let active = self.actions(profile, held, tilt);
            for (id, &(_, key)) in ACTIONS.iter().enumerate().skip(1) {
                if active & (1 << id) != 0 {
                    keys[profile.output(key)] = 128;
                }
            }
            if tilt > 0. {
                let backward = y > 0.
                    && y > x.abs() * 0.5
                    && crate::x86::bridge::controller::LOCKED
                        .load(std::sync::atomic::Ordering::Relaxed);
                keys[usize::from(profile.keys[if backward { 3 } else { 2 }])] = 128;
            }
            return;
        }
        let first = if mode == PadMode::Dialogue { 2 } else { 0 };
        let [confirm, back] = [profile.navigation[first], profile.navigation[first | 1]];
        let masks = [confirm[0], confirm[1], back[0], back[1]];
        let reserved = masks.into_iter().fold(0, |bits, mask| bits | mask);
        let active = self
            .resolver
            .navigation(masks, held, std::time::Instant::now());
        if active & 0b00110 != 0 {
            keys[0x1c] = 128;
        } else if active & 0b11000 != 0 {
            keys[1] = 128;
        }
        let held = held & !reserved;
        for (bit, key) in [(16, 0xc9), (32, 0xd1)] {
            if held & bit != 0 {
                keys[key] = 128;
            }
        }
        if x.abs().max(y.abs()) > 0.55 {
            let key = if x.abs() > y.abs() {
                if x > 0. { 0xcd } else { 0xcb }
            } else if y > 0. {
                0xd0
            } else {
                0xc8
            };
            keys[key] = 128;
        }
        let direction = match (held >> 12) & 15 {
            1 => 0xc8,
            2 => 0xcd,
            4 => 0xd0,
            8 => 0xcb,
            _ => return,
        };
        keys[direction] = 128;
    }
}

pub fn keyboard(keys: &mut [u8; 256]) {
    let profile = *PROFILE.lock().unwrap();
    if !profile.enabled
        || (!super::ACTIVE.load(std::sync::atomic::Ordering::Relaxed)
            && super::REMOTE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none())
    {
        INPUT.set(PadInput::default());
        return;
    }
    let p = pad(0).unwrap_or(IDLE);
    INPUT.with_borrow_mut(|input| input.write(&profile, tweaks::pad_mode(), p, keys));
}

pub fn script(axes: [i16; 4], buttons: u16) {
    let [lx, ly, rx, ry] = axes.map(|v| i32::from(v).wrapping_add(32768) as u32);
    super::set_remote(Some(super::Pad {
        axes: [lx, ly, 32767, rx, ry, 32767],
        buttons: u32::from(buttons),
        ..IDLE
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversation_and_inventory_require_fresh_presses() {
        use PadMode::{Dialogue, Menu, Play};
        let mut input = PadInput::default();
        let mut frame = |mode, buttons| {
            let mut keys = [0; 256];
            input.write(
                &DEFAULT,
                mode,
                super::super::Pad { buttons, ..IDLE },
                &mut keys,
            );
            keys
        };
        assert_eq!(frame(Play, 2)[0x39], 128);
        assert_eq!(frame(Dialogue, 2), [0; 256]);
        assert_eq!(frame(Dialogue, 2), [0; 256]);
        frame(Dialogue, 0);
        let confirm = frame(Dialogue, 2);
        assert_eq!(confirm[0x1c], 128);
        assert_eq!(confirm[1], 0);
        assert_eq!(frame(Menu, 2), [0; 256]);
        frame(Menu, 0);
        assert_eq!(frame(Menu, 2)[1], 128);
        assert_eq!(frame(Play, 2), [0; 256]);
        frame(Play, 0);
        assert_eq!(frame(Play, 128)[1], 128);
        assert_eq!(frame(Menu, 128), [0; 256]);
    }

    #[test]
    fn navigation_uses_context_and_reserves_page_buttons() {
        use PadMode::{Dialogue, Menu};
        let mut p = DEFAULT;
        p.navigation = [[1 << 17, 16], [1 << 16, 0], [1 << 16, 0], [1 << 17, 0]];
        let mut input = PadInput::default();
        for (mode, buttons, key) in [
            (Menu, 8192, 0x1c),
            (Dialogue, 8192, 1),
            (Menu, 4096, 1),
            (Dialogue, 4096, 0x1c),
            (Menu, 16, 0x1c),
        ] {
            let mut keys = [0; 256];
            input.write(&p, mode, IDLE, &mut keys);
            input.write(&p, mode, super::super::Pad { buttons, ..IDLE }, &mut keys);
            let mut expected = [0; 256];
            expected[key] = 128;
            assert_eq!(keys, expected);
        }
    }

    #[test]
    fn stick_walk_run_and_button_modes() {
        let mut input = PadInput::default();
        let mut frame = |mode, x, y, buttons| {
            let mut keys = [0; 256];
            let mut profile = Profile {
                run_mode: mode,
                ..DEFAULT
            };
            profile.assign(9, 0x13);
            input.write(
                &profile,
                PadMode::Play,
                super::super::Pad {
                    axes: [x, y, 0, 0, 0, 0],
                    buttons,
                    ..IDLE
                },
                &mut keys,
            );
            (keys[0x11] != 0, keys[0x13] != 0)
        };
        use RunMode::{Auto, Hold, Toggle};
        assert_eq!(frame(Auto, 32768, 32768, 0), (false, false));
        assert_eq!(frame(Auto, 32768, 16000, 0), (true, false));
        assert_eq!(frame(Auto, 32768, 0, 0), (true, true));
        assert_eq!(frame(Auto, 32768, 9500, 0), (true, true));
        assert_eq!(frame(Auto, 32768, 13500, 0), (true, false));
        assert_eq!(frame(Auto, 52000, 52000, 0), (true, true));
        assert_eq!(frame(Hold, 65535, 32768, 0), (true, false));
        assert_eq!(frame(Hold, 65535, 32768, 256), (true, true));
        assert_eq!(frame(Hold, 65535, 32768, 0), (true, false));
        assert_eq!(frame(Toggle, 32768, 32768, 256), (false, false));
        assert_eq!(frame(Toggle, 65535, 32768, 256), (true, true));
        assert_eq!(frame(Toggle, 65535, 32768, 0), (true, true));
        assert_eq!(frame(Toggle, 65535, 32768, 256), (true, false));
    }

    #[test]
    fn presets_persist_both_layouts_and_leave_override_alone() {
        let mut presets = Presets::default();
        let mut first = DEFAULT;
        first.assign(5, 0x11);
        first.buttons.swap(0, 9);
        first.chords[9] = 0x11;
        first.extra = [3, 8];
        first.navigation[2] = [1 << 16, 1 << 17];
        first.invert = true;
        first.sensitivity = 170;
        first.run_mode = RunMode::Toggle;
        first.run_threshold = 68;
        presets.store(" パッド = A ", first);
        presets.store("B", DEFAULT);
        let mut serialized = String::new();
        presets.save(&mut serialized);
        let mut read = Presets::default();
        for line in serialized.lines() {
            read.parse(line.strip_prefix("control_preset=").unwrap());
        }
        assert_eq!(presets, read);
        let mut active = Profile {
            enabled: false,
            ..DEFAULT
        };
        read.load("パッド = A", &mut active);
        assert_eq!(
            active,
            Profile {
                enabled: false,
                ..first
            }
        );
        read.store("B", active);
        assert_eq!(read.0["B"], first);
        read.parse(r#"["B",{"sensitivity":0}]"#);
        assert_eq!(read.0["B"], first);
    }

    #[test]
    fn reassigning_a_key_swaps_conflicts_and_round_trips() {
        let mut layout = DEFAULT;
        layout.assign(5, 0x11);
        assert_eq!(layout.keys[2], 0x2d);
        assert_eq!(layout.output(0x2d), 0x11);
        let mut saved = String::new();
        layout.save(&mut saved);
        let mut loaded = DEFAULT;
        loaded.parse_keys(
            saved
                .lines()
                .next()
                .unwrap()
                .strip_prefix("keyboard=")
                .unwrap(),
        );
        assert_eq!(loaded, layout);
    }

    #[test]
    fn radial_limits() {
        assert_eq!(stick(32768, 33000), [0.; 2]);
        let [x, y] = stick(65535, 0);
        assert!((x.hypot(y) - 1.).abs() < 0.0001 && x > 0. && y < 0.);
    }
}
