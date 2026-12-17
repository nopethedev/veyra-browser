//! The page-facing WebGL 1 context.
//!
//! This module is deliberately a thin adapter: argument checking, object
//! handles and events live here, while `veyra_gpu::webgl::WebGLState` owns the
//! GL object table, shaders and actual wgpu rendering.  If no adapter exists
//! `getContext` returns `null`; there is no context that silently drops draws.

use std::cell::RefCell;
use std::rc::Rc;

use veyra_gpu::webgl as v;
use veyra_gpu::webgl::WebGLState;
use veyra_js::value::{array_values, define, define_accessor};
use veyra_js::typed;
use veyra_js::{Interp, JsError, Value};

use crate::bindings::{arg, wrap};
use crate::state::DomState;

const METHODS: &[&str] = &[
    "getContextAttributes", "isContextLost", "getError", "getParameter", "getExtension",
    "getSupportedExtensions", "getShaderPrecisionFormat", "makeCurrent", "flush", "finish",
    "createBuffer", "deleteBuffer", "bindBuffer", "bufferData", "bufferSubData",
    "createVertexArray", "deleteVertexArray", "bindVertexArray", "isVertexArray",
    "createTexture", "deleteTexture", "bindTexture", "activeTexture", "texImage2D",
    "texSubImage2D", "texParameteri", "texParameterf", "generateMipmap",
    "createRenderbuffer", "deleteRenderbuffer", "bindRenderbuffer", "renderbufferStorage",
    "createFramebuffer", "deleteFramebuffer", "bindFramebuffer", "framebufferTexture2D",
    "framebufferRenderbuffer", "checkFramebufferStatus", "readPixels",
    "createShader", "deleteShader", "shaderSource", "compileShader", "getShaderParameter",
    "getShaderInfoLog", "getShaderSource", "getShaderType", "getAttachedShaders",
    "getShaderPrecisionFormat", "createProgram", "deleteProgram", "attachShader",
    "detachShader", "linkProgram", "useProgram", "validateProgram", "getProgramParameter",
    "getProgramInfoLog", "getAttribLocation", "bindAttribLocation", "getUniformLocation",
    "getActiveUniform", "getActiveAttrib", "uniform1f", "uniform1i", "uniform2f", "uniform2i",
    "uniform3f", "uniform3i", "uniform4f", "uniform4i", "uniform1fv", "uniform1iv",
    "uniform2fv", "uniform2iv", "uniform3fv", "uniform3iv", "uniform4fv", "uniform4iv",
    "uniformMatrix2fv", "uniformMatrix3fv", "uniformMatrix4fv",
    "enableVertexAttribArray", "disableVertexAttribArray", "vertexAttribPointer",
    "vertexAttrib1f", "vertexAttrib2f", "vertexAttrib3f", "vertexAttrib4f",
    "vertexAttrib1fv", "vertexAttrib2fv", "vertexAttrib3fv", "vertexAttrib4fv",
    "drawArrays", "drawElements", "enable", "disable", "isEnabled", "blendFunc",
    "blendFuncSeparate", "blendEquation", "blendEquationSeparate", "blendColor",
    "depthFunc", "depthMask", "cullFace", "frontFace", "colorMask", "viewport", "scissor",
    "clear", "clearColor", "clearDepth", "clearStencil", "stencilFunc", "stencilOp",
    "stencilMask", "pixelStorei", "lineWidth", "polygonOffset", "sampleCoverage",
    "bindAttribLocation",
];

/// WebGL 2 additions on a `webgl2` context. Samplers, instancing, 2D
/// storage/upload, buffer read/copy and 3D storage do real work. Uniform
/// blocks, queries, transform feedback, compressed textures, MSAA and
/// render-to-float are refused with INVALID_OPERATION (except the
/// spec-shaped INVALID_INDEX for a missing uniform block).
const METHODS2: &[&str] = &[
    "texStorage2D", "texStorage3D", "texImage3D", "texSubImage3D", "copyTexSubImage3D",
    "compressedTexImage2D", "compressedTexImage3D", "compressedTexSubImage2D", "compressedTexSubImage3D",
    "framebufferTextureLayer", "drawBuffers", "readBuffer", "invalidateFramebuffer", "invalidateSubFramebuffer",
    "blitFramebuffer", "renderbufferStorageMultisample", "getInternalformatParameter",
    "vertexAttribIPointer", "vertexAttribDivisor", "drawArraysInstanced", "drawElementsInstanced",
    "drawRangeElements", "vertexAttribI4i", "vertexAttribI4ui", "vertexAttribI4iv", "vertexAttribI4uiv",
    "uniform1ui", "uniform2ui", "uniform3ui", "uniform4ui", "uniform1uiv", "uniform2uiv", "uniform3uiv", "uniform4uiv",
    "uniformMatrix2x3fv", "uniformMatrix3x2fv", "uniformMatrix2x4fv", "uniformMatrix4x2fv", "uniformMatrix3x4fv",
    "uniformMatrix4x3fv", "getUniformBlockIndex", "uniformBlockBinding", "getActiveUniformBlockParameter",
    "getActiveUniformBlockName", "getUniformIndices", "getActiveUniforms", "bindBufferBase", "bindBufferRange",
    "getIndexedParameter", "getBufferSubData", "copyBufferSubData", "clearBufferfv", "clearBufferiv",
    "clearBufferuiv", "clearBufferfi", "fenceSync", "clientWaitSync", "waitSync", "deleteSync", "getSyncParameter",
    "isSync", "createSampler", "deleteSampler", "bindSampler", "samplerParameteri", "samplerParameterf", "isSampler",
    "createQuery", "deleteQuery", "beginQuery", "endQuery", "getQuery", "getQueryParameter", "isQuery",
    "createTransformFeedback", "deleteTransformFeedback", "bindTransformFeedback", "beginTransformFeedback",
    "endTransformFeedback", "pauseTransformFeedback", "resumeTransformFeedback", "transformFeedbackVaryings",
    "getTransformFeedbackVarying", "isTransformFeedback", "getFragDataLocation", "makeXRCompatible",
];

