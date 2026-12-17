//! CSS transitions: property interpolation, delays, timing functions,
//! computed values, transition events and frame-loop painting.

use std::time::Duration;
use veyra_engine::{LoadOptions, Page};

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("script result is a string")
}

fn transition_page() -> Page {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        r#"
        (function () {
            const style = document.createElement('style');
            style.textContent = `
              #box {
                width: 100px; height: 40px; opacity: 1;
                background-color: rgb(0, 0, 0);
                transition: opacity 200ms linear 0ms,
                            background-color 300ms linear 50ms,
                            width 200ms linear 0ms;
              }
              #box.go {
                width: 200px; opacity: 0.2;
                background-color: rgb(200, 0, 0);
              }
            `;
            document.head.appendChild(style);
            const box = document.createElement('div');
            box.id = 'box';
            document.body.appendChild(box);
            window.__events = [];
            for (const name of ['transitionrun', 'transitionstart', 'transitionend', 'transitioncancel']) {
                box.addEventListener(name, e => {
                    window.__events.push([name, e.propertyName, e.pseudoElement, Math.round(e.elapsedTime * 1000)]);
                });
            }
            document.body.getBoundingClientRect();
            return 'ok';
        })();
        "#,
    );
    page
}

#[test]
fn transition_interpolates_computed_values_and_advances() {
    let mut page = transition_page();
    let out = eval(
        &mut page,
        r#"
        (function () {
            const box = document.getElementById('box');
            const cs = getComputedStyle(box);
            const before = [cs.opacity, cs.width, cs.backgroundColor, cs.transitionDuration, cs.transitionTimingFunction];
            box.classList.add('go');
            const at0 = [cs.opacity, cs.width, cs.backgroundColor];
            return JSON.stringify([before, at0]);
        })();
        "#,
    );
    assert!(out.contains(r#""1","100px","rgb(0, 0, 0)","0.2s, 0.3s, 0.2s","linear, linear, linear""#), "initial computed values: {out}");
    assert!(out.contains(r#""1","100"#) && out.contains(r#""rgb(0, 0, 0)"]]"#), "transition starts from the old values: {out}");
    page.run_event_loop_for(100);
    let mid = eval(
        &mut page,
        r#"
        (function () {
            const cs = getComputedStyle(document.getElementById('box'));
            const m = cs.backgroundColor.match(/\d+/g).map(Number);
            return JSON.stringify([Math.round(parseFloat(cs.opacity) * 100), Math.round(parseFloat(cs.width)), m[0]]);
        })();
        "#,
    );
    let nums: Vec<f64> = mid
        .trim_matches(&['[', ']'][..])
        .split(',')
        .map(|s| s.trim().parse().unwrap_or(-1.0))
        .collect();
    assert!((54.0..=66.0).contains(&nums[0]), "opacity mid-transition: {mid}");
    assert!((144.0..=156.0).contains(&nums[1]), "width mid-transition: {mid}");
    // delay 50ms + 300ms duration: at 100ms the background is 50/300 of the way.
    assert!((28.0..=42.0).contains(&nums[2]), "background mid-transition: {mid}");
    page.run_event_loop_for(350);
    let out = eval(
        &mut page,
        r#"
        (function () {
            const cs = getComputedStyle(document.getElementById('box'));
            return JSON.stringify([cs.opacity, cs.width, cs.backgroundColor, window.__events]);
        })();
        "#,
    );
    assert!(out.contains(r#""0.2","200px","rgb(200, 0, 0)""#), "final values: {out}");
    for name in ["transitionrun", "transitionstart", "transitionend"] {
        assert!(out.contains(name), "missing {name} event: {out}");
    }
    assert!(out.contains(r#""opacity","",200"#), "transitionend elapsed time: {out}");
    assert!(out.contains(r#""width","",200"#), "width transitionend: {out}");
    assert!(out.contains(r#""background-color","",300"#), "delayed transitionend: {out}");
}

#[test]
fn transition_paints_interpolated_colors_through_the_frame_loop() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        r#"
        (function () {
            const style = document.createElement('style');
            style.textContent = `
              #p { position: absolute; left: 0; top: 0; width: 100px; height: 100px;
                   background-color: rgb(0, 0, 0);
                   transition: background-color 200ms linear; }
              #p.go { background-color: rgb(200, 0, 0); }
            `;
            document.head.appendChild(style);
            const p = document.createElement('div'); p.id = 'p';
            document.body.appendChild(p);
            document.body.getBoundingClientRect();
            p.classList.add('go');
            return 'ok';
        })();
        "#,
    );
    page.run_event_loop_for(100);
    let mid = page.paint().get(20, 20);
    assert!(
        mid.r > 70 && mid.r < 140 && mid.g < 20 && mid.a > 240,
        "painted mid-transition background: {mid:?}"
    );
    page.run_event_loop_for(160);
    let end = page.paint().get(20, 20);
    assert!(
        end.r > 185 && end.g < 20 && end.a > 240,
        "painted final background: {end:?}"
    );
}

#[test]
fn transition_delay_holds_start_value_until_delay_ends() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        r#"
        (function () {
            const style = document.createElement('style');
            style.textContent = `
              #d { width: 50px; opacity: 1; transition: width 100ms linear 200ms; }
              #d.go { width: 150px; }
            `;
            document.head.appendChild(style);
            const d = document.createElement('div'); d.id = 'd';
            document.body.appendChild(d);
            document.body.getBoundingClientRect();
            d.classList.add('go');
            window.__first = getComputedStyle(d).width;
            return 'ok';
        })();
        "#,
    );
    page.run_event_loop_for(100);
    let held = eval(
        &mut page,
        "getComputedStyle(document.getElementById('d')).width",
    );
    assert_eq!(held, "50px", "start value held during delay");
    page.run_event_loop_for(250);
    let done = eval(
        &mut page,
        r#"
        (function () {
            const s = document.createElement('style');
            s.textContent = '#e { width: 10px; transition: width 50ms linear; } #e.go { width: 30px; }';
            document.head.appendChild(s);
            const e = document.createElement('div'); e.id = 'e'; document.body.appendChild(e);
            document.body.getBoundingClientRect();
            return getComputedStyle(document.getElementById('d')).width;
        })();
        "#,
    );
    assert_eq!(done, "150px", "transition completes after delay and duration");
}

#[test]
fn transition_cancels_and_reverses_when_the_target_changes() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        r#"
        (function () {
            const style = document.createElement('style');
            style.textContent = `
              #c { width: 50px; transition: width 100ms cubic-bezier(0, 0, 1, 1); }
              #c.go { width: 150px; }
            `;
            document.head.appendChild(style);
            const c = document.createElement('div'); c.id = 'c';
            document.body.appendChild(c);
            window.__ev = [];
            for (const n of ['transitioncancel', 'transitionend']) {
                c.addEventListener(n, e => window.__ev.push([n, e.propertyName]));
            }
            document.body.getBoundingClientRect();
            c.classList.add('go');
            return getComputedStyle(c).transitionTimingFunction;
        })();
        "#,
    );
    // Move at 30ms, then reverse toward the original width while still running.
    page.run_event_loop_for(30);
    let mid = eval(
        &mut page,
        r#"
        (function () {
            const c = document.getElementById('c');
            c.classList.remove('go');
            return getComputedStyle(c).width;
        })();
        "#,
    );
    let w: f32 = mid.trim_end_matches("px").parse().unwrap_or(0.0);
    assert!(w > 50.0 && w < 150.0, "width mid-reversal: {mid}");
    page.run_event_loop_for(180);
    let out = eval(
        &mut page,
        r#"
        (function () {
            const c = document.getElementById('c');
            const cs = getComputedStyle(c);
            return JSON.stringify([cs.width, cs.transitionTimingFunction, window.__ev]);
        })();
        "#,
    );
    assert!(out.contains(r#""50px","cubic-bezier(0, 0, 1, 1)""#), "reversal timing/final: {out}");
    assert!(out.contains(r#""transitioncancel","width""#), "cancel event: {out}");
}

#[test]
fn transition_timing_functions_and_transform_interpolate() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        r#"
        (function () {
            const style = document.createElement('style');
            style.textContent = `
              #t { opacity: 1; transition: opacity 100ms step-end, transform 100ms linear; }
              #t.go { opacity: 0; transform: translateX(100px); }
            `;
            document.head.appendChild(style);
            const t = document.createElement('div'); t.id = 't';
            document.body.appendChild(t);
            document.body.getBoundingClientRect();
            t.classList.add('go');
            return 'ok';
        })();
        "#,
    );
    page.run_event_loop_for(30);
    let out = eval(
        &mut page,
        r#"
        (function () {
            const cs = getComputedStyle(document.getElementById('t'));
            return JSON.stringify([cs.opacity, cs.transform]);
        })();
        "#,
    );
    assert!(out.starts_with(r#"["1","matrix("#), "step-end holds until end: {out}");
    let matrix = out.split("matrix(").nth(1).unwrap_or("").trim_end_matches(&['"', ']'][..]);
    let tx: f32 = matrix.split(',').nth(4).and_then(|s| s.trim().parse().ok()).unwrap_or(0.0);
    assert!(tx > 5.0 && tx < 95.0, "transform translates mid-transition: {out}");
    std::thread::sleep(Duration::from_millis(100));
    page.pump();
    let end = eval(
        &mut page,
        "getComputedStyle(document.getElementById('t')).opacity",
    );
    assert_eq!(end, "0", "step-end finishes at the target");
}
