//! Page-level checks for fetch redirect semantics, AbortController integration
//! and multipart FormData bodies, against a loopback HTTP server.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use veyra_engine::{LoadOptions, Page};

/// A tiny one-shot server: `/redirect` answers 302, `/final` JSON, `/echo`
/// reports the multipart field names and blob contents it received.
fn serve() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(s) => {
                    let _ = handle(s);
                }
                Err(_) => break,
            }
        }
    });
    port
}

fn handle(mut s: TcpStream) -> std::io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(2)))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
    let path = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/");
    let path_only = path.split('?').next().unwrap_or(path);
    let length: usize = head
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            if k.eq_ignore_ascii_case("content-length") {
                v.trim().parse().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    let mut body = buf[head_end..].to_vec();
    while body.len() < length {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    let body = String::from_utf8_lossy(&body).to_string();
    let (status, extra, out) = if path_only == "/import" {
        (
            "200 OK",
            "",
            "<!doctype html><html><head><link rel=stylesheet href=\"/main.css\"></head><body><div id=target>x</div></body></html>".to_string(),
        )
    } else if path_only == "/lazy" {
        (
            "200 OK",
            "",
            "<!doctype html><html><head><link rel=stylesheet href=\"/lazy.css\" media=print onload=\"this.media='all'\"></head><body><div id=target>x</div></body></html>".to_string(),
        )
    } else if path_only == "/lazy.css" {
        ("200 OK", "", "#target { width: 45px; height: 33px }" .to_string())
    } else if path_only == "/main.css" {
        (
            "200 OK",
            "",
            "@import url('/imported.css'); @import url('/print.css') print; #target { width: 123px }"
                .to_string(),
        )
    } else if path_only == "/imported.css" {
        (
            "200 OK",
            "",
            "#target { width: 321px; height: 67px }" .to_string(),
        )
    } else if path_only == "/print.css" {
        ("200 OK", "", "#target { height: 999px }" .to_string())
    } else if path_only == "/redirect" {
        (
            "302 Found",
            "Location: /final\r\n",
            String::new(),
        )
    } else if path_only == "/final" {
        ("200 OK", "", "{\"ok\":true}".to_string())
    } else if path_only == "/echo" {
        let names = body.matches("Content-Disposition: form-data; name=\"").count();
        let ok = body.contains("name=\"a\"")
            && body.contains("name=\"f\"; filename=\"f.txt\"")
            && body.contains("xyz");
        (
            "200 OK",
            "",
            format!("{{\"kind\":\"multipart\",\"parts\":{names},\"ok\":{ok}}}"),
        )
    } else {
        ("200 OK", "", "slow".to_string())
    };
    let content_type = if path_only.ends_with(".css") {
        "text/css"
    } else if path_only == "/import" || path_only == "/lazy" {
        "text/html"
    } else {
        "application/json"
    };
    write!(
        s,
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\n{extra}Connection: close\r\n\r\n{out}",
        out.len()
    )?;
    Ok(())
}

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("string result")
}

fn pump(page: &mut Page, rounds: usize) {
    for _ in 0..rounds {
        page.js.run_microtasks().expect("microtasks");
    }
}

#[test]
fn fetch_follows_manual_and_error_redirect_modes() {
    let port = serve();
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        &format!(
            r#"
            window.__follow = null; window.__manual = null; window.__error = null;
            var base = 'http://127.0.0.1:{port}';
            fetch(base + '/redirect').then(function (r) {{
                window.__follow = [r.redirected, r.url, r.status];
                return r.text();
            }});
            fetch(base + '/redirect', {{ redirect: 'manual' }}).then(function (r) {{
                window.__manual = [r.status, r.redirected];
            }});
            fetch(base + '/redirect', {{ redirect: 'error' }}).then(
                function () {{ window.__error = 'resolved'; }},
                function (e) {{ window.__error = e.name; }}
            );
            "#
        ),
    );
    pump(&mut page, 60);
    let out = eval(
        &mut page,
        "JSON.stringify([window.__follow, window.__manual, window.__error])",
    );
    assert_eq!(
        out,
        format!(
            r#"[[true,"http://127.0.0.1:{port}/final",200],[0,false],"TypeError"]"#
        ),
        "redirect follow/manual/error"
    );
}

