//! A real RFC 6455 WebSocket client.
//!
//! Connections run on a background thread so the page's JS thread never
//! blocks on DNS, TCP, TLS or frame reads. The thread owns the socket, writes
//! queued frames between reads, and publishes protocol events to a queue that
//! the page's event loop polls.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flate2::write::DeflateEncoder;
use flate2::{Compression, Decompress, FlushDecompress};
use rustls::ClientConfig;
use veyra_common::util::base64_encode;
use veyra_common::Url;

use crate::conn::{Conn, Transport};
use crate::dns::DnsCache;

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_MESSAGE: usize = 64 * 1024 * 1024;
const READ_POLL: Duration = Duration::from_millis(8);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// Events published by a connection worker.
#[derive(Debug, Clone)]
pub enum WsEvent {
    Open {
        id: u64,
        protocol: String,
        extensions: String,
    },
    Text {
        id: u64,
        text: String,
    },
    Binary {
        id: u64,
        data: Vec<u8>,
    },
    Error {
        id: u64,
        message: String,
    },
    Close {
        id: u64,
        code: u16,
        reason: String,
        was_clean: bool,
    },
}

enum OutMsg {
    Send { binary: bool, data: Vec<u8> },
    Close { code: Option<u16>, reason: String },
}

struct Shared {
    events: Mutex<VecDeque<WsEvent>>,
    out: Sender<OutMsg>,
    buffered: AtomicU64,
    close_requested: AtomicBool,
    shutdown: AtomicBool,
    socket: Mutex<Option<TcpStream>>,
}

impl Shared {
    fn push(&self, event: WsEvent) {
        self.events.lock().unwrap().push_back(event);
    }

    fn fail(&self, id: u64, message: impl Into<String>, send_error: bool) {
        if send_error {
            self.push(WsEvent::Error {
                id,
                message: message.into(),
            });
        }
        self.push(WsEvent::Close {
            id,
            code: 1006,
            reason: String::new(),
            was_clean: false,
        });
    }

    fn sub_buffered(&self, n: usize) {
        let n = n as u64;
        let _ = self
            .buffered
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |cur| {
                Some(cur.saturating_sub(n))
            });
    }
}

/// Owns every WebSocket opened by one page.
pub struct WebSocketManager {
    tls: Arc<ClientConfig>,
    next_id: AtomicU64,
    conns: Mutex<HashMap<u64, Arc<Shared>>>,
}

impl WebSocketManager {
    pub fn new(tls: Arc<ClientConfig>) -> WebSocketManager {
        WebSocketManager {
            tls,
            next_id: AtomicU64::new(1),
            conns: Mutex::new(HashMap::new()),
        }
    }

    /// Validates the URL/protocols and starts a background connection.
    pub fn open(
        &self,
        url: &str,
        protocols: &[String],
        origin: &str,
    ) -> Result<u64, String> {
        let target = Url::parse(url).ok_or_else(|| format!("invalid WebSocket URL: {url}"))?;
        if !matches!(target.scheme.as_str(), "ws" | "wss") {
            return Err(format!(
                "WebSocket URL scheme must be ws or wss, got {:?}",
                target.scheme
            ));
        }
        if target.host.is_empty() {
            return Err("invalid WebSocket URL: missing host".into());
        }
        if target.fragment.is_some() {
            return Err("invalid WebSocket URL: fragment is not allowed".into());
        }
        for (i, p) in protocols.iter().enumerate() {
            if !valid_protocol_token(p) {
                return Err(format!("invalid WebSocket protocol: {p:?}"));
            }
            if protocols[..i].iter().any(|q| q.eq_ignore_ascii_case(p)) {
                return Err(format!("duplicate WebSocket protocol: {p:?}"));
            }
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            events: Mutex::new(VecDeque::new()),
            out: tx,
            buffered: AtomicU64::new(0),
            close_requested: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            socket: Mutex::new(None),
        });
        self.conns.lock().unwrap().insert(id, shared.clone());
        let tls = self.tls.clone();
        let origin = origin.to_string();
        let protocols = protocols.to_vec();
        let target_url = target.without_fragment().to_string();
        let shared_thread = shared.clone();
        let _ = std::thread::Builder::new()
            .name(format!("veyra-ws-{id}"))
            .spawn(move || {
                run_worker(shared_thread, id, &target_url, &protocols, &origin, tls, rx);
            });
        Ok(id)
    }

    pub fn send(&self, id: u64, binary: bool, data: Vec<u8>) -> Result<(), String> {
        let shared = self
            .conns
            .lock()
            .unwrap()
            .get(&id)
            .cloned()
            .ok_or_else(|| "WebSocket is closed".to_string())?;
        if shared.shutdown.load(Ordering::Relaxed) {
            return Err("WebSocket is closed".into());
        }
        let len = data.len() as u64;
        shared.buffered.fetch_add(len, Ordering::Relaxed);
        if shared.out.send(OutMsg::Send { binary, data }).is_err() {
            shared.sub_buffered(len as usize);
            return Err("WebSocket connection ended".into());
        }
        Ok(())
    }

    pub fn close(&self, id: u64, code: Option<u16>, reason: String) {
        let shared = self.conns.lock().unwrap().get(&id).cloned();
        let Some(shared) = shared else { return };
        shared.close_requested.store(true, Ordering::Relaxed);
        let _ = shared.out.send(OutMsg::Close { code, reason });
    }

    pub fn buffered(&self, id: u64) -> u64 {
        self.conns
            .lock()
            .unwrap()
            .get(&id)
            .map(|s| s.buffered.load(Ordering::Relaxed))
            .unwrap_or(0)
    }

    pub fn has_pending(&self) -> bool {
        self.conns
            .lock()
            .unwrap()
            .values()
            .any(|s| !s.events.lock().unwrap().is_empty())
    }

    /// Drains all queued events in id order; a connection is forgotten after
    /// its terminal `Close` event has been handed to JS.
    pub fn poll(&self) -> Vec<WsEvent> {
        let mut ids: Vec<u64> = self.conns.lock().unwrap().keys().copied().collect();
        ids.sort_unstable();
        let mut out = Vec::new();
        let mut remove = Vec::new();
        for id in ids {
            let shared = match self.conns.lock().unwrap().get(&id).cloned() {
                Some(s) => s,
                None => continue,
            };
            let mut queue = shared.events.lock().unwrap();
            while let Some(ev) = queue.pop_front() {
                if matches!(ev, WsEvent::Close { .. }) {
                    remove.push(id);
                }
                out.push(ev);
            }
        }
        if !remove.is_empty() {
            let mut conns = self.conns.lock().unwrap();
            for id in remove {
                conns.remove(&id);
            }
        }
        out
    }

    /// Signals every worker to stop and closes its socket.
    pub fn shutdown(&self) {
        let conns: Vec<Arc<Shared>> = self
            .conns
            .lock()
            .unwrap()
            .drain()
            .map(|(_, s)| s)
            .collect();
        for shared in conns {
            shared.shutdown.store(true, Ordering::Relaxed);
            if let Some(sock) = shared.socket.lock().unwrap().as_ref() {
                let _ = sock.shutdown(Shutdown::Both);
            }
        }
    }
}

