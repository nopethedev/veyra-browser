//! ServiceWorker registration, lifecycle, interception, Cache Storage,
//! messaging, scope limits and unregister behaviour on loopback servers.

use std::time::{Duration, Instant};

use veyra_common::Size;
use veyra_engine::{Browser, Page};
use veyra_net::testserver::{Route, TestServer};

fn js(page: &mut Page, script: &str) -> String {
    match page.js.eval_script(script) {
        Ok(v) => page.js.to_string(&v).unwrap_or_else(|e| format!("<{e}>")),
        Err(e) => format!("<JS error: {e}>"),
    }
}

fn open(browser: &mut Browser, server: &TestServer, path: &str) {
    browser.navigate(&server.url(path));
    for _ in 0..400 {
        if browser.poll() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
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
        std::thread::sleep(Duration::from_millis(5));
    }
    if let Some(page) = browser.active_page_mut() {
        page.run_event_loop_for(100);
    }
}

const PAGE: &str = r#"<!doctype html><script>
window.__logs = [];
window.__changes = [];
navigator.serviceWorker.addEventListener('message', function (e) { window.__logs.push({ data: e.data, ports: e.ports.length }); });
navigator.serviceWorker.addEventListener('controllerchange', function () { window.__changes.push(navigator.serviceWorker.controller ? 'controlled' : 'none'); });
window.__ready = false;
navigator.serviceWorker.register('./sw.js').then(function (r) { window.__reg = r; window.__scope = r.scope; });
navigator.serviceWorker.ready.then(function (r) { window.__ready = true; window.__readyScope = r.scope; });
</script>"#;

const SW: &str = r#"
self.addEventListener('install', function (e) {
  self.__seenScope = self.scope;
  self.__hasRegistration = !!self.registration && self.registration.scope === self.scope;
});
self.addEventListener('activate', function (e) {
  e.waitUntil(self.clients.claim());
});
self.addEventListener('fetch', function (e) {
  var u = new URL(e.request.url);
  if (u.pathname === '/hello') {
    e.respondWith(new Response('from-sw:' + e.request.method + ':' + e.request.destination + ':' + e.request.mode + ':' + (e.request.headers.get('X-Test') || 'none'), {
      status: 200, headers: { 'Content-Type': 'text/plain' }
    }));
  }
});
"#;

#[test]
fn sw_register_install_activate_and_intercept_fetch() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", PAGE),
        Route::new("/sw.js", 200, "text/javascript", SW),
        Route::new("/hello", 200, "text/plain", "from-network"),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server, "/page.html");
    let scope = wait_for(&mut browser, "window.__scope || ''", &server.url("/"), 2000);
    assert_eq!(scope, server.url("/"), "default scope is the script directory");
    assert_eq!(wait_for(&mut browser, "window.__ready", "true", 2000), "true");
    assert_eq!(
        wait_for(&mut browser, "navigator.serviceWorker.controller !== null", "true", 2000),
        "true"
    );
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__out=''; fetch('/hello', { headers: { 'X-Test': 'abc' } }).then(function(r){return r.text();}).then(function(t){window.__out=t;}, function(e){window.__out='ERR:'+e;});",
    );
    let out = wait_for(&mut browser, "window.__out", "from-sw:GET::cors:abc", 2000);
    assert_eq!(out, "from-sw:GET::cors:abc");
    assert_eq!(
        wait_for(&mut browser, "window.__changes.indexOf('controlled') >= 0", "true", 2000),
        "true"
    );
}

const OFFLINE_PAGE: &str = r#"<!doctype html><script>
window.__ready = false;
navigator.serviceWorker.register('/sw.js').then(function(r){ return navigator.serviceWorker.ready; }).then(function(){ window.__ready = true; });
</script>"#;

const OFFLINE_SW: &str = r#"
self.addEventListener('install', function (e) {
  e.waitUntil(caches.open('offline-v1').then(function (c) {
    return c.add('/cached.txt').then(function () { return c.add('/offline.html'); });
  }));
});
self.addEventListener('activate', function (e) { e.waitUntil(self.clients.claim()); });
self.addEventListener('fetch', function (e) {
  var path = new URL(e.request.url).pathname;
  if (path === '/cached.txt' || path === '/offline.html') {
    e.respondWith(caches.match(e.request));
  }
});
"#;

