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

fn assert_boxes_exact(page: &mut Page, label: &str) {
    page.paint();
    let check = page.box_check();
    assert!(check.contains("exact_diff=0"), "{label}: layout matches full layout: {check}");
}

#[test]
fn block_child_patch_matches_full_layout_and_still_flushes() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let initial = eval(
        &mut page,
        r#"
        (function () {
          const sc = document.getElementById('patch-sc') || document.createElement('div');
          sc.id = 'patch-sc';
          sc.setAttribute('style', 'box-sizing:content-box;width:200px;height:100px;overflow:auto;padding:0');
          document.body.appendChild(sc);
          for (let i = 0; i < 60; i++) {
            const row = document.createElement('div');
            row.className = 'patch-row';
            row.textContent = 'row ' + i;
            row.style.cssText = 'height:24px;line-height:24px';
            sc.appendChild(row);
          }
          window.__patch = {
            sc,
            rows: Array.from(sc.children),
            wrap: document.createElement('div')
          };
          window.__patch.wrap.style.cssText = 'height:24px';
          const first = window.__patch.rows[0];
          sc.replaceChild(window.__patch.wrap, first);
          window.__patch.wrap.appendChild(first);
          document.body.getBoundingClientRect();
          return String(sc.scrollHeight);
        })();
        "#,
    );
    assert_eq!(initial, "1440", "initial 60 rows geometry");
    assert_boxes_exact(&mut page, "initial");

    // ChildList removal: one row removed, immediate scrollHeight read, then
    // reinserted. This is the fast child-list patch path, not a full subtree
    // rebuild, and both states must match a full layout exactly.
    let before = flushes(&page);
    let removed = eval(
        &mut page,
        r#"
        (function () {
          const p = window.__patch;
          const row = p.rows[9];
          p.next = row.nextSibling;
          row.parentNode.removeChild(row);
          p.rows[10].getBoundingClientRect();
          return String(p.sc.scrollHeight);
        })();
        "#,
    );
    assert_eq!(removed, "1416", "childList removal scrollHeight");
    assert_eq!(flushes(&page).0, before.0 + 1, "childList removal still flushes once");
    assert_boxes_exact(&mut page, "childList removal");

    let reinserted = eval(
        &mut page,
        r#"
        (function () {
          const p = window.__patch;
          p.sc.insertBefore(p.rows[9], p.next);
          p.rows[10].getBoundingClientRect();
          return String(p.sc.scrollHeight);
        })();
        "#,
    );
    assert_eq!(reinserted, "1440", "reinserted row scrollHeight");
    assert_eq!(flushes(&page).0, before.0 + 2, "reinsert still flushes once");
    assert_boxes_exact(&mut page, "reinserted row");

    // Subtree detach: the wrapper carries the first row away.
    let before_detach = flushes(&page);
    let detached = eval(
        &mut page,
        r#"
        (function () {
          const p = window.__patch;
          p.sc.removeChild(p.wrap);
          p.rows[10].getBoundingClientRect();
          return String(p.sc.scrollHeight);
        })();
        "#,
    );
    assert_eq!(detached, "1416", "subtree detach scrollHeight");
    assert_eq!(flushes(&page).0, before_detach.0 + 1, "subtree detach still flushes once");
    assert_boxes_exact(&mut page, "subtree detach");

    let reattached = eval(
        &mut page,
        r#"
        (function () {
          const p = window.__patch;
          p.rows[0].parentNode.removeChild(p.rows[0]);
          p.wrap.appendChild(p.rows[0]);
          p.sc.insertBefore(p.wrap, p.rows[1]);
          p.rows[10].getBoundingClientRect();
          return String(p.sc.scrollHeight);
        })();
        "#,
    );
    assert_eq!(reattached, "1440", "reattached wrapper scrollHeight");
    assert_boxes_exact(&mut page, "reattached wrapper");

    // Max-case flush: 59 dirty fixed-height roots in one task, matching the
    // live max-59-roots flush. Only the 59 changed rows are laid out; the rest
    // of the container mirrors stay reused and must still be exact.
    let before_many = flushes(&page);
    let many = eval(
        &mut page,
        r#"
        (function () {
          const p = window.__patch;
          for (let k = 1; k <= 59; k++) p.rows[k].style.height = '31px';
          return String(p.sc.scrollHeight);
        })();
        "#,
    );
    // 59 rows grew by 7px each from 1440.
    assert_eq!(many, "1853", "59-row height change scrollHeight");
    assert_eq!(flushes(&page).0, before_many.0 + 1, "59-row change still flushes once");
    assert_boxes_exact(&mut page, "59-row height change");

    let restored = eval(
        &mut page,
        r#"
        (function () {
          const p = window.__patch;
          for (let k = 1; k <= 59; k++) p.rows[k].style.height = '24px';
          return String(p.sc.scrollHeight);
        })();
        "#,
    );
    assert_eq!(restored, "1440", "restored row heights");
    assert_boxes_exact(&mut page, "restored row heights");

    // Ancestor style change: still flushes immediately and matches full layout.
    let before_pad = flushes(&page);
    let padded = eval(
        &mut page,
        r#"
        (function () {
          const p = window.__patch;
          p.sc.style.paddingTop = '10px';
          return JSON.stringify([p.sc.scrollHeight, p.sc.clientHeight]);
        })();
        "#,
    );
    assert_eq!(padded, "[1450,110]", "ancestor padding read");
    assert_eq!(flushes(&page).0, before_pad.0 + 1, "ancestor style change still flushes once");
    assert_boxes_exact(&mut page, "ancestor padding");

    // Transform-only change: new rect immediately, no layout flush.
    let before_tx = flushes(&page);
    let moved = eval(
        &mut page,
        r#"
        (function () {
          const sc = window.__patch.sc;
          const mover = document.createElement('div');
          mover.id = 'patch-mover';
          mover.style.cssText = 'position:absolute;left:10px;top:10px;width:20px;height:20px;transform:translateX(5px)';
          document.body.appendChild(mover);
          const a = sc.scrollHeight;
          mover.style.transform = 'translateX(25px)';
          const x = mover.getBoundingClientRect().x;
          return JSON.stringify([a, x]);
        })();
        "#,
    );
    assert_eq!(moved, "[1450,35]", "transform read");
    // One flush for adding the mover after the padding state; the transform
    // edit itself must not flush.
    let after_tx = flushes(&page).0;
    assert!(after_tx <= before_tx.0 + 1, "transform edit must not add a flush");
    let again = eval(&mut page, "String(document.getElementById('patch-mover').getBoundingClientRect().x)");
    assert_eq!(again, "35", "transform read stays on cached boxes");
    assert_eq!(flushes(&page).0, after_tx, "repeated transform read does not flush");
    assert_boxes_exact(&mut page, "transform");

    // Same-task immediate real height change after the pending transform.
    let before_tall = flushes(&page);
    let tall = eval(
        &mut page,
        r#"
        (function () {
          const row = window.__patch.rows[1];
          row.style.height = '40px';
          const h = row.offsetHeight;
          const r = row.getBoundingClientRect().height;
          return JSON.stringify([h, r]);
        })();
        "#,
    );
    assert_eq!(tall, "[40,40]", "same-task height read");
    assert_eq!(flushes(&page).0, before_tall.0 + 1, "same-task height change still flushes");
    assert_boxes_exact(&mut page, "same-task height change");
}

