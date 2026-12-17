//! Web Animations API objects returned for CSS animations and transitions.

use veyra_engine::{LoadOptions, Page};

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("script result is a string")
}

fn setup(page: &mut Page, css: &str) {
    eval(
        page,
        &format!(
            r#"
            (function () {{
                const style = document.createElement('style');
                style.textContent = `{css}`;
                document.head.appendChild(style);
                const box = document.createElement('div');
                box.id = 'box';
                document.body.appendChild(box);
                const other = document.createElement('div');
                other.id = 'other';
                document.body.appendChild(other);
                document.body.getBoundingClientRect();
                return 'ok';
            }})();
            "#
        ),
    );
}

#[test]
fn waapi_css_animation_objects_expose_live_properties_and_effect() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    setup(
        &mut page,
        r#"
        #box { width: 40px; height: 20px; opacity: 1; animation: fade 400ms linear 100ms 2 alternate both; }
        #other { width: 20px; height: 20px; opacity: 1; animation: spin 1s linear infinite; }
        @keyframes fade { from { opacity: 0.2; } 50% { opacity: 0.6; } to { opacity: 1; } }
        @keyframes spin { from { opacity: 1; } to { opacity: 0.5; } }
        "#,
    );
    let out = eval(
        &mut page,
        r#"
        (function () {
            const box = document.getElementById('box');
            const other = document.getElementById('other');
            const a = box.getAnimations();
            const all = document.getAnimations();
            const anim = a[0];
            const eff = anim.effect;
            const timing = eff.getTiming();
            const computed = eff.getComputedTiming();
            return JSON.stringify({
                elementLen: a.length,
                docLen: all.length,
                sameObject: anim === box.getAnimations()[0],
                isCSSAnimation: anim instanceof CSSAnimation,
                isAnimation: anim instanceof Animation,
                name: anim.animationName,
                state: anim.playState,
                hasTime: typeof anim.currentTime === 'number',
                hasStart: typeof anim.startTime === 'number',
                target: eff.target === box,
                timing: [timing.duration, timing.delay, timing.iterations, timing.direction, timing.fill, timing.easing],
                computed: [computed.duration, computed.delay, computed.endTime, typeof computed.progress, computed.currentIteration],
                otherName: other.getAnimations()[0].animationName,
                otherTarget: other.getAnimations()[0].effect.target === other,
            });
        })();
        "#,
    );
    for expected in [
        r#""elementLen":1"#,
        r#""docLen":2"#,
        r#""sameObject":true"#,
        r#""isCSSAnimation":true"#,
        r#""isAnimation":true"#,
        r#""name":"fade""#,
        r#""state":"running""#,
        r#""hasTime":true"#,
        r#""hasStart":true"#,
        r#""target":true"#,
        r#""timing":[400,100,2,"alternate","both","linear"]"#,
        r#""computed":[400,100,900,"number",0]"#,
        r#""otherName":"spin""#,
        r#""otherTarget":true"#,
    ] {
        assert!(out.contains(expected), "missing {expected}: {out}");
    }
    page.run_event_loop_for(100);
    let mid = eval(
        &mut page,
        r#"
        (function () {
            const anim = document.getElementById('box').getAnimations()[0];
            const cs = getComputedStyle(document.getElementById('box'));
            return JSON.stringify([
                anim.animationName,
                anim.currentTime,
                anim.effect.getComputedTiming().progress,
                Math.round(parseFloat(cs.opacity) * 100),
            ]);
        })();
        "#,
    );
    let parts: Vec<&str> = mid.trim_matches(&['[', ']'][..]).split(',').collect();
    let t: f64 = parts[1].parse().unwrap_or(-1.0);
    let opacity: f64 = parts[3].parse().unwrap_or(-1.0);
    assert!(t > 20.0 && t < 180.0, "currentTime advances: {mid}");
    assert!((10.0..=40.0).contains(&opacity), "animation paints from first keyframe: {mid}");
}

