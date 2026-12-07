//! Runs the WebGL shader translator over shader files and reports failures.
//!
//!   cargo run -p veyra-gpu --example glsl_check -- [--pp] a.vert b.frag ...
//!
//! A `.vert` file is a vertex shader; anything else is a fragment shader.
//! `--pp` prints the preprocessed text instead of translating.

use naga::ShaderStage;
use veyra_gpu::webgl::{glsl, preprocess};

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let pp = args.iter().any(|a| a == "--pp");
    args.retain(|a| a != "--pp");
    let mut failed = 0;
    for path in &args {
        let src = std::fs::read_to_string(path).expect("readable shader");
        if pp {
            match preprocess::preprocess(&src) {
                Ok(p) => println!("// {path} (version {})\n{}", p.version, squeeze(&p.text)),
                Err(e) => println!("// {path}: preprocess error: {e}"),
            }
            continue;
        }
        let stage = if path.ends_with(".vert") { ShaderStage::Vertex } else { ShaderStage::Fragment };
        match glsl::translate(stage, &src, if stage == ShaderStage::Vertex { 0 } else { 64 }) {
            Ok(t) => println!("ok   {path}: {} uniforms, {} samplers", t.uniforms.len(), t.uniforms.iter().filter(|u| u.ty.is_sampler()).count()),
            Err(e) => {
                failed += 1;
                println!("FAIL {path}: {}", e.lines().take(6).collect::<Vec<_>>().join(" | "));
            }
        }
    }
    if failed > 0 {
        std::process::exit(1);
    }
}

fn squeeze(s: &str) -> String {
    s.lines().filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join("\n")
}
