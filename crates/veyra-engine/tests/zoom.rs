//! Page zoom: the CSS viewport shrinks, layout reflows, media queries see the
//! narrower width, `devicePixelRatio` grows, and a window point maps back to
//! the element under it. The shell does the viewport and pointer arithmetic;
//! these tests hold the engine side of the same contract.

use std::time::Duration;

use veyra_common::Size;
use veyra_engine::{Browser, Page};
use veyra_net::testserver::{Route, TestServer};

const PAGE: &str = "<!doctype html><style>\
body{margin:0}\
#box{position:absolute;left:100px;top:50px;width:100px;height:60px;background:#c00}\
#probe{width:100%;height:10px;background:#ff0000}\
@media (max-width:900px){#probe{background:#0000ff}}\
</style><div id=box></div><div id=probe></div>";

fn eval(page: &mut Page, script: &str) -> String {
    match page.js.eval_script(script) {
        Ok(v) => page.js.to_string(&v).unwrap_or_else(|e| format!("<{e}>")),
        Err(e) => format!("<JS error: {e}>"),
    }
}

fn settle(browser: &mut Browser) {
    for _ in 0..200 {
        if browser.poll() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if let Some(page) = browser.active_page_mut() {
        page.run_event_loop_for(200);
    }
}

/// A browser whose CSS viewport is the window divided by `zoom`, with the
/// raster density raised by the same factor: what the shell sets up.
fn page_at(server: &TestServer, width: f32, height: f32, zoom: f32) -> Browser {
    let mut browser = Browser::new(Size::new(width / zoom, height / zoom));
    browser.set_dpr(zoom);
    browser.navigate(&server.url("/zoom"));
    settle(&mut browser);
    browser
}

fn id_at(browser: &mut Browser, x: f32, y: f32) -> Option<String> {
    let page = browser.active_page_mut()?;
    let node = page.node_at(x, y)?;
    let state = page.state.borrow();
    Some(state.doc.attr(node, "id").unwrap_or("").to_string())
}

fn probe_colour(browser: &mut Browser) -> String {
    let page = browser.active_page_mut().expect("a page");
    eval(
        page,
        "getComputedStyle(document.getElementById('probe')).backgroundColor",
    )
}

#[test]
fn a_window_point_maps_back_to_the_element_under_it_at_any_zoom() {
    let server = TestServer::start(vec![Route::new("/zoom", 200, "text/html", PAGE)]);
    // The box sits at CSS (100..200, 50..110).
    for zoom in [0.67f32, 1.0, 1.5] {
        let mut browser = page_at(&server, 1024.0, 768.0, zoom);
        let css = (150.0f32, 80.0f32);
        let window = (css.0 * zoom, css.1 * zoom);
        // The shell divides the window point by the zoom before hit testing.
        assert_eq!(
            id_at(&mut browser, window.0 / zoom, window.1 / zoom).as_deref(),
            Some("box"),
            "zoom {zoom}: a window point inside the box lands on it"
        );
        // A point just left of the box in CSS pixels is not the box.
        let outside = ((css.0 - 60.0) * zoom, css.1 * zoom);
        assert_ne!(
            id_at(&mut browser, outside.0 / zoom, outside.1 / zoom).as_deref(),
            Some("box"),
            "zoom {zoom}: a point outside the box misses it"
        );
    }
}

#[test]
fn a_media_query_switches_when_zoom_crosses_its_width() {
    let server = TestServer::start(vec![Route::new("/zoom", 200, "text/html", PAGE)]);
    let mut browser = page_at(&server, 1024.0, 768.0, 1.0);
    assert_eq!(
        probe_colour(&mut browser),
        "rgb(255, 0, 0)",
        "at 100% the CSS viewport is 1024px, above max-width:900px"
    );
    // 125% zoom: 1024 / 1.25 = 819px, so the rule matches and the bar turns blue.
    browser.set_viewport(Size::new(1024.0 / 1.25, 768.0 / 1.25));
    browser.set_dpr(1.25);
    settle(&mut browser);
    assert_eq!(
        probe_colour(&mut browser),
        "rgb(0, 0, 255)",
        "at 125% the CSS viewport is below 900px"
    );
    // Back to 100% at the same window size: the rule stops matching.
    browser.set_viewport(Size::new(1024.0, 768.0));
    browser.set_dpr(1.0);
    settle(&mut browser);
    assert_eq!(probe_colour(&mut browser), "rgb(255, 0, 0)");
}

#[test]
fn the_layout_uses_the_zoomed_css_width_and_the_raster_grows_with_it() {
    let server = TestServer::start(vec![Route::new("/zoom", 200, "text/html", PAGE)]);
    let mut browser = page_at(&server, 1024.0, 768.0, 1.5);
    let page = browser.active_page_mut().expect("a page");
    // Layout: a 100%-wide bar is the CSS viewport, 1024 / 1.5 CSS px.
    let css_width = page.viewport.w;
    assert!((css_width - 1024.0 / 1.5).abs() < 0.01, "CSS width {css_width}");
    let probe = eval(
        page,
        "document.getElementById('probe').getBoundingClientRect().width",
    );
    assert!(
        (probe.parse::<f32>().unwrap_or(0.0) - 1024.0 / 1.5).abs() < 1.0,
        "the bar is {probe} CSS px wide"
    );
    // Raster: the painted canvas is still one pixel per window pixel, which is
    // 1.5 device pixels per CSS pixel, so glyphs are rasterised at that size.
    let canvas = page.paint();
    assert_eq!(canvas.width, 1024);
    let ratio = eval(page, "window.devicePixelRatio");
    assert!(
        ratio.parse::<f32>().unwrap_or(0.0) > 1.49,
        "devicePixelRatio is {ratio}"
    );
}
