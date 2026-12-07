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
    UInt,
    Bool,
    Vec2,
    Vec3,
    Vec4,
    IVec2,
    IVec3,
    IVec4,
    UVec2,
    UVec3,
    UVec4,
    BVec2,
    BVec3,
    BVec4,
    Mat2,
    Mat3,
    Mat4,
    Sampler2D,
    SamplerCube,
    Sampler2DShadow,
}

impl GlslType {
    pub fn parse(s: &str) -> Option<GlslType> {
        Some(match s {
            "float" => GlslType::Float,
            "int" => GlslType::Int,
            "uint" => GlslType::UInt,
            "bool" => GlslType::Bool,
            "vec2" => GlslType::Vec2,
            "vec3" => GlslType::Vec3,
            "vec4" => GlslType::Vec4,
            "ivec2" => GlslType::IVec2,
            "ivec3" => GlslType::IVec3,
            "ivec4" => GlslType::IVec4,
            "uvec2" => GlslType::UVec2,
            "uvec3" => GlslType::UVec3,
            "uvec4" => GlslType::UVec4,
            "bvec2" => GlslType::BVec2,
            "bvec3" => GlslType::BVec3,
            "bvec4" => GlslType::BVec4,
            "mat2" | "mat2x2" => GlslType::Mat2,
            "mat3" | "mat3x3" => GlslType::Mat3,
            "mat4" | "mat4x4" => GlslType::Mat4,
            "sampler2D" => GlslType::Sampler2D,
            "samplerCube" => GlslType::SamplerCube,
            "sampler2DShadow" => GlslType::Sampler2DShadow,
            _ => return None,
        })
    }

    pub fn is_sampler(self) -> bool {
        matches!(self, GlslType::Sampler2D | GlslType::SamplerCube | GlslType::Sampler2DShadow)
    }

    /// Scalar components per element (columns x rows for a matrix).
    pub fn components(self) -> usize {
        match self {
            GlslType::Float | GlslType::Int | GlslType::UInt | GlslType::Bool => 1,
            GlslType::Vec2 | GlslType::IVec2 | GlslType::UVec2 | GlslType::BVec2 => 2,
            GlslType::Vec3 | GlslType::IVec3 | GlslType::UVec3 | GlslType::BVec3 => 3,
            GlslType::Vec4 | GlslType::IVec4 | GlslType::UVec4 | GlslType::BVec4 | GlslType::Mat2 => 4,
            GlslType::Mat3 => 9,
            GlslType::Mat4 => 16,
            GlslType::Sampler2D | GlslType::SamplerCube | GlslType::Sampler2DShadow => 1,
        }
    }

    /// Columns of a matrix type, 0 for anything else.
    pub fn matrix_dim(self) -> usize {
        match self {
            GlslType::Mat2 => 2,
            GlslType::Mat3 => 3,
            GlslType::Mat4 => 4,
            _ => 0,
        }
    }

    pub fn is_integer(self) -> bool {
        matches!(
            self,
            GlslType::Int | GlslType::IVec2 | GlslType::IVec3 | GlslType::IVec4 | GlslType::Bool
                | GlslType::BVec2 | GlslType::BVec3 | GlslType::BVec4
        ) || self.is_sampler()
    }

    pub fn is_unsigned(self) -> bool {
        matches!(self, GlslType::UInt | GlslType::UVec2 | GlslType::UVec3 | GlslType::UVec4)
    }

    /// The GL enum `getActiveUniform`/`getActiveAttrib` report.
    pub fn gl_enum(self) -> u32 {
        match self {
            GlslType::Float => 0x1406,
            GlslType::Vec2 => 0x8B50,
            GlslType::Vec3 => 0x8B51,
            GlslType::Vec4 => 0x8B52,
            GlslType::Int => 0x1404,
            GlslType::IVec2 => 0x8B53,
            GlslType::IVec3 => 0x8B54,
            GlslType::IVec4 => 0x8B55,
            GlslType::UInt => 0x1405,
            GlslType::UVec2 => 0x8DC6,
            GlslType::UVec3 => 0x8DC7,
            GlslType::UVec4 => 0x8DC8,
            GlslType::Bool => 0x8B56,
            GlslType::BVec2 => 0x8B57,
            GlslType::BVec3 => 0x8B58,
            GlslType::BVec4 => 0x8B59,
            GlslType::Mat2 => 0x8B5A,
            GlslType::Mat3 => 0x8B5B,
            GlslType::Mat4 => 0x8B5C,
            GlslType::Sampler2D => 0x8B5E,
            GlslType::SamplerCube => 0x8B60,
            GlslType::Sampler2DShadow => 0x8B62,
        }
    }
}

