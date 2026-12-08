//! Inspector acceptance: picker -> selection -> live tree, computed box model
//! and cascade winners, `$0` in the isolated console, and viewport resize.

use std::path::{Path, PathBuf};

use veyra_common::{Point, Size};
use veyra_engine::{dock_height, DevPanel, LoadOptions, Page};

fn fixture() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inspector.html");
    format!("file://{}", path.display())
}

fn open(viewport: Size) -> Page {
    let mut page = Page::load(
        &fixture(),
        LoadOptions { viewport, ..LoadOptions::default() },
    );
    page.pump();
    page
}

fn find_box(page: &mut Page) -> veyra_dom::NodeId {
    // The card is below the body margin: probe until the picker sees #box.
    for y in (0..300).step_by(4) {
        for x in [20.0, 60.0, 120.0] {
            if let Some(node) = page.devtools_pick(x, y as f32) {
                let label = page
                    .state
                    .borrow()
                    .doc
                    .attr(node, "id")
                    .map(str::to_string)
                    .unwrap_or_default();
                if label == "box" {
                    return node;
                }
            }
        }
    }
    panic!("the picker never reached #box");
}

#[test]
fn picker_selects_the_live_node_with_its_real_box_and_cascade_winner() {
    let mut page = open(Size::new(800.0, 600.0));
    let node = find_box(&mut page);
    let mut panel = DevPanel::new();
    panel.set_open(&page, true);
    panel.select(&page, node);

    let rows = panel.rows(&page);
    let row = rows.iter().find(|r| r.id == node).expect("selected node is in the tree");
    assert!(row.label.contains("#box"), "{}", row.label);
    assert!(row.label.contains(".card"), "{}", row.label);

    let selection = page.devtools_selection(node).expect("selection");
    let b = selection.box_model.expect("laid-out box");
    assert!((b.content.w - 300.0).abs() < 0.6, "content {}", b.content.w);
    assert!((b.padding_widths[0] - 10.0).abs() < 0.1);
    assert!((b.border_widths[1] - 2.0).abs() < 0.1);
    assert!((b.margin_widths[0] - 8.0).abs() < 0.1);
    assert!(
        selection.styles.iter().any(|(n, v)| n == "color" && v == "#0a141e"),
        "{:?}",
        selection.styles
    );
    let width = selection
        .matched
        .iter()
        .find(|m| m.property == "width")
        .expect("width has a winner");
    assert_eq!(width.value, "300px");
    assert_eq!(width.selector, ".card");
    assert_eq!(width.origin, veyra_css::Origin::Author);
}

#[test]
fn tree_is_rebuilt_from_the_live_document_after_a_mutation() {
    let mut page = open(Size::new(800.0, 600.0));
    let mut panel = DevPanel::new();
    panel.set_open(&page, true);
    page.run_js("window.addItem()").expect("mutation runs");
    page.pump();
    let rows = panel.rows(&page);
    let late = rows
        .iter()
        .find(|r| r.label.contains("#late"))
        .expect("new node appears without rebuilding a shadow tree");
    assert_eq!(late.label, "<div#late>");
}

#[test]
fn console_binds_dollar_zero_and_never_leaks_it_to_the_page() {
    let mut page = open(Size::new(800.0, 600.0));
    let node = find_box(&mut page);
    let tag = page.devtools_eval("$0.tagName", Some(node));
    assert!(tag.ok, "{}", tag.text);
    assert_eq!(tag.text, "\"DIV\"");
    let id = page.devtools_eval("$0.id", Some(node));
    assert_eq!(id.text, "\"box\"");
    assert_eq!(id.kind, "string");

    let number = page.devtools_eval("1 + 1", Some(node));
    assert_eq!(number.text, "2");
    let undefined = page.devtools_eval("undefined", None);
    assert_eq!(undefined.text, "undefined");
    let null = page.devtools_eval("null", None);
    assert_eq!(null.text, "null");
    let object = page.devtools_eval("({a: 1, b: 'x'})", None);
    assert_eq!(object.text, "{a: 1, b: \"x\"}");
    let array = page.devtools_eval("[1, 'two', null]", None);
    assert_eq!(array.text, "Array(3) [1, \"two\", null]");

    let missing = page.devtools_eval("notDefinedAnywhere", None);
    assert!(!missing.ok);
    assert!(missing.text.contains("ReferenceError"), "{}", missing.text);

    let page_sees = page.run_js("typeof $0").expect("page eval");
    assert_eq!(page_sees, "undefined");
}

