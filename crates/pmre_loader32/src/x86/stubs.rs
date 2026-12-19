//! Logging trampolines placed in every IAT slot.
//!
//! Each stub saves the flags and registers, calls [`on_call`] with its index,
//! restores everything and jumps to the real target, so the callee sees the
//! original stack and registers:
//!
//! ```text
//! 9C            pushfd
//! FC            cld
//! 60            pushad
//! FF 74 24 24   push [esp+36]       ; the caller's return address
//! 68 <index>    push index
//! E8 <rel32>    call on_call        ; stdcall, pops both
//! 61            popad
//! 9D            popfd
//! FF 25 <slot>  jmp dword ptr [slot]
//! <target>      slot
//! ```

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, VirtualAlloc,
};
use windows_sys::Win32::System::Threading::ExitProcess;

use super::log::log;

const STUB_SIZE: usize = 32;
const MAX_STUBS: usize = 16_384;
/// Calls of one import logged individually before only counting.
const LOGGED_CALLS: u32 = 3;
const RECENT: usize = 256;

pub struct ImportInfo {
    /// Module whose IAT (or `GetProcAddress` call) produced the stub.
    pub importer: String,
    pub dll: String,
    pub name: String,
    pub target: u32,
    pub unresolved: bool,
}

pub struct Arena {
    base: usize,
    infos: Vec<ImportInfo>,
    /// (importer, dll, name) -> stub address, so repeated lookups reuse stubs.
    by_name: HashMap<(String, String, String), u32>,
}

static ARENA: Mutex<Option<Arena>> = Mutex::new(None);
static COUNTS: [AtomicU32; MAX_STUBS] = [const { AtomicU32::new(0) }; MAX_STUBS];
static RECENT_CALLS: [AtomicU32; RECENT] = [const { AtomicU32::new(u32::MAX) }; RECENT];
static RECENT_POS: AtomicU32 = AtomicU32::new(0);

pub fn lock() -> std::sync::MutexGuard<'static, Option<Arena>> {
    ARENA.lock().unwrap_or_else(|e| e.into_inner())
}

/// Creates (or reuses) a stub that logs and jumps to `info.target`.
pub fn make_stub(info: ImportInfo) -> Result<u32, String> {
    let mut guard = lock();
    if guard.is_none() {
        let size = MAX_STUBS.saturating_mul(STUB_SIZE);
        // SAFETY: plain allocation; the result is checked for null.
        let base = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                size,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            )
        };
        if base.is_null() {
            return Err("cannot allocate stub arena".into());
        }
        *guard = Some(Arena {
            base: base as usize,
            infos: Vec::new(),
            by_name: HashMap::new(),
        });
    }
    let arena = guard.as_mut().ok_or("stub arena missing")?;
    let key = (
        info.importer.clone(),
        info.dll.to_ascii_lowercase(),
        info.name.clone(),
    );
    if !info.unresolved
        && let Some(&stub) = arena.by_name.get(&key)
    {
        return Ok(stub);
    }
    let index = arena.infos.len();
    if index >= MAX_STUBS {
        return Err("too many import stubs".into());
    }
    let stub = arena.base.saturating_add(index.saturating_mul(STUB_SIZE));
    let stub32 = u32::try_from(stub).map_err(|_| "stub address above 4 GiB")?;
    let on_call_addr =
        u32::try_from(on_call as *const () as usize).map_err(|_| "on_call above 4 GiB")?;
    let index32 = u32::try_from(index).map_err(|_| "stub index overflow")?;

    let mut code = [0u8; STUB_SIZE];
    code[0] = 0x9C;
    code[1] = 0xFC;
    code[2] = 0x60;
    code[3..7].copy_from_slice(&[0xFF, 0x74, 0x24, 0x24]);
    code[7] = 0x68;
    code[8..12].copy_from_slice(&index32.to_le_bytes());
    code[12] = 0xE8;
    let rel = on_call_addr.wrapping_sub(stub32.wrapping_add(17));
    code[13..17].copy_from_slice(&rel.to_le_bytes());
    code[17] = 0x61;
    code[18] = 0x9D;
    code[19] = 0xFF;
    code[20] = 0x25;
    code[21..25].copy_from_slice(&stub32.wrapping_add(28).to_le_bytes());
    code[28..32].copy_from_slice(&info.target.to_le_bytes());
    if std::env::var("PMRE_CALLERS").is_ok_and(|w| w == info.name)
        && let Some(flag) = WATCHED.get(index)
    {
        flag.store(true, Ordering::Relaxed);
    }
    // SAFETY: `stub` lies inside the RWX arena (index < MAX_STUBS) and no
    // other code runs this slot before it is handed out below.
    unsafe { std::ptr::copy_nonoverlapping(code.as_ptr(), stub as *mut u8, STUB_SIZE) };

    if !info.unresolved {
        arena.by_name.insert(key, stub32);
    }
    arena.infos.push(info);
    Ok(stub32)
}

