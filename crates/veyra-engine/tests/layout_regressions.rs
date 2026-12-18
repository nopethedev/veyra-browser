//! Regression fixtures for layout blockers found by the real-page sweep.
//!
//! Each fixture is a small page under `tests/fixtures` whose expected geometry
//! was read from Chromium at the same viewport.

use veyra_engine::{LoadOptions, Page};

fn fixture(name: &str) -> Page {
    let path = format!(
        "{}/../../tests/fixtures/{}",
        env!("CARGO_MANIFEST_DIR"),
        name
    );
    let mut page = Page::load(&format!("file://{path}"), LoadOptions::default());
    page.pump();
    page
}

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("script result is a string")
}

#[test]
fn flex_automatic_minimum_is_capped_by_max_width() {
    let mut page = fixture("flex-max-width.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const row = document.getElementById('row');
            const main = document.getElementById('main');
            const side = document.getElementById('side');
            const r = row.getBoundingClientRect();
            const m = main.getBoundingClientRect();
            const s = side.getBoundingClientRect();
            return JSON.stringify([r.width, m.width, s.x, s.width]);
        })();
        "#,
    );
    // Chromium: 960px row, 720px main, sidebar at 720px and 240px wide.
    assert_eq!(out, "[960,720,720,240]", "flex max-width floor");
}

#[test]
fn legacy_grid_gap_aliases_size_tracks_and_spacing() {
    let mut page = fixture("grid-legacy-gap.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const list = document.getElementById('list');
            const a = document.getElementById('a').getBoundingClientRect();
            const b = document.getElementById('b').getBoundingClientRect();
            const c = document.getElementById('c').getBoundingClientRect();
            const cs = getComputedStyle(list);
            return JSON.stringify([
                cs.rowGap, cs.columnGap,
                Math.round(a.width), Math.round(a.x),
                Math.round(b.x), Math.round(b.y),
                Math.round(c.x), Math.round(c.y),
            ]);
        })();
        "#,
    );
    // Two 434px tracks with a 32px column gap; the third item wraps below the
    // 20px row gap (Chromium's boxes for the same markup).
    assert_eq!(
        out,
        r#"["20px","32px",434,0,466,0,0,40]"#,
        "legacy grid-gap"
    );
}

#[test]
fn inline_anchor_holding_a_block_child_keeps_its_bottom_margin() {
    let mut page = fixture("inline-block-container.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const figure = document.getElementById('figure').getBoundingClientRect();
            const anchor = document.getElementById('anchor').getBoundingClientRect();
            const image = document.getElementById('image').getBoundingClientRect();
            return JSON.stringify([
                Math.round(figure.height),
                Math.round(anchor.height),
                Math.round(image.height),
            ]);
        })();
        "#,
    );
    // Chromium: figure 226 = 200px image + the anchor's 26px bottom margin;
    // the anchor and image boxes themselves are 200px tall.
    assert_eq!(out, "[226,200,200]", "inline block container margin");
}

#[test]
fn finite_animation_runs_on_the_clock_and_fills_forward() {
    let mut page = fixture("animation-final-state.html");
    let start = eval(
        &mut page,
        r#"
        (function () {
            return JSON.stringify([
                Math.round(parseFloat(getComputedStyle(document.getElementById('box')).opacity) * 100),
                Math.round(parseFloat(getComputedStyle(document.getElementById('spin')).opacity) * 100),
            ]);
        })();
        "#,
    );
    let nums: Vec<f64> = start
        .trim_matches(&['[', ']'][..])
        .split(',')
        .map(|s| s.trim().parse().unwrap_or(-1.0))
        .collect();
    assert!((0.0..=15.0).contains(&nums[0]), "finite fade starts at from: {start}");
    assert!((19.0..=35.0).contains(&nums[1]), "infinite spinner starts at from: {start}");
    page.run_event_loop_for(700);
    let end = eval(
        &mut page,
        r#"
        (function () {
            return JSON.stringify([
                Math.round(parseFloat(getComputedStyle(document.getElementById('box')).opacity) * 100),
                Math.round(parseFloat(getComputedStyle(document.getElementById('spin')).opacity) * 100),
            ]);
        })();
        "#,
    );
    let nums: Vec<f64> = end
        .trim_matches(&['[', ']'][..])
        .split(',')
        .map(|s| s.trim().parse().unwrap_or(-1.0))
        .collect();
    assert_eq!(nums[0], 100.0, "forwards fill holds final keyframe: {end}");
    assert!(nums[1] > 50.0, "infinite animation advanced with the clock: {end}");
}

#[test]
fn image_width_percentage_attribute_is_resolved_against_the_container() {
    let mut page = fixture("img-width-percent.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const r = document.getElementById('pic').getBoundingClientRect();
            return JSON.stringify([Math.round(r.width), Math.round(r.height)]);
        })();
        "#,
    );
    // 20% of the 400px containing block, and the square intrinsic ratio.
    assert_eq!(out, "[80,80]", "image width attribute percentage");
}

