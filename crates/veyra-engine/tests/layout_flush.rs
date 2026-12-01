//! Geometry reads flush style and layout the way a browser does.
//!
//! A page that inserts a node (or a `<style>` sheet) and immediately measures
//! it must see the new box: browsers lay out on `getBoundingClientRect`,
//! `offsetWidth` and friends instead of waiting for the next paint. Veyra used
//! to answer from the boxes of the last paint pass, so every script that sized
//! itself measured zero, and a sheet inserted before a read had no effect.

use veyra_engine::{LoadOptions, Page};

fn page() -> Page {
    Page::load("veyra://newtab", LoadOptions::default())
}

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("script result is a string")
}

#[test]
fn inserted_element_reports_its_box_before_the_next_paint() {
    let mut page = page();
    let out = eval(
        &mut page,
        r#"
        (function () {
            const host = document.createElement('div');
            document.body.appendChild(host);
            const box = document.createElement('div');
            box.style.cssText = 'width:300px;height:40px';
            host.appendChild(box);
            const r = box.getBoundingClientRect();
            return JSON.stringify([r.width, r.height, box.offsetWidth, box.offsetHeight]);
        })();
        "#,
    );
    assert_eq!(out, "[300,40,300,40]");
}

#[test]
fn inserted_stylesheet_applies_before_the_next_geometry_read() {
    let mut page = page();
    let out = eval(
        &mut page,
        r#"
        (function () {
            const box = document.createElement('div');
            box.style.display = 'inline-block';
            document.body.appendChild(box);
            // Laid out once with no rule matching it yet.
            const before = box.getBoundingClientRect().width;
            const sheet = document.createElement('style');
            sheet.textContent = '.sized{width:123px;height:45px}';
            document.head.appendChild(sheet);
            box.className = 'sized';
            const r = box.getBoundingClientRect();
            return JSON.stringify([before, r.width, r.height, box.offsetWidth, getComputedStyle(box).width]);
        })();
        "#,
    );
    assert_eq!(out, r#"[0,123,45,123,"123px"]"#);
}

#[test]
fn edited_stylesheet_applies_before_the_next_geometry_read() {
    let mut page = page();
    let out = eval(
        &mut page,
        r#"
        (function () {
            const sheet = document.createElement('style');
            sheet.textContent = '.sized{width:123px;height:45px}';
            document.head.appendChild(sheet);
            const box = document.createElement('div');
            box.className = 'sized';
            document.body.appendChild(box);
            const first = box.getBoundingClientRect().width;
            // Editing the rule through its text node is a mutation of the text,
            // not of the `<style>` element itself.
            sheet.firstChild.data = '.sized{width:210px;height:12px}';
            const second = box.getBoundingClientRect();
            return JSON.stringify([first, second.width, second.height]);
        })();
        "#,
    );
    assert_eq!(out, "[123,210,12]");
}

#[test]
fn changing_a_box_reflows_the_siblings_below_it() {
    let mut page = page();
    let out = eval(
        &mut page,
        r#"
        (function () {
            document.body.innerHTML = '<div id="a" style="height:20px"></div><div id="b" style="height:10px"></div>';
            const a = document.getElementById('a');
            const b = document.getElementById('b');
            const y0 = b.getBoundingClientRect().y;
            a.style.height = '80px';
            const y1 = b.getBoundingClientRect().y;
            return JSON.stringify([y1 - y0]);
        })();
        "#,
    );
    assert_eq!(out, "[60]");
}

#[test]
fn removing_a_box_reflows_before_the_next_read() {
    let mut page = page();
    let out = eval(
        &mut page,
        r#"
        (function () {
            document.body.innerHTML = '<div id="a" style="height:30px"></div><div id="b" style="height:10px"></div>';
            const b = document.getElementById('b');
            const y0 = b.getBoundingClientRect().y;
            document.getElementById('a').remove();
            const y1 = b.getBoundingClientRect().y;
            return JSON.stringify([y0 - y1]);
        })();
        "#,
    );
    assert_eq!(out, "[30]");
}

#[test]
fn a_second_read_does_not_lay_out_again() {
    // The flush is keyed on the document and the styles it was built from, so
    // repeated reads of an unchanged page return the same boxes.
    let mut page = page();
    let out = eval(
        &mut page,
        r#"
        (function () {
            const box = document.createElement('div');
            box.style.cssText = 'width:100px;height:10px';
            document.body.appendChild(box);
            const first = box.getBoundingClientRect();
            const second = box.getBoundingClientRect();
            return JSON.stringify([first.width === second.width, first.height === second.height, first.y === second.y]);
        })();
        "#,
    );
    assert_eq!(out, "[true,true,true]");
}
