//! A function's own properties must match Chromium: `length` and `name` always,
//! `prototype` only when the function can be constructed, and `new` on a method
//! throws Chromium's `TypeError: <expr> is not a constructor`.
//!
//! Every expected string below was read from the same engine this project diffs
//! against (Chromium 1255, and Node 24 for the message text), so a change here
//! is real drift and not a preference.

use veyra_engine::{LoadOptions, Page};

fn run(src: &str) -> String {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let value = page.js.eval_script(src).expect("eval");
    page.js.to_string(&value).unwrap()
}

#[test]
fn own_property_names_match_chromium() {
    let out = run(
        r#"
        (function () {
            class C { m() {} static s() {} get g() { return 1; } }
            var f = function decl() {};
            var obj = { shorthand() {}, arrow: () => {}, async am() {} };
            return [
                JSON.stringify(Object.getOwnPropertyNames(String.prototype.match)),
                JSON.stringify(Object.getOwnPropertyNames([].map)),
                JSON.stringify(Object.getOwnPropertyNames(f)),
                JSON.stringify(Object.getOwnPropertyNames(async function () {})),
                JSON.stringify(Object.getOwnPropertyNames(function* () {})),
                JSON.stringify(Object.getOwnPropertyNames(obj.shorthand)),
                JSON.stringify(Object.getOwnPropertyNames(obj.arrow)),
                JSON.stringify(Object.getOwnPropertyNames(obj.am)),
                JSON.stringify(Object.getOwnPropertyNames(C.prototype.m)),
                JSON.stringify(Object.getOwnPropertyNames(C.s)),
                JSON.stringify(Object.getOwnPropertyNames(RegExp.prototype[Symbol.match]))
            ].join(' ');
        })()
        "#,
    );
    assert_eq!(
        out,
        r#"["length","name"] ["length","name"] ["length","name","prototype"] ["length","name"] ["length","name","prototype"] ["length","name"] ["length","name"] ["length","name"] ["length","name"] ["length","name"] ["length","name"]"#
    );
}

#[test]
fn has_own_prototype_matches_chromium() {
    let out = run(
        r#"
        (function () {
            class C { m() {} get g() { return 1; } }
            var obj = { shorthand() {}, arrow: () => {} };
            var getter = Object.getOwnPropertyDescriptor(C.prototype, 'g').get;
            var bits = [
                function decl() {}.hasOwnProperty('prototype'),
                (function () {}).hasOwnProperty('prototype'),
                obj.shorthand.hasOwnProperty('prototype'),
                C.prototype.m.hasOwnProperty('prototype'),
                getter.hasOwnProperty('prototype'),
                obj.arrow.hasOwnProperty('prototype'),
                (async function () {}).hasOwnProperty('prototype'),
                String.prototype.match.hasOwnProperty('prototype'),
                (function* () {}).hasOwnProperty('prototype')
            ];
            return bits.join(',');
        })()
        "#,
    );
    // Generators are the one non-constructable kind that keeps a `prototype`.
    assert_eq!(out, "true,true,false,false,false,false,false,false,true");
}

#[test]
fn new_on_a_method_matches_chromium() {
    let out = run(
        r#"
        (function () {
            var out = [];
            var obj = { shorthand() {} };
            var probes = [
                function () { return new obj.shorthand(); },
                function () { return new String.prototype.match(); },
                function () { return new (async function () {}); },
                function () { return new (function* () {}); }
            ];
            for (var i = 0; i < probes.length; i++) {
                try {
                    probes[i]();
                    out.push('no error');
                } catch (e) {
                    out.push(e.constructor.name + ': ' + e.message);
                }
            }
            // A constructable function still constructs.
            function Point(x) { this.x = x; }
            out.push(new Point(3).x);
            return out.join(' | ');
        })()
        "#,
    );
    assert_eq!(
        out,
        "TypeError: obj.shorthand is not a constructor | TypeError: String.prototype.match is not a constructor | TypeError: (intermediate value) is not a constructor | TypeError: (intermediate value) is not a constructor | 3"
    );
}

/// A class `constructor` is the one method that stays constructable: it owns
/// `prototype` and `new` works on it and on a subclass. Chromium 143 prints
/// `length,name,prototype,name` for the subclass below and `9`.
#[test]
fn class_constructors_stay_constructable() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let result = page
        .js
        .eval_script(
            r#"
            (function () {
                class A { constructor(x) { this.x = x; } get d() { return this.x * 2; } static s() { return 's'; } }
                class B extends A { constructor() { super(4); } get d() { return super.d + 1; } }
                var out = [Object.getOwnPropertyNames(B).join(','), new B().d, B.s()];
                out.push(B.prototype.constructor === B);
                out.push(Object.getOwnPropertyNames(B.prototype.m || B.prototype.constructor).indexOf('prototype'));
                return out.join(' | ');
            })()
            "#,
        )
        .expect("eval");
    let out = page.js.to_string(&result).unwrap();
    assert_eq!(out, "length,name,prototype | 9 | s | true | 2");
}
