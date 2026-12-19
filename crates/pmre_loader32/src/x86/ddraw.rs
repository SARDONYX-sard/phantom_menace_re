//! DirectDraw implemented in Rust.
//!
//! The real DirectDraw is never loaded: it would switch the desktop to the
//! game's full-screen mode. These objects keep every surface in memory, and
//! the primary surface is drawn in the launcher's eframe window (see
//! [`super::surface`]). Display modes are only recorded, never applied.
//!
//! `IDirectDraw`, `IDirectDraw2` and `IDirectDraw4` share one state; each
//! version has its own vtable because some methods differ in arity
//! (`SetDisplayMode`) or in the descriptor they pass (`EnumDisplayModes`).

use std::ffi::c_void;
use std::sync::{Arc, Mutex};

use super::com::{
    self, E_INVALIDARG, E_NOINTERFACE, Guid, Iface, S_OK, Vtable, trace, unimplemented_method,
    vtable,
};
use super::log::log;
use super::surface::{
    self, DDPF_PALETTEINDEXED8, DDPF_ZBUFFER, DDSCAPS_3DDEVICE, DDSCAPS_BACKBUFFER,
    DDSCAPS_COMPLEX, DDSCAPS_FLIP, DDSCAPS_FRONTBUFFER, DDSCAPS_LOCALVIDMEM, DDSCAPS_MIPMAP,
    DDSCAPS_OFFSCREENPLAIN, DDSCAPS_PRIMARYSURFACE, DDSCAPS_SYSTEMMEMORY, DDSCAPS_TEXTURE,
    DDSCAPS_VIDEOMEMORY, DDSCAPS_VISIBLE, DDSCAPS_ZBUFFER, DDSD_BACKBUFFERCOUNT, DDSD_CAPS,
    DDSD_HEIGHT, DDSD_MIPMAPCOUNT, DDSD_PITCH, DDSD_PIXELFORMAT, DDSD_REFRESHRATE, DDSD_WIDTH,
    DDSD_ZBUFFERBITDEPTH, DESC1_SIZE, DESC2_SIZE, IID_UNKNOWN, PixelFormat, rd, wr,
};

const DDERR_UNSUPPORTED: i32 = com::E_NOTIMPL;

pub const IID_DIRECTDRAW: Guid = Guid::new(
    0x6C14_DB80,
    0xA733,
    0x11CE,
    [0xA5, 0x21, 0x00, 0x20, 0xAF, 0x0B, 0xE5, 0x60],
);
pub const IID_DIRECTDRAW2: Guid = Guid::new(
    0xB3A6_F3E0,
    0x2B43,
    0x11CF,
    [0xA2, 0xDE, 0x00, 0xAA, 0x00, 0xB9, 0x33, 0x56],
);
pub const IID_DIRECTDRAW4: Guid = Guid::new(
    0x9C59_509A,
    0x39BD,
    0x11D1,
    [0x8C, 0x4A, 0x00, 0xC0, 0x4F, 0xD9, 0x30, 0xC5],
);
pub const IID_DIRECT3D3: Guid = Guid::new(
    0xBB22_3240,
    0xE72B,
    0x11D0,
    [0xA9, 0xB4, 0x00, 0xAA, 0x00, 0xC0, 0x99, 0x3E],
);

/// Display modes offered to the game. They are never applied to the real
/// display: the window scales whatever the game draws.
const MODES: [(u32, u32); 12] = [
    (640, 480),
    (800, 600),
    (1024, 768),
    (1152, 864),
    (1280, 960),
    (1280, 1024),
    (1600, 1200),
    (1920, 1080),
    (1920, 1200),
    (2560, 1440),
    (2560, 1600),
    (3840, 2160),
];
const VIDEO_MEMORY: u32 = 64 << 20;

// DDCAPS.
const DDCAPS_3D: u32 = 0x1;
const DDCAPS_BLT: u32 = 0x40;
const DDCAPS_BLTSTRETCH: u32 = 0x200;
const DDCAPS_PALETTE: u32 = 0x8000;
const DDCAPS_COLORKEY: u32 = 0x40_0000;
const DDCAPS_BLTDEPTHFILL: u32 = 0x200_0000;
const DDCAPS_BLTCOLORFILL: u32 = 0x400_0000;
const DDCAPS_CANBLTSYSMEM: u32 = 0x8000_0000;
const DDCAPS2_WIDESURFACES: u32 = 0x1000;
const DDCAPS2_CANRENDERWINDOWED: u32 = 0x8_0000;
const DDCKEYCAPS_SRCBLT: u32 = 0x200;
const DDBD_16: u32 = 0x400;
const DDPCAPS_8BIT: u32 = 0x4;

