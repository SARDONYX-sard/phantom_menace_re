//! DirectInput (`IDirectInputA`, `IDirectInputDevice(2)A`) for the system
//! keyboard and mouse, fed from the launcher window (see [`super::input`]).
//! The real DirectInput would read the desktop's devices only while the
//! game's own, hidden, window has the focus.

use std::ffi::c_void;
use std::sync::Mutex;

use super::com::{
    self, E_INVALIDARG, E_NOINTERFACE, Guid, Iface, S_OK, Vtable, trace, unimplemented_method,
    vtable,
};
use super::input::{self, Device as Kind};
use super::log::log;
use super::surface::{rd, wr};

const DIERR_DEVICENOTREG: i32 = 0x8004_0154_u32 as i32;
const DIERR_UNSUPPORTED: i32 = com::E_NOTIMPL;
const DIERR_NOTFOUND: i32 = 0x8007_0002_u32 as i32;
/// `DI_BUFFEROVERFLOW` is a success code; never reported here.
const DIGDD_PEEK: u32 = 1;
const DIPROP_BUFFERSIZE: usize = 1;

const GUID_SYS_MOUSE: Guid = Guid::new(
    0x6F1D_2B60,
    0xD5A0,
    0x11CF,
    [0xBF, 0xC7, 0x44, 0x45, 0x53, 0x54, 0x00, 0x00],
);
const GUID_SYS_KEYBOARD: Guid = Guid::new(
    0x6F1D_2B61,
    0xD5A0,
    0x11CF,
    [0xBF, 0xC7, 0x44, 0x45, 0x53, 0x54, 0x00, 0x00],
);
const IID_DEVICE_A: Guid = Guid::new(
    0x5944_E680,
    0xC92E,
    0x11CF,
    [0xBF, 0xC7, 0x44, 0x45, 0x53, 0x54, 0x00, 0x00],
);
const IID_DEVICE2_A: Guid = Guid::new(
    0x5944_E682,
    0xC92E,
    0x11CF,
    [0xBF, 0xC7, 0x44, 0x45, 0x53, 0x54, 0x00, 0x00],
);

// ---------------------------------------------------------------------------
// IDirectInputA

pub struct DirectInput;

static DI_VTBL: Vtable = vtable![
    di_query_interface,
    di_add_ref,
    di_release,
    di_create_device,
    di_enum_devices,
    di_get_device_status,
    di_run_control_panel,
    di_initialize,
];

type DiThis = *mut Iface<DirectInput>;

/// Replacement for `DirectInputCreateA`.
pub unsafe extern "system" fn direct_input_create_a(
    _instance: usize,
    version: u32,
    out: *mut *mut c_void,
    _outer: usize,
) -> i32 {
    log!("DirectInputCreateA(version {version:#x}): keyboard and mouse from the window");
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null.
    unsafe { com::write_out(out, Iface::create(&DI_VTBL, DirectInput)) };
    S_OK
}

unsafe extern "system" fn di_query_interface(
    this: DiThis,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: the game passes a GUID pointer.
    let iid = unsafe { Guid::read(riid) };
    log!(
        "IDirectInputA::QueryInterface({}) -> self",
        iid.map_or_else(|| "null".into(), |g| g.to_string())
    );
    // SAFETY: `this` is live; out parameter from the game.
    unsafe {
        (*this).add_ref();
        com::write_out(out, this);
    }
    S_OK
}

unsafe extern "system" fn di_add_ref(this: DiThis) -> u32 {
    // SAFETY: `this` is live.
    unsafe { &*this }.add_ref()
}

unsafe extern "system" fn di_release(this: DiThis) -> u32 {
    // SAFETY: the game gives up one of its references.
    unsafe { Iface::release(this) }
}