const CONSTANTS: &[(&str, u32)] = &[
    ("DEPTH_BUFFER_BIT", v::DEPTH_BUFFER_BIT), ("STENCIL_BUFFER_BIT", v::STENCIL_BUFFER_BIT),
    ("COLOR_BUFFER_BIT", v::COLOR_BUFFER_BIT), ("POINTS", v::POINTS), ("LINES", v::LINES),
    ("LINE_LOOP", v::LINE_LOOP), ("LINE_STRIP", v::LINE_STRIP), ("TRIANGLES", v::TRIANGLES),
    ("TRIANGLE_STRIP", v::TRIANGLE_STRIP), ("TRIANGLE_FAN", v::TRIANGLE_FAN),
    ("ZERO", v::ZERO), ("ONE", v::ONE), ("SRC_COLOR", v::SRC_COLOR),
    ("ONE_MINUS_SRC_COLOR", v::ONE_MINUS_SRC_COLOR), ("SRC_ALPHA", v::SRC_ALPHA),
    ("ONE_MINUS_SRC_ALPHA", v::ONE_MINUS_SRC_ALPHA), ("DST_ALPHA", v::DST_ALPHA),
    ("ONE_MINUS_DST_ALPHA", v::ONE_MINUS_DST_ALPHA), ("DST_COLOR", v::DST_COLOR),
    ("ONE_MINUS_DST_COLOR", v::ONE_MINUS_DST_COLOR), ("SRC_ALPHA_SATURATE", v::SRC_ALPHA_SATURATE),
    ("FUNC_ADD", v::FUNC_ADD), ("FUNC_SUBTRACT", v::FUNC_SUBTRACT),
    ("FUNC_REVERSE_SUBTRACT", v::FUNC_REVERSE_SUBTRACT), ("MIN", v::MIN), ("MAX", v::MAX),
    ("NEVER", v::NEVER), ("LESS", v::LESS), ("EQUAL", v::EQUAL), ("LEQUAL", v::LEQUAL),
    ("GREATER", v::GREATER), ("NOTEQUAL", v::NOTEQUAL), ("GEQUAL", v::GEQUAL),
    ("ALWAYS", v::ALWAYS), ("FRONT", v::FRONT), ("BACK", v::BACK),
    ("FRONT_AND_BACK", v::FRONT_AND_BACK), ("CW", v::CW), ("CCW", v::CCW),
    ("ARRAY_BUFFER", v::ARRAY_BUFFER), ("ELEMENT_ARRAY_BUFFER", v::ELEMENT_ARRAY_BUFFER),
    ("STREAM_DRAW", v::STREAM_DRAW), ("STATIC_DRAW", v::STATIC_DRAW),
    ("DYNAMIC_DRAW", v::DYNAMIC_DRAW), ("BYTE", v::BYTE), ("UNSIGNED_BYTE", v::UNSIGNED_BYTE),
    ("SHORT", v::SHORT), ("UNSIGNED_SHORT", v::UNSIGNED_SHORT), ("INT", v::INT),
    ("UNSIGNED_INT", v::UNSIGNED_INT), ("FLOAT", v::FLOAT), ("TEXTURE0", v::TEXTURE0), ("TEXTURE_2D", v::TEXTURE_2D),
    ("TEXTURE_CUBE_MAP", v::TEXTURE_CUBE_MAP),
    ("TEXTURE_CUBE_MAP_POSITIVE_X", v::TEXTURE_CUBE_MAP_POSITIVE_X),
    ("TEXTURE_CUBE_MAP_NEGATIVE_X", v::TEXTURE_CUBE_MAP_NEGATIVE_X),
    ("TEXTURE_CUBE_MAP_POSITIVE_Y", v::TEXTURE_CUBE_MAP_POSITIVE_Y),
    ("TEXTURE_CUBE_MAP_NEGATIVE_Y", v::TEXTURE_CUBE_MAP_NEGATIVE_Y),
    ("TEXTURE_CUBE_MAP_POSITIVE_Z", v::TEXTURE_CUBE_MAP_POSITIVE_Z),
    ("TEXTURE_CUBE_MAP_NEGATIVE_Z", v::TEXTURE_CUBE_MAP_NEGATIVE_Z),
    ("RGBA", v::RGBA), ("RGB", v::RGB),
    ("LUMINANCE", v::LUMINANCE), ("ALPHA", v::ALPHA), ("LUMINANCE_ALPHA", v::LUMINANCE_ALPHA),
    ("DEPTH_COMPONENT", v::DEPTH_COMPONENT), ("DEPTH_COMPONENT16", v::DEPTH_COMPONENT16),
    ("STENCIL_INDEX8", v::STENCIL_INDEX8), ("FRAMEBUFFER", v::FRAMEBUFFER),
    ("RENDERBUFFER", v::RENDERBUFFER), ("COLOR_ATTACHMENT0", v::COLOR_ATTACHMENT0),
    ("DEPTH_ATTACHMENT", v::DEPTH_ATTACHMENT), ("STENCIL_ATTACHMENT", v::STENCIL_ATTACHMENT),
    ("FRAMEBUFFER_COMPLETE", v::FRAMEBUFFER_COMPLETE),
    ("FRAMEBUFFER_INCOMPLETE_ATTACHMENT", v::FRAMEBUFFER_INCOMPLETE_ATTACHMENT),
    ("FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT", v::FRAMEBUFFER_INCOMPLETE_MISSING_ATTACHMENT),
    ("FRAMEBUFFER_INCOMPLETE_DIMENSIONS", v::FRAMEBUFFER_INCOMPLETE_DIMENSIONS),
    ("FRAMEBUFFER_UNSUPPORTED", v::FRAMEBUFFER_UNSUPPORTED), ("NONE", v::NONE),
    ("TEXTURE_MAG_FILTER", v::TEXTURE_MAG_FILTER), ("TEXTURE_MIN_FILTER", v::TEXTURE_MIN_FILTER),
    ("TEXTURE_WRAP_S", v::TEXTURE_WRAP_S), ("TEXTURE_WRAP_T", v::TEXTURE_WRAP_T),
    ("NEAREST", v::NEAREST), ("LINEAR", v::LINEAR),
    ("NEAREST_MIPMAP_NEAREST", v::NEAREST_MIPMAP_NEAREST),
    ("LINEAR_MIPMAP_NEAREST", v::LINEAR_MIPMAP_NEAREST),
    ("NEAREST_MIPMAP_LINEAR", v::NEAREST_MIPMAP_LINEAR),
    ("LINEAR_MIPMAP_LINEAR", v::LINEAR_MIPMAP_LINEAR), ("REPEAT", v::REPEAT),
    ("CLAMP_TO_EDGE", v::CLAMP_TO_EDGE), ("MIRRORED_REPEAT", v::MIRRORED_REPEAT),
    ("COMPILE_STATUS", v::COMPILE_STATUS), ("LINK_STATUS", v::LINK_STATUS),
    ("VALIDATE_STATUS", v::VALIDATE_STATUS), ("DELETE_STATUS", v::DELETE_STATUS),
    ("SHADER_TYPE", v::SHADER_TYPE), ("ACTIVE_UNIFORMS", v::ACTIVE_UNIFORMS),
    ("ACTIVE_ATTRIBUTES", v::ACTIVE_ATTRIBUTES), ("VERTEX_SHADER", v::VERTEX_SHADER),
    ("FRAGMENT_SHADER", v::FRAGMENT_SHADER), ("INFO_LOG_LENGTH", v::INFO_LOG_LENGTH),
    ("CURRENT_PROGRAM", v::CURRENT_PROGRAM), ("MAX_TEXTURE_SIZE", v::MAX_TEXTURE_SIZE),
    ("MAX_VIEWPORT_DIMS", v::MAX_VIEWPORT_DIMS), ("MAX_VERTEX_ATTRIBS", v::MAX_VERTEX_ATTRIBS),
    ("MAX_TEXTURE_IMAGE_UNITS", v::MAX_TEXTURE_IMAGE_UNITS),
    ("MAX_COMBINED_TEXTURE_IMAGE_UNITS", v::MAX_COMBINED_TEXTURE_IMAGE_UNITS),
    ("MAX_VARYING_VECTORS", v::MAX_VARYING_VECTORS),
    ("MAX_FRAGMENT_UNIFORM_VECTORS", v::MAX_FRAGMENT_UNIFORM_VECTORS),
    ("MAX_VERTEX_UNIFORM_VECTORS", v::MAX_VERTEX_UNIFORM_VECTORS),
    ("MAX_CUBE_MAP_TEXTURE_SIZE", v::MAX_CUBE_MAP_TEXTURE_SIZE),
    ("MAX_RENDERBUFFER_SIZE", v::MAX_RENDERBUFFER_SIZE),
    ("ALIASED_LINE_WIDTH_RANGE", v::ALIASED_LINE_WIDTH_RANGE),
    ("ALIASED_POINT_SIZE_RANGE", v::ALIASED_POINT_SIZE_RANGE),
    ("VERSION", v::VERSION), ("VENDOR", v::VENDOR), ("RENDERER", v::RENDERER),
    ("SHADING_LANGUAGE_VERSION", v::SHADING_LANGUAGE_VERSION), ("DEPTH_BITS", v::DEPTH_BITS),
    ("STENCIL_BITS", v::STENCIL_BITS), ("RED_BITS", v::RED_BITS), ("GREEN_BITS", v::GREEN_BITS),
    ("BLUE_BITS", v::BLUE_BITS), ("ALPHA_BITS", v::ALPHA_BITS), ("VIEWPORT", v::VIEWPORT),
    ("SCISSOR_BOX", v::SCISSOR_BOX), ("ARRAY_BUFFER_BINDING", v::ARRAY_BUFFER_BINDING),
    ("ELEMENT_ARRAY_BUFFER_BINDING", v::ELEMENT_ARRAY_BUFFER_BINDING),
    ("FRAMEBUFFER_BINDING", v::FRAMEBUFFER_BINDING),
    ("RENDERBUFFER_BINDING", v::RENDERBUFFER_BINDING),
    ("TEXTURE_BINDING_2D", v::TEXTURE_BINDING_2D),
    ("TEXTURE_BINDING_CUBE_MAP", v::TEXTURE_BINDING_CUBE_MAP),
    ("VERTEX_ARRAY_BINDING", v::VERTEX_ARRAY_BINDING),
    ("COLOR_CLEAR_VALUE", v::COLOR_CLEAR_VALUE), ("DEPTH_CLEAR_VALUE", v::DEPTH_CLEAR_VALUE),
    ("STENCIL_CLEAR_VALUE", v::STENCIL_CLEAR_VALUE), ("BLEND", v::BLEND),
    ("DEPTH_TEST", v::DEPTH_TEST), ("CULL_FACE", v::CULL_FACE),
    ("SCISSOR_TEST", v::SCISSOR_TEST), ("STENCIL_TEST", v::STENCIL_TEST),
    ("DITHER", v::DITHER), ("POLYGON_OFFSET_FILL", v::POLYGON_OFFSET_FILL),
    ("SAMPLE_ALPHA_TO_COVERAGE", v::SAMPLE_ALPHA_TO_COVERAGE),
    ("SAMPLE_COVERAGE", v::SAMPLE_COVERAGE), ("UNPACK_FLIP_Y_WEBGL", v::UNPACK_FLIP_Y_WEBGL),
    ("UNPACK_PREMULTIPLY_ALPHA_WEBGL", v::UNPACK_PREMULTIPLY_ALPHA_WEBGL),
    ("UNPACK_ALIGNMENT", v::UNPACK_ALIGNMENT), ("PACK_ALIGNMENT", v::PACK_ALIGNMENT),
    ("UNMASKED_VENDOR_WEBGL", 0x9245), ("UNMASKED_RENDERER_WEBGL", 0x9246),
    ("MAX_CLIENT_WAIT_TIMEOUT_WEBGL", 0x9247),
];

