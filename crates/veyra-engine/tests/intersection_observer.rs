//! `IntersectionObserver` delivers an entry on `observe()` and again every
//! time a target's intersection with its root crosses a threshold, as the
//! page lays out and scrolls. Scroll-reveal animations and lazy loaders
//! depend on the later entries.

use veyra_common::Point;
use veyra_engine::{LoadOptions, Page};

fn page_with(name: &str, html: &str) -> Page {
    let dir = std::env::temp_dir().join(format!("veyra-io-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.html"));
    std::fs::write(&path, html).unwrap();
    let mut page = Page::load(&format!("file://{}", path.display()), LoadOptions::default());
    page.pump();
    page.paint();
    page.pump();
    page
}

fn log(page: &mut Page) -> String {
    let v = page.js.eval_script("window.__log.join(' ')").expect("read log");
    page.js.to_string(&v).unwrap()
}

const PAGE: &str = r#"<!doctype html><body style="margin:0">
<div style="height:2000px"></div>
<div id=t style="height:100px">target</div>
<div style="height:2000px"></div>
<script>
window.__log = [];
const io = new IntersectionObserver((entries, obs) => {
  for (const e of entries) {
    window.__log.push((e.isIntersecting ? 'in' : 'out') + ':' + Math.round(e.boundingClientRect.top));
    if (obs !== io) window.__log.push('bad-observer-arg');
  }
});
io.observe(document.getElementById('t'));
</script>"#;

#[test]
fn first_entry_then_one_per_crossing() {
    let mut page = page_with("cross", PAGE);
    assert_eq!(log(&mut page), "out:2000");
    // Scrolling within the out-of-view region delivers nothing new.
    page.set_scroll(Point::new(0.0, 500.0));
    page.pump();
    assert_eq!(log(&mut page), "out:2000");
    // Into view: one `in` entry with a viewport-relative rect.
    page.set_scroll(Point::new(0.0, 1800.0));
    page.pump();
    assert_eq!(log(&mut page), "out:2000 in:200");
    // And out again.
    page.set_scroll(Point::new(0.0, 0.0));
    page.pump();
    assert_eq!(log(&mut page), "out:2000 in:200 out:2000");
}

#[test]
fn unobserve_and_disconnect_stop_delivery() {
    let mut page = page_with("stop", PAGE);
    page.js.eval_script("io.unobserve(document.getElementById('t'))").unwrap();
    page.set_scroll(Point::new(0.0, 1800.0));
    page.pump();
    assert_eq!(log(&mut page), "out:2000");
    page.js.eval_script("io.observe(document.getElementById('t')); io.disconnect()").unwrap();
    page.pump();
    assert_eq!(log(&mut page), "out:2000");
}

#[test]
fn root_margin_and_thresholds_shape_the_crossings() {
    let mut page = page_with(
        "margin",
        r#"<!doctype html><body style="margin:0">
<div style="height:1000px"></div>
<div id=t style="height:100px">target</div>
<div style="height:2000px"></div>
<script>
window.__log = [];
new IntersectionObserver((entries) => {
  for (const e of entries) window.__log.push(e.isIntersecting + ':' + e.intersectionRatio.toFixed(1));
}, { rootMargin: '0px 0px 250px 0px', threshold: [0, 0.5, 1] }).observe(document.getElementById('t'));
</script>"#,
    );
    // The bottom margin extends the 800px root to 1050px: half the target.
    assert_eq!(log(&mut page), "true:0.5");
    page.set_scroll(Point::new(0.0, 100.0));
    page.pump();
    assert_eq!(log(&mut page), "true:0.5 true:1.0");
}

#[test]
fn invalid_threshold_throws() {
    let mut page = page_with("throws", "<p>x</p>");
    let v = page
        .js
        .eval_script("(() => { try { new IntersectionObserver(() => {}, { threshold: 2 }); return 'no' } catch (e) { return e.name } })()")
        .unwrap();
    assert_eq!(page.js.to_string(&v).unwrap(), "RangeError");
}


#[test]
fn resize_observer_reports_each_size_change() {
    let mut page = page_with(
        "resize",
        r#"<!doctype html><body style="margin:0">
<div id=t style="width:200px;height:50px;padding:10px;border:2px solid">x</div>
<script>
window.__log = [];
new ResizeObserver((entries) => {
  for (const e of entries) window.__log.push(e.contentRect.width + 'x' + e.contentRect.height + '/' + e.borderBoxSize[0].inlineSize);
}).observe(document.getElementById('t'));
</script>"#,
    );
    assert_eq!(log(&mut page), "200x50/224");
    page.js.eval_script("document.getElementById('t').style.width = '300px'").unwrap();
    page.pump();
    page.pump();
    assert_eq!(log(&mut page), "200x50/224 300x50/324");
    // A change that keeps the size delivers nothing.
    page.js.eval_script("document.getElementById('t').style.color = 'red'").unwrap();
    page.pump();
    page.pump();
    assert_eq!(log(&mut page), "200x50/224 300x50/324");
}
