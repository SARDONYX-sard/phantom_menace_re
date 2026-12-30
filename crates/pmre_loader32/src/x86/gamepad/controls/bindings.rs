//! Action-first controller bindings. The twelve original button IDs stay
//! in their existing order in settings and saved profiles.
use super::{ACTIONS, Msg, NAMES, Profile, egui, tr};
use crate::x86::{
    gamepad::{Pad, snapshot},
    i18n::trf,
};
use std::time::{Duration, Instant};

pub(super) fn mask(p: Pad) -> u32 {
    let direction = match p.pov {
        0 => 1,
        4500 => 3,
        9000 => 2,
        13500 => 6,
        18000 => 4,
        22500 => 12,
        27000 => 8,
        31500 => 9,
        _ => 0,
    };
    (p.buttons & 0xfff) | (direction << 12) | ((p.buttons & 0x3000) << 4)
}

impl Profile {
    fn singles(&self) -> impl Iterator<Item = (u32, usize)> + '_ {
        self.buttons
            .iter()
            .chain(&self.dpad)
            .chain(&self.extra)
            .enumerate()
            .map(|(i, &a)| (1 << i, usize::from(a)))
    }
    pub(super) fn valid_chords(&self) -> bool {
        self.chords[0] == 0
            && self.chords.iter().enumerate().all(|(i, &mask)| {
                mask == 0
                    || (mask < (1 << NAMES.len())
                        && mask.count_ones() > 1
                        && !self.chords[..i].contains(&mask))
            })
    }
    fn owner(&self, mask: u32) -> Option<usize> {
        if mask == 0 {
            return None;
        }
        if mask.is_power_of_two() {
            self.singles()
                .find_map(|(bit, id)| (bit == mask && id != 0).then_some(id))
        } else {
            self.chords.iter().position(|&m| m == mask)
        }
    }
    fn clear(&mut self, mask: u32) {
        if mask.is_power_of_two() {
            let i = mask.trailing_zeros() as usize;
            if i < 12 {
                self.buttons[i] = 0;
            } else if i < 16 {
                self.dpad[i.wrapping_sub(12)] = 0;
            } else {
                self.extra[i.wrapping_sub(16)] = 0;
            }
        } else if let Some(id) = self.owner(mask) {
            self.chords[id] = 0;
        }
    }
    fn bind(&mut self, id: usize, old: u32, new: u32) {
        self.clear(old);
        self.clear(new);
        if new.is_power_of_two() {
            let i = new.trailing_zeros() as usize;
            if i < 12 {
                self.buttons[i] = id as u8;
            } else if i < 16 {
                self.dpad[i.wrapping_sub(12)] = id as u8;
            } else {
                self.extra[i.wrapping_sub(16)] = id as u8;
            }
        } else {
            self.chords[id] = new;
        }
    }
}

// Defer only singles that can start a chord. A quick tap still produces
// a press on release. After a chord, releasing its buttons one at a time
// must not activate their individual bindings.
const WINDOW: Duration = Duration::from_millis(75);
#[derive(Default)]
pub(super) struct Resolver {
    started: [Option<Instant>; NAMES.len()],
    consumed: u32,
    fired: u32,
    active: u32,
}
impl Resolver {
    pub(super) fn update(&mut self, p: &Profile, held: u32, now: Instant) -> u32 {
        self.resolve(&p.chords, p.singles(), held, now)
    }

    pub(super) fn navigation(&mut self, masks: [u32; 4], held: u32, now: Instant) -> u32 {
        // Each slot has its own action ID, including alternate chords.
        let mut chords = [0; 5];
        for (slot, mask) in chords[1..].iter_mut().zip(masks) {
            if mask.count_ones() > 1 {
                *slot = mask;
            }
        }
        let singles = (0..NAMES.len()).map(|i| {
            let bit = 1 << i;
            (
                bit,
                masks
                    .iter()
                    .position(|&m| m == bit)
                    .map_or(0, |n| n.wrapping_add(1)),
            )
        });
        self.resolve(&chords, singles, held, now)
    }