fn object_id(it: &mut Interp, value: &Value, kind: &str) -> u32 {
    if value.is_nullish() {
        return 0;
    }
    let k = it.get_member(value.clone(), "__veyra_gl_kind").ok();
    let id = it.get_member(value.clone(), "__veyra_gl_id").ok();
    let kind_ok = matches!(k, Some(Value::String(ref s)) if s.as_ref() == kind);
    match (kind_ok, id) {
        (true, Some(Value::Number(n))) => n.max(0.0) as u32,
        _ => 0,
    }
}

fn handle(it: &mut Interp, kind: &str, id: u32) -> Value {
    let obj = it.object();
    if let Some(o) = obj.as_object() {
        define(o, "__veyra_gl_kind", Value::string(kind));
        define(o, "__veyra_gl_id", Value::Number(id as f64));
    }
    obj
}

fn uniform_location(it: &mut Interp, program: u32, slot: usize) -> Value {
    let obj = it.object();
    if let Some(o) = obj.as_object() {
        define(o, "__veyra_gl_kind", Value::string("uniform"));
        define(o, "__veyra_gl_program", Value::Number(program as f64));
        define(o, "__veyra_gl_slot", Value::Number(slot as f64));
    }
    obj
}

fn location_of(it: &mut Interp, value: &Value) -> Option<(u32, usize)> {
    if value.is_nullish() {
        return None;
    }
    let p = it.get_member(value.clone(), "__veyra_gl_program").ok()?;
    let s = it.get_member(value.clone(), "__veyra_gl_slot").ok()?;
    match (p, s) {
        (Value::Number(p), Value::Number(s)) if p >= 0.0 && s >= 0.0 => Some((p as u32, s as usize)),
        _ => None,
    }
}

fn num(value: &Value) -> f64 {
    value.to_number()
}

fn number_arg(args: &[Value], i: usize) -> f64 {
    num(&arg(args, i))
}

fn bool_arg(args: &[Value], i: usize) -> bool {
    arg(args, i).truthy()
}

fn values_of(value: &Value) -> Vec<f32> {
    array_values(value)
        .map(|v| v.iter().map(|x| x.to_number() as f32).collect())
        .unwrap_or_default()
}

fn attr_bool(it: &mut Interp, attrs: &Value, name: &str, default: bool) -> bool {
    if attrs.is_nullish() {
        return default;
    }
    match it.get_member(attrs.clone(), name) {
        Ok(Value::Bool(b)) => b,
        Ok(Value::Number(n)) => n != 0.0,
        Ok(Value::Undefined) | Ok(Value::Null) => default,
        _ => default,
    }
}

pub fn make_webgl_context(
    it: &mut Interp,
    state: &Rc<RefCell<DomState>>,
    node: veyra_dom::NodeId,
    attrs: &Value,
    webgl2: bool,
) -> Value {
    if let Some(cached) = state.borrow().canvas_contexts.get(&node).cloned() {
        return cached;
    }
    let (width, height) = {
        let s = state.borrow();
        let w = s.doc.attr(node, "width").and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(300).max(1);
        let h = s.doc.attr(node, "height").and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(150).max(1);
        (w, h)
    };
    let alpha = attr_bool(it, attrs, "alpha", true);
    let depth = attr_bool(it, attrs, "depth", true);
    let stencil = attr_bool(it, attrs, "stencil", false);
    let gl = match WebGLState::new(width, height, alpha, depth, stencil) {
        Ok(mut gl) => {
            gl.webgl2 = webgl2;
            Rc::new(RefCell::new(gl))
        }
        Err(_) => return Value::Null,
    };
    let obj = it.object();
    let Some(o) = obj.as_object().cloned() else { return Value::Null };
    define(&o, "__contextType", Value::string(if webgl2 { "webgl2" } else { "webgl" }));
    for (name, value) in CONSTANTS {
        define(&o, name, Value::Number(*value as f64));
    }
    // Every WebGL 1 enum, so `gl.UNPACK_COLORSPACE_CONVERSION_WEBGL` and the
    // rest are numbers rather than `undefined`.
    for (name, value) in crate::webgl_constants::WEBGL1 {
        define(&o, name, Value::Number(*value));
    }
    if webgl2 {
        for (name, value) in crate::webgl_constants::WEBGL2_ONLY {
            define(&o, name, Value::Number(*value));
        }
    }
    define(&o, "canvas", wrap(it, state, node));
    define(&o, "drawingBufferWidth", Value::Number(width as f64));
    define(&o, "drawingBufferHeight", Value::Number(height as f64));

    let gl2 = gl.clone();
    let resize_state = state.clone();
    define(&o, "__resize", it.native("__resize", 2, move |it, _, args| {
        let w = number_arg(&args, 0).max(1.0) as u32;
        let h = number_arg(&args, 1).max(1.0) as u32;
        gl2.borrow_mut().resize(w, h);
        let pixels = gl2.borrow().canvas_pixels();
        let (dw, dh) = (gl2.borrow().drawing_buffer_width(), gl2.borrow().drawing_buffer_height());
        sync_canvas(&resize_state, node, dw, dh, pixels);
        let _ = it;
        Ok(Value::Undefined)
    }));

    let methods: Vec<&'static str> = if webgl2 {
        METHODS.iter().chain(METHODS2.iter()).copied().collect()
    } else {
        METHODS.to_vec()
    };
    for name in methods {
        let gl = gl.clone();
        let state = state.clone();
        define(&o, name, it.native(name, 0, move |it, _, args| {
            let before = gl.borrow().error_count().0;
            let r = call_gl(it, &gl, &state, node, name, &args);
            if std::env::var_os("VEYRA_GL_DEBUG").is_some() {
                let (count, after) = gl.borrow().error_count();
                if count != before {
                    let shown: Vec<String> = args.iter().map(|a| match a {
                        Value::Number(n) => format!("{n}"),
                        other => format!("<{}>", other.type_of()),
                    }).collect();
                    eprintln!("VEYRA-GL error 0x{after:x} from {name}({})", shown.join(", "));
                }
            }
            r
        }));
    }
    // These are accessors rather than fixed numbers so a canvas resize is
    // visible immediately, like the real drawing buffer.
    let glw = gl.clone();
    define_accessor(&o, "drawingBufferWidth", Some(it.native("drawingBufferWidth", 0, move |_, _, _| {
        Ok(Value::Number(glw.borrow().drawing_buffer_width() as f64))
    })), None, false);
    let glh = gl.clone();
    define_accessor(&o, "drawingBufferHeight", Some(it.native("drawingBufferHeight", 0, move |_, _, _| {
        Ok(Value::Number(glh.borrow().drawing_buffer_height() as f64))
    })), None, false);

    let pixels = gl.borrow().canvas_pixels();
    sync_canvas(state, node, width, height, pixels);
    let mut st = state.borrow_mut();
    st.canvas_contexts.insert(node, obj.clone());
    st.canvas_context_types.insert(node, if webgl2 { "webgl2".into() } else { "webgl".into() });
    drop(st);
    obj
}

fn sync_canvas(state: &Rc<RefCell<DomState>>, node: veyra_dom::NodeId, width: u32, height: u32, pixels: Vec<u8>) {
    let image = veyra_paint::images::Image::from_rgba(width as usize, height as usize, pixels);
    let mut st = state.borrow_mut();
    st.canvas_images.insert(node, std::sync::Arc::new(image));
    st.dirty = true;
    st.mutation_seq = st.mutation_seq.wrapping_add(1);
    st.geom_epoch = st.geom_epoch.wrapping_add(1);
    st.layout_full = true;
}

/// A draw changed the canvas: repaint it, reading the frame back lazily
/// (`DomState::flush_gl_canvases`). Drawing changes no layout, so neither the
/// mutation nor the geometry counters move.
fn sync_gl(state: &Rc<RefCell<DomState>>, node: veyra_dom::NodeId, gl: &Rc<RefCell<WebGLState>>) {
    let mut st = state.borrow_mut();
    st.gl_canvases.entry(node).or_insert_with(|| gl.clone());
    st.gl_pending.insert(node);
    st.dirty = true;
}

