//! Window locales share stable IDs. Display strings live in locales.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, RwLock};

use super::log::log;

/// The language setting that follows Windows.
pub const SYSTEM: &str = "system";
/// The built-in English.
pub const ENGLISH: &str = "en";
/// The custom locale file stem.
pub const CUSTOM: &str = "custom";

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

type Catalog = HashMap<String, String>;

// Accept nested messages, flat IDs and legacy English-keyed locales.
fn parse_catalog(json: &str) -> Result<Catalog, String> {
    fn visit(
        map: serde_json::Map<String, serde_json::Value>,
        parent: &str,
        out: &mut Catalog,
    ) -> Result<(), String> {
        for (name, value) in map {
            let id = if parent.is_empty() {
                name
            } else {
                format!("{parent}.{name}")
            };
            match value {
                serde_json::Value::String(s) => {
                    out.insert(id, s);
                }
                serde_json::Value::Object(children) => visit(children, &id, out)?,
                _ => return Err(format!("expected text at {id}")),
            }
        }
        Ok(())
    }
    let mut table = Catalog::new();
    visit(
        serde_json::from_str(json).map_err(|e| e.to_string())?,
        "",
        &mut table,
    )?;
    for &msg in Msg::ALL {
        if let Some(value) = table.remove(msg.english()) {
            table.entry(msg.id().into()).or_insert(value);
        }
    }
    Ok(table)
}

fn custom_catalog(mut kept: Catalog) -> Result<serde_json::Value, String> {
    let mut root = serde_json::json!({});
    for &msg in Msg::ALL {
        kept.entry(msg.id().into())
            .or_insert_with(|| msg.english().to_owned());
    }
    for (id, value) in std::collections::BTreeMap::from_iter(kept) {
        let mut node = &mut root;
        for part in id.split('.') {
            node = node
                .as_object_mut()
                .ok_or_else(|| format!("conflicting path {id}"))?
                .entry(part)
                .or_insert_with(|| serde_json::json!({}));
        }
        *node = serde_json::Value::String(value);
    }
    Ok(root)
}

// Index once at language change. No runtime hashing or JSON parsing for English.
static TABLE: RwLock<Vec<String>> = RwLock::new(Vec::new());
/// What loading the language said, for the settings window.
static STATUS: Mutex<Option<Text>> = Mutex::new(None);

/// Text to show: message IDs with their values, translated when shown,
/// so the log keeps the English.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Text(Vec<(Msg, Vec<String>)>);

impl Text {
    pub fn new(id: Msg, values: &[&dyn std::fmt::Display]) -> Self {
        Self(vec![(id, values.iter().map(ToString::to_string).collect())])
    }

    /// Adds another piece after this one.
    pub fn and(mut self, id: Msg, values: &[&dyn std::fmt::Display]) -> Self {
        self.0
            .push((id, values.iter().map(ToString::to_string).collect()));
        self
    }

    pub fn english(&self) -> String {
        self.0.iter().map(|(t, v)| fill(t.english(), v)).collect()
    }

    /// In the current language.
    pub fn shown(&self) -> String {
        self.0.iter().map(|(t, v)| fill(&tr(*t), v)).collect()
    }
}

/// `text` with each `{}` replaced by the next value.
fn fill(text: &str, values: &[String]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut values = values.iter();
    let mut rest = text;
    while let Some(at) = rest.find("{}") {
        out.push_str(&rest[..at]);
        out.push_str(values.next().map_or("", String::as_str));
        rest = &rest[at.saturating_add(2)..];
    }
    out.push_str(rest);
    out
}

/// The message in the current language.
pub fn tr(id: Msg) -> String {
    let table = TABLE.read().unwrap_or_else(|e| e.into_inner());
    table
        .get(id as usize)
        .filter(|s| !s.is_empty())
        .map_or_else(|| id.english().to_owned(), Clone::clone)
}

/// The message in the current language, with each `{}` filled in.
pub fn trf(id: Msg, values: &[&dyn std::fmt::Display]) -> String {
    let values: Vec<String> = values.iter().map(ToString::to_string).collect();
    fill(&tr(id), &values)
}

/// The `locales` folder beside the executable.
pub fn locales_dir() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join("locales"))
}

/// Windows' language, such as `ja-JP`.
pub fn system_locale() -> String {
    sys_locale::get_locale().unwrap_or_else(|| ENGLISH.to_owned())
}

/// Additional locales next to the executable.
pub fn available() -> Vec<String> {
    let mut names: Vec<String> = locales_dir()
        .and_then(|dir| std::fs::read_dir(dir).ok())
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let path = entry.path();
            let is_json = path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json"));
            is_json.then(|| path.file_stem()?.to_str().map(str::to_owned))?
        })
        .filter(|name| name != ENGLISH && name != SYSTEM)
        .collect();
    names.sort();
    names
}

/// The JSON text for `name` (a file stem), from `locales`.
fn source(name: &str) -> Option<(String, String)> {
    if let Some(dir) = locales_dir() {
        let path = dir.join(format!("{name}.json"));
        if let Ok(text) = std::fs::read_to_string(&path) {
            return Some((format!("locales/{name}.json"), text));
        }
    }
    None
}