#[test]
fn sw_serves_cached_fetch_and_navigation_offline() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", OFFLINE_PAGE),
        Route::new("/sw.js", 200, "text/javascript", OFFLINE_SW),
        Route::new("/cached.txt", 200, "text/plain", "cached while online"),
        Route::new("/offline.html", 200, "text/html", "<!doctype html><body><h1>Offline page</h1></body>"),
    ]);
    let offline_url = server.url("/offline.html");
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server, "/page.html");
    assert_eq!(wait_for(&mut browser, "window.__ready", "true", 3000), "true");
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__out=''; fetch('/cached.txt').then(function(r){return r.text();}).then(function(t){window.__out=t;}, function(e){window.__out='ERR:'+e;});",
    );
    assert_eq!(wait_for(&mut browser, "window.__out", "cached while online", 2000), "cached while online");

    // Stop the local server: both the fetch and an in-scope navigation must be
    // answered from the ServiceWorker cache.
    drop(server);
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__out=''; fetch('/cached.txt').then(function(r){return r.text();}).then(function(t){window.__out=t;}, function(e){window.__out='ERR:'+e;});",
    );
    let out = wait_for(&mut browser, "window.__out", "cached while online", 3000);
    assert_eq!(out, "cached while online");

    navigate(&mut browser, &offline_url);
    let page = browser.active_page_mut().expect("offline page");
    let text = js(page, "document.body ? document.body.textContent : ''");
    assert!(text.contains("Offline page"), "offline navigation from cache: {text}");
}

const PASSTHROUGH_SW: &str = r#"
self.addEventListener('install', function (e) { e.waitUntil(self.skipWaiting()); });
self.addEventListener('activate', function (e) { e.waitUntil(self.clients.claim()); });
self.addEventListener('fetch', function (e) {
  var path = new URL(e.request.url).pathname;
  if (path === '/sw-handled') {
    e.respondWith(Promise.resolve(new Response('sw-handled-body')));
  } else if (path === '/worker-fetch') {
    e.respondWith(fetch('/network.txt'));
  }
  // No respondWith for other URLs: normal network path.
});
"#;

#[test]
fn sw_network_passthrough_without_respond_with() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", OFFLINE_PAGE),
        Route::new("/sw.js", 200, "text/javascript", PASSTHROUGH_SW),
        Route::new("/network.txt", 200, "text/plain", "plain network"),
        Route::new("/sw-handled", 200, "text/plain", "should not be used"),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server, "/page.html");
    assert_eq!(wait_for(&mut browser, "window.__ready", "true", 3000), "true");
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__out=''; fetch('/network.txt').then(function(r){return r.text();}).then(function(t){window.__out=t;}, function(e){window.__out='ERR:'+e;});",
    );
    assert_eq!(wait_for(&mut browser, "window.__out", "plain network", 2000), "plain network");
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__handled=''; fetch('/sw-handled').then(function(r){return r.text();}).then(function(t){window.__handled=t;});",
    );
    assert_eq!(wait_for(&mut browser, "window.__handled", "sw-handled-body", 2000), "sw-handled-body");
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__wf=''; fetch('/worker-fetch').then(function(r){return r.text();}).then(function(t){window.__wf=t;}, function(e){window.__wf='ERR:'+e;});",
    );
    assert_eq!(wait_for(&mut browser, "window.__wf", "plain network", 2000), "plain network");
    let requests = server.requests.lock().unwrap();
    assert!(requests.iter().any(|r| r.contains("/network.txt")), "passthrough reached server");
    assert!(!requests.iter().any(|r| r.contains("/sw-handled")), "handled request did not reach server");
    assert!(!requests.iter().any(|r| r.contains("/worker-fetch")), "worker fetch response came from worker network fetch");
}

