//! File API hooks backed by the virtual file system.
//!
//! Virtual files get handles from a private range; every hook that receives
//! a handle checks that range first and passes real handles to the system.

use std::collections::HashMap;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use pmre_vfs::{FileData, Node, Resolved, wildcard_match};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, ERROR_FILE_NOT_FOUND,
    ERROR_INVALID_HANDLE, ERROR_NEGATIVE_SEEK, ERROR_NO_MORE_FILES, ERROR_PATH_NOT_FOUND,
    SetLastError,
};
use windows_sys::Win32::Storage::FileSystem as fs;
use windows_sys::Win32::System::WindowsProgramming as wp;

use super::log::log;
use super::state;
use super::text;

const INVALID: u32 = u32::MAX;
const HANDLE_BASE: u32 = 0x7F00_0000;
const HANDLE_END: u32 = 0x7FFF_0000;

const GENERIC_WRITE: u32 = 0x4000_0000;
const CREATE_NEW: u32 = 1;
const CREATE_ALWAYS: u32 = 2;
const OPEN_ALWAYS: u32 = 4;
const TRUNCATE_EXISTING: u32 = 5;
const FILE_BEGIN: u32 = 0;
const FILE_CURRENT: u32 = 1;
const FILE_END: u32 = 2;
const FILE_TYPE_DISK: u32 = 1;
const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
const FILE_ATTRIBUTE_READONLY: u32 = 0x01;
const FILE_ATTRIBUTE_ARCHIVE: u32 = 0x20;

struct FindItem {
    name: String,
    size: u64,
    attributes: u32,
}

enum VHandle {
    File {
        data: FileData,
        pos: u64,
        path: String,
    },
    Find {
        items: Vec<FindItem>,
        next: usize,
    },
}

static HANDLES: Mutex<Option<HashMap<u32, VHandle>>> = Mutex::new(None);
static NEXT_HANDLE: AtomicU32 = AtomicU32::new(HANDLE_BASE);

fn with_handles<R>(f: impl FnOnce(&mut HashMap<u32, VHandle>) -> R) -> R {
    let mut guard = HANDLES.lock().unwrap_or_else(|e| e.into_inner());
    f(guard.get_or_insert_with(HashMap::new))
}

fn insert(handle: VHandle) -> u32 {
    let id = NEXT_HANDLE.fetch_add(4, Ordering::Relaxed);
    with_handles(|h| h.insert(id, handle));
    id
}

fn is_virtual(handle: u32) -> bool {
    (HANDLE_BASE..HANDLE_END).contains(&handle) && with_handles(|h| h.contains_key(&handle))
}

fn fail<T>(error: u32, value: T) -> T {
    // SAFETY: SetLastError has no preconditions.
    unsafe { SetLastError(error) };
    value
}

/// Reads an ANSI path argument.
///
/// # Safety
/// `ptr` must be null or a valid C string.
unsafe fn path_arg(ptr: *const u8) -> Option<String> {
    // SAFETY: forwarded from the caller.
    unsafe { text::cstr(ptr) }.map(text::decode)
}

fn wide_path(path: &Path) -> Vec<u16> {
    text::wide(path.as_os_str())
}

// --- CreateFileA / OpenFile -------------------------------------------------