/// Switches the window's language: "system", "en" or a file stem.
pub fn set_language(language: &str) {
    let candidates: Vec<String> = if language == SYSTEM {
        let locale = system_locale();
        let base = locale.split(['-', '_']).next().unwrap_or("").to_owned();
        if base.eq_ignore_ascii_case(ENGLISH) {
            Vec::new()
        } else {
            vec![locale, base]
        }
    } else if language == ENGLISH {
        Vec::new()
    } else {
        vec![language.to_owned()]
    };
    let found = candidates.iter().find_map(|name| source(name));
    let (table, status) = match found {
        None => (None, None),
        Some((from, text)) => match parse_catalog(&text) {
            Ok(table) => (Some(table), None),
            Err(e) => (None, Some(Text::new(Msg::LocaleReadError, &[&from, &e]))),
        },
    };
    if let Some(status) = &status {
        log!("i18n: {}", status.english());
    } else if !candidates.is_empty() && table.is_none() {
        log!("i18n: no translation for {candidates:?}, English");
    }
    *TABLE.write().unwrap_or_else(|e| e.into_inner()) = table
        .map(|mut map| {
            Msg::ALL
                .iter()
                .map(|msg| map.remove(msg.id()).unwrap_or_default())
                .collect()
        })
        .unwrap_or_default();
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = status;
}

/// Status of the last language change or locale export.
pub fn status() -> String {
    STATUS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(Text::shown)
        .unwrap_or_default()
}

/// Writes `locales/custom.json` with every English text, keeping the
/// translations already in it; returns its path.
pub fn create_custom() -> Option<PathBuf> {
    let result = (|| -> Result<PathBuf, String> {
        let dir = locales_dir().ok_or("the executable's folder is unknown")?;
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let path = dir.join(format!("{CUSTOM}.json"));
        let kept = match std::fs::read_to_string(&path) {
            Ok(text) => parse_catalog(&text)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Catalog::new(),
            Err(e) => return Err(e.to_string()),
        };
        let map = custom_catalog(kept)?;
        let mut json = serde_json::to_string_pretty(&map).map_err(|e| e.to_string())?;
        json.push('\n');
        std::fs::write(&path, json).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(path)
    })();
    let (path, status) = match result {
        Ok(path) => {
            let shown = path.display().to_string();
            (Some(path), Text::new(Msg::LocaleWritten, &[&shown]))
        }
        Err(e) => (None, Text::new(Msg::LocaleWriteError, &[&e])),
    };
    log!("i18n: {}", status.english());
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = Some(status);
    path
}

/// Adds a Japanese-capable Windows font after egui's own, so translated
/// text and the font list show.
pub fn install_fonts(ctx: &eframe::egui::Context, face: Option<&str>) {
    use eframe::egui;
    let fonts_dir = std::env::var_os("WINDIR")
        .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
        .join("Fonts");
    // Meiryo UI, Yu Gothic, MS Gothic: (file, face in the collection).
    let candidates = [("meiryo.ttc", 2), ("YuGothM.ttc", 0), ("msgothic.ttc", 0)];
    let mut fonts = egui::FontDefinitions::default();
    if let Some((file, index, bytes)) = candidates
        .iter()
        .find_map(|&(file, index)| Some((file, index, std::fs::read(fonts_dir.join(file)).ok()?)))
    {
        let mut data = egui::FontData::from_owned(bytes);
        data.index = index;
        fonts
            .font_data
            .insert("japanese".to_owned(), std::sync::Arc::new(data));
        for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
            fonts
                .families
                .entry(family)
                .or_default()
                .push("japanese".to_owned());
        }
        log!("i18n: window font fallback {file}");
    }
    set_subtitle_face(ctx, fonts, face);
}

pub fn change_subtitle_face(ctx: &eframe::egui::Context, face: Option<&str>) {
    let fonts = ctx.fonts(|f| f.definitions().clone());
    set_subtitle_face(ctx, fonts, face);
}

fn set_subtitle_face(
    ctx: &eframe::egui::Context,
    mut fonts: eframe::egui::FontDefinitions,
    face: Option<&str>,
) {
    use eframe::egui;
    let name = face.unwrap_or("MS UI Gothic");
    let mut family = fonts.families[&egui::FontFamily::Proportional].clone();
    fonts.font_data.remove("subtitle");
    if let Some(data) = super::fonts::subtitle_face(name) {
        log!("subtitles: {name}, face index {}", data.index);
        fonts
            .font_data
            .insert("subtitle".into(), std::sync::Arc::new(data));
        family.insert(0, "subtitle".into());
    } else {
        log!("subtitles: {name} unavailable, using UI fallback");
    }
    let available =
        fonts.font_data.contains_key("subtitle") || fonts.font_data.contains_key("japanese");
    fonts
        .families
        .insert(egui::FontFamily::Name("subtitle".into()), family);
    ctx.set_fonts(fonts);
    super::bridge::subtitles::font_changed(available);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fill_replaces_in_order() {
        let values = ["a".to_owned(), "b".to_owned()];
        assert_eq!(fill("{} and {}!", &values), "a and b!");
        assert_eq!(fill("no values", &values), "no values");
        assert_eq!(fill("{} {} {}", &values), "a b ");
    }

    #[test]
    fn japanese_matches_generated_messages() {
        let json = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/locales/ja.json"))
            .unwrap();
        let table = parse_catalog(&json).unwrap();
        assert_eq!(table.len(), Msg::ALL.len());
        for msg in Msg::ALL {
            assert_eq!(
                msg.english().matches("{}").count(),
                table[msg.id()].matches("{}").count(),
                "{}",
                msg.id()
            );
        }
    }
    #[test]
    fn legacy_and_nested_locales_round_trip() {
        let map =
            parse_catalog(r#"{"Play":"old","toolbar":{"play":"new"},"custom.label":"extra"}"#)
                .unwrap();
        assert_eq!(map[Msg::ToolbarPlay.id()], "new");
        let tree = custom_catalog(map).unwrap();
        assert_eq!(tree["toolbar"]["play"], "new");
        assert_eq!(tree["custom"]["label"], "extra");
        assert_eq!(
            parse_catalog(&tree.to_string()).unwrap().len(),
            Msg::ALL.len() + 1
        );
    }
}
