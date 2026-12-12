//! Page-level WebGL checks.  With no GPU adapter the context is null and the
//! test reports a skip; with lavapipe/llvmpipe it exercises a real draw.
use serde_json::Value;
use veyra_engine::{LoadOptions, Page};

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("string result")
}

/// A page that answers `no-gpu` means the loader found no Vulkan adapter: the
/// context is null because `wgpu` has no device, not because a draw failed.
/// Print the loader's own message, and fail the test when `VEYRA_REQUIRE_GL`
/// is set so a missing ICD cannot turn into a silent pass.
fn no_gpu(eval_out: &str) -> bool {
    if eval_out.trim().trim_matches('"') != "no-gpu" {
        return false;
    }
    let why = veyra_gpu::last_device_error().unwrap_or_else(|| "no Vulkan adapter".to_string());
    eprintln!("skipped: page WebGL got no context: {why}");
    eprintln!(
        "hint: set VK_ICD_FILENAMES=$PWD/artifacts/gpu-sysroot/usr/share/vulkan/icd.d/lvp_icd.x86_64.json \
         and LD_LIBRARY_PATH=$PWD/artifacts/gpu-sysroot/usr/lib/x86_64-linux-gnu (lavapipe)"
    );
    if std::env::var_os("VEYRA_REQUIRE_GL").is_some() {
        panic!("page WebGL got no context while VEYRA_REQUIRE_GL is set: {why}");
    }
    true
}

#[test]
fn webgl_context_and_readpixels() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"
    (function(){
      var c = document.createElement('canvas'); c.width = 64; c.height = 64;
      var gl = c.getContext('webgl');
      if (!gl) return 'no-gpu';
      var vs = gl.createShader(gl.VERTEX_SHADER);
      gl.shaderSource(vs, 'attribute vec2 a_pos; void main(){ gl_Position = vec4(a_pos, 0.0, 1.0); }');
      gl.compileShader(vs);
      var fs = gl.createShader(gl.FRAGMENT_SHADER);
      gl.shaderSource(fs, 'precision mediump float; uniform vec4 u_color; void main(){ gl_FragColor = u_color; }');
      gl.compileShader(fs);
      var p = gl.createProgram(); gl.attachShader(p, vs); gl.attachShader(p, fs); gl.linkProgram(p);
      var b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-0.8,-0.8, 0.8,-0.8, 0.0,0.8]), gl.STATIC_DRAW);
      var loc = gl.getAttribLocation(p, 'a_pos'); gl.enableVertexAttribArray(loc); gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);
      gl.useProgram(p);
      var u = gl.getUniformLocation(p, 'u_color'); gl.uniform4f(u, 0, 1, 0, 1);
      gl.clearColor(0, 0, 1, 0); gl.clear(gl.COLOR_BUFFER_BIT); gl.drawArrays(gl.TRIANGLES, 0, 3);
      var px = new Uint8Array(64*64*4); gl.readPixels(0, 0, 64, 64, gl.RGBA, gl.UNSIGNED_BYTE, px);
      var center = (32*64+32)*4; var bottom = 0; var err = gl.getError();
      var url = c.toDataURL();
      return JSON.stringify([px[center], px[center+1], px[center+2], px[center+3], px[bottom+3], err, url.length > 100]);
    })();
    "#);
    if no_gpu(&out) { return; }
    // [red, green, blue, alpha, cleared corner alpha, error, data URL exists]
    assert_eq!(out, "[0,255,0,255,0,0,true]", "WebGL draw/readback");
}

#[test]
fn page_webgl2_context_attributes_and_readback() {
    // What a page sees: a webgl2 context with its attributes echoed, one clear,
    // one pixel read back, and the same context on a second getContext call.
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"
    (function(){
      var c = document.createElement('canvas'); c.width = 32; c.height = 32;
      var gl2 = c.getContext('webgl2');
      if (!gl2) return 'no-gpu';
      var again = c.getContext('webgl2') === gl2;
      var a = gl2.getContextAttributes() || {};
      gl2.clearColor(1, 0, 0, 1); gl2.clear(gl2.COLOR_BUFFER_BIT);
      var px = new Uint8Array(4); gl2.readPixels(1, 1, 1, 1, gl2.RGBA, gl2.UNSIGNED_BYTE, px);
      var err = gl2.getError();
      var vao = typeof gl2.createVertexArray === 'function';
      var d = document.createElement('canvas');
      var gl1 = d.getContext('webgl', {alpha: false});
      return JSON.stringify([a.alpha === false ? 0 : 1, px[0], px[1], px[2], px[3], err, again, vao, gl1 ? 1 : 0,
                             gl1 && gl1.getContextAttributes && gl1.getContextAttributes().alpha === false ? 1 : 0]);
    })();
    "#);
    if no_gpu(&out) { return; }
    let v: Value = serde_json::from_str(&out).unwrap_or(Value::Null);
    let empty: Vec<Value> = Vec::new();
    let arr = v.as_array().cloned().unwrap_or(empty);
    assert_eq!(arr.len(), 10, "probe shape {out}");
    assert_eq!(arr[0].as_u64().unwrap(), 1, "webgl2 default alpha {out}");
    assert_eq!(arr[1].as_u64().unwrap(), 255, "clear red {out}");
    assert_eq!(arr[2].as_u64().unwrap(), 0, "clear green {out}");
    assert_eq!(arr[3].as_u64().unwrap(), 0, "clear blue {out}");
    assert_eq!(arr[4].as_u64().unwrap(), 255, "alpha {out}");
    assert_eq!(arr[5].as_u64().unwrap(), 0, "GL error {out}");
    assert_eq!(arr[6].as_bool().unwrap(), true, "second getContext('webgl2') must return the same context {out}");
    assert_eq!(arr[7].as_bool().unwrap(), true, "webgl2 must expose createVertexArray {out}");
    assert_eq!(arr[8].as_u64().unwrap(), 1, "a second canvas must get a webgl1 context {out}");
    assert_eq!(arr[9].as_u64().unwrap(), 1, "getContext('webgl', {{alpha:false}}) must be honoured {out}");
}

#[test]
fn shader_errors_are_reported() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"
    (function(){
      var c = document.createElement('canvas'); var gl = c.getContext('webgl');
      if (!gl) return 'no-gpu';
      var s = gl.createShader(gl.VERTEX_SHADER);
      gl.shaderSource(s, 'attribute vec2 broken; void main(){ this is not glsl }');
      gl.compileShader(s);
      return JSON.stringify([gl.getShaderParameter(s, gl.COMPILE_STATUS), gl.getShaderInfoLog(s).indexOf('ERROR') === 0]);
    })();
    "#);
    if out.trim().trim_matches('"') == "no-gpu" { return; }
    assert_eq!(out, "[false,true]", "compile failure must be visible in the info log");
}

#[test]
fn context_loss_events_fire() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"
    (function(){
      var c = document.createElement('canvas'); var gl = c.getContext('webgl');
      if (!gl) return 'no-gpu';
      var lost = false, restored = false;
      c.addEventListener('webglcontextlost', function(){ lost = true; });
      c.addEventListener('webglcontextrestored', function(){ restored = true; });
      var ext = gl.getExtension('WEBGL_lose_context');
      ext.loseContext(); var during = gl.isContextLost();
      ext.restoreContext(); return JSON.stringify([lost, restored, during, gl.isContextLost()]);
    })();
    "#);
    if out.trim().trim_matches('"') == "no-gpu" { return; }
    assert_eq!(out, "[true,true,true,false]", "context loss/restore events");
}