pub unsafe extern "system" fn create_file_a(
    name: *const u8,
    access: u32,
    share: u32,
    security: *const c_void,
    disposition: u32,
    flags: u32,
    template: u32,
) -> u32 {
    // SAFETY: the game passes a C string.
    let Some(path) = (unsafe { path_arg(name) }) else {
        return fail(ERROR_PATH_NOT_FOUND, INVALID);
    };
    let writes = access & GENERIC_WRITE != 0
        || matches!(disposition, CREATE_NEW | CREATE_ALWAYS | TRUNCATE_EXISTING);
    let vfs = &state::get().vfs;
    match vfs.resolve(&path) {
        Resolved::Outside(_) => {
            // SAFETY: arguments passed through unchanged.
            unsafe {
                fs::CreateFileA(
                    name,
                    access,
                    share,
                    security.cast(),
                    disposition,
                    flags,
                    template as usize as _,
                ) as usize as u32
            }
        }
        Resolved::Host(host) => {
            if writes && let Some(dir) = host.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            let wide = wide_path(&host);
            // SAFETY: valid wide path; other arguments passed through.
            let handle = unsafe {
                fs::CreateFileW(
                    wide.as_ptr(),
                    access,
                    share,
                    security.cast(),
                    disposition,
                    flags,
                    template as usize as _,
                ) as usize as u32
            };
            log!(
                "CreateFileA({path}) -> host {} = {handle:#x}",
                host.display()
            );
            handle
        }
        Resolved::Virtual(entry) => match &entry.node {
            Node::Dir => fail(ERROR_ACCESS_DENIED, INVALID),
            Node::File(_) if disposition == CREATE_NEW => fail(ERROR_FILE_EXISTS, INVALID),
            Node::File(_) if writes => {
                log!("CreateFileA({path}): write access to read-only virtual file denied");
                fail(ERROR_ACCESS_DENIED, INVALID)
            }
            Node::File(data) => {
                let handle = insert(VHandle::File {
                    data: data.clone(),
                    pos: 0,
                    path: entry.path.clone(),
                });
                log!(
                    "CreateFileA({path}) -> virtual {} = {handle:#x}",
                    entry.path
                );
                handle
            }
        },
        Resolved::Missing {
            path: full,
            parent_exists,
        } => {
            let creates = matches!(disposition, CREATE_NEW | CREATE_ALWAYS | OPEN_ALWAYS);
            if creates && parent_exists {
                log!("CreateFileA({full}): not part of the game, writes discarded");
                discard_handle(access, share, disposition, flags)
            } else {
                log!("CreateFileA({full}): not found");
                fail(
                    if parent_exists {
                        ERROR_FILE_NOT_FOUND
                    } else {
                        ERROR_PATH_NOT_FOUND
                    },
                    INVALID,
                )
            }
        }
    }
}

fn discard_handle(access: u32, share: u32, disposition: u32, flags: u32) -> u32 {
    let nul = b"NUL\0";
    let disposition = if disposition == CREATE_NEW {
        OPEN_ALWAYS
    } else {
        disposition
    };
    // SAFETY: constant device path.
    unsafe {
        fs::CreateFileA(
            nul.as_ptr(),
            access,
            share,
            std::ptr::null(),
            disposition,
            flags,
            std::ptr::null_mut(),
        ) as usize as u32
    }
}

const OF_EXIST: u32 = 0x4000;
const OF_CREATE: u32 = 0x1000;

#[repr(C)]
pub struct OfStruct {
    c_bytes: u8,
    f_fixed_disk: u8,
    n_err_code: u16,
    reserved1: u16,
    reserved2: u16,
    path_name: [u8; 128],
}

pub unsafe extern "system" fn open_file(name: *const u8, of: *mut OfStruct, style: u32) -> i32 {
    // SAFETY: the game passes a C string.
    let Some(path) = (unsafe { path_arg(name) }) else {
        return -1;
    };
    let vfs = &state::get().vfs;
    let resolved = vfs.resolve(&path);
    if let Resolved::Virtual(entry) = &resolved
        && let Node::File(data) = &entry.node
        && style & OF_CREATE == 0
    {
        if !of.is_null() {
            // SAFETY: the caller provides an OFSTRUCT.
            unsafe {
                (*of).c_bytes = 136;
                (*of).f_fixed_disk = 1;
                (*of).n_err_code = 0;
                text::copy_out(
                    (*of).path_name.as_mut_ptr(),
                    128,
                    &text::encode(&entry.path),
                );
            }
        }
        log!("OpenFile({path}, {style:#x}) -> virtual {}", entry.path);
        if style & OF_EXIST != 0 {
            return 1;
        }
        let handle = insert(VHandle::File {
            data: data.clone(),
            pos: 0,
            path: entry.path.clone(),
        });
        return i32::try_from(handle).unwrap_or(-1);
    }
    match resolved {
        Resolved::Outside(_) => {
            // SAFETY: arguments passed through unchanged.
            unsafe { fs::OpenFile(name, of.cast(), style) }
        }
        other => {
            log!("OpenFile({path}, {style:#x}): unsupported target {other:?}");
            if !of.is_null() {
                // SAFETY: the caller provides an OFSTRUCT.
                unsafe { (*of).n_err_code = u16::try_from(ERROR_FILE_NOT_FOUND).unwrap_or(2) };
            }
            fail(ERROR_FILE_NOT_FOUND, -1)
        }
    }
}