    fn resolve(
        &mut self,
        chords: &[u32],
        singles: impl Iterator<Item = (u32, usize)>,
        held: u32,
        now: Instant,
    ) -> u32 {
        self.consumed &= held;
        let mut active = 0;
        let mut used = 0u32;
        let mut prefixes = 0;
        let mut matches = 0u32;
        for (id, &keys) in chords.iter().enumerate() {
            if keys == 0 {
                continue;
            }
            prefixes |= keys;
            // A fresh button may extend or repeat a chord while its modifier stays down.
            if held & keys == keys && (keys & !self.consumed != 0 || self.active & (1 << id) != 0) {
                matches |= 1 << id;
            }
        }
        // The most specific combo wins. Independent chords can coexist.
        while matches != 0 {
            let Some(id) = (1..chords.len())
                .filter(|&i| matches & (1 << i) != 0)
                .max_by_key(|&i| chords[i].count_ones())
            else {
                break;
            };
            let keys = chords[id];
            matches &= !(1 << id);
            if keys & used == 0 {
                used |= keys;
                active |= 1 << id;
            }
        }
        self.active = active;
        self.consumed |= used;
        for ((bit, id), start) in singles.zip(&mut self.started) {
            if held & bit == 0 {
                if start.take().is_some() && self.fired & bit == 0 && id != 0 {
                    active |= 1 << id;
                }
                self.fired &= !bit;
            } else if self.consumed & bit != 0 {
                *start = None;
            } else if id != 0
                && (prefixes & bit == 0
                    || now.saturating_duration_since(*start.get_or_insert(now)) >= WINDOW)
            {
                active |= 1 << id;
                self.fired |= bit;
            }
        }
        active
    }
}

#[derive(Clone, Copy)]
pub struct Recording {
    action: usize,
    old: u32,
    nav_slot: Option<usize>,
    armed: bool,
    peak: u32,
    done: bool,
}
impl Recording {
    fn new(action: usize, old: u32, held: u32) -> Self {
        Self {
            action,
            old,
            nav_slot: None,
            armed: held == 0,
            peak: 0,
            done: false,
        }
    }
    fn observe(&mut self, held: u32) {
        if self.done {
            return;
        }
        if !self.armed {
            self.armed = held == 0;
            return;
        }
        // Record the largest simultaneous set, never a sequence of taps.
        if held.count_ones() > self.peak.count_ones() {
            self.peak = held;
        }
        self.done = held == 0 && self.peak != 0;
    }
}

fn label(mask: u32) -> String {
    let mut name = String::new();
    for (i, button) in NAMES.iter().enumerate() {
        if mask & (1 << i) != 0 {
            if !name.is_empty() {
                name.push_str(" + ");
            }
            name.push_str(if mask.is_power_of_two() {
                button
            } else {
                button.split(" / ").next().unwrap_or(button)
            });
        }
    }
    name
}

fn rows(
    ui: &mut egui::Ui,
    p: &mut Profile,
    rec: &mut Option<Recording>,
    held: u32,
    range: std::ops::Range<usize>,
) {
    let record = format!("+ {}", tr(Msg::ControlsRecord));
    let add = tr(Msg::ControlsAdd);
    egui::Grid::new(("pad-actions", range.start))
        .num_columns(3)
        .striped(true)
        .spacing([22., 3.])
        .show(ui, |ui| {
            for id in range {
                ui.label(tr(ACTIONS[id].0));
                let waiting =
                    rec.is_some_and(|r| r.nav_slot.is_none() && r.action == id && r.old == 0);
                let text = if waiting { "…" } else { record.as_str() };
                if ui
                    .add(egui::Button::new(text).selected(waiting))
                    .on_hover_text(add.as_str())
                    .clicked()
                {
                    *rec = (!waiting).then(|| Recording::new(id, 0, held));
                }
                let mut any = false;
                ui.horizontal_wrapped(|ui| {
                    let mut remove = None;
                    for keys in p
                        .singles()
                        .filter_map(|(bit, a)| (a == id).then_some(bit))
                        .chain([p.chords[id]])
                        .filter(|&m| m != 0)
                    {
                        any = true;
                        let waiting = rec.is_some_and(|r| {
                            r.nav_slot.is_none() && r.action == id && r.old == keys
                        });
                        let text = if waiting {
                            "…".to_owned()
                        } else {
                            label(keys)
                        };
                        let response = ui
                            .add(egui::Button::new(text).selected(waiting || held & keys == keys));
                        if response.clicked() {
                            *rec = (!waiting).then(|| Recording::new(id, keys, held));
                        }
                        if response.secondary_clicked() {
                            remove = Some(keys);
                        }
                    }
                    if let Some(keys) = remove {
                        p.clear(keys);
                        *rec = None;
                    }
                    if !any {
                        ui.weak(tr(Msg::ControlsUnassigned));
                    }
                });
                ui.end_row();
            }
        });
}

