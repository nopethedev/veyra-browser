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

#[test]
fn clip_restricts_fill_and_restores_with_the_state_stack() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var c = document.createElement('canvas');
            c.width = 60; c.height = 60;
            var x = c.getContext('2d');
            x.fillStyle = 'rgb(0, 0, 255)';
            x.fillRect(0, 0, 60, 60);
            x.save();
            x.beginPath();
            x.rect(20, 20, 20, 20);
            x.clip();
            x.fillStyle = 'rgb(255, 0, 0)';
            x.fillRect(0, 0, 60, 60);
            var inside = x.getImageData(25, 25, 1, 1).data;
            var outside = x.getImageData(5, 5, 1, 1).data;
            var corner = x.getImageData(45, 45, 1, 1).data;
            x.restore();
            x.fillStyle = 'rgb(0, 255, 0)';
            x.fillRect(0, 0, 6, 6);
            var restored = x.getImageData(2, 2, 1, 1).data;
            return [inside[0], inside[2], outside[2], corner[2], restored[1]];
        })();
        "#,
    );
    assert_eq!(out, "[255,0,255,255,255]", "clip fill and save/restore");
}

#[test]
fn line_dash_leaves_gaps_at_the_pattern_positions() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var c = document.createElement('canvas');
            c.width = 80; c.height = 20;
            var x = c.getContext('2d');
            x.strokeStyle = 'black';
            x.lineWidth = 2;
            x.setLineDash([10, 10]);
            x.beginPath();
            x.moveTo(0, 10);
            x.lineTo(80, 10);
            x.stroke();
            var dash = x.getImageData(5, 10, 1, 1).data;
            var gap = x.getImageData(15, 10, 1, 1).data;
            var next = x.getImageData(25, 10, 1, 1).data;
            var pattern = x.getLineDash();
            return [dash[3], gap[3], next[3], pattern.length, pattern[0], pattern[1]];
        })();
        "#,
    );
    assert_eq!(out, "[255,0,255,2,10,10]", "lineDash pixel gaps and getLineDash");
}

#[test]
fn arc_to_and_ellipse_add_curves_to_the_current_path() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var c = document.createElement('canvas');
            c.width = 100; c.height = 80;
            var x = c.getContext('2d');
            x.fillStyle = 'rgb(0, 128, 0)';
            x.beginPath();
            x.moveTo(10, 10);
            x.arcTo(50, 10, 50, 50, 20);
            x.lineTo(10, 50);
            x.closePath();
            x.fill();
            // The 20px corner radius cuts this square corner; a no-op arcTo
            // would leave the whole triangle filled here.
            var arc = x.getImageData(48, 12, 1, 1).data;
            var body = x.getImageData(35, 12, 1, 1).data;

            var e = document.createElement('canvas');
            e.width = 100; e.height = 80;
            var y = e.getContext('2d');
            y.fillStyle = 'rgb(200, 0, 0)';
            y.beginPath();
            y.ellipse(50, 40, 30, 15, 0, 0, Math.PI * 2);
            y.fill();
            var center = y.getImageData(50, 40, 1, 1).data;
            var outside = y.getImageData(5, 5, 1, 1).data;
            return [arc[3], body[1], center[0], outside[3]];
        })();
        "#,
    );
    assert_eq!(out, "[0,128,200,0]", "arcTo cuts the corner and ellipse paints real pixels");
}

