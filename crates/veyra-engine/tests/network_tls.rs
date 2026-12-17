//! Loopback TLS (`https://` EventSource and `wss://` WebSocket) plus
//! `permessage-deflate` negotiation and decoding checks.

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once};
use std::thread;
use std::time::{Duration, Instant};

use veyra_engine::{LoadOptions, Page};
use veyra_net::testserver::{TlsTestServer, TlsTestStream};

static TLS_ENV: Once = Once::new();

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/tls")
        .join(name)
}

fn cert_pem() -> String {
    std::fs::read_to_string(fixture("loopback-cert.pem")).expect("read test cert")
}

fn key_pem() -> String {
    std::fs::read_to_string(fixture("loopback-key.pem")).expect("read test key")
}

fn ensure_tls_env() {
    let ca = fixture("loopback-ca.pem");
    TLS_ENV.call_once(|| {
        std::env::set_var("SSL_CERT_FILE", &ca);
    });
}

fn read_head<S: Read>(stream: &mut S) -> String {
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

fn header_value(head: &str, name: &str) -> Option<String> {
    for line in head.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case(name) {
                return Some(v.trim().to_string());
            }
        }
    }
    None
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
                "JSON.stringify({r: window.__net_results || null, e: window.__net_events || null})",
            );
            let errors = page.errors.clone();
            panic!("timed out waiting for {expr}; errors: {errors:?}; state: {state}");
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn hold_until_closed(mut stream: TlsTestStream, shutdown: Arc<AtomicBool>) {
    stream
        .set_read_timeout(Duration::from_millis(50))
        .ok();
    let mut buf = [0u8; 64];
    loop {
        if shutdown.load(Ordering::SeqCst) {
            return;
        }
        match stream.read(&mut buf) {
            Ok(0) => return,
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return,
        }
    }
}

#[test]
fn eventsource_over_https_loopback() {
    ensure_tls_env();
    let cert = cert_pem();
    let key = key_pem();
    let request_heads = Arc::new(Mutex::new(Vec::new()));
    let heads = request_heads.clone();
    let server = TlsTestServer::start(&cert, &key, move |mut stream, _idx, shutdown| {
        stream
            .set_read_timeout(Duration::from_secs(3))
            .expect("set timeout");
        let head = read_head(&mut stream);
        heads.lock().unwrap().push(head);
        let _ = stream.write_all(
            b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nAccess-Control-Allow-Origin: *\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        );
        let _ = stream.write_all(b"12\r\ndata: secure tls\n\n\r\n");
        let _ = stream.flush();
        hold_until_closed(stream, shutdown);
    })
    .expect("start TLS test server");
    let url = server.url("/events");
    let origin = server.origin();
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        &format!(
            r#"
            window.__net_results = [];
            window.__net_events = [];
            var es = new EventSource('{url}');
            window.__net_es = es;
            es.onopen = function () {{ __net_results.push('open:' + es.readyState + ':' + es.url); }};
            es.onmessage = function (e) {{
              __net_results.push('msg:' + e.data + ':' + e.origin + ':' + es.readyState);
              es.close();
            }};
            es.onerror = function () {{ __net_results.push('error:' + es.readyState); }};
            'ok'
            "#
        )
        .as_str(),
    );
    wait_for(&mut page, 5000, "window.__net_results.length >= 2 ? 'done' : ''");
    // Allow the onopen/open event before the message, both are queued in order.
    let results: Vec<String> =
        serde_json::from_str(&eval(&mut page, "JSON.stringify(window.__net_results)")).unwrap();
    assert!(
        results.contains(&format!("open:1:{url}")),
        "missing open event: {results:?}"
    );
    assert!(
        results.contains(&format!("msg:secure tls:{origin}:1")),
        "missing message event: {results:?}"
    );
    assert_eq!(eval(&mut page, "window.__net_es.readyState"), "2");
    let heads = request_heads.lock().unwrap();
    assert_eq!(heads.len(), 1);
    assert!(
        heads[0].starts_with(&format!("GET /events HTTP/1.1")),
        "unexpected request: {:?}",
        heads[0]
    );
    assert!(heads[0].to_ascii_lowercase().contains("accept: text/event-stream"));
}

