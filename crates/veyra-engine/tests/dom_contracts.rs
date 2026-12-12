//! Plain-DOM contracts exercised by Polymer/ShadyDOM during template stamping.

use veyra_engine::{LoadOptions, Page};

fn load_page() -> Page {
    Page::load("veyra://newtab", LoadOptions::default())
}

#[test]
fn template_content_is_stable_and_stamps_independently() {
    let mut page = load_page();
    let result = page
        .js
        .eval_script(
            r#"
            (function () {
                const template = document.createElement('template');
                template.innerHTML = '<div id="a"><span id="b">one</span><em id="c">two</em></div><p id="d">three</p>';
                const firstRead = template.content;
                const secondRead = template.content;
                const first = document.importNode(secondRead, true);
                const second = document.importNode(secondRead, true);
                first.querySelector('#b').textContent = 'changed';
                first.appendChild(document.createElement('i')).id = 'e';
                const order = (node) => {
                    const tags = [];
                    for (let n = node.firstChild; n; n = n.nextSibling) tags.push(n.localName);
                    return tags;
                };
                return JSON.stringify({
                    sameContent: firstRead === secondRead,
                    firstOrder: order(first),
                    secondOrder: order(second),
                    changedOnlyFirst: [first.querySelector('#b').textContent, second.querySelector('#b').textContent],
                    firstExtra: first.querySelector('#e') !== null,
                    secondExtra: second.querySelector('#e') !== null,
                    firstIndependent: first !== second
                });
            })();
            "#,
        )
        .expect("template contract harness failed");
    let text = page.js.to_string(&result).expect("result is a string");
    assert_eq!(
        text,
        r#"{"sameContent":true,"firstOrder":["div","p","i"],"secondOrder":["div","p"],"changedOnlyFirst":["changed","one"],"firstExtra":true,"secondExtra":false,"firstIndependent":true}"#
    );
}

#[test]
fn replace_child_and_legitimate_move_do_not_self_append() {
    let mut page = load_page();
    let result = page
        .js
        .eval_script(
            r#"
            (function () {
                const parent = document.createElement('div');
                parent.innerHTML = '<template is="dom-if"><span id="old"></span></template><b id="tail"></b>';
                const old = parent.firstChild;
                const replacement = document.createElement('dom-if');
                parent.replaceChild(replacement, old);
                replacement.appendChild(old);
                const move = parent.appendChild(replacement);
                return JSON.stringify({
                    inserted: parent.children.length,
                    tags: Array.from(parent.children).map((n) => n.localName),
                    oldParent: old.parentNode.localName,
                    oldFirst: replacement.firstChild.localName,
                    returnedSame: move === replacement,
                    stillFirst: parent.firstChild === replacement
                });
            })();
            "#,
        )
        .expect("replace/move harness failed");
    let text = page.js.to_string(&result).expect("result is a string");
    assert_eq!(
        text,
        r#"{"inserted":2,"tags":["b","dom-if"],"oldParent":"dom-if","oldFirst":"template","returnedSame":true,"stillFirst":false}"#
    );
}

#[test]
fn anchor_reflects_url_components() {
    let mut page = load_page();
    let result = page
        .js
        .eval_script(
            r#"
            (function () {
                const a = document.createElement('a');
                const empty = [a.pathname, a.protocol, a.host, a.port, a.search, a.hash, a.origin];
                a.href = 'https://example.com:8443/a/b?x=1#f';
                const absolute = {
                    pathname: a.pathname,
                    protocol: a.protocol,
                    host: a.host,
                    hostname: a.hostname,
                    port: a.port,
                    search: a.search,
                    hash: a.hash,
                    origin: a.origin,
                    username: a.username,
                    password: a.password,
                    string: String(a) === a.href
                };
                a.href = 'https://example.com/a';
                const defaultPort = { port: a.port, host: a.host, origin: a.origin };
                return JSON.stringify({ empty: empty, absolute: absolute, defaultPort: defaultPort });
            })();
            "#,
        )
        .expect("anchor URL harness failed");
    let text = page.js.to_string(&result).expect("result is a string");
    assert_eq!(
        text,
        r##"{"empty":["","","","","","",""],"absolute":{"pathname":"/a/b","protocol":"https:","host":"example.com:8443","hostname":"example.com","port":"8443","search":"?x=1","hash":"#f","origin":"https://example.com:8443","username":"","password":"","string":true},"defaultPort":{"port":"","host":"example.com","origin":"https://example.com"}}"##
    );
}

