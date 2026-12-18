//! Exception logging. Handlers only log and let the normal dispatch go on.

use std::sync::atomic::{AtomicU32, Ordering};

use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
    SetUnhandledExceptionFilter,
};

use super::log::log;
use super::{modules, stubs};

const MAX_LOGGED: u32 = 32;
const MSVC_CPP_EXCEPTION: u32 = 0xE06D_7363;

static LOGGED: AtomicU32 = AtomicU32::new(0);

pub fn install() {
    // SAFETY: registering handlers with valid function pointers.
    unsafe {
        AddVectoredExceptionHandler(1, Some(first_chance));
        SetUnhandledExceptionFilter(Some(unhandled));
    }
}

fn describe(address: u32) -> String {
    match modules::containing(address) {
        Some((name, offset)) => format!("{address:#010x} ({name}+{offset:#x})"),
        None => format!("{address:#010x}"),
    }
}

/// # Safety
/// Called by the system with valid exception pointers.
unsafe fn report(kind: &str, info: *const EXCEPTION_POINTERS) {
    // SAFETY: the system passes valid pointers for the duration of the call.
    let (record, context) = unsafe { (&*(*info).ExceptionRecord, &*(*info).ContextRecord) };
    let code = record.ExceptionCode as u32;
    let address = record.ExceptionAddress as usize as u32;
    let params: Vec<String> = record.ExceptionInformation
        [..usize::try_from(record.NumberParameters).unwrap_or(0).min(4)]
        .iter()
        .map(|p| format!("{p:#x}"))
        .collect();
    log!(
        "{kind} exception {code:#010x} at {} params [{}]",
        describe(address),
        params.join(", ")
    );
    log!(
        "  eax={:08x} ebx={:08x} ecx={:08x} edx={:08x} esi={:08x} edi={:08x} ebp={:08x} esp={:08x}",
        context.Eax,
        context.Ebx,
        context.Ecx,
        context.Edx,
        context.Esi,
        context.Edi,
        context.Ebp,
        context.Esp
    );
}

unsafe extern "system" fn first_chance(info: *mut EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the system passes valid pointers.
    let code = unsafe { (*(*info).ExceptionRecord).ExceptionCode } as u32;
    let serious = code >= 0xC000_0000 || code == MSVC_CPP_EXCEPTION;
    if serious && LOGGED.fetch_add(1, Ordering::Relaxed) < MAX_LOGGED {
        // SAFETY: as above.
        unsafe { report("first-chance", info) };
    }
    EXCEPTION_CONTINUE_SEARCH
}

unsafe extern "system" fn unhandled(info: *const EXCEPTION_POINTERS) -> i32 {
    // SAFETY: the system passes valid pointers.
    unsafe { report("UNHANDLED", info) };
    stubs::dump_recent(48);
    stubs::summary();
    EXCEPTION_CONTINUE_SEARCH
}
