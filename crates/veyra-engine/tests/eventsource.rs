//! Loopback Server-Sent Events checks against a real local HTTP server.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use veyra_engine::{LoadOptions, Page};

struct Server {
    port: u16,
    shutdown: Arc<AtomicBool>,
    requests: Arc<Mutex<Vec<String>>>,
    times: Arc<Mutex<Vec<Instant>>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

fn start_server<F>(handler: F) -> Server
where
    F: Fn(TcpStream, String, usize, Arc<AtomicBool>) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().unwrap().port();
    let shutdown = Arc::new(AtomicBool::new(false));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let times = Arc::new(Mutex::new(Vec::new()));
    let handler = Arc::new(handler);
    let stop = shutdown.clone();
    let log = requests.clone();
    let stamps = times.clone();
    let count = Arc::new(AtomicUsize::new(0));
    thread::spawn(move || {
        for stream in listener.incoming() {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            let Ok(mut stream) = stream else { break };
            let handler = handler.clone();
            let stop = stop.clone();
            let log = log.clone();
            let stamps = stamps.clone();
            let idx = count.fetch_add(1, Ordering::SeqCst);
            thread::spawn(move || {
                let head = read_head(&mut stream);
                stamps.lock().unwrap().push(Instant::now());
                log.lock().unwrap().push(head.clone());
                handler(stream, head, idx, stop);
            });
        }
    });
    Server {
        port,
        shutdown,
        requests,
        times,
    }
}

fn read_head(stream: &mut TcpStream) -> String {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    loop {
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&buf).to_string()
}

fn write_head(stream: &mut TcpStream, status: &str, extra: &str) {
    let head = format!(
        "HTTP/1.1 {status}\r\n{extra}Connection: close\r\nCache-Control: no-cache\r\n\r\n"
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.flush();
}

fn write_chunk(stream: &mut TcpStream, data: &[u8]) {
    let prefix = format!("{:x}\r\n", data.len());
    let _ = stream.write_all(prefix.as_bytes());
    let _ = stream.write_all(data);
    let _ = stream.write_all(b"\r\n");
    let _ = stream.flush();
}

fn watch_until_client_closes(mut stream: TcpStream, shutdown: Arc<AtomicBool>) -> bool {
    let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
    let mut tmp = [0u8; 64];
    loop {
        if shutdown.load(Ordering::SeqCst) {
            return false;
        }
        match stream.read(&mut tmp) {
            Ok(0) => return true,
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return true,
        }
    }
}

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("string result")
}

