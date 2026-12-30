//! GPU renderer for the Direct3D 6 HLE, on the window's wgpu device.
//!
//! Render targets and z-buffers get a GPU copy at an internal scale of the
//! game's resolution. Clears and draws are recorded in order and submitted
//! in batches; a flip shows the GPU copy in the window directly. The CPU
//! pixels stay the reference for 2D work: when the game locks or blits a
//! render target whose GPU copy is newer, it is read back (scaled down),
//! and pixels the CPU changed are uploaded before the next GPU work.
//!
//! Vertices are transformed and near-clipped on the CPU (`raster::prepare`)
//! exactly as for the software rasterizer; `gpu.wgsl` does the rest.

// Sizes and offsets below are bounded by surface sizes (at most 65535 per
// side times a small scale) and buffer lengths.
#![allow(clippy::arithmetic_side_effects)]

mod lanczos;
mod scale2x;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use eframe::wgpu;

use super::com::ComRef;
use super::d3d::DeviceState;
use super::log::log;
use super::present::{self, perf};
use super::raster::{self, D3dRect, Prepared, Vertex};
use super::surface::{
    DDPF_ALPHAPIXELS, DDPF_PALETTEINDEXED8, DDSCAPS_ZBUFFER, Surface, SurfaceState,
};

const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
/// Bytes per vertex: position, diffuse, specular, two texture coordinates.
const VERTEX_SIZE: usize = 64;
/// Bytes of the `Draw` uniform, and the stride between draws.
const UNIFORM_SIZE: u64 = 144;
const UNIFORM_STRIDE: usize = 256;
/// Textures unused for this many presented frames are dropped.
const TEXTURE_LIFETIME: u64 = 1800;

// Shader flags (gpu.wgsl).
const F_TEX0: u32 = 1;
const F_TEX1: u32 = 2;
const F_COLOR_KEY: u32 = 4;
const F_TEX0_KEYED: u32 = 8;
const F_TEX1_KEYED: u32 = 16;
const F_ALPHA_TEST: u32 = 32;
const F_FOG: u32 = 64;
const F_SPECULAR: u32 = 128;
const F_FLAT: u32 = 256;
const F_CLEAR: u32 = 512;
const F_OUTDOOR_SKY: u32 = 1024;

struct Context {
    limits: wgpu::Limits,
    device: wgpu::Device,
    queue: wgpu::Queue,
}

static CONTEXT: OnceLock<Context> = OnceLock::new();
static DISABLED: AtomicBool = AtomicBool::new(false);
static SCALE: AtomicU32 = AtomicU32::new(2);
static TEXTURE_FILTER: AtomicU32 = AtomicU32::new(0);

pub fn set_texture_filter(filter: u32) {
    TEXTURE_FILTER.store(filter, Ordering::Relaxed);
}
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Called by the window once its device exists.
pub fn init(device: &wgpu::Device, queue: &wgpu::Queue) {
    let _ = CONTEXT.set(Context {
        limits: device.limits(),
        device: device.clone(),
        queue: queue.clone(),
    });
    log!("gpu: renderer ready, internal scale {}x", scale());
}

/// Forces the software rasterizer (`--software`).
pub fn disable() {
    DISABLED.store(true, Ordering::Relaxed);
}

pub fn scale() -> u32 {
    SCALE.load(Ordering::Relaxed)
}

pub const MAX_SCALE: u32 = 12;

