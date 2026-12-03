//! Element metrics (`clientWidth`/`scrollWidth`/...), pseudo-element computed
//! styles and `getAnimations`.

use veyra_engine::{LoadOptions, Page};

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("script result is a string")
}

#[test]
fn client_and_scroll_metrics_match_the_box_model() {
    // `clientWidth` is the padding box (borders and a classic scrollbar
    // excluded); `scrollWidth`/`scrollHeight` cover overflowing descendants.
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            // The built-in new tab page sets `*{box-sizing:border-box}`; these
            // boxes are content-box, so say so explicitly.
            document.body.innerHTML =
                '<div id="pad" style="box-sizing:content-box;width:200px;height:100px;padding:10px;border:5px solid">' +
                '<div style="width:300px;height:200px"></div></div>' +
                '<div id="sc" style="box-sizing:content-box;width:150px;height:80px;overflow-y:scroll;padding:5px">' +
                '<div style="height:400px"></div></div>' +
                '<span id="inl" style="padding:4px;border:2px solid">inline</span>';
            document.body.getBoundingClientRect();
            const pad = document.getElementById('pad');
            const sc = document.getElementById('sc');
            const inl = document.getElementById('inl');
            return JSON.stringify([
                pad.offsetWidth, pad.offsetHeight,
                pad.clientWidth, pad.clientHeight,
                pad.scrollWidth, pad.scrollHeight,
                sc.clientWidth, sc.scrollHeight,
                inl.clientWidth, inl.clientHeight, inl.scrollWidth,
            ]);
        })();
        "#,
    );
    // Chromium's answer for the same markup: overlay scrollbars take no space
    // in the client box, and `scrollHeight` includes the bottom padding.
    assert_eq!(
        out,
        "[230,130,220,120,310,210,160,410,0,0,0]",
        "client/scroll metrics"
    );
}

#[test]
fn computed_style_reads_generated_pseudo_elements() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            const style = document.createElement('style');
            style.textContent =
                '.icon::after{content:"";display:block;position:absolute;width:8px;height:9px}' +
                '.icon::before{content:"x";color:rgb(1, 2, 3)}';
            document.head.appendChild(style);
            const host = document.createElement('div');
            host.className = 'icon';
            host.id = 'host';
            host.style.width = '400px';
            document.body.appendChild(host);
            document.body.getBoundingClientRect();
            const after = getComputedStyle(host, '::after');
            const before = getComputedStyle(host, '::before');
            const plain = document.createElement('div');
            document.body.appendChild(plain);
            const none = getComputedStyle(plain, '::after');
            return JSON.stringify([
                after.width, after.height, after.display, after.position,
                before.color,
                none.width,
                getComputedStyle(host).width,
            ]);
        })();
        "#,
    );
    assert_eq!(
        out,
        r#"["8px","9px","block","absolute","rgb(1, 2, 3)","auto","400px"]"#,
        "pseudo-element computed styles"
    );
}

#[test]
fn get_animations_reports_no_running_animations() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            document.body.innerHTML = '<div id="a" style="width:10px;height:10px"></div>';
            const el = document.getElementById('a');
            return JSON.stringify([
                Array.isArray(el.getAnimations()),
                el.getAnimations().length,
                document.getAnimations().length,
            ]);
        })();
        "#,
    );
    assert_eq!(out, "[true,0,0]");
}