#[test]
fn mutation_observer_receives_child_list_records() {
    let mut page = load_page();
    page.js
        .eval_script(
            r#"
            (function () {
                window.__records = null;
                const target = document.createElement('div');
                document.body.appendChild(target);
                const observer = new MutationObserver((records) => {
                    window.__records = records.map((r) => ({
                        type: r.type,
                        added: r.addedNodes.length,
                        removed: r.removedNodes.length,
                        targetSame: r.target === target
                    }));
                });
                observer.observe(target, { childList: true });
                target.appendChild(document.createElement('span'));
            })();
            "#,
        )
        .expect("observer setup failed");
    page.pump();
    let result = page
        .js
        .eval_script("JSON.stringify(window.__records)")
        .expect("observer read failed");
    let text = page.js.to_string(&result).expect("result is a string");
    assert_eq!(
        text,
        r#"[{"type":"childList","added":1,"removed":0,"targetSame":true}]"#
    );
}

#[test]
fn inserting_a_fragment_moves_its_children_in_order() {
    let mut page = load_page();
    let result = page
        .js
        .eval_script(
            r#"
            (function () {
                const host = document.createElement('div');
                document.body.appendChild(host);
                const source = document.createElement('template');
                source.innerHTML = '<span id="one"></span><b id="two"></b><i id="three"></i>';
                const fragment = source.content;
                host.insertBefore(fragment, null);
                const viaInsert = Array.from(host.children).map((n) => n.id);
                const empty = fragment.children.length;
                const second = document.createElement('template');
                second.innerHTML = '<em id="four"></em><u id="five"></u>';
                host.insertBefore(second.content, host.firstChild);
                return JSON.stringify({
                    viaInsert: viaInsert,
                    emptyAfterInsert: empty,
                    final: Array.from(host.children).map((n) => n.id)
                });
            })();
            "#,
        )
        .expect("fragment insertion harness failed");
    let text = page.js.to_string(&result).expect("result is a string");
    assert_eq!(
        text,
        r#"{"viaInsert":["one","two","three"],"emptyAfterInsert":0,"final":["four","five","one","two","three"]}"#
    );
}

#[test]
fn attributes_expose_named_node_map_lookup() {
    let mut page = load_page();
    let result = page
        .js
        .eval_script(
            r#"
            (function () {
                const el = document.createElement('div');
                el.setAttribute('id', 'root');
                el.setAttribute('data-title', 'Hello');
                const attrs = el.attributes;
                return JSON.stringify({
                    length: attrs.length,
                    firstName: attrs[0].name,
                    itemTitle: attrs.item(1).value,
                    outOfRange: attrs.item(99),
                    named: attrs.getNamedItem('data-title').value,
                    namedMissing: attrs.getNamedItem('missing'),
                    namespaced: attrs.getNamedItemNS(null, 'data-title').value,
                    local: attrs[1].localName
                });
            })();
            "#,
        )
        .expect("NamedNodeMap harness failed");
    let text = page.js.to_string(&result).expect("result is a string");
    assert_eq!(
        text,
        r#"{"length":2,"firstName":"id","itemTitle":"Hello","outOfRange":null,"named":"Hello","namedMissing":null,"namespaced":"Hello","local":"data-title"}"#
    );
}

#[test]
fn shadow_root_inner_html_can_be_replaced_by_a_sink_mount() {
    let mut page = load_page();
    let result = page
        .js
        .eval_script(
            r#"
            (function () {
                const host = document.createElement('div');
                document.body.appendChild(host);
                const root = host.attachShadow({ mode: 'open' });
                root.innerHTML = '<div id="server"><span id="skeleton"></span></div>';
                // A renderer may hand the host back among its own children.
                // That append is a no-op and must never make the host a child
                // of itself or abort the surrounding mount.
                host.appendChild(host);
                const replacement = document.createElement('section');
                replacement.id = 'mounted';
                replacement.innerHTML = '<b id="content">rendered</b>';
                root.replaceChild(replacement, root.firstChild);
                return JSON.stringify({
                    shadowMode: root.mode,
                    mounted: root.firstChild.id,
                    serverGone: root.querySelector('#server') === null,
                    content: root.querySelector('#content').textContent,
                    selfChild: host.firstChild === host,
                    stillConnected: host.isConnected
                });
            })();
            "#,
        )
        .expect("shadow sink harness failed");
    let text = page.js.to_string(&result).expect("result is a string");
    assert_eq!(
        text,
        r#"{"shadowMode":"open","mounted":"mounted","serverGone":true,"content":"rendered","selfChild":false,"stillConnected":true}"#
    );
}

