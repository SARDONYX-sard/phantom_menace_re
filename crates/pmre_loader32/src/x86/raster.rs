//! Software rasterizer for the Direct3D 6 HLE.
//!
//! Draws into the in-memory render target at the game's own resolution so
//! that 2D blits and 3D drawing compose exactly as on 1999 hardware. A GPU
//! path with a higher internal resolution can replace it later; this one
//! defines the expected output.
//!
//! Conventions follow Direct3D 6: pixel centres at integer coordinates,
//! top-left fill rule, row vectors multiplied by row-major matrices, and
//! clip space with `0 <= z <= w`.

// Pixel indices below are derived from coordinates clamped to the surface
// size (at most 65535), so integer arithmetic cannot overflow.
#![allow(clippy::arithmetic_side_effects)]

use super::com::{ComRef, trace};
use super::d3d::{DeviceState, ViewportState};
use super::present::perf;
use super::surface::{
    DDPF_ALPHAPIXELS, DDPF_PALETTEINDEXED8, DDSCAPS_ZBUFFER, Surface, SurfaceState,
};

// D3DRENDERSTATETYPE values used here.
pub const RS_TEXTUREHANDLE: usize = 1;
pub const RS_TEXTUREADDRESS: usize = 3;
pub const RS_TEXTUREPERSPECTIVE: usize = 4;
pub const RS_ZENABLE: usize = 7;
pub const RS_FILLMODE: usize = 8;
pub const RS_SHADEMODE: usize = 9;
pub const RS_ZWRITEENABLE: usize = 14;
pub const RS_ALPHATESTENABLE: usize = 15;
pub const RS_TEXTUREMAG: usize = 17;
pub const RS_TEXTUREMIN: usize = 18;
pub const RS_SRCBLEND: usize = 19;
pub const RS_DESTBLEND: usize = 20;
pub const RS_TEXTUREMAPBLEND: usize = 21;
pub const RS_CULLMODE: usize = 22;
pub const RS_ZFUNC: usize = 23;
pub const RS_ALPHAREF: usize = 24;
pub const RS_ALPHAFUNC: usize = 25;
pub const RS_ALPHABLENDENABLE: usize = 27;
pub const RS_FOGENABLE: usize = 28;
pub const RS_SPECULARENABLE: usize = 29;
pub const RS_FOGCOLOR: usize = 34;
pub const RS_FOGTABLEMODE: usize = 35;
pub const RS_FOGTABLESTART: usize = 36;
pub const RS_FOGTABLEEND: usize = 37;
pub const RS_FOGTABLEDENSITY: usize = 38;
pub const RS_COLORKEYENABLE: usize = 41;
pub const RS_TEXTUREADDRESSU: usize = 44;
pub const RS_TEXTUREADDRESSV: usize = 45;
pub const RS_TEXTUREFACTOR: usize = 60;

// D3DTEXTURESTAGESTATETYPE values used here.
pub const TSS_COLOROP: usize = 1;
pub const TSS_COLORARG1: usize = 2;
pub const TSS_COLORARG2: usize = 3;
pub const TSS_ALPHAOP: usize = 4;
pub const TSS_ALPHAARG1: usize = 5;
pub const TSS_ALPHAARG2: usize = 6;
pub const TSS_TEXCOORDINDEX: usize = 11;
pub const TSS_ADDRESSU: usize = 13;
pub const TSS_ADDRESSV: usize = 14;
pub const TSS_MAGFILTER: usize = 16;
pub const TSS_MINFILTER: usize = 17;
pub const TSS_MIPFILTER: usize = 18;

/// Internal colour operation for the legacy `MODULATE` blend: texture alpha
/// when the texture has an alpha channel, otherwise diffuse alpha.
pub const TOP_LEGACY_MODULATE_ALPHA: u32 = 0x100;

/// `D3DRECT`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct D3dRect {
    pub x1: i32,
    pub y1: i32,
    pub x2: i32,
    pub y2: i32,
}

/// Size in bytes of one vertex of a flexible vertex format.
pub fn fvf_stride(fvf: u32) -> usize {
    let layout = Layout::new(fvf);
    layout.stride
}

/// Row-major 4x4 product `a * b`.
pub fn mat_mul(a: &[f32; 16], b: &[f32; 16]) -> [f32; 16] {
    let mut out = [0f32; 16];
    for r in 0..4 {
        for c in 0..4 {
            out[r * 4 + c] = (0..4).map(|k| a[r * 4 + k] * b[k * 4 + c]).sum();
        }
    }
    out
}

/// Field offsets of a flexible vertex format.
struct Layout {
    rhw: bool,
    diffuse: Option<usize>,
    specular: Option<usize>,
    tex: [Option<usize>; 2],
    stride: usize,
}

impl Layout {
    fn new(fvf: u32) -> Layout {
        let mut off = match fvf & 0xE {
            0x4 => 16,                                        // XYZRHW
            p @ 0x6..=0xE => 12 + 4 * ((p - 4) / 2) as usize, // XYZB1..B5
            _ => 12,                                          // XYZ
        };
        if fvf & 0x10 != 0 {
            off += 12; // NORMAL
        }
        if fvf & 0x20 != 0 {
            off += 4; // RESERVED1
        }
        let diffuse = (fvf & 0x40 != 0).then(|| {
            off += 4;
            off - 4
        });
        let specular = (fvf & 0x80 != 0).then(|| {
            off += 4;
            off - 4
        });
        let count = ((fvf >> 8) & 0xF) as usize;
        let mut tex = [None; 2];
        for i in 0..count {
            if let Some(slot) = tex.get_mut(i) {
                *slot = Some(off);
            }
            off += 8;
        }
        Layout {
            rhw: fvf & 0xE == 0x4,
            diffuse,
            specular,
            tex,
            stride: off,
        }
    }
}