#[test]
fn canvas_patterns_repeat_in_x_y_and_not_at_all() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            function make() {
                var s = document.createElement('canvas');
                s.width = 4; s.height = 2;
                var sx = s.getContext('2d');
                sx.fillStyle = 'green'; sx.fillRect(0, 0, 4, 2);
                return s;
            }
            function sample(repeat) {
                var src = make();
                var c = document.createElement('canvas');
                c.width = 20; c.height = 20;
                var x = c.getContext('2d');
                var p = x.createPattern(src, repeat);
                x.fillStyle = p;
                x.fillRect(0, 0, 20, 20);
                var inside = x.getImageData(1, 1, 1, 1).data;
                var across = x.getImageData(12, 1, 1, 1).data;
                var down = x.getImageData(1, 12, 1, 1).data;
                var far = x.getImageData(12, 12, 1, 1).data;
                return [inside[3], across[3], down[3], far[3]];
            }
            var rx = sample('repeat-x');
            var ry = sample('repeat-y');
            var none = sample('no-repeat');
            return [rx[0], rx[1], rx[2], rx[3], ry[0], ry[1], ry[2], none[0], none[1], none[2]];
        })();
        "#,
    );
    assert_eq!(
        out, "[255,255,0,0,255,0,255,255,0,0]",
        "repeat-x tiles horizontally only, repeat-y vertically only, no-repeat once"
    );
}

#[test]
fn pattern_from_an_image_element_tiles() {
    let mut page = page();
    eval(
        &mut page,
        r#"
        var img = new Image();
        img.src = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAEUlEQVR4nGP4z8DwH4QZYAwAR8oH+WdZbrcAAAAASUVORK5CYII=';
        document.body.append(img);
        window.__pattern_img = img;
        "#,
    );
    for _ in 0..200 {
        page.run_timers_once();
        let complete = eval(&mut page, "window.__pattern_img.complete && window.__pattern_img.naturalWidth");
        if complete.trim() == "2" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var img = window.__pattern_img;
            if (!img.complete || img.naturalWidth !== 2) return 'not loaded';
            var c = document.createElement('canvas');
            c.width = 12; c.height = 12;
            var x = c.getContext('2d');
            var p = x.createPattern(img, 'repeat');
            if (!p) return 'no pattern';
            x.fillStyle = p;
            x.fillRect(0, 0, 12, 12);
            var a = x.getImageData(1, 1, 1, 1).data;
            var b = x.getImageData(3, 1, 1, 1).data;
            return [a[3], b[3]];
        })();
        "#,
    );
    assert_eq!(out, "[255,255]", "image pattern tiles into the backing store: {out}");
}

#[test]
fn composite_modes_change_destination_out_multiply_and_lighter() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            function base() {
                var c = document.createElement('canvas');
                c.width = 30; c.height = 30;
                var x = c.getContext('2d');
                x.fillStyle = 'rgb(255, 0, 0)';
                x.fillRect(0, 0, 20, 20);
                return { c: c, x: x };
            }
            var a = base();
            a.x.globalCompositeOperation = 'destination-out';
            a.x.fillStyle = 'blue';
            a.x.fillRect(0, 0, 10, 10);
            var erased = a.x.getImageData(5, 5, 1, 1).data;
            var kept = a.x.getImageData(15, 15, 1, 1).data;

            var b = base();
            b.x.globalCompositeOperation = 'multiply';
            b.x.fillStyle = 'rgb(0, 0, 255)';
            b.x.fillRect(0, 0, 10, 10);
            var multiplied = b.x.getImageData(5, 5, 1, 1).data;

            var d = base();
            d.x.globalCompositeOperation = 'lighter';
            d.x.fillStyle = 'rgb(0, 255, 0)';
            d.x.fillRect(0, 0, 10, 10);
            var lightened = d.x.getImageData(5, 5, 1, 1).data;
            return [erased[3], kept[0], multiplied[0], multiplied[2], lightened[0], lightened[1]];
        })();
        "#,
    );
    assert_eq!(out, "[0,255,0,0,255,255]", "destination-out, multiply and lighter");
}

#[test]
fn shadows_paint_offset_and_blurred_color() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var c = document.createElement('canvas');
            c.width = 70; c.height = 70;
            var x = c.getContext('2d');
            x.shadowColor = 'red';
            x.shadowBlur = 4;
            x.shadowOffsetX = 10;
            x.shadowOffsetY = 10;
            x.fillStyle = 'blue';
            x.fillRect(20, 20, 20, 20);
            var body = x.getImageData(30, 30, 1, 1).data;
            var shadow = x.getImageData(48, 30, 1, 1).data;
            var far = x.getImageData(5, 5, 1, 1).data;
            return [body[2], body[0], shadow[0], shadow[2], far[3]];
        })();
        "#,
    );
    assert_eq!(out, "[255,0,255,0,0]", "shadow paints outside the shape");
}

