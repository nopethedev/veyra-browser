//! Computed-value serialization contracts (Chromium-compatible strings).

use veyra_engine::{LoadOptions, Page};

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("script result is a string")
}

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
fn width_and_height_report_the_used_pixels() {
    // Chromium resolves `width`/`height` to the box it laid out, so a script
    // can measure an auto-width container through getComputedStyle. Veyra used
    // to answer "auto" and those scripts parsed NaN.
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            document.body.innerHTML =
                '<div id="host" style="width:400px">' +
                '<div id="auto"></div>' +
                '<div id="bb" style="box-sizing:border-box;width:200px;padding:10px;border:5px solid"></div>' +
                '<span id="inl">x</span>' +
                '<div id="none" style="display:none;width:33px"></div>' +
                '</div>';
            return JSON.stringify([
                getComputedStyle(document.getElementById('auto')).width,
                getComputedStyle(document.getElementById('bb')).width,
                getComputedStyle(document.getElementById('bb')).boxSizing,
                getComputedStyle(document.getElementById('inl')).width,
                getComputedStyle(document.getElementById('none')).width
            ]);
        })();
        "#,
    );
    assert_eq!(out, r#"["400px","200px","border-box","auto","33px"]"#);
}

#[test]
fn border_font_and_cursor_values_serialize_like_chromium() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            const style = document.createElement('style');
            style.textContent =
                '.a{box-sizing:border-box;border:2px dashed rgb(1,2,3);cursor:pointer;font-style:italic;' +
                'text-transform:uppercase;word-spacing:3px;direction:rtl;min-height:20px;max-width:300px}' +
                '.b{border-width:1px 2px 3px 4px;border-style:solid none dashed dotted}' +
                '.f{display:flex}' +
                '.c{line-height:1.5;font-family:\'Some Font\', sans-serif}' +
                '.d{line-height:normal}';
            document.head.appendChild(style);
            for (const cls of ['a', 'b', 'f', 'c', 'd']) {
                const div = document.createElement('div');
                div.className = cls;
                document.body.appendChild(div);
            }
            const item = document.createElement('div');
            document.querySelector('.f').appendChild(item);
            const a = getComputedStyle(document.querySelector('.a'));
            const b = getComputedStyle(document.querySelector('.b'));
            const c = getComputedStyle(document.querySelector('.c'));
            const d = getComputedStyle(document.querySelector('.d'));
            document.body.getBoundingClientRect();
            return JSON.stringify({
                boxSizing: a.boxSizing,
                borderWidth: a.borderWidth,
                borderStyle: a.borderStyle,
                borderColor: a.borderColor,
                border: a.border,
                cursor: a.cursor,
                fontStyle: a.fontStyle,
                textTransform: a.textTransform,
                wordSpacing: a.wordSpacing,
                direction: a.direction,
                minWidth: a.minWidth,
                maxWidth: a.maxWidth,
                minHeight: a.minHeight,
                mixedWidths: b.borderWidth,
                mixedStyles: b.borderStyle,
                mixedColor: b.borderColor,
                flexMinWidth: getComputedStyle(item).minWidth,
                normalLineHeight: d.lineHeight,
                fontFamily: a.fontFamily,
                explicitLineHeight: c.lineHeight,
                quotedFamily: c.fontFamily
            });
        })();
        "#,
    );
    assert_eq!(
        out,
        r#"{"boxSizing":"border-box","borderWidth":"2px","borderStyle":"dashed","borderColor":"rgb(1, 2, 3)","border":"2px dashed rgb(1, 2, 3)","cursor":"pointer","fontStyle":"italic","textTransform":"uppercase","wordSpacing":"3px","direction":"rtl","minWidth":"0px","maxWidth":"300px","minHeight":"20px","mixedWidths":"1px 0px 3px 4px","mixedStyles":"solid none dashed dotted","mixedColor":"rgb(0, 0, 0)","flexMinWidth":"auto","normalLineHeight":"normal","fontFamily":"Arial, \"DejaVu Sans\", sans-serif","explicitLineHeight":"24px","quotedFamily":"\"Some Font\", sans-serif"}"#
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