/// A vertex after transformation, in screen space.
#[derive(Clone, Copy, Debug, Default)]
pub struct Vertex {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub rhw: f32,
    pub color: [f32; 4],
    pub spec: [f32; 4],
    pub uv: [[f32; 2]; 2],
}

/// A vertex in clip space, before the perspective divide.
#[derive(Clone, Copy, Debug, Default)]
struct ClipVertex {
    pos: [f32; 4],
    color: [f32; 4],
    spec: [f32; 4],
    uv: [[f32; 2]; 2],
}

fn read_f32(data: &[u8], off: usize) -> f32 {
    data.get(off..off + 4)
        .and_then(|b| b.try_into().ok())
        .map_or(0.0, f32::from_le_bytes)
}

fn read_u32(data: &[u8], off: usize) -> u32 {
    data.get(off..off + 4)
        .and_then(|b| b.try_into().ok())
        .map_or(0, u32::from_le_bytes)
}

fn unpack_color(c: u32) -> [f32; 4] {
    [
        ((c >> 16) & 0xFF) as f32 / 255.0,
        ((c >> 8) & 0xFF) as f32 / 255.0,
        (c & 0xFF) as f32 / 255.0,
        (c >> 24) as f32 / 255.0,
    ]
}

fn lerp4(a: [f32; 4], b: [f32; 4], t: f32) -> [f32; 4] {
    [0, 1, 2, 3].map(|i| a[i] + (b[i] - a[i]) * t)
}

fn lerp_uv(a: [[f32; 2]; 2], b: [[f32; 2]; 2], t: f32) -> [[f32; 2]; 2] {
    [0, 1].map(|i| [0, 1].map(|j| a[i][j] + (b[i][j] - a[i][j]) * t))
}

/// Everything a draw call needs, gathered from the device state.
struct Pipeline<'a> {
    rs: &'a [u32; 256],
    stages: &'a [[u32; 32]; 8],
    viewport: ViewportState,
}

/// Draws a primitive list. `indices` selects vertices when given.
pub fn draw(state: &DeviceState, prim: u32, fvf: u32, data: &[u8], indices: Option<&[u16]>) {
    if perf::DRAW_THREAD.load(std::sync::atomic::Ordering::Relaxed) == 0 {
        // SAFETY: no preconditions.
        let id = unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() };
        perf::DRAW_THREAD.store(id, std::sync::atomic::Ordering::Relaxed);
    }
    let start = std::time::Instant::now();
    prepare(state, prim, fvf, data, indices, |p| draw_inner(state, p));
    perf::add(&perf::RASTER_NS, start);
    perf::DRAWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    perf::op('D');
}

/// Primitives of one draw call in screen space (near-clipped, not culled).
#[derive(Default)]
pub struct Prepared {
    pub triangles: Vec<[Vertex; 3]>,
    pub lines: Vec<[Vertex; 2]>,
    pub points: Vec<Vertex>,
    pub viewport: ViewportState,
}

#[derive(Default)]
struct Scratch {
    vertices: Vec<ClipVertex>,
    out: Prepared,
}

/// Fetches, transforms, near-clips and projects the vertices of a draw.
pub fn prepare(
    state: &DeviceState,
    prim: u32,
    fvf: u32,
    data: &[u8],
    indices: Option<&[u16]>,
    consume: impl FnOnce(&Prepared),
) {
    // Reuse storage on each rendering thread. A nested draw gets its own
    // scratch space so it cannot invalidate the outer draw's references.
    thread_local! { static BUFFERS: std::cell::RefCell<Scratch> = Default::default(); }
    BUFFERS.with(|slot| {
        let mut scratch = slot.take();
        prepare_into(&mut scratch, state, prim, fvf, data, indices, consume);
        slot.replace(scratch);
    });
}

