//! Round-trip WebSocket checks against a real loopback RFC 6455 server.

use std::io::{self, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use veyra_engine::{LoadOptions, Page};

struct Server {
    port: u16,
    closed: Arc<AtomicBool>,
}

struct ServerConn {
    stream: TcpStream,
    buf: Vec<u8>,
}

impl ServerConn {
    fn read_n(&mut self, n: usize) -> io::Result<Vec<u8>> {
        while self.buf.len() < n {
            let mut tmp = [0u8; 4096];
            let got = self.stream.read(&mut tmp)?;
            if got == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "client closed connection",
                ));
            }
            self.buf.extend_from_slice(&tmp[..got]);
        }
        let out: Vec<u8> = self.buf.drain(..n).collect();
        Ok(out)
    }

    fn write_raw(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.stream.write_all(bytes)?;
        self.stream.flush()
    }
}

struct Frame {
    fin: bool,
    rsv1: bool,
    opcode: u8,
    payload: Vec<u8>,
}

fn spawn_server() -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().unwrap().port();
    let closed = Arc::new(AtomicBool::new(false));
    let closed_flag = closed.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let closed = closed_flag.clone();
            thread::spawn(move || {
                let _ = handle_connection(stream, closed);
            });
        }
    });
    Server { port, closed }
}

fn handle_connection(stream: TcpStream, closed: Arc<AtomicBool>) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut conn = ServerConn {
        stream,
        buf: Vec::new(),
    };
    let head = loop {
        if let Some(i) = conn.buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break String::from_utf8_lossy(&conn.buf[..i + 4]).to_string();
        }
        let mut tmp = [0u8; 4096];
        let got = conn.stream.read(&mut tmp)?;
        if got == 0 {
            closed.store(true, Ordering::SeqCst);
            return Ok(());
        }
        conn.buf.extend_from_slice(&tmp[..got]);
    };
    // Drop the request head from the buffer; frames may follow immediately.
    if let Some(i) = conn.buf.windows(4).position(|w| w == b"\r\n\r\n") {
        conn.buf.drain(..i + 4);
    }
    let mut key = String::new();
    let mut protocols: Vec<String> = Vec::new();
    for line in head.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim();
            let v = v.trim();
            if k.eq_ignore_ascii_case("sec-websocket-key") {
                key = v.to_string();
            } else if k.eq_ignore_ascii_case("sec-websocket-protocol") {
                protocols = v
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
        }
    }
    let accept = veyra_net::websocket::accept_key(&key);
    let mut resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n"
    );
    if let Some(proto) = protocols.last() {
        resp.push_str(&format!("Sec-WebSocket-Protocol: {proto}\r\n"));
    }
    resp.push_str("\r\n");
    conn.write_raw(resp.as_bytes())?;

    loop {
        let frame = match read_client_frame(&mut conn) {
            Ok(f) => f,
            Err(_) => {
                closed.store(true, Ordering::SeqCst);
                return Ok(());
            }
        };
        match frame.opcode {
            0x1 | 0x2 => {
                if frame.opcode == 0x1 && frame.payload == b"fragment" {
                    send_frame(&mut conn, false, 0x1, b"frag")?;
                    send_frame(&mut conn, true, 0x9, b"p")?;
                    send_frame(&mut conn, true, 0x0, b"mented")?;
                } else {
                    send_frame(&mut conn, frame.fin, frame.opcode, &frame.payload)?;
                }
            }
            0x8 => {
                send_frame(&mut conn, true, 0x8, &frame.payload)?;
                break;
            }
            0x9 => send_frame(&mut conn, true, 0xA, &frame.payload)?,
            0xA => {}
            _ => break,
        }
    }
    Ok(())
}

fn read_client_frame(conn: &mut ServerConn) -> io::Result<Frame> {
    let head = conn.read_n(2)?;
    let fin = head[0] & 0x80 != 0;
    let rsv1 = head[0] & 0x40 != 0;
    let opcode = head[0] & 0x0f;
    let masked = head[1] & 0x80 != 0;
    if !masked {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "client frame was not masked",
        ));
    }
    let len7 = (head[1] & 0x7f) as usize;
    let len = if len7 <= 125 {
        len7
    } else if len7 == 126 {
        let ext = conn.read_n(2)?;
        u16::from_be_bytes([ext[0], ext[1]]) as usize
    } else {
        let ext = conn.read_n(8)?;
        u64::from_be_bytes([
            ext[0], ext[1], ext[2], ext[3], ext[4], ext[5], ext[6], ext[7],
        ]) as usize
    };
    let mask = conn.read_n(4)?;
    let mut payload = conn.read_n(len)?;
    for (i, b) in payload.iter_mut().enumerate() {
        *b ^= mask[i % 4];
    }
    Ok(Frame {
        fin,
        rsv1,
        opcode,
        payload,
    })
}

