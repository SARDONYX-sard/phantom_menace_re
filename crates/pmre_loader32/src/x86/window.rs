//! The game's own top-level window stays hidden.
//!
//! The game creates a full-screen, topmost popup window and draws through
//! DirectDraw into it. Here the frames go to the launcher window instead,
//! so the game's window is created and sized as asked (the game queries
//! its client area) but never shown, never put on top and never given the
//! foreground.

use std::ffi::c_void;
use std::sync::Mutex;

use windows_sys::Win32::UI::WindowsAndMessaging as wm;

use super::log::log;
use super::text;

const WS_VISIBLE: u32 = 0x1000_0000;
const WS_EX_TOPMOST: u32 = 0x8;
const SWP_NOZORDER: u32 = 0x4;
const SWP_NOACTIVATE: u32 = 0x10;
const SWP_SHOWWINDOW: u32 = 0x40;

/// Top-level windows the game created.
static GAME_WINDOWS: Mutex<Vec<usize>> = Mutex::new(Vec::new());

fn is_game_window(hwnd: usize) -> bool {
    GAME_WINDOWS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&hwnd)
}

#[allow(clippy::too_many_arguments)] // the Win32 signature
pub unsafe extern "system" fn create_window_ex_a(
    ex_style: u32,
    class: *const u8,
    name: *const u8,
    style: u32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    parent: usize,
    menu: usize,
    instance: usize,
    param: *const c_void,
) -> usize {
    let top_level = parent == 0;
    let (style, ex_style) = if top_level {
        (style & !WS_VISIBLE, ex_style & !WS_EX_TOPMOST)
    } else {
        (style, ex_style)
    };
    // SAFETY: arguments passed through with the visibility bits cleared.
    let hwnd = unsafe {
        wm::CreateWindowExA(
            ex_style,
            class,
            name,
            style,
            x,
            y,
            width,
            height,
            parent as _,
            menu as _,
            instance as _,
            param,
        )
    } as usize;
    if top_level && hwnd != 0 {
        GAME_WINDOWS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(hwnd);
        // SAFETY: strings from the game, read for logging (class may be an atom).
        let show = |p: *const u8| {
            if (p as usize) < 0x1_0000 {
                None
            } else {
                unsafe { text::cstr(p) }.map(text::decode)
            }
        };
        log!(
            "CreateWindowExA(class {:?}, title {:?}, {width}x{height}) -> {hwnd:#x}, kept hidden",
            show(class),
            show(name)
        );
    }
    hwnd
}

pub unsafe extern "system" fn show_window(hwnd: usize, command: i32) -> i32 {
    if is_game_window(hwnd) {
        // SW_HIDE (0) is passed on; anything that would show it is not.
        if command != 0 {
            return 0;
        }
    }
    // SAFETY: arguments passed through unchanged.
    unsafe { wm::ShowWindow(hwnd as _, command) }
}

#[allow(clippy::too_many_arguments)] // the Win32 signature
pub unsafe extern "system" fn set_window_pos(
    hwnd: usize,
    after: usize,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    flags: u32,
) -> i32 {
    let flags = if is_game_window(hwnd) {
        (flags & !SWP_SHOWWINDOW) | SWP_NOZORDER | SWP_NOACTIVATE
    } else {
        flags
    };
    // SAFETY: arguments passed through with the show/z-order bits adjusted.
    unsafe { wm::SetWindowPos(hwnd as _, after as _, x, y, cx, cy, flags) }
}

pub unsafe extern "system" fn set_foreground_window(hwnd: usize) -> i32 {
    if is_game_window(hwnd) {
        return 1;
    }
    // SAFETY: argument passed through unchanged.
    unsafe { wm::SetForegroundWindow(hwnd as _) }
}
