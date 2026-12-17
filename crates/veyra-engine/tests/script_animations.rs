//! Script-created Web Animations driving the style and paint pipeline.

use veyra_engine::{LoadOptions, Page};

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("script result is a string")
}

fn nums(s: &str) -> Vec<f64> {
    s.trim_matches(&['[', ']'][..])
        .split(',')
        .map(|x| x.trim().parse().unwrap_or(-1.0))
        .collect()
}

fn box_page(css: &str) -> Page {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        &format!(
            r#"
            (function () {{
                const style = document.createElement('style');
                style.textContent = `{css}`;
                document.head.appendChild(style);
                const p = document.createElement('div');
                p.id = 'p';
                document.body.appendChild(p);
                document.body.getBoundingClientRect();
                return 'ok';
            }})();
            "#
        ),
    );
    page
}

#[test]
fn element_animate_drives_opacity_color_transform_width_layout_and_paint() {
    let mut page = box_page(
        r#"
        #p { position: absolute; left: 0; top: 0; width: 50px; height: 50px;
             background-color: rgb(0, 0, 0); opacity: 1; }
        "#,
    );
    let out = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const anim = p.animate([
                { width: '50px', backgroundColor: 'rgb(0, 0, 0)', transform: 'translateX(0px)', opacity: 1 },
                { width: '150px', backgroundColor: 'rgb(200, 0, 0)', transform: 'translateX(40px)', opacity: 0.5 }
            ], { duration: 240, easing: 'linear', fill: 'forwards' });
            window.__anim = anim;
            const timing = anim.effect.getTiming();
            return JSON.stringify({
                isAnimation: anim instanceof Animation,
                isCSS: anim instanceof CSSAnimation,
                isEffect: anim.effect instanceof KeyframeEffect,
                target: anim.effect.target === p,
                same: p.getAnimations()[0] === anim,
                docHas: document.getAnimations().indexOf(anim) >= 0,
                nameType: typeof anim.animationName,
                state: anim.playState,
                timing: [timing.duration, timing.delay, timing.iterations, timing.direction, timing.fill, timing.easing],
            });
        })();
        "#,
    );
    for expected in [
        r#""isAnimation":true"#,
        r#""isCSS":false"#,
        r#""isEffect":true"#,
        r#""target":true"#,
        r#""same":true"#,
        r#""docHas":true"#,
        r#""nameType":"undefined""#,
        r#""state":"running""#,
        r#""timing":[240,0,1,"normal","forwards","linear"]"#,
    ] {
        assert!(out.contains(expected), "missing {expected}: {out}");
    }
    page.run_event_loop_for(110);
    let mid = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const cs = getComputedStyle(p);
            const r = p.getBoundingClientRect();
            const rgb = cs.backgroundColor.match(/\d+/g).map(Number);
            return JSON.stringify([
                Math.round(parseFloat(cs.width)),
                Math.round(r.width),
                rgb[0],
                Math.round(parseFloat(cs.opacity) * 100),
                Math.round(r.left),
                Math.round(window.__anim.currentTime),
            ]);
        })();
        "#,
    );
    let n = nums(&mid);
    assert!((70.0..=130.0).contains(&n[0]), "mid width computed: {mid}");
    assert!((70.0..=135.0).contains(&n[1]), "mid width reaches layout: {mid}");
    assert!((50.0..=150.0).contains(&n[2]), "mid background color: {mid}");
    assert!((55.0..=95.0).contains(&n[3]), "mid opacity: {mid}");
    assert!(n[4] > 9.0 && n[4] < 35.0, "mid translateX moves the box: {mid}");
    assert!(n[5] > 50.0 && n[5] < 200.0, "currentTime advances: {mid}");
    let mid_px = page.paint().get(25, 25);
    assert!(mid_px.r > 35 && mid_px.r < 170 && mid_px.a > 200, "mid paint: {mid_px:?}");
    page.run_event_loop_for(220);
    let end = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const cs = getComputedStyle(p);
            const r = p.getBoundingClientRect();
            const rgb = cs.backgroundColor.match(/\d+/g).map(Number);
            return JSON.stringify([
                Math.round(parseFloat(cs.width)),
                Math.round(r.width),
                rgb[0],
                Math.round(parseFloat(cs.opacity) * 100),
                Math.round(r.left),
                window.__anim.playState,
                p.getAnimations().length,
            ]);
        })();
        "#,
    );
    assert!(
        end.starts_with(r#"[150,150,200,50,40,"finished",1]"#),
        "final filling animation state: {end}"
    );
    let end_px = page.paint().get(180, 25);
    assert!(end_px.r > 200 && end_px.g > 80 && end_px.g < 180 && end_px.a == 255, "final paint: {end_px:?}");
    let cancelled = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            window.__anim.cancel();
            const cs = getComputedStyle(p);
            const r = p.getBoundingClientRect();
            return JSON.stringify([
                window.__anim.playState,
                window.__anim.currentTime,
                p.getAnimations().length,
                Math.round(parseFloat(cs.width)),
                Math.round(r.width),
                cs.backgroundColor,
                Math.round(parseFloat(cs.opacity) * 100),
                Math.round(r.left),
            ]);
        })();
        "#,
    );
    assert_eq!(
        cancelled,
        r#"["idle",null,0,50,50,"rgb(0, 0, 0)",100,0]"#,
        "cancel restores base style: {cancelled}"
    );
}