// Readback uses a single padded RGBA buffer, including remote capture.
fn fitting_scale(requested: u32, width: u32, height: u32, limits: &wgpu::Limits) -> u32 {
    let max = limits.max_texture_dimension_2d / width.max(height).max(1);
    let mut k = requested.min(max).max(1);
    while k > 1 {
        let row = (width * k * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        if u64::from(row) * u64::from(height * k) <= limits.max_buffer_size {
            break;
        }
        k -= 1;
    }
    k
}

pub fn set_scale(scale: u32) {
    SCALE.store(scale.clamp(1, MAX_SCALE), Ordering::Relaxed);
}

/// Whether 3D work goes to the GPU. The first call waits a little for the
/// window to create its device.
pub fn active() -> bool {
    static WAITED: AtomicBool = AtomicBool::new(false);
    if DISABLED.load(Ordering::Relaxed) {
        return false;
    }
    if CONTEXT.get().is_some() {
        return true;
    }
    if !WAITED.swap(true, Ordering::Relaxed) {
        for _ in 0..500 {
            std::thread::sleep(std::time::Duration::from_millis(10));
            if CONTEXT.get().is_some() {
                return true;
            }
        }
        log!("gpu: no device; using the software rasterizer");
    }
    false
}

/// The GPU copy of a surface.
pub struct Target {
    id: u64,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    /// Size at the game's resolution.
    width: u32,
    height: u32,
    scale: u32,
}

impl Target {
    fn pixel_size(&self) -> (u32, u32) {
        (self.width * self.scale, self.height * self.scale)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct PipelineKey {
    /// D3D source and destination blend factors.
    blend: Option<(u32, u32)>,
    /// D3D compare function and depth writes; `None` without a z-buffer.
    depth: Option<(u32, bool)>,
    /// 0 nothing, 1 RGB, 2 RGBA.
    color_write: u8,
    /// 0 triangles, 1 lines, 2 points.
    topology: u8,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct SamplerKey {
    u: u32,
    v: u32,
    linear: bool,
}

struct CachedTexture {
    filter: u32,
    generation: u64,
    view: wgpu::TextureView,
    has_alpha: bool,
    keyed: bool,
    last_used: u64,
}

struct DrawOp {
    color: (u64, wgpu::TextureView),
    depth: Option<(u64, wgpu::TextureView)>,
    pipeline: PipelineKey,
    bind: wgpu::BindGroup,
    uniform: u32,
    first: u32,
    count: u32,
    scissor: [u32; 4],
}

enum Op {
    Draw(DrawOp),
    ClearDepth { view: wgpu::TextureView, value: f32 },
}

// Handle identity includes the texture generation. When a surface is
// uploaded again its new view cannot match an older binding.
type TexturePair = [(wgpu::TextureView, wgpu::Sampler); 2];

struct Renderer {
    bindings: HashMap<TexturePair, (wgpu::BindGroup, u64)>,
    uniform_layout: wgpu::BindGroupLayout,
    texture_layout: wgpu::BindGroupLayout,
    pipeline_layout: wgpu::PipelineLayout,
    shader: wgpu::ShaderModule,
    pipelines: HashMap<PipelineKey, wgpu::RenderPipeline>,
    samplers: HashMap<SamplerKey, wgpu::Sampler>,
    textures: HashMap<u64, CachedTexture>,
    white: wgpu::TextureView,
    ops: Vec<Op>,
    vertices: Vec<u8>,
    uniforms: Vec<u8>,
    rgba: Vec<u8>,
    enlarged: Vec<u8>,
    lanczos: lanczos::Plans,
    vertex_buffer: Option<wgpu::Buffer>,
    uniform_buffer: Option<wgpu::Buffer>,
    display: Option<(u64, wgpu::Texture, wgpu::TextureView, u32, u32)>,
    frame: u64,
}

static RENDERER: Mutex<Option<Renderer>> = Mutex::new(None);

/// Runs `f` with the renderer, creating it on first use.
fn with_renderer<R>(f: impl FnOnce(&Context, &mut Renderer) -> R) -> Option<R> {
    let ctx = CONTEXT.get()?;
    let mut guard = RENDERER.lock().unwrap_or_else(|e| e.into_inner());
    let renderer = guard.get_or_insert_with(|| Renderer::new(ctx));
    Some(f(ctx, renderer))
}

fn new_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

impl Renderer {
    fn new(ctx: &Context) -> Renderer {
        let device = &ctx.device;
        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pmre_draw_uniform"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(UNIFORM_SIZE),
                },
                count: None,
            }],
        });
        let texture_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                multisampled: false,
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
            },
            count: None,
        };
        let sampler_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("pmre_draw_textures"),
            entries: &[
                texture_entry(0),
                sampler_entry(1),
                texture_entry(2),
                sampler_entry(3),
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("pmre_draw"),
            bind_group_layouts: &[Some(&uniform_layout), Some(&texture_layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("pmre_d3d6"),
            source: wgpu::ShaderSource::Wgsl(include_str!("gpu.wgsl").into()),
        });
        let white = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pmre_white"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: COLOR_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        write_rgba(&ctx.queue, &white, 1, 1, &[255; 4]);
        Renderer {
            uniform_layout,
            texture_layout,
            pipeline_layout,
            shader,
            bindings: HashMap::new(),
            pipelines: HashMap::new(),
            samplers: HashMap::new(),
            textures: HashMap::new(),
            white: white.create_view(&wgpu::TextureViewDescriptor::default()),
            ops: Vec::new(),
            vertices: Vec::new(),
            uniforms: Vec::new(),
            rgba: Vec::new(),
            enlarged: Vec::new(),
            lanczos: lanczos::Plans::default(),
            vertex_buffer: None,
            uniform_buffer: None,
            display: None,
            frame: 0,
        }
    }

    fn pipeline(&mut self, device: &wgpu::Device, key: PipelineKey) {
        if self.pipelines.contains_key(&key) {
            return;
        }
        let blend = key.blend.map(|(src, dst)| {
            let component = wgpu::BlendComponent {
                src_factor: blend_factor(src),
                dst_factor: blend_factor(dst),
                operation: wgpu::BlendOperation::Add,
            };
            wgpu::BlendState {
                color: component,
                alpha: component,
            }
        });
        let write_mask = match key.color_write {
            0 => wgpu::ColorWrites::empty(),
            1 => wgpu::ColorWrites::COLOR,
            _ => wgpu::ColorWrites::ALL,
        };
        let depth_stencil = key.depth.map(|(func, write)| wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(write),
            depth_compare: Some(compare_function(func)),
            stencil: wgpu::StencilState::default(),
            bias: wgpu::DepthBiasState::default(),
        });
        let topology = match key.topology {
            1 => wgpu::PrimitiveTopology::LineList,
            2 => wgpu::PrimitiveTopology::PointList,
            _ => wgpu::PrimitiveTopology::TriangleList,
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("pmre_draw"),
            layout: Some(&self.pipeline_layout),
            vertex: wgpu::VertexState {
                module: &self.shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: VERTEX_SIZE as u64,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4
                    ],
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            primitive: wgpu::PrimitiveState {
                topology,
                ..Default::default()
            },
            depth_stencil,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &self.shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: COLOR_FORMAT,
                    blend,
                    write_mask,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            multiview_mask: None,
            cache: None,
        });
        self.pipelines.insert(key, pipeline);
    }

    fn sampler(&mut self, device: &wgpu::Device, key: SamplerKey) -> wgpu::Sampler {
        self.samplers
            .entry(key)
            .or_insert_with(|| {
                let filter = if key.linear {
                    wgpu::FilterMode::Linear
                } else {
                    wgpu::FilterMode::Nearest
                };
                device.create_sampler(&wgpu::SamplerDescriptor {
                    label: Some("pmre_sampler"),
                    address_mode_u: address_mode(key.u),
                    address_mode_v: address_mode(key.v),
                    mag_filter: filter,
                    min_filter: filter,
                    ..Default::default()
                })
            })
            .clone()
    }

    /// Gives `s` a GPU copy of the current scale; a new one is marked dirty
    /// (colour) or cleared (depth).
    fn ensure_target(&mut self, ctx: &Context, s: &mut SurfaceState, depth: bool, scale: u32) {
        if s.gpu
            .as_ref()
            .is_some_and(|t| t.scale == scale && t.width == s.width && t.height == s.height)
        {
            return;
        }
        let texture = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some(if depth { "pmre_depth" } else { "pmre_target" }),
            size: wgpu::Extent3d {
                width: s.width.max(1) * scale,
                height: s.height.max(1) * scale,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: if depth { DEPTH_FORMAT } else { COLOR_FORMAT },
            usage: if depth {
                wgpu::TextureUsages::RENDER_ATTACHMENT
            } else {
                wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC
                    | wgpu::TextureUsages::COPY_DST
            },
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        if depth {
            self.ops.push(Op::ClearDepth {
                view: view.clone(),
                value: 1.0,
            });
        } else {
            s.cpu_dirty = true;
        }
        s.gpu = Some(Box::new(Target {
            id: new_id(),
            texture,
            view,
            width: s.width.max(1),
            height: s.height.max(1),
            scale,
        }));
    }

    /// Draws the CPU pixels of `s` over its GPU copy.
    fn upload(&mut self, ctx: &Context, s: &mut SurfaceState) {
        s.cpu_dirty = false;
        let Some(target) = s.gpu.as_ref() else {
            return;
        };
        let (w, h) = (s.width.max(1), s.height.max(1));
        let texture = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pmre_upload"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: COLOR_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        s.write_rgba(&mut self.rgba);
        write_rgba(&ctx.queue, &texture, w, h, &self.rgba);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = self.sampler(
            &ctx.device,
            SamplerKey {
                u: 3,
                v: 3,
                linear: false,
            },
        );
        let bind = self.bind_group(&ctx.device, &view, &sampler, None);
        let mut u = Uniform::new(w, h);
        u.flags = F_TEX0;
        u.stage0 = [2, 2, 2, 2, 2, 2, 0, 1];
        u.stage1 = [1; 8];
        let (x1, y1, x2, y2) = (-0.5, -0.5, w as f32 - 0.5, h as f32 - 0.5);
        let quad = [
            gpu_vertex_raw([x1, y1, 0.0, 1.0], [0.0, 0.0]),
            gpu_vertex_raw([x2, y1, 0.0, 1.0], [1.0, 0.0]),
            gpu_vertex_raw([x1, y2, 0.0, 1.0], [0.0, 1.0]),
            gpu_vertex_raw([x2, y1, 0.0, 1.0], [1.0, 0.0]),
            gpu_vertex_raw([x2, y2, 0.0, 1.0], [1.0, 1.0]),
            gpu_vertex_raw([x1, y2, 0.0, 1.0], [0.0, 1.0]),
        ];
        let (first, _) = self.push_vertices(quad);
        let uniform = self.push_uniform(&u);
        let (pw, ph) = target.pixel_size();
        self.ops.push(Op::Draw(DrawOp {
            color: (target.id, target.view.clone()),
            depth: None,
            pipeline: PipelineKey {
                blend: None,
                depth: None,
                color_write: 2,
                topology: 0,
            },
            bind,
            uniform,
            first,
            count: 6,
            scissor: [0, 0, pw, ph],
        }));
    }

    fn cached_bind(&mut self, device: &wgpu::Device, key: TexturePair) -> wgpu::BindGroup {
        if let Some((group, used)) = self.bindings.get_mut(&key) {
            *used = self.frame;
            return group.clone();
        }
        let [(v0, s0), (v1, s1)] = &key;
        let group = self.bind_group(device, v0, s0, Some((v1, s1)));
        if self.bindings.len() < 1024 {
            self.bindings.insert(key, (group.clone(), self.frame));
        }
        group
    }

    fn bind_group(
        &self,
        device: &wgpu::Device,
        view0: &wgpu::TextureView,
        sampler0: &wgpu::Sampler,
        stage1: Option<(&wgpu::TextureView, &wgpu::Sampler)>,
    ) -> wgpu::BindGroup {
        let (view1, sampler1) = stage1.unwrap_or((&self.white, sampler0));
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pmre_textures"),
            layout: &self.texture_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(view0),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler0),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(view1),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(sampler1),
                },
            ],
        })
    }

    fn push_vertices(&mut self, vertices: impl IntoIterator<Item = [f32; 16]>) -> (u32, u32) {
        let vertices = vertices.into_iter();
        self.vertices.reserve(vertices.size_hint().0 * VERTEX_SIZE);
        let first = (self.vertices.len() / VERTEX_SIZE) as u32;
        for v in vertices {
            for f in v {
                self.vertices.extend_from_slice(&f.to_le_bytes());
            }
        }
        (first, (self.vertices.len() / VERTEX_SIZE) as u32 - first)
    }

    fn push_uniform(&mut self, u: &Uniform) -> u32 {
        let offset = self.uniforms.len();
        u.write_to(&mut self.uniforms);
        self.uniforms.resize(offset + UNIFORM_STRIDE, 0);
        offset as u32
    }

    /// The GPU texture for a texture surface, uploaded when it changed.
    fn texture(&mut self, ctx: &Context, s: &SurfaceState) -> (wgpu::TextureView, bool, bool) {
        let frame = self.frame;
        let filter = if (1..=512).contains(&s.width) && (1..=512).contains(&s.height) {
            TEXTURE_FILTER.load(Ordering::Relaxed)
        } else {
            0
        };
        if let Some(cached) = self.textures.get_mut(&s.id)
            && cached.filter == filter
            && cached.generation == s.generation
        {
            cached.last_used = frame;
            return (cached.view.clone(), cached.has_alpha, cached.keyed);
        }
        let (w, h) = (s.width.max(1), s.height.max(1));
        let (has_alpha, keyed) = decode_texture(s, &mut self.rgba);
        let (w, h, pixels) = match filter {
            1 => {
                scale2x::enlarge(&self.rgba, w as usize, h as usize, &mut self.enlarged);
                (w * 2, h * 2, &self.enlarged)
            }
            7..=17 => {
                let factor = filter - 5;
                match self.lanczos.resize(
                    &self.rgba,
                    (w, h),
                    factor,
                    // Keyed textures already contain premultiplied black.
                    // The shader handles their coverage after sampling.
                    has_alpha,
                    &mut self.enlarged,
                ) {
                    Ok(()) => (w * factor, h * factor, &self.enlarged),
                    Err(e) => {
                        log!("texture scaling failed: {e}");
                        (w, h, &self.rgba)
                    }
                }
            }
            _ => (w, h, &self.rgba),
        };
        // A new texture each time: draws already recorded keep the old one.
        let texture = ctx.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("pmre_texture"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: COLOR_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        write_rgba(&ctx.queue, &texture, w, h, pixels);
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        self.textures.insert(
            s.id,
            CachedTexture {
                filter,
                generation: s.generation,
                view: view.clone(),
                has_alpha,
                keyed,
                last_used: frame,
            },
        );
        (view, has_alpha, keyed)
    }

    /// Submits the recorded work, then whatever `extra` encodes.
    fn flush_with(&mut self, ctx: &Context, extra: impl FnOnce(&mut wgpu::CommandEncoder)) {
        let device = &ctx.device;
        for index in 0..self.ops.len() {
            if let Op::Draw(d) = &self.ops[index] {
                self.pipeline(device, d.pipeline);
            }
        }
        let vertex_buffer = grow(
            device,
            &mut self.vertex_buffer,
            self.vertices.len(),
            wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        );
        let uniform_buffer = grow(
            device,
            &mut self.uniform_buffer,
            self.uniforms.len().max(UNIFORM_STRIDE),
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        if !self.vertices.is_empty() {
            ctx.queue.write_buffer(&vertex_buffer, 0, &self.vertices);
        }
        if !self.uniforms.is_empty() {
            ctx.queue.write_buffer(&uniform_buffer, 0, &self.uniforms);
        }
        let uniform_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("pmre_uniforms"),
            layout: &self.uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: &uniform_buffer,
                    offset: 0,
                    size: wgpu::BufferSize::new(UNIFORM_SIZE),
                }),
            }],
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("pmre_frame"),
        });
        let ops = &self.ops;
        let mut i = 0;
        while i < ops.len() {
            match &ops[i] {
                Op::ClearDepth { view, value } => {
                    let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("pmre_clear_depth"),
                        color_attachments: &[],
                        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                            view,
                            depth_ops: Some(wgpu::Operations {
                                load: wgpu::LoadOp::Clear(*value),
                                store: wgpu::StoreOp::Store,
                            }),
                            stencil_ops: None,
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    i += 1;
                }
                Op::Draw(first) => {
                    let color_id = first.color.0;
                    let depth_id = first.depth.as_ref().map(|d| d.0);
                    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("pmre_draw"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &first.color.1,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Load,
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: first.depth.as_ref().map(|d| {
                            wgpu::RenderPassDepthStencilAttachment {
                                view: &d.1,
                                depth_ops: Some(wgpu::Operations {
                                    load: wgpu::LoadOp::Load,
                                    store: wgpu::StoreOp::Store,
                                }),
                                stencil_ops: None,
                            }
                        }),
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    pass.set_vertex_buffer(0, vertex_buffer.slice(..));
                    let pass_start = i;
                    while let Some(Op::Draw(d)) = ops.get(i) {
                        if d.color.0 != color_id || d.depth.as_ref().map(|x| x.0) != depth_id {
                            break;
                        }
                        // A pipeline without depth cannot run in a pass with a
                        // z-buffer and the reverse: those draws start a new pass.
                        if d.pipeline.depth.is_some() != depth_id.is_some() {
                            break;
                        }
                        if let Some(pipeline) = self.pipelines.get(&d.pipeline) {
                            let [x, y, w, h] = d.scissor;
                            if w > 0 && h > 0 {
                                pass.set_pipeline(pipeline);
                                pass.set_bind_group(0, &uniform_bind, &[d.uniform]);
                                pass.set_bind_group(1, &d.bind, &[]);
                                pass.set_scissor_rect(x, y, w, h);
                                pass.draw(d.first..d.first + d.count, 0..1);
                            }
                        }
                        i += 1;
                    }
                    if i == pass_start {
                        i += 1; // never stall on an inconsistent draw
                    }
                }
            }
        }
        extra(&mut encoder);
        ctx.queue.submit([encoder.finish()]);
        self.ops.clear();
        self.vertices.clear();
        self.uniforms.clear();
    }
}