#[test]
fn normal_line_height_uses_integer_font_metrics() {
    let mut page = fixture("line-height-normal.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const h = (id) => Math.round(document.getElementById(id).getBoundingClientRect().height * 10) / 10;
            return JSON.stringify([h('normal'), h('explicit'), h('serif-normal')]);
        })();
        "#,
    );
    // DejaVu Sans 16px: ceil(14.85) + ceil(3.77) = 19; an explicit 1.2 is
    // computed as 19.2 (19.1875 after the 1/64px truncation, rounded to one
    // decimal here); DejaVu Serif 100px: 93 + 24 = 117.
    assert_eq!(out, "[19,19.2,117]", "normal line height");
}

#[test]
fn grid_leftovers_inline_grid_minmax_spans_and_resolved_tracks() {
    let mut page = fixture("grid-leftovers.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const r = {};
            for (const el of document.querySelectorAll('#ig1,#ig2,#after,#iga1,#after2,#fr1,#fr2,#pct1,#pct2,#sf1,#sf2,#sa1,#sa2,#sa3,#in1,#in2,#after3,#ra,#rb')) {
                const q = el.getBoundingClientRect();
                r[el.id] = [q.x, q.y, q.width, q.height].map(v => Math.round(v * 100) / 100);
            }
            for (const id of ['ig','igauto','fr','pct','spanf','spana','intrin','rows']) {
                r[id + 'C'] = getComputedStyle(document.getElementById(id)).gridTemplateColumns;
                r[id + 'R'] = getComputedStyle(document.getElementById(id)).gridTemplateRows;
            }
            return JSON.stringify(r);
        })();
        "#,
    );
    // Chromium boxes and resolved track lists for the same fixture: inline-grid
    // is an atomic shrink-to-fit grid, minmax() keeps its flex factor and
    // container-relative percentage bounds, spanning intrinsic items respect
    // fixed growth limits, and getComputedStyle returns pixel tracks.
    assert_eq!(
        out,
        r#"{"ig1":[0,0,100,20],"ig2":[110,0,100,20],"after":[210,0,9,19],"iga1":[224,0,100,20],"after2":[334,0,9,19],"fr1":[0,20,200,20],"fr2":[200,20,100,20],"pct1":[0,40,150,20],"pct2":[150,40,450,20],"sf1":[0,60,100,20],"sf2":[0,80,300,20],"sa1":[0,100,100,20],"sa2":[125,100,50,20],"sa3":[0,120,200,20],"in1":[0,140,100,20],"in2":[100,140,50,20],"after3":[200,140,8,19],"ra":[0,160,100,20],"rb":[100,160,200,20],"igC":"100px 100px","igR":"20px","igautoC":"100px 0px","igautoR":"20px","frC":"200px 100px","frR":"20px","pctC":"150px 450px","pctR":"20px","spanfC":"100px 200px","spanfR":"20px 20px","spanaC":"125px 75px","spanaR":"20px 20px","intrinC":"100px 100px","intrinR":"20px","rowsC":"100px 200px","rowsR":"30px 80px"}"#,
        "grid leftovers fixture"
    );
}

#[test]
fn grid_auto_repeat_collapses_fits_bounded_maxima_and_keeps_fr_minimums() {
    let mut page = fixture("grid-auto-repeat.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const r = {};
            for (const el of document.querySelectorAll('#cd1 > div, #cd3 > div, #cd4 > div, #cd5 > div, #cd6 > div')) {
                const b = el.getBoundingClientRect();
                r[el.id] = [b.x, b.y, b.width, b.height].map(v => Math.round(v * 10) / 10);
            }
            return JSON.stringify(r);
        })();
        "#,
    );
    // Chromium boxes for the same fixture: fixed auto-fill columns stay 100px,
    // auto-fit collapses the unused third track to 170px columns, bounded
    // minmax repeats count 200px tracks, an intrinsic grid sizes fr tracks by
    // their max-content contributions, and fr tracks keep the 200px automatic
    // minimum of their items.
    assert_eq!(
        out,
        r#"{"c1a":[0,0,100,20],"c1b":[110,0,100,20],"c1c":[220,0,100,20],"c3a":[0,30,170,20],"c3b":[180,30,170,20],"c4a":[0,60,200,20],"c4b":[200,60,200,20],"c4c":[400,60,200,20],"c4d":[0,80,200,20],"c5a":[0,110,100,20],"c5b":[110,110,50,20],"c6a":[0,140,200,20],"c6b":[210,140,200,20]}"#,
        "grid auto repeat fixture"
    );
}

