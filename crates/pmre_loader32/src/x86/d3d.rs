//! Direct3D 6 (`IDirect3D3` and friends) implemented in Rust.
//!
//! The device renders into the in-memory surfaces of [`super::surface`];
//! drawing itself lives in [`super::raster`]. One HAL device is offered,
//! with the capabilities of a typical 1999 accelerator.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, MutexGuard};

use super::com::{
    self, ComRef, E_INVALIDARG, E_NOINTERFACE, Guid, Iface, S_OK, Vtable, trace,
    unimplemented_method, vtable,
};
use super::ddraw::DirectDraw;
use super::log::log;
use super::raster;
use super::surface::{self, DDPF_RGB, IID_UNKNOWN, PixelFormat, Surface, rd, wr};

const DDERR_UNSUPPORTED: i32 = com::E_NOTIMPL;
const D3DERR_NOCURRENTVIEWPORT: i32 = 0x8876_0313_u32 as i32;

pub const IID_D3D_HAL_DEVICE: Guid = Guid::new(
    0x84E6_3DE0,
    0x46AA,
    0x11CF,
    [0x81, 0x6F, 0x00, 0x00, 0xC0, 0x20, 0x15, 0x6E],
);
pub const IID_D3D_TEXTURE2: Guid = Guid::new(
    0x9328_1502,
    0x8CF8,
    0x11D0,
    [0x89, 0xAB, 0x00, 0xA0, 0xC9, 0x05, 0x41, 0x29],
);
pub const IID_DIRECT3D3: Guid = Guid::new(
    0xBB22_3240,
    0xE72B,
    0x11D0,
    [0xA9, 0xB4, 0x00, 0xAA, 0x00, 0xC0, 0x99, 0x3E],
);

// ---------------------------------------------------------------------------
// Shared tables

/// Texture handles (`D3DTEXTUREHANDLE`) given out by `GetHandle`.
static TEXTURE_HANDLES: Mutex<Option<HashMap<u32, ComRef<Surface>>>> = Mutex::new(None);
/// Material handles: the material's colours, read at `Clear`.
static MATERIALS: Mutex<Option<HashMap<u32, Material>>> = Mutex::new(None);
static NEXT_HANDLE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

