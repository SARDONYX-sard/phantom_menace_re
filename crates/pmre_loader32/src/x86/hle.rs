//! Table of imports served by Rust, plus module and process hooks.

use std::ffi::CString;

use pmre_pe::ImportName;
use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, SetLastError};
use windows_sys::Win32::System::LibraryLoader as ll;
use windows_sys::Win32::System::Threading::{ExitProcess, ResumeThread, SuspendThread};

use super::log::log;
use super::{
    ddraw, dinput, dsound, files, gamepad, modules, present, registry, state, stubs, text, window,
};

/// Rust implementation for `dll!name`, if any.
pub fn lookup(dll: &str, name: &str) -> Option<u32> {
    let dll = dll.to_ascii_lowercase();
    let dll = dll.strip_suffix(".dll").unwrap_or(&dll);
    let f: usize = match (dll, name) {
        ("kernel32", "CreateFileA") => files::create_file_a as *const () as usize,
        ("kernel32", "OpenFile") => files::open_file as *const () as usize,
        ("kernel32", "ReadFile") => files::read_file as *const () as usize,
        ("kernel32", "WriteFile") => files::write_file as *const () as usize,
        ("kernel32", "SetFilePointer") => files::set_file_pointer as *const () as usize,
        ("kernel32", "GetFileSize") => files::get_file_size as *const () as usize,
        ("kernel32", "GetFileType") => files::get_file_type as *const () as usize,
        ("kernel32", "FlushFileBuffers") => files::flush_file_buffers as *const () as usize,
        ("kernel32", "SetEndOfFile") => files::set_end_of_file as *const () as usize,
        ("kernel32", "CloseHandle") => files::close_handle as *const () as usize,
        ("kernel32", "FindFirstFileA") => files::find_first_file_a as *const () as usize,
        ("kernel32", "FindNextFileA") => files::find_next_file_a as *const () as usize,
        ("kernel32", "FindClose") => files::find_close as *const () as usize,
        ("kernel32", "CreateDirectoryA") => files::create_directory_a as *const () as usize,
        ("kernel32", "RemoveDirectoryA") => files::remove_directory_a as *const () as usize,
        ("kernel32", "DeleteFileA") => files::delete_file_a as *const () as usize,
        ("kernel32", "GetDiskFreeSpaceA") => files::get_disk_free_space_a as *const () as usize,
        ("kernel32", "GetPrivateProfileStringA") => {
            files::get_private_profile_string_a as *const () as usize
        }
        ("kernel32", "WritePrivateProfileStringA") => {
            files::write_private_profile_string_a as *const () as usize
        }
        ("kernel32", "GetModuleHandleA") => get_module_handle_a as *const () as usize,
        ("kernel32", "GetModuleFileNameA") => get_module_file_name_a as *const () as usize,
        ("kernel32", "LoadLibraryA") => load_library_a as *const () as usize,
        ("kernel32", "FreeLibrary") => free_library as *const () as usize,
        ("kernel32", "GetProcAddress") => get_proc_address as *const () as usize,
        ("kernel32", "DisableThreadLibraryCalls") => {
            disable_thread_library_calls as *const () as usize
        }
        ("kernel32", "GetCommandLineA") => get_command_line_a as *const () as usize,
        ("kernel32", "ExitProcess") => exit_process as *const () as usize,
        ("kernel32", "SuspendThread") => suspend_thread as *const () as usize,
        ("kernel32", "ResumeThread") => resume_thread as *const () as usize,
        ("kernel32", "AllocConsole") => keep_console as *const () as usize,
        ("kernel32", "FreeConsole") => keep_console as *const () as usize,
        ("user32", "FindWindowA") => find_window_a as *const () as usize,
        ("user32", "SetCursorPos") => set_cursor_pos as *const () as usize,
        ("user32", "CreateWindowExA") => window::create_window_ex_a as *const () as usize,
        ("user32", "CreateDialogParamA") => window::create_dialog_param_a as *const () as usize,
        ("user32", "ShowWindow") => window::show_window as *const () as usize,
        ("user32", "SetWindowPos") => window::set_window_pos as *const () as usize,
        ("user32", "SetForegroundWindow") => window::set_foreground_window as *const () as usize,
        ("user32", "SetWindowLongA") => window::set_window_long_a as *const () as usize,
        ("user32", "MessageBoxA") => window::message_box_a as *const () as usize,
        ("user32", "SetCapture") => window::set_capture as *const () as usize,
        ("user32", "SetCursor") => window::set_cursor as *const () as usize,
        ("user32", "SetFocus") => window::set_focus as *const () as usize,
        ("user32", "SetActiveWindow") => window::set_active_window as *const () as usize,
        ("user32", "BringWindowToTop") => window::bring_window_to_top as *const () as usize,
        ("user32", "ClipCursor") => clip_cursor as *const () as usize,
        ("dsound", "DirectSoundCreate") => dsound::direct_sound_create as *const () as usize,
        ("winmm", "joyGetNumDevs") => gamepad::joy_get_num_devs as *const () as usize,
        ("winmm", "joyGetDevCapsA") => gamepad::joy_get_dev_caps_a as *const () as usize,
        ("winmm", "joyGetPosEx") => gamepad::joy_get_pos_ex as *const () as usize,
        ("dinput", "DirectInputCreateA") => dinput::direct_input_create_a as *const () as usize,
        ("ddraw", "DirectDrawCreate") => ddraw::direct_draw_create as *const () as usize,
        ("ddraw", "DirectDrawEnumerateA") => ddraw::direct_draw_enumerate_a as *const () as usize,
        ("advapi32", "RegOpenKeyExA") => registry::reg_open_key_ex_a as *const () as usize,
        ("advapi32", "RegQueryValueExA") => registry::reg_query_value_ex_a as *const () as usize,
        ("advapi32", "RegEnumValueA") => registry::reg_enum_value_a as *const () as usize,
        ("advapi32", "RegCloseKey") => registry::reg_close_key as *const () as usize,
        _ => return None,
    };
    u32::try_from(f).ok()
}