unsafe extern "system" fn di_create_device(
    _this: DiThis,
    guid: *const Guid,
    out: *mut *mut c_void,
    _outer: usize,
) -> i32 {
    // SAFETY: the game passes a GUID pointer.
    let guid = unsafe { Guid::read(guid) };
    let kind = match guid {
        Some(g) if g == GUID_SYS_KEYBOARD => Kind::Keyboard,
        Some(g) if g == GUID_SYS_MOUSE => Kind::Mouse,
        other => {
            log!(
                "IDirectInputA::CreateDevice({}) not available",
                other.map_or_else(|| "null".into(), |g| g.to_string())
            );
            // SAFETY: out parameter from the game.
            unsafe { com::write_out::<c_void>(out, std::ptr::null_mut()) };
            return DIERR_DEVICENOTREG;
        }
    };
    log!("IDirectInputA::CreateDevice({kind:?})");
    let device = Iface::create(
        &DEVICE_VTBL,
        Device {
            kind,
            settings: Mutex::new(Settings { buffer_size: 0 }),
        },
    );
    // SAFETY: out parameter from the game.
    unsafe { com::write_out(out, device) };
    S_OK
}

unsafe extern "system" fn di_enum_devices(
    _this: DiThis,
    kind: u32,
    _callback: usize,
    _context: usize,
    flags: u32,
) -> i32 {
    log!("IDirectInputA::EnumDevices(type {kind}, flags {flags:#x}): none listed");
    S_OK
}

unsafe extern "system" fn di_get_device_status(_this: DiThis, guid: *const Guid) -> i32 {
    // SAFETY: the game passes a GUID pointer.
    match unsafe { Guid::read(guid) } {
        Some(g) if g == GUID_SYS_KEYBOARD || g == GUID_SYS_MOUSE => S_OK,
        _ => DIERR_DEVICENOTREG,
    }
}

unimplemented_method!(
    di_run_control_panel,
    "IDirectInputA::RunControlPanel",
    S_OK,
    hwnd,
    flags
);

unsafe extern "system" fn di_initialize(_this: DiThis, _instance: usize, _version: u32) -> i32 {
    S_OK
}

// ---------------------------------------------------------------------------
// IDirectInputDevice2A

pub struct Device {
    kind: Kind,
    settings: Mutex<Settings>,
}

struct Settings {
    buffer_size: u32,
}

static DEVICE_VTBL: Vtable = vtable![
    dev_query_interface,
    dev_add_ref,
    dev_release,
    dev_get_capabilities,
    dev_enum_objects,
    dev_get_property,
    dev_set_property,
    dev_acquire,
    dev_unacquire,
    dev_get_device_state,
    dev_get_device_data,
    dev_set_data_format,
    dev_set_event_notification,
    dev_set_cooperative_level,
    dev_get_object_info,
    dev_get_device_info,
    dev_run_control_panel,
    dev_initialize,
    dev_create_effect,
    dev_enum_effects,
    dev_get_effect_info,
    dev_get_force_feedback_state,
    dev_send_force_feedback_command,
    dev_enum_created_effect_objects,
    dev_escape,
    dev_poll,
    dev_send_device_data,
];

type DevThis = *mut Iface<Device>;

/// # Safety
/// `this` must be a live device interface the game holds.
unsafe fn dev<'a>(this: DevThis) -> &'a Iface<Device> {
    // SAFETY: per the contract above.
    unsafe { &*this }
}

unsafe extern "system" fn dev_query_interface(
    this: DevThis,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: the game passes a GUID pointer.
    let iid = unsafe { Guid::read(riid) };
    if iid == Some(IID_DEVICE_A)
        || iid == Some(IID_DEVICE2_A)
        || iid == Some(super::surface::IID_UNKNOWN)
    {
        // SAFETY: `this` is live; out parameter from the game.
        unsafe {
            dev(this).add_ref();
            com::write_out(out, this);
        }
        return S_OK;
    }
    log!(
        "IDirectInputDevice::QueryInterface({}) unsupported",
        iid.map_or_else(|| "null".into(), |g| g.to_string())
    );
    // SAFETY: out parameter from the game.
    unsafe { com::write_out::<c_void>(out, std::ptr::null_mut()) };
    E_NOINTERFACE
}

unsafe extern "system" fn dev_add_ref(this: DevThis) -> u32 {
    // SAFETY: `this` is live.
    unsafe { dev(this) }.add_ref()
}

unsafe extern "system" fn dev_release(this: DevThis) -> u32 {
    // SAFETY: the game gives up one of its references.
    unsafe { Iface::release(this) }
}

