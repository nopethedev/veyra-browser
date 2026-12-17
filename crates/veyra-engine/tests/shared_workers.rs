//! SharedWorker: shared instances across pages and dedicated workers, connect
//! events, port start gating, transfers, close, page teardown and origin checks.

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

fn pump_all(browser: &mut Browser, ms: u64) {
    let n = browser.tabs.len().max(1) as u64;
    let slice = (ms / n).max(10);
    for _ in 0..4 {
        for i in 0..browser.tabs.len() {
            browser.tabs[i].page.run_event_loop_for(slice);
        }
    }
}

const SHARED_JS: &str = r#"
var connections = 0;
var ports = [];
self.onconnect = function (e) {
  var port = e.ports[0];
  connections++;
  ports.push(port);
  port.onmessage = function (ev) {
    var d = ev.data;
    if (!d || typeof d !== 'object') {
      port.postMessage({ kind: 'echo', value: d, name: self.name, connections: connections });
      return;
    }
    if (d.kind === 'echo') {
      port.postMessage({
        kind: 'echo', value: d.value, name: self.name, connections: connections,
        scope: self instanceof SharedWorkerGlobalScope,
        tag: Object.prototype.toString.call(self),
        href: location.href
      });
    } else if (d.kind === 'transfer') {
      var tp = ev.ports[0];
      if (tp) {
        tp.onmessage = function (tev) {
          tp.postMessage({ kind: 'transfer-reply', value: tev.data, name: self.name });
        };
        tp.postMessage({ kind: 'transfer-hello', name: self.name });
      }
    } else if (d.kind === 'broadcast') {
      for (var i = 0; i < ports.length; i++) {
        try { ports[i].postMessage({ kind: 'broadcast', value: d.value, name: self.name }); } catch (err) {}
      }
    } else if (d.kind === 'count') {
      port.postMessage({ kind: 'count', connections: connections, name: self.name });
    }
  };
  port.postMessage({
    kind: 'hello', name: self.name, connections: connections,
    scope: self instanceof SharedWorkerGlobalScope,
    tag: Object.prototype.toString.call(self),
    href: location.href
  });
};
"#;

const START_PAGE: &str = r#"<!doctype html><script>
window.__msgs = [];
window.sw = new SharedWorker('./shared.js', { name: 'alpha' });
sw.port.onmessage = function (e) { window.__msgs.push(e.data); };
</script>"#;

