//! Renders a [`DisplayList`] with the GPU.
//!
//! Every operation becomes one instanced quad covering exactly the pixels the
//! software rasteriser would visit, and the fragment shader evaluates the same
//! coverage the CPU code computes for that primitive (pixel-overlap for
//! rectangles, the signed-distance field for rounded boxes, circles and
//! lines, glyph coverage from an atlas, nearest or bilinear image samples).
//! Colours are blended premultiplied in gamma space, which is the arithmetic
//! `Canvas::blend` performs, so both paths produce the same picture.
//!
//! Layers (opacity groups, transforms) are rendered into their own
//! transparent textures first and then composited, like `Canvas::composite`.

use std::collections::HashMap;
use std::sync::Arc;

use veyra_common::{Color, Rect};
use veyra_paint::canvas::sample_stops;
use veyra_paint::{sample_gradient_stops, DisplayList, DrawOp, Glyph, Image, LayerSource};

/// Format of every target this renderer draws into.
pub const TARGET_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

const ATLAS_SIZE: u32 = 2048;
const RAMP_WIDTH: u32 = 256;
const RAMP_ROWS: u32 = 256;

const KIND_RECT: u32 = 1;
const KIND_RRECT: u32 = 2;
const KIND_STROKE: u32 = 3;
const KIND_CIRCLE: u32 = 4;
const KIND_LINE: u32 = 5;
const KIND_GRADIENT: u32 = 6;
const KIND_IMAGE: u32 = 7;
const KIND_GLYPH: u32 = 8;
const KIND_LAYER: u32 = 9;
const KIND_TLAYER: u32 = 10;
const KIND_CSS_GRADIENT: u32 = 11;

const SHADER: &str = r#"
struct Inst {
    @location(0) bounds: vec4<f32>,
    @location(1) geom: vec4<f32>,
    @location(2) clip: vec4<f32>,
    @location(3) color: vec4<f32>,
    @location(4) p0: vec4<f32>,
    @location(5) p1: vec4<f32>,
    @location(6) misc: vec4<f32>,
    @location(7) kind: vec4<u32>,
};

struct VOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) @interpolate(flat) geom: vec4<f32>,
    @location(1) @interpolate(flat) clip: vec4<f32>,
    @location(2) @interpolate(flat) color: vec4<f32>,
    @location(3) @interpolate(flat) p0: vec4<f32>,
    @location(4) @interpolate(flat) p1: vec4<f32>,
    @location(5) @interpolate(flat) kind: vec4<u32>,
};

@group(0) @binding(0) var atlas: texture_2d<f32>;
@group(0) @binding(1) var ramps: texture_2d<f32>;
@group(0) @binding(2) var image: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) vi: u32, inst: Inst) -> VOut {
    var corners = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0), vec2<f32>(1.0, 0.0), vec2<f32>(0.0, 1.0),
        vec2<f32>(0.0, 1.0), vec2<f32>(1.0, 0.0), vec2<f32>(1.0, 1.0));
    let c = corners[vi];
    let p = mix(inst.bounds.xy, inst.bounds.zw, c);
    let size = inst.misc.xy;
    var out: VOut;
    out.pos = vec4<f32>(p.x / size.x * 2.0 - 1.0, 1.0 - p.y / size.y * 2.0, 0.0, 1.0);
    out.geom = inst.geom;
    out.clip = inst.clip;
    out.color = inst.color;
    out.p0 = inst.p0;
    out.p1 = inst.p1;
    out.kind = inst.kind;
    return out;
}

fn overlap(a0: f32, a1: f32, b0: f32, b1: f32) -> f32 {
    return max(min(a1, b1) - max(a0, b0), 0.0);
}

// Same as the CPU `rounded_sdf`: r = (x, y, w, h).
fn rounded_sdf(p: vec2<f32>, r: vec4<f32>, radius: f32) -> f32 {
    let h = r.zw * 0.5;
    let c = r.xy + h;
    let q = abs(p - c) - (h - vec2<f32>(radius, radius));
    let outside = length(max(q, vec2<f32>(0.0, 0.0)));
    let inside = min(max(q.x, q.y), 0.0);
    return outside + inside - radius;
}

fn unorm8(c: vec4<f32>) -> vec4<f32> {
    return round(c * 255.0) / 255.0;
}

// Color::mix: per channel, rounded to 8 bits.
fn mix8(a: vec4<f32>, b: vec4<f32>, t: f32) -> vec4<f32> {
    return unorm8(mix(a, b, clamp(t, 0.0, 1.0)));
}

fn premul(c: vec4<f32>, a: f32) -> vec4<f32> {
    return vec4<f32>(c.rgb * a, a);
}

