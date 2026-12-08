//! WebGL 1 on wgpu.
//!
//! The JavaScript-facing object lives in `veyra-engine`; this module is the
//! real state machine and renderer.  It owns GL objects, keeps the fixed
//! function state, translates shaders (see [`glsl`]) and draws into an RGBA8
//! texture that the engine composites as the canvas image.
//!
//! A context is only constructed when a wgpu adapter exists.  There is no
//! fake software fallback: if [`WebGLState::new`] fails the engine returns
//! `null` from `getContext("webgl")`.

pub mod glsl;
pub mod preprocess;
mod draw;

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use glsl::{GlslType, Translated};
use naga::ShaderStage;

pub const INVALID_ENUM: u32 = 0x0500;
pub const INVALID_VALUE: u32 = 0x0501;
pub const INVALID_OPERATION: u32 = 0x0502;
pub const OUT_OF_MEMORY: u32 = 0x0505;
pub const INVALID_FRAMEBUFFER_OPERATION: u32 = 0x0506;
pub const NO_ERROR: u32 = 0;

pub const DEPTH_BUFFER_BIT: u32 = 0x0000_0100;
pub const STENCIL_BUFFER_BIT: u32 = 0x0000_0400;
pub const COLOR_BUFFER_BIT: u32 = 0x0000_4000;

pub const POINTS: u32 = 0;
pub const LINES: u32 = 1;
pub const LINE_LOOP: u32 = 2;
pub const LINE_STRIP: u32 = 3;
pub const TRIANGLES: u32 = 4;
pub const TRIANGLE_STRIP: u32 = 5;
pub const TRIANGLE_FAN: u32 = 6;

pub const ZERO: u32 = 0;
pub const ONE: u32 = 1;
pub const SRC_COLOR: u32 = 0x0300;
pub const ONE_MINUS_SRC_COLOR: u32 = 0x0301;
pub const SRC_ALPHA: u32 = 0x0302;
pub const ONE_MINUS_SRC_ALPHA: u32 = 0x0303;
pub const DST_ALPHA: u32 = 0x0304;
pub const ONE_MINUS_DST_ALPHA: u32 = 0x0305;
pub const DST_COLOR: u32 = 0x0306;
pub const ONE_MINUS_DST_COLOR: u32 = 0x0307;
pub const SRC_ALPHA_SATURATE: u32 = 0x0308;
pub const FUNC_ADD: u32 = 0x8006;
pub const FUNC_SUBTRACT: u32 = 0x800A;
pub const FUNC_REVERSE_SUBTRACT: u32 = 0x800B;
pub const MIN: u32 = 0x8007;
pub const MAX: u32 = 0x8008;

pub const NEVER: u32 = 0x0200;
pub const LESS: u32 = 0x0201;
pub const EQUAL: u32 = 0x0202;
pub const LEQUAL: u32 = 0x0203;
pub const GREATER: u32 = 0x0204;
pub const NOTEQUAL: u32 = 0x0205;
pub const GEQUAL: u32 = 0x0206;
pub const ALWAYS: u32 = 0x0207;

pub const FRONT: u32 = 0x0404;
pub const BACK: u32 = 0x0405;
pub const FRONT_AND_BACK: u32 = 0x0408;
pub const CW: u32 = 0x0900;
pub const CCW: u32 = 0x0901;

pub const ARRAY_BUFFER: u32 = 0x8892;
pub const ELEMENT_ARRAY_BUFFER: u32 = 0x8893;
pub const STREAM_DRAW: u32 = 0x88E0;
pub const STATIC_DRAW: u32 = 0x88E4;
pub const DYNAMIC_DRAW: u32 = 0x88E8;

pub const BYTE: u32 = 0x1400;
pub const UNSIGNED_BYTE: u32 = 0x1401;
pub const SHORT: u32 = 0x1402;
pub const UNSIGNED_SHORT: u32 = 0x1403;
pub const INT: u32 = 0x1404;
pub const UNSIGNED_INT: u32 = 0x1405;
pub const FLOAT: u32 = 0x1406;

pub const TEXTURE0: u32 = 0x84C0;
pub const TEXTURE_2D: u32 = 0x0DE1;
pub const TEXTURE_3D: u32 = 0x806F;
pub const TEXTURE_2D_ARRAY: u32 = 0x8C1A;
pub const TEXTURE_CUBE_MAP: u32 = 0x8513;
pub const TEXTURE_CUBE_MAP_POSITIVE_X: u32 = 0x8515;
pub const TEXTURE_CUBE_MAP_NEGATIVE_X: u32 = 0x8516;
pub const TEXTURE_CUBE_MAP_POSITIVE_Y: u32 = 0x8517;
pub const TEXTURE_CUBE_MAP_NEGATIVE_Y: u32 = 0x8518;
pub const TEXTURE_CUBE_MAP_POSITIVE_Z: u32 = 0x8519;
pub const TEXTURE_CUBE_MAP_NEGATIVE_Z: u32 = 0x851A;
pub const RGBA: u32 = 0x1908;
pub const RGB: u32 = 0x1907;
pub const LUMINANCE: u32 = 0x1909;
pub const ALPHA: u32 = 0x1906;
pub const LUMINANCE_ALPHA: u32 = 0x190A;
pub const DEPTH_COMPONENT: u32 = 0x1902;
pub const DEPTH_COMPONENT16: u32 = 0x81A5;
pub const STENCIL_INDEX8: u32 = 0x8D48;
pub const FRAMEBUFFER: u32 = 0x8D40;
pub const RENDERBUFFER: u32 = 0x8D41;
pub const COLOR_ATTACHMENT0: u32 = 0x8CE0;
pub const DEPTH_ATTACHMENT: u32 = 0x8D00;
pub const STENCIL_ATTACHMENT: u32 = 0x8D20;
pub const FRAMEBUFFER_COMPLETE: u32 = 0x8CD5;
pub const FRAMEBUFFER_INCOMPLETE_ATTACHMENT: u32 = 0x8CD6;
pub const FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT: u32 = 0x8CD7;
pub const FRAMEBUFFER_INCOMPLETE_DIMENSIONS: u32 = 0x8CD9;
pub const FRAMEBUFFER_UNSUPPORTED: u32 = 0x8CDD;
pub const NONE: u32 = 0;

pub const TEXTURE_MAG_FILTER: u32 = 0x2800;
pub const TEXTURE_MIN_FILTER: u32 = 0x2801;
pub const TEXTURE_WRAP_S: u32 = 0x2802;
pub const TEXTURE_WRAP_T: u32 = 0x2803;
pub const NEAREST: u32 = 0x2600;
pub const LINEAR: u32 = 0x2601;
pub const NEAREST_MIPMAP_NEAREST: u32 = 0x2700;
pub const LINEAR_MIPMAP_NEAREST: u32 = 0x2701;
pub const NEAREST_MIPMAP_LINEAR: u32 = 0x2702;
pub const LINEAR_MIPMAP_LINEAR: u32 = 0x2703;
pub const REPEAT: u32 = 0x2901;
pub const CLAMP_TO_EDGE: u32 = 0x812F;
pub const MIRRORED_REPEAT: u32 = 0x8370;

pub const COMPILE_STATUS: u32 = 0x8B81;
pub const LINK_STATUS: u32 = 0x8B82;
pub const VALIDATE_STATUS: u32 = 0x8B83;
pub const DELETE_STATUS: u32 = 0x8B80;
pub const SHADER_TYPE: u32 = 0x8B4F;
pub const ACTIVE_UNIFORMS: u32 = 0x8B86;
pub const ACTIVE_ATTRIBUTES: u32 = 0x8B89;
pub const VERTEX_SHADER: u32 = 0x8B31;
pub const FRAGMENT_SHADER: u32 = 0x8B30;
pub const INFO_LOG_LENGTH: u32 = 0x8B84;
pub const CURRENT_PROGRAM: u32 = 0x8B8D;

pub const MAX_TEXTURE_SIZE: u32 = 0x0D33;
pub const MAX_VIEWPORT_DIMS: u32 = 0x0D3A;
pub const MAX_VERTEX_ATTRIBS: u32 = 0x8869;
pub const MAX_TEXTURE_IMAGE_UNITS: u32 = 0x8872;
pub const MAX_COMBINED_TEXTURE_IMAGE_UNITS: u32 = 0x8B4D;
pub const MAX_VARYING_VECTORS: u32 = 0x8DFC;
pub const MAX_FRAGMENT_UNIFORM_VECTORS: u32 = 0x8DFD;
pub const MAX_VERTEX_UNIFORM_VECTORS: u32 = 0x8DFB;
pub const MAX_CUBE_MAP_TEXTURE_SIZE: u32 = 0x851C;
pub const MAX_RENDERBUFFER_SIZE: u32 = 0x84E8;
pub const ALIASED_LINE_WIDTH_RANGE: u32 = 0x846E;
pub const ALIASED_POINT_SIZE_RANGE: u32 = 0x846D;

pub const VERSION: u32 = 0x1F02;
pub const VENDOR: u32 = 0x1F00;
pub const RENDERER: u32 = 0x1F01;
pub const SHADING_LANGUAGE_VERSION: u32 = 0x8B8C;
pub const DEPTH_BITS: u32 = 0x0D56;
pub const STENCIL_BITS: u32 = 0x0D57;
pub const RED_BITS: u32 = 0x0D52;
pub const GREEN_BITS: u32 = 0x0D53;
pub const BLUE_BITS: u32 = 0x0D54;
pub const ALPHA_BITS: u32 = 0x0D55;
pub const VIEWPORT: u32 = 0x0BA2;
pub const SCISSOR_BOX: u32 = 0x0C10;
pub const ARRAY_BUFFER_BINDING: u32 = 0x8894;
pub const ELEMENT_ARRAY_BUFFER_BINDING: u32 = 0x8895;
pub const FRAMEBUFFER_BINDING: u32 = 0x8CA6;
pub const RENDERBUFFER_BINDING: u32 = 0x8CA7;
pub const TEXTURE_BINDING_2D: u32 = 0x8069;
pub const TEXTURE_BINDING_CUBE_MAP: u32 = 0x8514;
pub const VERTEX_ARRAY_BINDING: u32 = 0x85B5;
pub const COLOR_CLEAR_VALUE: u32 = 0x0C22;
pub const DEPTH_CLEAR_VALUE: u32 = 0x0B73;
pub const STENCIL_CLEAR_VALUE: u32 = 0x0B91;

pub const BLEND: u32 = 0x0BE2;
pub const DEPTH_TEST: u32 = 0x0B71;
pub const CULL_FACE: u32 = 0x0B44;
pub const SCISSOR_TEST: u32 = 0x0C11;
pub const STENCIL_TEST: u32 = 0x0B90;
pub const DITHER: u32 = 0x0BD0;
pub const POLYGON_OFFSET_FILL: u32 = 0x8037;
pub const SAMPLE_ALPHA_TO_COVERAGE: u32 = 0x809E;
pub const SAMPLE_COVERAGE: u32 = 0x80A0;

pub const UNPACK_FLIP_Y_WEBGL: u32 = 0x9240;
pub const UNPACK_PREMULTIPLY_ALPHA_WEBGL: u32 = 0x9241;
pub const UNPACK_ALIGNMENT: u32 = 0x0CF5;
pub const PACK_ALIGNMENT: u32 = 0x0D05;

pub struct WebGLState {
    pub width: u32,
    pub height: u32,
    pub adapter_name: String,
    device: wgpu::Device,
    queue: wgpu::Queue,
    target: wgpu::Texture,
    depth: wgpu::Texture,
    default_texture: wgpu::Texture,
    default_cube_texture: wgpu::Texture,
    /// Bound to a `sampler2DShadow` that has no depth texture.
    default_depth_texture: wgpu::Texture,
    has_depth: bool,
    has_stencil: bool,
    alpha: bool,
    pub lost: bool,

    next_id: u32,
    error: u32,
    buffers: HashMap<u32, BufferObject>,
    textures: HashMap<u32, TextureObject>,
    renderbuffers: HashMap<u32, RenderbufferObject>,
    framebuffers: HashMap<u32, FramebufferObject>,
    shaders: HashMap<u32, ShaderObject>,
    programs: HashMap<u32, ProgramObject>,
    pipeline_cache: RefCell<HashMap<u64, wgpu::RenderPipeline>>,
    pipeline_creations: Cell<u64>,
    vertex_arrays: HashMap<u32, VertexArrayObject>,
    samplers: HashMap<u32, SamplerObject>,
    bound_samplers: HashMap<u32, u32>,