impl Drop for WebSocketManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn valid_protocol_token(p: &str) -> bool {
    !p.is_empty()
        && p.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
}

fn run_worker(
    shared: Arc<Shared>,
    id: u64,
    url: &str,
    protocols: &[String],
    origin: &str,
    tls: Arc<ClientConfig>,
    rx: Receiver<OutMsg>,
) {
    let Some(target) = Url::parse(url) else {
        shared.fail(id, "invalid WebSocket URL", true);
        return;
    };
    let secure = target.scheme == "wss";
    let port = target.host_port();
    let host = target.host.clone();
    let scheme = if secure { "https" } else { "http" };
    let mut dns = DnsCache::new();
    dns.load_hosts_file("/etc/hosts");

    let mut conn = match Conn::connect(
        scheme,
        &host,
        port,
        &tls,
        &dns,
        Duration::from_secs(12),
    ) {
        Ok(c) => c,
        Err(e) => {
            if !shared.shutdown.load(Ordering::Relaxed) {
                shared.fail(id, format!("WebSocket connection failed: {e}"), true);
            }
            return;
        }
    };
    if shared.shutdown.load(Ordering::Relaxed) {
        return;
    }
    if shared.close_requested.load(Ordering::Relaxed) {
        shared.fail(id, "WebSocket closed before it opened", true);
        return;
    }
    if let Err(e) = conn.handshake() {
        if !shared.shutdown.load(Ordering::Relaxed) {
            shared.fail(id, format!("WebSocket TLS handshake failed: {e}"), true);
        }
        return;
    }

    let key = base64_encode(&random_bytes(16));
    let default_port = if secure { 443 } else { 80 };
    let host_header = if port != default_port {
        format!("{host}:{port}")
    } else {
        host.clone()
    };
    let mut req = format!(
        "GET {} HTTP/1.1\r\nHost: {host_header}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Extensions: permessage-deflate; client_max_window_bits\r\n",
        target.request_target()
    );
    if !protocols.is_empty() {
        req.push_str("Sec-WebSocket-Protocol: ");
        req.push_str(&protocols.join(", "));
        req.push_str("\r\n");
    }
    if !origin.is_empty() {
        req.push_str(&format!("Origin: {origin}\r\n"));
    }
    req.push_str("\r\n");
    if let Err(e) = conn.write_all(req.as_bytes()) {
        if !shared.shutdown.load(Ordering::Relaxed) {
            shared.fail(id, format!("WebSocket handshake write failed: {e}"), true);
        }
        return;
    }

    let status = match conn.read_line(32 * 1024) {
        Ok(s) => s,
        Err(e) => {
            if !shared.shutdown.load(Ordering::Relaxed) {
                shared.fail(id, format!("WebSocket handshake failed: {e}"), true);
            }
            return;
        }
    };
    let status_code = status.split_whitespace().nth(1).unwrap_or("");
    if status_code != "101" {
        if !shared.shutdown.load(Ordering::Relaxed) {
            shared.fail(
                id,
                format!("WebSocket handshake failed: HTTP status {status_code}"),
                true,
            );
        }
        return;
    }
    let mut headers: Vec<(String, String)> = Vec::new();
    loop {
        let line = match conn.read_line(32 * 1024) {
            Ok(l) => l,
            Err(e) => {
                if !shared.shutdown.load(Ordering::Relaxed) {
                    shared.fail(id, format!("WebSocket handshake failed: {e}"), true);
                }
                return;
            }
        };
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
    let header = |name: &str| -> Option<&str> {
        headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    };
    let upgrade_ok = header("upgrade")
        .map(|v| v.eq_ignore_ascii_case("websocket"))
        .unwrap_or(false);
    let connection_ok = header("connection")
        .map(|v| v.split(',').any(|p| p.trim().eq_ignore_ascii_case("upgrade")))
        .unwrap_or(false);
    let accept_ok = header("sec-websocket-accept")
        .map(|v| v == accept_key(&key))
        .unwrap_or(false);
    if !upgrade_ok || !connection_ok || !accept_ok {
        if !shared.shutdown.load(Ordering::Relaxed) {
            shared.fail(id, "WebSocket handshake response was invalid", true);
        }
        return;
    }
    let extension_values: Vec<String> = headers
        .iter()
        .filter(|(k, _)| k == "sec-websocket-extensions")
        .map(|(_, v)| v.clone())
        .collect();
    let extension_header = if extension_values.is_empty() {
        None
    } else {
        Some(extension_values.join(", "))
    };
    let (extensions_value, pmd) =
        match parse_permessage_deflate(extension_header.as_deref()) {
            Ok(v) => v,
            Err(msg) => {
                if !shared.shutdown.load(Ordering::Relaxed) {
                    shared.fail(id, format!("WebSocket handshake failed: {msg}"), true);
                }
                return;
            }
        };
    let selected_protocol = match header("sec-websocket-protocol") {
        Some(p) => {
            let p = p.trim().to_string();
            if !protocols.iter().any(|q| q == &p) {
                if !shared.shutdown.load(Ordering::Relaxed) {
                    shared.fail(id, "WebSocket server selected an unrequested protocol", true);
                }
                return;
            }
            p
        }
        None => String::new(),
    };
    if shared.shutdown.load(Ordering::Relaxed) {
        return;
    }
    if shared.close_requested.load(Ordering::Relaxed) {
        shared.fail(id, "WebSocket closed before it opened", true);
        return;
    }
    if let Ok(sock) = conn.tcp().try_clone() {
        *shared.socket.lock().unwrap() = Some(sock);
        if shared.shutdown.load(Ordering::Relaxed) {
            let _ = conn.tcp().shutdown(Shutdown::Both);
            return;
        }
    }

    shared.push(WsEvent::Open {
        id,
        protocol: selected_protocol,
        extensions: extensions_value,
    });

    let (transport, leftover) = conn.into_parts();
    run_loop(shared, id, transport, leftover, rx, pmd);
}

/// Negotiated `permessage-deflate` state for incoming and outgoing messages.
struct PerMessageDeflate {
    server_no_context_takeover: bool,
    client_no_context_takeover: bool,
    inflater: Decompress,
    compressor: DeflateEncoder<Vec<u8>>,
}

impl PerMessageDeflate {
    fn new(
        server_no_context_takeover: bool,
        client_no_context_takeover: bool,
        _client_window_bits: Option<u8>,
    ) -> PerMessageDeflate {
        PerMessageDeflate {
            server_no_context_takeover,
            client_no_context_takeover,
            inflater: Decompress::new(false),
            compressor: DeflateEncoder::new(Vec::new(), Compression::default()),
        }
    }

    /// Compresses one outgoing message with RFC 7692 raw deflate and removes
    /// the trailing `00 00 ff ff` sync marker (the receiver appends it back).
    fn encode(&mut self, data: &[u8]) -> Result<Vec<u8>, String> {
        if self.client_no_context_takeover {
            self.compressor = DeflateEncoder::new(Vec::new(), Compression::default());
        }
        self.compressor
            .write_all(data)
            .map_err(|e| format!("permessage-deflate deflate failed: {e}"))?;
        self.compressor
            .flush()
            .map_err(|e| format!("permessage-deflate deflate failed: {e}"))?;
        let mut out = std::mem::take(self.compressor.get_mut());
        if out.ends_with(&[0x00, 0x00, 0xff, 0xff]) {
            out.truncate(out.len() - 4);
        }
        Ok(out)
    }

    /// Inflates one RFC 7692 message payload. The sender removes the trailing
    /// `00 00 ff ff` sync marker, so the decoder appends it back before
    /// inflating with the shared (or reset) raw-deflate stream.
    fn decode(&mut self, payload: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
        if self.server_no_context_takeover {
            self.inflater.reset(false);
        }
        let mut input = Vec::with_capacity(payload.len() + 4);
        input.extend_from_slice(payload);
        input.extend_from_slice(&[0x00, 0x00, 0xff, 0xff]);
        let mut out = Vec::new();
        let mut pos = 0usize;
        loop {
            if out.len() > max_out {
                return Err("permessage-deflate message is too large".into());
            }
            if out.capacity() - out.len() < 4096 {
                out.reserve(32 * 1024);
            }
            let before_in = self.inflater.total_in();
            let before_out = self.inflater.total_out();
            if let Err(e) =
                self.inflater
                    .decompress_vec(&input[pos..], &mut out, FlushDecompress::Sync)
            {
                return Err(format!("permessage-deflate inflate failed: {e}"));
            }
            let consumed = (self.inflater.total_in() - before_in) as usize;
            let produced = (self.inflater.total_out() - before_out) as usize;
            pos += consumed;
            if out.len() > max_out {
                return Err("permessage-deflate message is too large".into());
            }
            if pos >= input.len() && produced == 0 {
                break;
            }
            if consumed == 0 && produced == 0 {
                break;
            }
        }
        Ok(out)
    }
}

/// Parses the server's `Sec-WebSocket-Extensions` response. The client only
/// offers `permessage-deflate`; anything else fails the handshake.
fn parse_permessage_deflate(
    response: Option<&str>,
) -> Result<(String, Option<PerMessageDeflate>), String> {
    let Some(raw) = response else {
        return Ok((String::new(), None));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok((String::new(), None));
    }
    if trimmed.contains(',') {
        return Err("server selected an unrequested or multiple extensions".into());
    }
    let mut parts = trimmed.split(';');
    let name = parts.next().unwrap_or("").trim();
    if !name.eq_ignore_ascii_case("permessage-deflate") {
        return Err(format!("server selected an unrequested extension {name:?}"));
    }
    let mut server_no_context_takeover = false;
    let mut client_no_context_takeover = false;
    let mut client_window_bits = None;
    let mut seen_server_nct = false;
    let mut seen_client_nct = false;
    let mut seen_server_bits = false;
    let mut seen_client_bits = false;
    for part in parts {
        let part = part.trim();
        if part.is_empty() {
            return Err("invalid permessage-deflate parameter".into());
        }
        let (raw_name, raw_value) = match part.split_once('=') {
            Some((k, v)) => (k.trim(), Some(v.trim())),
            None => (part, None),
        };
        let key = raw_name.to_ascii_lowercase();
        match key.as_str() {
            "server_no_context_takeover" => {
                if raw_value.is_some() || seen_server_nct {
                    return Err("invalid server_no_context_takeover parameter".into());
                }
                seen_server_nct = true;
                server_no_context_takeover = true;
            }
            "client_no_context_takeover" => {
                if raw_value.is_some() || seen_client_nct {
                    return Err("invalid client_no_context_takeover parameter".into());
                }
                seen_client_nct = true;
                client_no_context_takeover = true;
            }
            "server_max_window_bits" => {
                if seen_server_bits {
                    return Err("duplicate server_max_window_bits parameter".into());
                }
                let Some(v) = raw_value else {
                    return Err("server_max_window_bits needs a value".into());
                };
                let bits: u8 = v
                    .parse()
                    .map_err(|_| "invalid server_max_window_bits value".to_string())?;
                if !(8..=15).contains(&bits) {
                    return Err("server_max_window_bits is out of range".into());
                }
                seen_server_bits = true;
            }
            "client_max_window_bits" => {
                if seen_client_bits {
                    return Err("duplicate client_max_window_bits parameter".into());
                }
                let Some(v) = raw_value else {
                    return Err("client_max_window_bits needs a value in a response".into());
                };
                let bits: u8 = v
                    .parse()
                    .map_err(|_| "invalid client_max_window_bits value".to_string())?;
                if !(8..=15).contains(&bits) {
                    return Err("client_max_window_bits is out of range".into());
                }
                seen_client_bits = true;
                client_window_bits = Some(bits);
            }
            _ => {
                return Err(format!("unsupported permessage-deflate parameter {raw_name:?}"));
            }
        }
    }
    Ok((
        trimmed.to_string(),
        Some(PerMessageDeflate::new(
            server_no_context_takeover,
            client_no_context_takeover,
            client_window_bits,
        )),
    ))
}

struct WsIo {
    transport: Transport,
    buf: Vec<u8>,
}

impl WsIo {
    fn new(transport: Transport, leftover: Vec<u8>) -> WsIo {
        let _ = transport.tcp().set_read_timeout(Some(READ_POLL));
        let _ = transport.tcp().set_nodelay(true);
        WsIo {
            transport,
            buf: leftover,
        }
    }

    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.transport.write_all(data)?;
        self.transport.flush()
    }
}

