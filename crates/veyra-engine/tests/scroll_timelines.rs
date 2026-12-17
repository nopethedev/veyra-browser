//! Scroll-driven CSS animations and script timelines.

use std::path::PathBuf;

use veyra_common::Size;
use veyra_engine::{LoadOptions, Page};

fn load(name: &str, html: &str) -> Page {
    let mut path = PathBuf::from(std::env::temp_dir());
    path.push(format!("veyra-scroll-timeline-{name}.html"));
    std::fs::write(&path, html).expect("fixture");
    let mut page = Page::load(
        &format!("file://{}", path.display()),
        LoadOptions {
            viewport: Size::new(800.0, 600.0),
            ..LoadOptions::default()
        },
    );
    page.pump();
    page
}

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("result is string")
}

#[test]
fn scroll_root_block_animation_progresses_with_scroll() {
    let mut page = load(
        "root-block",
        r#"<!doctype html>
        <style>
          html, body { margin: 0; padding: 0; }
          body { height: 2000px; }
          @keyframes fade { from { opacity: 0.2; background-color: rgb(0, 0, 0); } to { opacity: 1; background-color: rgb(200, 0, 0); } }
          #p { position: absolute; left: 0; top: 0; width: 100px; height: 100px; opacity: 1;
               animation: fade 1s linear both; animation-timeline: scroll(root block); }
        </style>
        <div id="p"></div>
        <script>
        window.sample = function () {
          const cs = getComputedStyle(document.getElementById('p'));
          return [Math.round(parseFloat(cs.opacity) * 100), cs.backgroundColor];
        };
        </script>
        "#,
    );
    let at0 = eval(&mut page, "JSON.stringify(window.sample())");
    assert!(at0.starts_with("[20,"), "scroll 0 starts at first keyframe: {at0}");
    eval(&mut page, "window.scrollTo(0, 700)");
    let at_half = eval(&mut page, "JSON.stringify(window.sample())");
    assert!(
        at_half.starts_with("[60,"),
        "scroll halfway advances timeline: {at_half} ({:?})",
        eval(&mut page, "JSON.stringify([window.scrollY, document.documentElement.scrollHeight, innerHeight])")
    );
    eval(&mut page, "window.scrollTo(0, 2000)");
    let at_end = eval(&mut page, "JSON.stringify(window.sample())");
    assert!(at_end.starts_with("[100,"), "clamped scroll reaches last keyframe: {at_end}");
}

#[test]
fn scroll_root_inline_axis_uses_horizontal_scroll() {
    let mut page = load(
        "root-inline",
        r#"<!doctype html>
        <style>
          html, body { margin: 0; padding: 0; }
          body { width: 2000px; height: 100px; }
          @keyframes fade { from { opacity: 0; } to { opacity: 1; } }
          #p { position: absolute; left: 0; top: 0; width: 20px; height: 20px;
               animation: fade 1s linear both; animation-timeline: scroll(root inline); }
        </style>
        <div id="p"></div>
        <script>
        window.o = function () { return Math.round(parseFloat(getComputedStyle(document.getElementById('p')).opacity) * 100); };
        </script>
        "#,
    );
    assert_eq!(eval(&mut page, "String(window.o())"), "0");
    eval(&mut page, "window.scrollTo(600, 0)");
    let half = eval(&mut page, "String(window.o())");
    assert_eq!(half, "50", "inline x axis halfway");
    eval(&mut page, "window.scrollTo(6000, 0)");
    assert_eq!(eval(&mut page, "String(window.o())"), "100");
}