    vertex_array: u32,
    array_buffer: Option<u32>,
    element_buffer: Option<u32>,
    current_program: u32,
    current_framebuffer: u32,
    active_texture: u32,
    bound_renderbuffer: u32,
    texture_units: HashMap<u32, (Option<u32>, u32)>,
    attribs: [AttribState; 16],
    viewport: [i32; 4],
    scissor: [i32; 4],
    clear_color: [f32; 4],
    clear_depth: f32,
    clear_stencil: i32,
    blend: bool,
    blend_src: u32,
    blend_dst: u32,
    blend_src_alpha: u32,
    blend_dst_alpha: u32,
    blend_eq: u32,
    blend_color: [f32; 4],
    depth_test: bool,
    depth_mask: bool,
    depth_func: u32,
    cull_face: u32,
    front_face: u32,
    scissor_test: bool,
    color_mask: [bool; 4],
    unpack_flip_y: bool,
    /// A `webgl2` context (affects VERSION and the GLSL ES 3.00 surface).
    pub webgl2: bool,
    /// Instance count for the `drawElementsInstanced` in progress.
    instances_pending: u32,
    errors_raised: Cell<u64>,
    last_error: Cell<u32>,
    unpack_premultiply: bool,
    unpack_alignment: u32,
    pack_alignment: u32,
}

#[derive(Clone)]
struct VertexArrayObject {
    attribs: [AttribState; 16],
    element_buffer: Option<u32>,
}

impl Default for VertexArrayObject {
    fn default() -> Self {
        VertexArrayObject { attribs: [AttribState::default(); 16], element_buffer: None }
    }
}

struct BufferObject {
    buffer: wgpu::Buffer,
    used_bytes: u64,
    data: Vec<u8>,
}

/// A WebGL 2 sampler object.  It overrides the sampling parameters of the
/// texture bound to the same unit; the texture keeps its own values for units
/// with no sampler bound.
#[derive(Clone, Copy)]
struct SamplerObject {
    min_filter: u32,
    mag_filter: u32,
    wrap_s: u32,
    wrap_t: u32,
    compare_func: u32,
    compare_mode: bool,
}

impl Default for SamplerObject {
    fn default() -> Self {
        SamplerObject {
            min_filter: NEAREST_MIPMAP_LINEAR,
            mag_filter: LINEAR,
            wrap_s: REPEAT,
            wrap_t: REPEAT,
            compare_func: LEQUAL,
            compare_mode: false,
        }
    }
}

struct TextureObject {
    texture: wgpu::Texture,
    /// Rgba8Unorm, Rgba8UnormSrgb (SRGB8_ALPHA8) or Depth32Float.
    format: wgpu::TextureFormat,
    /// The GL internal format the page asked for, so a float colour target
    /// can be refused rather than silently becoming RGBA8.
    internal_format: u32,
    /// TEXTURE_COMPARE_FUNC when TEXTURE_COMPARE_MODE is
    /// COMPARE_REF_TO_TEXTURE (a `sampler2DShadow` depth texture).
    compare_func: Option<u32>,
    compare_mode: bool,
    target: u32,
    width: u32,
    height: u32,
    mip_levels: u32,
    mips_generated: bool,
    pixels: Vec<u8>,
    min_filter: u32,
    mag_filter: u32,
    wrap_s: u32,
    wrap_t: u32,
    /// Six face images for a cube map, indexed by GL positive-X..negative-Z.
    face_pixels: Vec<Vec<u8>>,
    uploaded_faces: [bool; 6],
}

struct RenderbufferObject {
    texture: wgpu::Texture,
    format: wgpu::TextureFormat,
    width: u32,
    height: u32,
}

#[derive(Clone, Copy)]
enum Attachment {
    Texture(u32),
    Renderbuffer(u32),
}

struct FramebufferObject {
    color: Option<Attachment>,
    depth: Option<Attachment>,
}

struct ShaderObject {
    kind: u32,
    source: String,
    translated: Option<Translated>,
    log: String,
    deleted: bool,
}

struct Binding {
    binding: u32,
    kind: BindingKind,
    /// Samplers: the active uniform and array element they belong to.
    uniform: usize,
    element: usize,
    /// Storage blocks: index into the variant's `blocks`.
    block: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BindingKind {
    Storage,
    Texture2D,
    TextureCube,
    TextureDepth,
    Sampler,
    SamplerCompare,
}

/// A uniform as `getActiveUniform` reports it.
struct ActiveUniform {
    name: String,
    ty: GlslType,
    size: usize,
    is_array: bool,
    /// Translator-internal uniforms (`_veyra_target_size`).
    hidden: bool,
}

/// One compiled pipeline flavour of a program: the normal one, or the
/// point-sprite one used for `POINTS` draws.
struct ProgramVariant {
    vertex_module: wgpu::ShaderModule,
    fragment_module: wgpu::ShaderModule,
    layout: wgpu::BindGroupLayout,
    bindings: Vec<Binding>,
    /// The bytes of each stage's uniform storage block.
    blocks: Vec<Vec<u8>>,
    /// Per active uniform: (block, byte offset of element 0, element stride).
    locs: HashMap<usize, Vec<(usize, u32, u32)>>,
    point_corner_location: Option<u32>,
    vertex_wgsl: String,
    fragment_wgsl: String,
}

struct ProgramObject {
    vs: u32,
    fs: u32,
    linked: bool,
    log: String,
    active: Vec<ActiveUniform>,
    by_name: HashMap<String, usize>,
    /// Texture unit of each sampler uniform element.
    units: HashMap<(usize, usize), i32>,
    attributes: HashMap<String, u32>,
    attribute_types: HashMap<String, GlslType>,
    attribute_order: Vec<String>,
    normal: Option<ProgramVariant>,
    points: Option<ProgramVariant>,
    link_generation: u64,
}

/// A uniform location encodes the active uniform and the array element.
const LOCATION_ELEMENT_BITS: u32 = 16;

#[derive(Clone, Copy)]
struct AttribState {
    enabled: bool,
    size: i32,
    ty: u32,
    normalized: bool,
    stride: i32,
    offset: i64,
    buffer: Option<u32>,
    values: [f32; 4],
    /// `vertexAttribDivisor`: 0 per vertex, N one value per N instances.
    divisor: u32,
}

impl Default for AttribState {
    fn default() -> Self {
        AttribState {
            enabled: false,
            size: 4,
            ty: FLOAT,
            normalized: false,
            stride: 0,
            offset: 0,
            buffer: None,
            values: [0.0, 0.0, 0.0, 1.0],
            divisor: 0,
        }
    }
}

struct TargetInfo {
    /// None for a depth-only framebuffer (a WebGL 2 shadow map).
    color: Option<wgpu::TextureView>,
    depth: Option<wgpu::TextureView>,
    width: u32,
    height: u32,
    /// The colour attachment's format, None without one.
    format: Option<wgpu::TextureFormat>,
}

impl WebGLState {
    pub fn new(width: u32, height: u32, alpha: bool, depth: bool, stencil: bool) -> Result<WebGLState, String> {
        let (device, queue, adapter_name) = crate::headless_device()?;
        let width = width.max(1);
        let height = height.max(1);
        let target = create_color_texture(&device, width, height, "veyra webgl canvas");
        let depth_texture = create_depth_texture(&device, width, height);
        let default_texture = create_color_texture(&device, 1, 1, "veyra webgl default texture");
        let default_cube_texture = create_cube_texture(&device, 1, 1, "veyra webgl default cube texture");
        let default_depth_texture = create_depth_texture(&device, 1, 1);
        queue.write_texture(
            texture_copy(&default_texture),
            &[0u8, 0, 0, 0],
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(4), rows_per_image: Some(1) },
            wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        );
        Ok(WebGLState {
            width,
            height,
            adapter_name,
            device,
            queue,
            target,
            depth: depth_texture,
            default_texture,
            default_cube_texture,
            default_depth_texture,
            has_depth: depth,
            has_stencil: stencil,
            alpha,
            lost: false,
            next_id: 1,
            error: NO_ERROR,
            buffers: HashMap::new(),
            textures: HashMap::new(),
            renderbuffers: HashMap::new(),
            framebuffers: HashMap::new(),
            shaders: HashMap::new(),
            programs: HashMap::new(),
            pipeline_cache: RefCell::new(HashMap::new()),
            pipeline_creations: Cell::new(0),
            vertex_arrays: HashMap::from([(0, VertexArrayObject::default())]),
            samplers: HashMap::new(),
            bound_samplers: HashMap::new(),
            vertex_array: 0,
            array_buffer: None,
            element_buffer: None,
            current_program: 0,
            current_framebuffer: 0,
            active_texture: 0,
            bound_renderbuffer: 0,
            texture_units: HashMap::new(),
            attribs: [AttribState::default(); 16],
            viewport: [0, 0, width as i32, height as i32],
            scissor: [0, 0, width as i32, height as i32],
            clear_color: [0.0, 0.0, 0.0, 0.0],
            clear_depth: 1.0,
            clear_stencil: 0,
            blend: false,
            blend_src: ONE,
            blend_dst: ZERO,
            blend_src_alpha: ONE,
            blend_dst_alpha: ZERO,
            blend_eq: FUNC_ADD,
            blend_color: [0.0, 0.0, 0.0, 0.0],
            depth_test: false,
            depth_mask: true,
            depth_func: LESS,
            cull_face: BACK,
            front_face: CCW,
            scissor_test: false,
            color_mask: [true; 4],
            unpack_flip_y: false,
            webgl2: false,
            instances_pending: 1,
            errors_raised: Cell::new(0),
            last_error: Cell::new(0),
            unpack_premultiply: false,
            unpack_alignment: 4,
            pack_alignment: 4,
        })
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        let width = width.max(1);
        let height = height.max(1);
        if width == self.width && height == self.height {
            return;
        }
        self.width = width;
        self.height = height;
        self.target = create_color_texture(&self.device, width, height, "veyra webgl canvas");
        self.depth = create_depth_texture(&self.device, width, height);
        self.viewport = [0, 0, width as i32, height as i32];
        self.scissor = [0, 0, width as i32, height as i32];
    }