/// A buffer of at least `size` bytes, grown by doubling.
fn grow(
    device: &wgpu::Device,
    slot: &mut Option<wgpu::Buffer>,
    size: usize,
    usage: wgpu::BufferUsages,
) -> wgpu::Buffer {
    let size = (size.max(4096) as u64).next_multiple_of(256);
    if let Some(buffer) = slot.as_ref()
        && buffer.size() >= size
    {
        return buffer.clone();
    }
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("pmre_buffer"),
        size: size.next_power_of_two(),
        usage,
        mapped_at_creation: false,
    });
    *slot = Some(buffer.clone());
    buffer
}

fn write_rgba(queue: &wgpu::Queue, texture: &wgpu::Texture, w: u32, h: u32, rgba: &[u8]) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(w * 4),
            rows_per_image: Some(h),
        },
        wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
    );
}

fn blend_factor(f: u32) -> wgpu::BlendFactor {
    use wgpu::BlendFactor as B;
    match f {
        1 => B::Zero,
        3 => B::Src,
        4 => B::OneMinusSrc,
        5 => B::SrcAlpha,
        6 => B::OneMinusSrcAlpha,
        7 => B::DstAlpha,
        8 => B::OneMinusDstAlpha,
        9 => B::Dst,
        10 => B::OneMinusDst,
        11 => B::SrcAlphaSaturated,
        _ => B::One,
    }
}

