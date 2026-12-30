// Direct3D 6 fixed-function pipeline on wgpu.
//
// Vertices arrive transformed to the game's screen space (pixel centres at
// integer coordinates, z in 0..1, rhw = 1/w). Texture stages, alpha test,
// colour keys and fog follow the software rasterizer in raster.rs.

struct Stage {
    color_op: u32,
    color_arg1: u32,
    color_arg2: u32,
    alpha_op: u32,
    alpha_arg1: u32,
    alpha_arg2: u32,
    coord: u32,
    has_alpha: u32,
}

struct Draw {
    // Screen width and height at the game's resolution.
    screen: vec4<f32>,
    fog_color: vec4<f32>,
    // Texture factor; the colour in clear mode.
    tfactor: vec4<f32>,
    // Fog start, end, density; alpha reference (0..255).
    fog: vec4<f32>,
    flags: u32,
    alpha_func: u32,
    fog_mode: u32,
    _pad: u32,
    stage0: Stage,
    stage1: Stage,
}

const TEX0: u32 = 1u;
const TEX1: u32 = 2u;
const COLOR_KEY: u32 = 4u;
const TEX0_KEYED: u32 = 8u;
const TEX1_KEYED: u32 = 16u;
const ALPHA_TEST: u32 = 32u;
const FOG: u32 = 64u;
const SPECULAR: u32 = 128u;
const FLAT: u32 = 256u;
const CLEAR: u32 = 512u;
const OUTDOOR_SKY: u32 = 1024u;

const TOP_LEGACY_MODULATE_ALPHA: u32 = 256u;

@group(0) @binding(0) var<uniform> draw: Draw;
@group(1) @binding(0) var tex0: texture_2d<f32>;
@group(1) @binding(1) var samp0: sampler;
@group(1) @binding(2) var tex1: texture_2d<f32>;
@group(1) @binding(3) var samp1: sampler;

struct VertexIn {
    @location(0) pos: vec4<f32>,
    @location(1) color: vec4<f32>,
    @location(2) spec: vec4<f32>,
    @location(3) uv: vec4<f32>,
};

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
    @location(1) spec: vec4<f32>,
    @location(2) uv: vec4<f32>,
    @location(3) @interpolate(flat) flat_color: vec4<f32>,
    @location(4) @interpolate(flat) flat_spec: vec4<f32>,
    // Eye-space depth for table fog.
    @location(5) eye_w: f32,
};

@vertex
fn vs_main(v: VertexIn) -> VertexOut {
    var out: VertexOut;
    let rhw = v.pos.w;
    let w = select(1.0, 1.0 / rhw, rhw > 1e-9);
    let ndc = vec2<f32>(
        (v.pos.x + 0.5) / draw.screen.x * 2.0 - 1.0,
        1.0 - (v.pos.y + 0.5) / draw.screen.y * 2.0,
    );
    out.position = vec4<f32>(ndc * w, clamp(v.pos.z, 0.0, 1.0) * w, w);
    out.color = v.color;
    out.spec = v.spec;
    out.uv = v.uv;
    out.flat_color = v.color;
    out.flat_spec = v.spec;
    out.eye_w = select(v.pos.z, w, rhw > 1e-9 && rhw != 1.0);
    return out;
}

fn compare(func: u32, value: f32, reference: f32) -> bool {
    switch func {
        case 1u: { return false; }
        case 2u: { return value < reference; }
        case 3u: { return value == reference; }
        case 4u: { return value <= reference; }
        case 5u: { return value > reference; }
        case 6u: { return value != reference; }
        case 7u: { return value >= reference; }
        default: { return true; }
    }
}

fn arg(sel: u32, diffuse: vec4<f32>, current: vec4<f32>, tex: vec4<f32>, spec: vec4<f32>) -> vec4<f32> {
    var base = current;
    switch sel & 15u {
        case 0u: { base = diffuse; }
        case 1u: { base = current; }
        case 2u: { base = tex; }
        case 3u: { base = draw.tfactor; }
        case 4u: { base = spec; }
        default: {}
    }
    if (sel & 16u) != 0u {
        base = vec4<f32>(1.0) - base;
    }
    if (sel & 32u) != 0u {
        base = vec4<f32>(base.a);
    }
    return base;
}

fn combine(op: u32, a1: vec4<f32>, a2: vec4<f32>, diffuse: vec4<f32>, tex: vec4<f32>, current: vec4<f32>) -> vec4<f32> {
    switch op {
        case 2u: { return a1; }
        case 3u: { return a2; }
        case 4u: { return a1 * a2; }
        case 5u: { return min(a1 * a2 * 2.0, vec4<f32>(1.0)); }
        case 6u: { return min(a1 * a2 * 4.0, vec4<f32>(1.0)); }
        case 7u: { return min(a1 + a2, vec4<f32>(1.0)); }
        case 8u: { return clamp(a1 + a2 - 0.5, vec4<f32>(0.0), vec4<f32>(1.0)); }
        case 9u: { return clamp((a1 + a2 - 0.5) * 2.0, vec4<f32>(0.0), vec4<f32>(1.0)); }
        case 10u: { return max(a1 - a2, vec4<f32>(0.0)); }
        case 11u: { return min(a1 + a2 - a1 * a2, vec4<f32>(1.0)); }
        case 12u: { return mix(a2, a1, diffuse.a); }
        case 13u: { return mix(a2, a1, tex.a); }
        case 14u: { return mix(a2, a1, draw.tfactor.a); }
        case 15u: { return min(a1 + a2 * (1.0 - tex.a), vec4<f32>(1.0)); }
        case 16u: { return mix(a2, a1, current.a); }
        default: { return a1; }
    }
}

struct Texel {
    color: vec4<f32>,
    keyed: bool,
};