    fn new_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        id
    }

    /// The error `getError` would return, without clearing it.
    pub fn pending_error(&self) -> u32 {
        self.error
    }

    /// Every error raised so far (for `VEYRA_GL_DEBUG` call tracing), and
    /// the most recent one.
    pub fn error_count(&self) -> (u64, u32) {
        (self.errors_raised.get(), self.last_error.get())
    }

    fn set_error(&mut self, error: u32) {
        self.errors_raised.set(self.errors_raised.get() + 1);
        self.last_error.set(error);
        if self.error == NO_ERROR {
            self.error = error;
        }
    }

    pub fn get_error(&mut self) -> u32 {
        let e = self.error;
        self.error = NO_ERROR;
        e
    }

    pub fn is_lost(&self) -> bool {
        self.lost
    }

    pub fn lose_context(&mut self) {
        self.lost = true;
    }

    pub fn restore_context(&mut self) {
        if self.lost {
            self.lost = false;
            self.error = NO_ERROR;
        }
    }

    pub fn create_buffer(&mut self) -> u32 {
        let id = self.new_id();
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("veyra webgl buffer"),
            size: 4,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.buffers.insert(id, BufferObject { buffer, used_bytes: 0, data: Vec::new() });
        id
    }

    pub fn delete_buffer(&mut self, id: u32) {
        self.buffers.remove(&id);
        if self.array_buffer == Some(id) {
            self.array_buffer = None;
        }
        if self.element_buffer == Some(id) {
            self.element_buffer = None;
        }
    }

    pub fn bind_buffer(&mut self, target: u32, id: u32) {
        if id != 0 && !self.buffers.contains_key(&id) {
            self.set_error(INVALID_OPERATION);
            return;
        }
        match target {
            ARRAY_BUFFER => self.array_buffer = if id == 0 { None } else { Some(id) },
            ELEMENT_ARRAY_BUFFER => self.element_buffer = if id == 0 { None } else { Some(id) },
            _ => self.set_error(INVALID_ENUM),
        }
    }

    pub fn buffer_data(&mut self, target: u32, data: &[u8], usage: u32) {
        if self.lost {
            return;
        }
        let id = match target {
            ARRAY_BUFFER => self.array_buffer,
            ELEMENT_ARRAY_BUFFER => self.element_buffer,
            _ => {
                self.set_error(INVALID_ENUM);
                return;
            }
        };
        let Some(id) = id else {
            self.set_error(INVALID_OPERATION);
            return;
        };
        let _ = usage;
        let size = (data.len().max(4) as u64).div_ceil(4) * 4;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("veyra webgl buffer data"),
            size,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        if !data.is_empty() {
            let mut padded = data.to_vec();
            padded.resize(size as usize, 0);
            self.queue.write_buffer(&buffer, 0, &padded);
        }
        self.buffers.insert(id, BufferObject { buffer, used_bytes: data.len() as u64, data: data.to_vec() });
    }

    pub fn buffer_sub_data(&mut self, target: u32, offset: i64, data: &[u8]) {
        if offset < 0 {
            self.set_error(INVALID_VALUE);
            return;
        }
        let id = match target {
            ARRAY_BUFFER => self.array_buffer,
            ELEMENT_ARRAY_BUFFER => self.element_buffer,
            _ => {
                self.set_error(INVALID_ENUM);
                return;
            }
        };
        let Some(id) = id else {
            self.set_error(INVALID_OPERATION);
            return;
        };
        let Some(obj) = self.buffers.get(&id) else { return };
        if offset as u64 + data.len() as u64 > obj.used_bytes {
            self.set_error(INVALID_VALUE);
            return;
        }
        let start = (offset as u64 / 4) * 4;
        let end = (offset as u64 + data.len() as u64).div_ceil(4) * 4;
        let mut aligned = vec![0u8; (end - start) as usize];
        let at = (offset as u64 - start) as usize;
        aligned[at..at + data.len()].copy_from_slice(data);
        self.queue.write_buffer(&obj.buffer, start, &aligned);
        if let Some(obj) = self.buffers.get_mut(&id) {
            obj.used_bytes = obj.used_bytes.max(offset as u64 + data.len() as u64);
            let at = offset as usize;
            if obj.data.len() < at + data.len() {
                obj.data.resize(at + data.len(), 0);
            }
            obj.data[at..at + data.len()].copy_from_slice(data);
        }
    }

    /// WebGL 2 3D/2D-array texture storage.  The renderer has no sampler3D
    /// path (shader translation refuses it), but allocating and uploading the
    /// storage is real; three.js creates 1x1 default 3D textures even when a
    /// scene never samples them.
    pub fn tex_image_3d(
        &mut self,
        target: u32,
        level: i32,
        internal_format: u32,
        width: i32,
        height: i32,
        depth: i32,
        format: u32,
        ty: u32,
        pixels: Option<&[u8]>,
    ) {
        if !self.webgl2 || !matches!(target, TEXTURE_3D | TEXTURE_2D_ARRAY) {
            self.set_error(INVALID_ENUM);
            return;
        }
        if level != 0 || width < 1 || height < 1 || depth < 1 {
            self.set_error(INVALID_VALUE);
            return;
        }
        if format != RGBA || ty != UNSIGNED_BYTE {
            self.set_error(INVALID_ENUM);
            return;
        }
        let Some(id) = self.texture_units.get(&self.active_texture).and_then(|v| v.0) else {
            self.set_error(INVALID_OPERATION);
            return;
        };
        let (w, h, d) = (width as u32, height as u32, depth as u32);
        let bytes_per_row = w * 4;
        let expected = (bytes_per_row * h * d) as usize;
        let mut data = pixels.map(|p| p.to_vec()).unwrap_or_else(|| vec![0; expected]);
        if data.len() < expected {
            data.resize(expected, 0);
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("veyra webgl 3d texture"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: d },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: Some(h),
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: d },
        );
        self.textures.insert(
            id,
            TextureObject {
                texture,
                format: wgpu::TextureFormat::Rgba8Unorm,
                internal_format,
                compare_func: Some(LEQUAL),
                compare_mode: false,
                target,
                width: w,
                height: h,
                mip_levels: 1,
                mips_generated: true,
                pixels: data,
                min_filter: NEAREST_MIPMAP_LINEAR,
                mag_filter: LINEAR,
                wrap_s: REPEAT,
                wrap_t: REPEAT,
                face_pixels: Vec::new(),
                uploaded_faces: [false; 6],
            },
        );
    }

    pub fn tex_storage_3d(&mut self, target: u32, levels: i32, internal_format: u32, width: i32, height: i32, depth: i32) {
        if levels != 1 {
            self.set_error(INVALID_OPERATION);
            return;
        }
        self.tex_image_3d(target, 0, internal_format, width, height, depth, RGBA, UNSIGNED_BYTE, None);
    }

    /// WebGL 2 `getBufferSubData`: the CPU-side copy is authoritative, so the
    /// range is read without a GPU round-trip.
    pub fn buffer_range(&self, target: u32, offset: i64, size: i64) -> Result<Vec<u8>, u32> {
        if offset < 0 || size < 0 {
            return Err(INVALID_VALUE);
        }
        let id = match target {
            ARRAY_BUFFER => self.array_buffer,
            ELEMENT_ARRAY_BUFFER => self.element_buffer,
            _ => return Err(INVALID_ENUM),
        };
        let Some(id) = id else { return Err(INVALID_OPERATION) };
        let Some(obj) = self.buffers.get(&id) else { return Err(INVALID_OPERATION) };
        let end = offset as u64 + size as u64;
        if end > obj.used_bytes || end > obj.data.len() as u64 {
            return Err(INVALID_VALUE);
        }
        Ok(obj.data[offset as usize..end as usize].to_vec())
    }

    /// WebGL 2 `copyBufferSubData`, including the rule that the two targets
    /// must not be the same buffer with overlapping ranges.
    pub fn copy_buffer_sub_data(
        &mut self,
        read_target: u32,
        write_target: u32,
        read_offset: i64,
        write_offset: i64,
        size: i64,
    ) {
        if read_offset < 0 || write_offset < 0 || size < 0 {
            self.set_error(INVALID_VALUE);
            return;
        }
        let read_id = match read_target {
            ARRAY_BUFFER => self.array_buffer,
            ELEMENT_ARRAY_BUFFER => self.element_buffer,
            _ => { self.set_error(INVALID_ENUM); return }
        };
        let write_id = match write_target {
            ARRAY_BUFFER => self.array_buffer,
            ELEMENT_ARRAY_BUFFER => self.element_buffer,
            _ => { self.set_error(INVALID_ENUM); return }
        };
        // WebGL 2.0 §6.2: a buffer is either an element-array buffer or an
        // other-data buffer, and copyBufferSubData may not cross that boundary.
        if (read_target == ELEMENT_ARRAY_BUFFER) != (write_target == ELEMENT_ARRAY_BUFFER) {
            self.set_error(INVALID_OPERATION);
            return;
        }
        let (Some(read_id), Some(write_id)) = (read_id, write_id) else {
            self.set_error(INVALID_OPERATION);
            return;
        };
        if read_id == write_id {
            let a = read_offset as u64;
            let b = write_offset as u64;
            let n = size as u64;
            if a < b + n && b < a + n {
                self.set_error(INVALID_VALUE);
                return;
            }
        }
        let bytes = match self.buffer_range(read_target, read_offset, size) {
            Ok(b) => b,
            Err(e) => { self.set_error(e); return }
        };
        self.buffer_sub_data(write_target, write_offset, &bytes);
    }

    pub fn create_sampler(&mut self) -> u32 {
        let id = self.new_id();
        self.samplers.insert(id, SamplerObject::default());
        id
    }

    pub fn delete_sampler(&mut self, id: u32) {
        self.samplers.remove(&id);
        self.bound_samplers.retain(|_, sampler| *sampler != id);
    }

    pub fn bind_sampler(&mut self, unit: u32, sampler: u32) {
        if unit >= 32 {
            self.set_error(INVALID_VALUE);
            return;
        }
        if sampler != 0 && !self.samplers.contains_key(&sampler) {
            self.set_error(INVALID_OPERATION);
            return;
        }
        if sampler == 0 {
            self.bound_samplers.remove(&unit);
        } else {
            self.bound_samplers.insert(unit, sampler);
        }
    }

    pub fn is_sampler(&self, id: u32) -> bool {
        id != 0 && self.samplers.contains_key(&id)
    }

    pub fn sampler_parameteri(&mut self, sampler: u32, pname: u32, value: i32) {
        let Some(obj) = self.samplers.get_mut(&sampler) else {
            self.set_error(INVALID_OPERATION);
            return;
        };
        let value = value as u32;
        match pname {
            TEXTURE_MIN_FILTER => {
                if !matches!(value, NEAREST | LINEAR | NEAREST_MIPMAP_NEAREST | LINEAR_MIPMAP_NEAREST | NEAREST_MIPMAP_LINEAR | LINEAR_MIPMAP_LINEAR) {
                    self.set_error(INVALID_ENUM);
                } else {
                    obj.min_filter = value;
                }
            }
            TEXTURE_MAG_FILTER => {
                if !matches!(value, NEAREST | LINEAR) {
                    self.set_error(INVALID_ENUM);
                } else {
                    obj.mag_filter = value;
                }
            }
            TEXTURE_WRAP_S => {
                if !matches!(value, REPEAT | CLAMP_TO_EDGE | MIRRORED_REPEAT) {
                    self.set_error(INVALID_ENUM);
                } else {
                    obj.wrap_s = value;
                }
            }
            TEXTURE_WRAP_T => {
                if !matches!(value, REPEAT | CLAMP_TO_EDGE | MIRRORED_REPEAT) {
                    self.set_error(INVALID_ENUM);
                } else {
                    obj.wrap_t = value;
                }
            }
            0x884C => obj.compare_mode = value == 0x884E,
            0x884D => obj.compare_func = value,
            _ => self.set_error(INVALID_ENUM),
        }
    }

    pub fn sampler_parameterf(&mut self, sampler: u32, pname: u32, value: f32) {
        self.sampler_parameteri(sampler, pname, value as i32);
    }

    pub fn create_texture(&mut self) -> u32 {
        let id = self.new_id();
        let texture = create_color_texture(&self.device, 1, 1, "veyra webgl texture");
        self.textures.insert(
            id,
            TextureObject {
                texture,
                format: wgpu::TextureFormat::Rgba8Unorm,
                internal_format: RGBA,
                compare_func: Some(LEQUAL),
                compare_mode: false,
                target: TEXTURE_2D,
                width: 1,
                height: 1,
                mip_levels: 1,
                mips_generated: false,
                pixels: vec![0, 0, 0, 0],
                min_filter: NEAREST_MIPMAP_LINEAR,
                mag_filter: LINEAR,
                wrap_s: REPEAT,
                wrap_t: REPEAT,
                face_pixels: Vec::new(),
                uploaded_faces: [false; 6],
            },
        );
        id
    }

    pub fn delete_texture(&mut self, id: u32) {
        self.textures.remove(&id);
        for (_, tex) in self.texture_units.iter_mut() {
            if tex.0 == Some(id) {
                tex.0 = None;
            }
        }
    }

    pub fn active_texture(&mut self, unit: u32) {
        if unit >= 32 {
            self.set_error(INVALID_VALUE);
            return;
        }
        self.active_texture = unit;
    }

    pub fn bind_texture(&mut self, target: u32, id: u32) {
        if self.webgl2 && matches!(target, TEXTURE_3D | TEXTURE_2D_ARRAY) {
            if id != 0 && !self.textures.contains_key(&id) {
                self.set_error(INVALID_OPERATION);
                return;
            }
            // A fresh texture object starts as TEXTURE_2D; three.js creates
            // one and binds it to TEXTURE_3D before texImage3D.  A texture
            // already specialised as cube/3D cannot switch to another target.
            if id != 0
                && self.textures.get(&id).map(|t| t.target != TEXTURE_2D && t.target != target) == Some(true)
            {
                self.set_error(INVALID_OPERATION);
                return;
            }
            self.texture_units
                .entry(self.active_texture)
                .or_insert((None, TEXTURE_2D));
            let entry = self.texture_units.get_mut(&self.active_texture).unwrap();
            entry.0 = if id == 0 { None } else { Some(id) };
            entry.1 = target;
            return;
        }
        if target != TEXTURE_2D && target != TEXTURE_CUBE_MAP {
            self.set_error(INVALID_ENUM);
            return;
        }
        if id != 0 && !self.textures.contains_key(&id) {
            self.set_error(INVALID_OPERATION);
            return;
        }
        // A fresh texture object starts as TEXTURE_2D; binding it to the cube
        // target is how three.js creates its default cube texture.
        if id != 0
            && self.textures.get(&id).map(|t| t.target != target && t.target != TEXTURE_2D) == Some(true)
        {
            self.set_error(INVALID_OPERATION);
            return;
        }
        self.texture_units
            .entry(self.active_texture)
            .or_insert((None, TEXTURE_2D));
        let entry = self.texture_units.get_mut(&self.active_texture).unwrap();
        entry.0 = if id == 0 { None } else { Some(id) };
        entry.1 = target;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn tex_image_2d(
        &mut self,
        target: u32,
        level: i32,
        internal_format: u32,
        width: i32,
        height: i32,
        format: u32,
        ty: u32,
        pixels: Option<&[u8]>,
    ) {
        if level < 0 || level > 16 || width < 0 || height < 0 {
            self.set_error(INVALID_VALUE);
            return;
        }
        if !upload_type_ok(ty) {
            self.set_error(INVALID_ENUM);
            return;
        }
        let converted = pixels.map(|p| components_to_bytes(p, ty));
        let pixels = converted.as_deref();
        let id = self.texture_units.get(&self.active_texture).and_then(|v| v.0);
        let Some(id) = id else {
            self.set_error(INVALID_OPERATION);
            return;
        };
        if is_cube_face(target) {
            let face = (target - TEXTURE_CUBE_MAP_POSITIVE_X) as usize;
            let bound_cube = self.texture_units.get(&self.active_texture).map(|v| v.1) == Some(TEXTURE_CUBE_MAP);
            if !bound_cube {
                self.set_error(INVALID_OPERATION);
                return;
            }
            if level != 0 || width != height || width <= 0 {
                self.set_error(if width != height || width <= 0 { INVALID_VALUE } else { INVALID_OPERATION });
                return;
            }
            let size = width as u32;
            let rgba = pixels
                .map(|p| convert_pixels(p, size, size, format, self.unpack_flip_y, self.unpack_premultiply))
                .unwrap_or_else(|| vec![0; (size * size * 4) as usize]);
            let mip_levels = 1 + (size as f32).log2().floor().max(0.0) as u32;
            let existing = self.textures.get(&id);
            let needs_new = existing
                .map(|t| t.target != TEXTURE_CUBE_MAP || t.width != size || t.height != size)
                .unwrap_or(true);
            if needs_new {
                let texture = create_cube_texture(&self.device, size, mip_levels, "veyra webgl cube texture");
                let (min_filter, mag_filter, wrap_s, wrap_t) = existing
                    .map(|t| (t.min_filter, t.mag_filter, t.wrap_s, t.wrap_t))
                    .unwrap_or((NEAREST_MIPMAP_LINEAR, LINEAR, REPEAT, REPEAT));
                self.textures.insert(
                    id,
                    TextureObject {
                        texture,
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        internal_format,
                        compare_func: Some(LEQUAL),
                        compare_mode: false,
                        target: TEXTURE_CUBE_MAP,
                        width: size,
                        height: size,
                        mip_levels,
                        mips_generated: false,
                        pixels: Vec::new(),
                        min_filter,
                        mag_filter,
                        wrap_s,
                        wrap_t,
                        face_pixels: vec![Vec::new(); 6],
                        uploaded_faces: [false; 6],
                    },
                );
            }
            let Some(obj) = self.textures.get_mut(&id) else { return };
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &obj.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: 0, y: 0, z: face as u32 },
                    aspect: wgpu::TextureAspect::All,
                },
                &rgba,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size * 4), rows_per_image: Some(size) },
                wgpu::Extent3d { width: size, height: size, depth_or_array_layers: 1 },
            );
            obj.face_pixels[face] = rgba;
            obj.uploaded_faces[face] = true;
            obj.mips_generated = false;
            return;
        }
        let w = width.max(1) as u32;
        let h = height.max(1) as u32;
        let rgba = pixels
            .map(|p| convert_pixels(p, w, h, format, self.unpack_flip_y, self.unpack_premultiply))
            .unwrap_or_else(|| vec![0; (w * h * 4) as usize]);
        let (min_filter, mag_filter, wrap_s, wrap_t) = self
            .textures
            .get(&id)
            .map(|t| (t.min_filter, t.mag_filter, t.wrap_s, t.wrap_t))
            .unwrap_or((NEAREST_MIPMAP_LINEAR, LINEAR, REPEAT, REPEAT));
        let mip_levels = 1 + (w.max(h) as f32).log2().floor().max(0.0) as u32;
        let texture = create_color_texture_with_mips(&self.device, w, h, mip_levels, "veyra webgl texture upload");
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &rgba,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.textures.insert(
            id,
            TextureObject {
                texture,
                format: wgpu::TextureFormat::Rgba8Unorm,
                internal_format,
                compare_func: Some(LEQUAL),
                compare_mode: false,
                target,
                width: w,
                height: h,
                mip_levels,
                mips_generated: false,
                pixels: rgba,
                min_filter,
                mag_filter,
                wrap_s,
                wrap_t,
                face_pixels: Vec::new(),
                uploaded_faces: [false; 6],
            },
        );
        let _ = format;
    }

    #[allow(clippy::too_many_arguments)]
    pub fn tex_sub_image_2d(
        &mut self,
        target: u32,
        level: i32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        format: u32,
        ty: u32,
        pixels: Option<&[u8]>,
    ) {
        if level != 0 || !upload_type_ok(ty) || x < 0 || y < 0 || width < 0 || height < 0 {
            self.set_error(if !upload_type_ok(ty) { INVALID_ENUM } else { INVALID_VALUE });
            return;
        }
        let converted = pixels.map(|p| components_to_bytes(p, ty));
        let pixels = converted.as_deref();
        let id = self.texture_units.get(&self.active_texture).and_then(|v| v.0);
        let Some(id) = id else {
            self.set_error(INVALID_OPERATION);
            return;
        };
        let cube_face = is_cube_face(target).then(|| (target - TEXTURE_CUBE_MAP_POSITIVE_X) as usize);
        if target != TEXTURE_2D && cube_face.is_none() {
            self.set_error(INVALID_ENUM);
            return;
        }
        let Some(obj) = self.textures.get_mut(&id) else { return };
        if obj.format == wgpu::TextureFormat::Depth32Float {
            // Depth textures are written by rendering, never uploaded.
            return;
        }
        if let Some(face) = cube_face {
            if obj.target != TEXTURE_CUBE_MAP {
                self.set_error(INVALID_OPERATION);
                return;
            }
            let (w, h) = (width as u32, height as u32);
            if x as u32 + w > obj.width || y as u32 + h > obj.height {
                self.set_error(INVALID_VALUE);
                return;
            }
            let Some(pixels) = pixels else { return };
            let rgba = convert_pixels(pixels, w, h, format, false, false);
            for row in 0..h {
                let dst = ((y as u32 + row) * obj.width + x as u32) as usize * 4;
                let src = row as usize * w as usize * 4;
                if dst + w as usize * 4 <= obj.face_pixels[face].len() && src + w as usize * 4 <= rgba.len() {
                    obj.face_pixels[face][dst..dst + w as usize * 4].copy_from_slice(&rgba[src..src + w as usize * 4]);
                }
            }
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &obj.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: x as u32, y: y as u32, z: face as u32 },
                    aspect: wgpu::TextureAspect::All,
                },
                &rgba,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
                wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            );
            obj.mips_generated = false;
            return;
        }
        let (w, h) = (width as u32, height as u32);
        if x as u32 + w > obj.width || y as u32 + h > obj.height {
            self.set_error(INVALID_VALUE);
            return;
        }
        let Some(pixels) = pixels else { return };
        let rgba = convert_pixels(pixels, w, h, format, false, false);
        for row in 0..h {
            let dst = ((y as u32 + row) * obj.width + x as u32) as usize * 4;
            let src = row as usize * w as usize * 4;
            if dst + w as usize * 4 <= obj.pixels.len() && src + w as usize * 4 <= rgba.len() {
                obj.pixels[dst..dst + w as usize * 4].copy_from_slice(&rgba[src..src + w as usize * 4]);
            }
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &obj.texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x: x as u32, y: y as u32, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            &rgba,
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: Some(h) },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        let _ = target;
    }
}