#[test]
fn keyframe_offsets_easing_delay_iterations_and_direction() {
    let mut page = box_page(
        r#"
        #p { position: absolute; left: 0; top: 0; width: 40px; height: 20px; opacity: 0.25; }
        "#,
    );
    let out = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const a = p.animate([
                { opacity: 0, offset: 0 },
                { opacity: 1, offset: 0.25 },
                { opacity: 0.2, offset: 1 }
            ], { duration: 400, delay: 100, fill: 'backwards', easing: 'linear' });
            window.__a = a;
            a.pause();
            const read = function (t) {
                a.currentTime = t;
                return Math.round(parseFloat(getComputedStyle(p).opacity) * 100) / 100;
            };
            return JSON.stringify([
                a.playState,
                read(0),
                read(200),
                read(350),
                read(500),
                a.playState,
                p.getAnimations().length,
            ]);
        })();
        "#,
    );
    let v: Vec<&str> = out.trim_matches(&['[', ']'][..]).split(',').collect();
    assert_eq!(v[0], r#""paused""#, "paused state: {out}");
    assert!((0.0..=0.01).contains(&v[1].parse::<f64>().unwrap()), "backwards fill at 0: {out}");
    assert!((0.99..=1.0).contains(&v[2].parse::<f64>().unwrap()), "explicit 0.25 offset: {out}");
    assert!((0.56..=0.64).contains(&v[3].parse::<f64>().unwrap()), "segment interpolation: {out}");
    assert!((0.24..=0.26).contains(&v[4].parse::<f64>().unwrap()), "base style after non-filling end: {out}");
    assert_eq!(v[5], r#""finished""#, "finished state: {out}");
    assert_eq!(v[6], "0", "non-forwards finished animation leaves getAnimations: {out}");

    let out2 = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const a = p.animate([{ opacity: 0 }, { opacity: 1 }],
                { duration: 200, iterations: 4, direction: 'alternate', fill: 'both' });
            a.pause();
            const read = function (t) {
                a.currentTime = t;
                return Math.round(parseFloat(getComputedStyle(p).opacity) * 100) / 100;
            };
            return JSON.stringify([read(50), read(250), read(450), read(800), a.playState]);
        })();
        "#,
    );
    let n = nums(&out2);
    assert!((0.23..=0.27).contains(&n[0]), "first iteration: {out2}");
    assert!((0.73..=0.77).contains(&n[1]), "alternate reverses iteration 1: {out2}");
    assert!((0.23..=0.27).contains(&n[2]), "alternate iteration 2 forward: {out2}");
    assert!(n[3] <= 0.02, "alternate ends at start after 4 iterations: {out2}");

    let out3 = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const a = p.animate([{ opacity: 0 }, { opacity: 1 }],
                { duration: 100, easing: 'ease-in', fill: 'both' });
            a.pause();
            a.currentTime = 50;
            const eased = Math.round(parseFloat(getComputedStyle(p).opacity) * 100) / 100;
            a.effect.updateTiming({ easing: 'linear' });
            const linear = Math.round(parseFloat(getComputedStyle(p).opacity) * 100) / 100;
            a.effect.updateTiming({ duration: 200 });
            const quarter = Math.round(parseFloat(getComputedStyle(p).opacity) * 100) / 100;
            const timing = a.effect.getTiming();
            const computed = a.effect.getComputedTiming();
            return JSON.stringify([eased, linear, quarter, timing.duration, timing.easing, computed.duration, computed.endTime, a.currentTime, a.playState, computed.progress, computed.localTime]);
        })();
        "#,
    );
    let e: Vec<f64> = out3
        .trim_matches(&['[', ']'][..])
        .split(',')
        .map(|s| s.trim().parse().unwrap_or(-1.0))
        .collect();
    assert!(e[0] > 0.15 && e[0] < 0.45, "ease-in at half: {out3}");
    assert!((0.49..=0.51).contains(&e[1]), "updateTiming easing takes effect: {out3}");
    assert!((0.24..=0.26).contains(&e[2]), "updateTiming duration takes effect: {out3}");
    assert_eq!(&e[3..4], &[200.0], "reported duration updated: {out3}");
    assert_eq!(&e[5..7], &[200.0, 200.0], "computed timing updated: {out3}");
}

