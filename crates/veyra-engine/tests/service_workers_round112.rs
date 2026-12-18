//! Round 112 ServiceWorker follow-ups: Periodic Background Sync, the
//! Permissions API approximation and ServiceWorker inside dedicated workers.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use veyra_common::Size;
use veyra_engine::{Browser, Page};

fn js(page: &mut Page, script: &str) -> String {
    match page.js.eval_script(script) {
        Ok(v) => page.js.to_string(&v).unwrap_or_else(|e| format!("<{e}>")),
        Err(e) => format!("<JS error: {e}>"),
    }
}

fn open(browser: &mut Browser, url: &str) {
    browser.navigate(url);
    for _ in 0..400 {
        if browser.poll() {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    if let Some(page) = browser.active_page_mut() {
        page.run_event_loop_for(150);
    }
}

fn pump(browser: &mut Browser, ms: u64) {
    for _ in 0..(ms / 10).max(1) {
        browser.poll();
        if let Some(page) = browser.active_page_mut() {
            page.run_event_loop_for(10);
        }
    }
}

fn wait_for(browser: &mut Browser, expr: &str, want: &str, max_ms: u64) -> String {
    let deadline = Instant::now() + Duration::from_millis(max_ms);
    loop {
        let got = js(browser.active_page_mut().expect("page"), expr);
        if got == want {
            return got;
        }
        if Instant::now() >= deadline {
            return got;
        }
        pump(browser, 20);
    }
}

#[derive(Clone)]
struct RouteData {
    status: u16,
    content_type: String,
    body: Vec<u8>,
}

struct DynamicServer {
    addr: SocketAddr,
    routes: Arc<Mutex<HashMap<String, RouteData>>>,
    raw: Arc<Mutex<Vec<String>>>,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl DynamicServer {
    fn start(routes: Vec<(&str, u16, &str, &str)>) -> DynamicServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback server");
        let addr = listener.local_addr().unwrap();
        let table = Arc::new(Mutex::new(HashMap::new()));
        for (path, status, ctype, body) in routes {
            table.lock().unwrap().insert(
                path.to_string(),
                RouteData {
                    status,
                    content_type: ctype.to_string(),
                    body: body.as_bytes().to_vec(),
                },
            );
        }
        let routes = table;
        let raw = Arc::new(Mutex::new(Vec::new()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let stop = shutdown.clone();
        let table_thread = routes.clone();
        let raw_thread = raw.clone();
        let handle = thread::spawn(move || {
            for stream in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { break };
                let _ = handle_conn(stream, &table_thread, &raw_thread);
            }
        });
        DynamicServer { addr, routes, raw, shutdown, handle: Some(handle) }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    fn raw_requests(&self) -> Vec<String> {
        self.raw.lock().unwrap().clone()
    }
}

impl Drop for DynamicServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn handle_conn(
    mut stream: TcpStream,
    routes: &Mutex<HashMap<String, RouteData>>,
    raw: &Mutex<Vec<String>>,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        if buf.len() > 65536 {
            break;
        }
    }
    if buf.is_empty() {
        return Ok(());
    }
    let head = String::from_utf8_lossy(&buf).to_string();
    raw.lock().unwrap().push(head.clone());
    let first = head.lines().next().unwrap_or("");
    let target = first.split_whitespace().nth(1).unwrap_or("/");
    let path = target.split('?').next().unwrap_or(target);
    let route = routes.lock().unwrap().get(path).cloned().unwrap_or(RouteData {
        status: 404,
        content_type: "text/plain".into(),
        body: b"not found".to_vec(),
    });
    let reason = match route.status {
        200 => "OK",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "OK",
    };
    let response_head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        route.status,
        reason,
        route.content_type,
        route.body.len()
    );
    stream.write_all(response_head.as_bytes())?;
    stream.write_all(&route.body)?;
    let _ = stream.flush();
    Ok(())
}


// ---------------------------------------------------------------------------
// Periodic Background Sync
// ---------------------------------------------------------------------------

const PERIODIC_PAGE: &str = r#"<!doctype html><script>
window.__ready = false;
window.__reg = null;
window.__periodicMsgs = [];
navigator.serviceWorker.addEventListener('message', function (e) {
  if (e.data && e.data.kind === 'periodicsync') window.__periodicMsgs.push(e.data);
});
navigator.serviceWorker.register('./periodic-sw.js').then(function (r) { window.__reg = r; });
navigator.serviceWorker.ready.then(function () { window.__ready = true; });
</script>"#;

const PERIODIC_SW: &str = r#"
self.__counts = {};
self.__activated = false;
self.addEventListener('install', function (e) { e.waitUntil(new Promise(function (r) { setTimeout(r, 20); })); });
self.addEventListener('activate', function (e) { self.__activated = true; e.waitUntil(self.clients.claim()); });
self.addEventListener('periodicsync', function (e) {
  var tag = e.tag;
  self.__counts[tag] = (self.__counts[tag] || 0) + 1;
  var n = self.__counts[tag];
  var delayed = new Promise(function (resolve) { setTimeout(resolve, 60); });
  var notify = delayed.then(function () {
    return self.clients.matchAll({ includeUncontrolled: true }).then(function (list) {
      for (var i = 0; i < list.length; i++) {
        list[i].postMessage({ kind: 'periodicsync', tag: tag, attempt: n, activated: !!self.__activated });
      }
    });
  });
  if (tag === 'retry' && n === 1) {
    e.waitUntil(notify.then(function () { return Promise.reject(new Error('periodic-fail')); }));
  } else {
    e.waitUntil(notify);
  }
});
"#;

fn count_periodic(browser: &mut Browser, tag: &str) -> String {
    js(
        browser.active_page_mut().unwrap(),
        &format!(
            "window.__periodicMsgs.filter(function(m){{ return m.tag === '{}'; }}).length",
            tag
        ),
    )
}

#[test]
fn sw_periodic_sync_register_tags_min_interval_retry_and_unregister() {
    let server = DynamicServer::start(vec![
        ("/page.html", 200, "text/html", PERIODIC_PAGE),
        ("/periodic-sw.js", 200, "text/javascript", PERIODIC_SW),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server.url("/page.html"));
    assert_eq!(wait_for(&mut browser, "window.__ready", "true", 3000), "true");
    assert_eq!(
        wait_for(&mut browser, "navigator.serviceWorker.controller !== null", "true", 2500),
        "true"
    );

    // Registering twice before delivery coalesces and stores minInterval.
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__dup='pending'; window.__reg.periodicSync.register('one', { minInterval: 60000 }).then(function(){ return window.__reg.periodicSync.register('one', { minInterval: 120000 }); }).then(function(){ return window.__reg.periodicSync.getTags(); }).then(function(tags){ window.__tags=JSON.stringify(tags); window.__dup='done'; });",
    );
    assert_eq!(wait_for(&mut browser, "window.__dup", "done", 2500), "done");
    assert_eq!(js(&mut browser.active_page_mut().unwrap(), "window.__tags"), "[\"one\"]");
    let stored = js(
        &mut browser.active_page_mut().unwrap(),
        "JSON.stringify((JSON.parse(__veyraSwRegistrationInfo(window.__reg.scope)).periodicSync || []))",
    );
    assert!(stored.contains("\"minInterval\":120000"), "minInterval stored per tag: {stored}");
    assert_eq!(
        wait_for(&mut browser, "window.__periodicMsgs.filter(function(m){ return m.tag === 'one'; }).length", "1", 3000),
        "1"
    );
    pump(&mut browser, 200);
    assert_eq!(count_periodic(&mut browser, "one"), "1", "duplicate registration did not duplicate the event");
    assert_eq!(js(&mut browser.active_page_mut().unwrap(), "window.__periodicMsgs[0] && window.__periodicMsgs[0].activated"), "true");
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__afterTags=''; window.__reg.periodicSync.getTags().then(function(tags){ window.__afterTags=JSON.stringify(tags); });",
    );
    assert_eq!(wait_for(&mut browser, "window.__afterTags", "[]", 2000), "[]");

    // A rejected waitUntil retries and the second attempt succeeds.
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__reg.periodicSync.register('retry', { minInterval: 30000 });",
    );
    assert_eq!(
        wait_for(&mut browser, "window.__periodicMsgs.filter(function(m){ return m.tag === 'retry'; }).length", "2", 4000),
        "2"
    );
    pump(&mut browser, 250);
    assert_eq!(count_periodic(&mut browser, "retry"), "2", "no extra attempt after the retry succeeds");
    let attempts = js(
        &mut browser.active_page_mut().unwrap(),
        "JSON.stringify(window.__periodicMsgs.filter(function(m){ return m.tag === 'retry'; }).map(function(m){ return m.attempt; }))",
    );
    assert_eq!(attempts, "[1,2]");
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__retryAfter=''; window.__reg.periodicSync.getTags().then(function(tags){ window.__retryAfter=JSON.stringify(tags); });",
    );
    assert_eq!(wait_for(&mut browser, "window.__retryAfter", "[]", 2000), "[]");

    // Unregister removes a pending tag before delivery.
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__cancel='pending'; window.__reg.periodicSync.register('cancel', { minInterval: 1000 }).then(function(){ return window.__reg.periodicSync.getTags(); }).then(function(tags){ window.__cancelTags=JSON.stringify(tags); return window.__reg.periodicSync.unregister('cancel'); }).then(function(){ return window.__reg.periodicSync.getTags(); }).then(function(tags){ window.__cancelAfter=JSON.stringify(tags); window.__cancel='done'; });",
    );
    assert_eq!(wait_for(&mut browser, "window.__cancel", "done", 2500), "done");
    assert!(js(&mut browser.active_page_mut().unwrap(), "window.__cancelTags").contains("cancel"));
    assert_eq!(js(&mut browser.active_page_mut().unwrap(), "window.__cancelAfter"), "[]");
    pump(&mut browser, 250);
    assert_eq!(count_periodic(&mut browser, "cancel"), "0");

    // Denied permission rejects register with NotAllowedError.
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__deny='pending'; navigator.permissions.query({ name: 'periodic-background-sync' }).then(function(st){ st.state='denied'; return window.__reg.periodicSync.register('blocked', { minInterval: 1000 }); }).then(function(){ window.__deny='resolved'; }, function(e){ window.__deny=(e && e.name) || String(e); });",
    );
    assert_eq!(wait_for(&mut browser, "window.__deny", "NotAllowedError", 2500), "NotAllowedError");
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__denyTags=''; window.__reg.periodicSync.getTags().then(function(tags){ window.__denyTags=JSON.stringify(tags); });",
    );
    assert_eq!(wait_for(&mut browser, "window.__denyTags", "[]", 2000), "[]");
    pump(&mut browser, 200);
    assert_eq!(count_periodic(&mut browser, "blocked"), "0");

    // Restoring permission allows registration again.
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__allow='pending'; navigator.permissions.query({ name: 'periodic-background-sync' }).then(function(st){ st.state='granted'; return window.__reg.periodicSync.register('allowed', { minInterval: 1000 }); }).then(function(){ window.__allow='done'; }, function(e){ window.__allow='ERR:'+e; });",
    );
    assert_eq!(wait_for(&mut browser, "window.__allow", "done", 2500), "done");
    assert_eq!(
        wait_for(&mut browser, "window.__periodicMsgs.filter(function(m){ return m.tag === 'allowed'; }).length", "1", 3000),
        "1"
    );

    // Unregistering the registration clears periodic tags.
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__unreg='pending'; window.__reg.periodicSync.register('drop', { minInterval: 1000 }).then(function(){ return window.__reg.unregister(); }).then(function(ok){ window.__unreg=String(ok); });",
    );
    assert_eq!(wait_for(&mut browser, "window.__unreg", "true", 2500), "true");
    pump(&mut browser, 300);
    assert_eq!(count_periodic(&mut browser, "drop"), "0");
}

