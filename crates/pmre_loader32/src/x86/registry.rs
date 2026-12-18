//! Registry hooks: the game's key is virtual, everything else is real.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use pmre_vfs::registry::join;
use windows_sys::Win32::System::Registry as reg;

use super::log::log;
use super::{state, text};

const ERROR_SUCCESS: i32 = 0;
const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_MORE_DATA: i32 = 234;
const ERROR_NO_MORE_ITEMS: i32 = 259;

const HKEY_CURRENT_USER: u32 = 0x8000_0001;
const HKEY_LOCAL_MACHINE: u32 = 0x8000_0002;
const KEY_BASE: u32 = 0x7E00_0000;

static KEYS: Mutex<Option<HashMap<u32, String>>> = Mutex::new(None);
static NEXT_KEY: AtomicU32 = AtomicU32::new(KEY_BASE);

fn with_keys<R>(f: impl FnOnce(&mut HashMap<u32, String>) -> R) -> R {
    let mut guard = KEYS.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(HashMap::new))
}

fn virtual_path(key: u32) -> Option<String> {
    with_keys(|k| k.get(&key).cloned())
}

pub unsafe extern "system" fn reg_open_key_ex_a(
    key: u32,
    sub_key: *const u8,
    options: u32,
    sam: u32,
    result: *mut u32,
) -> i32 {
    // SAFETY: the game passes a C string or null.
    let sub = unsafe { text::cstr(sub_key) }
        .map(text::decode)
        .unwrap_or_default();
    let parent = match key {
        HKEY_CURRENT_USER | HKEY_LOCAL_MACHINE => Some(String::new()),
        k => virtual_path(k),
    };
    if let Some(parent) = parent {
        let full = join(&parent, &sub);
        if state::get().registry.has_key(&full) {
            let handle = NEXT_KEY.fetch_add(4, Ordering::Relaxed);
            with_keys(|k| k.insert(handle, full.clone()));
            if !result.is_null() {
                // SAFETY: the caller provides the out pointer.
                unsafe { *result = handle };
            }
            log!("RegOpenKeyExA({key:#x}, {sub}) -> virtual {handle:#x}");
            return ERROR_SUCCESS;
        }
        if (KEY_BASE..HKEY_CURRENT_USER).contains(&key) {
            log!("RegOpenKeyExA(virtual, {sub}): not found");
            return ERROR_FILE_NOT_FOUND;
        }
    }
    // SAFETY: arguments passed through unchanged.
    let status =
        unsafe { reg::RegOpenKeyExA(key as usize as _, sub_key, options, sam, result.cast()) };
    log!("RegOpenKeyExA({key:#x}, {sub}) -> real status {status}");
    status as i32
}

/// Writes a value the way the registry APIs do: size query, `ERROR_MORE_DATA`
/// when the buffer is short, copy otherwise.
///
/// # Safety
/// `data` must be null or valid for `*size` bytes; `kind`/`size` null or valid.
unsafe fn store(
    bytes: &[u8],
    kind_value: u32,
    kind: *mut u32,
    data: *mut u8,
    size: *mut u32,
) -> i32 {
    let len = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
    // SAFETY: guaranteed by the caller.
    unsafe {
        if !kind.is_null() {
            *kind = kind_value;
        }
        if size.is_null() {
            return if data.is_null() {
                ERROR_SUCCESS
            } else {
                ERROR_MORE_DATA
            };
        }
        let cap = *size;
        *size = len;
        if data.is_null() {
            return ERROR_SUCCESS;
        }
        if cap < len {
            return ERROR_MORE_DATA;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
    }
    ERROR_SUCCESS
}

pub unsafe extern "system" fn reg_query_value_ex_a(
    key: u32,
    name: *const u8,
    reserved: *mut u32,
    kind: *mut u32,
    data: *mut u8,
    size: *mut u32,
) -> i32 {
    let Some(path) = virtual_path(key) else {
        // SAFETY: arguments passed through unchanged.
        return unsafe { reg::RegQueryValueExA(key as usize as _, name, reserved, kind, data, size) }
            as i32;
    };
    // SAFETY: the game passes a C string or null.
    let value_name = unsafe { text::cstr(name) }
        .map(text::decode)
        .unwrap_or_default();
    match state::get().registry.get(&path, &value_name) {
        Some(value) => {
            log!("RegQueryValueExA({value_name}) -> {value:?}");
            // SAFETY: caller-provided buffers, forwarded.
            unsafe { store(&value.to_bytes(), value.kind(), kind, data, size) }
        }
        None => {
            log!("RegQueryValueExA({path}\\{value_name}): not found");
            ERROR_FILE_NOT_FOUND
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "system" fn reg_enum_value_a(
    key: u32,
    index: u32,
    name: *mut u8,
    name_len: *mut u32,
    reserved: *mut u32,
    kind: *mut u32,
    data: *mut u8,
    size: *mut u32,
) -> i32 {
    let Some(path) = virtual_path(key) else {
        // SAFETY: arguments passed through unchanged.
        return unsafe {
            reg::RegEnumValueA(
                key as usize as _,
                index,
                name,
                name_len,
                reserved,
                kind,
                data,
                size,
            )
        } as i32;
    };
    let registry = &state::get().registry;
    let Some((value_name, value)) =
        registry.value_at(&path, usize::try_from(index).unwrap_or(usize::MAX))
    else {
        return ERROR_NO_MORE_ITEMS;
    };
    let encoded = text::encode(value_name);
    if name_len.is_null() || name.is_null() {
        return ERROR_MORE_DATA;
    }
    // SAFETY: the caller provides `*name_len` bytes at `name`.
    unsafe {
        let cap = usize::try_from(*name_len).unwrap_or(0);
        if cap <= encoded.len() {
            return ERROR_MORE_DATA;
        }
        text::copy_out(name, cap, &encoded);
        *name_len = u32::try_from(encoded.len()).unwrap_or(0);
        store(&value.to_bytes(), value.kind(), kind, data, size)
    }
}

pub unsafe extern "system" fn reg_close_key(key: u32) -> i32 {
    if with_keys(|k| k.remove(&key)).is_some() {
        return ERROR_SUCCESS;
    }
    // SAFETY: argument passed through unchanged.
    unsafe { reg::RegCloseKey(key as usize as _) as i32 }
}