fn new_handle() -> u32 {
    NEXT_HANDLE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// The surface behind a texture handle.
/// Draws through the GPU renderer, or the software rasterizer without one.
fn draw(state: &DeviceState, prim: u32, fvf: u32, data: &[u8], indices: Option<&[u16]>) {
    if super::gpu::active() {
        if let Some(prepared) = raster::prepare(state, prim, fvf, data, indices) {
            super::gpu::draw(state, &prepared);
        }
    } else {
        raster::draw(state, prim, fvf, data, indices);
    }
}

pub fn texture_by_handle(handle: u32) -> Option<ComRef<Surface>> {
    TEXTURE_HANDLES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()?
        .get(&handle)
        .cloned()
}

/// `D3DMATERIAL` diffuse colour (RGBA floats); the rest is unused so far.
#[derive(Clone, Copy, Default)]
struct Material {
    diffuse: [f32; 4],
}

// ---------------------------------------------------------------------------
// IDirect3D3

pub struct Direct3D {
    _dd: Arc<DirectDraw>,
}

static D3D_VTBL: Vtable = vtable![
    d3d_query_interface,
    d3d_add_ref,
    d3d_release,
    d3d_enum_devices,
    d3d_create_light,
    d3d_create_material,
    d3d_create_viewport,
    d3d_find_device,
    d3d_create_device,
    d3d_create_vertex_buffer,
    d3d_enum_z_buffer_formats,
    d3d_evict_managed_textures,
];

type D3dThis = *mut Iface<Direct3D>;

/// `IDirectDraw4::QueryInterface(IID_IDirect3D3)`.
pub fn create_direct3d(dd: Arc<DirectDraw>) -> *mut c_void {
    Iface::create(&D3D_VTBL, Direct3D { _dd: dd }).cast()
}

unsafe extern "system" fn d3d_query_interface(
    this: D3dThis,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: the game passes a GUID pointer.
    let iid = unsafe { Guid::read(riid) };
    if iid == Some(IID_DIRECT3D3) || iid == Some(IID_UNKNOWN) {
        // SAFETY: `this` is live; out parameter from the game.
        unsafe {
            (*this).add_ref();
            com::write_out(out, this);
        }
        return S_OK;
    }
    log!(
        "IDirect3D3::QueryInterface({}) unsupported",
        iid.map_or_else(|| "null".into(), |g| g.to_string())
    );
    // SAFETY: out parameter from the game.
    unsafe { com::write_out::<c_void>(out, std::ptr::null_mut()) };
    E_NOINTERFACE
}

unsafe extern "system" fn d3d_add_ref(this: D3dThis) -> u32 {
    // SAFETY: `this` is live.
    unsafe { &*this }.add_ref()
}

unsafe extern "system" fn d3d_release(this: D3dThis) -> u32 {
    // SAFETY: the game gives up one of its references.
    unsafe { Iface::release(this) }
}

const DEVICE_DESC_SIZE: usize = 252;

/// Fills a `D3DDEVICEDESC` (DirectX 6 layout, 252 bytes; earlier sizes get
/// a prefix) describing a hardware rasterizer.
///
/// # Safety
/// `p` must point at `size` writable bytes.
#[allow(clippy::arithmetic_side_effects)] // fixed offsets inside 252 bytes
unsafe fn write_device_desc(p: *mut u8, size: usize, hardware: bool) {
    let size = size.min(DEVICE_DESC_SIZE);
    let mut d = [0u8; DEVICE_DESC_SIZE];
    let b = d.as_mut_ptr();
    let tri_caps: [u32; 14] = [
        56,          // dwSize
        0x72,        // misc: MASKZ | CULLNONE | CULLCW | CULLCCW
        0x0000_31B1, // raster: DITHER | ZTEST | SUBPIXEL | FOGVERTEX | FOGTABLE | MIPMAPLODBIAS | ZBIAS
        0xFF,        // z compare
        0x1FFF,      // src blend
        0x1FFF,      // dest blend
        0xFF,        // alpha compare
        0x000F_FFFF, // shade
        0x8F,        // texture: PERSPECTIVE | POW2 | ALPHA | TRANSPARENCY | ALPHAPALETTE
        0x0303_033F, // texture filter
        0xFF,        // texture blend
        0x1F,        // texture address
        0,
        0,
    ];
    // SAFETY: offsets inside the 252-byte local buffer.
    unsafe {
        wr(b, 0, size as u32);
        wr(b, 4, 0x7FF); // every D3DDD_* field below is valid
        wr(b, 8, 2); // D3DCOLOR_RGB
        let dev_caps = if hardware {
            0x0000_0001
                | 0x0000_0040
                | 0x0000_0080
                | 0x0000_0200
                | 0x0000_0400
                | 0x0000_0800
                | 0x0000_2000
                | 0x0008_0000
        } else {
            0x0000_0001 | 0x0000_0040 | 0x0000_0100 | 0x0000_0400 | 0x0000_2000
        };
        wr(b, 12, dev_caps);
        wr(b, 16, 8); // dtcTransformCaps.dwSize
        wr(b, 20, 1); // D3DTRANSFORMCAPS_CLIP
        wr(b, 24, 1); // bClipping
        wr(b, 28, 16); // dlcLightingCaps.dwSize
        wr(b, 32, 7); // point, spot, directional
        wr(b, 36, 1); // D3DLIGHTINGMODEL_RGB
        wr(b, 40, 8);
        for (i, v) in tri_caps.iter().enumerate() {
            wr(b, 44 + 4 * i, *v); // line caps
            wr(b, 100 + 4 * i, *v); // triangle caps
        }
        wr(b, 156, 0x400 | 0x100); // render depths: 16 and 32 bit
        wr(b, 160, 0x400); // z-buffer depths: 16 bit
        wr(b, 164, 0);
        wr(b, 168, 65535);
        wr(b, 172, 1);
        wr(b, 176, 1);
        wr(b, 180, 2048);
        wr(b, 184, 2048);
        wr(b, 204, 2048);
        wr(b, 208, 2048);
        wr(b, 212, 1);
        for (off, v) in [
            (216, -2048.0f32),
            (220, -2048.0),
            (224, 2048.0),
            (228, 2048.0),
        ] {
            wr(b, off, v.to_bits());
        }
        wr(b, 240, 0x8_0002); // FVF: two texture coordinates, DONOTSTRIPELEMENTS
        wr(b, 244, 0x0000_03FF);
        b.add(248).cast::<u16>().write_unaligned(2);
        b.add(250).cast::<u16>().write_unaligned(2);
        std::ptr::copy_nonoverlapping(b, p, size);
    }
}

type EnumDevicesCallback = unsafe extern "system" fn(
    *const Guid,
    *const u8,
    *const u8,
    *mut u8,
    *mut u8,
    *mut c_void,
) -> i32;

unsafe extern "system" fn d3d_enum_devices(
    _this: D3dThis,
    callback: Option<EnumDevicesCallback>,
    context: *mut c_void,
) -> i32 {
    log!("IDirect3D3::EnumDevices: reporting one HAL device");
    let Some(callback) = callback else {
        return E_INVALIDARG;
    };
    let mut hw = [0u8; DEVICE_DESC_SIZE];
    let mut hel = [0u8; DEVICE_DESC_SIZE];
    // SAFETY: local buffers of the full size.
    unsafe {
        write_device_desc(hw.as_mut_ptr(), DEVICE_DESC_SIZE, true);
        write_device_desc(hel.as_mut_ptr(), DEVICE_DESC_SIZE, false);
        callback(
            &IID_D3D_HAL_DEVICE,
            c"Direct3D HAL".as_ptr().cast(),
            c"Phantom Menace RE".as_ptr().cast(),
            hw.as_mut_ptr(),
            hel.as_mut_ptr(),
            context,
        );
    }
    S_OK
}

unimplemented_method!(
    d3d_create_light,
    "IDirect3D3::CreateLight",
    DDERR_UNSUPPORTED,
    out,
    outer
);

unsafe extern "system" fn d3d_create_material(
    _this: D3dThis,
    out: *mut *mut c_void,
    _outer: usize,
) -> i32 {
    let handle = new_handle();
    MATERIALS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(handle, Material::default());
    let material = Iface::create(&MATERIAL_VTBL, MaterialObject { handle });
    // SAFETY: out parameter from the game.
    unsafe { com::write_out(out, material) };
    S_OK
}

unsafe extern "system" fn d3d_create_viewport(
    _this: D3dThis,
    out: *mut *mut c_void,
    _outer: usize,
) -> i32 {
    trace!("IDirect3D3::CreateViewport");
    let viewport = Iface::create(
        &VIEWPORT_VTBL,
        Viewport {
            state: Mutex::new(ViewportState::default()),
        },
    );
    // SAFETY: out parameter from the game.
    unsafe { com::write_out(out, viewport) };
    S_OK
}

unimplemented_method!(
    d3d_find_device,
    "IDirect3D3::FindDevice",
    DDERR_UNSUPPORTED,
    search,
    result
);

unsafe extern "system" fn d3d_create_device(
    _this: D3dThis,
    clsid: *const Guid,
    target: *mut c_void,
    out: *mut *mut c_void,
    _outer: usize,
) -> i32 {
    // SAFETY: the game passes a GUID and a surface.
    let (clsid, target) = unsafe { (Guid::read(clsid), surface::from_ptr(target)) };
    let Some(target) = target else {
        return E_INVALIDARG;
    };
    let (width, height) = {
        let t = target.inner.lock();
        (t.width, t.height)
    };
    log!(
        "IDirect3D3::CreateDevice({}) on a {width}x{height} target",
        clsid.map_or_else(|| "null".into(), |g| g.to_string()),
    );
    let device = Iface::create(
        &DEVICE_VTBL,
        Device {
            state: Mutex::new(DeviceState::new(ComRef::from_borrowed(target))),
        },
    );
    // SAFETY: out parameter from the game.
    unsafe { com::write_out(out, device) };
    S_OK
}

unimplemented_method!(
    d3d_create_vertex_buffer,
    "IDirect3D3::CreateVertexBuffer",
    DDERR_UNSUPPORTED,
    desc,
    out,
    flags,
    outer
);

type EnumFormatsCallback = unsafe extern "system" fn(*mut u8, *mut c_void) -> i32;

unsafe extern "system" fn d3d_enum_z_buffer_formats(
    _this: D3dThis,
    _clsid: *const Guid,
    callback: Option<EnumFormatsCallback>,
    context: *mut c_void,
) -> i32 {
    log!("IDirect3D3::EnumZBufferFormats");
    let Some(callback) = callback else {
        return E_INVALIDARG;
    };
    let mut pf = [0u8; 32];
    // SAFETY: local 32-byte DDPIXELFORMAT; game callback.
    unsafe {
        PixelFormat::zbuffer(16).write(pf.as_mut_ptr());
        callback(pf.as_mut_ptr(), context);
    }
    S_OK
}

unsafe extern "system" fn d3d_evict_managed_textures(_this: D3dThis) -> i32 {
    S_OK
}

// ---------------------------------------------------------------------------
// IDirect3DDevice3

pub struct Device {
    state: Mutex<DeviceState>,
}

impl Device {
    fn lock(&self) -> MutexGuard<'_, DeviceState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub struct DeviceState {
    pub target: ComRef<Surface>,
    pub viewport: Option<ComRef<Viewport>>,
    pub viewports: Vec<ComRef<Viewport>>,
    pub render_states: Box<[u32; 256]>,
    pub stage_states: [[u32; 32]; 8],
    pub textures: [Option<ComRef<Surface>>; 8],
    /// World, view and projection matrices (row-major, D3D convention).
    pub transforms: [[f32; 16]; 3],
    pub light_states: [u32; 16],
    in_scene: bool,
}

const IDENTITY: [f32; 16] = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

impl DeviceState {
    fn new(target: ComRef<Surface>) -> Self {
        let mut render_states = Box::new([0u32; 256]);
        // Defaults from the DirectX 6 documentation.
        for (state, value) in [
            (raster::RS_TEXTUREPERSPECTIVE, 1),
            (raster::RS_ZENABLE, 1),
            (raster::RS_FILLMODE, 3),
            (raster::RS_SHADEMODE, 2),
            (raster::RS_ZWRITEENABLE, 1),
            (raster::RS_SRCBLEND, 2),
            (raster::RS_DESTBLEND, 1),
            (raster::RS_CULLMODE, 3),
            (raster::RS_ZFUNC, 4),
            (raster::RS_ALPHAFUNC, 8),
            (raster::RS_TEXTUREMAG, 1),
            (raster::RS_TEXTUREMIN, 1),
            (raster::RS_TEXTUREMAPBLEND, 4),
        ] {
            render_states[state] = value;
        }
        let mut stage_states = [[0u32; 32]; 8];
        stage_states[0][raster::TSS_COLOROP] = 4; // MODULATE
        stage_states[0][raster::TSS_ALPHAOP] = 2; // SELECTARG1
        for (i, stage) in stage_states.iter_mut().enumerate() {
            if i > 0 {
                stage[raster::TSS_COLOROP] = 1; // DISABLE
                stage[raster::TSS_ALPHAOP] = 1;
            }
            stage[raster::TSS_COLORARG1] = 2; // TEXTURE
            stage[raster::TSS_COLORARG2] = 1; // CURRENT
            stage[raster::TSS_ALPHAARG1] = 2;
            stage[raster::TSS_ALPHAARG2] = 1;
            stage[raster::TSS_ADDRESSU] = 1; // WRAP
            stage[raster::TSS_ADDRESSV] = 1;
            stage[raster::TSS_MAGFILTER] = 1; // POINT
            stage[raster::TSS_MINFILTER] = 1;
            stage[raster::TSS_MIPFILTER] = 1; // NONE
            stage[raster::TSS_TEXCOORDINDEX] = i as u32;
        }
        DeviceState {
            target,
            viewport: None,
            viewports: Vec::new(),
            render_states,
            stage_states,
            textures: Default::default(),
            transforms: [IDENTITY; 3],
            light_states: [0; 16],
            in_scene: false,
        }
    }
}

static DEVICE_VTBL: Vtable = vtable![
    dev_query_interface,
    dev_add_ref,
    dev_release,
    dev_get_caps,
    dev_get_stats,
    dev_add_viewport,
    dev_delete_viewport,
    dev_next_viewport,
    dev_enum_texture_formats,
    dev_begin_scene,
    dev_end_scene,
    dev_get_direct3d,
    dev_set_current_viewport,
    dev_get_current_viewport,
    dev_set_render_target,
    dev_get_render_target,
    dev_begin,
    dev_begin_indexed,
    dev_vertex,
    dev_index,
    dev_end,
    dev_get_render_state,
    dev_set_render_state,
    dev_get_light_state,
    dev_set_light_state,
    dev_set_transform,
    dev_get_transform,
    dev_multiply_transform,
    dev_draw_primitive,
    dev_draw_indexed_primitive,
    dev_set_clip_status,
    dev_get_clip_status,
    dev_draw_primitive_strided,
    dev_draw_indexed_primitive_strided,
    dev_draw_primitive_vb,
    dev_draw_indexed_primitive_vb,
    dev_compute_sphere_visibility,
    dev_get_texture,
    dev_set_texture,
    dev_get_texture_stage_state,
    dev_set_texture_stage_state,
    dev_validate_device,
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
    log!(
        "IDirect3DDevice3::QueryInterface({}) unsupported",
        iid.map_or_else(|| "null".into(), |g| g.to_string())
    );
    let _ = this;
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

unsafe extern "system" fn dev_get_caps(_this: DevThis, hw: *mut u8, hel: *mut u8) -> i32 {
    for (p, hardware) in [(hw, true), (hel, false)] {
        if !p.is_null() {
            // SAFETY: the game sets dwSize of each descriptor.
            unsafe {
                let size = rd(p, 0) as usize;
                write_device_desc(p, size, hardware);
            }
        }
    }
    S_OK
}

unimplemented_method!(
    dev_get_stats,
    "IDirect3DDevice3::GetStats",
    DDERR_UNSUPPORTED,
    stats
);

unsafe extern "system" fn dev_add_viewport(this: DevThis, viewport: *mut c_void) -> i32 {
    // SAFETY: the game passes a viewport pointer.
    let Some(vp) = (unsafe { Iface::<Viewport>::from_ptr(viewport, &VIEWPORT_VTBL) }) else {
        return E_INVALIDARG;
    };
    let vp = ComRef::from_borrowed(vp);
    // SAFETY: `this` is live.
    let mut state = unsafe { dev(this) }.inner.lock();
    bind_viewport(&vp, &state.target);
    state.viewports.push(vp);
    S_OK
}

unsafe extern "system" fn dev_delete_viewport(this: DevThis, viewport: *mut c_void) -> i32 {
    // SAFETY: `this` is live.
    let mut state = unsafe { dev(this) }.inner.lock();
    state
        .viewports
        .retain(|v| v.as_ptr().cast::<c_void>() != viewport);
    if state
        .viewport
        .as_ref()
        .is_some_and(|v| v.as_ptr().cast::<c_void>() == viewport)
    {
        state.viewport = None;
    }
    S_OK
}

unimplemented_method!(
    dev_next_viewport,
    "IDirect3DDevice3::NextViewport",
    DDERR_UNSUPPORTED,
    viewport,
    out,
    flags
);

/// Texture formats offered to the game.
fn texture_formats() -> [PixelFormat; 4] {
    let rgb = |bits, a, r, g, b| PixelFormat {
        flags: DDPF_RGB | if a != 0 { surface::DDPF_ALPHAPIXELS } else { 0 },
        fourcc: 0,
        bits,
        r,
        g,
        b,
        a,
    };
    [
        PixelFormat::RGB565,
        rgb(16, 0x8000, 0x7C00, 0x03E0, 0x001F),
        rgb(16, 0xF000, 0x0F00, 0x00F0, 0x000F),
        rgb(32, 0xFF00_0000, 0x00FF_0000, 0x0000_FF00, 0x0000_00FF),
    ]
}

unsafe extern "system" fn dev_enum_texture_formats(
    _this: DevThis,
    callback: Option<EnumFormatsCallback>,
    context: *mut c_void,
) -> i32 {
    log!("IDirect3DDevice3::EnumTextureFormats");
    let Some(callback) = callback else {
        return E_INVALIDARG;
    };
    for format in texture_formats() {
        let mut pf = [0u8; 32];
        // SAFETY: local 32-byte DDPIXELFORMAT; game callback.
        let go_on = unsafe {
            format.write(pf.as_mut_ptr());
            callback(pf.as_mut_ptr(), context)
        };
        if go_on == 0 {
            break;
        }
    }
    S_OK
}

unsafe extern "system" fn dev_begin_scene(this: DevThis) -> i32 {
    trace!("IDirect3DDevice3::BeginScene");
    // SAFETY: `this` is live.
    unsafe { dev(this) }.inner.lock().in_scene = true;
    S_OK
}

unsafe extern "system" fn dev_end_scene(this: DevThis) -> i32 {
    trace!("IDirect3DDevice3::EndScene");
    // SAFETY: `this` is live.
    unsafe { dev(this) }.inner.lock().in_scene = false;
    S_OK
}

unimplemented_method!(
    dev_get_direct3d,
    "IDirect3DDevice3::GetDirect3D",
    DDERR_UNSUPPORTED,
    out
);

unsafe extern "system" fn dev_set_current_viewport(this: DevThis, viewport: *mut c_void) -> i32 {
    // SAFETY: the game passes a viewport pointer.
    let Some(vp) = (unsafe { Iface::<Viewport>::from_ptr(viewport, &VIEWPORT_VTBL) }) else {
        return E_INVALIDARG;
    };
    let vp = ComRef::from_borrowed(vp);
    // SAFETY: `this` is live.
    let mut state = unsafe { dev(this) }.inner.lock();
    bind_viewport(&vp, &state.target);
    state.viewport = Some(vp);
    S_OK
}

unsafe extern "system" fn dev_get_current_viewport(this: DevThis, out: *mut *mut c_void) -> i32 {
    // SAFETY: `this` is live.
    let state = unsafe { dev(this) }.inner.lock();
    match &state.viewport {
        Some(vp) => {
            // SAFETY: out parameter from the game.
            unsafe { com::write_out(out, vp.to_game()) };
            S_OK
        }
        None => D3DERR_NOCURRENTVIEWPORT,
    }
}

unsafe extern "system" fn dev_set_render_target(
    this: DevThis,
    target: *mut c_void,
    _flags: u32,
) -> i32 {
    // SAFETY: the game passes a surface pointer.
    let Some(target) = (unsafe { surface::from_ptr(target) }) else {
        return E_INVALIDARG;
    };
    let target = ComRef::from_borrowed(target);
    // SAFETY: `this` is live.
    let mut state = unsafe { dev(this) }.inner.lock();
    for vp in state.viewports.iter().chain(state.viewport.iter()) {
        bind_viewport(vp, &target);
    }
    state.target = target;
    S_OK
}

unsafe extern "system" fn dev_get_render_target(this: DevThis, out: *mut *mut c_void) -> i32 {
    // SAFETY: `this` is live; out parameter from the game.
    unsafe { com::write_out(out, dev(this).inner.lock().target.to_game()) };
    S_OK
}

unimplemented_method!(
    dev_begin,
    "IDirect3DDevice3::Begin",
    DDERR_UNSUPPORTED,
    prim,
    fvf,
    flags
);
unimplemented_method!(
    dev_begin_indexed,
    "IDirect3DDevice3::BeginIndexed",
    DDERR_UNSUPPORTED,
    prim,
    fvf,
    verts,
    count,
    flags
);
unimplemented_method!(
    dev_vertex,
    "IDirect3DDevice3::Vertex",
    DDERR_UNSUPPORTED,
    vertex
);
unimplemented_method!(
    dev_index,
    "IDirect3DDevice3::Index",
    DDERR_UNSUPPORTED,
    index
);
unimplemented_method!(dev_end, "IDirect3DDevice3::End", DDERR_UNSUPPORTED, flags);

unsafe extern "system" fn dev_get_render_state(this: DevThis, state: u32, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` is live.
    let value = unsafe { dev(this) }
        .inner
        .lock()
        .render_states
        .get(state as usize)
        .copied()
        .unwrap_or(0);
    // SAFETY: out parameter from the game.
    unsafe { out.write_unaligned(value) };
    S_OK
}

unsafe extern "system" fn dev_set_render_state(this: DevThis, state: u32, value: u32) -> i32 {
    trace!("IDirect3DDevice3::SetRenderState({state}, {value:#x})");
    // SAFETY: `this` is live.
    let mut device = unsafe { dev(this) }.inner.lock();
    if let Some(slot) = device.render_states.get_mut(state as usize) {
        *slot = value;
    }
    apply_legacy_state(&mut device, state as usize, value);
    S_OK
}

unsafe extern "system" fn dev_get_light_state(this: DevThis, state: u32, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` is live.
    let value = unsafe { dev(this) }
        .inner
        .lock()
        .light_states
        .get(state as usize)
        .copied()
        .unwrap_or(0);
    // SAFETY: out parameter from the game.
    unsafe { out.write_unaligned(value) };
    S_OK
}

unsafe extern "system" fn dev_set_light_state(this: DevThis, state: u32, value: u32) -> i32 {
    trace!("IDirect3DDevice3::SetLightState({state}, {value:#x})");
    // SAFETY: `this` is live.
    if let Some(slot) = unsafe { dev(this) }
        .inner
        .lock()
        .light_states
        .get_mut(state as usize)
    {
        *slot = value;
    }
    S_OK
}

/// Maps `D3DTRANSFORMSTATE_*` (world 1, view 2, projection 3) to an index.
fn transform_index(kind: u32) -> Option<usize> {
    match kind {
        1..=3 => Some((kind as usize).saturating_sub(1)),
        _ => None,
    }
}

/// # Safety
/// `m` must point at 16 readable floats.
unsafe fn read_matrix(m: *const f32) -> [f32; 16] {
    let mut out = [0f32; 16];
    for (i, v) in out.iter_mut().enumerate() {
        // SAFETY: per the contract above.
        *v = unsafe { m.add(i).read_unaligned() };
    }
    out
}

unsafe extern "system" fn dev_set_transform(this: DevThis, kind: u32, matrix: *const f32) -> i32 {
    let (Some(i), false) = (transform_index(kind), matrix.is_null()) else {
        return E_INVALIDARG;
    };
    trace!("IDirect3DDevice3::SetTransform({kind})");
    // SAFETY: `this` is live; D3DMATRIX is 16 floats.
    unsafe { dev(this).inner.lock().transforms[i] = read_matrix(matrix) };
    S_OK
}

unsafe extern "system" fn dev_get_transform(this: DevThis, kind: u32, matrix: *mut f32) -> i32 {
    let (Some(i), false) = (transform_index(kind), matrix.is_null()) else {
        return E_INVALIDARG;
    };
    // SAFETY: `this` is live.
    let m = unsafe { dev(this) }.inner.lock().transforms[i];
    for (k, v) in m.iter().enumerate() {
        // SAFETY: D3DMATRIX is 16 floats.
        unsafe { matrix.add(k).write_unaligned(*v) };
    }
    S_OK
}

unsafe extern "system" fn dev_multiply_transform(
    this: DevThis,
    kind: u32,
    matrix: *const f32,
) -> i32 {
    let (Some(i), false) = (transform_index(kind), matrix.is_null()) else {
        return E_INVALIDARG;
    };
    // SAFETY: D3DMATRIX is 16 floats.
    let m = unsafe { read_matrix(matrix) };
    // SAFETY: `this` is live.
    let mut state = unsafe { dev(this) }.inner.lock();
    state.transforms[i] = raster::mat_mul(&m, &state.transforms[i]);
    S_OK
}

unsafe extern "system" fn dev_draw_primitive(
    this: DevThis,
    prim: u32,
    fvf: u32,
    vertices: *const u8,
    count: u32,
    flags: u32,
) -> i32 {
    trace!(
        "IDirect3DDevice3::DrawPrimitive(prim {prim}, fvf {fvf:#x}, {count} vertices, flags {flags:#x})"
    );
    if vertices.is_null() {
        return E_INVALIDARG;
    }
    let stride = raster::fvf_stride(fvf);
    // SAFETY: the game passes `count` vertices of the FVF's size.
    let data =
        unsafe { std::slice::from_raw_parts(vertices, stride.saturating_mul(count as usize)) };
    // SAFETY: `this` is live.
    let state = unsafe { dev(this) }.inner.lock();
    draw(&state, prim, fvf, data, None);
    S_OK
}

unsafe extern "system" fn dev_draw_indexed_primitive(
    this: DevThis,
    prim: u32,
    fvf: u32,
    vertices: *const u8,
    vertex_count: u32,
    indices: *const u16,
    index_count: u32,
    flags: u32,
) -> i32 {
    trace!(
        "IDirect3DDevice3::DrawIndexedPrimitive(prim {prim}, fvf {fvf:#x}, {vertex_count} vertices, {index_count} indices, flags {flags:#x})"
    );
    if vertices.is_null() || indices.is_null() {
        return E_INVALIDARG;
    }
    let stride = raster::fvf_stride(fvf);
    // SAFETY: the game passes the stated numbers of vertices and indices.
    let (data, index_data) = unsafe {
        (
            std::slice::from_raw_parts(vertices, stride.saturating_mul(vertex_count as usize)),
            std::slice::from_raw_parts(indices, index_count as usize),
        )
    };
    // SAFETY: `this` is live.
    let state = unsafe { dev(this) }.inner.lock();
    draw(&state, prim, fvf, data, Some(index_data));
    S_OK
}

unimplemented_method!(
    dev_set_clip_status,
    "IDirect3DDevice3::SetClipStatus",
    S_OK,
    status
);
unimplemented_method!(
    dev_get_clip_status,
    "IDirect3DDevice3::GetClipStatus",
    DDERR_UNSUPPORTED,
    status
);
unimplemented_method!(
    dev_draw_primitive_strided,
    "IDirect3DDevice3::DrawPrimitiveStrided",
    DDERR_UNSUPPORTED,
    prim,
    fvf,
    data,
    count,
    flags
);
unimplemented_method!(
    dev_draw_indexed_primitive_strided,
    "IDirect3DDevice3::DrawIndexedPrimitiveStrided",
    DDERR_UNSUPPORTED,
    prim,
    fvf,
    data,
    vcount,
    indices,
    icount,
    flags
);
unimplemented_method!(
    dev_draw_primitive_vb,
    "IDirect3DDevice3::DrawPrimitiveVB",
    DDERR_UNSUPPORTED,
    prim,
    vb,
    start,
    count,
    flags
);
unimplemented_method!(
    dev_draw_indexed_primitive_vb,
    "IDirect3DDevice3::DrawIndexedPrimitiveVB",
    DDERR_UNSUPPORTED,
    prim,
    vb,
    indices,
    count,
    flags
);
unimplemented_method!(
    dev_compute_sphere_visibility,
    "IDirect3DDevice3::ComputeSphereVisibility",
    DDERR_UNSUPPORTED,
    centers,
    radii,
    count,
    flags,
    result
);

unsafe extern "system" fn dev_get_texture(this: DevThis, stage: u32, out: *mut *mut c_void) -> i32 {
    // SAFETY: `this` is live.
    let state = unsafe { dev(this) }.inner.lock();
    let texture = state.textures.get(stage as usize).and_then(|t| t.as_ref());
    let ptr = texture.map_or(std::ptr::null_mut(), |t| {
        texture_interface(t).cast::<c_void>()
    });
    // SAFETY: out parameter from the game.
    unsafe { com::write_out(out, ptr) };
    S_OK
}

unsafe extern "system" fn dev_set_texture(this: DevThis, stage: u32, texture: *mut c_void) -> i32 {
    // SAFETY: the game passes a texture pointer or null.
    let surface = unsafe { Iface::<Texture>::from_ptr(texture, &TEXTURE_VTBL) }
        .map(|t| t.inner.surface.clone());
    trace!(
        "IDirect3DDevice3::SetTexture({stage}, {})",
        if surface.is_some() { "texture" } else { "none" }
    );
    // SAFETY: `this` is live.
    if let Some(slot) = unsafe { dev(this) }
        .inner
        .lock()
        .textures
        .get_mut(stage as usize)
    {
        *slot = surface;
    }
    S_OK
}

unsafe extern "system" fn dev_get_texture_stage_state(
    this: DevThis,
    stage: u32,
    kind: u32,
    out: *mut u32,
) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` is live.
    let state = unsafe { dev(this) }.inner.lock();
    let value = state
        .stage_states
        .get(stage as usize)
        .and_then(|s| s.get(kind as usize))
        .copied()
        .unwrap_or(0);
    // SAFETY: out parameter from the game.
    unsafe { out.write_unaligned(value) };
    S_OK
}

unsafe extern "system" fn dev_set_texture_stage_state(
    this: DevThis,
    stage: u32,
    kind: u32,
    value: u32,
) -> i32 {
    trace!("IDirect3DDevice3::SetTextureStageState({stage}, {kind}, {value:#x})");
    // SAFETY: `this` is live.
    let mut state = unsafe { dev(this) }.inner.lock();
    if let Some(slot) = state
        .stage_states
        .get_mut(stage as usize)
        .and_then(|s| s.get_mut(kind as usize))
    {
        *slot = value;
    }
    S_OK
}

unsafe extern "system" fn dev_validate_device(_this: DevThis, passes: *mut u32) -> i32 {
    if !passes.is_null() {
        // SAFETY: out parameter from the game.
        unsafe { passes.write_unaligned(1) };
    }
    S_OK
}

/// Maps DirectX 5 render states onto the stage-0 texture states, as the
/// DirectX 6 runtime does.
fn apply_legacy_state(device: &mut DeviceState, state: usize, value: u32) {
    let stage = &mut device.stage_states[0];
    match state {
        raster::RS_TEXTUREHANDLE => {
            device.textures[0] = (value != 0).then(|| texture_by_handle(value)).flatten();
        }
        raster::RS_TEXTUREADDRESS => {
            stage[raster::TSS_ADDRESSU] = value;
            stage[raster::TSS_ADDRESSV] = value;
        }
        raster::RS_TEXTUREADDRESSU => stage[raster::TSS_ADDRESSU] = value,
        raster::RS_TEXTUREADDRESSV => stage[raster::TSS_ADDRESSV] = value,
        raster::RS_TEXTUREMAG => stage[raster::TSS_MAGFILTER] = if value == 1 { 1 } else { 2 },
        raster::RS_TEXTUREMIN => {
            // D3DFILTER_NEAREST, LINEAR, MIPNEAREST, MIPLINEAR,
            // LINEARMIPNEAREST, LINEARMIPLINEAR.
            stage[raster::TSS_MINFILTER] = if matches!(value, 1 | 3 | 4) { 1 } else { 2 };
        }
        raster::RS_TEXTUREMAPBLEND => {
            const TEXTURE: u32 = 2;
            const DIFFUSE: u32 = 0;
            let (color_op, alpha_op) = match value {
                // DECAL, COPY
                1 | 7 => (2, 2),
                // MODULATE
                2 => (4, raster::TOP_LEGACY_MODULATE_ALPHA),
                // DECALALPHA
                3 => (13, 3),
                // DECALMASK
                5 => (2, 3),
                // MODULATEMASK
                6 => (4, 3),
                // ADD
                8 => (7, 3),
                // MODULATEALPHA
                _ => (4, 4),
            };
            stage[raster::TSS_COLOROP] = color_op;
            stage[raster::TSS_COLORARG1] = TEXTURE;
            stage[raster::TSS_COLORARG2] = DIFFUSE;
            stage[raster::TSS_ALPHAOP] = alpha_op;
            stage[raster::TSS_ALPHAARG1] = TEXTURE;
            stage[raster::TSS_ALPHAARG2] = DIFFUSE;
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// IDirect3DViewport3

pub struct Viewport {
    state: Mutex<ViewportState>,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct ViewportState {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub min_z: f32,
    pub max_z: f32,
    pub background: u32,
}

impl Viewport {
    pub fn get(&self) -> ViewportState {
        *self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

static VIEWPORT_VTBL: Vtable = vtable![
    vp_query_interface,
    vp_add_ref,
    vp_release,
    vp_initialize,
    vp_get_viewport,
    vp_set_viewport,
    vp_transform_vertices,
    vp_light_elements,
    vp_set_background,
    vp_get_background,
    vp_set_background_depth,
    vp_get_background_depth,
    vp_clear,
    vp_add_light,
    vp_delete_light,
    vp_next_light,
    vp_get_viewport,
    vp_set_viewport,
    vp_set_background_depth,
    vp_get_background_depth,
    vp_clear2,
];

type VpThis = *mut Iface<Viewport>;

unsafe extern "system" fn vp_query_interface(
    _this: VpThis,
    _riid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: out parameter from the game.
    unsafe { com::write_out::<c_void>(out, std::ptr::null_mut()) };
    E_NOINTERFACE
}

unsafe extern "system" fn vp_add_ref(this: VpThis) -> u32 {
    // SAFETY: `this` is live.
    unsafe { &*this }.add_ref()
}

unsafe extern "system" fn vp_release(this: VpThis) -> u32 {
    // SAFETY: the game gives up one of its references.
    unsafe { Iface::release(this) }
}

unsafe extern "system" fn vp_initialize(_this: VpThis, _d3d: usize) -> i32 {
    S_OK
}

/// `GetViewport` and `GetViewport2` share a layout up to the extents.
unsafe extern "system" fn vp_get_viewport(this: VpThis, data: *mut u8) -> i32 {
    if data.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` is live.
    let v = unsafe { &*this }.inner.get();
    // SAFETY: D3DVIEWPORT and D3DVIEWPORT2 are 44 bytes.
    unsafe {
        wr(data, 4, v.x);
        wr(data, 8, v.y);
        wr(data, 12, v.width);
        wr(data, 16, v.height);
        wr(data, 36, v.min_z.to_bits());
        wr(data, 40, v.max_z.to_bits());
    }
    S_OK
}

unsafe extern "system" fn vp_set_viewport(this: VpThis, data: *const u8) -> i32 {
    if data.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: D3DVIEWPORT and D3DVIEWPORT2 are 44 bytes.
    let (x, y, width, height, min_z, max_z) = unsafe {
        (
            rd(data, 4),
            rd(data, 8),
            rd(data, 12),
            rd(data, 16),
            f32::from_bits(rd(data, 36)),
            f32::from_bits(rd(data, 40)),
        )
    };
    trace!("IDirect3DViewport3::SetViewport({x}, {y}, {width}x{height}, z {min_z}..{max_z})");
    // SAFETY: `this` is live.
    let mut state = unsafe { &*this }
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    state.x = x;
    state.y = y;
    state.width = width;
    state.height = height;
    state.min_z = min_z;
    state.max_z = if max_z > min_z { max_z } else { 1.0 };
    S_OK
}

unimplemented_method!(
    vp_transform_vertices,
    "IDirect3DViewport3::TransformVertices",
    DDERR_UNSUPPORTED,
    count,
    data,
    flags,
    offscreen
);
unimplemented_method!(
    vp_light_elements,
    "IDirect3DViewport3::LightElements",
    DDERR_UNSUPPORTED,
    count,
    data
);

unsafe extern "system" fn vp_set_background(this: VpThis, material: u32) -> i32 {
    // SAFETY: `this` is live.
    unsafe { &*this }
        .inner
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .background = material;
    S_OK
}

unimplemented_method!(
    vp_get_background,
    "IDirect3DViewport3::GetBackground",
    DDERR_UNSUPPORTED,
    material,
    valid
);
unimplemented_method!(
    vp_set_background_depth,
    "IDirect3DViewport3::SetBackgroundDepth",
    S_OK,
    surface
);
unimplemented_method!(
    vp_get_background_depth,
    "IDirect3DViewport3::GetBackgroundDepth",
    DDERR_UNSUPPORTED,
    surface,
    valid
);

fn pack_color(rgba: [f32; 4]) -> u32 {
    let c = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    (c(rgba[3]) << 24) | (c(rgba[0]) << 16) | (c(rgba[1]) << 8) | c(rgba[2])
}

unsafe extern "system" fn vp_clear(
    this: VpThis,
    count: u32,
    rects: *const raster::D3dRect,
    flags: u32,
) -> i32 {
    // SAFETY: `this` is live.
    let v = unsafe { &*this }.inner.get();
    let color = MATERIALS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(&v.background).copied())
        .map_or(0, |m| pack_color(m.diffuse));
    // SAFETY: the game passes `count` rectangles.
    unsafe { clear(this, count, rects, flags, color, 1.0) }
}

