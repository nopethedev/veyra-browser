//! Geometry reads must use cached boxes when nothing layout-affecting changed,
//! must not flush for paint-only or transform-only style edits, and must still
//! return the new value immediately after every real layout change.

use veyra_engine::{LoadOptions, Page};

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("script result is a string")
}

fn flushes(page: &Page) -> (u64, u64) {
    let s = page.state.borrow();
    (s.flush_layout_calls, s.flush_layout_full)
}

fn setup(page: &mut Page) -> String {
    eval(
        page,
        r#"
        (function () {
          document.body.innerHTML =
            '<div id="sc" style="box-sizing:content-box;width:200px;height:100px;overflow:auto;padding:0">' +
              '<div id="rows">' +
                '<div class="row" style="height:50px"></div>' +
                '<div class="row" style="height:50px"></div>' +
                '<div class="row" style="height:50px"></div>' +
              '</div>' +
              '<div id="wrap"><div id="inner" style="height:30px"></div></div>' +
            '</div>' +
            '<div id="stage" style="position:relative;width:200px;height:80px">' +
              '<div id="mover" style="position:absolute;left:10px;top:10px;width:20px;height:20px"></div>' +
            '</div>' +
            '<div id="tall" style="height:40px"></div>';
          document.body.getBoundingClientRect();
          const sc = document.getElementById('sc');
          const mover = document.getElementById('mover');
          return JSON.stringify({
            scrollHeight: sc.scrollHeight,
            moverX: mover.getBoundingClientRect().x,
            moverW: mover.getBoundingClientRect().width,
            innerY: document.getElementById('inner').getBoundingClientRect().y
          });
        })();
        "#,
    )
}

#[test]
fn cached_and_layout_affecting_geometry_reads_still_flush_immediately() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let initial = setup(&mut page);
    assert_eq!(
        initial,
        r#"{"scrollHeight":180,"moverX":10,"moverW":20,"innerY":150}"#,
        "initial geometry"
    );

    // Four reads in a row after a real childList removal: the first flushes
    // once, the rest reuse the cached boxes.
    let before = flushes(&page);
    let out = eval(
        &mut page,
        r#"
        (function () {
          const sc = document.getElementById('sc');
          const rows = document.getElementById('rows');
          rows.removeChild(rows.lastElementChild);
          const a = sc.scrollHeight;
          const b = sc.scrollHeight;
          const c = sc.offsetHeight;
          const d = sc.clientHeight;
          return JSON.stringify([a, b, c, d]);
        })();
        "#,
    );
    assert_eq!(out, "[130,130,100,100]", "childList removal read");
    let after = flushes(&page);
    assert_eq!(after.0, before.0 + 1, "childList removal flushes once");

    // Subtree detach: removing the wrapper must be visible in the very next
    // read, without a second flush for repeated reads.
    let before = flushes(&page);
    let out = eval(
        &mut page,
        r#"
        (function () {
          const sc = document.getElementById('sc');
          const wrap = document.getElementById('wrap');
          sc.removeChild(wrap);
          const a = sc.scrollHeight;
          const b = sc.scrollHeight;
          sc.appendChild(wrap);
          return JSON.stringify([a, b]);
        })();
        "#,
    );
    assert_eq!(out, "[100,100]", "subtree detach read");
    let after = flushes(&page);
    assert_eq!(after.0, before.0 + 1, "subtree detach flushes once");

    // Reattaching the wrapper is a real layout change too.
    let out = eval(&mut page, "String(document.getElementById('sc').scrollHeight)");
    assert_eq!(out, "130", "reattached wrapper scrollHeight");

    // Ancestor style change: padding on the measured container changes its
    // client and scroll boxes immediately.
    let before = flushes(&page);
    let out = eval(
        &mut page,
        r#"
        (function () {
          const sc = document.getElementById('sc');
          sc.style.paddingTop = '20px';
          return JSON.stringify([sc.scrollHeight, sc.clientHeight, sc.scrollHeight]);
        })();
        "#,
    );
    assert_eq!(out, "[150,120,150]", "ancestor padding read");
    let after = flushes(&page);
    assert_eq!(after.0, before.0 + 1, "ancestor style change flushes once");

    // Paint-only style and class edits need no flush and keep the cached boxes.
    let before = flushes(&page);
    let out = eval(
        &mut page,
        r#"
        (function () {
          const mover = document.getElementById('mover');
          const sc = document.getElementById('sc');
          mover.style.backgroundColor = 'rgb(20, 30, 40)';
          const a = sc.scrollHeight;
          mover.className = 'painted';
          const b = mover.offsetHeight;
          return JSON.stringify([a, b, sc.scrollHeight]);
        })();
        "#,
    );
    assert_eq!(out, "[150,20,150]", "paint-only read");
    assert_eq!(flushes(&page), before, "paint-only edits must not flush");

    // Transform-only edit: getBoundingClientRect of the transformed element
    // reflects the new transform immediately, while unrelated reads stay on
    // the cached path and no flush runs.
    let before = flushes(&page);
    let out = eval(
        &mut page,
        r#"
        (function () {
          const mover = document.getElementById('mover');
          const sc = document.getElementById('sc');
          mover.style.transform = 'translateX(25px)';
          const r = mover.getBoundingClientRect();
          const a = r.x;
          const b = r.width;
          const c = sc.scrollHeight;
          return JSON.stringify([a, b, c]);
        })();
        "#,
    );
    assert_eq!(out, "[35,20,150]", "transform read");
    assert_eq!(flushes(&page), before, "transform-only edit must not flush");

    // A transform plus paint change in one style edit is still transform-only
    // for layout and reports the new rect immediately without flushing.
    let before = flushes(&page);
    let out = eval(
        &mut page,
        r#"
        (function () {
          const mover = document.getElementById('mover');
          mover.style.transform = 'translateX(40px)';
          mover.style.backgroundColor = 'rgb(1, 2, 3)';
          const x = mover.getBoundingClientRect().x;
          return JSON.stringify([x, mover.getBoundingClientRect().x]);
        })();
        "#,
    );
    assert_eq!(out, "[50,50]", "combined transform+paint read");
    assert_eq!(flushes(&page), before, "transform+paint edit must not flush");

    // Immediate read in the same task after a real height change, while a
    // transform change is still pending from the read above.
    let before = flushes(&page);
    let out = eval(
        &mut page,
        r#"
        (function () {
          const tall = document.getElementById('tall');
          tall.style.height = '65px';
          const h = tall.offsetHeight;
          const r = tall.getBoundingClientRect().height;
          return JSON.stringify([h, r]);
        })();
        "#,
    );
    assert_eq!(out, "[65,65]", "same-task height read");
    assert!(flushes(&page).0 > before.0, "real height change must flush");

    // The pending transform must have reached the layout tree as well.
    page.paint();
    let check = page.box_check();
    assert!(check.contains("exact_diff=0"), "layout matches full layout: {check}");
}