#[test]
fn view_timeline_cover_and_named_ranges() {
    let mut page = load(
        "view-ranges",
        r#"<!doctype html>
        <style>
          html, body { margin: 0; padding: 0; }
          body { height: 2000px; }
          @keyframes fade { from { opacity: 0; } to { opacity: 1; } }
          #subject { position: absolute; left: 0; top: 800px; width: 100px; height: 100px; }
          #cover { position: absolute; left: 0; top: 0; width: 10px; height: 10px;
                   animation: fade 1s linear both; animation-timeline: view(block); }
          #entry { position: absolute; left: 20px; top: 0; width: 10px; height: 10px;
                   animation: fade 1s linear both; animation-timeline: view(block);
                   animation-range: entry; }
          #exit { position: absolute; left: 40px; top: 0; width: 10px; height: 10px;
                  animation: fade 1s linear both; animation-timeline: view(block);
                  animation-range: exit; }
        </style>
        <div id="subject"></div>
        <div id="cover"></div>
        <div id="entry"></div>
        <div id="exit"></div>
        <script>
        window.o = function (id) { return Math.round(parseFloat(getComputedStyle(document.getElementById(id)).opacity) * 100); };
        </script>
        "#,
    );
    // View timeline on #cover uses #cover as subject, so test the subject itself
    // for range math via a named timeline on #subject.
    let _ = eval(&mut page, "String(window.o('cover'))");
    // Two runs: direct view() on the subject, and ranges relative to it.
    let mut page = load(
        "view-ranges-effect",
        r#"<!doctype html>
        <style>
          html, body { margin: 0; padding: 0; }
          body { height: 2000px; }
          @keyframes fade { from { opacity: 0; } to { opacity: 1; } }
          #subject { position: absolute; left: 0; top: 800px; width: 100px; height: 100px;
                     view-timeline-name: --v; view-timeline-axis: block; }
          #target { position: absolute; left: 0; top: 0; width: 10px; height: 10px;
                    animation: fade 1s linear both; animation-timeline: --v; }
          #entry { position: absolute; left: 20px; top: 0; width: 10px; height: 10px;
                   animation: fade 1s linear both; animation-timeline: --v;
                   animation-range: entry; }
          #exit { position: absolute; left: 40px; top: 0; width: 10px; height: 10px;
                  animation: fade 1s linear both; animation-timeline: --v;
                  animation-range: exit; }
        </style>
        <div id="subject"><div id="target"></div><div id="entry"></div><div id="exit"></div></div>
        <script>
        window.o = function (id) { return Math.round(parseFloat(getComputedStyle(document.getElementById(id)).opacity) * 100); };
        </script>
        "#,
    );
    // cover start 200, cover end 900, len 700. contain: [300, 800].
    eval(&mut page, "window.scrollTo(0, 200)");
    assert_eq!(eval(&mut page, "String(window.o('target'))"), "0", "cover start at scroll 200");
    eval(&mut page, "window.scrollTo(0, 550)");
    assert_eq!(eval(&mut page, "String(window.o('target'))"), "50", "cover midpoint");
    eval(&mut page, "window.scrollTo(0, 900)");
    assert_eq!(eval(&mut page, "String(window.o('target'))"), "100", "cover end");

    // entry: [200, 300]
    eval(&mut page, "window.scrollTo(0, 200)");
    assert_eq!(eval(&mut page, "String(window.o('entry'))"), "0");
    eval(&mut page, "window.scrollTo(0, 250)");
    assert_eq!(eval(&mut page, "String(window.o('entry'))"), "50");
    eval(&mut page, "window.scrollTo(0, 400)");
    assert_eq!(eval(&mut page, "String(window.o('entry'))"), "100", "entry fills forwards");

    // exit: contain end 800 -> 900
    eval(&mut page, "window.scrollTo(0, 800)");
    assert_eq!(eval(&mut page, "String(window.o('exit'))"), "0");
    eval(&mut page, "window.scrollTo(0, 850)");
    assert_eq!(eval(&mut page, "String(window.o('exit'))"), "50");
    eval(&mut page, "window.scrollTo(0, 900)");
    assert_eq!(eval(&mut page, "String(window.o('exit'))"), "100");
}