unsafe extern "system" fn vp_clear2(
    this: VpThis,
    count: u32,
    rects: *const raster::D3dRect,
    flags: u32,
    color: u32,
    z: f32,
    _stencil: u32,
) -> i32 {
    // SAFETY: the game passes `count` rectangles.
    unsafe { clear(this, count, rects, flags, color, z) }
}

/// The device a viewport was added to; clears go to its render target.
static VIEWPORT_TARGETS: Mutex<Vec<(usize, ComRef<Surface>)>> = Mutex::new(Vec::new());

/// # Safety
/// `rects` must point at `count` rectangles (or be null).
unsafe fn clear(
    this: VpThis,
    count: u32,
    rects: *const raster::D3dRect,
    flags: u32,
    color: u32,
    z: f32,
) -> i32 {
    let rect_list: Vec<raster::D3dRect> = if rects.is_null() {
        Vec::new()
    } else {
        // SAFETY: per the contract above.
        (0..count as usize)
            .map(|i| unsafe { rects.add(i).read_unaligned() })
            .collect()
    };
    trace!(
        "IDirect3DViewport3::Clear({} rects, flags {flags:#x}, color {color:#x}, z {z})",
        rect_list.len()
    );
    let target = VIEWPORT_TARGETS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .rev()
        .find(|(vp, _)| *vp == this as usize)
        .map(|(_, t)| t.clone());
    match target {
        Some(target) if super::gpu::active() => {
            super::gpu::clear(&target, &rect_list, flags, color, z);
        }
        Some(target) => raster::clear(&target, &rect_list, flags, color, z),
        None => trace!("IDirect3DViewport3::Clear: viewport not attached to a device"),
    }
    S_OK
}

