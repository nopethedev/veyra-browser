//! GLSL ES 1.00 -> WGSL translation for the WebGL 1 implementation.
//!
//! WebGL shaders are old desktop GLSL with a handful of ES renames.  Rather
//! than maintaining a complete GLSL front end, this module normalises the ES
//! spelling to the dialect naga's GLSL frontend accepts, then lets naga
//! validate and lower the program.  A shader that fails here is reported as a
//! compile error; it is never replaced by a silently-working placeholder.

use naga::back::wgsl;
use naga::front::glsl;
use naga::valid::{Capabilities, ValidationFlags, Validator};
use naga::ShaderStage;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlslType {
    Float,
    Int,
    Bool,
    Vec2,
    Vec3,
    Vec4,
    IVec2,
    IVec3,
    IVec4,
    BVec2,
    BVec3,
    BVec4,
    Mat2,
    Mat3,
    Mat4,
    Sampler2D,
    SamplerCube,
}

impl GlslType {
    pub fn parse(s: &str) -> Option<GlslType> {
        Some(match s {
            "float" => GlslType::Float,
            "int" => GlslType::Int,
            "bool" => GlslType::Bool,
            "vec2" => GlslType::Vec2,
            "vec3" => GlslType::Vec3,
            "vec4" => GlslType::Vec4,
            "ivec2" => GlslType::IVec2,
            "ivec3" => GlslType::IVec3,
            "ivec4" => GlslType::IVec4,
            "bvec2" => GlslType::BVec2,
            "bvec3" => GlslType::BVec3,
            "bvec4" => GlslType::BVec4,
            "mat2" => GlslType::Mat2,
            "mat3" => GlslType::Mat3,
            "mat4" => GlslType::Mat4,
            "sampler2D" => GlslType::Sampler2D,
            "samplerCube" => GlslType::SamplerCube,
            _ => return None,
        })
    }

    pub fn is_sampler(self) -> bool {
        matches!(self, GlslType::Sampler2D | GlslType::SamplerCube)
    }

    /// Size in bytes of one GLSL value in a std140-compatible uniform buffer.
    pub fn uniform_size(self) -> usize {
        match self {
            GlslType::Float | GlslType::Int | GlslType::Bool => 4,
            GlslType::Vec2 | GlslType::IVec2 | GlslType::BVec2 => 8,
            GlslType::Vec3 | GlslType::IVec3 | GlslType::BVec3 => 16,
            GlslType::Vec4 | GlslType::IVec4 | GlslType::BVec4 => 16,
            GlslType::Mat2 => 32,
            GlslType::Mat3 => 48,
            GlslType::Mat4 => 64,
            GlslType::Sampler2D | GlslType::SamplerCube => 0,
        }
    }

    pub fn uniform_align(self) -> usize {
        match self {
            GlslType::Float | GlslType::Int | GlslType::Bool => 4,
            GlslType::Vec2 | GlslType::IVec2 | GlslType::BVec2 => 8,
            GlslType::Vec3 | GlslType::IVec3 | GlslType::BVec3 => 16,
            GlslType::Vec4 | GlslType::IVec4 | GlslType::BVec4 => 16,
            GlslType::Mat2 | GlslType::Mat3 | GlslType::Mat4 => 16,
            GlslType::Sampler2D | GlslType::SamplerCube => 4,
        }
    }
}

#[derive(Clone, Debug)]
pub struct UniformDecl {
    pub name: String,
    pub ty: GlslType,
    pub array_len: usize,
    /// First binding used by this uniform.  Samplers use two consecutive
    /// bindings (texture and sampler); the sampler is named
    /// `<name>__veyra_sampler` in the generated WGSL.
    pub binding: u32,
}

#[derive(Clone, Debug)]
pub struct InterfaceVar {
    pub name: String,
    pub ty: GlslType,
    pub location: u32,
}