fn prepare_into(
    scratch: &mut Scratch,
    state: &DeviceState,
    prim: u32,
    fvf: u32,
    data: &[u8],
    indices: Option<&[u16]>,
    consume: impl FnOnce(&Prepared),
) {
    let layout = Layout::new(fvf);
    if layout.stride == 0 {
        return;
    }
    let target = &state.target;
    let viewport = state.viewport.as_ref().map_or_else(
        || {
            let t = target.get().inner.lock();
            ViewportState {
                width: t.width,
                height: t.height,
                max_z: 1.0,
                ..Default::default()
            }
        },
        |v| v.get().inner.get(),
    );
    let count = data.len() / layout.stride;
    let world_view_proj = mat_mul(
        &mat_mul(&state.transforms[0], &state.transforms[1]),
        &state.transforms[2],
    );

    // Fetch and transform every vertex once.
    let fetch = |i: usize| -> ClipVertex {
        let base = i * layout.stride;
        let v = &data[base.min(data.len())..];
        let (x, y, z) = (read_f32(v, 0), read_f32(v, 4), read_f32(v, 8));
        let pos = if layout.rhw {
            // Already in screen space; keep rhw in w's place.
            [x, y, z, read_f32(v, 12)]
        } else {
            let m = &world_view_proj;
            [0, 1, 2, 3].map(|c| x * m[c] + y * m[4 + c] + z * m[8 + c] + m[12 + c])
        };
        ClipVertex {
            pos,
            color: layout
                .diffuse
                .map_or([1.0; 4], |o| unpack_color(read_u32(v, o))),
            spec: layout
                .specular
                .map_or([0.0, 0.0, 0.0, 1.0], |o| unpack_color(read_u32(v, o))),
            uv: [0, 1]
                .map(|t| layout.tex[t].map_or([0.0; 2], |o| [read_f32(v, o), read_f32(v, o + 4)])),
        }
    };

    let Scratch { vertices, out } = scratch;
    vertices.clear();
    vertices.extend((0..count).map(fetch));
    let index = |i: usize| {
        let j = match indices {
            Some(ix) => usize::from(*ix.get(i)?),
            None => i,
        };
        vertices.get(j)
    };
    let n = indices.map_or(count, <[u16]>::len);
    out.triangles.clear();
    out.lines.clear();
    out.points.clear();
    out.viewport = viewport;
    let project = |v: &ClipVertex| -> Vertex {
        if layout.rhw {
            return Vertex {
                x: v.pos[0],
                y: v.pos[1],
                z: v.pos[2],
                rhw: v.pos[3],
                color: v.color,
                spec: v.spec,
                uv: v.uv,
            };
        }
        let w = v.pos[3];
        let rhw = if w.abs() > 1e-9 { 1.0 / w } else { 1e9 };
        let vp = &viewport;
        Vertex {
            x: vp.x as f32 + (1.0 + v.pos[0] * rhw) * vp.width as f32 * 0.5,
            y: vp.y as f32 + (1.0 - v.pos[1] * rhw) * vp.height as f32 * 0.5,
            z: vp.min_z + v.pos[2] * rhw * (vp.max_z - vp.min_z),
            rhw,
            color: v.color,
            spec: v.spec,
            uv: v.uv,
        }
    };

    let visible = |v: &ClipVertex| layout.rhw || v.pos[2] >= 0.;
    let mut line = |a, b| {
        if let (Some(a), Some(b)) = (index(a), index(b))
            && visible(a)
            && visible(b)
        {
            out.lines.push([project(a), project(b)]);
        }
    };
    let mut triangle = |a, b, c| {
        let (Some(a), Some(b), Some(c)) = (index(a), index(b), index(c)) else {
            return;
        };
        if layout.rhw || [a, b, c].into_iter().all(inside_near) {
            out.triangles.push([project(a), project(b), project(c)]);
            return;
        }
        let polygon = clip_near([a, b, c]);
        for i in 2..polygon.len() {
            out.triangles.push([
                project(&polygon[0]),
                project(&polygon[i - 1]),
                project(&polygon[i]),
            ]);
        }
    };
    match prim {
        1 => out
            .points
            .extend((0..n).filter_map(index).filter(|v| visible(v)).map(project)),
        2 => {
            for i in 0..n / 2 {
                line(i * 2, i * 2 + 1);
            }
        }
        3 => {
            for i in 1..n {
                line(i - 1, i);
            }
        }
        4 => {
            for i in 0..n / 3 {
                triangle(i * 3, i * 3 + 1, i * 3 + 2);
            }
        }
        5 => {
            for i in 2..n {
                if i % 2 == 0 {
                    triangle(i - 2, i - 1, i)
                } else {
                    triangle(i - 1, i - 2, i)
                }
            }
        }
        6 => {
            for i in 2..n {
                triangle(0, i - 1, i);
            }
        }
        other => trace!("raster: primitive type {other} not supported"),
    }
    consume(out);
}

fn draw_inner(state: &DeviceState, prepared: &Prepared) {
    let target = &state.target;
    let pipeline = Pipeline {
        rs: &state.render_states,
        stages: &state.stage_states,
        viewport: prepared.viewport,
    };
    // Textures for the first two stages, locked for reading.
    let handle = state.render_states[RS_TEXTUREHANDLE];
    let fallback = (state.textures[0].is_none() && handle != 0)
        .then(|| super::d3d::texture_by_handle(handle))
        .flatten();
    let [first, second] = [
        state.textures[0].as_ref().or(fallback.as_ref()),
        state.textures[1].as_ref(),
    ]
    .map(|t| t.filter(|t| t.as_ptr() != target.as_ptr()));
    let same = matches!((first,second),(Some(a),Some(b)) if a.as_ptr()==b.as_ptr());
    let tex0 = first.map(|t| t.get().inner.lock());
    let tex1 = second.filter(|_| !same).map(|t| t.get().inner.lock());
    let view0 = tex0.as_deref().map(TexView::new);
    let view1 = tex1.as_deref().map(TexView::new);

    let zbuffer = target
        .get()
        .inner
        .lock()
        .attached
        .iter()
        .find(|a| a.get().inner.lock().caps & DDSCAPS_ZBUFFER != 0)
        .cloned();
    let mut target_state = target.get().inner.lock();
    target_state.cpu_access();
    target_state.touch();
    let mut z_state = zbuffer.as_ref().map(|z| z.get().inner.lock());
    let codec = Codec::new(&target_state);
    let z_format = z_state.as_deref().map_or((2, 65535.0), |zb| {
        let bytes = zb.format.bytes();
        let max = if bytes >= 4 {
            u32::MAX as f32
        } else {
            ((1u64 << (bytes * 8)) - 1) as f32
        };
        (bytes, max)
    });
    let bounds = {
        let vp = &pipeline.viewport;
        let right = (vp.x.saturating_add(vp.width)).min(target_state.width) as i32;
        let bottom = (vp.y.saturating_add(vp.height)).min(target_state.height) as i32;
        ((vp.x as i32).max(0), (vp.y as i32).max(0), right, bottom)
    };
    let mut ctx = RasterContext {
        bounds,
        target_lut: (codec.bytes == 2).then(|| lut16(&codec)),
        codec,
        z_format,
        tfactor: unpack_color(state.render_states[RS_TEXTUREFACTOR]),
        fog_color: unpack_color(state.render_states[RS_FOGCOLOR]),
        fog_range: super::bridge::fog_range(
            f32::from_bits(state.render_states[RS_FOGTABLESTART]),
            f32::from_bits(state.render_states[RS_FOGTABLEEND]),
        ),
        pipe: &pipeline,
        target: &mut target_state,
        zbuf: z_state.as_deref_mut(),
        textures: [
            view0.as_ref(),
            if same { view0.as_ref() } else { view1.as_ref() },
        ],
    };

    let fill_start = std::time::Instant::now();
    for tri in &prepared.triangles {
        ctx.triangle(tri);
    }
    perf::add(&perf::FILL_NS, fill_start);
    for line in &prepared.lines {
        ctx.line(line);
    }
    for p in &prepared.points {
        ctx.pixel(p.x.round() as i32, p.y.round() as i32, p.z, p, 1.0);
    }
}

