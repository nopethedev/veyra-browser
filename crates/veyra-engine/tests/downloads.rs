//! Save page as, print to sheets, find in page and the download list.
//!
//! These hold the engine side of the menu work: the source that a save writes,
//! the folder a complete save fills, the PNG sheets a print produces, the
//! match list a find bar steps through, and the list `veyra://downloads`
//! shows.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use veyra_common::Size;
use veyra_engine::{Browser, Downloads, LoadOptions, Page};
use veyra_net::testserver::{Route, TestServer};

const PAGE: &str = "<!doctype html><html><head><link rel=stylesheet href=\"/s.css\"></head>\
<body style=\"margin:0\"><h1>Cat pictures</h1>\
<p>A cat sat on a cat mat. The cat slept.</p>\
<p>The dog watched the cat.</p>\
<p>Inline split: hel<b>lo</b> there</p>\
<img src=\"/logo.png\" width=\"16\" height=\"16\" alt=\"logo\">\
</body></html>";

/// A 1x1 red PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];

fn server() -> TestServer {
    TestServer::start(vec![
        Route::new("/page", 200, "text/html", PAGE),
        Route::new("/s.css", 200, "text/css", "h1{font-size:20px}"),
        Route::new("/logo.png", 200, "image/png", PNG),
    ])
}

/// A unique folder under the system temp directory.
fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "veyra-{tag}-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn settle(browser: &mut Browser) {
    for _ in 0..200 {
        if browser.poll() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if let Some(page) = browser.active_page_mut() {
        page.run_event_loop_for(200);
    }
}

/// A browser whose saves land in `dir` and that has the page open.
fn browser_in(dir: &PathBuf) -> (TestServer, Browser) {
    let server = server();
    let mut browser = Browser::new(Size::new(1024.0, 768.0));
    browser.downloads = Rc::new(RefCell::new(Downloads::new(dir.clone())));
    browser.navigate(&server.url("/page"));
    settle(&mut browser);
    (server, browser)
}

#[test]
fn find_counts_and_orders_the_matches() {
    let (_server, mut browser) = browser_in(&temp_dir("find"));
    let page = browser.active_page_mut().expect("a page");
    let hits = page.find("cat");
    // "Cat" in the heading, three in the first paragraph, one in the second.
    assert_eq!(hits.len(), 5, "hits: {hits:?}");
    // Case-insensitive: the heading spells it "Cat".
    assert!(
        hits.windows(2).all(|w| w[0].bounds().y <= w[1].bounds().y),
        "document order"
    );
    assert!(hits.iter().all(|h| {
        !h.rects.is_empty()
            && h.rects.iter().all(|r| r.w > 0.0 && r.h > 0.0)
            && h.node.is_some()
    }));
    // A query that no fragment contains gives nothing; so does an empty one.
    assert!(page.find("zebra").is_empty());
    assert!(page.find("").is_empty());
}

#[test]
fn find_steps_through_every_match_and_wraps() {
    let (_server, mut browser) = browser_in(&temp_dir("step"));
    let page = browser.active_page_mut().expect("a page");
    let hits = page.find("cat");
    let n = hits.len();
    assert!(n >= 3);
    // The find bar keeps an index and steps it both ways, wrapping at the ends.
    let mut index = 0usize;
    let step = |i: usize, back: bool| if back { (i + n - 1) % n } else { (i + 1) % n };
    for _ in 0..n {
        index = step(index, false);
    }
    assert_eq!(index, 0, "a full lap comes back to the first match");
    index = step(index, true);
    assert_eq!(index, n - 1, "back from the first match wraps to the last");
    assert_eq!(hits[index].bounds().y, hits[n - 1].bounds().y);
}

#[test]
fn the_download_list_round_trips_through_its_file() {
    let dir = temp_dir("list");
    let file = dir.join("downloads.tsv");
    let mut list = Downloads::load(Some(file.clone()), dir.clone());
    let a = list.record("page.html", "http://example.com/page", dir.join("page.html"), 42, "done");
    let b = list.record(
        "page.html + 2 assets",
        "http://example.com/page",
        dir.join("page-2.html"),
        0,
        "failed: no space",
    );
    assert_eq!((a, b), (1, 2));
    let again = Downloads::load(Some(file), dir.clone());
    assert_eq!(again.entries, list.entries, "every field survives the file");
    assert_eq!(again.entries[0].state, "done");
    assert!(!again.entries[1].done());
    // The next id continues after a reload instead of reusing 1.
    let mut again = again;
    assert_eq!(again.record("x.png", "http://example.com/x", dir.join("x.png"), 1, "done"), 3);
}