// --- Handle operations ------------------------------------------------------

pub unsafe extern "system" fn read_file(
    handle: u32,
    buffer: *mut u8,
    to_read: u32,
    read: *mut u32,
    overlapped: *mut c_void,
) -> i32 {
    if !is_virtual(handle) {
        // SAFETY: arguments passed through unchanged.
        return unsafe {
            fs::ReadFile(
                handle as usize as _,
                buffer,
                to_read,
                read,
                overlapped.cast(),
            )
        };
    }
    let result = with_handles(|handles| {
        let Some(VHandle::File { data, pos, path }) = handles.get_mut(&handle) else {
            return Err(ERROR_INVALID_HANDLE);
        };
        let len = usize::try_from(to_read).unwrap_or(0);
        let buf = if len == 0 || buffer.is_null() {
            &mut [][..]
        } else {
            // SAFETY: the caller provides `to_read` writable bytes.
            unsafe { std::slice::from_raw_parts_mut(buffer, len) }
        };
        let n = state::read_at(data, *pos, buf).map_err(|e| {
            log!("ReadFile({path}): disc read failed: {e}");
            windows_sys::Win32::Foundation::ERROR_READ_FAULT
        })?;
        *pos = pos.saturating_add(n as u64);
        Ok(u32::try_from(n).unwrap_or(0))
    });
    match result {
        Ok(n) => {
            if !read.is_null() {
                // SAFETY: the caller provides the out pointer.
                unsafe { *read = n };
            }
            1
        }
        Err(code) => fail(code, 0),
    }
}

pub unsafe extern "system" fn write_file(
    handle: u32,
    buffer: *const u8,
    to_write: u32,
    written: *mut u32,
    overlapped: *mut c_void,
) -> i32 {
    if is_virtual(handle) {
        return fail(ERROR_ACCESS_DENIED, 0);
    }
    // SAFETY: arguments passed through unchanged.
    unsafe {
        fs::WriteFile(
            handle as usize as _,
            buffer,
            to_write,
            written,
            overlapped.cast(),
        )
    }
}

pub unsafe extern "system" fn set_file_pointer(
    handle: u32,
    distance: i32,
    high: *mut i32,
    method: u32,
) -> u32 {
    if !is_virtual(handle) {
        // SAFETY: arguments passed through unchanged.
        return unsafe { fs::SetFilePointer(handle as usize as _, distance, high, method) };
    }
    let offset = if high.is_null() {
        i64::from(distance)
    } else {
        // SAFETY: the caller provides the in/out pointer.
        (i64::from(unsafe { *high }) << 32) | i64::from(distance as u32)
    };
    let result = with_handles(|handles| {
        let Some(VHandle::File { data, pos, .. }) = handles.get_mut(&handle) else {
            return Err(ERROR_INVALID_HANDLE);
        };
        let origin = match method {
            FILE_BEGIN => 0i64,
            FILE_CURRENT => i64::try_from(*pos).unwrap_or(i64::MAX),
            FILE_END => i64::try_from(data.len()).unwrap_or(i64::MAX),
            _ => return Err(windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER),
        };
        let target = origin.checked_add(offset).ok_or(ERROR_NEGATIVE_SEEK)?;
        *pos = u64::try_from(target).map_err(|_| ERROR_NEGATIVE_SEEK)?;
        Ok(*pos)
    });
    match result {
        Ok(new_pos) => {
            if !high.is_null() {
                // SAFETY: as above.
                unsafe { *high = (new_pos >> 32) as i32 };
            }
            // SAFETY: SetLastError has no preconditions (callers check it
            // when the low part equals INVALID_SET_FILE_POINTER).
            unsafe { SetLastError(0) };
            new_pos as u32
        }
        Err(code) => fail(code, INVALID),
    }
}