const NAV: [Msg; 4] = [
    Msg::ControlsMenuConfirm,
    Msg::ControlsMenuBack,
    Msg::ControlsDialogueConfirm,
    Msg::ControlsDialogueBack,
];

pub(super) fn valid_navigation(nav: &[[u32; 2]; 4]) -> bool {
    nav.as_chunks::<2>().0.iter().all(|&[a, b]| {
        a.into_iter().chain(b).all(|m| m < (1 << NAMES.len()))
            && a.into_iter().all(|m| m == 0 || !b.contains(&m))
    })
}

fn bind_navigation(p: &mut Profile, row: usize, slot: usize, mask: u32) {
    // Swap a duplicate only in this context. Gameplay and dialogue can
    // freely reuse the same buttons as the menu.
    let old = p.navigation[row][slot];
    for other in [row, row ^ 1] {
        for key in &mut p.navigation[other] {
            if *key == mask {
                *key = old;
            }
        }
    }
    p.navigation[row][slot] = mask;
}

fn navigation_rows(ui: &mut egui::Ui, p: &mut Profile, rec: &mut Option<Recording>, held: u32) {
    egui::Grid::new("navigation-buttons")
        .striped(true)
        .show(ui, |ui| {
            for (row, msg) in NAV.into_iter().enumerate() {
                ui.label(tr(msg));
                for (slot, mask) in p.navigation[row].into_iter().enumerate() {
                    let waiting = rec.is_some_and(|r| r.nav_slot == Some(slot) && r.action == row);
                    let text = if waiting {
                        "…".to_owned()
                    } else if mask == 0 {
                        format!("+ {}", tr(Msg::ControlsRecord))
                    } else {
                        label(mask)
                    };
                    let response = ui.add(
                        egui::Button::new(text)
                            .selected(waiting || (mask != 0 && held & mask == mask)),
                    );
                    if response.clicked() {
                        *rec = (!waiting).then(|| Recording {
                            nav_slot: Some(slot),
                            ..Recording::new(row, mask, held)
                        });
                    }
                    if response.secondary_clicked() {
                        p.navigation[row][slot] = 0;
                        *rec = None;
                    }
                }
                ui.end_row();
            }
        });
}