const CACHE_PAGE: &str = r#"<!doctype html><script>
window.__cacheDone = false;
window.__cacheErr = '';
window.__vals = {};
var c;
caches.open('v1')
  .then(function (c1) { c = c1; return c.add('/data.txt'); })
  .then(function () { return c.match('/data.txt'); })
  .then(function (r) { return r.text(); })
  .then(function (t) {
    window.__vals.add = t;
    return c.put(new Request('/search?q=1'), new Response('search-body', { status: 200, headers: { 'Content-Type': 'text/plain' } }));
  })
  .then(function () { return c.match('/search?q=2', { ignoreSearch: true }); })
  .then(function (r) { return r.text(); })
  .then(function (t) {
    window.__vals.ignoreSearch = t;
    return c.put(new Request('/vary', { headers: { 'X-Test': 'one' } }), new Response('vary-body', { headers: { 'Vary': 'X-Test' } }));
  })
  .then(function () { return c.match(new Request('/vary', { headers: { 'X-Test': 'two' } })); })
  .then(function (r) { window.__vals.varyMismatch = r ? 'matched' : 'miss'; return c.match(new Request('/vary', { headers: { 'X-Test': 'two' } }), { ignoreVary: true }).then(function (r2) { return r2 ? r2.text() : 'miss'; }); })
  .then(function (t) {
    window.__vals.ignoreVary = t;
    return c.matchAll('/search?q=9', { ignoreSearch: true });
  })
  .then(function (arr) { window.__vals.matchAll = arr.length; return c.keys(); })
  .then(function (keys) {
    window.__vals.keys = keys.map(function (k) { return k.url; }).join(',');
    return caches.match('/data.txt');
  })
  .then(function (r) { return r ? r.text() : 'miss'; })
  .then(function (t) {
    window.__vals.any = t;
    return c.delete('/data.txt');
  })
  .then(function (ok) {
    window.__vals.deleted = ok;
    return c.match('/data.txt');
  })
  .then(function (r) { window.__vals.afterDelete = r ? 'present' : 'absent'; return caches.has('v1'); })
  .then(function (has) { window.__vals.has = has; return caches.delete('v1'); })
  .then(function (gone) { window.__vals.gone = gone; return caches.has('v1'); })
  .then(function (has2) { window.__vals.hasAfter = has2; window.__cacheDone = true; },
        function (e) { window.__cacheErr = String(e && e.stack || e); window.__cacheDone = true; });
</script>"#;

