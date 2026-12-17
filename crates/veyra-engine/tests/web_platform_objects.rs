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
fn idle_callbacks_are_the_same_function_and_get_a_deadline() {
    let mut page = page_with("<!doctype html><p>x</p>");
    // A global function must be the same value through the identifier and
    // through `window`; the identifier path used to be a different function
    // that scheduled the callback with no deadline at all.
    assert_eq!(
        eval(&mut page, "window.requestIdleCallback === requestIdleCallback"),
        "true"
    );
    eval(
        &mut page,
        "requestIdleCallback(function (d) { window.__idle = d && typeof d.timeRemaining === 'function' ? 'ok' : 'missing'; });",
    );
    page.run_event_loop_for(100);
    assert_eq!(eval(&mut page, "window.__idle"), "ok");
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

#[test]
fn proxies_honour_their_traps() {
    // Expected values recorded from Chromium on the same page.
    let mut page = page_with(PROXY_PAGE);
    assert_eq!(
        eval(&mut page, "result"),
        r#"["b"] | 2 | true | false | {"b":"2"} | [["b","2"]] | true | {"b":"2"} | b | ["x","y"] | true | true | false | function | 30 | 2 | 3 | true | ITER,ITER | ["1","b","a","Symbol(Symbol.iterator)"] | color: red; margin-top: 3px;"#
    );
}

#[test]
fn computed_background_layers_are_inspectable() {
    let mut page = page_with(
        r#"<!doctype html><style>
        .layers { background: url("https://example.test/tri.svg"), linear-gradient(90deg, red, blue) no-repeat; background-size: 10px; }
        </style><div class=layers></div><div id=plain></div>"#,
    );
    let expected = r#"url("https://example.test/tri.svg"), linear-gradient(90deg, rgb(255, 0, 0), rgb(0, 0, 255)) | url("https://example.test/tri.svg"), linear-gradient(90deg, rgb(255, 0, 0), rgb(0, 0, 255)) | 10px auto, 10px auto | repeat, no-repeat | none | auto | repeat"#;
    assert_eq!(
        eval(
            &mut page,
            r#"var a = getComputedStyle(document.querySelector('.layers')), b = getComputedStyle(document.getElementById('plain'));
            [a.backgroundImage, a.getPropertyValue('background-image'), a.backgroundSize,
             a.backgroundRepeat, b.backgroundImage, b.backgroundSize, b.backgroundRepeat].join(' | ')"#
        ),
        expected
    );
}

#[test]
fn two_keyword_background_repeat_serializes_like_chromium() {
    let mut page = page_with(
        r#"<!doctype html><style>
        .x { background-repeat: repeat no-repeat; }
        .y { background-repeat: no-repeat repeat; }
        </style><div class=x></div><div class=y></div>"#,
    );
    assert_eq!(
        eval(
            &mut page,
            r#"var a = getComputedStyle(document.querySelector('.x')), b = getComputedStyle(document.querySelector('.y'));
            [a.backgroundRepeat, b.backgroundRepeat].join(' | ')"#
        ),
        "repeat-x | repeat-y"
    );
}

#[test]
fn dataset_is_live_and_inline_styles_keep_their_values() {
    let mut page = page_with(DATASET_PAGE);
    assert_eq!(
        eval(&mut page, "result"),
        r#"1 | ["fooBar","x"] | true | false | true | open | true | false | {"fooBar":"1","state":"open"} | {"fooBar":"1","state":"open"} | undefined | fooBar,state | background-image: url("data:image/png;base64,AAA="); color: red; display: none !important; | none | important | url("data:image/png;base64,AAA=")"#
    );
    assert_eq!(
        eval(
            &mut page,
            r#"var h = new Headers({ 'X-B': '1', a: '2' }); h.append('x-b', '3');
            JSON.stringify([Array.from(h), h.get('x-b'), h instanceof Headers, typeof h.entries().next])"#
        ),
        r#"[[["a","2"],["x-b","1, 3"]],"1, 3",true,"function"]"#
    );
}

const PROXY_PAGE: &str = r##"<!doctype html><body><script>
var r=[];
var store={a:"1"};
var p=new Proxy({}, {get:function(t,k){return typeof k==="string"&&k in store?store[k]:t[k]}, set:function(t,k,v){store[k]=String(v); return true}, has:function(t,k){return k in store}, deleteProperty:function(t,k){delete store[k]; return true}, ownKeys:function(){return Object.keys(store)}, getOwnPropertyDescriptor:function(t,k){return k in store?{value:store[k],writable:true,enumerable:true,configurable:true}:undefined}});
p.b=2; delete p.a;
r.push(JSON.stringify(Object.keys(p)), p.b, "b" in p, "a" in p, JSON.stringify(p), JSON.stringify(Object.entries(p)), p.hasOwnProperty("b"), JSON.stringify({...p}));
var keys=[]; for (var k in p) keys.push(k); r.push(keys.join());
var t={x:1}; var plain=new Proxy(t,{}); t.y=2; r.push(JSON.stringify(Object.keys(plain)), "y" in plain, delete plain.x, "x" in t);
var calls=[]; var fp=new Proxy(function(a,b){return a+b}, {apply:function(f,th,args){calls.push(args.length); return f.apply(th,args)*10}});
r.push(typeof fp, fp(1,2), calls.join());
function C(v){this.v=v} var cp=new Proxy(C,{}); r.push(new cp(3).v, new cp(4) instanceof C);
var track=[]; var reactive=new Proxy({n:1,m:2},{get:function(t,k,rc){if(typeof k==="string")track.push(k); return Reflect.get(t,k,rc)}, ownKeys:function(t){track.push("ITER"); return Reflect.ownKeys(t)}});
Object.keys(reactive); for (var kk in reactive) {} r.push(track.join());
r.push(JSON.stringify(Reflect.ownKeys({b:1,a:2,1:3,[Symbol.iterator]:0}).map(String)));
var st=document.createElement("div"); Object.assign(st.style,{color:"red",marginTop:"3px"}); r.push(st.getAttribute("style"));
window.result=r.join(" | ");
</script>
"##;
const DATASET_PAGE: &str = r##"<!doctype html><body><div id=d data-foo-bar="1" data-x="y"></div><script>
var d=document.getElementById('d'), r=[];
r.push(d.dataset.fooBar, JSON.stringify(Object.keys(d.dataset)), 'x' in d.dataset, 'nope' in d.dataset, d.dataset === d.dataset);
d.dataset.state='open'; r.push(d.getAttribute('data-state'), d.matches('[data-state=open]'));
delete d.dataset.x; r.push(d.hasAttribute('data-x'), JSON.stringify(Object.assign({}, d.dataset)), JSON.stringify(d.dataset), String(d.dataset.missing));
var ks=[]; for (var k in d.dataset) ks.push(k); r.push(ks.join());
var s=document.createElement('div'); s.style.backgroundImage='url("data:image/png;base64,AAA=")'; s.style.color='red'; s.style.setProperty('display','none','important');
r.push(s.getAttribute('style'), s.style.getPropertyValue('display'), s.style.getPropertyPriority('display'), s.style.backgroundImage);
window.result=r.join(' | ');
</script>
"##;

#[test]
fn svg_and_doctype_nodes_have_their_interfaces() {
    let mut page = page_with(SVG_PROTO_PAGE);
    assert_eq!(
        eval(&mut page, "result"),
        "true,true,false,true,true,true,true,false,true,true,true,false,true,true,[object SVGPathElement],true,html,10,TypeError"
    );
    assert_eq!(eval(&mut page, "String(document.createElement('div') instanceof HTMLDivElement)"), "true");
}

const SVG_PROTO_PAGE: &str = r##"<!doctype html><body><svg id=s><g id=g><path id=p d="M0 0"/></g><a id=sa></a><foreignObject><div id=fd></div></foreignObject></svg><a id=ha></a>
<script>
var r=[], $=function(i){return document.getElementById(i)};
var np=document.createElementNS('http://www.w3.org/2000/svg','circle');
r.push($('s') instanceof SVGSVGElement, $('s') instanceof SVGElement, $('s') instanceof HTMLElement, $('g') instanceof SVGGElement, $('p') instanceof SVGPathElement, $('p') instanceof SVGGeometryElement, $('p') instanceof SVGGraphicsElement, $('p') instanceof HTMLElement, $('p') instanceof Element, $('sa') instanceof SVGAElement, $('ha') instanceof HTMLAnchorElement, $('ha') instanceof SVGElement, $('fd') instanceof HTMLDivElement, np instanceof SVGCircleElement, Object.prototype.toString.call($('p')));
var dt=document.doctype; r.push(dt instanceof DocumentType, dt && dt.name, dt && dt.nodeType);
try { new SVGPathElement() } catch(e) { r.push(e.name) }
window.result=r.join(',');
</script>
"##;

#[test]
fn template_contents_are_inert_and_separate() {
    // Chromium's values, except `content.ownerDocument` (an inert document
    // there, the page's document here).
    let mut page = page_with(TEMPLATE_PAGE);
    assert_eq!(
        eval(&mut page, "result"),
        r#"[0,2,0,0,1,"<slot name=\"a\"></slot><p class=\"inner\">x<img src=\"nope.png\"></p>",92,true,true,null,2,2,0,2,"<b>1</b><i>2</i>",2,0,false,0]"#
    );
}

const TEMPLATE_PAGE: &str = r##"<!doctype html><body><div id=host><template id=t><slot name=a></slot><p class=inner>x<img src="nope.png"></p></template></div><script>
var t=document.getElementById('t'), r=[];
r.push(t.childNodes.length, t.content.childNodes.length, document.querySelectorAll('slot').length, document.querySelectorAll('.inner').length, t.content.querySelectorAll('.inner').length, t.innerHTML, document.getElementById('host').innerHTML.length, t.content.ownerDocument === document, t.content.firstChild.parentNode === t.content, t.firstChild);
var clone=document.importNode(t.content, true); r.push(clone.childNodes.length, t.content.childNodes.length);
var t2=document.createElement('template'); t2.innerHTML='<b>1</b><i>2</i>'; r.push(t2.childNodes.length, t2.content.childNodes.length, t2.innerHTML);
var c=t.cloneNode(true); r.push(c.content.childNodes.length, c.childNodes.length);
document.body.appendChild(document.createElement('div')).innerHTML='<template><span id=ghost></span></template>'; r.push(!!document.getElementById('ghost'), document.querySelectorAll('#ghost').length);
window.result=JSON.stringify(r);
</script>
"##;

#[test]
fn lexer_regexp_and_with_follow_the_language() {
    let mut page = page_with("<!doctype html><p>x</p>");
    // Unicode white space, a BOM, Other_ID_Start and combining-mark
    // identifiers, and a block comment that is not a line break.
    assert_eq!(
        eval(
            &mut page,
            "eval('\\ufeffvar q1 = 1;\\u00a0var q2 = 2;\\u2028var \\u2118 = 3; var o = {\\u1000\\u103a: 4};'); \
             String((function(){ return /* c */ 5 })() + q1 + q2 + \u{2118} + o['\\u1000\\u103a'])"
        ),
        "15"
    );
    assert_eq!(
        eval(
            &mut page,
            r#"var r = [new RegExp(/a/g, undefined).flags, /(?<y>\d+)-(?<m>\d+)/.exec('2026-12').groups.m,
              '2026-12'.replace(/(?<y>\d+)-(?<m>\d+)/, '$<m>.$<y>'), 'abc'.replace('b', "[$&|$`|$'|$$]"),
              'abcdefghijk'.replace(/(a)(b)(c)(d)(e)(f)(g)(h)(i)(j)(k)/, '$11-$10-$1')];
            try { new RegExp('a', 'n') } catch (e) { r.push(e.name) }
            r.join(' ')"#
        ),
        "g 12 12.2026 a[b|a|c|$]c k-j-a SyntaxError"
    );
    assert_eq!(
        eval(
            &mut page,
            r#"var o = { a: 1, f: function () { return this === o } }, out = [];
            with (o) { out.push(a, f()); a = 2; var inner = 3 }
            with ('abc') { out.push(length, charAt(1)) }
            out.concat([o.a, inner]).join()"#
        ),
        "1,true,3,b,2,3"
    );
    assert_eq!(
        eval(
            &mut page,
            r#"document.body.className = 'x y';
            [typeof [].keys().next, typeof 'ab'[Symbol.iterator]().next, (function () { return [...arguments].length })(1, 2),
             Array.from(new URLSearchParams('a=1&b=2').keys()).join(''), Array.from(document.body.classList.entries()).length].join()"#
        ),
        "function,function,2,ab,2"
    );
}