#[test]
fn to_data_url_is_a_real_png_of_the_backing_store() {
    use veyra_common::util::base64_decode;
    use veyra_paint::images::Image;

    let mut page = page();
    let url = eval(
        &mut page,
        r#"
        (function () {
            var c = document.createElement('canvas');
            c.width = 4; c.height = 3;
            var x = c.getContext('2d');
            x.fillStyle = 'rgb(12, 34, 56)';
            x.fillRect(1, 1, 2, 1);
            window.__png_canvas = c;
            return c.toDataURL();
        })();
        "#,
    );
    let prefix = "data:image/png;base64,";
    assert!(url.starts_with(prefix), "PNG data URL prefix: {url}");
    let bytes = base64_decode(url.trim_start_matches(prefix)).expect("base64 payload");
    assert_eq!(&bytes[1..4], b"PNG", "real PNG signature");
    let image = Image::decode(&bytes).expect("data URL decodes as an image");
    assert_eq!((image.width, image.height), (4, 3));
    let expected = pixels(
        &mut page,
        "Array.from(window.__png_canvas.getContext('2d').getImageData(0, 0, 4, 3).data)",
    );
    let expected: Vec<u8> = expected
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|v| v.trim().parse().unwrap())
        .collect();
    assert_eq!(image.pixels, expected, "PNG bytes decode to the backing store");
}

#[test]
fn line_dash_offset_shifts_where_the_gaps_start() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var c = document.createElement('canvas');
            c.width = 50; c.height = 12;
            var x = c.getContext('2d');
            x.strokeStyle = 'black';
            x.lineWidth = 2;
            x.setLineDash([10, 10]);
            x.lineDashOffset = 10;
            x.beginPath();
            x.moveTo(0, 6);
            x.lineTo(50, 6);
            x.stroke();
            var first = x.getImageData(5, 6, 1, 1).data;
            var second = x.getImageData(15, 6, 1, 1).data;
            var third = x.getImageData(25, 6, 1, 1).data;
            return [first[3], second[3], third[3], x.lineDashOffset];
        })();
        "#,
    );
    assert_eq!(out, "[0,255,0,10]", "lineDashOffset shifts the dash pattern");
}

#[test]
fn drop_shadow_blur_matches_chromium_within_a_couple_of_levels() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var c = document.createElement('canvas');
            c.width = 80; c.height = 50;
            var x = c.getContext('2d');
            x.fillStyle = 'rgb(255, 0, 0)';
            x.filter = 'drop-shadow(0 0 4px black)';
            x.fillRect(20, 15, 10, 10);
            function a(px, py) { return Array.prototype.slice.call(x.getImageData(px, py, 1, 1).data); }
            return [a(25,20), a(18,20), a(12,20), a(30,30)];
        })();
        "#,
    );
    // Chromium samples the same canvas as [255,0,0,255], [0,0,0,70],
    // [0,0,0,7], [0,0,0,11]. The three-box blur has a slightly shorter tail.
    assert_eq!(
        out, "[[255,0,0,255],[0,0,0,69],[0,0,0,9],[0,0,0,13]]",
        "drop-shadow blur is within two 8-bit levels of Chromium except at the tail"
    );
}