#[test]
fn grid_limits_intrinsic_max_keywords_cyclic_rows_and_span_order() {
    let mut page = fixture("grid-limits.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const r = {};
            for (const id of ['a1','a2','b1','b2','d1','d2','e1','e2','f1','f2','f3','g1','g2','g3','g4','i1','j1','k1','l1']) {
                const q = document.getElementById(id).getBoundingClientRect();
                r[id] = [q.x, q.y, q.width, q.height].map(v => Math.round(v * 100) / 100);
            }
            for (let n = 1; n <= 12; n++) {
                const el = document.getElementById('cd' + n);
                r['t' + n] = getComputedStyle(el).gridTemplateColumns;
                if (n >= 9) r['rr' + n] = getComputedStyle(el).gridTemplateRows;
            }
            for (let n = 4; n <= 12; n++) {
                r['hh' + n] = Math.round(document.getElementById('cd' + n).getBoundingClientRect().height * 100) / 100;
            }
            return JSON.stringify(r);
        })();
        "#,
    );
    // Chromium boxes and resolved track lists for the same fixture: minmax()
    // keyword maximums size from intrinsic contributions in definite and
    // max-content grids, spanning items add to intrinsic-max keyword tracks
    // while bounded max tracks stop at their bound, positive column lines past
    // the template create implicit auto columns, and percentage rows in an
    // auto-height grid resolve against the content-derived final height.
    let actual: serde_json::Value = serde_json::from_str(&out).unwrap();
    let expected: serde_json::Value = serde_json::from_str(
        r#"{"a1":[0,0,150,20],"a2":[150,0,250,20],"b1":[0,20,150,20],"b2":[150,20,250,20],"d1":[0,60,150,20],"d2":[150,60,250,20],"e1":[0,80,150,20],"e2":[150,80,250,20],"f1":[0,100,100,20],"f2":[150,100,100,20],"f3":[0,120,400,20],"g1":[0,140,100,20],"g2":[100,140,50,20],"g3":[180,140,60,20],"g4":[0,160,350,20],"i1":[0,220,300,20],"j1":[0,240,300,20],"k1":[0,260,300,20],"l1":[0,280,300,20],"t1":"150px 250px","t2":"150px 250px","t3":"120px 280px","t4":"150px 250px","t5":"150px 250px","t6":"150px 150px","t7":"100px 80px 200px","t8":"145px 95px","t9":"200px 200px","t10":"200px 200px","t11":"200px 200px","t12":"200px 200px","rr9":"15px 5px","rr10":"10px 10px","rr11":"6px 14px","rr12":"150px 50px","hh4":20,"hh5":20,"hh6":40,"hh7":40,"hh8":40,"hh9":20,"hh10":20,"hh11":20,"hh12":200}"#,
    )
    .unwrap();
    assert_eq!(actual, expected, "grid limits fixture");
}


#[test]
fn inline_svg_without_viewbox_paints_percentage_shapes() {
    let mut page = fixture("svg-viewport-percent.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const r = {};
            for (const id of ['logo','bg-svg','bg','shapes','r','c']) {
                const q = document.getElementById(id).getBoundingClientRect();
                r[id] = [q.x, q.y, q.width, q.height].map(v => Math.round(v * 100) / 100);
            }
            return JSON.stringify(r);
        })();
        "#,
    );
    // Chromium: an inline SVG with CSS width/height and no viewBox uses that
    // box as its viewport; the 100% rect fills 18x18 and percentage shape
    // geometry resolves against the 100x50 SVG box.
    let actual: serde_json::Value = serde_json::from_str(&out).unwrap();
    let expected: serde_json::Value = serde_json::from_str(
        r#"{"logo":[0,0,18,18],"bg-svg":[0,0,18,18],"bg":[0,0,18,18],"shapes":[0,28,100,50],"r":[50,38,50,30],"c":[9.19,37.19,31.62,31.62]}"#,
    )
    .unwrap();
    assert_eq!(actual, expected, "SVG viewport and percentage boxes");
    page.paint();
    let canvas = page.paint();
    let logo = canvas.get(9, 9);
    assert!(
        logo.r > 70 && logo.g < 20 && logo.b < 20,
        "inline SVG red square not painted: {logo:?}"
    );
    let rect = canvas.get(75, 48);
    assert!(rect.g > 120 && rect.r < 20, "percentage rect not painted: {rect:?}");
    let circle = canvas.get(25, 53);
    assert!(circle.b > 120 && circle.g < 20, "percentage circle not painted: {circle:?}");
    let line = canvas.get(10, 28);
    assert!(line.r > 120 && line.g < 20, "percentage line not painted: {line:?}");
}

