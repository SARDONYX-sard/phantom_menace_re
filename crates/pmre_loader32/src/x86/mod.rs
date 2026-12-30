//! Loader implementation for 32-bit Windows.

// FFI with the game and the system DLLs needs unsafe; every block states
// its safety conditions.
#![allow(unsafe_code)]
// This module only builds for 32-bit x86: pointer <-> u32 casts are exact,
// and u64 -> u32 casts deliberately take the low half of a split value.
#![allow(clippy::cast_possible_truncation)]

// Prefer mimalloc on Windows. Profiling wraps whichever allocator was selected.
#[cfg(feature = "mimalloc")]
use mimalloc::MiMalloc as Allocator;
#[cfg(not(feature = "mimalloc"))]
use std::alloc::System as Allocator;

#[cfg(not(feature = "heap-profile"))]
#[global_allocator]
static HEAP: Allocator = Allocator;

mod app;
mod bridge;
mod com;
mod d3d;
mod ddraw;
mod dinput;
mod dsound;
mod files;
mod fonts;
mod gamepad;
mod gpu;
#[cfg(feature = "heap-profile")]
mod heap;
mod hle;
mod i18n;
mod input;
mod log;
mod modules;
mod present;
mod profile;
mod raster;
mod registry;
mod remote;
mod script;
mod settings;
mod state;
mod stubs;
mod surface;
mod text;
mod translation;
mod tweaks;
mod veh;
mod window;

use std::error::Error;
use std::fs::File;
use std::io::BufReader;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use pmre_image::IsoImage;
use pmre_ishield::ZArchive;
use pmre_vfs::registry::Registry;
use pmre_vfs::{CD_ROOT, DiscEntry, DiscFile, INSTALL_ROOT, Vfs};

use log::log;

const GAME_EXE: &str = "WMAIN.EXE";
/// Preferred base and SizeOfImage of the Japanese WMAIN.EXE.
const WMAIN_BASE: u32 = 0x0040_0000;
const WMAIN_SIZE: u32 = 0x004D_1000;

struct Args {
    /// Show a generated image instead of starting the game (renderer check).
    test_pattern: bool,
    /// Automation script (timed key presses, frame dumps).
    script: Option<PathBuf>,
    /// Keep the window hidden (for scripted runs in the background).
    hidden: bool,
    /// Use the software rasterizer instead of the GPU.
    software: bool,
    /// Start this image at once; without it the window waits for Play
    /// (scripted runs start the image chosen in the window).
    iso: Option<PathBuf>,
    /// Do not start the remembered image (after Stop).
    no_autostart: bool,
    /// Outer window rectangle `x,y,w,h`, kept across Reset and Stop.
    window: Option<[f32; 4]>,
    data: PathBuf,
    game_args: Vec<String>,
    /// Only make the font files of this height from `iso`, then exit.
    make_font: Option<u32>,
    /// The character list for `make_font`, if not the disc's.
    font_list: Option<PathBuf>,
    /// The font face for `make_font`, if not the installer's.
    font_face: Option<String>,
}

fn parse_args() -> Result<Args, Box<dyn Error>> {
    let mut iso = None;
    let mut data = None;
    let mut game_args = Vec::new();
    let mut test_pattern = false;
    let mut script = None;
    let mut hidden = false;
    let mut software = false;
    let mut window = None;
    let mut no_autostart = false;
    let mut make_font = None;
    let mut font_list = None;
    let mut font_face = None;
    let mut raw = std::env::args().skip(1);
    while let Some(arg) = raw.next() {
        match arg.as_str() {
            "--iso" => iso = Some(PathBuf::from(raw.next().ok_or("--iso needs a path")?)),
            "--test-pattern" => test_pattern = true,
            "--script" => script = Some(PathBuf::from(raw.next().ok_or("--script needs a path")?)),
            "--hidden" => hidden = true,
            "--software" => software = true,
            "--no-autostart" => no_autostart = true,
            "--window" => {
                let text = raw.next().ok_or("--window needs x,y,w,h")?;
                let parts: Vec<f32> = text.split(',').filter_map(|v| v.parse().ok()).collect();
                window = <[f32; 4]>::try_from(parts).ok();
            }
            "--make-font" => {
                make_font = Some(
                    raw.next()
                        .and_then(|v| v.parse().ok())
                        .ok_or("--make-font needs a height")?,
                );
            }
            "--font-list" => {
                font_list = Some(PathBuf::from(raw.next().ok_or("--font-list needs a path")?));
            }
            "--font-face" => font_face = Some(raw.next().ok_or("--font-face needs a name")?),
            "--data" => data = Some(PathBuf::from(raw.next().ok_or("--data needs a path")?)),
            "--" => {
                game_args.extend(raw.by_ref());
            }
            other => return Err(format!("unknown argument {other}").into()),
        }
    }
    let data = match data {
        Some(d) => d,
        None => std::env::current_exe()?
            .parent()
            .ok_or("executable has no directory")?
            .join("pmre_data"),
    };
    Ok(Args {
        test_pattern,
        script,
        hidden,
        software,
        iso,
        no_autostart,
        window,
        data,
        game_args,
        make_font,
        font_list,
        font_face,
    })
}

