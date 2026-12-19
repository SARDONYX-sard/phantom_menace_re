//! A sampling profiler for the rendering thread (`PMRE_PROFILE=<file>`): every
//! millisecond the game thread is stopped and its instruction pointer
//! recorded. The samples are written as text, one address per line, when
//! the script quits; the linker map turns them into function names.

use std::sync::Mutex;
use std::time::Duration;

use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, CONTEXT_CONTROL_X86, GetThreadContext,
};
use windows_sys::Win32::System::Threading::{
    OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT, THREAD_SUSPEND_RESUME,
};

use super::present;

const CAPACITY: usize = 1 << 20;

static SAMPLES: Mutex<Vec<u32>> = Mutex::new(Vec::new());

pub fn start() {
    let Ok(path) = std::env::var("PMRE_PROFILE") else {
        return;
    };
    super::log::log!("profile: sampling the game thread into {path}");
    // Allocated up front: nothing may allocate while the game thread, which
    // may hold the allocator's lock, is suspended.
    SAMPLES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .reserve_exact(CAPACITY);
    let _ = std::thread::Builder::new()
        .name("profile".into())
        .spawn(|| {
            let id = loop {
                let id = present::perf::DRAW_THREAD.load(std::sync::atomic::Ordering::Relaxed);
                if id != 0 {
                    break id;
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            // SAFETY: plain Win32 calls on a thread of this process.
            super::log::log!("profile: sampling thread {id}");
            let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT, 0, id) };
            if thread.is_null() {
                return;
            }
            loop {
                std::thread::sleep(Duration::from_millis(1));
                let mut samples = SAMPLES.lock().unwrap_or_else(|e| e.into_inner());
                if samples.len() >= CAPACITY {
                    return;
                }
                // SAFETY: the context is a plain struct the call fills; the
                // thread is resumed before anything else happens.
                let eip = unsafe {
                    if SuspendThread(thread) == u32::MAX {
                        return;
                    }
                    let mut context: CONTEXT = std::mem::zeroed();
                    context.ContextFlags = CONTEXT_CONTROL_X86;
                    let ok = GetThreadContext(thread, &mut context);
                    ResumeThread(thread);
                    (ok != 0).then_some(context.Eip)
                };
                if let Some(eip) = eip {
                    samples.push(eip);
                }
            }
        });
}

/// Writes the samples (called when a script quits).
pub fn finish() {
    let Ok(path) = std::env::var("PMRE_PROFILE") else {
        return;
    };
    let samples = SAMPLES.lock().unwrap_or_else(|e| e.into_inner());
    let text: String = samples.iter().map(|a| format!("{a:08x}\n")).collect();
    let _ = std::fs::write(&path, text);
    // The module behind each sampled address, for samples outside the loader.
    let mut modules: Vec<(usize, String)> = Vec::new();
    let mut lines = String::new();
    for &a in samples.iter() {
        let page = (a >> 16) << 16;
        if modules.iter().any(|(p, _)| *p == page as usize) {
            continue;
        }
        let name = module_name(a);
        lines.push_str(&format!("{page:08x} {name}\n"));
        modules.push((page as usize, name));
    }
    let _ = std::fs::write(format!("{path}.mods"), lines);
}

fn module_name(address: u32) -> String {
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameA, GetModuleHandleExA,
    };
    let mut module = std::ptr::null_mut();
    // SAFETY: plain Win32 calls with valid out pointers.
    unsafe {
        if GetModuleHandleExA(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            address as usize as *const u8,
            &mut module,
        ) == 0
        {
            return super::modules::containing(address)
                .map_or_else(|| "?".into(), |(name, _)| name);
        }
        let mut buf = [0u8; 260];
        let n = GetModuleFileNameA(module, buf.as_mut_ptr(), buf.len() as u32) as usize;
        String::from_utf8_lossy(&buf[..n.min(buf.len())]).into_owned()
    }
}
