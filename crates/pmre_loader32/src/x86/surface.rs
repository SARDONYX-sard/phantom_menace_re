//! `IDirectDrawSurface` (versions 1 to 4) kept in memory.
//!
//! The version 4 vtable starts with the version 1 to 3 methods in the same
//! order and with the same arities, so one table serves every version.
//! Structures that differ by version (`DDSURFACEDESC` and
//! `DDSURFACEDESC2`) carry their size, which the methods check.
//!
//! The primary surface is never shown on the desktop: flips and blits to
//! it publish its pixels to the launcher window.

use std::ffi::c_void;
use std::sync::{Mutex, MutexGuard};

use super::com::{
    self, ComRef, E_INVALIDARG, E_NOINTERFACE, Guid, Iface, S_OK, Vtable, trace,
    unimplemented_method, vtable,
};
use super::ddraw::{self, Clipper, Palette};
use super::log::log;
use super::present;

pub const DDERR_INVALIDRECT: i32 = 0x8876_0096_u32 as i32;
pub const DDERR_NOTFOUND: i32 = 0x8876_00FF_u32 as i32;
pub const DDERR_UNSUPPORTED: i32 = com::E_NOTIMPL;
pub const DDERR_NOCOLORKEY: i32 = 0x8876_00D7_u32 as i32;
pub const DDERR_NOPALETTEATTACHED: i32 = 0x8876_0230_u32 as i32;
pub const DDERR_NOCLIPPERATTACHED: i32 = 0x8876_0231_u32 as i32;

// DDSURFACEDESC(2) flags.
pub const DDSD_CAPS: u32 = 0x1;
pub const DDSD_HEIGHT: u32 = 0x2;
pub const DDSD_WIDTH: u32 = 0x4;
pub const DDSD_PITCH: u32 = 0x8;
pub const DDSD_BACKBUFFERCOUNT: u32 = 0x20;
pub const DDSD_ZBUFFERBITDEPTH: u32 = 0x40;
pub const DDSD_LPSURFACE: u32 = 0x800;
pub const DDSD_PIXELFORMAT: u32 = 0x1000;
pub const DDSD_CKSRCBLT: u32 = 0x1_0000;
pub const DDSD_MIPMAPCOUNT: u32 = 0x2_0000;
pub const DDSD_REFRESHRATE: u32 = 0x4_0000;

// DDSCAPS.
pub const DDSCAPS_BACKBUFFER: u32 = 0x4;
pub const DDSCAPS_COMPLEX: u32 = 0x8;
pub const DDSCAPS_FLIP: u32 = 0x10;
pub const DDSCAPS_FRONTBUFFER: u32 = 0x20;
pub const DDSCAPS_OFFSCREENPLAIN: u32 = 0x40;
pub const DDSCAPS_PRIMARYSURFACE: u32 = 0x200;
pub const DDSCAPS_SYSTEMMEMORY: u32 = 0x800;
pub const DDSCAPS_TEXTURE: u32 = 0x1000;
pub const DDSCAPS_3DDEVICE: u32 = 0x2000;
pub const DDSCAPS_VIDEOMEMORY: u32 = 0x4000;
pub const DDSCAPS_VISIBLE: u32 = 0x8000;
pub const DDSCAPS_ZBUFFER: u32 = 0x2_0000;
pub const DDSCAPS_MIPMAP: u32 = 0x40_0000;
pub const DDSCAPS_LOCALVIDMEM: u32 = 0x1000_0000;

// DDPIXELFORMAT flags.
pub const DDPF_ALPHAPIXELS: u32 = 0x1;
pub const DDPF_PALETTEINDEXED8: u32 = 0x20;
pub const DDPF_RGB: u32 = 0x40;
pub const DDPF_ZBUFFER: u32 = 0x400;

const DDBLT_COLORFILL: u32 = 0x400;
const DDBLT_KEYSRC: u32 = 0x8000;
const DDBLT_KEYSRCOVERRIDE: u32 = 0x1_0000;
const DDBLT_DEPTHFILL: u32 = 0x200_0000;
const DDBLTFAST_SRCCOLORKEY: u32 = 0x1;

const DDCKEY_SRCBLT: u32 = 0x8;

pub const DESC1_SIZE: u32 = 108;
pub const DESC2_SIZE: u32 = 124;

pub const IID_SURFACE: Guid = Guid::new(
    0x6C14_DB81,
    0xA733,
    0x11CE,
    [0xA5, 0x21, 0x00, 0x20, 0xAF, 0x0B, 0xE5, 0x60],
);
pub const IID_SURFACE2: Guid = Guid::new(
    0x5780_5885,
    0x6EEC,
    0x11CF,
    [0x94, 0x41, 0xA8, 0x23, 0x03, 0xC1, 0x0E, 0x27],
);
pub const IID_SURFACE3: Guid = Guid::new(
    0xDA04_4E00,
    0x69B2,
    0x11D0,
    [0xA1, 0xD5, 0x00, 0xAA, 0x00, 0xB8, 0xDF, 0xBB],
);
pub const IID_SURFACE4: Guid = Guid::new(
    0x0B2B_8630,
    0xAD35,
    0x11D0,
    [0x8E, 0xA6, 0x00, 0x60, 0x97, 0x97, 0xEA, 0x5B],
);
pub const IID_UNKNOWN: Guid = Guid::new(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

/// Reads a little-endian u32 at `off` bytes from `p`.
///
/// # Safety
/// `p + off .. p + off + 4` must be readable.
pub unsafe fn rd(p: *const u8, off: usize) -> u32 {
    // SAFETY: per the contract above.
    unsafe { p.add(off).cast::<u32>().read_unaligned() }
}

/// Writes a u32 at `off` bytes from `p`.
///
/// # Safety
/// `p + off .. p + off + 4` must be writable.
pub unsafe fn wr(p: *mut u8, off: usize, v: u32) {
    // SAFETY: per the contract above.
    unsafe { p.add(off).cast::<u32>().write_unaligned(v) }
}

/// `DDPIXELFORMAT` without its size field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelFormat {
    pub flags: u32,
    pub fourcc: u32,
    pub bits: u32,
    pub r: u32,
    pub g: u32,
    pub b: u32,
    pub a: u32,
}