fn compare_function(f: u32) -> wgpu::CompareFunction {
    use wgpu::CompareFunction as C;
    match f {
        1 => C::Never,
        2 => C::Less,
        3 => C::Equal,
        4 => C::LessEqual,
        5 => C::Greater,
        6 => C::NotEqual,
        7 => C::GreaterEqual,
        _ => C::Always,
    }
}

fn address_mode(mode: u32) -> wgpu::AddressMode {
    match mode {
        2 => wgpu::AddressMode::MirrorRepeat,
        3 | 4 => wgpu::AddressMode::ClampToEdge,
        _ => wgpu::AddressMode::Repeat,
    }
}

/// The `Draw` uniform of gpu.wgsl.
struct Uniform {
    screen: [f32; 4],
    fog_color: [f32; 4],
    tfactor: [f32; 4],
    fog: [f32; 4],
    flags: u32,
    alpha_func: u32,
    fog_mode: u32,
    stage0: [u32; 8],
    stage1: [u32; 8],
}

impl Uniform {
    fn new(width: u32, height: u32) -> Uniform {
        Uniform {
            screen: [width.max(1) as f32, height.max(1) as f32, 0.0, 0.0],
            fog_color: [0.0; 4],
            tfactor: [1.0; 4],
            fog: [0.0; 4],
            flags: 0,
            alpha_func: 8,
            fog_mode: 0,
            stage0: [1; 8],
            stage1: [1; 8],
        }
    }