fn inside_near(v: &ClipVertex) -> bool {
    v.pos[2] >= 0. && v.pos[3] > 1e-6
}

/// A single clipping plane can turn one triangle into at most a quad.
fn clip_near(tri: [&ClipVertex; 3]) -> arrayvec::ArrayVec<ClipVertex, 4> {
    let mut out = arrayvec::ArrayVec::new();
    for i in 0..3 {
        let a = tri[i];
        let b = tri[(i + 1) % 3];
        if inside_near(a) {
            out.push(*a);
        }
        if inside_near(a) != inside_near(b) {
            let t = a.pos[2] / (a.pos[2] - b.pos[2]);
            out.push(ClipVertex {
                pos: lerp4(a.pos, b.pos, t),
                color: lerp4(a.color, b.color, t),
                spec: lerp4(a.spec, b.spec, t),
                uv: lerp_uv(a.uv, b.uv, t),
            });
        }
    }
    out
}

/// A colour channel given by its bit mask.
#[derive(Clone, Copy)]
struct Channel {
    shift: u32,
    max: u32,
}

impl Channel {
    fn new(mask: u32) -> Channel {
        if mask == 0 {
            return Channel { shift: 0, max: 0 };
        }
        let shift = mask.trailing_zeros();
        Channel {
            shift,
            max: mask >> shift,
        }
    }

    fn get(&self, v: u32) -> Option<f32> {
        (self.max != 0).then(|| ((v >> self.shift) & self.max) as f32 / self.max as f32)
    }

    fn put(&self, c: f32) -> u32 {
        if self.max == 0 {
            return 0;
        }
        ((c.clamp(0.0, 1.0) * self.max as f32 + 0.5) as u32) << self.shift
    }
}

/// Pixel format decoder/encoder.
#[derive(Clone, Copy)]
struct Codec {
    bytes: usize,
    rgba: [Channel; 4],
}

impl Codec {
    fn new(state: &SurfaceState) -> Codec {
        let f = state.format;
        let alpha = if f.flags & DDPF_ALPHAPIXELS != 0 {
            f.a
        } else {
            0
        };
        Codec {
            bytes: f.bytes(),
            rgba: [
                Channel::new(f.r),
                Channel::new(f.g),
                Channel::new(f.b),
                Channel::new(alpha),
            ],
        }
    }

    fn decode(&self, v: u32) -> [f32; 4] {
        [
            self.rgba[0].get(v).unwrap_or(0.0),
            self.rgba[1].get(v).unwrap_or(0.0),
            self.rgba[2].get(v).unwrap_or(0.0),
            self.rgba[3].get(v).unwrap_or(1.0),
        ]
    }

    fn encode(&self, c: [f32; 4]) -> u32 {
        self.rgba[0].put(c[0])
            | self.rgba[1].put(c[1])
            | self.rgba[2].put(c[2])
            | self.rgba[3].put(c[3])
    }
}

fn load(pixels: &[u8], off: usize, bytes: usize) -> u32 {
    let mut b = [0u8; 4];
    if let Some(src) = pixels.get(off..off + bytes) {
        b[..bytes].copy_from_slice(src);
    }
    u32::from_le_bytes(b)
}

fn store(pixels: &mut [u8], off: usize, bytes: usize, v: u32) {
    if let Some(dst) = pixels.get_mut(off..off + bytes) {
        dst.copy_from_slice(&v.to_le_bytes()[..bytes]);
    }
}

/// 16-bit pixel value -> RGBA8 (red in the low byte), per channel layout.
fn lut16(codec: &Codec) -> std::sync::Arc<[u32]> {
    type Key = [(u32, u32); 4];
    static CACHE: std::sync::Mutex<Vec<(Key, std::sync::Arc<[u32]>)>> =
        std::sync::Mutex::new(Vec::new());
    let key: Key = codec.rgba.map(|c| (c.shift, c.max));
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, table)) = cache.iter().find(|(k, _)| *k == key) {
        return table.clone();
    }
    let table: std::sync::Arc<[u32]> = (0..=u32::from(u16::MAX))
        .map(|v| {
            let c = codec.decode(v);
            let b = c.map(|x| (x * 255.0 + 0.5) as u32);
            b[0] | (b[1] << 8) | (b[2] << 16) | (b[3] << 24)
        })
        .collect();
    cache.push((key, table.clone()));
    table
}

fn rgba8_to_f32(c: u32) -> [f32; 4] {
    const K: f32 = 1.0 / 255.0;
    [
        (c & 0xFF) as f32 * K,
        ((c >> 8) & 0xFF) as f32 * K,
        ((c >> 16) & 0xFF) as f32 * K,
        (c >> 24) as f32 * K,
    ]
}

