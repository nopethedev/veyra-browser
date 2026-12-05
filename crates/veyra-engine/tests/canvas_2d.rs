//! Page-level Canvas 2D checks: the operations must write real backing-store
//! pixels, not just accept calls.

use veyra_engine::{LoadOptions, Page};

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("string result")
}

fn page() -> Page {
    Page::load("veyra://newtab", LoadOptions::default())
}

fn pixels(page: &mut Page, script: &str) -> String {
    let script = script.trim().trim_end_matches(';');
    eval(page, &format!("JSON.stringify({script})"))
}

#[test]
fn rect_fill_clear_stroke_and_backing_pixels() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var c = document.createElement('canvas');
            c.width = 100; c.height = 60;
            var x = c.getContext('2d');
            x.fillStyle = 'rgb(255, 0, 0)';
            x.fillRect(0, 0, 20, 20);
            var filled = x.getImageData(5, 5, 1, 1).data;
            x.clearRect(0, 0, 10, 10);
            var cleared = x.getImageData(5, 5, 1, 1).data;
            x.strokeStyle = 'rgb(0, 0, 255)';
            x.lineWidth = 4;
            x.strokeRect(30, 10, 30, 20);
            var edge = x.getImageData(30, 10, 1, 1).data;
            var inside = x.getImageData(45, 20, 1, 1).data;
            return [filled[0], filled[1], cleared[3], edge[2], inside[3]];
        })();
        "#,
    );
    assert_eq!(out, "[255,0,0,255,0]", "fillRect, clearRect and strokeRect pixels");
}

#[test]
fn path_fill_stroke_and_evenodd_holes() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var c = document.createElement('canvas');
            c.width = 100; c.height = 80;
            var x = c.getContext('2d');
            x.fillStyle = 'rgb(0, 200, 0)';
            x.beginPath();
            x.moveTo(10, 10); x.lineTo(50, 10); x.lineTo(30, 50); x.closePath();
            x.fill();
            var tri = x.getImageData(30, 20, 1, 1).data;
            x.beginPath();
            x.rect(60, 10, 30, 30);
            x.rect(68, 18, 14, 14);
            x.fill('evenodd');
            var ring = x.getImageData(62, 12, 1, 1).data;
            var hole = x.getImageData(75, 25, 1, 1).data;
            x.strokeStyle = 'rgb(255, 0, 0)';
            x.lineWidth = 2;
            x.beginPath(); x.moveTo(10, 65); x.lineTo(80, 65); x.stroke();
            var line = x.getImageData(40, 65, 1, 1).data;
            return [tri[1], ring[1], hole[3], line[0]];
        })();
        "#,
    );
    assert_eq!(out, "[200,200,0,255]", "path fill, evenodd hole and stroke");
}

#[test]
fn transforms_and_the_save_restore_stack() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var c = document.createElement('canvas');
            c.width = 100; c.height = 100;
            var x = c.getContext('2d');
            x.fillStyle = 'red';
            x.translate(20, 30);
            x.fillRect(0, 0, 10, 10);
            var moved = x.getImageData(22, 32, 1, 1).data;
            x.save();
            x.scale(2, 2);
            x.fillStyle = 'blue';
            x.fillRect(10, 10, 5, 5);
            var scaled = x.getImageData(42, 52, 1, 1).data;
            x.restore();
            x.fillStyle = 'green';
            x.fillRect(0, 0, 5, 5);
            var restored = x.getImageData(22, 32, 1, 1).data;
            x.setTransform(1, 0, 0, 1, 0, 0);
            x.fillRect(0, 0, 1, 1);
            var reset = x.getImageData(0, 0, 1, 1).data;
            return [moved[0], scaled[2], restored[1], reset[0]];
        })();
        "#,
    );
    assert_eq!(out, "[255,255,128,0]", "translate/scale/save/restore pixels");
}

#[test]
fn alpha_and_linear_gradient_composite_into_the_backing_store() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var c = document.createElement('canvas');
            c.width = 100; c.height = 40;
            var x = c.getContext('2d');
            x.fillStyle = 'rgb(255, 0, 0)';
            x.fillRect(0, 0, 20, 20);
            x.globalAlpha = 0.5;
            x.fillStyle = 'rgb(0, 0, 255)';
            x.fillRect(0, 0, 20, 20);
            var blended = x.getImageData(5, 5, 1, 1).data;
            var g = x.createLinearGradient(0, 0, 100, 0);
            g.addColorStop(0, 'red');
            g.addColorStop(1, 'blue');
            x.globalAlpha = 1;
            x.fillStyle = g;
            x.fillRect(0, 20, 100, 20);
            var left = x.getImageData(2, 25, 1, 1).data;
            var right = x.getImageData(97, 25, 1, 1).data;
            return [blended[0], blended[2], left[0], left[2], right[0], right[2]];
        })();
        "#,
    );
    let values: Vec<i64> = out
        .trim_matches(|c| c == '[' || c == ']')
        .split(',')
        .map(|v| v.parse().unwrap())
        .collect();
    assert!(values[0] > 100 && values[1] > 100, "alpha blend: {out}");
    assert!(values[2] > 200 && values[3] < 40, "gradient left: {out}");
    assert!(values[4] < 40 && values[5] > 200, "gradient right: {out}");
}

