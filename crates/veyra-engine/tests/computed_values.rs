//! Computed-value serialization contracts (Chromium-compatible strings).

use veyra_engine::{LoadOptions, Page};

#[test]
fn color_alpha_uses_shortest_round_trip_form() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    page.js
        .eval_script(
            r#"
            (function () {
                const style = document.createElement('style');
                style.textContent = '.z{color:rgba(0, 0, 0, 0)} .h{color:rgba(0, 0, 0, 0.5)} .o{color:rgb(12, 34, 56)}';
                document.head.appendChild(style);
                for (const cls of ['z', 'h', 'o']) {
                    const div = document.createElement('div');
                    div.className = cls;
                    document.body.appendChild(div);
                }
                return 'ok';
            })();
            "#,
        )
        .expect("computed color setup failed");
    page.run_event_loop_for(50);
    let result = page
        .js
        .eval_script(
            r#"
            (function () {
                const out = {};
                for (const [k, cls] of [['zero', 'z'], ['half', 'h'], ['opaque', 'o']]) {
                    out[k] = getComputedStyle(document.querySelector('.' + cls)).color;
                }
                return JSON.stringify(out);
            })();
            "#,
        )
        .expect("computed color read failed");
    let text = page.js.to_string(&result).expect("result is a string");
    assert_eq!(
        text,
        r#"{"zero":"rgba(0, 0, 0, 0)","half":"rgba(0, 0, 0, 0.5)","opaque":"rgb(12, 34, 56)"}"#
    );
}

#[test]
fn z_index_auto_and_overflow_shorthand_serialize_like_chromium() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    page.js
        .eval_script(
            r#"
            (function () {
                const style = document.createElement('style');
                style.textContent = '.ov{overflow:auto scroll} .vis{overflow:visible} .mix{overflow-y:scroll} .zi{position:relative;z-index:3}';
                document.head.appendChild(style);
                for (const cls of ['ov', 'vis', 'mix', 'zi']) {
                    const div = document.createElement('div');
                    div.className = cls;
                    document.body.appendChild(div);
                }
                return 'ok';
            })();
            "#,
        )
        .expect("serialization setup failed");
    page.run_event_loop_for(50);
    let result = page
        .js
        .eval_script(
            r#"
            (function () {
                return JSON.stringify({
                    defaultZ: getComputedStyle(document.body).zIndex,
                    explicitZ: getComputedStyle(document.querySelector('.zi')).zIndex,
                    twoValue: getComputedStyle(document.querySelector('.ov')).overflow,
                    visible: getComputedStyle(document.querySelector('.vis')).overflow,
                    visibleWithScroll: getComputedStyle(document.querySelector('.mix')).overflow
                });
            })();
            "#,
        )
        .expect("serialization read failed");
    let text = page.js.to_string(&result).expect("result is a string");
    assert_eq!(
        text,
        r#"{"defaultZ":"auto","explicitZ":"3","twoValue":"auto scroll","visible":"visible","visibleWithScroll":"auto scroll"}"#
    );
}
