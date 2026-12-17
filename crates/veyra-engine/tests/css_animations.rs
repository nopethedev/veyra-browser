//! CSS `@keyframes` animations: longhands and shorthand, computed values,
//! finite and infinite clocked frames, events, layering and painting.

use veyra_engine::{LoadOptions, Page};

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("script result is a string")
}

fn nums(out: &str) -> Vec<f64> {
    out.trim_matches(&['[', ']'][..])
        .split(',')
        .map(|s| s.trim().parse().unwrap_or(-1.0))
        .collect()
}

#[test]
fn animation_longhands_shorthand_and_multiple_animations_compute() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            const style = document.createElement('style');
            style.textContent = `
              #a { animation: slide 1s ease-in 100ms 2 alternate both running, fade 0.5s linear; }
              #b {
                animation-name: pulse, fade;
                animation-duration: 400ms, 200ms;
                animation-delay: 50ms;
                animation-iteration-count: 3, infinite;
                animation-direction: reverse, alternate-reverse;
                animation-fill-mode: forwards, backwards;
                animation-play-state: paused, running;
                animation-timing-function: steps(4, end), cubic-bezier(0.1, 0.2, 0.3, 0.4);
              }
              @keyframes slide { from { opacity: 0; } to { opacity: 1; } }
              @keyframes fade { from { opacity: 0; } to { opacity: 1; } }
              @keyframes pulse { from { opacity: 0; } to { opacity: 1; } }
            `;
            document.head.appendChild(style);
            document.body.innerHTML = '<div id="a"></div><div id="b"></div>';
            const a = getComputedStyle(document.getElementById('a'));
            const b = getComputedStyle(document.getElementById('b'));
            return JSON.stringify({
                aName: a.animationName,
                aDuration: a.animationDuration,
                aDelay: a.animationDelay,
                aCount: a.animationIterationCount,
                aDirection: a.animationDirection,
                aFill: a.animationFillMode,
                aPlay: a.animationPlayState,
                aTiming: a.animationTimingFunction,
                aShorthand: a.animation,
                bName: b.animationName,
                bDuration: b.animationDuration,
                bDelay: b.animationDelay,
                bCount: b.animationIterationCount,
                bDirection: b.animationDirection,
                bFill: b.animationFillMode,
                bPlay: b.animationPlayState,
                bTiming: b.animationTimingFunction,
            });
        })();
        "#,
    );
    for expected in [
        r#""aName":"slide, fade""#,
        r#""aDuration":"1s, 0.5s""#,
        r#""aDelay":"0.1s, 0s""#,
        r#""aCount":"2, 1""#,
        r#""aDirection":"alternate, normal""#,
        r#""aFill":"both, none""#,
        r#""aPlay":"running, running""#,
        r#""aTiming":"ease-in, linear""#,
        r#""bName":"pulse, fade""#,
        r#""bDuration":"0.4s, 0.2s""#,
        r#""bCount":"3, infinite""#,
        r#""bDirection":"reverse, alternate-reverse""#,
        r#""bFill":"forwards, backwards""#,
        r#""bPlay":"paused, running""#,
        r#""bTiming":"steps(4, jump-end), cubic-bezier(0.1, 0.2, 0.3, 0.4)""#,
    ] {
        assert!(out.contains(expected), "missing {expected}: {out}");
    }
    assert!(out.contains("0.05s"), "delay longhand: {out}");
    assert!(out.contains("slide") && out.contains("fade") && out.contains("1s ease-in"), "shorthand: {out}");
}