#[test]
fn contrast_saturate_sepia_invert_and_hue_rotate_match_css_matrices() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            function sample(filter) {
                var c = document.createElement('canvas');
                c.width = 10; c.height = 10;
                var x = c.getContext('2d');
                x.fillStyle = 'rgb(255, 0, 0)';
                x.filter = filter;
                x.fillRect(0, 0, 10, 10);
                return Array.prototype.slice.call(x.getImageData(5, 5, 1, 1).data);
            }
            var contrast = sample('contrast(0)');
            var saturate = sample('saturate(0)');
            var sepia = sample('sepia(1)');
            var invert = sample('invert(1)');
            var hue = sample('hue-rotate(90deg)');
            return [contrast[0], contrast[1], contrast[2],
                    saturate[0], saturate[1], saturate[2],
                    sepia[0], sepia[1], sepia[2],
                    invert[0], invert[1], invert[2],
                    hue[0], hue[1], hue[2]];
        })();
        "#,
    );
    assert_eq!(
        out, "[127,127,127,54,54,54,100,89,69,0,255,255,0,91,0]",
        "contrast, saturate, sepia, invert and hue-rotate follow the CSS filter matrices"
    );
}

#[test]
fn drop_shadow_paints_outside_the_drawing_and_chains_with_colour_filters() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var c = document.createElement('canvas');
            c.width = 80; c.height = 50;
            var x = c.getContext('2d');
            x.fillStyle = 'rgb(255, 0, 0)';
            x.filter = 'grayscale(1) drop-shadow(4px 4px 0 rgb(0, 0, 255))';
            x.fillRect(10, 10, 10, 10);
            var source = x.getImageData(12, 12, 1, 1).data;
            var shadow = x.getImageData(22, 22, 1, 1).data;
            var outside = x.getImageData(30, 30, 1, 1).data;
            x.filter = 'none';
            x.filter = 'drop-shadow(2px 2px 0 rgba(0, 0, 255, 0.5))';
            x.fillStyle = 'rgb(255, 0, 0)';
            x.fillRect(50, 10, 10, 10);
            var translucent = x.getImageData(60, 21, 1, 1).data;
            x.filter = 'url(#not-a-canvas-filter)';
            x.fillStyle = 'rgb(255, 0, 0)';
            x.fillRect(40, 10, 10, 10);
            var refused = x.getImageData(42, 12, 1, 1).data;
            return [source[0], source[1], source[2], shadow[2], shadow[3], outside[3],
                    translucent[2], translucent[3], refused[0]];
        })();
        "#,
    );
    assert_eq!(
        out, "[54,54,54,255,255,0,255,128,255]",
        "drop-shadow paints behind the source, chains after grayscale, and url() is refused"
    );
}

#[test]
fn create_image_bitmap_decodes_blob_png_and_rejects_non_images() {
    let mut page = page();
    eval(
        &mut page,
        r#"
        window.__blob_bitmap = null;
        window.__blob_error = null;
        (function () {
            var binary = atob('iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAEUlEQVR4nGP4z8DwH4QZYAwAR8oH+WdZbrcAAAAASUVORK5CYII=');
            var bytes = new Uint8Array(binary.length);
            for (var i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
            var blob = new Blob([bytes], { type: 'image/png' });
            Promise.all([
                createImageBitmap(blob),
                createImageBitmap(blob, 0, 0, 1, 1)
            ]).then(function (bitmaps) {
                var full = bitmaps[0], cropped = bitmaps[1];
                var out = document.createElement('canvas');
                out.width = 2; out.height = 2;
                var o = out.getContext('2d');
                o.drawImage(full, 0, 0);
                var p = o.getImageData(0, 0, 1, 1).data;
                window.__blob_bitmap = [full.width, full.height, cropped.width, cropped.height, p[3]];
            }).catch(function (e) { window.__blob_error = String(e); });
            createImageBitmap(new Blob(['not an image'], { type: 'text/plain' }))
                .then(function () { window.__blob_error = 'decoded text'; })
                .catch(function (e) { window.__blob_error = e && e.name === 'InvalidStateError' ? 'InvalidStateError' : String(e); });
        })();
        "#,
    );
    page.pump_for(std::time::Duration::from_millis(100));
    let out = eval(
        &mut page,
        "JSON.stringify([window.__blob_bitmap, window.__blob_error])",
    );
    assert_eq!(
        out, "[[2,2,1,1,255],\"InvalidStateError\"]",
        "createImageBitmap decodes a Blob PNG, crops it, and rejects a non-image Blob"
    );
}

#[test]
fn filters_transform_only_the_source_of_each_drawing_call() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var c = document.createElement('canvas');
            c.width = 80; c.height = 30;
            var x = c.getContext('2d');
            x.fillStyle = 'rgb(255, 0, 0)';
            x.filter = 'grayscale(1)';
            x.fillRect(0, 0, 20, 20);
            var gray = x.getImageData(5, 5, 1, 1).data;
            x.filter = 'brightness(0.5)';
            x.fillRect(25, 0, 20, 20);
            var dim = x.getImageData(30, 5, 1, 1).data;
            x.filter = 'opacity(0.5)';
            x.fillRect(50, 0, 20, 20);
            var faded = x.getImageData(55, 5, 1, 1).data;
            return [gray[0], gray[1], gray[2], gray[3], dim[0], dim[1], faded[0], faded[3]];
        })();
        "#,
    );
    assert_eq!(
        out, "[54,54,54,255,127,0,255,128]",
        "grayscale, brightness and opacity apply to the new drawing only"
    );
}

