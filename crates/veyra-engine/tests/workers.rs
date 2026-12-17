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


const TRANSFER_PAGE: &str = r#"<!doctype html><script>
window.__msgs = [];
window.__errs = [];
window.w = new Worker('/transfer_worker.js');
w.onmessage = function (e) { window.__msgs.push(e.data); };
w.onerror = function (e) { window.__errs.push(e.message); };
window.__buf = new ArrayBuffer(8);
new Uint8Array(window.__buf).set([1, 2, 3, 4, 5, 6, 7, 8]);
w.postMessage({ kind: 'page-to-worker', buf: window.__buf }, [window.__buf]);
window.__pageLen = window.__buf.byteLength;
window.__pageDetached = window.__buf.detached;
window.__pageThrows = false;
try { new Uint8Array(window.__buf); } catch (e) { window.__pageThrows = true; }
window.__sliceThrows = false;
try { window.__buf.slice(0); } catch (e) { window.__sliceThrows = true; }
window.__cloneErr = '';
try { w.postMessage({ fn: function () {} }); } catch (e) { window.__cloneErr = e.name; }
window.__transferErr = '';
try { w.postMessage({}, [{}]); } catch (e) { window.__transferErr = e.name; }
w.postMessage({ kind: 'clone-test' });
</script>"#;

const TRANSFER_WORKER: &str = r#"
self.onmessage = function (e) {
  var d = e.data;
  if (d.kind === 'page-to-worker') {
    var buf = d.buf;
    var out = {
      kind: 'worker-got',
      bytes: Array.from(new Uint8Array(buf)),
      len: buf.byteLength,
      isAB: buf instanceof ArrayBuffer
    };
    var back = new ArrayBuffer(4);
    new Uint8Array(back).set([9, 8, 7, 6]);
    self.postMessage({ kind: 'worker-to-page', buf: back, lenBefore: back.byteLength }, [back]);
    out.workerDetached = back.byteLength === 0;
    out.workerThrows = false;
    try { new Uint8Array(back); } catch (err) { out.workerThrows = true; }
    self.postMessage(out);
  } else if (d.kind === 'clone-test') {
    var a = '', b = '';
    try { self.postMessage({ fn: function () {} }); } catch (err) { a = err.name; }
    try { self.postMessage({}, [{}]); } catch (err) { b = err.name; }
    self.postMessage({ kind: 'clone-result', fn: a, transfer: b });
  }
};
"#;