// ---------------------------------------------------------------------------
// Permissions API approximation
// ---------------------------------------------------------------------------

const PERMISSIONS_PAGE: &str = r#"<!doctype html><p>permissions</p>"#;

#[test]
fn permissions_query_background_sync_and_periodic_sync_status_events() {
    let server = DynamicServer::start(vec![("/page.html", 200, "text/html", PERMISSIONS_PAGE)]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server.url("/page.html"));

    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__perm='pending'; window.__changes=[]; window.__listenerChanges=0; Promise.all([navigator.permissions.query({ name: 'background-sync' }), navigator.permissions.query({ name: 'periodic-background-sync' })]).then(function(list){ var a=list[0], b=list[1]; window.__a=a; window.__b=b; window.__same=(a===b); window.__names=a.name+','+b.name; window.__states=a.state+','+b.state; a.onchange=function(ev){ window.__changes.push('on:'+ev.type+':'+a.state); }; function l(ev){ window.__listenerChanges++; window.__changes.push('listener:'+ev.type); } a.addEventListener('change', l); a.state='denied'; a.state='granted'; a.removeEventListener('change', l); a.state='denied'; window.__perm='done'; }, function(e){ window.__perm='ERR:'+e; });",
    );
    assert_eq!(wait_for(&mut browser, "window.__perm", "done", 2500), "done");
    assert_eq!(js(&mut browser.active_page_mut().unwrap(), "window.__names"), "background-sync,periodic-background-sync");
    assert_eq!(js(&mut browser.active_page_mut().unwrap(), "window.__states"), "granted,granted");
    assert_eq!(js(&mut browser.active_page_mut().unwrap(), "window.__same"), "false");
    assert_eq!(js(&mut browser.active_page_mut().unwrap(), "String(window.__listenerChanges)"), "2");
    let changes = js(&mut browser.active_page_mut().unwrap(), "JSON.stringify(window.__changes)");
    assert_eq!(
        changes,
        "[\"on:change:denied\",\"listener:change\",\"on:change:granted\",\"listener:change\",\"on:change:denied\"]"
    );
    assert_eq!(js(&mut browser.active_page_mut().unwrap(), "window.__a.state"), "denied");
    assert_eq!(js(&mut browser.active_page_mut().unwrap(), "window.__b.state"), "granted");

    // Querying again returns the same status object and keeps the state.
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__again='pending'; navigator.permissions.query({ name: 'background-sync' }).then(function(st){ window.__again=(st===window.__a)+','+st.state; st.state='granted'; });",
    );
    assert_eq!(wait_for(&mut browser, "window.__again", "true,denied", 2000), "true,denied");

    // Missing descriptor rejects with TypeError.
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__bad='pending'; navigator.permissions.query().then(function(){ window.__bad='resolved'; }, function(e){ window.__bad=(e && e.name) || String(e); });",
    );
    assert_eq!(wait_for(&mut browser, "window.__bad", "TypeError", 2000), "TypeError");
}