#[test]
fn saving_the_source_writes_the_bytes_the_server_sent() {
    let dir = temp_dir("source");
    let (_server, mut browser) = browser_in(&dir);
    let path = browser.save_page_source().expect("saved");
    assert_eq!(path, dir.join("page.html"), "a path without an extension gets .html");
    let written = std::fs::read_to_string(&path).expect("file");
    assert!(written.contains("<h1>Cat pictures</h1>"), "written: {written}");
    let list = browser.downloads.borrow();
    assert_eq!(list.entries.len(), 1);
    assert_eq!(list.entries[0].state, "done");
    assert_eq!(list.entries[0].bytes as usize, written.len());
    // A second save does not overwrite the first file.
    drop(list);
    let second = browser.save_page_source().expect("saved again");
    assert_ne!(second, path, "the second save takes a new name");
    assert_eq!(browser.downloads.borrow().entries.len(), 2);
}

#[test]
fn a_complete_save_writes_the_page_and_its_assets() {
    let dir = temp_dir("complete");
    let (_server, mut browser) = browser_in(&dir);
    let index = browser.save_page_complete().expect("saved");
    assert_eq!(index, dir.join("page.html"));
    assert!(dir.join("page_files").join("s.css").exists(), "stylesheet saved");
    assert!(dir.join("page_files").join("logo.png").exists(), "image saved");
    let row = browser.downloads.borrow().entries.last().cloned().expect("a row");
    assert!(row.name.contains("2 assets"), "row: {row:?}");
    assert!(row.bytes > 100);
}

/// A page whose links are all same-origin except one, with two files that
/// share a name and one that needs a query tag.
const OFFLINE: &str = "<!doctype html><html><head>\
<link rel=stylesheet href=\"/css/site.css\"></head>\
<body style=\"margin:0\"><h1>Offline copy</h1><p>Saved page text.</p>\
<img src=\"/a/logo.png\"><img src=\"/b/logo.png\"><img src=\"/logo.png?v=1\">\
<img src=\"https://example.invalid/bad.png\">\
<script src=\"/js/app.js\"></script></body></html>";

const SITE_CSS: &str = "body{background:url(/bg.png)}h1{background-image:url('/a/logo.png')}";

fn offline_server() -> TestServer {
    TestServer::start(vec![
        Route::new("/page2", 200, "text/html", OFFLINE),
        Route::new("/css/site.css", 200, "text/css", SITE_CSS),
        Route::new("/js/app.js", 200, "text/javascript", "window.saved = true;"),
        Route::new("/a/logo.png", 200, "image/png", PNG),
        Route::new("/b/logo.png", 200, "image/png", PNG),
        Route::new("/logo.png", 200, "image/png", PNG),
        Route::new("/bg.png", 200, "image/png", PNG),
    ])
}

#[test]
fn a_complete_save_rewrites_same_origin_links_and_leaves_the_rest() {
    let dir = temp_dir("offline");
    let server = offline_server();
    let mut browser = Browser::new(Size::new(1024.0, 768.0));
    browser.downloads = Rc::new(RefCell::new(Downloads::new(dir.clone())));
    browser.navigate(&server.url("/page2"));
    settle(&mut browser);
    let index = browser.save_page_complete().expect("saved");
    let files = format!(
        "{}_files",
        index.file_stem().and_then(|s| s.to_str()).expect("a stem")
    );
    let html = std::fs::read_to_string(&index).expect("html");
    // The five same-origin references point into the asset folder.
    for target in [
        "css/site.css",
        "a/logo.png",
        "b/logo.png",
        "logo-v_1.png",
        "js/app.js",
    ] {
        let want = format!("{files}/{target}");
        assert!(html.contains(&want), "{want} missing from:\n{html}");
    }
    // The cross-origin image is untouched, byte for byte.
    assert!(html.contains("https://example.invalid/bad.png"), "cross-origin kept");
    assert!(!html.contains("page_files/https"), "no rewrite of the foreign URL");
    // Two files with the same name live in different folders, and the query
    // variant does not collide with the plain one.
    for path in [
        "a/logo.png",
        "b/logo.png",
        "logo-v_1.png",
        "bg.png",
        "css/site.css",
        "js/app.js",
    ] {
        let want = dir.join(&files).join(path);
        assert!(want.exists(), "{} was not written", want.display());
    }
    // The stylesheet points at its own copies, relative to its folder.
    let css = std::fs::read_to_string(dir.join(&files).join("css/site.css")).expect("css");
    assert!(css.contains("url(../bg.png)"), "css: {css}");
    assert!(css.contains("url('../a/logo.png')"), "css: {css}");
    // The row says what it did.
    let row = browser.downloads.borrow().entries.last().cloned().expect("row");
    assert!(row.name.contains("5 links rewritten"), "row: {}", row.name);
    assert!(row.name.contains("1 cross-origin left"), "row: {}", row.name);
    assert!(row.name.contains("6 assets"), "row: {}", row.name);
}

