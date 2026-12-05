//! DOM event dispatch: capture/target/bubble phases, listener options,
//! content-attribute and window event handlers, and the events the browser
//! itself fires (image load/error, readystatechange, window load).

use veyra_engine::{LoadOptions, Page};

fn page_with(html: &str) -> Page {
    let dir = std::env::temp_dir().join(format!("veyra-events-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("p{}.html", html.len()));
    std::fs::write(&path, html).unwrap();
    let mut page = Page::load(&format!("file://{}", path.display()), LoadOptions::default());
    page.pump();
    page
}

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("result is a string")
}

#[test]
fn click_follows_capture_target_bubble_order() {
    let mut page = page_with(
        r#"<!doctype html><div id=o onclick="log.push('div-attr:'+event.type+':'+this.id)"><button id=b onclick="log.push('btn-attr'); return false">x</button></div>
        <script>
        var log = [], o = document.getElementById('o'), b = document.getElementById('b');
        document.addEventListener('click', function (e) { log.push('doc-cap:' + e.eventPhase) }, true);
        document.addEventListener('click', function (e) { log.push('doc-bub:' + e.eventPhase) });
        window.addEventListener('click', function (e) { log.push('win:' + (e.currentTarget === window)) });
        o.addEventListener('click', function () { log.push('o-cap') }, { capture: true });
        var h = function () { log.push('dup') }; b.addEventListener('click', h); b.addEventListener('click', h);
        b.addEventListener('click', { handleEvent: function () { log.push('obj:' + this.x) }, x: 7 });
        var ac = new AbortController();
        b.addEventListener('click', function () { log.push('aborted') }, { signal: ac.signal }); ac.abort();
        b.addEventListener('click', function () { log.push('t-bub') });
        b.addEventListener('click', function () { log.push('t-cap') }, true);
        log.push('ret:' + b.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true })));
        var removed = function () { log.push('removed-ran') };
        o.addEventListener('focus', function () { o.removeEventListener('focus', removed) });
        o.addEventListener('focus', removed);
        o.dispatchEvent(new Event('focus'));
        </script>"#,
    );
    assert_eq!(
        eval(&mut page, "log.join()"),
        "doc-cap:1,o-cap,t-cap,btn-attr,dup,obj:7,t-bub,div-attr:click:o,doc-bub:3,win:true,ret:false"
    );
}

#[test]
fn browser_fired_events_reach_handlers() {
    let mut page = page_with(
        r#"<!doctype html><body onload="log.push('body-onload')"><script>
        var log = [];
        window.onload = function () { log.push('window.onload') };
        document.onreadystatechange = function () { log.push('rsc:' + document.readyState) };
        window.addEventListener('custom', function (e) { log.push('detail:' + e.detail) });
        window.dispatchEvent(new CustomEvent('custom', { detail: 42 }));
        document.addEventListener('load', function (e) { if (e.target.tagName === 'IMG') log.push('captured-img-load') }, true);
        document.addEventListener('load', function (e) { if (e.target.tagName === 'IMG') log.push('bubbled') });
        var gif = 'data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7';
        var img = new Image(); img.onload = function () { log.push('img-load:' + img.naturalWidth) }; img.src = gif;
        var bad = new Image(); bad.addEventListener('error', function () { log.push('bad-error') }); bad.src = 'data:image/png;base64,AAAA';
        var att = document.createElement('img'); att.src = gif; document.body.appendChild(att);
        att.decode().then(function () { log.push('decoded') });
        var frame = document.createElement('iframe'); document.body.appendChild(frame);
        log.push('frame:' + (frame.contentWindow.parent === window) + ':' + (window.frames === window));
        </script>"#,
    );
    let log = eval(&mut page, "log.join()");
    for expected in [
        "detail:42", "frame:true:true", "rsc:interactive", "rsc:complete", "window.onload",
        "img-load:1", "bad-error", "captured-img-load", "decoded",
    ] {
        assert!(log.split(',').any(|e| e == expected), "{expected} missing from {log}");
    }
    assert!(!log.contains("bubbled"), "load bubbled: {log}");
}

#[test]
fn uncaught_errors_reach_window_onerror() {
    let mut page = page_with(
        r#"<!doctype html><script>
        var seen = [];
        window.onerror = function (message, source, line, col, error) { seen.push(message + '|' + (error instanceof TypeError)); return true };
        window.addEventListener('error', function (e) { seen.push('listener:' + e.message) });
        </script><script>null.x</script><script>seen.push('next-script-ran')</script>"#,
    );
    let seen = eval(&mut page, "seen.join(';')");
    assert!(seen.contains("TypeError") && seen.contains("|true"), "{seen}");
    assert!(seen.contains("listener:Uncaught TypeError"), "{seen}");
    assert!(seen.ends_with("next-script-ran"), "{seen}");
}

#[test]
fn mutation_observers_filter_and_run_as_microtasks() {
    // Chromium's result on the same page.
    let mut page = page_with(MUTATION_PAGE);
    assert_eq!(
        eval(&mut page, "log.join(',')"),
        "taken:1,TypeError,twiddle:characterData,attrs:attributes/class/a,all:characterData/x+childList+childList,promise"
    );
}

const MUTATION_PAGE: &str = r##"<!doctype html><body><div id=d class=a>x</div><script>
var log=[];
var d=document.getElementById('d');
var t=document.createTextNode('');
new MutationObserver(function(recs){ log.push('twiddle:'+recs[0].type) }).observe(t, {characterData:true});
t.textContent='1';
Promise.resolve().then(function(){ log.push('promise') });
var attrOnly=new MutationObserver(function(recs){ log.push('attrs:'+recs.map(function(r){return r.type+'/'+r.attributeName+'/'+r.oldValue}).join('+')) });
attrOnly.observe(d, {attributeFilter:['class'], attributeOldValue:true});
var all=new MutationObserver(function(recs){ log.push('all:'+recs.map(function(r){return r.type+(r.type==='characterData'?'/'+r.oldValue:'')}).join('+')) });
all.observe(d, {childList:true, subtree:true, characterData:true, characterDataOldValue:true});
d.firstChild.data='y'; d.setAttribute('title','t'); d.className='b'; d.appendChild(document.createElement('i'));
var tk=new MutationObserver(function(){ log.push('should-not-run') }); tk.observe(d,{attributes:true}); d.setAttribute('k','v'); log.push('taken:'+tk.takeRecords().length);
try { new MutationObserver(function(){}).observe(d, {}) } catch(e) { log.push(e.name) }
d.textContent='z';
setTimeout(function(){ window.result=log.join(',') }, 50);
</script>
"##;
