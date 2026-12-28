//! Manual mapping of the game executable and its bundled DLLs.

use std::ffi::CString;
use std::sync::Mutex;

use pmre_pe::{Export, ImportName, PeImage, Section};
use pmre_vfs::{FileData, INSTALL_ROOT, Node, Resolved};
use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, PAGE_READWRITE, VirtualAlloc, VirtualProtect,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

use super::log::log;
use super::{hle, state, stubs};

const IMAGE_FILE_DLL: u16 = 0x2000;
const DLL_PROCESS_ATTACH: u32 = 1;

#[derive(Clone)]
pub struct Module {
    /// File name, e.g. `MSS32.DLL`.
    pub name: String,
    /// Virtual path, e.g. `V:\TPM\MSS32.DLL`.
    pub path: String,
    pub base: u32,
    pub size: u32,
    pub entry: u32,
    pub exports: Vec<Export>,
}

static MODULES: Mutex<Vec<Module>> = Mutex::new(Vec::new());

fn modules() -> std::sync::MutexGuard<'static, Vec<Module>> {
    MODULES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Module with this file name (`MSS32`, `mss32.dll`, or a path).
pub fn by_name(name: &str) -> Option<Module> {
    let file = name.rsplit(['\\', '/']).next().unwrap_or(name);
    let with_ext = if file.contains('.') {
        file.to_owned()
    } else {
        format!("{file}.DLL")
    };
    modules()
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(&with_ext))
        .cloned()
}

pub fn by_base(base: u32) -> Option<Module> {
    modules().iter().find(|m| m.base == base).cloned()
}

/// Module containing `address`, with the offset from its base.
pub fn containing(address: u32) -> Option<(String, u32)> {
    modules().iter().find_map(|m| {
        let offset = address.checked_sub(m.base)?;
        (offset < m.size).then(|| (m.name.clone(), offset))
    })
}

/// The first module loaded (the executable).
pub fn executable() -> Option<Module> {
    let path = &state::get().exe_path;
    let name = path.rsplit('\\').next().unwrap_or(path);
    by_name(name)
}

/// Whether `dll` names a PE file in the virtual install directory.
pub fn virtual_dll_path(dll: &str) -> Option<String> {
    let candidate = if dll.contains(['\\', '/', ':']) {
        dll.to_owned()
    } else {
        format!("{INSTALL_ROOT}\\{dll}")
    };
    match state::get().vfs.resolve(&candidate) {
        Resolved::Virtual(entry) if matches!(entry.node, Node::File(_)) => Some(entry.path.clone()),
        _ => None,
    }
}