// ---------------------------------------------------------------------------
// ServiceWorker inside a dedicated worker
// ---------------------------------------------------------------------------

const DW_PAGE: &str = r#"<!doctype html><script>
window.__msgs = [];
window.__worker = new Worker('./dw-worker.js');
window.__worker.onmessage = function (e) { window.__msgs.push(e.data); };
window.__worker.onerror = function (e) { window.__msgs.push({ kind: 'error', msg: String(e.message || e) }); };
</script>"#;

const DW_WORKER: &str = r#"
var has = !!(navigator.serviceWorker &&
  typeof navigator.serviceWorker.register === 'function' &&
  typeof navigator.serviceWorker.getRegistration === 'function' &&
  typeof navigator.serviceWorker.ready.then === 'function' &&
  'controller' in navigator.serviceWorker);
postMessage({ kind: 'has', has: has });
navigator.serviceWorker.addEventListener('controllerchange', function () {
  postMessage({ kind: 'controllerchange', hasController: !!navigator.serviceWorker.controller });
});
navigator.serviceWorker.register('./dw-sw.js').then(function (reg) {
  postMessage({ kind: 'registered', scope: reg.scope });
  return navigator.serviceWorker.ready;
}).then(function (reg) {
  return navigator.serviceWorker.getRegistration().then(function (got) {
    postMessage({ kind: 'ready', got: !!got, scope: got && got.scope });
  });
}).catch(function (e) {
  postMessage({ kind: 'error', msg: String(e) });
});
"#;

