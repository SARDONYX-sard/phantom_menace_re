//! Master volume for everything the game plays.
//!
//! The game (through MSS and Bink) uses the system's real DirectSound. We
//! hand out the real objects but give each one a copy of its vtable with a
//! few methods replaced: every secondary buffer is created with volume
//! control, and the volume it gets is the game's own volume plus the
//! loader's master attenuation. `GetVolume` reports the game's value back,
//! so the game never sees the difference.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{LazyLock, Mutex};

use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryA};

use super::log::log;
use super::surface::{rd, wr};

const DSBCAPS_PRIMARYBUFFER: u32 = 0x1;
const DSBCAPS_CTRLVOLUME: u32 = 0x80;
const DSBVOLUME_MIN: i32 = -10000;
const DSERR_GENERIC: u32 = 0x8000_4005;

// Method slots.
const DS_CREATE_SOUND_BUFFER: usize = 3;
const DS_DUPLICATE_SOUND_BUFFER: usize = 5;
const DS_METHODS: usize = 12; // IDirectSound8
const BUF_RELEASE: usize = 2;
const BUF_GET_VOLUME: usize = 6;
const BUF_SET_VOLUME: usize = 15;
const BUF_METHODS: usize = 24; // IDirectSoundBuffer8

/// Master volume in percent (0-100).
static MASTER: AtomicU32 = AtomicU32::new(30);

/// Original vtable -> patched copy, and the patched copy's original methods.
struct Patched {
    copies: HashMap<usize, usize>,
    originals: HashMap<usize, Vec<usize>>,
}

static PATCHED: LazyLock<Mutex<Patched>> = LazyLock::new(|| {
    Mutex::new(Patched {
        copies: HashMap::new(),
        originals: HashMap::new(),
    })
});

/// Live secondary buffers and the volume the game last set on each.
static BUFFERS: LazyLock<Mutex<HashMap<u32, i32>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

type CreateFn = unsafe extern "system" fn(u32, u32, u32) -> u32;
type CreateBufferFn = unsafe extern "system" fn(u32, u32, u32, u32) -> u32;
type DuplicateFn = unsafe extern "system" fn(u32, u32, u32) -> u32;
type ReleaseFn = unsafe extern "system" fn(u32) -> u32;
type GetVolumeFn = unsafe extern "system" fn(u32, u32) -> u32;
type SetVolumeFn = unsafe extern "system" fn(u32, i32) -> u32;

pub fn master() -> u32 {
    MASTER.load(Ordering::Relaxed)
}

/// Sets the master volume and applies it to every live buffer.
pub fn set_master(percent: u32) {
    let percent = percent.min(100);
    if MASTER.swap(percent, Ordering::Relaxed) == percent {
        return;
    }
    let buffers = BUFFERS.lock().unwrap_or_else(|e| e.into_inner());
    for (&buffer, &volume) in buffers.iter() {
        apply(buffer, volume);
    }
}

/// Master attenuation in hundredths of a decibel.
fn attenuation() -> i32 {
    let percent = master();
    if percent == 0 {
        return DSBVOLUME_MIN;
    }
    let db100 = 2000.0 * (f64::from(percent) / 100.0).log10();
    db100.round().max(f64::from(DSBVOLUME_MIN)) as i32
}

/// Original method `slot` of the object `this`.
fn original(this: u32, slot: usize) -> Option<usize> {
    // SAFETY: `this` is a live COM object; its first word is its vtable.
    let vtbl = unsafe { rd(this as usize as *const u8, 0) } as usize;
    let patched = PATCHED.lock().unwrap_or_else(|e| e.into_inner());
    patched.originals.get(&vtbl).and_then(|m| m.get(slot).copied())
}

/// Points `this` at a copy of its vtable with `hooks` replaced.
fn patch(this: u32, methods: usize, hooks: &[(usize, usize)]) {
    let object = this as usize as *mut u8;
    // SAFETY: `this` is a live COM object; its first word is its vtable.
    let vtbl = unsafe { rd(object, 0) } as usize;
    let mut patched = PATCHED.lock().unwrap_or_else(|e| e.into_inner());
    if patched.originals.contains_key(&vtbl) {
        return; // already ours
    }
    let copy = match patched.copies.get(&vtbl) {
        Some(&copy) => copy,
        None => {
            // Slot -1 (the RTTI locator of C++ objects) is copied too.
            let words: Vec<u32> = (0..=methods)
                .map(|i| {
                    // SAFETY: a vtable holds `methods` entries after its
                    // locator word.
                    unsafe { rd(vtbl.wrapping_sub(4) as *const u8, i.saturating_mul(4)) }
                })
                .collect();
            let mut table = words.clone();
            for &(slot, hook) in hooks {
                table[slot.saturating_add(1)] = hook as u32;
            }
            let table = Box::leak(table.into_boxed_slice());
            let copy = (table.as_ptr() as usize).wrapping_add(4);
            let originals = words[1..].iter().map(|&w| w as usize).collect();
            patched.copies.insert(vtbl, copy);
            patched.originals.insert(copy, originals);
            copy
        }
    };
    // SAFETY: the object's vtable word is writable memory of the object.
    unsafe { wr(object, 0, copy as u32) };
}

fn apply(buffer: u32, volume: i32) {
    let Some(set) = original(buffer, BUF_SET_VOLUME) else {
        return;
    };
    let total = volume.saturating_add(attenuation()).max(DSBVOLUME_MIN);
    // SAFETY: the original SetVolume of a live buffer.
    unsafe { std::mem::transmute::<usize, SetVolumeFn>(set)(buffer, total) };
}