impl PixelFormat {
    pub const RGB565: PixelFormat = PixelFormat {
        flags: DDPF_RGB,
        fourcc: 0,
        bits: 16,
        r: 0xF800,
        g: 0x07E0,
        b: 0x001F,
        a: 0,
    };

    pub fn zbuffer(bits: u32) -> PixelFormat {
        PixelFormat {
            flags: DDPF_ZBUFFER,
            fourcc: 0,
            bits,
            r: 0,
            g: if bits >= 32 {
                u32::MAX
            } else {
                (1u32 << bits).wrapping_sub(1)
            },
            b: 0,
            a: 0,
        }
    }

    pub fn bytes(&self) -> usize {
        (self.bits as usize).div_ceil(8).max(1)
    }

    /// # Safety
    /// `p` must point at a readable `DDPIXELFORMAT` (32 bytes).
    pub unsafe fn read(p: *const u8) -> PixelFormat {
        // SAFETY: per the contract above.
        unsafe {
            PixelFormat {
                flags: rd(p, 4),
                fourcc: rd(p, 8),
                bits: rd(p, 12),
                r: rd(p, 16),
                g: rd(p, 20),
                b: rd(p, 24),
                a: rd(p, 28),
            }
        }
    }

    /// # Safety
    /// `p` must point at a writable `DDPIXELFORMAT` (32 bytes).
    pub unsafe fn write(&self, p: *mut u8) {
        // SAFETY: per the contract above.
        unsafe {
            wr(p, 0, 32);
            wr(p, 4, self.flags);
            wr(p, 8, self.fourcc);
            wr(p, 12, self.bits);
            wr(p, 16, self.r);
            wr(p, 20, self.g);
            wr(p, 24, self.b);
            wr(p, 28, self.a);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    /// # Safety
    /// `p` must be null or point at a readable `RECT`.
    unsafe fn read(p: *const Rect) -> Option<Rect> {
        // SAFETY: per the contract above.
        (!p.is_null()).then(|| unsafe { p.read_unaligned() })
    }

    fn width(&self) -> i32 {
        self.right.saturating_sub(self.left)
    }

    fn height(&self) -> i32 {
        self.bottom.saturating_sub(self.top)
    }
}

/// The mutable part of a surface.
pub struct SurfaceState {
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub format: PixelFormat,
    pub caps: u32,
    pub pixels: Box<[u8]>,
    pub src_key: Option<(u32, u32)>,
    pub palette: Option<ComRef<Palette>>,
    pub clipper: Option<ComRef<Clipper>>,
    /// Attached surfaces: the back buffer of a flipping chain, the next mip
    /// level, or a z-buffer.
    pub attached: Vec<ComRef<Surface>>,
    /// Set by flips and blits into the primary, cleared when presented.
    locked: bool,
    /// Unique for the life of the process (GPU caches key on it).
    pub id: u64,
    /// Bumped whenever the CPU-side pixels change.
    pub generation: u64,
    /// The GPU copy of a render target or z-buffer, at the internal scale.
    pub gpu: Option<Box<super::gpu::Target>>,
    /// The GPU copy holds newer contents than `pixels`.
    pub gpu_newer: bool,
    /// `pixels` hold newer contents than the GPU copy.
    pub cpu_dirty: bool,
}

pub struct Surface {
    state: Mutex<SurfaceState>,
}

impl Surface {
    pub fn lock(&self) -> MutexGuard<'_, SurfaceState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

pub static SURFACE_VTBL: Vtable = vtable![
    query_interface,
    add_ref,
    release,
    add_attached_surface,
    add_overlay_dirty_rect,
    blt,
    blt_batch,
    blt_fast,
    delete_attached_surface,
    enum_attached_surfaces,
    enum_overlay_z_orders,
    flip,
    get_attached_surface,
    get_blt_status,
    get_caps,
    get_clipper,
    get_color_key,
    get_dc,
    get_flip_status,
    get_overlay_position,
    get_palette,
    get_pixel_format,
    get_surface_desc,
    initialize,
    is_lost,
    lock,
    release_dc,
    restore,
    set_clipper,
    set_color_key,
    set_overlay_position,
    set_palette,
    unlock,
    update_overlay,
    update_overlay_display,
    update_overlay_z_order,
    get_dd_interface,
    page_lock,
    page_unlock,
    set_surface_desc,
    set_private_data,
    get_private_data,
    free_private_data,
    get_uniqueness_value,
    change_uniqueness_value,
];

static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Creates one surface and returns it with one reference.
pub fn create(width: u32, height: u32, format: PixelFormat, caps: u32) -> ComRef<Surface> {
    let row = (width as usize).saturating_mul(format.bytes());
    let pitch = row.next_multiple_of(4);
    let len = pitch.saturating_mul(height as usize);
    let state = SurfaceState {
        width,
        height,
        pitch: u32::try_from(pitch).unwrap_or(u32::MAX),
        format,
        caps,
        pixels: vec![0; len].into_boxed_slice(),
        src_key: None,
        palette: None,
        clipper: None,
        attached: Vec::new(),
        locked: false,
        id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        generation: 0,
        gpu: None,
        gpu_newer: false,
        cpu_dirty: false,
    };
    let ptr = Iface::create(
        &SURFACE_VTBL,
        Surface {
            state: Mutex::new(state),
        },
    );
    // SAFETY: fresh from create, with its one reference.
    unsafe { ComRef::from_owned(ptr) }.unwrap_or_else(|| unreachable!("Box::into_raw is non-null"))
}

/// Returns our surface behind a pointer the game passed.
///
/// # Safety
/// `ptr` must be null or a COM interface pointer.
pub unsafe fn from_ptr<'a>(ptr: *const c_void) -> Option<&'a Iface<Surface>> {
    // SAFETY: per the contract above.
    unsafe { Iface::from_ptr(ptr, &SURFACE_VTBL) }
}

/// Fills a `DDSURFACEDESC` or `DDSURFACEDESC2` from a surface.
///
/// # Safety
/// `desc` must point at a writable descriptor whose `dwSize` is set.
pub unsafe fn write_desc(state: &SurfaceState, desc: *mut u8) -> Result<(), i32> {
    // SAFETY: per the contract above.
    let size = unsafe { rd(desc, 0) };
    if size != DESC1_SIZE && size != DESC2_SIZE {
        return Err(E_INVALIDARG);
    }
    let mut flags = DDSD_CAPS | DDSD_HEIGHT | DDSD_WIDTH | DDSD_PITCH | DDSD_PIXELFORMAT;
    if state.src_key.is_some() {
        flags |= DDSD_CKSRCBLT;
    }
    // SAFETY: the descriptor is `size` bytes long.
    unsafe {
        std::ptr::write_bytes(desc, 0, size as usize);
        wr(desc, 0, size);
        wr(desc, 4, flags);
        wr(desc, 8, state.height);
        wr(desc, 12, state.width);
        wr(desc, 16, state.pitch);
        if let Some((low, high)) = state.src_key {
            wr(desc, 64, low);
            wr(desc, 68, high);
        }
        state.format.write(desc.add(72));
        wr(desc, 104, state.caps);
    }
    Ok(())
}

impl SurfaceState {
    fn bounds(&self) -> Rect {
        Rect {
            left: 0,
            top: 0,
            right: i32::try_from(self.width).unwrap_or(i32::MAX),
            bottom: i32::try_from(self.height).unwrap_or(i32::MAX),
        }
    }

    /// Records that the CPU-side pixels changed.
    pub fn touch(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.cpu_dirty = true;
    }

    /// Makes `pixels` current before the CPU reads or writes them.
    pub fn cpu_access(&mut self) {
        if self.gpu_newer {
            super::gpu::read_back(self);
            self.gpu_newer = false;
        }
    }

    /// Whether 3D rendering or presentation can target this surface.
    pub fn is_render_target(&self) -> bool {
        self.caps & (DDSCAPS_3DDEVICE | DDSCAPS_BACKBUFFER | DDSCAPS_PRIMARYSURFACE) != 0
    }

    fn is_primary(&self) -> bool {
        self.caps & DDSCAPS_PRIMARYSURFACE != 0
    }

    /// Converts the pixels to RGBA8.
    pub fn to_rgba(&self) -> Vec<u8> {
        let w = self.width as usize;
        let h = self.height as usize;
        let mut out = Vec::with_capacity(w.saturating_mul(h).saturating_mul(4));
        let pitch = self.pitch as usize;
        let f = self.format;
        if f.flags & DDPF_PALETTEINDEXED8 != 0 {
            let entries = self
                .palette
                .as_ref()
                .map(|p| p.get().inner.entries())
                .unwrap_or([0; 256]);
            for row in self.pixels.chunks(pitch).take(h) {
                for &i in row.iter().take(w) {
                    let e = entries[usize::from(i)];
                    out.extend_from_slice(&[e as u8, (e >> 8) as u8, (e >> 16) as u8, 255]);
                }
            }
            return out;
        }
        let channels = [Channel::new(f.r), Channel::new(f.g), Channel::new(f.b)];
        let bytes = f.bytes();
        if bytes == 2 {
            // 16-bit: one table lookup per pixel.
            type Table = (PixelFormat, Box<[[u8; 4]]>);
            static LUT: Mutex<Option<Table>> = Mutex::new(None);
            let mut lut = LUT.lock().unwrap_or_else(|e| e.into_inner());
            if lut.as_ref().is_none_or(|(format, _)| *format != f) {
                let table = (0..=u32::from(u16::MAX))
                    .map(|v| {
                        [
                            channels[0].expand(v),
                            channels[1].expand(v),
                            channels[2].expand(v),
                            255,
                        ]
                    })
                    .collect();
                *lut = Some((f, table));
            }
            let table = lut.as_ref().map(|(_, t)| t).expect("just filled");
            for row in self.pixels.chunks(pitch).take(h) {
                for px in row.as_chunks::<2>().0.iter().take(w) {
                    out.extend_from_slice(&table[usize::from(u16::from_le_bytes(*px))]);
                }
            }
            return out;
        }
        for row in self.pixels.chunks(pitch).take(h) {
            for px in row.chunks_exact(bytes).take(w) {
                let v = read_px(px);
                out.extend_from_slice(&[
                    channels[0].expand(v),
                    channels[1].expand(v),
                    channels[2].expand(v),
                    255,
                ]);
            }
        }
        out
    }
}

/// A colour channel given by its mask.
struct Channel {
    mask: u32,
    shift: u32,
    bits: u32,
}

impl Channel {
    fn new(mask: u32) -> Self {
        Channel {
            mask,
            shift: mask.trailing_zeros().min(31),
            bits: mask.count_ones(),
        }
    }

    fn expand(&self, v: u32) -> u8 {
        if self.bits == 0 {
            return 0;
        }
        let c = (v & self.mask) >> self.shift;
        if self.bits >= 8 {
            (c >> self.bits.saturating_sub(8)) as u8
        } else {
            // Replicate the high bits into the low ones.
            let max = (1u32 << self.bits).saturating_sub(1).max(1);
            (c.saturating_mul(255).checked_div(max).unwrap_or(0)) as u8
        }
    }
}

fn read_px(px: &[u8]) -> u32 {
    let mut b = [0u8; 4];
    let n = px.len().min(4);
    b[..n].copy_from_slice(&px[..n]);
    u32::from_le_bytes(b)
}

fn write_px(px: &mut [u8], v: u32) {
    let n = px.len().min(4);
    px[..n].copy_from_slice(&v.to_le_bytes()[..n]);
}

/// Publishes the primary surface to the window.
pub fn present_state(state: &SurfaceState) {
    let start = std::time::Instant::now();
    let rgba = state.to_rgba();
    present::perf::add(&present::perf::PRESENT_NS, start);
    present::publish(present::Frame {
        width: state.width as usize,
        height: state.height as usize,
        rgba,
    });
}

/// Clips `dst` (and `src` by the same amounts) to the surfaces' bounds.
/// Returns `None` when nothing is left.
fn clip(mut dst: Rect, mut src: Rect, dst_bounds: Rect, src_bounds: Rect) -> Option<(Rect, Rect)> {
    let stretched = dst.width() != src.width() || dst.height() != src.height();
    if stretched {
        // Clipping a stretched blit exactly is not needed by the game so far.
        dst = intersect(dst, dst_bounds)?;
        src = intersect(src, src_bounds)?;
        return Some((dst, src));
    }
    let shrink = |d: &mut Rect, s: &mut Rect, b: Rect| {
        let l = b.left.saturating_sub(d.left).max(0);
        let t = b.top.saturating_sub(d.top).max(0);
        let r = d.right.saturating_sub(b.right).max(0);
        let bo = d.bottom.saturating_sub(b.bottom).max(0);
        d.left = d.left.saturating_add(l);
        s.left = s.left.saturating_add(l);
        d.top = d.top.saturating_add(t);
        s.top = s.top.saturating_add(t);
        d.right = d.right.saturating_sub(r);
        s.right = s.right.saturating_sub(r);
        d.bottom = d.bottom.saturating_sub(bo);
        s.bottom = s.bottom.saturating_sub(bo);
    };
    shrink(&mut dst, &mut src, dst_bounds);
    shrink(&mut src, &mut dst, src_bounds);
    (dst.width() > 0 && dst.height() > 0).then_some((dst, src))
}

fn intersect(a: Rect, b: Rect) -> Option<Rect> {
    let r = Rect {
        left: a.left.max(b.left),
        top: a.top.max(b.top),
        right: a.right.min(b.right),
        bottom: a.bottom.min(b.bottom),
    };
    (r.width() > 0 && r.height() > 0).then_some(r)
}

/// Source pixels for a blit.
struct Source<'a> {
    pixels: &'a [u8],
    pitch: usize,
    bounds: Rect,
    bytes: usize,
}

/// Copies `src_rect` of `src` to `dst_rect` of `dst`, stretching with
/// nearest-neighbour sampling, skipping source pixels within `key`.
fn copy_rect(
    dst: &mut SurfaceState,
    dst_rect: Rect,
    src: &Source<'_>,
    src_rect: Rect,
    key: Option<(u32, u32)>,
) {
    let Some((d, s)) = clip(dst_rect, src_rect, dst.bounds(), src.bounds) else {
        return;
    };
    let bytes = dst.format.bytes();
    if bytes != src.bytes {
        trace!(
            "blit between {}-byte and {}-byte formats skipped",
            src.bytes, bytes
        );
        return;
    }
    let dpitch = dst.pitch as usize;
    let (dw, dh) = (d.width() as usize, d.height() as usize);
    let (sw, sh) = (s.width() as usize, s.height() as usize);
    let same_size = dw == sw && dh == sh;
    for y in 0..dh {
        let sy = if same_size {
            y
        } else {
            y.saturating_mul(sh).checked_div(dh).unwrap_or(0)
        };
        let doff = (d.top as usize)
            .saturating_add(y)
            .saturating_mul(dpitch)
            .saturating_add((d.left as usize).saturating_mul(bytes));
        let soff = (s.top as usize)
            .saturating_add(sy)
            .saturating_mul(src.pitch)
            .saturating_add((s.left as usize).saturating_mul(bytes));
        let row_len = dw.saturating_mul(bytes);
        let Some(drow) = dst.pixels.get_mut(doff..doff.saturating_add(row_len)) else {
            return;
        };
        if same_size && key.is_none() {
            let Some(srow) = src.pixels.get(soff..soff.saturating_add(row_len)) else {
                return;
            };
            drow.copy_from_slice(srow);
            continue;
        }
        for (x, dpx) in drow.chunks_exact_mut(bytes).enumerate() {
            let sx = if same_size {
                x
            } else {
                x.saturating_mul(sw).checked_div(dw).unwrap_or(0)
            };
            let at = soff.saturating_add(sx.saturating_mul(bytes));
            let Some(spx) = src.pixels.get(at..at.saturating_add(bytes)) else {
                break;
            };
            if let Some((low, high)) = key {
                let v = read_px(spx);
                if (low..=high).contains(&v) {
                    continue;
                }
            }
            dpx.copy_from_slice(spx);
        }
    }
}

fn fill_rect(dst: &mut SurfaceState, rect: Rect, value: u32) {
    let Some(r) = intersect(rect, dst.bounds()) else {
        return;
    };
    if dst.caps & DDSCAPS_ZBUFFER != 0 && dst.gpu.is_some() {
        // A z-buffer is only used by the GPU once it has a GPU copy.
        let max = dst.format.bits.min(32);
        let max = if max >= 32 { u32::MAX as f32 } else { (1u64 << max).saturating_sub(1) as f32 };
        super::gpu::clear_depth(dst, value as f32 / max.max(1.0));
        return;
    }
    dst.cpu_access();
    dst.touch();
    let bytes = dst.format.bytes();
    let pitch = dst.pitch as usize;
    for y in r.top as usize..r.bottom as usize {
        let start = y
            .saturating_mul(pitch)
            .saturating_add((r.left as usize).saturating_mul(bytes));
        let end = start.saturating_add((r.width() as usize).saturating_mul(bytes));
        if let Some(row) = dst.pixels.get_mut(start..end) {
            for px in row.chunks_exact_mut(bytes) {
                write_px(px, value);
            }
        }
    }
}

/// Blits from `src` (which may be `dst` itself) into `dst`.
fn blit(
    dst: &Iface<Surface>,
    dst_rect: Option<Rect>,
    src: &Iface<Surface>,
    src_rect: Option<Rect>,
    key: KeyChoice,
) {
    let same = std::ptr::eq(dst, src);
    // A blit within one surface copies the source first: the surface's lock
    // cannot be taken twice.
    let copy;
    let mut src_guard;
    let (source, src_key) = if same {
        let mut state = dst.inner.lock();
        state.cpu_access();
        copy = state.pixels.clone();
        let key = state.src_key;
        let bounds = state.bounds();
        (
            Source {
                pixels: &copy,
                pitch: state.pitch as usize,
                bounds,
                bytes: state.format.bytes(),
            },
            key,
        )
    } else {
        src_guard = src.inner.lock();
        src_guard.cpu_access();
        (
            Source {
                pixels: &src_guard.pixels,
                pitch: src_guard.pitch as usize,
                bounds: src_guard.bounds(),
                bytes: src_guard.format.bytes(),
            },
            src_guard.src_key,
        )
    };
    let key = match key {
        KeyChoice::None => None,
        KeyChoice::Source => src_key,
        KeyChoice::Override(k) => Some(k),
    };
    let src_rect = src_rect.unwrap_or(source.bounds);
    let mut d = dst.inner.lock();
    d.cpu_access();
    d.touch();
    let dst_rect = dst_rect.unwrap_or_else(|| d.bounds());
    copy_rect(&mut d, dst_rect, &source, src_rect, key);
    if d.is_primary() {
        present_state(&d);
    }
}

/// What a flip moves between the surfaces of a chain.
struct Contents {
    pixels: Box<[u8]>,
    gpu: Option<Box<super::gpu::Target>>,
    gpu_newer: bool,
    cpu_dirty: bool,
}

impl Contents {
    fn take(state: &mut SurfaceState) -> Contents {
        Contents {
            pixels: std::mem::take(&mut state.pixels),
            gpu: state.gpu.take(),
            gpu_newer: std::mem::take(&mut state.gpu_newer),
            cpu_dirty: std::mem::take(&mut state.cpu_dirty),
        }
    }

    fn put(self, state: &mut SurfaceState) {
        state.pixels = self.pixels;
        state.gpu = self.gpu;
        state.gpu_newer = self.gpu_newer;
        state.cpu_dirty = self.cpu_dirty;
        state.generation = state.generation.wrapping_add(1);
    }

    /// Puts `self` into `state` and returns what was there.
    fn swap_into(self, state: &mut SurfaceState) -> Contents {
        let old = Contents::take(state);
        self.put(state);
        old
    }
}

enum KeyChoice {
    None,
    Source,
    Override((u32, u32)),
}

// ---------------------------------------------------------------------------
// Methods

type This = *mut Iface<Surface>;

/// # Safety
/// `this` must be a live surface interface the game holds.
unsafe fn me<'a>(this: This) -> &'a Iface<Surface> {
    // SAFETY: per the contract above.
    unsafe { &*this }
}

/// The surface's `QueryInterface`, for interfaces that forward to it.
///
/// # Safety
/// As for a call from the game.
pub unsafe fn query_interface_raw(this: This, riid: *const Guid, out: *mut *mut c_void) -> i32 {
    // SAFETY: per the contract above.
    unsafe { query_interface(this, riid, out) }
}

unsafe extern "system" fn query_interface(
    this: This,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> i32 {
    // SAFETY: the game passes a GUID pointer.
    let iid = unsafe { Guid::read(riid) };
    match iid {
        Some(g)
            if [
                IID_UNKNOWN,
                IID_SURFACE,
                IID_SURFACE2,
                IID_SURFACE3,
                IID_SURFACE4,
            ]
            .contains(&g) =>
        {
            // SAFETY: `this` is live.
            unsafe { me(this) }.add_ref();
            // SAFETY: out parameter from the game.
            unsafe { com::write_out(out, this) };
            S_OK
        }
        Some(g) if g == super::d3d::IID_D3D_TEXTURE2 => {
            // SAFETY: `this` is live.
            let surface = ComRef::from_borrowed(unsafe { me(this) });
            // SAFETY: out parameter from the game.
            unsafe { com::write_out(out, super::d3d::texture_interface(&surface)) };
            S_OK
        }
        other => {
            log!(
                "IDirectDrawSurface::QueryInterface({}) unsupported",
                other.map_or_else(|| "null".to_owned(), |g| g.to_string())
            );
            // SAFETY: out parameter from the game.
            unsafe { com::write_out::<c_void>(out, std::ptr::null_mut()) };
            E_NOINTERFACE
        }
    }
}

unsafe extern "system" fn add_ref(this: This) -> u32 {
    // SAFETY: `this` is live.
    unsafe { me(this) }.add_ref()
}

unsafe extern "system" fn release(this: This) -> u32 {
    // SAFETY: the game gives up one of its references.
    unsafe { Iface::release(this) }
}

unsafe extern "system" fn add_attached_surface(this: This, other: *mut c_void) -> i32 {
    // SAFETY: the game passes a surface pointer.
    let Some(other) = (unsafe { from_ptr(other) }) else {
        return E_INVALIDARG;
    };
    trace!(
        "IDirectDrawSurface::AddAttachedSurface(caps {:#x})",
        other.inner.lock().caps
    );
    // SAFETY: `this` is live.
    unsafe { me(this) }
        .inner
        .lock()
        .attached
        .push(ComRef::from_borrowed(other));
    S_OK
}

unimplemented_method!(
    add_overlay_dirty_rect,
    "IDirectDrawSurface::AddOverlayDirtyRect",
    S_OK,
    rect
);

unsafe extern "system" fn blt(
    this: This,
    dst_rect: *const Rect,
    src: *mut c_void,
    src_rect: *const Rect,
    flags: u32,
    fx: *const u8,
) -> i32 {
    // SAFETY: `this` is live; rectangles and fx come from the game.
    let (dst, dst_rect, src_rect) =
        unsafe { (me(this), Rect::read(dst_rect), Rect::read(src_rect)) };
    trace!("IDirectDrawSurface::Blt(dst {dst_rect:?}, src {src_rect:?}, flags {flags:#x})");
    if flags & (DDBLT_COLORFILL | DDBLT_DEPTHFILL) != 0 {
        if fx.is_null() {
            return E_INVALIDARG;
        }
        // dwFillColor and dwFillDepth share offset 80 of DDBLTFX.
        // SAFETY: DDBLTFX is 100 bytes.
        let value = unsafe { rd(fx, 80) };
        let mut d = dst.inner.lock();
        if d.is_render_target() {
            present::perf::op('f');
        }
        let rect = dst_rect.unwrap_or_else(|| d.bounds());
        fill_rect(&mut d, rect, value);
        if d.is_primary() {
            present_state(&d);
        }
        return S_OK;
    }
    // SAFETY: the game passes a surface pointer.
    let Some(source) = (unsafe { from_ptr(src) }) else {
        trace!("IDirectDrawSurface::Blt: unsupported flags {flags:#x} without a source");
        return S_OK;
    };
    let key = if flags & DDBLT_KEYSRCOVERRIDE != 0 && !fx.is_null() {
        // SAFETY: ddckSrcColorkey is at offset 92 of DDBLTFX.
        KeyChoice::Override(unsafe { (rd(fx, 92), rd(fx, 96)) })
    } else if flags & DDBLT_KEYSRC != 0 {
        KeyChoice::Source
    } else {
        KeyChoice::None
    };
    if dst.inner.lock().is_render_target() {
        present::perf::op('B');
    }
    if !std::ptr::eq(dst, source) && source.inner.lock().is_render_target() {
        present::perf::op('s');
    }
    blit(dst, dst_rect, source, src_rect, key);
    S_OK
}

unimplemented_method!(
    blt_batch,
    "IDirectDrawSurface::BltBatch",
    DDERR_UNSUPPORTED,
    batch,
    count,
    flags
);

unsafe extern "system" fn blt_fast(
    this: This,
    x: u32,
    y: u32,
    src: *mut c_void,
    src_rect: *const Rect,
    trans: u32,
) -> i32 {
    // SAFETY: `this` is live; the rectangle comes from the game.
    let (dst, src_rect) = unsafe { (me(this), Rect::read(src_rect)) };
    // SAFETY: the game passes a surface pointer.
    let Some(source) = (unsafe { from_ptr(src) }) else {
        return E_INVALIDARG;
    };
    trace!("IDirectDrawSurface::BltFast({x}, {y}, src {src_rect:?}, trans {trans:#x})");
    let src_rect = src_rect.unwrap_or_else(|| source.inner.lock().bounds());
    let (x, y) = (x as i32, y as i32);
    let dst_rect = Rect {
        left: x,
        top: y,
        right: x.saturating_add(src_rect.width()),
        bottom: y.saturating_add(src_rect.height()),
    };
    let key = if trans & DDBLTFAST_SRCCOLORKEY != 0 {
        KeyChoice::Source
    } else {
        KeyChoice::None
    };
    if dst.inner.lock().is_render_target() {
        present::perf::op('b');
    }
    if !std::ptr::eq(dst, source) && source.inner.lock().is_render_target() {
        present::perf::op('s');
    }
    blit(dst, Some(dst_rect), source, Some(src_rect), key);
    S_OK
}

unsafe extern "system" fn delete_attached_surface(
    this: This,
    _flags: u32,
    other: *mut c_void,
) -> i32 {
    // SAFETY: `this` is live.
    let mut state = unsafe { me(this) }.inner.lock();
    if other.is_null() {
        state.attached.clear();
        return S_OK;
    }
    let before = state.attached.len();
    state
        .attached
        .retain(|a| a.as_ptr().cast::<c_void>() != other);
    if state.attached.len() == before {
        DDERR_NOTFOUND
    } else {
        S_OK
    }
}

type EnumSurfacesCallback = unsafe extern "system" fn(*mut c_void, *mut u8, *mut c_void) -> i32;

unsafe extern "system" fn enum_attached_surfaces(
    this: This,
    context: *mut c_void,
    callback: Option<EnumSurfacesCallback>,
) -> i32 {
    let Some(callback) = callback else {
        return E_INVALIDARG;
    };
    // SAFETY: `this` is live.
    let attached: Vec<ComRef<Surface>> = unsafe { me(this) }.inner.lock().attached.clone();
    trace!(
        "IDirectDrawSurface::EnumAttachedSurfaces: {} surfaces",
        attached.len()
    );
    for surface in attached {
        let mut desc = [0u8; DESC2_SIZE as usize];
        // SAFETY: desc is a DDSURFACEDESC2 buffer.
        unsafe {
            wr(desc.as_mut_ptr(), 0, DESC2_SIZE);
            let _ = write_desc(&surface.get().inner.lock(), desc.as_mut_ptr());
        }
        // The callback receives a reference it must release.
        // SAFETY: game callback with the documented arguments.
        let go_on = unsafe { callback(surface.to_game().cast(), desc.as_mut_ptr(), context) };
        if go_on == 0 {
            break;
        }
    }
    S_OK
}

unimplemented_method!(
    enum_overlay_z_orders,
    "IDirectDrawSurface::EnumOverlayZOrders",
    DDERR_UNSUPPORTED,
    flags,
    context,
    callback
);

unsafe extern "system" fn flip(this: This, _target: *mut c_void, _flags: u32) -> i32 {
    // Pausing holds the game here, before any surface is locked.
    present::pause_point();
    // SAFETY: `this` is live.
    let front = unsafe { me(this) };
    // The chain: front buffer, then each surface's flippable attachment.
    let mut chain = vec![ComRef::from_borrowed(front)];
    loop {
        let next = {
            let Some(last) = chain.last() else { break };
            let state = last.get().inner.lock();
            state
                .attached
                .iter()
                .find(|a| a.get().inner.lock().caps & DDSCAPS_ZBUFFER == 0)
                .cloned()
        };
        match next {
            Some(n) if !chain.iter().any(|c| c.as_ptr() == n.as_ptr()) => chain.push(n),
            _ => break,
        }
    }
    if chain.len() < 2 {
        trace!("IDirectDrawSurface::Flip without a back buffer");
        return S_OK;
    }
    // Rotate the contents: each surface takes its successor's pixels and
    // GPU copy.
    let mut first = {
        let mut state = chain[0].get().inner.lock();
        Contents::take(&mut state)
    };
    for i in (1..chain.len()).rev() {
        let mut state = chain[i].get().inner.lock();
        first = first.swap_into(&mut state);
    }
    let mut front_state = front.inner.lock();
    first.put(&mut front_state);
    trace!("IDirectDrawSurface::Flip ({} buffers)", chain.len());
    present::perf::op('F');
    if front_state.gpu_newer {
        super::gpu::present(&front_state);
    } else {
        present_state(&front_state);
    }
    S_OK
}

unsafe extern "system" fn get_attached_surface(
    this: This,
    caps: *const u32,
    out: *mut *mut c_void,
) -> i32 {
    if caps.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: DDSCAPS and DDSCAPS2 both start with dwCaps.
    let wanted = unsafe { caps.read_unaligned() };
    // SAFETY: `this` is live.
    let state = unsafe { me(this) }.inner.lock();
    let found = state
        .attached
        .iter()
        .find(|a| a.get().inner.lock().caps & wanted == wanted);
    trace!(
        "IDirectDrawSurface::GetAttachedSurface({wanted:#x}) -> {}",
        found.is_some()
    );
    match found {
        Some(surface) => {
            // SAFETY: out parameter from the game.
            unsafe { com::write_out(out, surface.to_game()) };
            S_OK
        }
        None => DDERR_NOTFOUND,
    }
}

unimplemented_method!(
    get_blt_status,
    "IDirectDrawSurface::GetBltStatus",
    S_OK,
    flags
);

unsafe extern "system" fn get_caps(this: This, caps: *mut u32) -> i32 {
    if caps.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` is live; only dwCaps, common to DDSCAPS and DDSCAPS2,
    // is written.
    unsafe { caps.write_unaligned(me(this).inner.lock().caps) };
    S_OK
}

unsafe extern "system" fn get_clipper(this: This, out: *mut *mut c_void) -> i32 {
    // SAFETY: `this` is live.
    let state = unsafe { me(this) }.inner.lock();
    match &state.clipper {
        Some(c) => {
            // SAFETY: out parameter from the game.
            unsafe { com::write_out(out, c.to_game()) };
            S_OK
        }
        None => DDERR_NOCLIPPERATTACHED,
    }
}

unsafe extern "system" fn get_color_key(this: This, flags: u32, key: *mut u32) -> i32 {
    // SAFETY: `this` is live.
    let state = unsafe { me(this) }.inner.lock();
    match (flags & DDCKEY_SRCBLT != 0, state.src_key, key.is_null()) {
        (true, Some((low, high)), false) => {
            // SAFETY: DDCOLORKEY is two u32s.
            unsafe {
                key.write_unaligned(low);
                key.add(1).write_unaligned(high);
            }
            S_OK
        }
        _ => DDERR_NOCOLORKEY,
    }
}

unimplemented_method!(get_dc, "IDirectDrawSurface::GetDC", DDERR_UNSUPPORTED, hdc);
unimplemented_method!(
    get_flip_status,
    "IDirectDrawSurface::GetFlipStatus",
    S_OK,
    flags
);
unimplemented_method!(
    get_overlay_position,
    "IDirectDrawSurface::GetOverlayPosition",
    DDERR_UNSUPPORTED,
    x,
    y
);

unsafe extern "system" fn get_palette(this: This, out: *mut *mut c_void) -> i32 {
    // SAFETY: `this` is live.
    let state = unsafe { me(this) }.inner.lock();
    match &state.palette {
        Some(p) => {
            // SAFETY: out parameter from the game.
            unsafe { com::write_out(out, p.to_game()) };
            S_OK
        }
        None => DDERR_NOPALETTEATTACHED,
    }
}

unsafe extern "system" fn get_pixel_format(this: This, format: *mut u8) -> i32 {
    if format.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` is live; DDPIXELFORMAT is 32 bytes.
    unsafe { me(this).inner.lock().format.write(format) };
    S_OK
}

unsafe extern "system" fn get_surface_desc(this: This, desc: *mut u8) -> i32 {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` is live; the descriptor carries its size.
    match unsafe { write_desc(&me(this).inner.lock(), desc) } {
        Ok(()) => S_OK,
        Err(e) => e,
    }
}

unimplemented_method!(
    initialize,
    "IDirectDrawSurface::Initialize",
    DDERR_UNSUPPORTED,
    dd,
    desc
);

unsafe extern "system" fn is_lost(_this: This) -> i32 {
    S_OK
}

unsafe extern "system" fn lock(
    this: This,
    rect: *const Rect,
    desc: *mut u8,
    flags: u32,
    _event: usize,
) -> i32 {
    if desc.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `this` is live; the rectangle comes from the game.
    let (surface, rect) = unsafe { (me(this), Rect::read(rect)) };
    let mut state = surface.inner.lock();
    state.cpu_access();
    // SAFETY: the descriptor carries its size.
    if let Err(e) = unsafe { write_desc(&state, desc) } {
        return e;
    }
    let bytes = state.format.bytes();
    let offset = match rect {
        Some(r) if intersect(r, state.bounds()) != Some(r) => return DDERR_INVALIDRECT,
        Some(r) => (r.top as usize)
            .saturating_mul(state.pitch as usize)
            .saturating_add((r.left as usize).saturating_mul(bytes)),
        None => 0,
    };
    state.locked = true;
    if state.is_render_target() {
        present::perf::op('L');
    }
    let ptr = state.pixels.as_mut_ptr().wrapping_add(offset);
    // SAFETY: lpSurface is at offset 36 of the descriptor.
    unsafe {
        wr(desc, 4, rd(desc, 4) | DDSD_LPSURFACE);
        wr(desc, 36, ptr as u32);
    }
    trace!(
        "IDirectDrawSurface::Lock({rect:?}, flags {flags:#x}) {}x{} caps {:#x}",
        state.width, state.height, state.caps
    );
    S_OK
}

unimplemented_method!(
    release_dc,
    "IDirectDrawSurface::ReleaseDC",
    DDERR_UNSUPPORTED,
    hdc
);

unsafe extern "system" fn restore(_this: This) -> i32 {
    S_OK
}

unsafe extern "system" fn set_clipper(this: This, clipper: *mut c_void) -> i32 {
    // SAFETY: the game passes a clipper pointer or null.
    let clipper = unsafe { ddraw::clipper_from_ptr(clipper) };
    // SAFETY: `this` is live.
    unsafe { me(this) }.inner.lock().clipper = clipper.map(ComRef::from_borrowed);
    S_OK
}

unsafe extern "system" fn set_color_key(this: This, flags: u32, key: *const u32) -> i32 {
    // SAFETY: `this` is live.
    let mut state = unsafe { me(this) }.inner.lock();
    if flags & DDCKEY_SRCBLT == 0 {
        trace!("IDirectDrawSurface::SetColorKey flags {flags:#x} ignored");
        return S_OK;
    }
    state.src_key = if key.is_null() {
        None
    } else {
        // SAFETY: DDCOLORKEY is two u32s.
        Some(unsafe { (key.read_unaligned(), key.add(1).read_unaligned()) })
    };
    S_OK
}

unimplemented_method!(
    set_overlay_position,
    "IDirectDrawSurface::SetOverlayPosition",
    DDERR_UNSUPPORTED,
    x,
    y
);

unsafe extern "system" fn set_palette(this: This, palette: *mut c_void) -> i32 {
    // SAFETY: the game passes a palette pointer or null.
    let palette = unsafe { ddraw::palette_from_ptr(palette) };
    // SAFETY: `this` is live.
    unsafe { me(this) }.inner.lock().palette = palette.map(ComRef::from_borrowed);
    S_OK
}

unsafe extern "system" fn unlock(this: This, _rect: *const Rect) -> i32 {
    // SAFETY: `this` is live.
    let mut state = unsafe { me(this) }.inner.lock();
    if std::mem::take(&mut state.locked) {
        state.touch();
        if state.is_primary() {
            present_state(&state);
        }
    }
    S_OK
}

unimplemented_method!(
    update_overlay,
    "IDirectDrawSurface::UpdateOverlay",
    DDERR_UNSUPPORTED,
    src_rect,
    dst,
    dst_rect,
    flags,
    fx
);
unimplemented_method!(
    update_overlay_display,
    "IDirectDrawSurface::UpdateOverlayDisplay",
    DDERR_UNSUPPORTED,
    flags
);
unimplemented_method!(
    update_overlay_z_order,
    "IDirectDrawSurface::UpdateOverlayZOrder",
    DDERR_UNSUPPORTED,
    flags,
    reference
);
unimplemented_method!(
    get_dd_interface,
    "IDirectDrawSurface::GetDDInterface",
    DDERR_UNSUPPORTED,
    out
);

unsafe extern "system" fn page_lock(_this: This, _flags: u32) -> i32 {
    S_OK
}

unsafe extern "system" fn page_unlock(_this: This, _flags: u32) -> i32 {
    S_OK
}

unimplemented_method!(
    set_surface_desc,
    "IDirectDrawSurface::SetSurfaceDesc",
    DDERR_UNSUPPORTED,
    desc,
    flags
);
unimplemented_method!(
    set_private_data,
    "IDirectDrawSurface::SetPrivateData",
    DDERR_UNSUPPORTED,
    guid,
    data,
    size,
    flags
);
unimplemented_method!(
    get_private_data,
    "IDirectDrawSurface::GetPrivateData",
    DDERR_NOTFOUND,
    guid,
    data,
    size
);
unimplemented_method!(
    free_private_data,
    "IDirectDrawSurface::FreePrivateData",
    DDERR_NOTFOUND,
    guid
);

unsafe extern "system" fn get_uniqueness_value(_this: This, out: *mut u32) -> i32 {
    if !out.is_null() {
        // SAFETY: out parameter from the game.
        unsafe { out.write_unaligned(1) };
    }
    S_OK
}

unsafe extern "system" fn change_uniqueness_value(_this: This) -> i32 {
    S_OK
}