fn send_frame(conn: &mut ServerConn, fin: bool, opcode: u8, payload: &[u8]) -> io::Result<()> {
    send_frame_rsv1(conn, fin, opcode, payload, false)
}

fn send_frame_rsv1(conn: &mut ServerConn, fin: bool, opcode: u8, payload: &[u8], rsv1: bool) -> io::Result<()> {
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
    conn.write_raw(&out)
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
                "JSON.stringify(window.__ws_results || window.__ws_state || null)",
            );
            let errors = page.errors.clone();
            panic!("timed out waiting for {expr}; errors: {errors:?}; state: {state}");
        }
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn echo_text_binary_subprotocol_and_close_handshake() {
    let server = spawn_server();
    let port = server.port;
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        r#"
            window.__ws_results = [];
            window.__ws_errors = [];
            window.__ws = new WebSocket('ws://127.0.0.1:__PORT__/echo', ['chat', 'superchat']);
            window.__ws.binaryType = 'arraybuffer';
            window.__ws.onerror = function (e) { __ws_errors.push(e.type); };
            var ws = window.__ws;
            var step = 0;
            ws.onopen = function () {
              __ws_results.push('open:' + ws.readyState + ':' + ws.protocol + ':' + ws.extensions + ':' + ws.url);
              ws.send('hello');
            };
            ws.onmessage = function (e) {
              if (step === 0) {
                step = 1;
                __ws_results.push('text:' + (typeof e.data) + ':' + e.data);
                ws.send(new Uint8Array([0, 1, 2, 255]));
              } else if (step === 1) {
                step = 2;
                var bytes = Array.from(new Uint8Array(e.data));
                __ws_results.push('binary:' + (e.data instanceof ArrayBuffer) + ':' + bytes.join(','));
                ws.send('fragment');
              } else {
                step = 3;
                __ws_results.push('fragmented:' + e.data);
                ws.close(1000, 'bye');
              }
            };
            ws.onclose = function (e) {
              __ws_results.push('close:' + e.code + ':' + e.reason + ':' + e.wasClean + ':' + ws.readyState + ':' + (e instanceof CloseEvent));
            };
            'ok'
            "#
        .replace("__PORT__", &port.to_string()).as_str(),
    );
    wait_for(&mut page, 5000, "window.__ws_results.length >= 5 ? 'done' : ''");
    let results = eval(&mut page, "JSON.stringify(window.__ws_results)");
    assert_eq!(
        results,
        r#"["open:1:superchat::ws://127.0.0.1:PORT/echo","text:string:hello","binary:true:0,1,2,255","fragmented:fragmented","close:1000:bye:true:3:true"]"#
            .replace("PORT", &port.to_string())
    );
    assert_eq!(eval(&mut page, "window.__ws_errors.length"), "0");
    assert_eq!(eval(&mut page, "window.__ws.bufferedAmount"), "0");
}

#[test]
fn blob_binary_type_and_blob_send() {
    let server = spawn_server();
    let port = server.port;
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        r#"
            window.__ws_results = [];
            var ws = new WebSocket('ws://127.0.0.1:__PORT__/blob');
            ws.onopen = function () {
              __ws_results.push('open:' + ws.readyState + ':' + ws.binaryType + ':' + ws.protocol);
              ws.send(new Blob([new Uint8Array([5, 6, 7, 8])]));
            };
            ws.onmessage = function (e) {
              if (__ws_results.length === 1) {
                __ws_results.push('first:' + (e.data instanceof Blob) + ':' + e.data.size + ':' + e.data.type);
                e.data.arrayBuffer().then(function (buf) {
                  __ws_results.push('blobdata:' + Array.from(new Uint8Array(buf)).join(','));
                  ws.binaryType = 'arraybuffer';
                  ws.send(new Uint8Array([9, 8, 7]));
                });
              } else {
                __ws_results.push('second:' + (e.data instanceof ArrayBuffer) + ':' + Array.from(new Uint8Array(e.data)).join(','));
                ws.close(1000);
              }
            };
            ws.onclose = function (e) {
              __ws_results.push('close:' + e.code + ':' + e.wasClean + ':' + ws.readyState);
            };
            'ok'
            "#
        .replace("__PORT__", &port.to_string()).as_str(),
    );
    wait_for(&mut page, 5000, "window.__ws_results.length >= 5 ? 'done' : ''");
    let results = eval(&mut page, "JSON.stringify(window.__ws_results)");
    assert_eq!(
        results,
        r#"["open:1:blob:","first:true:4:","blobdata:5,6,7,8","second:true:9,8,7","close:1000:true:3"]"#
    );
}