#[test]
fn cache_api_add_put_match_vary_delete_and_storage() {
    let server = TestServer::start(vec![
        Route::new("/cache.html", 200, "text/html", CACHE_PAGE),
        Route::new("/data.txt", 200, "text/plain", "data-from-server"),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    navigate(&mut browser, &server.url("/cache.html"));
    assert_eq!(wait_for(&mut browser, "window.__cacheDone", "true", 3000), "true");
    let page = browser.active_page_mut().unwrap();
    let err = js(page, "window.__cacheErr");
    assert!(err.is_empty(), "cache script error: {err}");
    assert_eq!(js(page, "window.__vals.add"), "data-from-server");
    assert_eq!(js(page, "window.__vals.ignoreSearch"), "search-body");
    assert_eq!(js(page, "window.__vals.varyMismatch"), "miss");
    assert_eq!(js(page, "window.__vals.ignoreVary"), "vary-body");
    assert_eq!(js(page, "window.__vals.matchAll"), "1");
    assert!(js(page, "window.__vals.keys").contains("/search?q=1"));
    assert_eq!(js(page, "window.__vals.any"), "data-from-server");
    assert_eq!(js(page, "window.__vals.deleted"), "true");
    assert_eq!(js(page, "window.__vals.afterDelete"), "absent");
    assert_eq!(js(page, "window.__vals.has"), "true");
    assert_eq!(js(page, "window.__vals.gone"), "true");
    assert_eq!(js(page, "window.__vals.hasAfter"), "false");
}

const SCOPE_PAGE: &str = r#"<!doctype html><script>
window.__ready = false;
navigator.serviceWorker.register('/app/sw.js', { scope: '/app/' }).then(function (r) {
  window.__scope = r.scope;
  return navigator.serviceWorker.ready;
}).then(function () { window.__ready = true; });
</script>"#;

const SCOPE_SW: &str = r#"
self.addEventListener('install', function (e) { e.waitUntil(self.skipWaiting()); });
self.addEventListener('activate', function (e) { e.waitUntil(self.clients.claim()); });
self.addEventListener('fetch', function (e) {
  e.respondWith(new Response('sw:' + new URL(e.request.url).pathname));
});
"#;

const VALIDATION_PAGE: &str = r#"<!doctype html><script>
window.__results = {};
function record(name, p) {
  return p.then(function (r) { window.__results[name] = 'ok:' + r.scope; },
                function (e) { window.__results[name] = (e && e.name) + ':' + (e && e.message); });
}
record('broader', navigator.serviceWorker.register('/app/sub/sw.js', { scope: '/app/' }));
record('cross', navigator.serviceWorker.register('http://127.0.0.1:1/sw.js'));
record('scriptOutsideScope', navigator.serviceWorker.register('/sw.js', { scope: '/app/' }));
window.__validationDone = false;
Promise.all([
  record('broader2', navigator.serviceWorker.register('/app/sub/sw.js', { scope: '/app/' })),
  record('cross2', navigator.serviceWorker.register('http://127.0.0.1:1/sw.js')),
  record('outside', navigator.serviceWorker.register('/sw.js', { scope: '/app/' }))
]).then(function () { window.__validationDone = true; });
</script>"#;

#[test]
fn sw_scope_boundary_not_intercepted_and_registration_validation() {
    let server = TestServer::start(vec![
        Route::new("/app/page.html", 200, "text/html", SCOPE_PAGE),
        Route::new("/app/sw.js", 200, "text/javascript", SCOPE_SW),
        Route::new("/outside.txt", 200, "text/plain", "outside-network"),
        Route::new("/app/sub/sw.js", 200, "text/javascript", SCOPE_SW),
        Route::new("/validate.html", 200, "text/html", VALIDATION_PAGE),
        Route::new("/sw.js", 200, "text/javascript", SCOPE_SW),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server, "/app/page.html");
    assert_eq!(wait_for(&mut browser, "window.__ready", "true", 3000), "true");
    assert_eq!(wait_for(&mut browser, "window.__scope || ''", &server.url("/app/"), 2000), server.url("/app/"));
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__in=''; window.__out=''; fetch('/app/inside').then(function(r){return r.text();}).then(function(t){window.__in=t;}); fetch('/outside.txt').then(function(r){return r.text();}).then(function(t){window.__out=t;});",
    );
    assert_eq!(wait_for(&mut browser, "window.__in", "sw:/app/inside", 2000), "sw:/app/inside");
    assert_eq!(wait_for(&mut browser, "window.__out", "outside-network", 2000), "outside-network");

    navigate(&mut browser, &server.url("/validate.html"));
    assert_eq!(wait_for(&mut browser, "window.__validationDone", "true", 3000), "true");
    let page = browser.active_page_mut().unwrap();
    let broader = js(page, "window.__results.broader2");
    assert!(broader.starts_with("SecurityError:"), "scope broader than script directory: {broader}");
    let cross = js(page, "window.__results.cross2");
    assert!(cross.starts_with("SecurityError:"), "cross-origin script: {cross}");
    let outside = js(page, "window.__results.outside");
    assert!(outside.starts_with("ok:"), "Chrome allows a narrower scope with the script above it: {outside}");
}

const V1_SW: &str = r#"
self.addEventListener('install', function (e) { e.waitUntil(self.skipWaiting()); });
self.addEventListener('activate', function (e) { e.waitUntil(self.clients.claim()); });
self.addEventListener('fetch', function (e) { e.respondWith(new Response('version-1')); });
"#;

const V2_WAIT_SW: &str = r#"
self.addEventListener('fetch', function (e) { e.respondWith(new Response('version-2')); });
"#;

#[test]
fn sw_waiting_worker_does_not_control_until_skip_waiting_and_claim() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", OFFLINE_PAGE),
        Route::new("/sw.js", 200, "text/javascript", V1_SW),
        Route::new("/sw2.js", 200, "text/javascript", V2_WAIT_SW),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server, "/page.html");
    assert_eq!(wait_for(&mut browser, "window.__ready", "true", 3000), "true");
    assert_eq!(wait_for(&mut browser, "navigator.serviceWorker.controller !== null", "true", 2000), "true");
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__v1=''; navigator.serviceWorker.register('/sw2.js').then(function(r){window.__reg2=r;}); fetch('/x').then(function(r){return r.text();}).then(function(t){window.__v1=t;});",
    );
    assert_eq!(wait_for(&mut browser, "window.__v1", "version-1", 2000), "version-1");
    assert_eq!(
        wait_for(&mut browser, "window.__reg2 && window.__reg2.waiting && window.__reg2.waiting.state", "installed", 3000),
        "installed"
    );
    assert_eq!(
        js(&mut browser.active_page_mut().unwrap(), "window.__reg2.active.scriptURL"),
        server.url("/sw.js"),
        "old worker remains active while the new worker waits"
    );
    assert_eq!(
        js(&mut browser.active_page_mut().unwrap(), "navigator.serviceWorker.controller.scriptURL"),
        server.url("/sw.js")
    );
}