#[test]
fn text_measurement_matches_the_drawn_width() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var c = document.createElement('canvas');
            c.width = 160; c.height = 60;
            var x = c.getContext('2d');
            x.font = '16px sans-serif';
            var measured = x.measureText('Hello').width;
            x.fillStyle = 'black';
            x.fillText('Hello', 20, 40);
            var data = x.getImageData(0, 0, 160, 60).data;
            var min = 160, max = 0;
            for (var py = 0; py < 60; py++) {
                for (var px = 0; px < 160; px++) {
                    if (data[(py * 160 + px) * 4 + 3] > 0) {
                        if (px < min) min = px;
                        if (px > max) max = px;
                    }
                }
            }
            return [measured, min, max];
        })();
        "#,
    );
    let values: Vec<f64> = out
        .trim_matches(|c| c == '[' || c == ']')
        .split(',')
        .map(|v| v.parse().unwrap())
        .collect();
    assert!(values[0] > 10.0, "measureText returned a real width: {out}");
    assert!(values[1] >= 20.0 && values[2] >= 20.0, "text drew at the requested origin: {out}");
    assert!((values[2] as f32 - 20.0 - values[0] as f32).abs() <= 3.0, "drawn extent matches measurement: {out}");
}

#[test]
fn draw_image_scales_a_canvas_source() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var src = document.createElement('canvas');
            src.width = 2; src.height = 2;
            var sx = src.getContext('2d');
            sx.fillStyle = 'rgb(255, 128, 0)';
            sx.fillRect(0, 0, 2, 2);
            var dst = document.createElement('canvas');
            dst.width = 60; dst.height = 60;
            var dx = dst.getContext('2d');
            dx.drawImage(src, 0, 0, 2, 2, 10, 10, 40, 40);
            var center = dx.getImageData(30, 30, 1, 1).data;
            var outside = dx.getImageData(5, 5, 1, 1).data;
            return [center[0], center[1], outside[3]];
        })();
        "#,
    );
    assert_eq!(out, "[255,128,0]", "drawImage scaled a canvas source");
}

#[test]
fn canvas_composites_at_its_layout_position_after_scrolling() {
    let mut page = page();
    eval(
        &mut page,
        r#"
        document.body.innerHTML = '';
        document.body.style.margin = '0';
        var spacer = document.createElement('div');
        spacer.style.height = '1200px';
        document.body.append(spacer);
        var c = document.createElement('canvas');
        c.width = 80; c.height = 40;
        c.style.display = 'block';
        document.body.append(c);
        var x = c.getContext('2d');
        x.fillStyle = 'rgb(0, 128, 255)';
        x.fillRect(0, 0, 80, 40);
        "#,
    );
    // Paint the page after the canvas is below the viewport, then scroll it in.
    page.invalidate_paint();
    page.paint();
    page.scroll_by(0.0, 10000.0);
    let top = eval(&mut page, "document.querySelector('canvas').offsetTop");
    let top: f32 = top.trim().parse().unwrap();
    let scroll = page.scroll().y;
    let screen_y = top - scroll;
    page.invalidate_paint();
    let canvas = page.paint();
    let px = canvas.get(10, (screen_y + 10.0).max(0.0) as usize);
    assert!(
        px.b > 200 && px.g > 80 && px.r < 40,
        "canvas should be composited after scrolling: {px:?}"
    );
}

#[test]
fn default_size_and_image_data_round_trip() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var c = document.createElement('canvas');
            var x = c.getContext('2d');
            x.fillStyle = 'rgb(255, 0, 255)';
            x.fillRect(299, 149, 1, 1);
            var edge = x.getImageData(299, 149, 1, 1).data;
            var image = x.createImageData(2, 2);
            image.data[0] = 1; image.data[1] = 2; image.data[2] = 3; image.data[3] = 255;
            image.data[4] = 4; image.data[5] = 5; image.data[6] = 6; image.data[7] = 255;
            image.data[8] = 7; image.data[9] = 8; image.data[10] = 9; image.data[11] = 255;
            image.data[12] = 10; image.data[13] = 11; image.data[14] = 12; image.data[15] = 255;
            x.putImageData(image, 10, 10);
            var put = x.getImageData(11, 11, 1, 1).data;
            return [c.width, c.height, edge[0], edge[1], edge[2], put[0], put[1], put[2]];
        })();
        "#,
    );
    assert_eq!(out, "[300,150,255,0,255,10,11,12]", "default size and image-data round trip");
}