/// Loads a module from the virtual file system (once) and returns its base.
pub fn load(path: &str) -> Result<u32, String> {
    let name = path
        .rsplit('\\')
        .next()
        .unwrap_or(path)
        .to_ascii_uppercase();
    if let Some(m) = by_name(&name) {
        return Ok(m.base);
    }
    let data = match state::get().vfs.resolve(path) {
        Resolved::Virtual(entry) => match &entry.node {
            Node::File(data) => data.clone(),
            Node::Dir => return Err(format!("{path} is a directory")),
        },
        other => return Err(format!("{path} is not a virtual file: {other:?}")),
    };
    let bytes = read(&data).map_err(|e| format!("{path}: {e}"))?;
    if name == super::GAME_EXE && super::bridge::enabled() {
        super::bridge::verify(&bytes)?;
    }
    let pe = PeImage::parse(&bytes).map_err(|e| format!("{path}: {e}"))?;
    let mut image = pe.map().map_err(|e| format!("{path}: {e}"))?;

    let base = allocate(pe.image_base, pe.size_of_image)?;
    if base != pe.image_base {
        log!(
            "{name}: preferred base {:#010x} unavailable, relocated to {base:#010x}",
            pe.image_base
        );
        pe.relocate(&mut image, base)
            .map_err(|e| format!("{path}: {e}"))?;
    }
    // SAFETY: `base` is a fresh RW allocation of size_of_image bytes, and
    // `image` has exactly that length.
    unsafe { std::ptr::copy_nonoverlapping(image.as_ptr(), base as usize as *mut u8, image.len()) };

    modules().push(Module {
        name: name.clone(),
        path: path.to_owned(),
        base,
        size: pe.size_of_image,
        entry: if pe.entry_rva == 0 {
            0
        } else {
            base.wrapping_add(pe.entry_rva)
        },
        exports: pe.exports.clone(),
    });
    log!(
        "mapped {name} at {base:#010x} (size {:#x}, {} imports dlls)",
        pe.size_of_image,
        pe.imports.len()
    );

    for dll in &pe.imports {
        for import in &dll.imports {
            let (target, unresolved) = match resolve_import(&name, &dll.dll, &import.name) {
                Ok(target) => (target, false),
                Err(e) => {
                    log!("unresolved {}!{} for {name}: {e}", dll.dll, import.name);
                    (0, true)
                }
            };
            let stub = stubs::make_stub(stubs::ImportInfo {
                importer: name.clone(),
                dll: dll.dll.clone(),
                name: import.name.to_string(),
                target,
                unresolved,
            })?;
            let slot = base.wrapping_add(import.iat_rva) as usize as *mut u32;
            // SAFETY: the IAT slot lies inside the mapped image (the parser
            // validated the import table against the file's sections).
            unsafe { slot.write_unaligned(stub) };
        }
    }

    protect(base, &pe.sections);
    if pe.characteristics & IMAGE_FILE_DLL != 0 && pe.entry_rva != 0 {
        let entry = base.wrapping_add(pe.entry_rva);
        log!("{name}: calling DllMain at {entry:#010x}");
        // SAFETY: the entry point of a fully mapped and linked DLL, called
        // with the documented DllMain signature.
        let ok = unsafe {
            let dll_main: extern "system" fn(u32, u32, u32) -> i32 =
                std::mem::transmute(entry as usize);
            dll_main(base, DLL_PROCESS_ATTACH, 0)
        };
        log!("{name}: DllMain returned {ok}");
        if ok == 0 {
            return Err(format!("{name}: DllMain failed"));
        }
    }
    Ok(base)
}

/// The range reserved by [`reserve`]: (base, size).
static RESERVATION: std::sync::Mutex<Option<(u32, u32)>> = std::sync::Mutex::new(None);