fn call_gl(
    it: &mut Interp,
    gl: &Rc<RefCell<WebGLState>>,
    state: &Rc<RefCell<DomState>>,
    node: veyra_dom::NodeId,
    name: &str,
    args: &[Value],
) -> Result<Value, JsError> {
    let id = |it: &mut Interp, i: usize, kind: &str| object_id(it, &arg(args, i), kind);
    if METHODS2.contains(&name) {
        return webgl2_call(it, gl, name, args);
    }
    match name {
        "getError" => Ok(Value::Number(gl.borrow_mut().get_error() as f64)),
        "isContextLost" => Ok(Value::Bool(gl.borrow().is_lost())),
        "getContextAttributes" => {
            let (alpha, antialias, depth, stencil) = gl.borrow().context_attributes();
            let o = it.object();
            if let Some(r) = o.as_object() {
                define(r, "alpha", Value::Bool(alpha));
                define(r, "antialias", Value::Bool(antialias));
                define(r, "depth", Value::Bool(depth));
                define(r, "stencil", Value::Bool(stencil));
                define(r, "premultipliedAlpha", Value::Bool(false));
                define(r, "preserveDrawingBuffer", Value::Bool(false));
                define(r, "failIfMajorPerformanceCaveat", Value::Bool(false));
            }
            Ok(o)
        }
        "getSupportedExtensions" => {
            let names = ["WEBGL_lose_context", "WEBGL_debug_renderer_info", "OES_element_index_uint"];
            Ok(it.array_from(names.iter().map(|s| Value::string(*s)).collect()))
        }
        "getShaderPrecisionFormat" => {
            let o = it.object();
            if let Some(r) = o.as_object() {
                define(r, "rangeMin", Value::Number(127.0));
                define(r, "rangeMax", Value::Number(127.0));
                define(r, "precision", Value::Number(23.0));
            }
            Ok(o)
        }
        "makeCurrent" | "flush" | "finish" | "validateProgram" | "lineWidth" | "polygonOffset" | "sampleCoverage" | "bindAttribLocation" => Ok(Value::Undefined),

        "createBuffer" => Ok(handle(it, "buffer", gl.borrow_mut().create_buffer())),
        "deleteBuffer" => {
            gl.borrow_mut().delete_buffer(id(it, 0, "buffer"));
            Ok(Value::Undefined)
        }
        "bindBuffer" => {
            gl.borrow_mut().bind_buffer(number_arg(args, 0) as u32, id(it, 1, "buffer"));
            Ok(Value::Undefined)
        }
        "bufferData" => {
            let target = number_arg(args, 0) as u32;
            let data = arg(args, 1);
            let bytes = typed::buffer_source_bytes(&data).unwrap_or_else(|| {
                let n = num(&data).max(0.0) as usize;
                vec![0; n]
            });
            gl.borrow_mut().buffer_data(target, &bytes, number_arg(args, 2) as u32);
            Ok(Value::Undefined)
        }
        "bufferSubData" => {
            let target = number_arg(args, 0) as u32;
            let offset = number_arg(args, 1) as i64;
            let bytes = typed::buffer_source_bytes(&arg(args, 2)).unwrap_or_default();
            gl.borrow_mut().buffer_sub_data(target, offset, &bytes);
            Ok(Value::Undefined)
        }
        "createVertexArray" => Ok(handle(it, "vertex_array", gl.borrow_mut().create_vertex_array())),
        "deleteVertexArray" => {
            gl.borrow_mut().delete_vertex_array(id(it, 0, "vertex_array"));
            Ok(Value::Undefined)
        }
        "bindVertexArray" => {
            gl.borrow_mut().bind_vertex_array(id(it, 0, "vertex_array"));
            Ok(Value::Undefined)
        }
        "isVertexArray" => Ok(Value::Bool(gl.borrow().is_vertex_array(id(it, 0, "vertex_array")))),
        "createTexture" => Ok(handle(it, "texture", gl.borrow_mut().create_texture())),
        "deleteTexture" => {
            gl.borrow_mut().delete_texture(id(it, 0, "texture"));
            Ok(Value::Undefined)
        }
        "bindTexture" => {
            gl.borrow_mut().bind_texture(number_arg(args, 0) as u32, id(it, 1, "texture"));
            Ok(Value::Undefined)
        }
        "activeTexture" => {
            let unit = number_arg(args, 0) as u32;
            gl.borrow_mut().active_texture(unit.saturating_sub(v::TEXTURE0));
            Ok(Value::Undefined)
        }
        "texParameteri" | "texParameterf" => {
            gl.borrow_mut().tex_parameteri(number_arg(args, 0) as u32, number_arg(args, 1) as u32, number_arg(args, 2) as i32);
            Ok(Value::Undefined)
        }
        "texImage2D" => {
            let target = number_arg(args, 0) as u32;
            let level = number_arg(args, 1) as i32;
            if args.len() >= 9 {
                let width = number_arg(args, 3) as i32;
                let height = number_arg(args, 4) as i32;
                let format = number_arg(args, 6) as u32;
                let ty = number_arg(args, 7) as u32;
                let pixels = typed::buffer_source_bytes(&arg(args, 8));
                gl.borrow_mut().tex_image_2d(target, level, number_arg(args, 2) as u32, width, height, format, ty, pixels.as_deref());
            } else if args.len() >= 6 {
                let format = number_arg(args, 3) as u32;
                let ty = number_arg(args, 4) as u32;
                let source = arg(args, 5);
                let (w, h, pixels) = image_source(it, state, &source);
                gl.borrow_mut().tex_image_2d(target, level, number_arg(args, 2) as u32, w, h, format, ty, pixels.as_deref());
            } else {
                gl.borrow_mut().record_error(v::INVALID_VALUE);
            }
            Ok(Value::Undefined)
        }
        "texSubImage2D" => {
            let target = number_arg(args, 0) as u32;
            let level = number_arg(args, 1) as i32;
            let (x, y, w, h, format, ty, pixels) = if args.len() >= 9 {
                (
                    number_arg(args, 2) as i32,
                    number_arg(args, 3) as i32,
                    number_arg(args, 4) as i32,
                    number_arg(args, 5) as i32,
                    number_arg(args, 6) as u32,
                    number_arg(args, 7) as u32,
                    typed::buffer_source_bytes(&arg(args, 8)),
                )
            } else if args.len() >= 7 {
                let source = arg(args, 6);
                let (w, h, pixels) = image_source(it, state, &source);
                (number_arg(args, 2) as i32, number_arg(args, 3) as i32, w, h, number_arg(args, 4) as u32, number_arg(args, 5) as u32, pixels)
            } else {
                gl.borrow_mut().record_error(v::INVALID_VALUE);
                return Ok(Value::Undefined);
            };
            gl.borrow_mut().tex_sub_image_2d(target, level, x, y, w, h, format, ty, pixels.as_deref());
            Ok(Value::Undefined)
        }
        "generateMipmap" => {
            gl.borrow_mut().generate_mipmap(number_arg(args, 0) as u32);
            Ok(Value::Undefined)
        }
        "createRenderbuffer" => Ok(handle(it, "renderbuffer", gl.borrow_mut().create_renderbuffer())),
        "deleteRenderbuffer" => Ok(Value::Undefined),
        "bindRenderbuffer" => {
            gl.borrow_mut().bind_renderbuffer(number_arg(args, 0) as u32, id(it, 1, "renderbuffer"));
            Ok(Value::Undefined)
        }
        "renderbufferStorage" => {
            gl.borrow_mut().renderbuffer_storage(number_arg(args, 0) as u32, number_arg(args, 1) as u32, number_arg(args, 2) as i32, number_arg(args, 3) as i32);
            Ok(Value::Undefined)
        }
        "createFramebuffer" => Ok(handle(it, "framebuffer", gl.borrow_mut().create_framebuffer())),
        "deleteFramebuffer" => {
            gl.borrow_mut().delete_framebuffer(id(it, 0, "framebuffer"));
            Ok(Value::Undefined)
        }
        "bindFramebuffer" => {
            gl.borrow_mut().bind_framebuffer(number_arg(args, 0) as u32, id(it, 1, "framebuffer"));
            Ok(Value::Undefined)
        }
        "framebufferTexture2D" => {
            gl.borrow_mut().framebuffer_texture_2d(
                number_arg(args, 0) as u32, number_arg(args, 1) as u32, number_arg(args, 2) as u32,
                id(it, 3, "texture"), number_arg(args, 4) as i32,
            );
            Ok(Value::Undefined)
        }
        "framebufferRenderbuffer" => {
            gl.borrow_mut().framebuffer_renderbuffer(
                number_arg(args, 0) as u32, number_arg(args, 1) as u32, number_arg(args, 2) as u32,
                id(it, 3, "renderbuffer"),
            );
            Ok(Value::Undefined)
        }
        "checkFramebufferStatus" => Ok(Value::Number(gl.borrow_mut().check_framebuffer_status(number_arg(args, 0) as u32) as f64)),
        "readPixels" => {
            let x = number_arg(args, 0) as i32;
            let y = number_arg(args, 1) as i32;
            let w = number_arg(args, 2) as i32;
            let h = number_arg(args, 3) as i32;
            let format = number_arg(args, 4) as u32;
            let ty = number_arg(args, 5) as u32;
            if ty != v::UNSIGNED_BYTE || (format != v::RGBA && format != v::RGB) {
                gl.borrow_mut().record_error(v::INVALID_ENUM);
                return Ok(Value::Undefined);
            }
            match gl.borrow().read_pixels(x, y, w, h) {
                Some(rgba) => {
                    let mut out = Vec::with_capacity((w * h * 3) as usize);
                    for row in 0..h.max(1) {
                        let src_row = (h - 1 - row) as usize;
                        for col in 0..w.max(1) as usize {
                            let at = (src_row * w.max(1) as usize + col) * 4;
                            if at + 4 <= rgba.len() {
                                out.extend_from_slice(&rgba[at..at + 4]);
                                if format == v::RGB {
                                    out.pop();
                                }
                            }
                        }
                    }
                    write_pixels(&arg(args, 6), &out);
                }
                None => gl.borrow_mut().record_error(v::INVALID_OPERATION),
            }
            Ok(Value::Undefined)
        }
        _ => shader_call(it, gl, state, node, name, args),
    }
}