#[test]
fn nested_svg_viewports_clip_and_size_viewbox_only_images() {
    let mut page = fixture("svg-nested-viewport.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const r = {};
            for (const id of ['ratio-wide','ratio-narrow','inner','open','pct-inner','inner-rect','pct-rect']) {
                const q = document.getElementById(id).getBoundingClientRect();
                r[id] = [q.x, q.y, q.width, q.height].map(v => Math.round(v * 100) / 100);
            }
            return JSON.stringify(r);
        })();
        "#,
    );
    // Chromium boxes: a viewBox-only external SVG image has a ratio but no
    // intrinsic dimensions, so it fills its containing block (400x200 and
    // 120x60); nested SVG viewports resolve percentages against the parent and
    // map their viewBox; child boxes inside nested SVGs resolve from the outer
    // root.
    let actual: serde_json::Value = serde_json::from_str(&out).unwrap();
    let expected: serde_json::Value = serde_json::from_str(
        r#"{"ratio-wide":[0,0,400,200],"ratio-narrow":[0,200,120,60],"inner":[20,260,90,90],"open":[40,340,40,40],"pct-inner":[10,385,50,15],"inner-rect":[20,260,90,90],"pct-rect":[10,385,50,15]}"#,
    )
    .unwrap();
    assert_eq!(actual, expected, "nested SVG viewport boxes");
    page.paint();
    let canvas = page.paint();
    let wide = canvas.get(200, 100);
    assert!(wide.g > 100 && wide.r < 40, "ratio-only image fills width: {wide:?}");
    let narrow = canvas.get(60, 230);
    assert!(narrow.g > 100 && narrow.r < 40, "ratio-only image in narrow box: {narrow:?}");
    let red = canvas.get(50, 290);
    assert!(red.r > 180 && red.g < 40, "nested viewBox content: {red:?}");
    let clipped = canvas.get(20, 290);
    assert!(clipped.r > 220 && clipped.g > 220 && clipped.b > 220, "nested clip: {clipped:?}");
    let overflow = canvas.get(70, 375);
    assert!(overflow.g > 120 && overflow.r < 40, "overflow visible: {overflow:?}");
    let blue = canvas.get(20, 390);
    assert!(blue.b > 120 && blue.r < 40, "percentage nested viewport: {blue:?}");
    let outside = canvas.get(80, 390);
    assert!(outside.r > 220 && outside.g > 220 && outside.b > 220, "outside nested viewport: {outside:?}");
    let stroke = canvas.get(50, 470);
    assert!(stroke.r > 120 && stroke.b > 120 && stroke.g < 40, "percentage stroke: {stroke:?}");
    let bad = canvas.get(50, 530);
    assert!(bad.r > 220 && bad.g > 220 && bad.b > 220, "invalid percent points paint nothing: {bad:?}");
}

#[test]
fn svg_presentation_aspect_dashes_opacity_units_and_images() {
    let mut page = fixture("svg-presentation.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const r = {};
            for (const id of ['p1','p1r','p2','p2r','p3','p3r','p7r','p9','p9t','p10','p10t','e1','e2']) {
                const q = document.getElementById(id).getBoundingClientRect();
                r[id] = [q.x, q.y, q.width, q.height].map(v => Math.round(v * 100) / 100);
            }
            return JSON.stringify(r);
        })();
        "#,
    );
    let actual: serde_json::Value = serde_json::from_str(&out).unwrap();
    // Chromium boxes for the geometry and external images. Text boxes use the
    // same x/width and baseline; their height follows Veyra's font metrics.
    let expected: serde_json::Value = serde_json::from_str(
        r#"{"p1":[0,0,100,80],"p1r":[0,0,100,50],"p2":[110,0,100,80],"p2r":[110,30,100,50],"p3":[220,0,100,80],"p3r":[190,0,80,80],"p7r":[0,120,100,40],"p9":[0,160,100,50],"p10":[130,160,120,40],"e1":[0,210,32,16],"e2":[110,210,64,32]}"#,
    )
    .unwrap();
    for (id, want) in expected.as_object().unwrap() {
        assert_eq!(&actual[id], want, "box for {id}");
    }
    let text = |id: &str| -> (f32, f32, f32, f32) {
        let v = actual[id].as_array().unwrap();
        (
            v[0].as_f64().unwrap() as f32,
            v[1].as_f64().unwrap() as f32,
            v[2].as_f64().unwrap() as f32,
            v[3].as_f64().unwrap() as f32,
        )
    };
    let (x, y, w, h) = text("p9t");
    assert!((x - 43.0).abs() < 0.5 && (w - 14.0).abs() < 0.5, "50% anchored text: {x} {w}");
    assert!((x + w / 2.0 - 50.0).abs() < 0.5, "middle anchor at 50%");
    assert!((y - 176.0).abs() < 1.0 && (y + h - 187.0).abs() < 1.0, "50% baseline: {y} {h}");
    let (x, y, w, h) = text("p10t");
    assert!((x - 140.0).abs() < 0.5 && (w - 24.0).abs() < 0.5, "em position and letter spacing: {x} {w}");
    assert!((y - 171.0).abs() < 1.0 && (y + h - 182.0).abs() < 1.0, "em baseline: {y} {h}");
    page.paint();
    let canvas = page.paint();
    let red = canvas.get(50, 10);
    assert!(red.r > 180 && red.g < 40, "xMinYMin meet paints top: {red:?}");
    let white = canvas.get(50, 70);
    assert!(white.r > 220 && white.g > 220 && white.b > 220, "xMinYMin meet leaves bottom: {white:?}");
    let red = canvas.get(160, 70);
    assert!(red.r > 180 && red.g < 40, "xMaxYMax meet paints bottom: {red:?}");
    let white = canvas.get(160, 10);
    assert!(white.r > 220 && white.g > 220 && white.b > 220, "xMaxYMax meet leaves top: {white:?}");
    let blue = canvas.get(230, 40);
    assert!(blue.b > 180 && blue.r < 40, "slice paints the cropped left: {blue:?}");
    let white = canvas.get(290, 40);
    assert!(white.r > 220 && white.g > 220 && white.b > 220, "slice crops the right: {white:?}");
    let dash = canvas.get(5, 90);
    assert!(dash.r < 40 && dash.g < 40 && dash.b < 40, "first dash: {dash:?}");
    let gap = canvas.get(15, 90);
    assert!(gap.r > 220 && gap.g > 220 && gap.b > 220, "dash gap: {gap:?}");
    let dash = canvas.get(25, 90);
    assert!(dash.r < 40 && dash.g < 40 && dash.b < 40, "second dash: {dash:?}");
    let dash = canvas.get(112, 90);
    assert!(dash.r < 40 && dash.g < 40 && dash.b < 40, "offset first half dash: {dash:?}");
    let gap = canvas.get(118, 90);
    assert!(gap.r > 220 && gap.g > 220 && gap.b > 220, "offset gap: {gap:?}");
    let dash = canvas.get(128, 90);
    assert!(dash.r < 40 && dash.g < 40 && dash.b < 40, "offset next dash: {dash:?}");
    let dash = canvas.get(223, 100);
    assert!(dash.r < 40 && dash.g < 40 && dash.b < 40, "percentage dash: {dash:?}");
    let gap = canvas.get(232, 100);
    assert!(gap.r > 220 && gap.g > 220 && gap.b > 220, "percentage gap: {gap:?}");
    let dash = canvas.get(239, 100);
    assert!(dash.r < 40 && dash.g < 40 && dash.b < 40, "percentage repeat: {dash:?}");
    let half = canvas.get(50, 140);
    assert!(half.r > 110 && half.r < 145 && half.r.abs_diff(half.g) < 4, "50% opacity: {half:?}");
    let fill = canvas.get(160, 140);
    assert!(fill.r > 175 && fill.r < 205, "25% fill opacity: {fill:?}");
    let edge = canvas.get(111, 140);
    assert!(edge.r < 150 && edge.r + 30 < fill.r, "50% stroke over fill: {edge:?} vs {fill:?}");
    let green = canvas.get(10, 215);
    assert!(green.g > 100 && green.r < 40, "2em x 1em external SVG: {green:?}");
    let green = canvas.get(125, 220);
    assert!(green.g > 100 && green.r < 40, "xMinYMin external SVG image: {green:?}");
    let white = canvas.get(150, 220);
    assert!(white.r > 220 && white.g > 220 && white.b > 220, "xMinYMin image leaves right empty: {white:?}");
}