#[test]
fn large_binary_echo_is_intact() {
    let server = spawn_server();
    let port = server.port;
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        r#"
            window.__ws_state = { done: false, result: '' };
            window.__ws_payload = new Uint8Array(70000);
            for (var i = 0; i < window.__ws_payload.length; i++) window.__ws_payload[i] = (i * 37 + 11) & 255;
            var ws = new WebSocket('ws://127.0.0.1:__PORT__/large');
            ws.binaryType = 'arraybuffer';
            ws.onopen = function () { ws.send(window.__ws_payload); };
            ws.onmessage = function (e) {
              var got = new Uint8Array(e.data);
              var ok = got.length === window.__ws_payload.length;
              if (ok) for (var i = 0; i < got.length; i++) if (got[i] !== window.__ws_payload[i]) { ok = false; break; }
              __ws_state.result = got.length + ':' + ok;
              __ws_state.done = true;
              ws.close(1000);
            };
            ws.onclose = function () { __ws_state.closed = true; };
            'ok'
            "#
        .replace("__PORT__", &port.to_string()).as_str(),
    );
    wait_for(&mut page, 5000, "window.__ws_state.done ? 'done' : ''");
    assert_eq!(eval(&mut page, "window.__ws_state.result"), "70000:true");
    wait_for(&mut page, 5000, "window.__ws_state.closed ? 'done' : ''");
}

#[test]
fn refused_connection_reports_error_then_close() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        r#"
            window.__ws_results = [];
            var ws = new WebSocket('ws://127.0.0.1:__PORT__/refused');
            ws.onopen = function () { __ws_results.push('open'); };
            ws.onerror = function (e) { __ws_results.push('error:' + e.type + ':' + ws.readyState); };
            ws.onclose = function (e) {
              __ws_results.push('close:' + e.code + ':' + e.reason + ':' + e.wasClean + ':' + ws.readyState);
            };
            'ok'
            "#
        .replace("__PORT__", &port.to_string()).as_str(),
    );
    wait_for(&mut page, 3000, "window.__ws_results.length >= 2 ? 'done' : ''");
    assert_eq!(
        eval(&mut page, "JSON.stringify(window.__ws_results)"),
        r#"["error:error:2","close:1006::false:3"]"#
    );
}

#[test]
fn page_teardown_closes_socket() {
    let server = spawn_server();
    let port = server.port;
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        r#"
            window.__ws_state = { opened: false, echoed: false };
            var ws = new WebSocket('ws://127.0.0.1:__PORT__/teardown');
            ws.onopen = function () { __ws_state.opened = true; ws.send('hi'); };
            ws.onmessage = function () { __ws_state.echoed = true; };
            'ok'
            "#
        .replace("__PORT__", &port.to_string()).as_str(),
    );
    wait_for(&mut page, 3000, "window.__ws_state.echoed ? 'done' : ''");
    assert!(!server.closed.load(Ordering::SeqCst));
    drop(page);
    let started = Instant::now();
    while !server.closed.load(Ordering::SeqCst) {
        if started.elapsed() > Duration::from_secs(3) {
            panic!("server did not observe the socket closing after page teardown");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn constructor_and_method_validation() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
          var out = [];
          function nameOf(fn) { try { fn(); return 'no-throw'; } catch (e) { return e.name; } }
          out.push(nameOf(function () { new WebSocket('ftp://127.0.0.1/x'); }));
          out.push(nameOf(function () { new WebSocket('http://127.0.0.1/x'); }));
          out.push(nameOf(function () { new WebSocket('ws://127.0.0.1:1/x#frag'); }));
          out.push(nameOf(function () { new WebSocket('ws://127.0.0.1:1/x', ['bad protocol']); }));
          out.push(nameOf(function () { new WebSocket('ws://127.0.0.1:1/x', ['a', 'a']); }));
          var ws = new WebSocket('ws://127.0.0.1:1/x');
          out.push(ws.readyState);
          out.push(ws instanceof EventTarget);
          out.push(nameOf(function () { ws.send('early'); }));
          out.push(nameOf(function () { ws.close(1006); }));
          out.push(nameOf(function () { ws.close(3000, new Array(130).join('x')); }));
          ws.close();
          return out.join('|');
        })()
        "#
        ,
    );
    assert_eq!(
        out,
        "SyntaxError|SyntaxError|SyntaxError|SyntaxError|SyntaxError|0|true|InvalidStateError|InvalidAccessError|SyntaxError"
    );
}


fn spawn_deflate_echo_server() -> (Server, Arc<std::sync::Mutex<Vec<(bool, Vec<u8>)>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().unwrap().port();
    let closed = Arc::new(AtomicBool::new(false));
    let closed_flag = closed.clone();
    let seen: Arc<std::sync::Mutex<Vec<(bool, Vec<u8>)>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen_flag = seen.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let closed = closed_flag.clone();
            let seen = seen_flag.clone();
            thread::spawn(move || {
                let _ = handle_deflate_connection(stream, closed, seen);
            });
        }
    });
    (Server { port, closed }, seen)
}