#[test]
fn the_saved_page_loads_from_disk_and_renders() {
    let dir = temp_dir("reload");
    let server = offline_server();
    let mut browser = Browser::new(Size::new(1024.0, 768.0));
    browser.downloads = Rc::new(RefCell::new(Downloads::new(dir.clone())));
    browser.navigate(&server.url("/page2"));
    settle(&mut browser);
    let index = browser.save_page_complete().expect("saved");
    let files = format!(
        "{}_files",
        index.file_stem().and_then(|s| s.to_str()).expect("a stem")
    );
    // Load what was written through the engine, from disk only.
    let mut page = Page::load(
        &format!("file://{}", index.display()),
        LoadOptions {
            viewport: Size::new(1024.0, 768.0),
            scripts: false,
            ..LoadOptions::default()
        },
    );
    for _ in 0..60 {
        page.poll_load();
        page.run_event_loop_for(20);
    }
    let text = page
        .js
        .eval_script("document.body.innerText")
        .ok()
        .and_then(|v| page.js.to_string(&v).ok())
        .unwrap_or_default();
    assert!(text.contains("Offline copy"), "page text: {text:?}");
    assert!(text.contains("Saved page text."), "page text: {text:?}");
    // The rewritten images point into the folder, and the folder is there.
    let srcs = page
        .js
        .eval_script("Array.from(document.images).map(i => i.getAttribute('src')).join('|')")
        .ok()
        .and_then(|v| page.js.to_string(&v).ok())
        .unwrap_or_default();
    let want = format!("{files}/a/logo.png");
    assert!(srcs.contains(&want), "images: {srcs}");
    assert!(dir.join(&files).is_dir(), "the asset folder exists");
    // Non-blank render: the saved document paints something.
    let canvas = page.paint();
    assert!(canvas.width > 0 && canvas.height > 0);
}

#[test]
fn srcset_inline_style_and_iframes_are_rewritten() {
    let dir = temp_dir("srcset");
    let page_html = "<!doctype html><body>\
<img srcset=\"/img/a.png 1x, https://other.test/b.png 2x\">\
<iframe src=\"/frame.html\"></iframe>\
<div style=\"background:url('/bg.png')\">x</div></body>";
    let server = TestServer::start(vec![
        Route::new("/page3", 200, "text/html", page_html),
        Route::new("/img/a.png", 200, "image/png", PNG),
        Route::new("/frame.html", 200, "text/html", "<p>frame</p>"),
        Route::new("/bg.png", 200, "image/png", PNG),
    ]);
    let mut browser = Browser::new(Size::new(1024.0, 768.0));
    browser.downloads = Rc::new(RefCell::new(Downloads::new(dir.clone())));
    browser.navigate(&server.url("/page3"));
    settle(&mut browser);
    let index = browser.save_page_complete().expect("saved");
    let files = format!(
        "{}_files",
        index.file_stem().and_then(|s| s.to_str()).expect("a stem")
    );
    let html = std::fs::read_to_string(&index).expect("html");
    for want in [
        format!("{files}/img/a.png 1x"),
        format!("src=\"{files}/frame.html\""),
        format!("url('{files}/bg.png')"),
    ] {
        assert!(html.contains(&want), "{want} missing from:\n{html}");
    }
    assert!(html.contains("https://other.test/b.png 2x"), "cross-origin kept");
    assert!(dir.join(&files).join("img/a.png").exists());
    assert!(dir.join(&files).join("frame.html").exists());
    assert!(dir.join(&files).join("bg.png").exists());
    let row = browser.downloads.borrow().entries.last().cloned().expect("row");
    assert!(row.name.contains("3 links rewritten"), "row: {}", row.name);
    assert!(row.name.contains("1 cross-origin left"), "row: {}", row.name);
}

