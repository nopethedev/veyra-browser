//! A tiny loopback HTTP server used by the engine's tests and the
//! compatibility harness. Not part of the browser's network stack.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

#[derive(Clone)]
pub struct Route {
    pub path: String,
    /// When set, the route only answers this HTTP method.
    pub method: Option<String>,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub chunked: bool,
    pub delay_ms: u64,
}

impl Route {
    pub fn new(path: &str, status: u16, content_type: &str, body: impl Into<Vec<u8>>) -> Route {
        Route {
            path: path.to_string(),
            method: None,
            status,
            headers: vec![("Content-Type".into(), content_type.into())],
            body: body.into(),
            chunked: false,
            delay_ms: 0,
        }
    }

    pub fn redirect(path: &str, location: &str) -> Route {
        Route {
            path: path.into(),
            method: None,
            status: 302,
            headers: vec![("Location".into(), location.into())],
            body: vec![],
            chunked: false,
            delay_ms: 0,
        }
    }

    pub fn method(mut self, method: &str) -> Route {
        self.method = Some(method.to_ascii_uppercase());
        self
    }

    pub fn chunked(mut self) -> Route {
        self.chunked = true;
        self
    }

    pub fn with_header(mut self, k: &str, v: &str) -> Route {
        self.headers.push((k.into(), v.into()));
        self
    }

    pub fn delayed(mut self, ms: u64) -> Route {
        self.delay_ms = ms;
        self
    }
}

pub struct TestServer {
    pub addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    pub requests: Arc<Mutex<Vec<String>>>,
    /// The full request head (request line plus headers) of every request, so
    /// a test can check what a request-header rewrite actually sent.
    pub raw_requests: Arc<Mutex<Vec<String>>>,
}

impl TestServer {
    pub fn start(routes: Vec<Route>) -> TestServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind test server");
        let addr = listener.local_addr().unwrap();
        let shutdown = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let raw_requests = Arc::new(Mutex::new(Vec::new()));
        let routes = Arc::new(routes);
        let stop = shutdown.clone();
        let log = requests.clone();
        let raw = raw_requests.clone();
        let handle = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                match stream {
                    Ok(s) => {
                        let _ = handle_conn(s, &routes, &log, &raw);
                    }
                    Err(_) => break,
                }
            }
        });
        TestServer { addr, shutdown, handle: Some(handle), requests, raw_requests }
    }

    pub fn origin(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.origin(), path)
    }
}

impl Drop for TestServer {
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
    routes: &[Route],
    log: &Mutex<Vec<String>>,
    raw_log: &Mutex<Vec<String>>,
) -> std::io::Result<()> {
    stream.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
            break;
        }
        if buf.len() > 64 * 1024 {
            break;
        }
    }
    let head = String::from_utf8_lossy(&buf);
    let first = head.lines().next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let cookie = head
        .lines()
        .find(|l| l.to_ascii_lowercase().starts_with("cookie:"))
        .map(|l| l[7..].trim().to_string());
    log.lock().unwrap().push(format!("{} {} cookie={:?}", method, target, cookie));
    raw_log.lock().unwrap().push(head.to_string());

    let path = target.split('?').next().unwrap_or("/");
    let route = routes
        .iter()
        .find(|r| r.path == path && r.method.as_deref() == Some(method.as_str()))
        .or_else(|| routes.iter().find(|r| r.path == path && r.method.is_none()))
        .cloned()
        .unwrap_or_else(|| Route::new("/", 404, "text/html", "<h1>404 Not Found</h1>"));
    if route.delay_ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(route.delay_ms));
    }
    let mut response = format!("HTTP/1.1 {} {}\r\n", route.status, status_text(route.status));
    for (k, v) in &route.headers {
        response.push_str(&format!("{}: {}\r\n", k, v));
    }
    if route.chunked {
        response.push_str("Transfer-Encoding: chunked\r\n");
    } else {
        response.push_str(&format!("Content-Length: {}\r\n", route.body.len()));
    }
    response.push_str("Connection: close\r\n\r\n");
    stream.write_all(response.as_bytes())?;
    if route.chunked {
        for chunk in route.body.chunks(7) {
            stream.write_all(format!("{:x}\r\n", chunk.len()).as_bytes())?;
            stream.write_all(chunk)?;
            stream.write_all(b"\r\n")?;
        }
        stream.write_all(b"0\r\n\r\n")?;
    } else {
        stream.write_all(&route.body)?;
    }
    stream.flush()?;
    Ok(())
}

