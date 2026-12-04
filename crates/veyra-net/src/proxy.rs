//! Outbound proxy support: `HTTPS_PROXY` / `HTTP_PROXY` / `NO_PROXY` from the
//! environment, the way curl and most command-line tools read them, plus an
//! extra PEM trust file (`SSL_CERT_FILE`) for proxies that re-sign TLS.
//!
//! Both schemes go through an HTTP `CONNECT` tunnel: the request bytes that
//! follow are identical to a direct connection, so connection reuse and
//! response framing need no proxy-specific code.

use std::io::{self, Read, Write};
use std::net::TcpStream;

/// `(host, port)` of the proxy to use for `scheme://host`, if any.
pub fn proxy_for(scheme: &str, host: &str) -> Option<(String, u16)> {
    let names: &[&str] = if scheme == "https" {
        &["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
    } else {
        &["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
    };
    let raw = names.iter().find_map(|n| std::env::var(n).ok().filter(|v| !v.trim().is_empty()))?;
    if bypassed(host) {
        return None;
    }
    parse_proxy(&raw)
}

fn parse_proxy(raw: &str) -> Option<(String, u16)> {
    let rest = raw.trim();
    let rest = rest.split_once("://").map(|(_, r)| r).unwrap_or(rest);
    let rest = rest.rsplit_once('@').map(|(_, r)| r).unwrap_or(rest);
    let authority = rest.split('/').next()?;
    if let Some(v6) = authority.strip_prefix('[') {
        let (h, tail) = v6.split_once(']')?;
        let port = tail.strip_prefix(':').and_then(|p| p.parse().ok()).unwrap_or(80);
        return Some((h.to_string(), port));
    }
    match authority.rsplit_once(':') {
        Some((h, p)) => Some((h.to_string(), p.parse().ok()?)),
        None => Some((authority.to_string(), 80)),
    }
}

/// `NO_PROXY` matching: exact hosts, `.suffix` / `*.suffix` domains, `*`, and
/// IPv4 CIDR blocks.
fn bypassed(host: &str) -> bool {
    let list = match std::env::var("NO_PROXY").or_else(|_| std::env::var("no_proxy")) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let host = host.trim_start_matches('[').trim_end_matches(']').to_ascii_lowercase();
    list.split(',').map(|e| e.trim().to_ascii_lowercase()).filter(|e| !e.is_empty()).any(|entry| {
        if entry == "*" || entry == host {
            return true;
        }
        if let Some((net, bits)) = entry.split_once('/') {
            return cidr_contains(net, bits, &host);
        }
        let suffix = entry.trim_start_matches('*').trim_start_matches('.');
        host == suffix || host.ends_with(&format!(".{suffix}"))
    })
}

fn cidr_contains(net: &str, bits: &str, host: &str) -> bool {
    let (Ok(net), Ok(ip), Ok(bits)) =
        (net.parse::<std::net::Ipv4Addr>(), host.parse::<std::net::Ipv4Addr>(), bits.parse::<u32>())
    else {
        return false;
    };
    if bits > 32 {
        return false;
    }
    let mask = if bits == 0 { 0 } else { u32::MAX << (32 - bits) };
    (u32::from(net) & mask) == (u32::from(ip) & mask)
}

/// Asks the proxy on `tcp` for a tunnel to `host:port` and consumes its reply.
pub fn tunnel(mut tcp: &TcpStream, host: &str, port: u16) -> io::Result<()> {
    let target = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    let req = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nProxy-Connection: keep-alive\r\n\r\n");
    tcp.write_all(req.as_bytes())?;
    // Read byte by byte up to the blank line so nothing of the tunnelled
    // stream is swallowed into a buffer the TLS layer never sees.
    let mut head = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if tcp.read(&mut byte)? == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "proxy closed during CONNECT"));
        }
        head.push(byte[0]);
        if head.len() > 16 * 1024 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "oversized proxy response"));
        }
    }
    let text = String::from_utf8_lossy(&head);
    let status = text.lines().next().unwrap_or("");
    let code = status.split_whitespace().nth(1).unwrap_or("");
    if code.starts_with('2') {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::ConnectionRefused, format!("proxy refused tunnel: {status}")))
    }
}

/// DER bodies of every `CERTIFICATE` block in a PEM file.
pub fn pem_certificates(pem: &str) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut body: Option<String> = None;
    for line in pem.lines() {
        let line = line.trim();
        if line == "-----BEGIN CERTIFICATE-----" {
            body = Some(String::new());
        } else if line == "-----END CERTIFICATE-----" {
            if let Some(b) = body.take() {
                if let Some(der) = veyra_common::util::base64_decode(&b) {
                    out.push(der);
                }
            }
        } else if let Some(b) = body.as_mut() {
            b.push_str(line);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_proxy_urls() {
        assert_eq!(parse_proxy("http://127.0.0.1:46365"), Some(("127.0.0.1".into(), 46365)));
        assert_eq!(parse_proxy("http://u:p@proxy.local:8080/"), Some(("proxy.local".into(), 8080)));
        assert_eq!(parse_proxy("proxy.local"), Some(("proxy.local".into(), 80)));
        assert_eq!(parse_proxy("http://[::1]:3128"), Some(("::1".into(), 3128)));
    }

    #[test]
    fn cidr_matching() {
        assert!(cidr_contains("10.0.0.0", "8", "10.2.3.4"));
        assert!(!cidr_contains("10.0.0.0", "8", "11.2.3.4"));
        assert!(cidr_contains("127.0.0.0", "8", "127.0.0.1"));
    }
}