@fragment
fn fs(v: VOut) -> @location(0) vec4<f32> {
    let px = floor(v.pos.xy);
    let c = px + vec2<f32>(0.5, 0.5);
    let kind = v.kind.x;
    var cov = 0.0;
    var color = v.color;
    if (kind == 1u) {
        // fill_rect: horizontal coverage only; every row the rect touches is full.
        cov = overlap(v.geom.x, v.geom.x + v.geom.z, px.x, px.x + 1.0);
    } else if (kind == 2u) {
        cov = clamp(0.5 - rounded_sdf(c, v.geom, v.p0.x), 0.0, 1.0);
    } else if (kind == 3u) {
        let d = rounded_sdf(c, v.geom, v.p0.x);
        let w = v.p0.y;
        if (d <= 0.0 && d > -w) {
            cov = min(clamp(0.5 - d, 0.0, 1.0), clamp(d + w + 0.5, 0.0, 1.0));
        }
    } else if (kind == 4u) {
        let d = length(c - v.geom.xy) - v.geom.z;
        cov = clamp(0.5 - d, 0.0, 1.0);
    } else if (kind == 5u) {
        let a = v.geom.xy;
        let b = v.geom.zw;
        let ab = b - a;
        let t = clamp(dot(c - a, ab) / dot(ab, ab), 0.0, 1.0);
        let d = length(c - (a + t * ab)) - v.p0.x * 0.5;
        cov = clamp(0.5 - d, 0.0, 1.0);
    } else if (kind == 6u) {
        let radius = v.p0.w;
        if (radius > 0.5) {
            cov = clamp(0.5 - rounded_sdf(c, v.geom, radius), 0.0, 1.0);
        } else {
            cov = overlap(v.geom.x, v.geom.x + v.geom.z, px.x, px.x + 1.0)
                * overlap(v.geom.y, v.geom.y + v.geom.w, px.y, px.y + 1.0);
        }
        let center = v.geom.xy + v.geom.zw * 0.5;
        let t = clamp(dot(c - center, v.p0.xy) / (v.p0.z * 2.0) + 0.5, 0.0, 1.0);
        let f = t * f32(RAMP_W - 1u);
        let i0 = u32(floor(f));
        let i1 = min(i0 + 1u, RAMP_W - 1u);
        let row = u32(v.p1.x);
        let c0 = textureLoad(ramps, vec2<u32>(i0, row), 0);
        let c1 = textureLoad(ramps, vec2<u32>(i1, row), 0);
        color = mix(c0, c1, f - floor(f));
    } else if (kind == 11u) {
        let radius = v.p0.w;
        if (radius > 0.5) {
            cov = clamp(0.5 - rounded_sdf(c, v.geom, radius), 0.0, 1.0);
        } else {
            cov = overlap(v.geom.x, v.geom.x + v.geom.z, px.x, px.x + 1.0)
                * overlap(v.geom.y, v.geom.y + v.geom.w, px.y, px.y + 1.0);
        }
        let subtype = v.kind.y;
        var t = 0.0;
        if (subtype == 1u) {
            let d = (c - v.clip.xy) / v.clip.zw;
            t = length(d);
        } else if (subtype == 2u) {
            t = fract((atan2(c.x - v.clip.x, -(c.y - v.clip.y)) - v.clip.z) / 6.283185307);
        } else {
            let center = v.geom.xy + v.geom.zw * 0.5;
            t = clamp(dot(c - center, v.clip.xy) / (v.clip.z * 2.0) + 0.5, 0.0, 1.0);
        }
        let first = v.p1.y;
        let period = v.p1.z;
        if (period > 0.0) {
            t = first + fract((t - first) / period) * period;
        } else {
            t = clamp(t, 0.0, 1.0);
        }
        let f = t * f32(RAMP_W - 1u);
        let i0 = u32(floor(f));
        let i1 = min(i0 + 1u, RAMP_W - 1u);
        let row = u32(v.p1.x);
        let c0 = textureLoad(ramps, vec2<u32>(i0, row), 0);
        let c1 = textureLoad(ramps, vec2<u32>(i1, row), 0);
        color = mix(c0, c1, f - floor(f));
    } else if (kind == 7u) {
        let dst = v.geom;
        let radius = v.p0.x;
        if (radius > 0.5) {
            cov = clamp(0.5 - rounded_sdf(c, dst, radius), 0.0, 1.0);
        } else {
            cov = 1.0;
        }
        let area = v.clip;
        if (c.x < area.x || c.x > area.x + area.z || c.y < area.y || c.y > area.y + area.w) {
            cov = 0.0;
        }
        let iw = v.p1.x;
        let ih = v.p1.y;
        let u = clamp((c.x - dst.x) / dst.z, 0.0, 1.0) * (iw - 1.0);
        let vv = clamp((c.y - dst.y) / dst.w, 0.0, 1.0) * (ih - 1.0);
        if (v.p0.z > 0.5) {
            let x0 = floor(u);
            let y0 = floor(vv);
            let x1 = min(x0 + 1.0, iw - 1.0);
            let y1 = min(y0 + 1.0, ih - 1.0);
            let c00 = textureLoad(image, vec2<i32>(i32(x0), i32(y0)), 0);
            let c10 = textureLoad(image, vec2<i32>(i32(x1), i32(y0)), 0);
            let c01 = textureLoad(image, vec2<i32>(i32(x0), i32(y1)), 0);
            let c11 = textureLoad(image, vec2<i32>(i32(x1), i32(y1)), 0);
            let top = mix8(c00, c10, u - x0);
            let bottom = mix8(c01, c11, u - x0);
            color = mix8(top, bottom, vv - y0);
        } else {
            color = textureLoad(image, vec2<i32>(i32(round(u)), i32(round(vv))), 0);
        }
        cov = cov * v.p0.y;
    } else if (kind == 8u) {
        let local = px - v.p0.xy;
        let texel = textureLoad(atlas, vec2<i32>(i32(v.p0.z + local.x), i32(v.p0.w + local.y)), 0);
        cov = texel.r * v.p1.x;
    } else if (kind == 9u || kind == 10u) {
        var uv = vec2<f32>(0.0, 0.0);
        if (kind == 9u) {
            let dst = v.geom;
            uv = floor((c - dst.xy) / dst.zw * v.p1.xy);
        } else {
            let area = v.clip;
            if (c.x < area.x || c.x > area.x + area.z || c.y < area.y || c.y > area.y + area.w) {
                discard;
            }
            uv = vec2<f32>(dot(v.geom.xy, c) + v.geom.z, dot(v.p0.xy, c) + v.p0.z);
        }
        if (uv.x < 0.0 || uv.y < 0.0 || uv.x >= v.p1.x || uv.y >= v.p1.y) {
            discard;
        }
        var texel = textureLoad(image, vec2<i32>(floor(uv)), 0);
        if (v.kind.y == 1u) {
            texel = premul(texel, texel.a);
        }
        let out = texel * v.p1.z;
        if (out.a <= 0.0) {
            discard;
        }
        return out;
    }
    let a = color.a * cov;
    if (a <= 0.0) {
        discard;
    }
    return premul(color, a);
}
"#;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Instance {
    bounds: [f32; 4],
    geom: [f32; 4],
    clip: [f32; 4],
    color: [f32; 4],
    p0: [f32; 4],
    p1: [f32; 4],
    misc: [f32; 4],
    kind: [u32; 4],
}

