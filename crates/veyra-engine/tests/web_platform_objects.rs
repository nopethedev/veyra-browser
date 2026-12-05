//! Interface objects, prototypes and primitive wrappers behave like a
//! browser's: what feature detection, polyfills and analytics wrappers
//! rely on.

use veyra_engine::{LoadOptions, Page};

fn page_with(html: &str) -> Page {
    let dir = std::env::temp_dir().join(format!("veyra-platform-{}", std::process::id()));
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
fn collections_are_node_lists_and_html_collections() {
    let mut page = page_with(r#"<!doctype html><div class="a b" id=x name=n></div><div class="a"></div><p class="md:flex"></p>"#);
    assert_eq!(
        eval(
            &mut page,
            r#"var q = document.querySelectorAll('div'), c = document.body.children;
            [q instanceof NodeList, c instanceof HTMLCollection, q.item(1) === q[1], q.item(9), c.namedItem('x') === q[0],
             c.namedItem('n') === q[0], document.getElementsByTagName('head').item(0) === document.head,
             document.getElementsByClassName('a b').length, document.getElementsByClassName('a').length,
             document.getElementsByClassName('md:flex').length, Array.isArray(q), q.map(function (d) { return d.className }).join('|'),
             Object.prototype.toString.call(q)].join()"#
        ),
        "true,true,true,,true,true,true,1,2,1,true,a b|a,[object NodeList]"
    );
}

#[test]
fn constructors_have_prototypes_and_instances_inherit() {
    let mut page = page_with("<!doctype html><p>x</p>");
    assert_eq!(
        eval(
            &mut page,
            r#"var u = new URL('https://a.test/p?q=1');
            var mo = new MutationObserver(function () {});
            [u instanceof URL, 'searchParams' in URL.prototype, u.searchParams.get('q'), String(u),
             mo instanceof MutationObserver, typeof MutationObserver.prototype, typeof PerformanceObserver.prototype,
             new Image() instanceof HTMLImageElement, Image.prototype === HTMLImageElement.prototype,
             localStorage instanceof Storage, typeof Storage.prototype.setItem, location instanceof Location,
             navigator instanceof Navigator].join()"#
        ),
        "true,true,1,https://a.test/p?q=1,true,object,object,true,true,true,function,true,true"
    );
    // Wrapping Storage.prototype.setItem sees every write.
    assert_eq!(
        eval(
            &mut page,
            r#"var seen = []; var orig = Storage.prototype.setItem;
            Storage.prototype.setItem = function (k, v) { seen.push(k); return orig.call(this, k, v) };
            localStorage.setItem('k1', 'v'); sessionStorage.setItem('k2', 'w');
            seen.join() + ':' + localStorage.getItem('k1') + ':' + localStorage.length"#
        ),
        "k1,k2:v:1"
    );
}

#[test]
fn symbols_and_bigints_have_prototypes() {
    let mut page = page_with("<!doctype html><p>x</p>");
    assert_eq!(
        eval(
            &mut page,
            r#"var s = Symbol('desc');
            [s.toString(), s.description, Symbol.iterator.description, Symbol.for('k').description,
             typeof Symbol.prototype, (255n).toString(16), (-5n).toString(2), typeof BigInt.prototype,
             Object.prototype.toString.call(10n), String(Symbol('z'))].join('|')"#
        ),
        "Symbol(desc)|desc|Symbol.iterator|k|object|ff|-101|object|[object BigInt]|Symbol(z)"
    );
    assert_eq!(
        eval(
            &mut page,
            r#"function Even() {} Object.defineProperty(Even, Symbol.hasInstance, { value: function (n) { return n % 2 === 0 } });
            [2 instanceof Even, 3 instanceof Even, new AggregateError([1, 2], 'm').errors.length,
             new AggregateError([]) instanceof Error].join()"#
        ),
        "true,false,2,true"
    );
}

#[test]
fn iteration_is_lazy_and_closes_iterators() {
    let mut page = page_with("<!doctype html><p>x</p>");
    assert_eq!(
        eval(
            &mut page,
            r#"function counter() {
              var st = { closed: false, pulls: 0 };
              var it = { next: function () { st.pulls++; if (st.pulls > 50) throw new Error('drained'); return { done: false, value: st.pulls } },
                         'return': function () { st.closed = true; return {} } };
              it[Symbol.iterator] = function () { return this };
              return [it, st];
            }
            var out = [];
            var p = counter(); for (var x of p[0]) break; out.push('break:' + p[1].closed + p[1].pulls);
            p = counter(); var [a, b] = p[0]; out.push('let:' + a + b + p[1].closed);
            p = counter(); var c, d; [c, d] = p[0]; out.push('assign:' + c + d + p[1].closed);
            p = counter(); try { for (var y of p[0]) throw 1 } catch (e) {} out.push('throw:' + p[1].closed);
            function* nat() { var i = 0; while (true) yield i++; }
            var ns = []; for (var n of nat()) { if (n > 3) break; ns.push(n) } out.push('gen:' + ns.join(''));
            function* evens() { for (var i = 0;; i += 2) yield i; }
            var g = evens(); out.push('next:' + g.next().value + g.next().value + g.next().value);
            var log = []; function* fin() { try { yield 1; yield 2 } finally { log.push('cleanup') } }
            for (var v of fin()) break; out.push('finally:' + log.join());
            var arr = [1], seen = []; for (var e of arr) { seen.push(e); if (arr.length < 3) arr.push(e + 1) } out.push('live:' + seen.join(''));
            var closed = false, once = 0; var bad = { next: function () { return { done: !!once++ } }, 'return': function () { closed = true } };
            bad[Symbol.iterator] = function () { return this };
            try { Array.from(bad, function () { throw 2 }) } catch (e) {} out.push('from:' + closed);
            out.join(' ')"#
        ),
        "break:true1 let:12true assign:12true throw:true gen:0123 next:024 finally:cleanup live:123 from:true"
    );
}

#[test]
fn form_and_table_apis_match_chromium() {
    // Expected values recorded from Chromium on the same page.
    let mut page = page_with(FORMS_PAGE);
    assert_eq!(
        eval(&mut page, "result"),
        "two,1,3,Two words,1,select-one,select-multiple,2,a,2,true,false,One,10,10,true,true,true,true,true,true,1,email,text,true,false,true,true,12,false,1,3,5,0,5,2,1,true,1,1,2,3,2,true,v"
    );
}

const FORMS_PAGE: &str = r##"<!doctype html><body>
<form id=f><label for=e id=le>Email</label><input id=e name=email type=EMAIL required value="bad">
<label id=lw><input id=w name=wrapped></label>
<select id=s name=s><option>One</option><optgroup label=g><option value=two selected> Two  words </option></optgroup><option value=3>Three</option></select>
<select id=m multiple><option selected>a</option><option>b</option><option selected>c</option></select>
<textarea id=t name=t>hello</textarea><input id=n type=number min=5 max=10 value=12><input type=bogus id=bog>
<button id=b>Go</button><input id=h type=hidden name=h></form><input id=outside form=f name=o>
<table id=tb><thead><tr><th>h</th></tr></thead><tbody><tr><td>a</td><td id=c2>b</td></tr></tbody></table>
<script>
var r=[]; function $(i){return document.getElementById(i)}
var s=$('s'), m=$('m'), f=$('f');
r.push(s.value, s.selectedIndex, s.options.length, s.options[1].text, s.options[1].index, s.type, m.type, m.selectedOptions.length, m.value);
s.value='3'; r.push(s.selectedIndex, s.options[2].selected, s.options[1].selected);
s.selectedIndex=0; r.push(s.value);
r.push(f.elements.length, f.length, f.elements.email===$('e'), f.elements.o===$('outside'), $('outside').form===f, $('b').form===f);
r.push($('le').control===$('e'), $('lw').control===$('w'), $('e').labels.length, $('e').type, $('bog').type);
r.push($('e').validity.typeMismatch, $('e').checkValidity(), $('e').validationMessage.length>0, $('n').validity.rangeOverflow, $('n').valueAsNumber, f.checkValidity());
var t=$('t'); t.setSelectionRange(1,3); r.push(t.selectionStart, t.selectionEnd, t.textLength); t.select(); r.push(t.selectionStart, t.selectionEnd);
var tb=$('tb'); r.push(tb.rows.length, tb.tBodies.length, !!tb.tHead, $('c2').cellIndex, tb.rows[1].rowIndex, tb.rows[1].cells.length);
var nr=tb.insertRow(); nr.insertCell().textContent='x'; r.push(tb.rows.length, tb.tBodies[0].rows.length);
r.push(document.createElement('link').relList.supports('modulepreload'), new Option('T','v').value);
window.result=r.join(',');
</script>
"##;
