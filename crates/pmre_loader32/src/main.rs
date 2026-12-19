//! Stage A loader: runs the original `WMAIN.EXE` straight from the disc image
//! in a 32-bit process.
//!
//! The executable and its bundled DLLs are mapped by hand. Every import goes
//! through a logging stub; imports that touch files, the registry or module
//! handles are served by Rust implementations backed by `pmre_vfs`, and the
//! rest go to the real system DLLs. The log shows which APIs the game uses
//! and where it fails on current Windows.
//!
//! usage: `cargo run32 -- --iso <image> [--data <dir>] [-- <game args>]`

// A GUI program: no console window of its own pops up (and takes focus)
// when it is started from a program without a console. Run from a
// terminal it attaches to that console for its log echo.
#![windows_subsystem = "windows"]

#[cfg(all(windows, target_arch = "x86"))]
mod x86;

#[cfg(all(windows, target_arch = "x86"))]
fn main() {
    if let Err(e) = x86::run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

#[cfg(not(all(windows, target_arch = "x86")))]
fn main() {
    eprintln!("pmre_loader32 must be built for i686-pc-windows-msvc: use `cargo run32`");
    std::process::exit(1);
}
