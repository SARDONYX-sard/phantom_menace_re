//! Loader implementation for 32-bit Windows.

// FFI with the game and the system DLLs needs unsafe; every block states
// its safety conditions.
#![allow(unsafe_code)]
// This module only builds for 32-bit x86: pointer <-> u32 casts are exact,
// and u64 -> u32 casts deliberately take the low half of a split value.
#![allow(clippy::cast_possible_truncation)]

mod app;
mod com;
mod d3d;
mod ddraw;
mod dinput;
mod dsound;
mod files;
mod gpu;
mod fonts;
mod gamepad;
mod hle;
mod input;
mod log;
mod modules;
mod present;
mod profile;
mod raster;
mod registry;
mod script;
mod settings;
mod state;
mod stubs;
mod surface;
mod text;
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
    iso: PathBuf,
    data: PathBuf,
    game_args: Vec<String>,
}

fn parse_args() -> Result<Args, Box<dyn Error>> {
    let mut iso = None;
    let mut data = None;
    let mut game_args = Vec::new();
    let mut test_pattern = false;
    let mut script = None;
    let mut hidden = false;
    let mut software = false;
    let mut raw = std::env::args().skip(1);
    while let Some(arg) = raw.next() {
        match arg.as_str() {
            "--iso" => iso = Some(PathBuf::from(raw.next().ok_or("--iso needs a path")?)),
            "--test-pattern" => test_pattern = true,
            "--script" => script = Some(PathBuf::from(raw.next().ok_or("--script needs a path")?)),
            "--hidden" => hidden = true,
            "--software" => software = true,
            "--data" => data = Some(PathBuf::from(raw.next().ok_or("--data needs a path")?)),
            "--" => {
                game_args.extend(raw.by_ref());
            }
            other => return Err(format!("unknown argument {other}").into()),
        }
    }
    let iso = iso.ok_or("usage: pmre_loader32 --iso <image> [--data <dir>] [-- <game args>]")?;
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
        data,
        game_args,
    })
}

pub fn run() -> Result<(), Box<dyn Error>> {
    // SAFETY: plain Win32 call; failing just means there is no terminal.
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
    log::init(&data.join("logs").join("loader32.log"))?;
    log!("pmre_loader32 {}", env!("CARGO_PKG_VERSION"));
    log!("reserved WMAIN.EXE range: {reservation}");
    if !reservation {
        modules::log_region(WMAIN_BASE, WMAIN_SIZE);
    }
    log!("image: {}", args.iso.display());
    log!("data directory (saves, settings, logs): {}", data.display());
    let settings = settings::load(&data);
    // Scripted runs are tests: they stay silent.
    let scripted = args.script.is_some();
    dsound::set_master(settings.volume, settings.muted || scripted);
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

    std::thread::Builder::new()
        .name("game".into())
        // The game ran on its process's main thread with a large stack.
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            present::mark_game_thread();
            if args.test_pattern {
                publish_test_pattern();
                return;
            }
            if let Err(e) = start_game(&args, &data) {
                log!("game failed to start: {e}");
                present::set_state(present::GameState::Failed(e.to_string()));
            }
        })?;

    let mut viewport = eframe::egui::ViewportBuilder::default();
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
            .with_inner_size([1024.0, 800.0])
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

fn start_game(args: &Args, data: &std::path::Path) -> Result<(), Box<dyn Error>> {
    let file =
        File::open(&args.iso).map_err(|e| format!("cannot open {}: {e}", args.iso.display()))?;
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
    for arg in &args.game_args {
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

    if let Err(e) = fonts::ensure(&cache) {
        log!("system font: {e}");
    }

    modules::load(&exe_path)?;
    tweaks::loaded();
    let exe = modules::executable().ok_or("executable not registered")?;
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