fn downsample_rgba(src: &[u8], w: u32, h: u32) -> (u32, u32, Vec<u8>) {
    let nw = (w / 2).max(1);
    let nh = (h / 2).max(1);
    let mut dst = vec![0u8; (nw * nh * 4) as usize];
    for y in 0..nh {
        for x in 0..nw {
            let mut c = [0u32; 4];
            let mut count = 0u32;
            for dy in 0..2 {
                for dx in 0..2 {
                    let sx = (x * 2 + dx).min(w - 1);
                    let sy = (y * 2 + dy).min(h - 1);
                    let at = ((sy * w + sx) * 4) as usize;
                    for k in 0..4 {
                        c[k] += src.get(at + k).copied().unwrap_or(0) as u32;
                    }
                    count += 1;
                }
            }
            let at = ((y * nw + x) * 4) as usize;
            for k in 0..4 {
                dst[at + k] = (c[k] / count.max(1)) as u8;
            }
        }
    }
    (nw, nh, dst)
}

/// GL sized formats that need a float or half-float colour attachment.  The
/// renderer has no float target path, so framebuffer attachment refuses them.
fn float_colour_format(format: u32) -> bool {
    matches!(
        format,
        0x822D | 0x822E // R16F, R32F
            | 0x822F | 0x8230 // RG16F, RG32F
            | 0x881A | 0x8814 // RGBA16F, RGBA32F
            | 0x881B | 0x8815 // RGB16F, RGB32F
            | 0x8C3A | 0x8C3D // R11F_G11F_B10F, RGB9_E5
    )
}

fn create_color_texture(device: &wgpu::Device, width: u32, height: u32, label: &str) -> wgpu::Texture {
    create_color_texture_with_mips(device, width, height, 1, label)
}

fn create_color_texture_with_mips(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    mip_level_count: u32,
    label: &str,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: width.max(1), height: height.max(1), depth_or_array_layers: 1 },
        mip_level_count: mip_level_count.max(1),
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn create_cube_texture(device: &wgpu::Device, size: u32, mip_level_count: u32, label: &str) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: size.max(1), height: size.max(1), depth_or_array_layers: 6 },
        mip_level_count: mip_level_count.max(1),
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn is_cube_face(target: u32) -> bool {
    (TEXTURE_CUBE_MAP_POSITIVE_X..=TEXTURE_CUBE_MAP_NEGATIVE_Z).contains(&target)
}

fn render_view(texture: &wgpu::Texture, label: &str) -> wgpu::TextureView {
    texture.create_view(&wgpu::TextureViewDescriptor {
        label: Some(label),
        format: None,
        dimension: Some(wgpu::TextureViewDimension::D2),
        usage: None,
        aspect: wgpu::TextureAspect::All,
        base_mip_level: 0,
        mip_level_count: Some(1),
        base_array_layer: 0,
        array_layer_count: Some(1),
        ..Default::default()
    })
}

fn create_depth_texture(device: &wgpu::Device, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("veyra webgl depth"),
        size: wgpu::Extent3d { width: width.max(1), height: height.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

fn texture_copy(texture: &wgpu::Texture) -> wgpu::TexelCopyTextureInfo<'_> {
    wgpu::TexelCopyTextureInfo {
        texture,
        mip_level: 0,
        origin: wgpu::Origin3d::ZERO,
        aspect: wgpu::TextureAspect::All,
    }
}

/// Upload types the texture functions accept: bytes, and the half-float
/// and float data WebGL 2 libraries upload (three.js's DFG lookup table is
/// RG half-float). Textures are stored as RGBA8, so float data is clamped to
/// [0, 1] and quantised.
fn upload_type_ok(ty: u32) -> bool {
    matches!(ty, UNSIGNED_BYTE | 0x140B | 0x8D61 | FLOAT)
}

/// Converts half-float or float component data to one byte per component.
fn components_to_bytes(src: &[u8], ty: u32) -> std::borrow::Cow<'_, [u8]> {
    let to_byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    match ty {
        0x140B | 0x8D61 => src.chunks_exact(2).map(|c| to_byte(f16_to_f32(u16::from_le_bytes([c[0], c[1]])))).collect::<Vec<_>>().into(),
        FLOAT => src.chunks_exact(4).map(|c| to_byte(f32::from_le_bytes([c[0], c[1], c[2], c[3]]))).collect::<Vec<_>>().into(),
        _ => src.into(),
    }
}

fn f16_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
    let exp = ((h >> 10) & 0x1F) as i32;
    let frac = (h & 0x3FF) as f32;
    match exp {
        0 => sign * frac * 2f32.powi(-24),
        31 => if frac == 0.0 { sign * f32::INFINITY } else { f32::NAN },
        _ => sign * (1.0 + frac / 1024.0) * 2f32.powi(exp - 15),
    }
}