pub unsafe extern "system" fn get_file_size(handle: u32, high: *mut u32) -> u32 {
    if !is_virtual(handle) {
        // SAFETY: arguments passed through unchanged.
        return unsafe { fs::GetFileSize(handle as usize as _, high) };
    }
    let size = with_handles(|handles| match handles.get(&handle) {
        Some(VHandle::File { data, .. }) => data.len(),
        _ => 0,
    });
    if !high.is_null() {
        // SAFETY: the caller provides the out pointer.
        unsafe { *high = (size >> 32) as u32 };
    }
    size as u32
}

pub unsafe extern "system" fn get_file_type(handle: u32) -> u32 {
    if is_virtual(handle) {
        return FILE_TYPE_DISK;
    }
    // SAFETY: argument passed through unchanged.
    unsafe { fs::GetFileType(handle as usize as _) }
}

pub unsafe extern "system" fn flush_file_buffers(handle: u32) -> i32 {
    if is_virtual(handle) {
        return 1;
    }
    // SAFETY: argument passed through unchanged.
    unsafe { fs::FlushFileBuffers(handle as usize as _) }
}

pub unsafe extern "system" fn set_end_of_file(handle: u32) -> i32 {
    if is_virtual(handle) {
        return fail(ERROR_ACCESS_DENIED, 0);
    }
    // SAFETY: argument passed through unchanged.
    unsafe { fs::SetEndOfFile(handle as usize as _) }
}

pub unsafe extern "system" fn close_handle(handle: u32) -> i32 {
    if is_virtual(handle) {
        with_handles(|h| h.remove(&handle));
        return 1;
    }
    // SAFETY: argument passed through unchanged.
    unsafe { windows_sys::Win32::Foundation::CloseHandle(handle as usize as _) }
}

// --- Directory search -------------------------------------------------------

#[repr(C)]
pub struct FindDataA {
    attributes: u32,
    creation: [u32; 2],
    last_access: [u32; 2],
    last_write: [u32; 2],
    size_high: u32,
    size_low: u32,
    reserved0: u32,
    reserved1: u32,
    file_name: [u8; 260],
    alternate: [u8; 14],
}

fn fill(out: *mut FindDataA, item: &FindItem) {
    if out.is_null() {
        return;
    }
    // SAFETY: the caller provides a WIN32_FIND_DATAA; all-zero is valid.
    unsafe {
        std::ptr::write_bytes(out, 0, 1);
        (*out).attributes = item.attributes;
        (*out).size_high = (item.size >> 32) as u32;
        (*out).size_low = item.size as u32;
        text::copy_out(
            (*out).file_name.as_mut_ptr(),
            260,
            &text::encode(&item.name),
        );
    }
}

