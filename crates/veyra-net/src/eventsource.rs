//! Server-Sent Events (`EventSource`) over the existing HTTP/TLS/proxy stack.
//!
//! Each open EventSource runs on a background thread that owns the socket,
//! parses the event stream incrementally (including chunked bodies), and
//! reconnects after a dropped stream with `Last-Event-ID` and the last
//! server-provided `retry:` delay. The page event loop polls parsed events.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flate2::{Decompress, FlushDecompress, Status};
use rustls::ClientConfig;
use veyra_common::{Url, USER_AGENT};

use crate::client::Client;
use crate::conn::{Conn, Transport};
use crate::dns::DnsCache;

const READ_POLL: Duration = Duration::from_millis(50);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(12);
const DEFAULT_RETRY_MS: u64 = 3000;
const MAX_REDIRECTS: usize = 20;

/// Events published by an EventSource connection worker.
#[derive(Debug, Clone)]
pub enum EventSourceEvent {
    Open {
        id: u64,
    },
    Message {
        id: u64,
        event: String,
        data: String,
        last_event_id: String,
        origin: String,
    },
    Error {
        id: u64,
        message: String,
        fatal: bool,
    },
}

struct Shared {
    events: Mutex<VecDeque<EventSourceEvent>>,
    closed: AtomicBool,
    socket: Mutex<Option<TcpStream>>,
}

impl Shared {
    fn push(&self, event: EventSourceEvent) {
        self.events.lock().unwrap().push_back(event);
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn stop(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Some(sock) = self.socket.lock().unwrap().take() {
            let _ = sock.shutdown(Shutdown::Both);
        }
    }
}

/// Owns every EventSource opened by one page.
pub struct EventSourceManager {
    client: Arc<Client>,
    tls: Arc<ClientConfig>,
    next_id: AtomicU64,
    conns: Mutex<HashMap<u64, Arc<Shared>>>,
}

impl EventSourceManager {
    pub fn new(client: Arc<Client>) -> EventSourceManager {
        let tls = client.tls_config();
        EventSourceManager {
            client,
            tls,
            next_id: AtomicU64::new(1),
            conns: Mutex::new(HashMap::new()),
        }
    }