fn read_client_frame<S: Read>(stream: &mut S) -> io::Result<(bool, u8, Vec<u8>)> {
    let mut head = [0u8; 2];
    stream.read_exact(&mut head)?;
    let fin = head[0] & 0x80 != 0;
    let opcode = head[0] & 0x0f;
    if head[1] & 0x80 == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "client frame was not masked",
        ));
    }
    let len7 = (head[1] & 0x7f) as usize;
    let len = if len7 <= 125 {
        len7
    } else if len7 == 126 {
        let mut ext = [0u8; 2];
        stream.read_exact(&mut ext)?;
        u16::from_be_bytes(ext) as usize
    } else {
        let mut ext = [0u8; 8];
        stream.read_exact(&mut ext)?;
        u64::from_be_bytes(ext) as usize
    };
    let mut mask = [0u8; 4];
    stream.read_exact(&mut mask)?;
    let mut payload = vec![0u8; len];
    stream.read_exact(&mut payload)?;
    for (i, b) in payload.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    Ok((fin, opcode, payload))
}

fn server_frame(fin: bool, rsv1: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(10 + payload.len());
    out.push((if fin { 0x80 } else { 0 }) | (if rsv1 { 0x40 } else { 0 }) | (opcode & 0x0f));
    if payload.len() <= 125 {
        out.push(payload.len() as u8);
    } else if payload.len() <= 0xffff {
        out.push(126);
        out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

#[test]
fn websocket_wss_loopback_tls() {
    ensure_tls_env();
    let cert = cert_pem();
    let key = key_pem();
    let request_heads = Arc::new(Mutex::new(Vec::new()));
    let heads = request_heads.clone();
    let server = TlsTestServer::start(&cert, &key, move |mut stream, _idx, _shutdown| {
        stream
            .set_read_timeout(Duration::from_secs(5))
            .expect("set timeout");
        let head = read_head(&mut stream);
        heads.lock().unwrap().push(head.clone());
        let Some(key) = header_value(&head, "sec-websocket-key") else {
            return;
        };
        let accept = veyra_net::websocket::accept_key(&key);
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        if stream.write_all(resp.as_bytes()).is_err() || stream.flush().is_err() {
            return;
        }
        loop {
            let Ok((_fin, opcode, payload)) = read_client_frame(&mut stream) else {
                return;
            };
            match opcode {
                0x1 | 0x2 => {
                    let frame = server_frame(true, false, opcode, &payload);
                    if stream.write_all(&frame).is_err() || stream.flush().is_err() {
                        return;
                    }
                }
                0x8 => {
                    let frame = server_frame(true, false, 0x8, &payload);
                    let _ = stream.write_all(&frame);
                    let _ = stream.flush();
                    return;
                }
                _ => {}
            }
        }
    })
    .expect("start TLS WebSocket server");
    let url = format!("wss://{}/secure", server.addr);
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        &format!(
            r#"
            window.__net_results = [];
            window.__net_events = [];
            var ws = new WebSocket('{url}');
            ws.onopen = function () {{
              __net_results.push('open:' + ws.readyState + ':' + ws.extensions);
              ws.send('secure ws');
            }};
            ws.onmessage = function (e) {{ __net_results.push('msg:' + e.data); ws.close(1000, 'bye'); }};
            ws.onerror = function () {{ __net_results.push('error'); }};
            ws.onclose = function (e) {{ __net_results.push('close:' + e.code + ':' + e.wasClean + ':' + ws.readyState); }};
            'ok'
            "#
        )
        .as_str(),
    );
    wait_for(&mut page, 5000, "window.__net_results.length >= 3 ? 'done' : ''");
    assert_eq!(
        eval(&mut page, "JSON.stringify(window.__net_results)"),
        r#"["open:1:","msg:secure ws","close:1000:true:3"]"#
    );
    let heads = request_heads.lock().unwrap();
    assert_eq!(heads.len(), 1);
    assert!(heads[0].starts_with("GET /secure HTTP/1.1"), "{:?}", heads[0]);
}

struct PlainServer {
    port: u16,
    shutdown: Arc<AtomicBool>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Drop for PlainServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
    }
}

fn start_plain_server<F>(handler: F) -> PlainServer
where
    F: Fn(TcpStream, String, usize) + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().unwrap().port();
    let shutdown = Arc::new(AtomicBool::new(false));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let stop = shutdown.clone();
    let log = requests.clone();
    let handler = Arc::new(handler);
    let count = Arc::new(AtomicUsize::new(0));
    thread::spawn(move || {
        for stream in listener.incoming() {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            let Ok(mut stream) = stream else { break };
            let handler = handler.clone();
            let log = log.clone();
            let idx = count.fetch_add(1, Ordering::SeqCst);
            thread::spawn(move || {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let head = read_head(&mut stream);
                log.lock().unwrap().push(head.clone());
                handler(stream, head, idx);
            });
        }
    });
    PlainServer {
        port,
        shutdown,
        requests,
    }
}

