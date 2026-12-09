//! CORS and same-origin enforcement for fetch and XHR, against real sockets.
//!
//! Three loopback servers stand in for a page origin and two API origins. The
//! page records each result in `window.R`; the test pumps the event loop until
//! every promise settles and then inspects the typed outcomes.
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use veyra_common::Size;
use veyra_engine::{LoadOptions, Page};

#[derive(Clone)]
struct Req {
    method: String,
    path: String,
    origin: String,
    cookie: String,
}

struct Server {
    origin: String,
    log: Arc<Mutex<Vec<Req>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = std::net::TcpStream::connect(self.origin.trim_start_matches("http://"));
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn serve<F>(handler: F) -> Server
where
    F: Fn(&Req) -> (u16, Vec<(String, String)>, String) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let handler = Arc::new(handler);
    let log2 = log.clone();
    let stop2 = stop.clone();
    let handle = std::thread::spawn(move || {
        for stream in listener.incoming() {
            if stop2.load(Ordering::SeqCst) {
                break;
            }
            let Ok(mut stream) = stream else { continue };
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let n = stream.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let head = String::from_utf8_lossy(&buf);
            let mut lines = head.lines();
            let first = lines.next().unwrap_or("");
            let mut parts = first.split_whitespace();
            let method = parts.next().unwrap_or("GET").to_string();
            let path = parts.next().unwrap_or("/").to_string();
            let mut origin = String::new();
            let mut cookie = String::new();
            for line in lines {
                let lower = line.to_ascii_lowercase();
                if let Some(v) = lower.strip_prefix("origin:") {
                    origin = line[line.len() - v.len()..].trim().to_string();
                } else if let Some(v) = lower.strip_prefix("cookie:") {
                    cookie = line[line.len() - v.len()..].trim().to_string();
                }
            }
            let req = Req { method, path: path.clone(), origin, cookie };
            log2.lock().unwrap().push(req.clone());
            let (status, headers, body) = handler(&req);
            let mut out = format!("HTTP/1.1 {status} X\r\n");
            for (k, v) in &headers {
                out.push_str(&format!("{k}: {v}\r\n"));
            }
            out.push_str(&format!(
                "Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            ));
            let _ = stream.write_all(out.as_bytes());
        }
    });
    Server { origin, log, stop, handle: Some(handle) }
}

fn echo_origin(req: &Req) -> Vec<(String, String)> {
    vec![
        ("Access-Control-Allow-Origin".into(), req.origin.clone()),
        ("Content-Type".into(), "text/plain".into()),
    ]
}

fn page_html(b: &str) -> String {
    format!(
        r#"<!doctype html><meta charset=utf-8><body><script>
window.R = {{done:false, out:{{}}}};
(async function () {{
  async function T(name, fn) {{
    try {{ R.out[name] = await fn(); }}
    catch (e) {{ R.out[name] = {{error:e.name, msg:String(e.message)}}; }}
  }}
  await T('same', async function () {{
    var r = await fetch('/same');
    return {{status:r.status, type:r.type, text:await r.text(), secret:r.headers.get('x-secret')}};
  }});
  await T('allowed', async function () {{
    var r = await fetch('{b}/allowed');
    return {{status:r.status, type:r.type, text:await r.text(), acao:r.headers.get('access-control-allow-origin'), secret:r.headers.get('x-secret'), redirected:r.redirected}};
  }});
  await T('blocked', async function () {{
    var r = await fetch('{b}/blocked');
    return {{status:r.status, text:await r.text()}};
  }});
  await T('no-cors', async function () {{
    var r = await fetch('{b}/allowed', {{mode:'no-cors'}});
    return {{status:r.status, type:r.type, text:await r.text()}};
  }});
  await T('same-origin-mode', async function () {{
    return await fetch('{b}/allowed', {{mode:'same-origin'}});
  }});
  await T('preflight', async function () {{
    var r = await fetch('{b}/preflight', {{method:'POST', headers:{{'X-Test':'yes'}}, body:'hello'}});
    return {{status:r.status, text:await r.text()}};
  }});
  await T('preflight-blocked', async function () {{
    var r = await fetch('{b}/preflight-blocked', {{method:'POST', headers:{{'X-Test':'yes'}}, body:'hello'}});
    return {{status:r.status, text:await r.text()}};
  }});
  await T('redirect', async function () {{
    var r = await fetch('{b}/redir');
    return {{status:r.status, text:await r.text(), redirected:r.redirected}};
  }});
  await T('redirect-cross', async function () {{
    var r = await fetch('{b}/redir-cross');
    return {{status:r.status, text:await r.text(), redirected:r.redirected}};
  }});
  await T('set-cookie', async function () {{
    var r = await fetch('{b}/set-cookie', {{credentials:'include'}});
    return {{status:r.status, text:await r.text()}};
  }});
  await T('cred', async function () {{
    var r = await fetch('{b}/cred', {{credentials:'include'}});
    return {{status:r.status, text:await r.text()}};
  }});
  await T('cred-blocked', async function () {{
    var r = await fetch('{b}/cred-blocked', {{credentials:'include'}});
    return {{status:r.status, text:await r.text()}};
  }});
  await T('xhr-same', function () {{
    return new Promise(function (resolve) {{
      var x = new XMLHttpRequest(); x.open('GET','/same');
      x.onload = function () {{ resolve({{status:x.status, text:x.responseText}}); }};
      x.onerror = function () {{ resolve({{error:'error'}}); }};
      x.send();
    }});
  }});
  await T('xhr-blocked', function () {{
    return new Promise(function (resolve) {{
      var x = new XMLHttpRequest(); x.open('GET','{b}/blocked');
      x.onload = function () {{ resolve({{status:x.status, text:x.responseText}}); }};
      x.onerror = function () {{ resolve({{error:'error'}}); }};
      x.send();
    }});
  }});
  R.done = true;
}})();
</script>"#
    )
}

fn settle(page: &mut Page) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        page.pump();
        let r = page.run_js("JSON.stringify(window.R)").expect("window.R");
        let value: serde_json::Value = serde_json::from_str(&r).expect("json R");
        if value["done"].as_bool().unwrap_or(false) {
            return value["out"].clone();
        }
        assert!(Instant::now() < deadline, "fetch promises did not settle: {r}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn cors_is_enforced_for_fetch_and_xhr() {
    let c = serve(|req| match req.path.as_str() {
        "/final" => (200, echo_origin(req), "cross-final".into()),
        "/blocked" => (200, vec![], "nope".into()),
        _ => (404, vec![], String::new()),
    });
    let c_origin = c.origin.clone();
    let c_redirect = c_origin.clone();
    let b = serve(move |req| match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/allowed") => (
            200,
            vec![
                ("Access-Control-Allow-Origin".into(), req.origin.clone()),
                ("X-Secret".into(), "hidden".into()),
                ("Content-Type".into(), "text/plain".into()),
            ],
            "cross-secret".into(),
        ),
        ("GET", "/blocked") => (
            200,
            vec![("Content-Type".into(), "text/plain".into())],
            "must-not-be-readable".into(),
        ),
        ("GET", "/redir") => (
            302,
            {
                let mut h = echo_origin(req);
                h.push(("Location".into(), "/allowed".into()));
                h
            },
            String::new(),
        ),
        ("GET", "/redir-cross") => (
            302,
            {
                let mut h = echo_origin(req);
                h.push(("Location".into(), format!("{c_redirect}/final")));
                h
            },
            String::new(),
        ),
        ("GET", "/set-cookie") => (
            200,
            {
                let mut h = echo_origin(req);
                h.push(("Set-Cookie".into(), "sid=abc; Path=/".into()));
                h.push(("Access-Control-Allow-Credentials".into(), "true".into()));
                h
            },
            "cookie-set".into(),
        ),
        ("GET", "/cred") => (
            200,
            {
                let mut h = echo_origin(req);
                h.push(("Access-Control-Allow-Credentials".into(), "true".into()));
                h
            },
            format!("cookie={}", req.cookie),
        ),
        ("GET", "/cred-blocked") => (
            200,
            vec![
                ("Access-Control-Allow-Origin".into(), req.origin.clone()),
                ("Content-Type".into(), "text/plain".into()),
            ],
            "must-not-be-readable".into(),
        ),
        ("OPTIONS", "/preflight") => (
            204,
            {
                let mut h = echo_origin(req);
                h.push(("Access-Control-Allow-Methods".into(), "POST".into()));
                h.push(("Access-Control-Allow-Headers".into(), "x-test".into()));
                h.push(("Access-Control-Allow-Credentials".into(), "true".into()));
                h
            },
            String::new(),
        ),
        ("POST", "/preflight") => (
            200,
            {
                let mut h = echo_origin(req);
                h.push(("Access-Control-Allow-Credentials".into(), "true".into()));
                h
            },
            "posted".into(),
        ),
        ("OPTIONS", "/preflight-blocked") => (
            204,
            {
                let mut h = echo_origin(req);
                h.push(("Access-Control-Allow-Methods".into(), "GET".into()));
                h.push(("Access-Control-Allow-Headers".into(), "x-test".into()));
                h
            },
            String::new(),
        ),
        _ => (404, vec![], String::new()),
    });
    let b_origin = b.origin.clone();