#[test]
fn svg_stylesheet_cascaded_presentations_and_geometry() {
    let mut page = fixture("svg-css-styles.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const r = {};
            for (const [k, sel] of [
                ['outer-a','#outer-a'], ['outer-b','#outer-b'],
                ['vis','#outer-a .vis'], ['clip','#outer-b .clip'],
                ['shapes','#shapes'], ['dash','#shapes .dash'], ['moved','#shapes .moved'],
                ['groups','#groups'], ['grp','#groups .grp'],
                ['hide','#hide'], ['gone','#hide .gone'], ['ghost','#hide .ghost'], ['shown','#hide .shown'],
                ['varfill','#hide .varfill'], ['usesym','#usesym'],
                ['txt','#txt'], ['t','#txt text']
            ]) {
                const q = document.querySelector(sel).getBoundingClientRect();
                r[k] = [q.x, q.y, q.width, q.height].map(v => Math.round(v * 100) / 100);
            }
            return JSON.stringify(r);
        })();
        "#,
    );
    let actual: serde_json::Value = serde_json::from_str(&out).unwrap();
    // Chromium boxes, including the visibility:hidden rect's geometry.
    let expected: serde_json::Value = serde_json::from_str(
        r#"{"outer-a":[0,0,140,100],"outer-b":[150,0,140,100],"vis":[70,10,50,50],"clip":[220,10,50,50],"shapes":[0,100,140,60],"dash":[0,100,24,24],"moved":[35,110,20,20],"groups":[150,100,140,60],"grp":[150,100,30,30],"hide":[0,160,140,60],"gone":[0,0,0,0],"ghost":[25,160,20,20],"shown":[50,160,20,20],"varfill":[80,160,20,20],"usesym":[150,160,140,60],"txt":[0,220,140,50]}"#,
    )
    .unwrap();
    for (id, want) in expected.as_object().unwrap() {
        assert_eq!(&actual[id], want, "box for {id}");
    }
    let t = actual["t"].as_array().unwrap();
    assert!((t[0].as_f64().unwrap() - 0.0).abs() < 0.5, "text x: {t:?}");
    assert!((t[2].as_f64().unwrap() - 36.0).abs() < 0.5, "text width: {t:?}");
    assert!((t[1].as_f64().unwrap() - 231.0).abs() < 1.0, "text top: {t:?}");
    assert!((t[1].as_f64().unwrap() + t[3].as_f64().unwrap() - 255.0).abs() < 2.0, "text bottom: {t:?}");
    page.paint();
    let canvas = page.paint();
    let overflow = canvas.get(100, 30);
    assert!(overflow.g > 100 && overflow.r < 40, "nested CSS fill/overflow: {overflow:?}");
    let clipped = canvas.get(230, 30);
    assert!(clipped.b > 150 && clipped.r < 40, "nested CSS fill clipped: {clipped:?}");
    let outside = canvas.get(245, 30);
    assert!(outside.r > 220 && outside.g > 220 && outside.b > 220, "nested clip: {outside:?}");
    let moved = canvas.get(45, 120);
    assert!(moved.r > 130 && moved.b > 130 && moved.g < 80, "CSS x/width geometry: {moved:?}");
    let old = canvas.get(15, 127);
    assert!(old.r > 220 && old.g > 220 && old.b > 220, "old rect position: {old:?}");
    let dash = canvas.get(12, 112);
    assert!(dash.g > 140 && dash.r > 70 && dash.r < 180, "CSS dash opacity fill: {dash:?}");
    let group_fill = canvas.get(165, 115);
    assert!(group_fill.r > 180 && group_fill.g < 80, "rect attribute wins over group fill: {group_fill:?}");
    let gone = canvas.get(10, 170);
    assert!(gone.r > 220 && gone.g > 220 && gone.b > 220, "display none: {gone:?}");
    let ghost = canvas.get(35, 170);
    assert!(ghost.r > 220 && ghost.g > 220 && ghost.b > 220, "visibility hidden: {ghost:?}");
    let shown = canvas.get(60, 170);
    assert!(shown.b > 150 && shown.r < 40, "CSS fill: {shown:?}");
    let varfill = canvas.get(90, 170);
    assert!(varfill.r > 130 && varfill.b > 130 && varfill.g < 80, "var() fill: {varfill:?}");
    let symbol = canvas.get(180, 190);
    assert!(symbol.r > 130 && symbol.b > 130 && symbol.g < 80, "injected symbol CSS fill: {symbol:?}");
}