#[test]
fn line_caps_and_joins_paint_beyond_the_segments() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var round = document.createElement('canvas');
            round.width = 100; round.height = 60;
            var r = round.getContext('2d');
            r.strokeStyle = 'black'; r.lineWidth = 10; r.lineCap = 'round';
            r.beginPath(); r.moveTo(30, 30); r.lineTo(70, 30); r.stroke();
            var round_cap = r.getImageData(26, 30, 1, 1).data[3];
            var square = document.createElement('canvas');
            square.width = 100; square.height = 60;
            var s = square.getContext('2d');
            s.strokeStyle = 'black'; s.lineWidth = 10; s.lineCap = 'square';
            s.beginPath(); s.moveTo(30, 30); s.lineTo(70, 30); s.stroke();
            var square_corner = s.getImageData(25, 25, 1, 1).data[3];
            s.lineJoin = 'round'; s.lineWidth = 10;
            s.beginPath(); s.moveTo(20, 40); s.lineTo(40, 20); s.lineTo(60, 40); s.stroke();
            var round_join = s.getImageData(40, 26, 1, 1).data[3];
            s.lineJoin = 'miter'; s.miterLimit = 10;
            s.beginPath(); s.moveTo(20, 40); s.lineTo(40, 20); s.lineTo(60, 40); s.stroke();
            var miter_join = s.getImageData(40, 15, 1, 1).data[3];
            return [round_cap, square_corner, round_join, miter_join, s.miterLimit];
        })();
        "#,
    );
    assert_eq!(out, "[255,255,255,255,10]", "line cap/join/miterLimit support");
}

#[test]
fn radial_gradients_and_stroke_text_paint() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var c = document.createElement('canvas');
            c.width = 120; c.height = 80;
            var x = c.getContext('2d');
            var g = x.createRadialGradient(60, 40, 2, 60, 40, 40);
            g.addColorStop(0, 'white');
            g.addColorStop(1, 'black');
            x.fillStyle = g; x.fillRect(20, 10, 80, 60);
            var center = x.getImageData(60, 40, 1, 1).data;
            var rim = x.getImageData(25, 40, 1, 1).data;
            x.font = '20px sans-serif';
            x.strokeStyle = 'red';
            x.lineWidth = 1;
            x.strokeText('Hi', 10, 70);
            var data = x.getImageData(0, 50, 120, 30).data;
            var inked = 0;
            for (var i = 3; i < data.length; i += 4) if (data[i] > 0) inked++;
            return [center[0], rim[0], inked];
        })();
        "#,
    );
    let values: Vec<i64> = out
        .trim_matches(|c| c == '[' || c == ']')
        .split(',')
        .map(|v| v.parse().unwrap())
        .collect();
    assert!(values[0] > 200 && values[1] < 40, "radial gradient: {out}");
    assert!(values[2] > 10, "strokeText leaves ink: {out}");
}

#[test]
fn draw_image_from_an_img_element() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var img = new Image();
            img.src = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAEUlEQVR4nGP4z8DwH4QZYAwAR8oH+WdZbrcAAAAASUVORK5CYII=';
            document.body.append(img);
            window.__canvas_img = img;
            return true;
        })();
        "#,
    );
    assert_eq!(out, "true");
    for _ in 0..200 {
        page.run_timers_once();
        let complete = eval(&mut page, "window.__canvas_img.complete && window.__canvas_img.naturalWidth");
        if complete.trim() == "2" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var img = window.__canvas_img;
            if (!img.complete || img.naturalWidth !== 2) return 'not loaded';
            var c = document.createElement('canvas');
            c.width = 40; c.height = 40;
            var x = c.getContext('2d');
            x.drawImage(img, 0, 0, 2, 2, 10, 10, 20, 20);
            var top = x.getImageData(12, 12, 1, 1).data;
            var bottom = x.getImageData(28, 28, 1, 1).data;
            return [top[0], top[1], bottom[0], bottom[1]];
        })();
        "#,
    );
    let values: Vec<i64> = out
        .trim_matches(|c| c == '[' || c == ']')
        .split(',')
        .map(|v| v.parse().unwrap())
        .collect();
    assert!(values[0] > 200 && values[1] < 40, "top-left image pixel: {out}");
    assert!(values[2] > 200 && values[3] < 40, "bottom-right image pixel: {out}");
}
