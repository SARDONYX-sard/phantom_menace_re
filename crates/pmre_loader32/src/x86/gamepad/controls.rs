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
const NAMES: [&str; 16] = [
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
const DEFAULT: Profile = Profile {
    keys: [
        0x1e, 0x20, 0x11, 0x1f, 0x1d, 0x2d, 0x2c, 0x38, 0x39, 0x2a, 0x3f, 2, 3, 4, 5, 6, 7, 0x1a,
        0x1b, 0x10,
    ],
    enabled: true,
    sensitivity: 100,
    invert: false,
    dpad: [21, 20, 22, 19],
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
    pub invert: bool,
    buttons: [u8; 12],
    dpad: [u8; 4],
    chords: [u16; ACTIONS.len()],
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
        let _ = write!(out, "modern_pad={}\npad_buttons=", u8::from(self.enabled));
        for b in self.buttons.into_iter().chain(self.dpad) {
            let _ = write!(out, "{b} ");
        }
        out.push_str("\npad_chords=");
        for mask in self.chords {
            let _ = write!(out, "{mask} ");
        }
        out.push('\n');
    }
    pub fn parse_chords(&mut self, value: &str) {
        let mut chords = [0; ACTIONS.len()];
        for (i, word) in value.split_whitespace().take(chords.len()).enumerate() {
            if let Ok(mask) = word.parse::<u16>()
                && i != 0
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
            && p.valid_chords()
            && p.buttons
                .iter()
                .chain(&p.dpad)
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

#[derive(Default)]
pub struct PresetPicker {
    name: String,
    deleting: bool,
    pub recording: Option<bindings::Recording>,
}
impl PresetPicker {
    fn show(
        &mut self,
        ui: &mut egui::Ui,
        presets: &mut Presets,
        p: &mut Profile,
        capture: &mut Option<usize>,
    ) {
        ui.horizontal_wrapped(|ui| {
            ui.label(tr(Msg::ControlsPreset));
            let edit = ui.add(
                egui::TextEdit::singleline(&mut self.name)
                    .hint_text(tr(Msg::ControlsPresetName))
                    .desired_width(140.)
                    .char_limit(48),
            );
            if edit.has_focus() {
                *capture = None;
            }
            if edit.changed() {
                self.deleting = false;
            }
            ui.add_enabled_ui(!presets.0.is_empty(), |ui| {
                ui.menu_button(tr(Msg::ControlsSaved), |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(200.)
                        .show(ui, |ui| {
                            for name in presets.0.keys() {
                                if ui.selectable_label(self.name == *name, name).clicked() {
                                    self.name.clone_from(name);
                                    self.deleting = false;
                                    *capture = None;
                                    ui.close();
                                }
                            }
                        });
                });
            });
            let name = self.name.trim();
            let current = presets.0.get(name);
            let exists = current.is_some();
            let same = current == Some(p);
            if ui
                .add_enabled(exists, egui::Button::new(tr(Msg::ControlsLoad)))
                .clicked()
            {
                presets.load(name, p);
                self.deleting = false;
                *capture = None;
            }
            let save = if exists {
                Msg::ControlsOverwrite
            } else {
                Msg::ControlsSave
            };
            if ui
                .add_enabled(!name.is_empty() && !same, egui::Button::new(tr(save)))
                .clicked()
            {
                presets.store(name, *p);
                self.deleting = false;
                *capture = None;
            }
            if ui
                .add_enabled(exists, egui::Button::new(tr(Msg::ControlsDelete)))
                .clicked()
            {
                self.deleting = true;
            }
        });
        if self.deleting {
            ui.horizontal_wrapped(|ui| {
                ui.label(super::super::i18n::trf(
                    Msg::ControlsDeletePrompt,
                    &[&self.name],
                ));
                if ui.button(tr(Msg::ControlsDelete)).clicked() {
                    presets.0.remove(self.name.trim());
                    self.name.clear();
                    self.deleting = false;
                }
                if ui.button(tr(Msg::DialogCancel)).clicked() {
                    self.deleting = false;
                }
            });
        }
    }
}

pub fn settings(
    ui: &mut egui::Ui,
    p: &mut Profile,
    presets: &mut Presets,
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
        picker.show(ui, presets, p, capture);
    } else {
        ui.add_enabled_ui(false, |ui| picker.show(ui, presets, p, capture));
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
    bindings::editor(ui, p, &mut picker.recording);
    if ui.button(tr(Msg::ControlsResetPad)).clicked() {
        picker.recording = None;
        p.dpad = DEFAULT.dpad;
        p.chords = DEFAULT.chords;
        p.buttons = DEFAULT.buttons;
        p.sensitivity = DEFAULT.sensitivity;
        p.invert = false;
    }
}

// Radial dead zone keeps cardinal and diagonal travel at the same maximum speed.
fn stick(x: u32, y: u32) -> [f32; 2] {
    let x = (x as f32 - 32767.5) / 32767.5;
    let y = (y as f32 - 32767.5) / 32767.5;
    let len = x.hypot(y);
    if len <= 0.18 {
        return [0.; 2];
    }
    let scale = (len.min(1.) - 0.18) / (0.82 * len);
    [x * scale, y * scale]
}
#[derive(Default, Clone, Copy)]
pub struct Sample {
    pub left: [f32; 2],
    pub right: [f32; 2],
    pub lock: bool,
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
    }
}
pub fn keyboard(keys: &mut [u8; 256]) {
    let profile = *PROFILE.lock().unwrap();
    if !profile.enabled {
        bindings::reset();
        return;
    }
    let p = pad(0).unwrap_or(IDLE);
    let [x, y] = stick(p.axes[0], p.axes[1]);

    let play = tweaks::game_uses_mouse() == Some(true);
    let mut press = |key: usize| {
        if key != 0 {
            keys[key] = 128;
        }
    };
    if play {
        let active = bindings::resolve(&profile, bindings::mask(p));
        for (id, &(_, key)) in ACTIONS.iter().enumerate().skip(1) {
            if active & (1 << id) != 0 {
                press(profile.output(key));
            }
        }
        if x != 0. || y != 0. {
            press(usize::from(profile.keys[if y > 0.25 { 3 } else { 2 }]));
        }
    } else {
        bindings::reset();
        for (bit, key) in [(1, 28), (2, 1), (16, 0xc9), (32, 0xd1), (128, 1)] {
            if p.buttons & bit != 0 {
                press(key);
            }
        }
        if x.abs().max(y.abs()) > 0.55 {
            press(if x.abs() > y.abs() {
                if x > 0. { 0xcd } else { 0xcb }
            } else if y > 0. {
                0xd0
            } else {
                0xc8
            });
        }
    }
    if play {
        return;
    }
    match p.pov {
        0 => press(0xc8),
        9000 => press(0xcd),
        18000 => press(0xd0),
        27000 => press(0xcb),
        _ => {}
    }
}

pub fn script(axes: [i16; 4], buttons: u16) {
    let [lx, ly, rx, ry] = axes.map(|v| i32::from(v).wrapping_add(32768) as u32);
    super::set_remote(Some(super::Pad {
        axes: [lx, ly, 32767, rx, ry, 32767],
        buttons: u32::from(buttons),
        ..IDLE
    }));
}
#[test]
fn presets_persist_both_layouts_and_leave_override_alone() {
    let mut presets = Presets::default();
    let mut first = DEFAULT;
    first.assign(5, 0x11);
    first.buttons.swap(0, 9);
    first.chords[9] = 0x11;
    first.invert = true;
    first.sensitivity = 170;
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