#[test]
fn finite_animation_advances_through_keyframes_and_fires_events() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        r#"
        (function () {
            const style = document.createElement('style');
            style.textContent = `
              #box { width: 100px; height: 20px; opacity: 1;
                     animation: fade 400ms linear 100ms 1 normal forwards; }
              @keyframes fade {
                from { opacity: 0.2; }
                50% { opacity: 0.6; }
                to { opacity: 1; }
              }
            `;
            document.head.appendChild(style);
            const box = document.createElement('div');
            box.id = 'box';
            document.body.appendChild(box);
            window.__events = [];
            for (const name of ['animationstart', 'animationiteration', 'animationend', 'animationcancel']) {
                box.addEventListener(name, e => {
                    window.__events.push([name, e.animationName, Math.round(e.elapsedTime * 1000), e.pseudoElement]);
                });
            }
            document.body.getBoundingClientRect();
            return 'ok';
        })();
        "#,
    );
    let start = eval(
        &mut page,
        r#"
        (function () {
            const cs = getComputedStyle(document.getElementById('box'));
            return JSON.stringify([
                Math.round(parseFloat(cs.opacity) * 100),
                cs.animationDuration, cs.animationDelay, cs.animationTimingFunction,
                cs.animationFillMode, cs.animationIterationCount, cs.animationDirection
            ]);
        })();
        "#,
    );
    assert!(start.starts_with("[100,"), "before delay shows base style: {start}");
    assert!(start.contains(r#""0.4s","0.1s","linear","forwards","1","normal""#), "computed longhands: {start}");
    page.run_event_loop_for(50);
    let before = eval(
        &mut page,
        "Math.round(parseFloat(getComputedStyle(document.getElementById('box')).opacity) * 100)",
    );
    assert_eq!(before, "100", "delay holds base style: {before}");
    page.run_event_loop_for(170);
    let mid = eval(
        &mut page,
        "Math.round(parseFloat(getComputedStyle(document.getElementById('box')).opacity) * 100)",
    );
    let mid: f64 = mid.parse().unwrap_or(-1.0);
    assert!((30.0..=58.0).contains(&mid), "mid-keyframe opacity: {mid}");
    page.run_event_loop_for(400);
    let end = eval(
        &mut page,
        r#"
        (function () {
            const box = document.getElementById('box');
            return JSON.stringify([
                Math.round(parseFloat(getComputedStyle(box).opacity) * 100),
                window.__events
            ]);
        })();
        "#,
    );
    assert!(end.starts_with("[100,"), "forwards fill holds final frame: {end}");
    assert!(end.contains(r#"["animationstart","fade",0,""]"#), "animationstart: {end}");
    assert!(end.contains(r#"["animationend","fade",400,""]"#), "animationend elapsedTime: {end}");
    assert!(!end.contains("animationiteration"), "single iteration has no iteration event: {end}");
}

#[test]
fn infinite_animation_pauses_resumes_composes_and_cancels() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        r#"
        (function () {
            const style = document.createElement('style');
            style.textContent = `
              #spin { width: 50px; height: 50px; opacity: 1;
                      background-color: rgb(0, 0, 0);
                      animation: throb 200ms linear infinite alternate,
                                 paint 200ms linear 1 forwards; }
              @keyframes throb {
                from { opacity: 0.2; }
                to { opacity: 1; }
              }
              @keyframes paint {
                from { background-color: rgb(0, 0, 0); }
                to { background-color: rgb(200, 0, 0); }
              }
            `;
            document.head.appendChild(style);
            const el = document.createElement('div');
            el.id = 'spin';
            document.body.appendChild(el);
            window.__spinEvents = [];
            for (const name of ['animationstart', 'animationiteration', 'animationend', 'animationcancel']) {
                el.addEventListener(name, e => {
                    window.__spinEvents.push([name, e.animationName, Math.round(e.elapsedTime * 1000)]);
                });
            }
            return 'ok';
        })();
        "#,
    );
    page.run_event_loop_for(150);
    let mid = eval(
        &mut page,
        r#"
        (function () {
            const cs = getComputedStyle(document.getElementById('spin'));
            const rgb = cs.backgroundColor.match(/\d+/g).map(Number);
            return JSON.stringify([
                Math.round(parseFloat(cs.opacity) * 100),
                rgb[0],
            ]);
        })();
        "#,
    );
    let n = nums(&mid);
    assert!((60.0..=100.0).contains(&n[0]), "throb animated opacity: {mid}");
    assert!((90.0..=210.0).contains(&n[1]), "paint animated background: {mid}");

    let paused = eval(
        &mut page,
        r#"
        (function () {
            const el = document.getElementById('spin');
            el.style.animationPlayState = 'paused';
            return Math.round(parseFloat(getComputedStyle(el).opacity) * 100);
        })();
        "#,
    );
    let paused: f64 = paused.parse().unwrap_or(-1.0);
    page.run_event_loop_for(120);
    let still = eval(
        &mut page,
        "Math.round(parseFloat(getComputedStyle(document.getElementById('spin')).opacity) * 100)",
    );
    let still: f64 = still.parse().unwrap_or(-1.0);
    assert!((paused - still).abs() <= 6.0, "paused value holds: {paused} -> {still}");
    eval(
        &mut page,
        "document.getElementById('spin').style.animationPlayState = 'running'; 'ok'",
    );
    page.run_event_loop_for(260);
    let resumed = eval(
        &mut page,
        r#"
        (function () {
            const el = document.getElementById('spin');
            const cs = getComputedStyle(el);
            return JSON.stringify([
                Math.round(parseFloat(cs.opacity) * 100),
                window.__spinEvents,
            ]);
        })();
        "#,
    );
    assert!(resumed.contains("animationiteration") && resumed.contains("throb"), "iteration events after resume: {resumed}");
    assert!(resumed.contains(r#"["animationend","paint",200]"#), "finite companion ends: {resumed}");

    let cancelled = eval(
        &mut page,
        r#"
        (function () {
            const el = document.getElementById('spin');
            el.style.animationName = 'none';
            getComputedStyle(el).opacity;
            return 'ok';
        })();
        "#,
    );
    assert_eq!(cancelled, "ok");
    page.run_event_loop_for(30);
    let end = eval(
        &mut page,
        r#"
        (function () {
            const el = document.getElementById('spin');
            const cs = getComputedStyle(el);
            const rgb = cs.backgroundColor.match(/\d+/g).map(Number);
            return JSON.stringify([
                Math.round(parseFloat(cs.opacity) * 100),
                rgb[0],
                window.__spinEvents,
            ]);
        })();
        "#,
    );
    assert!(end.starts_with("[100,0,"), "cancel restores base style: {end}");
    assert!(end.contains(r#"["animationcancel","throb""#), "throb cancel event: {end}");
    assert!(end.contains(r#"["animationcancel","paint""#), "paint cancel event: {end}");
}

#[test]
fn animation_frames_update_layout_transform_background_and_paint() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        r#"
        (function () {
            const style = document.createElement('style');
            style.textContent = `
              #p { position: absolute; left: 0; top: 0; width: 50px; height: 50px;
                   background-color: rgb(0, 0, 0);
                   animation: move 240ms linear forwards; }
              @keyframes move {
                0% { width: 50px; background-color: rgb(0, 0, 0); transform: translateX(0px); }
                100% { width: 150px; background-color: rgb(200, 0, 0); transform: translateX(40px); }
              }
            `;
            document.head.appendChild(style);
            const p = document.createElement('div');
            p.id = 'p';
            document.body.appendChild(p);
            document.body.getBoundingClientRect();
            return 'ok';
        })();
        "#,
    );
    page.run_event_loop_for(120);
    let mid_style = eval(
        &mut page,
        r#"
        (function () {
            const el = document.getElementById('p');
            const cs = getComputedStyle(el);
            const r = el.getBoundingClientRect();
            const rgb = cs.backgroundColor.match(/\d+/g).map(Number);
            return JSON.stringify([
                Math.round(parseFloat(cs.width)),
                Math.round(r.width),
                rgb[0],
                r.left,
            ]);
        })();
        "#,
    );
    let n = nums(&mid_style);
    assert!((80.0..=120.0).contains(&n[0]), "mid animation width: {mid_style}");
    assert!((80.0..=130.0).contains(&n[1]), "animated width reaches layout: {mid_style}");
    assert!((50.0..=160.0).contains(&n[2]), "mid background color: {mid_style}");
    assert!(n[3] > 10.0 && n[3] < 32.0, "mid translateX moves the box: {mid_style}");
    let mid_px = page.paint().get(25, 25);
    assert!(mid_px.r > 40 && mid_px.r < 170 && mid_px.a > 240, "painted mid background: {mid_px:?}");

    page.run_event_loop_for(250);
    let end = eval(
        &mut page,
        r#"
        (function () {
            const el = document.getElementById('p');
            const cs = getComputedStyle(el);
            const r = el.getBoundingClientRect();
            const rgb = cs.backgroundColor.match(/\d+/g).map(Number);
            return JSON.stringify([
                Math.round(parseFloat(cs.width)),
                Math.round(r.width),
                rgb[0],
                Math.round(r.left),
            ]);
        })();
        "#,
    );
    let n = nums(&end);
    assert_eq!(&n[..3], &[150.0, 150.0, 200.0], "final animated values: {end}");
    assert!((39.0..=41.0).contains(&n[3]), "final translateX: {end}");
    let end_px = page.paint().get(180, 25);
    assert!(end_px.r > 180 && end_px.g < 20 && end_px.a > 240, "painted final background: {end_px:?}");
}

#[test]
fn css_animation_composition_adds_to_underlying_style() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            document.body.innerHTML = '<div id="p"></div>';
            const p = document.getElementById('p');
            p.style.position = 'absolute';
            p.style.left = '0';
            p.style.top = '0';
            p.style.width = '20px';
            p.style.height = '20px';
            p.style.marginLeft = '10px';
            const style = document.createElement('style');
            style.textContent = `
              @keyframes grow { from { margin-left: 0px; width: 20px; } to { margin-left: 10px; width: 40px; } }
              #p { animation: grow 200ms linear paused both; animation-composition: add; }
            `;
            document.head.appendChild(style);
            p.getBoundingClientRect();
            const anim = p.getAnimations()[0];
            anim.currentTime = 100;
            const cs = getComputedStyle(p);
            return JSON.stringify({
                comp: cs.animationComposition,
                margin: cs.marginLeft,
                width: cs.width,
                count: p.getAnimations().length,
            });
        })();
        "#,
    );
    assert_eq!(
        out,
        r#"{"comp":"add","margin":"15px","width":"50px","count":1}"#,
        "CSS animation-composition add"
    );
}