const INSTANCE_SIZE: u64 = std::mem::size_of::<Instance>() as u64;

fn rgba(c: Color) -> [f32; 4] {
    [c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0, c.a as f32 / 255.0]
}

fn rect4(r: Rect) -> [f32; 4] {
    [r.x, r.y, r.w, r.h]
}

/// Pixels `[floor(x), ceil(right))` x `[floor(y), ceil(bottom))` of `r`,
/// limited to the target, as x0, y0, x1, y1. None when empty.
fn pixel_bounds(r: Rect, w: f32, h: f32) -> Option<[f32; 4]> {
    if r.is_empty() {
        return None;
    }
    let x0 = r.x.floor().max(0.0);
    let y0 = r.y.floor().max(0.0);
    let x1 = r.right().ceil().min(w);
    let y1 = r.bottom().ceil().min(h);
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some([x0, y0, x1, y1])
}

struct CachedImage {
    _texture: wgpu::Texture,
    bind_group: Arc<wgpu::BindGroup>,
    last_used: u64,
    _keep: Arc<Image>,
}

struct GlyphSlot {
    x: u32,
    y: u32,
    _keep: Arc<Glyph>,
}

/// A run of instances drawn with one image binding.
struct Batch {
    start: u32,
    end: u32,
    bind_group: Arc<wgpu::BindGroup>,
}

pub struct Renderer {
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    atlas: wgpu::Texture,
    atlas_view: wgpu::TextureView,
    ramps: wgpu::Texture,
    ramps_view: wgpu::TextureView,
    default_group: Arc<wgpu::BindGroup>,
    glyphs: HashMap<usize, GlyphSlot>,
    shelf_x: u32,
    shelf_y: u32,
    shelf_h: u32,
    ramp_row: u32,
    images: HashMap<usize, CachedImage>,
    frame: u64,
    /// Layer targets from earlier frames, reused by size instead of being
    /// allocated (a full-window page layer is several MB) every frame.
    pool: Vec<wgpu::Texture>,
}

