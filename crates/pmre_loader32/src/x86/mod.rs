//! Loader implementation for 32-bit Windows.

// FFI with the game and the system DLLs needs unsafe; every block states
// its safety conditions.
#![allow(unsafe_code)]
// This module only builds for 32-bit x86: pointer <-> u32 casts are exact,
// and u64 -> u32 casts deliberately take the low half of a split value.
#![allow(clippy::cast_possible_truncation)]

mod ddraw;
mod files;
mod hle;
mod log;
mod modules;
mod registry;
mod state;
mod stubs;
mod text;
mod veh;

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
    iso: PathBuf,
    data: PathBuf,
    game_args: Vec<String>,
}

fn parse_args() -> Result<Args, Box<dyn Error>> {
    let mut iso = None;
    let mut data = None;
    let mut game_args = Vec::new();
    let mut raw = std::env::args().skip(1);
    while let Some(arg) = raw.next() {
        match arg.as_str() {
            "--iso" => iso = Some(PathBuf::from(raw.next().ok_or("--iso needs a path")?)),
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
        iso,
        data,
        game_args,
    })
}

pub fn run() -> Result<(), Box<dyn Error>> {
    // Keep WMAIN.EXE's preferred range free until it is mapped, so later
    // large allocations (the expanded BIG.LAB) cannot take it.
    let reservation = modules::reserve(WMAIN_BASE, WMAIN_SIZE);
    let args = parse_args()?;
    std::fs::create_dir_all(&args.data)?;
    let data = args.data.canonicalize()?;
    log::init(&data.join("logs").join("loader32.log"))?;
    log!("reserved WMAIN.EXE range: {}", reservation != 0);
    log!("pmre_loader32 {}", env!("CARGO_PKG_VERSION"));
    log!("image: {}", args.iso.display());
    log!("data directory (saves, settings, logs): {}", data.display());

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

    veh::install();
    modules::release_reservation(reservation);
    modules::load(&exe_path)?;
    let exe = modules::executable().ok_or("executable not registered")?;
    log!("starting {GAME_EXE} at {:#010x}", exe.entry);
    // SAFETY: the entry point of the fully mapped and linked executable.
    // mainCRTStartup takes no arguments and ends with ExitProcess.
    unsafe {
        let entry: extern "system" fn() -> u32 = std::mem::transmute(exe.entry as usize);
        let code = entry();
        log!("entry point returned {code}");
    }
    stubs::summary();
    Ok(())
}
