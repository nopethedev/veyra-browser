//! Page-level checks for shadow trees: slot distribution and re-distribution,
//! open/closed roots and host eligibility, scoped styles with `:host`,
//! flattened-tree layout, and event retargeting.

use veyra_engine::{LoadOptions, Page};

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("string result")
}

fn page() -> Page {
    Page::load("veyra://newtab", LoadOptions::default())
}

#[test]
fn slots_distribute_and_redistribute_after_mutations() {
    let mut page = page();
    let out = eval(
        &mut page,
        r#"
        (function () {
            var h = document.createElement('div');
            h.innerHTML = '<span slot="s" id="a">A</span><b id="b">B</b><i id="c" slot="s">C</i>';
            document.body.append(h);
            var r = h.attachShadow({ mode: 'open' });
            r.innerHTML = '<slot name="s"></slot><slot></slot>';
            var named = r.querySelector('slot[name="s"]');
            var def = r.querySelector('slot:not([name])');
            var a = r.host.querySelector('#a'), b = r.host.querySelector('#b');
            var out = [named.assignedNodes().length, named.assignedElements().length,
                a.assignedSlot === named, b.assignedSlot === def,
                def.assignedNodes().length];
            // Re-slot an existing child, then add a new one.
            a.setAttribute('slot', '');
            out.push(named.assignedNodes().length, a.assignedSlot === def);
            var d = document.createElement('u');
            d.id = 'd';
            h.appendChild(d);
            out.push(d.assignedSlot === def, def.assignedNodes().length);
            h.remove();
            return JSON.stringify(out);
        })();
        "#,
    );
    assert_eq!(
        out, r#"[2,2,true,true,1,1,true,true,3]"#,
        "slot distribution and re-distribution"
    );
}

#[test]
fn closed_roots_and_disallowed_hosts() {
    let mut page = page();
    let out = eval(
        &mut page,
        r#"
        (function () {
            var h = document.createElement('div');
            var r = h.attachShadow({ mode: 'closed' });
            var closed = h.shadowRoot === null && r.mode === 'closed';
            var badHost = null, badMode = null, noMode = null;
            try { document.createElement('img').attachShadow({ mode: 'open' }); }
            catch (e) { badHost = e.name; }
            try { document.createElement('div').attachShadow({ mode: 'weird' }); }
            catch (e) { badMode = e.name; }
            try { document.createElement('div').attachShadow({}); }
            catch (e) { noMode = e.name; }
            var custom = document.createElement('x-card');
            var ok = !!custom.attachShadow({ mode: 'open' });
            return JSON.stringify([closed, badHost, badMode, noMode, ok]);
        })();
        "#,
    );
    assert_eq!(
        out, r#"[true,"NotSupportedError","TypeError","TypeError",true]"#,
        "closed roots and host eligibility"
    );
}

#[test]
fn shadow_styles_are_scoped_and_host_styles_inherit() {
    let mut page = page();
    let out = eval(
        &mut page,
        r#"
        (function () {
            var st = document.createElement('style');
            st.textContent = '.inside { color: rgb(200, 0, 0); } .secret { color: rgb(0, 200, 0); }';
            document.head.append(st);
            var h = document.createElement('div');
            h.className = 'secret';
            h.innerHTML = '<span id="light" class="inside">light</span>';
            document.body.append(h);
            var r = h.attachShadow({ mode: 'open' });
            r.innerHTML = '<style>:host { color: rgb(1, 2, 3); } .inside { color: rgb(4, 5, 6); }</style>' +
                '<p id="x" class="inside">x</p><em id="inherit"></em>';
            var x = r.getElementById('x');
            var inherit = r.getElementById('inherit');
            var hostColor = getComputedStyle(h).color;
            var lightColor = getComputedStyle(document.getElementById('light')).color;
            return JSON.stringify([
                getComputedStyle(x).color,
                getComputedStyle(inherit).color,
                hostColor,
                lightColor,
                document.querySelector('#x') === null,
                r.querySelector('#x') === x
            ]);
        })();
        "#,
    );
    assert_eq!(
        out, r#"["rgb(4, 5, 6)","rgb(1, 2, 3)","rgb(1, 2, 3)","rgb(200, 0, 0)",true,true]"#,
        "shadow style scoping and :host inheritance"
    );
}

#[test]
fn layout_uses_the_flattened_tree_inside_shadow_roots() {
    let mut page = page();
    let out = eval(
        &mut page,
        r#"
        (function () {
            document.body.style.margin = '0';
            var h = document.createElement('div');
            h.style.display = 'block';
            h.innerHTML = '<div id="light" style="width:999px;height:999px">light</div>';
            document.body.append(h);
            var r = h.attachShadow({ mode: 'open' });
            r.innerHTML = '<style>.box { width: 123px; height: 45px; }</style><div class="box" id="box"></div>';
            var rect = r.getElementById('box').getBoundingClientRect();
            var light = document.getElementById('light').getBoundingClientRect();
            return JSON.stringify([Math.round(rect.width), Math.round(rect.height),
                Math.round(light.width), Math.round(light.height)]);
        })();
        "#,
    );
    assert_eq!(
        out, r#"[123,45,0,0]"#,
        "shadow content is laid out and unassigned light content is not"
    );
}

#[test]
fn events_retarget_at_the_shadow_boundary() {
    let mut page = page();
    let out = eval(
        &mut page,
        r#"
        (function () {
            var h = document.createElement('div');
            document.body.append(h);
            var r = h.attachShadow({ mode: 'open' });
            r.innerHTML = '<button id="b">go</button>';
            var b = r.getElementById('b');
            var log = [];
            document.body.addEventListener('click', function (e) {
                log.push('body:' + e.target.tagName);
            });
            b.addEventListener('click', function (e) { log.push('inner:' + e.target.id); });
            b.dispatchEvent(new MouseEvent('click', { bubbles: true, composed: true }));
            var escaped = 0;
            document.body.addEventListener('x-test', function () { escaped++; });
            b.dispatchEvent(new Event('x-test', { bubbles: true, composed: false }));
            return JSON.stringify([log, escaped]);
        })();
        "#,
    );
    assert_eq!(
        out, r#"[["inner:b","body:DIV"],0]"#,
        "event target retargeting and composed:false boundaries"
    );
}