unsafe extern "system" fn get_module_handle_a(name: *const u8) -> u32 {
    // SAFETY: the caller passes a C string or null.
    let Some(bytes) = (unsafe { text::cstr(name) }) else {
        return modules::executable().map_or(0, |m| m.base);
    };
    let requested = text::decode(bytes);
    if let Some(module) = modules::by_name(&requested) {
        return module.base;
    }
    // SAFETY: argument passed through unchanged.
    unsafe { ll::GetModuleHandleA(name) as usize as u32 }
}

unsafe extern "system" fn get_module_file_name_a(module: u32, out: *mut u8, size: u32) -> u32 {
    let path = if module == 0 {
        Some(state::get().exe_path.clone())
    } else {
        modules::by_base(module).map(|m| m.path)
    };
    let Some(path) = path else {
        // SAFETY: arguments passed through unchanged.
        return unsafe { ll::GetModuleFileNameA(module as usize as _, out, size) };
    };
    let bytes = text::encode(&path);
    let cap = usize::try_from(size).unwrap_or(0);
    // SAFETY: the caller provides `size` writable bytes.
    let copied = unsafe { text::copy_out(out, cap, &bytes) };
    if bytes.len() >= cap {
        // SAFETY: SetLastError has no preconditions.
        unsafe { SetLastError(ERROR_INSUFFICIENT_BUFFER) };
        return size;
    }
    u32::try_from(copied).unwrap_or(0)
}

unsafe extern "system" fn load_library_a(name: *const u8) -> u32 {
    // SAFETY: the caller passes a C string.
    let Some(bytes) = (unsafe { text::cstr(name) }) else {
        return 0;
    };
    let requested = text::decode(bytes);
    if let Some(module) = modules::by_name(&requested) {
        return module.base;
    }
    if let Some(path) = modules::virtual_dll_path(&requested) {
        return match modules::load(&path) {
            Ok(base) => base,
            Err(e) => {
                log!("LoadLibraryA({requested}): {e}");
                0
            }
        };
    }
    // SAFETY: argument passed through unchanged.
    let handle = unsafe { ll::LoadLibraryA(name) as usize as u32 };
    log!("LoadLibraryA({requested}) -> real {handle:#010x}");
    handle
}

unsafe extern "system" fn free_library(module: u32) -> i32 {
    if modules::by_base(module).is_some() {
        return 1; // manually mapped modules stay loaded
    }
    // SAFETY: argument passed through unchanged.
    unsafe { windows_sys::Win32::Foundation::FreeLibrary(module as usize as _) }
}

unsafe extern "system" fn disable_thread_library_calls(module: u32) -> i32 {
    if modules::by_base(module).is_some() {
        return 1;
    }
    // SAFETY: argument passed through unchanged.
    unsafe { ll::DisableThreadLibraryCalls(module as usize as _) }
}