unsafe extern "system" fn dev_get_capabilities(this: DevThis, caps: *mut u8) -> i32 {
    if caps.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` is live.
    let kind = unsafe { dev(this) }.inner.kind;
    // DIDEVCAPS: dwSize, dwFlags, dwDevType, dwAxes, dwButtons, dwPOVs.
    let (dev_type, axes, buttons) = match kind {
        Kind::Mouse => (0x0000_0212, 3, 3),
        Kind::Keyboard => (0x0000_0403, 0, 128),
    };
    // SAFETY: the game passes a DIDEVCAPS with dwSize set (at least 24 bytes).
    unsafe {
        wr(caps, 4, 1); // DIDC_ATTACHED
        wr(caps, 8, dev_type);
        wr(caps, 12, axes);
        wr(caps, 16, buttons);
        wr(caps, 20, 0);
    }
    S_OK
}

unimplemented_method!(
    dev_enum_objects,
    "IDirectInputDevice::EnumObjects",
    S_OK,
    callback,
    context,
    flags
);

unsafe extern "system" fn dev_get_property(this: DevThis, property: usize, header: *mut u8) -> i32 {
    if property == DIPROP_BUFFERSIZE && !header.is_null() {
        // SAFETY: `this` is live; DIPROPDWORD has dwData at offset 16.
        unsafe {
            let size = dev(this)
                .inner
                .settings
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .buffer_size;
            wr(header, 16, size);
        }
        return S_OK;
    }
    trace!("IDirectInputDevice::GetProperty({property}) unsupported");
    DIERR_UNSUPPORTED
}

unsafe extern "system" fn dev_set_property(
    this: DevThis,
    property: usize,
    header: *const u8,
) -> i32 {
    if property == DIPROP_BUFFERSIZE && !header.is_null() {
        // SAFETY: DIPROPDWORD has dwData at offset 16.
        let size = unsafe { rd(header, 16) };
        // SAFETY: `this` is live.
        unsafe { dev(this) }
            .inner
            .settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .buffer_size = size;
        trace!("IDirectInputDevice::SetProperty(BUFFERSIZE, {size})");
        return S_OK;
    }
    trace!("IDirectInputDevice::SetProperty({property}) accepted");
    S_OK
}

unsafe extern "system" fn dev_acquire(_this: DevThis) -> i32 {
    S_OK
}

unsafe extern "system" fn dev_unacquire(_this: DevThis) -> i32 {
    S_OK
}

/// First mouse reads, logged once each.
static MOUSE_STATE_SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static MOUSE_DATA_SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

unsafe extern "system" fn dev_get_device_state(this: DevThis, size: u32, data: *mut u8) -> i32 {
    if data.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` is live.
    let kind = unsafe { dev(this) }.inner.kind;
    let size = size as usize;
    match kind {
        Kind::Keyboard => {
            let keys = input::keyboard_state();
            // SAFETY: the game passes `size` writable bytes.
            unsafe { std::ptr::copy_nonoverlapping(keys.as_ptr(), data, size.min(keys.len())) };
        }
        Kind::Mouse => {
            if !MOUSE_STATE_SEEN.swap(true, std::sync::atomic::Ordering::Relaxed) {
                log!("DirectInput: the game reads the mouse state ({size} bytes)");
            }
            let (motion, buttons) = input::take_mouse_state();
            // DIMOUSESTATE (16 bytes) or DIMOUSESTATE2 (20 bytes).
            let mut state = [0u8; 20];
            for (i, m) in motion.iter().enumerate() {
                if let Some(slot) = state.as_chunks_mut::<4>().0.get_mut(i) {
                    slot.copy_from_slice(&m.to_le_bytes());
                }
            }
            for (i, down) in buttons.iter().enumerate() {
                if let Some(slot) = state.get_mut(12usize.saturating_add(i)) {
                    *slot = if *down { 0x80 } else { 0 };
                }
            }
            // SAFETY: the game passes `size` writable bytes.
            unsafe { std::ptr::copy_nonoverlapping(state.as_ptr(), data, size.min(state.len())) };
        }
    }
    S_OK
}