/// One uniform as the page sees it.
///
/// Plain uniforms live in one read-only storage block per shader stage
/// (std430, so `float x[8]` needs no 16-byte padding WGSL cannot express);
/// `offset`/`stride` come from naga's layout of that block, so struct and
/// struct-array members (`directionalLights[0].direction`) are exact.
/// Samplers are one texture + sampler binding pair per array element.
#[derive(Clone, Debug)]
pub struct UniformDecl {
    /// Full name without a trailing `[0]`: `lightProbe`,
    /// `directionalLights[0].direction`, `directionalShadowMap`.
    pub name: String,
    pub ty: GlslType,
    pub array_len: usize,
    /// Declared as an array (reported as `name[0]`, even with one element).
    pub is_array: bool,
    /// Byte offset of element 0 in the stage's uniform block.
    pub offset: u32,
    /// Byte distance between array elements.
    pub stride: u32,
    /// Samplers: the texture binding of each element (its sampler is the
    /// next binding). Plain uniforms: the block binding.
    pub bindings: Vec<u32>,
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
    /// The plain-uniform block: (binding, size in bytes).
    pub block: Option<(u32, u32)>,
    pub attributes: Vec<InterfaceVar>,
    pub varyings: Vec<InterfaceVar>,
    pub point_corner_location: Option<u32>,
    pub log: String,
}

#[derive(Clone, Debug, Default)]
pub struct TranslateOptions {
    pub binding_base: u32,
    pub point_sprites: bool,
    /// Varying locations fixed at link time, so the vertex outputs and the
    /// fragment inputs agree whatever order each shader declares them in.
    pub varying_locations: Option<std::collections::HashMap<String, u32>>,
    /// Vertex outputs to declare although the shader never writes them:
    /// fragment inputs the vertex shader lacks. GL accepts those (they read
    /// as undefined); wgpu needs every fragment input fed, so they read 0.
    pub extra_varyings: Vec<InterfaceVar>,
}

pub fn translate(stage: ShaderStage, source: &str, binding_base: u32) -> Result<Translated, String> {
    translate_opts(stage, source, &TranslateOptions { binding_base, ..Default::default() })
}

/// Translate a point-sprite variant of a shader.  WebGL can write
/// `gl_PointSize`, but wgpu's point topology always draws one pixel.  This
/// variant keeps the size and point coordinate builtins and expands each point
/// into six vertices in the wrapper; the draw path duplicates the attributes
/// six times so the user's vertex main sees the same inputs for every corner.
pub fn translate_points(stage: ShaderStage, source: &str, binding_base: u32) -> Result<Translated, String> {
    translate_opts(stage, source, &TranslateOptions { binding_base, point_sprites: true, ..Default::default() })
}

/// Built-in functions that take a sampler argument; a sampler passed to one
/// becomes naga's `sampler2D(texture, sampler)` constructor.
const SAMPLER_BUILTINS: &[&str] = &[
    "texture", "textureLod", "textureProj", "textureProjLod", "textureGrad", "textureProjGrad", "textureOffset",
    "textureLodOffset", "textureGradOffset", "textureProjOffset", "texelFetch", "texelFetchOffset", "textureSize",
    "textureGather", "textureGatherOffset", "textureQueryLevels",
];

/// GLSL ES 1.00 spellings and their GLSL 4.50 equivalents.
const BUILTIN_RENAMES: &[(&str, &str)] = &[
    ("texture2D", "texture"),
    ("textureCube", "texture"),
    ("texture2DProj", "textureProj"),
    ("texture2DLodEXT", "textureLod"),
    ("texture2DLod", "textureLod"),
    ("textureCubeLodEXT", "textureLod"),
    ("textureCubeLod", "textureLod"),
    ("texture2DProjLodEXT", "textureProjLod"),
    ("texture2DProjLod", "textureProjLod"),
    ("texture2DGradEXT", "textureGrad"),
    ("textureCubeGradEXT", "textureGrad"),
    ("texture2DProjGradEXT", "textureProjGrad"),
    ("gl_FragDepthEXT", "gl_FragDepth"),
    ("gl_VertexID", "gl_VertexIndex"),
    ("gl_InstanceID", "gl_InstanceIndex"),
];

struct Decl {
    storage: String,
    ty: String,
    names: Vec<(String, Option<String>)>,
    location: Option<u32>,
    interpolation: Option<String>,
}

fn sampler_names(ty: GlslType) -> (&'static str, &'static str, &'static str) {
    // (texture type, sampler type, combined constructor)
    match ty {
        GlslType::SamplerCube => ("textureCube", "sampler", "samplerCube"),
        GlslType::Sampler2DShadow => ("texture2D", "samplerShadow", "sampler2DShadow"),
        _ => ("texture2D", "sampler", "sampler2D"),
    }
}