fn wait_for(page: &mut Page, ms: u64, expr: &str) -> String {
    let started = Instant::now();
    loop {
        page.pump();
        let v = eval(page, expr);
        if !v.is_empty() && v != "false" && v != "undefined" && v != "null" {
            return v;
        }
        if started.elapsed() > Duration::from_millis(ms) {
            let state = eval(
                page,
                "JSON.stringify({r: window.__es_results || null, e: window.__es_events || null, s: window.__es_state || null})",
            );
            let errors = page.errors.clone();
            panic!("timed out waiting for {expr}; errors: {errors:?}; state: {state}");
        }
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn simple_multiline_custom_event_stream_with_chunked_body() {
    let server = start_server(|mut stream, _head, _idx, shutdown| {
        stream.set_nodelay(true).ok();
        write_head(
            &mut stream,
            "200 OK",
            "Content-Type: text/event-stream; charset=utf-8\r\nTransfer-Encoding: chunked\r\nAccess-Control-Allow-Origin: *\r\n",
        );
        // BOM + comment: no event. Chunk boundaries split CRLF and UTF-8 data.
        write_chunk(&mut stream, b"\xEF\xBB\xBF: comment\r");
        write_chunk(&mut stream, b"\n\r\n");
        write_chunk(&mut stream, b"data: hello\r");
        write_chunk(&mut stream, b"\n\r\n");
        write_chunk(&mut stream, b"data: line1\r\ndata: line2\r\n\r");
        write_chunk(&mut stream, b"\n");
        write_chunk(
            &mut stream,
            b"event: custom\r\nid: 42\r\ndata: payload\r\n\r\n",
        );
        write_chunk(&mut stream, "data: h\u{e9}llo \u{2713}\n\n".as_bytes());
        let _ = watch_until_client_closes(stream, shutdown);
    });
    let port = server.port;
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        &format!(
            r#"
            window.__es_results = [];
            window.__es_state = {{}};
            var es = new EventSource('http://127.0.0.1:{port}/events');
            window.__es = es;
            window.__es_state.constants = [EventSource.CONNECTING, EventSource.OPEN, EventSource.CLOSED].join(',');
            window.__es_state.instance = es instanceof EventTarget;
            window.__es_state.initial = es.readyState;
            window.__es_state.url = es.url;
            window.__es_state.creds = es.withCredentials;
            es.onopen = function (e) {{
              window.__es_state.openType = e.type;
              window.__es_state.openReady = es.readyState;
              window.__es_state.openTarget = e.target === es;
            }};
            es.onmessage = function (e) {{
              window.__es_results.push('msg:' + e.type + ':' + e.data + ':' + e.lastEventId + ':' + e.origin + ':' + (e instanceof MessageEvent));
            }};
            es.addEventListener('custom', function (e) {{
              window.__es_results.push('custom:' + e.type + ':' + e.data + ':' + e.lastEventId + ':' + (e.target === es));
            }});
            es.onerror = function (e) {{ window.__es_results.push('error:' + e.type + ':' + es.readyState); }};
            'ok'
            "#
        )
        .as_str(),
    );
    wait_for(&mut page, 5000, "window.__es_results.length >= 4 ? 'done' : ''");
    let results = eval(&mut page, "JSON.stringify(window.__es_results)");
    let expected = format!(
        r#"["msg:message:hello::http://127.0.0.1:{port}:true","msg:message:line1\nline2::http://127.0.0.1:{port}:true","custom:custom:payload:42:true","msg:message:héllo ✓:42:http://127.0.0.1:{port}:true"]"#
    );
    assert_eq!(results, expected);
    assert_eq!(eval(&mut page, "JSON.stringify(window.__es_state)"),
        format!(r#"{{"constants":"0,1,2","instance":true,"initial":0,"url":"http://127.0.0.1:{port}/events","creds":false,"openType":"open","openReady":1,"openTarget":true}}"#));
    assert_eq!(eval(&mut page, "window.__es.readyState"), "1");
    eval(&mut page, "window.__es.close(); window.__es.readyState");
    assert_eq!(eval(&mut page, "window.__es.readyState"), "2");
}

#[test]
fn id_and_retry_reconnect_with_last_event_id_header() {
    let close_at: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));
    let close_at_h = close_at.clone();
    let server = start_server(move |mut stream, _head, idx, shutdown| {
        stream.set_nodelay(true).ok();
        if idx == 0 {
            write_head(&mut stream, "200 OK", "Content-Type: text/event-stream\r\nAccess-Control-Allow-Origin: *\r\n");
            let _ = stream.write_all(b"retry: 60\nid: 7\ndata: first\n\n");
            let _ = stream.flush();
            thread::sleep(Duration::from_millis(25));
            *close_at_h.lock().unwrap() = Some(Instant::now());
            let _ = stream.shutdown(Shutdown::Both);
        } else {
            write_head(&mut stream, "200 OK", "Content-Type: text/event-stream\r\nAccess-Control-Allow-Origin: *\r\n");
            let _ = stream.write_all(b"data: second\n\n");
            let _ = stream.flush();
            let _ = watch_until_client_closes(stream, shutdown);
        }
    });
    let port = server.port;
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        &format!(
            r#"
            window.__es_results = [];
            window.__es_events = [];
            var es = new EventSource('http://127.0.0.1:{port}/reconnect');
            window.__es = es;
            es.onopen = function () {{ __es_results.push('open:' + es.readyState); }};
            es.onmessage = function (e) {{ __es_results.push('msg:' + e.data + ':' + e.lastEventId); }};
            es.onerror = function (e) {{ __es_results.push('error:' + es.readyState); }};
            'ok'
            "#
        )
        .as_str(),
    );
    wait_for(
        &mut page,
        5000,
        "window.__es_results.filter(function (x) { return x.indexOf('msg:second') === 0; }).length ? 'done' : ''",
    );
    let results = eval(&mut page, "JSON.stringify(window.__es_results)");
    assert_eq!(
        results,
        r#"["open:1","msg:first:7","error:0","open:1","msg:second:7"]"#
    );
    assert_eq!(eval(&mut page, "window.__es.readyState"), "1");
    let requests = server.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    assert!(!requests[0].to_ascii_lowercase().contains("last-event-id:"));
    assert!(
        requests[1]
            .to_ascii_lowercase()
            .contains("last-event-id: 7"),
        "second request missing Last-Event-ID: {:?}",
        requests[1]
    );
    let closed = close_at.lock().unwrap().unwrap();
    let second = server.times.lock().unwrap()[1];
    let delay = second.saturating_duration_since(closed);
    assert!(
        delay >= Duration::from_millis(45),
        "retry delay not honored: {delay:?}"
    );
}