fn image_source(
    it: &mut Interp,
    state: &Rc<RefCell<DomState>>,
    value: &Value,
) -> (i32, i32, Option<Vec<u8>>) {
    if value.is_nullish() {
        return (0, 0, None);
    }
    // Canvas and <img> sources carry their pixels in DomState rather than on
    // the JS object; ImageData still takes the width/height/data path below.
    if let Ok(Value::Number(node)) = it.get_member(value.clone(), "__node") {
        let node = veyra_dom::NodeId(node as u32);
        state.borrow_mut().flush_gl_canvases();
        let s = state.borrow();
        if let Some(img) = s.canvas_images.get(&node) {
            return (img.width as i32, img.height as i32, Some(img.pixels.clone()));
        }
        if let Some(src) = s.doc.attr(node, "src") {
            let url = s.resolve(&src);
            if let Some(img) = s.images.get(&url) {
                return (img.width as i32, img.height as i32, Some(img.pixels.clone()));
            }
        }
    }
    let w = it.get_member(value.clone(), "width").ok().map(|v| v.to_number() as i32).unwrap_or(0);
    let h = it.get_member(value.clone(), "height").ok().map(|v| v.to_number() as i32).unwrap_or(0);
    let data = it.get_member(value.clone(), "data").ok();
    let bytes = data.and_then(|v| typed::buffer_source_bytes(&v));
    (w, h, bytes)
}

fn webgl2_call(it: &mut Interp, gl: &Rc<RefCell<WebGLState>>, name: &str, args: &[Value]) -> Result<Value, JsError> {
    let n = |i: usize| number_arg(args, i);
    // WebGL 2 features the wgpu backend cannot represent.  Refuse them with a
    // real GL error instead of accepting a call that does nothing.
    if matches!(
        name,
        "texSubImage3D"
            | "copyTexSubImage3D"
            | "compressedTexImage2D"
            | "compressedTexImage3D"
            | "compressedTexSubImage2D"
            | "compressedTexSubImage3D"
            | "framebufferTextureLayer"
            | "blitFramebuffer"
    ) {
        gl.borrow_mut().record_error(v::INVALID_OPERATION);
        return Ok(Value::Undefined);
    }
    match name {
        "texStorage2D" => gl.borrow_mut().tex_storage_2d(n(0) as u32, n(1) as i32, n(2) as u32, n(3) as i32, n(4) as i32),
        "texStorage3D" => gl.borrow_mut().tex_storage_3d(
            n(0) as u32, n(1) as i32, n(2) as u32, n(3) as i32, n(4) as i32, n(5) as i32,
        ),
        "texImage3D" => {
            if n(6) != 0.0 {
                gl.borrow_mut().record_error(v::INVALID_VALUE);
                return Ok(Value::Undefined);
            }
            let pixels = typed::buffer_source_bytes(&arg(args, 9));
            gl.borrow_mut().tex_image_3d(
                n(0) as u32,
                n(1) as i32,
                n(2) as u32,
                n(3) as i32,
                n(4) as i32,
                n(5) as i32,
                n(7) as u32,
                n(8) as u32,
                pixels.as_deref(),
            );
        }
        "renderbufferStorageMultisample" => {
            let samples = n(1) as i32;
            if samples > 1 {
                // wgpu can allocate a multisampled texture, but the render
                // path has no resolve/blit step; accepting it would read an
                // unresolved target.
                gl.borrow_mut().record_error(v::INVALID_OPERATION);
            } else {
                gl.borrow_mut().renderbuffer_storage(n(0) as u32, n(2) as u32, n(3) as i32, n(4) as i32);
            }
        }
        "vertexAttribIPointer" => gl.borrow_mut().vertex_attrib_pointer(
            n(0).max(0.0) as u32, n(1) as i32, n(2) as u32, false, n(3) as i32, n(4) as i64,
        ),
        "vertexAttribDivisor" => gl.borrow_mut().vertex_attrib_divisor(n(0).max(0.0) as u32, n(1).max(0.0) as u32),
        "drawArraysInstanced" => gl.borrow_mut().draw_arrays_instanced(n(0) as u32, n(1) as i32, n(2) as i32, n(3) as i32),
        "drawElementsInstanced" => gl.borrow_mut().draw_elements_instanced(n(0) as u32, n(1) as i32, n(2) as u32, n(3) as i64, n(4) as i32),
        "drawRangeElements" => gl.borrow_mut().draw_elements(n(0) as u32, n(3) as i32, n(4) as u32, n(5) as i64),
        "uniform1ui" | "uniform2ui" | "uniform3ui" | "uniform4ui" => {
            if let Some((p, s)) = location_of(it, &arg(args, 0)) {
                let count = (name.as_bytes()[7] - b'0') as usize;
                let vals: Vec<f32> = (1..=count).map(|i| n(i) as f32).collect();
                gl.borrow_mut().set_uniform(p, s, &vals);
            }
        }
        "uniform1uiv" | "uniform2uiv" | "uniform3uiv" | "uniform4uiv" => {
            if let Some((p, s)) = location_of(it, &arg(args, 0)) {
                let vals = values_of(&arg(args, 1));
                gl.borrow_mut().set_uniform(p, s, &vals);
            }
        }
        "clearBufferfv" | "clearBufferiv" | "clearBufferuiv" | "clearBufferfi" => {
            // COLOR (0x1800), DEPTH (0x1801), DEPTH_STENCIL (0x84F9).
            let buffer = n(0) as u32;
            let mut g = gl.borrow_mut();
            match buffer {
                0x1800 => {
                    let v = values_of(&arg(args, 2));
                    let saved = g.clear_color_values();
                    g.clear_color(
                        v.first().copied().unwrap_or(0.0),
                        v.get(1).copied().unwrap_or(0.0),
                        v.get(2).copied().unwrap_or(0.0),
                        v.get(3).copied().unwrap_or(0.0),
                    );
                    g.clear(v::COLOR_BUFFER_BIT);
                    g.clear_color(saved[0], saved[1], saved[2], saved[3]);
                }
                0x1801 | 0x84F9 => {
                    let depth = if name == "clearBufferfi" { n(2) as f32 } else { values_of(&arg(args, 2)).first().copied().unwrap_or(1.0) };
                    let saved = g.clear_depth_value();
                    g.clear_depth(depth);
                    g.clear(v::DEPTH_BUFFER_BIT);
                    g.clear_depth(saved);
                }
                _ => g.record_error(v::INVALID_ENUM),
            }
        }
        "drawBuffers" => {
            let buffers = array_values(&arg(args, 0)).unwrap_or_default();
            let values: Vec<u32> = buffers.iter().map(|v| v.to_number() as u32).collect();
            if values.is_empty() {
                gl.borrow_mut().record_error(v::INVALID_VALUE);
            } else if values.len() > 1 {
                // Only COLOR_ATTACHMENT0 exists on the framebuffer model.
                gl.borrow_mut().record_error(v::INVALID_OPERATION);
            } else if !matches!(values[0], v::COLOR_ATTACHMENT0 | v::BACK | v::NONE) {
                gl.borrow_mut().record_error(v::INVALID_ENUM);
            }
        }
        "readBuffer" => {
            let mode = n(0) as u32;
            if !matches!(mode, v::COLOR_ATTACHMENT0 | v::BACK | v::NONE) {
                gl.borrow_mut().record_error(v::INVALID_OPERATION);
            }
        }
        "uniformMatrix2x3fv" | "uniformMatrix3x2fv" | "uniformMatrix2x4fv" | "uniformMatrix4x2fv" | "uniformMatrix3x4fv" | "uniformMatrix4x3fv" => {
            // The uniform translator stores square matrices only; accepting a
            // non-square setter would leave the shader uniform unchanged.
            gl.borrow_mut().record_error(v::INVALID_OPERATION);
        }
        "getBufferSubData" => {
            let target = n(0) as u32;
            let offset = n(1) as i64;
            let dst = arg(args, 2);
            let dst_offset = if args.len() > 3 { n(3).max(0.0) as usize } else { 0 };
            let size = if args.len() > 4 {
                n(4).max(0.0) as i64
            } else {
                typed::view_of(&dst)
                    .map(|v| (v.bytes.borrow().bytes.len().saturating_sub(v.offset + dst_offset)) as i64)
                    .unwrap_or(0)
            };
            let bytes = gl.borrow().buffer_range(target, offset, size);
            match bytes {
                Ok(bytes) => write_pixels_at(&dst, dst_offset, &bytes),
                Err(code) => gl.borrow_mut().record_error(code),
            }
        }
        "copyBufferSubData" => {
            gl.borrow_mut().copy_buffer_sub_data(
                n(0) as u32, n(1) as u32, n(2) as i64, n(3) as i64, n(4) as i64,
            );
        }
        "bindBufferBase" | "bindBufferRange" => {
            // Uniform and transform-feedback buffer binding is not backed by
            // the shader translator; a call must not look successful.
            gl.borrow_mut().record_error(v::INVALID_OPERATION);
        }
        "getUniformBlockIndex" => return Ok(Value::Number(4294967295.0)),
        "uniformBlockBinding" | "getActiveUniformBlockParameter" | "getActiveUniformBlockName" => {
            gl.borrow_mut().record_error(v::INVALID_OPERATION);
        }
        "getUniformIndices" | "getActiveUniforms" => {
            gl.borrow_mut().record_error(v::INVALID_OPERATION);
            return Ok(Value::Null);
        }
        "getInternalformatParameter" => {
            let target = n(0) as u32;
            let internal = n(1) as u32;
            let pname = n(2) as u32;
            if target != v::TEXTURE_2D || pname != 0x80A9 {
                gl.borrow_mut().record_error(v::INVALID_ENUM);
            } else if matches!(internal, v::RGBA | v::RGB | v::LUMINANCE | v::ALPHA | v::LUMINANCE_ALPHA | 0x8051 | 0x8058 | 0x8C43) {
                // Single-sample storage is the only real renderbuffer path.
                return Ok(it.array_from(vec![Value::Number(1.0)]));
            } else {
                gl.borrow_mut().record_error(v::INVALID_ENUM);
            }
        }
        "fenceSync" => return Ok(handle(it, "sync", 1)),
        "clientWaitSync" | "waitSync" | "getSyncParameter" => {
            gl.borrow_mut().record_error(v::INVALID_OPERATION);
            return Ok(Value::Number(0.0));
        }
        "isSync" => return Ok(Value::Bool(object_id(it, &arg(args, 0), "sync") != 0)),
        "createSampler" => return Ok(handle(it, "sampler", gl.borrow_mut().create_sampler())),
        "deleteSampler" => {
            gl.borrow_mut().delete_sampler(object_id(it, &arg(args, 0), "sampler"));
        }
        "bindSampler" => {
            gl.borrow_mut().bind_sampler(n(0).max(0.0) as u32, object_id(it, &arg(args, 1), "sampler"));
        }
        "samplerParameteri" | "samplerParameterf" => {
            let sampler = object_id(it, &arg(args, 0), "sampler");
            if name == "samplerParameterf" {
                gl.borrow_mut().sampler_parameterf(sampler, n(1) as u32, n(2) as f32);
            } else {
                gl.borrow_mut().sampler_parameteri(sampler, n(1) as u32, n(2) as i32);
            }
        }
        "isSampler" => return Ok(Value::Bool(gl.borrow().is_sampler(object_id(it, &arg(args, 0), "sampler")))),
        "createQuery" => return Ok(handle(it, "query", 1)),
        "deleteQuery" => {}
        "beginQuery" | "endQuery" | "getQuery" | "getQueryParameter" => {
            // The backend has no GPU query pool; accepting and later returning
            // zero would be a lie.
            gl.borrow_mut().record_error(v::INVALID_OPERATION);
            if name == "getQuery" {
                return Ok(Value::Null);
            }
        }
        "isQuery" => return Ok(Value::Bool(object_id(it, &arg(args, 0), "query") != 0)),
        "createTransformFeedback" => return Ok(handle(it, "transform_feedback", 1)),
        "deleteTransformFeedback" => {}
        "bindTransformFeedback" | "beginTransformFeedback" | "endTransformFeedback" | "pauseTransformFeedback" | "resumeTransformFeedback" | "transformFeedbackVaryings" => {
            gl.borrow_mut().record_error(v::INVALID_OPERATION);
        }
        "getTransformFeedbackVarying" => {
            gl.borrow_mut().record_error(v::INVALID_OPERATION);
            return Ok(Value::Null);
        }
        "isTransformFeedback" => return Ok(Value::Bool(object_id(it, &arg(args, 0), "transform_feedback") != 0)),
        "getFragDataLocation" => {
            // Fragment outputs are not tracked; MRT is not supported.
            gl.borrow_mut().record_error(v::INVALID_OPERATION);
            return Ok(Value::Number(-1.0));
        }
        "invalidateFramebuffer" | "invalidateSubFramebuffer" => {
            // Invalidation is only a performance hint; validate the enums but
            // otherwise leave the contents alone.
            if n(0) as u32 != v::FRAMEBUFFER {
                gl.borrow_mut().record_error(v::INVALID_ENUM);
            }
        }
        "getIndexedParameter" => {
            gl.borrow_mut().record_error(v::INVALID_OPERATION);
            return Ok(Value::Null);
        }
        "makeXRCompatible" => {
            let (p, d) = it.new_promise();
            it.resolve_promise(&d, Value::Undefined);
            return Ok(p);
        }
        _ => {}
    }
    Ok(Value::Undefined)
}

