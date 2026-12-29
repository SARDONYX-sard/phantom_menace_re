//! Loader settings, kept as `key=value` lines in `settings.ini` in the
//! data directory.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use super::log::log;

static PATH: OnceLock<PathBuf> = OnceLock::new();

/// Game resolutions offered in the settings (the game reads its resolution
/// from OBI.INI when it starts).
pub const RESOLUTIONS: [(u32, u32); 7] = [
    (640, 480),
    (800, 600),
    (1024, 768),
    (1280, 960),
    (1280, 1024),
    (1600, 1200),
    (1920, 1080),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub controls: super::gamepad::controls::Profile,
    pub presets: super::gamepad::controls::Presets,
    /// Master volume in percent.
    pub volume: u32,
    pub muted: bool,
    pub show_fps: bool,
    /// Run the game in its 60 Hz mode instead of at 30 fps.
    pub fps60: bool,
    pub god_mode: bool,
    pub infinite_jump: bool,
    pub air_noclip: bool,
    /// GPU internal resolution as a multiple of the game's.
    pub render_scale: u32,
    /// Smooth (linear) scaling of the picture to the window.
    pub smooth: bool,
    /// 0 = original, 1 = Scale2x, 7..=17 = Lanczos3 2..=12 (2..=6 retired).
    pub texture_filter: u32,
    /// Keep the game's aspect ratio (letterbox) instead of stretching.
    pub keep_aspect: bool,
    /// Resolution given to the game instead of OBI.INI's; `None` keeps it.
    pub game_resolution: Option<(u32, u32)>,
    /// The disc image chosen in the window, started by Play.
    pub iso: Option<PathBuf>,
    /// Start `iso` as soon as the window opens.
    pub auto_start: bool,
    /// Height in pixels of the game's Japanese text (subtitles, menus).
    pub hd_subtitles: bool,
    pub text_height: u32,
    /// Windows font face of that text; `None` keeps the installer's.
    pub font_face: Option<String>,
    /// Window language: "system", "en" or a file stem in `locales/`.
    pub language: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            controls: Default::default(),
            presets: Default::default(),
            volume: 30,
            muted: false,
            show_fps: true,
            fps60: false,
            god_mode: false,
            infinite_jump: false,
            air_noclip: false,
            render_scale: 2,
            smooth: true,
            texture_filter: 0,
            keep_aspect: true,
            game_resolution: None,
            iso: None,
            auto_start: true,
            hd_subtitles: true,
            text_height: super::fonts::ORIGINAL_HEIGHT,
            font_face: None,
            language: super::i18n::ENGLISH.to_owned(),
        }
    }
}

/// The game resolution in effect for this run (fixed at startup).
static GAME_RESOLUTION: Mutex<Option<(u32, u32)>> = Mutex::new(None);

/// The text font chosen when the game starts.
static START_FONT: Mutex<Option<super::fonts::Font>> = Mutex::new(None);

/// The game's text font at start.
pub fn start_font() -> super::fonts::Font {
    START_FONT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or(super::fonts::Font {
            height: super::fonts::ORIGINAL_HEIGHT,
            face: None,
        })
}

impl Settings {
    /// The text font these settings ask for.
    pub fn font(&self) -> super::fonts::Font {
        super::fonts::Font {
            height: self.text_height,
            face: self.font_face.clone(),
        }
    }
}

/// What the game should read for OBI.INI's `screen_width`/`screen_height`.
pub fn game_resolution() -> Option<(u32, u32)> {
    *GAME_RESOLUTION.lock().unwrap_or_else(|e| e.into_inner())
}

/// Reads the settings from `data`; missing or bad values keep their default.
pub fn load(data: &Path) -> Settings {
    let path = PATH.get_or_init(|| data.join("settings.ini"));
    let settings = std::fs::read_to_string(path)
        .map(|text| parse(&text))
        .unwrap_or_default();
    *GAME_RESOLUTION.lock().unwrap_or_else(|e| e.into_inner()) = settings.game_resolution;
    *START_FONT.lock().unwrap_or_else(|e| e.into_inner()) = Some(settings.font());
    settings
}