#[test]
fn shared_worker_connect_scope_start_gating_and_echo() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", START_PAGE),
        Route::new("/shared.js", 200, "text/javascript", SHARED_JS),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(300);
    assert_eq!(js(page, "window.__msgs.length"), "0", "onmessage waits for port.start()");
    assert_eq!(js(page, "sw instanceof SharedWorker && sw.port instanceof MessagePort"), "true");
    js(page, "sw.port.start()");
    page.run_event_loop_for(300);
    let msgs = js(page, "JSON.stringify(window.__msgs)");
    assert!(msgs.contains(r#""kind":"hello""#), "hello after start: {msgs}");
    assert!(msgs.contains(r#""name":"alpha""#), "self.name: {msgs}");
    assert!(msgs.contains(r#""connections":1"#), "first connection: {msgs}");
    assert!(msgs.contains(r#""scope":true"#), "SharedWorkerGlobalScope: {msgs}");
    assert!(msgs.contains("[object SharedWorkerGlobalScope]"), "scope tag: {msgs}");
    assert!(msgs.contains("/shared.js"), "location href: {msgs}");
    js(page, "sw.port.postMessage({ kind: 'echo', value: 'hello' })");
    page.run_event_loop_for(300);
    let msgs = js(page, "JSON.stringify(window.__msgs)");
    assert!(msgs.contains(r#""kind":"echo","value":"hello""#), "echo response: {msgs}");
    assert!(msgs.contains(r#""connections":1"#), "same instance: {msgs}");
}

const MULTI_PAGE: &str = r#"<!doctype html><script>
window.__msgs = [];
window.sw = new SharedWorker('./shared.js', { name: 'multi' });
sw.port.onmessage = function (e) { window.__msgs.push(e.data); };
sw.port.start();
</script>"#;

#[test]
fn shared_worker_same_name_shares_instance_and_different_name_isolated() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", r#"<!doctype html><script>
window.__a = []; window.__b = []; window.__c = [];
window.sw1 = new SharedWorker('./shared.js', { name: 'same' });
window.sw2 = new SharedWorker('./shared.js', { name: 'same' });
window.sw3 = new SharedWorker('./shared.js', { name: 'other' });
sw1.port.onmessage = function (e) { window.__a.push(e.data); };
sw2.port.onmessage = function (e) { window.__b.push(e.data); };
sw3.port.onmessage = function (e) { window.__c.push(e.data); };
sw1.port.start(); sw2.port.start(); sw3.port.start();
</script>"#),
        Route::new("/shared.js", 200, "text/javascript", SHARED_JS),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(500);
    let a = js(page, "JSON.stringify(window.__a)");
    let b = js(page, "JSON.stringify(window.__b)");
    let c = js(page, "JSON.stringify(window.__c)");
    assert!(a.contains(r#""name":"same""#) && a.contains(r#""connections":1"#), "first port: {a}");
    assert!(b.contains(r#""name":"same""#) && b.contains(r#""connections":2"#), "second port shares instance: {b}");
    assert!(c.contains(r#""name":"other""#) && c.contains(r#""connections":1"#), "different name isolated: {c}");
    js(page, "sw1.port.postMessage({ kind: 'broadcast', value: 'all' })");
    page.run_event_loop_for(400);
    let a = js(page, "JSON.stringify(window.__a)");
    let b = js(page, "JSON.stringify(window.__b)");
    let c = js(page, "JSON.stringify(window.__c)");
    assert!(a.contains(r#""kind":"broadcast","value":"all""#), "port 1 broadcast: {a}");
    assert!(b.contains(r#""kind":"broadcast","value":"all""#), "port 2 broadcast: {b}");
    assert!(!c.contains("broadcast"), "other instance does not get broadcast: {c}");
}

const TRANSFER_PAGE: &str = r#"<!doctype html><script>
window.__one = []; window.__two = []; window.__transfer = [];
window.sw1 = new SharedWorker('./shared.js', { name: 'transfer' });
window.sw2 = new SharedWorker('./shared.js', { name: 'transfer' });
sw1.port.onmessage = function (e) { window.__one.push(e.data); };
sw2.port.onmessage = function (e) { window.__two.push(e.data); };
sw1.port.start(); sw2.port.start();
</script>"#;

#[test]
fn shared_worker_port_transfer_and_close() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", TRANSFER_PAGE),
        Route::new("/shared.js", 200, "text/javascript", SHARED_JS),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(400);
    js(page, "window.ch = new MessageChannel(); ch.port1.onmessage = function (e) { window.__transfer.push(e.data); }; sw1.port.postMessage({ kind: 'transfer', port: ch.port2 }, [ch.port2]);");
    page.run_event_loop_for(400);
    let transfer = js(page, "JSON.stringify(window.__transfer)");
    assert!(transfer.contains(r#""kind":"transfer-hello""#), "transferred port receives: {transfer}");
    js(page, "ch.port1.postMessage('ping')");
    page.run_event_loop_for(400);
    let transfer = js(page, "JSON.stringify(window.__transfer)");
    assert!(transfer.contains(r#""kind":"transfer-reply","value":"ping""#), "transferred port replies: {transfer}");

    js(page, "sw1.port.close(); window.__oneAtClose = window.__one.length; sw2.port.postMessage({ kind: 'broadcast', value: 'after-close' });");
    page.run_event_loop_for(400);
    let one = js(page, "JSON.stringify(window.__one)");
    let two = js(page, "JSON.stringify(window.__two)");
    let one_at_close: usize = js(page, "window.__oneAtClose").parse().unwrap_or(0);
    let one_now: usize = js(page, "window.__one.length").parse().unwrap_or(0);
    assert_eq!(one_now, one_at_close, "closed port gets no broadcast: {one}");
    assert!(two.contains(r#""kind":"broadcast","value":"after-close""#), "open port still gets broadcast: {two}");
}

#[test]
fn shared_worker_shared_across_pages_and_survives_page_close_and_navigation() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", MULTI_PAGE),
        Route::new("/other.html", 200, "text/html", "<!doctype html><p>other</p>"),
        Route::new("/shared.js", 200, "text/javascript", SHARED_JS),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.open(&server.url("/page.html"));
    browser.new_tab(&server.url("/page.html"));
    browser.new_tab(&server.url("/page.html"));
    pump_all(&mut browser, 800);
    for (i, expected) in [(0usize, 1), (1, 2), (2, 3)] {
        let msgs = js(&mut browser.tabs[i].page, "JSON.stringify(window.__msgs)");
        assert!(msgs.contains(&format!(r#""connections":{expected}"#)), "page {i} shares instance: {msgs}");
    }
    browser.close_tab(0);
    pump_all(&mut browser, 400);
    js(&mut browser.tabs[0].page, "sw.port.postMessage({ kind: 'echo', value: 'after-close' })");
    pump_all(&mut browser, 400);
    let msgs = js(&mut browser.tabs[0].page, "JSON.stringify(window.__msgs)");
    assert!(msgs.contains(r#""value":"after-close""#), "remaining page works after close: {msgs}");
    assert!(msgs.contains(r#""connections":3"#), "shared instance survived close: {msgs}");

    browser.activate(0);
    browser.navigate(&server.url("/other.html"));
    for _ in 0..200 {
        if browser.poll() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    pump_all(&mut browser, 300);
    js(&mut browser.tabs[1].page, "sw.port.postMessage({ kind: 'echo', value: 'after-nav' })");
    pump_all(&mut browser, 400);
    let msgs = js(&mut browser.tabs[1].page, "JSON.stringify(window.__msgs)");
    assert!(msgs.contains(r#""value":"after-nav""#), "other page works after navigation: {msgs}");
    assert!(msgs.contains(r#""connections":3"#), "shared instance survived navigation: {msgs}");

    browser.new_tab(&server.url("/page.html"));
    pump_all(&mut browser, 600);
    let msgs = js(&mut browser.tabs[2].page, "JSON.stringify(window.__msgs)");
    assert!(msgs.contains(r#""connections":4"#), "new page joins the same instance: {msgs}");
}

const WORKER_PAGE: &str = r#"<!doctype html><script>
window.__pageMsgs = [];
window.__workerMsgs = [];
window.sw = new SharedWorker('/sub/shared.js', { name: 'from-worker' });
sw.port.onmessage = function (e) {
  window.__pageMsgs.push(e.data);
  if (e.data.kind === 'hello') sw.port.postMessage({ kind: 'echo', value: 'from-page' });
};
sw.port.start();
window.w = new Worker('/sub/worker.js');
w.onmessage = function (e) { window.__workerMsgs.push(e.data); };
</script>"#;

const WORKER_SHARED: &str = r#"
var sw = new SharedWorker('./shared.js', { name: 'from-worker' });
sw.port.onmessage = function (e) {
  if (e.data.kind === 'hello') {
    self.postMessage({ kind: 'worker-hello', data: e.data });
    sw.port.postMessage({ kind: 'echo', value: 'from-worker' });
  } else if (e.data.kind === 'echo') {
    self.postMessage({ kind: 'worker-echo', data: e.data });
  }
};
sw.port.start();
"#;

#[test]
fn shared_worker_from_dedicated_worker_and_relative_url() {
    let server = TestServer::start(vec![
        Route::new("/sub/page.html", 200, "text/html", WORKER_PAGE),
        Route::new("/sub/worker.js", 200, "text/javascript", WORKER_SHARED),
        Route::new("/sub/shared.js", 200, "text/javascript", SHARED_JS),
    ]);
    let mut browser = open(&server, "/sub/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(900);
    let page_msgs = js(page, "JSON.stringify(window.__pageMsgs)");
    let worker_msgs = js(page, "JSON.stringify(window.__workerMsgs)");
    assert!(page_msgs.contains(r#""kind":"hello""#), "page hello: {page_msgs}");
    assert!(worker_msgs.contains(r#""kind":"worker-hello""#), "worker hello: {worker_msgs}");
    assert!(page_msgs.contains(r#""name":"from-worker""#), "page name: {page_msgs}");
    assert!(worker_msgs.contains(r#""name":"from-worker""#), "worker name: {worker_msgs}");
    assert!(worker_msgs.contains("/sub/shared.js"), "worker relative URL resolved: {worker_msgs}");
    let page_echo = js(page, "JSON.stringify(window.__pageMsgs.filter(function (m) { return m.kind === 'echo'; }))");
    let worker_echo = js(page, "JSON.stringify(window.__workerMsgs.filter(function (m) { return m.kind === 'worker-echo'; }))");
    assert!(page_echo.contains(r#""connections":2"#), "page and worker share one instance: {page_echo}");
    assert!(worker_echo.contains(r#""connections":2"#), "worker echo shares instance: {worker_echo}");
}

const CROSS_PAGE: &str = r#"<!doctype html><script>
window.__cross = null;
window.__workerCross = null;
try {
  new SharedWorker('__CROSS__', { name: 'x' });
  window.__cross = 'no-error';
} catch (e) {
  window.__cross = e.name + '|' + (e instanceof DOMException);
}
window.w = new Worker('./cross-worker.js');
w.onmessage = function (e) { window.__workerCross = e.data; };
</script>"#;

const CROSS_WORKER: &str = r#"
try {
  new SharedWorker('__CROSS__', { name: 'x' });
  self.postMessage('no-error');
} catch (e) {
  self.postMessage(e.name + '|' + (e instanceof DOMException));
}
"#;

#[test]
fn shared_worker_cross_origin_throws_security_error() {
    let other = TestServer::start(vec![Route::new("/shared.js", 200, "text/javascript", SHARED_JS)]);
    let cross = other.url("/shared.js");
    let page = CROSS_PAGE.replace("__CROSS__", &cross);
    let worker = CROSS_WORKER.replace("__CROSS__", &cross);
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", page),
        Route::new("/cross-worker.js", 200, "text/javascript", worker),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(300);
    assert_eq!(js(page, "window.__cross"), "SecurityError|true");
    assert_eq!(js(page, "window.__workerCross"), "SecurityError|true");
}

#[test]
fn shared_worker_module_type() {
    let module_js = r#"
const greeting = 'module-shared';
self.onconnect = function (e) {
  var port = e.ports[0];
  port.postMessage({ kind: 'hello', name: self.name, greeting: greeting });
};
"#;
    let page = r#"<!doctype html><script>
window.__msgs = [];
window.__badType = null;
try { new SharedWorker('./shared_module.js', { type: 'bogus' }); } catch (e) { window.__badType = e.name; }
window.sw = new SharedWorker('./shared_module.js', { name: 'mod', type: 'module' });
sw.port.onmessage = function (e) { window.__msgs.push(e.data); };
sw.port.start();
</script>"#;
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", page),
        Route::new("/shared_module.js", 200, "text/javascript", module_js),
    ]);
    let mut browser = open(&server, "/page.html");
    let page = browser.active_page_mut().expect("page");
    page.run_event_loop_for(500);
    assert_eq!(js(page, "window.__badType"), "TypeError");
    let msgs = js(page, "JSON.stringify(window.__msgs)");
    assert!(msgs.contains(r#""greeting":"module-shared""#), "module shared worker: {msgs}");
    assert!(msgs.contains(r#""name":"mod""#), "module shared worker name: {msgs}");
}
