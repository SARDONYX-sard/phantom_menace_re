//! Stage A loader: runs the original `WMAIN.EXE` straight from the disc image
//! in a 32-bit process.
//!
//! The executable and its bundled DLLs are mapped by hand. Every import goes
//! through a logging stub; imports that touch files, the registry or module
//! handles are served by Rust implementations backed by `pmre_vfs`, and the
//! rest go to the real system DLLs. The log shows which APIs the game uses
//! and where it fails on current Windows.
//!
//! usage: `phantom_menace_re [--iso <image>] [--data <dir>] [--script <file>]
//! [--hidden] [--software] [-- <game args>]`
//!
//! Without `--iso` the window waits for a disc image chosen with Open ISO
//! (remembered in `settings.ini`) and Play; scripted runs start the
//! remembered image. The window also pauses, resets and stops the game.

// A GUI program: no console window of its own pops up (and takes focus)
// when it is started from a program without a console. Run from a
// terminal it attaches to that console for its log echo.
#![windows_subsystem = "windows"]

// Profiling wraps the same allocator on the compatibility host.
#[cfg(not(all(windows, target_arch = "x86", feature = "heap-profile")))]
#[global_allocator]
static HEAP: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(any(test, all(windows, any(target_arch = "x86", target_arch = "x86_64"))))]
mod engine;

#[cfg(all(windows, target_arch = "x86"))]
mod x86;

#[cfg(all(windows, target_arch = "x86"))]
fn main() {
    if let Err(e) = x86::run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn main() -> std::io::Result<()> {
    engine::run()
}

#[cfg(not(all(windows, any(target_arch = "x86", target_arch = "x86_64"))))]
fn main() {
    eprintln!(
        "phantom_menace_re must be built for i686-pc-windows-msvc \
         (the default target in .cargo/config.toml)"
    );
    std::process::exit(1);
}