#[test]
fn texture_matrix_elements_and_framebuffer() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"
    (function(){
      var c = document.createElement('canvas'); c.width = 32; c.height = 32;
      var gl = c.getContext('webgl'); if (!gl) return 'no-gpu';
      var vs = gl.createShader(gl.VERTEX_SHADER);
      gl.shaderSource(vs, `attribute vec2 a_pos; attribute vec2 a_uv; varying vec2 v_uv; uniform mat4 u_mvp;
        void main(){ v_uv = a_uv; gl_Position = u_mvp * vec4(a_pos, 0.0, 1.0); }`);
      gl.compileShader(vs);
      var fs = gl.createShader(gl.FRAGMENT_SHADER);
      gl.shaderSource(fs, `precision mediump float; varying vec2 v_uv; uniform sampler2D u_tex; uniform vec4 u_tint[2];
        void main(){ gl_FragColor = texture2D(u_tex, v_uv) * u_tint[0]; }`);
      gl.compileShader(fs);
      if (!gl.getShaderParameter(vs, gl.COMPILE_STATUS)) return 'vs:'+gl.getShaderInfoLog(vs);
      if (!gl.getShaderParameter(fs, gl.COMPILE_STATUS)) return 'fs:'+gl.getShaderInfoLog(fs);
      var p = gl.createProgram(); gl.attachShader(p, vs); gl.attachShader(p, fs); gl.linkProgram(p);
      if (!gl.getProgramParameter(p, gl.LINK_STATUS)) return 'link:'+gl.getProgramInfoLog(p);
      var tex = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, tex);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 2, 2, 0, gl.RGBA, gl.UNSIGNED_BYTE,
        new Uint8Array([255,0,0,255, 0,255,0,255, 0,0,255,255, 255,255,255,255]));
      var b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([
        -1,-1, 0,0,  1,-1, 1,0,  1,1, 1,1,  -1,1, 0,1
      ]), gl.STATIC_DRAW);
      var pos = gl.getAttribLocation(p,'a_pos'), uv = gl.getAttribLocation(p,'a_uv');
      gl.enableVertexAttribArray(pos); gl.vertexAttribPointer(pos, 2, gl.FLOAT, false, 16, 0);
      gl.enableVertexAttribArray(uv); gl.vertexAttribPointer(uv, 2, gl.FLOAT, false, 16, 8);
      var ib = gl.createBuffer(); gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, ib);
      gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, new Uint16Array([0,1,2, 0,2,3]), gl.STATIC_DRAW);
      gl.useProgram(p);
      gl.uniformMatrix4fv(gl.getUniformLocation(p,'u_mvp'), false, new Float32Array([1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1]));
      gl.uniform4fv(gl.getUniformLocation(p,'u_tint[0]'), new Float32Array([1,1,1,1]));
      gl.uniform1i(gl.getUniformLocation(p,'u_tex'), 0);
      gl.clearColor(0,0,0,1); gl.clear(gl.COLOR_BUFFER_BIT);
      gl.drawElements(gl.TRIANGLES, 6, gl.UNSIGNED_SHORT, 0);
      var px = new Uint8Array(4); gl.readPixels(16, 16, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
      var err = gl.getError();

      var ft = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, ft);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 8, 8, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
      var fb = gl.createFramebuffer(); gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
      gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, ft, 0);
      var complete = gl.checkFramebufferStatus(gl.FRAMEBUFFER) === gl.FRAMEBUFFER_COMPLETE;
      gl.clearColor(1,0,1,1); gl.clear(gl.COLOR_BUFFER_BIT);
      var fpx = new Uint8Array(4); gl.readPixels(4, 4, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, fpx);
      gl.bindFramebuffer(gl.FRAMEBUFFER, null);
      return JSON.stringify([px[0],px[1],px[2],px[3],err,complete,fpx[0],fpx[2]]);
    })();
    "#);
    if no_gpu(&out) { return; }
    let v: Value = serde_json::from_str(&out).unwrap_or(Value::Null);
    let arr = v.as_array().unwrap();
    assert!(arr[0].as_u64().unwrap() > 40, "texture sampled a colour {out}");
    assert_eq!(arr[3].as_u64().unwrap(), 255, "texture alpha {out}");
    assert_eq!(arr[4].as_u64().unwrap(), 0, "GL error {out}");
    assert_eq!(arr[5].as_bool().unwrap(), true, "framebuffer complete {out}");
    assert_eq!(arr[6].as_u64().unwrap(), 255, "framebuffer readback {out}");
}

#[test]
fn packed_byte_attributes_stride_offset_and_viewport_readback() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"
    (function(){
      var c = document.createElement('canvas'); c.width = 64; c.height = 64;
      var gl = c.getContext('webgl'); if (!gl) return 'no-gpu';
      var vs = gl.createShader(gl.VERTEX_SHADER);
      gl.shaderSource(vs, 'attribute vec2 a_pos; void main(){ gl_Position = vec4(a_pos * 2.0 - 1.0, 0.0, 1.0); }');
      gl.compileShader(vs);
      var fs = gl.createShader(gl.FRAGMENT_SHADER);
      gl.shaderSource(fs, 'precision mediump float; void main(){ gl_FragColor = vec4(1.0, 0.0, 0.0, 1.0); }');
      gl.compileShader(fs);
      if (!gl.getShaderParameter(vs, gl.COMPILE_STATUS)) return 'vs:' + gl.getShaderInfoLog(vs);
      if (!gl.getShaderParameter(fs, gl.COMPILE_STATUS)) return 'fs:' + gl.getShaderInfoLog(fs);
      var p = gl.createProgram(); gl.attachShader(p, vs); gl.attachShader(p, fs); gl.linkProgram(p);
      if (!gl.getProgramParameter(p, gl.LINK_STATUS)) return 'link:' + gl.getProgramInfoLog(p);
      var b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
      // Four vertices, each two padding bytes followed by two normalized bytes.
      gl.bufferData(gl.ARRAY_BUFFER, new Uint8Array([
        0,0, 0,0,   0,0, 255,0,
        0,0, 0,255, 0,0, 255,255
      ]), gl.STATIC_DRAW);
      gl.useProgram(p);
      var loc = gl.getAttribLocation(p, 'a_pos');
      gl.enableVertexAttribArray(loc);
      gl.vertexAttribPointer(loc, 2, gl.UNSIGNED_BYTE, true, 4, 2);
      gl.clearColor(0, 0, 1, 1); gl.clear(gl.COLOR_BUFFER_BIT);
      gl.viewport(0, 32, 64, 32);
      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      var top = new Uint8Array(4), bottom = new Uint8Array(4);
      gl.readPixels(32, 63, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, top);
      gl.readPixels(32, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, bottom);
      return JSON.stringify([bottom[0], bottom[1], bottom[2], top[0], top[1], gl.getError()]);
    })();
    "#);
    if no_gpu(&out) { return; }
    let v: Value = serde_json::from_str(&out).unwrap_or(Value::Null);
    let arr = v.as_array().unwrap();
    assert_eq!(arr[0].as_u64().unwrap(), 0, "outside viewport is still clear blue: {out}");
    assert_eq!(arr[2].as_u64().unwrap(), 255, "outside viewport blue: {out}");
    assert_eq!(arr[3].as_u64().unwrap(), 255, "drawn top half red: {out}");
    assert_eq!(arr[4].as_u64().unwrap(), 0, "top half green: {out}");
    assert_eq!(arr[5].as_u64().unwrap(), 0, "GL error: {out}");
}

#[test]
fn webgl_canvas_composites_with_alpha_and_css_size() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let ready = eval(&mut page, r#"
    (function(){
      document.body.style.margin = '0';
      document.body.style.background = 'rgb(255, 255, 255)';
      document.body.innerHTML = '';
      var c = document.createElement('canvas');
      c.width = 32; c.height = 32;
      c.style.width = '40px'; c.style.height = '40px'; c.style.display = 'block';
      document.body.append(c);
      var gl = c.getContext('webgl'); if (!gl) return 'no-gpu';
      gl.clearColor(1, 0, 0, 0.5);
      gl.clear(gl.COLOR_BUFFER_BIT);
      return 'ok';
    })();
    "#);
    if no_gpu(&ready) { return; }
    page.invalidate_paint();
    let canvas = page.paint();
    let px = canvas.get(10, 10);
    assert!(px.r > 240 && px.g > 90 && px.g < 180 && px.b > 90 && px.b < 180, "50% red over white: {px:?}");
    assert_eq!(canvas.get(60, 20).r, 255, "canvas stays inside its 40px CSS box");
}

#[test]
fn to_data_url_contains_the_drawn_frame() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"
    (function(){
      var c = document.createElement('canvas'); c.width = 8; c.height = 8;
      var gl = c.getContext('webgl'); if (!gl) return 'no-gpu';
      gl.clearColor(0.0, 1.0, 0.25, 1.0); gl.clear(gl.COLOR_BUFFER_BIT);
      return c.toDataURL('image/png');
    })();
    "#);
    if no_gpu(&out) { return; }
    let url = out.trim().trim_matches('"').to_string();
    let data = veyra_common::util::parse_data_url(&url).expect("parse data URL");
    assert_eq!(data.mime, "image/png");
    let image = veyra_paint::Image::decode(&data.bytes).expect("decode PNG");
    assert_eq!((image.width, image.height), (8, 8));
    let px = image.sample(4, 4);
    assert!(px.g > 250 && px.b < 80 && px.a > 250, "PNG holds the cleared green frame: {px:?}");
}

