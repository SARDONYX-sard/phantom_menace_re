//! One portable JSON file per controller and keyboard layout.
use super::{Msg, Presets, Profile, bindings, egui, tr};
use crate::x86::{data_dir, i18n::trf};
use std::{
    fmt::Write as _,
    fs, io,
    path::{Path, PathBuf},
};

// Prefix Windows device names and escape separators, including literal %.
// Preserve the original display name inside the file.
fn path(dir: &Path, name: &str) -> PathBuf {
    let mut stem = String::from("pad-");
    for c in name.chars() {
        if c.is_control() || r#"<>:"/\|?*%"#.contains(c) {
            let _ = write!(stem, "%{:02X}", c as u32);
        } else {
            stem.push(c);
        }
    }
    stem.push_str(".json");
    dir.join(stem)
}

fn write(dir: &Path, name: &str, profile: &Profile, overwrite: bool) -> io::Result<()> {
    use std::io::Write;
    fs::create_dir_all(dir)?;
    let dst = path(dir, name);
    let body = serde_json::to_vec_pretty(&(name, profile))?;
    if dst.try_exists()? {
        let old = fs::read(&dst)?;
        let (old_name, old_profile): (String, Profile) = serde_json::from_slice(&old)?;
        if old_name != name || (!overwrite && old_profile != *profile) {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        if old_profile == *profile {
            return Ok(());
        }
    }
    let tmp = dst.with_extension(format!("{}.tmp", std::process::id()));
    let mut f = fs::File::create_new(&tmp)?;
    let result = f.write_all(&body).and_then(|()| f.sync_all());
    drop(f);
    let result = result.and_then(|()| fs::rename(&tmp, &dst));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

impl Presets {
    // Retain failed entries in the legacy settings file so a read-only
    // directory or a conflicting file cannot lose an existing layout.
    pub fn migrate(&mut self, dir: &Path) -> bool {
        let before = self.0.len();
        self.0.retain(|name, p| write(dir, name, p, false).is_err());
        before != self.0.len()
    }

    fn refresh(&mut self, dir: &Path) -> io::Result<()> {
        let mut next = Presets::default();
        let mut invalid = None;
        if dir.try_exists()? {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let file = entry.path();
                if !entry.file_type()?.is_file() || file.extension().is_none_or(|e| e != "json") {
                    continue;
                }
                let result = fs::read_to_string(&file).and_then(|text| {
                    let (name, _): (String, Profile) = serde_json::from_str(&text)?;
                    if name.trim().is_empty() || path(dir, &name) != file {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    next.parse(&text);
                    if !next.0.contains_key(&name) {
                        return Err(io::ErrorKind::InvalidData.into());
                    }
                    Ok(())
                });
                if let Err(e) = result {
                    invalid = Some(io::Error::new(
                        e.kind(),
                        format!("{} ({e})", file.display()),
                    ));
                }
            }
        }
        *self = next;
        invalid.map_or(Ok(()), Err)
    }
}

#[derive(Default)]
pub struct PresetPicker {
    selected: String,
    name: String,
    status: String,
    entries: Presets,
    dir: Option<PathBuf>,
    pub(super) deleting: bool,
    pub recording: Option<bindings::Recording>,
}
impl PresetPicker {
    pub fn reload(&mut self) {
        self.dir = data_dir().map(|d| d.join("control_presets"));
        self.deleting = false;
        if let Some(dir) = &self.dir {
            let result = self.entries.refresh(dir);
            if !self.entries.0.contains_key(&self.selected) {
                self.selected = self.entries.0.keys().next().cloned().unwrap_or_default();
            }
            if self.name.is_empty() {
                self.name.clone_from(&self.selected);
            }
            self.status = match result {
                Ok(()) => trf(Msg::ControlsCount, &[&self.entries.0.len().to_string()]),
                Err(e) => trf(Msg::ControlsFileError, &[&e.to_string()]),
            };
        }
    }
    pub(super) fn show(&mut self, ui: &mut egui::Ui, p: &mut Profile, capture: &mut Option<usize>) {
        if self.dir.is_none() {
            self.reload();
        }
        egui::Grid::new("preset-files")
            .num_columns(2)
            .spacing([10., 6.])
            .show(ui, |ui| {
                ui.label(tr(Msg::ControlsPreset));
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("preset-choice")
                        .width(205.)
                        .selected_text(if self.selected.is_empty() {
                            tr(Msg::GameNone)
                        } else {
                            self.selected.clone()
                        })
                        .show_ui(ui, |ui| {
                            for name in self.entries.0.keys() {
                                if ui.selectable_label(self.selected == *name, name).clicked() {
                                    self.selected.clone_from(name);
                                    self.name.clone_from(name);
                                    self.deleting = false;
                                    *capture = None;
                                }
                            }
                        });
                    let present = self.entries.0.contains_key(&self.selected);
                    if ui
                        .add_enabled(present, egui::Button::new(tr(Msg::ControlsLoad)))
                        .clicked()
                    {
                        self.entries.load(&self.selected, p);
                        self.status = trf(Msg::ControlsLoaded, &[&self.selected]);
                        self.name.clone_from(&self.selected);
                        self.deleting = false;
                        *capture = None;
                    }
                    if ui
                        .button("↻")
                        .on_hover_text(tr(Msg::ControlsRefresh))
                        .clicked()
                    {
                        self.reload();
                    }
                    if ui
                        .add_enabled(present, egui::Button::new(tr(Msg::ControlsDelete)))
                        .clicked()
                    {
                        self.deleting = true;
                    }
                });
                ui.end_row();
                ui.label(tr(Msg::ControlsSaveAs));
                ui.horizontal(|ui| {
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut self.name)
                            .hint_text(tr(Msg::ControlsPresetName))
                            .desired_width(197.)
                            .char_limit(48),
                    );
                    if edit.has_focus() {
                        *capture = None;
                        self.deleting = false;
                    }
                    let name = self.name.trim();
                    let exists = self.entries.0.contains_key(name);
                    let title = if exists {
                        Msg::ControlsOverwrite
                    } else {
                        Msg::ControlsSave
                    };
                    if ui
                        .add_enabled(
                            !name.is_empty() && self.entries.0.get(name) != Some(p),
                            egui::Button::new(tr(title)),
                        )
                        .clicked()
                        && let Some(dir) = &self.dir
                    {
                        match write(dir, name, p, exists) {
                            Ok(()) => {
                                self.entries.store(name, *p);
                                self.selected = name.to_owned();
                                self.status = trf(Msg::ControlsWritten, &[&name]);
                            }
                            Err(e) => self.status = trf(Msg::ControlsFileError, &[&e.to_string()]),
                        }
                        self.deleting = false;
                    }
                });
                ui.end_row();
                ui.label(tr(Msg::ControlsStatus));
                ui.add(egui::Label::new(&self.status).wrap());
                ui.end_row();
            });
        if self.deleting {
            ui.horizontal_wrapped(|ui| {
                ui.label(trf(Msg::ControlsDeletePrompt, &[&self.selected]));
                if ui.button(tr(Msg::ControlsDelete)).clicked()
                    && let Some(dir) = &self.dir
                {
                    match fs::remove_file(path(dir, &self.selected)) {
                        Ok(()) => {
                            self.status = trf(Msg::ControlsRemoved, &[&self.selected]);
                            self.entries.0.remove(&self.selected);
                            self.selected.clear();
                            self.name.clear();
                        }
                        Err(e) => self.status = trf(Msg::ControlsFileError, &[&e.to_string()]),
                    }
                    self.deleting = false;
                }
                if ui.button(tr(Msg::DialogCancel)).clicked() {
                    self.deleting = false;
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_migration_retains_conflicts_and_refreshes_files() {
        let dir = std::env::temp_dir().join(format!(
            "pmre-presets-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let name = "../テスト: A";
        let mut old = Presets::default();
        old.store(name, Profile::default());
        old.store("B", Profile::default());
        assert!(old.migrate(&dir));
        assert!(old.0.is_empty());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        let changed = Profile {
            sensitivity: 140,
            ..Default::default()
        };
        write(&dir, name, &changed, true).unwrap();
        old.store(name, Profile::default());
        assert!(!old.migrate(&dir));
        assert_eq!(old.0.len(), 1);
        let mut read = Presets::default();
        read.refresh(&dir).unwrap();
        assert_eq!(read.0[name], changed);
        fs::remove_file(path(&dir, name)).unwrap();
        fs::remove_file(path(&dir, "B")).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