#[test]
fn window_post_message_is_delivered_asynchronously() {
    let mut page = load_page();
    page.js
        .eval_script(
            r#"
            window.got = [];
            window.addEventListener('message', function (e) {
                window.got.push(e.data && e.data.n);
                window.sawOrigin = e.origin;
                window.sawSource = e.source === window;
            });
            window.postMessage({ n: 7 }, '*');
            window.atCallTime = window.got.length;
            "#,
        )
        .expect("postMessage harness failed");
    page.js.run_microtasks().expect("microtasks failed");
    let sync = page.js.eval_script("String(window.atCallTime)").unwrap();
    assert_eq!(
        page.js.to_string(&sync).unwrap(),
        "0",
        "postMessage must not deliver the message synchronously"
    );
    page.pump();
    let got = page
        .js
        .eval_script("String(window.got.length) + ':' + window.got[0] + ':' + window.sawSource")
        .unwrap();
    assert_eq!(page.js.to_string(&got).unwrap(), "1:7:true");
}

#[test]
fn when_defined_waits_for_definition_and_resolves_with_the_constructor() {
    let mut page = load_page();
    page.js
        .eval_script(
            r#"
            window.seen = [];
            customElements.whenDefined('x-later').then(function (ctor) {
                window.seen.push(typeof ctor);
                window.ctorIsClass = ctor === window.LaterCtor;
            });
            "#,
        )
        .expect("whenDefined harness failed");
    page.js.run_microtasks().expect("microtasks failed");
    let early = page.js.eval_script("String(window.seen.length)").unwrap();
    assert_eq!(page.js.to_string(&early).unwrap(), "0", "whenDefined settled before define");

    page.js
        .eval_script(
            r#"
            window.LaterCtor = class extends HTMLElement {};
            customElements.define('x-later', window.LaterCtor);
            "#,
        )
        .expect("define failed");
    page.js.run_microtasks().expect("microtasks failed");
    let late = page.js.eval_script("window.seen.join(',') + ':' + window.ctorIsClass").unwrap();
    assert_eq!(page.js.to_string(&late).unwrap(), "function:true");
}

#[test]
fn dynamic_import_from_a_classic_script_settles() {
    let mut page = load_page();
    let path = std::env::temp_dir().join(format!("veyra-import-{}.mjs", std::process::id()));
    std::fs::write(&path, "export const v = 7;").expect("write fixture");
    let url = format!("file://{}", path.display());
    page.js
        .eval_script(&format!(
            "window.out = 'pending'; import({url:?}).then(function (m) {{ window.out = 'ok:' + m.v; }}, function () {{ window.out = 'err'; }});"
        ))
        .expect("import harness failed");
    page.pump();
    let ok = page.js.eval_script("String(window.out)").unwrap();
    assert_eq!(page.js.to_string(&ok).unwrap(), "ok:7");
    let _ = std::fs::remove_file(&path);

    page.js
        .eval_script(
            "window.bad = 'pending'; import('file:///definitely/missing-veyra-module.js').then(function () { window.bad = 'resolved'; }, function () { window.bad = 'rejected'; });",
        )
        .expect("reject harness failed");
    page.pump();
    let bad = page.js.eval_script("String(window.bad)").unwrap();
    assert_eq!(page.js.to_string(&bad).unwrap(), "rejected");
}

#[test]
fn scoped_queries_never_return_the_scope_element() {
    let mut page = load_page();
    let result = page
        .js
        .eval_script(
            r#"
            (function () {
                document.body.innerHTML = '<div id="a"><div id="b"><span id="c"></span></div></div>';
                const a = document.getElementById('a');
                const ids = (list) => Array.prototype.map.call(list, (e) => e.id || e.localName);
                return JSON.stringify({
                    all: ids(a.querySelectorAll('*')),
                    selfById: a.querySelector('#a') === null,
                    selfList: a.querySelectorAll('#a').length,
                    bodyAll: ids(document.body.querySelectorAll('*')),
                    docHasHtml: ids(document.querySelectorAll('html')),
                    docAllCount: document.querySelectorAll('*').length
                });
            })();
            "#,
        )
        .expect("scoped query harness failed");
    let text = page.js.to_string(&result).expect("result is a string");
    assert_eq!(
        text,
        r#"{"all":["b","c"],"selfById":true,"selfList":0,"bodyAll":["a","b","c"],"docHasHtml":["html"],"docAllCount":10}"#
    );
}