#[test]
fn view_timeline_inset_and_contain_range() {
    let mut page = load(
        "view-inset",
        r#"<!doctype html>
        <style>
          html, body { margin: 0; padding: 0; }
          body { height: 2000px; }
          @keyframes fade { from { opacity: 0; } to { opacity: 1; } }
          #subject { position: absolute; left: 0; top: 800px; width: 100px; height: 100px;
                     view-timeline-name: --v; view-timeline-axis: block; view-timeline-inset: 100px; }
          #target { position: absolute; left: 0; top: 0; width: 10px; height: 10px;
                    animation: fade 1s linear both; animation-timeline: --v;
                    animation-range: contain; }
        </style>
        <div id="subject"><div id="target"></div></div>
        <script>
        window.o = function () { return Math.round(parseFloat(getComputedStyle(document.getElementById('target')).opacity) * 100); };
        </script>
        "#,
    );
    // inset 100 on both sides: V_eff=400, Oe=O+100, B=800, H=100.
    // cover0 (effective) = 800-400=400; contain_start=min(800, 800+100-400=500)=500;
    // contain_end=800. In actual O: O_eff=O+100 -> contain range O in [400, 700].
    eval(&mut page, "window.scrollTo(0, 400)");
    assert_eq!(eval(&mut page, "String(window.o())"), "0", "contain start with inset");
    eval(&mut page, "window.scrollTo(0, 550)");
    assert_eq!(eval(&mut page, "String(window.o())"), "50", "contain midpoint with inset");
    eval(&mut page, "window.scrollTo(0, 700)");
    assert_eq!(eval(&mut page, "String(window.o())"), "100", "contain end with inset");
}

#[test]
fn named_scroll_timeline_on_nested_scroller() {
    let mut page = load(
        "named-scroll",
        r#"<!doctype html>
        <style>
          html, body { margin: 0; padding: 0; }
          #sc { width: 300px; height: 300px; overflow: auto; scroll-timeline-name: --sc; scroll-timeline-axis: y; }
          #inner { height: 900px; }
          @keyframes fade { from { opacity: 0; } to { opacity: 1; } }
          #target { height: 20px; animation: fade 1s linear both; animation-timeline: --sc; }
        </style>
        <div id="sc"><div id="inner"><div id="target">x</div></div></div>
        <script>
        window.o = function () { return Math.round(parseFloat(getComputedStyle(document.getElementById('target')).opacity) * 100); };
        </script>
        "#,
    );
    let max = eval(&mut page, "(function(){ const s = document.getElementById('sc'); return s.scrollHeight - s.clientHeight; })()");
    assert_eq!(max, "600", "nested scroller max scroll");
    assert_eq!(eval(&mut page, "String(window.o())"), "0");
    eval(&mut page, "document.getElementById('sc').scrollTop = 300");
    let top = eval(&mut page, "String(document.getElementById('sc').scrollTop)");
    assert_eq!(top, "300");
    assert_eq!(eval(&mut page, "String(window.o())"), "50", "named nested scroll timeline midpoint");
    eval(&mut page, "document.getElementById('sc').scrollTo(0, 6000)");
    assert_eq!(eval(&mut page, "String(window.o())"), "100", "named nested scroll timeline clamps");
}

