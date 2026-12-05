//! Script elements inserted by page code follow HTML's "prepare the script
//! element": inline classic scripts run synchronously inside the inserting
//! call, scripts parsed by `innerHTML` never run, and an empty connected
//! script runs once it gets text. `innerHTML` on a `<script>` keeps the
//! markup as text (the fragment parser starts in script data state).

use veyra_engine::{LoadOptions, Page};

fn page_with(html: &str) -> Page {
    let dir = std::env::temp_dir().join(format!("veyra-scripts-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("p{}.html", html.len()));
    std::fs::write(&path, html).unwrap();
    let mut page = Page::load(&format!("file://{}", path.display()), LoadOptions::default());
    page.pump();
    page
}

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("script failed");
    page.js.to_string(&value).expect("result is a string")
}

#[test]
fn inserted_inline_scripts_run_synchronously() {
    let mut page = page_with(
        r#"<!doctype html><body><script>
        var log = [];
        var s = document.createElement('script');
        s.innerHTML = 'for (var r = 0; r < 3; r++) {} log.push("a" + r + (document.currentScript === s));';
        document.head.appendChild(s); log.push('after-a');
        var w = document.createElement('div');
        w.innerHTML = '<script>log.push("never")<\/script>';
        document.body.appendChild(w); log.push('after-inner');
        var e = document.createElement('script');
        document.body.appendChild(e); e.textContent = 'log.push("late")';
        var t = document.createElement('script'); t.text = 'log.push("text")'; document.body.appendChild(t);
        var outer = document.createElement('div'); var n = document.createElement('script');
        n.appendChild(document.createTextNode('log.push("nested")')); outer.appendChild(n);
        document.body.appendChild(outer);
        var bad = document.createElement('script'); bad.textContent = 'throw new Error("x")';
        document.body.appendChild(bad); log.push('after-bad');
        window.result = log.join(',');
        </script>"#,
    );
    assert_eq!(
        eval(&mut page, "result"),
        "a3true,after-a,after-inner,late,text,nested,after-bad"
    );
    assert_eq!(eval(&mut page, "s.innerHTML"), r#"for (var r = 0; r < 3; r++) {} log.push("a" + r + (document.currentScript === s));"#);
    assert!(page.errors.iter().any(|e| e.contains("Error: x")), "{:?}", page.errors);
}

#[test]
fn reflected_attributes_follow_html() {
    let mut page = page_with(
        r#"<!doctype html><form id=f method=POST><input id=i maxlength=5 size=-3><button id=b type=weird></button></form>
        <table><tr><td id=c colspan=0 rowspan=70000></td></tr></table><script async id=sc></script>"#,
    );
    let got = eval(
        &mut page,
        r#"(function(){ function g(i){return document.getElementById(i)}
            var s = document.createElement('script');
            return [g('f').method, g('i').maxLength, g('i').size, g('b').type, g('c').colSpan, g('c').rowSpan,
                    g('sc').async, s.async, document.createElement('label').htmlFor === ''].join(); })()"#,
    );
    assert_eq!(got, "post,5,20,submit,1,65534,true,true,true");
}
