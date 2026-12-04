//! Typing into form fields: focus on click, a caret the keys move, real
//! keyboard and input events, and Enter submitting the field's form.

use veyra_engine::{KeyInput, LoadOptions, Page};

fn page_with(html: &str) -> Page {
    let dir = std::env::temp_dir().join(format!("veyra-edit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("p{}.html", html.len()));
    std::fs::write(&path, html).unwrap();
    let mut page = Page::load(&format!("file://{}", path.display()), LoadOptions::default());
    page.pump();
    page.paint();
    page
}

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("result is a string")
}

fn key(page: &mut Page, k: &str, ctrl: bool, shift: bool) -> Option<String> {
    page.handle_key_input(&KeyInput { key: k.into(), code: k.into(), ctrl, shift, ..KeyInput::default() })
}

fn click_center(page: &mut Page, id: &str) {
    let r = eval(page, &format!("(function(){{var r=document.getElementById('{id}').getBoundingClientRect();return (r.x+r.width-3)+','+(r.y+r.height/2)}})()"));
    let (x, y) = r.split_once(',').unwrap();
    page.handle_click(x.parse().unwrap(), y.parse().unwrap());
}

#[test]
fn click_focuses_and_keys_edit_with_a_caret() {
    let mut page = page_with(
        r#"<!doctype html><body><input id=q style="width:300px">
        <script>
          window.log = [];
          const q = document.getElementById('q');
          q.addEventListener('keydown', e => log.push('down:' + e.key + (e.ctrlKey ? '+ctrl' : '') + ':' + e.keyCode));
          q.addEventListener('input', e => log.push('input:' + e.inputType));
          q.addEventListener('focus', () => log.push('focus'));
        </script></body>"#,
    );
    click_center(&mut page, "q");
    assert_eq!(eval(&mut page, "document.activeElement && document.activeElement.id"), "q");
    page.handle_text_input("hello world");
    key(&mut page, "Backspace", true, false);
    page.handle_text_input("there");
    key(&mut page, "Home", false, false);
    page.handle_text_input(">");
    key(&mut page, "End", false, false);
    key(&mut page, "ArrowLeft", false, true);
    key(&mut page, "ArrowLeft", false, true);
    let copied = key(&mut page, "c", true, false);
    assert_eq!(copied.as_deref(), Some("re"));
    key(&mut page, "Backspace", false, false);
    assert_eq!(eval(&mut page, "document.getElementById('q').value"), ">hello the");
    let log = eval(&mut page, "log.join(' ')");
    assert!(log.starts_with("focus down:h:72 input:insertText"), "{log}");
    assert!(log.contains("down:Backspace+ctrl:8 input:deleteContentBackward"), "{log}");
    assert_eq!(page.focused_caret().map(|(_, c, a)| (c, a)), Some((10, 10)));
}

#[test]
fn enter_submits_a_get_form() {
    let mut page = page_with(
        r#"<!doctype html><body><form action="https://example.com/search">
          <input id=q name=q><input type=hidden name=hl value=en>
          <input type=checkbox name=safe value=1 checked><input type=checkbox name=off value=1>
        </form></body>"#,
    );
    click_center(&mut page, "q");
    page.handle_text_input("rust & co");
    key(&mut page, "Enter", false, false);
    let nav = page.take_navigation().map(|u| u.to_string());
    assert_eq!(nav.as_deref(), Some("https://example.com/search?q=rust+%26+co&hl=en&safe=1"));
}

#[test]
fn prevent_default_cancels_typing_and_link_navigation() {
    let mut page = page_with(
        r#"<!doctype html><body><input id=q><a id=l href="https://example.com/">x</a>
        <script>
          document.getElementById('q').addEventListener('keydown', e => { if (e.key === 'x') e.preventDefault(); });
          document.getElementById('l').addEventListener('click', e => e.preventDefault());
        </script></body>"#,
    );
    click_center(&mut page, "q");
    page.handle_text_input("axb");
    assert_eq!(eval(&mut page, "document.getElementById('q').value"), "ab");
    click_center(&mut page, "l");
    assert!(page.take_navigation().is_none());
}