pub fn translate_opts(stage: ShaderStage, source: &str, opts: &TranslateOptions) -> Result<Translated, String> {
    if source.trim().is_empty() {
        return Err("ERROR: 0:0: empty shader source".to_string());
    }
    let point_sprites = opts.point_sprites;
    let pre = super::preprocess::preprocess(&strip_comments(source)).map_err(|e| format!("ERROR: 0: {e}"))?;
    let mut cleaned = normalize_statements(&pre.text);
    if stage == ShaderStage::Vertex {
        if point_sprites {
            cleaned = replace_ident(&cleaned, "gl_PointSize", "_veyra_point_size");
            cleaned = format!("float _veyra_point_size = 1.0;\nvarying vec2 _veyra_point_coord;\n{cleaned}");
        } else {
            // Without the point-sprite variant the shader still has to link.
            cleaned = cleaned.lines().filter(|line| !line.contains("gl_PointSize")).collect::<Vec<_>>().join("\n");
        }
        // WebGL's clip-space Z range is [-1, 1] while wgpu's depth range is
        // [0, 1]. Wrap the user's main and remap Z after it writes the position.
        if contains_ident(&cleaned, "main") {
            cleaned = replace_ident(&cleaned, "main", "veyra_main");
            if point_sprites {
                cleaned.push_str(
                    "\nuniform vec2 _veyra_target_size;\n\
                     uniform vec2 _veyra_point_viewport;\n\
                     uniform float _veyra_fbo;\n\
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
                         if (_veyra_fbo > 0.5) { gl_Position.y = -gl_Position.y; }\n\
                     }\n",
                );
            } else {
                // Rendering into a texture: GL puts NDC y = -1 in the
                // texture's first row, wgpu in its last, so flip y there.
                cleaned.push_str(
                    "\nuniform float _veyra_fbo;\nvoid main() {\n    veyra_main();\n    gl_Position.z = gl_Position.z * 0.5 + 0.5 * gl_Position.w;\n    if (_veyra_fbo > 0.5) { gl_Position.y = -gl_Position.y; }\n}\n",
                );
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
        // fragment position has it at the top-left.
        if contains_ident(&cleaned, "gl_FragCoord") {
            cleaned = replace_ident(
                &cleaned,
                "gl_FragCoord",
                "vec4(gl_FragCoord.x, _veyra_fbo > 0.5 ? gl_FragCoord.y : _veyra_target_size.y - gl_FragCoord.y, gl_FragCoord.z, gl_FragCoord.w)",
            );
            cleaned = format!("uniform vec2 _veyra_target_size;\nuniform float _veyra_fbo;\n{cleaned}");
        }
    }
    let is_fragment = stage == ShaderStage::Fragment;

    // Split top-level declarations from code. Struct definitions are hoisted
    // so the uniform block (also placed first) can use them.
    let mut structs = String::new();
    let mut body = String::new();
    let mut decls: Vec<Decl> = Vec::new();
    let mut depth = 0i32;
    let mut in_struct = false;
    for raw in cleaned.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if in_struct {
            structs.push_str(line);
            structs.push('\n');
            depth += line.matches('{').count() as i32 - line.matches('}').count() as i32;
            if depth == 0 && line.ends_with(';') {
                in_struct = false;
            } else if depth == 0 && line == "}" {
                // `};` arrives as two lines; the `;` closes the definition.
            }
            continue;
        }
        if depth == 0 && (line.starts_with("struct ") || line == "struct") {
            in_struct = true;
            structs.push_str(line);
            structs.push('\n');
            depth += line.matches('{').count() as i32 - line.matches('}').count() as i32;
            continue;
        }
        if depth == 0 {
            if line.starts_with("precision ") || line.starts_with("invariant ") && !line.contains('(') {
                continue;
            }
            if let Some(d) = parse_decl(line) {
                decls.push(d);
                continue;
            }
        }
        depth += line.matches('{').count() as i32 - line.matches('}').count() as i32;
        body.push_str(line);
        body.push('\n');
    }
    // A struct definition's closing `;` (or `} name;`) is its last line.
    let structs = structs.replace("}\n;", "};");

    for (from, to) in BUILTIN_RENAMES {
        body = replace_ident(&body, from, to);
    }
    // naga does not accept `const` on a parameter (`const in float x`),
    // precision qualifiers inside functions, or `modf`.
    body = body.replace("const in ", "in ").replace("(const in ", "(in ");
    for q in ["highp", "mediump", "lowp"] {
        body = replace_ident(&body, q, "");
    }
    if contains_ident(&body, "modf") {
        body = replace_ident(&body, "modf", "_veyra_modf");
        let mut helpers = String::new();
        for t in ["float", "vec2", "vec3", "vec4"] {
            helpers.push_str(&format!("{t} _veyra_modf({t} x, out {t} i) {{ i = trunc(x); return x - i; }}\n"));
        }
        body = helpers + &body;
    }

    let mut uniforms: Vec<UniformDecl> = Vec::new();
    let mut attributes = Vec::new();
    let mut varyings = Vec::new();
    let mut next_binding = opts.binding_base;
    let block_binding = next_binding;
    next_binding += 1;
    let mut block_members = String::new();
    let mut bool_renames: Vec<(String, String)> = Vec::new();
    let mut sampler_decls = String::new();
    let mut samplers: Vec<(String, GlslType)> = Vec::new();
    let mut io_decls = String::new();
    let mut next_attr = 0u32;
    let mut used_varying: Vec<u32> = opts.varying_locations.as_ref().map(|m| m.values().copied().collect()).unwrap_or_default();
    let mut next_varying = 0u32;
    let mut has_output = false;

    for d in &decls {
        let ty = GlslType::parse(&d.ty);
        match d.storage.as_str() {
            "uniform" => match ty {
                Some(t) if t.is_sampler() => {
                    for (name, len) in &d.names {
                        let n = match len {
                            None => 1,
                            Some(e) => array_size(e).ok_or_else(|| format!("ERROR: 0: sampler array size '{e}' is not a constant"))?,
                        };
                        let (tex_ty, samp_ty, _) = sampler_names(t);
                        let mut bindings = Vec::new();
                        for i in 0..n {
                            let var = if len.is_some() { format!("{name}__veyra{i}") } else { name.clone() };
                            sampler_decls.push_str(&format!("layout(binding = {next_binding}) uniform {tex_ty} {var};\n"));
                            sampler_decls.push_str(&format!(
                                "layout(binding = {}) uniform {samp_ty} {var}__veyra_sampler;\n",
                                next_binding + 1
                            ));
                            bindings.push(next_binding);
                            next_binding += 2;
                            samplers.push((var, t));
                        }
                        if len.is_some() {
                            body = split_const_index(&body, name, n)?;
                        }
                        uniforms.push(UniformDecl { name: name.clone(), ty: t, array_len: n, is_array: len.is_some(), offset: 0, stride: 0, bindings });
                    }
                }
                Some(t @ (GlslType::Bool | GlslType::BVec2 | GlslType::BVec3 | GlslType::BVec4)) => {
                    // Booleans are not host-shareable: store an int vector
                    // and convert at each use.
                    let (int_ty, ctor) = match t {
                        GlslType::Bool => ("int", "bool"),
                        GlslType::BVec2 => ("ivec2", "bvec2"),
                        GlslType::BVec3 => ("ivec3", "bvec3"),
                        _ => ("ivec4", "bvec4"),
                    };
                    for (name, len) in &d.names {
                        if len.is_some() {
                            return Err(format!("ERROR: 0: boolean uniform arrays are not supported: {name}"));
                        }
                        block_members.push_str(&format!("{int_ty} _veyra_b_{name};\n"));
                        bool_renames.push((name.clone(), format!("{ctor}(_veyra_b_{name})")));
                    }
                }
                None if d.ty.contains("sampler") => {
                    return Err(format!("ERROR: 0: unsupported uniform type {}", d.ty));
                }
                _ => {
                    for (name, len) in &d.names {
                        let suffix = len.as_ref().map(|e| format!("[{e}]")).unwrap_or_default();
                        if len.as_deref().is_some_and(|e| array_size(e) == Some(0)) {
                            // A zero-length array (three.js declares
                            // `spotLights[ 0 ]` when there are none) is
                            // never read; drop it.
                            continue;
                        }
                        block_members.push_str(&format!("{} {name}{suffix};\n", d.ty));
                    }
                }
            },
            "attribute" | "in" if !is_fragment => {
                let t = ty.ok_or_else(|| format!("ERROR: 0: unsupported attribute type {}", d.ty))?;
                for (name, len) in &d.names {
                    if len.is_some() {
                        return Err(format!("ERROR: 0: attribute arrays are not supported: {name}"));
                    }
                    let location = d.location.unwrap_or(next_attr);
                    next_attr = next_attr.max(location + 1);
                    attributes.push(InterfaceVar { name: name.clone(), ty: t, location });
                    io_decls.push_str(&format!("layout(location = {location}) in {} {name};\n", d.ty));
                }
            }
            "varying" | "in" | "out" if d.storage == "varying" || (d.storage == "in") == is_fragment => {
                let t = ty.ok_or_else(|| format!("ERROR: 0: unsupported varying type {}", d.ty))?;
                for (name, len) in &d.names {
                    let names: Vec<String> = match len {
                        None => vec![name.clone()],
                        Some(e) => {
                            let n = array_size(e).ok_or_else(|| format!("ERROR: 0: varying array size '{e}' is not a constant"))?;
                            body = split_const_index(&body, name, n)?;
                            (0..n).map(|i| format!("{name}__veyra{i}")).collect()
                        }
                    };
                    for name in names {
                        let location = match opts.varying_locations.as_ref().and_then(|m| m.get(&name)) {
                            Some(l) => *l,
                            None => {
                                while used_varying.contains(&next_varying) {
                                    next_varying += 1;
                                }
                                used_varying.push(next_varying);
                                next_varying
                            }
                        };
                        varyings.push(InterfaceVar { name: name.clone(), ty: t, location });
                        let interp = match (&d.interpolation, t.is_integer() || t.is_unsigned()) {
                            (Some(q), _) => format!("{q} "),
                            (None, true) => "flat ".to_string(),
                            _ => String::new(),
                        };
                        io_decls.push_str(&format!(
                            "layout(location = {location}) {interp}{} {} {name};\n",
                            if is_fragment { "in" } else { "out" },
                            d.ty
                        ));
                    }
                }
            }
            "out" if is_fragment => {
                for (name, _) in &d.names {
                    let location = d.location.unwrap_or(0);
                    io_decls.push_str(&format!("layout(location = {location}) out {} {name};\n", d.ty));
                    has_output = true;
                }
            }
            other => return Err(format!("ERROR: 0: unsupported declaration '{other} {}'", d.ty)),
        }
    }
    for (name, expr) in &bool_renames {
        body = replace_ident_not_member(&body, name, expr);
    }
    if !is_fragment {
        for v in &opts.extra_varyings {
            if varyings.iter().any(|x| x.name == v.name) {
                continue;
            }
            let flat = if v.ty.is_integer() || v.ty.is_unsigned() { "flat " } else { "" };
            io_decls.push_str(&format!("layout(location = {}) {flat}out {} {};\n", v.location, glsl_name(v.ty), v.name));
            varyings.push(v.clone());
        }
    }

    // Sampler-typed function parameters become a texture and a sampler,
    // rewritten only inside their own function.
    body = split_sampler_params(&body);
    let mut seen = std::collections::HashSet::new();
    samplers.retain(|(name, _)| seen.insert(name.clone()));
    for (name, ty) in &samplers {
        body = rewrite_sampler_uses(&body, name, sampler_names(*ty).2);
    }

    let mut out = String::from("#version 450\n");
    out.push_str(&structs);
    let has_block = !block_members.trim().is_empty();
    if has_block {
        out.push_str(&format!(
            "layout(std430, binding = {block_binding}) readonly buffer _VeyraUniforms {{\n{block_members}}};\n"
        ));
    }
    out.push_str(&sampler_decls);
    out.push_str(&io_decls);
    if is_fragment && !has_output && (contains_ident(&body, "gl_FragColor") || body.contains("gl_FragData")) {
        out.push_str("layout(location = 0) out vec4 _veyra_FragColor;\n");
        body = body.replace("gl_FragData[0]", "_veyra_FragColor").replace("gl_FragData[ 0 ]", "_veyra_FragColor");
        body = replace_ident(&body, "gl_FragColor", "_veyra_FragColor");
    }
    out.push_str(&body);

    if let Some(path) = std::env::var_os("VEYRA_GLSL_DUMP") {
        let _ = std::fs::write(path, &out);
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

    let mut block = None;
    if has_block {
        let var = module.global_variables.iter().find(|(_, v)| {
            v.binding.as_ref().is_some_and(|b| b.binding == block_binding) && matches!(v.space, naga::AddressSpace::Storage { .. })
        });
        if let Some((_, var)) = var {
            let size = module.types[var.ty].inner.size(module.to_ctx());
            block = Some((block_binding, size));
            if let naga::TypeInner::Struct { members, .. } = &module.types[var.ty].inner {
                for m in members {
                    let name = m.name.clone().unwrap_or_default();
                    let (name, as_bool) = match name.strip_prefix("_veyra_b_") {
                        Some(n) => (n.to_string(), true),
                        None => (name, false),
                    };
                    flatten_uniform(&module, &name, m.ty, m.offset, as_bool, block_binding, &mut uniforms)?;
                }
            }
        }
    }
    let point_corner_location = if point_sprites && stage == ShaderStage::Vertex {
        attributes.iter().find(|a| a.name == "_veyra_corner_value").map(|a| a.location)
    } else {
        None
    };
    Ok(Translated { wgsl, uniforms, block, attributes, varyings, point_corner_location, log: String::new() })
}

fn glsl_name(ty: GlslType) -> &'static str {
    match ty {
        GlslType::Float => "float",
        GlslType::Int => "int",
        GlslType::UInt => "uint",
        GlslType::Bool => "bool",
        GlslType::Vec2 => "vec2",
        GlslType::Vec3 => "vec3",
        GlslType::Vec4 => "vec4",
        GlslType::IVec2 => "ivec2",
        GlslType::IVec3 => "ivec3",
        GlslType::IVec4 => "ivec4",
        GlslType::UVec2 => "uvec2",
        GlslType::UVec3 => "uvec3",
        GlslType::UVec4 => "uvec4",
        GlslType::BVec2 => "bvec2",
        GlslType::BVec3 => "bvec3",
        GlslType::BVec4 => "bvec4",
        GlslType::Mat2 => "mat2",
        GlslType::Mat3 => "mat3",
        GlslType::Mat4 => "mat4",
        GlslType::Sampler2D => "sampler2D",
        GlslType::SamplerCube => "samplerCube",
        GlslType::Sampler2DShadow => "sampler2DShadow",
    }
}