#[test]
fn insert_adjacent_html_element_and_text_place_nodes_in_order() {
    let mut page = load_page();
    let result = page
        .js
        .eval_script(
            r#"
            (function () {
                const root = document.createElement('div');
                root.innerHTML = '<b id="mid">mid</b>';
                document.body.appendChild(root);
                const mid = root.firstChild;
                mid.insertAdjacentHTML('afterend', '<i id="a">a</i><i id="b">b</i>');
                mid.insertAdjacentHTML('beforebegin', '<u id="before">x</u>');
                mid.insertAdjacentHTML('afterbegin', '<em id="inner">in</em>');
                mid.insertAdjacentHTML('beforeend', '<em id="inner2">in2</em>');
                mid.insertAdjacentElement('afterend', document.createElement('s')).id = 'elem';
                mid.insertAdjacentText('beforeend', 'tail');
                const order = [];
                for (const n of root.childNodes) order.push(n.id || n.nodeName.toLowerCase());
                const inner = [];
                for (const n of mid.childNodes) inner.push(n.id || n.textContent);
                let bad = '';
                try { mid.insertAdjacentHTML('sideways', '<p></p>'); } catch (e) { bad = e.name; }
                mid.insertAdjacentHTML('beforebegin', '<p id="orphan">o</p>');
                const orphan = document.createElement('p');
                orphan.insertAdjacentHTML('afterend', '<p>ignored</p>');
                return JSON.stringify({
                    order: order,
                    inner: inner,
                    bad: bad,
                    orphanEmpty: orphan.childNodes.length === 0,
                    nested: root.querySelector('#elem').textContent
                });
            })();
            "#,
        )
        .expect("insertAdjacent harness failed");
    let text = page.js.to_string(&result).expect("result is a string");
    assert_eq!(
        text,
        r#"{"order":["before","mid","elem","a","b"],"inner":["inner","mid","inner2","tail"],"bad":"SyntaxError","orphanEmpty":true,"nested":""}"#
    );
}

#[test]
fn prepend_keeps_order_and_is_a_no_op_for_the_first_child() {
    let mut page = load_page();
    let result = page
        .js
        .eval_script(
            r#"
            (function () {
                document.body.innerHTML = '<p id="a">a</p><p id="b">b</p><p id="c">c</p>';
                const order = () => [...document.body.children].map((e) => e.id);
                // Prepending the element that is already first must not move it.
                const before = order();
                document.body.prepend(document.body.firstChild);
                const unchanged = order();
                const moved = document.createElement('i');
                moved.id = 'z';
                document.body.prepend(moved, 'text');
                const withText = order();
                document.body.prepend(document.body.lastChild);
                // The text node sits between the prepended element and the rest.
                const nodes = [...document.body.childNodes].map((n) => n.id || n.nodeName.toLowerCase());
                return JSON.stringify({ before, unchanged, withText, nodes });
            })();
            "#,
        )
        .expect("prepend harness failed");
    let text = page.js.to_string(&result).expect("result is a string");
    assert_eq!(
        text,
        r##"{"before":["a","b","c"],"unchanged":["a","b","c"],"withText":["z","a","b","c"],"nodes":["c","z","#text","a","b"]}"##
    );
}

#[test]
fn scrolling_element_is_the_root_and_has_scroll_top() {
    // mdBook's `controllPosition` runs on load and reads
    // `document.scrollingElement.scrollTop`. The property did not exist, so
    // every mdBook site threw a TypeError and never set up its sticky menu.
    let mut page = load_page();
    let out = page
        .js
        .eval_script(
            r#"
            (function () {
                const se = document.scrollingElement;
                return JSON.stringify({
                    isRoot: se === document.documentElement,
                    tag: se && se.tagName,
                    scrollTop: typeof (se && se.scrollTop),
                    compat: document.compatMode,
                });
            })();
        "#,
        )
        .expect("script failed");
    let text = page.js.to_string(&out).expect("string result");
    let v: serde_json::Value = serde_json::from_str(&text).expect("json");
    assert_eq!(v["isRoot"], serde_json::json!(true), "{text}");
    assert_eq!(v["tag"], serde_json::json!("HTML"), "{text}");
    assert_eq!(v["scrollTop"], serde_json::json!("number"), "{text}");
}