const V2_SKIP_SW: &str = r#"
self.addEventListener('install', function (e) { e.waitUntil(self.skipWaiting()); });
self.addEventListener('activate', function (e) { e.waitUntil(self.clients.claim()); });
self.addEventListener('fetch', function (e) { e.respondWith(new Response('version-2')); });
"#;

#[test]
fn sw_skip_waiting_and_claim_replaces_controller_with_controllerchange() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", OFFLINE_PAGE),
        Route::new("/sw.js", 200, "text/javascript", V1_SW),
        Route::new("/sw2.js", 200, "text/javascript", V2_SKIP_SW),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server, "/page.html");
    assert_eq!(wait_for(&mut browser, "window.__ready", "true", 3000), "true");
    assert_eq!(wait_for(&mut browser, "navigator.serviceWorker.controller !== null", "true", 2000), "true");
    assert_eq!(
        js(&mut browser.active_page_mut().unwrap(), "navigator.serviceWorker.controller.scriptURL"),
        server.url("/sw.js")
    );
    // Register a controllerchange listener before the update.
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__cc=[]; navigator.serviceWorker.addEventListener('controllerchange', function(){ window.__cc.push(navigator.serviceWorker.controller ? navigator.serviceWorker.controller.scriptURL : 'none'); }); navigator.serviceWorker.register('/sw2.js');",
    );
    assert_eq!(
        wait_for(&mut browser, "navigator.serviceWorker.controller && navigator.serviceWorker.controller.scriptURL", &server.url("/sw2.js"), 3000),
        server.url("/sw2.js")
    );
    assert_eq!(
        wait_for(&mut browser, "window.__cc.length", "1", 2000),
        "1",
        "controllerchange fired once"
    );
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__v=''; fetch('/x').then(function(r){return r.text();}).then(function(t){window.__v=t;});",
    );
    assert_eq!(wait_for(&mut browser, "window.__v", "version-2", 3000), "version-2");
}

const MSG_PAGE: &str = r#"<!doctype html><script>
window.__ready = false;
window.__msgs = [];
window.__portReply = '';
navigator.serviceWorker.addEventListener('message', function (e) {
  window.__msgs.push({ data: e.data, ports: e.ports.length });
  if (e.ports && e.ports[0]) {
    var p = e.ports[0];
    p.onmessage = function (pe) { window.__portReply = pe.data.reply; };
    p.postMessage({ ask: 'from-page' });
  }
});
navigator.serviceWorker.register('/sw.js').then(function () { return navigator.serviceWorker.ready; }).then(function () { window.__ready = true; });
</script>"#;

const MSG_SW: &str = r#"
self.addEventListener('install', function (e) { e.waitUntil(self.skipWaiting()); });
self.addEventListener('activate', function (e) { e.waitUntil(self.clients.claim()); });
self.addEventListener('message', function (e) {
  var d = e.data;
  if (d && d.kind === 'selfinfo') {
    if (e.source) e.source.postMessage({
      scope: self.scope,
      regScope: self.registration.scope,
      isScope: self instanceof ServiceWorkerGlobalScope,
      tag: Object.prototype.toString.call(self),
      hasSkip: typeof self.skipWaiting,
      hasClients: typeof self.clients.claim,
      hasActive: !!self.registration.active,
      hasCaches: typeof caches.open
    });
  } else if (d && d.kind === 'ping') {
    if (e.source) e.source.postMessage({ pong: true, url: e.source.url });
    e.waitUntil(self.clients.matchAll().then(function (list) {
      list.forEach(function (c) { c.postMessage({ broadcast: 'hi', clients: list.length }); });
      return self.clients.get(e.source.id).then(function (got) { if (got) got.postMessage({ got: got.id === e.source.id }); });
    }));
  } else if (d && d.kind === 'transfer') {
    var ch = new MessageChannel();
    ch.port1.onmessage = function (pe) {
      ch.port1.postMessage({ reply: 'worker:' + pe.data.ask + ':' + (e.ports[0] ? 'has-port' : 'no-port') });
    };
    if (e.ports[0]) {
      e.ports[0].onmessage = function (pe) { e.ports[0].postMessage({ reply: 'port:' + pe.data.ask }); };
    }
    if (e.source) e.source.postMessage({ kind: 'port-reply' }, [ch.port2]);
  }
});
"#;

