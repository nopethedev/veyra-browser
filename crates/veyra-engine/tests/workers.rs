//! Dedicated Web Workers: separate-thread execution, structured-clone
//! messaging, lifecycle, module/classic loading and URL schemes.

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

const ECHO_PAGE: &str = r#"<!doctype html><script>
window.__msgs = [];
window.__errs = [];
window.w = new Worker('./worker.js');
w.onmessage = function (e) { window.__msgs.push(e.data); };
w.onerror = function (e) { window.__errs.push({ message: e.message, filename: e.filename, lineno: e.lineno }); };
</script>"#;

const ECHO_WORKER: &str = r#"
self.onmessage = function (e) {
  var d = e.data;
  if (d === null || typeof d !== 'object') { self.postMessage('bad data'); return; }
  if (d.kind === 'types') {
    d.arr.push('worker');
    d.map.set('worker', 2);
    var out = new Uint8Array([1, 2, 3, 4]);
    self.postMessage({
      arr: d.arr,
      mapKeys: Array.from(d.map.keys()),
      mapWorker: d.map.get('worker'),
      setHas: d.set.has(2),
      date: d.date instanceof Date ? d.date.getTime() : -1,
      re: d.regexp instanceof RegExp ? (d.regexp.source + '|' + d.regexp.flags) : 'no',
      buf: d.buf instanceof ArrayBuffer ? d.buf.byteLength : -1,
      typed: d.typed instanceof Uint8Array ? d.typed[2] : -1,
      out: Array.from(out),
      map: d.map,
      set: d.set,
      dateObj: d.date,
      reObj: d.regexp,
      typedObj: d.typed
    });
  } else if (d.kind === 'compute') {
    var start = Date.now();
    while (Date.now() - start < d.ms) {}
    self.postMessage({ done: true, n: d.n + 1 });
  } else if (d.kind === 'echo') {
    self.postMessage(d.value);
  }
};
"#;