#[derive(Clone, Debug)]
pub struct Translated {
    pub wgsl: String,
    pub uniforms: Vec<UniformDecl>,
    pub attributes: Vec<InterfaceVar>,
    pub varyings: Vec<InterfaceVar>,
    pub point_corner_location: Option<u32>,
    pub log: String,
}

pub fn translate(stage: ShaderStage, source: &str, binding_base: u32) -> Result<Translated, String> {
    translate_with(stage, source, binding_base, false)
}

/// Translate a point-sprite variant of a shader.  WebGL can write
/// `gl_PointSize`, but wgpu's point topology always draws one pixel.  This
/// variant keeps the size and point coordinate builtins and expands each point
/// into six vertices in the wrapper; the draw path duplicates the attributes
/// six times so the user's vertex main sees the same inputs for every corner.
pub fn translate_points(stage: ShaderStage, source: &str, binding_base: u32) -> Result<Translated, String> {
    translate_with(stage, source, binding_base, true)
}

fn translate_with(stage: ShaderStage, source: &str, binding_base: u32, point_sprites: bool) -> Result<Translated, String> {
    if source.trim().is_empty() {
        return Err("ERROR: 0:0: empty shader source".to_string());
    }
    let mut cleaned = normalize_statements(&strip_comments(source));
    if stage == ShaderStage::Vertex {
        if point_sprites {
            cleaned = replace_ident(&cleaned, "gl_PointSize", "_veyra_point_size");
            cleaned = format!(
                "float _veyra_point_size = 1.0;\nvarying vec2 _veyra_point_coord;\n{cleaned}"
            );
        } else {
            // Without the point-sprite variant the shader still has to link.
            cleaned = cleaned
                .lines()
                .filter(|line| !line.contains("gl_PointSize"))
                .collect::<Vec<_>>()
                .join("\n");
        }
        // WebGL's clip-space Z range is [-1, 1] while wgpu's depth range is
        // [0, 1]. Naga keeps gl_Position unchanged, so wrap the user's main and
        // remap Z after it writes the position.
        if cleaned.contains("void main") {
            cleaned = cleaned.replace("void main", "void veyra_main");
            if point_sprites {
                cleaned.push_str(
                    "\nuniform vec2 _veyra_target_size;\n\
                     uniform vec2 _veyra_point_viewport;\n\
                     attribute float _veyra_corner_value;\n\
                     void main() {\n\
                         veyra_main();\n\
                         gl_Position.z = gl_Position.z * 0.5 + 0.5 * gl_Position.w;\n\
                         int _veyra_corner = int(_veyra_corner_value + 0.5);\n\
                         vec2 _veyra_xy = vec2(\n\
                             float(_veyra_corner == 1 || _veyra_corner == 3 || _veyra_corner == 4),\n\
                             float(_veyra_corner == 2 || _veyra_corner == 4 || _veyra_corner == 5));\n\
                         gl_Position.xy += (_veyra_xy - vec2(0.5)) * _veyra_point_size * 2.0 / _veyra_point_viewport * gl_Position.w;\n\
                         _veyra_point_coord = vec2(_veyra_xy.x, 1.0 - _veyra_xy.y);\n\
                     }\n",
                );
            } else {
                cleaned.push_str("\nvoid main() {\n    veyra_main();\n    gl_Position.z = gl_Position.z * 0.5 + 0.5 * gl_Position.w;\n}\n");
            }
        }
    }
    if stage == ShaderStage::Fragment {
        if point_sprites {
            cleaned = replace_ident(&cleaned, "gl_PointCoord", "_veyra_point_coord");
            cleaned = format!("varying vec2 _veyra_point_coord;\n{cleaned}");
        } else if contains_ident(&cleaned, "gl_PointCoord") {
            // The normal triangle pipeline has no point coordinate; keep the
            // shader valid so the program can still link, while the point
            // pipeline uses the real interpolated value above.
            cleaned = replace_ident(&cleaned, "gl_PointCoord", "vec2(0.0)");
        }
        // GL window coordinates have their origin at the bottom-left; wgpu's
        // fragment position has it at the top-left.  Expose the GL value so a
        // shader's gl_FragCoord is not vertically mirrored.
        if contains_ident(&cleaned, "gl_FragCoord") {
            cleaned = replace_ident(
                &cleaned,
                "gl_FragCoord",
                "vec4(gl_FragCoord.x, _veyra_target_size.y - gl_FragCoord.y, gl_FragCoord.z, gl_FragCoord.w)",
            );
            cleaned = format!("uniform vec2 _veyra_target_size;\n{cleaned}");
        }
    }
    let mut uniforms = Vec::new();
    let mut attributes = Vec::new();
    let mut varyings = Vec::new();
    let mut next_binding = binding_base;
    let mut next_attr = 0u32;
    let mut next_varying = 0u32;
    let mut out = String::from("#version 450\n");
    let is_fragment = stage == ShaderStage::Fragment;

    for raw in cleaned.lines() {
        let line = raw.trim();
        if line.is_empty() {
            out.push('\n');
            continue;
        }
        if line.starts_with("#version")
            || line.starts_with("#extension")
            || line.starts_with("precision ")
            || line == "#ifdef GL_ES"
            || line == "#ifndef GL_ES"
            || line == "#else"
            || line == "#endif"
        {
            continue;
        }
        let line = strip_precision(line);
        if let Some(rest) = line.strip_prefix("uniform ") {
            let (ty_text, names) = match split_type_and_names(rest) {
                Some(v) => v,
                None => return Err(format!("ERROR: 0: malformed uniform declaration: {line}")),
            };
            let ty = match GlslType::parse(ty_text) {
                Some(t) => t,
                None => return Err(format!("ERROR: 0: unsupported uniform type {ty_text}")),
            };
            for (name, array_len) in names {
                if ty.is_sampler() {
                    let texture_var = name.clone();
                    let sampler_var = format!("{name}__veyra_sampler");
                    out.push_str(&format!(
                        "layout(binding = {next_binding}) uniform {} {texture_var};\n",
                        if ty == GlslType::SamplerCube { "textureCube" } else { "texture2D" }
                    ));
                    out.push_str(&format!(
                        "layout(binding = {}) uniform sampler {sampler_var};\n",
                        next_binding + 1
                    ));
                    uniforms.push(UniformDecl { name, ty, array_len: 1, binding: next_binding });
                    next_binding += 2;
                } else {
                    let suffix = if array_len > 1 { format!("[{array_len}]") } else { String::new() };
                    out.push_str(&format!(
                        "layout(binding = {next_binding}) uniform {} {name}{suffix};\n",
                        ty_text
                    ));
                    uniforms.push(UniformDecl { name, ty, array_len, binding: next_binding });
                    next_binding += 1;
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("attribute ") {
            let (ty_text, names) = match split_type_and_names(rest) {
                Some(v) => v,
                None => return Err(format!("ERROR: 0: malformed attribute declaration: {line}")),
            };
            let ty = match GlslType::parse(ty_text) {
                Some(t) => t,
                None => return Err(format!("ERROR: 0: unsupported attribute type {ty_text}")),
            };
            for (name, array_len) in names {
                if array_len > 1 {
                    return Err(format!("ERROR: 0: attribute arrays are not supported: {name}"));
                }
                let location = next_attr;
                next_attr += 1;
                attributes.push(InterfaceVar { name: name.clone(), ty, location });
                out.push_str(&format!("layout(location = {location}) in {} {name};\n", ty_text));
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("varying ") {
            let (ty_text, names) = match split_type_and_names(rest) {
                Some(v) => v,
                None => return Err(format!("ERROR: 0: malformed varying declaration: {line}")),
            };
            let ty = match GlslType::parse(ty_text) {
                Some(t) => t,
                None => return Err(format!("ERROR: 0: unsupported varying type {ty_text}")),
            };
            for (name, array_len) in names {
                if array_len > 1 {
                    return Err(format!("ERROR: 0: varying arrays are not supported: {name}"));
                }
                let location = next_varying;
                next_varying += 1;
                varyings.push(InterfaceVar { name: name.clone(), ty, location });
                out.push_str(&format!(
                    "layout(location = {location}) {} {} {name};\n",
                    if is_fragment { "in" } else { "out" },
                    ty_text
                ));
            }
            continue;
        }
        out.push_str(&line);
        out.push('\n');
    }

    if is_fragment {
        let uses_frag_color = out.contains("gl_FragColor") || out.contains("gl_FragData");
        if uses_frag_color {
            out = out.replace("gl_FragData[0]", "_veyra_FragColor");
            out = out.replace("gl_FragColor", "_veyra_FragColor");
            out.insert_str("#version 450\n".len(), "layout(location = 0) out vec4 _veyra_FragColor;\n");
        }
    }

    // Naga exposes separate texture and sampler objects.  Rewrite WebGL's
    // combined sampler calls to the two-object form after declarations.
    for u in &uniforms {
        if !u.ty.is_sampler() {
            continue;
        }
        let sampler = format!("{}__veyra_sampler", u.name);
        let constructor = if u.ty == GlslType::SamplerCube { "samplerCube" } else { "sampler2D" };
        let fn_name = if u.ty == GlslType::SamplerCube { "textureCube" } else { "texture2D" };
        out = rewrite_texture_calls(&out, fn_name, &u.name, constructor, &sampler);
    }

    let mut frontend = glsl::Frontend::default();
    let options = glsl::Options::from(stage);
    let module = frontend.parse(&options, &out).map_err(|e| format!("ERROR: 0: {}", clean_error(&format!("{e:?}"))))?;
    let mut validator = Validator::new(ValidationFlags::all(), Capabilities::all());
    let info = validator
        .validate(&module)
        .map_err(|e| format!("ERROR: 0: {}", clean_error(&format!("{e:?}"))))?;
    let wgsl = wgsl::write_string(&module, &info, wgsl::WriterFlags::empty())
        .map_err(|e| format!("ERROR: 0: WGSL output failed: {e}"))?;
    let point_corner_location = if point_sprites && stage == ShaderStage::Vertex {
        attributes.iter().find(|a| a.name == "_veyra_corner_value").map(|a| a.location)
    } else {
        None
    };
    Ok(Translated { wgsl, uniforms, attributes, varyings, point_corner_location, log: String::new() })
}


fn contains_ident(source: &str, ident: &str) -> bool {
    let bytes = source.as_bytes();
    let needle = ident.as_bytes();
    let mut i = 0;
    while i + needle.len() <= bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let before = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            let after = i + needle.len() == bytes.len()
                || !(bytes[i + needle.len()].is_ascii_alphanumeric() || bytes[i + needle.len()] == b'_');
            if before && after {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn replace_ident(source: &str, from: &str, to: &str) -> String {
    let bytes = source.as_bytes();
    let needle = from.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + needle.len() <= bytes.len() && &bytes[i..i + needle.len()] == needle {
            let before = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            let after = i + needle.len() == bytes.len()
                || !(bytes[i + needle.len()].is_ascii_alphanumeric() || bytes[i + needle.len()] == b'_');
            if before && after {
                out.push_str(to);
                i += needle.len();
                continue;
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

/// Put each top-level statement on its own line.  WebGL shaders are commonly
/// written as one line (`attribute vec2 p; void main(){...}`); the declaration
/// pass below is line-oriented.  Semicolons inside `for` headers stay put.
fn normalize_statements(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len() + 32);
    let mut parens = 0i32;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        out.push(c);
        match c {
            '(' => parens += 1,
            ')' => parens -= 1,
            ';' if parens == 0 => out.push('\n'),
            '{' | '}' => out.push('\n'),
            _ => {}
        }
        i += 1;
    }
    out
}

fn strip_precision(line: &str) -> String {
    let mut s = line.to_string();
    for q in ["highp ", "mediump ", "lowp "] {
        s = s.replace(q, "");
    }
    s
}

fn strip_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            out.push(bytes[i] as char);
            i += 1;
        }
    }
    out
}

fn split_type_and_names(rest: &str) -> Option<(&str, Vec<(String, usize)>)> {
    let rest = rest.trim().trim_end_matches(';').trim();
    let mut words = rest.split_whitespace();
    let ty = words.next()?;
    let names_text = words.collect::<Vec<_>>().join(" ");
    if names_text.is_empty() {
        return None;
    }
    let mut names = Vec::new();
    for part in names_text.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let (name, array_len) = if let Some(open) = part.find('[') {
            let name = part[..open].trim().to_string();
            let close = part[open..].find(']').map(|i| open + i).unwrap_or(part.len());
            let n = part[open + 1..close].trim().parse::<usize>().unwrap_or(1).max(1);
            (name, n)
        } else {
            (part.split_whitespace().next()?.to_string(), 1)
        };
        if !name.is_empty() {
            names.push((name, array_len));
        }
    }
    if names.is_empty() { None } else { Some((ty, names)) }
}

fn rewrite_texture_calls(src: &str, fn_name: &str, texture: &str, constructor: &str, sampler: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let bytes = src.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if src[i..].starts_with(fn_name) {
            let after = i + fn_name.len();
            let mut j = after;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() { j += 1; }
            if j < bytes.len() && bytes[j] == b'(' {
                let arg_start = j + 1;
                let mut depth = 1;
                let mut k = arg_start;
                while k < bytes.len() && depth > 0 {
                    match bytes[k] {
                        b'(' => depth += 1,
                        b')' => depth -= 1,
                        _ => {}
                    }
                    k += 1;
                }
                if depth == 0 {
                    let args = &src[arg_start..k - 1];
                    if let Some(comma) = args.find(',') {
                        let first = args[..comma].trim();
                        if first == texture {
                            out.push_str(&format!("texture({constructor}({texture}, {sampler}), "));
                            out.push_str(&args[comma + 1..]);
                            out.push(')');
                            i = k;
                            continue;
                        }
                    }
                }
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

fn clean_error(message: &str) -> String {
    message.replace("ParseErrors { errors: [", "").replace("] }", "").replace("Error { kind: ", "").replace(", meta: Span {", " at ").replace(" } }", "").replace("SemanticError(", "").replace("InvalidToken(", "invalid token: ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_vertex_attributes_and_uniforms() {
        let src = r#"#version 100
precision highp float;
attribute vec2 a_position;
attribute vec3 a_color;
uniform mat4 u_matrix;
varying vec3 v_color;
void main() {
  v_color = a_color;
  gl_Position = u_matrix * vec4(a_position, 0.0, 1.0);
}"#;
        let t = translate(ShaderStage::Vertex, src, 0).expect("translate");
        assert!(t.wgsl.contains("@vertex"), "{}", t.wgsl);
        assert!(t.wgsl.contains("mat4x4<f32>"), "{}", t.wgsl);
        assert!(t.wgsl.contains("a_position"), "{}", t.wgsl);
        assert_eq!(t.attributes.len(), 2);
        assert_eq!(t.attributes[0].location, 0);
        assert_eq!(t.varyings[0].name, "v_color");
        assert_eq!(t.uniforms[0].name, "u_matrix");
        assert_eq!(t.uniforms[0].binding, 0);
    }

    #[test]
    fn translates_fragment_sampler_and_frag_color() {
        let src = r#"#version 100
precision mediump float;
varying vec2 v_uv;
uniform sampler2D u_tex;
uniform vec4 u_tint[2];
void main() {
  vec4 c = texture2D(u_tex, v_uv) * u_tint[0];
  if (c.a < 0.1) discard;
  gl_FragColor = c;
}"#;
        let t = translate(ShaderStage::Fragment, src, 64).expect("translate");
        assert!(t.wgsl.contains("@fragment"), "{}", t.wgsl);
        assert!(t.wgsl.contains("textureSample"), "{}", t.wgsl);
        assert!(t.wgsl.contains("u_tint"), "{}", t.wgsl);
        assert!(t.wgsl.contains("binding(64)"), "{}", t.wgsl);
        assert!(t.wgsl.contains("binding(65)"), "{}", t.wgsl);
        assert_eq!(t.varyings[0].location, 0);
        assert_eq!(t.uniforms[1].array_len, 2);
    }

    #[test]
    fn reports_translation_errors() {
        let err = translate(ShaderStage::Vertex, "void main() { this is not glsl }", 0).unwrap_err();
        assert!(err.starts_with("ERROR:"), "{err}");
        assert!(!err.is_empty());
    }

    #[test]
    fn rejects_unsupported_uniform_types() {
        let err = translate(ShaderStage::Fragment, "uniform sampler3D u; void main() {}", 0).unwrap_err();
        assert!(err.contains("unsupported uniform type"), "{err}");
    }
}

#[cfg(test)]
mod extra_tests {
    use super::*;

    #[test]
    fn translates_point_size_and_matrices() {
        let src = r#"
            attribute vec3 a_pos;
            uniform mat3 u_rot;
            void main() {
                gl_Position = vec4(u_rot * a_pos, 1.0);
                gl_PointSize = 3.0;
            }
        "#;
        let t = translate(ShaderStage::Vertex, src, 0).expect("point shader");
        assert!(t.wgsl.contains("@vertex"), "{}", t.wgsl);
        assert!(t.wgsl.contains("mat3x3<f32>"), "{}", t.wgsl);
        assert!(t.uniforms.iter().any(|u| u.name == "u_rot" && u.ty == GlslType::Mat3));
    }
    #[test]
    fn translates_programmable_point_size_and_point_coord() {
        let vs = r#"#version 100
attribute vec2 a_pos;
uniform float u_size;
void main() {
  gl_PointSize = u_size;
  gl_Position = vec4(a_pos, 0.0, 1.0);
}"#;
        let fs = r#"#version 100
precision mediump float;
void main() { gl_FragColor = vec4(gl_PointCoord, 0.0, 1.0); }"#;
        let v = translate_points(ShaderStage::Vertex, vs, 0).expect("vertex points");
        assert!(v.wgsl.contains("_veyra_point_size"), "{}", v.wgsl);
        assert!(v.uniforms.iter().any(|u| u.name == "_veyra_target_size"), "{}", v.wgsl);
        assert!(v.wgsl.contains("_veyra_corner_value"), "{}", v.wgsl);
        assert_eq!(v.point_corner_location, Some(1));
        let f = translate_points(ShaderStage::Fragment, fs, 64).expect("fragment points");
        assert!(f.wgsl.contains("_veyra_point_coord"), "{}", f.wgsl);
        assert_eq!(f.varyings[0].name, "_veyra_point_coord");
    }

    #[test]
    fn exposes_bottom_left_frag_coord() {
        let fs = r#"#version 100
precision mediump float;
void main() { gl_FragColor = vec4(gl_FragCoord.xy / vec2(64.0), 0.0, 1.0); }"#;
        let t = translate(ShaderStage::Fragment, fs, 64).expect("frag coord");
        assert!(t.wgsl.contains("_veyra_target_size"), "{}", t.wgsl);
        assert!(t.uniforms.iter().any(|u| u.name == "_veyra_target_size"), "{}", t.wgsl);
    }

}