#[test]
fn fetch_aborts_after_headers_during_body_read() {
    let port = serve();
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        &format!(
            r#"
            window.__abort = null;
            var ac = new AbortController();
            fetch('http://127.0.0.1:{port}/slow', {{ signal: ac.signal }}).then(function (r) {{
                ac.abort();
                var aborted = ac.signal.aborted, reason = ac.signal.reason && ac.signal.reason.name;
                return r.text().then(
                    function () {{ window.__abort = [aborted, reason, 'resolved']; }},
                    function (e) {{ window.__abort = [aborted, reason, e.name]; }}
                );
            }});
            "#
        ),
    );
    pump(&mut page, 60);
    let out = eval(&mut page, "JSON.stringify(window.__abort)");
    assert_eq!(
        out, r#"[true,"AbortError","AbortError"]"#,
        "abort after headers rejects the body read"
    );
}

#[test]
fn signal_reason_and_throw_if_aborted() {
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    let out = eval(
        &mut page,
        r#"
        (function () {
            var ac = new AbortController();
            var ok = !ac.signal.aborted;
            ac.signal.throwIfAborted();
            ac.abort('custom reason');
            var thrown = null;
            try { ac.signal.throwIfAborted(); } catch (e) { thrown = e; }
            var staticSignal = AbortSignal.abort();
            return JSON.stringify([ok, ac.signal.aborted, ac.signal.reason,
                thrown, staticSignal.aborted, staticSignal.reason.name]);
        })();
        "#
    );
    assert_eq!(
        out, r#"[true,true,"custom reason","custom reason",true,"AbortError"]"#,
        "signal reason and throwIfAborted"
    );
}

#[test]
fn imported_stylesheets_apply_in_source_order() {
    let port = serve();
    let mut page = Page::load(
        &format!("http://127.0.0.1:{port}/import"),
        LoadOptions::default(),
    );
    let out = eval(
        &mut page,
        "JSON.stringify((function(){var r=document.getElementById('target').getBoundingClientRect();return [Math.round(r.width),Math.round(r.height)];})())",
    );
    assert_eq!(
        out, r#"[123,67]"#,
        "imported sheet applies before the importing sheet, print import is skipped"
    );
}

#[test]
fn print_stylesheet_with_onload_activates() {
    let port = serve();
    let mut page = Page::load(&format!("http://127.0.0.1:{port}/lazy"), LoadOptions::default());
    let out = eval(
        &mut page,
        "JSON.stringify((function(){var r=document.getElementById('target').getBoundingClientRect();return [Math.round(r.width),Math.round(r.height)];})())",
    );
    assert_eq!(
        out, r#"[45,33]"#,
        "a media=print stylesheet with an onload activation hook must be fetched and applied"
    );
}

#[test]
fn formdata_serializes_multipart_with_working_accessors() {
    let port = serve();
    let mut page = Page::load("veyra://newtab", LoadOptions::default());
    eval(
        &mut page,
        &format!(
            r#"
            window.__fd = null;
            var fd = new FormData();
            fd.append('a', '1');
            fd.append('a', '2');
            fd.append('f', new Blob(['xyz']), 'f.txt');
            var methods = fd.getAll('a').length === 2 && fd.get('a') === '1' && fd.has('f');
            fd.set('a', '3');
            methods = methods && fd.getAll('a').length === 1 && fd.get('a') === '3';
            fd.delete('a');
            methods = methods && !fd.has('a');
            fd.append('a', '1');
            fetch('http://127.0.0.1:{port}/echo', {{ method: 'POST', body: fd }})
                .then(function (r) {{ return r.json(); }})
                .then(function (j) {{
                    window.__fd = [methods, j.kind, j.parts, j.ok];
                }});
            "#
        ),
    );
    pump(&mut page, 60);
    let out = eval(&mut page, "JSON.stringify(window.__fd)");
    assert_eq!(
        out, r#"[true,"multipart",2,true]"#,
        "FormData accessors and multipart body"
    );
}