/// Walks a block member's naga type, adding one uniform per leaf the way
/// WebGL names them: arrays of structs per element (`a[1].b`), arrays of
/// plain values as one uniform with `array_len` elements.
fn flatten_uniform(
    module: &naga::Module,
    name: &str,
    ty: naga::Handle<naga::Type>,
    offset: u32,
    as_bool: bool,
    binding: u32,
    out: &mut Vec<UniformDecl>,
) -> Result<(), String> {
    match &module.types[ty].inner {
        naga::TypeInner::Struct { members, .. } => {
            for m in members {
                let child = format!("{name}.{}", m.name.clone().unwrap_or_default());
                flatten_uniform(module, &child, m.ty, offset + m.offset, false, binding, out)?;
            }
        }
        naga::TypeInner::Array { base, size, stride } => {
            let n = match size {
                naga::ArraySize::Constant(n) => n.get() as usize,
                _ => return Err(format!("ERROR: 0: uniform '{name}' has no constant size")),
            };
            if matches!(module.types[*base].inner, naga::TypeInner::Struct { .. }) {
                for i in 0..n {
                    flatten_uniform(module, &format!("{name}[{i}]"), *base, offset + i as u32 * stride, false, binding, out)?;
                }
            } else {
                let t = leaf_type(&module.types[*base].inner, as_bool).ok_or_else(|| format!("ERROR: 0: unsupported uniform type for '{name}'"))?;
                out.push(UniformDecl { name: name.to_string(), ty: t, array_len: n, is_array: true, offset, stride: *stride, bindings: vec![binding] });
            }
        }
        inner => {
            let t = leaf_type(inner, as_bool).ok_or_else(|| format!("ERROR: 0: unsupported uniform type for '{name}'"))?;
            out.push(UniformDecl { name: name.to_string(), ty: t, array_len: 1, is_array: false, offset, stride: 0, bindings: vec![binding] });
        }
    }
    Ok(())
}