fn collect(dir: &str, mask: &str) -> Option<Vec<FindItem>> {
    let vfs = &state::get().vfs;
    let mut items: Vec<FindItem> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push = |name: String, size: u64, attributes: u32, items: &mut Vec<FindItem>| {
        if wildcard_match(mask, &name) && seen.insert(name.to_ascii_uppercase()) {
            items.push(FindItem {
                name,
                size,
                attributes,
            });
        }
    };
    match vfs.resolve(dir) {
        Resolved::Host(host) => list_host(&host, &mut |n, s, a| push(n, s, a, &mut items)),
        Resolved::Virtual(entry) if matches!(entry.node, Node::Dir) => {
            for (name, host) in vfs.mounts_in(&entry.path) {
                let is_dir = !name.contains('.');
                if is_dir {
                    let _ = std::fs::create_dir_all(host);
                }
                let size = std::fs::metadata(host).map(|m| m.len()).unwrap_or(0);
                if is_dir || host.exists() {
                    let attributes = if is_dir {
                        FILE_ATTRIBUTE_DIRECTORY
                    } else {
                        FILE_ATTRIBUTE_ARCHIVE
                    };
                    push(name.to_owned(), size, attributes, &mut items);
                }
            }
            for child in vfs.list_dir(&entry.path) {
                let (size, attributes) = match &child.node {
                    Node::Dir => (0, FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_READONLY),
                    Node::File(data) => (data.len(), FILE_ATTRIBUTE_READONLY),
                };
                push(child.name().to_owned(), size, attributes, &mut items);
            }
        }
        _ => return None,
    }
    Some(items)
}

fn list_host(dir: &PathBuf, push: &mut dyn FnMut(String, u64, u32)) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let attributes = if meta.is_dir() {
            FILE_ATTRIBUTE_DIRECTORY
        } else {
            FILE_ATTRIBUTE_ARCHIVE
        };
        push(
            entry.file_name().to_string_lossy().into_owned(),
            meta.len(),
            attributes,
        );
    }
}

pub unsafe extern "system" fn find_first_file_a(pattern: *const u8, out: *mut FindDataA) -> u32 {
    // SAFETY: the game passes a C string.
    let Some(path) = (unsafe { path_arg(pattern) }) else {
        return fail(ERROR_PATH_NOT_FOUND, INVALID);
    };
    let normalized = pmre_vfs::normalize(pmre_vfs::INSTALL_ROOT, &path);
    let Some(normalized) = normalized.filter(|p| pmre_vfs::is_virtual(p)) else {
        // SAFETY: arguments passed through unchanged.
        return unsafe { fs::FindFirstFileA(pattern, out.cast()) as usize as u32 };
    };
    let (dir, mask) = normalized.rsplit_once('\\').unwrap_or((&normalized, "*"));
    let Some(items) = collect(dir, mask) else {
        log!("FindFirstFileA({path}): directory not found");
        return fail(ERROR_PATH_NOT_FOUND, INVALID);
    };
    log!("FindFirstFileA({path}): {} matches", items.len());
    let Some(first) = items.first() else {
        return fail(ERROR_FILE_NOT_FOUND, INVALID);
    };
    fill(out, first);
    insert(VHandle::Find { items, next: 1 })
}

pub unsafe extern "system" fn find_next_file_a(handle: u32, out: *mut FindDataA) -> i32 {
    if !is_virtual(handle) {
        // SAFETY: arguments passed through unchanged.
        return unsafe { fs::FindNextFileA(handle as usize as _, out.cast()) };
    }
    let found = with_handles(|handles| match handles.get_mut(&handle) {
        Some(VHandle::Find { items, next }) => {
            let item = items.get(*next)?;
            fill(out, item);
            *next = next.saturating_add(1);
            Some(())
        }
        _ => None,
    });
    if found.is_some() {
        1
    } else {
        fail(ERROR_NO_MORE_FILES, 0)
    }
}

pub unsafe extern "system" fn find_close(handle: u32) -> i32 {
    if is_virtual(handle) {
        with_handles(|h| h.remove(&handle));
        return 1;
    }
    // SAFETY: argument passed through unchanged.
    unsafe { fs::FindClose(handle as usize as _) }
}

// --- Directories and deletion ----------------------------------------------

