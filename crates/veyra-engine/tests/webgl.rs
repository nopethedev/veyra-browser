//! Page-level WebGL checks.  With no GPU adapter the context is null and the
//! test reports a skip; with lavapipe/llvmpipe it exercises a real draw.
use serde_json::Value;
use veyra_engine::{LoadOptions, Page};

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("string result")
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
    if out.trim().trim_matches('"') == "no-gpu" {
        eprintln!("skipped: no usable GPU adapter");
        return;
    }
    // [red, green, blue, alpha, cleared corner alpha, error, data URL exists]
    assert_eq!(out, "[0,255,0,255,0,0,true]", "WebGL draw/readback");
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
    if out.trim().trim_matches('"') == "no-gpu" { eprintln!("skipped: no usable GPU adapter"); return; }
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
    if out.trim().trim_matches('"') == "no-gpu" { eprintln!("skipped: no usable GPU adapter"); return; }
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
    if ready.trim().trim_matches('"') == "no-gpu" { eprintln!("skipped: no usable GPU adapter"); return; }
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
    if out.trim().trim_matches('"') == "no-gpu" { eprintln!("skipped: no usable GPU adapter"); return; }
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
    if out.trim().trim_matches('"') == "no-gpu" { eprintln!("skipped: no usable GPU adapter"); return; }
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
    if out.trim().trim_matches('"') == "no-gpu" { eprintln!("skipped: no usable GPU adapter"); return; }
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
    if out.trim().trim_matches('"') == "no-gpu" { eprintln!("skipped: no usable GPU adapter"); return; }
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
    if out.trim().trim_matches('"') == "no-gpu" { eprintln!("skipped: no usable GPU adapter"); return; }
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
    if out.trim().trim_matches('"') == "no-gpu" { eprintln!("skipped: no usable GPU adapter"); return; }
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
    if out.trim().trim_matches('"') == "no-gpu" { eprintln!("skipped: no usable GPU adapter"); return; }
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
    if out.trim().trim_matches('"') == "no-gpu" { eprintln!("skipped: no usable GPU adapter"); return; }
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
    if out.trim().trim_matches('"') == "no-gpu" { eprintln!("skipped: no usable GPU adapter"); return; }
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
    if out.trim().trim_matches('"') == "no-gpu" { eprintln!("skipped: no usable GPU adapter"); return; }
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
    if out.trim().trim_matches('"') == "no-gpu" { eprintln!("skipped: no usable GPU adapter"); return; }
    let v: Value = serde_json::from_str(&out).expect("json");
    let low = v[0].as_u64().unwrap();
    let high = v[1].as_u64().unwrap();
    assert!(low < 50, "bottom fragment has GL y near 8: {out}");
    assert!(high > 200, "top fragment has GL y near 56: {out}");
    assert_eq!(v[2].as_u64().unwrap(), 0, "GL error: {out}");
}
