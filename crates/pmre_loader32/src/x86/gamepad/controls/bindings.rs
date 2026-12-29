//! Action-first controller bindings. The twelve original button IDs stay
//! in their existing order in settings and saved profiles.
use super::{ACTIONS, Msg, NAMES, Profile, egui, tr};
use crate::x86::{
    gamepad::{Pad, snapshot},
    i18n::trf,
};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

pub(super) fn mask(p: Pad) -> u16 {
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
    (p.buttons as u16 & 0xfff) | (direction << 12)
}

impl Profile {
    fn singles(&self) -> impl Iterator<Item = (u16, usize)> + '_ {
        self.buttons
            .iter()
            .chain(&self.dpad)
            .enumerate()
            .map(|(i, &a)| (1 << i, usize::from(a)))
    }
    pub(super) fn valid_chords(&self) -> bool {
        self.chords[0] == 0
            && self.chords.iter().enumerate().all(|(i, &mask)| {
                mask == 0 || (mask.count_ones() > 1 && !self.chords[..i].contains(&mask))
            })
    }
    fn owner(&self, mask: u16) -> Option<usize> {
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
    fn clear(&mut self, mask: u16) {
        if mask.is_power_of_two() {
            let i = mask.trailing_zeros() as usize;
            if i < 12 {
                self.buttons[i] = 0;
            } else {
                self.dpad[i.wrapping_sub(12)] = 0;
            }
        } else if let Some(id) = self.owner(mask) {
            self.chords[id] = 0;
        }
    }
    fn bind(&mut self, id: usize, old: u16, new: u16) {
        self.clear(old);
        self.clear(new);
        if new.is_power_of_two() {
            let i = new.trailing_zeros() as usize;
            if i < 12 {
                self.buttons[i] = id as u8;
            } else {
                self.dpad[i.wrapping_sub(12)] = id as u8;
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
struct Resolver {
    started: [Option<Instant>; 16],
    consumed: u16,
    fired: u16,
    active: u32,
}
impl Resolver {
    fn update(&mut self, p: &Profile, held: u16, now: Instant) -> u32 {
        self.consumed &= held;
        let mut active = 0;
        let mut used = 0u16;
        let mut prefixes = 0;
        let mut matches = 0u32;
        for (id, &keys) in p.chords.iter().enumerate() {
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
            let Some(id) = (1..ACTIONS.len())
                .filter(|&i| matches & (1 << i) != 0)
                .max_by_key(|&i| p.chords[i].count_ones())
            else {
                break;
            };
            let keys = p.chords[id];
            matches &= !(1 << id);
            if keys & used == 0 {
                used |= keys;
                active |= 1 << id;
            }
        }
        self.active = active;
        self.consumed |= used;
        for ((bit, id), start) in p.singles().zip(&mut self.started) {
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

thread_local! {static INPUT:RefCell<Resolver>=RefCell::default();}
pub(super) fn reset() {
    INPUT.set(Resolver::default());
}
pub(super) fn resolve(profile: &Profile, held: u16) -> u32 {
    INPUT.with_borrow_mut(|r| r.update(profile, held, Instant::now()))
}

#[derive(Clone, Copy)]
pub struct Recording {
    action: usize,
    old: u16,
    armed: bool,
    peak: u16,
    done: bool,
}
impl Recording {
    fn new(action: usize, old: u16, held: u16) -> Self {
        Self {
            action,
            old,
            armed: held == 0,
            peak: 0,
            done: false,
        }
    }
    fn observe(&mut self, held: u16) {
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

fn label(mask: u16) -> String {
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
    held: u16,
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
                let waiting = rec.is_some_and(|r| r.action == id && r.old == 0);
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
                        let waiting = rec.is_some_and(|r| r.action == id && r.old == keys);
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
                (!replacing && conflict.is_none()) || ui.button(tr(Msg::ControlsApply)).clicked()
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
    } else {
        ui.label(tr(Msg::ControlsHighlight));
    }
    rows(ui, p, rec, held, 1..12);
    ui.collapsing(tr(Msg::ControlsMore), |ui| {
        rows(ui, p, rec, held, 12..ACTIONS.len())
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: u16 = 1;
    const LB: u16 = 16;
    const R3: u16 = 512;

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
        let mut s = String::new();
        p.save(&mut s);
        let mut q = Profile::default();
        for line in s.lines() {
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
