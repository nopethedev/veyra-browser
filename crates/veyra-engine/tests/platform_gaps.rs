//! Page-level checks for the platform gaps closed alongside the table work:
//! Web Storage, CSSOM editing, Range/Selection, live class collections, string
//! normalization, and the `unhandledrejection` event.

use veyra_engine::{LoadOptions, Page};

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("script result is a string")
}

#[test]
fn storage_has_methods_named_properties_and_length() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            sessionStorage.clear();
            sessionStorage.setItem('a', 1);
            sessionStorage.setItem('b', 'two');
            var ok = sessionStorage.getItem('a') === '1'
                && sessionStorage.getItem('b') === 'two'
                && sessionStorage.length === 2
                && sessionStorage.key(0) !== null;
            sessionStorage.removeItem('a');
            var named = sessionStorage.getItem('a') === null;
            sessionStorage.clear();
            localStorage.setItem('persist', 'yes');
            return JSON.stringify([ok, named, sessionStorage.length, localStorage.getItem('persist')]);
        })();
        "#,
    );
    assert_eq!(out, r#"[true,true,0,"yes"]"#, "storage behaviour");
}

#[test]
fn insert_rule_changes_layout_and_is_listed() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            var s = document.createElement('style');
            document.head.append(s);
            s.sheet.insertRule('.zz-test { width: 123px; height: 10px; }', 0);
            var d = document.createElement('div');
            d.className = 'zz-test';
            document.body.append(d);
            document.body.getBoundingClientRect();
            var ok = s.sheet.cssRules.length === 1
                && document.styleSheets.length >= 1
                && Math.round(d.getBoundingClientRect().width) === 123;
            s.sheet.deleteRule(0);
            ok = ok && s.sheet.cssRules.length === 0;
            s.remove();
            return JSON.stringify(ok);
        })();
        "#,
    );
    assert_eq!(out, "true", "insertRule should affect layout");
}

#[test]
fn range_selects_contents_and_reports_geometry() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            document.body.innerHTML = '<div id="r">hello range</div>';
            document.body.getBoundingClientRect();
            var r = document.createRange();
            r.selectNodeContents(document.getElementById('r'));
            var text = r.toString();
            var collapsed = r.collapsed;
            var rect = r.getBoundingClientRect();
            var rects = r.getClientRects().length;
            r.collapse(true);
            return JSON.stringify([text, collapsed, r.collapsed, rect.width > 0, rects]);
        })();
        "#,
    );
    assert_eq!(
        out, r#"["hello range",false,true,true,1]"#,
        "range selection"
    );
}

#[test]
fn get_elements_by_class_name_is_live() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            var d = document.createElement('div');
            var live = d.getElementsByClassName('z');
            var before = live.length;
            d.innerHTML = '<i class="z"></i><i class="z"></i>';
            return JSON.stringify([before, live.length, live.item(0).tagName]);
        })();
        "#,
    );
    assert_eq!(out, r#"[0,2,"I"]"#, "live collection");
}

#[test]
fn strings_normalize_and_compare() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            return JSON.stringify([
                'e\u0301'.normalize('NFC') === '\u00e9',
                '\u00c5'.normalize('NFD') === 'A\u030a',
                'a'.localeCompare('b') < 0,
                '🚀'.codePointAt(0) === 0x1f680,
                'ab'.isWellFormed(),
                'ab'.toWellFormed(),
                '\uD800'.isWellFormed(),
                '\uD800'.toWellFormed() === '\uFFFD',
                '\uD800'.charCodeAt(0) === 0xD800,
                '\uD800'.codePointAt(0) === 0xD800,
                '\uD83D\uDE80'.codePointAt(0) === 0x1f680,
            ]);
        })();
        "#,
    );
    // Lone surrogate escapes are kept as code units; valid surrogate pairs
    // are combined into the real scalar.
    assert_eq!(
        out,
        r#"[true,true,true,true,true,"ab",false,true,true,true,true]"#,
        "string builtins"
    );
}

#[test]
fn unhandled_rejection_dispatches_a_window_event() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        r#"
        window.__rejection = null;
        window.addEventListener('unhandledrejection', function (e) {
            window.__rejection = [e.reason, e.defaultPrevented];
            e.preventDefault();
            window.__rejection[1] = e.defaultPrevented;
        });
        Promise.reject('rej-test');
        "#,
    );
    page.js.run_microtasks().expect("microtasks");
    let out = eval(
        &mut page,
        "JSON.stringify(window.__rejection)",
    );
    assert_eq!(out, r#"["rej-test",true]"#, "unhandledrejection event");
}