/// Logs whether DEP is off, as the game's exception handlers need.
fn log_dep_policy() {
    let mut flags = 0u32;
    let mut permanent = 0;
    // SAFETY: plain query with valid out pointers.
    let ok = unsafe {
        windows_sys::Win32::System::Threading::GetProcessDEPPolicy(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            &mut flags,
            &mut permanent,
        )
    };
    if ok == 0 {
        log!("DEP policy: unknown");
    } else {
        log!("DEP policy: flags {flags:#x} (0 = off), permanent {permanent}");
    }
}

pub fn run() -> Result<(), Box<dyn Error>> {
    #[cfg(feature = "remote-smoke")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--loopback-guest")) {
        return Ok(remote::smoke::guest()?);
    }
    // SAFETY: no pointers. Attach to the invoking terminal when present.
    unsafe {
        windows_sys::Win32::System::Console::AttachConsole(
            windows_sys::Win32::System::Console::ATTACH_PARENT_PROCESS,
        )
    };
    // Keep WMAIN.EXE's preferred range free until it is mapped, so later
    // large allocations (the expanded BIG.LAB, the renderer) cannot take it.
    let reservation = modules::reserve(WMAIN_BASE, WMAIN_SIZE);
    let args = parse_args()?;
    std::fs::create_dir_all(&args.data)?;
    let data = args.data.canonicalize()?;
    if let Some(height) = args.make_font {
        log::init(&data.join("logs").join(format!("fontmake{height}.log")))?;
        window::QUIET_DIALOGS.store(true, std::sync::atomic::Ordering::Relaxed);
        let iso = args.iso.as_deref().ok_or("--make-font needs --iso")?;
        if let Some(list) = &args.font_list {
            let bytes = std::fs::read(list).map_err(|e| format!("{}: {e}", list.display()))?;
            fonts::use_list(&data.join("cache"), &bytes)?;
        }
        let font = fonts::Font {
            height,
            face: args.font_face.clone(),
        };
        let result = start_game(iso, &[], &data, Some(font));
        if let Err(e) = &result {
            log!("making {height} px font: {e}");
        }
        std::process::exit(i32::from(result.is_err()));
    }
    log::init(&data.join("logs").join("loader32.log"))?;
    log!("pmre_loader32 {}", env!("CARGO_PKG_VERSION"));
    log!("reserved WMAIN.EXE range: {reservation}");
    if !reservation {
        modules::log_region(WMAIN_BASE, WMAIN_SIZE);
    }
    log!("data directory (saves, settings, logs): {}", data.display());
    log_dep_policy();
    let settings = settings::load(&data);
    gamepad::controls::configure(settings.controls);
    // Restore both switches before autostart can run the first game tick.
    bridge::cheats::GOD.store(settings.god_mode, std::sync::atomic::Ordering::Relaxed);
    bridge::cheats::set_switch(&bridge::cheats::JUMP, settings.infinite_jump);
    bridge::cheats::set_switch(&bridge::cheats::NOCLIP, settings.air_noclip);
    // An image on the command line starts at once; otherwise scripted runs
    // and the auto start setting start the remembered one.
    let autostart = if args.test_pattern || args.iso.is_some() {
        args.iso.clone()
    } else if args.script.is_some() || (settings.auto_start && !args.no_autostart) {
        settings.iso.clone().filter(|iso| iso.is_file())
    } else {
        None
    };
    // Scripted runs are tests: they stay silent.
    let scripted = args.script.is_some();
    dsound::set_master(settings.volume, settings.muted || scripted);
    bridge::camera::set_zoom(settings.zoom);
    bridge::set_draw_distance(settings.draw_distance);
    gpu::set_scale(settings.render_scale);
    tweaks::set_fps60(settings.fps60);
    if args.software {
        gpu::disable();
    }
    if let Some(script) = &args.script {
        script::start(script)?;
    }
    let hidden = args.hidden;
    window::QUIET_DIALOGS.store(hidden, std::sync::atomic::Ordering::Relaxed);
    veh::install();
    gamepad::start();
    profile::start();

    let _ = LAUNCH.set(Launch {
        data,
        game_args: args.game_args.clone(),
        software: args.software,
    });
    if args.test_pattern {
        launch_with(None);
    } else if let Some(iso) = autostart {
        launch(iso);
    }

    let mut viewport = eframe::egui::ViewportBuilder::default().with_inner_size([1024.0, 800.0]);
    let restore = !hidden && !scripted;
    if let Some([x, y, w, h]) = args.window.or_else(|| {
        settings
            .window
            .normal
            .filter(|_| restore)
            .map(|r| r.map(|v| v as f32))
    }) {
        viewport = viewport.with_position([x, y]).with_inner_size([w, h]);
    }
    viewport = viewport.with_maximized(restore && settings.window.maximized);
    if hidden {
        // Off screen, out of the taskbar and never activated, but still
        // drawing, so scripted runs can take window screenshots without
        // disturbing the desktop.
        viewport = viewport
            .with_position([-32000.0, -32000.0])
            .with_taskbar(false);
    }
    let options = eframe::NativeOptions {
        viewport: viewport
            .with_title("The Phantom Menace")
            .with_icon(std::sync::Arc::new(eframe::egui::IconData {
                rgba: include_bytes!(concat!(env!("OUT_DIR"), "/icon_64.rgba")).to_vec(),
                width: 64,
                height: 64,
            }))
            .with_active(!hidden),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native(
        "phantom_menace_re",
        options,
        Box::new(|cc| Ok(Box::new(app::LoaderApp::new(cc, settings, scripted)))),
    )
    .map_err(|e| format!("window: {e}"))?;
    log!("window closed");
    stubs::summary();
    // The game thread and its helper threads end with the process.
    std::process::exit(0)
}