const DW_SW: &str = r#"
self.addEventListener('install', function (e) { e.waitUntil(new Promise(function (r) { setTimeout(r, 20); })); });
self.addEventListener('activate', function (e) { e.waitUntil(self.clients.claim()); });
self.addEventListener('fetch', function (e) {
  if (new URL(e.request.url).pathname === '/dw-data') e.respondWith(new Response('from-sw'));
});
"#;

#[test]
fn sw_in_dedicated_worker_registers_gets_controlled_and_intercepts_page_fetch() {
    let server = DynamicServer::start(vec![
        ("/dw-page.html", 200, "text/html", DW_PAGE),
        ("/dw-worker.js", 200, "text/javascript", DW_WORKER),
        ("/dw-sw.js", 200, "text/javascript", DW_SW),
        ("/dw-data", 200, "text/plain", "from-network"),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server.url("/dw-page.html"));
    assert_eq!(
        wait_for(&mut browser, "window.__msgs.filter(function(m){ return m.kind === 'has'; }).length", "1", 3000),
        "1"
    );
    assert_eq!(
        js(&mut browser.active_page_mut().unwrap(), "String(window.__msgs.filter(function(m){ return m.kind === 'has'; })[0].has)"),
        "true"
    );
    assert_eq!(
        wait_for(&mut browser, "window.__msgs.filter(function(m){ return m.kind === 'registered'; }).length", "1", 4000),
        "1"
    );
    assert_eq!(
        wait_for(&mut browser, "window.__msgs.filter(function(m){ return m.kind === 'ready'; }).length", "1", 4000),
        "1"
    );
    assert_eq!(
        js(&mut browser.active_page_mut().unwrap(), "String(window.__msgs.filter(function(m){ return m.kind === 'ready'; })[0].got)"),
        "true"
    );
    assert_eq!(
        wait_for(&mut browser, "window.__msgs.filter(function(m){ return m.kind === 'controllerchange'; }).length", "1", 4000),
        "1"
    );
    assert_eq!(
        js(&mut browser.active_page_mut().unwrap(), "String(window.__msgs.filter(function(m){ return m.kind === 'controllerchange'; })[0].hasController)"),
        "true"
    );
    assert_eq!(
        js(&mut browser.active_page_mut().unwrap(), "String(window.__msgs.some(function(m){ return m.kind === 'error'; }))"),
        "false"
    );

    // Page fetch under the scope is intercepted by the worker-registered SW.
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__data=''; fetch('/dw-data').then(function(r){ return r.text(); }).then(function(t){ window.__data=t; }, function(e){ window.__data='ERR:'+e; });",
    );
    assert_eq!(wait_for(&mut browser, "window.__data", "from-sw", 3000), "from-sw");
    assert!(
        !server.raw_requests().iter().any(|r| r.starts_with("GET /dw-data ")),
        "intercepted page fetch did not hit the network"
    );
}