#[test]
fn script_scroll_timeline_and_animation_timeline_object() {
    let mut page = load(
        "script-scroll",
        r#"<!doctype html>
        <style>
          html, body { margin: 0; padding: 0; }
          #sc { width: 300px; height: 300px; overflow: auto; }
          #inner { height: 900px; }
          #target { width: 20px; height: 20px; background-color: rgb(0, 0, 0); }
        </style>
        <div id="sc"><div id="inner"><div id="target"></div></div></div>
        <script>
        window.setup = function () {
          const sc = document.getElementById('sc');
          const target = document.getElementById('target');
          const tl = new ScrollTimeline({ source: sc, axis: 'y' });
          const anim = target.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 1000, fill: 'both', timeline: tl });
          window.anim = anim;
          window.tl = tl;
          window.o = function () { return Math.round(parseFloat(getComputedStyle(target).opacity) * 100); };
          return JSON.stringify({
            tlType: tl instanceof ScrollTimeline,
            animTl: anim.timeline instanceof ScrollTimeline,
            same: anim.timeline === anim.timeline,
            source: anim.timeline.source === sc,
            axis: anim.timeline.axis,
            state: anim.playState,
          });
        };
        </script>
        "#,
    );
    let setup = eval(&mut page, "window.setup()");
    assert_eq!(
        setup,
        r#"{"tlType":true,"animTl":true,"same":true,"source":true,"axis":"y","state":"running"}"#,
        "script ScrollTimeline setup: {setup}"
    );
    assert_eq!(eval(&mut page, "String(window.o())"), "0");
    eval(&mut page, "document.getElementById('sc').scrollTop = 300");
    assert_eq!(eval(&mut page, "String(window.o())"), "50", "script timeline reacts to nested scroll");
    eval(&mut page, "document.getElementById('sc').scrollTop = 600");
    assert_eq!(eval(&mut page, "String(window.o())"), "100");
}

#[test]
fn scroll_timeline_drives_layout_damage_and_paint() {
    let mut page = load(
        "paint-layout",
        r#"<!doctype html>
        <style>
          html, body { margin: 0; padding: 0; background: rgb(255, 255, 255); }
          body { height: 2000px; }
          @keyframes grow {
            from { width: 50px; background-color: rgb(0, 0, 0); }
            to { width: 150px; background-color: rgb(200, 0, 0); }
          }
          #p { position: absolute; left: 0; top: 700px; height: 100px; width: 50px;
               animation: grow 1s linear both; animation-timeline: scroll(root block); }
        </style>
        <div id="p"></div>
        "#,
    );
    page.paint();
    eval(&mut page, "window.scrollTo(0, 700)");
    let width = eval(
        &mut page,
        "String(Math.round(document.getElementById('p').getBoundingClientRect().width))",
    );
    assert_eq!(width, "100", "scroll-bound width flushes through layout");
    let canvas = page.paint();
    let w = canvas.width;
    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let i = (y * w + x) * 4;
        [canvas.pixels[i], canvas.pixels[i + 1], canvas.pixels[i + 2], canvas.pixels[i + 3]]
    };
    let inside = pixel(90, 10);
    assert!(
        (95..=105).contains(&inside[0]) && inside[1] == 0 && inside[2] == 0,
        "midpoint background painted at 100/255 red: {inside:?}"
    );
    let outside = pixel(110, 10);
    assert!(
        outside[0] >= 250 && outside[1] >= 250 && outside[2] >= 250,
        "pixel beyond animated width stays background: {outside:?}"
    );
    eval(&mut page, "window.scrollTo(0, 1400)");
    let width_end = eval(
        &mut page,
        "String(Math.round(document.getElementById('p').getBoundingClientRect().width))",
    );
    assert_eq!(width_end, "150", "end keyframe width after layout");
}