/// Records which render target a viewport's clears go to.
pub fn bind_viewport(viewport: &ComRef<Viewport>, target: &ComRef<Surface>) {
    let mut targets = VIEWPORT_TARGETS.lock().unwrap_or_else(|e| e.into_inner());
    targets.retain(|(vp, _)| *vp != viewport.as_ptr() as usize);
    targets.push((viewport.as_ptr() as usize, target.clone()));
}

unimplemented_method!(vp_add_light, "IDirect3DViewport3::AddLight", S_OK, light);
unimplemented_method!(
    vp_delete_light,
    "IDirect3DViewport3::DeleteLight",
    S_OK,
    light
);
unimplemented_method!(
    vp_next_light,
    "IDirect3DViewport3::NextLight",
    DDERR_UNSUPPORTED,
    light,
    out,
    flags
);

// ---------------------------------------------------------------------------
// IDirect3DMaterial3

struct MaterialObject {
    handle: u32,
}

static MATERIAL_VTBL: Vtable = vtable![
    mat_query_interface,
    mat_add_ref,
    mat_release,
    mat_set_material,
    mat_get_material,
    mat_get_handle,
];

type MatThis = *mut Iface<MaterialObject>;

unsafe extern "system" fn mat_query_interface(
    _this: MatThis,
    _riid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: out parameter from the game.
    unsafe { com::write_out::<c_void>(out, std::ptr::null_mut()) };
    E_NOINTERFACE
}