#[test]
fn builtins_enumerate_sort_and_regexp_like_browsers() {
    let mut page = page_with("<!doctype html><p>sort</p>");
    assert_eq!(
        eval(
            &mut page,
            r#"function F() {} F.prototype.inherited = 1; var o = new F(); o.own = 2; o[Symbol('s')] = 3;
            var keys = []; for (var k in o) keys.push(k);
            var builtin = []; for (var b in [1]) builtin.push(b); for (var e in new Error('x')) builtin.push(e);
            var bad = [5, 1, 4, 2, 3, 9, 0, 8, 7, 6].sort(function () { return Math.random() - 0.5; });
            var re = /a/g; re.lastIndex = 2;
            var d = Object.getOwnPropertyDescriptor(re, 'lastIndex');
            [keys.join(), builtin.join(), Object.keys(F).length, bad.length,
             d.value, d.writable, d.enumerable, typeof RegExp.prototype[Symbol.replace],
             'aXc'.replace({ [Symbol.replace]: function (s) { return 'hooked:' + s; } })].join('|')"#
        ),
        "own,inherited|0|0|10|2|true|false|function|hooked:aXc"
    );
}

#[test]
fn class_list_supports_and_node_is_connected_match_the_spec() {
    let mut page = page_with(r#"<!doctype html><p id=p class="a b">x</p>"#);
    assert_eq!(
        eval(
            &mut page,
            r#"var p = document.getElementById('p'), t = document.createTextNode('t');
            var before = t.isConnected;
            document.body.appendChild(t);
            [p.classList.supports('a'), typeof p.classList.supports, 'isConnected' in Node.prototype,
             before, t.isConnected, p.isConnected, document.isConnected].join()"#
        ),
        "false,function,true,false,true,true,true"
    );
}

#[test]
fn history_location_and_dom_mutation_helpers_follow_the_spec() {
    let mut page = page_with("<!doctype html><style>p { color: red }</style><div id=host></div>");
    assert_eq!(
        eval(
            &mut page,
            r#"var before = location.pathname;
            history.pushState({ s: 1 }, '', '?pushed=1#h');
            var pushed = [location.search, location.hash, history.state.s, history.length];
            history.replaceState(null, '', before);
            var d = document.createElement('section');
            d.innerHTML = '<div class=a><span></span></div>';
            var span = d.querySelector('span');
            var p = document.createElement('div'), a = document.createElement('a');
            p.append(a); a.before('1', document.createElement('i')); a.after('2'); a.replaceWith('r', document.createElement('b'));
            var sheet = document.querySelector('style').sheet;
            var idx = sheet.insertRule('.zz { color: blue }', 0);
            var clone = structuredClone({ m: new Map([[1, { x: 1 }]]), s: new Set([2]), r: /a/g });
            var err; try { structuredClone(function () {}); } catch (e) { err = e.name; }
            [pushed.join(), location.search, history.state, span.closest('.a') === d.firstChild, span.closest('nope'),
             p.innerHTML, idx, sheet.cssRules.length, sheet.cssRules[0].selectorText,
             clone.m.get(1).x, clone.s.has(2), clone.r.flags, err,
             CSS.supports('display', 'grid'), CSS.supports('display', 'nonsense'), CSS.supports('position', 'sticky'),
             typeof console.group, typeof console.time, typeof console.table].join('|')"#
        ),
        "?pushed=1,#h,1,2|||true||1<i></i>r<b></b>2|0|2|.zz|1|true|g|DataCloneError|true|false|true|function|function|function"
    );
}

#[test]
fn css_nesting_applies_to_stylesheets_and_supports_reports_it() {
    let mut page = page_with(
        "<!doctype html><style>body{margin:0}.card{width:200px;padding:10px}.card{& .head{width:40px;height:20px}.body{width:40px;height:30px;border:1px solid #000}&.on .label{width:40px;height:8px}}@media (min-width:100px){.card{&>.wide{width:40px;height:12px}}}</style><div class=\"card on\"><div class=\"head\"></div><div class=\"body\"></div><div class=\"label\"></div><div class=\"wide\"></div></div>"
    );
    assert_eq!(
        eval(
            &mut page,
            r#"Array.prototype.map.call(document.querySelectorAll('.head,.body,.label,.wide'), function (d) {
                var r = d.getBoundingClientRect(); return [r.width, r.height].map(Math.round).join(',');
            }).join(' ') + '|' + CSS.supports('selector', '&:hover')"#
        ),
        "40,20 42,32 40,8 40,12|true"
    );
}