fn leaf_type(inner: &naga::TypeInner, as_bool: bool) -> Option<GlslType> {
    use naga::{ScalarKind, VectorSize};
    Some(match inner {
        naga::TypeInner::Scalar(s) => match (s.kind, as_bool) {
            (_, true) => GlslType::Bool,
            (ScalarKind::Float, _) => GlslType::Float,
            (ScalarKind::Sint, _) => GlslType::Int,
            (ScalarKind::Uint, _) => GlslType::UInt,
            _ => return None,
        },
        naga::TypeInner::Vector { size, scalar } => {
            let i = match size {
                VectorSize::Bi => 0,
                VectorSize::Tri => 1,
                VectorSize::Quad => 2,
            };
            let set = match (scalar.kind, as_bool) {
                (_, true) => [GlslType::BVec2, GlslType::BVec3, GlslType::BVec4],
                (ScalarKind::Float, _) => [GlslType::Vec2, GlslType::Vec3, GlslType::Vec4],
                (ScalarKind::Sint, _) => [GlslType::IVec2, GlslType::IVec3, GlslType::IVec4],
                (ScalarKind::Uint, _) => [GlslType::UVec2, GlslType::UVec3, GlslType::UVec4],
                _ => return None,
            };
            set[i]
        }
        naga::TypeInner::Matrix { columns, rows, .. } if (*columns as u8) == (*rows as u8) => match columns {
            VectorSize::Bi => GlslType::Mat2,
            VectorSize::Tri => GlslType::Mat3,
            VectorSize::Quad => GlslType::Mat4,
        },
        _ => return None,
    })
}