#[test]
fn renderbuffer_framebuffer_and_npot_error_codes() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"
    (function(){
      var c = document.createElement('canvas'); c.width = 16; c.height = 16;
      var gl = c.getContext('webgl'); if (!gl) return 'no-gpu';
      var rb = gl.createRenderbuffer();
      gl.bindRenderbuffer(gl.RENDERBUFFER, rb);
      gl.renderbufferStorage(gl.RENDERBUFFER, gl.RGBA, 8, 8);
      var fb = gl.createFramebuffer();
      gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
      gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.RENDERBUFFER, rb);
      var complete = gl.checkFramebufferStatus(gl.FRAMEBUFFER) === gl.FRAMEBUFFER_COMPLETE;
      gl.clearColor(0, 0, 1, 1); gl.clear(gl.COLOR_BUFFER_BIT);
      var px = new Uint8Array(4); gl.readPixels(4, 4, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
      gl.bindFramebuffer(gl.FRAMEBUFFER, null);

      var tex = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, tex);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 3, 3, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
      gl.generateMipmap(gl.TEXTURE_2D);
      var npotError = gl.getError();
      return JSON.stringify([complete, px[2], npotError]);
    })();
    "#);
    if no_gpu(&out) { return; }
    let v: Value = serde_json::from_str(&out).unwrap_or(Value::Null);
    let arr = v.as_array().unwrap();
    assert_eq!(arr[0].as_bool().unwrap(), true, "renderbuffer FBO complete: {out}");
    assert_eq!(arr[1].as_u64().unwrap(), 255, "renderbuffer readback: {out}");
    assert_eq!(arr[2].as_u64().unwrap(), 1282, "NPOT generateMipmap is INVALID_OPERATION: {out}");
}

#[test]
fn scissor_clear_only_touches_the_box() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"
    (function(){
      var c = document.createElement('canvas'); c.width = 16; c.height = 16;
      var gl = c.getContext('webgl'); if (!gl) return 'no-gpu';
      gl.clearColor(0, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT);
      gl.enable(gl.SCISSOR_TEST);
      gl.scissor(0, 8, 16, 8);
      gl.clearColor(1, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT);
      gl.disable(gl.SCISSOR_TEST);
      var bottom = new Uint8Array(4), top = new Uint8Array(4);
      gl.readPixels(8, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, bottom);
      gl.readPixels(8, 15, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, top);
      return JSON.stringify([bottom[0], top[0], gl.getError()]);
    })();
    "#);
    if no_gpu(&out) { return; }
    assert_eq!(out, "[0,255,0]", "scissor clear: {out}");
}

#[test]
fn blend_func_draws_translucent_over_the_clear_colour() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"
    (function(){
      var c = document.createElement('canvas'); c.width = 16; c.height = 16;
      var gl = c.getContext('webgl'); if (!gl) return 'no-gpu';
      var vs = gl.createShader(gl.VERTEX_SHADER);
      gl.shaderSource(vs, 'attribute vec2 a_pos; void main(){ gl_Position = vec4(a_pos, 0.0, 1.0); }');
      gl.compileShader(vs);
      var fs = gl.createShader(gl.FRAGMENT_SHADER);
      gl.shaderSource(fs, 'precision mediump float; void main(){ gl_FragColor = vec4(1.0, 0.0, 0.0, 0.5); }');
      gl.compileShader(fs);
      var p = gl.createProgram(); gl.attachShader(p, vs); gl.attachShader(p, fs); gl.linkProgram(p);
      var b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 1,-1, -1,1, 1,1]), gl.STATIC_DRAW);
      gl.useProgram(p);
      var loc = gl.getAttribLocation(p, 'a_pos'); gl.enableVertexAttribArray(loc);
      gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);
      gl.clearColor(1, 1, 1, 1); gl.clear(gl.COLOR_BUFFER_BIT);
      gl.enable(gl.BLEND); gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      var px = new Uint8Array(4); gl.readPixels(8, 8, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
      return JSON.stringify([px[0], px[1], px[2], px[3], gl.getError()]);
    })();
    "#);
    if no_gpu(&out) { return; }
    let v: Value = serde_json::from_str(&out).unwrap_or(Value::Null);
    let a = v.as_array().unwrap();
    assert_eq!(a[0].as_u64().unwrap(), 255, "red stays saturated: {out}");
    assert!(a[1].as_u64().unwrap() >= 120 && a[1].as_u64().unwrap() <= 135, "half red over white green: {out}");
    assert_eq!(a[4].as_u64().unwrap(), 0, "no GL error: {out}");
}

#[test]
fn depth_test_keeps_the_nearer_quad() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"
    (function(){
      var c = document.createElement('canvas'); c.width = 16; c.height = 16;
      var gl = c.getContext('webgl'); if (!gl) return 'no-gpu';
      var vs = gl.createShader(gl.VERTEX_SHADER);
      gl.shaderSource(vs, 'attribute vec2 a_pos; uniform float u_z; void main(){ gl_Position = vec4(a_pos, u_z, 1.0); }');
      gl.compileShader(vs);
      var fs = gl.createShader(gl.FRAGMENT_SHADER);
      gl.shaderSource(fs, 'precision mediump float; uniform vec4 u_c; void main(){ gl_FragColor = u_c; }');
      gl.compileShader(fs);
      var p = gl.createProgram(); gl.attachShader(p, vs); gl.attachShader(p, fs); gl.linkProgram(p);
      var b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 1,-1, -1,1, 1,1]), gl.STATIC_DRAW);
      gl.useProgram(p);
      var loc = gl.getAttribLocation(p, 'a_pos'); gl.enableVertexAttribArray(loc);
      gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);
      var z = gl.getUniformLocation(p, 'u_z'), col = gl.getUniformLocation(p, 'u_c');
      gl.clearColor(0, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
      gl.enable(gl.DEPTH_TEST); gl.depthFunc(gl.LESS);
      gl.uniform1f(z, -0.5); gl.uniform4f(col, 1, 0, 0, 1); gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      gl.uniform1f(z, 0.5); gl.uniform4f(col, 0, 1, 0, 1); gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      var px = new Uint8Array(4); gl.readPixels(8, 8, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
      return JSON.stringify([px[0], px[1], gl.getError()]);
    })();
    "#);
    if no_gpu(&out) { return; }
    assert_eq!(out, "[255,0,0]", "nearer red quad wins: {out}");
}

#[test]
fn tex_image_2d_accepts_a_canvas_source() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"
    (function(){
      var src = document.createElement('canvas'); src.width = 2; src.height = 2;
      var x = src.getContext('2d'); x.fillStyle = 'rgb(255, 0, 0)'; x.fillRect(0, 0, 2, 2);
      var c = document.createElement('canvas'); c.width = 16; c.height = 16;
      var gl = c.getContext('webgl'); if (!gl) return 'no-gpu';
      var vs = gl.createShader(gl.VERTEX_SHADER);
      gl.shaderSource(vs, 'attribute vec2 a_pos; void main(){ gl_Position = vec4(a_pos, 0.0, 1.0); }'); gl.compileShader(vs);
      var fs = gl.createShader(gl.FRAGMENT_SHADER);
      gl.shaderSource(fs, 'precision mediump float; uniform sampler2D u_tex; void main(){ gl_FragColor = texture2D(u_tex, vec2(0.5)); }'); gl.compileShader(fs);
      var p = gl.createProgram(); gl.attachShader(p, vs); gl.attachShader(p, fs); gl.linkProgram(p);
      var tex = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, tex);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, src);
      var b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 1,-1, -1,1, 1,1]), gl.STATIC_DRAW);
      gl.useProgram(p); var loc = gl.getAttribLocation(p, 'a_pos');
      gl.enableVertexAttribArray(loc); gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);
      gl.uniform1i(gl.getUniformLocation(p, 'u_tex'), 0);
      gl.clearColor(0, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT);
      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      var px = new Uint8Array(4); gl.readPixels(8, 8, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
      return JSON.stringify([px[0], px[1], gl.getError()]);
    })();
    "#);
    if no_gpu(&out) { return; }
    assert_eq!(out, "[255,0,0]", "canvas texture source: {out}");
}