#[test]
fn close_from_page_stops_stream_and_closes_socket() {
    let server_closed: Arc<AtomicBool> = Arc::new(AtomicBool::new(false));
    let server_closed_h = server_closed.clone();
    let server = start_server(move |mut stream, _head, _idx, shutdown| {
        stream.set_nodelay(true).ok();
        write_head(&mut stream, "200 OK", "Content-Type: text/event-stream\r\nAccess-Control-Allow-Origin: *\r\n");
        let _ = stream.write_all(b"data: one\n\n");
        let _ = stream.flush();
        if watch_until_client_closes(stream, shutdown) {
            server_closed_h.store(true, Ordering::SeqCst);
        }
    });
    let port = server.port;
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        &format!(
            r#"
            window.__es_results = [];
            var es = new EventSource('http://127.0.0.1:{port}/close');
            window.__es = es;
            es.onmessage = function (e) {{ __es_results.push(e.data); }};
            es.onerror = function () {{ __es_results.push('error'); }};
            'ok'
            "#
        )
        .as_str(),
    );
    wait_for(&mut page, 5000, "window.__es_results.length >= 1 ? 'done' : ''");
    eval(&mut page, "window.__es.close(); 'closed'");
    assert_eq!(eval(&mut page, "window.__es.readyState"), "2");
    let started = Instant::now();
    while !server_closed.load(Ordering::SeqCst) {
        page.pump();
        if started.elapsed() > Duration::from_secs(3) {
            panic!("server did not see the EventSource socket close");
        }
        thread::sleep(Duration::from_millis(5));
    }
    // Pump longer than a retry window: no events or errors after close(), no reconnect.
    let until = Instant::now() + Duration::from_millis(180);
    while Instant::now() < until {
        page.pump();
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        eval(&mut page, "JSON.stringify(window.__es_results)"),
        r#"["one"]"#
    );
    assert_eq!(eval(&mut page, "window.__es.readyState"), "2");
    assert_eq!(server.requests.lock().unwrap().len(), 1);
}

#[test]
fn http_500_closes_with_error_and_does_not_retry() {
    let server = start_server(|mut stream, _head, _idx, _shutdown| {
        write_head(
            &mut stream,
            "500 Internal Server Error",
            "Content-Type: text/plain\r\nContent-Length: 0\r\nAccess-Control-Allow-Origin: *\r\n",
        );
    });
    let port = server.port;
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        &format!(
            r#"
            window.__es_results = [];
            var es = new EventSource('http://127.0.0.1:{port}/fail');
            window.__es = es;
            es.onopen = function () {{ __es_results.push('open'); }};
            es.onmessage = function (e) {{ __es_results.push('msg:' + e.data); }};
            es.onerror = function (e) {{ __es_results.push('error:' + e.type + ':' + es.readyState); }};
            'ok'
            "#
        )
        .as_str(),
    );
    wait_for(&mut page, 5000, "window.__es_results.length >= 1 ? 'done' : ''");
    let until = Instant::now() + Duration::from_millis(200);
    while Instant::now() < until {
        page.pump();
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        eval(&mut page, "JSON.stringify(window.__es_results)"),
        r#"["error:error:2"]"#
    );
    assert_eq!(eval(&mut page, "window.__es.readyState"), "2");
    assert_eq!(server.requests.lock().unwrap().len(), 1);
}