#[test]
fn new_animation_lifecycle_controls_and_timing_updates() {
    let mut page = box_page(
        r#"
        #p { position: absolute; left: 0; top: 0; width: 40px; height: 20px; opacity: 0.25; }
        "#,
    );
    let out = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const effect = new KeyframeEffect(p, [{ opacity: 0 }, { opacity: 1 }],
                { duration: 200, fill: 'both' });
            const anim = new Animation(effect);
            window.__anim = anim;
            const state0 = [anim instanceof Animation, effect instanceof KeyframeEffect,
                anim.playState, anim.currentTime, anim.effect === effect, p.getAnimations().length];
            anim.play();
            const state1 = [anim.playState, typeof anim.startTime];
            return JSON.stringify({ state0: state0, state1: state1 });
        })();
        "#,
    );
    assert!(
        out.contains(r#""state0":[true,true,"idle",null,true,0]"#),
        "idle constructed animation: {out}"
    );
    assert!(out.contains(r#""state1":["running","number"]"#), "play starts: {out}");
    page.run_event_loop_for(90);
    let run1 = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const a = window.__anim;
            return JSON.stringify([Math.round(a.currentTime), Math.round(parseFloat(getComputedStyle(p).opacity) * 100)]);
        })();
        "#,
    );
    let r1 = nums(&run1);
    assert!(r1[0] > 45.0 && r1[0] < 170.0, "currentTime advances: {run1}");
    assert!(r1[1] > 20.0 && r1[1] < 95.0, "opacity advances: {run1}");
    let paused = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const a = window.__anim;
            a.pause();
            window.__pausedAt = a.currentTime;
            window.__pausedOpacity = getComputedStyle(p).opacity;
            return JSON.stringify([a.playState, a.startTime]);
        })();
        "#,
    );
    assert_eq!(paused, r#"["paused",null]"#, "paused state: {paused}");
    page.run_event_loop_for(90);
    let held = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const a = window.__anim;
            return JSON.stringify([Math.round(a.currentTime) === Math.round(window.__pausedAt),
                getComputedStyle(p).opacity === window.__pausedOpacity]);
        })();
        "#,
    );
    assert_eq!(held, "[true,true]", "pause holds time and style: {held}");
    let after = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const a = window.__anim;
            a.play();
            a.finish();
            const finished = [a.playState, Math.round(a.currentTime), Math.round(parseFloat(getComputedStyle(p).opacity) * 100), p.getAnimations().length];
            a.reverse();
            const rev = [a.playState, a.playbackRate, Math.round(a.currentTime)];
            return JSON.stringify({ finished: finished, rev: rev });
        })();
        "#,
    );
    assert!(after.contains(r#""finished":["finished",200,100,1]"#), "finish holds end: {after}");
    assert!(after.contains(r#""rev":["running",-1,200]"#), "reverse starts from end: {after}");
    page.run_event_loop_for(80);
    let rev = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const a = window.__anim;
            const t = Math.round(a.currentTime);
            const op = Math.round(parseFloat(getComputedStyle(p).opacity) * 100);
            a.cancel();
            const cancelled = [a.playState, a.currentTime, p.getAnimations().length,
                Math.round(parseFloat(getComputedStyle(p).opacity) * 100)];
            a.play();
            const restarted = [a.playState, Math.round(a.currentTime), p.getAnimations().length];
            return JSON.stringify({ t: t, op: op, cancelled: cancelled, restarted: restarted });
        })();
        "#,
    );
    assert!(rev.contains(r#""t":"#) && !rev.contains(r#""t":200"#), "reverse moves back: {rev}");
    assert!(rev.contains(r#""cancelled":["idle",null,0,25]"#), "cancel reverts style: {rev}");
    assert!(rev.contains(r#""restarted":["running",0,1]"#), "play restarts cancelled animation: {rev}");
    let rate = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const a = window.__anim;
            a.pause();
            a.currentTime = 50;
            const at50 = Math.round(parseFloat(getComputedStyle(p).opacity) * 100);
            a.effect.updateTiming({ duration: 400, delay: 100 });
            const at50new = Math.round(parseFloat(getComputedStyle(p).opacity) * 100);
            a.currentTime = 150;
            const quarter = Math.round(parseFloat(getComputedStyle(p).opacity) * 100);
            a.effect.updateTiming({ direction: 'reverse' });
            const reversed = Math.round(parseFloat(getComputedStyle(p).opacity) * 100);
            const computed = a.effect.getComputedTiming();
            const timing = a.effect.getTiming();
            return JSON.stringify([at50, at50new, quarter, reversed,
                timing.duration, timing.delay, timing.direction,
                computed.duration, computed.delay, computed.endTime]);
        })();
        "#,
    );
    let n = nums(&rate);
    assert_eq!(n[0], 25.0, "currentTime setter style: {rate}");
    assert_eq!(n[1], 0.0, "updateTiming delay applies at old currentTime: {rate}");
    assert!((12.0..=14.0).contains(&n[2]), "new duration at 150ms: {rate}");
    assert!((87.0..=89.0).contains(&n[3]), "updateTiming direction reverse: {rate}");
    assert!((n[4] - 400.0).abs() < 0.01 && (n[5] - 100.0).abs() < 0.01, "timing duration/delay: {rate}");
    assert_eq!(n[6], -1.0, "timing direction is non-numeric placeholder: {rate}");
    assert!((n[7] - 400.0).abs() < 0.01 && (n[8] - 100.0).abs() < 0.01 && (n[9] - 500.0).abs() < 0.01, "computed timing updated: {rate}");
    let up = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const a = window.__anim;
            a.currentTime = 0;
            a.effect.updateTiming({ direction: 'normal', duration: 200, delay: 0 });
            a.cancel();
            a.play();
            a.playbackRate = 2;
            window.__t0 = a.currentTime;
            return JSON.stringify([a.playbackRate, a.playState]);
        })();
        "#,
    );
    assert_eq!(up, r#"[2,"running"]"#, "playbackRate setter: {up}");
    page.run_event_loop_for(70);
    let fast = eval(
        &mut page,
        r#"
        (function () {
            const a = window.__anim;
            return JSON.stringify([Math.round(a.currentTime - window.__t0), a.playbackRate]);
        })();
        "#,
    );
    let n = nums(&fast);
    assert!(n[0] > 80.0, "playbackRate=2 advances faster: {fast}");
    let promises = eval(
        &mut page,
        r#"
        (function () {
            const a = window.__anim;
            a.cancel();
            const p1 = a.finished;
            window.__p1Rejected = null;
            p1.catch(function (e) { window.__p1Rejected = e.name; });
            a.play();
            const p2 = a.finished;
            window.__p2Resolved = false;
            p2.then(function () { window.__p2Resolved = true; });
            const different = p1 !== p2;
            a.finish();
            const sameAfterFinish = a.finished === p2;
            return JSON.stringify({ different: different, sameAfterFinish: sameAfterFinish });
        })();
        "#,
    );
    assert_eq!(
        promises,
        r#"{"different":true,"sameAfterFinish":true}"#,
        "restart replaces finished promise: {promises}"
    );
    page.run_event_loop_for(10);
    let resolved = eval(
        &mut page,
        r#"
        JSON.stringify({ rejected: window.__p1Rejected, resolved: window.__p2Resolved })
        "#,
    );
    assert_eq!(
        resolved,
        r#"{"rejected":"AbortError","resolved":true}"#,
        "restarted finished promise settles: {resolved}"
    );
}

#[test]
fn commit_styles_writes_current_animated_values_to_inline_style() {
    let mut page = box_page(
        r#"
        #p { position: absolute; left: 0; top: 0; width: 40px; height: 20px;
             background-color: rgb(0, 0, 0); opacity: 1; }
        "#,
    );
    let out = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const a = p.animate([
                { opacity: 0, width: '40px', backgroundColor: 'rgb(0, 0, 0)', transform: 'translateX(0px)' },
                { opacity: 1, width: '100px', backgroundColor: 'rgb(200, 0, 0)', transform: 'translateX(20px)' }
            ], { duration: 200, fill: 'both' });
            a.pause();
            a.currentTime = 100;
            a.commitStyles();
            const inlineAfter = p.getAttribute('style');
            a.cancel();
            const cs = getComputedStyle(p);
            const r = p.getBoundingClientRect();
            const rgb = cs.backgroundColor.match(/\d+/g).map(Number);
            return JSON.stringify([
                inlineAfter,
                Math.round(parseFloat(cs.opacity) * 100),
                Math.round(parseFloat(cs.width)),
                Math.round(r.width),
                rgb[0],
                Math.round(r.left),
            ]);
        })();
        "#,
    );
    assert!(out.contains("opacity: 0.5;"), "committed opacity inline style: {out}");
    assert!(out.contains("background-color: rgb(100, 0, 0);"), "committed color inline style: {out}");
    assert!(out.contains("width: 70px;"), "committed width inline style: {out}");
    assert!(out.ends_with(r#",50,70,70,100,10]"#), "committed values survive cancel: {out}");
    // Committed inline style is normal style input; a later animation still runs.
    page.run_event_loop_for(50);
    let anim = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const a = p.animate([{ opacity: 0.5 }, { opacity: 0 }], { duration: 100, fill: 'forwards' });
            a.pause();
            a.currentTime = 50;
            return JSON.stringify([Math.round(parseFloat(getComputedStyle(p).opacity) * 100), a.playState]);
        })();
        "#,
    );
    assert_eq!(anim, r#"[25,"paused"]"#, "new animation composes over committed inline style: {anim}");
}

