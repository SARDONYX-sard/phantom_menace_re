//! Master volume for everything the game plays.
//!
//! The game (through MSS and Bink) uses the system's real DirectSound. We
//! hand out the real objects but give each one a copy of its vtable with a
//! few methods replaced: every secondary buffer is created with volume
//! control, and the volume it gets is the game's own volume plus the
//! loader's master attenuation. `GetVolume` reports the game's value back,
//! so the game never sees the difference.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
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
const BUF_GET_FORMAT: usize = 5;
const BUF_SET_VOLUME: usize = 15;
const BUF_UNLOCK: usize = 19;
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
type GetFormatFn = unsafe extern "system" fn(u32, u32, u32, u32) -> u32;
type UnlockFn = unsafe extern "system" fn(u32, u32, u32, u32, u32) -> u32;

/// Primary buffers the game writes to directly (they have no volume
/// control, so their samples are scaled as they are unlocked).
static PRIMARIES: LazyLock<Mutex<HashSet<u32>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// Whether all sound is muted.
static MUTED: AtomicBool = AtomicBool::new(false);
/// The game is paused: every buffer is silent.
static PAUSED: AtomicBool = AtomicBool::new(false);

pub fn master() -> u32 {
    MASTER.load(Ordering::Relaxed)
}

/// Sets the master volume and mute and applies them to every live buffer.
pub fn set_master(percent: u32, muted: bool) {
    let percent = percent.min(100);
    let old_percent = MASTER.swap(percent, Ordering::Relaxed);
    let old_muted = MUTED.swap(muted, Ordering::Relaxed);
    if old_percent == percent && old_muted == muted {
        return;
    }
    let buffers = BUFFERS.lock().unwrap_or_else(|e| e.into_inner());
    for (&buffer, &volume) in buffers.iter() {
        apply(buffer, volume);
    }
}

/// Silences every buffer while the game is paused (MSS keeps looping its
/// mixing buffer), without touching the user's volume.
pub fn set_paused(paused: bool) {
    if PAUSED.swap(paused, Ordering::Relaxed) == paused {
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
    if percent == 0 || MUTED.load(Ordering::Relaxed) || PAUSED.load(Ordering::Relaxed) {
        return DSBVOLUME_MIN;
    }
    // Amplitude follows the square of the slider, closer to how loudness
    // is heard than a linear amplitude (30% is about -21 dB).
    let db100 = 4000.0 * (f64::from(percent) / 100.0).log10();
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
    let hr = unsafe { std::mem::transmute::<usize, SetVolumeFn>(set)(buffer, total) };
    super::com::trace!("dsound: buffer {buffer:#x} volume {volume} -> {total} ({hr:#x})");
}

fn patch_buffer(buffer: u32) {
    patch(
        buffer,
        BUF_METHODS,
        &[
            (BUF_RELEASE, buffer_release as *const () as usize),
            (BUF_GET_VOLUME, buffer_get_volume as *const () as usize),
            (BUF_SET_VOLUME, buffer_set_volume as *const () as usize),
            (BUF_UNLOCK, buffer_unlock as *const () as usize),
        ],
    );
}

fn track(buffer: u32) {
    patch_buffer(buffer);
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
    if hr == 0 && out != 0 {
        // SAFETY: on success `out` holds the new buffer.
        let buffer = unsafe { rd(out as usize as *const u8, 0) };
        if secondary {
            track(buffer);
        } else {
            patch_buffer(buffer);
            PRIMARIES
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(buffer);
        }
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
        PRIMARIES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&this);
    }
    count
}

fn is_primary(buffer: u32) -> bool {
    PRIMARIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&buffer)
}

unsafe extern "system" fn buffer_get_volume(this: u32, out: u32) -> u32 {
    if out == 0 || is_primary(this) {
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
    if is_primary(this) {
        let Some(f) = original(this, BUF_SET_VOLUME) else {
            return DSERR_GENERIC;
        };
        // SAFETY: the original method of a live object.
        return unsafe { std::mem::transmute::<usize, SetVolumeFn>(f)(this, volume) };
    }
    let volume = volume.clamp(DSBVOLUME_MIN, 0);
    BUFFERS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(this, volume);
    apply(this, volume);
    0
}

/// Scales what the game wrote into a primary buffer before it is played.
unsafe extern "system" fn buffer_unlock(this: u32, p1: u32, n1: u32, p2: u32, n2: u32) -> u32 {
    if is_primary(this) {
        super::com::trace!("dsound: primary {this:#x} unlock {n1}+{n2} bytes");
        let gain = if MUTED.load(Ordering::Relaxed) {
            0.0
        } else {
            10f32.powf(attenuation() as f32 / 2000.0)
        };
        if gain < 0.999 {
            // SAFETY: the game passes back the regions Lock gave it.
            unsafe { scale_primary(this, gain, &[(p1, n1), (p2, n2)]) };
        }
    }
    let Some(f) = original(this, BUF_UNLOCK) else {
        return DSERR_GENERIC;
    };
    // SAFETY: the original method of a live object.
    unsafe { std::mem::transmute::<usize, UnlockFn>(f)(this, p1, n1, p2, n2) }
}

/// # Safety
/// Each region must be writable memory of the buffer.
unsafe fn scale_primary(buffer: u32, gain: f32, regions: &[(u32, u32)]) {
    let Some(get_format) = original(buffer, BUF_GET_FORMAT) else {
        return;
    };
    let mut format = [0u8; 64];
    // SAFETY: GetFormat writes at most the given size.
    let hr = unsafe {
        std::mem::transmute::<usize, GetFormatFn>(get_format)(
            buffer,
            format.as_mut_ptr() as u32,
            format.len() as u32,
            0,
        )
    };
    if hr != 0 {
        return;
    }
    let bits = u16::from_le_bytes([format[14], format[15]]);
    for &(ptr, len) in regions {
        if ptr == 0 || len == 0 {
            continue;
        }
        // SAFETY: per the contract above.
        let bytes = unsafe { std::slice::from_raw_parts_mut(ptr as usize as *mut u8, len as usize) };
        match bits {
            16 => {
                for sample in bytes.as_chunks_mut::<2>().0 {
                    let v = f32::from(i16::from_le_bytes(*sample)) * gain;
                    *sample = (v as i16).to_le_bytes();
                }
            }
            8 => {
                for sample in bytes.iter_mut() {
                    let v = (f32::from(*sample) - 128.0) * gain + 128.0;
                    *sample = v as u8;
                }
            }
            _ => {}
        }
    }
}