    let a = serve(move |req| match req.path.as_str() {
        "/" => (
            200,
            vec![("Content-Type".into(), "text/html".into())],
            page_html(&b_origin),
        ),
        "/same" => (
            200,
            vec![
                ("Content-Type".into(), "text/plain".into()),
                ("X-Secret".into(), "same-visible".into()),
            ],
            "same-origin".into(),
        ),
        _ => (404, vec![], String::new()),
    });

    let page_origin = a.origin.clone();
    let mut page = Page::load(
        &format!("{page_origin}/"),
        LoadOptions {
            viewport: Size::new(800.0, 600.0),
            scripts: true,
            max_script_bytes: 2_000_000,
            dpr: 1.0,
            storage_dir: None,
            extensions: Vec::new(),
            ..LoadOptions::default()
        },
    );
    let out = settle(&mut page);

    assert_eq!(out["same"]["text"], "same-origin", "{out}");
    assert_eq!(out["same"]["secret"], "same-visible", "{out}");
    assert_eq!(out["same"]["type"], "basic", "{out}");

    assert_eq!(out["allowed"]["text"], "cross-secret", "{out}");
    assert_eq!(out["allowed"]["type"], "cors", "{out}");
    assert_eq!(out["allowed"]["secret"], serde_json::Value::Null, "CORS must not expose X-Secret: {out}");
    assert_eq!(
        out["allowed"]["acao"],
        serde_json::Value::Null,
        "CORS response headers are not exposed by default: {out}"
    );