/// State shared by every version of one DirectDraw object.
pub struct DirectDraw {
    mode: Mutex<Mode>,
}

#[derive(Clone, Copy, Debug)]
struct Mode {
    width: u32,
    height: u32,
    format: PixelFormat,
}

impl Mode {
    fn format_for_bits(bits: u32) -> PixelFormat {
        match bits {
            8 => PixelFormat {
                flags: DDPF_PALETTEINDEXED8 | surface::DDPF_RGB,
                fourcc: 0,
                bits: 8,
                r: 0,
                g: 0,
                b: 0,
                a: 0,
            },
            32 => PixelFormat {
                flags: surface::DDPF_RGB,
                fourcc: 0,
                bits: 32,
                r: 0x00FF_0000,
                g: 0x0000_FF00,
                b: 0x0000_00FF,
                a: 0,
            },
            _ => PixelFormat::RGB565,
        }
    }
}

/// One interface (version) of a DirectDraw object.
pub struct DdView {
    version: u32,
    dd: Arc<DirectDraw>,
}

type This = *mut Iface<DdView>;

/// # Safety
/// `this` must be a live DirectDraw interface the game holds.
unsafe fn me<'a>(this: This) -> &'a Iface<DdView> {
    // SAFETY: per the contract above.
    unsafe { &*this }
}

static DD1_VTBL: Vtable = vtable![
    dd_query_interface,
    dd_add_ref,
    dd_release,
    dd_compact,
    dd_create_clipper,
    dd_create_palette,
    dd_create_surface,
    dd_duplicate_surface,
    dd_enum_display_modes,
    dd_enum_surfaces,
    dd_flip_to_gdi_surface,
    dd_get_caps,
    dd_get_display_mode,
    dd_get_four_cc_codes,
    dd_get_gdi_surface,
    dd_get_monitor_frequency,
    dd_get_scan_line,
    dd_get_vertical_blank_status,
    dd_initialize,
    dd_restore_display_mode,
    dd_set_cooperative_level,
    dd1_set_display_mode,
    dd_wait_for_vertical_blank,
];

static DD2_VTBL: Vtable = vtable![
    dd_query_interface,
    dd_add_ref,
    dd_release,
    dd_compact,
    dd_create_clipper,
    dd_create_palette,
    dd_create_surface,
    dd_duplicate_surface,
    dd_enum_display_modes,
    dd_enum_surfaces,
    dd_flip_to_gdi_surface,
    dd_get_caps,
    dd_get_display_mode,
    dd_get_four_cc_codes,
    dd_get_gdi_surface,
    dd_get_monitor_frequency,
    dd_get_scan_line,
    dd_get_vertical_blank_status,
    dd_initialize,
    dd_restore_display_mode,
    dd_set_cooperative_level,
    dd_set_display_mode,
    dd_wait_for_vertical_blank,
    dd_get_available_vid_mem,
];

static DD4_VTBL: Vtable = vtable![
    dd_query_interface,
    dd_add_ref,
    dd_release,
    dd_compact,
    dd_create_clipper,
    dd_create_palette,
    dd_create_surface,
    dd_duplicate_surface,
    dd_enum_display_modes,
    dd_enum_surfaces,
    dd_flip_to_gdi_surface,
    dd_get_caps,
    dd_get_display_mode,
    dd_get_four_cc_codes,
    dd_get_gdi_surface,
    dd_get_monitor_frequency,
    dd_get_scan_line,
    dd_get_vertical_blank_status,
    dd_initialize,
    dd_restore_display_mode,
    dd_set_cooperative_level,
    dd_set_display_mode,
    dd_wait_for_vertical_blank,
    dd_get_available_vid_mem,
    dd_get_surface_from_dc,
    dd_restore_all_surfaces,
    dd_test_cooperative_level,
    dd_get_device_identifier,
];