#[test]
fn r153_padding_width_fast_paths_exact_and_hard_cases_still_full_flush() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let initial = eval(
        &mut page,
        r#"
        (function () {
          let rows = '';
          for (let i = 0; i < 40; i++) rows += '<div class="big-row" style="height:10px"></div>';
          document.body.innerHTML =
            '<div id="pad" style="box-sizing:border-box;width:200px;height:100px;padding:0;line-height:20px">' +
              '<div id="c1" style="height:30px"></div>' +
              '<div id="c2" style="height:30px"></div>' +
            '</div>' +
            '<div id="small" style="position:relative;width:120px;height:60px;margin-top:4px;line-height:20px">' +
              '<div id="m" style="position:absolute;left:5px;top:5px;width:20px;height:20px"></div>' +
            '</div>' +
            '<div id="big" style="width:200px">' + rows + '</div>' +
            '<div id="cx" style="box-sizing:content-box;width:100px;height:50px;padding:0"></div>';
          const r = (id) => document.getElementById(id).getBoundingClientRect();
          window.__r153 = { c2: r('c2').y, m: r('m').y };
          document.body.getBoundingClientRect();
          return JSON.stringify({ padH: r('pad').height, smallW: r('small').width, cxH: r('cx').height });
        })();
        "#,
    );
    assert_eq!(initial, r#"{"padH":100,"smallW":120,"cxH":50}"#, "r153 initial");
    assert_boxes_exact(&mut page, "r153 initial");

    // Vertical padding-only change on a fixed border-box block: incremental
    // path, following child moves by the padding delta, outer box unchanged.
    let before = flushes(&page);
    let pad_out = eval(
        &mut page,
        r#"
        (function () {
          const pad = document.getElementById('pad');
          pad.style.paddingTop = '14px';
          const r = pad.getBoundingClientRect();
          return JSON.stringify({
            h: r.height,
            ch: pad.clientHeight,
            dy: document.getElementById('c2').getBoundingClientRect().y - window.__r153.c2
          });
        })();
        "#,
    );
    assert_eq!(pad_out, r#"{"h":100,"ch":100,"dy":14}"#, "r153 vertical padding read");
    assert_eq!(flushes(&page).0, before.0 + 1, "r153 vertical padding flushes once");
    assert_eq!(flushes(&page).1, before.1, "r153 vertical padding stays incremental");
    assert_boxes_exact(&mut page, "r153 vertical padding");

    // Width-only change on a small fixed-height block: incremental path.
    let before_w = flushes(&page);
    let small_out = eval(
        &mut page,
        r#"
        (function () {
          const small = document.getElementById('small');
          small.style.width = '140px';
          const m = document.getElementById('m').getBoundingClientRect();
          return JSON.stringify({
            w: small.getBoundingClientRect().width,
            mh: m.height
          });
        })();
        "#,
    );
    assert_eq!(small_out, r#"{"w":140,"mh":20}"#, "r153 small width read");
    assert_eq!(flushes(&page).0, before_w.0 + 1, "r153 small width flushes once");
    assert_eq!(flushes(&page).1, before_w.1, "r153 small width stays incremental");
    assert_boxes_exact(&mut page, "r153 small width");

    // Horizontal padding changes the content width: must still take the full
    // layout pass.
    let before_h = flushes(&page);
    let hp = eval(
        &mut page,
        r#"
        (function () {
          const pad = document.getElementById('pad');
          pad.style.paddingLeft = '10px';
          return String(pad.getBoundingClientRect().height);
        })();
        "#,
    );
    assert_eq!(hp, "100", "r153 horizontal padding box");
    assert_eq!(flushes(&page).0, before_h.0 + 1, "r153 horizontal padding flushes once");
    assert_eq!(flushes(&page).1, before_h.1, "r154 horizontal border-box padding stays incremental");
    assert_boxes_exact(&mut page, "r153 horizontal padding");

    // Content-box vertical padding changes the outer height: full pass.
    let before_cx = flushes(&page);
    let cx = eval(
        &mut page,
        r#"
        (function () {
          const cx = document.getElementById('cx');
          cx.style.paddingTop = '8px';
          return String(cx.getBoundingClientRect().height);
        })();
        "#,
    );
    assert_eq!(cx, "58", "r153 content-box padding height");
    assert_eq!(flushes(&page).1, before_cx.1 + 1, "r153 content-box padding takes the full pass");
    assert_boxes_exact(&mut page, "r153 content-box padding");

    // Width change on a large subtree (40 rows): full pass.
    let before_big = flushes(&page);
    let big = eval(
        &mut page,
        r#"
        (function () {
          const big = document.getElementById('big');
          big.style.width = '240px';
          const rows = big.children;
          return JSON.stringify({
            w: big.getBoundingClientRect().width,
            lastW: rows[rows.length - 1].getBoundingClientRect().width
          });
        })();
        "#,
    );
    assert_eq!(big, r#"{"w":240,"lastW":240}"#, "r153 wide block read");
    assert_eq!(flushes(&page).1, before_big.1 + 1, "r153 large width change takes the full pass");
    assert_boxes_exact(&mut page, "r153 large width change");

    // Width and padding change together on the small block: full pass.
    let before_combo = flushes(&page);
    let combo = eval(
        &mut page,
        r#"
        (function () {
          const small = document.getElementById('small');
          small.style.width = '150px';
          small.style.paddingTop = '2px';
          return String(small.getBoundingClientRect().width);
        })();
        "#,
    );
    assert_eq!(combo, "150", "r153 combined width and padding");
    assert_eq!(flushes(&page).1, before_combo.1 + 1, "r153 combined change takes the full pass");
    assert_boxes_exact(&mut page, "r153 combined change");
}

#[test]
fn r153_changed_child_still_forces_block_patch_rebuild() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let initial = eval(
        &mut page,
        r#"
        (function () {
          const sc = document.createElement('div');
          sc.id = 'r153-sc';
          sc.setAttribute('style', 'box-sizing:border-box;width:200px;height:100px;overflow:auto;padding:0');
          document.body.appendChild(sc);
          for (let i = 0; i < 20; i++) {
            const row = document.createElement('div');
            row.textContent = 'row ' + i;
            row.style.cssText = 'height:20px;line-height:20px';
            sc.appendChild(row);
          }
          window.__r153sc = sc;
          document.body.getBoundingClientRect();
          return String(sc.scrollHeight);
        })();
        "#,
    );
    assert_eq!(initial, "400", "r153 changed-child initial");
    assert_boxes_exact(&mut page, "r153 changed-child initial");

    let before = flushes(&page);
    let laid_before = page.state.borrow().flush_boxes_laid;
    let out = eval(
        &mut page,
        r#"
        (function () {
          const sc = window.__r153sc;
          sc.children[7].style.height = '32px';
          return String(sc.scrollHeight);
        })();
        "#,
    );
    assert_eq!(out, "412", "r153 changed child scrollHeight");
    assert_eq!(flushes(&page).0, before.0 + 1, "r153 changed child flushes once");
    assert_eq!(flushes(&page).1, before.1, "r153 changed child stays incremental");
    assert!(
        page.state.borrow().flush_boxes_laid > laid_before,
        "a changed child must lay out at least one fresh box"
    );
    assert_boxes_exact(&mut page, "r153 changed child");
}

#[test]
fn r154_quick_childlist_reads_are_exact_and_hard_containers_still_flush() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let initial = eval(
        &mut page,
        r#"
        (function () {
          document.body.innerHTML =
            '<div id="qs" style="box-sizing:border-box;width:200px;height:100px;overflow-y:auto">' +
              '<div class="qr" style="height:20px"></div>' +
              '<div class="qr" style="height:20px"></div>' +
              '<div class="qr" style="height:20px"></div>' +
            '</div>' +
            '<div id="qs-target" style="height:10px"></div>' +
            '<div id="qwrap" style="height:200px">' +
              '<div id="qauto" style="width:200px">' +
                '<div class="qr" style="height:20px"></div>' +
                '<div class="qr" style="height:20px"></div>' +
                '<div class="qr" style="height:20px"></div>' +
              '</div>' +
            '</div>';
          window.__q = { sc: document.getElementById('qs'), auto: document.getElementById('qauto'), target: document.getElementById('qs-target') };
          return JSON.stringify([window.__q.sc.scrollHeight, window.__q.auto.offsetHeight, window.__q.target.getBoundingClientRect().y]);
        })();
        "#,
    );
    assert_eq!(initial, "[100,60,100]", "r154 quick initial");
    assert_boxes_exact(&mut page, "r154 quick initial");
    let target_y = eval(&mut page, "String(window.__q.target.getBoundingClientRect().y)");

    // Removing a fixed-height child and reading the fixed-size clipping
    // container's scroll/box metrics and a sibling rect must be exact without
    // a flush; the pending childList edit stays queued.
    let before = flushes(&page);
    let removed = eval(
        &mut page,
        r#"
        (function () {
          const q = window.__q;
          q.row = q.sc.children[1];
          q.next = q.row.nextSibling;
          q.sc.removeChild(q.row);
          const r = q.target.getBoundingClientRect();
          return JSON.stringify([q.sc.scrollHeight, q.sc.offsetHeight, q.sc.clientHeight, r.y]);
        })();
        "#,
    );
    assert_eq!(removed, format!("[100,100,100,{target_y}]"), "r154 remove read");
    assert_eq!(flushes(&page), before, "fixed clipping container removal stays on cached read path");

    let reinserted = eval(
        &mut page,
        r#"
        (function () {
          const q = window.__q;
          q.sc.insertBefore(q.row, q.next);
          return String(q.sc.scrollHeight);
        })();
        "#,
    );
    assert_eq!(reinserted, "100", "r154 reinsert read");
    assert_eq!(flushes(&page), before, "reinsert read stays on cached read path");

    // Reading a box inside the container must still flush before answering.
    let child_y = eval(&mut page, "String(window.__q.sc.children[1].getBoundingClientRect().y)");
    assert!(flushes(&page).0 > before.0, "descendant read must flush");
    assert_eq!(child_y, "20", "child y after reinsert");
    assert_boxes_exact(&mut page, "r154 after quick reinsert");

    // An auto-height container cannot use the quick childList path: removing a
    // row changes its height and must flush before the read.
    let before_auto = flushes(&page);
    let auto_out = eval(
        &mut page,
        r#"
        (function () {
          const q = window.__q;
          q.auto.removeChild(q.auto.lastElementChild);
          return JSON.stringify([q.auto.offsetHeight, q.auto.getBoundingClientRect().height]);
        })();
        "#,
    );
    assert_eq!(auto_out, "[40,40]", "auto-height removal read");
    assert_eq!(flushes(&page).0, before_auto.0 + 1, "auto-height container must flush");
    assert_boxes_exact(&mut page, "r154 auto-height removal");
}

#[test]
fn r154_auto_height_width_fast_path_and_height_change_full_fallback() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let initial = eval(
        &mut page,
        r#"
        (function () {
          document.body.innerHTML =
            '<div id="aw" style="width:200px;line-height:20px">wide text</div>';
          const aw = document.getElementById('aw');
          window.__aw = aw;
          const r = aw.getBoundingClientRect();
          return JSON.stringify([r.width, r.height]);
        })();
        "#,
    );
    assert_eq!(initial, r#"[200,20]"#, "auto-height initial");
    assert_boxes_exact(&mut page, "auto-height initial");

    // Width-only change with the same measured height is an incremental
    // reflow of the small block, not a full flush.
    let before = flushes(&page);
    let same_h = eval(
        &mut page,
        r#"
        (function () {
          const aw = window.__aw;
          aw.style.width = '220px';
          const r = aw.getBoundingClientRect();
          return JSON.stringify([r.width, r.height]);
        })();
        "#,
    );
    assert_eq!(same_h, r#"[220,20]"#, "auto-height same-height width read");
    assert_eq!(flushes(&page).0, before.0 + 1, "auto-height unchanged width change flushes once");
    assert_eq!(flushes(&page).1, before.1, "auto-height unchanged width change stays incremental");
    assert_boxes_exact(&mut page, "auto-height same-height width change");

    // Width change that wraps the text and changes the height cannot be
    // accepted by the cache; it must take the full layout pass.
    let before_wrap = flushes(&page);
    let wrapped = eval(
        &mut page,
        r#"
        (function () {
          const aw = window.__aw;
          aw.style.width = '24px';
          const r = aw.getBoundingClientRect();
          return JSON.stringify([r.width, r.height]);
        })();
        "#,
    );
    assert_eq!(wrapped, r#"[24,40]"#, "auto-height wrapped width read");
    assert_eq!(flushes(&page).1, before_wrap.1 + 1, "auto-height height change takes the full pass");
    assert_boxes_exact(&mut page, "auto-height wrapped width change");
}

#[test]
fn r154_horizontal_padding_fast_path_and_hard_cases_still_full() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let initial = eval(
        &mut page,
        r#"
        (function () {
          document.body.innerHTML =
            '<div id="hp" style="box-sizing:border-box;width:200px;height:100px;padding:0">' +
              '<div id="hpc" style="height:20px"></div>' +
            '</div>' +
            '<div id="hcx" style="box-sizing:content-box;width:100px;height:40px;padding:0"></div>';
          const c = document.getElementById('hpc').getBoundingClientRect();
          return JSON.stringify([c.x, c.width, document.getElementById('hcx').getBoundingClientRect().width]);
        })();
        "#,
    );
    assert_eq!(initial, r#"[0,200,100]"#, "horizontal padding initial");
    assert_boxes_exact(&mut page, "horizontal padding initial");

    // Horizontal padding-only on a fixed border-box block: content width and
    // child x/width change, but the outer box does not, so it reflows in place.
    let before = flushes(&page);
    let hp = eval(
        &mut page,
        r#"
        (function () {
          const hp = document.getElementById('hp');
          hp.style.paddingLeft = '10px';
          const c = document.getElementById('hpc').getBoundingClientRect();
          const p = hp.getBoundingClientRect();
          return JSON.stringify([p.width, p.height, c.x, c.width]);
        })();
        "#,
    );
    assert_eq!(hp, r#"[200,100,10,190]"#, "horizontal border-box padding read");
    assert_eq!(flushes(&page).0, before.0 + 1, "horizontal border-box padding flushes once");
    assert_eq!(flushes(&page).1, before.1, "horizontal border-box padding stays incremental");
    assert_boxes_exact(&mut page, "horizontal border-box padding");

    // Combined horizontal and vertical border-box padding is outside the
    // one-axis fast path; it must take the full pass.
    let before_both = flushes(&page);
    let both = eval(
        &mut page,
        r#"
        (function () {
          const hp = document.getElementById('hp');
          hp.style.paddingLeft = '12px';
          hp.style.paddingTop = '6px';
          return String(document.getElementById('hpc').getBoundingClientRect().y);
        })();
        "#,
    );
    assert!(both == "6", "combined padding child y: {both}");
    assert_eq!(flushes(&page).1, before_both.1 + 1, "combined padding takes the full pass");
    assert_boxes_exact(&mut page, "combined padding");

    // Content-box horizontal padding changes the outer width: full pass.
    let before_cx = flushes(&page);
    let cx = eval(
        &mut page,
        r#"
        (function () {
          const cx = document.getElementById('hcx');
          cx.style.paddingLeft = '10px';
          return String(cx.getBoundingClientRect().width);
        })();
        "#,
    );
    assert_eq!(cx, "110", "content-box horizontal padding width");
    assert_eq!(flushes(&page).1, before_cx.1 + 1, "content-box horizontal padding takes the full pass");
    assert_boxes_exact(&mut page, "content-box horizontal padding");
}

#[test]
fn r154_transform_cache_boxes_stay_exact_across_patch_and_padding() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let initial = eval(
        &mut page,
        r#"
        (function () {
          document.body.innerHTML =
            '<div id="tx" style="box-sizing:border-box;width:200px;height:120px;padding:0">' +
              '<div id="txa" style="height:20px;transform:translateX(7px)"></div>' +
              '<div id="txb" style="height:20px"></div>' +
              '<div id="txc" style="height:20px;transform:translate(3px, 4px)"></div>' +
            '</div>';
          const a = document.getElementById('txa').getBoundingClientRect();
          const c = document.getElementById('txc').getBoundingClientRect();
          window.__tx = { a: [a.x, a.y, a.width, a.height], c: [c.x, c.y, c.width, c.height] };
          return JSON.stringify([a.x, a.y, c.x, c.y]);
        })();
        "#,
    );
    assert_eq!(initial, "[7,0,3,44]", "transform cache initial");
    assert_boxes_exact(&mut page, "transform cache initial");

    // Vertical padding-only patch shifts the children; the cached transform
    // boxes must shift with them and keep their exact transform offsets.
    let before = flushes(&page);
    let padded = eval(
        &mut page,
        r#"
        (function () {
          const tx = document.getElementById('tx');
          tx.style.paddingTop = '5px';
          const a = document.getElementById('txa').getBoundingClientRect();
          const c = document.getElementById('txc').getBoundingClientRect();
          const again = document.getElementById('txa').getBoundingClientRect();
          return JSON.stringify([a.x, a.y, c.x, c.y, again.x, again.y]);
        })();
        "#,
    );
    assert_eq!(padded, "[7,5,3,49,7,5]", "transform cache after padding");
    assert!(flushes(&page).0 > before.0, "padding change flushes");
    assert_boxes_exact(&mut page, "transform cache after padding");

    // ChildList change in the same container also keeps every transformed
    // cached box exact after the incremental flush.
    let before_child = flushes(&page);
    let removed = eval(
        &mut page,
        r#"
        (function () {
          const tx = document.getElementById('tx');
          tx.removeChild(document.getElementById('txb'));
          const a = document.getElementById('txa').getBoundingClientRect();
          const c = document.getElementById('txc').getBoundingClientRect();
          return JSON.stringify([a.x, a.y, c.x, c.y]);
        })();
        "#,
    );
    assert_eq!(removed, "[7,5,3,29]", "transform cache after child removal");
    assert!(flushes(&page).0 > before_child.0, "child removal flushes");
    assert_boxes_exact(&mut page, "transform cache after child removal");
}

#[test]
fn r155_auto_height_ancestor_shrink_matches_full_layout() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let initial = eval(
        &mut page,
        r#"
        (function () {
          document.body.innerHTML =
            '<div id="ao" style="width:200px">' +
              '<div id="aa" style="width:200px;line-height:20px">' +
                '<div class="ar" style="height:20px"></div>' +
                '<div class="ar" style="height:20px"></div>' +
                '<div class="ar" style="height:20px"></div>' +
              '</div>' +
              '<div id="abelow" style="height:740px"></div>' +
            '</div>';
          window.__ao = { auto: document.getElementById('aa'), below: document.getElementById('abelow') };
          document.body.getBoundingClientRect();
          const ao = document.getElementById('ao').getBoundingClientRect();
          const below = window.__ao.below.getBoundingClientRect();
          return JSON.stringify({ outerH: ao.height, belowY: below.y });
        })();
        "#,
    );
    assert_eq!(initial, r#"{"outerH":800,"belowY":60}"#, "r155 auto ancestor initial");
    assert_boxes_exact(&mut page, "r155 auto ancestor initial");

    // Remove one row from the auto-height block. Its height shrinks by 20px,
    // which shrinks the auto-height ancestors above and moves the tall block
    // below the viewport up. The incremental path must not leave stale
    // ancestor boxes; it must fall back to a full pass when the shrink would
    // change the read.
    let before = flushes(&page);
    let out = eval(
        &mut page,
        r#"
        (function () {
          const a = window.__ao;
          a.auto.removeChild(a.auto.lastElementChild);
          const ao = document.getElementById('ao').getBoundingClientRect();
          const body = document.body.getBoundingClientRect();
          const below = a.below.getBoundingClientRect();
          return JSON.stringify({
            outerH: ao.height,
            bodyH: body.height,
            belowY: below.y,
            scrollH: document.documentElement.scrollHeight
          });
        })();
        "#,
    );
    assert_eq!(
        out,
        r#"{"outerH":780,"bodyH":800,"belowY":40,"scrollH":800}"#,
        "r155 auto ancestor shrink read"
    );
    assert!(flushes(&page).0 > before.0, "auto ancestor shrink flushes");
    assert_boxes_exact(&mut page, "r155 auto ancestor shrink");
}

#[test]
fn r155_shared_child_and_text_mirror_entries_are_not_copied() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let initial = eval(
        &mut page,
        r#"
        (function () {
          const sc = document.createElement('div');
          sc.id = 'r155-sc';
          sc.setAttribute('style', 'box-sizing:border-box;width:200px;height:100px;overflow:auto;padding:0');
          document.body.appendChild(sc);
          for (let i = 0; i < 80; i++) {
            const row = document.createElement('div');
            row.textContent = 'row ' + i;
            row.style.cssText = 'height:20px;line-height:20px';
            sc.appendChild(row);
          }
          window.__r155sc = sc;
          document.body.getBoundingClientRect();
          return String(sc.scrollHeight);
        })();
        "#,
    );
    assert_eq!(initial, "1600", "r155 shared mirror initial");

    // ChildList removal and padding change reuse the unchanged children and
    // their text runs; no shared mirror entry may be copied. A descendant
    // rect read forces the real incremental flush (scrollHeight alone uses
    // the r154 quick childList read path).
    veyra_layout::layout::reset_mirror_copy_counters();
    let removed = eval(
        &mut page,
        r#"
        (function () {
          const sc = window.__r155sc;
          sc.children[10].remove();
          sc.children[0].getBoundingClientRect();
          return String(sc.scrollHeight);
        })();
        "#,
    );
    assert_eq!(removed, "1580", "r155 shared mirror removal scrollHeight");
    assert_eq!(
        veyra_layout::layout::mirror_box_copy_count(),
        0,
        "unchanged child mirror boxes must be shared, not copied"
    );
    assert_eq!(
        veyra_layout::layout::mirror_text_copy_count(),
        0,
        "unchanged text runs must be shared, not copied"
    );

    veyra_layout::layout::reset_mirror_copy_counters();
    let padded = eval(
        &mut page,
        r#"
        (function () {
          const sc = window.__r155sc;
          sc.style.paddingTop = '6px';
          return String(sc.scrollHeight);
        })();
        "#,
    );
    assert_eq!(padded, "1586", "r155 shared mirror padding scrollHeight");
    assert_eq!(
        veyra_layout::layout::mirror_box_copy_count(),
        0,
        "padding patch must share unchanged child mirror boxes"
    );
    assert_eq!(
        veyra_layout::layout::mirror_text_copy_count(),
        0,
        "padding patch must share unchanged text runs"
    );
    assert_boxes_exact(&mut page, "r155 shared mirror removal and padding");
}

#[test]
fn r156_parent_patch_checks_changed_child_and_shares_untouched_styles() {
    use veyra_layout::layout::{
        reset_mirror_copy_counters, style_comparison_count, style_snapshot_count,
    };

    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let initial = eval(
        &mut page,
        r#"
        (() => {
          const sc = document.createElement('div');
          sc.style.cssText = 'box-sizing:border-box;width:200px;height:100px;overflow:auto';
          document.body.appendChild(sc);
          for (let i = 0; i < 40; i++) {
            const row = document.createElement('div');
            row.style.cssText = 'height:20px;line-height:20px';
            row.textContent = 'row ' + i;
            sc.appendChild(row);
          }
          window.sc156 = sc;
          document.body.getBoundingClientRect();
          return String(sc.scrollHeight);
        })()
        "#,
    );
    assert_eq!(initial, "800");

    // The parent subsumes the dirty child in the root list. A patch must
    // still notice the new style, including when the height changes back.
    for (padding, height, expected) in [(6, 32, "[32,818]"), (2, 20, "[20,802]")] {
        let before = flushes(&page);
        reset_mirror_copy_counters();
        let measured = eval(
            &mut page,
            &format!(
                r#"
                (() => {{
                  const sc = window.sc156;
                  const row = sc.children[7];
                  row.style.height = '{height}px';
                  sc.style.paddingTop = '{padding}px';
                  return JSON.stringify([row.getBoundingClientRect().height, sc.scrollHeight]);
                }})()
                "#,
            ),
        );
        assert_eq!(measured, expected);
        assert_eq!(flushes(&page), (before.0 + 1, before.1));
        assert_eq!(style_snapshot_count(), 1, "only the changed row is fresh");
        assert_eq!(style_comparison_count(), 1, "siblings keep their style handles");
    }
    assert_boxes_exact(&mut page, "r156 changed row under dirty parent");
}

#[test]
fn r156_geometry_reads_preserve_painted_text_for_damage() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        r#"
        document.body.innerHTML = '<div id="label" style="width:160px;height:40px;font:20px monospace">111</div>';
        "ready"
        "#,
    );
    let initial = page.paint().pixels.clone();
    let painted = page.state.borrow().text_owner_sigs.clone();
    assert!(!painted.is_empty());
    let before = flushes(&page);
    for text in ["222", "333"] {
        let width = eval(
            &mut page,
            &format!(
                r#"
                (() => {{
                  const label = document.getElementById('label');
                  label.textContent = '{text}';
                  return String(label.getBoundingClientRect().width);
                }})()
                "#,
            ),
        );
        assert_eq!(width, "160");
        assert_eq!(page.state.borrow().text_owner_sigs, painted);
    }
    assert_eq!(flushes(&page).0, before.0 + 2);
    let updated = page.paint().pixels.clone();
    assert_ne!(page.state.borrow().text_owner_sigs, painted);
    assert!(updated != initial, "the label should have repainted");
    page.invalidate_paint();
    assert!(updated == page.paint().pixels, "text damage missed pixels");
}