fn run_loop(
    shared: Arc<Shared>,
    id: u64,
    transport: Transport,
    leftover: Vec<u8>,
    rx: Receiver<OutMsg>,
    mut pmd: Option<PerMessageDeflate>,
) {
    let mut io = WsIo::new(transport, leftover);
    let allow_rsv1 = pmd.is_some();
    let mut close_sent = false;
    let mut close_sent_at: Option<Instant> = None;
    let mut frag_opcode: u8 = 0;
    let mut frag_compressed = false;
    let mut frag: Vec<u8> = Vec::new();

    loop {
        if shared.shutdown.load(Ordering::Relaxed) {
            return;
        }
        // Drain the outbound queue between reads.
        loop {
            match rx.try_recv() {
                Ok(OutMsg::Send { binary, data }) => {
                    let opcode = if binary { 0x2 } else { 0x1 };
                    let wire_len = data.len();
                    let (payload, rsv1) = match pmd.as_mut() {
                        Some(p) => match p.encode(&data) {
                            Ok(compressed) => (compressed, true),
                            Err(e) => {
                                shared.sub_buffered(wire_len);
                                if !shared.shutdown.load(Ordering::Relaxed) {
                                    shared.fail(id, e, true);
                                }
                                return;
                            }
                        },
                        None => (data.clone(), false),
                    };
                    let frame = encode_client_frame(opcode, &payload, &random_bytes(4), rsv1);
                    if let Err(e) = io.write_all(&frame) {
                        shared.sub_buffered(wire_len);
                        if !shared.shutdown.load(Ordering::Relaxed) {
                            shared.fail(id, format!("WebSocket write failed: {e}"), true);
                        }
                        return;
                    }
                    shared.sub_buffered(wire_len);
                }
                Ok(OutMsg::Close { code, reason }) => {
                    if !close_sent {
                        let payload = close_payload(code, &reason);
                        let frame = encode_client_frame(0x8, &payload, &random_bytes(4), false);
                        if io.write_all(&frame).is_err() {
                            return;
                        }
                        close_sent = true;
                        close_sent_at = Some(Instant::now());
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => return,
            }
        }

        // Parse any complete frames already buffered.
        loop {
            match parse_server_frame(&mut io.buf, allow_rsv1) {
                FrameParse::Incomplete => break,
                FrameParse::Error(msg, code) => {
                    protocol_fail(&mut io, &shared, id, msg, code);
                    return;
                }
                FrameParse::Frame(frame) => {
                    if frame.fin && frame.opcode == 0x8 {
                        let payload = frame.payload.clone();
                        let (code, reason) = match parse_close(&payload) {
                            Ok(v) => v,
                            Err((msg, code)) => {
                                protocol_fail(&mut io, &shared, id, msg, code);
                                return;
                            }
                        };
                        if !close_sent {
                            let echo = encode_client_frame(0x8, &payload, &random_bytes(4), false);
                            let _ = io.write_all(&echo);
                        }
                        shared.push(WsEvent::Close {
                            id,
                            code,
                            reason,
                            was_clean: true,
                        });
                        return;
                    }
                    match handle_data_frame(
                        &frame,
                        &mut frag_opcode,
                        &mut frag_compressed,
                        &mut frag,
                        &mut io,
                        &shared,
                        id,
                        pmd.as_mut(),
                    ) {
                        FrameAction::Continue => {}
                        FrameAction::Deliver { opcode, payload } => {
                            if opcode == 0x1 {
                                match String::from_utf8(payload) {
                                    Ok(text) => shared.push(WsEvent::Text { id, text }),
                                    Err(_) => {
                                        protocol_fail(
                                            &mut io,
                                            &shared,
                                            id,
                                            "WebSocket text frame is not valid UTF-8",
                                            1007,
                                        );
                                        return;
                                    }
                                }
                            } else {
                                shared.push(WsEvent::Binary { id, data: payload });
                            }
                        }
                        FrameAction::ProtocolError(msg, code) => {
                            protocol_fail(&mut io, &shared, id, msg, code);
                            return;
                        }
                    }
                }
            }
        }

        if close_sent
            && close_sent_at
                .map(|t| t.elapsed() > CLOSE_TIMEOUT)
                .unwrap_or(false)
        {
            shared.fail(id, "WebSocket close handshake timed out", true);
            return;
        }

        let mut tmp = [0u8; 16 * 1024];
        match io.transport.read(&mut tmp) {
            Ok(0) => {
                if !shared.shutdown.load(Ordering::Relaxed) {
                    if close_sent {
                        shared.fail(id, "WebSocket closed before close handshake finished", false);
                    } else {
                        shared.fail(id, "WebSocket connection closed unexpectedly", true);
                    }
                }
                return;
            }
            Ok(n) => io.buf.extend_from_slice(&tmp[..n]),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {
                // No data this poll: let the loop service outbound frames.
            }
            Err(e) => {
                if !shared.shutdown.load(Ordering::Relaxed) {
                    shared.fail(id, format!("WebSocket read failed: {e}"), true);
                }
                return;
            }
        }
    }
}

enum FrameAction {
    Continue,
    Deliver { opcode: u8, payload: Vec<u8> },
    ProtocolError(&'static str, u16),
}

fn deliver_payload(
    opcode: u8,
    payload: Vec<u8>,
    compressed: bool,
    pmd: Option<&mut PerMessageDeflate>,
) -> FrameAction {
    let payload = if compressed {
        let Some(dec) = pmd else {
            return FrameAction::ProtocolError(
                "WebSocket compressed frame without a negotiated extension",
                1002,
            );
        };
        match dec.decode(&payload, MAX_MESSAGE) {
            Ok(v) => v,
            Err(_) => {
                return FrameAction::ProtocolError(
                    "WebSocket compressed message could not be decoded",
                    1007,
                );
            }
        }
    } else {
        payload
    };
    if payload.len() > MAX_MESSAGE {
        return FrameAction::ProtocolError("WebSocket message is too large", 1009);
    }
    FrameAction::Deliver { opcode, payload }
}

#[allow(clippy::too_many_arguments)]
fn handle_data_frame(
    frame: &Frame,
    frag_opcode: &mut u8,
    frag_compressed: &mut bool,
    frag: &mut Vec<u8>,
    io: &mut WsIo,
    shared: &Shared,
    id: u64,
    pmd: Option<&mut PerMessageDeflate>,
) -> FrameAction {
    match frame.opcode {
        0x9 => {
            // Ping: reply with the same payload.
            let pong = encode_client_frame(0xA, &frame.payload, &random_bytes(4), false);
            if io.write_all(&pong).is_err() {
                return FrameAction::ProtocolError("WebSocket pong write failed", 1002);
            }
            FrameAction::Continue
        }
        0xA => FrameAction::Continue,
        0x0 => {
            if *frag_opcode == 0 {
                return FrameAction::ProtocolError(
                    "WebSocket continuation without a started message",
                    1002,
                );
            }
            if frame.rsv1 {
                return FrameAction::ProtocolError(
                    "WebSocket continuation frame has RSV1 set",
                    1002,
                );
            }
            if frag.len() + frame.payload.len() > MAX_MESSAGE {
                return FrameAction::ProtocolError("WebSocket message is too large", 1009);
            }
            frag.extend_from_slice(&frame.payload);
            if frame.fin {
                let opcode = *frag_opcode;
                let payload = std::mem::take(frag);
                let compressed = *frag_compressed;
                *frag_opcode = 0;
                *frag_compressed = false;
                deliver_payload(opcode, payload, compressed, pmd)
            } else {
                FrameAction::Continue
            }
        }
        0x1 | 0x2 => {
            if *frag_opcode != 0 {
                return FrameAction::ProtocolError(
                    "WebSocket new data frame during a fragmented message",
                    1002,
                );
            }
            let compressed = frame.rsv1;
            if frame.fin {
                deliver_payload(frame.opcode, frame.payload.clone(), compressed, pmd)
            } else {
                if frame.payload.len() > MAX_MESSAGE {
                    return FrameAction::ProtocolError("WebSocket message is too large", 1009);
                }
                *frag_opcode = frame.opcode;
                *frag_compressed = compressed;
                *frag = frame.payload.clone();
                FrameAction::Continue
            }
        }
        other => {
            let _ = (shared, id);
            FrameAction::ProtocolError(
                if other == 0x8 {
                    "invalid close frame"
                } else {
                    "unknown WebSocket opcode"
                },
                1002,
            )
        }
    }
}

fn protocol_fail(io: &mut WsIo, shared: &Shared, id: u64, msg: &str, code: u16) {
    let payload = code.to_be_bytes();
    let frame = encode_client_frame(0x8, &payload, &random_bytes(4), false);
    let _ = io.write_all(&frame);
    shared.fail(id, msg, true);
}

fn parse_close(payload: &[u8]) -> Result<(u16, String), (&'static str, u16)> {
    if payload.is_empty() {
        return Ok((1005, String::new()));
    }
    if payload.len() == 1 {
        return Err(("WebSocket close frame has a one-byte payload", 1002));
    }
    let code = u16::from_be_bytes([payload[0], payload[1]]);
    if !valid_received_close_code(code) {
        return Err(("WebSocket close frame has an invalid status code", 1002));
    }
    match std::str::from_utf8(&payload[2..]) {
        Ok(reason) => Ok((code, reason.to_string())),
        Err(_) => Err(("WebSocket close reason is not valid UTF-8", 1007)),
    }
}

fn valid_received_close_code(code: u16) -> bool {
    matches!(code, 1000..=1003 | 1007..=1014 | 3000..=4999)
}

fn close_payload(code: Option<u16>, reason: &str) -> Vec<u8> {
    match code {
        Some(code) => {
            let mut out = Vec::with_capacity(2 + reason.len());
            out.extend_from_slice(&code.to_be_bytes());
            out.extend_from_slice(reason.as_bytes());
            out
        }
        None => Vec::new(),
    }
}

struct Frame {
    fin: bool,
    rsv1: bool,
    opcode: u8,
    payload: Vec<u8>,
}

enum FrameParse {
    Incomplete,
    Frame(Frame),
    Error(&'static str, u16),
}

fn parse_server_frame(buf: &mut Vec<u8>, allow_rsv1: bool) -> FrameParse {
    if buf.len() < 2 {
        return FrameParse::Incomplete;
    }
    let b0 = buf[0];
    let b1 = buf[1];
    let fin = b0 & 0x80 != 0;
    let rsv1 = b0 & 0x40 != 0;
    if b0 & 0x30 != 0 || (rsv1 && !allow_rsv1) {
        return FrameParse::Error("WebSocket reserved bits are set", 1002);
    }
    let opcode = b0 & 0x0f;
    if opcode >= 0x8 && rsv1 {
        return FrameParse::Error("WebSocket control frame must not be compressed", 1002);
    }
    if b1 & 0x80 != 0 {
        return FrameParse::Error("WebSocket server frame is masked", 1002);
    }
    let len7 = (b1 & 0x7f) as usize;
    let (header, len) = if len7 <= 125 {
        (2usize, len7)
    } else if len7 == 126 {
        if buf.len() < 4 {
            return FrameParse::Incomplete;
        }
        (4usize, u16::from_be_bytes([buf[2], buf[3]]) as usize)
    } else {
        if buf.len() < 10 {
            return FrameParse::Incomplete;
        }
        let n = u64::from_be_bytes([
            buf[2], buf[3], buf[4], buf[5], buf[6], buf[7], buf[8], buf[9],
        ]);
        if n > MAX_MESSAGE as u64 {
            return FrameParse::Error("WebSocket frame is too large", 1009);
        }
        (10usize, n as usize)
    };
    if opcode >= 0x8 && (!fin || len > 125) {
        return FrameParse::Error("WebSocket control frame is invalid", 1002);
    }
    if opcode < 0x8 && len > MAX_MESSAGE {
        return FrameParse::Error("WebSocket frame is too large", 1009);
    }
    if buf.len() < header + len {
        return FrameParse::Incomplete;
    }
    let payload = buf[header..header + len].to_vec();
    buf.drain(..header + len);
    FrameParse::Frame(Frame {
        fin,
        rsv1,
        opcode,
        payload,
    })
}

fn encode_client_frame(opcode: u8, payload: &[u8], mask: &[u8], rsv1: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(14 + payload.len());
    out.push(0x80 | if rsv1 { 0x40 } else { 0 } | (opcode & 0x0f));
    let len = payload.len();
    if len <= 125 {
        out.push(0x80 | len as u8);
    } else if len <= 0xffff {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    let m = [mask[0], mask[1], mask[2], mask[3]];
    out.extend_from_slice(&m);
    for (i, b) in payload.iter().enumerate() {
        out.push(b ^ m[i % 4]);
    }
    out
}

/// SHA-1, used only for the WebSocket handshake accept value.
fn sha1(input: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x67452301;
    let mut h1: u32 = 0xEFCDAB89;
    let mut h2: u32 = 0x98BADCFE;
    let mut h3: u32 = 0x10325476;
    let mut h4: u32 = 0xC3D2E1F0;

    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut msg = input.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = if i < 20 {
                ((b & c) | ((!b) & d), 0x5A827999u32)
            } else if i < 40 {
                (b ^ c ^ d, 0x6ED9EBA1u32)
            } else if i < 60 {
                ((b & c) | (b & d) | (c & d), 0x8F1BBCDCu32)
            } else {
                (b ^ c ^ d, 0xCA62C1D6u32)
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, v) in [h0, h1, h2, h3, h4].iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

/// `Sec-WebSocket-Accept` for a client key.
pub fn accept_key(key: &str) -> String {
    let mut input = key.as_bytes().to_vec();
    input.extend_from_slice(WS_GUID.as_bytes());
    base64_encode(&sha1(&input))
}

fn random_bytes(n: usize) -> Vec<u8> {
    static SEQ: AtomicU64 = AtomicU64::new(0x9E37_79B9_7F4A_7C15);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut state = nanos ^ SEQ.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
    if state == 0 {
        state = 0x1234_5678_9ABC_DEF0;
    }
    let mut out = Vec::with_capacity(n);
    while out.len() < n {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        for b in state.to_le_bytes() {
            if out.len() < n {
                out.push(b);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handshake_accept_matches_rfc_example() {
        assert_eq!(
            accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn client_frames_are_masked_and_decoded_by_parse() {
        let frame = encode_client_frame(0x1, b"hello", b"\x01\x02\x03\x04", false);
        assert_eq!(frame[0], 0x81);
        assert_eq!(frame[1], 0x85);
        assert_eq!(&frame[2..6], b"\x01\x02\x03\x04");
        assert_eq!(&frame[6..], b"hello".iter().enumerate().map(|(i, b)| b ^ [1u8, 2, 3, 4][i % 4]).collect::<Vec<_>>().as_slice());
    }

    #[test]
    fn rejects_invalid_urls_and_protocol_tokens() {
        let mgr = WebSocketManager::new(Arc::new(
            ClientConfig::builder()
                .with_root_certificates(rustls::RootCertStore::empty())
                .with_no_client_auth(),
        ));
        assert!(mgr.open("http://127.0.0.1:1/", &[], "null").is_err());
        assert!(mgr.open("ws://127.0.0.1:1/", &["bad protocol".into()], "null").is_err());
        assert!(mgr
            .open("ws://127.0.0.1:1/", &["a".into(), "a".into()], "null")
            .is_err());
    }

    #[test]
    fn permessage_deflate_negotiation() {
        assert_eq!(parse_permessage_deflate(None).unwrap().0, "");
        let (ext, pmd) = parse_permessage_deflate(Some("permessage-deflate")).unwrap();
        assert_eq!(ext, "permessage-deflate");
        assert!(pmd.is_some());
        let (_, pmd) = parse_permessage_deflate(Some(
            "permessage-deflate; server_no_context_takeover; client_no_context_takeover; server_max_window_bits=12; client_max_window_bits=14",
        ))
        .unwrap();
        assert!(pmd.unwrap().server_no_context_takeover);
        assert!(parse_permessage_deflate(Some("x-custom")).is_err());
        assert!(parse_permessage_deflate(Some("permessage-deflate, x-custom")).is_err());
        assert!(parse_permessage_deflate(Some("permessage-deflate; unknown=1")).is_err());
        assert!(
            parse_permessage_deflate(Some("permessage-deflate; server_max_window_bits=7")).is_err()
        );
    }

    #[test]
    fn permessage_deflate_encodes_roundtrip_with_and_without_context_takeover() {
        for (client_nct, server_nct) in [(false, false), (true, true)] {
            let mut enc = PerMessageDeflate::new(server_nct, client_nct, None);
            let mut dec = PerMessageDeflate::new(server_nct, client_nct, None);
            for msg in [&b"hello compressed"[..], &b"takeover message repeated repeated"[..]] {
                let wire = enc.encode(msg).unwrap();
                assert!(!wire.ends_with(&[0x00, 0x00, 0xff, 0xff]));
                assert_eq!(dec.decode(&wire, MAX_MESSAGE).unwrap(), msg);
            }
        }
        let mut enc = PerMessageDeflate::new(false, true, None);
        let wire = enc.encode(b"hello compressed").unwrap();
        assert_eq!(
            wire,
            vec![
                0xca, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0x48, 0xce, 0xcf, 0x2d, 0x28, 0x4a, 0x2d, 0x2e,
                0x4e, 0x4d, 0x01, 0x00,
            ]
        );
    }

    #[test]
    fn permessage_deflate_decodes_with_and_without_context_takeover() {
        // Raw DEFLATE payloads generated by zlib with Z_SYNC_FLUSH and the
        // 00 00 ff ff tail stripped: "hello compressed" then "takeover message"
        // using one compressor with context takeover.
        let wire_first = [
            0xca, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0x48, 0xce, 0xcf, 0x2d, 0x28, 0x4a, 0x2d, 0x2e,
            0x4e, 0x4d, 0x01, 0x00,
        ];
        let wire_second = [
            0x2a, 0x49, 0xcc, 0x4e, 0xcd, 0x2f, 0x4b, 0x2d, 0x52, 0xc8, 0x05, 0x72, 0x13, 0xd3,
            0x53, 0x01, 0x00,
        ];
        let mut dec = PerMessageDeflate::new(false, false, None);
        assert_eq!(
            dec.decode(&wire_first, MAX_MESSAGE).unwrap(),
            b"hello compressed"
        );
        assert_eq!(
            dec.decode(&wire_second, MAX_MESSAGE).unwrap(),
            b"takeover message"
        );
        let mut reset_dec = PerMessageDeflate::new(true, false, None);
        assert_eq!(
            reset_dec.decode(&wire_first, MAX_MESSAGE).unwrap(),
            b"hello compressed"
        );
        assert_eq!(
            reset_dec.decode(&wire_first, MAX_MESSAGE).unwrap(),
            b"hello compressed"
        );
        // Corrupt payloads fail instead of producing data.
        assert!(dec.decode(&[0xff, 0xff, 0xff], MAX_MESSAGE).is_err());
        // Oversized output is rejected.
        assert!(reset_dec
            .decode(&wire_first, 3)
            .is_err());
        // 70 KB of 'A' compressed to 86 bytes exercises multi-buffer output.
        let big: Vec<u8> = vec![
            0xec, 0xc1, 0x31, 0x01, 0x00, 0x00, 0x00, 0xc2, 0xa0, 0x6c, 0xeb, 0x5f, 0xca, 0x12,
            0x9e, 0x40, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x6f, 0x03,
        ];
        let mut big_dec = PerMessageDeflate::new(true, false, None);
        let decoded = big_dec.decode(&big, MAX_MESSAGE).unwrap();
        assert_eq!(decoded.len(), 70000);
        assert!(decoded.iter().all(|b| *b == b'A'));
    }

    #[test]
    fn rsv1_frames_need_negotiated_extension() {
        let frame = [0xc1u8, 0x02, 0x61, 0x62];
        let mut buf = frame.to_vec();
        assert!(matches!(
            parse_server_frame(&mut buf, false),
            FrameParse::Error(_, 1002)
        ));
        let mut buf = frame.to_vec();
        match parse_server_frame(&mut buf, true) {
            FrameParse::Frame(f) => assert!(f.rsv1 && f.opcode == 1),
            _ => panic!("expected frame"),
        }
        let mut control = vec![0xc9u8, 0x00];
        assert!(matches!(
            parse_server_frame(&mut control, true),
            FrameParse::Error(_, 1002)
        ));
    }
}