unsafe extern "system" fn get_proc_address(module: u32, name: *const u8) -> u32 {
    let import = if (name as usize) >> 16 == 0 {
        ImportName::Ordinal(u16::try_from(name as usize).unwrap_or(0))
    } else {
        // SAFETY: a non-ordinal name is a C string.
        let bytes = unsafe { text::cstr(name) }.unwrap_or_default();
        ImportName::Name {
            hint: 0,
            name: text::decode(bytes),
        }
    };
    if let Some(m) = modules::by_base(module) {
        return match modules::export_address(&m.name, module, &import) {
            Ok(target) => wrap("GetProcAddress", &m.name, &import, target),
            Err(e) => {
                log!("GetProcAddress({}, {import}): {e}", m.name);
                0
            }
        };
    }
    let dll = real_module_name(module);
    if let Some(target) = lookup(&dll, &import.to_string()) {
        return wrap("GetProcAddress", &dll, &import, target);
    }
    // SAFETY: arguments passed through unchanged.
    let proc = unsafe { ll::GetProcAddress(module as usize as _, name) };
    match proc {
        Some(p) => wrap("GetProcAddress", &dll, &import, p as usize as u32),
        None => {
            log!("GetProcAddress({dll}, {import}) -> not found");
            0
        }
    }
}

/// Puts a logging stub in front of a dynamically looked-up function.
fn wrap(importer: &str, dll: &str, name: &ImportName, target: u32) -> u32 {
    stubs::make_stub(stubs::ImportInfo {
        importer: importer.to_owned(),
        dll: dll.to_owned(),
        name: name.to_string(),
        target,
        unresolved: false,
    })
    .unwrap_or(target)
}

fn real_module_name(module: u32) -> String {
    let mut buf = [0u8; 260];
    // SAFETY: buffer of 260 bytes.
    let n = unsafe { ll::GetModuleFileNameA(module as usize as _, buf.as_mut_ptr(), 260) };
    let path = text::decode(&buf[..usize::try_from(n).unwrap_or(0).min(260)]);
    path.rsplit('\\').next().unwrap_or(&path).to_owned()
}

unsafe extern "system" fn find_window_a(class: *const u8, title: *const u8) -> u32 {
    // SAFETY: arguments passed through unchanged; strings read for logging.
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging as wm;
        let mut window = wm::FindWindowA(class, title) as usize as u32;
        // Another loader instance's window is not ours: the game's
        // multiple-instance check must only see windows of this process.
        if window != 0 {
            let mut pid = 0u32;
            wm::GetWindowThreadProcessId(window as usize as _, &mut pid);
            if pid != windows_sys::Win32::System::Threading::GetCurrentProcessId() {
                window = 0;
            }
        }
        let show = |p: *const u8| text::cstr(p).map(text::decode);
        log!(
            "FindWindowA(class {:?}, title {:?}) -> {window:#x}",
            show(class),
            show(title)
        );
        window
    }
}

unsafe extern "system" fn get_command_line_a() -> *const u8 {
    state::get().command_line.as_ptr().cast()
}

unsafe extern "system" fn exit_process(code: u32) {
    log!("ExitProcess({code})");
    stubs::dump_recent(48);
    stubs::summary();
    if present::on_game_thread() {
        // Keep the window open: end only the game's thread.
        present::set_state(present::GameState::Exited(code));
        // SAFETY: ends the calling (game) thread; the CRT already ran its
        // exit handlers before calling ExitProcess.
        unsafe { windows_sys::Win32::System::Threading::ExitThread(code) }
    }
    // SAFETY: terminating the process is always allowed.
    unsafe { ExitProcess(code) }
}

/// The loader's console stays attached so its log stays visible.
unsafe extern "system" fn keep_console() -> i32 {
    1
}

/// `CString` for a path known not to contain NUL.
pub fn c_string(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

/// `SuspendThread` that never stops a thread inside the loader's logging.
///
/// Miles Sound System's timer thread suspends the game thread around its
/// callbacks. Were the game thread stopped while holding the log or stub
/// lock, the next log line from the timer thread would wait forever. The
/// locks are taken before suspending, and the calling thread stays quiet
/// until it resumes the thread.
unsafe extern "system" fn suspend_thread(thread: usize) -> u32 {
    let stubs_guard = stubs::lock();
    let log_guard = super::log::quiesce();
    // SAFETY: handle passed through unchanged.
    let previous = unsafe { SuspendThread(thread as _) };
    drop(log_guard);
    drop(stubs_guard);
    if previous != u32::MAX {
        super::log::adjust_quiet(true);
    }
    previous
}

unsafe extern "system" fn resume_thread(thread: usize) -> u32 {
    // SAFETY: handle passed through unchanged.
    let previous = unsafe { ResumeThread(thread as _) };
    if previous != u32::MAX {
        super::log::adjust_quiet(false);
    }
    previous
}

/// The game re-centres the real cursor for mouse look; the desktop cursor
/// stays where the user put it (mouse input comes from the window).
unsafe extern "system" fn set_cursor_pos(_x: i32, _y: i32) -> i32 {
    1
}

/// Confining the real cursor to the game's (hidden) window is skipped.
unsafe extern "system" fn clip_cursor(_rect: *const u8) -> i32 {
    1
}
