//! The window's text in the user's language. The code holds the English
//! text; other languages come from `locales/<name>.json` beside the
//! executable, a JSON object from each English text to its translation
//! (`{}` stands for a value filled in, in order). Japanese is built in as
//! well, for an executable without its `locales` folder.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, RwLock};

use super::log::log;

/// The language setting that follows Windows.
pub const SYSTEM: &str = "system";
/// The built-in English.
pub const ENGLISH: &str = "en";
/// The file "Create custom.json" writes.
pub const CUSTOM: &str = "custom";

/// The built-in Japanese, used when `locales/ja.json` is missing.
const JA: &str = include_str!("../../dist/locales/ja.json");

/// The translations in effect; `None` for English.
static TABLE: RwLock<Option<HashMap<String, String>>> = RwLock::new(None);
/// What loading the language said, for the settings window.
static STATUS: Mutex<Option<Text>> = Mutex::new(None);

/// Text to show: English pieces with their values, translated when shown,
/// so the log keeps the English.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Text(Vec<(&'static str, Vec<String>)>);

impl Text {
    pub fn new(english: &'static str, values: &[&dyn std::fmt::Display]) -> Self {
        Self(vec![(
            english,
            values.iter().map(ToString::to_string).collect(),
        )])
    }

    /// Adds another piece after this one.
    pub fn and(mut self, english: &'static str, values: &[&dyn std::fmt::Display]) -> Self {
        self.0
            .push((english, values.iter().map(ToString::to_string).collect()));
        self
    }

    pub fn english(&self) -> String {
        self.0.iter().map(|(t, v)| fill(t, v)).collect()
    }

    /// In the current language.
    pub fn shown(&self) -> String {
        self.0.iter().map(|(t, v)| fill(&tr(t), v)).collect()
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

/// `english` in the current language.
pub fn tr(english: &str) -> String {
    let table = TABLE.read().unwrap_or_else(|e| e.into_inner());
    table
        .as_ref()
        .and_then(|t| t.get(english))
        .filter(|t| !t.is_empty())
        .map_or_else(|| english.to_owned(), Clone::clone)
}

/// `english` in the current language, with each `{}` filled in.
pub fn trf(english: &str, values: &[&dyn std::fmt::Display]) -> String {
    let values: Vec<String> = values.iter().map(ToString::to_string).collect();
    fill(&tr(english), &values)
}

/// The `locales` folder beside the executable.
pub fn locales_dir() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join("locales"))
}

/// Windows' language, such as `ja-JP`.
pub fn system_locale() -> String {
    sys_locale::get_locale().unwrap_or_else(|| ENGLISH.to_owned())
}

/// The languages to offer besides System and English: each JSON file in
/// `locales`, and the built-in Japanese.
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
    if !names.iter().any(|n| n == "ja") {
        names.push("ja".to_owned());
    }
    names.sort();
    names
}

/// The JSON text for `name` (a file stem), from `locales` or built in.
fn source(name: &str) -> Option<(String, String)> {
    if let Some(dir) = locales_dir() {
        let path = dir.join(format!("{name}.json"));
        if let Ok(text) = std::fs::read_to_string(&path) {
            return Some((format!("locales/{name}.json"), text));
        }
    }
    (name == "ja").then(|| ("built-in Japanese".to_owned(), JA.to_owned()))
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
        Some((from, text)) => match serde_json::from_str::<HashMap<String, String>>(&text) {
            Ok(table) => (Some(table), None),
            Err(e) => (
                None,
                Some(Text::new("{} could not be read: {}", &[&from, &e])),
            ),
        },
    };
    if let Some(status) = &status {
        log!("i18n: {}", status.english());
    } else if !candidates.is_empty() && table.is_none() {
        log!("i18n: no translation for {candidates:?}, English");
    }
    *TABLE.write().unwrap_or_else(|e| e.into_inner()) = table;
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = status;
}