    assert_eq!(out["blocked"]["error"], "TypeError", "{out}");
    assert!(out["blocked"].get("text").is_none(), "blocked body leaked: {out}");
    assert_eq!(out["no-cors"]["status"], 0, "{out}");
    assert_eq!(out["no-cors"]["type"], "opaque", "{out}");
    assert_eq!(out["no-cors"]["text"], "", "{out}");
    assert_eq!(out["same-origin-mode"]["error"], "TypeError", "{out}");

    assert_eq!(out["preflight"]["status"], 200, "{out}");
    assert_eq!(out["preflight"]["text"], "posted", "{out}");
    assert_eq!(out["preflight-blocked"]["error"], "TypeError", "{out}");
    let preflight_methods: Vec<String> = b
        .log
        .lock()
        .unwrap()
        .iter()
        .filter(|r| r.method == "OPTIONS")
        .map(|r| r.path.clone())
        .collect();
    assert!(preflight_methods.contains(&"/preflight".into()), "{preflight_methods:?}");
    assert!(
        !b.log.lock().unwrap().iter().any(|r| r.method == "POST" && r.path == "/preflight-blocked"),
        "a request must not be sent when its preflight fails"
    );

    assert_eq!(out["redirect"]["text"], "cross-secret", "{out}");
    assert_eq!(out["redirect"]["redirected"], true, "{out}");
    assert_eq!(out["redirect-cross"]["text"], "cross-final", "{out}");
    assert_eq!(out["redirect-cross"]["redirected"], true, "{out}");
    assert!(
        c.log
            .lock()
            .unwrap()
            .iter()
            .any(|r| r.path == "/final" && r.origin == page_origin),
        "cross-origin redirect must keep the page Origin: {:?}",
        c.log
            .lock()
            .unwrap()
            .iter()
            .map(|r| (r.path.clone(), r.origin.clone()))
            .collect::<Vec<_>>()
    );

    assert_eq!(out["set-cookie"]["status"], 200, "{out}");
    assert_eq!(out["cred"]["text"], "cookie=sid=abc", "{out}");
    assert_eq!(out["cred-blocked"]["error"], "TypeError", "{out}");

    assert_eq!(out["xhr-same"]["text"], "same-origin", "{out}");
    assert_eq!(out["xhr-blocked"]["error"], "error", "{out}");

    let blocked_requests = b.log.lock().unwrap().iter().filter(|r| r.path == "/blocked").count();
    assert_eq!(blocked_requests, 2, "one fetch and one XHR reached /blocked");
}

