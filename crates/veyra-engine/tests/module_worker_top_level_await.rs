//! Dedicated module workers with top-level `await`: resumable evaluation,
//! static dependency waiting, dynamic imports and later message-driven imports.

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

fn open(server: &TestServer) -> Browser {
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.navigate(&server.url("/page.html"));
    for _ in 0..200 {
        if browser.poll() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if let Some(page) = browser.active_page_mut() {
        page.run_event_loop_for(200);
    }
    browser
}

const PAGE: &str = r#"<!doctype html><script>
window.__msgs = [];
window.__errs = [];
window.w = new Worker('./worker.js', { type: 'module' });
w.onmessage = function (e) { window.__msgs.push(e.data); };
w.onerror = function (e) { window.__errs.push({ message: e.message, filename: e.filename, lineno: e.lineno }); };
</script>"#;

#[test]
fn module_worker_top_level_await_waits_on_dependencies_and_supports_later_imports() {
    let worker = r#"
import { dep, other } from './dep.js';
globalThis.log.push('entry:' + dep + ':' + other);
const pending = import('./lazy.js');
switch (await new Promise(r => setTimeout(() => r('go'), 10))) {
  case 'go':
    globalThis.log.push('switch-go');
    break;
  default:
    globalThis.log.push('switch-default');
}
outer: for (const n of [1, 2]) {
  for (let i = 0; i < 2; i++) {
    const v = await new Promise(r => setTimeout(() => r(n * 10 + i), 5));
    if (i === 1) continue outer;
    globalThis.log.push('loop:' + v);
  }
}
const lazy = await pending;
globalThis.log.push('lazy:' + lazy.value);
postMessage(globalThis.log.join(','));
self.onmessage = async function (e) {
  const late = await import('./late.js');
  postMessage(e.data + ':' + late.value);
};
"#;
    let dep = r#"
globalThis.log = globalThis.log || [];
globalThis.log.push('dep-start');
export const dep = await new Promise(r => setTimeout(() => r('ready'), 5));
export const other = await new Promise(r => setTimeout(() => r('other'), 5));
globalThis.log.push('dep-done:' + dep + ':' + other);
"#;
    let lazy = r#"
globalThis.log.push('lazy-start');
export const value = await new Promise(r => setTimeout(() => r('L'), 5));
globalThis.log.push('lazy-done');
"#;
    let late = r#"
globalThis.log.push('late-start');
export const value = await new Promise(r => setTimeout(() => r('Z'), 5));
globalThis.log.push('late-done');
"#;
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", PAGE),
        Route::new("/worker.js", 200, "text/javascript", worker),
        Route::new("/dep.js", 200, "text/javascript", dep),
        Route::new("/lazy.js", 200, "text/javascript", lazy),
        Route::new("/late.js", 200, "text/javascript", late),
    ]);
    let mut browser = open(&server);
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(600);
    assert_eq!(
        js(page, "window.__msgs.join('|')"),
        "dep-start,dep-done:ready:other,entry:ready:other,lazy-start,lazy-done,switch-go,loop:10,loop:20,lazy:L"
    );
    assert_eq!(js(page, "window.__errs.length"), "0");
    js(page, "w.postMessage('late-request')");
    for _ in 0..80 {
        page.run_event_loop_for(30);
        if js(page, "window.__msgs.length") == "2" {
            break;
        }
    }
    assert_eq!(js(page, "window.__msgs[1]"), "late-request:Z");
    assert_eq!(js(page, "window.__errs.length"), "0");
}

#[test]
fn module_worker_top_level_await_rejection_reports_error_and_catches_dynamic_import() {
    let worker = r#"
let caught = '';
try {
  await import('./bad.js');
  caught = 'none';
} catch (e) {
  caught = e.name + ':' + String(e.message).indexOf('bad-worker-await');
}
postMessage('caught:' + caught);
await new Promise((_, reject) => setTimeout(() => reject(new Error('worker-await-fail')), 10));
postMessage('unreachable');
"#;
    let bad = r#"
export const value = await new Promise((_, reject) => setTimeout(() => reject(new Error('bad-worker-await')), 5));
"#;
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", PAGE),
        Route::new("/worker.js", 200, "text/javascript", worker),
        Route::new("/bad.js", 200, "text/javascript", bad),
    ]);
    let mut browser = open(&server);
    let page = browser.active_page_mut().expect("page");
    for _ in 0..80 {
        page.run_event_loop_for(30);
        if js(page, "window.__errs.length") != "0" {
            break;
        }
    }
    let msgs = js(page, "window.__msgs.join('|')");
    assert!(msgs.starts_with("caught:TypeError:"), "{msgs}");
    assert!(!msgs.contains("unreachable"), "{msgs}");
    let errs = js(page, "JSON.stringify(window.__errs)");
    assert!(errs.contains("worker-await-fail"), "{errs}");
    assert!(!errs.contains("__Suspend"), "{errs}");
}

#[test]
fn shared_module_worker_top_level_await_resumes_for_connect_and_later_import() {
    let page = r#"<!doctype html><script>
window.__smsg = [];
window.__serr = [];
window.sw = new SharedWorker('./shared.js', { type: 'module' });
sw.port.onmessage = function (e) {
  window.__smsg.push(e.data);
  if (e.data === 'ready:S') sw.port.postMessage('ping');
};
sw.onerror = function (e) { window.__serr.push(e.message || 'error'); };
sw.port.start();
</script>"#;
    let shared = r#"
const dep = await import('./sdep.js');
self.onconnect = function (e) {
  const port = e.ports[0];
  port.onmessage = async function (msg) {
    const more = await import('./shared-late.js');
    port.postMessage(msg.data + ':' + dep.value + ':' + more.value);
  };
  port.start();
  port.postMessage('ready:' + dep.value);
};
"#;
    let sdep = r#"
export const value = await new Promise(r => setTimeout(() => r('S'), 5));
"#;
    let late = r#"
export const value = await new Promise(r => setTimeout(() => r('L'), 5));
"#;
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", page),
        Route::new("/shared.js", 200, "text/javascript", shared),
        Route::new("/sdep.js", 200, "text/javascript", sdep),
        Route::new("/shared-late.js", 200, "text/javascript", late),
    ]);
    let mut browser = open(&server);
    let page = browser.active_page_mut().expect("page");
    for _ in 0..80 {
        page.run_event_loop_for(30);
        if js(page, "window.__smsg.length") == "2" {
            break;
        }
    }
    assert_eq!(js(page, "window.__smsg.join('|')"), "ready:S|ping:S:L", "errs={}", js(page, "JSON.stringify(window.__serr)"));
}
