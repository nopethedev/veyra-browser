//! A response that is not HTML renders as Chromium renders it: the escaped
//! body inside one `<pre>`, with the real MIME type on `document.contentType`.
//! JSON Viewer (and every other "format this response" content script) looks
//! for that element, so it is a compatibility surface, not a cosmetic choice.

use std::time::Duration;

use veyra_common::Size;
use veyra_engine::{Browser, Page};
use veyra_net::testserver::{Route, TestServer};

fn eval(page: &mut Page, script: &str) -> String {
    match page.js.eval_script(script) {
        Ok(v) => page.js.to_string(&v).unwrap_or_else(|e| format!("<{e}>")),
        Err(e) => format!("<JS error: {e}>"),
    }
}

fn load(url: &str) -> Browser {
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.open(url);
    for _ in 0..200 {
        if browser.poll() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if let Some(page) = browser.active_page_mut() {
        page.run_event_loop_for(200);
    }
    browser
}

#[test]
fn json_renders_as_a_pre_and_keeps_its_content_type() {
    let body = r#"{"name":"veyra","tags":["a","b"],"n":41}"#;
    let server = TestServer::start(vec![Route::new(
        "/data.json",
        200,
        "application/json",
        body,
    )]);
    let url = server.url("/data.json");
    let mut browser = load(&url);
    let page = browser.active_page_mut().unwrap();
    assert_eq!(eval(page, "document.contentType"), "application/json");
    assert_eq!(eval(page, "document.body.firstElementChild.tagName"), "PRE");
    assert_eq!(eval(page, "document.body.children.length"), "1");
    assert_eq!(
        eval(page, "document.body.firstElementChild.textContent"),
        body
    );
    assert_eq!(
        eval(page, "getComputedStyle(document.body.firstElementChild).whiteSpace"),
        "pre-wrap"
    );
}

#[test]
fn plain_text_cannot_inject_markup() {
    let server = TestServer::start(vec![Route::new(
        "/notes.txt",
        200,
        "text/plain",
        "<b>not bold</b> & <i>not italic</i>",
    )]);
    let url = server.url("/notes.txt");
    let mut browser = load(&url);
    let page = browser.active_page_mut().unwrap();
    assert_eq!(eval(page, "document.contentType"), "text/plain");
    assert_eq!(eval(page, "document.querySelectorAll('b').length"), "0");
    assert_eq!(
        eval(page, "document.body.firstElementChild.textContent"),
        "<b>not bold</b> & <i>not italic</i>"
    );
}