unsafe extern "system" fn mat_add_ref(this: MatThis) -> u32 {
    // SAFETY: `this` is live.
    unsafe { &*this }.add_ref()
}

unsafe extern "system" fn mat_release(this: MatThis) -> u32 {
    // SAFETY: the game gives up one of its references.
    unsafe { Iface::release(this) }
}

unsafe extern "system" fn mat_set_material(this: MatThis, data: *const u8) -> i32 {
    if data.is_null() {
        return E_INVALIDARG;
    }
    // D3DMATERIAL: dwSize, then diffuse at offset 4 (four floats).
    // SAFETY: the game passes a D3DMATERIAL.
    let diffuse = unsafe { [4, 8, 12, 16].map(|o| f32::from_bits(rd(data, o))) };
    // SAFETY: `this` is live.
    let handle = unsafe { &*this }.inner.handle;
    MATERIALS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(handle, Material { diffuse });
    S_OK
}

unimplemented_method!(
    mat_get_material,
    "IDirect3DMaterial3::GetMaterial",
    DDERR_UNSUPPORTED,
    data
);

unsafe extern "system" fn mat_get_handle(this: MatThis, _device: usize, out: *mut u32) -> i32 {
    if !out.is_null() {
        // SAFETY: `this` is live; out parameter from the game.
        unsafe { out.write_unaligned((*this).inner.handle) };
    }
    S_OK
}

