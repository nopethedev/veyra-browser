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
            const quotes = document.createElement('div');
            quotes.className = 'quoted';
            document.body.appendChild(quotes);
            style.textContent +=
                '.quoted::before{content:open-quote}' +
                '.many::before{content:"a" "b"}';
            const many = document.createElement('div');
            many.className = 'many';
            document.body.appendChild(many);
            document.body.getBoundingClientRect();
            const quotesStyle = getComputedStyle(quotes, '::before');
            const manyStyle = getComputedStyle(many, '::before');
            return JSON.stringify([
                after.width, after.height, after.display, after.position,
                before.color,
                none.width,
                getComputedStyle(host).width,
                after.content, before.content, none.content,
                getComputedStyle(host).content,
                getComputedStyle(host, '::marker').content,
                quotesStyle.content, manyStyle.content,
            ]);
        })();
        "#,
    );
    // Chromium serializes `content` as a quoted string, `normal` on an element
    // and on `::marker`, and `none` for a pseudo that generates no box.
    assert_eq!(
        out,
        r#"["8px","9px","block","absolute","rgb(1, 2, 3)","auto","400px","\"\"","\"x\"","none","normal","normal","open-quote","\"ab\""]"#,
        "pseudo-element computed styles"
    );
}

#[test]
fn generated_content_alone_makes_a_line_box() {
    // An icon-only button has no children, only `::before { content: "\f101" }`;
    // that content still occupies a line (Chromium: 19px tall).
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            const style = document.createElement('style');
            style.textContent =
                '#icon::before{content:"E"}' +
                '#empty::before{content:""}' +
                '#none::before{content:"E";display:none}' +
                '#pre::before{content:"E"}';
            document.head.appendChild(style);
            const add = (id, extra) => {
                const el = document.createElement('div');
                el.id = id;
                if (extra) {
                    el.setAttribute('style', extra);
                }
                document.body.appendChild(el);
            };
            add('icon');
            add('empty');
            add('none');
            // `white-space: pre` keeps the space, so the line already exists
            // and generated content joins it instead of adding a second one.
            add('pre', 'white-space:pre');
            document.getElementById('pre').textContent = ' ';
            document.body.getBoundingClientRect();
            const h = (id) => Math.round(document.getElementById(id).getBoundingClientRect().height);
            return JSON.stringify([h('icon'), h('empty'), h('none'), h('pre')]);
        })();
        "#,
    );
    // Chromium: empty `content` and `display: none` generate no line, a text
    // one does (19px), and preserved whitespace still makes just one line.
    assert_eq!(out, "[19,0,0,19]", "generated content line box");
}

#[test]
fn a_stable_scrollbar_gutter_reserves_the_classic_scrollbar() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            const scroller = document.createElement('div');
            scroller.id = 'g';
            scroller.style.cssText =
                'width:300px;overflow-y:auto;scrollbar-gutter:stable';
            scroller.innerHTML = '<div style="height:50px"></div>';
            document.body.appendChild(scroller);
            // `overflow: hidden` is a scroll container too, so it reserves the
            // same strip.
            const hidden = document.createElement('div');
            hidden.style.cssText =
                'width:300px;overflow:hidden;scrollbar-gutter:stable';
            hidden.innerHTML = '<div style="height:50px"></div>';
            document.body.appendChild(hidden);
            document.body.getBoundingClientRect();
            return JSON.stringify([scroller.clientWidth, hidden.clientWidth]);
        })();
        "#,
    );
    // Chromium reserves the 15px classic scrollbar strip inside both scrollers.
    assert_eq!(out, "[285,285]", "scrollbar-gutter: stable");
}

#[test]
fn the_root_client_box_is_the_viewport_and_fixed_boxes_do_not_scroll() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            document.body.style.margin = '0';
            document.body.innerHTML =
                '<div style="height:2000px"></div>' +
                '<div style="position:fixed;top:3000px;left:0;width:10px;height:10px"></div>';
            document.body.getBoundingClientRect();
            const de = document.documentElement;
            return JSON.stringify([
                de.clientWidth, de.clientHeight, de.scrollWidth, de.scrollHeight,
            ]);
        })();
        "#,
    );
    // Chromium: the root element's client box is the 1280x800 viewport even
    // though the page is 2000px tall, and a fixed box positioned below the
    // content does not extend the document's scrollable area.
    assert_eq!(out, "[1280,800,1280,2000]", "root client box and fixed boxes");
}