#[test]
fn websocket_permessage_deflate_negotiation_and_decoding() {
    let server = start_plain_server(move |mut stream, head, _idx| {
        let Some(key) = header_value(&head, "sec-websocket-key") else {
            return;
        };
        let accept = veyra_net::websocket::accept_key(&key);
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Extensions: permessage-deflate; server_max_window_bits=15; client_max_window_bits=15\r\n\r\n"
        );
        if stream.write_all(resp.as_bytes()).is_err() || stream.flush().is_err() {
            return;
        }
        // Raw DEFLATE payloads with the 00 00 ff ff tail stripped, compressed
        // in sequence with context takeover:
        // "hello compressed", "takeover message", "fragmented compressed",
        // "binary compressed".
        let first: Vec<u8> = vec![
            0xca, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0x48, 0xce, 0xcf, 0x2d, 0x28, 0x4a, 0x2d, 0x2e,
            0x4e, 0x4d, 0x01, 0x00,
        ];
        let second: Vec<u8> = vec![
            0x2a, 0x49, 0xcc, 0x4e, 0xcd, 0x2f, 0x4b, 0x2d, 0x52, 0xc8, 0x05, 0x72, 0x13, 0xd3,
            0x53, 0x01, 0x00,
        ];
        let third: Vec<u8> = vec![0x4a, 0x2b, 0x4a, 0x4c, 0xcf, 0x4d, 0xcd, 0x2b, 0x49, 0x4d, 0x41, 0x52, 0x04, 0x00];
        let fourth: Vec<u8> = vec![0x4a, 0xca, 0xcc, 0x4b, 0x2c, 0xaa, 0x44, 0x12, 0x00, 0x00];
        let mut out = Vec::new();
        out.extend_from_slice(&server_frame(true, true, 0x1, &first));
        out.extend_from_slice(&server_frame(true, true, 0x1, &second));
        let split = third.len() / 2;
        out.extend_from_slice(&server_frame(false, true, 0x1, &third[..split]));
        out.extend_from_slice(&server_frame(true, false, 0x9, b"p"));
        out.extend_from_slice(&server_frame(true, false, 0x0, &third[split..]));
        out.extend_from_slice(&server_frame(true, true, 0x2, &fourth));
        if stream.write_all(&out).is_err() || stream.flush().is_err() {
            return;
        }
        // Wait for the client's close frame, ignoring its pong to our ping.
        loop {
            match read_client_frame(&mut stream) {
                Ok((_fin, 0x8, payload)) => {
                    let frame = server_frame(true, false, 0x8, &payload);
                    let _ = stream.write_all(&frame);
                    let _ = stream.flush();
                    return;
                }
                Ok((_fin, 0xA, _)) => {}
                Ok(_) => {}
                Err(_) => return,
            }
        }
    });
    let port = server.port;
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        &format!(
            r#"
            window.__net_results = [];
            window.__net_events = [];
            var ws = new WebSocket('ws://127.0.0.1:{port}/deflate');
            ws.binaryType = 'arraybuffer';
            ws.onopen = function () {{ __net_results.push('open:' + ws.extensions); }};
            ws.onmessage = function (e) {{
              if (typeof e.data === 'string') __net_results.push('text:' + e.data);
              else __net_results.push('bin:' + Array.from(new Uint8Array(e.data)).join(','));
              if (__net_results.length === 5) ws.close(1000);
            }};
            ws.onerror = function () {{ __net_results.push('error'); }};
            ws.onclose = function (e) {{ __net_results.push('close:' + e.code + ':' + e.wasClean + ':' + ws.readyState); }};
            'ok'
            "#
        )
        .as_str(),
    );
    wait_for(&mut page, 5000, "window.__net_results.length >= 6 ? 'done' : ''");
    assert_eq!(
        eval(&mut page, "JSON.stringify(window.__net_results)"),
        r#"["open:permessage-deflate; server_max_window_bits=15; client_max_window_bits=15","text:hello compressed","text:takeover message","text:fragmented compressed","bin:98,105,110,97,114,121,32,99,111,109,112,114,101,115,115,101,100","close:1000:true:3"]"#
    );
    let heads = server.requests.lock().unwrap();
    assert_eq!(heads.len(), 1);
    assert!(
        heads[0]
            .to_ascii_lowercase()
            .contains("sec-websocket-extensions: permessage-deflate"),
        "client did not offer permessage-deflate: {:?}",
        heads[0]
    );
}