#[test]
fn non_event_stream_content_type_closes_without_retry() {
    let server = start_server(|mut stream, _head, _idx, _shutdown| {
        write_head(
            &mut stream,
            "200 OK",
            "Content-Type: text/plain; charset=utf-8\r\nContent-Length: 5\r\nAccess-Control-Allow-Origin: *\r\n",
        );
        let _ = stream.write_all(b"hello");
        let _ = stream.flush();
    });
    let port = server.port;
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        &format!(
            r#"
            window.__es_results = [];
            var es = new EventSource('http://127.0.0.1:{port}/plain');
            window.__es = es;
            es.onopen = function () {{ __es_results.push('open'); }};
            es.onmessage = function (e) {{ __es_results.push('msg:' + e.data); }};
            es.onerror = function () {{ __es_results.push('error:' + es.readyState); }};
            'ok'
            "#
        )
        .as_str(),
    );
    wait_for(&mut page, 5000, "window.__es_results.length >= 1 ? 'done' : ''");
    let until = Instant::now() + Duration::from_millis(200);
    while Instant::now() < until {
        page.pump();
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        eval(&mut page, "JSON.stringify(window.__es_results)"),
        r#"["error:2"]"#
    );
    assert_eq!(eval(&mut page, "window.__es.readyState"), "2");
    assert_eq!(server.requests.lock().unwrap().len(), 1);
}

#[test]
fn network_failure_closes_without_retry_and_constructor_validation() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        &format!(
            r#"
            (function () {{
              var out = [];
              function nameOf(fn) {{ try {{ fn(); return 'no-throw'; }} catch (e) {{ return e.name; }} }}
              out.push(nameOf(function () {{ EventSource('http://127.0.0.1:{port}/x'); }}));
              out.push(nameOf(function () {{ new EventSource('ftp://127.0.0.1/x'); }}));
              out.push(nameOf(function () {{ new EventSource('ws://127.0.0.1/x'); }}));
              window.__es_results = [];
              var es = new EventSource('http://127.0.0.1:{port}/down', {{ withCredentials: true }});
              window.__es = es;
              out.push(es.withCredentials);
              out.push(es.readyState);
              es.onopen = function () {{ __es_results.push('open'); }};
              es.onerror = function () {{ __es_results.push('error:' + es.readyState); }};
              return out.join('|');
            }})()
            "#
        )
        .as_str(),
    );
    assert_eq!(out, "TypeError|SyntaxError|SyntaxError|true|0");
    wait_for(&mut page, 5000, "window.__es_results.length >= 1 ? 'done' : ''");
    let until = Instant::now() + Duration::from_millis(150);
    while Instant::now() < until {
        page.pump();
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        eval(&mut page, "JSON.stringify(window.__es_results)"),
        r#"["error:2"]"#
    );
    assert_eq!(eval(&mut page, "window.__es.readyState"), "2");
}