#[test]
fn an_empty_flex_or_grid_container_still_lays_out_positioned_children() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            document.body.style.margin = '0';
            document.body.innerHTML =
                '<div style="display:flex"><div id="fa" style="position:absolute;top:5px;left:10px;width:20px;height:20px"></div></div>' +
                '<div style="display:grid"><div id="ga" style="position:absolute;top:5px;left:40px;width:20px;height:20px"></div></div>';
            document.body.getBoundingClientRect();
            const rect = (id) => {
                const r = document.getElementById(id).getBoundingClientRect();
                return [r.left, r.top, r.width, r.height];
            };
            return JSON.stringify([rect('fa'), rect('ga')]);
        })();
        "#,
    );
    assert_eq!(out, "[[10,5,20,20],[40,5,20,20]]", "positioned children of empty flex/grid");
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

#[test]
fn auto_table_pins_fixed_columns_and_break_all_does_not_eat_the_table() {
    // The testsite results table: `table { width:100% }`, a 70px result
    // column, and a monospace details column with `word-break: break-all`.
    // Chromium pins the 70px column and gives the remaining width to the
    // auto-width text column; Veyra used to share surplus with the break-all
    // column and squeeze the first column from 770.9px to 398.7px.
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            document.body.innerHTML =
                '<table id="t" style="width:600px;border-collapse:collapse;table-layout:auto">' +
                '<tr><td id="a">Test column</td>' +
                '<td id="b" style="width:70px">Result</td>' +
                '<td id="c" style="word-break:break-all;font-family:monospace">' +
                'a-fairly-long-details-string-without-any-spaces-that-can-break-anywhere' +
                '</td></tr></table>';
            document.body.getBoundingClientRect();
            const w = (id) => document.getElementById(id).getBoundingClientRect().width;
            // Exact pixel widths depend on the fallback font, so assert the
            // distribution policy. For this markup Chromium gives the three
            // columns about 92.6 / 70 / 437.4: the long unbreakable break-all
            // string keeps its preferred width, while the short auto column
            // keeps its own text width. Veyra used to treat break-all as a
            // zero preferred width and hand the first column the surplus.
            return JSON.stringify([
                Math.round(w('b')) === 70,
                w('a') > 80 && w('a') < 105,
                w('c') > 400,
                Math.round(w('a') + w('b') + w('c')) === 600,
            ]);
        })();
        "#,
    );
    assert_eq!(out, "[true,true,true,true]", "table column distribution");
}

#[test]
fn single_line_table_cell_height_matches_the_used_line_box() {
    // Concrete numbers measured from Chromium and Veyra for the same markup:
    // 14px Arial, line-height 21px, padding 6px, 1px bottom border,
    // border-collapse: collapse. Both engines use a 21.000px line box
    // (font ascent 12.995 + descent 3.302, half-leading 2.3515), so the cell
    // is 21 + 6 + 6 + 1 = 34px and offsetHeight/clientHeight are 34/33.
    // Chromium's `th.getBoundingClientRect()` reports 33.5 because a collapsed
    // border snaps the rect to a half pixel, while its offsetHeight is still
    // 34; that is a rect-reporting artifact, not a different used height.
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            document.body.innerHTML =
                '<table style="border-collapse:collapse;width:600px">' +
                '<tbody><tr><td id="c" style="padding:6px 8px;border-bottom:1px solid #111;' +
                'font:14px Arial,sans-serif;line-height:21px"><span id="s">X</span></td>' +
                '<td style="padding:6px 8px;border-bottom:1px solid #111">Y</td></tr></tbody></table>';
            document.body.getBoundingClientRect();
            const c = document.getElementById('c');
            const s = document.getElementById('s');
            const cs = getComputedStyle(c);
            return JSON.stringify({
                cell: Math.round(c.getBoundingClientRect().height * 100) / 100,
                lineBox: Math.round(s.getBoundingClientRect().height * 100) / 100,
                lineHeight: cs.lineHeight,
                padding: cs.paddingTop,
                offset: c.offsetHeight,
                client: c.clientHeight,
            });
        })();
        "#,
    );
    assert_eq!(
        out,
        r#"{"cell":34,"lineBox":16,"lineHeight":"21px","padding":"6px","offset":34,"client":33}"#,
        "single-line cell metrics"
    );
}