#[test]
fn animation_range_longhands_and_px_ranges() {
    let mut page = load(
        "range-longhands",
        r#"<!doctype html>
        <style>
          html, body { margin: 0; padding: 0; }
          body { height: 2000px; }
          @keyframes fade { from { opacity: 0; } to { opacity: 1; } }
          #subject { position: absolute; left: 0; top: 800px; width: 100px; height: 100px;
                     view-timeline-name: --v; view-timeline-axis: block; }
          #long { position: absolute; left: 0; top: 0; width: 10px; height: 10px;
                  animation: fade 1s linear both; animation-timeline: --v;
                  animation-range-start: entry 50%; animation-range-end: exit 50%; }
          #px { position: absolute; left: 20px; top: 0; width: 10px; height: 10px;
                animation: fade 1s linear both; animation-timeline: --v;
                animation-range: 100px 500px; }
        </style>
        <div id="subject"><div id="long"></div><div id="px"></div></div>
        <script>
        window.o = function (id) { return Math.round(parseFloat(getComputedStyle(document.getElementById(id)).opacity) * 100); };
        </script>
        "#,
    );
    // long: entry 50% (O=250) to exit 50% (O=850)
    eval(&mut page, "window.scrollTo(0, 250)");
    assert_eq!(eval(&mut page, "String(window.o('long'))"), "0");
    eval(&mut page, "window.scrollTo(0, 550)");
    assert_eq!(eval(&mut page, "String(window.o('long'))"), "50");
    eval(&mut page, "window.scrollTo(0, 850)");
    assert_eq!(eval(&mut page, "String(window.o('long'))"), "100");
    // px: 100px (O=300) to 500px (O=700)
    eval(&mut page, "window.scrollTo(0, 300)");
    assert_eq!(eval(&mut page, "String(window.o('px'))"), "0");
    eval(&mut page, "window.scrollTo(0, 500)");
    assert_eq!(eval(&mut page, "String(window.o('px'))"), "50");
    eval(&mut page, "window.scrollTo(0, 700)");
    assert_eq!(eval(&mut page, "String(window.o('px'))"), "100");
}

#[test]
fn nested_inline_axis_and_scroll_self() {
    let mut page = load(
        "nested-inline",
        r#"<!doctype html>
        <style>
          html, body { margin: 0; padding: 0; }
          #sc { width: 300px; height: 100px; overflow: auto; scroll-timeline-name: --h; scroll-timeline-axis: inline; }
          #wide { width: 900px; height: 10px; }
          @keyframes fade { from { opacity: 0; } to { opacity: 1; } }
          #t { width: 10px; height: 10px; animation: fade 1s linear both; animation-timeline: --h; }
          #self { width: 300px; height: 100px; overflow: auto; animation: fade 1s linear both; animation-timeline: scroll(self inline); }
          #selfwide { width: 900px; height: 10px; }
        </style>
        <div id="sc"><div id="wide"><div id="t"></div></div></div>
        <div id="self"><div id="selfwide"></div></div>
        <script>
        window.o = function (id) { return Math.round(parseFloat(getComputedStyle(document.getElementById(id)).opacity) * 100); };
        </script>
        "#,
    );
    eval(&mut page, "document.getElementById('sc').scrollLeft = 300");
    assert_eq!(eval(&mut page, "String(document.getElementById('sc').scrollLeft)"), "300");
    assert_eq!(eval(&mut page, "String(window.o('t'))"), "50", "named horizontal timeline");
    eval(&mut page, "document.getElementById('self').scrollLeft = 300");
    assert_eq!(eval(&mut page, "String(window.o('self'))"), "50", "scroll(self inline) timeline");
}

#[test]
fn script_view_timeline_and_animation_constructor() {
    let mut page = load(
        "script-view",
        r#"<!doctype html>
        <style>
          html, body { margin: 0; padding: 0; }
          body { height: 2000px; }
          #subject { position: absolute; left: 0; top: 800px; width: 100px; height: 100px; }
          #target { width: 10px; height: 10px; }
          #target2 { width: 10px; height: 10px; }
        </style>
        <div id="subject"></div>
        <div id="target"></div>
        <div id="target2"></div>
        <script>
        window.setup = function () {
          const subject = document.getElementById('subject');
          const target = document.getElementById('target');
          const target2 = document.getElementById('target2');
          const vt = new ViewTimeline({ subject: subject, axis: 'block' });
          const a = target.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 1000, fill: 'both', timeline: vt });
          const effect = new KeyframeEffect(target2, [{ opacity: 0 }, { opacity: 1 }], { duration: 1000, fill: 'both' });
          const b = new Animation(effect, vt);
          b.play();
          window.a = a; window.b = b; window.vt = vt;
          return JSON.stringify({
            isView: a.timeline instanceof ViewTimeline,
            isScroll: a.timeline instanceof ScrollTimeline,
            subjectOk: a.timeline.subject === subject,
            axis: a.timeline.axis,
            sameTimeline: b.timeline instanceof ViewTimeline,
            getAnim: target.getAnimations()[0].timeline instanceof ViewTimeline,
            stateB: b.playState,
          });
        };
        window.o = function (id) { return Math.round(parseFloat(getComputedStyle(document.getElementById(id)).opacity) * 100); };
        </script>
        "#,
    );
    let setup = eval(&mut page, "window.setup()");
    assert_eq!(
        setup,
        r#"{"isView":true,"isScroll":true,"subjectOk":true,"axis":"block","sameTimeline":true,"getAnim":true,"stateB":"running"}"#,
        "script ViewTimeline setup: {setup}"
    );
    eval(&mut page, "window.scrollTo(0, 550)");
    assert_eq!(eval(&mut page, "String(window.o('target'))"), "50");
    assert_eq!(eval(&mut page, "String(window.o('target2'))"), "50");
    eval(&mut page, "window.scrollTo(0, 900)");
    assert_eq!(eval(&mut page, "String(window.o('target'))"), "100");
    assert_eq!(eval(&mut page, "String(window.o('target2'))"), "100");
}