#[test]
fn integer_uniform_reaches_the_shader_as_an_int() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"
    (function(){
      var c = document.createElement('canvas'); c.width = 8; c.height = 8;
      var gl = c.getContext('webgl'); if (!gl) return 'no-gpu';
      var vs = gl.createShader(gl.VERTEX_SHADER);
      gl.shaderSource(vs, 'attribute vec2 p; void main(){ gl_Position = vec4(p, 0.0, 1.0); }'); gl.compileShader(vs);
      var fs = gl.createShader(gl.FRAGMENT_SHADER);
      gl.shaderSource(fs, 'precision mediump float; uniform int u_mode; void main(){ gl_FragColor = u_mode == 1 ? vec4(1.0,0.0,0.0,1.0) : vec4(0.0,1.0,0.0,1.0); }'); gl.compileShader(fs);
      var p = gl.createProgram(); gl.attachShader(p, vs); gl.attachShader(p, fs); gl.linkProgram(p);
      var b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 1,-1, -1,1, 1,1]), gl.STATIC_DRAW);
      gl.useProgram(p); var loc = gl.getAttribLocation(p, 'p');
      gl.enableVertexAttribArray(loc); gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);
      gl.uniform1i(gl.getUniformLocation(p, 'u_mode'), 1);
      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      var px = new Uint8Array(4); gl.readPixels(4, 4, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px);
      return JSON.stringify([px[0], px[1], gl.getError()]);
    })();
    "#);
    if no_gpu(&out) { return; }
    assert_eq!(out, "[255,0,0]", "integer uniform: {out}");
}

#[test]
fn programmable_point_size_and_point_coord() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"
    (function(){
      var c = document.createElement('canvas'); c.width = 64; c.height = 64;
      var gl = c.getContext('webgl'); if (!gl) return 'no-gpu';
      var vs = gl.createShader(gl.VERTEX_SHADER);
      gl.shaderSource(vs, 'attribute vec2 a_pos; uniform float u_size; void main(){ gl_PointSize = u_size; gl_Position = vec4(a_pos, 0.0, 1.0); }');
      gl.compileShader(vs);
      var vlog = gl.getShaderInfoLog(vs);
      var fs = gl.createShader(gl.FRAGMENT_SHADER);
      gl.shaderSource(fs, 'precision mediump float; void main(){ gl_FragColor = vec4(gl_PointCoord, 0.25, 1.0); }');
      gl.compileShader(fs);
      var flog = gl.getShaderInfoLog(fs);
      var p = gl.createProgram(); gl.attachShader(p, vs); gl.attachShader(p, fs); gl.linkProgram(p);
      var linked = gl.getProgramParameter(p, gl.LINK_STATUS);
      var plog = gl.getProgramInfoLog(p);
      var b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([0,0]), gl.STATIC_DRAW);
      gl.useProgram(p);
      var loc = gl.getAttribLocation(p, 'a_pos');
      gl.enableVertexAttribArray(loc); gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);
      gl.uniform1f(gl.getUniformLocation(p, 'u_size'), 24.0);
      gl.clearColor(0,0,0,1); gl.clear(gl.COLOR_BUFFER_BIT);
      gl.drawArrays(gl.POINTS, 0, 1);
      gl.viewport(0,0,32,32); gl.clear(gl.COLOR_BUFFER_BIT); gl.drawArrays(gl.POINTS, 0, 1);
      function px(x,y){ var a = new Uint8Array(4); gl.readPixels(x,y,1,1,gl.RGBA,gl.UNSIGNED_BYTE,a); return [a[0],a[1],a[2],a[3]]; }
      var small_inside = px(26,16), small_outside = px(30,16);
      gl.viewport(0,0,64,64); gl.clear(gl.COLOR_BUFFER_BIT); gl.drawArrays(gl.POINTS, 0, 1);
      return JSON.stringify({
        vlog: vlog, flog: flog, linked: linked, plog: plog,
        center: px(32,32), inside: px(39,39), outside: px(48,32),
        small_inside: small_inside, small_outside: small_outside,
        top_left: px(27,37), bottom_right: px(37,27), err: gl.getError()
      });
    })();
    "#);
    if no_gpu(&out) { return; }
    let v: Value = serde_json::from_str(&out).expect("json");
    assert_eq!(v["linked"], true, "shader/program: {out}");
    assert_eq!(v["err"], 0, "GL error: {out}");
    assert!(v["center"][3].as_u64().unwrap() > 200, "point center is drawn: {out}");
    assert!(v["inside"][3].as_u64().unwrap() > 200, "24px point reaches x=39: {out}");
    assert_eq!(v["outside"][0].as_u64().unwrap(), 0, "point does not cover x=48: {out}");
    assert_eq!(v["outside"][1].as_u64().unwrap(), 0, "point does not cover x=48: {out}");
    assert!(v["small_inside"][0].as_u64().unwrap() > 0, "point size is in viewport pixels, inside x=26: {out}");
    assert_eq!(v["small_outside"][0].as_u64().unwrap(), 0, "half viewport does not double point size: {out}");
    let tl = v["top_left"].clone();
    let br = v["bottom_right"].clone();
    assert!(br[0].as_u64().unwrap() > tl[0].as_u64().unwrap(), "gl_PointCoord.x grows right: {out}");
    assert!(br[1].as_u64().unwrap() > tl[1].as_u64().unwrap(), "gl_PointCoord.y grows down: {out}");
}

#[test]
fn vertex_array_objects_keep_attribute_state() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"
    (function(){
      var c = document.createElement('canvas'); c.width = 64; c.height = 64;
      var gl = c.getContext('webgl'); if (!gl) return 'no-gpu';
      var vs = gl.createShader(gl.VERTEX_SHADER);
      gl.shaderSource(vs, 'attribute vec2 a_pos; void main(){ gl_Position = vec4(a_pos, 0.0, 1.0); }'); gl.compileShader(vs);
      var fs = gl.createShader(gl.FRAGMENT_SHADER);
      gl.shaderSource(fs, 'precision mediump float; void main(){ gl_FragColor = vec4(0.0, 1.0, 0.0, 1.0); }'); gl.compileShader(fs);
      var p = gl.createProgram(); gl.attachShader(p, vs); gl.attachShader(p, fs); gl.linkProgram(p);
      gl.useProgram(p);
      var loc = gl.getAttribLocation(p, 'a_pos');
      var a = gl.createVertexArray(), b = gl.createVertexArray();
      var left = gl.createBuffer(); gl.bindVertexArray(a); gl.bindBuffer(gl.ARRAY_BUFFER, left);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 0,-1, -1,1]), gl.STATIC_DRAW);
      gl.enableVertexAttribArray(loc); gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);
      var ia = gl.createBuffer(); gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, ia); gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, new Uint16Array([0,1,2]), gl.STATIC_DRAW);
      var right = gl.createBuffer(); gl.bindVertexArray(b); gl.bindBuffer(gl.ARRAY_BUFFER, right);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([0,-1, 1,-1, 1,1]), gl.STATIC_DRAW);
      gl.enableVertexAttribArray(loc); gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);
      var ib = gl.createBuffer(); gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, ib); gl.bufferData(gl.ELEMENT_ARRAY_BUFFER, new Uint16Array([0,1,2]), gl.STATIC_DRAW);

      function px(x){ var v = new Uint8Array(4); gl.readPixels(x,32,1,1,gl.RGBA,gl.UNSIGNED_BYTE,v); return v[1]; }
      gl.bindVertexArray(a); gl.clearColor(0,0,0,1); gl.clear(gl.COLOR_BUFFER_BIT); gl.drawElements(gl.TRIANGLES, 3, gl.UNSIGNED_SHORT, 0);
      var aLeft = px(10), aRight = px(54);
      gl.bindVertexArray(b); gl.clear(gl.COLOR_BUFFER_BIT); gl.drawElements(gl.TRIANGLES, 3, gl.UNSIGNED_SHORT, 0);
      var bLeft = px(10), bRight = px(54);
      var bound = gl.getParameter(gl.VERTEX_ARRAY_BINDING) !== null;
      var is = gl.isVertexArray(b);
      gl.deleteVertexArray(b);
      var deleted = gl.isVertexArray(b);
      gl.bindVertexArray(null);
      return JSON.stringify([aLeft,aRight,bLeft,bRight,bound,is,deleted,gl.getError()]);
    })();
    "#);
    if no_gpu(&out) { return; }
    assert_eq!(out, "[255,0,0,255,true,true,false,0]", "VAO attribute state: {out}");
}