// Colour-keyed texels are stored with alpha 0 and black; filtering blends
// them in, so the result is renormalised and dropped below half coverage.
fn fetch(color: vec4<f32>, keyed_texture: bool) -> Texel {
    var t: Texel;
    if keyed_texture {
        t.keyed = color.a < 0.5;
        t.color = vec4<f32>(color.rgb / max(color.a, 1e-4), 1.0);
    } else {
        t.keyed = false;
        t.color = color;
    }
    return t;
}

fn run_stage(
    stage: Stage,
    tex: vec4<f32>,
    diffuse: vec4<f32>,
    current: vec4<f32>,
    spec: vec4<f32>,
) -> vec4<f32> {
    let a1 = arg(stage.color_arg1, diffuse, current, tex, spec);
    let a2 = arg(stage.color_arg2, diffuse, current, tex, spec);
    let rgb = combine(stage.color_op, a1, a2, diffuse, tex, current);
    var alpha = current.a;
    if stage.alpha_op == TOP_LEGACY_MODULATE_ALPHA {
        alpha = select(diffuse.a, tex.a, stage.has_alpha != 0u);
    } else if stage.alpha_op > 1u {
        let b1 = arg(stage.alpha_arg1, diffuse, current, tex, spec);
        let b2 = arg(stage.alpha_arg2, diffuse, current, tex, spec);
        alpha = combine(stage.alpha_op, b1, b2, diffuse, tex, current).a;
    }
    return vec4<f32>(rgb.rgb, alpha);
}

fn coords(stage: Stage, uv: vec4<f32>) -> vec2<f32> {
    return select(uv.xy, uv.zw, (stage.coord & 0xFFFFu) >= 1u);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    if (draw.flags & CLEAR) != 0u {
        if (draw.flags & OUTDOOR_SKY) != 0u {
            // Reconstruct the world ray so the horizon and light stay
            // stationary as the camera turns. Fog is unused on clears.
            let v = draw.fog;
            let x = (in.uv.x - 0.5) * draw.screen.x / draw.screen.y * draw.fog_color.x;
            let y = (0.5 - in.uv.y) * draw.fog_color.x;
            let forward = v.y - y * v.x;
            let ray = normalize(vec3<f32>(x*v.w - forward*v.z, x*v.z + forward*v.w, v.x + y*v.y));
            let elevation = smoothstep(-0.04, 0.39, ray.z);
            let fog = draw.tfactor.rgb;
            let blue = fog.b > fog.r;
            let light = select(vec3<f32>(1.0, 0.86, 0.69), vec3<f32>(0.83, 0.92, 1.0), blue);
            let haze = mix(fog, light, 0.65 * smoothstep(-0.13, 0.09, ray.z));
            let zenith = select(vec3<f32>(0.44, 0.67, 0.83), vec3<f32>(0.17, 0.49, 0.9), blue);
            let sky = mix(haze, zenith, elevation);
            let glow = pow(max(dot(ray, normalize(vec3<f32>(0.74, 0.58, 0.32))), 0.0), 16.0);
            return vec4<f32>(mix(sky, vec3<f32>(1.0,0.93,0.79), 0.65*glow), 1.0);
        }
        return draw.tfactor;
    }
    let flat = (draw.flags & FLAT) != 0u;
    let diffuse = select(in.color, in.flat_color, flat);
    var spec = select(in.spec, in.flat_spec, flat);
    // Fog (specular alpha) is interpolated even with flat shading.
    spec.a = in.spec.a;

    // Sample both stages up front: sampling must stay in uniform control flow.
    let raw0 = textureSample(tex0, samp0, coords(draw.stage0, in.uv));
    let raw1 = textureSample(tex1, samp1, coords(draw.stage1, in.uv));
    var t0 = fetch(raw0, (draw.flags & TEX0_KEYED) != 0u);
    var t1 = fetch(raw1, (draw.flags & TEX1_KEYED) != 0u);
    if (draw.flags & TEX0) == 0u {
        t0.color = vec4<f32>(1.0);
        t0.keyed = false;
    }
    if (draw.flags & TEX1) == 0u {
        t1.color = vec4<f32>(1.0);
        t1.keyed = false;
    }
    let color_key = (draw.flags & COLOR_KEY) != 0u;

    var current = diffuse;
    if draw.stage0.color_op > 1u {
        if t0.keyed && color_key {
            discard;
        }
        current = run_stage(draw.stage0, t0.color, diffuse, current, spec);
        if draw.stage1.color_op > 1u {
            if t1.keyed && color_key {
                discard;
            }
            current = run_stage(draw.stage1, t1.color, diffuse, current, spec);
        }
    }
    if (draw.flags & SPECULAR) != 0u {
        current = vec4<f32>(min(current.rgb + spec.rgb, vec3<f32>(1.0)), current.a);
    }
    if (draw.flags & ALPHA_TEST) != 0u {
        if !compare(draw.alpha_func, round(current.a * 255.0), draw.fog.w) {
            discard;
        }
    }
    if (draw.flags & FOG) != 0u {
        var f = spec.a;
        let depth = in.eye_w;
        switch draw.fog_mode {
            case 0u: { f = spec.a; }
            case 1u: { f = exp(-draw.fog.z * depth); }
            case 2u: { f = exp(-pow(draw.fog.z * depth, 2.0)); }
            default: {
                if draw.fog.y != draw.fog.x {
                    f = (draw.fog.y - depth) / (draw.fog.y - draw.fog.x);
                } else {
                    f = 1.0;
                }
            }
        }
        f = clamp(f, 0.0, 1.0);
        current = vec4<f32>(mix(draw.fog_color.rgb, current.rgb, f), current.a);
    }
    return current;
}