#[test]
fn r156_repeated_inline_write_keeps_snapshots_scoped_to_pending_changes() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let initial = eval(
        &mut page,
        r#"
        (() => {
          const sc = document.createElement('div');
          sc.style.height = '100px';
          sc.style.overflow = 'auto';
          sc.style.paddingTop = '6px';
          document.body.appendChild(sc);
          for (let i = 0; i < 40; i++) {
            const row = document.createElement('div');
            row.style.height = '20px';
            sc.appendChild(row);
          }
          window.sc156 = sc;
          document.body.getBoundingClientRect();
          return String(sc.scrollHeight);
        })()
        "#,
    );
    assert_eq!(initial, "806");
    let before = page.state.borrow().restyle_snapshots;
    let measured = eval(
        &mut page,
        r#"
        (() => {
          const sc = window.sc156;
          sc.children[7].style.height = '32px';
          sc.style.paddingTop = '6px';
          return String(sc.scrollHeight);
        })()
        "#,
    );
    assert_eq!(measured, "818");
    assert_eq!(page.state.borrow().restyle_snapshots - before, 1);

    // The second assignment must not clear the first one's invalidation.
    let updated = eval(
        &mut page,
        r#"
        window.sc156.style.paddingTop = '8px';
        window.sc156.style.paddingTop = '8px';
        String(window.sc156.scrollHeight)
        "#,
    );
    assert_eq!(updated, "820");
    assert_boxes_exact(&mut page, "r156 pending child and parent changes");
}

