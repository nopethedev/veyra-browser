//! DOM wrappers share their node API through one prototype object per node
//! kind instead of carrying their own copy of every method.

use veyra_engine::{LoadOptions, Page};

fn eval(page: &mut Page, src: &str) -> String {
    let v = page.js.eval_script(src).expect("script failed");
    page.js.to_string(&v).expect("result is a string")
}

#[test]
fn methods_are_shared_and_act_on_their_receiver() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            document.body.innerHTML = '<p id=a>one</p><p id=b>two</p>';
            const a = document.getElementById('a'), b = document.getElementById('b');
            let illegal = 'no throw';
            try { const f = a.getAttribute; f('id'); } catch (e) { illegal = e.message; }
            return JSON.stringify({
                shared: a.getAttribute === b.getAttribute,
                own: a.hasOwnProperty('getAttribute'),
                call: a.getAttribute.call(b, 'id'),
                text: Object.getOwnPropertyDescriptor(Object.getPrototypeOf(a), 'textContent').get.call(b),
                instance: a instanceof HTMLParagraphElement && a instanceof Element,
                shady: typeof a.__shady === 'object' && a.__shady !== b.__shady,
                illegal
            });
        })();
        "#,
    );
    assert_eq!(
        out,
        r#"{"shared":true,"own":false,"call":"b","text":"two","instance":true,"shady":true,"illegal":"Illegal invocation"}"#
    );
}

#[test]
fn swapping_a_wrapper_prototype_keeps_the_node_api() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            const el = document.createElement('div');
            const proto = { custom() { return 'custom'; } };
            Object.setPrototypeOf(el, proto);
            el.setAttribute('data-x', '1');
            return [el.custom(), el.getAttribute('data-x'), el.tagName].join(',');
        })();
        "#,
    );
    assert_eq!(out, "custom,1,DIV");
}

#[test]
fn upgraded_custom_elements_keep_the_node_api() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            document.body.innerHTML = '<late-probe></late-probe>';
            const before = document.querySelector('late-probe');
            class LateProbe extends HTMLElement { hello() { return 'hi ' + this.tagName; } }
            customElements.define('late-probe', LateProbe);
            return [before instanceof LateProbe, before.hello(), typeof before.appendChild].join(',');
        })();
        "#,
    );
    assert_eq!(out, "true,hi LATE-PROBE,function");
}
