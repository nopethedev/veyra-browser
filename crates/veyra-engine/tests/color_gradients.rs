//! Page-level pixel check for CSS colour gradients: the same red->blue
//! gradient must have a different midpoint in sRGB and OKLCH, and radial and
//! conic gradients paint in their expected geometry.

use veyra_engine::{LoadOptions, Page};

#[test]
fn color_profile_contrast_color_and_cmyk_resolve_in_pages() {
    let dir = std::env::temp_dir().join(format!("veyra-color-r109-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("profiles.html");
    std::fs::write(
        &path,
        r#"<!doctype html><style>
            html, body { margin: 0; padding: 0; background: white; }
            div { position: absolute; left: 0; width: 120px; height: 20px; }
            @color-profile --brand { src: local(--display-p3); rendering-intent: perceptual; }
            @color-profile --bad { src: url(https://example.invalid/p.icc); rendering-intent: perceptual; }
            #dark { top: 0; color: contrast-color(black); background-color: contrast-color(white); }
            #light { top: 20px; color: contrast-color(#767676); }
            #custom { top: 40px; --bg: #fff; color: contrast-color(var(--bg)); }
            #mix { top: 60px; color: color-mix(in srgb, contrast-color(#111), contrast-color(#eee)); }
            #profile { top: 80px; color: color(--brand 0.5 0.4 0.3); background-color: device-cmyk(0.2 0.4 0.6 0.1); }
            #unknown { top: 100px; color: rgb(1, 2, 3); color: color(--bad 0.5 0.4 0.3); background-color: rgb(1, 2, 3); background-color: color(--bad 0.5 0.4 0.3); }
            #gradient { top: 120px; background-image: linear-gradient(90deg, contrast-color(black), contrast-color(white)); }
        </style>
        <div id="dark"></div><div id="light"></div><div id="custom"></div><div id="mix"></div>
        <div id="profile"></div><div id="unknown"></div><div id="gradient"></div>
        <script>
        window.read = function () {
            return JSON.stringify({
                dark: getComputedStyle(document.getElementById('dark')).color,
                light: getComputedStyle(document.getElementById('light')).color,
                custom: getComputedStyle(document.getElementById('custom')).color,
                mix: getComputedStyle(document.getElementById('mix')).color,
                profile: getComputedStyle(document.getElementById('profile')).color,
                profileBg: getComputedStyle(document.getElementById('profile')).backgroundColor,
                unknown: getComputedStyle(document.getElementById('unknown')).color,
                supports: [CSS.supports('color', 'contrast-color(red)'), CSS.supports('color', 'device-cmyk(0 0 0 0)')],
            });
        };
        </script>"#,
    )
    .unwrap();
    let mut page = Page::load(&format!("file://{}", path.display()), LoadOptions::default());
    page.pump();
    let value = page.js.eval_script("window.read()").expect("script");
    let text = page.js.to_string(&value).expect("string");
    assert!(text.contains("\"dark\":\"rgb(255, 255, 255)\""), "{text}");
    assert!(text.contains("\"light\":\"rgb(0, 0, 0)\""), "{text}");
    assert!(text.contains("\"custom\":\"rgb(0, 0, 0)\""), "{text}");
    assert!(text.contains("\"mix\":\"rgb(128, 128, 128)\""), "{text}");
    assert!(text.contains("\"profile\":\"rgb(132, 101, 73)\""), "{text}");
    assert!(text.contains("\"profileBg\":\"rgb(184, 138, 92)\""), "{text}");
    assert!(text.contains("\"unknown\":\"rgb(1, 2, 3)\""), "{text}");
    assert!(text.ends_with("true,true]}"), "{text}");
    page.paint();
    let canvas = page.paint();
    let pixel = canvas.get(5, 105);
    assert_eq!((pixel.r, pixel.g, pixel.b), (1, 2, 3), "unknown profile background/colour fallback");
    let mid = canvas.get(60, 130);
    assert!(
        (mid.r as i32 - 128).abs() <= 3 && (mid.g as i32 - 128).abs() <= 3 && (mid.b as i32 - 128).abs() <= 3,
        "contrast-color gradient midpoint: {mid:?}"
    );
}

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

#[test]
fn gradient_hints_absolute_radial_and_missing_alpha_interpolate() {
    let dir = std::env::temp_dir().join(format!("veyra-color-extras-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("extras.html");
    std::fs::write(
        &path,
        r#"<!doctype html><style>
            html, body { margin: 0; padding: 0; background: white; }
            div { position: absolute; left: 0; width: 200px; height: 40px; }
            #hint { top: 0; background-image: linear-gradient(90deg, red, 25%, blue); }
            #abs { top: 40px; background-image: radial-gradient(50px 30px at 20px 10px, red, blue); }
            #none { top: 80px; background-image: linear-gradient(90deg, rgb(from red r g b / none), rgba(0, 0, 255, 0.5)); }
        </style>
        <div id="hint"></div><div id="abs"></div><div id="none"></div>"#,
    )
    .unwrap();
    let mut page = Page::load(&format!("file://{}", path.display()), LoadOptions::default());
    page.pump();
    page.paint();
    let canvas = page.paint();
    let hint = canvas.get(50, 20);
    assert!(
        (hint.r as i32 - 128).abs() <= 3 && (hint.b as i32 - 128).abs() <= 3,
        "hint midpoint at 25%: {hint:?}"
    );
    let abs_center = canvas.get(20, 50);
    assert!(abs_center.r >= 250 && abs_center.b <= 5, "absolute radial centre: {abs_center:?}");
    let abs_edge = canvas.get(75, 50);
    assert!(abs_edge.b > abs_edge.r, "absolute radial edge: {abs_edge:?}");
    let none_mid = canvas.get(100, 100);
    assert!(
        (none_mid.r as i32 - 191).abs() <= 4 && (none_mid.g as i32 - 127).abs() <= 4 && (none_mid.b as i32 - 191).abs() <= 4,
        "none alpha keeps the other endpoint's 50% alpha: {none_mid:?}"
    );
}


#[test]
fn light_dark_resolves_with_color_scheme_and_media_preference() {
    let dir = std::env::temp_dir().join(format!("veyra-light-dark-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("light-dark.html");
    std::fs::write(
        &path,
        r#"<!doctype html><style>
            html { color-scheme: light dark; }
            #a { color: rgb(0, 0, 0); }
            #b { color-scheme: dark; color: light-dark(rgb(10, 20, 30), rgb(200, 210, 220)); }
        </style>
        <div id="a"></div><div id="b"></div>
        <script>
        window.read = function () {
            return JSON.stringify([
                getComputedStyle(document.getElementById('a')).color,
                getComputedStyle(document.getElementById('b')).color,
                CSS.supports('color', 'light-dark(red, blue)'),
            ]);
        };
        </script>"#,
    )
    .unwrap();
    let mut page = Page::load(&format!("file://{}", path.display()), LoadOptions::default());
    page.pump();
    let light = page.js.eval_script("window.read()").expect("script");
    let light = page.js.to_string(&light).expect("string");
    assert!(
        light.contains("rgb(0, 0, 0)") && light.contains("rgb(200, 210, 220)") && light.ends_with("true]"),
        "light scheme: {light}"
    );
    page.set_media_dark(true);
    page.pump();
    let dark = page.js.eval_script("window.read()").expect("script");
    let dark = page.js.to_string(&dark).expect("string");
    assert!(
        dark.contains("rgb(0, 0, 0)") && dark.contains("rgb(200, 210, 220)") && dark.ends_with("true]"),
        "dark media preference keeps explicit dark element: {dark}"
    );
    let path2 = dir.join("light-dark-root.html");
    std::fs::write(
        &path2,
        r#"<!doctype html><style>
            html { color-scheme: light dark; }
            body { color: light-dark(rgb(10, 20, 30), rgb(200, 210, 220)); background-color: light-dark(rgb(255, 255, 255), rgb(0, 0, 0)); }
        </style><body>x</body>"#,
    )
    .unwrap();
    let mut page2 = Page::load(&format!("file://{}", path2.display()), LoadOptions::default());
    page2.pump();
    let eval_color = |page: &mut Page| {
        let v = page
            .js
            .eval_script("JSON.stringify([getComputedStyle(document.body).color, getComputedStyle(document.body).backgroundColor])")
            .unwrap();
        page.js.to_string(&v).unwrap()
    };
    assert_eq!(
        eval_color(&mut page2),
        r#"["rgb(10, 20, 30)","rgb(255, 255, 255)"]"#,
        "light preference picks light arm"
    );
    page2.set_media_dark(true);
    page2.pump();
    assert_eq!(
        eval_color(&mut page2),
        r#"["rgb(200, 210, 220)","rgb(0, 0, 0)"]"#,
        "dark preference picks dark arm for light dark"
    );
}