/// Imports whose callers are counted (`PMRE_CALLERS=<import name>`).
static WATCHED: [std::sync::atomic::AtomicBool; MAX_STUBS] =
    [const { std::sync::atomic::AtomicBool::new(false) }; MAX_STUBS];
static CALLERS: Mutex<Option<HashMap<u32, u64>>> = Mutex::new(None);

/// Called by every stub before the import runs.
extern "stdcall" fn on_call(index: u32, caller: u32) {
    let slot = usize::try_from(index).unwrap_or(usize::MAX);
    let Some(counter) = COUNTS.get(slot) else {
        return;
    };
    if WATCHED[slot].load(Ordering::Relaxed) && !super::log::is_quiet() {
        let mut callers = CALLERS.lock().unwrap_or_else(|e| e.into_inner());
        let entry = callers
            .get_or_insert_with(HashMap::new)
            .entry(caller)
            .or_insert(0);
        *entry = entry.saturating_add(1);
    }
    let count = counter.fetch_add(1, Ordering::Relaxed).saturating_add(1);
    let pos = RECENT_POS.fetch_add(1, Ordering::Relaxed);
    RECENT_CALLS[usize::try_from(pos).unwrap_or(0) % RECENT].store(index, Ordering::Relaxed);

    if count <= LOGGED_CALLS && !super::log::is_quiet() {
        let guard = lock();
        let Some(info) = guard.as_ref().and_then(|a| a.infos.get(slot)) else {
            return;
        };
        if info.unresolved {
            log!(
                "FATAL: unresolved import called: {}!{} (from {})",
                info.dll,
                info.name,
                info.importer
            );
            drop(guard);
            dump_recent(32);
            summary();
            // SAFETY: terminating the process is always allowed.
            unsafe { ExitProcess(3) };
        }
        log!(
            "call #{count} {}!{} (from {})",
            info.dll,
            info.name,
            info.importer
        );
    }
}

fn name_of(index: u32) -> String {
    let guard = lock();
    guard
        .as_ref()
        .and_then(|a| a.infos.get(usize::try_from(index).ok()?))
        .map_or_else(|| format!("#{index}"), |i| format!("{}!{}", i.dll, i.name))
}

/// Logs the most recent import calls, oldest first.
pub fn dump_recent(count: usize) {
    let end = usize::try_from(RECENT_POS.load(Ordering::Relaxed)).unwrap_or(0);
    let count = count.min(RECENT).min(end);
    log!("last {count} import calls:");
    for i in end.saturating_sub(count)..end {
        let index = RECENT_CALLS[i % RECENT].load(Ordering::Relaxed);
        if index != u32::MAX {
            log!("  {}", name_of(index));
        }
    }
}

/// Logs call counts per import, most called first.
pub fn summary() {
    let guard = lock();
    let Some(arena) = guard.as_ref() else {
        return;
    };
    let mut rows: Vec<(u32, &ImportInfo)> = arena
        .infos
        .iter()
        .enumerate()
        .map(|(i, info)| (COUNTS[i].load(Ordering::Relaxed), info))
        .filter(|(n, _)| *n > 0)
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.0));
    let lines: Vec<String> = rows
        .iter()
        .map(|(n, info)| format!("  {n:>9}  {}!{}", info.dll, info.name))
        .collect();
    drop(guard);
    log!("import call counts ({} imports used):", lines.len());
    for line in lines {
        log!("{line}");
    }
    let callers = CALLERS.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(callers) = callers {
        let mut rows: Vec<(u32, u64)> = callers.into_iter().collect();
        rows.sort_by_key(|r| std::cmp::Reverse(r.1));
        log!("callers of the watched import:");
        for (caller, n) in rows.into_iter().take(16) {
            let place = super::modules::containing(caller).map_or_else(
                || format!("{caller:#010x}"),
                |(m, off)| format!("{m}+{off:#x}"),
            );
            log!("  {n:>9}  {place}");
        }
    }
}