pub unsafe extern "system" fn create_directory_a(name: *const u8, security: *const c_void) -> i32 {
    // SAFETY: the game passes a C string.
    let Some(path) = (unsafe { path_arg(name) }) else {
        return fail(ERROR_PATH_NOT_FOUND, 0);
    };
    match state::get().vfs.resolve(&path) {
        // SAFETY: arguments passed through unchanged.
        Resolved::Outside(_) => unsafe { fs::CreateDirectoryA(name, security.cast()) },
        Resolved::Host(host) => match std::fs::create_dir(&host) {
            Ok(()) => 1,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                fail(ERROR_ALREADY_EXISTS, 0)
            }
            Err(_) => fail(ERROR_PATH_NOT_FOUND, 0),
        },
        Resolved::Virtual(_) => fail(ERROR_ALREADY_EXISTS, 0),
        Resolved::Missing { path, .. } => {
            log!("CreateDirectoryA({path}): ignored (not part of the game)");
            1
        }
    }
}

pub unsafe extern "system" fn remove_directory_a(name: *const u8) -> i32 {
    // SAFETY: the game passes a C string.
    let Some(path) = (unsafe { path_arg(name) }) else {
        return fail(ERROR_PATH_NOT_FOUND, 0);
    };
    match state::get().vfs.resolve(&path) {
        // SAFETY: argument passed through unchanged.
        Resolved::Outside(_) => unsafe { fs::RemoveDirectoryA(name) },
        Resolved::Host(host) => i32::from(std::fs::remove_dir(host).is_ok()),
        _ => fail(ERROR_ACCESS_DENIED, 0),
    }
}

pub unsafe extern "system" fn delete_file_a(name: *const u8) -> i32 {
    // SAFETY: the game passes a C string.
    let Some(path) = (unsafe { path_arg(name) }) else {
        return fail(ERROR_PATH_NOT_FOUND, 0);
    };
    match state::get().vfs.resolve(&path) {
        // SAFETY: argument passed through unchanged.
        Resolved::Outside(_) => unsafe { fs::DeleteFileA(name) },
        Resolved::Host(host) => {
            log!("DeleteFileA({path}) -> host {}", host.display());
            if std::fs::remove_file(host).is_ok() {
                1
            } else {
                fail(ERROR_FILE_NOT_FOUND, 0)
            }
        }
        Resolved::Virtual(_) => fail(ERROR_ACCESS_DENIED, 0),
        Resolved::Missing { .. } => fail(ERROR_FILE_NOT_FOUND, 0),
    }
}

pub unsafe extern "system" fn get_disk_free_space_a(
    _root: *const u8,
    sectors_per_cluster: *mut u32,
    bytes_per_sector: *mut u32,
    free_clusters: *mut u32,
    total_clusters: *mut u32,
) -> i32 {
    // 1 GiB free of 2 GiB: large enough for the game, small enough for
    // 1999-era 32-bit arithmetic.
    for (ptr, value) in [
        (sectors_per_cluster, 8u32),
        (bytes_per_sector, 512),
        (free_clusters, 262_144),
        (total_clusters, 524_288),
    ] {
        if !ptr.is_null() {
            // SAFETY: the caller provides the out pointers it passes.
            unsafe { *ptr = value };
        }
    }
    1
}

// --- INI files --------------------------------------------------------------

/// Converts an optional ANSI string argument to UTF-16.
///
/// # Safety
/// `ptr` must be null or a valid C string.
unsafe fn wide_arg(ptr: *const u8) -> Option<Vec<u16>> {
    // SAFETY: forwarded from the caller.
    unsafe { text::cstr(ptr) }.map(|b| text::wide(std::ffi::OsStr::new(&text::decode(b))))
}

fn opt_ptr(v: &Option<Vec<u16>>) -> *const u16 {
    v.as_ref().map_or(std::ptr::null(), |w| w.as_ptr())
}

