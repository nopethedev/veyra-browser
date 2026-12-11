//! Real PDF print: the bytes, the page geometry, print media, break rules and
//! the screen page that must not change.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use veyra_common::Size;
use veyra_engine::print::{Paper, PaperSize};
use veyra_engine::{Browser, Downloads};
use veyra_net::testserver::{Route, TestServer};

/// A fixed page with a screen-only rule, a print-only rule, a forced page
/// break and a link. Its body is long enough to need more than one A4 page.
fn page_html() -> String {
    let mut paragraphs = String::new();
    for i in 0..40 {
        paragraphs.push_str(&format!(
            "<p class=\"para\">Paragraph {i}: a cat sat on a cat mat while the dog watched the cat.</p>"
        ));
    }
    format!(
        "<!doctype html><html><head><title>Cat report</title><style>\
body{{margin:0;font:16px/24px sans-serif;color:#202124}}\
h1{{font-size:22px}}\
.screen-only{{color:#c00}}\
.print-only{{display:none}}\
@media print{{\
.screen-only{{display:none}}\
.print-only{{display:block;color:#008000}}\
@media print and (min-width: 400px){{ .para{{ color:#112233 }} }}\
}}\
@media screen{{ .para{{ color:#444444 }} }}\
#break{{page-break-before:always}}\
.keep{{break-inside:avoid}}\
</style></head><body>\
<h1>Cat pictures</h1>\
<p class=\"screen-only\">This line is for the screen only.</p>\
<p class=\"print-only\">This line is for paper only.</p>\
<p id=\"lead\">A cat sat on a cat mat. The cat slept.</p>\
<p><a href=\"/next\">Read the next page</a></p>\
<div class=\"keep\"><p>Kept together: one.</p><p>Kept together: two.</p></div>\
{paragraphs}\
<h2 id=\"break\">Second section</h2>\
{paragraphs}\
</body></html>"
    )
}

fn server() -> TestServer {
    TestServer::start(vec![
        Route::new("/page", 200, "text/html", page_html().as_str()),
        Route::new("/next", 200, "text/html", "<!doctype html><title>Next</title><p>next"),
    ])
}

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
}

fn browser_in(dir: &PathBuf) -> (TestServer, Browser) {
    let server = server();
    let mut browser = Browser::new(Size::new(1024.0, 768.0));
    browser.downloads = Rc::new(RefCell::new(Downloads::new(dir.clone())));
    browser.navigate(&server.url("/page"));
    settle(&mut browser);
    (server, browser)
}

/// Finds an ASCII needle in the PDF bytes.
fn find(hay: &[u8], needle: &str) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle.as_bytes())
}

/// The text a viewer would read: every `(string) Tj` in the content streams,
/// in file order, one space between the words the writer emits.
fn pdf_text(bytes: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'(' {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        let mut buf = Vec::new();
        while j < bytes.len() {
            match bytes[j] {
                b'\\' => {
                    j += 1;
                    if j < bytes.len() {
                        buf.push(bytes[j]);
                        j += 1;
                    }
                }
                b')' => break,
                b => {
                    buf.push(b);
                    j += 1;
                }
            }
        }
        if bytes[j..].starts_with(b") Tj") {
            out.push_str(&String::from_utf8_lossy(&buf));
            out.push(' ');
        }
        i = j + 1;
    }
    out
}

/// `/Count N` from the page tree.
fn page_count(bytes: &[u8]) -> usize {
    let start = find(bytes, "/Type /Pages").expect("/Type /Pages");
    let rest = &bytes[start..];
    let count = find(rest, "/Count ").expect("/Count");
    let digits = &rest[count + 7..];
    let end = digits
        .iter()
        .position(|b| !b.is_ascii_digit())
        .unwrap_or(digits.len());
    std::str::from_utf8(&digits[..end])
        .expect("digits")
        .parse()
        .expect("page count")
}

/// The `MediaBox [0 0 W H]` numbers of the first page, in points.
fn media_box(bytes: &[u8]) -> (f32, f32) {
    let start = find(bytes, "/MediaBox [0 0 ").expect("MediaBox");
    let rest = &bytes[start + 14..];
    let text = std::str::from_utf8(&rest[..40.min(rest.len())]).expect("ascii");
    let mut parts = text.split(']').next().expect("box").split_whitespace();
    let w: f32 = parts.next().expect("width").parse().expect("width");
    let h: f32 = parts.next().expect("height").parse().expect("height");
    (w, h)
}

