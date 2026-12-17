//! Page-level pixel check for CSS colour gradients: the same red->blue
//! gradient must have a different midpoint in sRGB and OKLCH, and radial and
//! conic gradients paint in their expected geometry.

use veyra_engine::{LoadOptions, Page};

fn load_page() -> Page {
    let dir = std::env::temp_dir().join(format!("veyra-color-gradients-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("gradients.html");
    std::fs::write(
        &path,
        r#"<!doctype html><style>
            html, body { margin: 0; padding: 0; background: white; }
            div { position: absolute; left: 0; width: 200px; height: 40px; }
            #a { top: 0; background-image: linear-gradient(90deg, red, blue); }
            #b { top: 40px; background-image: linear-gradient(90deg in oklch, red, blue); }
            #c { top: 80px; background-image: radial-gradient(circle at 50% 50%, red, blue); }
            #d { top: 120px; background-image: conic-gradient(red, blue); }
            #e { top: 160px; background-image: linear-gradient(90deg in oklch longer hue, red, blue); }
            #f { top: 200px; background-image: radial-gradient(circle at 50% 50%, red 0%, blue 100%); }
        </style>
        <div id="a"></div><div id="b"></div><div id="c"></div><div id="d"></div><div id="e"></div><div id="f"></div>"#,
    )
    .unwrap();
    let mut page = Page::load(&format!("file://{}", path.display()), LoadOptions::default());
    page.pump();
    page
}

#[test]
fn oklch_and_srgb_gradients_paint_different_midpoints() {
    let mut page = load_page();
    page.paint();
    let canvas = page.paint();
    let srgb = canvas.get(100, 20);
    let oklch = canvas.get(100, 60);
    assert!(
        (srgb.r as i32 - 128).abs() <= 2 && srgb.g == 0 && (srgb.b as i32 - 128).abs() <= 2,
        "sRGB midpoint was {srgb:?}"
    );
    assert!(
        (oklch.r as i32 - 186).abs() <= 3 && oklch.g <= 5 && (oklch.b as i32 - 194).abs() <= 3,
        "OKLCH midpoint was {oklch:?}"
    );
    let longer = canvas.get(100, 180);
    assert_ne!(longer, oklch, "longer hue path differs from shorter");
    // Radial centre is the first stop; the conic top edge starts at the first stop.
    let radial_center = canvas.get(100, 100);
    assert!(radial_center.r >= 250 && radial_center.b <= 5, "radial centre {radial_center:?}");
    let conic_top = canvas.get(100, 125);
    let conic_bottom = canvas.get(100, 155);
    assert!(conic_top.r > conic_bottom.r, "conic top {conic_top:?} bottom {conic_bottom:?}");
    let radial_explicit = canvas.get(100, 220);
    assert!(radial_explicit.r >= 250 && radial_explicit.b <= 5, "radial explicit centre {radial_explicit:?}");
}