pub(super) fn editor(ui: &mut egui::Ui, p: &mut Profile, rec: &mut Option<Recording>) {
    let held = mask(snapshot(true));
    ui.ctx()
        .request_repaint_after(Duration::from_millis(if rec.is_some() { 8 } else { 33 }));
    if ui.input(|i| !i.focused || i.key_pressed(egui::Key::Escape)) {
        *rec = None;
    }
    if let Some(mut r) = *rec {
        let was_done = r.done;
        r.observe(held);
        *rec = Some(r);
        if let Some(slot) = r.nav_slot {
            if r.done {
                bind_navigation(p, r.action, slot, r.peak);
                *rec = None;
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(
                        egui::Color32::GOLD,
                        trf(Msg::ControlsRecording, &[&tr(NAV[r.action])]),
                    );
                    ui.strong(label(r.peak));
                    if ui.button(tr(Msg::DialogCancel)).clicked() {
                        *rec = None;
                    }
                });
            }
        } else {
            let conflict = p.owner(r.peak).filter(|&id| id != r.action);
            let action = tr(ACTIONS[r.action].0);
            let prompt = ui.horizontal_wrapped(|ui| {
                let apply = if r.done {
                    let previous = p.chords[r.action];
                    let replacing = r.peak.count_ones() > 1
                        && previous != 0
                        && previous != r.old
                        && previous != r.peak;
                    if replacing {
                        ui.label(trf(
                            Msg::ControlsReplaceChord,
                            &[&label(previous), &label(r.peak)],
                        ));
                    }
                    if let Some(from) = conflict {
                        ui.label(trf(
                            Msg::ControlsReplace,
                            &[&label(r.peak), &tr(ACTIONS[from].0), &action],
                        ));
                    }
                    (!replacing && conflict.is_none())
                        || ui.button(tr(Msg::ControlsApply)).clicked()
                } else {
                    ui.colored_label(egui::Color32::GOLD, trf(Msg::ControlsRecording, &[&action]));
                    if r.peak != 0 {
                        ui.strong(label(r.peak));
                    }
                    false
                };
                if apply {
                    p.bind(r.action, r.old, r.peak);
                    *rec = None;
                } else if ui.button(tr(Msg::DialogCancel)).clicked() {
                    *rec = None;
                }
            });
            if !was_done && r.done && rec.is_some() {
                prompt.response.scroll_to_me(None);
            }
        }
    } else {
        ui.label(tr(Msg::ControlsHighlight));
    }
    navigation_rows(ui, p, rec, held);
    ui.separator();
    rows(ui, p, rec, held, 1..12);
    ui.collapsing(tr(Msg::ControlsMore), |ui| {
        rows(ui, p, rec, held, 12..ACTIONS.len())
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: u32 = 1;
    const LB: u32 = 16;
    const R3: u32 = 512;

    #[test]
    fn record_waits_for_neutral_and_keeps_peak_until_release() {
        let mut r = Recording::new(9, 0, A);
        for held in [A, 0, LB, LB | R3, R3] {
            r.observe(held);
            assert!(!r.done);
        }
        r.observe(0);
        assert!(r.done);
        assert_eq!(r.peak, LB | R3);
        assert_eq!(
            mask(Pad {
                buttons: 512,
                pov: 4500,
                ..super::super::IDLE
            }),
            R3 | 0x3000
        );
    }

    #[test]
    fn staggered_chord_suppresses_singles_and_allows_repeat() {
        let mut p = Profile::default();
        p.bind(9, 0, LB | A);
        p.bind(3, 0, LB | A | R3);
        let mut r = Resolver::default();
        let t = Instant::now();
        for (held, expected) in [
            (LB, 0),
            (LB | A, 1 << 9),
            (LB | A | R3, 1 << 3),
            (LB | A, 0),
            (LB, 0),
            (LB | A, 1 << 9),
            (A, 0),
            (0, 0),
            (R3, 0),
            (0, 1 << 9),
            (0, 0),
        ] {
            assert_eq!(r.update(&p, held, t), expected);
        }
        assert_eq!(r.update(&p, A, t), 0);
        let later = t.checked_add(WINDOW).unwrap();
        assert_eq!(r.update(&p, A, later), 1 << 1);
        assert_eq!(r.update(&p, 0, later), 0);
    }

    #[test]
    fn navigation_chord_suppresses_back_on_press_and_release() {
        let mut r = Resolver::default();
        let t = Instant::now();
        for (held, expected) in [(A, 0), (A | LB, 2), (A, 0), (0, 0), (A, 0), (0, 8)] {
            assert_eq!(r.navigation([A | LB, 0, A, 0], held, t), expected);
        }
    }

    #[test]
    fn old_bindings_and_chords_round_trip() {
        let mut p: Profile =
            serde_json::from_str(r#"{"buttons":[1,4,2,3,5,6,11,7,8,9,10,2]}"#).unwrap();
        assert_eq!(p, Profile::default());
        p.bind(2, 4, R3);
        assert_eq!(p.owner(4), None);
        assert_eq!(p.owner(R3), Some(2));
        assert_eq!(p.owner(2048), Some(2));
        p.bind(9, 0, LB | A);
        p.bind(4, 0, 0x1000);
        p.bind(5, 0, 1 << 16);
        p.bind(6, 0, (1 << 17) | R3);
        assert_eq!(
            mask(Pad {
                buttons: 0x3000,
                pov: 0,
                ..super::super::IDLE
            }),
            0x31000
        );
        bind_navigation(&mut p, 0, 0, 2);
        assert_eq!(p.navigation, [[2, 0], [1, 128], [1, 2], [128, 0]]);
        bind_navigation(&mut p, 2, 1, 1 << 17);
        let mut s = String::new();
        p.save(&mut s);
        let mut q = Profile::default();
        for line in s.lines() {
            if let Some(v) = line.strip_prefix("pad_navigation=") {
                q.parse_navigation(v);
            }
            if let Some(v) = line.strip_prefix("pad_buttons=") {
                q.parse(v);
            }
            if let Some(v) = line.strip_prefix("pad_chords=") {
                q.parse_chords(v);
            }
        }
        assert_eq!(q, p);
        q.chords[3] = LB | A;
        assert!(!q.valid_chords());
    }
}
