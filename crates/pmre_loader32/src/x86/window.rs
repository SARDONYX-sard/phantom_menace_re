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

/// Modeless dialogs (Fontmake.dll's progress box) are created from a copy
/// of their template without `WS_VISIBLE` and kept hidden like the game's
/// own windows, so nothing pops up over the user's desktop.
pub unsafe extern "system" fn create_dialog_param_a(
    instance: usize,
    template: *const u8,
    parent: usize,
    proc_: usize,
    param: isize,
) -> usize {
    use windows_sys::Win32::System::LibraryLoader as ll;
    // SAFETY: the resource is looked up in the module the caller names;
    // the template is copied before it is changed.
    let hwnd = unsafe {
        let res = ll::FindResourceA(instance as _, template, 5 as _ /* RT_DIALOG */);
        let data = if res.is_null() {
            std::ptr::null()
        } else {
            ll::LockResource(ll::LoadResource(instance as _, res)).cast::<u8>()
        };
        let size = if res.is_null() {
            0
        } else {
            ll::SizeofResource(instance as _, res) as usize
        };
        if data.is_null() || size < 16 {
            log!("CreateDialogParamA: template not found, dialog not created");
            return 0;
        }
        let mut copy = std::slice::from_raw_parts(data, size).to_vec();
        // DLGTEMPLATEEX starts with dlgVer 1, signature 0xFFFF; its style
        // is at offset 12. A plain DLGTEMPLATE has the style first.
        let style_at = if copy[0..4] == [1, 0, 0xFF, 0xFF] {
            12..16
        } else {
            0..4
        };
        let mut style = [0u8; 4];
        style.copy_from_slice(&copy[style_at.clone()]);
        let style = u32::from_le_bytes(style) & !WS_VISIBLE;
        copy[style_at].copy_from_slice(&style.to_le_bytes());
        // SAFETY: the DLGPROC pointer comes from the caller unchanged.
        let proc_: wm::DLGPROC = std::mem::transmute(proc_);
        wm::CreateDialogIndirectParamA(
            instance as _,
            copy.as_ptr().cast(),
            parent as _,
            proc_,
            param,
        ) as usize
    };
    if hwnd != 0 {
        GAME_WINDOWS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(hwnd);
        log!("CreateDialogParamA -> {hwnd:#x}, kept hidden");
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

const GWL_STYLE: i32 = -16;
const GWL_EXSTYLE: i32 = -20;

/// Restyling a game window must not make it visible or topmost (the game
/// sets `WS_VISIBLE | WS_POPUP` after creating its window).
pub unsafe extern "system" fn set_window_long_a(hwnd: usize, index: i32, value: i32) -> i32 {
    let value = if is_game_window(hwnd) {
        match index {
            GWL_STYLE => (value as u32 & !WS_VISIBLE) as i32,
            GWL_EXSTYLE => (value as u32 & !WS_EX_TOPMOST) as i32,
            _ => value,
        }
    } else {
        value
    };
    // SAFETY: arguments passed through with the visibility bits cleared.
    unsafe { wm::SetWindowLongA(hwnd as _, index, value) }
}

/// The hidden game window never takes the mouse, focus or activation.
pub unsafe extern "system" fn set_capture(hwnd: usize) -> usize {
    if is_game_window(hwnd) {
        return 0;
    }
    // SAFETY: argument passed through unchanged.
    unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd as _) as usize }
}

/// The game hides the cursor (it draws its own); the window owns the
/// cursor shape instead.
pub unsafe extern "system" fn set_cursor(_cursor: usize) -> usize {
    0
}

pub unsafe extern "system" fn set_focus(hwnd: usize) -> usize {
    if is_game_window(hwnd) {
        return 0;
    }
    // SAFETY: argument passed through unchanged.
    unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(hwnd as _) as usize }
}

pub unsafe extern "system" fn set_active_window(hwnd: usize) -> usize {
    if is_game_window(hwnd) {
        return 0;
    }
    // SAFETY: argument passed through unchanged.
    unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::SetActiveWindow(hwnd as _) as usize }
}