/// What the last language change or "Create custom.json" said.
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
        let kept: HashMap<String, String> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        let mut map = serde_json::Map::new();
        for &english in ALL {
            let value = kept
                .get(english)
                .cloned()
                .unwrap_or_else(|| english.to_owned());
            map.insert(english.to_owned(), serde_json::Value::String(value));
        }
        let mut json = serde_json::to_string_pretty(&serde_json::Value::Object(map))
            .map_err(|e| e.to_string())?;
        json.push('\n');
        std::fs::write(&path, json).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(path)
    })();
    let (path, status) = match result {
        Ok(path) => {
            let shown = path.display().to_string();
            (Some(path), Text::new("Wrote {}", &[&shown]))
        }
        Err(e) => (None, Text::new("Could not write custom.json: {}", &[&e])),
    };
    log!("i18n: {}", status.english());
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = Some(status);
    path
}

/// Adds a Japanese-capable Windows font after egui's own, so translated
/// text and the font list show.
pub fn install_fonts(ctx: &eframe::egui::Context) {
    use eframe::egui;
    let fonts_dir = std::env::var_os("WINDIR")
        .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
        .join("Fonts");
    // Meiryo UI, Yu Gothic, MS Gothic: (file, face in the collection).
    let candidates = [("meiryo.ttc", 2), ("YuGothM.ttc", 0), ("msgothic.ttc", 0)];
    let Some((file, index, bytes)) = candidates
        .iter()
        .find_map(|&(file, index)| Some((file, index, std::fs::read(fonts_dir.join(file)).ok()?)))
    else {
        log!("i18n: no Japanese font found in {}", fonts_dir.display());
        return;
    };
    let mut data = egui::FontData::from_owned(bytes);
    data.index = index;
    let mut fonts = egui::FontDefinitions::default();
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
    ctx.set_fonts(fonts);
    super::bridge::subtitles::font_ready();
    log!("i18n: window font fallback {file}");
}