impl Renderer {
    pub fn new(device: &wgpu::Device) -> Renderer {
        let shader_src = SHADER.replace("RAMP_W", &format!("{RAMP_WIDTH}u"));
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("veyra paint"),
            source: wgpu::ShaderSource::Wgsl(shader_src.into()),
        });
        let tex_entry = |binding: u32| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("veyra paint"),
            entries: &[tex_entry(0), tex_entry(1), tex_entry(2)],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("veyra paint"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let mut attributes = Vec::new();
        for i in 0..7u32 {
            attributes.push(wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: (i * 16) as u64,
                shader_location: i,
            });
        }
        attributes.push(wgpu::VertexAttribute { format: wgpu::VertexFormat::Uint32x4, offset: 112, shader_location: 7 });
        let blend = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
            operation: wgpu::BlendOperation::Add,
        };
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("veyra paint"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: INSTANCE_SIZE,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attributes,
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: TARGET_FORMAT,
                    blend: Some(wgpu::BlendState { color: blend, alpha: blend }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let make = |label: &str, w: u32, h: u32, format: wgpu::TextureFormat| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
        };
        let atlas = make("veyra glyphs", ATLAS_SIZE, ATLAS_SIZE, wgpu::TextureFormat::R8Unorm);
        let ramps = make("veyra gradients", RAMP_WIDTH, RAMP_ROWS, wgpu::TextureFormat::Rgba8Unorm);
        let blank = make("veyra blank", 1, 1, wgpu::TextureFormat::Rgba8Unorm);
        let atlas_view = atlas.create_view(&Default::default());
        let ramps_view = ramps.create_view(&Default::default());
        let blank_view = blank.create_view(&Default::default());
        let default_group = Arc::new(device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("veyra paint"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&atlas_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&ramps_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(&blank_view) },
            ],
        }));
        Renderer {
            pipeline,
            layout,
            atlas,
            atlas_view,
            ramps,
            ramps_view,
            default_group,
            glyphs: HashMap::new(),
            shelf_x: 0,
            shelf_y: 0,
            shelf_h: 0,
            ramp_row: 0,
            images: HashMap::new(),
            frame: 0,
            pool: Vec::new(),
        }
    }

    /// Creates a texture `list` can be rendered into and sampled from.
    pub fn create_target(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
        device.create_texture(&wgpu::TextureDescriptor {
            label: Some("veyra target"),
            size: wgpu::Extent3d { width: width.max(1), height: height.max(1), depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TARGET_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    }

    /// Renders `list` into `target` (a `TARGET_FORMAT` texture of the list's
    /// size) and submits the work.
    pub fn render(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, list: &DisplayList, target: &wgpu::TextureView) {
        self.frame += 1;
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("veyra paint") });
        let mut keep: Vec<wgpu::Texture> = Vec::new();
        self.encode_list(device, queue, &mut encoder, &mut keep, list, target);
        queue.submit(Some(encoder.finish()));
        self.pool.extend(keep);
        if self.pool.len() > 8 {
            let excess = self.pool.len() - 8;
            self.pool.drain(..excess);
        }
        // Images not drawn for a while give their GPU memory back.
        let frame = self.frame;
        self.images.retain(|_, img| frame - img.last_used < 120);
    }

    /// Records the passes that draw `list` into `view`.
    fn encode_list(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        keep: &mut Vec<wgpu::Texture>,
        list: &DisplayList,
        view: &wgpu::TextureView,
    ) {
        let (tw, th) = (list.width as f32, list.height as f32);
        let misc = [tw, th, 0.0, 0.0];
        let mut t = Target { view, pending: Vec::new(), batches: Vec::new(), passes: 0, clear: wgpu::Color::TRANSPARENT };
        for (i, op) in list.ops.iter().enumerate() {
            let mut inst = Instance { misc, ..Default::default() };
            match op {
                DrawOp::Fill(c) => {
                    if i == 0 {
                        let a = c.a as f64 / 255.0;
                        t.clear = wgpu::Color { r: c.r as f64 / 255.0 * a, g: c.g as f64 / 255.0 * a, b: c.b as f64 / 255.0 * a, a };
                    } else if let Some(b) = pixel_bounds(Rect::new(0.0, 0.0, tw, th), tw, th) {
                        inst.bounds = b;
                        inst.geom = [0.0, 0.0, tw, th];
                        inst.color = rgba(*c);
                        inst.kind[0] = KIND_RECT;
                        t.push(inst, None, &self.default_group);
                    }
                }
                DrawOp::Rect { r, color } => {
                    let Some(b) = pixel_bounds(*r, tw, th) else { continue };
                    inst.bounds = b;
                    inst.geom = rect4(*r);
                    inst.color = rgba(*color);
                    inst.kind[0] = KIND_RECT;
                    t.push(inst, None, &self.default_group);
                }
                DrawOp::RoundRect { r, radius, color, clip } => {
                    let Some(b) = pixel_bounds(r.intersection(clip), tw, th) else { continue };
                    inst.bounds = b;
                    inst.geom = rect4(*r);
                    inst.color = rgba(*color);
                    inst.p0 = [*radius, 0.0, 0.0, 0.0];
                    inst.kind[0] = KIND_RRECT;
                    t.push(inst, None, &self.default_group);
                }
                DrawOp::StrokeRoundRect { r, radius, width, color, clip } => {
                    let Some(b) = pixel_bounds(r.intersection(clip), tw, th) else { continue };
                    inst.bounds = b;
                    inst.geom = rect4(*r);
                    inst.color = rgba(*color);
                    inst.p0 = [*radius, *width, 0.0, 0.0];
                    inst.kind[0] = KIND_STROKE;
                    t.push(inst, None, &self.default_group);
                }
                DrawOp::Circle { cx, cy, radius, color, clip } => {
                    let bbox = Rect::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0).intersection(clip);
                    let Some(b) = pixel_bounds(bbox, tw, th) else { continue };
                    inst.bounds = b;
                    inst.geom = [*cx, *cy, *radius, 0.0];
                    inst.color = rgba(*color);
                    inst.kind[0] = KIND_CIRCLE;
                    t.push(inst, None, &self.default_group);
                }
                DrawOp::Line { x0, y0, x1, y1, width, color, clip } => {
                    let pad = width / 2.0 + 1.0;
                    let bbox = Rect::new(x0.min(*x1) - pad, y0.min(*y1) - pad, (x1 - x0).abs() + pad * 2.0, (y1 - y0).abs() + pad * 2.0)
                        .intersection(clip);
                    let Some(b) = pixel_bounds(bbox, tw, th) else { continue };
                    inst.bounds = b;
                    inst.geom = [*x0, *y0, *x1, *y1];
                    inst.color = rgba(*color);
                    inst.p0 = [*width, 0.0, 0.0, 0.0];
                    inst.kind[0] = KIND_LINE;
                    t.push(inst, None, &self.default_group);
                }
                DrawOp::Gradient { r, angle_deg, stops, clip, radius } => {
                    let Some(b) = pixel_bounds(r.intersection(clip), tw, th) else { continue };
                    let rad = angle_deg.to_radians();
                    let dir = (rad.sin(), -rad.cos());
                    let half = (r.w * dir.0.abs() + r.h * dir.1.abs()) / 2.0;
                    if half <= 0.0 {
                        continue;
                    }
                    if self.ramp_row >= RAMP_ROWS {
                        self.flush(device, queue, encoder, &mut t);
                        self.ramp_row = 0;
                    }
                    let row = self.gradient_row(queue, stops);
                    inst.bounds = b;
                    inst.geom = rect4(*r);
                    inst.p0 = [dir.0, dir.1, half, *radius];
                    inst.p1 = [row as f32, 0.0, 0.0, 0.0];
                    inst.kind[0] = KIND_GRADIENT;
                    t.push(inst, None, &self.default_group);
                }
                DrawOp::CssGradient { r, kind, params, stops, space, hue, repeating, first, period, clip, radius } => {
                    let Some(b) = pixel_bounds(r.intersection(clip), tw, th) else { continue };
                    if self.ramp_row >= RAMP_ROWS {
                        self.flush(device, queue, encoder, &mut t);
                        self.ramp_row = 0;
                    }
                    let row = self.gradient_row_css(queue, stops, *space, *hue, *repeating);
                    inst.bounds = b;
                    inst.geom = rect4(*r);
                    inst.p0 = [0.5, 0.5, 0.5, *radius];
                    inst.clip = *params;
                    inst.p1 = [row as f32, *first, *period, 0.0];
                    inst.kind[0] = KIND_CSS_GRADIENT;
                    inst.kind[1] = *kind as u32;
                    t.push(inst, None, &self.default_group);
                }
                DrawOp::Image { image, dst, clip, radius, opacity, smooth } => {
                    let area = dst.intersection(clip);
                    if area.is_empty() {
                        continue;
                    }
                    // Pixels whose centres lie inside `area`.
                    let x0 = (area.x - 0.5).ceil().max(0.0);
                    let y0 = (area.y - 0.5).ceil().max(0.0);
                    let x1 = ((area.right() - 0.5).floor() + 1.0).min(tw);
                    let y1 = ((area.bottom() - 0.5).floor() + 1.0).min(th);
                    if x1 <= x0 || y1 <= y0 {
                        continue;
                    }
                    let group = self.image_group(device, queue, image);
                    inst.bounds = [x0, y0, x1, y1];
                    inst.geom = rect4(*dst);
                    inst.clip = rect4(area);
                    inst.p0 = [*radius, *opacity, if *smooth { 1.0 } else { 0.0 }, 0.0];
                    inst.p1 = [image.width as f32, image.height as f32, 0.0, 0.0];
                    inst.kind[0] = KIND_IMAGE;
                    t.push(inst, Some(group), &self.default_group);
                }
                DrawOp::Glyph { glyph, x, y, color, clip, opacity } => {
                    let gx0 = (*x).max(clip.x as i32).max(0);
                    let gy0 = (*y).max(clip.y as i32).max(0);
                    let gx1 = x.saturating_add(glyph.width as i32).min(clip.right() as i32).min(tw as i32);
                    let gy1 = y.saturating_add(glyph.height as i32).min(clip.bottom() as i32).min(th as i32);
                    if gx1 <= gx0 || gy1 <= gy0 {
                        continue;
                    }
                    let Some((ax, ay)) = self.glyph_slot(device, queue, encoder, &mut t, glyph) else { continue };
                    inst.bounds = [gx0 as f32, gy0 as f32, gx1 as f32, gy1 as f32];
                    inst.color = rgba(*color);
                    inst.p0 = [*x as f32, *y as f32, ax as f32, ay as f32];
                    inst.p1 = [*opacity, 0.0, 0.0, 0.0];
                    inst.kind[0] = KIND_GLYPH;
                    t.push(inst, None, &self.default_group);
                }
                DrawOp::Layer { source, width, height, dst, opacity, clip } => {
                    let Some(b) = pixel_bounds(dst.intersection(clip), tw, th) else { continue };
                    let Some((group, straight)) = self.layer_group(device, queue, encoder, keep, &mut t, source) else { continue };
                    inst.bounds = b;
                    inst.geom = rect4(*dst);
                    inst.p1 = [*width as f32, *height as f32, *opacity, 0.0];
                    inst.kind = [KIND_LAYER, straight as u32, 0, 0];
                    t.push(inst, Some(group), &self.default_group);
                }
                DrawOp::TransformedLayer { source, width, height, map, area, opacity } => {
                    let Some(b) = pixel_bounds(*area, tw, th) else { continue };
                    let Some((group, straight)) = self.layer_group(device, queue, encoder, keep, &mut t, source) else { continue };
                    inst.bounds = b;
                    inst.geom = [map[0], map[1], map[2], 0.0];
                    inst.p0 = [map[3], map[4], map[5], 0.0];
                    inst.clip = rect4(*area);
                    inst.p1 = [*width as f32, *height as f32, *opacity, 0.0];
                    inst.kind = [KIND_TLAYER, straight as u32, 0, 0];
                    t.push(inst, Some(group), &self.default_group);
                }
            }
        }
        self.record_pass(device, encoder, &mut t);
    }

    /// Records a pass drawing `t`'s pending instances. The first pass on a
    /// target clears it; later ones draw over what is there.
    fn record_pass(&self, device: &wgpu::Device, encoder: &mut wgpu::CommandEncoder, t: &mut Target<'_>) {
        if t.pending.is_empty() && t.passes > 0 {
            return;
        }
        let buffer = if t.pending.is_empty() {
            None
        } else {
            let bytes = t.pending.len() as u64 * INSTANCE_SIZE;
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("veyra instances"),
                size: bytes,
                usage: wgpu::BufferUsages::VERTEX,
                mapped_at_creation: true,
            });
            // SAFETY: `Instance` is `repr(C)` plain old data.
            let raw = unsafe { std::slice::from_raw_parts(t.pending.as_ptr() as *const u8, bytes as usize) };
            match buffer.slice(..).get_mapped_range_mut() {
                Ok(mut view) => view.copy_from_slice(raw),
                Err(_) => return,
            }
            buffer.unmap();
            Some(buffer)
        };
        let load = if t.passes == 0 { wgpu::LoadOp::Clear(t.clear) } else { wgpu::LoadOp::Load };
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("veyra paint"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: t.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if let Some(buffer) = &buffer {
                pass.set_pipeline(&self.pipeline);
                pass.set_vertex_buffer(0, buffer.slice(..));
                for batch in &t.batches {
                    if batch.end > batch.start {
                        pass.set_bind_group(0, Some(&*batch.bind_group), &[]);
                        pass.draw(0..6, batch.start..batch.end);
                    }
                }
            }
        }
        t.passes += 1;
        t.pending.clear();
        t.batches.clear();
    }

    /// Draws what `t` has pending and submits everything encoded so far, so
    /// the glyph atlas or gradient ramps can be rewritten without changing
    /// what those passes sample.
    fn flush(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, encoder: &mut wgpu::CommandEncoder, t: &mut Target<'_>) {
        self.record_pass(device, encoder, t);
        let done = std::mem::replace(encoder, device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("veyra paint") }));
        queue.submit(Some(done.finish()));
    }

    /// A bind group whose image slot holds `image`, uploading it once.
    fn image_group(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, image: &Arc<Image>) -> Arc<wgpu::BindGroup> {
        let key = Arc::as_ptr(image) as usize;
        let frame = self.frame;
        if let Some(cached) = self.images.get_mut(&key) {
            cached.last_used = frame;
            return cached.bind_group.clone();
        }
        let texture = upload_rgba(device, queue, image.width as u32, image.height as u32, &image.pixels);
        let group = Arc::new(self.group_with(device, &texture.create_view(&Default::default())));
        self.images.insert(key, CachedImage { _texture: texture, bind_group: group.clone(), last_used: frame, _keep: image.clone() });
        group
    }

    fn group_with(&self, device: &wgpu::Device, view: &wgpu::TextureView) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("veyra paint"),
            layout: &self.layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&self.atlas_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&self.ramps_view) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::TextureView(view) },
            ],
        })
    }

    /// A bind group sampling a layer's pixels, and whether they are straight
    /// (CPU pixels) rather than premultiplied (a rendered sub-list).
    fn layer_group(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        keep: &mut Vec<wgpu::Texture>,
        parent: &mut Target<'_>,
        source: &LayerSource,
    ) -> Option<(Arc<wgpu::BindGroup>, bool)> {
        match source {
            LayerSource::Pixels(image) => Some((self.image_group(device, queue, image), true)),
            LayerSource::List(list) => {
                if list.width == 0 || list.height == 0 || list.width > 8192 || list.height > 8192 {
                    return None;
                }
                // The parent's instances so far are drawn first: the child may
                // reset the glyph atlas, which they sample.
                self.record_pass(device, encoder, parent);
                let (w, h) = (list.width as u32, list.height as u32);
                let texture = match self.pool.iter().position(|t| t.width() == w && t.height() == h) {
                    Some(i) => self.pool.swap_remove(i),
                    None => Self::create_target(device, w, h),
                };
                let view = texture.create_view(&Default::default());
                self.encode_list(device, queue, encoder, keep, list, &view);
                let group = Arc::new(self.group_with(device, &view));
                keep.push(texture);
                Some((group, false))
            }
        }
    }

    /// Atlas position of `glyph`, uploading its coverage on first use. When
    /// the atlas is full, the work so far is submitted and the atlas starts
    /// over.
    fn glyph_slot(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        t: &mut Target<'_>,
        glyph: &Arc<Glyph>,
    ) -> Option<(u32, u32)> {
        let key = Arc::as_ptr(glyph) as usize;
        if let Some(slot) = self.glyphs.get(&key) {
            return Some((slot.x, slot.y));
        }
        let (gw, gh) = (glyph.width as u32, glyph.height as u32);
        if gw == 0 || gh == 0 || gw > ATLAS_SIZE || gh > ATLAS_SIZE {
            return None;
        }
        if self.shelf_x + gw > ATLAS_SIZE {
            self.shelf_x = 0;
            self.shelf_y += self.shelf_h + 1;
            self.shelf_h = 0;
        }
        if self.shelf_y + gh > ATLAS_SIZE {
            self.flush(device, queue, encoder, t);
            self.glyphs.clear();
            self.shelf_x = 0;
            self.shelf_y = 0;
            self.shelf_h = 0;
        }
        let (x, y) = (self.shelf_x, self.shelf_y);
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &self.atlas, mip_level: 0, origin: wgpu::Origin3d { x, y, z: 0 }, aspect: wgpu::TextureAspect::All },
            &glyph.bitmap[..(gw * gh) as usize],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(gw), rows_per_image: Some(gh) },
            wgpu::Extent3d { width: gw, height: gh, depth_or_array_layers: 1 },
        );
        self.shelf_x += gw + 1;
        self.shelf_h = self.shelf_h.max(gh);
        self.glyphs.insert(key, GlyphSlot { x, y, _keep: glyph.clone() });
        Some((x, y))
    }

    /// Row of the gradient ramp texture holding `stops`.
    fn gradient_row(&mut self, queue: &wgpu::Queue, stops: &[(f32, Color)]) -> u32 {
        let row = self.ramp_row;
        self.ramp_row += 1;
        let mut texels = Vec::with_capacity(RAMP_WIDTH as usize * 4);
        for i in 0..RAMP_WIDTH {
            let c = sample_stops(stops, i as f32 / (RAMP_WIDTH - 1) as f32);
            texels.extend_from_slice(&[c.r, c.g, c.b, c.a]);
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &self.ramps, mip_level: 0, origin: wgpu::Origin3d { x: 0, y: row, z: 0 }, aspect: wgpu::TextureAspect::All },
            &texels,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(RAMP_WIDTH * 4), rows_per_image: Some(1) },
            wgpu::Extent3d { width: RAMP_WIDTH, height: 1, depth_or_array_layers: 1 },
        );
        row
    }

    fn gradient_row_css(&mut self, queue: &wgpu::Queue, stops: &[veyra_paint::GradientPaintStop], space: veyra_common::ColorSpace, hue: veyra_common::HueInterpolation, repeating: bool) -> u32 {
        let row = self.ramp_row;
        self.ramp_row += 1;
        let mut texels = Vec::with_capacity(RAMP_WIDTH as usize * 4);
        for i in 0..RAMP_WIDTH {
            let c = sample_gradient_stops(stops, i as f32 / (RAMP_WIDTH - 1) as f32, space, hue, repeating);
            texels.extend_from_slice(&[c.r, c.g, c.b, c.a]);
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &self.ramps, mip_level: 0, origin: wgpu::Origin3d { x: 0, y: row, z: 0 }, aspect: wgpu::TextureAspect::All },
            &texels,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(RAMP_WIDTH * 4), rows_per_image: Some(1) },
            wgpu::Extent3d { width: RAMP_WIDTH, height: 1, depth_or_array_layers: 1 },
        );
        row
    }
}