#[test]
fn script_animation_fill_promises_restyle_and_infinite_finish() {
    let mut page = box_page(
        r#"
        #p { position: absolute; left: 0; top: 0; width: 40px; height: 20px; opacity: 1; color: rgb(0, 0, 0); }
        #q { position: absolute; left: 0; top: 40px; width: 40px; height: 20px; opacity: 1; }
        #r { position: absolute; left: 0; top: 80px; width: 40px; height: 20px; opacity: 1; }
        "#,
    );
    eval(
        &mut page,
        r#"
        (function () {
            for (const id of ['q', 'r']) {
                const d = document.createElement('div');
                d.id = id;
                document.body.appendChild(d);
            }
            document.body.getBoundingClientRect();
            return 'ok';
        })();
        "#,
    );
    let out = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const q = document.getElementById('q');
            const r = document.getElementById('r');
            const a = p.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 120, fill: 'forwards' });
            const b = q.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 120 });
            const c = r.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 1000, iterations: Infinity });
            window.__a = a;
            window.__c = c;
            window.__res = null;
            window.__abort = null;
            a.finished.then(function () { window.__res = true; });
            c.finished.catch(function (e) { window.__abort = e.name; });
            let infName = '';
            try { c.finish(); } catch (e) { infName = e.name; }
            return JSON.stringify([a instanceof Animation, b instanceof Animation,
                c instanceof Animation, infName, c.playState]);
        })();
        "#,
    );
    assert_eq!(out, r#"[true,true,true,"InvalidStateError","running"]"#, "infinite finish: {out}");
    page.run_event_loop_for(230);
    let out2 = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const q = document.getElementById('q');
            const r = document.getElementById('r');
            const cs = getComputedStyle(p);
            p.style.color = 'rgb(20, 30, 40)';
            return JSON.stringify({
                resolved: window.__res,
                lenA: p.getAnimations().length,
                sameA: p.getAnimations()[0] === window.__a,
                stateA: window.__a.playState,
                timeA: Math.round(window.__a.currentTime),
                opacityA: cs.opacity,
                lenB: q.getAnimations().length,
                opacityB: getComputedStyle(q).opacity,
                lenC: r.getAnimations().length,
                color: getComputedStyle(p).color,
            });
        })();
        "#,
    );
    for expected in [
        r#""resolved":true"#,
        r#""lenA":1"#,
        r#""sameA":true"#,
        r#""stateA":"finished""#,
        r#""timeA":120"#,
        r#""opacityA":"1""#,
        r#""lenB":0"#,
        r#""opacityB":"1""#,
        r#""color":"rgb(20, 30, 40)""#,
    ] {
        assert!(out2.contains(expected), "missing {expected}: {out2}");
    }
    eval(&mut page, "window.__c.cancel(); 'ok'");
    page.run_event_loop_for(60);
    let out3 = eval(
        &mut page,
        r#"
        (function () {
            const r = document.getElementById('r');
            return JSON.stringify({
                abort: window.__abort,
                state: window.__c.playState,
                time: window.__c.currentTime,
                len: r.getAnimations().length,
            });
        })();
        "#,
    );
    assert!(out3.contains(r#""abort":"AbortError""#), "cancel rejects finished promise: {out3}");
    assert!(out3.contains(r#""state":"idle""#) && out3.contains(r#""time":null"#), "cancel idle state: {out3}");
    assert!(out3.contains(r#""len":0"#), "cancelled animation leaves getAnimations: {out3}");
}

#[test]
fn property_indexed_keyframes_and_multiple_script_animations() {
    let mut page = box_page(
        r#"
        #p { position: absolute; left: 0; top: 0; width: 20px; height: 20px; opacity: 1;
             background-color: rgb(0, 0, 0); }
        "#,
    );
    let out = eval(
        &mut page,
        r#"
        (function () {
            const p = document.getElementById('p');
            const move = p.animate({
                opacity: [0, 1],
                transform: ['translateX(0px)', 'translateX(50px)']
            }, { duration: 200, fill: 'both' });
            const bg = p.animate([
                { backgroundColor: 'rgb(0, 0, 0)' },
                { backgroundColor: 'rgb(100, 0, 0)' }
            ], { duration: 200, fill: 'both' });
            move.pause();
            bg.pause();
            move.currentTime = 100;
            bg.currentTime = 100;
            const cs = getComputedStyle(p);
            const r = p.getBoundingClientRect();
            const rgb = cs.backgroundColor.match(/\d+/g).map(Number);
            return JSON.stringify({
                len: p.getAnimations().length,
                sameMove: p.getAnimations()[0] === move,
                sameBg: p.getAnimations()[1] === bg,
                opacity: Math.round(parseFloat(cs.opacity) * 100),
                left: Math.round(r.left),
                red: rgb[0],
            });
        })();
        "#,
    );
    for expected in [
        r#""len":2"#,
        r#""sameMove":true"#,
        r#""sameBg":true"#,
        r#""opacity":50"#,
        r#""left":25"#,
        r#""red":50"#,
    ] {
        assert!(out.contains(expected), "missing {expected}: {out}");
    }
}


#[test]
fn waapi_composition_matches_wpt_effect_composition_cases() {
    let mut page = box_page("#p { position: absolute; left: 0; top: 0; width: 20px; height: 20px; }");
    let out = eval(
        &mut page,
        r#"
        (function () {
            function make(base) {
                const d = document.createElement('div');
                d.style.width = '20px';
                d.style.height = '20px';
                if (base) d.style.marginLeft = base;
                document.body.appendChild(d);
                return d;
            }
            function atHalf(anims) {
                for (const a of anims) { a.pause(); a.currentTime = 50; }
            }
            const r = {};
            for (const composite of ['add', 'accumulate']) {
                let d = make('10px');
                let a = d.animate({ marginLeft: ['0px', '10px'], composite }, 100);
                a.pause(); a.currentTime = 50;
                r[composite + 'Base'] = getComputedStyle(d).marginLeft;

                d = make('10px');
                a = d.animate([{ marginLeft: '20px', offset: 0.25 }, { marginLeft: '30px', offset: 0.75 }],
                    { duration: 100, composite });
                a.pause(); a.currentTime = 50;
                r[composite + 'Interval'] = getComputedStyle(d).marginLeft;

                d = make();
                const a1 = d.animate({ marginLeft: ['10px', '20px'], composite: 'replace' }, 100);
                const a2 = d.animate({ marginLeft: ['0px', '10px'], composite }, 100);
                atHalf([a1, a2]);
                r[composite + 'Underlying'] = getComputedStyle(d).marginLeft;

                d = make();
                const t1 = d.animate({ transform: 'translateX(100px)' }, { duration: 100, composite: 'replace' });
                const t2 = d.animate({ transform: 'translateY(100px)' }, { duration: 100, composite });
                atHalf([t1, t2]);
                r[composite + 'ImplicitFrom'] = getComputedStyle(d).transform;

                d = make();
                const u1 = d.animate([{ offset: 1, transform: 'translateX(100px)' }], { duration: 100, composite: 'replace' });
                const u2 = d.animate([{ offset: 1, transform: 'translateY(100px)' }], { duration: 100, composite });
                atHalf([u1, u2]);
                r[composite + 'ImplicitTo'] = getComputedStyle(d).transform;

                d = make('10px');
                a = d.animate([{ marginLeft: '10px', composite }, { marginLeft: '30px', composite: 'replace' }], 100);
                a.pause(); a.currentTime = 50;
                r[composite + 'Mixed'] = getComputedStyle(d).marginLeft;

                d = make('10px');
                a = d.animate([{ marginLeft: '10px', composite: 'replace' }, { marginLeft: '20px' }],
                    { duration: 100, composite });
                a.pause(); a.currentTime = 50;
                r[composite + 'Override'] = getComputedStyle(d).marginLeft;

                d = make('10px');
                a = d.animate([{ marginLeft: '10px', composite: 'replace' }, { marginLeft: '20px' }], 100);
                a.effect.composite = composite;
                a.pause(); a.currentTime = 50;
                r[composite + 'Setter'] = getComputedStyle(d).marginLeft;
            }
            let d = make();
            const s1 = d.animate({ marginLeft: ['10px', '20px'], composite: 'replace' }, 100);
            const s2 = d.animate({ marginLeft: ['0px', '10px'], composite: 'add' }, 100);
            const s3 = d.animate({ marginLeft: ['20px', '30px'], composite: 'replace' }, 100);
            const s4 = d.animate({ marginLeft: ['30px', '40px'], composite: 'add' }, 100);
            atHalf([s1, s2, s3, s4]);
            r.stackReplace = getComputedStyle(d).marginLeft;
            return JSON.stringify(r);
        })();
        "#,
    );
    let expected = concat!(
        r#"{"addBase":"15px","addInterval":"35px","addUnderlying":"20px","#,
        r#""addImplicitFrom":"matrix(1, 0, 0, 1, 50, 50)","addImplicitTo":"matrix(1, 0, 0, 1, 50, 50)","#,
        r#""addMixed":"25px","addOverride":"20px","addSetter":"20px","#,
        r#""accumulateBase":"15px","accumulateInterval":"35px","accumulateUnderlying":"20px","#,
        r#""accumulateImplicitFrom":"matrix(1, 0, 0, 1, 50, 50)","accumulateImplicitTo":"matrix(1, 0, 0, 1, 50, 50)","#,
        r#""accumulateMixed":"25px","accumulateOverride":"20px","accumulateSetter":"20px","#,
        r#""stackReplace":"60px"}"#
    );
    assert_eq!(out, expected, "WPT effect composition cases");
}


fn fixture_page(name: &str) -> Page {
    let path = format!(
        "{}/../../tests/fixtures/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut page = Page::load(&format!("file://{path}"), LoadOptions::default());
    page.pump();
    page
}

#[test]
fn waapi_composition_fixture_matches_chromium_expectations() {
    let mut page = fixture_page("waapi-composition.html");
    let out = eval(&mut page, "window.waapiComposition()");
    let expected = concat!(
        r#"{"op":[60,70,80],"opComp":"add","#,
        r#""width":[120,140,160],"#,
        r#""bg":[[100,40,0],[150,60,0],[200,80,0]],"#,
        r#""trAdd":[-20,-10,0],"#,
        r#""trAcc":[10,20,30],"#,
        r#""kf":[70,80,90],"#,
        r#""getters":{"effectComp":"accumulate","keyComps":["add","auto"],"#,
        r#""offsets":[0,1],"easings":["linear","linear"],"values":["0","0.5"]},"#,
        r#""live":[25,50,"add"]}"#
    );
    assert_eq!(out, expected, "WAAPI composition sample values");
}

#[test]
fn waapi_persist_and_replace_state_fixture() {
    let mut page = fixture_page("waapi-replace-state.html");
    let out = eval(&mut page, "window.waapiReplaceState()");
    let expected = concat!(
        r#"{"aInitial":["active",1,true],"#,
        r#""aPersisted":["persisted",0],"#,
        r#""bState":["persisted","active",2,0,1],"#,
        r#""cState":["persisted","active","active",3,0,1,2],"#,
        r#""cDone":["persisted","removed","active",2,25],"#,
        r#""docHas":true}"#
    );
    assert_eq!(out, expected, "Animation.persist/replaceState behavior");
}