fn convert_pixels(src: &[u8], w: u32, h: u32, format: u32, flip_y: bool, premultiply: bool) -> Vec<u8> {
    let n = (w * h) as usize;
    let mut out = vec![0u8; n * 4];
    let channels = match format {
        RGBA => 4,
        RGB => 3,
        LUMINANCE | ALPHA | 0x1903 => 1,
        LUMINANCE_ALPHA | 0x8227 => 2,
        _ => 4,
    };
    for i in 0..n {
        let s = i * channels;
        let (r, g, b, a) = match format {
            RGBA => (src.get(s).copied().unwrap_or(0), src.get(s + 1).copied().unwrap_or(0), src.get(s + 2).copied().unwrap_or(0), src.get(s + 3).copied().unwrap_or(255)),
            RGB => (src.get(s).copied().unwrap_or(0), src.get(s + 1).copied().unwrap_or(0), src.get(s + 2).copied().unwrap_or(0), 255),
            LUMINANCE => {
                let l = src.get(s).copied().unwrap_or(0);
                (l, l, l, 255)
            }
            ALPHA => (0, 0, 0, src.get(s).copied().unwrap_or(0)),
            LUMINANCE_ALPHA => {
                let l = src.get(s).copied().unwrap_or(0);
                (l, l, l, src.get(s + 1).copied().unwrap_or(255))
            }
            // RED and RG (WebGL 2) leave the missing channels at 0, alpha 1.
            0x1903 => (src.get(s).copied().unwrap_or(0), 0, 0, 255),
            0x8227 => (src.get(s).copied().unwrap_or(0), src.get(s + 1).copied().unwrap_or(0), 0, 255),
            _ => (src.get(s).copied().unwrap_or(0), src.get(s + 1).copied().unwrap_or(0), src.get(s + 2).copied().unwrap_or(0), 255),
        };
        let (mut r, mut g, mut b) = (r, g, b);
        if premultiply {
            r = ((r as f32) * (a as f32) / 255.0).round() as u8;
            g = ((g as f32) * (a as f32) / 255.0).round() as u8;
            b = ((b as f32) * (a as f32) / 255.0).round() as u8;
        }
        let dst = if flip_y { ((h - 1 - (i as u32 / w)) * w + (i as u32 % w)) as usize * 4 } else { i * 4 };
        out[dst..dst + 4].copy_from_slice(&[r, g, b, a]);
    }
    out
}

impl WebGLState {
    pub fn tex_parameteri(&mut self, target: u32, pname: u32, value: i32) {
        let id = self.texture_units.get(&self.active_texture).and_then(|v| v.0);
        let Some(id) = id else {
            self.set_error(INVALID_OPERATION);
            return;
        };
        let Some(obj) = self.textures.get_mut(&id) else { return };
        let value = value as u32;
        match pname {
            TEXTURE_MIN_FILTER => {
                if !matches!(value, NEAREST | LINEAR | NEAREST_MIPMAP_NEAREST | LINEAR_MIPMAP_NEAREST | NEAREST_MIPMAP_LINEAR | LINEAR_MIPMAP_LINEAR) {
                    self.set_error(INVALID_ENUM);
                } else {
                    obj.min_filter = value;
                }
            }
            TEXTURE_MAG_FILTER => {
                if !matches!(value, NEAREST | LINEAR) {
                    self.set_error(INVALID_ENUM);
                } else {
                    obj.mag_filter = value;
                }
            }
            TEXTURE_WRAP_S => obj.wrap_s = value,
            TEXTURE_WRAP_T => obj.wrap_t = value,
            // WebGL 2: TEXTURE_COMPARE_MODE / TEXTURE_COMPARE_FUNC.
            0x884C if self.webgl2 => obj.compare_mode = value == 0x884E,
            0x884D if self.webgl2 => obj.compare_func = Some(value),
            // TEXTURE_WRAP_R, TEXTURE_BASE_LEVEL, TEXTURE_MAX_LEVEL,
            // TEXTURE_MIN_LOD, TEXTURE_MAX_LOD: no 3D textures or partial
            // mip ranges here, so they are accepted and have no effect.
            0x8072 | 0x813C | 0x813D | 0x813A | 0x813B if self.webgl2 => {}
            _ => self.set_error(INVALID_ENUM),
        }
        let _ = target;
    }

    /// WebGL 2 `texStorage2D`: immutable storage of a sized format. Colour
    /// formats are stored as RGBA8 (sRGB-decoding for SRGB8_ALPHA8); every
    /// depth format is Depth32Float, the format the depth attachments use.
    pub fn tex_storage_2d(&mut self, target: u32, levels: i32, internal_format: u32, width: i32, height: i32) {
        if levels < 1 || width < 1 || height < 1 {
            self.set_error(INVALID_VALUE);
            return;
        }
        let Some(id) = self.texture_units.get(&self.active_texture).and_then(|v| v.0) else {
            self.set_error(INVALID_OPERATION);
            return;
        };
        if target != TEXTURE_2D {
            self.set_error(INVALID_ENUM);
            return;
        }
        let format = match internal_format {
            0x8C43 => wgpu::TextureFormat::Rgba8UnormSrgb,
            0x81A5 | 0x81A6 | 0x8CAC | 0x88F0 | 0x8CAD => wgpu::TextureFormat::Depth32Float,
            _ => wgpu::TextureFormat::Rgba8Unorm,
        };
        let (w, h) = (width as u32, height as u32);
        let depth = format == wgpu::TextureFormat::Depth32Float;
        let mip_levels = if depth { 1 } else { (levels as u32).min(1 + (w.max(h) as f32).log2().floor() as u32) };
        let mut usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::RENDER_ATTACHMENT;
        if !depth {
            usage |= wgpu::TextureUsages::COPY_DST;
        }
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("veyra webgl texStorage2D"),
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: mip_levels.max(1),
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let (min_filter, mag_filter, wrap_s, wrap_t, compare_func, compare_mode) = self
            .textures
            .get(&id)
            .map(|t| (t.min_filter, t.mag_filter, t.wrap_s, t.wrap_t, t.compare_func, t.compare_mode))
            .unwrap_or((NEAREST_MIPMAP_LINEAR, LINEAR, REPEAT, REPEAT, Some(LEQUAL), false));
        self.textures.insert(
            id,
            TextureObject {
                texture,
                format,
                internal_format,
                compare_func,
                compare_mode,
                target,
                width: w,
                height: h,
                mip_levels: mip_levels.max(1),
                mips_generated: mip_levels <= 1,
                pixels: if depth { Vec::new() } else { vec![0; (w * h * 4) as usize] },
                min_filter,
                mag_filter,
                wrap_s,
                wrap_t,
                face_pixels: Vec::new(),
                uploaded_faces: [false; 6],
            },
        );
    }

    pub fn generate_mipmap(&mut self, target: u32) {
        let id = self.texture_units.get(&self.active_texture).and_then(|v| v.0);
        let Some(id) = id else {
            self.set_error(INVALID_OPERATION);
            return;
        };
        let Some(obj) = self.textures.get(&id) else { return };
        if target == TEXTURE_CUBE_MAP {
            if obj.target != TEXTURE_CUBE_MAP || !obj.uploaded_faces.iter().all(|v| *v) {
                self.set_error(INVALID_OPERATION);
                return;
            }
            if !obj.width.is_power_of_two() || !obj.height.is_power_of_two() {
                self.set_error(INVALID_OPERATION);
                return;
            }
            let texture = obj.texture.clone();
            let faces = obj.face_pixels.clone();
            let size = obj.width;
            for (face, pixels) in faces.iter().enumerate() {
                let mut level = 0u32;
                let mut w = size;
                let mut h = size;
                let mut src = pixels.clone();
                while w > 1 || h > 1 {
                    let (nw, nh, dst) = downsample_rgba(&src, w, h);
                    level += 1;
                    self.queue.write_texture(
                        wgpu::TexelCopyTextureInfo {
                            texture: &texture,
                            mip_level: level,
                            origin: wgpu::Origin3d { x: 0, y: 0, z: face as u32 },
                            aspect: wgpu::TextureAspect::All,
                        },
                        &dst,
                        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(nw * 4), rows_per_image: Some(nh) },
                        wgpu::Extent3d { width: nw, height: nh, depth_or_array_layers: 1 },
                    );
                    src = dst;
                    w = nw;
                    h = nh;
                }
            }
            if let Some(obj) = self.textures.get_mut(&id) {
                obj.mips_generated = true;
            }
            return;
        }
        if target != TEXTURE_2D || obj.target != TEXTURE_2D {
            self.set_error(INVALID_ENUM);
            return;
        }
        if !obj.width.is_power_of_two() || !obj.height.is_power_of_two() {
            self.set_error(INVALID_OPERATION);
            return;
        }
        let mut level = 0u32;
        let mut w = obj.width;
        let mut h = obj.height;
        let mut src = obj.pixels.clone();
        while w > 1 || h > 1 {
            let nw = (w / 2).max(1);
            let nh = (h / 2).max(1);
            let mut dst = vec![0u8; (nw * nh * 4) as usize];
            for y in 0..nh {
                for x in 0..nw {
                    let mut c = [0u32; 4];
                    let mut count = 0u32;
                    for dy in 0..2 {
                        for dx in 0..2 {
                            let sx = (x * 2 + dx).min(w - 1);
                            let sy = (y * 2 + dy).min(h - 1);
                            let at = ((sy * w + sx) * 4) as usize;
                            for k in 0..4 {
                                c[k] += src.get(at + k).copied().unwrap_or(0) as u32;
                            }
                            count += 1;
                        }
                    }
                    let at = ((y * nw + x) * 4) as usize;
                    for k in 0..4 {
                        dst[at + k] = (c[k] / count.max(1)) as u8;
                    }
                }
            }
            level += 1;
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &obj.texture,
                    mip_level: level,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                &dst,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(nw * 4), rows_per_image: Some(nh) },
                wgpu::Extent3d { width: nw, height: nh, depth_or_array_layers: 1 },
            );
            src = dst;
            w = nw;
            h = nh;
        }
        if let Some(obj) = self.textures.get_mut(&id) {
            obj.mips_generated = true;
        }
    }

    pub fn create_renderbuffer(&mut self) -> u32 {
        let id = self.new_id();
        let texture = create_color_texture(&self.device, 1, 1, "veyra webgl renderbuffer");
        self.renderbuffers.insert(id, RenderbufferObject { texture, format: wgpu::TextureFormat::Rgba8Unorm, width: 1, height: 1 });
        id
    }

    pub fn bind_renderbuffer(&mut self, target: u32, id: u32) {
        if target != RENDERBUFFER {
            self.set_error(INVALID_ENUM);
        } else if id != 0 && !self.renderbuffers.contains_key(&id) {
            self.set_error(INVALID_OPERATION);
        } else {
            self.bound_renderbuffer = id;
        }
    }

    pub fn renderbuffer_storage(&mut self, target: u32, format: u32, width: i32, height: i32) {
        if target != RENDERBUFFER || width < 0 || height < 0 {
            self.set_error(if target != RENDERBUFFER { INVALID_ENUM } else { INVALID_VALUE });
            return;
        }
        let w = width.max(1) as u32;
        let h = height.max(1) as u32;
        let (texture, fmt) = match format {
            DEPTH_COMPONENT16 | DEPTH_COMPONENT => (create_depth_texture(&self.device, w, h), wgpu::TextureFormat::Depth32Float),
            STENCIL_INDEX8 => (create_depth_texture(&self.device, w, h), wgpu::TextureFormat::Depth32Float),
            RGBA | RGB | LUMINANCE | ALPHA | LUMINANCE_ALPHA => {
                (create_color_texture(&self.device, w, h, "veyra webgl renderbuffer"), wgpu::TextureFormat::Rgba8Unorm)
            }
            _ => {
                self.set_error(INVALID_ENUM);
                return;
            }
        };
        if let Some(obj) = self.renderbuffers.get_mut(&self.bound_renderbuffer) {
            obj.texture = texture;
            obj.format = fmt;
            obj.width = w;
            obj.height = h;
        }
    }

    pub fn create_framebuffer(&mut self) -> u32 {
        let id = self.new_id();
        self.framebuffers.insert(id, FramebufferObject { color: None, depth: None });
        id
    }

    pub fn delete_framebuffer(&mut self, id: u32) {
        self.framebuffers.remove(&id);
        if self.current_framebuffer == id {
            self.current_framebuffer = 0;
        }
    }

    pub fn bind_framebuffer(&mut self, target: u32, id: u32) {
        if target != FRAMEBUFFER {
            self.set_error(INVALID_ENUM);
        } else if id != 0 && !self.framebuffers.contains_key(&id) {
            self.set_error(INVALID_OPERATION);
        } else {
            self.current_framebuffer = id;
        }
    }

    pub fn framebuffer_texture_2d(&mut self, target: u32, attachment: u32, textarget: u32, texture: u32, level: i32) {
        if target != FRAMEBUFFER || level != 0 {
            self.set_error(if target != FRAMEBUFFER { INVALID_ENUM } else { INVALID_VALUE });
            return;
        }
        if texture != 0 && !self.textures.contains_key(&texture) {
            self.set_error(INVALID_OPERATION);
            return;
        }
        if textarget != TEXTURE_2D {
            self.set_error(INVALID_ENUM);
            return;
        }
        if attachment == COLOR_ATTACHMENT0 && texture != 0 {
            // Colour targets are rendered as RGBA8 only.  A float/half-float
            // request would otherwise be accepted and silently clamped.
            if let Some(t) = self.textures.get(&texture) {
                if float_colour_format(t.internal_format) {
                    self.set_error(INVALID_OPERATION);
                    return;
                }
            }
        }
        let Some(fb) = self.framebuffers.get_mut(&self.current_framebuffer) else { return };
        let att = if texture == 0 { None } else { Some(Attachment::Texture(texture)) };
        match attachment {
            COLOR_ATTACHMENT0 => fb.color = att,
            DEPTH_ATTACHMENT => fb.depth = att,
            _ => self.set_error(INVALID_ENUM),
        }
    }

    pub fn framebuffer_renderbuffer(&mut self, target: u32, attachment: u32, renderbuffer_target: u32, renderbuffer: u32) {
        if target != FRAMEBUFFER || renderbuffer_target != RENDERBUFFER {
            self.set_error(INVALID_ENUM);
            return;
        }
        let Some(fb) = self.framebuffers.get_mut(&self.current_framebuffer) else { return };
        let att = if renderbuffer == 0 { None } else { Some(Attachment::Renderbuffer(renderbuffer)) };
        match attachment {
            COLOR_ATTACHMENT0 => fb.color = att,
            DEPTH_ATTACHMENT => fb.depth = att,
            _ => self.set_error(INVALID_ENUM),
        }
    }

    pub fn check_framebuffer_status(&mut self, target: u32) -> u32 {
        if target != FRAMEBUFFER {
            self.set_error(INVALID_ENUM);
            return 0;
        }
        let Some(fb) = self.framebuffers.get(&self.current_framebuffer) else {
            return FRAMEBUFFER_COMPLETE;
        };
        if fb.color.is_none() && fb.depth.is_none() {
            return FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT;
        }
        if let Some(Attachment::Texture(id)) = fb.color {
            if !self.textures.contains_key(&id) {
                return FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
            }
        }
        if let Some(Attachment::Renderbuffer(id)) = fb.color {
            if !self.renderbuffers.contains_key(&id) {
                return FRAMEBUFFER_INCOMPLETE_ATTACHMENT;
            }
        }
        FRAMEBUFFER_COMPLETE
    }
}