fn new_view(version: u32, dd: Arc<DirectDraw>) -> This {
    let vtbl = match version {
        1 => &DD1_VTBL,
        2 => &DD2_VTBL,
        _ => &DD4_VTBL,
    };
    Iface::create(vtbl, DdView { version, dd })
}

// ---------------------------------------------------------------------------
// Entry points

type EnumCallbackA =
    unsafe extern "system" fn(*const Guid, *const u8, *const u8, *mut c_void) -> i32;

/// Replacement for `DirectDrawEnumerateA`: one device, the primary display.
pub unsafe extern "system" fn direct_draw_enumerate_a(
    callback: Option<EnumCallbackA>,
    context: *mut c_void,
) -> i32 {
    log!("DirectDrawEnumerateA: reporting the primary display driver");
    if let Some(callback) = callback {
        // SAFETY: game callback with the documented arguments.
        unsafe {
            callback(
                std::ptr::null(),
                c"Primary Display Driver".as_ptr().cast(),
                c"display".as_ptr().cast(),
                context,
            )
        };
    }
    S_OK
}

/// Replacement for `DirectDrawCreate`: an in-memory DirectDraw object.
pub unsafe extern "system" fn direct_draw_create(
    guid: *const Guid,
    out: *mut *mut c_void,
    _outer: *mut c_void,
) -> i32 {
    // SAFETY: the game passes a GUID pointer or null.
    let guid = unsafe { Guid::read(guid) };
    log!(
        "DirectDrawCreate({})",
        guid.map_or_else(|| "primary".to_owned(), |g| g.to_string())
    );
    if out.is_null() {
        return E_INVALIDARG;
    }
    let dd = Arc::new(DirectDraw {
        mode: Mutex::new(Mode {
            width: 640,
            height: 480,
            format: PixelFormat::RGB565,
        }),
    });
    // SAFETY: checked non-null above.
    unsafe { com::write_out(out, new_view(1, dd)) };
    S_OK
}

// ---------------------------------------------------------------------------
// IDirectDraw methods

unsafe extern "system" fn dd_query_interface(
    this: This,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: `this` is live; the GUID comes from the game.
    let (view, iid) = unsafe { (me(this), Guid::read(riid)) };
    let version = match iid {
        Some(g) if g == IID_UNKNOWN || g == IID_DIRECTDRAW => 1,
        Some(g) if g == IID_DIRECTDRAW2 => 2,
        Some(g) if g == IID_DIRECTDRAW4 => 4,
        Some(g) if g == IID_DIRECT3D3 => {
            log!(
                "IDirectDraw{}::QueryInterface -> IDirect3D3",
                view.inner.version
            );
            let d3d = super::d3d::create_direct3d(Arc::clone(&view.inner.dd));
            // SAFETY: out parameter from the game.
            unsafe { com::write_out(out, d3d) };
            return S_OK;
        }
        other => {
            log!(
                "IDirectDraw::QueryInterface({}) unsupported{}",
                other.map_or_else(|| "null".to_owned(), |g| g.to_string()),
                ""
            );
            // SAFETY: out parameter from the game.
            unsafe { com::write_out::<c_void>(out, std::ptr::null_mut()) };
            return E_NOINTERFACE;
        }
    };
    log!(
        "IDirectDraw{}::QueryInterface -> IDirectDraw{version}",
        view.inner.version
    );
    // SAFETY: out parameter from the game.
    unsafe { com::write_out(out, new_view(version, Arc::clone(&view.inner.dd))) };
    S_OK
}

unsafe extern "system" fn dd_add_ref(this: This) -> u32 {
    // SAFETY: `this` is live.
    unsafe { me(this) }.add_ref()
}

unsafe extern "system" fn dd_release(this: This) -> u32 {
    // SAFETY: the game gives up one of its references.
    unsafe { Iface::release(this) }
}

unsafe extern "system" fn dd_compact(_this: This) -> i32 {
    S_OK
}

unsafe extern "system" fn dd_create_clipper(
    _this: This,
    _flags: u32,
    out: *mut *mut c_void,
    _outer: *mut c_void,
) -> i32 {
    trace!("IDirectDraw::CreateClipper");
    let clipper = Iface::create(
        &CLIPPER_VTBL,
        Clipper {
            hwnd: Mutex::new(0),
        },
    );
    // SAFETY: out parameter from the game.
    unsafe { com::write_out(out, clipper) };
    S_OK
}