#[test]
fn worker_echoes_and_structured_clone_isolates_both_sides() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", ECHO_PAGE),
        Route::new("/worker.js", 200, "text/javascript", ECHO_WORKER),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");

    js(
        page,
        "window.__orig = { kind: 'types', arr: ['page'], map: new Map([['a', 1]]), set: new Set([1, 2]), date: new Date(123456), regexp: /ab+c/gi, buf: new ArrayBuffer(4), typed: new Uint8Array([9, 8, 7, 6]) }; w.postMessage(window.__orig); window.__orig.arr.push('after'); window.__orig.map.set('page', 9); window.__orig.typed[0] = 0;",
    );
    page.run_event_loop_for(400);

    let msgs = js(page, "JSON.stringify(window.__msgs)");
    assert!(msgs.contains(r#""arr":["page","worker"]"#), "worker saw clone: {msgs}");
    assert!(msgs.contains(r#""mapKeys":["a","worker"]"#), "map cloned: {msgs}");
    assert!(msgs.contains(r#""mapWorker":2"#), "map value cloned: {msgs}");
    assert!(msgs.contains(r#""setHas":true"#), "set cloned: {msgs}");
    assert!(msgs.contains(r#""date":123456"#), "date cloned: {msgs}");
    assert!(msgs.contains(r#""re":"ab+c|gi""#), "regexp cloned: {msgs}");
    assert!(msgs.contains(r#""buf":4"#), "ArrayBuffer cloned: {msgs}");
    assert!(msgs.contains(r#""typed":7"#), "typed array cloned: {msgs}");
    assert!(msgs.contains(r#""out":[1,2,3,4]"#), "typed array posted back: {msgs}");
    assert_eq!(js(page, "window.__orig.arr.join(',')"), "page,after");
    assert_eq!(js(page, "window.__orig.map.has('page') && !window.__orig.map.has('worker')"), "true");
    assert_eq!(js(page, "window.__orig.typed[0]"), "0");
    assert_eq!(
        js(page, "window.__msgs[0].map instanceof Map && window.__msgs[0].map.get('a') === 1 && window.__msgs[0].map.get('worker') === 2"),
        "true",
        "Map survives the trip back to the page"
    );
    assert_eq!(
        js(page, "window.__msgs[0].set instanceof Set && window.__msgs[0].set.has(1) && window.__msgs[0].set.has(2)"),
        "true",
        "Set survives the trip back"
    );
    assert_eq!(
        js(page, "window.__msgs[0].dateObj instanceof Date && window.__msgs[0].dateObj.getTime() === 123456"),
        "true",
        "Date survives the trip back"
    );
    assert_eq!(
        js(page, "window.__msgs[0].reObj instanceof RegExp && window.__msgs[0].reObj.source === 'ab+c' && window.__msgs[0].reObj.flags === 'gi'"),
        "true",
        "RegExp survives the trip back"
    );
    assert_eq!(
        js(page, "window.__msgs[0].typedObj instanceof Uint8Array && window.__msgs[0].typedObj[2] === 7"),
        "true",
        "typed array survives the trip back"
    );
    assert_eq!(js(page, "window.__msgs.length"), "1");
    assert_eq!(js(page, "window.__errs.length"), "0");
}

const RESPONSIVE_PAGE: &str = r#"<!doctype html><script>
window.__ticks = 0;
window.__done = null;
window.w = new Worker('/worker.js');
w.onmessage = function (e) { window.__done = e.data; };
var iv = setInterval(function () { window.__ticks++; }, 20);
window.__iv = iv;
w.postMessage({ kind: 'compute', ms: 700, n: 41 });
</script>"#;

#[test]
fn page_stays_responsive_while_worker_computes() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", RESPONSIVE_PAGE),
        Route::new("/worker.js", 200, "text/javascript", ECHO_WORKER),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    // The worker is in a 700 ms busy loop; the page's own interval keeps
    // ticking on the main thread during that time.
    page.run_event_loop_for(180);
    let ticks_during = js(page, "window.__ticks").parse::<i64>().unwrap_or(0);
    assert!(ticks_during >= 3, "page timers ran during worker loop: ticks={ticks_during}");
    assert_eq!(js(page, "window.__done === null"), "true", "worker still computing");
    page.run_event_loop_for(1000);
    assert_eq!(js(page, "JSON.stringify(window.__done)"), r#"{"done":true,"n":42}"#);
    js(page, "clearInterval(window.__iv)");
}

const ERROR_PAGE: &str = r#"<!doctype html><script>
window.__err = null;
window.__loadErr = null;
window.__echo = null;
window.w = new Worker('/worker_throw.js');
w.onerror = function (e) { window.__err = { message: e.message, filename: e.filename, lineno: e.lineno }; };
w.onmessage = function (e) { window.__echo = e.data; };
w.postMessage('go');
window.bad = new Worker('/definitely-missing-worker.js');
bad.addEventListener('error', function (e) { window.__loadErr = { message: e.message, filename: e.filename }; });
</script>"#;

const THROW_WORKER: &str = r#"
self.onmessage = function (e) {
  if (e.data === 'go') throw new Error('worker boom');
  postMessage({ echo: e.data });
};
"#;

#[test]
fn worker_runtime_and_load_errors_reach_the_page() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", ERROR_PAGE),
        Route::new("/worker_throw.js", 200, "text/javascript", THROW_WORKER),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(350);
    let err = js(page, "JSON.stringify(window.__err)");
    assert!(err.contains("worker boom"), "runtime error message: {err}");
    assert!(err.contains("worker_throw.js"), "runtime error filename: {err}");
    assert!(!err.contains(r#""lineno":0"#), "runtime error line number: {err}");
    let load_err = js(page, "JSON.stringify(window.__loadErr)");
    assert!(
        load_err.contains("Failed to load worker script") && load_err.contains("definitely-missing-worker.js"),
        "script load error event: {load_err}"
    );
    // An uncaught error in one handler does not kill the worker's event loop.
    js(page, "w.postMessage('after');");
    page.run_event_loop_for(200);
    assert_eq!(js(page, "JSON.stringify(window.__echo)"), r#"{"echo":"after"}"#);
}

const TERMINATE_PAGE: &str = r#"<!doctype html><script>
window.__msgs = [];
window.__done = null;
window.w = new Worker('/worker_interval.js');
w.onmessage = function (e) {
  window.__msgs.push(e.data);
  if (typeof e.data === 'number' && e.data === 0) {
    w.terminate();
    window.__terminated = true;
  }
};
w.postMessage('start');
window.w2 = new Worker('/worker.js');
w2.onmessage = function (e) { window.__done = e.data; };
w2.postMessage({ kind: 'compute', ms: 1200, n: 1 });
</script>"#;

const INTERVAL_WORKER: &str = r#"
onmessage = function (e) {
  var n = 0;
  setInterval(function () { postMessage(n++); }, 15);
};
"#;

#[test]
fn terminate_stops_the_worker_and_drops_pending_messages() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", TERMINATE_PAGE),
        Route::new("/worker_interval.js", 200, "text/javascript", INTERVAL_WORKER),
        Route::new("/worker.js", 200, "text/javascript", ECHO_WORKER),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(250);
    assert_eq!(js(page, "window.__terminated"), "true");
    assert_eq!(js(page, "window.__msgs.length"), "1", "no interval messages after terminate");
    // The second worker is still in its long computation; terminate drops the
    // pending result and stops it before it can post.
    js(page, "w2.terminate()");
    page.run_event_loop_for(1500);
    assert_eq!(js(page, "window.__done === null"), "true", "terminated compute never delivered");
}

const MODULE_PAGE: &str = r#"<!doctype html><script>
window.__mod = null;
window.w = new Worker('/mods/main.js', { type: 'module' });
w.onmessage = function (e) { window.__mod = e.data; };
</script>"#;

const MODULE_MAIN: &str = r#"
import { value, add } from './sub/helper.js';
self.postMessage({
  value: value,
  sum: add(2, 3),
  path: location.pathname,
  href: self.location.href,
  ua: navigator.userAgent,
  lang: navigator.language,
  online: navigator.onLine
});
"#;

const MODULE_HELPER: &str = r#"
export const value = 'mod-ok';
export function add(a, b) { return a + b; }
"#;

#[test]
fn module_worker_supports_relative_imports_and_globals() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", MODULE_PAGE),
        Route::new("/mods/main.js", 200, "text/javascript", MODULE_MAIN),
        Route::new("/mods/sub/helper.js", 200, "text/javascript", MODULE_HELPER),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(300);
    let mods = js(page, "JSON.stringify(window.__mod)");
    assert!(mods.contains(r#""value":"mod-ok""#), "relative module import: {mods}");
    assert!(mods.contains(r#""sum":5"#), "imported function: {mods}");
    assert!(mods.contains(r#""path":"/mods/main.js""#), "worker location pathname: {mods}");
    assert!(mods.contains("/mods/main.js"), "worker location href: {mods}");
    assert!(mods.contains("Mozilla"), "worker navigator userAgent: {mods}");
    assert!(mods.contains(r#""online":true"#), "worker navigator onLine: {mods}");
}

const CLASSIC_PAGE: &str = r#"<!doctype html><script>
window.__msgs = [];
window.w = new Worker('/classic_worker.js');
w.onmessage = function (e) { window.__msgs.push(e.data); };
w.postMessage('globals');
w.postMessage('fetch');
w.postMessage('timer');
w.postMessage('listener');
</script>"#;

const CLASSIC_WORKER: &str = r#"
importScripts('./lib/classic_lib.js');
addEventListener('message', function (e) {
  if (e.data === 'listener') postMessage('listener-ok');
});
self.onmessage = function (e) {
  if (e.data === 'fetch') {
    fetch('./worker_data.txt').then(function (r) { return r.text(); }).then(function (t) {
      self.postMessage({ fetched: t });
    });
  } else if (e.data === 'timer') {
    setTimeout(function () { self.postMessage({ timer: true }); }, 25);
  } else {
    self.postMessage({
      classic: classicValue,
      add: classicAdd(4, 5),
      path: location.pathname,
      host: location.host,
      origin: location.origin,
      ua: navigator.userAgent,
      lang: navigator.language,
      consoleOk: typeof console.log === 'function'
    });
  }
};
"#;

const CLASSIC_LIB: &str = r#"
var classicValue = 42;
function classicAdd(a, b) { return a + b; }
"#;

#[test]
fn classic_worker_has_import_scripts_fetch_timers_console_and_location() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", CLASSIC_PAGE),
        Route::new("/classic_worker.js", 200, "text/javascript", CLASSIC_WORKER),
        Route::new("/lib/classic_lib.js", 200, "text/javascript", CLASSIC_LIB),
        Route::new("/worker_data.txt", 200, "text/plain", "hello from worker fetch"),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(500);
    let msgs = js(page, "JSON.stringify(window.__msgs)");
    assert!(msgs.contains(r#""classic":42"#), "importScripts global: {msgs}");
    assert!(msgs.contains(r#""add":9"#), "importScripts function: {msgs}");
    assert!(msgs.contains(r#""path":"/classic_worker.js""#), "classic worker location: {msgs}");
    assert!(msgs.contains(r#""host":"127.0.0.1"#), "location host: {msgs}");
    assert!(msgs.contains(r#""consoleOk":true"#), "console available: {msgs}");
    assert!(msgs.contains("hello from worker fetch"), "worker fetch relative URL: {msgs}");
    assert!(msgs.contains(r#""timer":true"#), "worker setTimeout: {msgs}");
    assert!(msgs.contains("listener-ok"), "worker addEventListener: {msgs}");
}

const BLOB_PAGE: &str = r#"<!doctype html><script>
window.__msgs = [];
var blob = new Blob(['self.onmessage = function (e) { self.postMessage({ echo: e.data, ok: true }); };'], { type: 'text/javascript' });
var url = URL.createObjectURL(blob);
window.__blobUrl = url;
var w1 = new Worker(url);
w1.onmessage = function (e) { window.__msgs.push({ which: 'blob', data: e.data }); };
w1.postMessage('hi');
var code = 'self.postMessage({ which: "data", ok: true });';
var w2 = new Worker('data:text/javascript,' + encodeURIComponent(code));
w2.onmessage = function (e) { window.__msgs.push(e.data); };
</script>"#;

#[test]
fn blob_and_same_origin_data_worker_urls_load() {
    let server = TestServer::start(vec![Route::new("/page.html", 200, "text/html", BLOB_PAGE)]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(400);
    let msgs = js(page, "JSON.stringify(window.__msgs)");
    assert!(msgs.contains(r#""which":"blob""#), "blob worker: {msgs}");
    assert!(msgs.contains(r#""echo":"hi""#), "blob worker echo: {msgs}");
    assert!(msgs.contains(r#""which":"data""#), "data worker: {msgs}");
}