#[test]
fn svg_square_caps_css_d_and_visibility_boxes() {
    let mut page = fixture("svg-leftovers.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const r = {};
            for (const id of ['pd','pnone','gh','gg','ghc','pd2']) {
                const q = document.getElementById(id).getBoundingClientRect();
                r[id] = [q.x, q.y, q.width, q.height].map(v => Math.round(v * 100) / 100);
            }
            return JSON.stringify(r);
        })();
        "#,
    );
    let actual: serde_json::Value = serde_json::from_str(&out).unwrap();
    // Chromium boxes: CSS `d` replaces the markup path, `d: none` empties the
    // box, and visibility:hidden elements (and their hidden group) keep geometry.
    let expected: serde_json::Value = serde_json::from_str(
        r#"{"pd":[0,0,5,5],"pnone":[0,0,0,0],"gh":[70,70,20,15],"gg":[95,70,15,15],"ghc":[95,70,15,15],"pd2":[10,130,40,30]}"#,
    )
    .unwrap();
    assert_eq!(actual, expected, "leftover SVG boxes");
    page.paint();
    let canvas = page.paint();
    let butt_out = canvas.get(26, 15);
    assert!(butt_out.r > 220 && butt_out.g > 220, "butt line stops at the endpoint: {butt_out:?}");
    let butt_in = canvas.get(34, 15);
    assert!(butt_in.r < 80, "butt line paints inside: {butt_in:?}");
    let square_start = canvas.get(26, 35);
    assert!(square_start.r < 80, "square cap extends start: {square_start:?}");
    let square_end = canvas.get(74, 35);
    assert!(square_end.r < 80, "square cap extends end: {square_end:?}");
    let square_out = canvas.get(22, 35);
    assert!(square_out.r > 220, "square cap stops after half width: {square_out:?}");
    let diagonal = canvas.get(82, 46);
    assert!(diagonal.r < 80, "diagonal square cap: {diagonal:?}");
    let css_path = canvas.get(25, 140);
    assert!(css_path.b > 150 && css_path.r < 80, "CSS d path paints: {css_path:?}");
    let old_path = canvas.get(2, 92);
    assert!(old_path.r > 220 && old_path.g > 220 && old_path.b > 220, "markup d replaced: {old_path:?}");
    let none = canvas.get(5, 75);
    assert!(none.r > 220 && none.g > 220 && none.b > 220, "CSS d none hides markup path: {none:?}");
    let ghost = canvas.get(80, 75);
    assert!(ghost.r > 220 && ghost.g > 220 && ghost.b > 220, "visibility hidden rect: {ghost:?}");
    let ghost_child = canvas.get(100, 75);
    assert!(ghost_child.r > 220 && ghost_child.g > 220 && ghost_child.b > 220, "visibility hidden group child: {ghost_child:?}");
}