/// What a game start and a relaunch need besides the disc image.
struct Launch {
    data: PathBuf,
    game_args: Vec<String>,
    software: bool,
}

static LAUNCH: std::sync::OnceLock<Launch> = std::sync::OnceLock::new();
static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Starts the game from `iso` on its own thread; once per process (the
/// game cannot be unloaded, so Reset and Stop relaunch the loader).
pub fn launch(iso: PathBuf) {
    launch_with(Some(iso));
}

/// Starts the game, or the test pattern when `iso` is `None`.
fn launch_with(iso: Option<PathBuf>) {
    let Some(config) = LAUNCH.get() else {
        return;
    };
    if STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    present::set_state(present::GameState::Preparing);
    let spawned = std::thread::Builder::new()
        .name("game".into())
        // The game ran on its process's main thread with a large stack.
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            present::mark_game_thread();
            let Some(iso) = iso else {
                publish_test_pattern();
                return;
            };
            log!("image: {}", iso.display());
            *CURRENT_ISO.lock().unwrap_or_else(|e| e.into_inner()) = Some(iso.clone());
            if let Err(e) = start_game(&iso, &config.game_args, &config.data, None) {
                log!("game failed to start: {e}");
                present::set_state(present::GameState::Failed(e.to_string()));
            }
        });
    if let Err(e) = spawned {
        present::set_state(present::GameState::Failed(e.to_string()));
    }
}

static CURRENT_ISO: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// The data directory (saves, settings, logs).
pub fn data_dir() -> Option<PathBuf> {
    LAUNCH.get().map(|l| l.data.clone())
}

