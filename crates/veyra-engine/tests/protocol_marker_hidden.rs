//! The RegExp protocol shim and the String method wrapper need to recognize
//! each other, and they do it through a WeakMap and a WeakSet, so a page sees
//! exactly what it sees on a native method: no extra own properties, nothing in
//! `Object.keys`, `for...in`, `getOwnPropertyNames` or `JSON.stringify`.

use veyra_engine::{LoadOptions, Page};

#[test]
fn protocol_markers_are_invisible_to_page_code() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let result = page
        .js
        .eval_script(
            r#"
            (function () {
                var names = ['match', 'matchAll', 'replace', 'replaceAll', 'search', 'split'];
                var leaks = [];
                var seen = [];
                names.forEach(function (name) {
                    var fn = String.prototype[name];
                    if (typeof fn !== 'function') return;
                    var marker = function (k) { return k.indexOf('__veyra') === 0; };
                    if (Object.getOwnPropertyNames(fn).some(marker)) leaks.push(name + ':names');
                    seen.push(name + ':' + Object.getOwnPropertyNames(fn).join(','));
                    if (Object.keys(fn).length) leaks.push(name + ':keys');
                    var walked = [];
                    for (var k in fn) if (Object.prototype.hasOwnProperty.call(fn, k)) walked.push(k);
                    if (walked.length) leaks.push(name + ':forin');
                    if (String(JSON.stringify(fn)).indexOf('__veyra') >= 0) leaks.push(name + ':json');
                    var text = String(fn) + Function.prototype.toString.call(fn);
                    if (text.indexOf('__veyra') >= 0) leaks.push(name + ':tostring');
                });
                var rp = RegExp.prototype[Symbol.match];
                if (typeof rp === 'function') {
                    if (Object.getOwnPropertyNames(rp).some(function (k) { return k.indexOf('__veyra') === 0; })) leaks.push('shim:names');
                    if (Object.keys(rp).length) leaks.push('shim:keys');
                    if (String(rp).indexOf('__veyra') >= 0) leaks.push('shim:tostring');
                }
                return leaks.length ? 'leak ' + leaks.join(' ') : 'clean ' + seen.join(' ');
            })()
            "#,
        )
        .expect("eval");
    let text = page.js.to_string(&result).unwrap();
    // The markers must be invisible. The own-property list is recorded but not
    // asserted: this engine gives every non-arrow function a `prototype`, so a
    // built-in method shows `length,name,prototype` where Chromium shows
    // `length,name` (a wider difference, see round 29 in `docs/HANDOFF.md`).
    assert!(text.starts_with("clean "), "{text}");
    assert!(!text.contains("__veyra"), "{text}");
}
