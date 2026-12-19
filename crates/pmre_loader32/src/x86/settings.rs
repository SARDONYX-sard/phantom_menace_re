//! Loader settings, kept as `key=value` lines in `settings.ini` in the
//! data directory.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use super::log::log;

static PATH: OnceLock<PathBuf> = OnceLock::new();

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Master volume in percent.
    pub volume: u32,
    pub muted: bool,
    pub show_fps: bool,
    /// GPU internal resolution as a multiple of the game's.
    pub render_scale: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            volume: 30,
            muted: false,
            show_fps: true,
            render_scale: 2,
        }
    }
}

/// Reads the settings from `data`; missing or bad values keep their default.
pub fn load(data: &Path) -> Settings {
    let path = PATH.get_or_init(|| data.join("settings.ini"));
    let mut settings = Settings::default();
    let Ok(text) = std::fs::read_to_string(path) else {
        return settings;
    };
    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "volume" => {
                if let Ok(v) = value.trim().parse::<u32>() {
                    settings.volume = v.min(100);
                }
            }
            "render_scale" => {
                if let Ok(v) = value.trim().parse::<u32>() {
                    settings.render_scale = v.clamp(1, 8);
                }
            }
            "muted" => settings.muted = value.trim() == "1",
            "show_fps" => settings.show_fps = value.trim() == "1",
            _ => {}
        }
    }
    settings
}

pub fn save(settings: &Settings) {
    let Some(path) = PATH.get() else {
        return;
    };
    let text = format!(
        "volume={}\nmuted={}\nshow_fps={}\nrender_scale={}\n",
        settings.volume,
        u8::from(settings.muted),
        u8::from(settings.show_fps),
        settings.render_scale
    );
    if let Err(e) = std::fs::write(path, text) {
        log!("settings: cannot write {}: {e}", path.display());
    }
}