#[test]
fn sw_client_messaging_both_ways_and_message_port_transfer() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", MSG_PAGE),
        Route::new("/sw.js", 200, "text/javascript", MSG_SW),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server, "/page.html");
    assert_eq!(wait_for(&mut browser, "window.__ready", "true", 3000), "true");
    assert_eq!(wait_for(&mut browser, "navigator.serviceWorker.controller !== null", "true", 2000), "true");

    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__ready = true; navigator.serviceWorker.controller.postMessage({ kind: 'selfinfo' });",
    );
    assert_eq!(wait_for(&mut browser, "window.__msgs.length >= 1", "true", 2000), "true");
    let info = js(&mut browser.active_page_mut().unwrap(), "JSON.stringify(window.__msgs[0].data)");
    assert!(info.contains(r#""isScope":true"#), "ServiceWorkerGlobalScope instance: {info}");
    assert!(info.contains(r#""tag":"[object ServiceWorkerGlobalScope]""#), "scope tag: {info}");
    assert!(info.contains(&format!(r#""scope":"{}""#, server.url("/"))), "self.scope: {info}");
    assert!(info.contains(&format!(r#""regScope":"{}""#, server.url("/"))), "registration.scope: {info}");
    assert!(info.contains(r#""hasSkip":"function""#), "skipWaiting: {info}");
    assert!(info.contains(r#""hasClients":"function""#), "clients.claim: {info}");
    assert!(info.contains(r#""hasActive":true"#), "registration.active: {info}");
    assert!(info.contains(r#""hasCaches":"function""#), "caches.open: {info}");
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__msgs = []; navigator.serviceWorker.controller.postMessage({ kind: 'ping' });",
    );
    assert_eq!(wait_for(&mut browser, "window.__msgs.length >= 3", "true", 3000), "true");
    let msgs = js(&mut browser.active_page_mut().unwrap(), "JSON.stringify(window.__msgs)");
    assert!(msgs.contains(r#""pong":true"#), "worker to page reply: {msgs}");
    assert!(msgs.contains("/page.html"), "message source url: {msgs}");
    assert!(msgs.contains(r#""broadcast":"hi""#), "clients.matchAll broadcast: {msgs}");
    assert!(msgs.contains(r#""got":true"#), "clients.get: {msgs}");

    js(
        &mut browser.active_page_mut().unwrap(),
        "var ch = new MessageChannel(); ch.port1.onmessage = function(pe){ window.__portReply = pe.data.reply; }; navigator.serviceWorker.controller.postMessage({ kind: 'transfer' }, [ch.port2]);",
    );
    let reply = wait_for(&mut browser, "window.__portReply", "worker:from-page:has-port", 3000);
    assert_eq!(reply, "worker:from-page:has-port");

    js(
        &mut browser.active_page_mut().unwrap(),
        "var ch2 = new MessageChannel(); ch2.port1.onmessage = function(pe){ window.__directReply = pe.data.reply; }; navigator.serviceWorker.controller.postMessage({ kind: 'transfer' }, [ch2.port2]); ch2.port1.postMessage({ ask: 'direct' });",
    );
    let direct = wait_for(&mut browser, "window.__directReply", "port:direct", 3000);
    assert_eq!(direct, "port:direct");
}

const UNREG_SW: &str = r#"
self.addEventListener('install', function (e) { e.waitUntil(self.skipWaiting()); });
self.addEventListener('activate', function (e) { e.waitUntil(self.clients.claim()); });
self.addEventListener('fetch', function (e) {
  if (new URL(e.request.url).pathname === '/hello') e.respondWith(new Response('from-sw'));
});
"#;

#[test]
fn sw_unregister_and_fresh_page_loads_without_control() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", OFFLINE_PAGE),
        Route::new("/fresh.html", 200, "text/html", "<!doctype html><p>fresh</p>"),
        Route::new("/sw.js", 200, "text/javascript", UNREG_SW),
        Route::new("/hello", 200, "text/plain", "from-network"),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server, "/page.html");
    assert_eq!(wait_for(&mut browser, "window.__ready", "true", 3000), "true");
    assert_eq!(wait_for(&mut browser, "navigator.serviceWorker.controller !== null", "true", 2000), "true");
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__unreg = 'pending'; navigator.serviceWorker.getRegistration().then(function(r){ return r.unregister(); }).then(function(ok){ window.__unreg = String(ok); });",
    );
    assert_eq!(wait_for(&mut browser, "window.__unreg", "true", 2000), "true");
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__regs = 'pending'; navigator.serviceWorker.getRegistrations().then(function(list){ window.__regs = String(list.length); });",
    );
    assert_eq!(wait_for(&mut browser, "window.__regs", "0", 2000), "0");

    navigate(&mut browser, &server.url("/fresh.html"));
    let page = browser.active_page_mut().expect("fresh page");
    assert_eq!(js(page, "navigator.serviceWorker.controller === null"), "true");
    js(
        page,
        "window.__out=''; fetch('/hello').then(function(r){return r.text();}).then(function(t){window.__out=t;});",
    );
    assert_eq!(wait_for(&mut browser, "window.__out", "from-network", 2000), "from-network");
    assert_eq!(
        wait_for(&mut browser, "navigator.serviceWorker.getRegistration().then ? 'p' : ''", "p", 1000),
        "p"
    );
}

const VIEW_PAGE: &str = r#"<!doctype html><p>view</p>"#;

#[test]
fn sw_waiting_worker_takes_over_after_controlled_pages_are_gone() {
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", OFFLINE_PAGE),
        Route::new("/view.html", 200, "text/html", VIEW_PAGE),
        Route::new("/sw.js", 200, "text/javascript", V1_SW),
        Route::new("/sw2.js", 200, "text/javascript", V2_WAIT_SW),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server, "/page.html");
    assert_eq!(wait_for(&mut browser, "window.__ready", "true", 3000), "true");
    assert_eq!(wait_for(&mut browser, "navigator.serviceWorker.controller !== null", "true", 2000), "true");
    js(
        &mut browser.active_page_mut().unwrap(),
        "window.__reg2 = null; navigator.serviceWorker.register('/sw2.js').then(function(r){ window.__reg2 = r; });",
    );
    assert_eq!(
        wait_for(&mut browser, "window.__reg2 && window.__reg2.waiting && window.__reg2.waiting.state", "installed", 3000),
        "installed"
    );
    // Removing the only controlled page releases the old worker, so the
    // waiting worker activates automatically.
    browser.close_tab(0);
    pump(&mut browser, 200);
    navigate(&mut browser, &server.url("/view.html"));
    let page = browser.active_page_mut().expect("view page");
    assert_eq!(
        js(page, "navigator.serviceWorker.controller && navigator.serviceWorker.controller.scriptURL"),
        server.url("/sw2.js")
    );
    js(
        page,
        "window.__v=''; fetch('/x').then(function(r){return r.text();}).then(function(t){window.__v=t;});",
    );
    assert_eq!(wait_for(&mut browser, "window.__v", "version-2", 3000), "version-2");
}

const ADDALL_PAGE: &str = r#"<!doctype html><script>
window.__done = false; window.__err = '';
caches.open('batch').then(function(c){
  return c.addAll(['/a.txt', '/b.txt']).then(function(){ return c.keys(); }).then(function(keys){
    window.__keys = keys.length;
    return c.addAll(['/a.txt', '/missing.txt']).then(function(){ window.__failed = 'resolved'; }, function(){ window.__failed = 'rejected'; });
  }).then(function(){ return c.match('/a.txt'); }).then(function(r){ return r.text(); }).then(function(t){
    window.__text = t;
    return c.match('/missing.txt');
  }).then(function(r){ window.__missing = r ? 'present' : 'absent'; window.__done = true; });
}).catch(function(e){ window.__err = String(e && e.stack || e); window.__done = true; });
</script>"#;

#[test]
fn cache_add_all_is_atomic_and_serves_entries() {
    let server = TestServer::start(vec![
        Route::new("/addall.html", 200, "text/html", ADDALL_PAGE),
        Route::new("/a.txt", 200, "text/plain", "alpha"),
        Route::new("/b.txt", 200, "text/plain", "beta"),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    navigate(&mut browser, &server.url("/addall.html"));
    assert_eq!(wait_for(&mut browser, "window.__done", "true", 3000), "true");
    let page = browser.active_page_mut().unwrap();
    let err = js(page, "window.__err");
    assert!(err.is_empty(), "addAll script error: {err}");
    assert_eq!(js(page, "window.__keys"), "2");
    assert_eq!(js(page, "window.__failed"), "rejected");
    assert_eq!(js(page, "window.__text"), "alpha");
    assert_eq!(js(page, "window.__missing"), "absent");
}

const SUB_PAGE: &str = r#"<!doctype html><html><head><link rel="stylesheet" href="/app.css"></head><body><div id="t">sub</div><img id="pic" src="/pic.png"><script src="/app.js"></script></body></html>"#;

const SUB_SW: &str = r#"
self.addEventListener('install', function (e) {
  e.waitUntil(caches.open('subs').then(function (c) {
    return c.addAll(['/app.js', '/app.css', '/pic.png']);
  }));
});
self.addEventListener('activate', function (e) { e.waitUntil(self.clients.claim()); });
self.addEventListener('fetch', function (e) {
  var path = new URL(e.request.url).pathname;
  if (path === '/app.js' || path === '/app.css' || path === '/pic.png') {
    e.respondWith(caches.match(e.request));
  }
});
"#;

#[test]
fn sw_intercepts_cached_script_stylesheet_and_image_subresources() {
    let png: Vec<u8> = vec![
        137,80,78,71,13,10,26,10,0,0,0,13,73,72,68,82,0,0,0,1,0,0,0,1,8,6,0,0,0,31,21,196,137,0,0,0,13,73,68,65,84,120,156,99,248,207,192,240,31,0,5,0,1,255,137,153,61,29,0,0,0,0,73,69,78,68,174,66,96,130
    ];
    let server = TestServer::start(vec![
        Route::new("/page.html", 200, "text/html", OFFLINE_PAGE),
        Route::new("/sub.html", 200, "text/html", SUB_PAGE),
        Route::new("/sw.js", 200, "text/javascript", SUB_SW),
        Route::new("/app.js", 200, "text/javascript", "window.__fromSwScript = 'sw-script';"),
        Route::new("/app.css", 200, "text/css", "#t { color: rgb(10, 20, 30); }"),
        Route::new("/pic.png", 200, "image/png", png),
    ]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    open(&mut browser, &server, "/page.html");
    assert_eq!(wait_for(&mut browser, "window.__ready", "true", 3000), "true");
    assert_eq!(wait_for(&mut browser, "navigator.serviceWorker.controller !== null", "true", 2000), "true");
    let before_js = server.requests.lock().unwrap().iter().filter(|r| r.contains("/app.js")).count();
    let before_css = server.requests.lock().unwrap().iter().filter(|r| r.contains("/app.css")).count();
    let before_png = server.requests.lock().unwrap().iter().filter(|r| r.contains("/pic.png")).count();
    navigate(&mut browser, &server.url("/sub.html"));
    let page = browser.active_page_mut().unwrap();
    assert_eq!(js(page, "window.__fromSwScript || ''"), "sw-script");
    let color = js(page, "getComputedStyle(document.getElementById('t')).color");
    assert_eq!(color, "rgb(10, 20, 30)");
    let img_ok = js(page, "document.getElementById('pic').complete");
    assert_eq!(img_ok, "true", "image request handled from cache");
    let reqs = server.requests.lock().unwrap();
    assert_eq!(reqs.iter().filter(|r| r.contains("/app.js")).count(), before_js, "script did not reach server on controlled load");
    assert_eq!(reqs.iter().filter(|r| r.contains("/app.css")).count(), before_css, "stylesheet did not reach server on controlled load");
    assert_eq!(reqs.iter().filter(|r| r.contains("/pic.png")).count(), before_png, "image did not reach server on controlled load");
}
