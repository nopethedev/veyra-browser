use veyra_gpu::webgl::*;

#[test]
fn draws_a_triangle_and_reads_it_back() {
    let mut gl = match WebGLState::new(64, 64, true, true, false) {
        Ok(gl) => gl,
        Err(e) => {
            eprintln!("skipped: {e}");
            return;
        }
    };
    let vs = gl.create_shader(VERTEX_SHADER);
    gl.shader_source(vs, "attribute vec2 a_pos; void main(){ gl_Position = vec4(a_pos, 0.0, 1.0); }".into());
    gl.compile_shader(vs);
    assert!(gl.shader_parameter(vs, COMPILE_STATUS), "{}", gl.get_shader_log(vs));
    let fs = gl.create_shader(FRAGMENT_SHADER);
    gl.shader_source(fs, "precision mediump float; void main(){ gl_FragColor = vec4(1.0, 0.0, 0.0, 1.0); }".into());
    gl.compile_shader(fs);
    assert!(gl.shader_parameter(fs, COMPILE_STATUS), "{}", gl.get_shader_log(fs));
    let p = gl.create_program();
    gl.attach_shader(p, vs);
    gl.attach_shader(p, fs);
    gl.link_program(p);
    assert!(gl.program_parameter(p, LINK_STATUS), "{}", gl.get_program_log(p));
    let b = gl.create_buffer();
    gl.bind_buffer(ARRAY_BUFFER, b);
    let verts: Vec<f32> = vec![-0.8, -0.8, 0.8, -0.8, 0.0, 0.8];
    let bytes: Vec<u8> = verts.iter().flat_map(|v| v.to_le_bytes()).collect();
    gl.buffer_data(ARRAY_BUFFER, &bytes, STATIC_DRAW);
    gl.enable_vertex_attrib_array(0);
    gl.vertex_attrib_pointer(0, 2, FLOAT, false, 0, 0);
    gl.use_program(p);
    gl.clear_color(0.0, 0.0, 1.0, 1.0);
    gl.clear(COLOR_BUFFER_BIT);
    gl.draw_arrays(TRIANGLES, 0, 3);
    let px = gl.read_pixels(0, 0, 64, 64).expect("read");
    let mut reds = 0;
    for p in px.chunks_exact(4) {
        if p[0] > 200 && p[1] < 50 { reds += 1; }
    }
    assert!(reds > 100, "red pixels {reds}");
}

#[test]
fn repeated_draws_reuse_the_pipeline_cache() {
    let mut gl = match WebGLState::new(64, 64, true, true, false) {
        Ok(gl) => gl,
        Err(e) => {
            eprintln!("skipped: {e}");
            return;
        }
    };
    let vs = gl.create_shader(VERTEX_SHADER);
    gl.shader_source(vs, "attribute vec2 a_pos; void main(){ gl_Position = vec4(a_pos, 0.0, 1.0); }".into());
    gl.compile_shader(vs);
    let fs = gl.create_shader(FRAGMENT_SHADER);
    gl.shader_source(fs, "precision mediump float; void main(){ gl_FragColor = vec4(1.0, 0.0, 0.0, 1.0); }".into());
    gl.compile_shader(fs);
    let p = gl.create_program();
    gl.attach_shader(p, vs);
    gl.attach_shader(p, fs);
    gl.link_program(p);
    assert!(gl.program_parameter(p, LINK_STATUS), "{}", gl.get_program_log(p));
    let b = gl.create_buffer();
    gl.bind_buffer(ARRAY_BUFFER, b);
    let verts: Vec<f32> = vec![-0.8, -0.8, 0.8, -0.8, 0.0, 0.8];
    let bytes: Vec<u8> = verts.iter().flat_map(|v| v.to_le_bytes()).collect();
    gl.buffer_data(ARRAY_BUFFER, &bytes, STATIC_DRAW);
    gl.enable_vertex_attrib_array(0);
    gl.vertex_attrib_pointer(0, 2, FLOAT, false, 0, 0);
    gl.use_program(p);
    gl.clear_color(0.0, 0.0, 0.0, 1.0);
    gl.clear(COLOR_BUFFER_BIT);
    gl.draw_arrays(TRIANGLES, 0, 3);
    assert_eq!(gl.pipeline_creation_count(), 1, "first draw builds one pipeline");
    gl.clear(COLOR_BUFFER_BIT);
    gl.draw_arrays(TRIANGLES, 0, 3);
    assert_eq!(gl.pipeline_creation_count(), 1, "same state reuses the pipeline");
    gl.enable(BLEND);
    gl.blend_func(SRC_ALPHA, ONE_MINUS_SRC_ALPHA);
    gl.clear(COLOR_BUFFER_BIT);
    gl.draw_arrays(TRIANGLES, 0, 3);
    assert_eq!(gl.pipeline_creation_count(), 2, "blend state changes the pipeline key");
    gl.blend_func(ONE, ZERO);
    gl.disable(BLEND);
    gl.clear(COLOR_BUFFER_BIT);
    gl.draw_arrays(TRIANGLES, 0, 3);
    assert_eq!(gl.pipeline_creation_count(), 2, "the original pipeline comes back from the cache");
}