#[test]
fn worker_transfer_detaches_buffers_both_directions_and_rejects_uncloneable() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", TRANSFER_PAGE),
        Route::new("/transfer_worker.js", 200, "text/javascript", TRANSFER_WORKER),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(500);

    assert_eq!(js(page, "window.__pageLen"), "0", "sender buffer byteLength is 0");
    assert_eq!(js(page, "window.__pageDetached"), "true", "sender buffer reports detached");
    assert_eq!(js(page, "window.__pageThrows"), "true", "new view over detached buffer throws");
    assert_eq!(js(page, "window.__sliceThrows"), "true", "slice on detached buffer throws");
    assert_eq!(js(page, "window.__cloneErr"), "DataCloneError", "function message throws DataCloneError");
    assert_eq!(js(page, "window.__transferErr"), "DataCloneError", "bad transfer entry throws DataCloneError");

    let got = js(page, "JSON.stringify(window.__msgs.filter(function (m) { return m.kind === 'worker-got'; })[0])");
    assert!(got.contains(r#""bytes":[1,2,3,4,5,6,7,8]"#), "worker received transferred bytes: {got}");
    assert!(got.contains(r#""len":8"#), "worker buffer length: {got}");
    assert!(got.contains(r#""isAB":true"#), "worker buffer is ArrayBuffer: {got}");
    assert!(got.contains(r#""workerDetached":true"#), "worker sender detached: {got}");
    assert!(got.contains(r#""workerThrows":true"#), "worker detached use throws: {got}");

    let back = js(page, "JSON.stringify(window.__msgs.filter(function (m) { return m.kind === 'worker-to-page'; })[0])");
    assert!(back.contains(r#""lenBefore":4"#), "worker buffer length before transfer: {back}");
    assert_eq!(
        js(page, "var m = window.__msgs.filter(function (x) { return x.kind === 'worker-to-page'; })[0]; m.buf instanceof ArrayBuffer && Array.from(new Uint8Array(m.buf)).join(',')"),
        "9,8,7,6",
        "page received working buffer over transferred bytes"
    );
    let clone = js(page, "JSON.stringify(window.__msgs.filter(function (m) { return m.kind === 'clone-result'; })[0])");
    assert!(clone.contains(r#""fn":"DataCloneError""#), "worker function clone error: {clone}");
    assert!(clone.contains(r#""transfer":"DataCloneError""#), "worker transfer error: {clone}");
    assert_eq!(js(page, "window.__errs.length"), "0");
}

const BLOB_ROUNDTRIP_PAGE: &str = r#"<!doctype html><script>
window.__msgs = [];
window.__errs = [];
window.w = new Worker('/blob_worker.js');
w.onmessage = function (e) { window.__msgs.push(e.data); };
w.onerror = function (e) { window.__errs.push(e.message); };
var blob = new Blob(['hello blob'], { type: 'text/plain' });
var file = new File(['file bytes'], 'note.txt', { type: 'text/plain', lastModified: 12345 });
w.postMessage({ kind: 'blobs', blob: blob, file: file });
</script>"#;

const BLOB_WORKER: &str = r#"
self.onmessage = function (e) {
  var d = e.data;
  if (d.kind !== 'blobs') return;
  var blob = d.blob, file = d.file;
  var out = {
    kind: 'blob-result',
    blobIsBlob: blob instanceof Blob,
    blobSize: blob.size,
    blobType: blob.type,
    fileIsFile: file instanceof File,
    fileIsBlob: file instanceof Blob,
    fileName: file.name,
    fileSize: file.size,
    fileType: file.type,
    fileLastModified: file.lastModified
  };
  Promise.all([
    blob.text().then(function (t) { out.blobText = t; }),
    blob.arrayBuffer().then(function (b) { out.blobArray = Array.from(new Uint8Array(b)); }),
    blob.slice(0, 5).text().then(function (t) { out.sliceText = t; }),
    file.text().then(function (t) { out.fileText = t; }),
    file.arrayBuffer().then(function (b) { out.fileArray = Array.from(new Uint8Array(b)); })
  ]).then(function () {
    return new Promise(function (resolve) {
      var fr = new FileReader();
      fr.onload = function () { out.readerText = fr.result; resolve(); };
      fr.readAsText(file);
    });
  }).then(function () {
    return new Promise(function (resolve) {
      var fr = new FileReader();
      fr.onload = function () { out.readerBuffer = Array.from(new Uint8Array(fr.result)); resolve(); };
      fr.readAsArrayBuffer(blob);
    });
  }).then(function () {
    var url = URL.createObjectURL(blob);
    return fetch(url).then(function (r) {
      out.urlType = r.headers.get('content-type');
      return r.text();
    }).then(function (t) {
      out.urlText = t;
      URL.revokeObjectURL(url);
    });
  }).then(function () {
    var wb = new Blob(['worker blob'], { type: 'application/octet-stream' });
    var wf = new File(['worker file'], 'worker.txt', { type: 'text/plain', lastModified: 777 });
    self.postMessage(out);
    self.postMessage({ kind: 'worker-blobs', blob: wb, file: wf });
  }, function (err) {
    out.error = String(err);
    self.postMessage(out);
  });
};
"#;

#[test]
fn worker_blob_and_file_round_trip_with_bytes_and_readers() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", BLOB_ROUNDTRIP_PAGE),
        Route::new("/blob_worker.js", 200, "text/javascript", BLOB_WORKER),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(700);

    let res = js(page, "JSON.stringify(window.__msgs.filter(function (m) { return m.kind === 'blob-result'; })[0])");
    assert!(res.contains(r#""blobIsBlob":true"#), "worker got Blob: {res}");
    assert!(res.contains(r#""blobSize":10"#), "worker Blob size: {res}");
    assert!(res.contains(r#""blobType":"text/plain""#), "worker Blob type: {res}");
    assert!(res.contains(r#""fileIsFile":true"#), "worker got File: {res}");
    assert!(res.contains(r#""fileIsBlob":true"#), "File is a Blob: {res}");
    assert!(res.contains(r#""fileName":"note.txt""#), "worker File name: {res}");
    assert!(res.contains(r#""fileSize":10"#), "worker File size: {res}");
    assert!(res.contains(r#""fileType":"text/plain""#), "worker File type: {res}");
    assert!(res.contains(r#""fileLastModified":12345"#), "worker File lastModified: {res}");
    assert!(res.contains(r#""blobText":"hello blob""#), "worker Blob text: {res}");
    assert!(res.contains(r#""blobArray":[104,101,108,108,111,32,98,108,111,98]"#), "worker Blob arrayBuffer: {res}");
    assert!(res.contains(r#""sliceText":"hello""#), "worker Blob slice: {res}");
    assert!(res.contains(r#""fileText":"file bytes""#), "worker File text: {res}");
    assert!(res.contains(r#""fileArray":[102,105,108,101,32,98,121,116,101,115]"#), "worker File arrayBuffer: {res}");
    assert!(res.contains(r#""readerText":"file bytes""#), "worker FileReader text: {res}");
    assert!(res.contains(r#""readerBuffer":[104,101,108,108,111,32,98,108,111,98]"#), "worker FileReader buffer: {res}");
    assert!(res.contains(r#""urlType":"text/plain""#), "worker blob URL content type: {res}");
    assert!(res.contains(r#""urlText":"hello blob""#), "worker blob URL fetch text: {res}");

    js(page, r#"
window.__wb = window.__msgs.filter(function (m) { return m.kind === 'worker-blobs'; })[0];
window.__check = {};
window.__check.blobIsBlob = window.__wb.blob instanceof Blob;
window.__check.blobSize = window.__wb.blob.size;
window.__check.blobType = window.__wb.blob.type;
window.__check.fileIsFile = window.__wb.file instanceof File;
window.__check.fileName = window.__wb.file.name;
window.__check.fileSize = window.__wb.file.size;
window.__check.fileType = window.__wb.file.type;
window.__check.fileLastModified = window.__wb.file.lastModified;
window.__wb.blob.text().then(function (t) { window.__check.blobText = t; });
window.__wb.file.arrayBuffer().then(function (b) { window.__check.fileArray = Array.from(new Uint8Array(b)); });
var fr = new FileReader();
fr.onload = function () { window.__check.readerText = fr.result; };
fr.readAsText(window.__wb.file);
var url = URL.createObjectURL(window.__wb.blob);
fetch(url).then(function (r) {
  window.__check.urlType = r.headers.get('content-type');
  return r.text();
}).then(function (t) {
  window.__check.urlText = t;
  URL.revokeObjectURL(url);
});
"#);
    page.run_event_loop_for(600);
    let check = js(page, "JSON.stringify(window.__check)");
    assert!(check.contains(r#""blobIsBlob":true"#), "page got worker Blob: {check}");
    assert!(check.contains(r#""blobSize":11"#), "page worker Blob size: {check}");
    assert!(check.contains(r#""blobType":"application/octet-stream""#), "page worker Blob type: {check}");
    assert!(check.contains(r#""fileIsFile":true"#), "page got worker File: {check}");
    assert!(check.contains(r#""fileName":"worker.txt""#), "page worker File name: {check}");
    assert!(check.contains(r#""fileSize":11"#), "page worker File size: {check}");
    assert!(check.contains(r#""fileType":"text/plain""#), "page worker File type: {check}");
    assert!(check.contains(r#""fileLastModified":777"#), "page worker File lastModified: {check}");
    assert!(check.contains(r#""blobText":"worker blob""#), "page worker Blob text: {check}");
    assert!(check.contains(r#""fileArray":[119,111,114,107,101,114,32,102,105,108,101]"#), "page worker File arrayBuffer: {check}");
    assert!(check.contains(r#""readerText":"worker file""#), "page FileReader on worker File: {check}");
    assert!(check.contains(r#""urlType":"application/octet-stream""#), "page blob URL type: {check}");
    assert!(check.contains(r#""urlText":"worker blob""#), "page blob URL fetch: {check}");
    assert_eq!(js(page, "window.__errs.length"), "0");
}

const BLOB_URL_PAGE: &str = r#"<!doctype html><script>
window.__msgs = [];
window.__errs = [];
window.w = new Worker('/bloburl_worker.js');
w.onmessage = function (e) { window.__msgs.push(e.data); };
w.onerror = function (e) { window.__errs.push(e.message); };
window.__pageBlobUrl = URL.createObjectURL(new Blob(['page blob body'], { type: 'text/plain' }));
w.postMessage({ kind: 'page-url', url: window.__pageBlobUrl });
</script>"#;

const BLOB_URL_WORKER: &str = r#"
self.onmessage = function (e) {
  var d = e.data;
  if (d.kind === 'page-url') {
    var out = { kind: 'page-url-result' };
    fetch(d.url).then(function (r) {
      out.status = r.status;
      out.type = r.headers.get('content-type');
      return r.text();
    }).then(function (t) {
      out.text = t;
      var wb = new Blob(['worker blob body'], { type: 'text/plain' });
      var wurl = URL.createObjectURL(wb);
      out.workerUrl = wurl;
      return fetch(wurl).then(function (r) {
        out.selfStatus = r.status;
        out.selfType = r.headers.get('content-type');
        return r.text();
      }).then(function (t) { out.selfText = t; });
    }).then(function () {
      self.postMessage(out);
    }, function (err) {
      out.error = String(err);
      self.postMessage(out);
    });
  } else if (d.kind === 'revoke-page') {
    fetch(d.url).then(function (r) { return r.text(); }).then(function (t) {
      self.postMessage({ kind: 'revoked-page', ok: true, text: t });
    }, function () {
      self.postMessage({ kind: 'revoked-page', ok: false });
    });
  } else if (d.kind === 'revoke-worker') {
    URL.revokeObjectURL(d.url);
    fetch(d.url).then(function (r) { return r.text(); }).then(function () {
      self.postMessage({ kind: 'revoked-worker', ok: true });
    }, function () {
      self.postMessage({ kind: 'revoked-worker', ok: false });
    });
  }
};
"#;

#[test]
fn worker_fetches_page_and_worker_blob_urls_and_revoke_removes_them() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", BLOB_URL_PAGE),
        Route::new("/bloburl_worker.js", 200, "text/javascript", BLOB_URL_WORKER),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(600);

    let res = js(page, "JSON.stringify(window.__msgs.filter(function (m) { return m.kind === 'page-url-result'; })[0])");
    assert!(res.contains(r#""status":200"#), "worker fetch page blob status: {res}");
    assert!(res.contains(r#""type":"text/plain""#), "worker fetch page blob type: {res}");
    assert!(res.contains(r#""text":"page blob body""#), "worker fetch page blob bytes: {res}");
    assert!(res.contains(r#""selfStatus":200"#), "worker fetch own blob status: {res}");
    assert!(res.contains(r#""selfType":"text/plain""#), "worker fetch own blob type: {res}");
    assert!(res.contains(r#""selfText":"worker blob body""#), "worker fetch own blob bytes: {res}");

    js(page, r#"
window.__workerUrl = window.__msgs.filter(function (m) { return m.kind === 'page-url-result'; })[0].workerUrl;
window.__pageFetch = {};
fetch(window.__workerUrl).then(function (r) {
  window.__pageFetch.status = r.status;
  window.__pageFetch.type = r.headers.get('content-type');
  return r.text();
}).then(function (t) { window.__pageFetch.text = t; });
"#);
    page.run_event_loop_for(400);
    let pf = js(page, "JSON.stringify(window.__pageFetch)");
    assert!(pf.contains(r#""status":200"#), "page fetch worker blob status: {pf}");
    assert!(pf.contains(r#""type":"text/plain""#), "page fetch worker blob type: {pf}");
    assert!(pf.contains(r#""text":"worker blob body""#), "page fetch worker blob bytes: {pf}");

    js(page, "URL.revokeObjectURL(window.__pageBlobUrl); w.postMessage({ kind: 'revoke-page', url: window.__pageBlobUrl });");
    page.run_event_loop_for(400);
    let rp = js(page, "JSON.stringify(window.__msgs.filter(function (m) { return m.kind === 'revoked-page'; })[0])");
    assert!(rp.contains(r#""ok":false"#), "worker fetch after page revoke fails: {rp}");

    js(page, "w.postMessage({ kind: 'revoke-worker', url: window.__workerUrl });");
    page.run_event_loop_for(400);
    let rw = js(page, "JSON.stringify(window.__msgs.filter(function (m) { return m.kind === 'revoked-worker'; })[0])");
    assert!(rw.contains(r#""ok":false"#), "worker fetch after worker revoke fails: {rw}");

    js(page, "window.__pageRevoked = false; fetch(window.__workerUrl).then(function () {}, function () { window.__pageRevoked = true; });");
    page.run_event_loop_for(400);
    assert_eq!(js(page, "window.__pageRevoked"), "true", "page fetch after worker revoke fails");
    assert_eq!(js(page, "window.__errs.length"), "0");
}

const CORS_PAGE: &str = r#"<!doctype html><script>
window.__msgs = [];
window.__errs = [];
window.__crossMsgs = [];
window.__crossErrs = [];
</script>"#;

const CORS_WORKER: &str = r#"
self.onmessage = function (e) {
  var alt = e.data.alt;
  var out = {};
  function mark(name, p) {
    return p.then(function (v) { out[name] = v; }, function () { out[name] = 'blocked'; });
  }
  Promise.all([
    mark('noCors', fetch(alt + '/no-cors').then(function (r) { return r.text(); })),
    mark('cors', fetch(alt + '/cors').then(function (r) { return r.text(); })),
    mark('wrong', fetch(alt + '/wrong-origin').then(function (r) { return r.text(); })),
    mark('preflight', fetch(alt + '/preflight', {
      method: 'POST', headers: { 'X-Custom': '1' }, body: 'x'
    }).then(function (r) { return r.text(); })),
    mark('preflightDeny', fetch(alt + '/preflight-deny', {
      method: 'POST', headers: { 'X-Custom': '1' }, body: 'x'
    }).then(function (r) { return r.text(); }))
  ]).then(function () { self.postMessage(out); });
};
"#;

#[test]
fn worker_fetch_and_cross_origin_worker_script_enforce_cors() {
    let page_server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", CORS_PAGE),
        Route::new("/worker.js", 200, "text/javascript", CORS_WORKER),
    ]);
    let allow = page_server.origin();
    let cors_server = TestServer::start(vec![
        Route::new("/worker-cors.js", 200, "text/javascript", "self.postMessage('cross-origin worker ok');")
            .with_header("Access-Control-Allow-Origin", &allow),
        Route::new("/worker-no-cors.js", 200, "text/javascript", "self.postMessage('should not run');"),
        Route::new("/no-cors", 200, "text/plain", "secret"),
        Route::new("/cors", 200, "text/plain", "allowed")
            .with_header("Access-Control-Allow-Origin", &allow),
        Route::new("/wrong-origin", 200, "text/plain", "wrong")
            .with_header("Access-Control-Allow-Origin", "http://evil.example"),
        Route::new("/preflight", 204, "text/plain", "")
            .method("OPTIONS")
            .with_header("Access-Control-Allow-Origin", &allow)
            .with_header("Access-Control-Allow-Methods", "POST")
            .with_header("Access-Control-Allow-Headers", "X-Custom"),
        Route::new("/preflight", 200, "text/plain", "posted")
            .method("POST")
            .with_header("Access-Control-Allow-Origin", &allow),
        Route::new("/preflight-deny", 204, "text/plain", "")
            .method("OPTIONS")
            .with_header("Access-Control-Allow-Origin", &allow)
            .with_header("Access-Control-Allow-Methods", "POST"),
        Route::new("/preflight-deny", 200, "text/plain", "should not post")
            .method("POST")
            .with_header("Access-Control-Allow-Origin", &allow),
    ]);

    let mut browser = open(&page_server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    let alt = cors_server.origin();
    js(page, &format!(r#"
window.__alt = '{alt}';
window.w = new Worker('/worker.js');
w.onmessage = function (e) {{ window.__msgs.push(e.data); }};
w.onerror = function (e) {{ window.__errs.push(e.message); }};
w.postMessage({{ alt: window.__alt }});
var wc = new Worker(window.__alt + '/worker-cors.js');
wc.onmessage = function (e) {{ window.__crossMsgs.push(e.data); }};
wc.onerror = function (e) {{ window.__crossErrs.push(e.message); }};
var wn = new Worker(window.__alt + '/worker-no-cors.js');
wn.onmessage = function (e) {{ window.__crossMsgs.push('bad:' + e.data); }};
wn.onerror = function (e) {{ window.__crossErrs.push(e.message); }};
"#));
    page.run_event_loop_for(1800);

    let res = js(page, "JSON.stringify(window.__msgs[0] || {})");
    assert!(res.contains(r#""noCors":"blocked""#), "worker fetch without CORS headers is blocked: {res}");
    assert!(res.contains(r#""cors":"allowed""#), "worker fetch with matching CORS headers succeeds: {res}");
    assert!(res.contains(r#""wrong":"blocked""#), "worker fetch with wrong ACAO is blocked: {res}");
    assert!(res.contains(r#""preflight":"posted""#), "worker preflight allows non-simple request: {res}");
    assert!(res.contains(r#""preflightDeny":"blocked""#), "worker preflight denies missing allow-header: {res}");
    assert_eq!(js(page, "window.__errs.length"), "0", "worker fetch errors are promise rejections");

    let cross_msgs = js(page, "JSON.stringify(window.__crossMsgs)");
    assert!(cross_msgs.contains("cross-origin worker ok"), "cross-origin worker script with CORS loads: {cross_msgs}");
    assert!(!cross_msgs.contains("should not run"), "cross-origin worker script without CORS does not run: {cross_msgs}");
    let cross_errs = js(page, "JSON.stringify(window.__crossErrs)");
    assert!(cross_errs.contains("CORS") || cross_errs.contains("Failed to load worker script"), "cross-origin worker without CORS reports error: {cross_errs}");

    let origin = page_server.origin().to_ascii_lowercase();
    let raw = cors_server.raw_requests.lock().unwrap();
    let has = |needle: &str| raw.iter().any(|r| r.to_ascii_lowercase().contains(needle));
    assert!(has(&format!("origin: {origin}")), "worker requests send the page Origin header");
    assert!(
        raw.iter().any(|r| {
            let l = r.to_ascii_lowercase();
            l.starts_with("options /preflight ")
                && l.contains("access-control-request-method: post")
                && l.contains("access-control-request-headers: x-custom")
        }),
        "non-simple worker request sends a CORS preflight"
    );
    assert!(
        raw.iter().any(|r| {
            let l = r.to_ascii_lowercase();
            l.starts_with("get /worker-cors.js ") && l.contains(&format!("origin: {origin}"))
        }),
        "cross-origin worker script requests CORS mode with Origin"
    );
    assert!(
        raw.iter().any(|r| {
            let l = r.to_ascii_lowercase();
            l.starts_with("get /worker-no-cors.js ") && l.contains(&format!("origin: {origin}"))
        }),
        "cross-origin worker script without CORS still sends Origin"
    );
    assert!(
        !raw.iter().any(|r| r.to_ascii_lowercase().starts_with("post /preflight-deny ")),
        "denied preflight stops the actual request"
    );
}

const BITMAP_PAGE: &str = r#"<!doctype html><script>
window.__msgs = [];
window.__errs = [];
window.w = new Worker('/bitmap_worker.js');
w.onmessage = function (e) { window.__msgs.push(e.data); };
w.onerror = function (e) { window.__errs.push(e.message); };
var c = document.createElement('canvas');
c.width = 2; c.height = 2;
var x = c.getContext('2d');
x.fillStyle = 'rgb(10, 20, 30)';
x.fillRect(0, 0, 2, 2);
createImageBitmap(c).then(function (bitmap) {
  window.__bmpBefore = bitmap.width;
  w.postMessage({ kind: 'bitmap', bitmap: bitmap }, [bitmap]);
  window.__bmpAfter = bitmap.width;
});
</script>"#;

const BITMAP_WORKER: &str = r#"
self.onmessage = function (e) {
  if (e.data.kind !== 'bitmap') return;
  var b = e.data.bitmap;
  self.postMessage({
    kind: 'bitmap-got',
    width: b.width,
    height: b.height,
    isBitmap: b._isImageBitmap === true
  });
  self.postMessage({ kind: 'bitmap-back', bitmap: b }, [b]);
  self.postMessage({ kind: 'bitmap-after', width: b.width });
};
"#;

#[test]
fn worker_image_bitmap_transfer_round_trips_pixels() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", BITMAP_PAGE),
        Route::new("/bitmap_worker.js", 200, "text/javascript", BITMAP_WORKER),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(600);
    assert_eq!(js(page, "window.__bmpBefore"), "2", "bitmap width before transfer");
    assert_eq!(js(page, "window.__bmpAfter"), "0", "bitmap detached after transfer");
    let got = js(page, "JSON.stringify(window.__msgs.filter(function (m) { return m.kind === 'bitmap-got'; })[0])");
    assert!(got.contains(r#""width":2"#), "worker bitmap width: {got}");
    assert!(got.contains(r#""height":2"#), "worker bitmap height: {got}");
    assert!(got.contains(r#""isBitmap":true"#), "worker bitmap type: {got}");
    assert_eq!(js(page, "JSON.stringify(window.__msgs.filter(function (m) { return m.kind === 'bitmap-after'; })[0])"), r#"{"kind":"bitmap-after","width":0}"#, "worker bitmap detached after transfer");
    js(page, r#"
window.__back = window.__msgs.filter(function (m) { return m.kind === 'bitmap-back'; })[0];
window.__pixel = null;
if (window.__back) {
  var out = document.createElement('canvas');
  out.width = 2; out.height = 2;
  var o = out.getContext('2d');
  o.drawImage(window.__back.bitmap, 0, 0);
  var p = o.getImageData(0, 0, 1, 1).data;
  window.__pixel = [p[0], p[1], p[2]];
}
"#);
    assert_eq!(js(page, "JSON.stringify(window.__pixel)"), "[10,20,30]", "page got bitmap pixels back");
    assert_eq!(js(page, "window.__errs.length"), "0");
}

// ---------------------------------------------------------------------------
// MessageChannel / MessagePort across dedicated workers
// ---------------------------------------------------------------------------

const PORT_PING_PAGE: &str = r#"<!doctype html><script>
window.__log = [];
window.__status = [];
window.__badPortClone = '';
window.__badTransfer = '';
window.__neuteredPost = '';
window.__portChecks = {};
window.ch = new MessageChannel();
ch.port1.onmessage = function (e) {
  window.__log.push('main:' + e.data);
  if (e.data === 'pong') ch.port1.postMessage('again');
};
window.w = new Worker('/port_echo_worker.js');
w.onmessage = function (e) { window.__status.push(e.data); };
var p2 = ch.port2;
try { ch.port1.postMessage({ p: p2 }); } catch (e) { window.__badPortClone = e.name; }
try { ch.port1.postMessage({}, [{}]); } catch (e) { window.__badTransfer = e.name; }
w.postMessage({ port: p2 }, [p2]);
try { p2.postMessage('after-transfer'); } catch (e) { window.__neuteredPost = e.name; }
ch.port1.postMessage('ping');
ch.port1.postMessage('second');
</script>"#;

const PORT_ECHO_WORKER: &str = r#"
self.onmessage = function (e) {
  if (!e.data || !e.data.port) return;
  var port = e.data.port;
  self.postMessage({
    kind: 'status',
    same: e.data.port === e.ports[0],
    isPort: port instanceof MessagePort
  });
  port.addEventListener('message', function (ev) {
    self.postMessage({ kind: 'got', data: ev.data });
    port.postMessage(ev.data === 'ping' ? 'pong' : ('re:' + ev.data));
  });
  port.start();
};
"#;

#[test]
fn message_channel_port_ping_pong_between_page_and_worker() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", PORT_PING_PAGE),
        Route::new("/port_echo_worker.js", 200, "text/javascript", PORT_ECHO_WORKER),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(900);

    let log = js(page, "JSON.stringify(window.__log)");
    assert_eq!(
        log, r#"["main:pong","main:re:second","main:re:again"]"#,
        "port messages arrive in order and round-trip: {log}"
    );
    let status = js(page, "JSON.stringify(window.__status)");
    assert_eq!(
        status,
        r#"[{"kind":"status","same":true,"isPort":true},{"kind":"got","data":"ping"},{"kind":"got","data":"second"},{"kind":"got","data":"again"}]"#,
        "worker sees transferred port in data and event.ports and in order: {status}"
    );
    assert_eq!(js(page, "window.__badPortClone"), "DataCloneError", "port in message without transfer throws DataCloneError");
    assert_eq!(js(page, "window.__badTransfer"), "DataCloneError", "non-port transfer entry throws DataCloneError");
    assert_eq!(js(page, "window.__neuteredPost"), "DataCloneError", "neutered port rejects postMessage");
}

const PORT_TWO_WORKER_PAGE: &str = r#"<!doctype html><script>
window.__events = [];
window.__same = false;
window.a = new Worker('/port_a_worker.js');
window.b = new Worker('/port_b_worker.js');
a.onmessage = function (e) {
  if (e.data.kind === 'port') {
    window.__same = e.data.port === e.ports[0];
    b.postMessage({ port: e.data.port }, [e.data.port]);
  } else if (e.data.kind === 'echo') {
    window.__events.push('main:' + e.data.data);
  }
};
b.onmessage = function (e) {
  if (e.data.kind === 'ready') a.postMessage('send');
};
a.onerror = function (e) { window.__events.push('aerr:' + e.message); };
b.onerror = function (e) { window.__events.push('berr:' + e.message); };
</script>"#;

const PORT_A_WORKER: &str = r#"
var ch = new MessageChannel();
ch.port1.onmessage = function (e) {
  self.postMessage({ kind: 'echo', data: e.data });
};
self.onmessage = function (e) {
  if (e.data === 'send') ch.port1.postMessage('fromA');
};
self.postMessage({ kind: 'port', port: ch.port2 }, [ch.port2]);
"#;

const PORT_B_WORKER: &str = r#"
self.onmessage = function (e) {
  var port = e.data.port;
  port.onmessage = function (ev) { port.postMessage('b:' + ev.data); };
  port.start();
  self.postMessage({ kind: 'ready' });
};
"#;

#[test]
fn message_port_transfers_from_worker_to_page_to_second_worker() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", PORT_TWO_WORKER_PAGE),
        Route::new("/port_a_worker.js", 200, "text/javascript", PORT_A_WORKER),
        Route::new("/port_b_worker.js", 200, "text/javascript", PORT_B_WORKER),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(1200);

    assert_eq!(js(page, "window.__same"), "true", "worker A's transferred port arrives in event.ports");
    let events = js(page, "JSON.stringify(window.__events)");
    assert_eq!(
        events, r#"["main:b:fromA"]"#,
        "worker A to worker B port message travels through the page transfer: {events}"
    );
}

const PORT_CLOSED_PAGE: &str = r#"<!doctype html><script>
window.__seen = [];
window.ch = new MessageChannel();
ch.port1.onmessage = function () { window.__seen.push('one'); };
ch.port1.close();
try { ch.port1.postMessage('after-close'); } catch (e) { window.__seen.push('sendErr:' + e.name); }
ch.port2.onmessage = function () { window.__seen.push('two'); };
ch.port2.postMessage('to-closed');
window.__queued = new MessageChannel();
__queued.port1.onmessage = function () { window.__seen.push('queued'); };
__queued.port2.postMessage('already-queued');
__queued.port1.close();
window.__open = new MessageChannel();
window.__open.port2.onmessage = function (e) { window.__seen.push('open:' + e.data); };
window.__open.port1.postMessage('ok');
try { window.__open.port1.postMessage({}, [{}]); } catch (e) { window.__seen.push('badTransfer:' + e.name); }
try { window.__open.port1.postMessage({ p: window.__open.port2 }); } catch (e) { window.__seen.push('untransferred:' + e.name); }
</script>"#;

#[test]
fn closed_and_neutered_ports_do_not_deliver_messages() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", PORT_CLOSED_PAGE),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(400);

    let seen = js(page, "JSON.stringify(window.__seen)");
    assert!(seen.contains("open:ok"), "open port still delivers: {seen}");
    assert!(seen.contains("badTransfer:DataCloneError"), "non-port transfer entry throws DataCloneError: {seen}");
    assert!(seen.contains("untransferred:DataCloneError"), "untransferred port throws DataCloneError: {seen}");
    assert!(!seen.contains("\"one\""), "closed port does not deliver: {seen}");
    assert!(!seen.contains("\"two\""), "postMessage after close does not deliver: {seen}");
    assert!(!seen.contains("\"queued\""), "close drops queued messages: {seen}");
    assert!(!seen.contains("sendErr"), "postMessage after close does not silently throw a different error: {seen}");
}

// ---------------------------------------------------------------------------
// Worker XMLHttpRequest
// ---------------------------------------------------------------------------

const WORKER_XHR_PAGE: &str = r#"<!doctype html><script>
window.__xhr = null;
window.__xhrErr = '';
window.__origin = location.origin;
window.w = new Worker('/worker_xhr.js');
w.onmessage = function (e) { window.__xhr = e.data; };
w.onerror = function (e) { window.__xhrErr = e.message; };
var alt = decodeURIComponent(location.search.slice(5));
w.postMessage({ kind: 'run', alt: alt });
</script>"#;

const WORKER_XHR_SCRIPT: &str = r#"
function req(url, opts) {
  opts = opts || {};
  return new Promise(function (resolve) {
    var x = new XMLHttpRequest();
    var res = { states: [] };
    x.onreadystatechange = function () { res.states.push(x.readyState); };
    x.open(opts.method || 'GET', url, true);
    if (opts.headers) {
      Object.keys(opts.headers).forEach(function (k) { x.setRequestHeader(k, opts.headers[k]); });
    }
    if (opts.responseType) x.responseType = opts.responseType;
    if (opts.withCredentials) x.withCredentials = true;
    if (opts.timeout) x.timeout = opts.timeout;
    x.onprogress = function (ev) { res.progress = true; res.loaded = ev.loaded; };
    x.onload = function () {
      res.status = x.status;
      res.statusText = x.statusText;
      res.readyState = x.readyState;
      res.responseURL = x.responseURL;
      res.ct = x.getResponseHeader('content-type');
      if (x.responseType === '' || x.responseType === 'text') res.text = x.responseText;
      else if (x.responseType === 'json') res.json = x.response;
      else if (x.responseType === 'arraybuffer') {
        res.isAB = x.response instanceof ArrayBuffer;
        res.bytes = Array.from(new Uint8Array(x.response));
      } else if (x.responseType === 'blob') {
        res.isBlob = x.response instanceof Blob;
        res.size = x.response.size;
        res.type = x.response.type;
        x.response.text().then(function (t) { res.blobText = t; resolve(res); });
        return;
      }
      resolve(res);
    };
    x.onerror = function () { res.error = true; res.status = x.status; resolve(res); };
    x.ontimeout = function () { res.timeout = true; res.status = x.status; resolve(res); };
    x.onabort = function () { res.abort = true; res.status = x.status; resolve(res); };
    x.send(opts.body);
  });
}

self.onmessage = function (e) {
  if (!e.data || e.data.kind !== 'run') return;
  var alt = e.data.alt;
  var out = {};
  req('/plain.txt', { headers: { 'X-Worker': 'yes' } })
    .then(function (r) { out.text = r; return req('/data.json', { responseType: 'json' }); })
    .then(function (r) { out.json = r; return req('/bin.dat', { responseType: 'arraybuffer' }); })
    .then(function (r) { out.arraybuffer = r; return req('/plain.txt', { responseType: 'blob' }); })
    .then(function (r) {
      out.blob = r;
      var b = new Blob(['blob url body'], { type: 'text/plain' });
      return req(URL.createObjectURL(b), {});
    })
    .then(function (r) { out.blobUrl = r; return req(alt + '/blocked', {}); })
    .then(function (r) { out.corsBlocked = r; return req(alt + '/allowed', { withCredentials: true }); })
    .then(function (r) { out.corsAllowed = r; return req('/slow', { timeout: 20 }); })
    .then(function (r) {
      out.timeout = r;
      return new Promise(function (resolve) {
        var x = new XMLHttpRequest();
        x.open('GET', '/plain.txt', true);
        x.onabort = function () { resolve({ abort: true, readyState: x.readyState }); };
        x.onload = function () { resolve({ abort: false }); };
        x.onerror = function () { resolve({ abort: false, error: true }); };
        x.send();
        x.abort();
      });
    })
    .then(function (r) { out.abort = r; self.postMessage(out); })
    .catch(function (err) { self.postMessage({ fatal: String(err && err.stack || err) }); });
};
"#;

#[test]
fn worker_xhr_text_json_arraybuffer_blob_blob_url_and_cors() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", WORKER_XHR_PAGE),
        Route::new("/worker_xhr.js", 200, "text/javascript", WORKER_XHR_SCRIPT),
        Route::new("/plain.txt", 200, "text/plain", "hello worker xhr"),
        Route::new("/data.json", 200, "application/json", r#"{"a":1,"b":[2,3]}"#),
        Route::new("/bin.dat", 200, "application/octet-stream", vec![0u8, 1, 2, 3, 250]),
        Route::new("/slow", 200, "text/plain", "slow").delayed(80),
    ]);
    let cors_server = TestServer::start(vec![
        Route::new("/blocked", 200, "text/plain", "blocked body"),
        Route::new("/allowed", 200, "text/plain", "cors ok")
            .with_header("Access-Control-Allow-Origin", &server.origin())
            .with_header("Access-Control-Allow-Credentials", "true"),
    ]);
    let alt = cors_server.origin().replace(':', "%3A").replace('/', "%2F");
    let mut browser = open(&server, &format!("/page.html?alt={alt}"));
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(1800);

    assert_eq!(js(page, "window.__xhrErr"), "", "worker has no runtime error");
    assert!(js(page, "window.__xhr && !!window.__xhr.fatal") == "false", "worker XHR test did not fail fatally");
    assert_eq!(js(page, "window.__xhr.text.status"), "200");
    assert_eq!(js(page, "window.__xhr.text.statusText"), "OK");
    assert_eq!(js(page, "window.__xhr.text.text"), "hello worker xhr");
    assert_eq!(js(page, "window.__xhr.text.readyState"), "4");
    assert_eq!(js(page, "window.__xhr.text.states.join(',')"), "1,2,3,4");
    assert_eq!(js(page, "window.__xhr.text.progress"), "true");
    assert_eq!(js(page, "window.__xhr.text.ct"), "text/plain");
    assert_eq!(js(page, "window.__xhr.json.status"), "200");
    assert_eq!(js(page, "window.__xhr.json.json.a"), "1");
    assert_eq!(js(page, "window.__xhr.json.json.b.join(',')"), "2,3");
    assert_eq!(js(page, "window.__xhr.arraybuffer.isAB"), "true");
    assert_eq!(js(page, "window.__xhr.arraybuffer.bytes.join(',')"), "0,1,2,3,250");
    assert_eq!(js(page, "window.__xhr.blob.isBlob"), "true");
    assert_eq!(js(page, "window.__xhr.blob.size"), "16");
    assert_eq!(js(page, "window.__xhr.blob.type"), "text/plain");
    assert_eq!(js(page, "window.__xhr.blob.blobText"), "hello worker xhr");
    assert_eq!(js(page, "window.__xhr.blobUrl.status"), "200");
    assert_eq!(js(page, "window.__xhr.blobUrl.text"), "blob url body");
    assert_eq!(js(page, "window.__xhr.blobUrl.ct"), "text/plain");
    assert_eq!(js(page, "window.__xhr.corsBlocked.error"), "true", "cross-origin XHR without CORS headers fails");
    assert_eq!(js(page, "window.__xhr.corsBlocked.status"), "0");
    assert_eq!(js(page, "window.__xhr.corsAllowed.status"), "200", "cross-origin XHR with matching CORS headers loads");
    assert_eq!(js(page, "window.__xhr.corsAllowed.text"), "cors ok");
    assert_eq!(js(page, "window.__xhr.timeout.timeout"), "true", "XHR timeout event fires");
    assert_eq!(js(page, "window.__xhr.timeout.status"), "0");
    assert_eq!(js(page, "window.__xhr.abort.abort"), "true", "XHR abort event fires");

    let raw = server.raw_requests.lock().unwrap();
    assert!(
        raw.iter().any(|r| r.to_ascii_lowercase().contains("x-worker: yes")),
        "setRequestHeader reaches the server"
    );
    let cors_raw = cors_server.raw_requests.lock().unwrap();
    let origin = server.origin().to_ascii_lowercase();
    assert!(
        cors_raw.iter().any(|r| {
            let l = r.to_ascii_lowercase();
            l.starts_with("get /allowed ") && l.contains(&format!("origin: {origin}"))
        }),
        "cross-origin worker XHR sends the page Origin header"
    );
}
