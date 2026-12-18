//! DirectDraw entry points.
//!
//! The real DirectDraw is never loaded: it would switch the desktop to the
//! game's full-screen mode. Rendering will be done by a Rust implementation
//! of DirectDraw/Direct3D 6 that draws into the launcher's eframe window.
//! Until that exists, both entry points report that no DirectDraw device is
//! available.

use std::ffi::c_void;

use super::log::log;

const DD_OK: i32 = 0;
/// `DDERR_NODIRECTDRAWHW`.
const DDERR_NODIRECTDRAWHW: i32 = 0x8876_0247_u32 as i32;

/// Replacement for `DirectDrawEnumerateA`: enumerates no devices.
pub unsafe extern "system" fn direct_draw_enumerate_a(
    _callback: *const c_void,
    _context: *mut c_void,
) -> i32 {
    log!("DirectDrawEnumerateA: no devices (DirectDraw HLE not implemented yet)");
    DD_OK
}

/// Replacement for `DirectDrawCreate`: fails without touching the display.
pub unsafe extern "system" fn direct_draw_create(
    _guid: *const c_void,
    out: *mut *mut c_void,
    _outer: *mut c_void,
) -> i32 {
    log!("DirectDrawCreate: refused (real DirectDraw would change the display mode)");
    if !out.is_null() {
        // SAFETY: the caller provides the out pointer.
        unsafe { *out = std::ptr::null_mut() };
    }
    DDERR_NODIRECTDRAWHW
}