#[test]
fn blur_spreads_the_drawing_into_transparent_pixels() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var c = document.createElement('canvas');
            c.width = 60; c.height = 60;
            var x = c.getContext('2d');
            x.filter = 'blur(5px)';
            x.fillStyle = 'rgb(0, 0, 255)';
            x.fillRect(20, 20, 20, 20);
            var center = x.getImageData(30, 30, 1, 1).data;
            var edge = x.getImageData(17, 30, 1, 1).data;
            var outside = x.getImageData(2, 2, 1, 1).data;
            return [center[2], center[3] > 200, edge[3] > 0 && edge[3] < 255, outside[3]];
        })();
        "#,
    );
    assert_eq!(
        out, "[255,true,true,0]",
        "blur keeps the centre nearly opaque, feathers the edge and leaves far pixels clear"
    );
}

#[test]
fn offscreen_canvas_and_image_bitmap_are_pixel_backed() {
    let mut page = page();
    let out = pixels(
        &mut page,
        r#"
        (function () {
            var off = new OffscreenCanvas(20, 20);
            var o = off.getContext('2d');
            o.fillStyle = 'rgb(0, 128, 0)';
            o.fillRect(0, 0, 20, 20);
            var bitmap = off.transferToImageBitmap();
            var c = document.createElement('canvas');
            c.width = 20; c.height = 20;
            var x = c.getContext('2d');
            x.drawImage(bitmap, 0, 0);
            var p = x.getImageData(5, 5, 1, 1).data;
            var cleared = o.getImageData(5, 5, 1, 1).data;
            return [off.width, bitmap.width, p[1], cleared[3]];
        })();
        "#,
    );
    assert_eq!(
        out, "[20,20,128,0]",
        "OffscreenCanvas draws and transferToImageBitmap copies then clears it"
    );
}

#[test]
fn create_image_bitmap_resolves_a_drawable_bitmap() {
    let mut page = page();
    eval(
        &mut page,
        r#"
        window.__bitmap = null;
        (function () {
            var c = document.createElement('canvas');
            c.width = 8; c.height = 8;
            var x = c.getContext('2d');
            x.fillStyle = 'rgb(10, 20, 30)';
            x.fillRect(0, 0, 8, 8);
            createImageBitmap(c).then(function (bitmap) {
                var out = document.createElement('canvas');
                out.width = 8; out.height = 8;
                var o = out.getContext('2d');
                o.drawImage(bitmap, 0, 0);
                var p = o.getImageData(2, 2, 1, 1).data;
                window.__bitmap = [bitmap.width, bitmap.height, p[0], p[1], p[2]];
            });
        })();
        "#,
    );
    page.pump_for(std::time::Duration::from_millis(50));
    let out = eval(&mut page, "JSON.stringify(window.__bitmap)");
    assert_eq!(out, "[8,8,10,20,30]", "createImageBitmap returns a copied, drawable bitmap");
}