/// One render target being drawn: instances waiting for a pass.
struct Target<'a> {
    view: &'a wgpu::TextureView,
    pending: Vec<Instance>,
    batches: Vec<Batch>,
    passes: u32,
    clear: wgpu::Color,
}

impl Target<'_> {
    /// Queues an instance. Ops without an image (`group` None) draw with
    /// whatever image the current batch binds.
    fn push(&mut self, inst: Instance, group: Option<Arc<wgpu::BindGroup>>, default_group: &Arc<wgpu::BindGroup>) {
        let index = self.pending.len() as u32;
        self.pending.push(inst);
        if let Some(last) = self.batches.last_mut() {
            match &group {
                None => {
                    last.end = index + 1;
                    return;
                }
                Some(g) if Arc::ptr_eq(&last.bind_group, g) => {
                    last.end = index + 1;
                    return;
                }
                Some(g) if Arc::ptr_eq(&last.bind_group, default_group) => {
                    // The default group never sampled an image: rebind it.
                    last.bind_group = g.clone();
                    last.end = index + 1;
                    return;
                }
                _ => {}
            }
        }
        self.batches.push(Batch { start: index, end: index + 1, bind_group: group.unwrap_or_else(|| default_group.clone()) });
    }
}

fn upload_rgba(device: &wgpu::Device, queue: &wgpu::Queue, w: u32, h: u32, pixels: &[u8]) -> wgpu::Texture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("veyra image"),
        size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    if w > 0 && h > 0 && pixels.len() >= (w * h * 4) as usize {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo { texture: &texture, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
            &pixels[..(w * h * 4) as usize],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
    }
    texture
}