#[test]
fn cube_map_faces_are_sampled_by_direction() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"
    (function(){
      var c = document.createElement('canvas'); c.width = 16; c.height = 16;
      var gl = c.getContext('webgl'); if (!gl) return 'no-gpu';
      var vs = gl.createShader(gl.VERTEX_SHADER);
      gl.shaderSource(vs, 'attribute vec2 a_pos; void main(){ gl_Position = vec4(a_pos, 0.0, 1.0); }'); gl.compileShader(vs);
      var fs = gl.createShader(gl.FRAGMENT_SHADER);
      gl.shaderSource(fs, 'precision mediump float; uniform samplerCube u_cube; uniform vec3 u_dir; void main(){ gl_FragColor = textureCube(u_cube, u_dir); }'); gl.compileShader(fs);
      var p = gl.createProgram(); gl.attachShader(p, vs); gl.attachShader(p, fs); gl.linkProgram(p);
      var linked = gl.getProgramParameter(p, gl.LINK_STATUS), plog = gl.getProgramInfoLog(p);
      gl.useProgram(p);
      var b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 1,-1, -1,1, 1,1]), gl.STATIC_DRAW);
      var loc = gl.getAttribLocation(p, 'a_pos');
      gl.enableVertexAttribArray(loc); gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);
      var tex = gl.createTexture(); gl.bindTexture(gl.TEXTURE_CUBE_MAP, tex);
      gl.texParameteri(gl.TEXTURE_CUBE_MAP, gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR);
      gl.texParameteri(gl.TEXTURE_CUBE_MAP, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
      var faces = [gl.TEXTURE_CUBE_MAP_POSITIVE_X, gl.TEXTURE_CUBE_MAP_NEGATIVE_X, gl.TEXTURE_CUBE_MAP_POSITIVE_Y, gl.TEXTURE_CUBE_MAP_NEGATIVE_Y, gl.TEXTURE_CUBE_MAP_POSITIVE_Z, gl.TEXTURE_CUBE_MAP_NEGATIVE_Z];
      var colors = [[255,0,0,255],[0,255,0,255],[0,0,255,255],[255,255,0,255],[255,0,255,255],[0,255,255,255]];
      for (var i=0;i<6;i++) {
        var c = colors[i], texels = [];
        for (var k=0;k<4;k++) texels = texels.concat(c);
        gl.texImage2D(faces[i], 0, gl.RGBA, 2, 2, 0, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(texels));
      }
      gl.generateMipmap(gl.TEXTURE_CUBE_MAP);
      var mipErr = gl.getError();
      var u = gl.getUniformLocation(p, 'u_dir');
      var dirs = [[1,0,0],[-1,0,0],[0,1,0],[0,-1,0],[0,0,1],[0,0,-1]];
      var got = [];
      for (var i=0;i<6;i++) {
        gl.clearColor(0,0,0,1); gl.clear(gl.COLOR_BUFFER_BIT);
        gl.uniform3f(u, dirs[i][0], dirs[i][1], dirs[i][2]);
        gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
        var a = new Uint8Array(4); gl.readPixels(8,8,1,1,gl.RGBA,gl.UNSIGNED_BYTE,a);
        got.push([a[0],a[1],a[2]]);
      }
      return JSON.stringify({linked: linked, plog: plog, got: got, mipErr: mipErr, err: gl.getError()});
    })();
    "#);
    if no_gpu(&out) { return; }
    let v: Value = serde_json::from_str(&out).expect("json");
    assert_eq!(v["linked"], true, "cube shader/program: {out}");
    assert_eq!(v["err"], 0, "GL error: {out}");
    assert_eq!(v["mipErr"], 0, "cube generateMipmap: {out}");
    let got = v["got"].as_array().unwrap();
    let expected = [[255,0,0],[0,255,0],[0,0,255],[255,255,0],[255,0,255],[0,255,255]];
    for (i, e) in expected.iter().enumerate() {
        for (j, c) in e.iter().enumerate() {
            assert!(got[i][j].as_u64().unwrap() > 200 || (*c == 0 && got[i][j].as_u64().unwrap() < 40),
                "cube face {i} channel {j}: {out}");
        }
    }
}

#[test]
fn frag_coord_uses_the_gl_bottom_left_origin() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"
    (function(){
      var c = document.createElement('canvas'); c.width = 64; c.height = 64;
      var gl = c.getContext('webgl'); if (!gl) return 'no-gpu';
      var vs = gl.createShader(gl.VERTEX_SHADER);
      gl.shaderSource(vs, 'attribute vec2 p; void main(){ gl_Position = vec4(p, 0.0, 1.0); }'); gl.compileShader(vs);
      var fs = gl.createShader(gl.FRAGMENT_SHADER);
      gl.shaderSource(fs, 'precision mediump float; void main(){ gl_FragColor = vec4(gl_FragCoord.y / 64.0, 0.0, 0.0, 1.0); }'); gl.compileShader(fs);
      var p = gl.createProgram(); gl.attachShader(p, vs); gl.attachShader(p, fs); gl.linkProgram(p);
      var b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
      gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 1,-1, -1,1, 1,1]), gl.STATIC_DRAW);
      gl.useProgram(p); var loc = gl.getAttribLocation(p, 'p');
      gl.enableVertexAttribArray(loc); gl.vertexAttribPointer(loc, 2, gl.FLOAT, false, 0, 0);
      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      function red(x,y){ var a = new Uint8Array(4); gl.readPixels(x,y,1,1,gl.RGBA,gl.UNSIGNED_BYTE,a); return a[0]; }
      return JSON.stringify([red(32,8), red(32,56), gl.getError()]);
    })();
    "#);
    if no_gpu(&out) { return; }
    let v: Value = serde_json::from_str(&out).expect("json");
    let low = v[0].as_u64().unwrap();
    let high = v[1].as_u64().unwrap();
    assert!(low < 50, "bottom fragment has GL y near 8: {out}");
    assert!(high > 200, "top fragment has GL y near 56: {out}");
    assert_eq!(v[2].as_u64().unwrap(), 0, "GL error: {out}");
}

#[test]
fn struct_array_and_sampler_array_uniforms_match_chromium() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"(function(){
var c=document.createElement('canvas');c.width=8;c.height=8;const gl=c.getContext('webgl');if(!gl)return 'no-gpu';
const vs=`attribute vec2 p; uniform mat4 m[2]; varying vec4 v[2];
void main(){ v[0]=m[0]*vec4(1.0,2.0,3.0,1.0); v[1]=m[1][3]; gl_Position=vec4(p,0.0,1.0);} `;
const fs=`precision highp float; struct L { vec3 dir; float k; }; uniform L ls[2]; uniform sampler2D t[2]; uniform int mode; uniform bool flag; varying vec4 v[2];
void main(){ vec4 c=vec4(0.0);
 if(mode==0) c=v[0]/10.0; else if(mode==1) c=v[1]/10.0; else if(mode==2) c=vec4(ls[1].dir, ls[0].k);
 else if(mode==3) c=texture2D(t[1], vec2(0.5)); else if(mode==4) c=vec4(flag?1.0:0.0, 0.5,0.25,1.0);
 gl_FragColor=c; }`;