/// The image the game was started from in this process.
pub fn current_iso() -> Option<PathBuf> {
    CURRENT_ISO
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

/// Whether the game was started in this process.
pub fn started() -> bool {
    STARTED.load(std::sync::atomic::Ordering::SeqCst)
}

/// Ends this process and starts the loader again in the same window
/// place: with `iso` it starts that image at once (Reset, another disc),
/// without it the new window waits for Play (Stop).
pub fn relaunch(iso: Option<&std::path::Path>, window: Option<[f32; 4]>) -> Result<(), String> {
    let config = LAUNCH.get().ok_or("loader not initialized")?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut command = std::process::Command::new(exe);
    command.arg("--data").arg(&config.data);
    if config.software {
        command.arg("--software");
    }
    match iso {
        Some(iso) => command.arg("--iso").arg(iso),
        None => command.arg("--no-autostart"),
    };
    if let Some([x, y, w, h]) = window {
        command.arg("--window").arg(format!("{x},{y},{w},{h}"));
    }
    if !config.game_args.is_empty() {
        command.arg("--").args(&config.game_args);
    }
    command.spawn().map_err(|e| e.to_string())?;
    log!("relaunched the loader");
    stubs::summary();
    std::process::exit(0)
}

/// Publishes a 640x480 gradient with a grid, to check the window's renderer.
fn publish_test_pattern() {
    const W: usize = 640;
    const H: usize = 480;
    let mut rgba = Vec::with_capacity(W.saturating_mul(H).saturating_mul(4));
    for y in 0..H {
        for x in 0..W {
            let grid = x % 64 == 0 || y % 64 == 0;
            let r = u8::try_from(x.saturating_mul(255) / W).unwrap_or(255);
            let g = u8::try_from(y.saturating_mul(255) / H).unwrap_or(255);
            let px = if grid {
                [255, 255, 255, 255]
            } else {
                [r, g, 128, 255]
            };
            rgba.extend_from_slice(&px);
        }
    }
    present::publish(present::Frame {
        width: W,
        height: H,
        rgba,
    });
    present::set_state(present::GameState::Running);
    log!("published test pattern");
}

/// Makes the font files of `height` in a separate loader process (Fontmake
/// pumps window messages, which must not reach the running game), waiting
/// for it to finish.
pub fn make_font_in_child(font: &fonts::Font) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let launch = LAUNCH.get().ok_or("not launched")?;
    let iso = current_iso().ok_or("no disc image")?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    log!("system font: making {font:?} in a helper process");
    let status = std::process::Command::new(exe)
        .arg("--make-font")
        .arg(font.height.to_string())
        .args(font.face.iter().flat_map(|face| {
            [
                std::ffi::OsStr::new("--font-face"),
                std::ffi::OsStr::new(face),
            ]
        }))
        .arg("--iso")
        .arg(&iso)
        .arg("--data")
        .arg(&launch.data)
        .args(
            fonts::list_file()
                .map(|list| [std::ffi::OsStr::new("--font-list"), list.as_os_str()])
                .into_iter()
                .flatten(),
        )
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|e| format!("helper process: {e}"))?;
    let cache = launch.data.join("cache");
    if status.success() && fonts::complete(&cache, font) {
        Ok(())
    } else {
        Err(format!("Fontmake could not make it ({status})"))
    }
}