unsafe extern "system" fn dd_create_palette(
    _this: This,
    flags: u32,
    entries: *const u32,
    out: *mut *mut c_void,
    _outer: *mut c_void,
) -> i32 {
    trace!("IDirectDraw::CreatePalette(flags {flags:#x})");
    let count = if flags & DDPCAPS_8BIT != 0 { 256 } else { 16 };
    let mut table = [0u32; 256];
    if !entries.is_null() {
        for (i, slot) in table.iter_mut().enumerate().take(count) {
            // SAFETY: the game passes `count` PALETTEENTRY values.
            *slot = unsafe { entries.add(i).read_unaligned() };
        }
    }
    let palette = Iface::create(
        &PALETTE_VTBL,
        Palette {
            entries: Mutex::new(table),
        },
    );
    // SAFETY: out parameter from the game.
    unsafe { com::write_out(out, palette) };
    S_OK
}

unsafe extern "system" fn dd_create_surface(
    this: This,
    desc: *const u8,
    out: *mut *mut c_void,
    _outer: *mut c_void,
) -> i32 {
    if desc.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` is live.
    let mode = *unsafe { me(this) }
        .inner
        .dd
        .mode
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // SAFETY: the descriptor comes from the game and carries its size.
    let (size, flags, height, width, back_buffers, z_or_mips, format, caps) = unsafe {
        (
            rd(desc, 0),
            rd(desc, 4),
            rd(desc, 8),
            rd(desc, 12),
            rd(desc, 20),
            rd(desc, 24),
            PixelFormat::read(desc.add(72)),
            rd(desc, 104),
        )
    };
    if size != DESC1_SIZE && size != DESC2_SIZE {
        return E_INVALIDARG;
    }
    let caps = if flags & DDSD_CAPS != 0 { caps } else { 0 };
    let primary = caps & DDSCAPS_PRIMARYSURFACE != 0;
    let (width, height) = if primary {
        (mode.width, mode.height)
    } else if flags & (DDSD_WIDTH | DDSD_HEIGHT) == DDSD_WIDTH | DDSD_HEIGHT {
        (width, height)
    } else {
        log!("IDirectDraw::CreateSurface without a size (flags {flags:#x}, caps {caps:#x})");
        return E_INVALIDARG;
    };
    let format = if caps & DDSCAPS_ZBUFFER != 0 {
        if flags & DDSD_PIXELFORMAT != 0 && format.flags & DDPF_ZBUFFER != 0 {
            format
        } else if flags & DDSD_ZBUFFERBITDEPTH != 0 {
            PixelFormat::zbuffer(z_or_mips)
        } else {
            PixelFormat::zbuffer(16)
        }
    } else if flags & DDSD_PIXELFORMAT != 0 && !primary {
        format
    } else {
        mode.format
    };
    // Report where the surface "lives" the way a hardware driver would.
    let mut caps = caps;
    if caps & DDSCAPS_SYSTEMMEMORY == 0 {
        caps |= DDSCAPS_VIDEOMEMORY | DDSCAPS_LOCALVIDMEM;
    }
    let chain = flags & DDSD_BACKBUFFERCOUNT != 0 && caps & DDSCAPS_FLIP != 0;
    log!(
        "IDirectDraw::CreateSurface {width}x{height} {}bpp caps {caps:#x} flags {flags:#x}{}",
        format.bits,
        if chain {
            format!(" back buffers {back_buffers}")
        } else {
            String::new()
        }
    );

    let main_caps = match (primary, chain) {
        (true, true) => caps | DDSCAPS_FRONTBUFFER | DDSCAPS_VISIBLE,
        (true, false) => caps | DDSCAPS_VISIBLE,
        _ => caps,
    };
    let main = surface::create(width, height, format, main_caps);

    if chain {
        // A flipping chain: each buffer has the next one attached.
        let chain_caps = caps & !(DDSCAPS_PRIMARYSURFACE | DDSCAPS_FRONTBUFFER | DDSCAPS_VISIBLE);
        let mut previous = main.clone();
        for i in 0..back_buffers.clamp(1, 3) {
            let extra = if i == 0 { DDSCAPS_BACKBUFFER } else { 0 };
            let buffer = surface::create(width, height, format, chain_caps | extra);
            previous.get().inner.lock().attached.push(buffer.clone());
            previous = buffer;
        }
    } else if caps & DDSCAPS_MIPMAP != 0
        && caps & DDSCAPS_COMPLEX != 0
        && flags & DDSD_MIPMAPCOUNT != 0
    {
        let level_caps = caps
            & (DDSCAPS_TEXTURE
                | DDSCAPS_MIPMAP
                | DDSCAPS_VIDEOMEMORY
                | DDSCAPS_LOCALVIDMEM
                | DDSCAPS_SYSTEMMEMORY);
        let mut previous = main.clone();
        let (mut w, mut h) = (width, height);
        for _ in 1..z_or_mips.min(12) {
            w = (w / 2).max(1);
            h = (h / 2).max(1);
            let level = surface::create(w, h, format, level_caps);
            previous.get().inner.lock().attached.push(level.clone());
            previous = level;
        }
    }
    // SAFETY: checked non-null above; the game owns the reference.
    unsafe { com::write_out(out, main.to_game()) };
    S_OK
}

unimplemented_method!(
    dd_duplicate_surface,
    "IDirectDraw::DuplicateSurface",
    DDERR_UNSUPPORTED,
    src,
    out
);

type EnumModesCallback = unsafe extern "system" fn(*mut u8, *mut c_void) -> i32;

unsafe extern "system" fn dd_enum_display_modes(
    this: This,
    flags: u32,
    _filter: *const u8,
    context: *mut c_void,
    callback: Option<EnumModesCallback>,
) -> i32 {
    // SAFETY: `this` is live.
    let version = unsafe { me(this) }.inner.version;
    log!("IDirectDraw{version}::EnumDisplayModes(flags {flags:#x})");
    let Some(callback) = callback else {
        return E_INVALIDARG;
    };
    let size = if version >= 4 { DESC2_SIZE } else { DESC1_SIZE };
    let bits = 16u32;
    for (width, height) in MODES {
        let format = Mode::format_for_bits(bits);
        let mut desc = [0u8; DESC2_SIZE as usize];
        let p = desc.as_mut_ptr();
        // SAFETY: desc is large enough for either descriptor.
        unsafe {
            wr(p, 0, size);
            wr(
                p,
                4,
                DDSD_WIDTH | DDSD_HEIGHT | DDSD_PITCH | DDSD_PIXELFORMAT | DDSD_REFRESHRATE,
            );
            wr(p, 8, height);
            wr(p, 12, width);
            wr(p, 16, width.saturating_mul(bits / 8));
            wr(p, 24, 60);
            format.write(p.add(72));
        }
        // SAFETY: game callback with the documented arguments.
        if unsafe { callback(p, context) } == 0 {
            break;
        }
    }
    S_OK
}

unimplemented_method!(
    dd_enum_surfaces,
    "IDirectDraw::EnumSurfaces",
    DDERR_UNSUPPORTED,
    flags,
    desc,
    context,
    callback
);

unsafe extern "system" fn dd_flip_to_gdi_surface(_this: This) -> i32 {
    S_OK
}

/// Fills a `DDCAPS` of any version up to DirectX 7 (380 bytes).
///
/// # Safety
/// `caps` must be null or a `DDCAPS` whose `dwSize` is set.
unsafe fn write_caps(caps: *mut u8) {
    if caps.is_null() {
        return;
    }
    // SAFETY: per the contract above.
    let size = unsafe { rd(caps, 0) }.min(380);
    let surface_caps = DDSCAPS_3DDEVICE
        | DDSCAPS_BACKBUFFER
        | DDSCAPS_COMPLEX
        | DDSCAPS_FLIP
        | DDSCAPS_FRONTBUFFER
        | DDSCAPS_MIPMAP
        | DDSCAPS_OFFSCREENPLAIN
        | DDSCAPS_PRIMARYSURFACE
        | DDSCAPS_SYSTEMMEMORY
        | DDSCAPS_TEXTURE
        | DDSCAPS_VIDEOMEMORY
        | DDSCAPS_LOCALVIDMEM
        | DDSCAPS_VISIBLE
        | DDSCAPS_ZBUFFER;
    let blt_caps = DDCAPS_3D
        | DDCAPS_BLT
        | DDCAPS_BLTSTRETCH
        | DDCAPS_PALETTE
        | DDCAPS_COLORKEY
        | DDCAPS_BLTDEPTHFILL
        | DDCAPS_BLTCOLORFILL
        | DDCAPS_CANBLTSYSMEM;
    let fields: [(u32, u32); 10] = [
        (0, size),
        (4, blt_caps),
        (8, DDCAPS2_WIDESURFACES | DDCAPS2_CANRENDERWINDOWED),
        (12, DDCKEYCAPS_SRCBLT),
        (24, DDPCAPS_8BIT),
        (56, DDBD_16),
        (60, VIDEO_MEMORY),
        (64, VIDEO_MEMORY),
        // ddsOldCaps (DirectX 5 and earlier).
        (132, surface_caps),
        // ddsCaps (DDSCAPS2, DirectX 6 and later).
        (364, surface_caps),
    ];
    // SAFETY: only offsets inside `size` are written.
    unsafe {
        std::ptr::write_bytes(caps, 0, size as usize);
        for (off, value) in fields {
            if off.saturating_add(4) <= size {
                wr(caps, off as usize, value);
            }
        }
    }
}

unsafe extern "system" fn dd_get_caps(_this: This, driver: *mut u8, hel: *mut u8) -> i32 {
    trace!("IDirectDraw::GetCaps");
    // SAFETY: the game passes DDCAPS structures with dwSize set, or null.
    unsafe {
        write_caps(driver);
        write_caps(hel);
    }
    S_OK
}

unsafe extern "system" fn dd_get_display_mode(this: This, desc: *mut u8) -> i32 {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` is live.
    let mode = *unsafe { me(this) }
        .inner
        .dd
        .mode
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // SAFETY: the descriptor carries its size.
    let size = unsafe { rd(desc, 0) };
    if size != DESC1_SIZE && size != DESC2_SIZE {
        return E_INVALIDARG;
    }
    // SAFETY: the descriptor is `size` bytes long.
    unsafe {
        std::ptr::write_bytes(desc, 0, size as usize);
        wr(desc, 0, size);
        wr(
            desc,
            4,
            DDSD_WIDTH | DDSD_HEIGHT | DDSD_PITCH | DDSD_PIXELFORMAT | DDSD_REFRESHRATE,
        );
        wr(desc, 8, mode.height);
        wr(desc, 12, mode.width);
        wr(desc, 16, mode.width.saturating_mul(mode.format.bits / 8));
        wr(desc, 24, 60);
        mode.format.write(desc.add(72));
    }
    S_OK
}