function sh(t,s){const x=gl.createShader(t);gl.shaderSource(x,s);gl.compileShader(x);if(!gl.getShaderParameter(x,gl.COMPILE_STATUS))throw gl.getShaderInfoLog(x);return x}
const pr=gl.createProgram();gl.attachShader(pr,sh(gl.VERTEX_SHADER,vs));gl.attachShader(pr,sh(gl.FRAGMENT_SHADER,fs));gl.linkProgram(pr);
if(!gl.getProgramParameter(pr,gl.LINK_STATUS))throw gl.getProgramInfoLog(pr);gl.useProgram(pr);
const b=gl.createBuffer();gl.bindBuffer(gl.ARRAY_BUFFER,b);gl.bufferData(gl.ARRAY_BUFFER,new Float32Array([-1,-1,3,-1,-1,3]),gl.STATIC_DRAW);
const loc=gl.getAttribLocation(pr,'p');gl.enableVertexAttribArray(loc);gl.vertexAttribPointer(loc,2,gl.FLOAT,false,0,0);
const m=new Float32Array(32);for(let i=0;i<32;i++)m[i]=(i%16)*0.05+(i>=16?0.2:0);
gl.uniformMatrix4fv(gl.getUniformLocation(pr,'m[0]'),false,m);
gl.uniform3f(gl.getUniformLocation(pr,'ls[1].dir'),0.1,0.2,0.3);gl.uniform1f(gl.getUniformLocation(pr,'ls[0].k'),0.4);
gl.uniform1i(gl.getUniformLocation(pr,'flag'),1);
function tex(u,col){const t=gl.createTexture();gl.activeTexture(gl.TEXTURE0+u);gl.bindTexture(gl.TEXTURE_2D,t);gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,1,1,0,gl.RGBA,gl.UNSIGNED_BYTE,new Uint8Array(col));gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,gl.NEAREST);}
tex(0,[255,0,0,255]);tex(3,[0,0,255,255]);gl.uniform1iv(gl.getUniformLocation(pr,'t[0]'),[0,3]);
const out=[];const px=new Uint8Array(4);
for(let mode=0;mode<5;mode++){gl.uniform1i(gl.getUniformLocation(pr,'mode'),mode);gl.drawArrays(gl.TRIANGLES,0,3);gl.readPixels(1,1,1,1,gl.RGBA,gl.UNSIGNED_BYTE,px);out.push(mode+':'+Array.from(px).join('/'));}
const n=gl.getProgramParameter(pr,gl.ACTIVE_UNIFORMS);const names=[];for(let i=0;i<n;i++){const a=gl.getActiveUniform(pr,i);names.push(a.name+'#'+a.size+'@'+a.type);}
return out.join(' ')+' | '+names.sort().join(',');
})();"#);
    if out.trim().trim_matches('"') == "no-gpu" { return; }
    // Values and active-uniform names recorded from Chromium.
    assert_eq!(
        out,
        "0:56/65/74/83 1:20/22/23/24 2:26/51/76/102 3:0/0/255/255 4:255/128/64/255 | flag#1@35670,ls[0].dir#1@35665,ls[0].k#1@5126,ls[1].dir#1@35665,ls[1].k#1@5126,m[0]#2@35676,mode#1@5124,t[0]#2@35678"
    );
}

#[test]
fn render_to_texture_keeps_gl_row_order_and_base_level_sampling() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"(function(){
var c=document.createElement('canvas');c.width=8;c.height=8;const gl=c.getContext('webgl');if(!gl)return 'no-gpu';
function sh(t,s){const x=gl.createShader(t);gl.shaderSource(x,s);gl.compileShader(x);if(!gl.getShaderParameter(x,gl.COMPILE_STATUS))throw gl.getShaderInfoLog(x);return x}
function prog(vs,fs){const p=gl.createProgram();gl.attachShader(p,sh(gl.VERTEX_SHADER,vs));gl.attachShader(p,sh(gl.FRAGMENT_SHADER,fs));gl.linkProgram(p);return p}
const fill=prog('attribute vec2 p; void main(){gl_Position=vec4(p,0.0,1.0);}','precision highp float; uniform vec4 col; void main(){gl_FragColor=col;}');
const samp=prog('attribute vec2 p; void main(){gl_Position=vec4(p,0.0,1.0);}','precision highp float; uniform sampler2D t[1]; uniform vec2 uv; vec4 look(sampler2D s, vec2 c){return texture2D(s,c);} vec4 outer(sampler2D s2, vec2 c){return look(s2,c)*0.5+look(s2,c)*0.5;} void main(){gl_FragColor=outer(t[0],uv);}');
const b=gl.createBuffer();gl.bindBuffer(gl.ARRAY_BUFFER,b);
function quad(x0,y0,x1,y1){gl.bufferData(gl.ARRAY_BUFFER,new Float32Array([x0,y0,x1,y0,x0,y1,x1,y0,x1,y1,x0,y1]),gl.STATIC_DRAW);gl.enableVertexAttribArray(0);gl.vertexAttribPointer(0,2,gl.FLOAT,false,0,0);gl.drawArrays(gl.TRIANGLES,0,6);}
const tex=gl.createTexture();gl.bindTexture(gl.TEXTURE_2D,tex);gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,4,4,0,gl.RGBA,gl.UNSIGNED_BYTE,null);
gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,gl.NEAREST);gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MAG_FILTER,gl.NEAREST);
const fb=gl.createFramebuffer();gl.bindFramebuffer(gl.FRAMEBUFFER,fb);gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,tex,0);
gl.viewport(0,0,4,4);gl.clearColor(0,0,1,1);gl.clear(gl.COLOR_BUFFER_BIT);
gl.useProgram(fill);gl.uniform4f(gl.getUniformLocation(fill,'col'),1,0,0,1);quad(-1,-1,1,0); // bottom half red
gl.uniform4f(gl.getUniformLocation(fill,'col'),0,1,0,1);quad(-1,-1,0,1); // left half green
const px=new Uint8Array(4);const out=[];
gl.readPixels(0,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,px);out.push('fb00:'+Array.from(px).join('/'));
gl.readPixels(3,0,1,1,gl.RGBA,gl.UNSIGNED_BYTE,px);out.push('fb30:'+Array.from(px).join('/'));
gl.readPixels(3,3,1,1,gl.RGBA,gl.UNSIGNED_BYTE,px);out.push('fb33:'+Array.from(px).join('/'));
gl.bindFramebuffer(gl.FRAMEBUFFER,null);gl.viewport(0,0,8,8);gl.useProgram(samp);gl.uniform1i(gl.getUniformLocation(samp,'t[0]'),0);
for(const [u,v] of [[0.1,0.1],[0.9,0.1],[0.9,0.9],[0.1,0.9]]){gl.uniform2f(gl.getUniformLocation(samp,'uv'),u,v);quad(-1,-1,1,1);gl.readPixels(4,4,1,1,gl.RGBA,gl.UNSIGNED_BYTE,px);out.push(u+','+v+':'+Array.from(px).join('/'));}
// A cleared 64x64 target sampled heavily minified must read its base level.
const big=gl.createTexture();gl.bindTexture(gl.TEXTURE_2D,big);gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,64,64,0,gl.RGBA,gl.UNSIGNED_BYTE,null);
gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,gl.NEAREST);gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MAG_FILTER,gl.NEAREST);
const fb2=gl.createFramebuffer();gl.bindFramebuffer(gl.FRAMEBUFFER,fb2);gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,big,0);
gl.viewport(0,0,64,64);gl.clearColor(1,1,1,1);gl.clear(gl.COLOR_BUFFER_BIT);gl.bindFramebuffer(gl.FRAMEBUFFER,null);gl.viewport(0,0,8,8);
const mini=prog('attribute vec2 p; varying vec2 uv; void main(){uv=p*40.0;gl_Position=vec4(p,0.0,1.0);}','precision highp float; uniform sampler2D t; varying vec2 uv; void main(){gl_FragColor=texture2D(t,uv);}');
gl.useProgram(mini);gl.uniform1i(gl.getUniformLocation(mini,'t'),0);quad(-1,-1,1,1);gl.readPixels(2,2,1,1,gl.RGBA,gl.UNSIGNED_BYTE,px);out.push('min:'+Array.from(px).join('/'));
return out.join(' ');
})();"#);
    if out.trim().trim_matches('"') == "no-gpu" { return; }
    // Recorded from Chromium; the last entry is the minified base-level read.
    assert_eq!(
        out,
        "fb00:0/255/0/255 fb30:255/0/0/255 fb33:0/0/255/255 0.1,0.1:0/255/0/255 0.9,0.1:255/0/0/255 0.9,0.9:0/0/255/255 0.1,0.9:0/255/0/255 min:255/255/255/255"
    );
}