/// Starts the game, or with `make_font` only makes those font files.
fn start_game(
    iso_path: &std::path::Path,
    game_args: &[String],
    data: &std::path::Path,
    make_font: Option<fonts::Font>,
) -> Result<(), Box<dyn Error>> {
    let file =
        File::open(iso_path).map_err(|e| format!("cannot open {}: {e}", iso_path.display()))?;
    let mut iso = IsoImage::open(BufReader::with_capacity(1 << 20, file.try_clone()?))?;
    let listing: Vec<DiscEntry> = iso
        .walk()?
        .into_iter()
        .map(|e| DiscEntry {
            path: e.path,
            is_dir: e.is_dir,
            file: DiscFile {
                extent: e.extent,
                size: e.size,
            },
        })
        .collect();
    log!("disc {}: {} entries", iso.volume_id(), listing.len());
    let mut vfs = Vfs::new(&listing);

    let started = Instant::now();
    if let Some(font) = make_font {
        let cache = data.join("cache");
        fonts::mount_for_making(&mut vfs, &cache, &font);
        state::init(state::State {
            vfs,
            registry: Registry::for_game(INSTALL_ROOT, CD_ROOT),
            iso: file,
            command_line: hle::c_string("fontmake"),
            exe_path: String::new(),
        });
        return fonts::ensure(&cache, &font).map_err(Into::into);
    }
    let big_z_entry = iso.find("GAMEDATA/GOBS/BIG.Z")?;
    let big_z = iso.read_file(&big_z_entry)?;
    let archive = ZArchive::parse(&big_z)?;
    for entry in &archive.files {
        let mut expanded = Vec::with_capacity(usize::try_from(entry.size)?);
        archive.extract(entry, &mut expanded)?;
        let name = entry
            .path
            .rsplit('\\')
            .next()
            .unwrap_or(&entry.path)
            .to_ascii_uppercase();
        log!(
            "expanded BIG.Z:{} ({} bytes) in memory",
            entry.path,
            expanded.len()
        );
        // The game opens `big.lab` in its install directory, while the
        // installer's target was `gamedata\gobs\`; serve it at both places.
        let shared: Arc<[u8]> = Arc::from(expanded);
        vfs.add_memory_file(&format!("{INSTALL_ROOT}\\{name}"), Arc::clone(&shared));
        vfs.add_memory_file(&format!("{INSTALL_ROOT}\\GOBS\\{name}"), shared);
    }
    drop(big_z);
    log!("BIG.Z expanded in {:.2}s", started.elapsed().as_secs_f64());

    // Edited game text replaces the disc's LOCALIZE.LAB.
    match iso
        .find(translation::DISC_PATH)
        .and_then(|entry| iso.read_file(&entry))
    {
        Ok(lab) => translation::apply(&mut vfs, data, lab),
        Err(e) => log!("translation: {}: {e}", translation::DISC_PATH),
    }
    // Characters the edited text adds to the font.
    let extra = translation::extra_characters();
    if !extra.is_empty() {
        let added = iso
            .find("INSTALL/FONTS.BIN")
            .and_then(|entry| iso.read_file(&entry))
            .map_err(|e| e.to_string())
            .and_then(|list| fonts::add_characters(&data.join("cache"), &list, &extra));
        match added {
            Ok(n) => log!("system font: {n} characters added for the edited text"),
            Err(e) => log!("system font: character list: {e}"),
        }
    }
    vfs.mount_host(&format!("{INSTALL_ROOT}\\SAVE"), data.join("save"));
    vfs.mount_host(&format!("{INSTALL_ROOT}\\OBI.INI"), data.join("obi.ini"));
    let cache = data.join("cache");
    fonts::mount(&mut vfs, &cache);
    // The game's scratch directory (decoded sounds and the like).
    let game_cache = cache.join("game");
    std::fs::create_dir_all(&game_cache)?;
    vfs.mount_host(&format!("{INSTALL_ROOT}\\CACHE"), game_cache);

    let exe_path = format!("{INSTALL_ROOT}\\{GAME_EXE}");
    let mut command_line = format!("\"{exe_path}\"");
    for arg in game_args {
        command_line.push(' ');
        command_line.push_str(arg);
    }
    state::init(state::State {
        vfs,
        registry: Registry::for_game(INSTALL_ROOT, CD_ROOT),
        iso: file,
        command_line: hle::c_string(&command_line),
        exe_path: exe_path.clone(),
    });
    log!("virtual install {INSTALL_ROOT}, virtual CD {CD_ROOT}, command line {command_line}");

    fonts::prepare(&cache, settings::start_font());

    modules::load(&exe_path)?;
    tweaks::loaded();
    let exe = modules::executable().ok_or("executable not registered")?;
    bridge::install(&exe)?;
    log!("starting {GAME_EXE} at {:#010x}", exe.entry);
    present::set_state(present::GameState::Running);
    // SAFETY: the entry point of the fully mapped and linked executable.
    // mainCRTStartup takes no arguments and ends with ExitProcess, which
    // the hook turns into the end of this thread.
    let code = unsafe {
        let entry: extern "system" fn() -> u32 = std::mem::transmute(exe.entry as usize);
        entry()
    };
    log!("entry point returned {code}");
    present::set_state(present::GameState::Exited(code));
    Ok(())
}
