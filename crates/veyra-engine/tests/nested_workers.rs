//! Nested dedicated workers: separate global scopes, relative script URLs,
//! parent/child forwarding, transfers in both directions and child shutdown.

use std::time::Duration;

use veyra_common::Size;
use veyra_engine::{Browser, Page};
use veyra_net::testserver::{Route, TestServer};

fn js(page: &mut Page, script: &str) -> String {
    match page.js.eval_script(script) {
        Ok(v) => page.js.to_string(&v).unwrap_or_else(|e| format!("<{e}>")),
        Err(e) => format!("<JS error: {e}>"),
    }
}

fn open(server: &TestServer, path: &str) -> Browser {
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.navigate(&server.url(path));
    for _ in 0..200 {
        if browser.poll() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if let Some(page) = browser.active_page_mut() {
        page.run_event_loop_for(150);
    }
    browser
}

const NESTED_PAGE: &str = r#"<!doctype html><script>
window.__msgs = [];
window.__errs = [];
window.outer = new Worker('./nested/outer.js');
outer.onmessage = function (e) { window.__msgs.push(e.data); };
outer.onerror = function (e) { window.__errs.push({ message: e.message, filename: e.filename }); };
</script>"#;

const NESTED_OUTER: &str = r#"
self.__outerSecret = 'outer-only';
self.__outerPort = new MessageChannel().port1;
self.__outerFetch = fetch;
self.__outerXHR = XMLHttpRequest;
self.onmessage = function (e) { self.postMessage({ kind: 'outer-onmessage', data: e.data }); };
var inner = new Worker('./inner.js');
inner.onmessage = function (e) {
  var d = e.data;
  if (d.kind === 'inner-ready') {
    self.postMessage({ kind: 'inner-ready', checks: d.checks });
    var ch = new MessageChannel();
    ch.port1.onmessage = function (ev) { self.postMessage({ kind: 'from-inner-port', value: ev.data }); };
    inner.postMessage({ kind: 'take-port', port: ch.port2 }, [ch.port2]);
    ch.port1.postMessage('ping');
  } else if (d.kind === 'give-back-port') {
    var p = e.ports[0];
    p.postMessage('hello-from-outer');
  } else if (d.kind === 'back-port-reply') {
    self.postMessage({ kind: 'back-port-reply', value: d.value });
  } else {
    self.postMessage(d);
  }
};
inner.onerror = function (e) { self.postMessage({ kind: 'inner-error', message: e.message }); };
"#;

const NESTED_INNER: &str = r#"
var checks = {
  hasFetch: typeof fetch === 'function',
  hasXHR: typeof XMLHttpRequest === 'function',
  hasMessageChannel: typeof MessageChannel === 'function',
  hasDedicatedScope: self instanceof DedicatedWorkerGlobalScope,
  hasWorkerScope: self instanceof WorkerGlobalScope,
  tag: Object.prototype.toString.call(self),
  outerSecret: typeof self.__outerSecret,
  outerPort: typeof self.__outerPort,
  outerFetch: typeof self.__outerFetch,
  outerXHR: typeof self.__outerXHR,
  outerOnMessage: self.onmessage === null,
  href: location.href
};
self.postMessage({ kind: 'inner-ready', checks: checks });
fetch('/nested/data.txt').then(function (r) { return r.text(); }).then(function (t) {
  self.postMessage({ kind: 'inner-fetch', text: t });
});
var xhr = new XMLHttpRequest();
xhr.open('GET', '/nested/data.txt');
xhr.onload = function () { self.postMessage({ kind: 'inner-xhr', text: xhr.responseText }); };
xhr.send();
var mc = new MessageChannel();
mc.port1.onmessage = function (ev) { self.postMessage({ kind: 'inner-port', value: ev.data }); };
mc.port2.postMessage('self-port');
self.onmessage = function (e) {
  var d = e.data;
  if (d && d.kind === 'take-port') {
    var p = e.ports[0];
    p.onmessage = function (ev) {
      if (ev.data === 'ping') p.postMessage('pong-from-inner');
    };
    var back = new MessageChannel();
    back.port1.onmessage = function (ev) {
      self.postMessage({ kind: 'back-port-reply', value: ev.data });
    };
    self.postMessage({ kind: 'give-back-port', port: back.port2 }, [back.port2]);
  }
};
"#;

#[test]
fn nested_worker_relative_script_scope_forwarding_and_transfers() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", NESTED_PAGE),
        Route::new("/nested/outer.js", 200, "text/javascript", NESTED_OUTER),
        Route::new("/nested/inner.js", 200, "text/javascript", NESTED_INNER),
        Route::new("/nested/data.txt", 200, "text/plain", "nested-data"),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(900);
    let msgs = js(page, "JSON.stringify(window.__msgs)");
    let errs = js(page, "JSON.stringify(window.__errs)");
    assert_eq!(errs, "[]", "no worker errors: {errs}");
    assert!(msgs.contains(r#""kind":"inner-ready""#), "inner ready forwarded: {msgs}");
    assert!(msgs.contains(r#""hasFetch":true"#), "inner has fetch: {msgs}");
    assert!(msgs.contains(r#""hasXHR":true"#), "inner has XHR: {msgs}");
    assert!(msgs.contains(r#""hasMessageChannel":true"#), "inner has MessageChannel: {msgs}");
    assert!(msgs.contains(r#""hasDedicatedScope":true"#), "inner scope: {msgs}");
    assert!(msgs.contains(r#""hasWorkerScope":true"#), "inner worker scope: {msgs}");
    assert!(msgs.contains("[object DedicatedWorkerGlobalScope]"), "inner scope tag: {msgs}");
    assert!(msgs.contains(r#""outerSecret":"undefined""#), "outer variable does not leak: {msgs}");
    assert!(msgs.contains(r#""outerPort":"undefined""#), "outer port does not leak: {msgs}");
    assert!(msgs.contains(r#""outerFetch":"undefined""#), "outer fetch does not leak: {msgs}");
    assert!(msgs.contains(r#""outerXHR":"undefined""#), "outer XHR does not leak: {msgs}");
    assert!(msgs.contains(r#""outerOnMessage":true"#), "outer onmessage does not leak: {msgs}");
    assert!(msgs.contains("/nested/inner.js"), "inner script resolved relative to outer: {msgs}");
    assert!(msgs.contains(r#""kind":"inner-fetch","text":"nested-data""#), "inner fetch works: {msgs}");
    assert!(msgs.contains(r#""kind":"inner-xhr","text":"nested-data""#), "inner XHR works: {msgs}");
    assert!(msgs.contains(r#""kind":"inner-port","value":"self-port""#), "inner MessagePort works: {msgs}");
    assert!(msgs.contains(r#""kind":"from-inner-port","value":"pong-from-inner""#), "parent to inner transfer: {msgs}");
    assert!(msgs.contains(r#""kind":"back-port-reply","value":"hello-from-outer""#), "inner to parent transfer: {msgs}");

    js(page, "outer.postMessage('to-outer')");
    page.run_event_loop_for(200);
    let msgs = js(page, "JSON.stringify(window.__msgs)");
    assert!(msgs.contains(r#""kind":"outer-onmessage","data":"to-outer""#), "outer handler still works: {msgs}");
}

const TICK_PAGE: &str = r#"<!doctype html><script>
window.__ticks = [];
window.outer = new Worker('./ticker-outer.js');
outer.onmessage = function (e) { window.__ticks.push(e.data.tick); };
</script>"#;

const TICK_OUTER: &str = r#"
var inner = new Worker('./ticker-inner.js');
inner.onmessage = function (e) { self.postMessage(e.data); };
"#;

const TICK_INNER: &str = r#"
var n = 0;
setInterval(function () {
  n++;
  fetch('/tick?n=' + n).then(function () {});
  self.postMessage({ tick: n });
}, 15);
"#;

#[test]
fn terminating_outer_worker_stops_nested_children() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", TICK_PAGE),
        Route::new("/ticker-outer.js", 200, "text/javascript", TICK_OUTER),
        Route::new("/ticker-inner.js", 200, "text/javascript", TICK_INNER),
        Route::new("/tick", 200, "text/plain", "ok"),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    for _ in 0..40 {
        page.run_event_loop_for(20);
        let count: f64 = js(page, "window.__ticks.length").parse().unwrap_or(0.0);
        if count >= 3.0 {
            break;
        }
    }
    let before: usize = js(page, "window.__ticks.length").parse().unwrap_or(0);
    assert!(before >= 3, "nested worker ticks reached page: {before}");
    js(page, "outer.terminate(); window.__atTerminate = window.__ticks.length;");
    page.run_event_loop_for(150);
    let after: usize = js(page, "window.__ticks.length").parse().unwrap_or(0);
    let at_terminate: usize = js(page, "window.__atTerminate").parse().unwrap_or(0);
    assert_eq!(after, at_terminate, "no ticks after outer terminate");
    let requests_before = server.requests.lock().unwrap().len();
    page.run_event_loop_for(250);
    let requests_after = server.requests.lock().unwrap().len();
    assert_eq!(requests_before, requests_after, "inner fetch loop stopped with outer worker");
}

const MODULE_PAGE: &str = r#"<!doctype html><script>
window.__msgs = [];
window.outer = new Worker('./mod/outer.js');
outer.onmessage = function (e) { window.__msgs.push(e.data); };
</script>"#;

const MODULE_OUTER: &str = r#"
var inner = new Worker('./inner.mjs', { type: 'module' });
inner.onmessage = function (e) { self.postMessage(e.data); };
"#;

const MODULE_INNER: &str = r#"
import { value } from './dep.mjs';
self.postMessage({ kind: 'module-inner', value: value, href: location.href });
"#;

#[test]
fn nested_module_worker_resolves_relative_imports() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", MODULE_PAGE),
        Route::new("/mod/outer.js", 200, "text/javascript", MODULE_OUTER),
        Route::new("/mod/inner.mjs", 200, "text/javascript", MODULE_INNER),
        Route::new("/mod/dep.mjs", 200, "text/javascript", "export const value = 'nested-module';"),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(700);
    let msgs = js(page, "JSON.stringify(window.__msgs)");
    assert!(msgs.contains(r#""kind":"module-inner","value":"nested-module""#), "nested module import: {msgs}");
    assert!(msgs.contains("/mod/inner.mjs"), "nested module URL: {msgs}");
}