#[test]
fn page_teardown_closes_event_stream_socket() {
    let server_closed: Arc<AtomicBool> = Arc::new(AtomicBool::new(false));
    let server_closed_h = server_closed.clone();
    let server = start_server(move |mut stream, _head, _idx, shutdown| {
        stream.set_nodelay(true).ok();
        write_head(&mut stream, "200 OK", "Content-Type: text/event-stream\r\nAccess-Control-Allow-Origin: *\r\n");
        let _ = stream.write_all(b"data: hello\n\n");
        let _ = stream.flush();
        if watch_until_client_closes(stream, shutdown) {
            server_closed_h.store(true, Ordering::SeqCst);
        }
    });
    let port = server.port;
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        &format!(
            r#"
            window.__es_got = false;
            var es = new EventSource('http://127.0.0.1:{port}/teardown');
            es.onmessage = function () {{ window.__es_got = true; }};
            'ok'
            "#
        )
        .as_str(),
    );
    wait_for(&mut page, 5000, "window.__es_got ? 'done' : ''");
    assert!(!server_closed.load(Ordering::SeqCst));
    drop(page);
    let started = Instant::now();
    while !server_closed.load(Ordering::SeqCst) {
        if started.elapsed() > Duration::from_secs(3) {
            panic!("server did not see the EventSource socket close after page teardown");
        }
        thread::sleep(Duration::from_millis(10));
    }
}


fn http_page_server(cookie: &'static str) -> Server {
    start_server(move |mut stream, _head, _idx, _shutdown| {
        let body = format!("<!doctype html><script>document.cookie='{cookie}';</script>");
        write_head(
            &mut stream,
            "200 OK",
            &format!(
                "Content-Type: text/html\r\nContent-Length: {}\r\n",
                body.len()
            ),
        );
        let _ = stream.write_all(body.as_bytes());
        let _ = stream.flush();
    })
}

fn load_http_page(port: u16) -> Page {
    Page::load(
        &format!("http://127.0.0.1:{port}/page.html"),
        LoadOptions::default(),
    )
}

#[test]
fn eventsource_cors_rejects_missing_and_wrong_headers_and_requires_credentials() {
    let page_server = http_page_server("sid=worker; path=/");
    let page_port = page_server.port;
    let page_origin = format!("http://127.0.0.1:{page_port}");
    let origin_h = page_origin.clone();
    let event_server = start_server(move |mut stream, head, _idx, _shutdown| {
        let path = head.lines().next().unwrap_or("").split_whitespace().nth(1).unwrap_or("");
        let extra = match path {
            "/nocors" => "Content-Type: text/event-stream\r\nContent-Length: 11\r\n",
            "/wrong" => "Content-Type: text/event-stream\r\nAccess-Control-Allow-Origin: http://evil.example\r\nContent-Length: 11\r\n",
            "/cred-nocac" => {
                write_head(
                    &mut stream,
                    "200 OK",
                    &format!(
                        "Content-Type: text/event-stream\r\nAccess-Control-Allow-Origin: {origin_h}\r\nContent-Length: 11\r\n"
                    ),
                );
                let _ = stream.write_all(b"data: nope\n\n");
                let _ = stream.flush();
                return;
            }
            "/cred-wild" => "Content-Type: text/event-stream\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: 11\r\n",
            _ => "Content-Type: text/event-stream\r\nContent-Length: 11\r\n",
        };
        write_head(&mut stream, "200 OK", extra);
        let _ = stream.write_all(b"data: nope\n\n");
        let _ = stream.flush();
    });
    let port = event_server.port;
    let mut page = load_http_page(page_port);
    eval(
        &mut page,
        &format!(
            r#"
            window.__cors_results = [];
            window.__cors_streams = {{}};
            function open(name, opts) {{
              var es = new EventSource('http://127.0.0.1:{port}/' + name, opts || {{}});
              window.__cors_streams[name] = es;
              es.onopen = function () {{ window.__cors_results.push(name + ':open'); }};
              es.onmessage = function (e) {{ window.__cors_results.push(name + ':msg:' + e.data); }};
              es.onerror = function () {{ window.__cors_results.push(name + ':error:' + es.readyState); }};
            }}
            open('nocors');
            open('wrong');
            open('cred-nocac', {{ withCredentials: true }});
            open('cred-wild', {{ withCredentials: true }});
            'ok'
            "#
        )
        .as_str(),
    );
    wait_for(
        &mut page,
        5000,
        "window.__cors_results.filter(function (x) { return x.indexOf(':error:2') >= 0; }).length >= 4 ? 'done' : ''",
    );
    let results = eval(&mut page, "JSON.stringify(window.__cors_results.slice().sort())");
    assert_eq!(
        results,
        r#"["cred-nocac:error:2","cred-wild:error:2","nocors:error:2","wrong:error:2"]"#
    );
    assert_eq!(eval(&mut page, "window.__cors_streams.nocors.readyState"), "2");
    assert_eq!(eval(&mut page, "window.__cors_streams.wrong.readyState"), "2");
    let raw = event_server.requests.lock().unwrap().clone();
    assert!(raw.iter().all(|h| h.to_lowercase().contains(&format!("origin: {}", page_origin.to_lowercase()))), "cross-origin SSE sends Origin: {raw:?}");
    assert!(raw.iter().filter(|h| h.starts_with("GET /nocors ") || h.starts_with("GET /wrong ")).all(|h| !h.to_lowercase().contains("cookie:")), "no credentials means no Cookie header: {raw:?}");
}