fn shader_call(
    it: &mut Interp,
    gl: &Rc<RefCell<WebGLState>>,
    state: &Rc<RefCell<DomState>>,
    node: veyra_dom::NodeId,
    name: &str,
    args: &[Value],
) -> Result<Value, JsError> {
    let shader_id = |it: &mut Interp| object_id(it, &arg(args, 0), "shader");
    let program_id = |it: &mut Interp| object_id(it, &arg(args, 0), "program");
    match name {
        "createShader" => Ok(handle(it, "shader", gl.borrow_mut().create_shader(number_arg(args, 0) as u32))),
        "deleteShader" => { gl.borrow_mut().delete_shader(shader_id(it)); Ok(Value::Undefined) }
        "shaderSource" => {
            let id = shader_id(it);
            let source = it.to_string(&arg(args, 1))?;
            gl.borrow_mut().shader_source(id, source);
            Ok(Value::Undefined)
        }
        "compileShader" => { gl.borrow_mut().compile_shader(shader_id(it)); Ok(Value::Undefined) }
        "getShaderParameter" => {
            let id = shader_id(it);
            let pname = number_arg(args, 1) as u32;
            let g = gl.borrow();
            match pname {
                v::SHADER_TYPE => Ok(Value::Number(g.shader_type(id) as f64)),
                _ => Ok(Value::Bool(g.shader_parameter(id, pname))),
            }
        }
        "getShaderInfoLog" => Ok(Value::string(gl.borrow().get_shader_log(shader_id(it)))),
        "getShaderSource" => Ok(Value::string(gl.borrow().get_shader_source(shader_id(it)))),
        "getShaderType" => Ok(Value::Number(gl.borrow().shader_type(shader_id(it)) as f64)),
        "getAttachedShaders" => {
            let p = program_id(it);
            let g = gl.borrow();
            let (vs, fs) = g.attached_shaders(p);
            let mut out = Vec::new();
            if vs != 0 { out.push(handle(it, "shader", vs)); }
            if fs != 0 { out.push(handle(it, "shader", fs)); }
            let _ = g;
            Ok(it.array_from(out))
        }
        "createProgram" => Ok(handle(it, "program", gl.borrow_mut().create_program())),
        "deleteProgram" => { gl.borrow_mut().delete_program(program_id(it)); Ok(Value::Undefined) }
        "attachShader" => { gl.borrow_mut().attach_shader(program_id(it), object_id(it, &arg(args, 1), "shader")); Ok(Value::Undefined) }
        "detachShader" => { gl.borrow_mut().detach_shader(program_id(it), object_id(it, &arg(args, 1), "shader")); Ok(Value::Undefined) }
        "linkProgram" => { gl.borrow_mut().link_program(program_id(it)); Ok(Value::Undefined) }
        "useProgram" => { gl.borrow_mut().use_program(program_id(it)); Ok(Value::Undefined) }
        "getProgramParameter" => {
            let p = program_id(it);
            let pname = number_arg(args, 1) as u32;
            let g = gl.borrow();
            match pname {
                v::ACTIVE_UNIFORMS | v::ACTIVE_ATTRIBUTES => Ok(Value::Number(g.active_count(p, pname) as f64)),
                v::LINK_STATUS | v::VALIDATE_STATUS => Ok(Value::Bool(g.program_parameter(p, pname))),
                v::DELETE_STATUS => Ok(Value::Bool(false)),
                _ => Ok(Value::Bool(false)),
            }
        }
        "getProgramInfoLog" => Ok(Value::string(gl.borrow().get_program_log(program_id(it)))),
        "getActiveUniform" | "getActiveAttrib" => {
            let p = program_id(it);
            let index = number_arg(args, 1).max(0.0) as usize;
            let info = if name == "getActiveUniform" {
                gl.borrow().active_uniform(p, index)
            } else {
                gl.borrow().active_attrib(p, index)
            };
            match info {
                Some((n, size, ty)) => {
                    let obj = it.object();
                    if let Some(o) = obj.as_object() {
                        define(o, "name", Value::string(n));
                        define(o, "size", Value::Number(size as f64));
                        define(o, "type", Value::Number(ty as f64));
                    }
                    Ok(obj)
                }
                None => Ok(Value::Null),
            }
        }
        "getAttribLocation" => {
            let p = program_id(it);
            let name = it.to_string(&arg(args, 1))?;
            Ok(Value::Number(gl.borrow().get_attrib_location(p, &name) as f64))
        }
        "getUniformLocation" => {
            let p = program_id(it);
            let name = it.to_string(&arg(args, 1))?;
            match gl.borrow().get_uniform_location(p, &name) {
                Some(slot) => Ok(uniform_location(it, p, slot)),
                None => Ok(Value::Null),
            }
        }
        "uniform1f" | "uniform1i" => {
            if let Some((p, s)) = location_of(it, &arg(args, 0)) {
                gl.borrow_mut().set_uniform(p, s, &[number_arg(args, 1) as f32]);
            }
            Ok(Value::Undefined)
        }
        "uniform2f" | "uniform2i" => {
            if let Some((p, s)) = location_of(it, &arg(args, 0)) {
                gl.borrow_mut().set_uniform(p, s, &[number_arg(args, 1) as f32, number_arg(args, 2) as f32]);
            }
            Ok(Value::Undefined)
        }
        "uniform3f" | "uniform3i" => {
            if let Some((p, s)) = location_of(it, &arg(args, 0)) {
                gl.borrow_mut().set_uniform(p, s, &[number_arg(args, 1) as f32, number_arg(args, 2) as f32, number_arg(args, 3) as f32]);
            }
            Ok(Value::Undefined)
        }
        "uniform4f" | "uniform4i" => {
            if let Some((p, s)) = location_of(it, &arg(args, 0)) {
                gl.borrow_mut().set_uniform(p, s, &[number_arg(args, 1) as f32, number_arg(args, 2) as f32, number_arg(args, 3) as f32, number_arg(args, 4) as f32]);
            }
            Ok(Value::Undefined)
        }
        "uniform1fv" | "uniform1iv" | "uniform2fv" | "uniform2iv" | "uniform3fv" | "uniform3iv" | "uniform4fv" | "uniform4iv" => {
            if let Some((p, s)) = location_of(it, &arg(args, 0)) {
                let vals = values_of(&arg(args, 1));
                gl.borrow_mut().set_uniform(p, s, &vals);
            }
            Ok(Value::Undefined)
        }
        "uniformMatrix2fv" | "uniformMatrix3fv" | "uniformMatrix4fv" => {
            if let Some((p, s)) = location_of(it, &arg(args, 0)) {
                let transpose = bool_arg(args, 1);
                let vals = values_of(&arg(args, 2));
                gl.borrow_mut().set_uniform_matrix(p, s, transpose, &vals);
            }
            Ok(Value::Undefined)
        }
        "enableVertexAttribArray" => { gl.borrow_mut().enable_vertex_attrib_array(number_arg(args, 0).max(0.0) as u32); Ok(Value::Undefined) }
        "disableVertexAttribArray" => { gl.borrow_mut().disable_vertex_attrib_array(number_arg(args, 0).max(0.0) as u32); Ok(Value::Undefined) }
        "vertexAttribPointer" => {
            gl.borrow_mut().vertex_attrib_pointer(
                number_arg(args, 0).max(0.0) as u32, number_arg(args, 1) as i32,
                number_arg(args, 2) as u32, bool_arg(args, 3),
                number_arg(args, 4) as i32, number_arg(args, 5) as i64,
            );
            Ok(Value::Undefined)
        }
        "vertexAttrib1f" | "vertexAttrib2f" | "vertexAttrib3f" | "vertexAttrib4f" => {
            let n = if name == "vertexAttrib1f" { 1 } else if name == "vertexAttrib2f" { 2 } else if name == "vertexAttrib3f" { 3 } else { 4 };
            let mut vals = [0.0, 0.0, 0.0, 1.0];
            for i in 0..n { vals[i] = number_arg(args, 1 + i) as f32; }
            gl.borrow_mut().vertex_attrib_value(number_arg(args, 0).max(0.0) as u32, vals);
            Ok(Value::Undefined)
        }
        "vertexAttrib1fv" | "vertexAttrib2fv" | "vertexAttrib3fv" | "vertexAttrib4fv" => {
            let vals = values_of(&arg(args, 1));
            let mut out = [0.0, 0.0, 0.0, 1.0];
            for (i, v) in vals.iter().take(4).enumerate() { out[i] = *v; }
            gl.borrow_mut().vertex_attrib_value(number_arg(args, 0).max(0.0) as u32, out);
            Ok(Value::Undefined)
        }
        "drawArrays" => {
            gl.borrow_mut().draw_arrays(number_arg(args, 0) as u32, number_arg(args, 1) as i32, number_arg(args, 2) as i32);
            sync_gl(state, node, gl);
            Ok(Value::Undefined)
        }
        "drawElements" => {
            gl.borrow_mut().draw_elements(number_arg(args, 0) as u32, number_arg(args, 1) as i32, number_arg(args, 2) as u32, number_arg(args, 3) as i64);
            sync_gl(state, node, gl);
            Ok(Value::Undefined)
        }
        "clear" => { gl.borrow_mut().clear(number_arg(args, 0) as u32); sync_gl(state, node, gl); Ok(Value::Undefined) }
        "enable" | "disable" => {
            if name == "enable" { gl.borrow_mut().enable(number_arg(args, 0) as u32); }
            else { gl.borrow_mut().disable(number_arg(args, 0) as u32); }
            Ok(Value::Undefined)
        }
        "isEnabled" => Ok(Value::Bool(gl.borrow().is_enabled(number_arg(args, 0) as u32))),
        "blendFunc" => { gl.borrow_mut().blend_func(number_arg(args, 0) as u32, number_arg(args, 1) as u32); Ok(Value::Undefined) }
        "blendFuncSeparate" => { gl.borrow_mut().blend_func_separate(number_arg(args, 0) as u32, number_arg(args, 1) as u32, number_arg(args, 2) as u32, number_arg(args, 3) as u32); Ok(Value::Undefined) }
        "blendEquation" => { gl.borrow_mut().blend_equation(number_arg(args, 0) as u32); Ok(Value::Undefined) }
        "blendEquationSeparate" => { gl.borrow_mut().blend_equation_separate(number_arg(args, 0) as u32, number_arg(args, 1) as u32); Ok(Value::Undefined) }
        "blendColor" => { gl.borrow_mut().blend_color(number_arg(args, 0) as f32, number_arg(args, 1) as f32, number_arg(args, 2) as f32, number_arg(args, 3) as f32); Ok(Value::Undefined) }
        "depthFunc" => { gl.borrow_mut().depth_func(number_arg(args, 0) as u32); Ok(Value::Undefined) }
        "depthMask" => { gl.borrow_mut().depth_mask(bool_arg(args, 0)); Ok(Value::Undefined) }
        "cullFace" => { gl.borrow_mut().cull_face_mode(number_arg(args, 0) as u32); Ok(Value::Undefined) }
        "frontFace" => { gl.borrow_mut().front_face(number_arg(args, 0) as u32); Ok(Value::Undefined) }
        "colorMask" => { gl.borrow_mut().color_mask(bool_arg(args, 0), bool_arg(args, 1), bool_arg(args, 2), bool_arg(args, 3)); Ok(Value::Undefined) }
        "viewport" | "scissor" => {
            let a = number_arg(args, 0) as i32; let b = number_arg(args, 1) as i32;
            let c = number_arg(args, 2) as i32; let d = number_arg(args, 3) as i32;
            if name == "viewport" { gl.borrow_mut().viewport(a, b, c, d); } else { gl.borrow_mut().scissor(a, b, c, d); }
            Ok(Value::Undefined)
        }
        "clearColor" => { gl.borrow_mut().clear_color(number_arg(args, 0) as f32, number_arg(args, 1) as f32, number_arg(args, 2) as f32, number_arg(args, 3) as f32); Ok(Value::Undefined) }
        "clearDepth" => { gl.borrow_mut().clear_depth(number_arg(args, 0) as f32); Ok(Value::Undefined) }
        "clearStencil" => { gl.borrow_mut().clear_stencil(number_arg(args, 0) as i32); Ok(Value::Undefined) }
        "pixelStorei" => { gl.borrow_mut().pixel_storei(number_arg(args, 0) as u32, number_arg(args, 1) as i32); Ok(Value::Undefined) }
        "stencilFunc" | "stencilOp" | "stencilMask" => Ok(Value::Undefined),
        "getParameter" => get_parameter(it, gl, number_arg(args, 0) as u32),
        "getExtension" => {
            let name = it.to_string(&arg(args, 0))?;
            get_extension(it, gl, state, node, &name)
        }
        _ => Ok(Value::Undefined),
    }
}