#[test]
fn r156_reinsertion_and_repeated_style_writes_keep_transforms_current() {
    // Ticks 228 and 292 measure the transformed sibling after a reinsert
    // and repeated inline writes. Losing the pending style check makes the
    // next three reads in each sequence use the preceding transform.
    let fixture = concat!(
        "file://",
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/geometry_reads_bench.html"
    );
    let mut page = Page::load(
        fixture,
        LoadOptions {
            viewport: veyra_common::Size::new(1024.0, 768.0),
            scripts: true,
            ..LoadOptions::default()
        },
    );
    let measured = eval(
        &mut page,
        "JSON.stringify([window.__geom_result.reads, window.__geom_result.checksum])",
    );
    // r181: ticks 44 and 404 are block patches that run right after a
    // pending transform; incremental finish now refreshes the pending
    // transform, so #mover x is 21 (was stale 22) and 26 (was stale 27).
    assert_eq!(measured, "[5400,345824525]");
    assert!(page.take_errors().is_empty());
}

#[test]
fn r159_fixed_height_row_and_absolute_child_width_use_fast_patch() {
    let fixture = concat!(
        "file://",
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/geometry_reads_bench.html"
    );
    veyra_layout::layout::reset_mirror_copy_counters();
    let mut page = Page::load(
        fixture,
        LoadOptions {
            viewport: veyra_common::Size::new(1024.0, 768.0),
            scripts: true,
            ..LoadOptions::default()
        },
    );
    let out = eval(
        &mut page,
        r#"
        (() => {
          const sc = document.getElementById('sc');
          const row = sc.children[70];
          const stage = document.getElementById('stage');
          const target = document.getElementById('target');
          const before = sc.scrollHeight;
          row.style.height = '32px';
          const after = sc.scrollHeight;
          stage.style.width = '700px';
          const rb = row.getBoundingClientRect();
          const sb = stage.getBoundingClientRect();
          const tb = target.getBoundingClientRect();
          return JSON.stringify([after - before, rb.height, sb.width, tb.x, tb.width]);
        })();
        "#,
    );
    assert_eq!(out, "[8,32,700,140,100]");
    assert_eq!(veyra_layout::layout::patch_fallback_relayout_count(), 0);
    assert!(page.take_errors().is_empty());
}