impl WebGLState {
    pub fn create_shader(&mut self, kind: u32) -> u32 {
        if kind != VERTEX_SHADER && kind != FRAGMENT_SHADER {
            self.set_error(INVALID_ENUM);
            return 0;
        }
        let id = self.new_id();
        self.shaders.insert(id, ShaderObject { kind, source: String::new(), translated: None, log: String::new(), deleted: false });
        id
    }

    pub fn shader_source(&mut self, id: u32, source: String) {
        let Some(shader) = self.shaders.get_mut(&id) else { return };
        shader.source = source;
        shader.translated = None;
        shader.log.clear();
    }

    pub fn compile_shader(&mut self, id: u32) {
        let Some(shader) = self.shaders.get_mut(&id) else { return };
        let stage = if shader.kind == VERTEX_SHADER { ShaderStage::Vertex } else { ShaderStage::Fragment };
        let base = if stage == ShaderStage::Vertex { 0 } else { 64 };
        match glsl::translate(stage, &shader.source, base) {
            Ok(t) => {
                shader.translated = Some(t);
                shader.log.clear();
            }
            Err(e) => {
                shader.translated = None;
                shader.log = e;
            }
        }
    }

    pub fn get_shader_log(&self, id: u32) -> String {
        self.shaders.get(&id).map(|s| s.log.clone()).unwrap_or_default()
    }

    pub fn get_shader_source(&self, id: u32) -> String {
        self.shaders.get(&id).map(|s| s.source.clone()).unwrap_or_default()
    }

    pub fn shader_parameter(&self, id: u32, pname: u32) -> bool {
        match self.shaders.get(&id) {
            Some(s) => match pname {
                COMPILE_STATUS => s.translated.is_some(),
                DELETE_STATUS => s.deleted,
                _ => false,
            },
            None => false,
        }
    }

    pub fn shader_type(&self, id: u32) -> u32 {
        self.shaders.get(&id).map(|s| s.kind).unwrap_or(0)
    }

    pub fn delete_shader(&mut self, id: u32) {
        if let Some(s) = self.shaders.get_mut(&id) {
            s.deleted = true;
            s.translated = None;
        }
    }

    pub fn create_program(&mut self) -> u32 {
        let id = self.new_id();
        self.programs.insert(
            id,
            ProgramObject {
                vs: 0,
                fs: 0,
                linked: false,
                log: String::new(),
                active: Vec::new(),
                by_name: HashMap::new(),
                units: HashMap::new(),
                attributes: HashMap::new(),
                attribute_types: HashMap::new(),
                attribute_order: Vec::new(),
                normal: None,
                points: None,
                link_generation: 0,
            },
        );
        id
    }

    pub fn attach_shader(&mut self, program: u32, shader: u32) {
        let Some(sh) = self.shaders.get(&shader) else {
            self.set_error(INVALID_OPERATION);
            return;
        };
        let kind = sh.kind;
        let Some(p) = self.programs.get_mut(&program) else {
            self.set_error(INVALID_OPERATION);
            return;
        };
        if kind == VERTEX_SHADER {
            p.vs = shader;
        } else {
            p.fs = shader;
        }
    }

    pub fn detach_shader(&mut self, program: u32, shader: u32) {
        let Some(p) = self.programs.get_mut(&program) else { return };
        if p.vs == shader {
            p.vs = 0;
        }
        if p.fs == shader {
            p.fs = 0;
        }
    }

    pub fn link_program(&mut self, program: u32) {
        let (vs_id, fs_id) = match self.programs.get(&program) {
            Some(p) => (p.vs, p.fs),
            None => return,
        };
        let shader = |id: u32| self.shaders.get(&id).filter(|s| s.translated.is_some()).map(|s| s.source.clone());
        let (Some(vsrc), Some(fsrc)) = (shader(vs_id), shader(fs_id)) else {
            let vlog = self.shaders.get(&vs_id).map(|s| s.log.clone()).unwrap_or_default();
            let flog = self.shaders.get(&fs_id).map(|s| s.log.clone()).unwrap_or_default();
            let Some(p) = self.programs.get_mut(&program) else { return };
            p.linked = false;
            p.log = format!("ERROR: shader compilation failed: {vlog}{flog}");
            return;
        };
        // The fragment shader's varyings fix the locations; the vertex
        // shader is translated against them so both stages agree.
        let pair = |points: bool| -> Result<(Translated, Translated), String> {
            let f = glsl::translate_opts(
                ShaderStage::Fragment,
                &fsrc,
                &glsl::TranslateOptions { binding_base: 64, point_sprites: points, ..Default::default() },
            )?;
            let map: HashMap<String, u32> = f.varyings.iter().map(|v| (v.name.clone(), v.location)).collect();
            let opts = |extra: Vec<glsl::InterfaceVar>| glsl::TranslateOptions {
                binding_base: 0,
                point_sprites: points,
                varying_locations: Some(map.clone()),
                extra_varyings: extra,
            };
            let mut v = glsl::translate_opts(ShaderStage::Vertex, &vsrc, &opts(Vec::new()))?;
            let missing: Vec<glsl::InterfaceVar> =
                f.varyings.iter().filter(|fv| !v.varyings.iter().any(|vv| vv.name == fv.name)).cloned().collect();
            if !missing.is_empty() {
                v = glsl::translate_opts(ShaderStage::Vertex, &vsrc, &opts(missing))?;
            }
            for fv in &f.varyings {
                if !v.varyings.iter().any(|vv| vv.name == fv.name && vv.ty == fv.ty) {
                    return Err(format!("ERROR: varying '{}' has no matching vertex output", fv.name));
                }
            }
            Ok((v, f))
        };
        let (v, f) = match pair(false) {
            Ok(t) => t,
            Err(e) => {
                let Some(p) = self.programs.get_mut(&program) else { return };
                p.linked = false;
                p.log = e;
                return;
            }
        };
        let points = pair(true).ok();
        let mut active = Vec::new();
        let mut by_name = HashMap::new();
        let normal = self.build_variant(&v, &f, &mut active, &mut by_name);
        let points = points.map(|(pv, pf)| self.build_variant(&pv, &pf, &mut active, &mut by_name));
        let mut attributes = HashMap::new();
        let mut attribute_types = HashMap::new();
        let mut attribute_order = Vec::new();
        for a in &v.attributes {
            attributes.insert(a.name.clone(), a.location);
            attribute_types.insert(a.name.clone(), a.ty);
            attribute_order.push(a.name.clone());
        }
        let Some(p) = self.programs.get_mut(&program) else { return };
        p.linked = true;
        p.log.clear();
        p.active = active;
        p.by_name = by_name;
        p.units.clear();
        p.attributes = attributes;
        p.attribute_types = attribute_types;
        p.attribute_order = attribute_order;
        p.normal = Some(normal);
        p.points = points;
        p.link_generation = p.link_generation.saturating_add(1);
    }

