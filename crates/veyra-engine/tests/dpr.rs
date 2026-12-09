//! `devicePixelRatio` changes the backing store, not layout: the same CSS page
//! at DPR 1, 2 and 2.6 must report identical boxes and grow the PNG exactly.
use veyra_common::Size;
use veyra_engine::{LoadOptions, Page};

fn fixture() -> String {
    format!(
        "file://{}/../../tests/fixtures/dpr.html",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn load(dpr: f32) -> Page {
    Page::load(
        &fixture(),
        LoadOptions {
            viewport: Size::new(412.0, 600.0),
            scripts: true,
            max_script_bytes: 1_000_000,
            dpr,
            storage_dir: None,
            extensions: Vec::new(),
            ..LoadOptions::default()
        },
    )
}

fn png_size(png: &[u8]) -> (usize, usize) {
    assert_eq!(&png[1..4], b"PNG", "not a PNG");
    (
        u32::from_be_bytes([png[16], png[17], png[18], png[19]]) as usize,
        u32::from_be_bytes([png[20], png[21], png[22], png[23]]) as usize,
    )
}

#[test]
fn dpr_scales_pixels_but_not_css_layout() {
    let mut one = load(1.0);
    let mut two = load(2.0);
    let mut high = load(2.6);

    for (dpr, page) in [(1.0, &mut one), (2.0, &mut two), (2.6, &mut high)] {
        let reported: f64 = page
            .run_js("window.devicePixelRatio")
            .expect("dpr")
            .parse()
            .expect("numeric dpr");
        assert!(
            (reported - dpr as f64).abs() < 0.001,
            "devicePixelRatio = {reported} at {dpr}"
        );
    }

    let boxes = |page: &mut Page| {
        page.run_js(
            "JSON.stringify(['card','title','body','rule','dot'].map(function(id){\
               var r=document.getElementById(id).getBoundingClientRect();\
               return [r.x,r.y,r.width,r.height];}))",
        )
        .expect("boxes")
        .to_string()
    };
    let base = boxes(&mut one);
    assert_eq!(boxes(&mut two), base, "CSS layout moved at DPR 2");
    assert_eq!(boxes(&mut high), base, "CSS layout moved at DPR 2.6");

    let (w1, h1) = png_size(&one.screenshot_png());
    let (w2, h2) = png_size(&two.screenshot_png());
    let (wh, hh) = png_size(&high.screenshot_png());
    assert_eq!((w1, h1), (412, 600));
    assert_eq!((w2, h2), (824, 1200));
    assert_eq!((wh, hh), (1071, 1560));
}

#[test]
fn set_dpr_repaints_at_the_new_density() {
    let mut page = load(1.0);
    assert_eq!(png_size(&page.screenshot_png()), (412, 600));
    page.set_dpr(2.0);
    assert_eq!(png_size(&page.screenshot_png()), (824, 1200));
    let reported: f64 = page
        .run_js("window.devicePixelRatio")
        .expect("dpr")
        .parse()
        .expect("numeric dpr");
    assert_eq!(reported, 2.0);
}