unsafe extern "system" fn dd_get_four_cc_codes(
    _this: This,
    count: *mut u32,
    _codes: *mut u32,
) -> i32 {
    if !count.is_null() {
        // SAFETY: out parameter from the game.
        unsafe { count.write_unaligned(0) };
    }
    S_OK
}

unimplemented_method!(
    dd_get_gdi_surface,
    "IDirectDraw::GetGDISurface",
    DDERR_UNSUPPORTED,
    out
);

unsafe extern "system" fn dd_get_monitor_frequency(_this: This, out: *mut u32) -> i32 {
    if !out.is_null() {
        // SAFETY: out parameter from the game.
        unsafe { out.write_unaligned(60) };
    }
    S_OK
}

unsafe extern "system" fn dd_get_scan_line(_this: This, out: *mut u32) -> i32 {
    if !out.is_null() {
        // SAFETY: out parameter from the game.
        unsafe { out.write_unaligned(0) };
    }
    S_OK
}

unsafe extern "system" fn dd_get_vertical_blank_status(_this: This, out: *mut i32) -> i32 {
    if !out.is_null() {
        // SAFETY: out parameter from the game.
        unsafe { out.write_unaligned(1) };
    }
    S_OK
}

unsafe extern "system" fn dd_initialize(_this: This, _guid: *const Guid) -> i32 {
    S_OK
}