/// A texture ready for sampling.
struct TexView<'a> {
    pixels: &'a [u8],
    pitch: usize,
    width: usize,
    height: usize,
    codec: Codec,
    palette: Option<[u32; 256]>,
    /// Decoding table for 16-bit formats.
    lut: Option<std::sync::Arc<[u32]>>,
    key: Option<(u32, u32)>,
}

impl<'a> TexView<'a> {
    fn new(state: &'a SurfaceState) -> TexView<'a> {
        let indexed = state.format.flags & DDPF_PALETTEINDEXED8 != 0;
        let codec = Codec::new(state);
        TexView {
            lut: (!indexed && codec.bytes == 2).then(|| lut16(&codec)),
            pixels: &state.pixels,
            pitch: state.pitch as usize,
            width: state.width.max(1) as usize,
            height: state.height.max(1) as usize,
            codec,
            palette: indexed.then(|| {
                state
                    .palette
                    .as_ref()
                    .map(|p| p.get().inner.entries())
                    .unwrap_or([0; 256])
            }),
            key: state.src_key,
        }
    }

    /// One texel and whether it matches the colour key.
    fn texel(&self, x: usize, y: usize) -> ([f32; 4], bool) {
        let off = y * self.pitch + x * self.codec.bytes;
        if let Some(lut) = &self.lut {
            let raw = match self.pixels.get(off..off + 2) {
                Some(b) => u32::from(u16::from_le_bytes([b[0], b[1]])),
                None => 0,
            };
            let keyed = self.key.is_some_and(|(lo, hi)| (lo..=hi).contains(&raw));
            return (rgba8_to_f32(lut[raw as usize]), keyed);
        }
        let raw = load(self.pixels, off, self.codec.bytes);
        let keyed = self.key.is_some_and(|(lo, hi)| (lo..=hi).contains(&raw));
        let color = match &self.palette {
            Some(p) => {
                let e = p[(raw & 0xFF) as usize];
                [
                    (e & 0xFF) as f32 / 255.0,
                    ((e >> 8) & 0xFF) as f32 / 255.0,
                    ((e >> 16) & 0xFF) as f32 / 255.0,
                    1.0,
                ]
            }
            None => self.codec.decode(raw),
        };
        (color, keyed)
    }

    /// Applies the addressing mode. 32-bit arithmetic only: 64-bit
    /// division is a library call on x86.
    fn wrap(coord: i32, size: usize, mode: u32) -> usize {
        let size_i = size as i32;
        match mode {
            // MIRROR
            2 => {
                let period = coord.rem_euclid(2 * size_i);
                (if period >= size_i {
                    2 * size_i - 1 - period
                } else {
                    period
                }) as usize
            }
            // CLAMP, BORDER
            3 | 4 => coord.clamp(0, size_i - 1) as usize,
            // WRAP
            _ if size.is_power_of_two() => (coord & (size_i - 1)) as usize,
            _ => coord.rem_euclid(size_i) as usize,
        }
    }

    fn sample(&self, uv: [f32; 2], stage: &[u32; 32]) -> ([f32; 4], bool) {
        let (mu, mv) = (stage[TSS_ADDRESSU], stage[TSS_ADDRESSV]);
        let fu = uv[0] * self.width as f32;
        let fv = uv[1] * self.height as f32;
        let linear = stage[TSS_MAGFILTER] >= 2 || stage[TSS_MINFILTER] >= 2;
        if !linear {
            let x = Self::wrap(fu.floor() as i32, self.width, mu);
            let y = Self::wrap(fv.floor() as i32, self.height, mv);
            return self.texel(x, y);
        }
        let (fu, fv) = (fu - 0.5, fv - 0.5);
        let (x0, y0) = (fu.floor(), fv.floor());
        let (tx, ty) = (fu - x0, fv - y0);
        let xs = [
            Self::wrap(x0 as i32, self.width, mu),
            Self::wrap((x0 as i32).wrapping_add(1), self.width, mu),
        ];
        let ys = [
            Self::wrap(y0 as i32, self.height, mv),
            Self::wrap((y0 as i32).wrapping_add(1), self.height, mv),
        ];
        let mut acc = [0f32; 4];
        let mut keyed_weight = 0.0;
        for (j, &y) in ys.iter().enumerate() {
            for (i, &x) in xs.iter().enumerate() {
                let w = (if i == 0 { 1.0 - tx } else { tx }) * (if j == 0 { 1.0 - ty } else { ty });
                let (c, keyed) = self.texel(x, y);
                if keyed {
                    keyed_weight += w;
                    continue;
                }
                for k in 0..4 {
                    acc[k] += c[k] * w;
                }
            }
        }
        // Colour-keyed texels drop out; renormalise the rest.
        if keyed_weight >= 0.5 {
            return ([0.0; 4], true);
        }
        let scale = 1.0 / (1.0 - keyed_weight);
        (acc.map(|c| c * scale), false)
    }
}

struct RasterContext<'a, 'b> {
    pipe: &'a Pipeline<'a>,
    target: &'a mut SurfaceState,
    zbuf: Option<&'a mut SurfaceState>,
    textures: [Option<&'a TexView<'b>>; 2],
    /// Per-draw constants.
    bounds: (i32, i32, i32, i32),
    codec: Codec,
    target_lut: Option<std::sync::Arc<[u32]>>,
    /// Z-buffer bytes per pixel and largest value.
    z_format: (usize, f32),
    tfactor: [f32; 4],
    fog_color: [f32; 4],
    fog_range: [f32; 2],
}

fn compare(func: u32, value: f32, reference: f32) -> bool {
    match func {
        1 => false,
        2 => value < reference,
        3 => value == reference,
        4 => value <= reference,
        5 => value > reference,
        6 => value != reference,
        7 => value >= reference,
        _ => true,
    }
}

fn blend_factor(f: u32, src: [f32; 4], dst: [f32; 4]) -> [f32; 4] {
    let a = src[3];
    match f {
        1 => [0.0; 4],
        3 => src,
        4 => src.map(|c| 1.0 - c),
        5 | 12 => [a; 4],
        6 | 13 => [1.0 - a; 4],
        7 => [dst[3]; 4],
        8 => [1.0 - dst[3]; 4],
        9 => dst,
        10 => dst.map(|c| 1.0 - c),
        11 => {
            let f = a.min(1.0 - dst[3]);
            [f, f, f, 1.0]
        }
        _ => [1.0; 4],
    }
}

impl RasterContext<'_, '_> {
    fn bounds(&self) -> (i32, i32, i32, i32) {
        self.bounds
    }