    fn write_to(&self, out: &mut Vec<u8>) {
        for f in self
            .screen
            .iter()
            .chain(&self.fog_color)
            .chain(&self.tfactor)
            .chain(&self.fog)
        {
            out.extend_from_slice(&f.to_le_bytes());
        }
        for u in [self.flags, self.alpha_func, self.fog_mode, 0]
            .iter()
            .chain(&self.stage0)
            .chain(&self.stage1)
        {
            out.extend_from_slice(&u.to_le_bytes());
        }
    }
}

fn unpack_color(c: u32) -> [f32; 4] {
    [
        ((c >> 16) & 0xFF) as f32 / 255.0,
        ((c >> 8) & 0xFF) as f32 / 255.0,
        (c & 0xFF) as f32 / 255.0,
        (c >> 24) as f32 / 255.0,
    ]
}

fn gpu_vertex(v: &Vertex) -> [f32; 16] {
    [
        v.x, v.y, v.z, v.rhw, v.color[0], v.color[1], v.color[2], v.color[3], v.spec[0], v.spec[1],
        v.spec[2], v.spec[3], v.uv[0][0], v.uv[0][1], v.uv[1][0], v.uv[1][1],
    ]
}

fn gpu_vertex_raw(pos: [f32; 4], uv: [f32; 2]) -> [f32; 16] {
    [
        pos[0], pos[1], pos[2], pos[3], 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, uv[0], uv[1], 0.0,
        0.0,
    ]
}

/// Whether D3D culling or degeneracy removes a screen-space triangle.
fn culled(v: &[Vertex; 3], cull_mode: u32) -> bool {
    let area = (v[1].x - v[0].x) * (v[2].y - v[0].y) - (v[2].x - v[0].x) * (v[1].y - v[0].y);
    if !area.is_finite() || area == 0.0 {
        return true;
    }
    matches!((cull_mode, area > 0.0), (2, true) | (3, false))
}

/// A channel given by its mask, expanded to 8 bits.
fn expand(v: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 255;
    }
    let shift = mask.trailing_zeros();
    let max = mask >> shift;
    ((((v & mask) >> shift) * 255 + max / 2) / max) as u8
}