#[test]
fn waapi_methods_pause_play_finish_reverse_cancel_animation() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    setup(
        &mut page,
        r#"
        #box { width: 40px; height: 20px; opacity: 1; animation: fade 300ms linear both; }
        @keyframes fade { from { opacity: 0.2; } to { opacity: 1; } }
        "#,
    );
    let paused = eval(
        &mut page,
        r#"
        (function () {
            const box = document.getElementById('box');
            const anim = box.getAnimations()[0];
            anim.pause();
            return JSON.stringify([anim.playState, typeof anim.currentTime, anim.startTime]);
        })();
        "#,
    );
    assert!(paused.starts_with(r#"["paused","number",null]"#), "pause state: {paused}");
    let t0 = eval(
        &mut page,
        "Math.round(document.getElementById('box').getAnimations()[0].currentTime)",
    );
    page.run_event_loop_for(120);
    let t1 = eval(
        &mut page,
        "Math.round(document.getElementById('box').getAnimations()[0].currentTime)",
    );
    assert_eq!(t0, t1, "paused currentTime holds");
    eval(&mut page, "document.getElementById('box').getAnimations()[0].play(); 'ok'");
    page.run_event_loop_for(80);
    let after_play = eval(
        &mut page,
        r#"
        (function () {
            const a = document.getElementById('box').getAnimations()[0];
            return JSON.stringify([a.playState, Math.round(a.currentTime), typeof a.startTime]);
        })();
        "#,
    );
    assert!(after_play.starts_with(r#"["running","#) && after_play.ends_with(",\"number\"]"), "play resumes: {after_play}");
    let finish = eval(
        &mut page,
        r#"
        (function () {
            const a = document.getElementById('box').getAnimations()[0];
            a.finish();
            const cs = getComputedStyle(document.getElementById('box'));
            return JSON.stringify([a.playState, Math.round(a.currentTime), cs.opacity]);
        })();
        "#,
    );
    assert!(finish.starts_with(r#"["finished",300,"1""#), "finish holds fill frame: {finish}");
    let reversed = eval(
        &mut page,
        r#"
        (function () {
            const a = document.getElementById('box').getAnimations()[0];
            a.reverse();
            return JSON.stringify([a.playState, Math.round(a.currentTime), a.playbackRate]);
        })();
        "#,
    );
    assert!(reversed.starts_with(r#"["running","#) && reversed.ends_with(",-1]"), "reverse flips rate: {reversed}");
    page.run_event_loop_for(120);
    let rev_mid = eval(
        &mut page,
        "Math.round(document.getElementById('box').getAnimations()[0].currentTime)",
    );
    let rev_mid: f64 = rev_mid.parse().unwrap_or(-1.0);
    assert!(rev_mid < 300.0, "reverse moves currentTime back: {rev_mid}");
    let cancelled = eval(
        &mut page,
        r#"
        (function () {
            const box = document.getElementById('box');
            const a = box.getAnimations()[0];
            a.cancel();
            const cs = getComputedStyle(box);
            return JSON.stringify([a.playState, box.getAnimations().length, cs.opacity, a.currentTime]);
        })();
        "#,
    );
    assert_eq!(cancelled, r#"["idle",0,"1",null]"#, "cancel restores base style: {cancelled}");
}

#[test]
fn waapi_css_transition_object_and_controls() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        r#"
        (function () {
            const style = document.createElement('style');
            style.textContent = `
              #box { width: 50px; height: 20px; background-color: rgb(0, 0, 0);
                     transition: background-color 300ms linear 50ms; }
              #box.go { background-color: rgb(200, 0, 0); }
            `;
            document.head.appendChild(style);
            const box = document.createElement('div');
            box.id = 'box';
            document.body.appendChild(box);
            document.body.getBoundingClientRect();
            box.classList.add('go');
            return 'ok';
        })();
        "#,
    );
    let out = eval(
        &mut page,
        r#"
        (function () {
            const box = document.getElementById('box');
            getComputedStyle(box).backgroundColor;
            const list = box.getAnimations();
            const t = list[0];
            const timing = t.effect.getTiming();
            window.__tr = t;
            return JSON.stringify({
                len: list.length,
                isTransition: t instanceof CSSTransition,
                isAnimation: t instanceof Animation,
                prop: t.transitionProperty,
                state: t.playState,
                target: t.effect.target === box,
                timing: [timing.duration, timing.delay, timing.iterations, timing.fill, timing.easing],
                timeType: typeof t.currentTime,
            });
        })();
        "#,
    );
    for expected in [
        r#""len":1"#,
        r#""isTransition":true"#,
        r#""isAnimation":true"#,
        r#""prop":"background-color""#,
        r#""state":"running""#,
        r#""target":true"#,
        r#""timing":[300,50,1,"backwards","linear"]"#,
        r#""timeType":"number""#,
    ] {
        assert!(out.contains(expected), "missing {expected}: {out}");
    }
    let pause = eval(
        &mut page,
        r#"
        (function () {
            const t = window.__tr;
            t.pause();
            return JSON.stringify([t.playState, Math.round(t.currentTime), t.startTime]);
        })();
        "#,
    );
    assert!(pause.starts_with(r#"["paused","#) && pause.ends_with(",null]"), "transition pause: {pause}");
    page.run_event_loop_for(120);
    let paused_mid = eval(
        &mut page,
        r#"
        (function () {
            const t = window.__tr;
            const cs = getComputedStyle(document.getElementById('box'));
            return JSON.stringify([t.playState, Math.round(t.currentTime), cs.backgroundColor]);
        })();
        "#,
    );
    let fixed: Vec<&str> = paused_mid.trim_matches(&['[', ']'][..]).split(",").collect();
    assert!(paused_mid.contains(r#""paused""#), "transition stays paused: {paused_mid}");
    let t_hold: f64 = fixed[1].parse().unwrap_or(-1.0);
    page.run_event_loop_for(100);
    let paused_after = eval(
        &mut page,
        "Math.round(window.__tr.currentTime)",
    );
    let paused_after: f64 = paused_after.parse().unwrap_or(-1.0);
    assert!((t_hold - paused_after).abs() < 2.0, "paused transition time holds: {t_hold} -> {paused_after}");
    eval(&mut page, "window.__tr.play(); 'ok'");
    page.run_event_loop_for(400);
    let done = eval(
        &mut page,
        r#"
        (function () {
            const cs = getComputedStyle(document.getElementById('box'));
            return JSON.stringify([window.__tr.playState, document.getElementById('box').getAnimations().length, cs.backgroundColor]);
        })();
        "#,
    );
    assert!(done.contains(r#"["finished",0,"rgb(200, 0, 0)"]"#), "transition finishes and leaves getAnimations: {done}");
}

#[test]
fn script_created_animations_and_effects_do_not_crash() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            const box = document.createElement('div');
            document.body.appendChild(box);
            const effect = new KeyframeEffect(box, [{ opacity: 0 }, { opacity: 1 }], { duration: 200, fill: 'forwards' });
            const anim = new Animation(effect, document.timeline);
            anim.pause();
            anim.play();
            anim.reverse();
            anim.finish();
            anim.cancel();
            const scripted = box.animate([{ opacity: 0 }, { opacity: 1 }], 200);
            scripted.pause();
            scripted.play();
            scripted.finish();
            const timing = effect.getTiming();
            return JSON.stringify({
                animInstance: anim instanceof Animation,
                effectTarget: effect.target === box,
                duration: timing.duration,
                computedEnd: effect.getComputedTiming().endTime,
                scriptedIsAnimation: scripted instanceof Animation,
                scriptedFinished: scripted.playState,
                noCrash: true,
            });
        })();
        "#,
    );
    for expected in [
        r#""animInstance":true"#,
        r#""effectTarget":true"#,
        r#""duration":200"#,
        r#""computedEnd":200"#,
        r#""scriptedIsAnimation":true"#,
        r#""noCrash":true"#,
    ] {
        assert!(out.contains(expected), "missing {expected}: {out}");
    }
}

#[test]
fn waapi_finished_promise_and_infinite_finish_throw() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    setup(
        &mut page,
        r#"
        #box { width: 40px; height: 20px; opacity: 1; animation: fade 120ms linear; }
        #other { width: 20px; height: 20px; opacity: 1; animation: spin 1s linear infinite; }
        @keyframes fade { from { opacity: 0.2; } to { opacity: 1; } }
        @keyframes spin { from { opacity: 1; } to { opacity: 0.5; } }
        "#,
    );
    let out = eval(
        &mut page,
        r#"
        (function () {
            const box = document.getElementById('box');
            const other = document.getElementById('other');
            const anim = box.getAnimations()[0];
            window.__resolved = null;
            const p1 = anim.finished;
            const p2 = anim.finished;
            window.__samePromise = p1 === p2;
            p1.then(function (a) { window.__resolved = a === anim; });
            const inf = other.getAnimations()[0];
            let name = '';
            try { inf.finish(); } catch (e) { name = e.name; }
            return JSON.stringify({
                same: window.__samePromise,
                infName: name,
                infState: inf.playState,
                infHasTime: typeof inf.currentTime,
            });
        })();
        "#,
    );
    assert!(out.contains(r#""same":true"#), "finished promise cached: {out}");
    assert!(out.contains(r#""infName":"InvalidStateError""#), "infinite finish throws: {out}");
    assert!(out.contains(r#""infState":"running""#), "infinite remains running: {out}");
    page.run_event_loop_for(220);
    let out2 = eval(
        &mut page,
        r#"
        (function () {
            const box = document.getElementById('box');
            return JSON.stringify({
                resolved: window.__resolved,
                remaining: box.getAnimations().length,
                state: window.__anim ? window.__anim.playState : 'unknown',
            });
        })();
        "#,
    );
    assert!(out2.contains(r#""resolved":true"#), "finished promise resolves on natural finish: {out2}");
    assert!(out2.contains(r#""remaining":0"#), "non-filling finished animation leaves getAnimations: {out2}");
}

#[test]
fn waapi_filling_finished_animation_stays_and_cancel_promise_rejects() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    setup(
        &mut page,
        r#"
        #box { width: 40px; height: 20px; opacity: 1; animation: fade 120ms linear forwards; }
        #other { width: 20px; height: 20px; opacity: 1; animation: spin 1s linear infinite; }
        @keyframes fade { from { opacity: 0.2; } to { opacity: 1; } }
        @keyframes spin { from { opacity: 1; } to { opacity: 0.5; } }
        "#,
    );
    let out = eval(
        &mut page,
        r#"
        (function () {
            const box = document.getElementById('box');
            const other = document.getElementById('other');
            const boxAnim = box.getAnimations()[0];
            const otherAnim = other.getAnimations()[0];
            window.__boxAnim = boxAnim;
            window.__otherAnim = otherAnim;
            window.__boxResolved = null;
            window.__otherRejected = null;
            boxAnim.finished.then(function () { window.__boxResolved = true; });
            otherAnim.finished.catch(function (e) { window.__otherRejected = e.name; });
            return 'ok';
        })();
        "#,
    );
    assert_eq!(out, "ok");
    page.run_event_loop_for(250);
    let out2 = eval(
        &mut page,
        r#"
        (function () {
            const box = document.getElementById('box');
            const list = box.getAnimations();
            const a = window.__boxAnim;
            const cs = getComputedStyle(box);
            return JSON.stringify({
                resolved: window.__boxResolved,
                len: list.length,
                same: list[0] === a,
                state: a.playState,
                time: Math.round(a.currentTime),
                opacity: cs.opacity,
            });
        })();
        "#,
    );
    for expected in [
        r#""resolved":true"#,
        r#""len":1"#,
        r#""same":true"#,
        r#""state":"finished""#,
        r#""time":120"#,
        r#""opacity":"1""#,
    ] {
        assert!(out2.contains(expected), "missing {expected}: {out2}");
    }
    eval(&mut page, "window.__otherAnim.cancel(); 'ok'");
    page.run_event_loop_for(60);
    let out3 = eval(
        &mut page,
        r#"
        (function () {
            return JSON.stringify({
                rejected: window.__otherRejected,
                otherLen: document.getElementById('other').getAnimations().length,
                state: window.__otherAnim.playState,
            });
        })();
        "#,
    );
    assert!(out3.contains(r#""rejected":"AbortError""#), "cancel rejects finished promise: {out3}");
    assert!(out3.contains(r#""otherLen":0"#), "cancelled animation leaves getAnimations: {out3}");
    assert!(out3.contains(r#""state":"idle""#), "cancelled animation reports idle: {out3}");
}

#[test]
fn waapi_multiple_animations_same_element_and_css_control_after_pause() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    setup(
        &mut page,
        r#"
        #box { width: 40px; height: 20px; opacity: 1; animation: fade 200ms linear, spin 400ms linear; }
        @keyframes fade { from { opacity: 0.2; } to { opacity: 1; } }
        @keyframes spin { from { opacity: 1; } to { opacity: 0.5; } }
        "#,
    );
    let out = eval(
        &mut page,
        r#"
        (function () {
            const box = document.getElementById('box');
            const list = box.getAnimations();
            list[0].pause();
            return JSON.stringify({
                len: list.length,
                names: list.map(function (a) { return a.animationName; }).join(','),
                firstState: list[0].playState,
                secondState: list[1].playState,
                effectTargets: list.every(function (a) { return a.effect.target === box; }),
            });
        })();
        "#,
    );
    assert!(out.contains(r#""len":2"#), "two animations: {out}");
    assert!(out.contains(r#""names":"fade,spin""#), "animation order/name: {out}");
    assert!(out.contains(r#""firstState":"paused""#), "first paused: {out}");
    assert!(out.contains(r#""secondState":"running""#), "second running: {out}");
    let out2 = eval(
        &mut page,
        r#"
        (function () {
            const box = document.getElementById('box');
            box.style.animationName = 'spin';
            const list = box.getAnimations();
            return JSON.stringify({
                len: list.length,
                name: list[0].animationName,
                state: list[0].playState,
            });
        })();
        "#,
    );
    assert!(out2.contains(r#""len":1"#), "style change removes drop animation: {out2}");
    assert!(out2.contains(r#""name":"spin""#), "remaining animation reflects new CSS: {out2}");
}
