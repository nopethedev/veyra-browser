//! Outermost `<svg>` sizing, checked against Chromium: inline SVG is an
//! atomic inline, its `width`/`height` attributes are both presentation
//! hints and intrinsic size, and its `viewBox` supplies the ratio when an
//! attribute is missing.

use veyra_engine::{LoadOptions, Page};

fn page_with(html: &str) -> Page {
    let dir = std::env::temp_dir().join(format!("veyra-svg-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("p{}.html", html.len()));
    std::fs::write(&path, html).unwrap();
    let mut page = Page::load(&format!("file://{}", path.display()), LoadOptions::default());
    page.pump();
    page
}

#[test]
fn inline_svg_sizes_match_chromium() {
    let mut page = page_with(
        r#"<!doctype html><body style="margin:0"><div style="width:500px">
        <svg id=a height="46" viewBox="0 0 272 92" width="272"></svg>
        <svg id=b style="width:auto" height="46" viewBox="0 0 272 92" width="272"></svg>
        <svg id=c style="height:auto" height="46" viewBox="0 0 272 92" width="272"></svg>
        <svg id=d style="width:auto;height:auto" height="46" viewBox="0 0 272 92" width="272"></svg>
        <svg id=e style="width:auto" height="46" width="272"></svg>
        <svg id=f style="max-height:20px" height="46" viewBox="0 0 272 92" width="272"></svg>
        <svg id=g style="width:auto;max-height:20px" height="92" viewBox="0 0 272 92" width="272"></svg>
        <svg id=h viewBox="0 0 272 92"></svg>
        <svg id=i style="width:100px" viewBox="0 0 272 92"></svg>
        <svg id=j style="height:30px" viewBox="0 0 272 92"></svg>
        <svg id=k style="width:50%" height="46" viewBox="0 0 272 92" width="272"></svg>
        <svg id=l width="100%" height="40" viewBox="0 0 272 92"></svg>
        </div>"#,
    );
    let value = page
        .js
        .eval_script(
            "'abcdefghijkl'.split('').map(function (id) { var b = document.getElementById(id).getBoundingClientRect();\
             return id + ':' + Math.round(b.width) + 'x' + Math.round(b.height) }).join(' ')",
        )
        .unwrap();
    assert_eq!(
        page.js.to_string(&value).unwrap(),
        "a:272x46 b:272x46 c:272x46 d:272x46 e:272x46 f:272x20 g:59x20 h:500x169 i:100x34 j:89x30 k:250x46 l:500x40"
    );
}