    fn triangle(&mut self, v: &[Vertex; 3]) {
        let rs = self.pipe.rs;
        let area = (v[1].x - v[0].x) * (v[2].y - v[0].y) - (v[2].x - v[0].x) * (v[1].y - v[0].y);
        if !area.is_finite() || area == 0.0 {
            return;
        }
        // CULL_CW removes clockwise (positive area, y down), CULL_CCW the rest.
        match rs[RS_CULLMODE] {
            2 if area > 0.0 => return,
            3 if area < 0.0 => return,
            _ => {}
        }
        let v = if area < 0.0 { [v[0], v[2], v[1]] } else { *v };
        let area = area.abs();
        let inv_area = 1.0 / area;
        let flat = rs[RS_SHADEMODE] == 1;

        let (left, top, right, bottom) = self.bounds();
        let min_x = (v.iter().map(|p| p.x).fold(f32::INFINITY, f32::min).ceil() as i32).max(left);
        let max_x = (v
            .iter()
            .map(|p| p.x)
            .fold(f32::NEG_INFINITY, f32::max)
            .floor() as i32)
            .min(right - 1);
        let min_y = (v.iter().map(|p| p.y).fold(f32::INFINITY, f32::min).ceil() as i32).max(top);
        let max_y = (v
            .iter()
            .map(|p| p.y)
            .fold(f32::NEG_INFINITY, f32::max)
            .floor() as i32)
            .min(bottom - 1);
        if min_x > max_x || min_y > max_y {
            return;
        }
        use std::sync::atomic::Ordering::Relaxed;
        perf::TRIS.fetch_add(1, Relaxed);
        perf::BOX_PX.fetch_add(
            ((max_x - min_x + 1) as u64) * ((max_y - min_y + 1) as u64),
            Relaxed,
        );
        let mut inside_px = 0u64;
        // Edge i is opposite vertex i.
        let edges = [(1, 2), (2, 0), (0, 1)].map(|(a, b)| {
            let (ax, ay, bx, by) = (v[a].x, v[a].y, v[b].x, v[b].y);
            let (dx, dy) = (bx - ax, by - ay);
            let top_left = dy < 0.0 || (dy == 0.0 && dx > 0.0);
            (ax, ay, dx, dy, top_left)
        });
        for py in min_y..=max_y {
            let fy = py as f32;
            for px in min_x..=max_x {
                let fx = px as f32;
                let mut w = [0f32; 3];
                let mut inside = true;
                for (i, &(ax, ay, dx, dy, top_left)) in edges.iter().enumerate() {
                    let e = dx * (fy - ay) - dy * (fx - ax);
                    if e < 0.0 || (e == 0.0 && !top_left) {
                        inside = false;
                        break;
                    }
                    w[i] = e * inv_area;
                }
                if !inside {
                    continue;
                }
                inside_px += 1;
                let z = w[0] * v[0].z + w[1] * v[1].z + w[2] * v[2].z;
                let one_over_w = w[0] * v[0].rhw + w[1] * v[1].rhw + w[2] * v[2].rhw;
                let pw = if one_over_w.abs() > 1e-12 {
                    let inv = 1.0 / one_over_w;
                    [0, 1, 2].map(|i| w[i] * v[i].rhw * inv)
                } else {
                    w
                };
                let attr = Vertex {
                    x: fx,
                    y: fy,
                    z,
                    rhw: one_over_w,
                    color: if flat {
                        v[0].color
                    } else {
                        [0, 1, 2, 3].map(|k| {
                            pw[0] * v[0].color[k] + pw[1] * v[1].color[k] + pw[2] * v[2].color[k]
                        })
                    },
                    spec: if flat {
                        // Fog (specular alpha) is still interpolated.
                        let mut s = v[0].spec;
                        s[3] = pw[0] * v[0].spec[3] + pw[1] * v[1].spec[3] + pw[2] * v[2].spec[3];
                        s
                    } else {
                        [0, 1, 2, 3].map(|k| {
                            pw[0] * v[0].spec[k] + pw[1] * v[1].spec[k] + pw[2] * v[2].spec[k]
                        })
                    },
                    uv: [0, 1].map(|t| {
                        [0, 1].map(|k| {
                            pw[0] * v[0].uv[t][k] + pw[1] * v[1].uv[t][k] + pw[2] * v[2].uv[t][k]
                        })
                    }),
                };
                self.pixel(px, py, z, &attr, one_over_w);
            }
        }
        perf::IN_PX.fetch_add(inside_px, Relaxed);
    }

