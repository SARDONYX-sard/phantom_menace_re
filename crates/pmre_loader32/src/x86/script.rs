//! Automation scripts (`--script FILE`): timed key presses and frame dumps,
//! fed straight into the input HLE, so a run needs no real keyboard, mouse
//! or screen.
//!
//! One step per line, `#` starts a comment; times are seconds since start:
//!
//! ```text
//! 25   key  RETURN        # press and release (120 ms)
//! 40   key  UP 3000       # hold for 3 s
//! 43   keydown LEFT       # hold across subsequent actions
//! 43.2 key 2D             # jump while turning
//! 44   keyup LEFT
//! 45   shot frames/a.png  # the latest game frame as PNG
//! 46   gui  frames/w.png  # settings window if open, otherwise the main window
//! 47   settings           # open the settings window
//! 47.5 cheat give me life # submit a status-bar cheat in play
//! 48   mouse 40 -20       # relative mouse motion
//! 48.1 pad 0 0 0 0 512   # signed LX LY RX RY, then button mask (R3)
//! 48.2 pad 0 0 0 0 0     # release the controller
//! 49   click              # left button (`click 1`: right; optional hold ms)
//! 49.2 point 320 240      # window mouse message at game pixel (x, y)
//! 49.3 tap 320 240        # window left click at game pixel (x, y)
//! 49.4 arrow 400 300      # a menu's own arrow to game pixel (x, y)
//! 49.5 textsize 20        # switch the running game's text size
//! 49.6 exporttext         # write translation.original.json
//! 49.7 font 18 メイリオ     # switch the text to a size and Windows font
//! 49.5 resize 800 600     # resize the window's inside
//! 50   pause              # hold the game (as the Pause button does)
//! 55   resume
//! 60   quit
//! ```

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::log::log;
use super::{input, present};

/// A window screenshot the script asked for, taken by the window.
static GUI_SHOT: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// A window size the script asked for, applied by the window.
static RESIZE: std::sync::Mutex<Option<(f32, f32)>> = std::sync::Mutex::new(None);

/// The window size the script asked for, if any (window thread).
pub fn take_resize() -> Option<(f32, f32)> {
    RESIZE.lock().unwrap_or_else(|e| e.into_inner()).take()
}