// ---------------------------------------------------------------------------
// IDirect3DTexture2 (a view of a surface)

pub struct Texture {
    surface: ComRef<Surface>,
}

static TEXTURE_VTBL: Vtable = vtable![
    tex_query_interface,
    tex_add_ref,
    tex_release,
    tex_get_handle,
    tex_palette_changed,
    tex_load,
];

type TexThis = *mut Iface<Texture>;

/// `IDirectDrawSurface4::QueryInterface(IID_IDirect3DTexture2)`.
pub fn texture_interface(surface: &ComRef<Surface>) -> *mut Iface<Texture> {
    Iface::create(
        &TEXTURE_VTBL,
        Texture {
            surface: surface.clone(),
        },
    )
}

unsafe extern "system" fn tex_query_interface(
    this: TexThis,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: the game passes a GUID pointer.
    let iid = unsafe { Guid::read(riid) };
    if iid == Some(IID_D3D_TEXTURE2) {
        // SAFETY: `this` is live; out parameter from the game.
        unsafe {
            (*this).add_ref();
            com::write_out(out, this);
        }
        return S_OK;
    }
    // Anything else is asked of the surface.
    // SAFETY: `this` is live.
    let surface = unsafe { &*this }.inner.surface.as_ptr();
    // SAFETY: the surface's QueryInterface with the game's arguments.
    unsafe { surface::query_interface_raw(surface, riid, out) }
}