#[test]
fn webgl2_storage_half_float_shadow_compare_and_instancing() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"(function(){
var c=document.createElement('canvas');c.width=8;c.height=8;const gl=c.getContext('webgl2');if(!gl)return 'no-gpu';
function sh(t,s){const x=gl.createShader(t);gl.shaderSource(x,s);gl.compileShader(x);if(!gl.getShaderParameter(x,gl.COMPILE_STATUS))throw new Error(gl.getShaderInfoLog(x));return x}
function prog(vs,fs){const p=gl.createProgram();gl.attachShader(p,sh(gl.VERTEX_SHADER,vs));gl.attachShader(p,sh(gl.FRAGMENT_SHADER,fs));gl.linkProgram(p);if(!gl.getProgramParameter(p,gl.LINK_STATUS))throw new Error(gl.getProgramInfoLog(p));return p}
const out=[gl.getParameter(gl.VERSION).slice(0,9)];const px=new Uint8Array(4);
const b=gl.createBuffer();gl.bindBuffer(gl.ARRAY_BUFFER,b);gl.bufferData(gl.ARRAY_BUFFER,new Float32Array([-1,-1,1,-1,-1,1,1,-1,1,1,-1,1]),gl.STATIC_DRAW);
// 1. half-float RG texture via texStorage2D + texSubImage2D
const t=gl.createTexture();gl.bindTexture(gl.TEXTURE_2D,t);gl.texStorage2D(gl.TEXTURE_2D,1,gl.RG16F,2,2);
const h=new Uint16Array(8);h.fill(0x3800);/*0.5*/ gl.texSubImage2D(gl.TEXTURE_2D,0,0,0,2,2,gl.RG,gl.HALF_FLOAT,h);
gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,gl.NEAREST);gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MAG_FILTER,gl.NEAREST);
const p1=prog('#version 300 es\nin vec2 p; void main(){gl_Position=vec4(p,0.0,1.0);}','#version 300 es\nprecision highp float; uniform sampler2D t; out vec4 o; void main(){o=vec4(texture(t,vec2(0.5)).rg,0.25,1.0);}');
gl.useProgram(p1);gl.enableVertexAttribArray(0);gl.vertexAttribPointer(0,2,gl.FLOAT,false,0,0);gl.drawArrays(gl.TRIANGLES,0,6);
gl.readPixels(4,4,1,1,gl.RGBA,gl.UNSIGNED_BYTE,px);out.push('half:'+Array.from(px).join('/'));
// 2. depth-only framebuffer rendered at z=0 for x<0, sampled with sampler2DShadow
const d=gl.createTexture();gl.bindTexture(gl.TEXTURE_2D,d);gl.texStorage2D(gl.TEXTURE_2D,1,gl.DEPTH_COMPONENT24,4,4);
gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,gl.NEAREST);gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MAG_FILTER,gl.NEAREST);
gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_COMPARE_MODE,gl.COMPARE_REF_TO_TEXTURE);gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_COMPARE_FUNC,gl.LEQUAL);
const fb=gl.createFramebuffer();gl.bindFramebuffer(gl.FRAMEBUFFER,fb);gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.DEPTH_ATTACHMENT,gl.TEXTURE_2D,d,0);
gl.viewport(0,0,4,4);gl.clearDepth(1);gl.clear(gl.DEPTH_BUFFER_BIT);gl.enable(gl.DEPTH_TEST);
const p2=prog('#version 300 es\nin vec2 p; void main(){gl_Position=vec4(p.x*0.5-0.5,p.y,0.0,1.0);}','#version 300 es\nprecision highp float; out vec4 o; void main(){o=vec4(1.0);}');
gl.useProgram(p2);gl.drawArrays(gl.TRIANGLES,0,6);gl.disable(gl.DEPTH_TEST);
gl.bindFramebuffer(gl.FRAMEBUFFER,null);gl.viewport(0,0,8,8);
const p3=prog('#version 300 es\nin vec2 p; void main(){gl_Position=vec4(p,0.0,1.0);}','#version 300 es\nprecision highp float; precision highp sampler2DShadow; uniform sampler2DShadow s; uniform vec3 q; out vec4 o; void main(){o=vec4(vec3(texture(s,q)),1.0);}');
gl.useProgram(p3);gl.activeTexture(gl.TEXTURE1);gl.bindTexture(gl.TEXTURE_2D,d);gl.uniform1i(gl.getUniformLocation(p3,'s'),1);
for(const q of [[0.25,0.5,0.6],[0.25,0.5,0.4],[0.75,0.5,0.9]]){gl.uniform3f(gl.getUniformLocation(p3,'q'),...q);gl.drawArrays(gl.TRIANGLES,0,6);gl.readPixels(4,4,1,1,gl.RGBA,gl.UNSIGNED_BYTE,px);out.push('cmp'+q.join(',')+':'+px[0]);}
// 3. instancing: 2 instances offset by a per-instance attribute
gl.activeTexture(gl.TEXTURE0);
const p4=prog('#version 300 es\nin vec2 p; in float off; void main(){gl_Position=vec4(p*0.5*0.5+vec2(off,0.0),0.0,1.0);}','#version 300 es\nprecision highp float; out vec4 o; void main(){o=vec4(0.0,1.0,0.0,1.0);}');
gl.useProgram(p4);gl.clearColor(0,0,0,1);gl.clear(gl.COLOR_BUFFER_BIT);
const ob=gl.createBuffer();gl.bindBuffer(gl.ARRAY_BUFFER,ob);gl.bufferData(gl.ARRAY_BUFFER,new Float32Array([-0.5,0.5]),gl.STATIC_DRAW);
const ol=gl.getAttribLocation(p4,'off');gl.enableVertexAttribArray(ol);gl.vertexAttribPointer(ol,1,gl.FLOAT,false,0,0);gl.vertexAttribDivisor(ol,1);
gl.bindBuffer(gl.ARRAY_BUFFER,b);const pl=gl.getAttribLocation(p4,'p');gl.enableVertexAttribArray(pl);gl.vertexAttribPointer(pl,2,gl.FLOAT,false,0,0);
gl.drawArraysInstanced(gl.TRIANGLES,0,6,2);
for(const x of [1,4,6]){gl.readPixels(x,4,1,1,gl.RGBA,gl.UNSIGNED_BYTE,px);out.push('inst'+x+':'+px[1]);}
out.push('err:'+gl.getError());
return out.join(' ');})();"#);
    if out.trim().trim_matches('"') == "no-gpu" { return; }
    // Recorded from Chromium: RG16F texStorage2D + HALF_FLOAT upload, a
    // depth-only framebuffer read through sampler2DShadow (LEQUAL), and two
    // instances placed by a divisor-1 attribute.
    assert_eq!(
        out,
        "WebGL 2.0 half:128/128/64/255 cmp0.25,0.5,0.6:0 cmp0.25,0.5,0.4:255 cmp0.75,0.5,0.9:255 inst1:255 inst4:0 inst6:255 err:0"
    );
}