static OPEN_SETTINGS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the script asked to open the settings window (window thread).
pub fn take_open_settings() -> bool {
    OPEN_SETTINGS.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// The path of a pending window screenshot, if any (window thread).
pub fn take_gui_request() -> Option<PathBuf> {
    GUI_SHOT.lock().unwrap_or_else(|e| e.into_inner()).take()
}

enum Action {
    Pad([i16; 4], u16),
    KeyState(u8, bool),
    Key {
        dik: u8,
        hold: Duration,
    },
    Shot(PathBuf),
    /// The whole window, status bar included, as the window draws it.
    Gui(PathBuf),
    /// Opens the settings window.
    Settings,
    Cheat(usize),
    Pause(bool),
    Resize(f32, f32),
    Mouse {
        dx: i32,
        dy: i32,
    },
    Click {
        button: usize,
        hold: Duration,
    },
    /// A window mouse message at a game pixel, clicking if `tap`.
    Point {
        x: i32,
        y: i32,
        tap: bool,
    },
    /// A menu's own arrow to a game pixel.
    Arrow {
        x: i32,
        y: i32,
    },
    /// Switches the running game's text size.
    TextSize(u32),
    /// Exports the game text.
    ExportText,
    /// Switches the running game's text font.
    Font(super::fonts::Font),
    Quit,
}

struct Step {
    at: Duration,
    action: Action,
}

fn dik(name: &str) -> Option<u8> {
    let code = match name.to_ascii_uppercase().as_str() {
        "ESCAPE" | "ESC" => 0x01,
        "RETURN" | "ENTER" => 0x1C,
        "SPACE" => 0x39,
        "TAB" => 0x0F,
        "LCONTROL" | "CTRL" => 0x1D,
        "LSHIFT" | "SHIFT" => 0x2A,
        "LMENU" | "ALT" => 0x38,
        "UP" => 0xC8,
        "DOWN" => 0xD0,
        "LEFT" => 0xCB,
        "RIGHT" => 0xCD,
        other => {
            let hex = other.strip_prefix("0X").unwrap_or(other);
            return u8::from_str_radix(hex, 16).ok();
        }
    };
    Some(code)
}

fn parse(text: &str) -> Result<Vec<Step>, String> {
    let mut steps = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let err = |what: &str| format!("line {}: {what}", n.saturating_add(1));
        let mut words = line.split_whitespace();
        let at: f64 = words
            .next()
            .and_then(|w| w.parse().ok())
            .ok_or_else(|| err("bad time"))?;
        let action = match words.next() {
            Some(op @ ("keydown" | "keyup")) => Action::KeyState(
                words.next().and_then(dik).ok_or_else(|| err("bad key"))?,
                op == "keydown",
            ),
            Some("key") => {
                let dik = words.next().and_then(dik).ok_or_else(|| err("bad key"))?;
                let hold = words
                    .next()
                    .map_or(Ok(120), str::parse)
                    .map_err(|_| err("bad hold"))?;
                Action::Key {
                    dik,
                    hold: Duration::from_millis(hold),
                }
            }
            Some("shot") => {
                Action::Shot(words.next().ok_or_else(|| err("shot needs a path"))?.into())
            }
            Some("gui") => Action::Gui(words.next().ok_or_else(|| err("gui needs a path"))?.into()),
            Some("settings") => Action::Settings,
            Some("cheat") => {
                let index = super::bridge::cheats::CODES
                    .iter()
                    .position(|(_, value)| value.split_whitespace().eq(words.clone()))
                    .ok_or_else(|| err("unknown cheat"))?;
                Action::Cheat(index)
            }
            Some("pad") => {
                let mut axes = [0i16; 4];
                for axis in &mut axes {
                    *axis = words
                        .next()
                        .and_then(|v| v.parse().ok())
                        .ok_or_else(|| err("pad needs LX LY RX RY buttons"))?;
                }
                Action::Pad(
                    axes,
                    words
                        .next()
                        .and_then(|v| v.parse().ok())
                        .ok_or_else(|| err("bad button mask"))?,
                )
            }
            Some("mouse") => {
                let mut delta = || {
                    words
                        .next()
                        .and_then(|w| w.parse().ok())
                        .ok_or_else(|| err("bad motion"))
                };
                Action::Mouse {
                    dx: delta()?,
                    dy: delta()?,
                }
            }
            Some("click") => {
                let button = words
                    .next()
                    .map_or(Ok(0), str::parse)
                    .map_err(|_| err("bad button"))?;
                let hold = words
                    .next()
                    .map_or(Ok(120), str::parse)
                    .map_err(|_| err("bad hold"))?;
                Action::Click {
                    button,
                    hold: Duration::from_millis(hold),
                }
            }
            Some(word @ ("point" | "tap")) => {
                let mut coord = || {
                    words
                        .next()
                        .and_then(|w| w.parse().ok())
                        .ok_or_else(|| err("bad position"))
                };
                Action::Point {
                    x: coord()?,
                    y: coord()?,
                    tap: word == "tap",
                }
            }
            Some("exporttext") => Action::ExportText,
            Some("font") => {
                let height = words
                    .next()
                    .and_then(|w| w.parse().ok())
                    .ok_or_else(|| err("bad size"))?;
                let face = words.collect::<Vec<_>>().join(" ");
                Action::Font(super::fonts::Font {
                    height,
                    face: (!face.is_empty()).then_some(face),
                })
            }
            Some("textsize") => Action::TextSize(
                words
                    .next()
                    .and_then(|w| w.parse().ok())
                    .ok_or_else(|| err("bad size"))?,
            ),
            Some("arrow") => {
                let mut coord = || {
                    words
                        .next()
                        .and_then(|w| w.parse().ok())
                        .ok_or_else(|| err("bad position"))
                };
                Action::Arrow {
                    x: coord()?,
                    y: coord()?,
                }
            }
            Some("resize") => {
                let mut size = || {
                    words
                        .next()
                        .and_then(|w| w.parse().ok())
                        .ok_or_else(|| err("bad size"))
                };
                Action::Resize(size()?, size()?)
            }
            Some("pause") => Action::Pause(true),
            Some("resume") => Action::Pause(false),
            Some("quit") => Action::Quit,
            _ => return Err(err("unknown action")),
        };
        steps.push(Step {
            at: Duration::from_secs_f64(at.max(0.0)),
            action,
        });
    }
    Ok(steps)
}