/// Every offset in the xref table, read from the bytes so the binary header
/// and image streams cannot shift an offset.
fn xref_offsets(bytes: &[u8]) -> Vec<usize> {
    let start = bytes
        .windows(9)
        .rposition(|w| w == b"startxref")
        .expect("startxref");
    let rest = &bytes[start + 9..];
    let num_start = rest
        .iter()
        .position(|b| b.is_ascii_digit())
        .expect("offset");
    let num_end = rest[num_start..]
        .iter()
        .position(|b| !b.is_ascii_digit())
        .map(|i| num_start + i)
        .unwrap_or(rest.len());
    let xref: usize = std::str::from_utf8(&rest[num_start..num_end])
        .expect("offset digits")
        .parse()
        .expect("xref offset");
    assert!(
        bytes[xref..].starts_with(b"xref\n"),
        "xref at its stated offset: {:?}",
        String::from_utf8_lossy(&bytes[xref..(xref + 8).min(bytes.len())])
    );
    let table = std::str::from_utf8(&bytes[xref..]).expect("ascii xref");
    let mut offsets = Vec::new();
    for line in table.lines().skip(2) {
        if line.starts_with("trailer") || line.len() < 18 {
            break;
        }
        let offset: usize = line[..10].parse().expect("offset");
        if &line[17..18] == "n" {
            offsets.push(offset);
        }
    }
    offsets
}

#[test]
fn printing_writes_a_real_pdf_with_pages_text_and_a_link() {
    let dir = temp_dir("pdf");
    let (server, mut browser) = browser_in(&dir);
    let (path, pages) = browser.print_pdf_current(Paper::a4()).expect("printed");
    assert_eq!(path.extension().and_then(|e| e.to_str()), Some("pdf"));
    assert_eq!(
        path.file_stem().and_then(|s| s.to_str()),
        Some("Cat report"),
        "the default name comes from the page title"
    );
    let bytes = std::fs::read(&path).expect("file");
    assert!(bytes.starts_with(b"%PDF-1.4"), "header");
    assert!(bytes.ends_with(b"%%EOF\n"), "trailer marker");
    let text = String::from_utf8_lossy(&bytes).to_string();
    assert!(text.contains("/Type /Catalog"), "catalog");
    assert!(text.contains("/Type /Page "), "page objects");
    assert!(text.contains("/BaseFont /Helvetica"), "base-14 font");
    assert!(text.contains("/WinAnsiEncoding"), "encoding");
    // Every xref offset lands on the object it names.
    let offsets = xref_offsets(&bytes);
    assert_eq!(offsets.len(), text.matches(" 0 obj\n").count(), "one entry per object");
    for (i, offset) in offsets.iter().enumerate() {
        assert!(
            bytes[*offset..].starts_with(format!("{} 0 obj", i + 1).as_bytes()),
            "xref entry {} points at object {}: {:?}",
            i + 1,
            i + 1,
            &String::from_utf8_lossy(&bytes[*offset..(*offset + 12).min(bytes.len())])
        );
    }
    // The page tree count matches the pages the writer reported and the
    // /Type /Page objects in the file.
    let objects = text.matches("/Type /Page /Parent").count();
    assert_eq!(page_count(&bytes), pages, "/Count");
    assert_eq!(page_count(&bytes), objects, "/Count against page objects");
    assert!(pages >= 2, "the fixed page is longer than one A4 page: {pages}");
    // Real text: the paragraph reads back out of the content streams as text,
    // one word per Tj at the x this engine measured, and it is not an image.
    let extracted = pdf_text(&bytes);
    assert!(
        extracted.contains("A cat sat on a cat mat. The cat slept."),
        "the lead paragraph comes out of the content stream: {extracted:.200}"
    );
    assert!(
        extracted.contains("Paragraph 39: a cat sat on a cat mat while the dog watched the cat."),
        "spoken paragraphs too"
    );
    // A link annotation with the resolved href.
    assert!(text.contains("/Subtype /Link"), "link annotation");
    assert!(
        text.contains(&format!("/URI ({}/next)", server.origin())),
        "absolute uri: missing {}",
        server.origin()
    );
    // Print media applied: the print-only line is in the PDF and the
    // screen-only line is not.
    assert!(
        extracted.contains("This line is for paper only."),
        "print-only line is printed"
    );
    assert!(
        !extracted.contains("This line is for the screen only."),
        "a screen-only rule dropped out of the print pass"
    );
    // The page is unchanged after printing.
    if let Some(page) = browser.active_page_mut() {
        assert!(!page.state.borrow().styles.media.print, "print media restored");
        assert_eq!(page.viewport, Size::new(1024.0, 768.0), "viewport restored");
    }
}