/// Parses a top-level `uniform`/`attribute`/`varying`/`in`/`out`
/// declaration, or returns None for anything else.
fn parse_decl(line: &str) -> Option<Decl> {
    let mut rest = line.trim_end_matches(';').trim();
    let mut location = None;
    let mut interpolation = None;
    loop {
        if let Some(r) = rest.strip_prefix("layout") {
            let r = r.trim_start();
            let r = r.strip_prefix('(')?;
            let close = r.find(')')?;
            for part in r[..close].split(',') {
                let mut kv = part.split('=');
                if kv.next()?.trim() == "location" {
                    location = kv.next().and_then(|v| v.trim().parse::<u32>().ok());
                }
            }
            rest = r[close + 1..].trim_start();
            continue;
        }
        let word = rest.split_whitespace().next()?;
        match word {
            "flat" | "smooth" | "noperspective" => {
                interpolation = Some(word.to_string());
                rest = rest[word.len()..].trim_start();
            }
            "centroid" | "invariant" | "highp" | "mediump" | "lowp" => rest = rest[word.len()..].trim_start(),
            _ => break,
        }
    }
    let storage = rest.split_whitespace().next()?;
    if !matches!(storage, "uniform" | "attribute" | "varying" | "in" | "out") {
        return None;
    }
    let rest = strip_precision(rest[storage.len()..].trim());
    let rest = rest.trim();
    if rest.contains('(') || rest.contains('{') {
        return None;
    }
    let ty_end = rest.find(char::is_whitespace)?;
    let ty = rest[..ty_end].to_string();
    let mut names = Vec::new();
    for part in rest[ty_end..].split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        match part.find('[') {
            Some(open) => {
                let close = part.rfind(']')?;
                names.push((part[..open].trim().to_string(), Some(part[open + 1..close].trim().to_string())));
            }
            None => names.push((part.to_string(), None)),
        }
    }
    if names.is_empty() {
        return None;
    }
    Some(Decl { storage: storage.to_string(), ty, names, location, interpolation })
}