#[test]
fn eventsource_cors_allows_matching_origin_and_honors_credentials_mode() {
    let page_server = http_page_server("sid=worker; path=/");
    let page_port = page_server.port;
    let page_origin = format!("http://127.0.0.1:{page_port}");
    let origin_h = page_origin.clone();
    let event_server = start_server(move |mut stream, head, _idx, _shutdown| {
        let path = head.lines().next().unwrap_or("").split_whitespace().nth(1).unwrap_or("");
        let cors = if path == "/wild" {
            "Access-Control-Allow-Origin: *\r\n".to_string()
        } else if path == "/cred" {
            format!("Access-Control-Allow-Origin: {origin_h}\r\nAccess-Control-Allow-Credentials: true\r\n")
        } else {
            format!("Access-Control-Allow-Origin: {origin_h}\r\n")
        };
        let body = format!("data: {}\n\n", &path[1..]);
        write_head(
            &mut stream,
            "200 OK",
            &format!("Content-Type: text/event-stream\r\n{cors}Content-Length: {}\r\n", body.len()),
        );
        let _ = stream.write_all(body.as_bytes());
        let _ = stream.flush();
    });
    let port = event_server.port;
    let mut page = load_http_page(page_port);
    eval(
        &mut page,
        &format!(
            r#"
            window.__cors_results = [];
            function open(name, opts) {{
              var es = new EventSource('http://127.0.0.1:{port}/' + name, opts || {{}});
              es.onmessage = function (e) {{
                window.__cors_results.push(name + ':' + e.data + ':' + e.origin);
                es.close();
              }};
              es.onerror = function () {{ window.__cors_results.push(name + ':error'); }};
            }}
            open('wild');
            open('match');
            open('cred', {{ withCredentials: true }});
            open('credomit');
            'ok'
            "#
        )
        .as_str(),
    );
    wait_for(
        &mut page,
        5000,
        "window.__cors_results.length >= 4 ? 'done' : ''",
    );
    let results = eval(&mut page, "JSON.stringify(window.__cors_results.slice().sort())");
    assert_eq!(
        results,
        format!(
            r#"["cred:cred:http://127.0.0.1:{port}","credomit:credomit:http://127.0.0.1:{port}","match:match:http://127.0.0.1:{port}","wild:wild:http://127.0.0.1:{port}"]"#
        )
    );
    let raw = event_server.requests.lock().unwrap().clone();
    let find = |path: &str| -> String {
        raw.iter()
            .find(|h| h.starts_with(&format!("GET {path} ")))
            .cloned()
            .unwrap_or_default()
            .to_lowercase()
    };
    for path in ["/wild", "/match", "/cred", "/credomit"] {
        assert!(find(path).contains(&format!("origin: {}", page_origin.to_lowercase())), "{path} sends Origin: {raw:?}");
    }
    assert!(find("/cred").contains("cookie: sid=worker"), "withCredentials includes Cookie: {raw:?}");
    assert!(!find("/wild").contains("cookie:"), "default cross-origin omits Cookie: {raw:?}");
    assert!(!find("/match").contains("cookie:"), "default cross-origin omits Cookie: {raw:?}");
}