pub unsafe extern "system" fn get_private_profile_string_a(
    app: *const u8,
    key: *const u8,
    default: *const u8,
    out: *mut u8,
    size: u32,
    file: *const u8,
) -> u32 {
    // SAFETY: the game passes a C string.
    let path = unsafe { path_arg(file) }.unwrap_or_default();
    // The loader's game resolution setting replaces OBI.INI's.
    if let Some((w, h)) = super::settings::game_resolution()
        && path.to_ascii_lowercase().ends_with("obi.ini")
    {
        // SAFETY: the key is a C string or null.
        let name = unsafe { text::cstr(key) }.map(text::decode).unwrap_or_default();
        let value = match name.to_ascii_lowercase().as_str() {
            "screen_width" => Some(w),
            "screen_height" => Some(h),
            _ => None,
        };
        if let Some(value) = value {
            let cap = usize::try_from(size).unwrap_or(0);
            // SAFETY: the caller provides `size` writable bytes.
            let copied = unsafe { text::copy_out(out, cap, value.to_string().as_bytes()) };
            return u32::try_from(copied).unwrap_or(0);
        }
    }
    match state::get().vfs.resolve(&path) {
        Resolved::Outside(_) => {
            // SAFETY: arguments passed through unchanged.
            unsafe { wp::GetPrivateProfileStringA(app, key, default, out, size, file) }
        }
        Resolved::Host(host) => {
            // SAFETY: the arguments are C strings or null.
            let (app_w, key_w, default_w) =
                unsafe { (wide_arg(app), wide_arg(key), wide_arg(default)) };
            let file_w = wide_path(&host);
            let cap = usize::try_from(size).unwrap_or(0);
            let mut buf = vec![0u16; cap.max(1)];
            // SAFETY: valid wide strings and a buffer of `size` units.
            let n = unsafe {
                wp::GetPrivateProfileStringW(
                    opt_ptr(&app_w),
                    opt_ptr(&key_w),
                    opt_ptr(&default_w),
                    buf.as_mut_ptr(),
                    size,
                    file_w.as_ptr(),
                )
            };
            // Keep embedded NULs (section and key lists are NUL-separated).
            let used = usize::try_from(n).unwrap_or(0).min(buf.len());
            let mut bytes = Vec::new();
            for part in buf[..used].split(|&c| c == 0) {
                bytes.extend(text::encode(&String::from_utf16_lossy(part)));
                bytes.push(0);
            }
            bytes.pop();
            // SAFETY: the caller provides `size` writable bytes.
            let copied = unsafe { text::copy_out(out, cap, &bytes) };
            u32::try_from(copied).unwrap_or(0)
        }
        other => {
            log!(
                "GetPrivateProfileStringA({path}): unsupported target {other:?}, returning default"
            );
            // SAFETY: `default` is a C string or null; `out` has `size` bytes.
            let default = unsafe { text::cstr(default) }.unwrap_or_default();
            let copied =
                unsafe { text::copy_out(out, usize::try_from(size).unwrap_or(0), default) };
            u32::try_from(copied).unwrap_or(0)
        }
    }
}

pub unsafe extern "system" fn write_private_profile_string_a(
    app: *const u8,
    key: *const u8,
    value: *const u8,
    file: *const u8,
) -> i32 {
    // SAFETY: the game passes a C string.
    let path = unsafe { path_arg(file) }.unwrap_or_default();
    match state::get().vfs.resolve(&path) {
        // SAFETY: arguments passed through unchanged.
        Resolved::Outside(_) => unsafe { wp::WritePrivateProfileStringA(app, key, value, file) },
        Resolved::Host(host) => {
            if let Some(dir) = host.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            // SAFETY: the arguments are C strings or null.
            let (app_w, key_w, value_w) =
                unsafe { (wide_arg(app), wide_arg(key), wide_arg(value)) };
            let file_w = wide_path(&host);
            // SAFETY: valid wide strings or null.
            unsafe {
                wp::WritePrivateProfileStringW(
                    opt_ptr(&app_w),
                    opt_ptr(&key_w),
                    opt_ptr(&value_w),
                    file_w.as_ptr(),
                )
            }
        }
        other => {
            log!("WritePrivateProfileStringA({path}): discarded ({other:?})");
            1
        }
    }
}