    fn line(&mut self, v: &[Vertex; 2]) {
        let (dx, dy) = (v[1].x - v[0].x, v[1].y - v[0].y);
        let steps = dx.abs().max(dy.abs()).ceil().max(1.0) as i32;
        for i in 0..steps {
            let t = i as f32 / steps as f32;
            let p = Vertex {
                x: v[0].x + dx * t,
                y: v[0].y + dy * t,
                z: v[0].z + (v[1].z - v[0].z) * t,
                rhw: v[0].rhw + (v[1].rhw - v[0].rhw) * t,
                color: lerp4(v[0].color, v[1].color, t),
                spec: lerp4(v[0].spec, v[1].spec, t),
                uv: lerp_uv(v[0].uv, v[1].uv, t),
            };
            self.pixel(p.x.round() as i32, p.y.round() as i32, p.z, &p, p.rhw);
        }
    }

    /// Shades, tests and writes one pixel.
    fn pixel(&mut self, x: i32, y: i32, z: f32, v: &Vertex, rhw: f32) {
        let (left, top, right, bottom) = self.bounds();
        if x < left || y < top || x >= right || y >= bottom {
            return;
        }
        let (ux, uy) = (x as usize, y as usize);
        let rs = self.pipe.rs;

        // Depth test.
        let z_enabled = rs[RS_ZENABLE] != 0;
        let mut z_slot = None;
        if let Some(zb) = self.zbuf.as_deref_mut().filter(|_| z_enabled) {
            let (bytes, max) = self.z_format;
            let off = uy * zb.pitch as usize + ux * bytes;
            let new = (z.clamp(0.0, 1.0) * max) as u32;
            let old = load(&zb.pixels, off, bytes);
            if !compare(rs[RS_ZFUNC], new as f32, old as f32) {
                return;
            }
            z_slot = Some((off, bytes, new));
        }

        let Some(mut color) = self.shade(v) else {
            return;
        };

        // Alpha test.
        if rs[RS_ALPHATESTENABLE] != 0
            && !compare(
                rs[RS_ALPHAFUNC],
                (color[3] * 255.0).round(),
                rs[RS_ALPHAREF] as f32,
            )
        {
            return;
        }

        // Fog.
        if rs[RS_FOGENABLE] != 0 {
            let fog = match rs[RS_FOGTABLEMODE] {
                0 => v.spec[3],
                mode => {
                    let depth = if rhw > 1e-9 && rhw != 1.0 {
                        1.0 / rhw
                    } else {
                        z
                    };
                    let [start, end] = self.fog_range;
                    let density = f32::from_bits(rs[RS_FOGTABLEDENSITY]);
                    match mode {
                        1 => (-density * depth).exp(),
                        2 => (-(density * depth).powi(2)).exp(),
                        _ if end != start => (end - depth) / (end - start),
                        _ => 1.0,
                    }
                }
            }
            .clamp(0.0, 1.0);
            let fc = self.fog_color;
            for k in 0..3 {
                color[k] = color[k] * fog + fc[k] * (1.0 - fog);
            }
        }

        let codec = self.codec;
        let bytes = codec.bytes;
        let off = uy * self.target.pitch as usize + ux * bytes;
        if rs[RS_ALPHABLENDENABLE] != 0 {
            let raw = load(&self.target.pixels, off, bytes);
            let dst = match &self.target_lut {
                Some(lut) => rgba8_to_f32(lut[(raw & 0xFFFF) as usize]),
                None => codec.decode(raw),
            };
            let (src_mode, dst_mode) = match rs[RS_SRCBLEND] {
                12 => (5, 6),
                13 => (6, 5),
                s => (s, rs[RS_DESTBLEND]),
            };
            let sf = blend_factor(src_mode, color, dst);
            let df = blend_factor(dst_mode, color, dst);
            color = [0, 1, 2, 3].map(|k| color[k] * sf[k] + dst[k] * df[k]);
        }
        store(&mut self.target.pixels, off, bytes, codec.encode(color));
        if let (Some((zoff, zbytes, new)), Some(zb)) = (z_slot, self.zbuf.as_deref_mut())
            && rs[RS_ZWRITEENABLE] != 0
        {
            store(&mut zb.pixels, zoff, zbytes, new);
        }
    }

