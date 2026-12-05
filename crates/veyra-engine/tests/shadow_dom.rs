//! Shadow-root mode and re-entry contracts visible to page script.

use veyra_engine::{LoadOptions, Page};

#[test]
fn closed_root_is_null_and_duplicate_attach_throws() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let result = page
        .js
        .eval_script(
            r#"
            (function () {
                const log = {};
                const openHost = document.createElement('div');
                const openRoot = openHost.attachShadow({ mode: 'open' });
                log.openSame = openHost.shadowRoot === openRoot;
                log.plainNull = document.createElement('div').shadowRoot === null;

                const closedHost = document.createElement('div');
                const closedRoot = closedHost.attachShadow({ mode: 'closed' });
                log.closedRootUsable = closedRoot !== null && typeof closedRoot.adoptedStyleSheets !== 'undefined';
                log.closedNull = closedHost.shadowRoot === null;

                try {
                    openHost.attachShadow({ mode: 'open' });
                    log.threw = false;
                } catch (e) {
                    log.threw = true;
                    log.name = e.name;
                    log.hasMessage = typeof e.message === 'string' && e.message.length > 0;
                }
                log.after = true;
                return JSON.stringify(log);
            })();
            "#,
        )
        .expect("shadow mode harness failed");
    let text = page.js.to_string(&result).expect("result is a string");
    assert_eq!(
        text,
        r#"{"openSame":true,"plainNull":true,"closedRootUsable":true,"closedNull":true,"threw":true,"name":"NotSupportedError","hasMessage":true,"after":true}"#
    );
}

/// `:host` as an ancestor compound (`:host .x`, `:host(:not([a])) slot`) and
/// a featureless host, checked against Chromium's computed values.
#[test]
fn host_selectors_reach_the_shadow_host() {
    let dir = std::env::temp_dir().join(format!("veyra-host-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("host.html");
    std::fs::write(&path, HOST_PAGE).unwrap();
    let mut page = Page::load(&format!("file://{}", path.display()), LoadOptions::default());
    page.pump();
    let value = page.js.eval_script("result").unwrap();
    assert_eq!(
        page.js.to_string(&value).unwrap(),
        "a1:rgb(0, 0, 255)/rgb(255, 0, 0)/none/none/rgb(0, 0, 0) a2:rgb(0, 0, 255)/rgb(255, 0, 0)/inline/contents/rgb(0, 128, 0)"
    );
}

const HOST_PAGE: &str = r##"<!doctype html><body>
<x-a id=a1></x-a><x-a id=a2 loaded></x-a>
<script>
customElements.define('x-a', class extends HTMLElement { constructor(){ super(); var s=this.attachShadow({mode:'open'}); s.innerHTML='<style>:host{display:block} .p{color:rgb(0,0,255)} :host .q{color:rgb(255,0,0)} :host(:not([loaded])) .r{display:none} :host(:not([loaded],:focus-within)) slot[name=d]{display:none} :host([loaded]) .s{color:rgb(0,128,0)}</style><span class=p>p</span><span class=q>q</span><span class=r>r</span><span class=s>s</span><slot name=d></slot>'; } });
function cs(el, sel, prop){ return getComputedStyle(el.shadowRoot.querySelector(sel))[prop]; }
var r=[]; ['a1','a2'].forEach(function(id){ var e=document.getElementById(id); r.push(id+':'+[cs(e,'.p','color'),cs(e,'.q','color'),cs(e,'.r','display'),cs(e,'slot','display'),cs(e,'.s','color')].join('/')); });
window.result=r.join(' ');
</script>
"##;