    /// Validates the URL and starts a background streaming connection.
    /// `origin` is the embedding page's origin (used for same-origin cookies
    /// and the `Origin` request header).
    pub fn open(
        &self,
        url: &str,
        origin: &str,
        with_credentials: bool,
    ) -> Result<u64, String> {
        let target = Url::parse(url).ok_or_else(|| format!("invalid EventSource URL: {url}"))?;
        if !matches!(target.scheme.as_str(), "http" | "https") {
            return Err(format!(
                "EventSource URL scheme must be http or https, got {:?}",
                target.scheme
            ));
        }
        if target.host.is_empty() {
            return Err("invalid EventSource URL: missing host".into());
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let shared = Arc::new(Shared {
            events: Mutex::new(VecDeque::new()),
            closed: AtomicBool::new(false),
            socket: Mutex::new(None),
        });
        self.conns.lock().unwrap().insert(id, shared.clone());
        let tls = self.tls.clone();
        let client = self.client.clone();
        let url = target.to_string();
        let origin = origin.to_string();
        let shared_thread = shared.clone();
        let _ = std::thread::Builder::new()
            .name(format!("veyra-es-{id}"))
            .spawn(move || {
                run_worker(shared_thread, id, &url, &origin, with_credentials, tls, client);
            });
        Ok(id)
    }

    /// Stops an EventSource and closes its socket. Events already in the queue
    /// for this id are dropped with the registry entry.
    pub fn close(&self, id: u64) {
        if let Some(shared) = self.conns.lock().unwrap().remove(&id) {
            shared.stop();
        }
    }

    pub fn has_pending(&self) -> bool {
        self.conns
            .lock()
            .unwrap()
            .values()
            .any(|s| !s.events.lock().unwrap().is_empty())
    }

    /// Drains queued events in id order. Fatal errors are terminal and remove
    /// the connection from the registry after their event is returned.
    pub fn poll(&self) -> Vec<EventSourceEvent> {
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
            let mut terminal = false;
            while let Some(ev) = queue.pop_front() {
                if matches!(
                    ev,
                    EventSourceEvent::Error {
                        fatal: true,
                        ..
                    }
                ) {
                    terminal = true;
                }
                out.push(ev);
            }
            if terminal || shared.is_closed() {
                remove.push(id);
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
        let entries: Vec<Arc<Shared>> = self
            .conns
            .lock()
            .unwrap()
            .drain()
            .map(|(_, s)| s)
            .collect();
        for shared in entries {
            shared.stop();
        }
    }
}

impl Drop for EventSourceManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ---------------------------------------------------------------------------
// Worker thread
// ---------------------------------------------------------------------------

fn run_worker(
    shared: Arc<Shared>,
    id: u64,
    url: &str,
    page_origin: &str,
    with_credentials: bool,
    tls: Arc<ClientConfig>,
    client: Arc<Client>,
) {
    let Some(original) = Url::parse(url) else {
        shared.push(EventSourceEvent::Error {
            id,
            message: format!("invalid EventSource URL: {url}"),
            fatal: true,
        });
        return;
    };
    let mut dns = DnsCache::new();
    dns.load_hosts_file("/etc/hosts");
    let mut last_event_id = String::new();
    let mut retry_ms = DEFAULT_RETRY_MS;

    loop {
        if shared.is_closed() {
            return;
        }
        let mut parser = SseParser::new(last_event_id.clone(), retry_ms);
        let outcome = stream_once(
            &shared,
            id,
            &original,
            page_origin,
            with_credentials,
            &mut parser,
            &tls,
            &client,
            &dns,
        );
        last_event_id = parser.last_event_id.clone();
        retry_ms = parser.retry_ms;
        clear_socket(&shared);
        match outcome {
            AttemptOutcome::Closed => return,
            AttemptOutcome::Fatal(message) => {
                if !shared.is_closed() {
                    shared.push(EventSourceEvent::Error {
                        id,
                        message,
                        fatal: true,
                    });
                }
                return;
            }
            AttemptOutcome::Eof => {
                if shared.is_closed() {
                    return;
                }
                shared.push(EventSourceEvent::Error {
                    id,
                    message: "EventSource connection closed".into(),
                    fatal: false,
                });
                if !sleep_interruptible(&shared, retry_ms) {
                    return;
                }
            }
        }
    }
}

enum AttemptOutcome {
    Closed,
    Eof,
    Fatal(String),
}

fn clear_socket(shared: &Shared) {
    if let Some(sock) = shared.socket.lock().unwrap().take() {
        let _ = sock.shutdown(Shutdown::Both);
    }
}

fn sleep_interruptible(shared: &Shared, ms: u64) -> bool {
    let mut left = ms;
    while left > 0 {
        if shared.is_closed() {
            return false;
        }
        let step = left.min(10);
        std::thread::sleep(Duration::from_millis(step));
        left -= step;
    }
    !shared.is_closed()
}

fn origin_of_url(url: &Url) -> String {
    let default = match url.scheme.as_str() {
        "https" | "wss" => 443,
        _ => 80,
    };
    if url.port.unwrap_or(default) == default {
        format!("{}://{}", url.scheme, url.host)
    } else {
        format!("{}://{}:{}", url.scheme, url.host, url.port.unwrap_or(default))
    }
}

fn host_header(url: &Url) -> String {
    let default = match url.scheme.as_str() {
        "https" => 443,
        _ => 80,
    };
    if url.host_port() == default {
        url.host.clone()
    } else {
        format!("{}:{}", url.host, url.host_port())
    }
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

#[allow(clippy::too_many_arguments)]
fn stream_once(
    shared: &Shared,
    id: u64,
    original: &Url,
    page_origin: &str,
    with_credentials: bool,
    parser: &mut SseParser,
    tls: &Arc<ClientConfig>,
    client: &Client,
    dns: &DnsCache,
) -> AttemptOutcome {
    let mut current = original.clone();
    let mut visited: Vec<String> = Vec::new();
    for _hop in 0..=MAX_REDIRECTS {
        if shared.is_closed() {
            return AttemptOutcome::Closed;
        }
        if visited.contains(&current.to_string()) {
            return AttemptOutcome::Fatal("EventSource redirect loop detected".into());
        }
        visited.push(current.to_string());
        if current.scheme != "http" && current.scheme != "https" {
            return AttemptOutcome::Fatal(format!(
                "EventSource unsupported URL scheme {:?}",
                current.scheme
            ));
        }
        let same_origin = Url::parse(page_origin)
            .map(|p| p.same_origin(&current))
            .unwrap_or(false);
        let include_credentials = with_credentials || same_origin;

        let mut conn = match Conn::connect(
            &current.scheme,
            &current.host,
            current.host_port(),
            tls,
            dns,
            CONNECT_TIMEOUT,
        ) {
            Ok(c) => c,
            Err(e) => {
                if shared.is_closed() {
                    return AttemptOutcome::Closed;
                }
                return AttemptOutcome::Fatal(format!("EventSource connection failed: {e}"));
            }
        };
        if shared.is_closed() {
            return AttemptOutcome::Closed;
        }
        if let Ok(sock) = conn.tcp().try_clone() {
            *shared.socket.lock().unwrap() = Some(sock);
        }
        if let Err(e) = conn.handshake() {
            clear_socket(shared);
            if shared.is_closed() {
                return AttemptOutcome::Closed;
            }
            return AttemptOutcome::Fatal(format!("EventSource TLS handshake failed: {e}"));
        }
        if shared.is_closed() {
            clear_socket(shared);
            return AttemptOutcome::Closed;
        }

        let mut req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: {}\r\nAccept: text/event-stream\r\nCache-Control: no-cache\r\nAccept-Encoding: gzip, deflate\r\nConnection: close\r\n",
            current.request_target(),
            host_header(&current),
            USER_AGENT
        );
        if !page_origin.is_empty() {
            req.push_str(&format!("Origin: {page_origin}\r\n"));
        }
        if !parser.last_event_id.is_empty() {
            req.push_str(&format!("Last-Event-ID: {}\r\n", parser.last_event_id));
        }
        if include_credentials {
            let initiator_host = Url::parse(page_origin)
                .map(|u| u.host)
                .unwrap_or_default();
            let cookie = client
                .cookies
                .lock()
                .unwrap()
                .header_for(&current, true, Some(&initiator_host));
            if let Some(c) = cookie {
                req.push_str(&format!("Cookie: {c}\r\n"));
            }
        }
        req.push_str("\r\n");
        if let Err(e) = conn.write_all(req.as_bytes()) {
            clear_socket(shared);
            if shared.is_closed() {
                return AttemptOutcome::Closed;
            }
            return AttemptOutcome::Fatal(format!("EventSource request failed: {e}"));
        }

        let status_line = match conn.read_line(16 * 1024) {
            Ok(s) => s,
            Err(e) => {
                clear_socket(shared);
                if shared.is_closed() {
                    return AttemptOutcome::Closed;
                }
                return AttemptOutcome::Fatal(format!("EventSource response failed: {e}"));
            }
        };
        let mut parts = status_line.splitn(3, ' ');
        let version = parts.next().unwrap_or("");
        let code = parts.next().and_then(|s| s.parse::<u16>().ok());
        let status = match (version, code) {
            (v, Some(c)) if v.starts_with("HTTP/") => c,
            _ => {
                clear_socket(shared);
                return AttemptOutcome::Fatal(format!(
                    "EventSource malformed HTTP status line: {status_line:?}"
                ));
            }
        };
        let mut headers: Vec<(String, String)> = Vec::new();
        let mut header_bytes = 0usize;
        loop {
            let line = match conn.read_line(16 * 1024) {
                Ok(l) => l,
                Err(e) => {
                    clear_socket(shared);
                    if shared.is_closed() {
                        return AttemptOutcome::Closed;
                    }
                    return AttemptOutcome::Fatal(format!("EventSource response failed: {e}"));
                }
            };
            if line.is_empty() {
                break;
            }
            header_bytes += line.len();
            if header_bytes > 256 * 1024 {
                clear_socket(shared);
                return AttemptOutcome::Fatal("EventSource response headers too large".into());
            }
            if let Some((k, v)) = line.split_once(':') {
                headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
            }
        }

        if !same_origin {
            if let Err(e) = cors_allows(&headers, page_origin, with_credentials) {
                clear_socket(shared);
                return AttemptOutcome::Fatal(e);
            }
        }

        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if let Some(loc) = header(&headers, "location") {
                let next = current.resolve(loc);
                clear_socket(shared);
                if next.scheme != "http" && next.scheme != "https" {
                    return AttemptOutcome::Fatal(format!(
                        "EventSource redirect to unsupported scheme {:?}",
                        next.scheme
                    ));
                }
                current = next;
                continue;
            }
            clear_socket(shared);
            return AttemptOutcome::Fatal(format!(
                "EventSource redirect response had no Location (HTTP {status})"
            ));
        }
        if status != 200 {
            clear_socket(shared);
            return AttemptOutcome::Fatal(format!(
                "EventSource request failed with HTTP status {status}"
            ));
        }
        let content_type = header(&headers, "content-type").unwrap_or("");
        let media_type = content_type.split(';').next().unwrap_or("").trim();
        if !media_type.eq_ignore_ascii_case("text/event-stream") {
            clear_socket(shared);
            return AttemptOutcome::Fatal(format!(
                "EventSource response has invalid Content-Type {content_type:?}; expected text/event-stream"
            ));
        }

        if include_credentials {
            let cookies: Vec<String> = headers
                .iter()
                .filter(|(k, _)| k == "set-cookie")
                .map(|(_, v)| v.clone())
                .collect();
            if !cookies.is_empty() {
                let mut jar = client.cookies.lock().unwrap();
                for sc in cookies {
                    jar.set_cookie_header(&current, &sc, true);
                }
            }
        }

        let chunked = header(&headers, "transfer-encoding")
            .map(|v| v.to_ascii_lowercase().contains("chunked"))
            .unwrap_or(false);
        let content_length = if chunked {
            None
        } else {
            header(&headers, "content-length").and_then(|v| v.parse::<usize>().ok())
        };
        let encoding = match header(&headers, "content-encoding") {
            Some(v) => match BodyEncoding::parse(v) {
                Ok(e) => e,
                Err(e) => {
                    clear_socket(shared);
                    return AttemptOutcome::Fatal(e);
                }
            },
            None => BodyEncoding::Identity,
        };

        let _ = conn.tcp().set_read_timeout(Some(READ_POLL));
        let (transport, leftover) = conn.into_parts();
        parser.start_stream();
        let origin = origin_of_url(&current);
        shared.push(EventSourceEvent::Open { id });
        let outcome = read_stream(
            shared,
            id,
            transport,
            leftover,
            chunked,
            content_length,
            encoding,
            parser,
            &origin,
        );
        clear_socket(shared);
        return outcome;
    }
    clear_socket(shared);
    AttemptOutcome::Fatal("EventSource exceeded the redirect limit".into())
}

#[allow(clippy::too_many_arguments)]
fn read_stream(
    shared: &Shared,
    id: u64,
    mut transport: Transport,
    leftover: Vec<u8>,
    chunked: bool,
    content_length: Option<usize>,
    encoding: BodyEncoding,
    parser: &mut SseParser,
    origin: &str,
) -> AttemptOutcome {
    let mut chunk_dec = ChunkDecoder::new();
    let mut body_dec = SseBodyDecoder::new(encoding);
    let mut remaining = content_length;
    let push_events = |parser: &mut SseParser, bytes: &[u8]| -> Result<(), String> {
        let mut parsed = Vec::new();
        parser.feed(bytes, &mut parsed);
        for ev in parsed {
            shared.push(EventSourceEvent::Message {
                id,
                event: ev.event,
                data: ev.data,
                last_event_id: ev.last_event_id,
                origin: origin.to_string(),
            });
        }
        Ok(())
    };
    let mut process = |bytes: &[u8], parser: &mut SseParser| -> Result<bool, String> {
        if bytes.is_empty() {
            return Ok(false);
        }
        let mut encoded = Vec::new();
        let wire = if chunked {
            chunk_dec.feed(bytes, &mut encoded)?;
            &encoded[..]
        } else if let Some(rem) = remaining.as_mut() {
            let take = (*rem).min(bytes.len());
            *rem -= take;
            &bytes[..take]
        } else {
            bytes
        };
        if !wire.is_empty() {
            let decoded = body_dec.feed(wire)?;
            if !decoded.is_empty() {
                push_events(parser, &decoded)?;
            }
        }
        Ok(if chunked {
            chunk_dec.is_done()
        } else {
            remaining.map(|r| r == 0).unwrap_or(false)
        })
    };

    if !leftover.is_empty() {
        match process(&leftover, parser) {
            Ok(true) => return AttemptOutcome::Eof,
            Ok(false) => {}
            Err(e) => return AttemptOutcome::Fatal(e),
        }
    }
    let mut tmp = [0u8; 16 * 1024];
    loop {
        if shared.is_closed() {
            return AttemptOutcome::Closed;
        }
        match transport.read(&mut tmp) {
            Ok(0) => {
                if shared.is_closed() {
                    return AttemptOutcome::Closed;
                }
                return AttemptOutcome::Eof;
            }
            Ok(n) => match process(&tmp[..n], parser) {
                Ok(true) => return AttemptOutcome::Eof,
                Ok(false) => {}
                Err(e) => return AttemptOutcome::Fatal(e),
            },
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(e) => {
                if shared.is_closed() {
                    return AttemptOutcome::Closed;
                }
                return AttemptOutcome::Fatal(format!("EventSource read failed: {e}"));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Incremental chunked transfer decoder
// ---------------------------------------------------------------------------

enum ChunkState {
    Size,
    Data(usize),
    DataCrlf,
    Trailers,
    Done,
}

struct ChunkDecoder {
    buf: Vec<u8>,
    state: ChunkState,
}

impl ChunkDecoder {
    fn new() -> ChunkDecoder {
        ChunkDecoder {
            buf: Vec::new(),
            state: ChunkState::Size,
        }
    }

    fn is_done(&self) -> bool {
        matches!(self.state, ChunkState::Done)
    }

    fn feed(&mut self, bytes: &[u8], out: &mut Vec<u8>) -> Result<(), String> {
        self.buf.extend_from_slice(bytes);
        loop {
            match self.state {
                ChunkState::Size => {
                    let Some(pos) = self.buf.windows(2).position(|w| w == b"\r\n") else {
                        break;
                    };
                    let line = String::from_utf8_lossy(&self.buf[..pos]).to_string();
                    self.buf.drain(..pos + 2);
                    let hex = line.split(';').next().unwrap_or("").trim();
                    let size = usize::from_str_radix(hex, 16)
                        .map_err(|_| format!("EventSource chunked body has bad chunk size {hex:?}"))?;
                    self.state = if size == 0 {
                        ChunkState::Trailers
                    } else {
                        ChunkState::Data(size)
                    };
                }
                ChunkState::Data(rem) => {
                    if rem == 0 {
                        self.state = ChunkState::DataCrlf;
                        continue;
                    }
                    if self.buf.is_empty() {
                        break;
                    }
                    let take = rem.min(self.buf.len());
                    out.extend_from_slice(&self.buf[..take]);
                    self.buf.drain(..take);
                    self.state = if take == rem {
                        ChunkState::DataCrlf
                    } else {
                        ChunkState::Data(rem - take)
                    };
                }
                ChunkState::DataCrlf => {
                    if self.buf.len() < 2 {
                        break;
                    }
                    if &self.buf[..2] != b"\r\n" {
                        return Err("EventSource chunked body has a bad chunk terminator".into());
                    }
                    self.buf.drain(..2);
                    self.state = ChunkState::Size;
                }
                ChunkState::Trailers => {
                    let Some(pos) = self.buf.windows(2).position(|w| w == b"\r\n") else {
                        break;
                    };
                    self.buf.drain(..pos + 2);
                    if pos == 0 {
                        self.state = ChunkState::Done;
                    }
                }
                ChunkState::Done => {
                    self.buf.clear();
                    break;
                }
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// CORS and compressed response bodies
// ---------------------------------------------------------------------------

fn normalize_origin(value: &str) -> String {
    value.trim().trim_end_matches('/').to_ascii_lowercase()
}

fn cors_allows(
    headers: &[(String, String)],
    page_origin: &str,
    with_credentials: bool,
) -> Result<(), String> {
    let acao = header(headers, "access-control-allow-origin")
        .ok_or_else(|| "EventSource request failed: CORS header Access-Control-Allow-Origin is missing".to_string())?;
    let expected = normalize_origin(page_origin);
    let got = normalize_origin(acao);
    let wildcard = got == "*";
    let matches = wildcard || got == expected;
    if !matches {
        return Err(format!(
            "EventSource request failed: CORS header Access-Control-Allow-Origin {acao:?} does not match origin {page_origin:?}"
        ));
    }
    if with_credentials {
        if wildcard {
            return Err("EventSource request failed: CORS wildcard is not allowed with credentials".into());
        }
        let acac = header(headers, "access-control-allow-credentials")
            .map(|v| v.trim().eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        if !acac {
            return Err("EventSource request failed: CORS header Access-Control-Allow-Credentials must be true with credentials".into());
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BodyEncoding {
    Identity,
    Gzip,
    Deflate,
}

impl BodyEncoding {
    fn parse(value: &str) -> Result<BodyEncoding, String> {
        let mut enc = BodyEncoding::Identity;
        for part in value.split(',') {
            let token = part.trim().to_ascii_lowercase();
            if token.is_empty() || token == "identity" {
                continue;
            }
            let next = match token.as_str() {
                "gzip" | "x-gzip" => BodyEncoding::Gzip,
                "deflate" => BodyEncoding::Deflate,
                other => {
                    return Err(format!("EventSource unsupported Content-Encoding {other:?}"));
                }
            };
            if enc != BodyEncoding::Identity && enc != next {
                return Err("EventSource stacked Content-Encoding values are not supported".into());
            }
            enc = next;
        }
        Ok(enc)
    }
}

struct SseBodyDecoder {
    encoding: BodyEncoding,
    pending: Vec<u8>,
    inflater: Option<Decompress>,
    started: bool,
    done: bool,
}

impl SseBodyDecoder {
    fn new(encoding: BodyEncoding) -> SseBodyDecoder {
        SseBodyDecoder {
            encoding,
            pending: Vec::new(),
            inflater: None,
            started: encoding == BodyEncoding::Identity,
            done: false,
        }
    }

    fn feed(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        if self.encoding == BodyEncoding::Identity {
            return Ok(bytes.to_vec());
        }
        if self.done {
            return Ok(Vec::new());
        }
        if !self.started {
            self.pending.extend_from_slice(bytes);
            match self.encoding {
                BodyEncoding::Gzip => match parse_gzip_header(&self.pending)? {
                    None => return Ok(Vec::new()),
                    Some(header_len) => {
                        let initial = self.pending[header_len..].to_vec();
                        self.pending.clear();
                        self.inflater = Some(Decompress::new(false));
                        self.started = true;
                        return self.inflate(&initial);
                    }
                },
                BodyEncoding::Deflate => {
                    if self.pending.len() < 2 {
                        return Ok(Vec::new());
                    }
                    let zlib = is_zlib_header(&self.pending[0..2]);
                    let initial = std::mem::take(&mut self.pending);
                    self.inflater = Some(Decompress::new(zlib));
                    self.started = true;
                    return self.inflate(&initial);
                }
                BodyEncoding::Identity => unreachable!(),
            }
        }
        self.inflate(bytes)
    }

    fn inflate(&mut self, input: &[u8]) -> Result<Vec<u8>, String> {
        if self.done || input.is_empty() {
            return Ok(Vec::new());
        }
        let Some(inflater) = self.inflater.as_mut() else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        let mut pos = 0usize;
        loop {
            if out.capacity() - out.len() < 4096 {
                out.reserve(32 * 1024);
            }
            let before_in = inflater.total_in();
            let before_out = inflater.total_out();
            let status = inflater
                .decompress_vec(&input[pos..], &mut out, FlushDecompress::Sync)
                .map_err(|e| format!("EventSource compressed body could not be decoded: {e}"))?;
            let consumed = (inflater.total_in() - before_in) as usize;
            let produced = (inflater.total_out() - before_out) as usize;
            pos += consumed;
            if status == Status::StreamEnd {
                self.done = true;
                break;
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

fn is_zlib_header(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && (bytes[0] & 0x0f) == 8 && (((bytes[0] as u16) << 8) | bytes[1] as u16) % 31 == 0
}

fn parse_gzip_header(buf: &[u8]) -> Result<Option<usize>, String> {
    if buf.len() < 10 {
        return Ok(None);
    }
    if buf[0] != 0x1f || buf[1] != 0x8b {
        return Err("EventSource gzip body has an invalid header".into());
    }
    if buf[2] != 8 {
        return Err("EventSource gzip body uses an unsupported compression method".into());
    }
    let flags = buf[3];
    let mut pos = 10usize;
    if flags & 0x04 != 0 {
        if buf.len() < pos + 2 {
            return Ok(None);
        }
        let xlen = u16::from_le_bytes([buf[pos], buf[pos + 1]]) as usize;
        pos += 2 + xlen;
        if buf.len() < pos {
            return Ok(None);
        }
    }
    for bit in [0x08u8, 0x10u8] {
        if flags & bit != 0 {
            let Some(rel) = buf[pos..].iter().position(|b| *b == 0) else {
                return Ok(None);
            };
            pos += rel + 1;
        }
    }
    if flags & 0x02 != 0 {
        pos += 2;
        if buf.len() < pos {
            return Ok(None);
        }
    }
    Ok(Some(pos))
}

// ---------------------------------------------------------------------------
// SSE line parser
// ---------------------------------------------------------------------------

fn finalize_line(raw: &[u8], first: bool) -> String {
    let bytes = if first && raw.starts_with(&[0xEF, 0xBB, 0xBF]) {
        &raw[3..]
    } else {
        raw
    };
    String::from_utf8_lossy(bytes).into_owned()
}

struct ParsedSse {
    event: String,
    data: String,
    last_event_id: String,
}

struct SseParser {
    last_event_id: String,
    retry_ms: u64,
    line: Vec<u8>,
    skip_lf: bool,
    first_line: bool,
    data_lines: Vec<String>,
    event_type: String,
}

impl SseParser {
    fn new(last_event_id: String, retry_ms: u64) -> SseParser {
        SseParser {
            last_event_id,
            retry_ms,
            line: Vec::new(),
            skip_lf: false,
            first_line: true,
            data_lines: Vec::new(),
            event_type: String::new(),
        }
    }

    fn start_stream(&mut self) {
        self.line.clear();
        self.skip_lf = false;
        self.first_line = true;
        self.data_lines.clear();
        self.event_type.clear();
    }

    fn feed(&mut self, bytes: &[u8], out: &mut Vec<ParsedSse>) {
        for &b in bytes {
            if b == b'\r' {
                self.process_line(out);
                self.skip_lf = true;
            } else if b == b'\n' {
                if self.skip_lf {
                    self.skip_lf = false;
                } else {
                    self.process_line(out);
                }
            } else {
                self.skip_lf = false;
                self.line.push(b);
            }
        }
    }

    fn process_line(&mut self, out: &mut Vec<ParsedSse>) {
        let raw = std::mem::take(&mut self.line);
        let line = finalize_line(&raw, self.first_line);
        self.first_line = false;
        if line.is_empty() {
            if !self.data_lines.is_empty() {
                let data = self.data_lines.join("\n");
                let event = if self.event_type.is_empty() {
                    "message".to_string()
                } else {
                    self.event_type.clone()
                };
                out.push(ParsedSse {
                    event,
                    data,
                    last_event_id: self.last_event_id.clone(),
                });
            }
            self.data_lines.clear();
            self.event_type.clear();
            return;
        }
        if line.starts_with(':') {
            return;
        }
        let (field, value) = match line.find(':') {
            Some(i) => {
                let mut v = &line[i + 1..];
                if let Some(stripped) = v.strip_prefix(' ') {
                    v = stripped;
                }
                (line[..i].to_string(), v.to_string())
            }
            None => (line, String::new()),
        };
        match field.as_str() {
            "event" => {
                if !value.contains('\0') {
                    self.event_type = value;
                }
            }
            "data" => self.data_lines.push(value),
            "id" => {
                if !value.contains('\0') {
                    self.last_event_id = value;
                }
            }
            "retry" => {
                if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
                    if let Ok(n) = value.parse::<u64>() {
                        self.retry_ms = n;
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(parser: &mut SseParser, input: &[u8]) -> Vec<(String, String, String)> {
        let mut out = Vec::new();
        parser.feed(input, &mut out);
        out.into_iter()
            .map(|e| (e.event, e.data, e.last_event_id))
            .collect()
    }

    #[test]
    fn parses_line_endings_bom_comments_and_multiline_data() {
        let mut p = SseParser::new(String::new(), DEFAULT_RETRY_MS);
        assert!(events(&mut p, b"\xEF\xBB").is_empty());
        let first = events(&mut p, b"\xBF: comment\r\ndata: one\r\ndata: two\r\n\r\n");
        assert_eq!(first, vec![("message".into(), "one\ntwo".into(), String::new())]);
        let cr = events(&mut p, b"event: custom\rdata: a\r\r");
        assert_eq!(cr, vec![("custom".into(), "a".into(), String::new())]);
        let lf = events(&mut p, b"data: x\n\n");
        assert_eq!(lf, vec![("message".into(), "x".into(), String::new())]);
    }

    #[test]
    fn parses_id_retry_and_ignores_comments_and_unknown_fields() {
        let mut p = SseParser::new(String::new(), DEFAULT_RETRY_MS);
        let out = events(
            &mut p,
            b"id: 7\nretry: 25\nunknown: x\n: ignored\ndata: hi\n\n",
        );
        assert_eq!(out, vec![("message".into(), "hi".into(), "7".into())]);
        assert_eq!(p.retry_ms, 25);
        let out = events(&mut p, b"retry: nope\nid: bad\0id\ndata\n\n");
        assert_eq!(out, vec![("message".into(), "".into(), "7".into())]);
        assert_eq!(p.retry_ms, 25);
    }

    #[test]
    fn no_dispatch_without_data_and_resets_event_type() {
        let mut p = SseParser::new(String::new(), DEFAULT_RETRY_MS);
        assert!(events(&mut p, b"event: custom\n\n").is_empty());
        let out = events(&mut p, b"data: plain\n\n");
        assert_eq!(out, vec![("message".into(), "plain".into(), String::new())]);
    }

    #[test]
    fn chunk_decoder_handles_split_chunks_and_trailers() {
        let mut dec = ChunkDecoder::new();
        let mut out = Vec::new();
        dec.feed(b"5\r\nhel", &mut out).unwrap();
        assert_eq!(out, b"hel");
        dec.feed(b"lo\r\n0\r\nX: y\r\n\r\n", &mut out).unwrap();
        assert_eq!(out, b"hello");
        assert!(dec.is_done());
    }
}
