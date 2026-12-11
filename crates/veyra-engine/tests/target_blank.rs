//! A link with `target="_blank"` asks the shell for a second window and leaves
//! the document where it is; every other link navigates in place.

use veyra_engine::{LoadOptions, Page};

fn page_with(html: &str) -> Page {
    let dir = std::env::temp_dir().join(format!("veyra-blank-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("p{}.html", html.len()));
    std::fs::write(&path, html).unwrap();
    let mut page = Page::load(&format!("file://{}", path.display()), LoadOptions::default());
    page.pump();
    page.paint();
    page
}

fn click(page: &mut Page, id: &str) -> Option<String> {
    let script = format!(
        "(function(){{var r=document.getElementById('{id}').getBoundingClientRect();return (r.x+r.width/2)+','+(r.y+r.height/2)}})()"
    );
    let value = page.js.eval_script(&script).expect("rect");
    let point = page.js.to_string(&value).unwrap();
    let (x, y) = point.split_once(',').unwrap();
    // `handle_click` reports the navigation it caused and takes it from the
    // document state, so its return value is what the shell would follow.
    let nav = page.handle_click(x.parse().unwrap(), y.parse().unwrap());
    page.pump();
    nav.map(|url| url.to_string())
}

#[test]
fn a_blank_link_asks_for_a_window_and_does_not_navigate_the_document() {
    let mut page = page_with(
        "<p><a id='w' href='/next' target='_blank'>a window</a></p>\
         <p><a id='s' href='/same'>in place</a></p>",
    );
    let nav = click(&mut page, "w");
    let asked = page.take_new_window().expect("the click asked for a window");
    assert!(asked.to_string().ends_with("/next"), "{asked}");
    assert_eq!(nav, None, "the document did not move");
    assert_eq!(page.take_navigation(), None, "the document did not move");
    assert_eq!(page.take_new_window(), None, "the request is taken once");

    let nav = click(&mut page, "s").expect("the plain link navigates in place");
    assert!(nav.ends_with("/same"), "{nav}");
    assert_eq!(page.take_new_window(), None, "a plain link asks for no window");
}