#[test]
fn compressed_gzip_and_deflate_event_streams_decode_events() {
    let gzip_bytes: &[u8] = &[
        0x1f, 0x8b, 0x08, 0x00, 0x3e, 0x45, 0x24, 0x6b, 0x02, 0xff, 0x4b, 0x49, 0x2c, 0x49,
        0xb4, 0x52, 0x48, 0xaf, 0xca, 0x2c, 0x50, 0xc8, 0xcf, 0x4b, 0xe5, 0xe2, 0x4a, 0x41,
        0xf0, 0x4b, 0xca, 0xf3, 0xb9, 0xb8, 0x00, 0x45, 0xaa, 0xbf, 0x8f, 0x20, 0x00, 0x00,
        0x00,
    ];
    let zlib_bytes: &[u8] = &[
        0x78, 0x9c, 0x4b, 0x49, 0x2c, 0x49, 0xb4, 0x52, 0x48, 0x49, 0x4d, 0xcb, 0x49, 0x2c,
        0x49, 0x55, 0xc8, 0xcf, 0x4b, 0xe5, 0xe2, 0x4a, 0x41, 0x11, 0x2a, 0x29, 0xcf, 0xe7,
        0xe2, 0x02, 0x00, 0xfd, 0xca, 0x0c, 0x97,
    ];
    let raw_bytes: &[u8] = &[
        0x4a, 0x49, 0x2c, 0x49, 0xb4, 0x52, 0x28, 0x4a, 0x2c, 0x57, 0x48, 0x49, 0x4d, 0xcb,
        0x49, 0x2c, 0x49, 0xe5, 0xe2, 0x02, 0x00, 0x00, 0x00, 0xff, 0xff,
    ];
    let server = start_server(move |mut stream, head, _idx, _shutdown| {
        let path = head.lines().next().unwrap_or("").split_whitespace().nth(1).unwrap_or("");
        match path {
            "/gzip" => {
                write_head(
                    &mut stream,
                    "200 OK",
                    "Content-Type: text/event-stream\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\nAccess-Control-Allow-Origin: *\r\n",
                );
                for chunk in gzip_bytes.chunks(11) {
                    write_chunk(&mut stream, chunk);
                }
                write_chunk(&mut stream, b"");
            }
            "/deflate" => {
                write_head(
                    &mut stream,
                    "200 OK",
                    &format!(
                        "Content-Type: text/event-stream\r\nContent-Encoding: deflate\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\n",
                        zlib_bytes.len()
                    ),
                );
                let _ = stream.write_all(zlib_bytes);
                let _ = stream.flush();
            }
            "/rawdeflate" => {
                write_head(
                    &mut stream,
                    "200 OK",
                    &format!(
                        "Content-Type: text/event-stream\r\nContent-Encoding: deflate\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\n",
                        raw_bytes.len()
                    ),
                );
                let _ = stream.write_all(raw_bytes);
                let _ = stream.flush();
            }
            _ => {}
        }
    });
    let port = server.port;
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        &format!(
            r#"
            window.__comp_results = [];
            var streams = [];
            function open(name, want) {{
              var es = new EventSource('http://127.0.0.1:{port}/' + name);
              streams.push(es);
              var got = 0;
              es.onmessage = function (e) {{
                window.__comp_results.push(name + ':' + e.data);
                got++;
                if (got >= want) es.close();
              }};
              es.onerror = function () {{ window.__comp_results.push(name + ':error'); }};
            }}
            open('gzip', 2);
            open('deflate', 2);
            open('rawdeflate', 1);
            'ok'
            "#
        )
        .as_str(),
    );
    wait_for(
        &mut page,
        5000,
        "window.__comp_results.length >= 5 ? 'done' : ''",
    );
    let results = eval(&mut page, "JSON.stringify(window.__comp_results)");
    assert_eq!(
        results,
        r#"["gzip:gzip one","gzip:gzip two","deflate:deflate one","deflate:deflate two","rawdeflate:raw deflate"]"#
    );
}