unsafe extern "system" fn dd_restore_display_mode(_this: This) -> i32 {
    log!("IDirectDraw::RestoreDisplayMode (nothing to restore)");
    S_OK
}

unsafe extern "system" fn dd_set_cooperative_level(this: This, hwnd: usize, flags: u32) -> i32 {
    // SAFETY: `this` is live.
    let version = unsafe { me(this) }.inner.version;
    log!(
        "IDirectDraw{version}::SetCooperativeLevel(hwnd {hwnd:#x}, flags {flags:#x}) recorded only"
    );
    S_OK
}

fn set_mode(view: &Iface<DdView>, width: u32, height: u32, bits: u32) -> i32 {
    log!("IDirectDraw::SetDisplayMode({width}x{height}x{bits}) kept inside the window");
    *view.inner.dd.mode.lock().unwrap_or_else(|e| e.into_inner()) = Mode {
        width,
        height,
        format: Mode::format_for_bits(bits),
    };
    S_OK
}

unsafe extern "system" fn dd1_set_display_mode(
    this: This,
    width: u32,
    height: u32,
    bits: u32,
) -> i32 {
    // SAFETY: `this` is live.
    set_mode(unsafe { me(this) }, width, height, bits)
}

unsafe extern "system" fn dd_set_display_mode(
    this: This,
    width: u32,
    height: u32,
    bits: u32,
    _refresh: u32,
    _flags: u32,
) -> i32 {
    // SAFETY: `this` is live.
    set_mode(unsafe { me(this) }, width, height, bits)
}