pub unsafe extern "system" fn bring_window_to_top(hwnd: usize) -> i32 {
    if is_game_window(hwnd) {
        return 1;
    }
    // SAFETY: argument passed through unchanged.
    unsafe { wm::BringWindowToTop(hwnd as _) }
}

/// Sends a key press or release to the game's windows as window messages
/// (`WM_KEYDOWN`/`WM_KEYUP`); the game reads some keys, such as Enter in
/// its menus, from its window instead of DirectInput.
pub fn post_key(dik: u8, down: bool) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MAPVK_VSC_TO_VK_EX, MapVirtualKeyA};
    let extended = dik & 0x80 != 0;
    let scan = u32::from(dik & 0x7F);
    let code = if extended { 0xE000 | scan } else { scan };
    // SAFETY: plain Win32 call.
    let vk = unsafe { MapVirtualKeyA(code, MAPVK_VSC_TO_VK_EX) };
    if vk == 0 {
        return;
    }
    let mut lparam = 1 | (scan << 16);
    if extended {
        lparam |= 1 << 24;
    }
    if !down {
        lparam |= 0xC000_0000;
    }
    let message = if down { wm::WM_KEYDOWN } else { wm::WM_KEYUP };
    let windows = GAME_WINDOWS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    for hwnd in windows {
        // SAFETY: posting to a window of this process.
        unsafe { wm::PostMessageA(hwnd as _, message, vk as usize, lparam as isize) };
    }
}

/// Set for background (`--hidden`) runs: message boxes are logged and
/// answered with OK instead of being shown.
pub static QUIET_DIALOGS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub unsafe extern "system" fn message_box_a(
    hwnd: usize,
    text: *const u8,
    caption: *const u8,
    kind: u32,
) -> i32 {
    // SAFETY: C strings from the game (null allowed).
    let read = |p: *const u8| {
        unsafe { text::cstr(p) }
            .map(text::decode)
            .unwrap_or_default()
    };
    log!(
        "MessageBoxA({:?}, {:?}, {kind:#x})",
        read(caption),
        read(text)
    );
    if QUIET_DIALOGS.load(std::sync::atomic::Ordering::Relaxed) {
        return 1; // IDOK
    }
    // SAFETY: arguments passed through unchanged.
    unsafe { wm::MessageBoxA(hwnd as _, text, caption, kind) }
}

pub const WM_MOUSEMOVE: u32 = 0x200;
pub const WM_LBUTTONDOWN: u32 = 0x201;
pub const WM_LBUTTONUP: u32 = 0x202;
pub const MK_LBUTTON: usize = 0x1;

/// Posts a mouse message at client position (x, y) to the game's window:
/// its menus follow the window's mouse messages, which a hidden window
/// never gets from Windows.
pub fn post_mouse(message: u32, buttons: usize, x: i32, y: i32) {
    let Some(&hwnd) = GAME_WINDOWS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .first()
    else {
        return;
    };
    let lparam = ((y & 0xFFFF) << 16) | (x & 0xFFFF);
    // SAFETY: posting to a window of this process.
    unsafe { wm::PostMessageA(hwnd as _, message, buttons, lparam as isize) };
}

/// Puts the menus' own arrow at game pixel `target`; `origin` is the menu
/// area's corner. The game adds each `WM_MOUSEMOVE`'s distance from
/// (320, 240) to the arrow and clamps it to the menu area: a far move first
/// parks the arrow at the corner, so the second lands exactly.
pub fn menu_point_to(origin: (i32, i32), target: (i32, i32)) {
    use super::tweaks::MENU_CURSOR_HOME as HOME;
    post_mouse(
        WM_MOUSEMOVE,
        0,
        HOME.0.saturating_sub(20_000),
        HOME.1.saturating_sub(20_000),
    );
    post_mouse(
        WM_MOUSEMOVE,
        0,
        HOME.0.saturating_add(target.0.saturating_sub(origin.0)),
        HOME.1.saturating_add(target.1.saturating_sub(origin.1)),
    );
}