#[test]
fn shrinking_the_viewport_relayouts_and_clamps_scroll() {
    let mut page = open(Size::new(800.0, 600.0));
    page.run_js("for (let i = 0; i < 40; i++) { document.body.appendChild(document.createElement('p')).textContent = 'row ' + i; }")
        .expect("tall body");
    page.pump();
    page.set_scroll(Point::new(0.0, 300.0));
    assert_eq!(page.scroll().y, 300.0);

    page.resize(Size::new(800.0, 300.0));
    assert_eq!(page.viewport.h, 300.0);
    assert_eq!(page.run_js("String(window.innerHeight)").unwrap(), "300");
    assert!(page.scroll().y <= page.max_scroll().y);
    assert_eq!(page.scroll().y, 300.0, "scroll stays valid when content still overflows");

    // The layout really reflowed: a 20px paragraph row still starts where the
    // shorter viewport put it.
    assert!(page.content_size().h > 800.0);
}

#[test]
fn dock_height_is_full_height_on_phones_and_clamped_on_desktop() {
    assert_eq!(dock_height(390.0, 800.0, 64.0, 260.0), 736.0);
    assert_eq!(dock_height(1200.0, 800.0, 100.0, 260.0), 260.0);
    assert_eq!(dock_height(1200.0, 800.0, 100.0, 50.0), 140.0);
    assert_eq!(dock_height(1200.0, 800.0, 100.0, 900.0), 580.0);
}

#[test]
fn panel_paints_its_tree_styles_and_console() {
    use veyra_common::Rect;
    use veyra_paint::Canvas;

    let mut page = open(Size::new(800.0, 600.0));
    let node = find_box(&mut page);
    let mut panel = DevPanel::new();
    panel.set_open(&page, true);
    panel.select(&page, node);
    let fonts = page.fonts.clone();
    let mut canvas = Canvas::new(800, 320);
    panel.paint(&mut page, &mut canvas, &fonts, Rect::new(0.0, 0.0, 800.0, 320.0));
    if std::env::var_os("VEYRA_SAVE_DEVTOOLS").is_some() {
        std::fs::write("/tmp/veyra-dev-dom.png", canvas.to_png()).unwrap();
    }
    let painted = canvas
        .pixels
        .chunks_exact(4)
        .filter(|p| p[0] > 60 || p[1] > 60 || p[2] > 60)
        .count();
    assert!(painted > 800, "panel painted only {painted} lit pixels");

    panel.tab = veyra_engine::DevTab::Styles;
    panel.paint(&mut page, &mut canvas, &fonts, Rect::new(0.0, 0.0, 800.0, 320.0));
    if std::env::var_os("VEYRA_SAVE_DEVTOOLS").is_some() {
        std::fs::write("/tmp/veyra-dev-styles.png", canvas.to_png()).unwrap();
    }
    panel.tab = veyra_engine::DevTab::Console;
    panel.console_input = "$0.id".into();
    panel.submit_console(&mut page);
    assert!(panel.log.last().map(|e| e.output.as_str()) == Some("\"box\""));
    panel.paint(&mut page, &mut canvas, &fonts, Rect::new(0.0, 0.0, 800.0, 320.0));

    if std::env::var_os("VEYRA_SAVE_DEVTOOLS").is_some() {
        std::fs::write("/tmp/veyra-devtools.png", canvas.to_png()).unwrap();
    }
}