    /// Runs the texture stages. `None` when a colour key discards the pixel.
    fn shade(&self, v: &Vertex) -> Option<[f32; 4]> {
        let rs = self.pipe.rs;
        let diffuse = v.color;
        let tfactor = self.tfactor;
        let mut current = diffuse;
        for (s, stage) in self.pipe.stages.iter().enumerate().take(2) {
            let color_op = stage[TSS_COLOROP];
            if color_op <= 1 {
                break;
            }
            let coord = (stage[TSS_TEXCOORDINDEX] & 0xFFFF) as usize;
            let (tex, keyed, has_alpha) = match self.textures[s] {
                Some(t) => {
                    let (c, keyed) = t.sample(v.uv[coord.min(1)], stage);
                    (c, keyed, t.codec.rgba[3].max != 0)
                }
                None => ([1.0; 4], false, false),
            };
            if keyed && rs[RS_COLORKEYENABLE] != 0 {
                return None;
            }
            let arg = |sel: u32| -> [f32; 4] {
                let base = match sel & 0xF {
                    0 => diffuse,
                    1 => current,
                    2 => tex,
                    3 => tfactor,
                    4 => v.spec,
                    _ => current,
                };
                let base = if sel & 0x10 != 0 {
                    base.map(|c| 1.0 - c)
                } else {
                    base
                };
                if sel & 0x20 != 0 { [base[3]; 4] } else { base }
            };
            let combine = |op: u32, a1: [f32; 4], a2: [f32; 4]| -> [f32; 4] {
                match op {
                    2 => a1,
                    3 => a2,
                    4 => [0, 1, 2, 3].map(|k| a1[k] * a2[k]),
                    5 => [0, 1, 2, 3].map(|k| (a1[k] * a2[k] * 2.0).min(1.0)),
                    6 => [0, 1, 2, 3].map(|k| (a1[k] * a2[k] * 4.0).min(1.0)),
                    7 => [0, 1, 2, 3].map(|k| (a1[k] + a2[k]).min(1.0)),
                    8 => [0, 1, 2, 3].map(|k| (a1[k] + a2[k] - 0.5).clamp(0.0, 1.0)),
                    9 => [0, 1, 2, 3].map(|k| ((a1[k] + a2[k] - 0.5) * 2.0).clamp(0.0, 1.0)),
                    10 => [0, 1, 2, 3].map(|k| (a1[k] - a2[k]).max(0.0)),
                    11 => [0, 1, 2, 3].map(|k| (a1[k] + a2[k] - a1[k] * a2[k]).min(1.0)),
                    12 => [0, 1, 2, 3].map(|k| a1[k] * diffuse[3] + a2[k] * (1.0 - diffuse[3])),
                    13 => [0, 1, 2, 3].map(|k| a1[k] * tex[3] + a2[k] * (1.0 - tex[3])),
                    14 => [0, 1, 2, 3].map(|k| a1[k] * tfactor[3] + a2[k] * (1.0 - tfactor[3])),
                    15 => [0, 1, 2, 3].map(|k| (a1[k] + a2[k] * (1.0 - tex[3])).min(1.0)),
                    16 => [0, 1, 2, 3].map(|k| a1[k] * current[3] + a2[k] * (1.0 - current[3])),
                    _ => a1,
                }
            };
            let a1 = arg(stage[TSS_COLORARG1]);
            let a2 = arg(stage[TSS_COLORARG2]);
            let rgb = combine(color_op, a1, a2);
            let alpha_op = stage[TSS_ALPHAOP];
            let alpha = match alpha_op {
                TOP_LEGACY_MODULATE_ALPHA => {
                    if has_alpha {
                        tex[3]
                    } else {
                        diffuse[3]
                    }
                }
                op if op <= 1 => current[3],
                op => combine(op, arg(stage[TSS_ALPHAARG1]), arg(stage[TSS_ALPHAARG2]))[3],
            };
            current = [rgb[0], rgb[1], rgb[2], alpha];
        }
        if rs[RS_SPECULARENABLE] != 0 {
            for k in 0..3 {
                current[k] = (current[k] + v.spec[k]).min(1.0);
            }
        }
        Some(current)
    }
}

/// `IDirect3DViewport3::Clear`: fills the render target and/or its z-buffer.
pub fn clear(target: &ComRef<Surface>, rects: &[D3dRect], flags: u32, color: u32, z: f32) {
    let start = std::time::Instant::now();
    clear_inner(target, rects, flags, color, z);
    perf::op('C');
    perf::add(&perf::CLEAR_NS, start);
}

fn clear_inner(target: &ComRef<Surface>, rects: &[D3dRect], flags: u32, color: u32, z: f32) {
    let full = |s: &SurfaceState| D3dRect {
        x1: 0,
        y1: 0,
        x2: s.width as i32,
        y2: s.height as i32,
    };
    let fill = |s: &mut SurfaceState, value: u32| {
        let rect_list = if rects.is_empty() {
            vec![full(s)]
        } else {
            rects.to_vec()
        };
        let bytes = s.format.bytes();
        let pitch = s.pitch as usize;
        for r in rect_list {
            let x1 = r.x1.clamp(0, s.width as i32) as usize;
            let x2 = r.x2.clamp(0, s.width as i32) as usize;
            let y1 = r.y1.clamp(0, s.height as i32) as usize;
            let y2 = r.y2.clamp(0, s.height as i32) as usize;
            for y in y1..y2 {
                for x in x1..x2 {
                    store(&mut s.pixels, y * pitch + x * bytes, bytes, value);
                }
            }
        }
    };
    if flags & 1 != 0 {
        let mut s = target.get().inner.lock();
        s.cpu_access();
        s.touch();
        let value = Codec::new(&s).encode(unpack_color(color));
        fill(&mut s, value);
    }
    if flags & 2 != 0 {
        let zbuffer = target
            .get()
            .inner
            .lock()
            .attached
            .iter()
            .find(|a| a.get().inner.lock().caps & DDSCAPS_ZBUFFER != 0)
            .cloned();
        if let Some(zb) = zbuffer {
            let mut s = zb.get().inner.lock();
            let bytes = s.format.bytes();
            let max = if bytes >= 4 {
                u32::MAX as f32
            } else {
                ((1u64 << (bytes * 8)) - 1) as f32
            };
            fill(&mut s, (z.clamp(0.0, 1.0) * max) as u32);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn near_plane_clips_to_at_most_four_vertices() {
        for (depths, expected) in [
            ([-1., -1., -1.], 0),
            ([1., -1., -1.], 3),
            ([1., 1., -1.], 4),
            ([1., 1., 1.], 3),
        ] {
            let vertices = depths.map(|z| ClipVertex {
                pos: [0., 0., z, 1.],
                ..Default::default()
            });
            let polygon = clip_near(vertices.each_ref());
            assert_eq!(polygon.len(), expected);
            assert!(polygon.iter().all(inside_near));
        }
    }
}