unsafe extern "system" fn dd_wait_for_vertical_blank(
    _this: This,
    _flags: u32,
    _event: usize,
) -> i32 {
    S_OK
}

unsafe extern "system" fn dd_get_available_vid_mem(
    _this: This,
    _caps: *const u32,
    total: *mut u32,
    free: *mut u32,
) -> i32 {
    for out in [total, free] {
        if !out.is_null() {
            // SAFETY: out parameter from the game.
            unsafe { out.write_unaligned(VIDEO_MEMORY) };
        }
    }
    S_OK
}

unimplemented_method!(
    dd_get_surface_from_dc,
    "IDirectDraw4::GetSurfaceFromDC",
    DDERR_UNSUPPORTED,
    hdc,
    out
);

unsafe extern "system" fn dd_restore_all_surfaces(_this: This) -> i32 {
    S_OK
}

unsafe extern "system" fn dd_test_cooperative_level(_this: This) -> i32 {
    S_OK
}

unsafe extern "system" fn dd_get_device_identifier(_this: This, out: *mut u8, _flags: u32) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // DDDEVICEIDENTIFIER: szDriver[512], szDescription[512], then version,
    // vendor, device, subsystem, revision and a GUID (1064 bytes).
    // SAFETY: the game passes a DDDEVICEIDENTIFIER.
    unsafe {
        std::ptr::write_bytes(out, 0, 1064);
        let driver = b"pmre.dll";
        let description = b"Phantom Menace RE renderer";
        std::ptr::copy_nonoverlapping(driver.as_ptr(), out, driver.len());
        std::ptr::copy_nonoverlapping(description.as_ptr(), out.add(512), description.len());
    }
    S_OK
}

// ---------------------------------------------------------------------------
// IDirectDrawPalette

pub struct Palette {
    /// PALETTEENTRY values: red, green, blue, flags (low byte first).
    entries: Mutex<[u32; 256]>,
}

impl Palette {
    pub fn entries(&self) -> [u32; 256] {
        *self.entries.lock().unwrap_or_else(|e| e.into_inner())
    }
}

static PALETTE_VTBL: Vtable = vtable![
    pal_query_interface,
    pal_add_ref,
    pal_release,
    pal_get_caps,
    pal_get_entries,
    pal_initialize,
    pal_set_entries,
];

type PalThis = *mut Iface<Palette>;

/// Returns our palette behind a pointer the game passed.
///
/// # Safety
/// `ptr` must be null or a COM interface pointer.
pub unsafe fn palette_from_ptr<'a>(ptr: *const c_void) -> Option<&'a Iface<Palette>> {
    // SAFETY: per the contract above.
    unsafe { Iface::from_ptr(ptr, &PALETTE_VTBL) }
}

unsafe extern "system" fn pal_query_interface(
    _this: PalThis,
    _riid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: out parameter from the game.
    unsafe { com::write_out::<c_void>(out, std::ptr::null_mut()) };
    E_NOINTERFACE
}

unsafe extern "system" fn pal_add_ref(this: PalThis) -> u32 {
    // SAFETY: `this` is live.
    unsafe { &*this }.add_ref()
}

unsafe extern "system" fn pal_release(this: PalThis) -> u32 {
    // SAFETY: the game gives up one of its references.
    unsafe { Iface::release(this) }
}