/// Renders `list` offscreen and reads the pixels back as straight RGBA8, for
/// tests and comparisons against the software rasteriser.
pub fn render_to_rgba(device: &wgpu::Device, queue: &wgpu::Queue, renderer: &mut Renderer, list: &DisplayList) -> Vec<u8> {
    let (w, h) = (list.width as u32, list.height as u32);
    let target = Renderer::create_target(device, w, h);
    renderer.render(device, queue, list, &target.create_view(&Default::default()));
    let row = (w * 4).div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("veyra readback"),
        size: (row * h) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo { texture: &target, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
        wgpu::TexelCopyBufferInfo { buffer: &buffer, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) } },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
    );
    queue.submit(Some(encoder.finish()));
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    let Ok(data) = slice.get_mapped_range() else { return vec![0; (w * h * 4) as usize] };
    let mut out = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        let start = (y * row) as usize;
        for px in data[start..start + (w * 4) as usize].chunks_exact(4) {
            // Premultiplied to straight, as the software canvas stores it.
            let a = px[3] as f32 / 255.0;
            if px[3] == 0 {
                out.extend_from_slice(&[0, 0, 0, 0]);
            } else if px[3] == 255 {
                out.extend_from_slice(px);
            } else {
                let f = |c: u8| ((c as f32 / 255.0 / a) * 255.0).round().clamp(0.0, 255.0) as u8;
                out.extend_from_slice(&[f(px[0]), f(px[1]), f(px[2]), px[3]]);
            }
        }
    }
    out
}