    /// Builds one pipeline flavour from a translated vertex/fragment pair,
    /// registering its uniforms in the program-wide active list.
    fn build_variant(
        &self,
        v: &Translated,
        f: &Translated,
        active: &mut Vec<ActiveUniform>,
        by_name: &mut HashMap<String, usize>,
    ) -> ProgramVariant {
        let mut bindings = Vec::new();
        let mut blocks: Vec<Vec<u8>> = Vec::new();
        let mut locs: HashMap<usize, Vec<(usize, u32, u32)>> = HashMap::new();
        for t in [v, f] {
            let block = t.block.map(|(binding, size)| {
                blocks.push(vec![0u8; size.max(4) as usize]);
                bindings.push(Binding { binding, kind: BindingKind::Storage, uniform: 0, element: 0, block: blocks.len() - 1 });
                blocks.len() - 1
            });
            for u in &t.uniforms {
                let idx = *by_name.entry(u.name.clone()).or_insert_with(|| {
                    active.push(ActiveUniform {
                        name: u.name.clone(),
                        ty: u.ty,
                        size: u.array_len,
                        is_array: u.is_array,
                        hidden: u.name.starts_with("_veyra"),
                    });
                    active.len() - 1
                });
                if u.ty.is_sampler() {
                    let (tex, samp) = match u.ty {
                        GlslType::SamplerCube => (BindingKind::TextureCube, BindingKind::Sampler),
                        GlslType::Sampler2DShadow => (BindingKind::TextureDepth, BindingKind::SamplerCompare),
                        _ => (BindingKind::Texture2D, BindingKind::Sampler),
                    };
                    for (element, b) in u.bindings.iter().enumerate() {
                        bindings.push(Binding { binding: *b, kind: tex, uniform: idx, element, block: 0 });
                        bindings.push(Binding { binding: *b + 1, kind: samp, uniform: idx, element, block: 0 });
                    }
                } else if let Some(block) = block {
                    locs.entry(idx).or_default().push((block, u.offset, u.stride));
                }
            }
        }
        let entries: Vec<wgpu::BindGroupLayoutEntry> = bindings
            .iter()
            .map(|b| wgpu::BindGroupLayoutEntry {
                binding: b.binding,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: match b.kind {
                    BindingKind::Storage => wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    BindingKind::Texture2D => wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    BindingKind::TextureCube => wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::Cube,
                        multisampled: false,
                    },
                    BindingKind::TextureDepth => wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Depth,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    BindingKind::Sampler => wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    BindingKind::SamplerCompare => wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                },
                count: None,
            })
            .collect();
        let layout = self.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("veyra webgl uniforms"),
            entries: &entries,
        });
        let module = |label: &str, wgsl: &str| {
            self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some(label),
                source: wgpu::ShaderSource::Wgsl(wgsl.to_string().into()),
            })
        };
        ProgramVariant {
            vertex_module: module("veyra webgl vertex", &v.wgsl),
            fragment_module: module("veyra webgl fragment", &f.wgsl),
            layout,
            bindings,
            blocks,
            locs,
            point_corner_location: v.point_corner_location,
            vertex_wgsl: v.wgsl.clone(),
            fragment_wgsl: f.wgsl.clone(),
        }
    }

    pub fn use_program(&mut self, program: u32) {
        if program == 0 {
            self.current_program = 0;
        } else if self.programs.contains_key(&program) {
            self.current_program = program;
        } else {
            self.set_error(INVALID_OPERATION);
        }
    }

    pub fn delete_program(&mut self, program: u32) {
        self.programs.remove(&program);
        if self.current_program == program {
            self.current_program = 0;
        }
    }

    pub fn get_program_log(&self, program: u32) -> String {
        self.programs.get(&program).map(|p| p.log.clone()).unwrap_or_default()
    }

    pub fn program_parameter(&self, program: u32, pname: u32) -> bool {
        match self.programs.get(&program) {
            Some(p) => match pname {
                LINK_STATUS | VALIDATE_STATUS => p.linked,
                _ => false,
            },
            None => false,
        }
    }

    pub fn active_count(&self, program: u32, pname: u32) -> i32 {
        self.programs
            .get(&program)
            .map(|p| match pname {
                ACTIVE_UNIFORMS => p.active.iter().filter(|u| !u.hidden).count() as i32,
                ACTIVE_ATTRIBUTES => p.attribute_order.iter().filter(|n| !n.starts_with("_veyra")).count() as i32,
                _ => 0,
            })
            .unwrap_or(0)
    }

    /// `getActiveUniform(program, index)`: (name, size, GL type).
    pub fn active_uniform(&self, program: u32, index: usize) -> Option<(String, i32, u32)> {
        let p = self.programs.get(&program)?;
        let u = p.active.iter().filter(|u| !u.hidden).nth(index)?;
        let name = if u.is_array { format!("{}[0]", u.name) } else { u.name.clone() };
        Some((name, u.size as i32, u.ty.gl_enum()))
    }

    /// `getActiveAttrib(program, index)`: (name, size, GL type).
    pub fn active_attrib(&self, program: u32, index: usize) -> Option<(String, i32, u32)> {
        let p = self.programs.get(&program)?;
        let name = p.attribute_order.iter().filter(|n| !n.starts_with("_veyra")).nth(index)?;
        let ty = p.attribute_types.get(name).copied().unwrap_or(GlslType::Vec4);
        Some((name.clone(), 1, ty.gl_enum()))
    }

    pub fn get_uniform_location(&self, program: u32, name: &str) -> Option<usize> {
        let p = self.programs.get(&program)?;
        let name = name.trim();
        if let Some(i) = p.by_name.get(name) {
            return Some(i << LOCATION_ELEMENT_BITS);
        }
        // `a[2]` addresses element 2 of array `a` (and `a[0]` its start).
        let base = name.strip_suffix(']')?;
        let open = base.rfind('[')?;
        let element = base[open + 1..].trim().parse::<usize>().ok()?;
        let idx = *p.by_name.get(&base[..open])?;
        let u = &p.active[idx];
        if !u.is_array || element >= u.size {
            return None;
        }
        Some((idx << LOCATION_ELEMENT_BITS) | element)
    }

    pub fn attached_shaders(&self, program: u32) -> (u32, u32) {
        self.programs.get(&program).map(|p| (p.vs, p.fs)).unwrap_or((0, 0))
    }

    pub fn get_attrib_location(&self, program: u32, name: &str) -> i32 {
        self.programs
            .get(&program)
            .and_then(|p| p.attributes.get(name).copied())
            .map(|v| v as i32)
            .unwrap_or(-1)
    }

    pub(crate) fn set_builtin_uniform(&mut self, name: &str, values: &[f32]) {
        let program = self.current_program;
        if program == 0 {
            return;
        }
        let Some(idx) = self.programs.get(&program).and_then(|p| p.by_name.get(name).copied()) else { return };
        self.set_uniform(program, idx << LOCATION_ELEMENT_BITS, values);
    }

    /// Writes `values` (scalars, element after element) into every stage
    /// block that holds the uniform; samplers record their texture units.
    pub fn set_uniform(&mut self, program: u32, location: usize, values: &[f32]) {
        let idx = location >> LOCATION_ELEMENT_BITS;
        let element = location & ((1 << LOCATION_ELEMENT_BITS) - 1);
        let Some(p) = self.programs.get_mut(&program) else { return };
        let Some(u) = p.active.get(idx) else { return };
        let (ty, size) = (u.ty, u.size);
        if ty.is_sampler() {
            for (k, v) in values.iter().enumerate() {
                if element + k < size {
                    p.units.insert((idx, element + k), *v as i32);
                }
            }
            return;
        }
        for variant in [p.normal.as_mut(), p.points.as_mut()].into_iter().flatten() {
            let Some(places) = variant.locs.get(&idx) else { continue };
            for (block, offset, stride) in places {
                if let Some(bytes) = variant.blocks.get_mut(*block) {
                    write_uniform(bytes, *offset, *stride, ty, element, size, values);
                }
            }
        }
    }

    pub fn set_uniform_matrix(&mut self, program: u32, location: usize, transpose: bool, values: &[f32]) {
        let idx = location >> LOCATION_ELEMENT_BITS;
        let dim = match self.programs.get(&program).and_then(|p| p.active.get(idx)).map(|u| u.ty.matrix_dim()) {
            Some(d) if d > 0 => d,
            _ => {
                self.set_error(INVALID_OPERATION);
                return;
            }
        };
        let mut vals = values.to_vec();
        if transpose {
            for m in 0..values.len() / (dim * dim) {
                let base = m * dim * dim;
                for col in 0..dim {
                    for row in 0..dim {
                        vals[base + col * dim + row] = values[base + row * dim + col];
                    }
                }
            }
        }
        self.set_uniform(program, location, &vals);
    }
}

/// Stores uniform values in std430 layout: vectors as consecutive scalars,
/// matrices column by column with each column padded to its vector size
/// (8 bytes for 2 rows, 16 for 3 or 4).
fn write_uniform(bytes: &mut [u8], offset: u32, stride: u32, ty: GlslType, element: usize, size: usize, values: &[f32]) {
    let comps = ty.components();
    let count = (values.len() / comps).max(1).min(size.saturating_sub(element));
    let mut put = |at: usize, v: f32| {
        if at + 4 <= bytes.len() {
            let raw = if ty.is_unsigned() {
                (v.max(0.0) as u32).to_le_bytes()
            } else if ty.is_integer() {
                (v as i32).to_le_bytes()
            } else {
                v.to_le_bytes()
            };
            bytes[at..at + 4].copy_from_slice(&raw);
        }
    };
    for e in 0..count {
        let base = offset as usize + (element + e) * stride as usize;
        let dim = ty.matrix_dim();
        if dim > 0 {
            let column = if dim == 2 { 8 } else { 16 };
            for c in 0..dim {
                for r in 0..dim {
                    if let Some(v) = values.get(e * dim * dim + c * dim + r) {
                        put(base + c * column + r * 4, *v);
                    }
                }
            }
        } else {
            for k in 0..comps {
                if let Some(v) = values.get(e * comps + k) {
                    put(base + k * 4, *v);
                }
            }
        }
    }
}

impl WebGLState {
    pub fn enable(&mut self, cap: u32) {
        match cap {
            BLEND => self.blend = true,
            DEPTH_TEST => self.depth_test = true,
            CULL_FACE => self.cull_face = BACK,
            SCISSOR_TEST => self.scissor_test = true,
            DITHER | POLYGON_OFFSET_FILL | SAMPLE_ALPHA_TO_COVERAGE | SAMPLE_COVERAGE | STENCIL_TEST => {}
            _ => self.set_error(INVALID_ENUM),
        }
    }

    pub fn disable(&mut self, cap: u32) {
        match cap {
            BLEND => self.blend = false,
            DEPTH_TEST => self.depth_test = false,
            CULL_FACE => self.cull_face = NONE,
            SCISSOR_TEST => self.scissor_test = false,
            DITHER | POLYGON_OFFSET_FILL | SAMPLE_ALPHA_TO_COVERAGE | SAMPLE_COVERAGE | STENCIL_TEST => {}
            _ => self.set_error(INVALID_ENUM),
        }
    }

    pub fn is_enabled(&self, cap: u32) -> bool {
        match cap {
            BLEND => self.blend,
            DEPTH_TEST => self.depth_test,
            CULL_FACE => self.cull_face != NONE,
            SCISSOR_TEST => self.scissor_test,
            _ => false,
        }
    }

    pub fn blend_func(&mut self, src: u32, dst: u32) {
        self.blend_src = src;
        self.blend_dst = dst;
        self.blend_src_alpha = src;
        self.blend_dst_alpha = dst;
    }

    pub fn blend_func_separate(&mut self, src: u32, dst: u32, src_alpha: u32, dst_alpha: u32) {
        self.blend_src = src;
        self.blend_dst = dst;
        self.blend_src_alpha = src_alpha;
        self.blend_dst_alpha = dst_alpha;
    }

    pub fn blend_equation(&mut self, mode: u32) {
        self.blend_eq = mode;
    }

    pub fn blend_equation_separate(&mut self, rgb: u32, alpha: u32) {
        self.blend_eq = rgb;
        let _ = alpha;
    }

    pub fn blend_color(&mut self, r: f32, g: f32, b: f32, a: f32) {
        self.blend_color = [r, g, b, a];
    }

    pub fn depth_func(&mut self, func: u32) {
        if !matches!(func, NEVER | LESS | EQUAL | LEQUAL | GREATER | NOTEQUAL | GEQUAL | ALWAYS) {
            self.set_error(INVALID_ENUM);
        } else {
            self.depth_func = func;
        }
    }

    pub fn depth_mask(&mut self, flag: bool) {
        self.depth_mask = flag;
    }

    pub fn cull_face_mode(&mut self, mode: u32) {
        if mode != FRONT && mode != BACK && mode != FRONT_AND_BACK {
            self.set_error(INVALID_ENUM);
        } else {
            self.cull_face = mode;
        }
    }

    pub fn front_face(&mut self, mode: u32) {
        if mode != CW && mode != CCW {
            self.set_error(INVALID_ENUM);
        } else {
            self.front_face = mode;
        }
    }

    pub fn color_mask(&mut self, r: bool, g: bool, b: bool, a: bool) {
        self.color_mask = [r, g, b, a];
    }

    pub fn viewport(&mut self, x: i32, y: i32, w: i32, h: i32) {
        if w < 0 || h < 0 {
            self.set_error(INVALID_VALUE);
        } else {
            self.viewport = [x, y, w, h];
        }
    }

    pub fn scissor(&mut self, x: i32, y: i32, w: i32, h: i32) {
        if w < 0 || h < 0 {
            self.set_error(INVALID_VALUE);
        } else {
            self.scissor = [x, y, w, h];
        }
    }