#[test]
fn modern_colours_paint_and_supports_reports_them() {
    let mut page = page_with(
        "<!doctype html><style>body{margin:0}.a{width:30px;height:20px;background-color:oklch(0.7 0.1 120);color:color-mix(in srgb, red, blue)}.b{width:30px;height:20px;background-color:color(display-p3 0.5 0.4 0.3);border:1px solid lab(50% 40 30)}</style><div class=a></div><div class=b></div>"
    );
    assert_eq!(
        eval(
            &mut page,
            r#"var a = getComputedStyle(document.querySelector('.a'));
            var b = getComputedStyle(document.querySelector('.b'));
            [a.backgroundColor, a.color, b.backgroundColor, b.borderColor,
             CSS.supports('color', 'oklch(0.7 0.1 120)'),
             CSS.supports('background-color', 'color-mix(in srgb, red, blue)'),
             CSS.supports('color', 'oklch(50% 0.1)'),
             CSS.supports('color', 'oklch(from red l c h)'),
             CSS.supports('background-image', 'linear-gradient(in oklch, red, blue)')].join('|')"#
        ),
        "rgb(150, 168, 94)|rgb(128, 0, 128)|rgb(132, 101, 73)|rgb(187, 88, 70)|true|true|false|true|true"
    );
}

#[test]
fn grid_row_span_from_the_start_line_is_honoured_by_auto_placement() {
    let mut page = page_with(
        "<!doctype html><style>body{margin:0}.g{display:grid;grid-template-columns:1fr 2fr 1fr;grid-template-rows:20px 20px;gap:4px;width:300px}\
         .g div:first-child{grid-row:span 2}</style><div class=g><div></div><div></div><div></div><div></div><div></div></div>",
    );
    assert_eq!(
        eval(
            &mut page,
            r#"Array.prototype.map.call(document.querySelectorAll('.g div'), function (d) {
                var r = d.getBoundingClientRect(); return [r.x, r.y, r.height].map(Math.round).join(',');
            }).join(' ')"#
        ),
        "0,0,44 77,0,20 227,0,20 77,24,20 227,24,20"
    );
}

