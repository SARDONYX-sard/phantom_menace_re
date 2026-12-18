//! Manual mapping of the game executable and its bundled DLLs.

use std::ffi::CString;
use std::sync::Mutex;

use pmre_pe::{Export, ImportName, PeImage, Section};
use pmre_vfs::{FileData, INSTALL_ROOT, Node, Resolved};
use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE, PAGE_READWRITE, VirtualAlloc,
    VirtualFree, VirtualProtect,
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
    modules().first().cloned()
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

/// Reserves (without committing) an address range. Returns the reservation
/// or null if the range is taken.
pub fn reserve(base: u32, size: u32) -> usize {
    // SAFETY: plain reservation; the result is checked by the caller.
    unsafe {
        VirtualAlloc(
            base as usize as *const _,
            size as usize,
            MEM_RESERVE,
            PAGE_READWRITE,
        ) as usize
    }
}

/// Releases a range returned by [`reserve`].
pub fn release_reservation(reservation: usize) {
    if reservation != 0 {
        // SAFETY: the reservation was made by `reserve` and is not in use.
        unsafe { VirtualFree(reservation as *mut _, 0, MEM_RELEASE) };
    }
}

fn read(data: &FileData) -> std::io::Result<Vec<u8>> {
    state::read_all(data)
}

fn allocate(preferred: u32, size: u32) -> Result<u32, String> {
    let size = usize::try_from(size).map_err(|_| "image too large")?;
    // SAFETY: plain allocations; results are checked for null.
    let mut ptr = unsafe {
        VirtualAlloc(
            preferred as usize as *const _,
            size,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        )
    };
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