fn array_size(expr: &str) -> Option<usize> {
    expr.trim().trim_end_matches(['u', 'U']).parse::<usize>().ok()
}

/// Rewrites `name[ 2 ]` to `name__veyra2`. Arrays of samplers and of
/// varyings are split into separate variables, which needs every index to
/// be a constant (three.js unrolls its light and shadow loops first).
fn split_const_index(code: &str, name: &str, n: usize) -> Result<String, String> {
    let b = code.as_bytes();
    let nb = name.as_bytes();
    let mut out = String::with_capacity(code.len());
    let mut i = 0;
    while i < b.len() {
        let boundary_before = i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_' || b[i - 1] == b'.');
        if boundary_before && b[i..].starts_with(nb) {
            let after = i + nb.len();
            if after == b.len() || !(b[after].is_ascii_alphanumeric() || b[after] == b'_') {
                let mut j = after;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < b.len() && b[j] == b'[' {
                    let close = code[j..].find(']').map(|k| j + k).ok_or("ERROR: 0: unterminated index")?;
                    let index = code[j + 1..close].trim();
                    let Some(k) = array_size(index) else {
                        return Err(format!("ERROR: 0: '{name}' is indexed with a non-constant expression '{index}'"));
                    };
                    if k >= n {
                        return Err(format!("ERROR: 0: index {k} out of range for '{name}'"));
                    }
                    out.push_str(&format!("{name}__veyra{k}"));
                    i = close + 1;
                    continue;
                }
            }
        }
        out.push(b[i] as char);
        i += 1;
    }
    Ok(out)
}

fn is_ident_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Rewrites function parameters of sampler type into a texture and a
/// sampler parameter, and the parameter's uses inside that function only:
/// a sampler parameter `shadow` in one function must not rename an unrelated
/// local `float shadow` in another (three.js has both).
fn split_sampler_params(code: &str) -> String {
    let lines: Vec<&str> = code.lines().collect();
    let mut out = String::with_capacity(code.len());
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim_start();
        let is_signature = line.contains('(')
            && (trimmed.ends_with('{') || trimmed.ends_with(';'))
            && ["sampler2D", "samplerCube", "sampler2DShadow"].iter().any(|t| contains_ident(line, t));
        if !is_signature {
            out.push_str(line);
            out.push('\n');
            i += 1;
            continue;
        }
        let open = line.find('(').unwrap();
        let close = line.rfind(')').unwrap_or(line.len());
        let mut params_found: Vec<(String, GlslType)> = Vec::new();
        let params: Vec<String> = line[open + 1..close]
            .split(',')
            .map(|p| {
                let words: Vec<&str> = p.split_whitespace().filter(|w| !matches!(*w, "in" | "const" | "highp" | "mediump" | "lowp")).collect();
                if words.len() == 2 {
                    if let Some(t) = GlslType::parse(words[0]).filter(|t| t.is_sampler()) {
                        let (tex, samp, _) = sampler_names(t);
                        params_found.push((words[1].to_string(), t));
                        return format!(" {tex} {0}, {samp} {0}__veyra_sampler ", words[1]);
                    }
                }
                p.to_string()
            })
            .collect();
        out.push_str(&line[..open + 1]);
        out.push_str(&params.join(","));
        out.push_str(&line[close..]);
        out.push('\n');
        i += 1;
        if !trimmed.ends_with('{') {
            continue;
        }
        // The function body runs to the brace that closes the signature's.
        let mut depth = 1i32;
        let mut fn_body = String::new();
        while i < lines.len() && depth > 0 {
            let l = lines[i];
            depth += l.matches('{').count() as i32 - l.matches('}').count() as i32;
            fn_body.push_str(l);
            fn_body.push('\n');
            i += 1;
        }
        for (name, ty) in &params_found {
            fn_body = rewrite_sampler_uses(&fn_body, name, sampler_names(*ty).2);
        }
        out.push_str(&fn_body);
    }
    out
}