fn status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "Unknown",
    }
}


// ---------------------------------------------------------------------------
// TLS loopback test server
// ---------------------------------------------------------------------------

/// A server-side TLS stream over a loopback TCP connection. Tests use it to
/// speak HTTP or WebSocket over a real `https://`/`wss://` connection.
pub struct TlsTestStream {
    inner: rustls::StreamOwned<rustls::ServerConnection, TcpStream>,
}

impl TlsTestStream {
    pub fn set_read_timeout(&self, timeout: std::time::Duration) -> std::io::Result<()> {
        self.inner.sock.set_read_timeout(Some(timeout))
    }

    pub fn tcp(&self) -> &TcpStream {
        &self.inner.sock
    }
}

impl Read for TlsTestStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Write for TlsTestStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.inner.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// A loopback HTTPS/WSS test server using a caller-supplied PEM certificate
/// and PKCS#8 private key.
pub struct TlsTestServer {
    pub addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
}

impl TlsTestServer {
    pub fn start<F>(
        cert_pem: &str,
        key_pem: &str,
        handler: F,
    ) -> Result<TlsTestServer, String>
    where
        F: Fn(TlsTestStream, usize, Arc<AtomicBool>) + Send + Sync + 'static,
    {
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

        let certs: Vec<CertificateDer<'static>> = crate::proxy::pem_certificates(cert_pem)
            .into_iter()
            .map(CertificateDer::from)
            .collect();
        if certs.is_empty() {
            return Err("TLS test certificate PEM contains no CERTIFICATE block".into());
        }
        let key_der = pem_pkcs8_key(key_pem)
            .ok_or_else(|| "TLS test key PEM contains no PRIVATE KEY block".to_string())?;
        let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_der));
        let config = rustls::ServerConfig::builder()
            .with_no_client_auth()
            .with_single_cert(certs, key)
            .map_err(|e| format!("TLS test server config failed: {e}"))?;
        let config = Arc::new(config);
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let shutdown = Arc::new(AtomicBool::new(false));
        let stop = shutdown.clone();
        let handler = Arc::new(handler);
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { break };
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let _ = stream.set_nodelay(true);
                let config = config.clone();
                let handler = handler.clone();
                let stop = stop.clone();
                let idx = count.fetch_add(1, Ordering::SeqCst);
                std::thread::spawn(move || {
                    let Ok(conn) = rustls::ServerConnection::new(config) else {
                        return;
                    };
                    let tls = TlsTestStream {
                        inner: rustls::StreamOwned::new(conn, stream),
                    };
                    handler(tls, idx, stop);
                });
            }
        });
        Ok(TlsTestServer { addr, shutdown })
    }

    pub fn origin(&self) -> String {
        format!("https://{}", self.addr)
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.origin(), path)
    }
}

impl Drop for TlsTestServer {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
    }
}

fn pem_pkcs8_key(pem: &str) -> Option<Vec<u8>> {
    let mut body: Option<String> = None;
    for line in pem.lines() {
        let line = line.trim();
        if line == "-----BEGIN PRIVATE KEY-----" {
            body = Some(String::new());
        } else if line == "-----END PRIVATE KEY-----" {
            let b = body.take()?;
            return veyra_common::util::base64_decode(&b);
        } else if let Some(b) = body.as_mut() {
            b.push_str(line);
        }
    }
    None
}