fn handle_deflate_connection(
    stream: TcpStream,
    closed: Arc<AtomicBool>,
    seen: Arc<std::sync::Mutex<Vec<(bool, Vec<u8>)>>>,
) -> io::Result<()> {
    stream.set_nodelay(true)?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut conn = ServerConn { stream, buf: Vec::new() };
    let head = loop {
        if let Some(i) = conn.buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break String::from_utf8_lossy(&conn.buf[..i + 4]).to_string();
        }
        let mut tmp = [0u8; 4096];
        let got = conn.stream.read(&mut tmp)?;
        if got == 0 {
            closed.store(true, Ordering::SeqCst);
            return Ok(());
        }
        conn.buf.extend_from_slice(&tmp[..got]);
    };
    if let Some(i) = conn.buf.windows(4).position(|w| w == b"\r\n\r\n") {
        conn.buf.drain(..i + 4);
    }
    let mut key = String::new();
    let mut offered = false;
    for line in head.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim();
            let v = v.trim();
            if k.eq_ignore_ascii_case("sec-websocket-key") {
                key = v.to_string();
            } else if k.eq_ignore_ascii_case("sec-websocket-extensions") {
                offered = v.to_ascii_lowercase().contains("permessage-deflate");
            }
        }
    }
    if !offered {
        closed.store(true, Ordering::SeqCst);
        return Ok(());
    }
    let accept = veyra_net::websocket::accept_key(&key);
    let resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\nSec-WebSocket-Extensions: permessage-deflate; server_no_context_takeover; client_no_context_takeover\r\n\r\n"
    );
    conn.write_raw(resp.as_bytes())?;
    loop {
        let frame = match read_client_frame(&mut conn) {
            Ok(f) => f,
            Err(_) => {
                closed.store(true, Ordering::SeqCst);
                return Ok(());
            }
        };
        match frame.opcode {
            0x1 | 0x2 => {
                seen.lock().unwrap().push((frame.rsv1, frame.payload.clone()));
                if frame.rsv1 {
                    // Echo the client's raw-deflate payload as a compressed
                    // server frame; client and server direction decoders start
                    // from fresh context under no_context_takeover.
                    send_frame_rsv1(&mut conn, frame.fin, frame.opcode, &frame.payload, true)?;
                } else {
                    send_frame(&mut conn, frame.fin, frame.opcode, &frame.payload)?;
                }
            }
            0x8 => {
                send_frame(&mut conn, true, 0x8, &frame.payload)?;
                break;
            }
            0x9 => send_frame(&mut conn, true, 0xA, &frame.payload)?,
            0xA => {}
            _ => break,
        }
    }
    Ok(())
}

#[test]
fn permessage_deflate_compresses_outgoing_messages() {
    let (server, seen) = spawn_deflate_echo_server();
    let port = server.port;
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let text = "compressed payload ".repeat(20);
    eval(
        &mut page,
        format!(
            r#"
            window.__ws_state = {{ opened: false, message: null, ext: '', error: false }};
            window.__ws = new WebSocket('ws://127.0.0.1:{port}/deflate');
            window.__ws.onopen = function () {{
              window.__ws_state.opened = true;
              window.__ws_state.ext = window.__ws.extensions;
              window.__ws.send({text_js});
            }};
            window.__ws.onmessage = function (e) {{
              window.__ws_state.message = e.data;
              window.__ws.close();
            }};
            window.__ws.onerror = function () {{ window.__ws_state.error = true; }};
            'ok'
            "#,
            text_js = serde_js_string(&text)
        )
        .as_str(),
    );
    wait_for(&mut page, 3000, "window.__ws_state.message !== null ? 'done' : ''");
    let state = eval(&mut page, "JSON.stringify(window.__ws_state)");
    assert!(state.contains(r#""opened":true"#), "websocket opened: {state}");
    assert!(state.contains("permessage-deflate"), "negotiated extension reported: {state}");
    assert_eq!(
        eval(&mut page, "window.__ws_state.message"),
        text,
        "compressed echo decodes to the original text"
    );
    let frames = seen.lock().unwrap().clone();
    assert_eq!(frames.len(), 1, "server saw one message frame");
    assert!(frames[0].0, "client message frame had RSV1 set");
    assert_ne!(frames[0].1, text.as_bytes(), "client message payload was compressed");
    assert!(frames[0].1.len() < text.len(), "repetitive payload compressed smaller");
}

fn serde_js_string(s: &str) -> String {
    let mut out = String::from("\"");
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out.push('"');
    out
}