unsafe extern "system" fn tex_add_ref(this: TexThis) -> u32 {
    // SAFETY: `this` is live.
    unsafe { &*this }.add_ref()
}

unsafe extern "system" fn tex_release(this: TexThis) -> u32 {
    // SAFETY: the game gives up one of its references.
    unsafe { Iface::release(this) }
}

unsafe extern "system" fn tex_get_handle(this: TexThis, _device: usize, out: *mut u32) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let handle = new_handle();
    // SAFETY: `this` is live.
    let surface = unsafe { &*this }.inner.surface.clone();
    TEXTURE_HANDLES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_or_insert_with(HashMap::new)
        .insert(handle, surface);
    // SAFETY: out parameter from the game.
    unsafe { out.write_unaligned(handle) };
    S_OK
}

unsafe extern "system" fn tex_palette_changed(_this: TexThis, _start: u32, _count: u32) -> i32 {
    S_OK
}

unsafe extern "system" fn tex_load(this: TexThis, source: *mut c_void) -> i32 {
    // SAFETY: the game passes a texture pointer.
    let Some(source) = (unsafe { Iface::<Texture>::from_ptr(source, &TEXTURE_VTBL) }) else {
        return E_INVALIDARG;
    };
    // SAFETY: `this` is live.
    let dst = unsafe { &*this }.inner.surface.clone();
    let src = source.inner.surface.clone();
    if dst.as_ptr() == src.as_ptr() {
        return S_OK;
    }
    // Copy each mip level of the source into the matching level.
    let mut pair = Some((dst, src));
    while let Some((d, s)) = pair.take() {
        {
            let src_state = s.get().inner.lock();
            let mut dst_state = d.get().inner.lock();
            let n = dst_state.pixels.len().min(src_state.pixels.len());
            dst_state.pixels[..n].copy_from_slice(&src_state.pixels[..n]);
            dst_state.touch();
            dst_state.src_key = src_state.src_key;
        }
        let next = |x: &ComRef<Surface>| x.get().inner.lock().attached.first().cloned();
        pair = next(&d).zip(next(&s));
    }
    S_OK
}