fn write_pixels(value: &Value, bytes: &[u8]) {
    write_pixels_at(value, 0, bytes);
}

fn write_pixels_at(value: &Value, offset: usize, bytes: &[u8]) {
    if let Some(view) = typed::view_of(value) {
        let mut data = view.bytes.borrow_mut();
        let start = view.offset + offset;
        for (i, b) in bytes.iter().enumerate() {
            if let Some(slot) = data.bytes.get_mut(start + i) {
                *slot = *b;
            }
        }
    }
}

fn get_parameter(it: &mut Interp, gl: &Rc<RefCell<WebGLState>>, pname: u32) -> Result<Value, JsError> {
    let g = gl.borrow();
    let value = match pname {
        v::VERSION => Some(Value::string(if g.webgl2 { "WebGL 2.0 (Veyra)" } else { "WebGL 1.0 (Veyra)" })),
        v::VENDOR => Some(Value::string("Veyra")),
        v::RENDERER => Some(Value::string(g.adapter().to_string())),
        v::SHADING_LANGUAGE_VERSION => {
            Some(Value::string(if g.webgl2 { "WebGL GLSL ES 3.00 (Veyra)" } else { "WebGL GLSL ES 1.00 (Veyra)" }))
        }
        // MAX_VERTEX_TEXTURE_IMAGE_UNITS: vertex shaders sample textures here.
        0x8B4C => Some(Value::Number(16.0)),
        // WebGL 2 limits: MAX_SAMPLES, MAX_3D_TEXTURE_SIZE,
        // MAX_ARRAY_TEXTURE_LAYERS, MAX_DRAW_BUFFERS, MAX_COLOR_ATTACHMENTS,
        // MAX_UNIFORM_BUFFER_BINDINGS, MAX_VERTEX/FRAGMENT_UNIFORM_BLOCKS,
        // MAX_UNIFORM_BLOCK_SIZE, MAX_TEXTURE_LOD_BIAS, MAX_ELEMENT_INDEX,
        // MAX_VERTEX_OUTPUT/FRAGMENT_INPUT_COMPONENTS, MAX_SERVER_WAIT_TIMEOUT.
        0x8D57 if g.webgl2 => Some(Value::Number(4.0)),
        0x8073 if g.webgl2 => Some(Value::Number(256.0)),
        0x88FF if g.webgl2 => Some(Value::Number(256.0)),
        0x8824 | 0x8CDF if g.webgl2 => Some(Value::Number(4.0)),
        0x8A2F if g.webgl2 => Some(Value::Number(24.0)),
        0x8A2B | 0x8A2D if g.webgl2 => Some(Value::Number(12.0)),
        0x8A30 if g.webgl2 => Some(Value::Number(16384.0)),
        0x84FD if g.webgl2 => Some(Value::Number(2.0)),
        0x8D6B if g.webgl2 => Some(Value::Number(4294967295.0)),
        0x9122 | 0x9125 if g.webgl2 => Some(Value::Number(64.0)),
        0x9111 if g.webgl2 => Some(Value::Number(0.0)),
        0x9245 => Some(Value::string("Veyra")),
        0x9246 => Some(Value::string(g.adapter().to_string())),
        v::MAX_TEXTURE_SIZE => Some(Value::Number(g.max_texture_size() as f64)),
        v::MAX_RENDERBUFFER_SIZE => Some(Value::Number(g.max_texture_size() as f64)),
        v::MAX_CUBE_MAP_TEXTURE_SIZE => Some(Value::Number(g.max_texture_size() as f64)),
        v::MAX_VERTEX_ATTRIBS => Some(Value::Number(16.0)),
        v::MAX_TEXTURE_IMAGE_UNITS => Some(Value::Number(16.0)),
        v::MAX_COMBINED_TEXTURE_IMAGE_UNITS => Some(Value::Number(32.0)),
        v::MAX_VARYING_VECTORS => Some(Value::Number(8.0)),
        v::MAX_VERTEX_UNIFORM_VECTORS => Some(Value::Number(1024.0)),
        v::MAX_FRAGMENT_UNIFORM_VECTORS => Some(Value::Number(1024.0)),
        v::DEPTH_BITS => Some(Value::Number(24.0)),
        v::STENCIL_BITS => Some(Value::Number(0.0)),
        v::RED_BITS | v::GREEN_BITS | v::BLUE_BITS | v::ALPHA_BITS => Some(Value::Number(8.0)),
        v::MAX_VIEWPORT_DIMS => Some(it.array_from(vec![Value::Number(g.max_texture_size() as f64), Value::Number(g.max_texture_size() as f64)])),
        v::ALIASED_LINE_WIDTH_RANGE => Some(it.array_from(vec![Value::Number(1.0), Value::Number(1.0)])),
        v::ALIASED_POINT_SIZE_RANGE => Some(it.array_from(vec![Value::Number(1.0), Value::Number(64.0)])),
        v::VIEWPORT => Some(i32_array(it, &g.viewport_values())),
        v::SCISSOR_BOX => Some(i32_array(it, &g.scissor_values())),
        v::COLOR_CLEAR_VALUE => {
            let c = g.clear_color_values();
            Some(it.array_from(c.iter().map(|v| Value::Number(*v as f64)).collect()))
        }
        v::DEPTH_CLEAR_VALUE => Some(Value::Number(g.clear_depth_value() as f64)),
        v::STENCIL_CLEAR_VALUE => Some(Value::Number(g.clear_stencil_value() as f64)),
        v::CURRENT_PROGRAM => {
            let id = g.current_program_id();
            Some(if id == 0 { Value::Null } else { handle(it, "program", id) })
        }
        v::ARRAY_BUFFER_BINDING => {
            let id = g.bound_array_buffer();
            Some(if id == 0 { Value::Null } else { handle(it, "buffer", id) })
        }
        v::ELEMENT_ARRAY_BUFFER_BINDING => {
            let id = g.bound_element_buffer();
            Some(if id == 0 { Value::Null } else { handle(it, "buffer", id) })
        }
        v::FRAMEBUFFER_BINDING => {
            let id = g.bound_framebuffer();
            Some(if id == 0 { Value::Null } else { handle(it, "framebuffer", id) })
        }
        v::RENDERBUFFER_BINDING => {
            let id = g.bound_renderbuffer_id();
            Some(if id == 0 { Value::Null } else { handle(it, "renderbuffer", id) })
        }
        v::TEXTURE_BINDING_2D => {
            let id = g.bound_texture_id(v::TEXTURE_2D);
            Some(if id == 0 { Value::Null } else { handle(it, "texture", id) })
        }
        v::VERTEX_ARRAY_BINDING => Some(Value::Number(g.bound_vertex_array() as f64)),
        v::TEXTURE_BINDING_CUBE_MAP => {
            let id = g.bound_texture_id(v::TEXTURE_CUBE_MAP);
            Some(if id == 0 { Value::Null } else { handle(it, "texture", id) })
        }
        _ => None,
    };
    Ok(value.unwrap_or(Value::Null))
}