#[test]
fn attribute_changes_restyle_only_when_a_rule_can_see_them() {
    let mut page = page_with(
        "<!doctype html><style>a[title] { color: rgb(255, 0, 0) } [data-state=open] { width: 50px }\
         [aria-expanded=true] { display: none } p::after { content: attr(data-label) }</style>\
         <a id=a href=#>x</a><div id=d style='display:block'>d</div><button id=b>b</button><p id=p>p</p><span id=s>s</span>",
    );
    assert_eq!(
        eval(
            &mut page,
            r#"var a = document.getElementById('a'), d = document.getElementById('d'), b = document.getElementById('b'), s = document.getElementById('s');
            var before = getComputedStyle(a).color;
            a.title = 'now red'; d.dataset.state = 'open'; b.setAttribute('aria-expanded', 'true');
            s.setAttribute('aria-label', 'unobserved'); s.title = 'also unobserved';
            [before, getComputedStyle(a).color, d.getBoundingClientRect().width, getComputedStyle(b).display,
             s.getAttribute('aria-label'), s.title].join('|')"#
        ),
        "rgb(0, 0, 238)|rgb(255, 0, 0)|50|none|unobserved|also unobserved"
    );
}

#[test]
fn streams_pipe_chunks_through_transforms() {
    let mut page = page_with("<!doctype html><p>x</p>");
    eval(
        &mut page,
        r#"window.__out = [];
        var bytes = new ReadableStream({
            start: function (c) {
                c.enqueue(new Uint8Array([65]));
                c.enqueue(new Uint8Array([66]));
                c.close();
            }
        });
        bytes.pipeThrough(new TextDecoderStream())
            .pipeThrough(new TransformStream({
                transform: function (chunk, c) { c.enqueue(chunk.toUpperCase()); }
            }))
            .pipeTo(new WritableStream({ write: function (chunk) { window.__out.push(chunk); } }))
            .then(function () { window.__streamDone = window.__out.join(''); },
                  function (e) { window.__streamDone = 'error:' + e; });
        window.__out2 = [];
        var plain = new ReadableStream({ start: function (c) { c.enqueue('x'); c.close(); } });
        plain.pipeThrough(new TransformStream({ transform: function (v, c) { c.enqueue(v + v); } }))
            .pipeTo(new WritableStream({ write: function (v) { window.__out2.push(v); } }));
        "#,
    );
    page.run_event_loop_for(500);
    assert_eq!(eval(&mut page, "window.__streamDone"), "AB");
    assert_eq!(eval(&mut page, "window.__out2.join('')"), "xx");
}