/// Reserves (without committing) an address range for a module loaded
/// later, so that other allocations cannot take its preferred base. Returns
/// whether the range was free.
pub fn reserve(base: u32, size: u32) -> bool {
    // SAFETY: plain reservation; the result is checked.
    let ptr = unsafe {
        VirtualAlloc(
            base as usize as *const _,
            size as usize,
            MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
    if ptr.is_null() {
        return false;
    }
    *RESERVATION.lock().unwrap_or_else(|e| e.into_inner()) = Some((base, size));
    true
}

/// Logs what occupies an address range (diagnostics for a failed
/// reservation).
pub fn log_region(base: u32, size: u32) {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    let mut at = base as usize;
    let end = at.saturating_add(size as usize);
    while at < end {
        // SAFETY: VirtualQuery only reads the address space layout.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        let n = unsafe {
            VirtualQuery(
                at as *const _,
                &mut info,
                size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if n == 0 {
            break;
        }
        log!(
            "  {:#010x}+{:#x}: state {:#x} type {:#x} allocation base {:#010x}",
            info.BaseAddress as usize,
            info.RegionSize,
            info.State,
            info.Type,
            info.AllocationBase as usize
        );
        at = (info.BaseAddress as usize).saturating_add(info.RegionSize.max(0x1000));
    }
}

/// Whether `base..base + size` lies in the range [`reserve`] took.
fn is_reserved(base: u32, size: u32) -> bool {
    RESERVATION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some_and(|(b, s)| base == b && size <= s)
}

fn read(data: &FileData) -> std::io::Result<Vec<u8>> {
    state::read_all(data)
}

fn allocate(preferred: u32, size: u32) -> Result<u32, String> {
    let size_u32 = size;
    let size = usize::try_from(size).map_err(|_| "image too large")?;
    // Committing inside the range reserved earlier (see `reserve`) keeps
    // the preferred base even if other threads have allocated since.
    let mut ptr = std::ptr::null_mut();
    if is_reserved(preferred, size_u32) {
        // SAFETY: commits pages of our own reservation.
        ptr = unsafe {
            VirtualAlloc(
                preferred as usize as *const _,
                size,
                MEM_COMMIT,
                PAGE_READWRITE,
            )
        };
    }
    if ptr.is_null() {
        // SAFETY: as above.
        ptr = unsafe {
            VirtualAlloc(
                preferred as usize as *const _,
                size,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        };
    }
    if ptr.is_null() {
        // SAFETY: as above.
        ptr = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                size,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        };
    }
    if ptr.is_null() {
        return Err(format!("cannot allocate {size:#x} bytes for an image"));
    }
    u32::try_from(ptr as usize).map_err(|_| "image above 4 GiB".into())
}

/// Code stays writable: 1999 code (blitters, protection) may patch itself.
fn protect(base: u32, sections: &[Section]) {
    for section in sections.iter().filter(|s| s.is_executable()) {
        let address = base.wrapping_add(section.virtual_address) as usize;
        let size = usize::try_from(section.mapped_size()).unwrap_or(0);
        let mut old = 0u32;
        // SAFETY: the range lies inside the image allocation.
        unsafe {
            VirtualProtect(address as *const _, size, PAGE_EXECUTE_READWRITE, &mut old);
            FlushInstructionCache(GetCurrentProcess(), address as *const _, size);
        }
    }
}

/// Finds the address an import should call.
pub fn resolve_import(importer: &str, dll: &str, name: &ImportName) -> Result<u32, String> {
    let label = name.to_string();
    if let Some(address) = hle::lookup(dll, &label) {
        return Ok(address);
    }
    if let Some(path) = virtual_dll_path(dll) {
        let base = load(&path)?;
        return export_address(importer, base, name);
    }
    let dll_c = CString::new(dll).map_err(|_| "NUL in DLL name")?;
    // SAFETY: valid C string.
    let module = unsafe { LoadLibraryA(dll_c.as_ptr().cast()) };
    if module.is_null() {
        return Err(format!("LoadLibraryA({dll}) failed"));
    }
    let proc = match name {
        ImportName::Name { name, .. } => {
            let name_c = CString::new(name.as_str()).map_err(|_| "NUL in import name")?;
            // SAFETY: valid module handle and C string.
            unsafe { GetProcAddress(module, name_c.as_ptr().cast()) }
        }
        // SAFETY: ordinal lookups pass the ordinal in the low word.
        ImportName::Ordinal(n) => unsafe { GetProcAddress(module, usize::from(*n) as *const u8) },
    };
    let proc = proc.ok_or_else(|| format!("{dll} has no export {label}"))?;
    u32::try_from(proc as usize).map_err(|_| "export above 4 GiB".into())
}

/// Address of an export of a manually mapped module (forwarders followed).
pub fn export_address(importer: &str, base: u32, name: &ImportName) -> Result<u32, String> {
    let module = by_base(base).ok_or("unknown module base")?;
    let export = match name {
        ImportName::Name { name, .. } => module
            .exports
            .iter()
            .find(|e| e.name.as_deref() == Some(name.as_str())),
        ImportName::Ordinal(n) => module.exports.iter().find(|e| e.ordinal == u32::from(*n)),
    }
    .ok_or_else(|| format!("{} has no export {name}", module.name))?;
    match &export.forwarder {
        Some(forward) => {
            let (dll, func) = forward.split_once('.').ok_or("malformed forwarder")?;
            let target = match func.strip_prefix('#') {
                Some(n) => ImportName::Ordinal(n.parse().map_err(|_| "bad forwarder ordinal")?),
                None => ImportName::Name {
                    hint: 0,
                    name: func.to_owned(),
                },
            };
            resolve_import(importer, &format!("{dll}.dll"), &target)
        }
        None => Ok(base.wrapping_add(export.rva)),
    }
}
