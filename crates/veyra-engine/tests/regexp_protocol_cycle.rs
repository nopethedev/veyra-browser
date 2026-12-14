//! Regression: the prelude's `RegExp.prototype[Symbol.*]` shim and its
//! `String.prototype.*` wrapper called each other once a library replaced
//! `String.prototype.replace` or `split` (core-js does on bbc.com and
//! theguardian.com), and the page died on a 400-frame recursion.

use veyra_engine::{LoadOptions, Page};

#[test]
fn regexp_protocol_survives_a_replaced_string_method() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let result = page
        .js
        .eval_script(
            r#"
            (function () {
                // What core-js does: keep the native, then install its own.
                var nativeReplace = String.prototype.replace;
                var nativeSplit = String.prototype.split;
                String.prototype.replace = function (pattern, extra) {
                    return nativeReplace.call(String(this), pattern, extra);
                };
                String.prototype.split = function (pattern, extra) {
                    return nativeSplit.call(String(this), pattern, extra);
                };

                var out = [];
                out.push('a-b'.replace(/-/g, '+'));
                out.push('a,b'.split(',').join('|'));
                out.push(/(\d+)/[Symbol.replace]('x42', '[$1]'));
                out.push('a1b2'.split(/\d/).join('-'));
                out.push('abc'.search(/b/));
                out.push('aXbXc'.match(/X/g).length);
                return out.join(' ');
            })()
            "#,
        )
        .expect("the page must not recurse");
    let text = page.js.to_string(&result).unwrap();
    assert_eq!(text, "a+b a|b x[42] a-b- 1 2");
}