fn track(buffer: u32) {
    patch(
        buffer,
        BUF_METHODS,
        &[
            (BUF_RELEASE, buffer_release as *const () as usize),
            (BUF_GET_VOLUME, buffer_get_volume as *const () as usize),
            (BUF_SET_VOLUME, buffer_set_volume as *const () as usize),
        ],
    );
    BUFFERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(buffer, 0);
    apply(buffer, 0);
}

pub unsafe extern "system" fn direct_sound_create(guid: u32, out: u32, outer: u32) -> u32 {
    // SAFETY: plain system DLL lookups with NUL-terminated names.
    let real = unsafe {
        let module = LoadLibraryA(c"dsound.dll".as_ptr().cast());
        GetProcAddress(module, c"DirectSoundCreate".as_ptr().cast())
    };
    let Some(real) = real else {
        log!("DirectSoundCreate: dsound.dll not available");
        return DSERR_GENERIC;
    };
    // SAFETY: the real DirectSoundCreate with the game's arguments.
    let hr = unsafe { std::mem::transmute::<unsafe extern "system" fn() -> isize, CreateFn>(real)(guid, out, outer) };
    if hr == 0 && out != 0 {
        // SAFETY: on success `out` holds the new object.
        let ds = unsafe { rd(out as usize as *const u8, 0) };
        patch(
            ds,
            DS_METHODS,
            &[
                (DS_CREATE_SOUND_BUFFER, create_sound_buffer as *const () as usize),
                (DS_DUPLICATE_SOUND_BUFFER, duplicate_sound_buffer as *const () as usize),
            ],
        );
        log!("DirectSoundCreate -> {ds:#010x}, master volume {}%", master());
    }
    hr
}

unsafe extern "system" fn create_sound_buffer(this: u32, desc: u32, out: u32, outer: u32) -> u32 {
    let Some(f) = original(this, DS_CREATE_SOUND_BUFFER) else {
        return DSERR_GENERIC;
    };
    // SAFETY: the original method of a live object.
    let f = unsafe { std::mem::transmute::<usize, CreateBufferFn>(f) };
    if desc == 0 {
        // SAFETY: as above.
        return unsafe { f(this, desc, out, outer) };
    }
    // DSBUFFERDESC: dwSize, dwFlags, ...; copy it so the game's stays as is.
    let desc_ptr = desc as usize as *const u8;
    // SAFETY: the game passes a valid DSBUFFERDESC.
    let size = (unsafe { rd(desc_ptr, 0) } as usize).clamp(8, 64);
    let mut copy = vec![0u8; size];
    // SAFETY: `size` bytes of the descriptor are readable.
    unsafe { std::ptr::copy_nonoverlapping(desc_ptr, copy.as_mut_ptr(), size) };
    // SAFETY: `copy` holds at least 8 bytes.
    let flags = unsafe { rd(copy.as_ptr(), 4) };
    let secondary = flags & DSBCAPS_PRIMARYBUFFER == 0;
    if secondary {
        // SAFETY: as above.
        unsafe { wr(copy.as_mut_ptr(), 4, flags | DSBCAPS_CTRLVOLUME) };
    }
    // SAFETY: the original method with a valid descriptor copy.
    let hr = unsafe { f(this, copy.as_ptr() as u32, out, outer) };
    if hr == 0 && secondary && out != 0 {
        // SAFETY: on success `out` holds the new buffer.
        track(unsafe { rd(out as usize as *const u8, 0) });
    }
    hr
}

unsafe extern "system" fn duplicate_sound_buffer(this: u32, source: u32, out: u32) -> u32 {
    let Some(f) = original(this, DS_DUPLICATE_SOUND_BUFFER) else {
        return DSERR_GENERIC;
    };
    // SAFETY: the original method of a live object.
    let hr = unsafe { std::mem::transmute::<usize, DuplicateFn>(f)(this, source, out) };
    if hr == 0 && out != 0 {
        // SAFETY: on success `out` holds the duplicate.
        let buffer = unsafe { rd(out as usize as *const u8, 0) };
        let volume = BUFFERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&source)
            .copied()
            .unwrap_or(0);
        track(buffer);
        BUFFERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(buffer, volume);
        apply(buffer, volume);
    }
    hr
}

unsafe extern "system" fn buffer_release(this: u32) -> u32 {
    let Some(f) = original(this, BUF_RELEASE) else {
        return 0;
    };
    // Held across the call so `set_master` never touches a freed buffer.
    let mut buffers = BUFFERS.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: the original method of a live object.
    let count = unsafe { std::mem::transmute::<usize, ReleaseFn>(f)(this) };
    if count == 0 {
        buffers.remove(&this);
    }
    count
}

unsafe extern "system" fn buffer_get_volume(this: u32, out: u32) -> u32 {
    if out == 0 {
        let Some(f) = original(this, BUF_GET_VOLUME) else {
            return DSERR_GENERIC;
        };
        // SAFETY: the original method reports the invalid argument.
        return unsafe { std::mem::transmute::<usize, GetVolumeFn>(f)(this, out) };
    }
    let volume = BUFFERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&this)
        .copied()
        .unwrap_or(0);
    // SAFETY: the game passes a writable LONG.
    unsafe { wr(out as usize as *mut u8, 0, volume as u32) };
    0
}

unsafe extern "system" fn buffer_set_volume(this: u32, volume: i32) -> u32 {
    let volume = volume.clamp(DSBVOLUME_MIN, 0);
    BUFFERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(this, volume);
    apply(this, volume);
    0
}