/// Rewrites each use of sampler `name`: inside a texture built-in call it
/// becomes `ctor(name, name__veyra_sampler)`; passed to a user function it
/// becomes the pair `name, name__veyra_sampler`.
fn rewrite_sampler_uses(code: &str, name: &str, ctor: &str) -> String {
    let b = code.as_bytes();
    let nb = name.as_bytes();
    let mut out = String::with_capacity(code.len());
    let mut i = 0;
    while i < b.len() {
        let before_ok = i == 0 || !(is_ident_byte(b[i - 1]) || b[i - 1] == b'.');
        if before_ok && b[i..].starts_with(nb) {
            let after = i + nb.len();
            if after == b.len() || !is_ident_byte(b[after]) {
                // A declaration (`texture2D name,` in a rewritten signature)
                // is left alone: the previous word is a type.
                let prev_word = previous_word(code, i);
                let callee = enclosing_call(code, i);
                let already = matches!(callee, Some("sampler2D" | "samplerCube" | "sampler2DShadow"))
                    || code[after..].trim_start().starts_with(&format!(", {name}__veyra_sampler"));
                if !already && !matches!(prev_word, "texture2D" | "textureCube" | "sampler" | "samplerShadow") {
                    if callee.is_some_and(|c| SAMPLER_BUILTINS.contains(&c)) {
                        out.push_str(&format!("{ctor}({name}, {name}__veyra_sampler)"));
                    } else {
                        out.push_str(&format!("{name}, {name}__veyra_sampler"));
                    }
                    i = after;
                    continue;
                }
            }
        }
        out.push(b[i] as char);
        i += 1;
    }
    out
}

fn previous_word(code: &str, at: usize) -> &str {
    let b = code.as_bytes();
    let mut j = at;
    while j > 0 && b[j - 1].is_ascii_whitespace() {
        j -= 1;
    }
    let end = j;
    while j > 0 && is_ident_byte(b[j - 1]) {
        j -= 1;
    }
    &code[j..end]
}

/// The name of the function whose argument list contains byte `at`.
fn enclosing_call(code: &str, at: usize) -> Option<&str> {
    let b = code.as_bytes();
    let mut depth = 0i32;
    let mut j = at;
    while j > 0 {
        j -= 1;
        match b[j] {
            b')' => depth += 1,
            b'(' => {
                if depth == 0 {
                    let w = previous_word(code, j);
                    return if w.is_empty() { None } else { Some(w) };
                }
                depth -= 1;
            }
            b';' | b'{' | b'}' => return None,
            _ => {}
        }
    }
    None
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

/// `replace_ident` that leaves `x.name` member accesses alone.
fn replace_ident_not_member(source: &str, from: &str, to: &str) -> String {
    let bytes = source.as_bytes();
    let needle = from.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + needle.len() <= bytes.len() && &bytes[i..i + needle.len()] == needle {
            let before = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_' || bytes[i - 1] == b'.');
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
        assert_eq!(t.uniforms[0].offset, 0);
        assert_eq!(t.block.map(|b| b.0), Some(0));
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
        // Binding 64 is the fragment uniform block, 65/66 the sampler pair.
        assert!(t.wgsl.contains("binding(64)"), "{}", t.wgsl);
        assert!(t.wgsl.contains("binding(65)"), "{}", t.wgsl);
        assert!(t.wgsl.contains("binding(66)"), "{}", t.wgsl);
        assert_eq!(t.varyings[0].location, 0);
        let tint = t.uniforms.iter().find(|u| u.name == "u_tint").expect("u_tint");
        assert_eq!(tint.array_len, 2);
        assert_eq!(tint.stride, 16);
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
    fn struct_array_uniforms_get_webgl_names_and_offsets() {
        let fs = r#"precision highp float;
struct L { vec3 dir; float k; };
uniform L ls[2];
uniform float w[3];
uniform bool on;
void main() { gl_FragColor = vec4(ls[1].dir * ls[0].k * w[2], on ? 1.0 : 0.0); }"#;
        let t = translate(ShaderStage::Fragment, fs, 64).expect("translate");
        let find = |n: &str| t.uniforms.iter().find(|u| u.name == n).unwrap_or_else(|| panic!("{n}: {:?}", t.uniforms));
        assert_eq!(find("ls[0].dir").offset, 0);
        assert_eq!(find("ls[0].k").offset, 12);
        assert_eq!(find("ls[1].dir").offset, 16);
        let w = find("w");
        assert!(w.is_array && w.array_len == 3 && w.stride == 4, "{w:?}");
        assert_eq!(find("on").ty, GlslType::Bool);
    }

    #[test]
    fn preprocessor_drops_inactive_declarations_and_splits_sampler_arrays() {
        let fs = r#"#define N 1
#ifdef MISSING
uniform sampler3D never;
#endif
precision highp float;
uniform sampler2D maps[ N ];
float probe(sampler2D s, vec2 uv) { float shadow = 1.0; return texture2D(s, uv).r * shadow; }
void main() { gl_FragColor = vec4(probe(maps[ 0 ], vec2(0.5))); }"#;
        let t = translate(ShaderStage::Fragment, fs, 64).expect("translate");
        let maps = t.uniforms.iter().find(|u| u.name == "maps").expect("maps");
        assert!(maps.is_array && maps.bindings.len() == 1, "{maps:?}");
    }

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