/// Runs the script on its own thread.
pub fn start(path: &Path) -> Result<(), String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let steps = parse(&text)?;
    let start = Instant::now();
    log!("script: {} steps from {}", steps.len(), path.display());
    std::thread::Builder::new()
        .name("script".into())
        .spawn(move || {
            for step in steps {
                if let Some(wait) = step.at.checked_sub(start.elapsed()) {
                    std::thread::sleep(wait);
                }
                match step.action {
                    Action::TextSize(height) => {
                        super::fonts::request(super::fonts::Font { height, face: None })
                    }
                    Action::Font(font) => {
                        log!(
                            "script: {} installed Japanese fonts",
                            super::fonts::installed_faces().len()
                        );
                        super::fonts::request(font);
                    }
                    Action::ExportText => {
                        if let Some(data) = super::data_dir() {
                            super::translation::export(&data);
                        }
                    }
                    Action::Arrow { x, y } => match super::tweaks::menu_pointer_origin() {
                        Some(origin) => super::window::menu_point_to(origin, (x, y)),
                        None => log!("script: arrow: no menu arrow up"),
                    },
                    Action::Point { x, y, tap } => {
                        use super::window as w;
                        w::post_mouse(w::WM_MOUSEMOVE, 0, x, y);
                        if tap {
                            std::thread::sleep(Duration::from_millis(50));
                            w::post_mouse(w::WM_LBUTTONDOWN, w::MK_LBUTTON, x, y);
                            std::thread::sleep(Duration::from_millis(100));
                            w::post_mouse(w::WM_LBUTTONUP, 0, x, y);
                        }
                    }
                    Action::KeyState(dik, down) => input::inject_key(dik, down),
                    Action::Key { dik, hold } => {
                        input::inject_key(dik, true);
                        std::thread::sleep(hold);
                        input::inject_key(dik, false);
                    }
                    Action::Shot(path) => match present::latest_frame() {
                        Some(frame) => {
                            if let Err(e) = write_png(&path, frame.width, frame.height, &frame.rgba)
                            {
                                log!("script: shot {}: {e}", path.display());
                            }
                        }
                        None => log!("script: shot {}: no frame yet", path.display()),
                    },
                    Action::Gui(path) => {
                        *GUI_SHOT.lock().unwrap_or_else(|e| e.into_inner()) = Some(path);
                        present::wake_window();
                    }
                    Action::Settings => {
                        OPEN_SETTINGS.store(true, std::sync::atomic::Ordering::Relaxed);
                        present::wake_window();
                    }
                    Action::Cheat(index) => super::bridge::cheats::request(index),
                    Action::Pause(paused) => present::set_paused(paused),
                    Action::Resize(w, h) => {
                        *RESIZE.lock().unwrap_or_else(|e| e.into_inner()) = Some((w, h));
                        present::wake_window();
                    }
                    Action::Mouse { dx, dy } => input::inject_mouse_motion(dx, dy),
                    Action::Pad(axes, buttons) => super::gamepad::controls::script(axes, buttons),
                    Action::Click { button, hold } => {
                        input::inject_mouse_button(button, true);
                        std::thread::sleep(hold);
                        input::inject_mouse_button(button, false);
                    }
                    Action::Quit => {
                        log!("script: quit");
                        super::profile::finish();
                        super::stubs::summary();
                        std::process::exit(0);
                    }
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Writes RGBA8 pixels as a PNG with uncompressed (stored) deflate blocks.
pub fn write_png(path: &Path, width: usize, height: usize, rgba: &[u8]) -> std::io::Result<()> {
    let row = width.saturating_mul(4);
    let mut raw = Vec::with_capacity(height.saturating_mul(row.saturating_add(1)));
    for line in rgba.chunks(row.max(1)).take(height) {
        raw.push(0); // filter: none
        raw.extend_from_slice(line);
    }
    let mut zlib = vec![0x78, 0x01];
    let mut blocks = raw.chunks(0xFFFF).peekable();
    while let Some(block) = blocks.next() {
        zlib.push(u8::from(blocks.peek().is_none()));
        let len = block.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw {
        a = a.wrapping_add(u32::from(byte)) % 65521;
        b = b.wrapping_add(a) % 65521;
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(height as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, data) in [(b"IHDR", &ihdr), (b"IDAT", &zlib), (b"IEND", &Vec::new())] {
        png.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = png.len();
        png.extend_from_slice(kind);
        png.extend_from_slice(data);
        let crc = crc32(&png[start..]);
        png.extend_from_slice(&crc.to_be_bytes());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, png)
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}
