//! Round 111 ServiceWorker follow-ups: update flow, navigation preload and
//! Background Sync against a mutable loopback HTTP server.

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

fn navigate(browser: &mut Browser, url: &str) {
    browser.navigate(url);
    for _ in 0..800 {
        if browser.poll() {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    if let Some(page) = browser.active_page_mut() {
        page.run_event_loop_for(100);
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

    fn set(&self, path: &str, status: u16, content_type: &str, body: &str) {
        self.routes.lock().unwrap().insert(
            path.to_string(),
            RouteData {
                status,
                content_type: content_type.to_string(),
                body: body.as_bytes().to_vec(),
            },
        );
    }

    fn remove(&self, path: &str) {
        self.routes.lock().unwrap().remove(path);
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
// Update flow
// ---------------------------------------------------------------------------

const UPDATE_PAGE: &str = r#"<!doctype html><script>
window.__ready = false;
window.__reg = null;
navigator.serviceWorker.register('./update-sw.js').then(function (r) { window.__reg = r; });
navigator.serviceWorker.ready.then(function (r) { window.__reg = r; window.__ready = true; });
</script>"#;

const VIEW_PAGE: &str = r#"<!doctype html><p>view</p>"#;

const UPDATE_V1: &str = r#"
self.addEventListener('install', function (e) { e.waitUntil(new Promise(function (r) { setTimeout(r, 20); })); });
self.addEventListener('activate', function (e) { e.waitUntil(self.clients.claim()); });
self.addEventListener('fetch', function (e) {
  if (new URL(e.request.url).pathname === '/ver') e.respondWith(new Response('v1'));
});
"#;

const UPDATE_V2: &str = r#"
self.addEventListener('install', function (e) { e.waitUntil(new Promise(function (r) { setTimeout(r, 350); })); });
self.addEventListener('activate', function (e) { e.waitUntil(self.clients.claim()); });
self.addEventListener('fetch', function (e) {
  if (new URL(e.request.url).pathname === '/ver') e.respondWith(new Response('v2'));
});
"#;

const UPDATE_V2_REGISTER: &str = r#"
self.addEventListener('install', function (e) { e.waitUntil(new Promise(function (r) { setTimeout(r, 80); })); });
self.addEventListener('activate', function (e) { e.waitUntil(self.clients.claim()); });
self.addEventListener('fetch', function (e) {
  if (new URL(e.request.url).pathname === '/ver') e.respondWith(new Response('v2-register'));
});
"#;

const UPDATE_BAD_INSTALL: &str = r#"
self.addEventListener('install', function (e) { e.waitUntil(Promise.reject(new Error('install failed'))); });
self.addEventListener('activate', function (e) { e.waitUntil(self.clients.claim()); });
self.addEventListener('fetch', function (e) {
  if (new URL(e.request.url).pathname === '/ver') e.respondWith(new Response('v-bad'));
});
"#;

fn fetch_version(browser: &mut Browser) -> String {
    js(
        browser.active_page_mut().unwrap(),
        "window.__ver=''; fetch('/ver').then(function(r){ return r.text(); }).then(function(t){ window.__ver=t; }, function(e){ window.__ver='ERR:'+e; });",
    );
    wait_for(browser, "window.__ver", "v1", 2500)
}

#[test]
fn sw_update_changed_script_fires_updatefound_and_waits_then_takes_over() {
    let server = DynamicServer::start(vec![
        ("/page.html", 200, "text/html", UPDATE_PAGE),
        ("/view.html", 200, "text/html", VIEW_PAGE),
        ("/update-sw.js", 200, "text/javascript", UPDATE_V1),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server.url("/page.html"));
    assert_eq!(wait_for(&mut browser, "window.__ready", "true", 3000), "true");
    assert_eq!(
        wait_for(&mut browser, "navigator.serviceWorker.controller !== null", "true", 2500),
        "true"
    );
    assert_eq!(fetch_version(&mut browser), "v1");

    server.set("/update-sw.js", 200, "text/javascript", UPDATE_V2);
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__uf = 0; window.__reg.addEventListener('updatefound', function(){ window.__uf++; }); window.__up='pending'; window.__reg.update().then(function(r){ window.__up='resolved'; window.__reg=r; }, function(e){ window.__up='error:'+(e && e.name); });",
    );
    assert_eq!(wait_for(&mut browser, "window.__up", "resolved", 2500), "resolved");
    assert_eq!(wait_for(&mut browser, "window.__uf", "1", 2500), "1");
    assert_eq!(
        wait_for(&mut browser, "window.__reg.installing && window.__reg.installing.state", "installing", 1500),
        "installing"
    );
    assert_eq!(
        wait_for(&mut browser, "window.__reg.active && window.__reg.active.state", "activated", 1500),
        "activated"
    );
    assert_eq!(fetch_version(&mut browser), "v1", "old worker stays active while the new one installs");
    assert_eq!(
        wait_for(&mut browser, "window.__reg.waiting && window.__reg.waiting.state", "installed", 3500),
        "installed"
    );
    assert_eq!(
        wait_for(&mut browser, "window.__reg.installing === null && window.__reg.waiting !== null", "true", 2000),
        "true"
    );
    assert_eq!(
        js(&mut browser.active_page_mut().unwrap(), "window.__reg.active.state"),
        "activated"
    );
    assert_eq!(js(&mut browser.active_page_mut().unwrap(), "window.__uf"), "1");
    assert_eq!(fetch_version(&mut browser), "v1", "waiting worker does not control the old page");

    // Closing the controlled page lets the waiting worker activate.
    browser.close_tab(0);
    pump(&mut browser, 250);
    navigate(&mut browser, &server.url("/view.html"));
    let page = browser.active_page_mut().expect("view page");
    assert_ne!(js(page, "navigator.serviceWorker.controller ? 'yes' : 'no'"), "no");
    js(
        browser.active_page_mut().unwrap(),
        "window.__ver=''; fetch('/ver').then(function(r){ return r.text(); }).then(function(t){ window.__ver=t; });",
    );
    assert_eq!(wait_for(&mut browser, "window.__ver", "v2", 3000), "v2");
}

#[test]
fn sw_register_runs_update_check_for_changed_script() {
    let server = DynamicServer::start(vec![
        ("/page.html", 200, "text/html", UPDATE_PAGE),
        ("/update-sw.js", 200, "text/javascript", UPDATE_V1),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server.url("/page.html"));
    assert_eq!(wait_for(&mut browser, "window.__ready", "true", 3000), "true");
    assert_eq!(
        wait_for(&mut browser, "navigator.serviceWorker.controller !== null", "true", 2500),
        "true"
    );
    server.set("/update-sw.js", 200, "text/javascript", UPDATE_V2_REGISTER);
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__uf = 0; window.__reg.addEventListener('updatefound', function(){ window.__uf++; }); window.__re='pending'; navigator.serviceWorker.register('./update-sw.js').then(function(r){ window.__re='ok'; }, function(e){ window.__re='error'; });",
    );
    assert_eq!(wait_for(&mut browser, "window.__re", "ok", 2500), "ok");
    assert_eq!(wait_for(&mut browser, "window.__uf", "1", 2500), "1");
    assert_eq!(
        wait_for(&mut browser, "window.__reg.waiting && window.__reg.waiting.state", "installed", 3000),
        "installed"
    );
    assert_eq!(
        js(&mut browser.active_page_mut().unwrap(), "window.__reg.active.state"),
        "activated"
    );
    assert_eq!(fetch_version(&mut browser), "v1");
}

#[test]
fn sw_update_identical_script_has_no_update_or_event() {
    let server = DynamicServer::start(vec![
        ("/page.html", 200, "text/html", UPDATE_PAGE),
        ("/update-sw.js", 200, "text/javascript", UPDATE_V1),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server.url("/page.html"));
    assert_eq!(wait_for(&mut browser, "window.__ready", "true", 3000), "true");
    assert_eq!(
        wait_for(&mut browser, "navigator.serviceWorker.controller !== null", "true", 2500),
        "true"
    );
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__uf = 0; window.__reg.addEventListener('updatefound', function(){ window.__uf++; }); window.__up='pending'; window.__reg.update().then(function(){ window.__up='resolved'; }, function(e){ window.__up='error'; }); window.__re='pending'; navigator.serviceWorker.register('./update-sw.js').then(function(){ window.__re='resolved'; }, function(e){ window.__re='error'; });",
    );
    assert_eq!(wait_for(&mut browser, "window.__up", "resolved", 2500), "resolved");
    assert_eq!(wait_for(&mut browser, "window.__re", "resolved", 2500), "resolved");
    pump(&mut browser, 250);
    assert_eq!(js(&mut browser.active_page_mut().unwrap(), "window.__uf"), "0");
    assert_eq!(
        js(&mut browser.active_page_mut().unwrap(), "window.__reg.installing === null && window.__reg.waiting === null && window.__reg.active !== null"),
        "true"
    );
    assert_eq!(fetch_version(&mut browser), "v1");
}

#[test]
fn sw_failed_install_discards_new_worker_and_keeps_old_active() {
    let server = DynamicServer::start(vec![
        ("/page.html", 200, "text/html", UPDATE_PAGE),
        ("/update-sw.js", 200, "text/javascript", UPDATE_V1),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server.url("/page.html"));
    assert_eq!(wait_for(&mut browser, "window.__ready", "true", 3000), "true");
    assert_eq!(
        wait_for(&mut browser, "navigator.serviceWorker.controller !== null", "true", 2500),
        "true"
    );
    server.set("/update-sw.js", 200, "text/javascript", UPDATE_BAD_INSTALL);
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__uf = 0; window.__reg.addEventListener('updatefound', function(){ window.__uf++; }); window.__up='pending'; window.__reg.update().then(function(){ window.__up='resolved'; }, function(e){ window.__up='error'; });",
    );
    assert_eq!(wait_for(&mut browser, "window.__up", "resolved", 2500), "resolved");
    assert_eq!(wait_for(&mut browser, "window.__uf", "1", 2500), "1");
    assert_eq!(
        wait_for(
            &mut browser,
            "window.__reg.installing === null && window.__reg.waiting === null && window.__reg.active && window.__reg.active.state === 'activated'",
            "true",
            3000
        ),
        "true"
    );
    assert_eq!(fetch_version(&mut browser), "v1");
    assert_eq!(
        js(&mut browser.active_page_mut().unwrap(), "window.__reg.active.scriptURL"),
        server.url("/update-sw.js")
    );
}

#[test]
fn sw_update_script_404_keeps_old_active() {
    let server = DynamicServer::start(vec![
        ("/page.html", 200, "text/html", UPDATE_PAGE),
        ("/update-sw.js", 200, "text/javascript", UPDATE_V1),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server.url("/page.html"));
    assert_eq!(wait_for(&mut browser, "window.__ready", "true", 3000), "true");
    assert_eq!(
        wait_for(&mut browser, "navigator.serviceWorker.controller !== null", "true", 2500),
        "true"
    );
    server.remove("/update-sw.js");
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__uf = 0; window.__reg.addEventListener('updatefound', function(){ window.__uf++; }); window.__up='pending'; window.__reg.update().then(function(){ window.__up='resolved'; }, function(e){ window.__up='error:'+(e && e.name); });",
    );
    assert_eq!(
        wait_for(&mut browser, "window.__up", "error:TypeError", 2500),
        "error:TypeError"
    );
    pump(&mut browser, 200);
    assert_eq!(js(&mut browser.active_page_mut().unwrap(), "window.__uf"), "0");
    assert_eq!(
        js(&mut browser.active_page_mut().unwrap(), "window.__reg.installing === null && window.__reg.waiting === null && window.__reg.active !== null"),
        "true"
    );
    assert_eq!(fetch_version(&mut browser), "v1");
}

// ---------------------------------------------------------------------------
// Navigation preload
// ---------------------------------------------------------------------------

const NAV_PAGE: &str = r#"<!doctype html><script>
window.__ready = false;
navigator.serviceWorker.register('./navpreload-sw.js').then(function () {});
navigator.serviceWorker.ready.then(function () { window.__ready = true; });
</script>"#;

const PRELOAD_SW: &str = r#"
self.addEventListener('install', function (e) { e.waitUntil(self.skipWaiting()); });
self.addEventListener('activate', function (e) { e.waitUntil(self.clients.claim()); });
self.addEventListener('fetch', function (e) {
  var u = new URL(e.request.url);
  if (e.request.mode === 'navigate' && u.pathname === '/preloaded.html') {
    e.respondWith(e.preloadResponse.then(function (resp) {
      if (!resp) {
        return new Response('<!doctype html><script>window.__preInfo={has:false,value:\'undefined\'};</script>', { headers: { 'Content-Type': 'text/html' } });
      }
      return resp.text().then(function (text) {
        return new Response('<!doctype html><script>window.__preInfo={has:true,status:' + resp.status + ',text:' + JSON.stringify(text) + '};</script>', { headers: { 'Content-Type': 'text/html' } });
      });
    }));
  }
});
"#;

fn preload_requests(server: &DynamicServer) -> Vec<String> {
    server
        .raw_requests()
        .into_iter()
        .filter(|r| {
            let first = r.lines().next().unwrap_or("");
            first.contains(" /preloaded.html")
        })
        .collect()
}

fn has_preload_header(request: &str, value: &str) -> bool {
    request
        .to_ascii_lowercase()
        .contains(&format!("service-worker-navigation-preload: {}", value.to_ascii_lowercase()))
}

#[test]
fn sw_navigation_preload_state_header_and_disabled_undefined() {
    let server = DynamicServer::start(vec![
        ("/page.html", 200, "text/html", NAV_PAGE),
        ("/navpreload-sw.js", 200, "text/javascript", PRELOAD_SW),
        ("/preloaded.html", 200, "text/html", "PRELOAD-BODY"),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server.url("/page.html"));
    assert_eq!(wait_for(&mut browser, "window.__ready", "true", 3000), "true");
    assert_eq!(
        wait_for(&mut browser, "navigator.serviceWorker.controller !== null", "true", 2500),
        "true"
    );

    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__default='pending'; navigator.serviceWorker.ready.then(function(reg){ return reg.navigationPreload.getState(); }).then(function(s){ window.__default=JSON.stringify(s); });",
    );
    assert_eq!(
        wait_for(&mut browser, "window.__default", "{\"enabled\":false,\"headerValue\":\"true\"}", 2000),
        "{\"enabled\":false,\"headerValue\":\"true\"}"
    );
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__nav='pending'; navigator.serviceWorker.ready.then(function(reg){ window.__reg=reg; return reg.navigationPreload.enable(); }).then(function(){ return window.__reg.navigationPreload.setHeaderValue('custom-preload'); }).then(function(){ return window.__reg.navigationPreload.getState(); }).then(function(s){ window.__nav=JSON.stringify(s); });",
    );
    assert_eq!(
        wait_for(&mut browser, "window.__nav", "{\"enabled\":true,\"headerValue\":\"custom-preload\"}", 2000),
        "{\"enabled\":true,\"headerValue\":\"custom-preload\"}"
    );

    navigate(&mut browser, &server.url("/preloaded.html"));
    assert_eq!(wait_for(&mut browser, "String(window.__preInfo && window.__preInfo.has)", "true", 3000), "true");
    assert_eq!(js(&mut browser.active_page_mut().unwrap(), "window.__preInfo.status"), "200");
    assert_eq!(js(&mut browser.active_page_mut().unwrap(), "window.__preInfo.text"), "PRELOAD-BODY");
    let reqs = preload_requests(&server);
    assert!(
        reqs.iter().any(|r| has_preload_header(r, "custom-preload")),
        "preload request carries the custom header: {reqs:?}"
    );
    assert_eq!(reqs.len(), 1, "worker response uses the single preloaded network response: {reqs:?}");

    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__dis='pending'; navigator.serviceWorker.ready.then(function(reg){ return reg.navigationPreload.disable().then(function(){ return reg.navigationPreload.getState(); }); }).then(function(s){ window.__dis=JSON.stringify(s); });",
    );
    assert_eq!(
        wait_for(&mut browser, "window.__dis", "{\"enabled\":false,\"headerValue\":\"custom-preload\"}", 2000),
        "{\"enabled\":false,\"headerValue\":\"custom-preload\"}"
    );
    navigate(&mut browser, &server.url("/preloaded.html?second=1"));
    assert_eq!(wait_for(&mut browser, "String(window.__preInfo && window.__preInfo.has)", "false", 3000), "false");
    assert_eq!(js(&mut browser.active_page_mut().unwrap(), "window.__preInfo.value"), "undefined");
    assert_eq!(preload_requests(&server).len(), 1, "disabled preload sends no preload request");
}

// ---------------------------------------------------------------------------
// Background Sync
// ---------------------------------------------------------------------------

const SYNC_PAGE: &str = r#"<!doctype html><script>
window.__ready = false;
window.__reg = null;
window.__syncMsgs = [];
navigator.serviceWorker.addEventListener('message', function (e) {
  if (e.data && e.data.kind === 'sync') window.__syncMsgs.push(e.data);
});
navigator.serviceWorker.register('./sync-sw.js').then(function (r) { window.__reg = r; });
navigator.serviceWorker.ready.then(function () { window.__ready = true; });
</script>"#;

const SYNC_SW: &str = r#"
self.__counts = {};
self.__activated = false;
self.addEventListener('install', function (e) { e.waitUntil(new Promise(function (r) { setTimeout(r, 20); })); });
self.addEventListener('activate', function (e) { self.__activated = true; e.waitUntil(self.clients.claim()); });
self.addEventListener('sync', function (e) {
  var tag = e.tag;
  self.__counts[tag] = (self.__counts[tag] || 0) + 1;
  var n = self.__counts[tag];
  var delayed = new Promise(function (resolve) { setTimeout(resolve, 60); });
  var notify = delayed.then(function () {
    return self.clients.matchAll({ includeUncontrolled: true }).then(function (list) {
      for (var i = 0; i < list.length; i++) {
        list[i].postMessage({ kind: 'sync', tag: tag, attempt: n, activated: !!self.__activated });
      }
    });
  });
  if (tag === 'retry' && n === 1) {
    e.waitUntil(notify.then(function () { return Promise.reject(new Error('sync-fail')); }));
  } else {
    e.waitUntil(notify);
  }
});
"#;

fn count_sync(browser: &mut Browser, tag: &str) -> String {
    js(
        browser.active_page_mut().unwrap(),
        &format!(
            "window.__syncMsgs.filter(function(m){{ return m.tag === '{}'; }}).length",
            tag
        ),
    )
}

#[test]
fn sw_background_sync_schedules_once_retries_and_clears_tags() {
    let server = DynamicServer::start(vec![
        ("/page.html", 200, "text/html", SYNC_PAGE),
        ("/sync-sw.js", 200, "text/javascript", SYNC_SW),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server.url("/page.html"));
    assert_eq!(wait_for(&mut browser, "window.__ready", "true", 3000), "true");
    assert_eq!(
        wait_for(&mut browser, "navigator.serviceWorker.controller !== null", "true", 2500),
        "true"
    );

    // Registering twice before delivery schedules one event and keeps one tag.
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__dup='pending'; window.__reg.sync.register('one').then(function(){ return window.__reg.sync.register('one'); }).then(function(){ return window.__reg.sync.getTags(); }).then(function(tags){ window.__tags=JSON.stringify(tags); window.__dup='done'; });",
    );
    assert_eq!(wait_for(&mut browser, "window.__dup", "done", 2500), "done");
    let tags = js(&mut browser.active_page_mut().unwrap(), "window.__tags");
    assert!(tags.contains("one"), "getTags reports the pending tag: {tags}");
    assert_eq!(wait_for(&mut browser, "window.__syncMsgs.filter(function(m){ return m.tag === 'one'; }).length", "1", 3000), "1");
    pump(&mut browser, 200);
    assert_eq!(count_sync(&mut browser, "one"), "1", "duplicate registration did not duplicate the event");
    assert_eq!(js(&mut browser.active_page_mut().unwrap(), "window.__syncMsgs[0] && window.__syncMsgs[0].activated"), "true");
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__afterTags=''; window.__reg.sync.getTags().then(function(tags){ window.__afterTags=JSON.stringify(tags); });",
    );
    assert_eq!(wait_for(&mut browser, "window.__afterTags", "[]", 2000), "[]");

    // A rejected waitUntil re-queues the tag and the second attempt succeeds.
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__reg.sync.register('retry');",
    );
    assert_eq!(wait_for(&mut browser, "window.__syncMsgs.filter(function(m){ return m.tag === 'retry'; }).length", "2", 4000), "2");
    pump(&mut browser, 250);
    assert_eq!(count_sync(&mut browser, "retry"), "2", "no extra attempt after the retry succeeds");
    let attempts = js(
        &mut browser.active_page_mut().unwrap(),
        "JSON.stringify(window.__syncMsgs.filter(function(m){ return m.tag === 'retry'; }).map(function(m){ return m.attempt; }))",
    );
    assert_eq!(attempts, "[1,2]");
    let retry_activated = js(
        &mut browser.active_page_mut().unwrap(),
        "String(window.__syncMsgs.filter(function(m){ return m.tag === 'retry'; }).every(function(m){ return m.activated; }))",
    );
    assert_eq!(retry_activated, "true", "sync events run on the activated worker event loop");
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__retryAfter=''; window.__reg.sync.getTags().then(function(tags){ window.__retryAfter=JSON.stringify(tags); });",
    );
    assert_eq!(wait_for(&mut browser, "window.__retryAfter", "[]", 2000), "[]");

    // Removing a pending tag with sync.unregister prevents the event.
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__cancel='pending'; window.__reg.sync.register('cancel').then(function(){ return window.__reg.sync.getTags(); }).then(function(tags){ window.__cancelTags=JSON.stringify(tags); return window.__reg.sync.unregister('cancel'); }).then(function(removed){ window.__cancelRemoved=String(removed); return window.__reg.sync.getTags(); }).then(function(tags){ window.__cancelAfter=JSON.stringify(tags); window.__cancel='done'; });",
    );
    assert_eq!(wait_for(&mut browser, "window.__cancel", "done", 2500), "done");
    assert!(js(&mut browser.active_page_mut().unwrap(), "window.__cancelTags").contains("cancel"));
    assert_eq!(js(&mut browser.active_page_mut().unwrap(), "window.__cancelRemoved"), "true");
    assert_eq!(js(&mut browser.active_page_mut().unwrap(), "window.__cancelAfter"), "[]");
    pump(&mut browser, 250);
    assert_eq!(count_sync(&mut browser, "cancel"), "0");

    // Unregistering the registration clears its pending tags and worker.
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__unreg='pending'; window.__reg.sync.register('drop').then(function(){ return window.__reg.unregister(); }).then(function(ok){ window.__unreg=String(ok); });",
    );
    assert_eq!(wait_for(&mut browser, "window.__unreg", "true", 2500), "true");
    pump(&mut browser, 300);
    assert_eq!(count_sync(&mut browser, "drop"), "0");
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__afterUnreg='pending'; navigator.serviceWorker.getRegistration().then(function(r){ window.__afterUnreg = r ? 'some' : 'none'; });",
    );
    assert_eq!(wait_for(&mut browser, "window.__afterUnreg", "none", 2000), "none");
}