/// Texture pixels as RGBA8, with colour-keyed texels transparent black.
fn decode_texture(s: &SurfaceState, out: &mut Vec<u8>) -> (bool, bool) {
    let (w, h) = (s.width as usize, s.height as usize);
    let f = s.format;
    let has_alpha = f.flags & DDPF_ALPHAPIXELS != 0 && f.a != 0;
    let keyed = s.src_key.is_some() && !has_alpha;
    let key = s.src_key.filter(|_| keyed);
    let bytes = f.bytes().max(1);
    let pitch = s.pitch as usize;
    let palette = (f.flags & DDPF_PALETTEINDEXED8 != 0).then(|| {
        s.palette
            .as_ref()
            .map(|p| p.get().inner.entries())
            .unwrap_or([0; 256])
    });
    out.clear();
    out.reserve(w * h * 4);
    for y in 0..h {
        let row = s.pixels.get(y * pitch..).unwrap_or(&[]);
        for x in 0..w {
            let mut raw = [0u8; 4];
            let n = bytes.min(4);
            if let Some(src) = row.get(x * bytes..x * bytes + n) {
                raw[..n].copy_from_slice(src);
            }
            let v = u32::from_le_bytes(raw);
            if key.is_some_and(|(lo, hi)| (lo..=hi).contains(&v)) {
                out.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            match &palette {
                Some(p) => {
                    let e = p[(v & 0xFF) as usize];
                    out.extend_from_slice(&[e as u8, (e >> 8) as u8, (e >> 16) as u8, 255]);
                }
                None => out.extend_from_slice(&[
                    expand(v, f.r),
                    expand(v, f.g),
                    expand(v, f.b),
                    if has_alpha { expand(v, f.a) } else { 255 },
                ]),
            }
        }
    }
    (has_alpha, keyed)
}

fn find_zbuffer(t: &SurfaceState) -> Option<ComRef<Surface>> {
    t.attached
        .iter()
        .find(|a| a.get().inner.lock().caps & DDSCAPS_ZBUFFER != 0)
        .cloned()
}

/// Records one draw call (the device state's render target).
pub fn draw(state: &DeviceState, prepared: &Prepared) {
    let start = std::time::Instant::now();
    let rs = &state.render_states;
    let target = &state.target;
    // Lock order: render target, z-buffer, textures, then the renderer.
    let mut t = target.get().inner.lock();
    let zbuffer = find_zbuffer(&t);
    let mut z = zbuffer.as_ref().map(|z| z.get().inner.lock());
    let fallback = (state.textures[0].is_none() && rs[raster::RS_TEXTUREHANDLE] != 0)
        .then(|| super::d3d::texture_by_handle(rs[raster::RS_TEXTUREHANDLE]))
        .flatten();
    let textures = [
        state.textures[0].as_ref().or(fallback.as_ref()),
        state.textures[1].as_ref(),
    ]
    .map(|t| t.filter(|t| t.as_ptr() != target.as_ptr()));
    let tex0 = textures[0].as_ref().map(|t| t.get().inner.lock());
    let same =
        matches!((&textures[0], &textures[1]), (Some(a), Some(b)) if a.as_ptr() == b.as_ptr());
    let tex1 = if same {
        None
    } else {
        textures[1].as_ref().map(|t| t.get().inner.lock())
    };

    with_renderer(|ctx, r| {
        let k = fitting_scale(scale(), t.width, t.height, &ctx.limits);
        r.ensure_target(ctx, &mut t, false, k);
        if t.cpu_dirty {
            r.upload(ctx, &mut t);
        }
        if let Some(z) = z.as_deref_mut() {
            r.ensure_target(ctx, z, true, k);
        }
        let Some(color) = t.gpu.as_ref() else { return };
        let depth = z
            .as_deref()
            .and_then(|z| z.gpu.as_ref())
            .map(|d| (d.id, d.view.clone()));

        let mut u = Uniform::new(t.width, t.height);
        let stage_states = &state.stage_states;
        let sampler_for = |stage: &[u32; 32]| SamplerKey {
            u: stage[raster::TSS_ADDRESSU],
            v: stage[raster::TSS_ADDRESSV],
            linear: stage[raster::TSS_MAGFILTER] >= 2 || stage[raster::TSS_MINFILTER] >= 2,
        };
        let s0 = tex0.as_deref().map(|s| r.texture(ctx, s));
        let s1 = if same {
            s0.clone()
        } else {
            tex1.as_deref().map(|s| r.texture(ctx, s))
        };
        let sampler0 = r.sampler(&ctx.device, sampler_for(&stage_states[0]));
        let sampler1 = r.sampler(&ctx.device, sampler_for(&stage_states[1]));
        let stage_words = |stage: &[u32; 32], has_alpha: bool| {
            [
                stage[raster::TSS_COLOROP],
                stage[raster::TSS_COLORARG1],
                stage[raster::TSS_COLORARG2],
                stage[raster::TSS_ALPHAOP],
                stage[raster::TSS_ALPHAARG1],
                stage[raster::TSS_ALPHAARG2],
                stage[raster::TSS_TEXCOORDINDEX],
                u32::from(has_alpha),
            ]
        };
        u.stage0 = stage_words(&stage_states[0], s0.as_ref().is_some_and(|t| t.1));
        u.stage1 = stage_words(&stage_states[1], s1.as_ref().is_some_and(|t| t.1));
        let mut flags = 0;
        if let Some((_, _, keyed)) = &s0 {
            flags |= F_TEX0 | if *keyed { F_TEX0_KEYED } else { 0 };
        }
        if let Some((_, _, keyed)) = &s1 {
            flags |= F_TEX1 | if *keyed { F_TEX1_KEYED } else { 0 };
        }
        for (state_index, flag) in [
            (raster::RS_COLORKEYENABLE, F_COLOR_KEY),
            (raster::RS_ALPHATESTENABLE, F_ALPHA_TEST),
            (raster::RS_FOGENABLE, F_FOG),
            (raster::RS_SPECULARENABLE, F_SPECULAR),
        ] {
            if rs[state_index] != 0 {
                flags |= flag;
            }
        }
        if rs[raster::RS_SHADEMODE] == 1 {
            flags |= F_FLAT;
        }
        u.flags = flags;
        u.alpha_func = rs[raster::RS_ALPHAFUNC];
        u.fog_mode = rs[raster::RS_FOGTABLEMODE];
        u.fog = [
            f32::from_bits(rs[raster::RS_FOGTABLESTART]),
            f32::from_bits(rs[raster::RS_FOGTABLEEND]),
            f32::from_bits(rs[raster::RS_FOGTABLEDENSITY]),
            rs[raster::RS_ALPHAREF] as f32,
        ];
        if flags & F_FOG != 0 && u.fog_mode == 3 {
            [u.fog[0], u.fog[1]] = super::bridge::fog_range(u.fog[0], u.fog[1]);
        }
        u.fog_color = unpack_color(rs[raster::RS_FOGCOLOR]);
        u.tfactor = unpack_color(rs[raster::RS_TEXTUREFACTOR]);

        let view0 = s0.map_or_else(|| r.white.clone(), |t| t.0);
        let second = match s1 {
            Some(t) => (t.0, sampler1),
            None => (r.white.clone(), sampler0.clone()),
        };
        let bind = r.cached_bind(&ctx.device, [(view0, sampler0), second]);
        let blend = (rs[raster::RS_ALPHABLENDENABLE] != 0).then(|| match rs[raster::RS_SRCBLEND] {
            12 => (5, 6),
            13 => (6, 5),
            s => (s, rs[raster::RS_DESTBLEND]),
        });
        let depth_state = depth.as_ref().map(|_| {
            if rs[raster::RS_ZENABLE] != 0 {
                (rs[raster::RS_ZFUNC], rs[raster::RS_ZWRITEENABLE] != 0)
            } else {
                (8, false)
            }
        });
        let uniform = r.push_uniform(&u);
        let scale = color.scale;
        let vp = &prepared.viewport;
        let (pw, ph) = color.pixel_size();
        let sx = (vp.x * scale).min(pw);
        let sy = (vp.y * scale).min(ph);
        let scissor = [
            sx,
            sy,
            (vp.width * scale).min(pw - sx),
            (vp.height * scale).min(ph - sy),
        ];
        let cull = rs[raster::RS_CULLMODE];
        let tris = prepared
            .triangles
            .iter()
            .filter(|tri| !culled(tri, cull))
            .flatten()
            .map(gpu_vertex);
        let lines = prepared.lines.iter().flatten().map(gpu_vertex);
        let points = prepared.points.iter().map(gpu_vertex);
        for (topology, (first, count)) in [
            (0u8, r.push_vertices(tris)),
            (1, r.push_vertices(lines)),
            (2, r.push_vertices(points)),
        ] {
            if count == 0 {
                continue;
            }
            r.ops.push(Op::Draw(DrawOp {
                color: (color.id, color.view.clone()),
                depth: depth.clone(),
                pipeline: PipelineKey {
                    blend,
                    depth: depth_state,
                    color_write: 1,
                    topology,
                },
                bind: bind.clone(),
                uniform,
                first,
                count,
                scissor,
            }));
        }
    });
    t.gpu_newer = true;
    perf::op('D');
    perf::DRAWS.fetch_add(1, Ordering::Relaxed);
    perf::add(&perf::RASTER_NS, start);
}

/// `IDirect3DViewport3::Clear` on the GPU copies.
pub fn clear(target: &ComRef<Surface>, rects: &[D3dRect], flags: u32, color: u32, z_value: f32) {
    let start = std::time::Instant::now();
    let mut t = target.get().inner.lock();
    let zbuffer = find_zbuffer(&t);
    let mut z = zbuffer.as_ref().map(|z| z.get().inner.lock());
    let full = D3dRect {
        x1: 0,
        y1: 0,
        x2: t.width as i32,
        y2: t.height as i32,
    };
    let rects = if rects.is_empty() {
        std::slice::from_ref(&full)
    } else {
        rects
    };
    let clear_color = flags & 1 != 0;
    let clear_depth = flags & 2 != 0 && z.is_some();
    if !clear_color && !clear_depth {
        return;
    }
    with_renderer(|ctx, r| {
        let k = fitting_scale(scale(), t.width, t.height, &ctx.limits);
        r.ensure_target(ctx, &mut t, false, k);
        let covers = rects
            .iter()
            .any(|r| r.x1 <= 0 && r.y1 <= 0 && r.x2 >= full.x2 && r.y2 >= full.y2);
        if t.cpu_dirty {
            if clear_color && covers {
                t.cpu_dirty = false;
            } else {
                r.upload(ctx, &mut t);
            }
        }
        if let Some(z) = z.as_deref_mut() {
            r.ensure_target(ctx, z, true, k);
        }
        let Some(target) = t.gpu.as_ref() else { return };
        let depth = z
            .as_deref()
            .and_then(|z| z.gpu.as_ref())
            .map(|d| (d.id, d.view.clone()));
        let mut u = Uniform::new(t.width, t.height);
        u.flags = F_CLEAR;
        if covers
            && clear_color
            && clear_depth
            && let Some(view) = super::bridge::controller::outdoor_sky(color)
        {
            u.flags |= F_OUTDOOR_SKY;
            u.fog = view;
            u.fog_color[0] = super::bridge::camera::sky_scale();
        }
        let mut c = unpack_color(color);
        c[3] = 1.0;
        u.tfactor = c;
        let uniform = r.push_uniform(&u);
        let sampler = r.sampler(
            &ctx.device,
            SamplerKey {
                u: 3,
                v: 3,
                linear: false,
            },
        );
        let white = r.white.clone();
        let bind = r.bind_group(&ctx.device, &white, &sampler, None);
        let quads = rects.iter().flat_map(|rect| {
            let (x1, y1) = (rect.x1 as f32 - 0.5, rect.y1 as f32 - 0.5);
            let (x2, y2) = (rect.x2 as f32 - 0.5, rect.y2 as f32 - 0.5);
            let v = |x: f32, y: f32| {
                gpu_vertex_raw(
                    [x, y, z_value, 1.0],
                    [(x + 0.5) / u.screen[0], (y + 0.5) / u.screen[1]],
                )
            };
            [
                v(x1, y1),
                v(x2, y1),
                v(x1, y2),
                v(x2, y1),
                v(x2, y2),
                v(x1, y2),
            ]
        });
        let (first, count) = r.push_vertices(quads);
        let (pw, ph) = target.pixel_size();
        r.ops.push(Op::Draw(DrawOp {
            color: (target.id, target.view.clone()),
            depth: depth.clone(),
            pipeline: PipelineKey {
                blend: None,
                depth: depth.as_ref().map(|_| (8, clear_depth)),
                color_write: if clear_color { 2 } else { 0 },
                topology: 0,
            },
            bind,
            uniform,
            first,
            count,
            scissor: [0, 0, pw, ph],
        }));
    });
    t.gpu_newer = true;
    perf::op('C');
    perf::add(&perf::CLEAR_NS, start);
}

/// A depth fill (`Blt` with `DDBLT_DEPTHFILL`) on a z-buffer's GPU copy.
pub fn clear_depth(s: &mut SurfaceState, value: f32) {
    let Some(target) = s.gpu.as_ref() else { return };
    let view = target.view.clone();
    with_renderer(|_, r| {
        r.ops.push(Op::ClearDepth {
            view,
            value: value.clamp(0.0, 1.0),
        })
    });
}

/// Copies the GPU contents of `s` into its CPU pixels (scaled down).
pub fn read_back(s: &mut SurfaceState) {
    let start = std::time::Instant::now();
    let Some(target) = s.gpu.as_ref() else { return };
    let scale = target.scale as usize;
    let texture = target.texture.clone();
    let Some(()) = read_texture(&texture, true, |data, row| copy_pixels(s, scale, data, row))
    else {
        return;
    };
    perf::add(&perf::READBACK_NS, start);
}

/// The display texture has already been submitted. Reading it from the
/// streaming worker must not flush the game's pending draw commands.
pub fn display_pixels<T>(
    frame: &present::GpuFrame,
    use_pixels: impl FnOnce(&[u8], usize) -> T,
) -> Option<T> {
    read_texture(frame.view.texture(), false, use_pixels)
}

fn read_texture<T>(
    texture: &wgpu::Texture,
    flush: bool,
    use_pixels: impl FnOnce(&[u8], usize) -> T,
) -> Option<T> {
    let ctx = CONTEXT.get()?;
    let (tw, th) = (texture.width(), texture.height());
    let bytes_per_row = (tw * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    // The game and streaming worker can be mapping different textures at
    // the same time. Recycle only after the borrowed mapping is released.
    thread_local! {
        static READBACK: std::cell::Cell<Option<wgpu::Buffer>> = const { std::cell::Cell::new(None) };
    }
    let size = u64::from(bytes_per_row) * u64::from(th);
    let buffer = READBACK
        .take()
        .filter(|b| b.size() >= size)
        .unwrap_or_else(|| {
            ctx.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pmre_readback"),
                size,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
    let copy = |encoder: &mut wgpu::CommandEncoder| {
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: tw,
                height: th,
                depth_or_array_layers: 1,
            },
        );
    };
    if flush {
        with_renderer(|ctx, r| r.flush_with(ctx, copy))?;
    } else {
        let mut encoder = ctx.device.create_command_encoder(&Default::default());
        copy(&mut encoder);
        ctx.queue.submit([encoder.finish()]);
    }
    buffer.slice(..size).map_async(wgpu::MapMode::Read, |_| {});
    if let Err(e) = ctx.device.poll(wgpu::PollType::wait_indefinitely()) {
        log!("gpu: read back failed: {e}");
        return None;
    }
    let data = match buffer.slice(..size).get_mapped_range() {
        Ok(view) => use_pixels(&view, bytes_per_row as usize),
        Err(e) => {
            log!("gpu: read back mapping failed: {e}");
            return None;
        }
    };
    buffer.unmap();
    READBACK.set(Some(buffer));
    Some(data)
}

fn copy_pixels(s: &mut SurfaceState, scale: usize, data: &[u8], row: usize) {
    let f = s.format;
    let bytes = f.bytes();
    let pitch = s.pitch as usize;
    let put = |c: u8, mask: u32| -> u32 {
        if mask == 0 {
            return 0;
        }
        let shift = mask.trailing_zeros();
        let max = mask >> shift;
        ((u32::from(c) * max + 127) / 255) << shift
    };
    for y in 0..s.height as usize {
        let src_row = (y * scale + scale / 2) * row;
        for x in 0..s.width as usize {
            let i = src_row + (x * scale + scale / 2) * 4;
            let Some(px) = data.get(i..i + 4) else {
                continue;
            };
            let v = put(px[0], f.r) | put(px[1], f.g) | put(px[2], f.b) | put(255, f.a);
            let o = y * pitch + x * bytes;
            if let Some(dst) = s.pixels.get_mut(o..o + bytes) {
                dst.copy_from_slice(&v.to_le_bytes()[..bytes.min(4)]);
            }
        }
    }
    s.generation = s.generation.wrapping_add(1);
}

/// Shows the GPU copy of the front buffer in the window.
pub fn present(s: &SurfaceState) {
    let start = std::time::Instant::now();
    let Some(target) = s.gpu.as_ref() else { return };
    let (tw, th) = target.pixel_size();
    let source = target.texture.clone();
    let shown = with_renderer(|ctx, r| {
        if r.display.as_ref().is_none_or(|d| d.3 != tw || d.4 != th) {
            let texture = ctx.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("pmre_display"),
                size: wgpu::Extent3d {
                    width: tw,
                    height: th,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: COLOR_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            // egui blends in gamma space: the game's pixels go in unchanged.
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            r.display = Some((new_id(), texture, view, tw, th));
        }
        let (id, display, view, _, _) = r.display.clone()?;
        r.flush_with(ctx, |encoder| {
            encoder.copy_texture_to_texture(
                source.as_image_copy(),
                display.as_image_copy(),
                wgpu::Extent3d {
                    width: tw,
                    height: th,
                    depth_or_array_layers: 1,
                },
            );
        });
        r.frame += 1;
        let frame = r.frame;
        r.bindings
            .retain(|_, (_, used)| frame.saturating_sub(*used) <= 2);
        r.textures.retain(|_, t| {
            frame.saturating_sub(t.last_used) <= if t.filter >= 10 { 60 } else { TEXTURE_LIFETIME }
        });
        Some(present::GpuFrame {
            render_scale: target.scale as usize,
            id,
            view,
            width: tw as usize,
            height: th as usize,
        })
    })
    .flatten();
    perf::add(&perf::PRESENT_NS, start);
    if let Some(frame) = shown {
        present::publish_gpu(frame);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scale_respects_gpu_dimensions_and_padded_readback() {
        let mut limits = wgpu::Limits {
            max_texture_dimension_2d: 8192,
            max_buffer_size: 256 << 20,
            ..Default::default()
        };
        assert_eq!(fitting_scale(12, 640, 480, &limits), 12);
        assert_eq!(fitting_scale(12, 1920, 1080, &limits), 4);
        limits.max_buffer_size = 640 * 4 * 480 * 4;
        assert_eq!(fitting_scale(12, 640, 480, &limits), 2);
        assert_eq!(fitting_scale(12, 641, 480, &limits), 1);
    }
}