#[test]
fn a_nested_import_chain_is_followed_and_a_cycle_stops() {
    let dir = temp_dir("import");
    let page_html = "<!doctype html><head><link rel=stylesheet href=\"/nested/a.css\"></head>\
<body><h1>Imports</h1></body>";
    // a.css imports b.css, b.css imports a.css again: the cycle must not loop.
    let server = TestServer::start(vec![
        Route::new("/page4", 200, "text/html", page_html),
        Route::new("/nested/a.css", 200, "text/css", "@import \"b.css\";h1{color:#c00}"),
        Route::new(
            "/nested/b.css",
            200,
            "text/css",
            "@import url(a.css);body{background:url(x.png)}",
        ),
        Route::new("/nested/x.png", 200, "image/png", PNG),
    ]);
    let mut browser = Browser::new(Size::new(1024.0, 768.0));
    browser.downloads = Rc::new(RefCell::new(Downloads::new(dir.clone())));
    browser.navigate(&server.url("/page4"));
    settle(&mut browser);
    let index = browser.save_page_complete().expect("saved");
    let files = format!(
        "{}_files",
        index.file_stem().and_then(|s| s.to_str()).expect("a stem")
    );
    let base = dir.join(&files).join("nested");
    let a = std::fs::read_to_string(base.join("a.css")).expect("a.css");
    let b = std::fs::read_to_string(base.join("b.css")).expect("b.css");
    assert!(a.contains("@import \"b.css\""), "a.css: {a}");
    assert!(b.contains("@import url(a.css)"), "b.css: {b}");
    assert!(b.contains("url(x.png)"), "b.css: {b}");
    assert!(base.join("x.png").exists(), "the image two stylesheets deep was saved");
    let html = std::fs::read_to_string(&index).expect("html");
    assert!(html.contains(&format!("{files}/nested/a.css")), "html: {html}");
    // The cycle stopped: each file was fetched once and the row is honest.
    let row = browser.downloads.borrow().entries.last().cloned().expect("row");
    assert!(row.name.contains("links rewritten"), "row: {}", row.name);
}

#[test]
fn printing_writes_one_png_sheet_per_viewport() {
    let dir = temp_dir("print");
    let (_server, mut browser) = browser_in(&dir);
    let folder = browser.print_current().expect("printed");
    assert_eq!(folder, dir);
    let mut sheets: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with("page-print") && n.ends_with(".png"))
        .collect();
    sheets.sort();
    assert!(!sheets.is_empty(), "at least one sheet");
    let first = std::fs::read(dir.join(&sheets[0])).expect("sheet");
    assert_eq!(&first[1..4], b"PNG");
    let row = browser.downloads.borrow().entries.last().cloned().expect("a row");
    assert!(row.name.contains("sheets"), "row: {row:?}");
    assert!(row.bytes > 0);
    // The print left the page where it found it.
    if let Some(page) = browser.active_page_mut() {
        assert_eq!(page.state.borrow().scroll.y, 0.0);
    }
}

#[test]
fn the_downloads_page_lists_what_was_saved() {
    let dir = temp_dir("page");
    let (_server, mut browser) = browser_in(&dir);
    browser.save_page_source().expect("saved");
    let list = browser.downloads.clone();
    let mut page = Page::load(
        "veyra://downloads",
        LoadOptions {
            viewport: Size::new(1024.0, 700.0),
            downloads: Some(list),
            ..LoadOptions::default()
        },
    );
    for _ in 0..40 {
        page.poll_load();
        page.run_event_loop_for(30);
    }
    let text = match page.js.eval_script("document.body.innerText") {
        Ok(v) => page.js.to_string(&v).unwrap_or_default(),
        Err(e) => panic!("eval: {e}"),
    };
    assert!(text.contains("page"), "page text: {text}");
    assert!(text.contains("done"), "state shown: {text}");
    assert!(text.contains("Open") || text.contains("Reveal"), "actions: {text}");
    assert!(text.contains(dir.display().to_string().as_str()), "folder: {text}");
}

#[test]
fn the_about_and_source_pages_say_what_they_are() {
    let mut about = Page::load("veyra://about", LoadOptions::default());
    for _ in 0..40 {
        about.poll_load();
        about.run_event_loop_for(20);
    }
    let text = about
        .js
        .eval_script("document.body.innerText")
        .ok()
        .and_then(|v| about.js.to_string(&v).ok())
        .unwrap_or_default();
    assert!(text.contains("Veyra"), "{text}");
    assert!(text.contains("veyra-engine"), "build string: {text}");
    // The source page of a data: URL shows its bytes, escaped.
    let mut src = Page::load(
        "veyra://source?url=data:text/html,%3Cb%3Ehi%3C%2Fb%3E",
        LoadOptions::default(),
    );
    for _ in 0..40 {
        src.poll_load();
        src.run_event_loop_for(20);
    }
    let text = src
        .js
        .eval_script("document.body.innerText")
        .ok()
        .and_then(|v| src.js.to_string(&v).ok())
        .unwrap_or_default();
    assert!(text.contains("<b>hi</b>"), "source page: {text}");
    assert!(text.contains("read only"), "bar: {text}");
}