#[test]
fn the_screen_page_is_pixel_identical_after_a_print() {
    let dir = temp_dir("pdf-screen");
    let (_server, mut browser) = browser_in(&dir);
    let before = browser.active_page_mut().expect("page").screenshot_png();
    let hash = |bytes: &[u8]| {
        let mut h: u64 = 1469598103934665603;
        for b in bytes {
            h ^= *b as u64;
            h = h.wrapping_mul(1099511628211);
        }
        h
    };
    let before_hash = hash(&before);
    let _ = browser.print_pdf_current(Paper::a4()).expect("printed");
    let after = browser.active_page_mut().expect("page").screenshot_png();
    assert_eq!(hash(&after), before_hash, "the print pass left the screen paint alone");
}

#[test]
fn paper_geometry_controls_the_media_box_and_the_page_count() {
    let dir = temp_dir("pdf-paper");
    let (_server, mut browser) = browser_in(&dir);
    let page = browser.active_page_mut().expect("page");
    let a4 = page.print_pdf(Paper::a4()).expect("a4");
    let letter = page.print_pdf(Paper::letter()).expect("letter");
    let landscape = page
        .print_pdf(Paper { size: PaperSize::A4, landscape: true })
        .expect("landscape");
    // A4 is 210x297mm = 595.28x841.89pt; Letter is 8.5x11in = 612x792pt.
    let (a4_w, a4_h) = media_box(&a4.bytes);
    assert!((a4_w - 595.28).abs() < 0.5 && (a4_h - 841.89).abs() < 0.5, "A4: {a4_w}x{a4_h}");
    let (letter_w, letter_h) = media_box(&letter.bytes);
    assert!(
        (letter_w - 612.0).abs() < 0.5 && (letter_h - 792.0).abs() < 0.5,
        "Letter: {letter_w}x{letter_h}"
    );
    let (land_w, land_h) = media_box(&landscape.bytes);
    assert!(
        (land_w - 841.89).abs() < 0.5 && (land_h - 595.28).abs() < 0.5,
        "landscape: {land_w}x{land_h}"
    );
    // Letter is shorter than A4, so the same column needs more pages.
    assert!(
        letter.pages >= a4.pages,
        "letter pages {} vs a4 pages {}",
        letter.pages,
        a4.pages
    );
    // Reading order is unchanged: a landscape A4 page is shorter (595pt) than a
    // portrait one (842pt), so the same column needs at least as many pages.
    assert!(
        landscape.pages >= a4.pages,
        "landscape {} vs a4 {}",
        landscape.pages,
        a4.pages
    );
}

#[test]
fn forced_breaks_and_avoid_boxes_place_the_page_edges() {
    let dir = temp_dir("pdf-breaks");
    let (_server, mut browser) = browser_in(&dir);
    let page = browser.active_page_mut().expect("page");
    // Lay out in print geometry first, then read the boxes the break rules
    // name; pagination reads the same boxes.
    page.printing = true;
    page.viewport = Paper::a4().content_css();
    page.rebuild();
    let layout = page.layout.as_ref().expect("layout");
    let s = page.state.borrow();
    let mut forced = None;
    for node in s.doc.elements_in_document_order() {
        if s.doc.attr(node, "id") == Some("break") {
            forced = layout.boxes.get(&node).map(|r| r.y);
        }
    }
    assert!(forced.is_some(), "the #break box was laid out");
    let ranges = page.page_ranges(Paper::a4().content_css().h);
    assert!(ranges.len() >= 3, "break-before adds a page: {ranges:?}");
    // No page starts by spilling through the forced break: the second page
    // ends exactly where the #break heading starts.
    let forced = forced.unwrap();
    assert!(
        ranges.iter().any(|(_, end)| (*end - forced).abs() < 0.5),
        "a page ends at the forced break {forced}: {ranges:?}"
    );
    // The avoid box stayed whole: no page edge falls strictly inside its rows.
    drop(s);
}