unsafe extern "system" fn dev_get_device_data(
    this: DevThis,
    object_size: u32,
    data: *mut u8,
    in_out: *mut u32,
    flags: u32,
) -> i32 {
    if in_out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` is live.
    let kind = unsafe { dev(this) }.inner.kind;
    // SAFETY: in/out count from the game.
    let max = unsafe { in_out.read_unaligned() } as usize;
    let peek = flags & DIGDD_PEEK != 0;
    if data.is_null() {
        // Count (and with max = INFINITE and no PEEK, flush) the buffer.
        let n = input::pending(kind);
        if !peek {
            input::take_events(kind, max, false);
        }
        // SAFETY: as above.
        unsafe { in_out.write_unaligned(n.min(max) as u32) };
        return S_OK;
    }
    if kind == Kind::Mouse && !MOUSE_DATA_SEEN.swap(true, std::sync::atomic::Ordering::Relaxed) {
        log!("DirectInput: the game reads buffered mouse data");
    }
    let events = input::take_events(kind, max, peek);
    let stride = (object_size as usize).max(16);
    for (i, e) in events.iter().enumerate() {
        // SAFETY: the game passes room for `max` objects of `object_size`.
        unsafe {
            let p = data.add(i.saturating_mul(stride));
            wr(p, 0, e.offset);
            wr(p, 4, e.data);
            wr(p, 8, e.time);
            wr(p, 12, e.sequence);
        }
    }
    // SAFETY: as above.
    unsafe { in_out.write_unaligned(events.len() as u32) };
    S_OK
}

unsafe extern "system" fn dev_set_data_format(this: DevThis, format: *const u8) -> i32 {
    if format.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: DIDATAFORMAT has dwDataSize at offset 12.
    let size = unsafe { rd(format, 12) };
    // SAFETY: `this` is live.
    log!(
        "IDirectInputDevice::SetDataFormat({:?}, {size} bytes)",
        unsafe { dev(this) }.inner.kind
    );
    S_OK
}

unsafe extern "system" fn dev_set_event_notification(_this: DevThis, _event: usize) -> i32 {
    S_OK
}

unsafe extern "system" fn dev_set_cooperative_level(
    _this: DevThis,
    _hwnd: usize,
    flags: u32,
) -> i32 {
    trace!("IDirectInputDevice::SetCooperativeLevel(flags {flags:#x})");
    S_OK
}

unimplemented_method!(
    dev_get_object_info,
    "IDirectInputDevice::GetObjectInfo",
    DIERR_NOTFOUND,
    info,
    object,
    how
);
unimplemented_method!(
    dev_get_device_info,
    "IDirectInputDevice::GetDeviceInfo",
    DIERR_UNSUPPORTED,
    info
);
unimplemented_method!(
    dev_run_control_panel,
    "IDirectInputDevice::RunControlPanel",
    S_OK,
    hwnd,
    flags
);

unsafe extern "system" fn dev_initialize(
    _this: DevThis,
    _instance: usize,
    _version: u32,
    _guid: usize,
) -> i32 {
    S_OK
}

unimplemented_method!(
    dev_create_effect,
    "IDirectInputDevice2::CreateEffect",
    DIERR_UNSUPPORTED,
    guid,
    effect,
    out,
    outer
);
unimplemented_method!(
    dev_enum_effects,
    "IDirectInputDevice2::EnumEffects",
    S_OK,
    callback,
    context,
    kind
);
unimplemented_method!(
    dev_get_effect_info,
    "IDirectInputDevice2::GetEffectInfo",
    DIERR_UNSUPPORTED,
    info,
    guid
);
unimplemented_method!(
    dev_get_force_feedback_state,
    "IDirectInputDevice2::GetForceFeedbackState",
    DIERR_UNSUPPORTED,
    out
);
unimplemented_method!(
    dev_send_force_feedback_command,
    "IDirectInputDevice2::SendForceFeedbackCommand",
    DIERR_UNSUPPORTED,
    flags
);
unimplemented_method!(
    dev_enum_created_effect_objects,
    "IDirectInputDevice2::EnumCreatedEffectObjects",
    S_OK,
    callback,
    context,
    flags
);
unimplemented_method!(
    dev_escape,
    "IDirectInputDevice2::Escape",
    DIERR_UNSUPPORTED,
    escape
);

unsafe extern "system" fn dev_poll(_this: DevThis) -> i32 {
    S_OK
}

unimplemented_method!(
    dev_send_device_data,
    "IDirectInputDevice2::SendDeviceData",
    DIERR_UNSUPPORTED,
    size,
    data,
    in_out,
    flags
);