#[test]
fn dynamically_inserted_scroll_animation_applies_on_first_style_read() {
    let mut page = load(
        "dynamic-insert",
        r#"<!doctype html>
        <style>html, body { margin: 0; padding: 0; } body { height: 2000px; }</style>
        <div id="target" style="position: absolute; top: 700px; width: 10px; height: 10px;"></div>
        "#,
    );
    let out = eval(
        &mut page,
        r#"
        (function () {
          window.scrollTo(0, 700);
          const style = document.createElement('style');
          style.textContent = '@keyframes fade { from { opacity: 0; } to { opacity: 1; } } #target { animation: fade 1s linear both; animation-timeline: scroll(root block); }';
          document.head.appendChild(style);
          const cs = getComputedStyle(document.getElementById('target'));
          return String(Math.round(parseFloat(cs.opacity) * 100));
        })();
        "#,
    );
    assert_eq!(out, "50", "inserted scroll animation applies on the first style read");
}


#[test]
fn timeline_scope_resolves_sibling_view_and_scroll_timelines() {
    let path = format!(
        "{}/../../tests/fixtures/timeline-scope.html",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut page = Page::load(
        &format!("file://{path}"),
        LoadOptions {
            viewport: Size::new(800.0, 600.0),
            ..LoadOptions::default()
        },
    );
    page.pump();
    let op = |page: &mut Page, id: &str| -> String {
        eval(
            page,
            &format!(
                "String(Math.round(parseFloat(getComputedStyle(document.getElementById('{id}')).opacity) * 100))"
            ),
        )
    };
    assert_eq!(
        eval(&mut page, "getComputedStyle(document.getElementById('scope')).timelineScope"),
        "--view, --scroll",
        "timeline-scope computed value"
    );
    assert_eq!(op(&mut page, "target"), "0", "scoped view timeline starts at 0");
    assert_eq!(op(&mut page, "starget"), "0", "scoped scroll timeline starts at 0");
    eval(&mut page, "document.getElementById('vscroller').scrollTop = 350");
    eval(&mut page, "document.getElementById('sscroller').scrollTop = 400");
    let view_mid = op(&mut page, "target");
    let scroll_mid = op(&mut page, "starget");
    assert_eq!(view_mid, "50", "scoped sibling view timeline midpoint");
    assert_eq!(scroll_mid, "50", "scoped sibling scroll timeline midpoint");
    eval(&mut page, "document.getElementById('vscroller').scrollTop = 600");
    eval(&mut page, "document.getElementById('sscroller').scrollTop = 800");
    assert_eq!(op(&mut page, "target"), "100", "scoped view timeline reaches 100");
    assert_eq!(op(&mut page, "starget"), "100", "scoped scroll timeline reaches 100");
}