/// Every English text the window shows, for "Create custom.json". A test
/// checks that each `tr`, `trf` and `Text` text in the code is here.
pub const ALL: &[&str] = &[
    // Top bar and start screen.
    "Open ISO…",
    "Play",
    "Pause",
    "Resume",
    "Reset",
    "Stop",
    "Settings",
    "Remote",
    "● Remote",
    "Remote Desktop",
    "Invalid session key",
    "Connected",
    "Remote audio unavailable",
    "Waiting for guest",
    "Share your IP and key privately. The guest can control the game.",
    "Copy session key",
    "Connecting…",
    "Disconnect",
    "Client",
    "Host",
    "Checking host…",
    "Host ready",
    "Host unreachable",
    "Host busy",
    "Waiting for game",
    "Start the game to accept a client.",
    "Your local game will pause while connected.",
    "Enter a valid host IP",
    "Authentication failed. Check the session key.",
    "Host IP",
    "Copy IP",
    "Host IPv4 addresses",
    "Refresh",
    "Copied",
    "No active IPv4 addresses found.",
    "Session key",
    "TCP port",
    "Host game",
    "Join game",
    "Waiting for video…",
    "Mute",
    "Unmute",
    "no game",
    "preparing",
    "paused",
    "running",
    "exited (code {})",
    "failed: {}",
    "Mouse captured: Ctrl+Alt to release",
    "Star Wars Episode I: The Phantom Menace",
    "Disc image: {}",
    "Choose the game's disc image (.iso) to start.",
    "Choose ISO…",
    "Choose the Star Wars Episode I: The Phantom Menace disc image",
    "Disc image (*.iso)",
    "All files",
    "cannot restart: {}",
    // Confirmation.
    "Confirm",
    "Restart the game?",
    "Stop the game?",
    "Stop the game and start the new disc image?",
    "Progress since the last save is lost.",
    "OK",
    "Cancel",
    // Settings: game.
    "Game",
    "Disc image",
    "(none)",
    "Change…",
    "On startup",
    "Start the game",
    "Wait for Play",
    "Frame rate",
    "30 fps",
    "60 fps",
    "The world still steps 32 times a second as at 30 fps and\nis drawn in between, so the game plays the same.",
    "Text size",
    "High-resolution subtitles and dialogue choices",
    "Original",
    "Large",
    "Larger",
    "Largest",
    "Original (MS UI Gothic)",
    "Subtitles and menu text. A size or font is made once (about\nhalf a minute); after that it switches at once.",
    "Game text",
    "Export text",
    "Open folder",
    "Edit translation.json in the data folder (UTF-8); it\nreplaces the game's lines the next time the game starts.",
    "Cheats",
    "Open cheat list",
    "Backspace opens cheats. Use ↑/↓ for history and Enter to submit.",
    "Weapons and ammo",
    "All weapons and items",
    "All weapons",
    "All items",
    "Full health",
    "Slow motion",
    "Deadly Force push",
    "Red Force push",
    "Change camera",
    "Overhead view",
    "Letterbox",
    "Wireframe",
    "Lower difficulty",
    "Minimum difficulty",
    "Maximum difficulty",
    "Obi-Wan",
    "Qui-Gon",
    "Captain Panaka",
    "Queen Amidala",
    "God mode",
    "Infinite jump",
    "Air noclip",
    "Texture scaling",
    "Off",
    "Game resolution",
    "As in OBI.INI",
    "Menus and subtitles keep their pixel size, so a higher\nresolution makes them smaller. For sharp 3D with full-size\nmenus, use 640x480 and raise Internal resolution instead.\nApplies the next time the game starts.",
    // Settings: display.
    "Display",
    "Internal resolution",
    "3D detail as a multiple of the game resolution; menus stay full size.",
    "Scaling",
    "Smooth",
    "Sharp",
    "Aspect ratio",
    "Keep",
    "Stretch",
    "Frame counter",
    "Show",
    "Language",
    "System ({})",
    "English",
    "Create custom.json",
    "Open locales folder",
    "English is built in. Other languages come from locales/*.json\nbeside the executable; Create custom.json writes every English\ntext into locales/custom.json to translate.",
    "{} could not be read: {}",
    "Wrote {}",
    "Could not write custom.json: {}",
    // Settings: sound and mouse.
    "Sound",
    "Volume",
    "Mouse",
    "Click the game to give it the mouse; Ctrl+Alt gives it back.",
    "In play the mouse aims and turns; in menus it moves the game's own arrow.",
    // Font making.
    "Still making another font; choose again when it is done.",
    "Making {} characters (about half a minute)...",
    "{} could not be made: {}",
    "Could not switch the font: {}",
    "{}: {}",
    // Game text.
    "{} lines changed from translation.json",
    "; some characters have no Shift-JIS form ({}) and show as ?",
    "Wrote translation.original.json and translation.json",
    "Wrote translation.original.json (translation.json kept)",
    "Export failed: {}",
];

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

    /// The English texts handed to `tr`, `trf`, `Text::new` and `Text::and`.
    fn texts_in(source: &str) -> Vec<String> {
        let mut out = Vec::new();
        for call in ["tr(\"", "trf(\"", "Text::new(\"", ".and(\""] {
            let mut rest = source;
            while let Some(at) = rest.find(call) {
                rest = &rest[at.saturating_add(call.len())..];
                let mut text = String::new();
                let mut chars = rest.chars();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some('n') => text.push('\n'),
                            Some('\n') => {
                                // A line continuation: skip the indent.
                                let skipped: String =
                                    chars.clone().take_while(|c| c.is_whitespace()).collect();
                                for _ in skipped.chars() {
                                    chars.next();
                                }
                            }
                            Some(other) => text.push(other),
                            None => {}
                        },
                        c => text.push(c),
                    }
                }
                out.push(text);
            }
        }
        out
    }

    #[test]
    fn every_text_is_listed() {
        let sources = [
            include_str!("app.rs"),
            include_str!("remote/mod.rs"),
            include_str!("remote/probe.rs"),
            include_str!("remote/addresses.rs"),
            include_str!("fonts.rs"),
            include_str!("translation.rs"),
        ];
        for source in sources {
            for text in texts_in(source) {
                assert!(ALL.contains(&text.as_str()), "not in ALL: {text:?}");
            }
        }
    }

    #[test]
    fn japanese_covers_every_text() {
        let table: HashMap<String, String> = serde_json::from_str(JA).expect("ja.json parses");
        for text in ALL {
            assert!(table.contains_key(*text), "ja.json lacks {text:?}");
        }
        for key in table.keys() {
            assert!(ALL.contains(&key.as_str()), "ja.json has unknown {key:?}");
        }
    }
}