fn i32_array(it: &mut Interp, values: &[i32]) -> Value {
    it.array_from(values.iter().map(|v| Value::Number(*v as f64)).collect())
}

fn get_extension(
    it: &mut Interp,
    gl: &Rc<RefCell<WebGLState>>,
    state: &Rc<RefCell<DomState>>,
    node: veyra_dom::NodeId,
    name: &str,
) -> Result<Value, JsError> {
    match name {
        "WEBGL_lose_context" => {
            let o = it.object();
            let Some(r) = o.as_object().cloned() else { return Ok(Value::Null) };
            let g = gl.clone();
            let st = state.clone();
            define(&r, "loseContext", it.native("loseContext", 0, move |it, _, _| {
                g.borrow_mut().lose_context();
                let _ = crate::event_api::dispatch_event(it, &st, node, "webglcontextlost");
                Ok(Value::Undefined)
            }));
            let g = gl.clone();
            let st = state.clone();
            define(&r, "restoreContext", it.native("restoreContext", 0, move |it, _, _| {
                g.borrow_mut().restore_context();
                let _ = crate::event_api::dispatch_event(it, &st, node, "webglcontextrestored");
                Ok(Value::Undefined)
            }));
            Ok(o)
        }
        "WEBGL_debug_renderer_info" => {
            let o = it.object();
            if let Some(r) = o.as_object() {
                define(r, "UNMASKED_VENDOR_WEBGL", Value::Number(0x9245 as f64));
                define(r, "UNMASKED_RENDERER_WEBGL", Value::Number(0x9246 as f64));
            }
            Ok(o)
        }
        "OES_element_index_uint" => Ok(it.object()),
        _ => Ok(Value::Null),
    }
}