#[test]
fn flow_root_establishes_bfc_and_contains_floats_and_margins() {
    let mut page = fixture("flow-root-bfc.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const ids = ['root1','f1','after1','root2','f2','b2','after2','root3','f3','b3','after3','root4','f4','after4','inline'];
            const boxes = {};
            for (const id of ids) {
                const q = document.getElementById(id).getBoundingClientRect();
                boxes[id] = [q.x, q.y, q.width, q.height].map(v => Math.round(v * 100) / 100);
            }
            const displays = {};
            for (const id of ['root1','root2','root4','inline']) {
                displays[id] = getComputedStyle(document.getElementById(id)).display;
            }
            return JSON.stringify({boxes, displays});
        })();
        "#,
    );
    let actual: serde_json::Value = serde_json::from_str(&out).unwrap();
    // Chromium boxes: flow-root contains its float (root1 is 20px tall), its
    // child's bottom margin (root3 is 40px tall), and does not let the later
    // block's 16px top margin push the earlier float down (both start at y40).
    let expected: serde_json::Value = serde_json::from_str(
        r#"{"boxes":{"root1":[0,0,300,20],"f1":[0,0,40,20],"after1":[0,20,400,20],"root2":[0,40,300,36],"f2":[0,40,40,20],"b2":[0,56,300,20],"after2":[0,76,400,20],"root3":[0,96,300,40],"f3":[0,96,40,20],"b3":[0,106,300,20],"after3":[0,136,400,20],"root4":[0,156,300,20],"f4":[0,156,40,20],"after4":[0,176,400,20],"inline":[0,196,50,20]},"displays":{"root1":"flow-root","root2":"flow-root","root4":"flow-root","inline":"inline-block"}}"#,
    )
    .unwrap();
    assert_eq!(actual, expected, "flow-root BFC boxes and computed display");
    page.paint();
    let canvas = page.paint();
    let root1_bg = canvas.get(100, 10);
    assert!(
        root1_bg.r > 225 && root1_bg.g > 225 && root1_bg.b > 245,
        "flow-root height paints its background past the float: {root1_bg:?}"
    );
    let after1_bg = canvas.get(100, 25);
    assert!(
        after1_bg.r > 140 && after1_bg.g < 40 && after1_bg.b < 40,
        "after1 follows the contained float: {after1_bg:?}"
    );
    let root3_bottom = canvas.get(100, 130);
    assert!(
        root3_bottom.r > 225 && root3_bottom.g > 225 && root3_bottom.b > 245,
        "flow-root keeps the trailing child margin inside: {root3_bottom:?}"
    );
    let after3_bg = canvas.get(100, 140);
    assert!(
        after3_bg.r > 140 && after3_bg.g < 40 && after3_bg.b < 40,
        "after3 follows the root box including the margin: {after3_bg:?}"
    );
    let root4_bg = canvas.get(100, 170);
    assert!(
        root4_bg.r > 225 && root4_bg.g > 225 && root4_bg.b > 245,
        "block flow-root multi-keyword paints its background: {root4_bg:?}"
    );
}