fn parse(text: &str) -> Settings {
    let mut settings = Settings::default();

    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        let number = value.parse::<u32>().ok();
        let flag = value == "1";
        match key.trim() {
            "modern_pad" => settings.controls.enabled = flag,
            "keyboard" => settings.controls.parse_keys(value),
            "control_preset" => settings.presets.parse(value),
            "pad_sensitivity" => {
                settings.controls.sensitivity = number.unwrap_or(100).clamp(25, 250)
            }
            "pad_invert" => settings.controls.invert = flag,
            "pad_buttons" => settings.controls.parse(value),
            "pad_chords" => settings.controls.parse_chords(value),
            "volume" => settings.volume = number.map_or(settings.volume, |v| v.min(100)),
            "render_scale" => {
                settings.render_scale =
                    number.map_or(settings.render_scale, |v| v.clamp(1, super::gpu::MAX_SCALE));
            }
            "muted" => settings.muted = flag,
            "show_fps" => settings.show_fps = flag,
            "fps60" => settings.fps60 = flag,
            "god_mode" => settings.god_mode = flag,
            "infinite_jump" => settings.infinite_jump = flag,
            "air_noclip" => settings.air_noclip = flag,
            "auto_start" => settings.auto_start = flag,
            "hd_subtitles" => settings.hd_subtitles = flag,
            "text_height" => {
                settings.text_height = number.map_or(settings.text_height, |v| {
                    v.clamp(10, super::fonts::MAX_HEIGHT)
                });
            }
            "font_face" if !value.is_empty() => settings.font_face = Some(value.to_owned()),
            "language" if !value.is_empty() => settings.language = value.to_owned(),
            "smooth" => settings.smooth = flag,
            "texture_filter" => {
                settings.texture_filter = number
                    .filter(|&n| matches!(n, 1 | 7..=17))
                    .unwrap_or_default();
            }
            "keep_aspect" => settings.keep_aspect = flag,
            "game_resolution" => {
                settings.game_resolution = value
                    .split_once('x')
                    .and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
            }
            "iso" if !value.is_empty() => settings.iso = Some(PathBuf::from(value)),
            _ => {}
        }
    }
    settings
}

pub fn save(settings: &Settings) {
    let Some(path) = PATH.get() else {
        return;
    };
    if let Err(e) = std::fs::write(path, encode(settings)) {
        log!("settings: cannot write {}: {e}", path.display());
    }
}

fn encode(settings: &Settings) -> String {
    let resolution = settings
        .game_resolution
        .map_or_else(|| "obi.ini".to_owned(), |(w, h)| format!("{w}x{h}"));
    let mut text = format!(
        "volume={}\nmuted={}\nshow_fps={}\nfps60={}\ngod_mode={}\ninfinite_jump={}\nair_noclip={}\nauto_start={}\nhd_subtitles={}\ntext_height={}\nrender_scale={}\nsmooth={}\ntexture_filter={}\nkeep_aspect={}\ngame_resolution={}\n",
        settings.volume,
        u8::from(settings.muted),
        u8::from(settings.show_fps),
        u8::from(settings.fps60),
        u8::from(settings.god_mode),
        u8::from(settings.infinite_jump),
        u8::from(settings.air_noclip),
        u8::from(settings.auto_start),
        u8::from(settings.hd_subtitles),
        settings.text_height,
        settings.render_scale,
        u8::from(settings.smooth),
        settings.texture_filter,
        u8::from(settings.keep_aspect),
        resolution,
    );
    if let Some(iso) = &settings.iso {
        text.push_str(&format!("iso={}\n", iso.display()));
    }
    if let Some(face) = &settings.font_face {
        text.push_str(&format!("font_face={face}\n"));
    }
    text.push_str(&format!("language={}\n", settings.language));
    settings.controls.save(&mut text);
    settings.presets.save(&mut text);
    text
}

#[test]
fn controller_settings_round_trip() {
    let s = parse(
        "modern_pad=1\npad_buttons=9 4 2 3 5 6 11 7 8 1 10 2\npad_sensitivity=175\npad_invert=1\n",
    );
    assert_eq!(parse(&encode(&s)), s);
    assert_ne!(s.controls, super::gamepad::controls::Profile::default());
    let invalid = parse("pad_buttons=255 x\npad_sensitivity=0\n");
    assert_eq!(invalid.controls.sensitivity, 25);
    assert_eq!(parse(&encode(&invalid)), invalid);
}

#[test]
fn cheats_and_quick_controls_round_trip() {
    let mut s = parse("fps60=1\nvolume=50\nrender_scale=13\n");
    assert_eq!(s.language, super::i18n::ENGLISH);
    assert_eq!(s.render_scale, 12);
    assert!(s.hd_subtitles);
    s.hd_subtitles = false;
    assert!(!s.god_mode && !s.infinite_jump);
    for (god, jump) in [(true, false), (false, true), (true, true), (false, false)] {
        s.god_mode = god;
        s.infinite_jump = jump;
        s.air_noclip = god && jump;
        s.muted = !s.muted;
        assert_eq!(parse(&encode(&s)), s);
    }
}