unsafe extern "system" fn pal_get_caps(_this: PalThis, out: *mut u32) -> i32 {
    if !out.is_null() {
        // SAFETY: out parameter from the game.
        unsafe { out.write_unaligned(DDPCAPS_8BIT) };
    }
    S_OK
}

unsafe extern "system" fn pal_get_entries(
    this: PalThis,
    _flags: u32,
    base: u32,
    count: u32,
    out: *mut u32,
) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` is live.
    let entries = unsafe { &*this }.inner.entries();
    for i in 0..count.min(256u32.saturating_sub(base)) {
        let index = base.saturating_add(i) as usize;
        // SAFETY: the game passes room for `count` entries.
        unsafe { out.add(i as usize).write_unaligned(entries[index]) };
    }
    S_OK
}

unsafe extern "system" fn pal_initialize(
    _this: PalThis,
    _dd: usize,
    _flags: u32,
    _entries: usize,
) -> i32 {
    S_OK
}

unsafe extern "system" fn pal_set_entries(
    this: PalThis,
    _flags: u32,
    base: u32,
    count: u32,
    src: *const u32,
) -> i32 {
    if src.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` is live.
    let mut entries = unsafe { &*this }
        .inner
        .entries
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    for i in 0..count.min(256u32.saturating_sub(base)) {
        let index = base.saturating_add(i) as usize;
        // SAFETY: the game passes `count` entries.
        entries[index] = unsafe { src.add(i as usize).read_unaligned() };
    }
    trace!("IDirectDrawPalette::SetEntries({base}, {count})");
    S_OK
}

// ---------------------------------------------------------------------------
// IDirectDrawClipper

pub struct Clipper {
    hwnd: Mutex<usize>,
}

static CLIPPER_VTBL: Vtable = vtable![
    clip_query_interface,
    clip_add_ref,
    clip_release,
    clip_get_clip_list,
    clip_get_hwnd,
    clip_initialize,
    clip_is_clip_list_changed,
    clip_set_clip_list,
    clip_set_hwnd,
];

type ClipThis = *mut Iface<Clipper>;

/// Returns our clipper behind a pointer the game passed.
///
/// # Safety
/// `ptr` must be null or a COM interface pointer.
pub unsafe fn clipper_from_ptr<'a>(ptr: *const c_void) -> Option<&'a Iface<Clipper>> {
    // SAFETY: per the contract above.
    unsafe { Iface::from_ptr(ptr, &CLIPPER_VTBL) }
}

unsafe extern "system" fn clip_query_interface(
    _this: ClipThis,
    _riid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: out parameter from the game.
    unsafe { com::write_out::<c_void>(out, std::ptr::null_mut()) };
    E_NOINTERFACE
}

unsafe extern "system" fn clip_add_ref(this: ClipThis) -> u32 {
    // SAFETY: `this` is live.
    unsafe { &*this }.add_ref()
}

unsafe extern "system" fn clip_release(this: ClipThis) -> u32 {
    // SAFETY: the game gives up one of its references.
    unsafe { Iface::release(this) }
}

unimplemented_method!(
    clip_get_clip_list,
    "IDirectDrawClipper::GetClipList",
    DDERR_UNSUPPORTED,
    rect,
    list,
    size
);

unsafe extern "system" fn clip_get_hwnd(this: ClipThis, out: *mut usize) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` is live.
    let hwnd = *unsafe { &*this }
        .inner
        .hwnd
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    // SAFETY: out parameter from the game.
    unsafe { out.write_unaligned(hwnd) };
    S_OK
}

unsafe extern "system" fn clip_initialize(_this: ClipThis, _dd: usize, _flags: u32) -> i32 {
    S_OK
}

unsafe extern "system" fn clip_is_clip_list_changed(_this: ClipThis, out: *mut i32) -> i32 {
    if !out.is_null() {
        // SAFETY: out parameter from the game.
        unsafe { out.write_unaligned(0) };
    }
    S_OK
}

unimplemented_method!(
    clip_set_clip_list,
    "IDirectDrawClipper::SetClipList",
    S_OK,
    list,
    flags
);

unsafe extern "system" fn clip_set_hwnd(this: ClipThis, _flags: u32, hwnd: usize) -> i32 {
    // SAFETY: `this` is live.
    *unsafe { &*this }
        .inner
        .hwnd
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = hwnd;
    S_OK
}