#[test]
fn details_summary_disclosure_marker_boxes_styles_and_pixels() {
    let mut page = fixture("details-marker.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const ids = ['d1','s1','d2','s2','c2','d3','s3','d4','s4','d5','s5','d6','s6','d7','s7','d8','s8','before','s9'];
            const boxes = {};
            for (const id of ids) {
                const q = document.getElementById(id).getBoundingClientRect();
                boxes[id] = [q.x, q.y, q.width, q.height].map(v => Math.round(v * 100) / 100);
            }
            const spans = {};
            for (const id of ['t1','t4','t7','t8','t9']) {
                const q = document.getElementById(id).getBoundingClientRect();
                spans[id] = [q.x, q.y, q.width, q.height].map(v => Math.round(v * 100) / 100);
            }
            const styles = {};
            for (const id of ['s1','s2','s3','s4','s5','s8','s9']) {
                const cs = getComputedStyle(document.getElementById(id));
                styles[id] = [cs.display, cs.listStyleType, cs.listStylePosition];
            }
            return JSON.stringify({boxes, spans, styles});
        })();
        "#,
    );
    let actual: serde_json::Value = serde_json::from_str(&out).unwrap();
    let expected: serde_json::Value = serde_json::from_str(
        r#"{"boxes":{"d1":[0,0,250,19],"s1":[0,0,250,19],"d2":[0,19,250,39],"s2":[0,19,250,19],"c2":[0,38,250,20],"d3":[0,58,250,19],"s3":[0,58,250,19],"d4":[0,77,250,19],"s4":[0,77,250,19],"d5":[0,96,250,19],"s5":[0,96,250,19],"d6":[0,115,250,19],"s6":[0,115,250,19],"d7":[0,134,250,38],"s7":[0,134,250,38],"d8":[0,172,250,48],"s8":[0,172,250,19],"before":[0,191,250,10],"s9":[0,201,250,19]},"spans":{"t1":[16.94,0,53,19],"t4":[22,77,57,19],"t7":[33.91,134,51,38],"t8":[16.94,172,59,19],"t9":[0,201,41,19]},"styles":{"s1":["list-item","disclosure-closed","inside"],"s2":["list-item","disclosure-open","inside"],"s3":["list-item","none","outside"],"s4":["list-item","square","inside"],"s5":["block","disclosure-closed","inside"],"s8":["list-item","disclosure-open","inside"],"s9":["block","disc","outside"]}}"#,
    )
    .unwrap();
    assert_eq!(actual["boxes"], expected["boxes"], "details/summary boxes");
    assert_eq!(actual["styles"], expected["styles"], "details/summary computed styles");
    for id in ["t1", "t4", "t7", "t8", "t9"] {
        let a = actual["spans"][id].as_array().unwrap();
        let e = expected["spans"][id].as_array().unwrap();
        for (i, (av, ev)) in a.iter().zip(e.iter()).enumerate() {
            if i == 0 {
                let diff = (av.as_f64().unwrap() - ev.as_f64().unwrap()).abs();
                assert!(diff < 0.05, "{id} x {} vs {} (diff {diff})", av, ev);
            } else {
                assert_eq!(av, ev, "{id} coordinate {i}");
            }
        }
    }
    page.paint();
    let canvas = page.paint();
    let closed_mid = canvas.get(2, 9);
    assert!(closed_mid.r < 40 && closed_mid.g < 40 && closed_mid.b < 40, "closed triangle paints: {closed_mid:?}");
    let closed_out = canvas.get(2, 4);
    assert!(closed_out.r > 245 && closed_out.g > 245, "closed triangle stays inside its box: {closed_out:?}");
    let open_mid = canvas.get(5, 27);
    assert!(open_mid.r < 40 && open_mid.g < 40 && open_mid.b < 40, "open triangle paints: {open_mid:?}");
    let open_out = canvas.get(4, 33);
    assert!(open_out.r > 245 && open_out.g > 245, "open triangle points down: {open_out:?}");
    let square_mid = canvas.get(2, 86);
    assert!(square_mid.r < 60 && square_mid.g < 60 && square_mid.b < 60, "square marker paints: {square_mid:?}");
    let red_mid = canvas.get(5, 125);
    assert!(red_mid.r > 150 && red_mid.g < 50 && red_mid.b < 50, "marker inherits color: {red_mid:?}");
    let big_mid = canvas.get(9, 153);
    assert!(big_mid.r < 40 && big_mid.g < 40 && big_mid.b < 40, "32px marker scales: {big_mid:?}");
    let second_open_mid = canvas.get(4, 180);
    assert!(second_open_mid.r < 40 && second_open_mid.g < 40 && second_open_mid.b < 40, "first-of-type open marker: {second_open_mid:?}");
    let no_marker_mid = canvas.get(9, 183);
    assert!(no_marker_mid.r > 245 && no_marker_mid.g > 245, "triangle tip does not fill the box: {no_marker_mid:?}");
}

#[test]
fn grid_spanning_items_use_track_growth_limits() {
    let mut page = fixture("grid-span-tracks.html");
    let out = eval(
        &mut page,
        r#"
        (function () {
            const ids = ['g1','a1','b1','c1','z1','m1','g2','a2','b2','z2','m2','g3','a3','b3','z3','m3'];
            const boxes = {};
            for (const id of ids) {
                const q = document.getElementById(id).getBoundingClientRect();
                boxes[id] = [q.x, q.y, q.width, q.height].map(v => Math.round(v * 100) / 100);
            }
            const tracks = {};
            for (const id of ['g1','g2','g3']) {
                tracks[id] = getComputedStyle(document.getElementById(id)).gridTemplateColumns;
            }
            return JSON.stringify({boxes, tracks});
        })();
        "#,
    );
    let actual: serde_json::Value = serde_json::from_str(&out).unwrap();
    let expected: serde_json::Value = serde_json::from_str(
        r#"{"boxes":{"g1":[0,0,400,30],"a1":[0,0,50,10],"b1":[60,0,150,10],"c1":[275,0,30,10],"z1":[60,10,300,10],"m1":[275,20,85,10],"g2":[0,40,400,30],"a2":[0,40,50,10],"b2":[60,40,40,10],"z2":[0,50,220,10],"m2":[60,60,210,10],"g3":[0,80,400,30],"a3":[0,80,50,10],"b3":[60,80,150,10],"z3":[60,90,300,10],"m3":[290,100,70,10]},"tracks":{"g1":"50px 205px 85px","g2":"50px 210px","g3":"50px 220px 70px"}}"#,
    )
    .unwrap();
    assert_eq!(actual["boxes"], expected["boxes"], "spanning grid item boxes");
    assert_eq!(actual["tracks"], expected["tracks"], "resolved grid track lists");
    let canvas = page.paint();
    let mark = canvas.get(300, 24);
    assert!(mark.g > 150 && mark.r < 190, "third column marker paints in its 85px track: {mark:?}");
}
