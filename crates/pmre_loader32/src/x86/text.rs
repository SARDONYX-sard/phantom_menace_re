//! ANSI (code page `CP_ACP`) string helpers for the `...A` APIs.

use std::ffi::CStr;

use windows_sys::Win32::Globalization::{CP_ACP, MultiByteToWideChar, WideCharToMultiByte};

/// Borrows a NUL-terminated byte string.
///
/// # Safety
/// `ptr` must be null or point to a NUL-terminated string that stays valid
/// for `'a`.
pub unsafe fn cstr<'a>(ptr: *const u8) -> Option<&'a [u8]> {
    if ptr.is_null() {
        None
    } else {
        // SAFETY: guaranteed by the caller.
        Some(unsafe { CStr::from_ptr(ptr.cast()) }.to_bytes())
    }
}

/// Decodes ANSI bytes. ASCII is passed through without a system call.
pub fn decode(bytes: &[u8]) -> String {
    if bytes.is_ascii() {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let Ok(len) = i32::try_from(bytes.len()) else {
        return String::from_utf8_lossy(bytes).into_owned();
    };
    let mut wide = vec![0u16; bytes.len()];
    // SAFETY: both buffers are valid for the lengths passed.
    let n = unsafe { MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), len, wide.as_mut_ptr(), len) };
    wide.truncate(usize::try_from(n).unwrap_or(0));
    String::from_utf16_lossy(&wide)
}

/// Encodes a string as ANSI bytes (no terminator). Unmappable characters
/// become the system default character.
pub fn encode(s: &str) -> Vec<u8> {
    if s.is_ascii() {
        return s.as_bytes().to_vec();
    }
    let wide: Vec<u16> = s.encode_utf16().collect();
    let Ok(len) = i32::try_from(wide.len()) else {
        return Vec::new();
    };
    let cap = wide.len().saturating_mul(2);
    let mut out = vec![0u8; cap];
    // SAFETY: both buffers are valid for the lengths passed.
    let n = unsafe {
        WideCharToMultiByte(
            CP_ACP,
            0,
            wide.as_ptr(),
            len,
            out.as_mut_ptr(),
            i32::try_from(cap).unwrap_or(i32::MAX),
            std::ptr::null(),
            std::ptr::null_mut(),
        )
    };
    out.truncate(usize::try_from(n).unwrap_or(0));
    out
}

/// NUL-terminated UTF-16 for the `...W` APIs.
pub fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Copies `src` into a caller buffer of `cap` bytes with a terminator,
/// truncating if needed. Returns the number of bytes copied (without NUL).
///
/// # Safety
/// `dst` must be valid for writes of `cap` bytes, or `cap` must be 0.
pub unsafe fn copy_out(dst: *mut u8, cap: usize, src: &[u8]) -> usize {
    if cap == 0 || dst.is_null() {
        return 0;
    }
    let n = src.len().min(cap.saturating_sub(1));
    // SAFETY: n < cap, and the caller guarantees cap writable bytes.
    unsafe {
        std::ptr::copy_nonoverlapping(src.as_ptr(), dst, n);
        *dst.add(n) = 0;
    }
    n
}