    pub fn clear_color(&mut self, r: f32, g: f32, b: f32, a: f32) {
        self.clear_color = [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0), a.clamp(0.0, 1.0)];
    }

    pub fn clear_depth(&mut self, depth: f32) {
        self.clear_depth = depth.clamp(0.0, 1.0);
    }

    pub fn clear_stencil(&mut self, value: i32) {
        self.clear_stencil = value;
    }

    pub fn pixel_storei(&mut self, pname: u32, value: i32) {
        match pname {
            UNPACK_ALIGNMENT | PACK_ALIGNMENT => {
                if matches!(value, 1 | 2 | 4 | 8) {
                    if pname == UNPACK_ALIGNMENT {
                        self.unpack_alignment = value as u32;
                    } else {
                        self.pack_alignment = value as u32;
                    }
                } else {
                    self.set_error(INVALID_VALUE);
                }
            }
            UNPACK_FLIP_Y_WEBGL => self.unpack_flip_y = value != 0,
            UNPACK_PREMULTIPLY_ALPHA_WEBGL => self.unpack_premultiply = value != 0,
            // UNPACK_COLORSPACE_CONVERSION_WEBGL: decoded images carry no
            // colour profile here, so NONE and BROWSER_DEFAULT_WEBGL agree.
            0x9243 => {}
            // WebGL 2 unpack/pack row and skip parameters: tightly packed
            // uploads are the only ones supported, so only 0 is meaningful.
            0x0CF2 | 0x0CF3 | 0x0CF4 | 0x806D | 0x806E | 0x0D02 | 0x0D03 | 0x0D04 => {}
            _ => self.set_error(INVALID_ENUM),
        }
    }

    pub fn create_vertex_array(&mut self) -> u32 {
        let id = self.new_id();
        self.vertex_arrays.insert(id, VertexArrayObject::default());
        id
    }

    pub fn delete_vertex_array(&mut self, id: u32) {
        if id == 0 || self.vertex_arrays.remove(&id).is_none() {
            return;
        }
        if self.vertex_array == id {
            self.bind_vertex_array(0);
        }
    }

    pub fn bind_vertex_array(&mut self, id: u32) {
        if !self.vertex_arrays.contains_key(&id) {
            self.set_error(INVALID_OPERATION);
            return;
        }
        if let Some(current) = self.vertex_arrays.get_mut(&self.vertex_array) {
            current.attribs = self.attribs;
            current.element_buffer = self.element_buffer;
        }
        if let Some(next) = self.vertex_arrays.get(&id).cloned() {
            self.attribs = next.attribs;
            self.element_buffer = next.element_buffer;
            self.vertex_array = id;
        }
    }

    pub fn is_vertex_array(&self, id: u32) -> bool {
        id == 0 || self.vertex_arrays.contains_key(&id)
    }

    pub fn bound_vertex_array(&self) -> u32 {
        self.vertex_array
    }

    pub fn enable_vertex_attrib_array(&mut self, index: u32) {
        if index >= 16 {
            self.set_error(INVALID_VALUE);
        } else {
            self.attribs[index as usize].enabled = true;
        }
    }

    pub fn disable_vertex_attrib_array(&mut self, index: u32) {
        if index >= 16 {
            self.set_error(INVALID_VALUE);
        } else {
            self.attribs[index as usize].enabled = false;
        }
    }

    pub fn vertex_attrib_pointer(&mut self, index: u32, size: i32, ty: u32, normalized: bool, stride: i32, offset: i64) {
        if index >= 16 || !(1..=4).contains(&size) || stride < 0 || offset < 0 {
            self.set_error(INVALID_VALUE);
            return;
        }
        if !matches!(ty, BYTE | UNSIGNED_BYTE | SHORT | UNSIGNED_SHORT | INT | UNSIGNED_INT | FLOAT) {
            self.set_error(INVALID_ENUM);
            return;
        }
        let a = &mut self.attribs[index as usize];
        a.size = size;
        a.ty = ty;
        a.normalized = normalized;
        a.stride = stride;
        a.offset = offset;
        a.buffer = self.array_buffer;
    }

    pub fn vertex_attrib_divisor(&mut self, index: u32, divisor: u32) {
        if index >= 16 {
            self.set_error(INVALID_VALUE);
            return;
        }
        self.attribs[index as usize].divisor = divisor;
    }

    pub fn vertex_attrib_value(&mut self, index: u32, values: [f32; 4]) {
        if index >= 16 {
            self.set_error(INVALID_VALUE);
        } else {
            self.attribs[index as usize].values = values;
        }
    }

    pub fn clear(&mut self, mask: u32) {
        if std::env::var_os("VEYRA_GL_DEBUG").is_some() {
            let att = self.framebuffers.get(&self.current_framebuffer).map(|f| match f.color { Some(Attachment::Texture(t)) => format!("texture {t}"), Some(Attachment::Renderbuffer(r)) => format!("rb {r}"), None => "none".into() });
            eprintln!("VEYRA-GL clear 0x{mask:x} framebuffer {} attachment {att:?} color {:?}", self.current_framebuffer, self.clear_color);
        }
        if self.lost {
            return;
        }
        let Some(target) = self.target_info() else {
            self.set_error(INVALID_FRAMEBUFFER_OPERATION);
            return;
        };
        let mut color_clear = mask & COLOR_BUFFER_BIT != 0;
        let depth_clear = mask & DEPTH_BUFFER_BIT != 0;
        // glClear is constrained by the scissor box. wgpu's pass clear covers
        // the whole attachment, so a partial scissor is applied by patching the
        // colour target and then clearing only depth in a normal pass.
        if color_clear && self.scissor_test {
            let (sx, sy, sw, sh) = (
                self.scissor[0].max(0),
                self.scissor[1].max(0),
                self.scissor[2].max(0),
                self.scissor[3].max(0),
            );
            let full = sx == 0 && sy == 0 && sw >= target.width as i32 && sh >= target.height as i32;
            if !full && sw > 0 && sh > 0 {
                let sw = sw.min(target.width as i32) as u32;
                let sh = sh.min(target.height as i32) as u32;
                let sx = sx.min(target.width as i32 - 1) as u32;
                let sy = sy.min(target.height as i32 - 1) as u32;
                if let Some((texture, _, th)) = self.target_texture() {
                    let gpu_y = if self.current_framebuffer != 0 { sy } else { th.saturating_sub(sy + sh) };
                    if let Some(mut pixels) = self.read_texture(texture, sx as i32, gpu_y as i32, sw, sh) {
                        let c = [
                            (self.clear_color[0] * 255.0).round() as u8,
                            (self.clear_color[1] * 255.0).round() as u8,
                            (self.clear_color[2] * 255.0).round() as u8,
                            (self.clear_color[3] * 255.0).round() as u8,
                        ];
                        for px in pixels.chunks_mut(4) {
                            px.copy_from_slice(&c);
                        }
                        self.queue.write_texture(
                            texture_copy(texture),
                            &pixels,
                            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(sw * 4), rows_per_image: Some(sh) },
                            wgpu::Extent3d { width: sw, height: sh, depth_or_array_layers: 1 },
                        );
                        color_clear = false;
                    }
                }
            }
        }
        if !color_clear && !depth_clear {
            return;
        }
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("veyra webgl clear") });
        {
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("veyra webgl clear pass"),
                color_attachments: &[target.color.as_ref().map(|view| wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if color_clear { wgpu::LoadOp::Clear(wgpu::Color { r: self.clear_color[0] as f64, g: self.clear_color[1] as f64, b: self.clear_color[2] as f64, a: self.clear_color[3] as f64 }) } else { wgpu::LoadOp::Load },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: target.depth.as_ref().map(|view| wgpu::RenderPassDepthStencilAttachment {
                    view,
                    depth_ops: Some(wgpu::Operations {
                        load: if depth_clear { wgpu::LoadOp::Clear(self.clear_depth) } else { wgpu::LoadOp::Load },
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }
        self.queue.submit(Some(encoder.finish()));
        let _ = self.clear_stencil;
    }

    fn target_info(&self) -> Option<TargetInfo> {
        if self.current_framebuffer == 0 {
            let color = self.target.create_view(&wgpu::TextureViewDescriptor::default());
            let depth = if self.has_depth {
                Some(self.depth.create_view(&wgpu::TextureViewDescriptor::default()))
            } else {
                None
            };
            return Some(TargetInfo { color: Some(color), depth, width: self.width, height: self.height, format: Some(wgpu::TextureFormat::Rgba8Unorm) });
        }
        let fb = self.framebuffers.get(&self.current_framebuffer)?;
        let color = match fb.color {
            Some(Attachment::Texture(id)) => {
                let t = self.textures.get(&id)?;
                Some((render_view(&t.texture, "veyra webgl framebuffer color"), t.format, t.width, t.height))
            }
            Some(Attachment::Renderbuffer(id)) => {
                let r = self.renderbuffers.get(&id)?;
                Some((render_view(&r.texture, "veyra webgl framebuffer color"), wgpu::TextureFormat::Rgba8Unorm, r.width, r.height))
            }
            None => None,
        };
        let depth = match fb.depth {
            Some(Attachment::Texture(id)) => self
                .textures
                .get(&id)
                .filter(|t| t.target == TEXTURE_2D && t.format == wgpu::TextureFormat::Depth32Float)
                .map(|t| (render_view(&t.texture, "veyra webgl framebuffer depth"), t.width, t.height)),
            Some(Attachment::Renderbuffer(id)) => self
                .renderbuffers
                .get(&id)
                .map(|r| (render_view(&r.texture, "veyra webgl framebuffer depth"), r.width, r.height)),
            None => None,
        };
        match (color, depth) {
            (Some((view, format, w, h)), depth) => {
                Some(TargetInfo { color: Some(view), depth: depth.map(|d| d.0), width: w, height: h, format: Some(format) })
            }
            (None, Some((view, w, h))) => Some(TargetInfo { color: None, depth: Some(view), width: w, height: h, format: None }),
            (None, None) => None,
        }
    }

    fn target_texture(&self) -> Option<(&wgpu::Texture, u32, u32)> {
        if self.current_framebuffer == 0 {
            return Some((&self.target, self.width, self.height));
        }
        let fb = self.framebuffers.get(&self.current_framebuffer)?;
        match fb.color? {
            Attachment::Texture(id) => self.textures.get(&id).map(|t| (&t.texture, t.width, t.height)),
            Attachment::Renderbuffer(id) => self.renderbuffers.get(&id).map(|r| (&r.texture, r.width, r.height)),
        }
    }

    /// The canvas's own (default framebuffer) pixels, whatever is bound.
    pub fn default_framebuffer_pixels(&self) -> Vec<u8> {
        self.read_texture(&self.target, 0, 0, self.width, self.height)
            .unwrap_or_else(|| vec![0; (self.width * self.height * 4) as usize])
    }

    pub fn canvas_pixels(&self) -> Vec<u8> {
        let Some((texture, w, h)) = self.target_texture() else { return vec![0; (self.width * self.height * 4) as usize] };
        self.read_texture(texture, 0, 0, w, h).unwrap_or_else(|| vec![0; (w * h * 4) as usize])
    }

    pub fn read_pixels(&self, x: i32, y: i32, width: i32, height: i32) -> Option<Vec<u8>> {
        if x < 0 || y < 0 || width < 0 || height < 0 {
            return None;
        }
        let (texture, tw, th) = self.target_texture()?;
        if x as u32 + width as u32 > tw || y as u32 + height as u32 > th {
            return None;
        }
        // GL's window origin is bottom-left; the default framebuffer is
        // stored top-down. A framebuffer object is drawn y-flipped, so its
        // rows are in GL order; reverse them to match the top-down result.
        if self.current_framebuffer != 0 {
            let rows = self.read_texture(texture, x, y, width as u32, height as u32)?;
            let stride = width.max(1) as usize * 4;
            let mut out = Vec::with_capacity(rows.len());
            for r in (0..height.max(1) as usize).rev() {
                out.extend_from_slice(&rows[r * stride..(r + 1) * stride]);
            }
            return Some(out);
        }
        let gpu_y = th as i32 - y - height;
        self.read_texture(texture, x, gpu_y, width as u32, height as u32)
    }

    fn read_texture(&self, texture: &wgpu::Texture, x: i32, y: i32, width: u32, height: u32) -> Option<Vec<u8>> {
        let w = width.max(1);
        let h = height.max(1);
        let row = (w * 4).div_ceil(256) * 256;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("veyra webgl readback"),
            size: (row * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("veyra webgl readback") });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x: x.max(0) as u32, y: y.max(0) as u32, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: Some(h) },
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.queue.submit(Some(encoder.finish()));
        let slice = buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |_| {});
        let _ = self.device.poll(wgpu::PollType::wait_indefinitely());
        let data = slice.get_mapped_range().ok()?;
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for row_index in 0..h {
            let start = (row_index * row) as usize;
            out.extend_from_slice(&data[start..start + (w * 4) as usize]);
        }
        Some(out)
    }
}

impl WebGLState {
    pub fn record_error(&mut self, code: u32) {
        self.set_error(code);
    }

    pub fn current_program_id(&self) -> u32 {
        self.current_program
    }

    /// Number of render pipelines this context has actually built.  A cache
    /// hit must not increment it; tests use this to prove repeated draws reuse.
    pub fn pipeline_creation_count(&self) -> u64 {
        self.pipeline_creations.get()
    }

    pub fn bound_array_buffer(&self) -> u32 {
        self.array_buffer.unwrap_or(0)
    }

    pub fn bound_element_buffer(&self) -> u32 {
        self.element_buffer.unwrap_or(0)
    }

    pub fn bound_framebuffer(&self) -> u32 {
        self.current_framebuffer
    }

    pub fn bound_renderbuffer_id(&self) -> u32 {
        self.bound_renderbuffer
    }

    pub fn bound_texture_id(&self, target: u32) -> u32 {
        let id = self.texture_units.get(&self.active_texture).and_then(|v| v.0).unwrap_or(0);
        if id != 0 {
            if let Some(t) = self.textures.get(&id) {
                if (target == TEXTURE_2D && t.target == TEXTURE_2D) || (target == TEXTURE_CUBE_MAP && t.target == TEXTURE_CUBE_MAP) {
                    return id;
                }
            }
        }
        0
    }

    pub fn viewport_values(&self) -> [i32; 4] {
        self.viewport
    }

    pub fn scissor_values(&self) -> [i32; 4] {
        self.scissor
    }

    pub fn clear_color_values(&self) -> [f32; 4] {
        self.clear_color
    }

    pub fn clear_depth_value(&self) -> f32 {
        self.clear_depth
    }

    pub fn clear_stencil_value(&self) -> i32 {
        self.clear_stencil
    }

    pub fn max_texture_size(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }

    pub fn drawing_buffer_width(&self) -> u32 {
        self.width
    }

    pub fn drawing_buffer_height(&self) -> u32 {
        self.height
    }

    pub fn context_attributes(&self) -> (bool, bool, bool, bool) {
        (self.alpha, true, self.has_depth, self.has_stencil)
    }

    pub fn adapter(&self) -> &str {
        &self.adapter_name
    }
}