#[test]
fn webgl2_unsupported_features_raise_errors() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"(function(){
var c=document.createElement('canvas');c.width=8;c.height=8;const gl=c.getContext('webgl2');if(!gl)return 'no-gpu';
const out=[];function err(){return gl.getError();}
const t=gl.createTexture();gl.bindTexture(gl.TEXTURE_2D,t);
gl.texStorage3D(gl.TEXTURE_3D,1,gl.RGBA8,2,2,2);out.push('storage3d:'+err());
gl.texImage3D(gl.TEXTURE_3D,0,gl.RGBA8,2,2,2,0,gl.RGBA,gl.UNSIGNED_BYTE,null);out.push('image3d:'+err());
gl.bindTexture(gl.TEXTURE_3D,t);out.push('bind3d:'+err());
gl.texSubImage3D(gl.TEXTURE_3D,0,0,0,0,1,1,1,gl.RGBA,gl.UNSIGNED_BYTE,new Uint8Array(4));out.push('sub3d:'+err());
gl.compressedTexImage2D(gl.TEXTURE_2D,0,gl.COMPRESSED_RGBA_S3TC_DXT5_EXT,2,2,0,new Uint8Array(16));out.push('compressed:'+err());
gl.bindTexture(gl.TEXTURE_2D,t);
const q=gl.createQuery();gl.beginQuery(gl.ANY_SAMPLES_PASSED,q);out.push('beginquery:'+err());
gl.getQueryParameter(q,gl.ANY_SAMPLES_PASSED);out.push('queryparam:'+err());
const tf=gl.createTransformFeedback();gl.bindTransformFeedback(gl.TRANSFORM_FEEDBACK,tf);out.push('bindtf:'+err());
gl.beginTransformFeedback(gl.POINTS);out.push('begintf:'+err());
const b=gl.createBuffer();gl.bindBuffer(gl.ARRAY_BUFFER,b);gl.bufferData(gl.ARRAY_BUFFER,new Uint8Array(8),gl.STATIC_DRAW);
gl.bindBufferBase(gl.UNIFORM_BUFFER,0,b);out.push('ubo:'+err());
const rb=gl.createRenderbuffer();gl.bindRenderbuffer(gl.RENDERBUFFER,rb);gl.renderbufferStorageMultisample(gl.RENDERBUFFER,4,gl.RGBA8,8,8);out.push('msaa:'+err());
const fb=gl.createFramebuffer();gl.bindFramebuffer(gl.FRAMEBUFFER,fb);
gl.drawBuffers([gl.COLOR_ATTACHMENT0,gl.COLOR_ATTACHMENT1]);out.push('drawbuffers:'+err());
gl.bindFramebuffer(gl.FRAMEBUFFER,null);gl.drawBuffers([gl.BACK]);out.push('backbuffer:'+err());
gl.framebufferTextureLayer(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,t,0,0);out.push('texlayer:'+err());
gl.blitFramebuffer(0,0,8,8,0,0,8,8,gl.COLOR_BUFFER_BIT,gl.NEAREST);out.push('blit:'+err());
const ft=gl.createTexture();gl.bindTexture(gl.TEXTURE_2D,ft);gl.texStorage2D(gl.TEXTURE_2D,1,gl.RGBA16F,4,4);out.push('floatstorage:'+err());
const ffb=gl.createFramebuffer();gl.bindFramebuffer(gl.FRAMEBUFFER,ffb);gl.framebufferTexture2D(gl.FRAMEBUFFER,gl.COLOR_ATTACHMENT0,gl.TEXTURE_2D,ft,0);out.push('floatrt:'+err());
return JSON.stringify(out);})();"#);
    if no_gpu(&out) { return; }
    // 3D storage is real; the sampling/update paths and the other refused
    // capabilities raise INVALID_OPERATION (0x502).
    assert_eq!(out, "[\"storage3d:0\",\"image3d:0\",\"bind3d:0\",\"sub3d:1282\",\"compressed:1282\",\"beginquery:1282\",\"queryparam:1282\",\"bindtf:1282\",\"begintf:1282\",\"ubo:1282\",\"msaa:1282\",\"drawbuffers:1282\",\"backbuffer:0\",\"texlayer:1282\",\"blit:1282\",\"floatstorage:0\",\"floatrt:1282\"]");
}

#[test]
fn webgl2_sampler_objects_override_texture_sampling() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"(function(){
var c=document.createElement('canvas');c.width=8;c.height=8;const gl=c.getContext('webgl2');if(!gl)return 'no-gpu';
function sh(t,s){const x=gl.createShader(t);gl.shaderSource(x,s);gl.compileShader(x);if(!gl.getShaderParameter(x,gl.COMPILE_STATUS))throw gl.getShaderInfoLog(x);return x}
const p=gl.createProgram();gl.attachShader(p,sh(gl.VERTEX_SHADER,'#version 300 es\nin vec2 p; out vec2 v; void main(){v=p*0.5+0.5;gl_Position=vec4(p,0.0,1.0);}'));gl.attachShader(p,sh(gl.FRAGMENT_SHADER,'#version 300 es\nprecision highp float;in vec2 v;uniform sampler2D t;out vec4 o;void main(){o=texture(t,vec2(v.x*2.0,v.y*0.5));}'));gl.linkProgram(p);
const t=gl.createTexture();gl.bindTexture(gl.TEXTURE_2D,t);gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MIN_FILTER,gl.NEAREST);gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_MAG_FILTER,gl.NEAREST);gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_WRAP_S,gl.REPEAT);gl.texParameteri(gl.TEXTURE_2D,gl.TEXTURE_WRAP_T,gl.CLAMP_TO_EDGE);
gl.texImage2D(gl.TEXTURE_2D,0,gl.RGBA,2,2,0,gl.RGBA,gl.UNSIGNED_BYTE,new Uint8Array([255,0,0,255,0,255,0,255,0,0,255,255,255,255,255,255]));
const b=gl.createBuffer();gl.bindBuffer(gl.ARRAY_BUFFER,b);gl.bufferData(gl.ARRAY_BUFFER,new Float32Array([-1,-1,1,-1,-1,1,1,1]),gl.STATIC_DRAW);
gl.useProgram(p);const loc=gl.getAttribLocation(p,'p');gl.enableVertexAttribArray(loc);gl.vertexAttribPointer(loc,2,gl.FLOAT,false,0,0);gl.uniform1i(gl.getUniformLocation(p,'t'),0);
const s=gl.createSampler();const isBefore=gl.isSampler(s);gl.samplerParameteri(s,gl.TEXTURE_MIN_FILTER,gl.NEAREST);gl.samplerParameteri(s,gl.TEXTURE_MAG_FILTER,gl.NEAREST);gl.samplerParameteri(s,gl.TEXTURE_WRAP_S,gl.CLAMP_TO_EDGE);gl.samplerParameteri(s,gl.TEXTURE_WRAP_T,gl.CLAMP_TO_EDGE);
function draw(){gl.clearColor(0,0,0,1);gl.clear(gl.COLOR_BUFFER_BIT);gl.drawArrays(gl.TRIANGLE_STRIP,0,4);const px=new Uint8Array(4);gl.readPixels(4,4,1,1,gl.RGBA,gl.UNSIGNED_BYTE,px);return Array.from(px).join('/');}
const repeat=draw();gl.bindSampler(0,s);const clamp=draw();gl.samplerParameteri(s,gl.TEXTURE_WRAP_S,gl.REPEAT);const repeatAgain=draw();gl.bindSampler(0,null);const deleted=[isBefore,gl.isSampler(s)];gl.deleteSampler(s);deleted.push(gl.isSampler(s));
return JSON.stringify([repeat,clamp,repeatAgain,deleted,gl.getError()]);})();"#);
    if no_gpu(&out) { return; }
    assert_eq!(out, "[\"255/0/0/255\",\"0/255/0/255\",\"255/0/0/255\",[true,true,false],0]", "sampler object wrap override");
}

#[test]
fn webgl2_buffer_read_and_copy_are_real() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(&mut page, r#"(function(){
var c=document.createElement('canvas');c.width=8;c.height=8;const gl=c.getContext('webgl2');if(!gl)return 'no-gpu';
const a=gl.createBuffer();gl.bindBuffer(gl.ARRAY_BUFFER,a);gl.bufferData(gl.ARRAY_BUFFER,new Uint8Array([1,2,3,4,5,6,7,8]),gl.STATIC_DRAW);
const b=gl.createBuffer();gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER,b);gl.bufferData(gl.ELEMENT_ARRAY_BUFFER,new Uint8Array(8),gl.STATIC_DRAW);
// WebGL 2.0 section 6.2: element-array and other-data buffers cannot be copied across.
gl.copyBufferSubData(gl.ARRAY_BUFFER,gl.ELEMENT_ARRAY_BUFFER,1,2,4);
const crossType=gl.getError();
const dst=new Uint8Array(6);gl.getBufferSubData(gl.ARRAY_BUFFER,0,dst,1,5);
// A same-buffer non-overlapping copy is legal and must move the bytes.
gl.copyBufferSubData(gl.ARRAY_BUFFER,gl.ARRAY_BUFFER,0,4,4);
const nonOverlap=gl.getError();
const dst2=new Uint8Array(10);gl.getBufferSubData(gl.ARRAY_BUFFER,0,dst2,1,8);
const overlapBefore=gl.getError();gl.copyBufferSubData(gl.ARRAY_BUFFER,gl.ARRAY_BUFFER,1,2,4);const overlap=gl.getError();
return JSON.stringify([Array.from(dst),crossType,Array.from(dst2),nonOverlap,overlapBefore,overlap]);})();"#);
    if no_gpu(&out) { return; }
    assert_eq!(out, "[[0,1,2,3,4,5],1282,[0,1,2,3,4,1,2,3,4,0],0,0,1281]", "buffer copy/read, cross-type refusal and overlap refusal");
}
