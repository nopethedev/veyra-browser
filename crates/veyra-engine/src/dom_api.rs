//! Element and Document object methods/properties.

use std::cell::RefCell;
use std::rc::Rc;

use veyra_common::{Point, Rect};
use veyra_dom::{Document, NodeId, NodeType};
use veyra_html::parse_fragment;
use veyra_js::{Interp, JsError, ObjRef, Value};
use veyra_js::value::{define, define_accessor};

use crate::bindings::{arg, getset, getter, method, node_of, set_attribute, wrap, wrappers};
use crate::event_api::dispatch_event;
use crate::state::{DomState, Mutation};

fn is_document_scroller(s: &DomState, n: NodeId) -> bool {
    s.doc.document_element() == Some(n) || s.doc.tag_name(n) == "body"
}

fn element_scroll_state(
    st: &Rc<RefCell<DomState>>,
    n: NodeId,
) -> (bool, Point, Point) {
    let s = st.borrow();
    if is_document_scroller(&s, n) {
        let max = Point::new(
            (s.content_size.w - s.viewport.w).max(0.0),
            (s.content_size.h - s.viewport.h).max(0.0),
        );
        return (true, s.scroll, max);
    }
    let m = s.layout_metrics().get(&n).copied().unwrap_or_default();
    let pad = m.border_box.inset(&m.border);
    let cw = pad.w.max(0.0);
    let ch = pad.h.max(0.0);
    let sw = cw.max(m.scroll.w);
    let sh = ch.max(m.scroll.h);
    let cur = s
        .element_scroll
        .get(&n)
        .copied()
        .unwrap_or(Point::ZERO);
    (false, cur, Point::new((sw - cw).max(0.0), (sh - ch).max(0.0)))
}

fn set_element_scroll(
    st: &Rc<RefCell<DomState>>,
    n: NodeId,
    left: Option<f32>,
    top: Option<f32>,
    relative: bool,
) {
    crate::page::Page::flush_layout(st);
    let (is_root, cur, max) = element_scroll_state(st, n);
    let mut want_x = left.map(|v| if relative { cur.x + v } else { v }).unwrap_or(cur.x);
    let mut want_y = top.map(|v| if relative { cur.y + v } else { v }).unwrap_or(cur.y);
    want_x = want_x.clamp(0.0, max.x.floor().max(0.0));
    want_y = want_y.clamp(0.0, max.y.floor().max(0.0));
    let p = Point::new(want_x, want_y);
    let mut s = st.borrow_mut();
    if is_root {
        s.set_scroll_offset(p);
        s.notify_timeline_scroll(Some(p), None);
    } else {
        s.element_scroll.insert(n, p);
        s.notify_timeline_scroll(None, Some((n, p)));
    }
}

/// Writes character data in place and reports it as a mutation, so style and
/// layout see the new text on the next read (pages edit `<style>` rules by
/// assigning `firstChild.data`).
fn set_character_data(
    state: &Rc<RefCell<DomState>>,
    node: NodeId,
    text: &str,
) -> Result<(), JsError> {
    let mut s = state.borrow_mut();
    let character_data = matches!(
        s.doc.node(node).map(|n| n.node_type.clone()),
        Some(NodeType::Text(_)) | Some(NodeType::Comment(_))
    );
    if !character_data {
        return Ok(());
    }
    s.next_old_value = match s.doc.node(node).map(|n| &n.node_type) {
        Some(NodeType::Text(t)) | Some(NodeType::Comment(t)) => Some(t.clone()),
        _ => None,
    };
    s.doc.set_text_content(node, text);
    s.note_mutation(Mutation {
        kind: "characterData",
        target: node,
        added: vec![],
        removed: vec![],
        attribute: None,
    });
    Ok(())
}

/// `Node.normalize()`: put this node and its descendants into normal form by
/// merging adjacent text nodes and removing empty ones. Page code uses it to
/// collapse text that rendering (or a template) split across nodes.
fn normalize_subtree(doc: &mut Document, node: NodeId, removed: &mut Vec<NodeId>) {
    let kids = doc.children(node).to_vec();
    let mut prev_text: Option<NodeId> = None;
    for k in kids {
        let is_text = doc.node(k).map(|x| x.is_text()).unwrap_or(false);
        if !is_text {
            prev_text = None;
            let is_element = doc.node(k).map(|x| x.is_element()).unwrap_or(false);
            if is_element {
                normalize_subtree(doc, k, removed);
            }
            continue;
        }
        let text = doc.node(k).and_then(|x| x.node_value()).unwrap_or("").to_string();
        if text.is_empty() {
            doc.remove(k);
            removed.push(k);
            continue;
        }
        if let Some(prev) = prev_text {
            let before = doc.node(prev).and_then(|x| x.node_value()).unwrap_or("").to_string();
            let merged = format!("{before}{text}");
            doc.set_text_content(prev, &merged);
            doc.remove(k);
            removed.push(k);
            continue;
        }
        prev_text = Some(k);
    }
}

/// Resolves an `insertAdjacent*` position to the parent and reference node.
/// `Ok(None)` means the element has no parent, where the spec makes the call a
/// no-op; an unknown position throws a `SyntaxError`.
fn adjacent_target(
    doc: &Document,
    node: NodeId,
    position: &str,
) -> Result<Option<(NodeId, Option<NodeId>)>, JsError> {
    Ok(match position {
        "beforebegin" => doc.parent(node).map(|p| (p, Some(node))),
        "afterbegin" => Some((node, doc.children(node).first().copied())),
        "beforeend" => Some((node, None)),
        "afterend" => doc.parent(node).and_then(|p| {
            let kids = doc.children(p);
            let idx = kids.iter().position(|c| *c == node)?;
            Some((p, kids.get(idx + 1).copied()))
        }),
        _ => {
            return Err(JsError::syntax_error(format!(
                "The value provided ('{position}') is not one of 'beforeBegin', 'afterBegin', 'beforeEnd', or 'afterEnd'."
            )))
        }
    })
}

/// Debug hook: names the JS caller when a Symbol's string form is about to be
/// put into the DOM as text. `VEYRA_DEBUG_THROWS` gates it.
fn debug_symbol_text(it: &Interp, api: &str, text: &str) {
    if text.starts_with("@@symbol:") && std::env::var_os("VEYRA_DEBUG_THROWS").is_some() {
        eprintln!(
            "[symtext] {api} {text:?} stack={:?}",
            it.stack.iter().rev().take(6).collect::<Vec<_>>()
        );
    }
}

pub fn define_node_api(it: &mut Interp, obj: &ObjRef, state: &Rc<RefCell<DomState>>, node: NodeId) {
    // ShadyDOM stores its per-node logical-tree data at `node.__shady` and
    // assumes every DOM wrapper already has an object there when its
    // MutationObserver callback runs. Supplying the store at wrapper creation
    // keeps that contract without relying on the polyfill's patched getters.
    // `__shady` (ShadyDOM's per-node store) is defined on each wrapper by
    // `wrap`: this object may be shared by every node of one kind.
    getter(it, obj, "nodeType", state, node, |_, st, n| {
        let s = st.borrow();
        let t = s.doc.node(n).map(|x| match &x.node_type {
            NodeType::Element(tag) if tag == "fragment" || tag == "#shadow-root" => 11,
            NodeType::Element(_) => 1,
            NodeType::Text(_) => 3,
            NodeType::Comment(_) => 8,
            NodeType::Document => 9,
            NodeType::Doctype(_) => 10,
        });
        Ok(Value::Number(t.unwrap_or(1) as f64))
    });
    getter(it, obj, "nodeName", state, node, |it, st, n| node_name(it, &st.borrow(), n));
    getter(it, obj, "tagName", state, node, |it, st, n| node_name(it, &st.borrow(), n));
    getter(it, obj, "localName", state, node, |_, st, n| {
        let s = st.borrow();
        let tag = s.doc.tag_name(n);
        if s.doc.is_element(n) && tag != "fragment" && tag != "#shadow-root" {
            Ok(Value::string(svg_name(&s, n).unwrap_or_else(|| tag.to_ascii_lowercase())))
        } else {
            Ok(Value::Null)
        }
    });
    method(it, obj, "hasAttributes", 0, state, node, |_, st, n, _args| {
        Ok(Value::Bool(!st.borrow().doc.attrs(n).is_empty()))
    });
    // `nodeValue` and `data` read and write character data. Pages edit a style
    // rule through its text node this way, so the write has to exist and has to
    // invalidate the cascade like any other mutation. `data` belongs to
    // CharacterData only: defining it on elements would shadow a page's own
    // `get data()` on a custom element.
    getset(
        it,
        obj,
        "nodeValue",
        state,
        node,
        |_, st, n| {
            let s = st.borrow();
            Ok(s.doc
                .node(n)
                .map(|x| match &x.node_type {
                    NodeType::Text(t) | NodeType::Comment(t) => Value::string(t.clone()),
                    _ => Value::Null,
                })
                .unwrap_or(Value::Null))
        },
        |it, st, n, v| set_character_data(st, n, &it.to_string(&v)?),
    );
    let character_data = matches!(
        state.borrow().doc.node(node).map(|n| n.node_type.clone()),
        Some(NodeType::Text(_)) | Some(NodeType::Comment(_))
    );
    if character_data {
        getset(
            it,
            obj,
            "data",
            state,
            node,
            |_, st, n| {
                let s = st.borrow();
                Ok(s.doc
                    .node(n)
                    .map(|x| match &x.node_type {
                        NodeType::Text(t) | NodeType::Comment(t) => Value::string(t.clone()),
                        _ => Value::Null,
                    })
                    .unwrap_or(Value::Null))
            },
            |it, st, n, v| set_character_data(st, n, &it.to_string(&v)?),
        );
    }
    getset(
        it,
        obj,
        "id",
        state,
        node,
        |_, st, n| Ok(Value::string(st.borrow().doc.attr(n, "id").unwrap_or("").to_string())),
        |it, st, n, v| { set_attribute(st, n, "id", &it.to_string(&v)?); Ok(()) },
    );
    getset(
        it,
        obj,
        "className",
        state,
        node,
        |_, st, n| Ok(Value::string(st.borrow().doc.attr(n, "class").unwrap_or("").to_string())),
        |it, st, n, v| { set_attribute(st, n, "class", &it.to_string(&v)?); Ok(()) },
    );
    // Reflected string attributes. They default to "" rather than undefined,
    // because pages read them and call string methods on the result
    // (`document.documentElement.lang.replace(...)`).
    for name in ["lang", "dir", "title"] {
        getset(
            it,
            obj,
            name,
            state,
            node,
            move |_, st, n| {
                Ok(Value::string(
                    st.borrow().doc.attr(n, name).unwrap_or("").to_string(),
                ))
            },
            move |it, st, n, v| {
                set_attribute(st, n, name, &it.to_string(&v)?);
                Ok(())
            },
        );
    }
    getset(
        it,
        obj,
        "hidden",
        state,
        node,
        |_, st, n| Ok(Value::Bool(st.borrow().doc.attr(n, "hidden").is_some())),
        |_, st, n, v| {
            // Polymer's DOM sanitizer returns its "innocuous string" sentinel
            // ("zClosurez") when it rejects a binding value. Treat the sentinel
            // as an absent value so a rejected boolean binding does not hide
            // the element.
            let closure_sentinel = v.as_str() == Some("zClosurez");
            if v.truthy() && !closure_sentinel {
                set_attribute(st, n, "hidden", "");
            } else {
                let mut s = st.borrow_mut();
                if s.doc.attr(n, "hidden").is_some() {
                    let old = s.doc.attr(n, "hidden").map(|v| v.to_string());
                    s.doc.remove_attr(n, "hidden");
                    if s.observed_attributes
                        .get(&n)
                        .map(|attrs| attrs.iter().any(|a| a == "hidden"))
                        .unwrap_or(false)
                    {
                        s.attribute_changes.push((n, "hidden".to_string(), old, None));
                    }
                    s.note_mutation(Mutation {
                        kind: "attributes",
                        target: n,
                        added: vec![],
                        removed: vec![],
                        attribute: Some("hidden".to_string()),
                    });
                }
            }
            Ok(())
        },
    );
    // IDL properties that reflect a content attribute. Pages read these
    // unconditionally and call string methods on the result (`meta.name`
    // feeds `r.replace(...)` while the app bootstrap reads site metadata), so
    // a missing property must not be `undefined`. Only spec reflections are
    // listed here; `href`, `src` and `content` are handled above.
    let tag = state.borrow().doc.tag_name(node).to_string();
    let mut reflected: Vec<&'static str> = Vec::new();
    match tag.as_str() {
        "meta" => reflected.extend(["httpEquiv", "media", "scheme"]),
        "link" => reflected.extend(["rel", "as", "media", "type", "hreflang"]),
        "a" | "area" => reflected.extend(["target", "rel", "download"]),
        "img" => reflected.extend(["alt", "srcset", "sizes", "loading", "decoding"]),
        _ => {}
    }
    if matches!(
        tag.as_str(),
        "input"
            | "button"
            | "select"
            | "textarea"
            | "form"
            | "object"
            | "param"
            | "map"
            | "slot"
            | "iframe"
            | "a"
            | "area"
            | "img"
            | "meta"
    ) {
        reflected.push("name");
    }
    for name in reflected {
        if obj.borrow().props.contains_key(name) {
            continue;
        }
        let attr = if name == "httpEquiv" { "http-equiv" } else { name };
        getset(
            it,
            obj,
            name,
            state,
            node,
            move |_, st, n| {
                Ok(Value::string(
                    st.borrow().doc.attr(n, attr).unwrap_or("").to_string(),
                ))
            },
            move |it, st, n, v| {
                set_attribute(st, n, attr, &it.to_string(&v)?);
                Ok(())
            },
        );
    }
    if tag == "input" || tag == "textarea" {
        // Text selection of a field, in characters, backed by the caret the
        // editor keeps (`carets` holds caret and anchor).
        fn field_len(s: &DomState, n: NodeId) -> usize {
            s.form_values
                .get(&n)
                .cloned()
                .unwrap_or_else(|| {
                    if s.doc.tag_name(n) == "textarea" {
                        s.doc.text_content(n)
                    } else {
                        s.doc.attr(n, "value").unwrap_or("").to_string()
                    }
                })
                .chars()
                .count()
        }
        fn selection(s: &DomState, n: NodeId) -> (usize, usize) {
            let len = field_len(s, n);
            match s.carets.get(&n) {
                Some((caret, anchor)) => ((*caret.min(anchor)).min(len), (*caret.max(anchor)).min(len)),
                None => (len, len),
            }
        }
        fn set_selection(s: &mut DomState, n: NodeId, start: usize, end: usize, backward: bool) {
            let len = field_len(s, n);
            let end = end.min(len);
            let start = start.min(end);
            s.carets.insert(n, if backward { (start, end) } else { (end, start) });
            s.mark_node_dirty(n);
        }
        getset(
            it,
            obj,
            "selectionStart",
            state,
            node,
            |_, st, n| Ok(Value::Number(selection(&st.borrow(), n).0 as f64)),
            |it, st, n, v| {
                let start = it.to_number_value(&v)?.max(0.0) as usize;
                let mut s = st.borrow_mut();
                let (_, end) = selection(&s, n);
                set_selection(&mut s, n, start, end.max(start), false);
                Ok(())
            },
        );
        getset(
            it,
            obj,
            "selectionEnd",
            state,
            node,
            |_, st, n| Ok(Value::Number(selection(&st.borrow(), n).1 as f64)),
            |it, st, n, v| {
                let end = it.to_number_value(&v)?.max(0.0) as usize;
                let mut s = st.borrow_mut();
                let (start, _) = selection(&s, n);
                set_selection(&mut s, n, start.min(end), end, false);
                Ok(())
            },
        );
        getter(it, obj, "selectionDirection", state, node, |_, st, n| {
            let s = st.borrow();
            let backward = s.carets.get(&n).map(|(c, a)| c < a).unwrap_or(false);
            Ok(Value::string(if backward { "backward" } else { "forward" }))
        });
        method(it, obj, "setSelectionRange", 3, state, node, |it, st, n, args| {
            let start = it.to_number_value(&arg(&args, 0))?.max(0.0) as usize;
            let end = it.to_number_value(&arg(&args, 1))?.max(0.0) as usize;
            let backward = arg(&args, 2).as_str() == Some("backward");
            set_selection(&mut st.borrow_mut(), n, start, end, backward);
            Ok(Value::Undefined)
        });
        method(it, obj, "select", 0, state, node, |_, st, n, _| {
            let mut s = st.borrow_mut();
            let len = field_len(&s, n);
            set_selection(&mut s, n, 0, len, false);
            Ok(Value::Undefined)
        });
    }
    if tag == "img" {
        // Decoded size of the image, or 0 until it has loaded. Libraries
        // (lazy loaders, lightboxes, MDN's ad component) branch on these, and
        // `undefined` made every such check take the "broken image" path.
        fn natural(st: &Rc<RefCell<DomState>>, n: NodeId) -> Option<(f64, f64)> {
            let s = st.borrow();
            let src = s.doc.image_source(n)?;
            let img = s.images.get_str(&s.resolve(&src).to_string())?;
            Some(match img.intrinsic {
                Some((w, h)) => (w as f64, h as f64),
                None => (img.width as f64, img.height as f64),
            })
        }
        getter(it, obj, "naturalWidth", state, node, |_, st, n| {
            Ok(Value::Number(natural(st, n).map(|v| v.0).unwrap_or(0.0)))
        });
        getter(it, obj, "naturalHeight", state, node, |_, st, n| {
            Ok(Value::Number(natural(st, n).map(|v| v.1).unwrap_or(0.0)))
        });
        // `complete` is true once the fetch settled either way, and for an
        // `<img>` without a source at all.
        getter(it, obj, "complete", state, node, |_, st, n| {
            let s = st.borrow();
            Ok(Value::Bool(match s.doc.image_source(n) {
                None => true,
                Some(src) => {
                    let key = s.resolve(&src).to_string();
                    s.images.get_str(&key).is_some() || s.images.failed(&key)
                }
            }))
        });
        if !obj.borrow().props.contains_key("currentSrc") {
            getter(it, obj, "currentSrc", state, node, |_, st, n| {
                let s = st.borrow();
                Ok(Value::string(s.doc.image_source(n).map(|src| s.resolve(&src).to_string()).unwrap_or_default()))
            });
        }
    }
    getset(
        it,
        obj,
        "textContent",
        state,
        node,
        |_, st, n| Ok(Value::string(st.borrow().doc.text_content(n))),
        |it, st, n, v| {
            let text = if matches!(v, Value::Null) { String::new() } else { it.to_string(&v)? };
            // On a Text or Comment node this changes its data.
            let character_data = matches!(
                st.borrow().doc.node(n).map(|x| &x.node_type),
                Some(NodeType::Text(_)) | Some(NodeType::Comment(_))
            );
            if character_data {
                return set_character_data(st, n, &text);
            }
            {
                let mut s = st.borrow_mut();
                let removed = s.doc.children(n).to_vec();
                s.doc.set_text_content(n, &text);
                let added = s.doc.children(n).to_vec();
                if !removed.is_empty() || !added.is_empty() {
                    s.note_mutation(Mutation { kind: "childList", target: n, added, removed, attribute: None });
                }
            }
            script_children_changed(it, st, n);
            Ok(())
        },
    );
    getset(
        it,
        obj,
        "innerHTML",
        state,
        node,
        |_, st, n| Ok(Value::string(st.borrow().doc.inner_html(n))),
        |it, st, n, v| {
            let html = it.to_string(&v)?;
            if html.contains("@@symbol:") && std::env::var_os("VEYRA_DEBUG_THROWS").is_some() {
                let start = html.find("@@symbol:").unwrap_or(0).saturating_sub(60);
                eprintln!(
                    "[symhtml] {:?} stack={:?}",
                    &html[start..(start + 160).min(html.len())],
                    it.stack.iter().rev().take(8).collect::<Vec<_>>()
                );
            }
            let (nodes, connected) = {
                let mut s = st.borrow_mut();
                // `template.innerHTML = …` fills the template's content.
                let n = if s.doc.tag_name(n) == "template" { s.doc.template_content(n) } else { n };
                for c in s.doc.children(n).to_vec() {
                    s.doc.remove(c);
                }
                let nodes = parse_fragment(&mut s.doc, n, &html);
                mark_parsed_scripts_started(&mut s, &nodes);
                for c in &nodes {
                    s.doc.append(n, *c);
                }
                let connected = s.doc.is_in_document(n);
                s.note_mutation(Mutation { kind: "childList", target: n, added: nodes.clone(), removed: vec![], attribute: None });
                (nodes, connected)
            };
            // Parsed subtrees inserted by the innerHTML setter are upgraded and
            // connected exactly like nodes appended through DOM APIs.
            if connected {
                for c in nodes {
                    crate::bindings::connect_subtree(it, st, c);
                }
            }
            script_children_changed(it, st, n);
            Ok(())
        },
    );
    getter(it, obj, "outerHTML", state, node, |_, st, n| {
        Ok(Value::string(st.borrow().doc.outer_html(n)))
    });
    // `insertAdjacentHTML`/`Element`/`Text` are also forwarded onto
    // Element.prototype for polyfills. The implementations must live on the
    // wrapper itself: the prototype stub resolves the member again and calls
    // itself forever (example.com's own script hit that as a stack overflow).
    method(it, obj, "insertAdjacentHTML", 2, state, node, |it, st, n, args| {
        let position = it.to_string(&arg(&args, 0))?.to_ascii_lowercase();
        let html = it.to_string(&arg(&args, 1))?;
        let (nodes, connected) = {
            let mut s = st.borrow_mut();
            let target = {
                let doc = &s.doc;
                adjacent_target(doc, n, &position)?
            };
            let Some((parent, reference)) = target else {
                return Ok(Value::Undefined);
            };
            let nodes = parse_fragment(&mut s.doc, n, &html);
            mark_parsed_scripts_started(&mut s, &nodes);
            for c in &nodes {
                s.doc.insert_before(parent, *c, reference);
            }
            let connected = s.doc.is_in_document(parent);
            s.note_mutation(Mutation {
                kind: "childList",
                target: parent,
                added: nodes.clone(),
                removed: vec![],
                attribute: None,
            });
            (nodes, connected)
        };
        if connected {
            for c in nodes {
                crate::bindings::connect_subtree(it, st, c);
            }
        }
        Ok(Value::Undefined)
    });
    method(it, obj, "insertAdjacentElement", 2, state, node, |it, st, n, args| {
        let position = it.to_string(&arg(&args, 0))?.to_ascii_lowercase();
        let child = node_of(it, &arg(&args, 1))?;
        if !st.borrow().doc.node(child).map(|x| x.is_element()).unwrap_or(false) {
            return Err(JsError::type_error(
                "insertAdjacentElement: the second argument must be an Element",
            ));
        }
        let connected = {
            let mut s = st.borrow_mut();
            let target = {
                let doc = &s.doc;
                adjacent_target(doc, n, &position)?
            };
            let Some((parent, reference)) = target else {
                return Ok(Value::Null);
            };
            s.doc.insert_before(parent, child, reference);
            let connected = s.doc.is_in_document(parent);
            s.note_mutation(Mutation {
                kind: "childList",
                target: parent,
                added: vec![child],
                removed: vec![],
                attribute: None,
            });
            connected
        };
        if connected {
            crate::bindings::connect_subtree(it, st, child);
        }
        Ok(wrap(it, st, child))
    });
    method(it, obj, "insertAdjacentText", 2, state, node, |it, st, n, args| {
        let position = it.to_string(&arg(&args, 0))?.to_ascii_lowercase();
        let text = it.to_string(&arg(&args, 1))?;
        let mut s = st.borrow_mut();
        let target = {
            let doc = &s.doc;
            adjacent_target(doc, n, &position)?
        };
        let Some((parent, reference)) = target else {
            return Ok(Value::Undefined);
        };
        let id = s.doc.create_text(&text);
        s.doc.insert_before(parent, id, reference);
        let connected = s.doc.is_in_document(parent);
        s.note_mutation(Mutation {
            kind: "childList",
            target: parent,
            added: vec![id],
            removed: vec![],
            attribute: None,
        });
        drop(s);
        if connected {
            crate::bindings::connect_subtree(it, st, id);
        }
        Ok(Value::Undefined)
    });
    getset(
        it,
        obj,
        "innerText",
        state,
        node,
        |_, st, n| Ok(Value::string(st.borrow().doc.text_content(n))),
        |it, st, n, v| {
            // HTMLElement.innerText setter: the text replaces all children,
            // with each line break becoming a `<br>`.
            let text = if matches!(v, Value::Null) { String::new() } else { it.to_string(&v)? };
            {
                let mut s = st.borrow_mut();
                s.doc.set_text_content(n, "");
                let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
                for (i, line) in normalized.split('\n').enumerate() {
                    if i > 0 {
                        let br = s.doc.create_element("br");
                        s.doc.append(n, br);
                    }
                    if !line.is_empty() {
                        let t = s.doc.create_text(line);
                        s.doc.append(n, t);
                    }
                }
                s.note_mutation(Mutation { kind: "childList", target: n, added: vec![], removed: vec![], attribute: None });
            }
            script_children_changed(it, st, n);
            Ok(())
        },
    );
    getter(it, obj, "outerText", state, node, |_, st, n| {
        Ok(Value::string(st.borrow().doc.text_content(n)))
    });
    getset(
        it,
        obj,
        "value",
        state,
        node,
        |_, st, n| {
            let s = st.borrow();
            match s.doc.tag_name(n) {
                "textarea" => {
                    if let Some(v) = s.form_values.get(&n) {
                        return Ok(Value::string(v.clone()));
                    }
                    return Ok(Value::string(s.doc.text_content(n)));
                }
                // A select's value is its selected option's: the first
                // `selected` one, else (single select) the first option.
                "select" => {
                    let options = select_options(&s.doc, n);
                    let chosen = options
                        .iter()
                        .copied()
                        .find(|o| s.doc.attr(*o, "selected").is_some())
                        .or_else(|| if s.doc.attr(n, "multiple").is_some() { None } else { options.first().copied() });
                    return Ok(Value::string(chosen.map(|o| option_value(&s.doc, o)).unwrap_or_default()));
                }
                "option" => return Ok(Value::string(option_value(&s.doc, n))),
                _ => {}
            }
            Ok(Value::string(
                s.form_values
                    .get(&n)
                    .cloned()
                    .or_else(|| s.doc.attr(n, "value").map(|v| v.to_string()))
                    .unwrap_or_default(),
            ))
        },
        |it, st, n, v| {
            let text = it.to_string(&v)?;
            let mut s = st.borrow_mut();
            match s.doc.tag_name(n).to_string().as_str() {
                "select" => {
                    // Selects the first option with that value (none if no
                    // option matches), as `select.value = …` does.
                    let options = select_options(&s.doc, n);
                    let target = options.iter().copied().find(|o| option_value(&s.doc, *o) == text);
                    for o in options {
                        if Some(o) == target {
                            s.doc.set_attr(o, "selected", "");
                        } else {
                            s.doc.remove_attr(o, "selected");
                        }
                    }
                    s.mark_sibling_scope_dirty(n);
                    return Ok(());
                }
                "textarea" => {
                    s.form_values.insert(n, text.clone());
                    s.doc.set_text_content(n, &text);
                }
                _ => {
                    s.form_values.insert(n, text.clone());
                    s.doc.set_attr(n, "value", &text);
                }
            }
            // Setting the value from script puts the caret at the end.
            let len = text.chars().count();
            s.carets.insert(n, (len, len));
            s.mark_sibling_scope_dirty(n);
            Ok(())
        },
    );
    getset(
        it,
        obj,
        "checked",
        state,
        node,
        |_, st, n| {
            let s = st.borrow();
            let checked = s.checked.get(&n).copied().unwrap_or_else(|| s.doc.attr(n, "checked").is_some());
            Ok(Value::Bool(checked))
        },
        |_, st, n, v| {
            let mut s = st.borrow_mut();
            let checked = v.truthy();
            s.checked.insert(n, checked);
            if checked {
                s.doc.set_attr(n, "checked", "");
            } else {
                s.doc.remove_attr(n, "checked");
            }
            s.mark_sibling_scope_dirty(n);
            Ok(())
        },
    );
    getset(
        it,
        obj,
        "disabled",
        state,
        node,
        |_, st, n| Ok(Value::Bool(st.borrow().doc.attr(n, "disabled").is_some())),
        |_, st, n, v| {
            let mut s = st.borrow_mut();
            if v.truthy() {
                s.doc.set_attr(n, "disabled", "");
            } else {
                s.doc.remove_attr(n, "disabled");
            }
            s.mark_sibling_scope_dirty(n);
            if s.doc.tag_name(n) == "link" {
                s.mark_sheets_dirty();
            }
            Ok(())
        },
    );
    getter(it, obj, "href", state, node, |_, st, n| {
        let s = st.borrow();
        Ok(Value::string(s.doc.attr(n, "href").map(|v| s.resolve(v).to_string()).unwrap_or_default()))
    });
    getter(it, obj, "src", state, node, |_, st, n| {
        let s = st.borrow();
        Ok(Value::string(s.doc.attr(n, "src").map(|v| s.resolve(v).to_string()).unwrap_or_default()))
    });
    getset(
        it,
        obj,
        "href",
        state,
        node,
        |_, st, n| {
            let s = st.borrow();
            Ok(Value::string(s.doc.attr(n, "href").map(|v| s.resolve(v).to_string()).unwrap_or_default()))
        },
        |it, st, n, v| { set_attribute(st, n, "href", &it.to_string(&v)?); Ok(()) },
    );
    getset(
        it,
        obj,
        "src",
        state,
        node,
        |_, st, n| {
            let s = st.borrow();
            Ok(Value::string(s.doc.attr(n, "src").map(|v| s.resolve(v).to_string()).unwrap_or_default()))
        },
        |it, st, n, v| { set_attribute(st, n, "src", &it.to_string(&v)?); Ok(()) },
    );
    getter(it, obj, "children", state, node, |it, st, n| {
        let children = st.borrow().element_children(n);
        Ok(crate::bindings::collection(it, st, children, "HTMLCollection"))
    });
    getter(it, obj, "childNodes", state, node, |it, st, n| {
        let children = st.borrow().doc.children(n).to_vec();
        Ok(crate::bindings::collection(it, st, children, "NodeList"))
    });
    getter(it, obj, "content", state, node, |it, st, n| {
        // A template's content is a real DocumentFragment holding inert
        // children. Returning the template itself makes Polymer's template
        // parsing recurse forever and breaks importNode/stamping.
        let tag = st.borrow().doc.tag_name(n).to_string();
        if tag != "template" {
            // `HTMLMetaElement.content` reflects its content attribute; every
            // other element has no `content` IDL property.
            if tag == "meta" {
                let text = st.borrow().doc.attr(n, "content").unwrap_or("").to_string();
                return Ok(Value::string(text));
            }
            return Ok(Value::Undefined);
        }
        // The parser already moved the template's markup into the fragment;
        // a template made by script starts with an empty one.
        let frag = st.borrow_mut().doc.template_content(n);
        Ok(wrap(it, st, frag))
    });
    getter(it, obj, "shadowRoot", state, node, |it, st, n| {
        // Read everything under one scoped borrow: a matching guard holds its
        // temporary `Ref` until the arm ends, and `wrap` needs the state
        // mutably, so wrapping from a guard panicked with "RefCell already
        // borrowed" as soon as declarative shadow roots existed.
        let found = {
            let s = st.borrow();
            s.doc.shadow_root(n).and_then(|root| {
                let open = s.shadow_modes.get(&root).map(|m| m == "open").unwrap_or(true);
                if open {
                    Some(root)
                } else {
                    None
                }
            })
        };
        Ok(found.map(|root| wrap(it, st, root)).unwrap_or(Value::Null))
    });
    getset(
        it,
        obj,
        "host",
        state,
        node,
        |it, st, n| {
            let host = st
                .borrow()
                .host_overrides
                .get(&n)
                .copied()
                .or_else(|| st.borrow().doc.host_of(n));
            Ok(host.map(|h| wrap(it, st, h)).unwrap_or(Value::Null))
        },
        |it, st, n, v| {
            if let Ok(host) = node_of(it, &v) {
                st.borrow_mut().host_overrides.insert(n, host);
                st.borrow_mut().doc.set_shadow_host(n, host);
            }
            Ok(())
        },
    );
    // HTMLHyperlinkElementUtils: anchors and areas reflect the components of
    // their resolved `href` (HTML spec §4.6.7, §4.8.13). Code that builds
    // navigation targets reads these directly, so an absent property is not
    // interchangeable with an empty one. These are installed after the
    // element/shadow-root `host` plumbing so the URL meaning wins.
    let is_hyperlink = {
        let s = state.borrow();
        matches!(s.doc.tag_name(node), "a" | "area")
    };
    if is_hyperlink {
        for name in [
            "protocol", "host", "hostname", "port", "pathname", "search", "hash", "origin",
            "username", "password",
        ] {
            getter(it, obj, name, state, node, move |_, st, n| {
                let s = st.borrow();
                let Some(raw) = s.doc.attr(n, "href") else {
                    return Ok(Value::string(""));
                };
                let url = s.resolve(raw);
                let value = match name {
                    "protocol" => format!("{}:", url.scheme),
                    "host" => match url.port {
                        Some(p) => format!("{}:{p}", url.host),
                        None => url.host.clone(),
                    },
                    "hostname" => url.host.clone(),
                    "port" => url.port.map(|p| p.to_string()).unwrap_or_default(),
                    "pathname" => url.path.clone(),
                    "search" => url.query.as_ref().map(|q| format!("?{q}")).unwrap_or_default(),
                    "hash" => url.fragment.as_ref().map(|f| format!("#{f}")).unwrap_or_default(),
                    "origin" => match url.origin() {
                        Some(o) => {
                            let default_port = (o.scheme == "http" && o.port == 80)
                                || (o.scheme == "https" && o.port == 443)
                                || (o.scheme == "ws" && o.port == 80)
                                || (o.scheme == "wss" && o.port == 443);
                            if default_port {
                                format!("{}://{}", o.scheme, o.host)
                            } else {
                                format!("{}://{}:{}", o.scheme, o.host, o.port)
                            }
                        }
                        None => "null".into(),
                    },
                    "username" => url.username.clone(),
                    "password" => url.password.clone(),
                    _ => String::new(),
                };
                Ok(Value::string(value))
            });
        }
        method(it, obj, "toString", 0, state, node, |_, st, n, _args| {
            let s = st.borrow();
            Ok(Value::string(
                s.doc.attr(n, "href").map(|v| s.resolve(v).to_string()).unwrap_or_default(),
            ))
        });
    }
    getter(it, obj, "shadowRoot", state, node, |it, st, n| {
        // Everything is read inside this block: a `Ref` bound with `let` lives
        // until the end of the closure, so wrapping while it was alive panicked
        // with "RefCell already borrowed" as soon as declarative shadow roots
        // gave pages a `shadowRoot` to read.
        let (root, closed) = {
            let s = st.borrow();
            let root = s.doc.shadow_roots.get(&n).copied();
            let closed = root
                .and_then(|r| s.shadow_modes.get(&r))
                .map(|m| m == "closed")
                .unwrap_or(false);
            (root, closed)
        };
        Ok(if closed {
            Value::Null
        } else {
            root.map(|r| wrap(it, st, r)).unwrap_or(Value::Null)
        })
    });
    getter(it, obj, "assignedSlot", state, node, |it, st, n| {
        let slot = st.borrow().doc.assigned_slot.get(&n).copied();
        Ok(slot.map(|s| wrap(it, st, s)).unwrap_or(Value::Null))
    });
    getter(it, obj, "mode", state, node, |_, st, n| {
        let mode = st.borrow().shadow_modes.get(&n).cloned().unwrap_or_else(|| "open".into());
        Ok(Value::string(mode))
    });
    method(it, obj, "attachShadow", 1, state, node, |it, st, n, args| {
        let init = arg(&args, 0);
        let Some(mode) = it
            .get_member(init, "mode")
            .ok()
            .and_then(|v| v.as_str().map(|s| s.to_string()))
        else {
            return Err(JsError::type_error(
                "Failed to execute 'attachShadow': mode must be 'open' or 'closed'.",
            ));
        };
        if mode != "open" && mode != "closed" {
            return Err(JsError::type_error(
                "Failed to execute 'attachShadow': mode must be 'open' or 'closed'.",
            ));
        }
        // The spec only allows a fixed set of HTML elements and custom
        // elements (a hyphen in the local name) to host a shadow tree.
        let tag = st.borrow().doc.tag_name(n).to_string();
        let allowed = matches!(
            tag.as_str(),
            "article" | "aside" | "blockquote" | "body" | "div" | "footer" | "h1"
                | "h2" | "h3" | "h4" | "h5" | "h6" | "header" | "main" | "nav"
                | "p" | "section" | "span"
        ) || tag.contains('-');
        if !allowed {
            let err = it.object();
            if let Some(o) = err.as_object().cloned() {
                define(&o, "name", Value::string("NotSupportedError"));
                define(
                    &o,
                    "message",
                    Value::string(format!(
                        "Failed to execute 'attachShadow' on 'Element': This element does not support shadow trees ({tag})."
                    )),
                );
            }
            return Err(JsError::throw(err));
        }
        if st.borrow().doc.shadow_roots.contains_key(&n) {
            let err = it.object();
            if let Some(o) = err.as_object().cloned() {
                define(&o, "name", Value::string("NotSupportedError"));
                define(
                    &o,
                    "message",
                    Value::string("Shadow root cannot be created on a host which already hosts a shadow tree."),
                );
            }
            return Err(JsError::throw(err));
        }
        let root = st.borrow_mut().doc.attach_shadow(n);
        st.borrow_mut().shadow_modes.insert(root, mode);
        st.borrow_mut().doc.distribute_slots();
        // Only the host's rendering changes (its children now come from the
        // shadow tree): restyle that subtree, not the document.
        st.borrow_mut().mark_node_dirty(n);
        let wrapper = wrap(it, st, root);
        if let Some(o) = wrapper.as_object().cloned() {
            let scope = n;
            let st_get = st.clone();
            let get = it.native("get adoptedStyleSheets", 0, move |it, _, _| {
                let entries: Vec<(usize, String)> = st_get
                    .borrow()
                    .adopted_sheets
                    .iter()
                    .enumerate()
                    .filter(|(_, e)| e.0 == Some(scope))
                    .map(|(i, e)| (i, e.1.clone()))
                    .collect();
                let mut sheets = Vec::new();
                for (idx, _) in entries {
                    let sheet = it.object();
                    if let Some(so) = sheet.as_object().cloned() {
                        for name in ["replace", "replaceSync"] {
                            let st2 = st_get.clone();
                            define(
                                &so,
                                name,
                                it.native(name, 1, move |it, _, args| {
                                    let css = args
                                        .first()
                                        .map(|v| it.to_string(v))
                                        .transpose()?
                                        .unwrap_or_default();
                                    let mut s = st2.borrow_mut();
                                    if let Some(e) = s.adopted_sheets.get_mut(idx) {
                                        e.1 = css;
                                    }
                                    s.mark_dirty();
                                    Ok(Value::Undefined)
                                }),
                            );
                        }
                        let st3 = st_get.clone();
                        define_accessor(
                            &so,
                            "text",
                            Some(it.native("get text", 0, move |_, _, _| {
                                Ok(Value::string(
                                    st3.borrow()
                                        .adopted_sheets
                                        .get(idx)
                                        .map(|e| e.1.clone())
                                        .unwrap_or_default(),
                                ))
                            })),
                            None,
                            false,
                        );
                    }
                    sheets.push(sheet);
                }
                Ok(it.array_from(sheets))
            });
            let st_set = st.clone();
            let set = it.native("set adoptedStyleSheets", 1, move |it, _, args| {
                let v = args.first().cloned().unwrap_or(Value::Undefined);
                let lenv = it.get_member(v.clone(), "length")?;
                let len = it.to_string(&lenv)?.parse::<f64>().unwrap_or(0.0) as usize;
                let mut items: Vec<(Value, String)> = Vec::new();
                for i in 0..len {
                    let el = it.get_member(v.clone(), &i.to_string())?;
                    if el.is_undefined() {
                        continue;
                    }
                    let tv = it.get_member(el.clone(), "text")?;
                    items.push((el, it.to_string(&tv)?));
                }
                let base;
                {
                    let mut s = st_set.borrow_mut();
                    s.adopted_sheets.retain(|e| e.0 != Some(scope));
                    base = s.adopted_sheets.len();
                    for (_, text) in &items {
                        s.adopted_sheets.push((Some(scope), text.clone()));
                    }
                    s.mark_dirty();
                }
                for (i, (el, _)) in items.iter().enumerate() {
                    if let Ok(f) = it.get_member(el.clone(), "__veyraReset") {
                        if f.is_callable() {
                            let _ = it.call_value(&f, el.clone(), vec![]);
                        }
                    }
                    if let Ok(f) = it.get_member(el.clone(), "__veyraAdopt") {
                        if f.is_callable() {
                            let _ =
                                it.call_value(&f, el.clone(), vec![Value::Number((base + i) as f64)]);
                        }
                    }
                }
                Ok(Value::Undefined)
            });
            define_accessor(&o, "adoptedStyleSheets", Some(get), Some(set), false);
        }
        Ok(wrapper)
    });
    method(it, obj, "assignedNodes", 1, state, node, |it, st, n, args| {
        let flatten = args.first().map(|v| v.truthy()).unwrap_or(false);
        let mut nodes = st.borrow().doc.slot_assignments.get(&n).cloned().unwrap_or_default();
        if flatten {
            let mut out = Vec::new();
            for id in nodes {
                let mut stack = vec![id];
                while let Some(cur) = stack.pop() {
                    out.push(cur);
                    let kids = st.borrow().doc.rendered_children(cur);
                    stack.extend(kids.into_iter().rev());
                }
            }
            nodes = out;
        }
        Ok(wrappers(it, st, nodes))
    });
    // ShadowRoot is a DocumentFragment that also supports element lookups.
    if state.borrow().doc.is_shadow_root(node) {
        method(it, obj, "getElementById", 1, state, node, |it, st, r, args| {
            let id = it.to_string(&arg(&args, 0))?;
            let sel = format!("#{}", css_escape(&id));
            let found = st.borrow().doc.query_selector(r, &sel);
            Ok(found.map(|n| wrap(it, st, n)).unwrap_or(Value::Null))
        });
    }
    method(it, obj, "assignedElements", 1, state, node, |it, st, n, _| {
        let nodes: Vec<NodeId> = st
            .borrow()
            .doc
            .slot_assignments
            .get(&n)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|id| st.borrow().doc.node(*id).map(|x| x.is_element()).unwrap_or(false))
            .collect();
        Ok(wrappers(it, st, nodes))
    });
    getter(it, obj, "childElementCount", state, node, |_, st, n| {
        Ok(Value::Number(st.borrow().element_children(n).len() as f64))
    });
    for (name, which) in [
        ("parentNode", 0u8),
        ("parentElement", 0),
        ("firstChild", 2),
        ("lastChild", 3),
        ("nextSibling", 4),
        ("previousSibling", 5),
        ("firstElementChild", 6),
        ("lastElementChild", 7),
        ("nextElementSibling", 8),
        ("previousElementSibling", 9),
    ] {
        getter(it, obj, name, state, node, move |it, st, n| {
            // Drop the document borrow before `wrap`, which mutates the
            // wrapper cache.
            let found = {
                let s = st.borrow();
                match which {
                    0 => s.doc.parent(n),
                    2 => s.doc.children(n).first().copied(),
                    3 => s.doc.children(n).last().copied(),
                    4 => sibling(&s.doc, n, true),
                    5 => sibling(&s.doc, n, false),
                    6 => s.element_children(n).first().copied(),
                    7 => s.element_children(n).last().copied(),
                    8 => element_sibling(&s, n, true),
                    9 => element_sibling(&s, n, false),
                    _ => None,
                }
            };
            Ok(found.map(|c| wrap(it, st, c)).unwrap_or(Value::Null))
        });
    }
    getter(it, obj, "ownerDocument", state, node, |it, st, _| {
        // Release the document borrow before wrapping: `wrap` mutates the
        // wrapper cache and would otherwise hit an overlapping RefCell borrow.
        let root = st.borrow().doc.root;
        Ok(wrap(it, st, root))
    });
    getter(it, obj, "isConnected", state, node, |_, st, n| {
        Ok(Value::Bool(st.borrow().doc.is_in_document(n)))
    });
    getter(it, obj, "classList", state, node, |it, st, n| Ok(crate::style_api::make_class_list(it, st, n)));
    getter(it, obj, "style", state, node, |it, st, n| Ok(crate::style_api::make_style(it, st, n)));
    getter(it, obj, "dataset", state, node, |it, st, n| {
        // A live DOMStringMap over the data-* attributes (the prelude's
        // Proxy): `el.dataset.state = "open"` must reach the attribute.
        let factory = it
            .get_member(Value::Object(it.global.clone()), "__veyraDataset")
            .unwrap_or(Value::Undefined);
        if factory.is_callable() {
            let el = wrap(it, st, n);
            return it.call_value(&factory, Value::Undefined, vec![el]);
        }
        Ok(crate::style_api::make_dataset(it, st, n))
    });
    getter(it, obj, "attributes", state, node, |it, st, n| {
        let attrs = st.borrow().doc.attr_pairs(n).to_vec();
        let mut out = Vec::new();
        for (name, value) in attrs {
            let a = it.object();
            if let Some(o) = a.as_object() {
                let local = name.split_once(':').map(|(_, local)| local).unwrap_or(&name);
                veyra_js::value::define(o, "name", Value::string(name.clone()));
                veyra_js::value::define(o, "localName", Value::string(local.to_string()));
                veyra_js::value::define(o, "value", Value::string(value));
            }
            out.push(a);
        }
        let arr = it.array_from(out);
        if let Some(o) = arr.as_object().cloned() {
            define(&o, "item", it.native("item", 1, |it, this, args| {
                let i = arg(&args, 0).to_number();
                let len = it.get_member(this.clone(), "length")?.to_number();
                if !(0.0..len).contains(&i) { return Ok(Value::Null); }
                it.get_member(this, &(i as usize).to_string())
            }));
            define(&o, "getNamedItem", it.native("getNamedItem", 1, move |it, this, args| {
                let wanted = it.to_string(&arg(&args, 0))?;
                let len = it.get_member(this.clone(), "length")?.to_number() as usize;
                for i in 0..len {
                    let item = it.get_member(this.clone(), &i.to_string())?;
                    let name = it.get_member(item.clone(), "name").ok().and_then(|v| v.as_str().map(str::to_string));
                    if name.as_deref() == Some(wanted.as_str()) {
                        return Ok(item);
                    }
                }
                Ok(Value::Null)
            }));
            define(&o, "getNamedItemNS", it.native("getNamedItemNS", 2, move |it, this, args| {
                let wanted = it.to_string(&arg(&args, 1))?;
                let len = it.get_member(this.clone(), "length")?.to_number() as usize;
                for i in 0..len {
                    let item = it.get_member(this.clone(), &i.to_string())?;
                    let name = it.get_member(item.clone(), "localName").ok().and_then(|v| v.as_str().map(str::to_string));
                    if name.as_deref() == Some(wanted.as_str()) {
                        return Ok(item);
                    }
                }
                Ok(Value::Null)
            }));
        }
        Ok(arr)
    });
    for (name, field) in [
        ("offsetWidth", 0u8),
        ("offsetHeight", 1),
        ("offsetTop", 2),
        ("offsetLeft", 3),
        ("clientWidth", 4),
        ("clientHeight", 5),
        ("scrollWidth", 6),
        ("scrollHeight", 7),
        ("scrollTop", 8),
        ("scrollLeft", 9),
    ] {
        getset(
            it,
            obj,
            name,
            state,
            node,
            move |_, st, n| {
            // scrollTop/scrollLeft are the current scroll offset already kept
            // in state; reading them does not need pending boxes. Forcing a
            // layout here made every scroll handler read after a DOM edit lay
            // out the page. Sizes and positions still flush below.
            if field <= 7 {
                if let Some(v) = crate::page::Page::quick_geometry_value(st, n, field) {
                    return Ok(Value::Number(v));
                }
                crate::page::Page::flush_layout(st);
                if field == 6 || field == 7 {
                    // A pending transform can change a scroll container's
                    // overflow extent only when the transformed node is the
                    // container or inside it. Apply the transform in that
                    // case; otherwise the cached scroll size is exact.
                    let affects_scroll = {
                        let s = st.borrow();
                        s.transform_dirty.iter().any(|d| {
                            let mut cur = Some(*d);
                            let mut inside = false;
                            while let Some(c) = cur {
                                if c == n {
                                    inside = true;
                                    break;
                                }
                                cur = s.doc.parent(c);
                            }
                            inside
                        })
                    };
                    if affects_scroll {
                        crate::page::Page::flush_pending_transforms(st);
                    }
                }
            }
            let s = st.borrow();
            let metrics = s.layout_metrics().get(&n).copied().unwrap_or_default();
            let rect = metrics.border_box;
            // `clientWidth`/`clientHeight` are the padding box: borders and a
            // classic scrollbar are excluded. `scrollWidth`/`scrollHeight` are
            // the overflow extent, never smaller than the client box.
            let style = s.styles.style(n);
            // CSSOM: a non-replaced inline box has no client or scroll size.
            let replaced = matches!(
                s.doc.tag_name(n),
                "img" | "svg" | "video" | "canvas" | "iframe" | "object"
            );
            if style.display == veyra_css::values::Display::Inline && !replaced {
                return Ok(Value::Number(0.0));
            }
            // The platform's scrollbars are overlays (they take no space), so
            // the client box is exactly the padding box.
            let pad = rect.inset(&metrics.border);
            // CSSOM View: the root element's client box is the viewport, not
            // its own (potentially 2000px tall) padding box. Full-screen
            // layouts read `documentElement.clientHeight`.
            let is_root = s.doc.document_element() == Some(n);
            // The root's padding box is as wide as the viewport minus a
            // reserved `scrollbar-gutter`, so keep its own width but take the
            // viewport's height.
            let (client_w, client_h) = if is_root {
                (pad.w.max(0.0), s.viewport.h.max(0.0))
            } else {
                (pad.w.max(0.0), pad.h.max(0.0))
            };
            // The document's scroll size covers every overflowing descendant,
            // not just the root element's border box.
            let scroll_w = if is_root {
                client_w.max(s.content_size.w - metrics.border.horizontal())
            } else {
                client_w.max(metrics.scroll.w)
            };
            let scroll_h = if is_root {
                client_h.max(s.content_size.h - metrics.border.vertical())
            } else {
                client_h.max(metrics.scroll.h)
            };
            // Chromium's metrics are integers: the layout unit is rounded.
            let px = |v: f32| v.round() as f64;
            let scroller = is_document_scroller(&s, n);
            let off = if scroller {
                s.scroll
            } else {
                s.element_scroll.get(&n).copied().unwrap_or(Point::ZERO)
            };
            let scroll_top = off.y as f64;
            let scroll_left = off.x as f64;
            Ok(Value::Number(match field {
                0 => px(rect.w),
                1 => px(rect.h),
                2 => px(rect.y),
                3 => px(rect.x),
                4 => px(client_w),
                5 => px(client_h),
                6 => px(scroll_w),
                7 => px(scroll_h),
                8 => scroll_top,
                9 => scroll_left,
                _ => 0.0,
            }))
            },
            move |it, st, n, v| {
                if field == 8 || field == 9 {
                    let val = it.to_number_value(&v).unwrap_or(0.0) as f32;
                    if field == 8 {
                        set_element_scroll(st, n, None, Some(val), false);
                    } else {
                        set_element_scroll(st, n, Some(val), None, false);
                    }
                }
                Ok(())
            },
        );
    }

    method(it, obj, "getAttribute", 1, state, node, |it, st, n, args| {
        let name = it.to_string(&arg(&args, 0))?;
        let v = st.borrow().doc.attr(n, &name).map(|v| v.to_string());
        Ok(v.map(Value::string).unwrap_or(Value::Null))
    });
    // Namespaced attribute methods. Tree walkers and templating helpers call
    // these unconditionally, so they must exist even though Veyra stores
    // attributes without namespaces.
    method(it, obj, "getAttributeNS", 2, state, node, |it, st, n, args| {
        let name = it.to_string(&arg(&args, 1))?;
        let local = name.rsplit(':').next().unwrap_or(&name).to_string();
        let v = st.borrow().doc.attr(n, &local).map(|v| v.to_string());
        Ok(v.map(Value::string).unwrap_or(Value::Null))
    });
    method(it, obj, "setAttributeNS", 3, state, node, |it, st, n, args| {
        let name = it.to_string(&arg(&args, 1))?;
        let local = name.rsplit(':').next().unwrap_or(&name).to_string();
        let value = it.to_string(&arg(&args, 2))?;
        set_attribute(st, n, &local, &value);
        Ok(Value::Undefined)
    });
    method(it, obj, "removeAttributeNS", 2, state, node, |it, st, n, args| {
        let name = it.to_string(&arg(&args, 1))?;
        let local = name.rsplit(':').next().unwrap_or(&name).to_string();
        st.borrow_mut().doc.remove_attr(n, &local);
        Ok(Value::Undefined)
    });
    method(it, obj, "hasAttributeNS", 2, state, node, |it, st, n, args| {
        let name = it.to_string(&arg(&args, 1))?;
        let local = name.rsplit(':').next().unwrap_or(&name).to_string();
        Ok(Value::Bool(st.borrow().doc.attr(n, &local).is_some()))
    });
    method(it, obj, "getAttributeNames", 0, state, node, |it, st, n, _| {
        let names: Vec<Value> = st
            .borrow()
            .doc
            .attrs(n)
            .iter()
            .map(|(k, _)| Value::string(k.clone()))
            .collect();
        Ok(it.array_from(names))
    });
    method(it, obj, "setAttribute", 2, state, node, |it, st, n, args| {
        let name = it.to_string(&arg(&args, 0))?;
        let value = it.to_string(&arg(&args, 1))?;
        set_attribute(st, n, &name, &value);
        Ok(Value::Undefined)
    });
    method(it, obj, "removeAttribute", 1, state, node, |it, st, n, args| {
        let name = it.to_string(&arg(&args, 0))?;
        let mut s = st.borrow_mut();
        let old = s.doc.attr(n, &name).map(|v| v.to_string());
        // Removing an attribute that is not there is a no-op, not a mutation.
        if old.is_none() {
            return Ok(Value::Undefined);
        }
        s.doc.remove_attr(n, &name);
        if s
            .observed_attributes
            .get(&n)
            .map(|attrs| attrs.iter().any(|a| a == &name))
            .unwrap_or(false)
        {
            s.attribute_changes.push((n, name.clone(), old, None));
        }
        s.note_mutation(Mutation {
            kind: "attributes",
            target: n,
            added: vec![],
            removed: vec![],
            attribute: Some(name),
        });
        Ok(Value::Undefined)
    });
    method(it, obj, "hasAttribute", 1, state, node, |it, st, n, args| {
        let name = it.to_string(&arg(&args, 0))?;
        Ok(Value::Bool(st.borrow().doc.attr(n, &name).is_some()))
    });
    method(it, obj, "toggleAttribute", 1, state, node, |it, st, n, args| {
        let name = it.to_string(&arg(&args, 0))?;
        let mut s = st.borrow_mut();
        let has = s.doc.attr(n, &name).is_some();
        if has {
            s.doc.remove_attr(n, &name);
        } else {
            s.doc.set_attr(n, &name, "");
        }
        s.note_mutation(Mutation {
            kind: "attributes",
            target: n,
            added: vec![],
            removed: vec![],
            attribute: Some(name),
        });
        Ok(Value::Bool(!has))
    });
    method(it, obj, "appendChild", 1, state, node, |it, st, n, args| {
        let child = node_of(it, &arg(&args, 0))?;
        append_child(it, st, n, child)?;
        Ok(arg(&args, 0))
    });
    method(it, obj, "insertBefore", 2, state, node, |it, st, n, args| {
        let child = node_of(it, &arg(&args, 0))?;
        let reference = match args.get(1) {
            Some(Value::Null) | Some(Value::Undefined) | None => None,
            Some(v) => Some(node_of(it, v)?),
        };
        // Inserting a DocumentFragment moves its children, not the fragment.
        let fragment_children = {
            let s = st.borrow();
            if s.doc.tag_name(child) == "fragment" {
                Some(s.doc.children(child).to_vec())
            } else {
                None
            }
        };
        if let Some(children) = fragment_children {
            let connected = st.borrow().doc.is_in_document(n);
            for c in children {
                {
                    let mut s = st.borrow_mut();
                    s.doc.insert_before(n, c, reference);
                    s.note_mutation(Mutation { kind: "childList", target: n, added: vec![c], removed: vec![], attribute: None });
                }
                set_shady_parent(it, st, c, n);
                if connected {
                    crate::bindings::connect_subtree(it, st, c);
                    scripts_connected(it, st, c);
                }
            }
            return Ok(arg(&args, 0));
        }
        let connected = st.borrow().doc.is_in_document(n);
        {
            let mut s = st.borrow_mut();
            s.doc.insert_before(n, child, reference);
            s.note_mutation(Mutation { kind: "childList", target: n, added: vec![child], removed: vec![], attribute: None });
        }
        set_shady_parent(it, st, child, n);
        if connected {
            scripts_connected(it, st, child);
        }
        Ok(arg(&args, 0))
    });
    method(it, obj, "removeChild", 1, state, node, |it, st, n, args| {
        let child = node_of(it, &arg(&args, 0))?;
        retain_slotted_child(st, n, child);
        if st.borrow().doc.tag_name(child) == "script"
            && !st.borrow().executed_scripts.contains(&child)
            && st.borrow().doc.attr(child, "src").is_some()
        {
            st.borrow_mut().pending_scripts.push(child);
        }
        {
            let mut s = st.borrow_mut();
            s.doc.remove(child);
            s.note_mutation(Mutation { kind: "childList", target: n, added: vec![], removed: vec![child], attribute: None });
        }
        clear_shady_parent(it, st, child);
        crate::bindings::disconnect_subtree(it, st, child);
        Ok(arg(&args, 0))
    });
    method(it, obj, "replaceChild", 2, state, node, |it, st, n, args| {
        let new_child = node_of(it, &arg(&args, 0))?;
        let old = node_of(it, &arg(&args, 1))?;
        let mut s = st.borrow_mut();
        s.doc.replace_child(n, new_child, old);
        s.note_mutation(Mutation { kind: "childList", target: n, added: vec![new_child], removed: vec![old], attribute: None });
        drop(s);
        set_shady_parent(it, st, new_child, n);
        clear_shady_parent(it, st, old);
        Ok(arg(&args, 1))
    });
    method(it, obj, "normalize", 0, state, node, |_it, st, n, _args| {
        let mut s = st.borrow_mut();
        let mut removed = Vec::new();
        normalize_subtree(&mut s.doc, n, &mut removed);
        if !removed.is_empty() {
            s.note_mutation(Mutation {
                kind: "childList",
                target: n,
                added: vec![],
                removed,
                attribute: None,
            });
        }
        Ok(Value::Undefined)
    });
    method(it, obj, "append", 1, state, node, |it, st, n, args| {
        for v in args {
            if let Value::String(text) = &v {
                let mut s = st.borrow_mut();
                let t = s.doc.alloc(NodeType::Text(text.to_string()));
                s.doc.append(n, t);
                s.note_mutation(Mutation { kind: "childList", target: n, added: vec![t], removed: vec![], attribute: None });
            } else {
                let child = node_of(it, &v)?;
                append_child(it, st, n, child)?;
            }
        }
        Ok(Value::Undefined)
    });
    method(it, obj, "prepend", 1, state, node, |it, st, n, args| {
        // The insertion point is the first child that is not itself being
        // moved: `body.prepend(body.firstChild)` must be a no-op, not a move
        // to the end (which is what inserting before the node itself did).
        let mut ids: Vec<Option<NodeId>> = Vec::with_capacity(args.len());
        for v in &args {
            if matches!(v, Value::String(_)) {
                ids.push(None);
            } else {
                ids.push(Some(node_of(it, v)?));
            }
        }
        let moving: Vec<NodeId> = ids.iter().flatten().copied().collect();
        let reference = st
            .borrow()
            .doc
            .children(n)
            .iter()
            .copied()
            .find(|c| !moving.contains(c));
        for (i, v) in args.iter().enumerate() {
            let child = match ids[i] {
                Some(id) => id,
                None => {
                    let text = it.to_string(v)?;
                    let mut s = st.borrow_mut();
                    s.doc.alloc(NodeType::Text(text))
                }
            };
            {
                let mut s = st.borrow_mut();
                s.doc.insert_before(n, child, reference);
                s.note_mutation(Mutation { kind: "childList", target: n, added: vec![child], removed: vec![], attribute: None });
            }
            set_shady_parent(it, st, child, n);
        }
        Ok(Value::Undefined)
    });
    // `replaceChildren()` is the standard way to swap a container's contents;
    // React's hydration and web-component upgrades call it for every render.
    method(it, obj, "replaceChildren", 0, state, node, |it, st, n, args| {
        let old: Vec<NodeId> = st.borrow().doc.children(n).to_vec();
        if !old.is_empty() {
            let mut s = st.borrow_mut();
            for child in &old {
                s.doc.remove(*child);
            }
            s.note_mutation(Mutation { kind: "childList", target: n, added: vec![], removed: old.clone(), attribute: None });
        }
        for child in &old {
            clear_shady_parent(it, st, *child);
            crate::bindings::disconnect_subtree(it, st, *child);
        }
        for v in args {
            if let Value::String(text) = &v {
                let mut s = st.borrow_mut();
                let t = s.doc.alloc(NodeType::Text(text.to_string()));
                s.doc.append(n, t);
                s.note_mutation(Mutation { kind: "childList", target: n, added: vec![t], removed: vec![], attribute: None });
            } else {
                let child = node_of(it, &v)?;
                append_child(it, st, n, child)?;
            }
        }
        Ok(Value::Undefined)
    });
    method(it, obj, "remove", 0, state, node, |it, st, n, _| {
        {
            let mut s = st.borrow_mut();
            let parent = s.doc.parent(n);
            s.doc.remove(n);
            if let Some(p) = parent {
                s.note_mutation(Mutation { kind: "childList", target: p, added: vec![], removed: vec![n], attribute: None });
            }
        }
        crate::bindings::disconnect_subtree(it, st, n);
        Ok(Value::Undefined)
    });
    // ChildNode.replaceWith / before / after take any mix of nodes and
    // strings (strings become text nodes), inserted in argument order.
    method(it, obj, "replaceWith", 1, state, node, |it, st, n, args| {
        let nodes = nodes_from_args(it, st, &args)?;
        let mut s = st.borrow_mut();
        if let Some(parent) = s.doc.parent(n) {
            for &x in &nodes {
                if x != n {
                    s.doc.insert_before(parent, x, Some(n));
                }
            }
            if !nodes.contains(&n) {
                s.doc.remove(n);
            }
            s.note_mutation(Mutation { kind: "childList", target: parent, added: nodes, removed: vec![n], attribute: None });
        }
        Ok(Value::Undefined)
    });
    method(it, obj, "before", 1, state, node, |it, st, n, args| {
        let nodes = nodes_from_args(it, st, &args)?;
        let mut s = st.borrow_mut();
        if let Some(parent) = s.doc.parent(n) {
            for &x in &nodes {
                if x != n {
                    s.doc.insert_before(parent, x, Some(n));
                }
            }
            s.note_mutation(Mutation { kind: "childList", target: parent, added: nodes, removed: vec![], attribute: None });
        }
        Ok(Value::Undefined)
    });
    method(it, obj, "after", 1, state, node, |it, st, n, args| {
        let nodes = nodes_from_args(it, st, &args)?;
        let mut s = st.borrow_mut();
        if let Some(parent) = s.doc.parent(n) {
            // The first following sibling that is not itself being moved.
            let mut next = sibling(&s.doc, n, true);
            while let Some(x) = next {
                if !nodes.contains(&x) {
                    break;
                }
                next = sibling(&s.doc, x, true);
            }
            for &x in &nodes {
                if x == n {
                    continue;
                }
                match next {
                    Some(next) => s.doc.insert_before(parent, x, Some(next)),
                    None => s.doc.append(parent, x),
                }
            }
            s.note_mutation(Mutation { kind: "childList", target: parent, added: nodes, removed: vec![], attribute: None });
        }
        Ok(Value::Undefined)
    });
    method(it, obj, "addEventListener", 2, state, node, |it, st, n, args| {
        crate::event_api::add_listener(it, st, n, &args)
    });
    method(it, obj, "removeEventListener", 2, state, node, |it, st, n, args| {
        crate::event_api::remove_listener(it, st, n, &args)
    });
    method(it, obj, "dispatchEvent", 1, state, node, |it, st, n, args| {
        let ev = arg(&args, 0);
        let prevented = crate::event_api::dispatch_event_object(it, st, n, "event", Some(ev))?;
        Ok(Value::Bool(!prevented))
    });
    method(it, obj, "click", 0, state, node, |it, st, n, _| {
        dispatch_event(it, st, n, "click")?;
        Ok(Value::Undefined)
    });
    method(it, obj, "cloneNode", 1, state, node, |it, st, n, args| {
        let deep = args.first().map(|v| v.truthy()).unwrap_or(false);
        let clone = {
            let mut s = st.borrow_mut();
            clone_dom(&mut s.doc, n, deep)
        };
        Ok(wrap(it, st, clone))
    });
    method(it, obj, "querySelector", 1, state, node, |it, st, n, args| {
        let sel = it.to_string(&arg(&args, 0))?;
        let found = st.borrow().doc.query_selector(n, &sel);
        Ok(found.map(|id| wrap(it, st, id)).unwrap_or(Value::Null))
    });
    method(it, obj, "querySelectorAll", 1, state, node, |it, st, n, args| {
        let sel = it.to_string(&arg(&args, 0))?;
        let nodes = st.borrow().doc.query_selector_all(n, &sel);
        Ok(crate::bindings::collection(it, st, nodes, "NodeList"))
    });
    method(it, obj, "closest", 1, state, node, |it, st, n, args| {
        // Tests each ancestor element directly, so detached subtrees work and
        // a call does not walk the whole document.
        let sel = it.to_string(&arg(&args, 0))?;
        let mut cur = Some(n);
        while let Some(c) = cur {
            let hit = {
                let s = st.borrow();
                s.doc.is_element(c) && s.doc.matches(c, &sel)
            };
            if hit {
                return Ok(wrap(it, st, c));
            }
            cur = st.borrow().doc.parent(c);
        }
        Ok(Value::Null)
    });
    // Matches this element directly. Running the selector over the whole
    // document and looking for the element in the result cost a document
    // walk per call (event delegation calls it on every event) and never
    // matched a detached element.
    method(it, obj, "matches", 1, state, node, |it, st, n, args| {
        let sel = it.to_string(&arg(&args, 0))?;
        let m = st.borrow().doc.matches(n, &sel);
        Ok(Value::Bool(m))
    });
    method(it, obj, "hasChildNodes", 0, state, node, |_, st, n, _| {
        Ok(Value::Bool(!st.borrow().doc.children(n).is_empty()))
    });
    method(it, obj, "isSameNode", 1, state, node, |it, _, n, args| {
        Ok(Value::Bool(node_of(it, &arg(&args, 0)).ok() == Some(n)))
    });
    method(it, obj, "isEqualNode", 1, state, node, |it, st, n, args| {
        let Ok(other) = node_of(it, &arg(&args, 0)) else { return Ok(Value::Bool(false)) };
        Ok(Value::Bool(nodes_equal(&st.borrow().doc, n, other)))
    });
    // DOM §4.4: DISCONNECTED 1, PRECEDING 2, FOLLOWING 4, CONTAINS 8,
    // CONTAINED_BY 16, IMPLEMENTATION_SPECIFIC 32.
    method(it, obj, "compareDocumentPosition", 1, state, node, |it, st, n, args| {
        let other = node_of(it, &arg(&args, 0))?;
        Ok(Value::Number(document_position(&st.borrow().doc, n, other) as f64))
    });
    method(it, obj, "contains", 1, state, node, |it, st, n, args| {
        let other = node_of(it, &arg(&args, 0)).ok();
        let mut cur = other;
        while let Some(c) = cur {
            if c == n {
                return Ok(Value::Bool(true));
            }
            cur = st.borrow().doc.parent(c);
        }
        Ok(Value::Bool(false))
    });
    // ShadyDOM's noPatch wrapper calls these capture points directly. Native
    // DOM nodes expose them through the polyfill's method capture; mirror the
    // standard containment primitive so wrapped trees can stay connected.
    let st = state.clone();
    method(it, obj, "__shady_native_contains", 1, &st, node, |it, st, n, args| {
        let other = node_of(it, &arg(&args, 0)).ok();
        let mut cur = other;
        while let Some(c) = cur {
            if c == n {
                return Ok(Value::Bool(true));
            }
            cur = st.borrow().doc.parent(c);
        }
        Ok(Value::Bool(false))
    });
    method(it, obj, "getRootNode", 0, state, node, |it, st, n, _| {
        let mut cur = n;
        loop {
            let parent = { st.borrow().doc.parent(cur) };
            match parent {
                Some(p) => cur = p,
                None => break,
            }
        }
        Ok(wrap(it, st, cur))
    });
    method(it, obj, "getBoundingClientRect", 0, state, node, |it, st, n, _| {
        if !crate::page::Page::quick_cached_rect_ok(st, n) {
            crate::page::Page::flush_layout(st);
        }
        let rect = geometry_of(st, n);
        let obj = it.object();
        if let Some(o) = obj.as_object() {
            for (k, v) in [
                ("x", rect.x),
                ("y", rect.y),
                ("left", rect.x),
                ("top", rect.y),
                ("right", rect.right()),
                ("bottom", rect.bottom()),
                ("width", rect.w),
                ("height", rect.h),
            ] {
                veyra_js::value::define(o, k, Value::Number(v as f64));
            }
        }
        Ok(obj)
    });
    method(it, obj, "getAnimations", 0, state, node, |it, st, n, _| {
        crate::waapi_api::get_animations(it, st, Some(n))
    });
    // Chromium's DOMRect exposes toJSON(); libraries snapshot geometry with it
    // (and `JSON.stringify(rect)` relies on it). Without it they throw.
    method(it, obj, "toJSON", 0, state, node, |it, st, n, _| {
        crate::page::Page::flush_layout(st);
        let rect = geometry_of(st, n);
        let obj = it.object();
        if let Some(o) = obj.as_object() {
            for (k, v) in [
                ("x", rect.x),
                ("y", rect.y),
                ("left", rect.x),
                ("top", rect.y),
                ("right", rect.right()),
                ("bottom", rect.bottom()),
                ("width", rect.w),
                ("height", rect.h),
            ] {
                veyra_js::value::define(o, k, Value::Number(v as f64));
            }
        }
        Ok(obj)
    });
    method(it, obj, "getElementsByTagName", 1, state, node, |it, st, n, args| {
        let tag = it.to_string(&arg(&args, 0))?.to_lowercase();
        let tags = st.borrow().doc.query_selector_all(n, &tag);
        Ok(crate::bindings::collection(it, st, tags, "HTMLCollection"))
    });
    method(it, obj, "getElementsByClassName", 1, state, node, |it, st, n, args| {
        let class = it.to_string(&arg(&args, 0))?;
        let Some(selector) = crate::bindings::class_selector(&class) else {
            return Ok(crate::bindings::collection(it, st, Vec::new(), "HTMLCollection"));
        };
        let list = it.object();
        let Some(o) = list.as_object().cloned() else { return Ok(list) };
        // A live collection queries on every access, so nodes appended after
        // the call are visible (the testsite checks exactly that).
        let st2 = st.clone();
        let sel = selector.clone();
        let len = it.native("length", 0, move |_, _, _| {
            let count = st2.borrow().doc.query_selector_all(n, &sel).len();
            Ok(Value::Number(count as f64))
        });
        define_accessor(&o, "length", Some(len), None, false);
        let st2 = st.clone();
        let sel = selector.clone();
        define(&o, "item", it.native("item", 1, move |it, _, args| {
            let i = arg(&args, 0).to_index();
            let nodes = st2.borrow().doc.query_selector_all(n, &sel);
            Ok(nodes
                .get(i)
                .map(|id| crate::bindings::wrap(it, &st2, *id))
                .unwrap_or(Value::Null))
        }));
        let st2 = st.clone();
        let sel = selector.clone();
        define(&o, "namedItem", it.native("namedItem", 1, move |it, _, args| {
            let name = it.to_string(&arg(&args, 0))?;
            let nodes = st2.borrow().doc.query_selector_all(n, &sel);
            for id in nodes {
                let s = st2.borrow();
                if s.doc.attr(id, "id") == Some(name.as_str())
                    || s.doc.attr(id, "name") == Some(name.as_str())
                {
                    drop(s);
                    return Ok(crate::bindings::wrap(it, &st2, id));
                }
            }
            Ok(Value::Null)
        }));
        let mut proto_for_proxy = None;
        if let Ok(ctor) = it.get_member(Value::Object(it.global.clone()), "HTMLCollection") {
            if let Ok(Value::Object(proto)) = it.get_member(ctor, "prototype") {
                o.borrow_mut().proto = Some(proto.clone());
                proto_for_proxy = Some(proto);
            }
        }
        // HTMLCollection is indexed: `el.getElementsByClassName('x')[0]`
        // reads the live first match. A Proxy turns numeric keys into a fresh
        // query without needing an accessor for every possible index.
        let handler = it.object();
        let handler_obj = handler.as_object().cloned().expect("handler object");
        let target = list.as_object().cloned().expect("collection object");
        let st2 = st.clone();
        let sel = selector;
        let get = it.native("get", 3, move |it, _, args| {
            let target = arg(&args, 0);
            let key = it.to_string(&arg(&args, 1))?;
            let is_index = !key.is_empty()
                && key.chars().all(|c| c.is_ascii_digit())
                && (key == "0" || !key.starts_with('0'));
            if is_index {
                let i: usize = key.parse().unwrap_or(usize::MAX);
                let nodes = st2.borrow().doc.query_selector_all(n, &sel);
                return Ok(nodes
                    .get(i)
                    .map(|id| crate::bindings::wrap(it, &st2, *id))
                    .unwrap_or(Value::Undefined));
            }
            it.get_member(target, &key)
        });
        define(&handler_obj, "get", get);
        let proxy = it.object();
        if let Some(po) = proxy.as_object().cloned() {
            {
                let mut b = po.borrow_mut();
                b.proxy = Some((target, handler_obj));
                if let Some(proto) = proto_for_proxy {
                    b.proto = Some(proto);
                }
            }
        }
        Ok(proxy)
    });
    method(it, obj, "focus", 0, state, node, |_, st, n, _| {
        st.borrow_mut().focused = Some(n);
        Ok(Value::Undefined)
    });
    method(it, obj, "blur", 0, state, node, |_, st, n, _| {
        let mut s = st.borrow_mut();
        if s.focused == Some(n) {
            s.focused = None;
        }
        Ok(Value::Undefined)
    });
    method(it, obj, "scrollIntoView", 0, state, node, |_, _, _, _| Ok(Value::Undefined));
    for (name, relative) in [("scrollTo", false), ("scrollBy", true), ("scroll", false)] {
        method(it, obj, name, 2, state, node, move |it, st, n, args| {
            let a0 = arg(&args, 0);
            let (left, top) = if a0.as_object().is_some() && a0.as_str().is_none() {
                let l = it
                    .get_member(a0.clone(), "left")
                    .ok()
                    .and_then(|v| v.as_f64())
                    .map(|v| v as f32);
                let t = it
                    .get_member(a0, "top")
                    .ok()
                    .and_then(|v| v.as_f64())
                    .map(|v| v as f32);
                (l, t)
            } else {
                let l = a0.as_f64().map(|v| v as f32);
                let t = arg(&args, 1).as_f64().map(|v| v as f32);
                (l, t)
            };
            set_element_scroll(st, n, left, top, relative);
            Ok(Value::Undefined)
        });
    }
    method(it, obj, "animate", 1, state, node, |it, st, n, args| {
        crate::waapi_api::element_animate(it, st, n, args)
    });
    method(it, obj, "getAnimations", 0, state, node, |it, st, n, _| {
        crate::waapi_api::get_animations(it, st, Some(n))
    });

    let tag = state.borrow().doc.tag_name(node).to_string();
    // `<video>`/`<audio>` properties and methods live on the shared
    // HTMLMediaElement prototype (see media_js.rs); the only per-element stub
    // left is addTextTrack, which pages feature-test.
    if tag == "video" || tag == "audio" {
        method(it, obj, "addTextTrack", 1, state, node, |it, _, _, _| Ok(it.object()));
    }
    if tag == "canvas" {
        // `canvas.width` / `height` are content attributes, and changing one
        // resizes the drawing buffer of an existing WebGL context.
        for (prop, default) in [("width", 300u32), ("height", 150u32)] {
            getset(
                it,
                obj,
                prop,
                state,
                node,
                move |_, st, n| {
                    let value = st.borrow().doc.attr(n, prop).and_then(|v| v.trim().parse::<u32>().ok()).unwrap_or(default);
                    Ok(Value::Number(value as f64))
                },
                move |it, st, n, v| {
                    let text = it.to_string(&v)?;
                    set_attribute(st, n, prop, &text);
                    let ctx = st.borrow().canvas_contexts.get(&n).cloned();
                    if let Some(ctx) = ctx {
                        let is_gl = matches!(it.get_member(ctx.clone(), "__contextType"), Ok(Value::String(s)) if matches!(s.as_ref(), "webgl" | "webgl2"));
                        if is_gl {
                            if let Ok(resize) = it.get_member(ctx, "__resize") {
                                if resize.is_callable() {
                                    let st2 = st.clone();
                                    let w = st2.borrow().doc.attr(n, "width").and_then(|v| v.trim().parse::<f64>().ok()).unwrap_or(300.0);
                                    let h = st2.borrow().doc.attr(n, "height").and_then(|v| v.trim().parse::<f64>().ok()).unwrap_or(150.0);
                                    let _ = it.call_value(&resize, Value::Undefined, vec![Value::Number(w), Value::Number(h)]);
                                }
                            }
                        }
                    }
                    Ok(())
                },
            );
        }
        method(it, obj, "getContext", 1, state, node, |it, st, node, args| {
            let name = it.to_string(&arg(&args, 0)).unwrap_or_default().to_ascii_lowercase();
            let want = if name == "2d" { "2d" } else if name == "webgl" || name == "experimental-webgl" { "webgl" } else if name == "webgl2" { "webgl2" } else { return Ok(Value::Null) };
            if let Some(existing) = st.borrow().canvas_context_types.get(&node).cloned() {
                if existing != want {
                    return Ok(Value::Null);
                }
            }
            if want == "2d" {
                Ok(crate::canvas_api::make_canvas_context(it, st, node))
            } else {
                Ok(crate::webgl_api::make_webgl_context(it, st, node, &arg(&args, 1), want == "webgl2"))
            }
        });
        method(it, obj, "toDataURL", 0, state, node, |_, st, node, _| {
            st.borrow_mut().flush_gl_canvases();
            let image = st.borrow().canvas_images.get(&node).cloned();
            let (width, height, pixels) = match image {
                Some(img) => (img.width, img.height, img.pixels.clone()),
                None => (1usize, 1usize, vec![0, 0, 0, 0]),
            };
            let mut canvas = veyra_paint::Canvas::transparent(width, height);
            canvas.pixels = pixels;
            let png = canvas.to_png();
            Ok(Value::string(format!(
                "data:image/png;base64,{}",
                veyra_common::util::base64_encode(&png)
            )))
        });
        method(it, obj, "toBlob", 1, state, node, |it, _, _, args| {
            let cb = arg(&args, 0);
            if cb.is_callable() {
                it.call_value(&cb, Value::Undefined, vec![Value::Null])?;
            }
            Ok(Value::Undefined)
        });
    }
}

pub fn define_document_api(it: &mut Interp, obj: &ObjRef, state: &Rc<RefCell<DomState>>, root: NodeId) {
    // `document.fonts` — FontFaceSet loading is not implemented, but callers
    // (Google's page is one) only await `load()` and inspect `status`.
    let fonts = it.object();
    if let Some(f) = fonts.as_object().cloned() {
        define(&f, "status", Value::string("loaded"));
        define(&f, "size", Value::Number(0.0));
        define(&f, "load", it.native("load", 1, |it, _, _| {
            let (p, d) = it.new_promise();
            let empty = it.array_from(vec![]);
            it.resolve_promise(&d, empty);
            Ok(p)
        }));
        define(&f, "check", it.native("check", 1, |_, _, _| Ok(Value::Bool(true))));
        define(&f, "add", it.native("add", 1, |_, _, _| Ok(Value::Undefined)));
        define(&f, "delete", it.native("delete", 1, |_, _, _| Ok(Value::Bool(false))));
        define(&f, "forEach", it.native("forEach", 1, |_, _, _| Ok(Value::Undefined)));
        // FontFaceSet is iterable: `[...document.fonts]` threw a TypeError and
        // took the rest of a font-loading bootstrap with it. The set is empty
        // (no face objects are exposed yet), so it yields nothing, exactly
        // what `size === 0` already reports.
        let empty = it.native("values", 0, |it, _, _| crate::bindings::array_iterator(it, vec![]));
        define(&f, "values", empty.clone());
        define(&f, "keys", empty.clone());
        define(&f, "entries", empty.clone());
        define(&f, "@@symbol:Symbol.iterator", empty);
        // FontFaceSet is an EventTarget: font-loading code subscribes to
        // `loading`/`loadingdone` before awaiting `ready`.
        for name in ["addEventListener", "removeEventListener"] {
            define(&f, name, it.native(name, 2, |_, _, _| Ok(Value::Undefined)));
        }
        define(&f, "dispatchEvent", it.native("dispatchEvent", 1, |_, _, _| Ok(Value::Bool(true))));
        let (p, d) = it.new_promise();
        it.resolve_promise(&d, fonts.clone());
        define(&f, "ready", p);
    }
    define(obj, "fonts", fonts);

    method(it, obj, "getAnimations", 0, state, root, |it, st, _, _| {
        crate::waapi_api::get_animations(it, st, None)
    });
    method(it, obj, "getElementById", 1, state, root, |it, st, _, args| {
        let id = it.to_string(&arg(&args, 0))?;
        let sel = format!("#{}", css_escape(&id));
        let found = st.borrow().doc.query_selector(st.borrow().doc.root, &sel);
        Ok(found.map(|n| wrap(it, st, n)).unwrap_or(Value::Null))
    });
    method(it, obj, "getElementsByTagName", 1, state, root, |it, st, _, args| {
        let tag = it.to_string(&arg(&args, 0))?.to_lowercase();
        let nodes = st.borrow().doc.query_selector_all(st.borrow().doc.root, &tag);
        Ok(crate::bindings::collection(it, st, nodes, "HTMLCollection"))
    });
    method(it, obj, "getElementsByClassName", 1, state, root, |it, st, _, args| {
        let class = it.to_string(&arg(&args, 0))?;
        let nodes = match crate::bindings::class_selector(&class) {
            Some(sel) => st.borrow().doc.query_selector_all(st.borrow().doc.root, &sel),
            None => Vec::new(),
        };
        Ok(crate::bindings::collection(it, st, nodes, "HTMLCollection"))
    });
    // `document.getElementsByName` matches any element carrying that `name`
    // attribute, in document order. Attribute comparison is done directly so
    // names with quotes or brackets need no selector escaping.
    method(it, obj, "getElementsByName", 1, state, root, |it, st, _, args| {
        let name = it.to_string(&arg(&args, 0))?;
        let nodes: Vec<NodeId> = {
            let s = st.borrow();
            let all = crate::bindings::collect_elements(&s.doc);
            all.into_iter()
                .filter(|n| s.doc.attr(*n, "name").map(|v| v == name).unwrap_or(false))
                .collect()
        };
        Ok(crate::bindings::collection(it, st, nodes, "NodeList"))
    });
    method(it, obj, "createElement", 1, state, root, |it, st, _, args| {
        let tag = it.to_string(&arg(&args, 0))?.to_lowercase();
        let id = st.borrow_mut().doc.create_element(&tag);
        let wrapper = wrap(it, st, id);
        crate::bindings::upgrade_element(it, st, id);
        Ok(wrapper)
    });
    method(it, obj, "createElementNS", 2, state, root, |it, st, _, args| {
        let ns = arg(&args, 0);
        let svg = ns.as_str().map(|n| n == "http://www.w3.org/2000/svg").unwrap_or(false);
        let tag = it.to_string(&arg(&args, 1))?;
        let local = tag.rsplit(':').next().unwrap_or(&tag).to_lowercase();
        let id = st.borrow_mut().doc.create_element(&local);
        if svg {
            st.borrow_mut().svg_nodes.insert(id);
        }
        let wrapper = wrap(it, st, id);
        crate::bindings::upgrade_element(it, st, id);
        Ok(wrapper)
    });
    method(it, obj, "createComment", 1, state, root, |it, st, _, args| {
        let text = it.to_string(&arg(&args, 0))?;
        debug_symbol_text(it, "createComment", &text);
        let id = st.borrow_mut().doc.alloc(NodeType::Comment(text));
        Ok(wrap(it, st, id))
    });
    method(it, obj, "createAttribute", 1, state, root, |it, _, _, _| {
        Ok(it.object())
    });
    method(it, obj, "getSelection", 0, state, root, |it, _, _, _| Ok(crate::bindings::make_selection(it)));
    method(it, obj, "hasFocus", 0, state, root, |_, _, _, _| Ok(Value::Bool(true)));
    getter(it, obj, "activeElement", state, root, |it, st, _| {
        let focused = st.borrow().focused;
        match focused {
            Some(n) => Ok(wrap(it, st, n)),
            None => {
                let body = st.borrow().doc.body();
                Ok(body.map(|n| wrap(it, st, n)).unwrap_or(Value::Null))
            }
        }
    });
    getter(it, obj, "visibilityState", state, root, |_, _, _| Ok(Value::string("visible")));
    getter(it, obj, "hidden", state, root, |_, _, _| Ok(Value::Bool(false)));
    method(it, obj, "createTextNode", 1, state, root, |it, st, _, args| {
        let text = it.to_string(&arg(&args, 0))?;
        debug_symbol_text(it, "createTextNode", &text);
        let id = st.borrow_mut().doc.alloc(NodeType::Text(text));
        Ok(wrap(it, st, id))
    });
    method(it, obj, "createDocumentFragment", 0, state, root, |it, st, _, _| {
        let id = st.borrow_mut().doc.create_element("fragment");
        Ok(wrap(it, st, id))
    });
    method(it, obj, "elementFromPoint", 2, state, root, |it, st, _, args| {
        let x = arg(&args, 0).to_number() as f32;
        let y = arg(&args, 1).to_number() as f32;
        let mut best: Option<(usize, NodeId)> = None;
        {
            let s = st.borrow();
            for (n, r) in s.layout_boxes() {
                if r.contains(Point::new(x, y)) && n.index() > 0 {
                    let mut depth = 0;
                    let mut cur = Some(*n);
                    while let Some(c) = cur {
                        depth += 1;
                        cur = s.doc.parent(c);
                    }
                    if best.map(|(bd, _)| depth > bd).unwrap_or(true) {
                        best = Some((depth, *n));
                    }
                }
            }
        }
        Ok(best.map(|(_, n)| wrap(it, st, n)).unwrap_or(Value::Null))
    });
    getter(it, obj, "documentElement", state, root, |it, st, _| {
        let n = st.borrow().doc.document_element();
        Ok(n.map(|n| wrap(it, st, n)).unwrap_or(Value::Null))
    });
    // The element the viewport scrolls: the root in standards mode, `<body>` in
    // quirks mode (CSSOM View). mdBook's `controllPosition` runs on load and
    // reads `document.scrollingElement.scrollTop`; the property was missing, so
    // every mdBook site (the Rust Book among them) threw a TypeError and its
    // sticky menu and sidebar never initialised.
    getter(it, obj, "scrollingElement", state, root, |it, st, _| {
        let (quirks, body, root_el) = {
            let s = st.borrow();
            (s.doc.quirks_mode, s.doc.body(), s.doc.document_element())
        };
        let n = if quirks { body.or(root_el) } else { root_el.or(body) };
        Ok(n.map(|n| wrap(it, st, n)).unwrap_or(Value::Null))
    });
    let implementation = it.object();
    if let Some(imp) = implementation.as_object().cloned() {
        let st = state.clone();
        define(&imp, "createHTMLDocument", it.native("createHTMLDocument", 1, move |it, _, args| {
            let title = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            Ok(make_inert_document(it, &st, &title))
        }));
        let st2 = state.clone();
        define(&imp, "createDocument", it.native("createDocument", 3, move |it, _, args| {
            let title = args.get(2).map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            Ok(make_inert_document(it, &st2, &title))
        }));
    }
    define(obj, "implementation", implementation);
    method(it, obj, "importNode", 2, state, root, |it, st, _, args| {
        let source = node_of(it, &arg(&args, 0))?;
        let deep = args.get(1).map(|v| v.truthy()).unwrap_or(false);
        let copy = {
            let mut s = st.borrow_mut();
            clone_dom(&mut s.doc, source, deep)
        };
        Ok(wrap(it, st, copy))
    });
    method(it, obj, "createRange", 0, state, root, |it, _, _, _| {
        #[derive(Clone)]
        struct RangeState {
            node: Value,
            start: usize,
            end: usize,
        }
        let range = it.object();
        let Some(o) = range.as_object().cloned() else { return Ok(range) };
        let shared = Rc::new(RefCell::new(RangeState {
            node: Value::Null,
            start: 0,
            end: 0,
        }));
        let text_of = |it: &mut Interp, node: &Value| -> String {
            it.get_member(node.clone(), "textContent")
                .ok()
                .and_then(|v| it.to_string(&v).ok())
                .unwrap_or_default()
        };
        for name in ["setStart", "setEnd"] {
            let shared = shared.clone();
            define(&o, name, it.native(name, 2, move |it, _, args| {
                let node = args.first().cloned().unwrap_or(Value::Null);
                let offset = args.get(1).map(|v| v.to_index()).unwrap_or(0);
                let mut r = shared.borrow_mut();
                r.node = node;
                if name == "setStart" {
                    r.start = offset;
                    if r.end < r.start {
                        r.end = r.start;
                    }
                } else {
                    r.end = offset.max(r.start);
                }
                Ok(Value::Undefined)
            }));
        }
        {
            let shared = shared.clone();
            define(&o, "selectNodeContents", it.native("selectNodeContents", 1, move |it, _, args| {
                let node = args.first().cloned().unwrap_or(Value::Null);
                let len = text_of(it, &node).chars().count();
                *shared.borrow_mut() = RangeState { node, start: 0, end: len };
                Ok(Value::Undefined)
            }));
        }
        {
            let r1 = shared.clone();
            define(&o, "selectNode", it.native("selectNode", 1, move |it, _, args| {
                let node = args.first().cloned().unwrap_or(Value::Null);
                let len = text_of(it, &node).chars().count();
                *r1.borrow_mut() = RangeState { node, start: 0, end: len };
                Ok(Value::Undefined)
            }));
            let r2 = shared.clone();
            define(&o, "collapse", it.native("collapse", 1, move |_, _, args| {
                let to_start = arg(&args, 0).truthy();
                let mut r = r2.borrow_mut();
                if to_start {
                    r.end = r.start;
                } else {
                    r.start = r.end;
                }
                Ok(Value::Undefined)
            }));
            let r3 = shared.clone();
            define(&o, "toString", it.native("toString", 0, move |it, _, _| {
                let r = r3.borrow();
                let text = text_of(it, &r.node);
                let out: String = text.chars().skip(r.start).take(r.end.saturating_sub(r.start)).collect();
                Ok(Value::string(out))
            }));
            let r4 = shared.clone();
            define(&o, "getBoundingClientRect", it.native("getBoundingClientRect", 0, move |it, _, _| {
                let node = r4.borrow().node.clone();
                if !node.is_null() {
                    if let Ok(f) = it.get_member(node.clone(), "getBoundingClientRect") {
                        if f.is_callable() {
                            if let Ok(rect) = it.call_value(&f, node, vec![]) {
                                return Ok(rect);
                            }
                        }
                    }
                }
                Ok(it.object())
            }));
            let r5 = shared.clone();
            define(&o, "getClientRects", it.native("getClientRects", 0, move |it, _, _| {
                let node = r5.borrow().node.clone();
                let mut rect = Value::Null;
                if !node.is_null() {
                    if let Ok(f) = it.get_member(node.clone(), "getBoundingClientRect") {
                        if f.is_callable() {
                            if let Ok(r) = it.call_value(&f, node, vec![]) {
                                rect = r;
                            }
                        }
                    }
                }
                Ok(it.array_from(vec![rect]))
            }));
            let c1 = shared.clone();
            let getter = it.native("node", 0, move |_, _, _| Ok(c1.borrow().node.clone()));
            define_accessor(&o, "startContainer", Some(getter.clone()), None, false);
            define_accessor(&o, "endContainer", Some(getter.clone()), None, false);
            define_accessor(&o, "commonAncestorContainer", Some(getter), None, false);
            let c2 = shared.clone();
            let get = it.native("startOffset", 0, move |_, _, _| Ok(Value::Number(c2.borrow().start as f64)));
            define_accessor(&o, "startOffset", Some(get), None, false);
            let c3 = shared.clone();
            let get = it.native("endOffset", 0, move |_, _, _| Ok(Value::Number(c3.borrow().end as f64)));
            define_accessor(&o, "endOffset", Some(get), None, false);
            let c4 = shared.clone();
            let get = it.native("collapsed", 0, move |_, _, _| {
                let r = c4.borrow();
                Ok(Value::Bool(r.start == r.end))
            });
            define_accessor(&o, "collapsed", Some(get), None, false);
        }
        Ok(range)
    });
    method(it, obj, "createTreeWalker", 4, state, root, |it, st, _, args| {
        let start = node_of(it, &arg(&args, 0))?;
        let what = args.get(1).map(|v| v.to_number() as u32).unwrap_or(0xFFFF_FFFF);
        let filter = arg(&args, 2);
        Ok(make_tree_walker(it, st, start, what, filter))
    });
    method(it, obj, "open", 0, state, root, |it, st, _, _| {
        // Read the root out of its borrow first: `wrap` borrows the state
        // mutably, and a temporary `Ref` in the call's arguments stays alive
        // for the whole call.
        let r = st.borrow().doc.root;
        Ok(wrap(it, st, r))
    });
    method(it, obj, "close", 0, state, root, |_, _, _, _| Ok(Value::Undefined));
    method(it, obj, "write", 1, state, root, |it, st, _, args| {
        let text = it.to_string(&arg(&args, 0))?;
        if let Some(body) = st.borrow().doc.body() {
            let nodes = {
                let mut s = st.borrow_mut();
                let nodes = veyra_html::parse_fragment(&mut s.doc, body, &text);
                for node in &nodes {
                    s.doc.append(body, *node);
                }
                s.mark_dirty();
                nodes
            };
            for node in nodes {
                crate::bindings::connect_subtree(it, st, node);
                scripts_connected(it, st, node);
            }
        }
        Ok(Value::Undefined)
    });
    getter(it, obj, "scripts", state, root, |it, st, n| {
        let nodes = st.borrow().doc.query_selector_all(n, "script");
        Ok(wrappers(it, st, nodes))
    });
    getter(it, obj, "head", state, root, |it, st, _| {
        let n = st.borrow().doc.head();
        Ok(n.map(|n| wrap(it, st, n)).unwrap_or(Value::Null))
    });
    getter(it, obj, "body", state, root, |it, st, _| {
        let n = st.borrow().doc.body();
        Ok(n.map(|n| wrap(it, st, n)).unwrap_or(Value::Null))
    });
    getset(
        it,
        obj,
        "cookie",
        state,
        root,
        |_, st, _| {
            let s = st.borrow();
            if let Some(client) = s.client.clone() {
                if let Ok(mut jar) = client.cookies.lock() {
                    // HttpOnly cookies are filtered inside the jar.
                    return Ok(Value::string(jar.document_cookie(&s.base)));
                }
            }
            let value = s
                .cookies
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; ");
            Ok(Value::string(value))
        },
        |it, st, _, v| {
            let raw = it.to_string(&v)?;
            let mut s = st.borrow_mut();
            if let Some(client) = s.client.clone() {
                if let Ok(mut jar) = client.cookies.lock() {
                    jar.set_document_cookie(&s.base, &raw);
                    return Ok(());
                }
            }
            let pair = raw.split(';').next().unwrap_or("").trim();
            if let Some((name, value)) = pair.split_once('=') {
                let name = name.trim().to_string();
                let value = value.trim().to_string();
                if let Some(entry) = s.cookies.iter_mut().find(|(k, _)| *k == name) {
                    entry.1 = value;
                } else {
                    s.cookies.push((name, value));
                }
            }
            Ok(())
        },
    );
    getset(
        it,
        obj,
        "title",
        state,
        root,
        |_, st, _| Ok(Value::string(st.borrow().title.clone())),
        |it, st, _, v| {
            let t = it.to_string(&v)?;
            let mut s = st.borrow_mut();
            s.title = t.clone();
            s.doc.title = t;
            Ok(())
        },
    );
    getter(it, obj, "readyState", state, root, |_, st, _| {
        Ok(Value::string(st.borrow().doc.ready_state.clone()))
    });
    getter(it, obj, "URL", state, root, |_, st, _| Ok(Value::string(st.borrow().base.to_string())));
    // String-valued document metadata that pages read unconditionally and then
    // call string methods on (`document.referrer.indexOf(...)`); leaving them
    // undefined turns that into a TypeError.
    getter(it, obj, "referrer", state, root, |_, _, _| Ok(Value::string("")));
    getter(it, obj, "characterSet", state, root, |_, _, _| Ok(Value::string("UTF-8")));
    getter(it, obj, "charset", state, root, |_, _, _| Ok(Value::string("UTF-8")));
    getter(it, obj, "inputEncoding", state, root, |_, _, _| Ok(Value::string("UTF-8")));
    getter(it, obj, "contentType", state, root, |_, st, _| {
        Ok(Value::string(st.borrow().doc.content_type.clone()))
    });
    getter(it, obj, "compatMode", state, root, |_, _, _| Ok(Value::string("CSS1Compat")));
    getter(it, obj, "dir", state, root, |_, _, _| Ok(Value::string("")));
    // `document.domain` is the page's host. Feature-detection code and older
    // analytics helpers read it unconditionally and abort their module when it
    // is missing, so an `about:` document reports an empty domain like Chrome's
    // opaque origins do while http(s) pages report their host.
    getter(it, obj, "domain", state, root, |_, st, _| {
        let s = st.borrow();
        if s.base.scheme == "http" || s.base.scheme == "https" {
            Ok(Value::string(s.base.host.clone()))
        } else {
            Ok(Value::string(""))
        }
    });
    getter(it, obj, "location", state, root, |it, _, _| {
        Ok(it.get_global("location").unwrap_or(Value::Null))
    });
    getter(it, obj, "defaultView", state, root, |it, _, _| Ok(Value::Object(it.global.clone())));
    getter(it, obj, "styleSheets", state, root, |it, st, _| {
        let tags: Vec<NodeId> = {
            let s = st.borrow();
            s.doc
                .elements_in_document_order()
                .into_iter()
                .filter(|n| s.doc.tag_name(*n) == "style")
                .collect()
        };
        let links: Vec<NodeId> = {
            let s = st.borrow();
            s.doc
                .elements_in_document_order()
                .into_iter()
                .filter(|n| {
                    s.doc.tag_name(*n) == "link"
                        && s.doc
                            .attr(*n, "rel")
                            .map(|r| r.to_ascii_lowercase().contains("stylesheet"))
                            .unwrap_or(false)
                        && s.doc.attr(*n, "href").is_some()
                })
                .collect()
        };
        let mut sheets = Vec::new();
        for tag in tags {
            let sheet = it.object();
            if let Some(sh) = sheet.as_object().cloned() {
                let st2 = st.clone();
                define(&sh, "insertRule", it.native("insertRule", 1, move |it, _, args| {
                    let rule = it.to_string(&arg(&args, 0))?;
                    let mut s = st2.borrow_mut();
                    let existing = s.doc.text_content(tag);
                    let css = format!("{existing}\n{rule}");
                    s.doc.set_text_content(tag, &css);
                    s.mark_dirty();
                    Ok(Value::Number(0.0))
                }));
                define(&sh, "deleteRule", it.native("deleteRule", 1, |_, _, _| Ok(Value::Undefined)));
                define(&sh, "cssRules", it.array_from(vec![]));
            }
            sheets.push(sheet);
        }
        // External sheets are listed too, as browsers do. Their rules live in
        // the fetched stylesheet, so this wrapper exposes the identity and an
        // empty rule list rather than pretending `insertRule` can edit a file.
        for link in links {
            let sheet = it.object();
            if let Some(sh) = sheet.as_object().cloned() {
                let href = {
                    let s = st.borrow();
                    s.doc
                        .attr(link, "href")
                        .map(|h| h.to_string())
                        .unwrap_or_default()
                };
                define(&sh, "href", Value::string(href));
                define(&sh, "disabled", Value::Bool(false));
                define(&sh, "cssRules", it.array_from(vec![]));
                define(&sh, "ownerNode", crate::bindings::wrap(it, st, link));
            }
            sheets.push(sheet);
        }
        Ok(it.array_from(sheets))
    });
    getset(
        it,
        obj,
        "adoptedStyleSheets",
        state,
        root,
        |it, st, _| {
            let entries: Vec<(usize, String)> = st
                .borrow()
                .adopted_sheets
                .iter()
                .enumerate()
                .filter(|(_, e)| e.0.is_none())
                .map(|(i, e)| (i, e.1.clone()))
                .collect();
            let mut sheets = Vec::new();
            for (idx, _) in entries {
                let sheet = it.object();
                if let Some(o) = sheet.as_object().cloned() {
                    for name in ["replace", "replaceSync"] {
                        let st2 = st.clone();
                        define(
                            &o,
                            name,
                            it.native(name, 1, move |it, _, args| {
                                let css = args
                                    .first()
                                    .map(|v| it.to_string(v))
                                    .transpose()?
                                    .unwrap_or_default();
                                let mut s = st2.borrow_mut();
                                if let Some(entry) = s.adopted_sheets.get_mut(idx) {
                                    entry.1 = css;
                                }
                                s.mark_dirty();
                                Ok(Value::Undefined)
                            }),
                        );
                    }
                    let st3 = st.clone();
                    define_accessor(
                        &o,
                        "text",
                        Some(it.native("get text", 0, move |_, _, _| {
                            let text = st3
                                .borrow()
                                .adopted_sheets
                                .get(idx)
                                .map(|e| e.1.clone())
                                .unwrap_or_default();
                            Ok(Value::string(text))
                        })),
                        None,
                        false,
                    );
                }
                sheets.push(sheet);
            }
            Ok(it.array_from(sheets))
        },
        |it, st, _, v| {
            let len = it.get_member(v.clone(), "length")?;
            let len = it.to_string(&len)?.parse::<f64>().unwrap_or(0.0) as usize;
            let mut items: Vec<(Value, String)> = Vec::new();
            for i in 0..len {
                let el = it.get_member(v.clone(), &i.to_string())?;
                if el.is_undefined() {
                    continue;
                }
                let text = it.get_member(el.clone(), "text")?;
                items.push((el, it.to_string(&text)?));
            }
            let base;
            {
                let mut s = st.borrow_mut();
                s.adopted_sheets.retain(|e| e.0.is_some());
                base = s.adopted_sheets.len();
                for (_, text) in &items {
                    s.adopted_sheets.push((None, text.clone()));
                }
                s.mark_dirty();
            }
            for (i, (el, _)) in items.iter().enumerate() {
                if let Ok(f) = it.get_member(el.clone(), "__veyraReset") {
                    if f.is_callable() {
                        let _ = it.call_value(&f, el.clone(), vec![]);
                    }
                }
                if let Ok(f) = it.get_member(el.clone(), "__veyraAdopt") {
                    if f.is_callable() {
                        let _ = it.call_value(&f, el.clone(), vec![Value::Number((base + i) as f64)]);
                    }
                }
            }
            Ok(())
        },
    );
    method(it, obj, "write", 1, state, root, |it, st, _, args| {
        let html = it.to_string(&arg(&args, 0))?;
        let body = st.borrow().doc.body();
        if let Some(b) = body {
            let nodes = {
                let mut s = st.borrow_mut();
                let nodes = parse_fragment(&mut s.doc, b, &html);
                for n in &nodes {
                    s.doc.append(b, *n);
                }
                s.note_mutation(Mutation { kind: "childList", target: b, added: nodes.clone(), removed: vec![], attribute: None });
                nodes
            };
            for n in nodes {
                crate::bindings::connect_subtree(it, st, n);
                scripts_connected(it, st, n);
            }
        }
        Ok(Value::Undefined)
    });
}

fn make_inert_document(it: &mut Interp, state: &Rc<RefCell<DomState>>, title: &str) -> Value {
    let (html, head, body) = {
        let mut s = state.borrow_mut();
        let html = s.doc.create_element("html");
        let head = s.doc.create_element("head");
        let body = s.doc.create_element("body");
        if !title.is_empty() {
            let title_node = s.doc.create_element("title");
            let text = s.doc.alloc(veyra_dom::NodeType::Text(title.to_string()));
            s.doc.append(title_node, text);
            s.doc.append(head, title_node);
        }
        s.doc.append(html, head);
        s.doc.append(html, body);
        (html, head, body)
    };
    let wrapper = wrap(it, state, html);
    if let Some(o) = wrapper.as_object().cloned() {
        define(&o, "documentElement", wrapper.clone());
        define(&o, "head", wrap(it, state, head));
        define(&o, "body", wrap(it, state, body));
        define(&o, "readyState", Value::string("complete"));
        let st = state.clone();
        define(&o, "createElement", it.native("createElement", 1, move |it, _, args| {
            let tag = it.to_string(&arg(&args, 0))?.to_lowercase();
            let id = st.borrow_mut().doc.create_element(&tag);
            Ok(wrap(it, &st, id))
        }));
        let st = state.clone();
        define(&o, "createElementNS", it.native("createElementNS", 2, move |it, _, args| {
            let tag = it.to_string(&arg(&args, 1))?;
            let id = st.borrow_mut().doc.create_element(&tag.to_lowercase());
            Ok(wrap(it, &st, id))
        }));
        let st = state.clone();
        define(&o, "createTextNode", it.native("createTextNode", 1, move |it, _, args| {
            let text = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let id = st.borrow_mut().doc.alloc(veyra_dom::NodeType::Text(text));
            Ok(wrap(it, &st, id))
        }));
        let st = state.clone();
        define(&o, "createComment", it.native("createComment", 1, move |it, _, args| {
            let text = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let id = st.borrow_mut().doc.alloc(veyra_dom::NodeType::Comment(text));
            Ok(wrap(it, &st, id))
        }));
        let st = state.clone();
        define(&o, "createDocumentFragment", it.native("createDocumentFragment", 0, move |it, _, _| {
            let id = st.borrow_mut().doc.alloc(veyra_dom::NodeType::Document);
            Ok(wrap(it, &st, id))
        }));
        // Lookups stay inside this document's own tree.
        let st = state.clone();
        define(&o, "getElementById", it.native("getElementById", 1, move |it, _, args| {
            let id = it.to_string(&arg(&args, 0))?;
            let found = {
                let s = st.borrow();
                let mut stack = vec![html];
                let mut hit = None;
                while let Some(n) = stack.pop() {
                    if s.doc.attr(n, "id") == Some(id.as_str()) {
                        hit = Some(n);
                        break;
                    }
                    stack.extend(s.doc.children(n).iter().rev().copied());
                }
                hit
            };
            Ok(found.map(|n| wrap(it, &st, n)).unwrap_or(Value::Null))
        }));
        // `title` follows the document's <title>, as parsed markup sets it.
        let st = state.clone();
        let get_title = it.native("get title", 0, move |_, _, _| {
            let s = st.borrow();
            let mut stack = vec![html];
            while let Some(n) = stack.pop() {
                if s.doc.tag_name(n) == "title" {
                    return Ok(Value::string(s.doc.text_content(n).trim().to_string()));
                }
                stack.extend(s.doc.children(n).iter().rev().copied());
            }
            Ok(Value::string(""))
        });
        veyra_js::value::define_accessor(&o, "title", Some(get_title), None, true);
        define(&o, "nodeName", Value::string("#document"));
    }
    wrapper
}

fn node_type_bit(doc: &Document, node: NodeId) -> u32 {
    use veyra_dom::NodeType;
    match doc.node(node).map(|n| &n.node_type) {
        Some(NodeType::Element(_)) => 1,
        Some(NodeType::Text(_)) => 4,
        Some(NodeType::Comment(_)) => 128,
        Some(NodeType::Document) => 256,
        Some(NodeType::Doctype(_)) => 512,
        None => 0,
    }
}

fn next_after(doc: &Document, node: NodeId, root: NodeId) -> Option<NodeId> {
    let mut cur = node;
    loop {
        if cur == root {
            return None;
        }
        let parent = doc.parent(cur)?;
        if let Some(idx) = doc.children(parent).iter().position(|c| *c == cur) {
            if let Some(next) = doc.children(parent).get(idx + 1) {
                return Some(*next);
            }
        }
        cur = parent;
    }
}

fn make_tree_walker(it: &mut Interp, state: &Rc<RefCell<DomState>>, root: NodeId, what: u32, filter: Value) -> Value {
    let walker = it.object();
    let Some(o) = walker.as_object().cloned() else { return walker };
    let current = std::rc::Rc::new(std::cell::RefCell::new(root));
    define(&o, "root", wrap(it, state, root));
    define(&o, "whatToShow", Value::Number(what as f64));
    define(&o, "filter", filter.clone());
    let next_current = current.clone();
    let st_next = state.clone();
    define(&o, "nextNode", it.native("nextNode", 0, move |it, _, _| {
        let mut cur = *next_current.borrow();
        let doc = st_next.borrow().doc.clone();
        loop {
            let candidate = if let Some(first) = doc.children(cur).first() {
                Some(*first)
            } else {
                next_after(&doc, cur, root)
            };
            let Some(candidate) = candidate else { return Ok(Value::Null) };
            cur = candidate;
            let bit = node_type_bit(&doc, candidate);
            if (what & bit) == 0 {
                continue;
            }
            if filter.is_callable() {
                let wrapped = wrap(it, &st_next, candidate);
                let result = it.call_value(&filter, Value::Undefined, vec![wrapped])?;
                let decision = result.to_number() as i32;
                if decision == 2 {
                    // FILTER_REJECT: skip this subtree.
                    if let Some(next) = next_after(&doc, candidate, root) {
                        cur = next;
                        let bit = node_type_bit(&doc, cur);
                        if (what & bit) != 0 {
                            *next_current.borrow_mut() = cur;
                            return Ok(wrap(it, &st_next, cur));
                        }
                        continue;
                    }
                    return Ok(Value::Null);
                }
                if decision != 1 {
                    continue;
                }
            }
            *next_current.borrow_mut() = candidate;
            return Ok(wrap(it, &st_next, candidate));
        }
    }));
    let st_parent = state.clone();
    let cur_parent = current.clone();
    define(&o, "parentNode", it.native("parentNode", 0, move |it, _, _| {
        let doc = st_parent.borrow().doc.clone();
        let cur = *cur_parent.borrow();
        match doc.parent(cur) {
            Some(p) if p != root => {
                *cur_parent.borrow_mut() = p;
                Ok(wrap(it, &st_parent, p))
            }
            _ => Ok(Value::Null),
        }
    }));
    let st_first = state.clone();
    let cur_first = current.clone();
    define(&o, "firstChild", it.native("firstChild", 0, move |it, _, _| {
        let doc = st_first.borrow().doc.clone();
        let cur = *cur_first.borrow();
        match doc.children(cur).first() {
            Some(c) => {
                *cur_first.borrow_mut() = *c;
                Ok(wrap(it, &st_first, *c))
            }
            None => Ok(Value::Null),
        }
    }));
    let st_last = state.clone();
    let cur_last = current.clone();
    define(&o, "lastChild", it.native("lastChild", 0, move |it, _, _| {
        let doc = st_last.borrow().doc.clone();
        let cur = *cur_last.borrow();
        match doc.children(cur).last() {
            Some(c) => {
                *cur_last.borrow_mut() = *c;
                Ok(wrap(it, &st_last, *c))
            }
            None => Ok(Value::Null),
        }
    }));
    let st_sib = state.clone();
    let cur_sib = current.clone();
    define(&o, "nextSibling", it.native("nextSibling", 0, move |it, _, _| {
        let doc = st_sib.borrow().doc.clone();
        let cur = *cur_sib.borrow();
        let Some(parent) = doc.parent(cur) else { return Ok(Value::Null) };
        let siblings = doc.children(parent);
        match siblings.iter().position(|n| *n == cur).and_then(|i| siblings.get(i + 1)) {
            Some(next) => {
                *cur_sib.borrow_mut() = *next;
                Ok(wrap(it, &st_sib, *next))
            }
            None => Ok(Value::Null),
        }
    }));
    let st_prev = state.clone();
    let cur_prev = current.clone();
    define(&o, "previousSibling", it.native("previousSibling", 0, move |it, _, _| {
        let doc = st_prev.borrow().doc.clone();
        let cur = *cur_prev.borrow();
        let Some(parent) = doc.parent(cur) else { return Ok(Value::Null) };
        let siblings = doc.children(parent);
        match siblings.iter().position(|n| *n == cur).and_then(|i| i.checked_sub(1)).and_then(|i| siblings.get(i)) {
            Some(prev) => {
                *cur_prev.borrow_mut() = *prev;
                Ok(wrap(it, &st_prev, *prev))
            }
            None => Ok(Value::Null),
        }
    }));
    let st_get = state.clone();
    let cur_get = current.clone();
    define_accessor(
        &o,
        "currentNode",
        Some(it.native("get currentNode", 0, move |it, _, _| {
            let n = *cur_get.borrow();
            Ok(wrap(it, &st_get, n))
        })),
        Some(it.native("set currentNode", 1, move |it, _, args| {
            if let Ok(n) = node_of(it, &arg(&args, 0)) {
                *current.borrow_mut() = n;
            }
            Ok(Value::Undefined)
        })),
        false,
    );
    walker
}

fn clone_dom(doc: &mut Document, node: NodeId, deep: bool) -> NodeId {
    use veyra_dom::NodeType;
    let kind = doc.node(node).map(|n| n.node_type.clone());
    let new_node = match kind {
        Some(NodeType::Text(text)) => doc.alloc(NodeType::Text(text)),
        Some(NodeType::Comment(text)) => doc.alloc(NodeType::Comment(text)),
        Some(NodeType::Doctype(text)) => doc.alloc(NodeType::Doctype(text)),
        Some(NodeType::Element(tag)) => {
            let id = doc.create_element(&tag);
            for (name, value) in doc.attrs(node).to_vec() {
                doc.set_attr(id, &name, &value);
            }
            id
        }
        Some(NodeType::Document) | None => doc.root,
    };
    if deep && new_node != doc.root {
        for child in doc.children(node).to_vec() {
            let child = clone_dom(doc, child, true);
            doc.append(new_node, child);
        }
        // A cloned template carries a copy of its content.
        if let Some(content) = doc.template_contents.get(&node).copied() {
            let target = doc.template_content(new_node);
            for child in doc.children(content).to_vec() {
                let child = clone_dom(doc, child, true);
                doc.append(target, child);
            }
        }
    }
    new_node
}

fn find_slot(state: &Rc<RefCell<DomState>>, host: NodeId, name: &str) -> Option<NodeId> {
    let s = state.borrow();
    let mut stack = vec![host];
    while let Some(n) = stack.pop() {
        if s.doc.tag_name(n) == "slot" && s.doc.attr(n, "name").unwrap_or("") == name {
            return Some(n);
        }
        stack.extend(s.doc.children(n).iter().copied());
    }
    None
}

/// ShadyDOM removes a host's light children before stamping its template. A
/// child carrying a `slot` attribute belongs in the matching slot, so keep it
/// and insert it once the slot exists rather than losing the server-rendered
/// content.
fn retain_slotted_child(state: &Rc<RefCell<DomState>>, host: NodeId, child: NodeId) {
    let name = state.borrow().doc.attr(child, "slot").map(|v| v.to_string());
    let Some(name) = name else { return };
    if let Some(slot) = find_slot(state, host, &name) {
        let mut s = state.borrow_mut();
        s.doc.append(slot, child);
        s.note_mutation(Mutation { kind: "childList", target: slot, added: vec![child], removed: vec![], attribute: None });
        return;
    }
    state
        .borrow_mut()
        .pending_slotted
        .entry(host)
        .or_default()
        .push(child);
}

fn place_pending_slots(state: &Rc<RefCell<DomState>>, host: NodeId) {
    let pending = {
        let s = state.borrow();
        s.pending_slotted.get(&host).cloned().unwrap_or_default()
    };
    if pending.is_empty() {
        return;
    }
    let mut remaining = Vec::new();
    for child in pending {
        let name = state.borrow().doc.attr(child, "slot").unwrap_or_default().to_string();
        if let Some(slot) = find_slot(state, host, &name) {
            let mut s = state.borrow_mut();
            s.doc.append(slot, child);
            s.note_mutation(Mutation { kind: "childList", target: slot, added: vec![child], removed: vec![], attribute: None });
        } else {
            remaining.push(child);
        }
    }
    let mut s = state.borrow_mut();
    if remaining.is_empty() {
        s.pending_slotted.remove(&host);
    } else {
        s.pending_slotted.insert(host, remaining);
    }
}

fn is_shady_root_value(v: &Value) -> bool {
    let mut cur = v.as_object().cloned();
    while let Some(o) = cur {
        if o.borrow().props.contains_key("_renderSelf") {
            return true;
        }
        cur = o.borrow().proto.clone();
    }
    false
}

fn shady_current_parent(shady: &ObjRef) -> Value {
    shady
        .borrow()
        .props
        .get("parentNode")
        .map(|p| p.value.clone())
        .unwrap_or(Value::Undefined)
}

fn set_shady_parent(it: &mut Interp, state: &Rc<RefCell<DomState>>, child: NodeId, parent: NodeId) {
    let child_value = wrap(it, state, child);
    let parent_value = wrap(it, state, parent);
    if let Some(obj) = child_value.as_object() {
        let shady = obj
            .borrow()
            .props
            .get("__shady")
            .and_then(|p| p.value.as_object().cloned());
        if let Some(shady) = shady {
            // ShadyDOM sets the logical parent (a ShadyRoot) before it makes
            // the backing native DOM insertion. Keep that logical parent; the
            // engine only fills in the native parent when ShadyDOM has not.
            if is_shady_root_value(&shady_current_parent(&shady)) {
                return;
            }
            define(&shady, "parentNode", parent_value);
        }
    }
}

fn clear_shady_parent(it: &mut Interp, state: &Rc<RefCell<DomState>>, child: NodeId) {
    if crate::bindings::shady_active(it) {
        return;
    }
    let child_value = wrap(it, state, child);
    if let Some(obj) = child_value.as_object() {
        let shady = obj
            .borrow()
            .props
            .get("__shady")
            .and_then(|p| p.value.as_object().cloned());
        if let Some(shady) = shady {
            let current = shady_current_parent(&shady);
            if current.is_undefined() || is_shady_root_value(&current) {
                return;
            }
            define(&shady, "parentNode", Value::Undefined);
        }
    }
}

fn append_child(it: &mut Interp, state: &Rc<RefCell<DomState>>, parent: NodeId, child: NodeId) -> Result<(), JsError> {
    if child == parent {
        // Renderers that mount component output opportunistically can hand
        // back the host itself among its children. Appending it would be a
        // no-op in their bookkeeping; rejecting it aborts the whole mount.
        return Ok(());
    }
    // Inserting a DocumentFragment moves its children, not the fragment.
    let fragment_children = {
        let s = state.borrow();
        if s.doc.tag_name(child) == "fragment" {
            Some(s.doc.children(child).to_vec())
        } else {
            None
        }
    };
    if let Some(children) = fragment_children {
        for c in children {
            append_child(it, state, parent, c)?;
        }
        return Ok(());
    }
    {
        let mut s = state.borrow_mut();
        let mut cur = Some(parent);
        while let Some(c) = cur {
            if c == child {
                return Err(JsError::type_error("cannot append an ancestor"));
            }
            cur = s.doc.parent(c);
        }
        let was_connected = s.doc.is_in_document(child);
        s.doc.append(parent, child);
        s.note_mutation(Mutation { kind: "childList", target: parent, added: vec![child], removed: vec![], attribute: None });
        if was_connected && !s.doc.is_in_document(parent) {
            drop(s);
            crate::bindings::disconnect_subtree(it, state, child);
        }
    }
    set_shady_parent(it, state, child, parent);
    place_pending_slots(state, parent);
    if state.borrow().doc.is_in_document(parent) {
        crate::bindings::connect_subtree(it, state, child);
        // Dynamic script elements loaded by the page (Google's module loader,
        // JSONP, analytics, ...) execute once they are connected. The parser's
        // initial script batch is handled separately by `run_scripts`.
        scripts_connected(it, state, child);
    }
    Ok(())
}

/// A node's viewport box: its layout box, or for an element inside an `<svg>`
/// the geometry measured from the SVG it belongs to.
pub(crate) fn geometry_of(state: &Rc<RefCell<DomState>>, node: NodeId) -> Rect {
    {
        let s = state.borrow();
        if !s.transform_dirty.is_empty() {
            if let Some((_, tree)) = s.flush_tree.as_ref() {
                if let Some(rect) =
                    veyra_layout::layout::transformed_rect_with_styles(&s.styles, tree, node)
                {
                    return rect;
                }
            }
        }
    }
    let hit = state.borrow().layout_boxes().get(&node).copied();
    hit.or_else(|| crate::page::Page::svg_rect_of(state, node))
        .unwrap_or(Rect::new(0.0, 0.0, 0.0, 0.0))
}

fn sibling(doc: &Document, node: NodeId, next: bool) -> Option<NodeId> {
    let parent = doc.parent(node)?;
    let children = doc.children(parent);
    let idx = children.iter().position(|c| *c == node)?;
    if next {
        children.get(idx + 1).copied()
    } else if idx > 0 {
        children.get(idx - 1).copied()
    } else {
        None
    }
}

fn element_sibling(state: &DomState, node: NodeId, next: bool) -> Option<NodeId> {
    let parent = state.doc.parent(node)?;
    let children = state.element_children(parent);
    let idx = children.iter().position(|c| *c == node)?;
    if next {
        children.get(idx + 1).copied()
    } else if idx > 0 {
        children.get(idx - 1).copied()
    } else {
        None
    }
}

/// The qualified name of an element in the SVG namespace (`svg`,
/// `linearGradient`), or None for an HTML element. Only HTML elements have
/// upper-case `tagName`s; libraries compare `el.tagName === 'svg'`.
fn svg_name(state: &DomState, node: NodeId) -> Option<String> {
    let doc = &state.doc;
    let tag = doc.tag_name(node);
    let lower = tag.to_ascii_lowercase();
    let in_svg = lower == "svg" || {
        let mut cur = doc.parent(node);
        let mut found = false;
        while let Some(p) = cur {
            let t = doc.tag_name(p).to_ascii_lowercase();
            if t == "foreignobject" {
                break;
            }
            if t == "svg" {
                found = true;
                break;
            }
            cur = doc.parent(p);
        }
        found || state.svg_nodes.contains(&node)
    };
    if !in_svg {
        return None;
    }
    Some(veyra_dom::svg_camel_name(&lower).map(str::to_string).unwrap_or(lower))
}

fn node_name(_it: &mut Interp, state: &DomState, node: NodeId) -> Result<Value, JsError> {
    let doc = &state.doc;
    let name = doc.node(node).map(|n| match &n.node_type {
        NodeType::Element(tag) => svg_name(state, node).unwrap_or_else(|| tag.to_uppercase()),
        NodeType::Text(_) => "#text".into(),
        NodeType::Comment(_) => "#comment".into(),
        NodeType::Document => "#document".into(),
        NodeType::Doctype(d) => format!("{d}"),
    });
    Ok(Value::string(name.unwrap_or_default()))
}

fn css_escape(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '\\' })
        .collect()
}

/// Installs the tree/query methods that polyfills capture from interfaces.
/// These implementations operate on the receiver node directly; they must not
/// forward through instance methods, because a polyfill may have replaced
/// those with wrappers that call back into the captured prototype method.
pub fn install_prototype_methods(it: &mut Interp, state: &Rc<RefCell<DomState>>) {
    let (node_proto, element_proto, document_proto, fragment_proto) = {
        let s = state.borrow();
        (
            s.interface_protos.get("Node").and_then(|v| v.as_object().cloned()),
            s.interface_protos.get("Element").and_then(|v| v.as_object().cloned()),
            s.interface_protos.get("Document").and_then(|v| v.as_object().cloned()),
            s.interface_protos.get("DocumentFragment").and_then(|v| v.as_object().cloned()),
        )
    };
    if let Some(obj) = node_proto {
        // `Node.prototype.isConnected` is a getter every node inherits; the
        // per-node accessors shadow it for speed, but feature detection reads
        // the prototype.
        let st = state.clone();
        let connected = it.native("get isConnected", 0, move |it, this, _| {
            let node = node_of(it, &this)?;
            Ok(Value::Bool(st.borrow().doc.is_in_document(node)))
        });
        define_accessor(&obj, "isConnected", Some(connected), None, true);
        define(&obj, "appendChild", it.native("appendChild", 1, {
            let st = state.clone();
            move |it, this, args| {
                let parent = node_of(it, &this)?;
                let value = arg(&args, 0);
                let child = node_of(it, &value)?;
                append_child(it, &st, parent, child)?;
                Ok(value)
            }
        }));
        define(&obj, "insertBefore", it.native("insertBefore", 2, {
            let st = state.clone();
            move |it, this, args| {
                let parent = node_of(it, &this)?;
                let value = arg(&args, 0);
                let child = node_of(it, &value)?;
                let reference = match args.get(1) {
                    Some(Value::Null) | Some(Value::Undefined) | None => None,
                    Some(v) => Some(node_of(it, v)?),
                };
                let fragment_children = {
                    let s = st.borrow();
                    if s.doc.tag_name(child) == "fragment" {
                        Some(s.doc.children(child).to_vec())
                    } else {
                        None
                    }
                };
                if let Some(children) = fragment_children {
                    for c in children {
                        {
                            let mut s = st.borrow_mut();
                            s.doc.insert_before(parent, c, reference);
                            s.note_mutation(Mutation { kind: "childList", target: parent, added: vec![c], removed: vec![], attribute: None });
                        }
                        if st.borrow().doc.is_in_document(parent) {
                            crate::bindings::connect_subtree(it, &st, c);
                            scripts_connected(it, &st, c);
                        }
                    }
                    return Ok(value);
                }
                let connected = st.borrow().doc.is_in_document(parent);
                {
                    let mut s = st.borrow_mut();
                    s.doc.insert_before(parent, child, reference);
                    s.note_mutation(Mutation { kind: "childList", target: parent, added: vec![child], removed: vec![], attribute: None });
                }
                if connected {
                    crate::bindings::connect_subtree(it, &st, child);
                    scripts_connected(it, &st, child);
                }
                Ok(value)
            }
        }));
        define(&obj, "removeChild", it.native("removeChild", 1, {
            let st = state.clone();
            move |it, this, args| {
                let parent = node_of(it, &this)?;
                let value = arg(&args, 0);
                let child = node_of(it, &value)?;
                retain_slotted_child(&st, parent, child);
                if st.borrow().doc.tag_name(child) == "script"
                    && !st.borrow().executed_scripts.contains(&child)
                    && st.borrow().doc.attr(child, "src").is_some()
                {
                    st.borrow_mut().pending_scripts.push(child);
                }
                {
                    let mut s = st.borrow_mut();
                    s.doc.remove(child);
                    s.note_mutation(Mutation { kind: "childList", target: parent, added: vec![], removed: vec![child], attribute: None });
                }
                crate::bindings::disconnect_subtree(it, &st, child);
                Ok(value)
            }
        }));
        define(&obj, "replaceChild", it.native("replaceChild", 2, {
            let st = state.clone();
            move |it, this, args| {
                let parent = node_of(it, &this)?;
                let value = arg(&args, 0);
                let new_child = node_of(it, &value)?;
                let old = node_of(it, &arg(&args, 1))?;
                {
                    let mut s = st.borrow_mut();
                    s.doc.replace_child(parent, new_child, old);
                    s.note_mutation(Mutation { kind: "childList", target: parent, added: vec![new_child], removed: vec![old], attribute: None });
                }
                if st.borrow().doc.is_in_document(parent) {
                    crate::bindings::connect_subtree(it, &st, new_child);
                }
                Ok(value)
            }
        }));
    }
    if let Some(obj) = element_proto.clone() {
        define(&obj, "querySelector", it.native("querySelector", 1, {
            let st = state.clone();
            move |it, this, args| {
                let root = node_of(it, &this)?;
                let sel = it.to_string(&arg(&args, 0))?;
                let found = st.borrow().doc.query_selector(root, &sel);
                Ok(found.map(|id| wrap(it, &st, id)).unwrap_or(Value::Null))
            }
        }));
        define(&obj, "querySelectorAll", it.native("querySelectorAll", 1, {
            let st = state.clone();
            move |it, this, args| {
                let root = node_of(it, &this)?;
                let sel = it.to_string(&arg(&args, 0))?;
                let nodes = st.borrow().doc.query_selector_all(root, &sel);
                Ok(crate::bindings::collection(it, &st, nodes, "NodeList"))
            }
        }));
        define(&obj, "matches", it.native("matches", 1, {
            let st = state.clone();
            move |it, this, args| {
                let node = node_of(it, &this)?;
                let sel = it.to_string(&arg(&args, 0))?;
                let (root, matches) = {
                    let s = st.borrow();
                    (s.doc.root, s.doc.query_selector_all(s.doc.root, &sel))
                };
                let _ = root;
                Ok(Value::Bool(matches.contains(&node)))
            }
        }));
        define(&obj, "closest", it.native("closest", 1, {
            let st = state.clone();
            move |it, this, args| {
                let node = node_of(it, &this)?;
                let sel = it.to_string(&arg(&args, 0))?;
                let matches = {
                    let s = st.borrow();
                    s.doc.query_selector_all(s.doc.root, &sel)
                };
                let mut cur = Some(node);
                while let Some(c) = cur {
                    if matches.contains(&c) {
                        return Ok(wrap(it, &st, c));
                    }
                    cur = st.borrow().doc.parent(c);
                }
                Ok(Value::Null)
            }
        }));
    }
    if let Some(obj) = element_proto {
        // `hidden` reflects the content attribute on the interface prototype,
        // as it does on HTMLElement in browsers. Template compilers inspect
        // the prototype to decide whether a binding is a property or an
        // attribute binding.
        let st = state.clone();
        let get = it.native("get hidden", 0, move |it, this, _| {
            let node = node_of(it, &this)?;
            Ok(Value::Bool(st.borrow().doc.attr(node, "hidden").is_some()))
        });
        let st2 = state.clone();
        let set = it.native("set hidden", 1, move |it, this, args| {
            let node = node_of(it, &this)?;
            let value = arg(&args, 0);
            let closure_sentinel = value.as_str() == Some("zClosurez");
            let mut s = st2.borrow_mut();
            if value.truthy() && !closure_sentinel {
                let old = s.doc.attr(node, "hidden").map(|v| v.to_string());
                if old.as_deref() != Some("") {
                    s.doc.set_attr(node, "hidden", "");
                    s.note_mutation(Mutation { kind: "attributes", target: node, added: vec![], removed: vec![], attribute: Some("hidden".into()) });
                }
            } else if s.doc.attr(node, "hidden").is_some() {
                let old = s.doc.attr(node, "hidden").map(|v| v.to_string());
                s.doc.remove_attr(node, "hidden");
                if s.observed_attributes.get(&node).map(|a| a.iter().any(|x| x == "hidden")).unwrap_or(false) {
                    s.attribute_changes.push((node, "hidden".into(), old, None));
                }
                s.note_mutation(Mutation { kind: "attributes", target: node, added: vec![], removed: vec![], attribute: Some("hidden".into()) });
            }
            Ok(Value::Undefined)
        });
        define_accessor(&obj, "hidden", Some(get), Some(set), true);
    }
    for obj in [document_proto, fragment_proto].into_iter().flatten() {
        define(&obj, "querySelector", it.native("querySelector", 1, {
            let st = state.clone();
            move |it, this, args| {
                let root = node_of(it, &this)?;
                let sel = it.to_string(&arg(&args, 0))?;
                let found = st.borrow().doc.query_selector(root, &sel);
                Ok(found.map(|id| wrap(it, &st, id)).unwrap_or(Value::Null))
            }
        }));
        define(&obj, "querySelectorAll", it.native("querySelectorAll", 1, {
            let st = state.clone();
            move |it, this, args| {
                let root = node_of(it, &this)?;
                let sel = it.to_string(&arg(&args, 0))?;
                let nodes = st.borrow().doc.query_selector_all(root, &sel);
                Ok(crate::bindings::collection(it, &st, nodes, "NodeList"))
            }
        }));
    }
}

/// Structural equality of two nodes (`Node.isEqualNode`).
fn nodes_equal(doc: &Document, a: NodeId, b: NodeId) -> bool {
    let (Some(na), Some(nb)) = (doc.node(a), doc.node(b)) else { return false };
    let same_kind = match (&na.node_type, &nb.node_type) {
        (NodeType::Element(x), NodeType::Element(y)) => x == y,
        (NodeType::Text(x), NodeType::Text(y)) | (NodeType::Comment(x), NodeType::Comment(y)) => x == y,
        (NodeType::Document, NodeType::Document) => true,
        (NodeType::Doctype(x), NodeType::Doctype(y)) => format!("{x}") == format!("{y}"),
        _ => false,
    };
    if !same_kind {
        return false;
    }
    let mut attrs_a: Vec<&(String, String)> = doc.attrs(a).iter().collect();
    let mut attrs_b: Vec<&(String, String)> = doc.attrs(b).iter().collect();
    attrs_a.sort();
    attrs_b.sort();
    if attrs_a != attrs_b {
        return false;
    }
    let (ca, cb) = (doc.children(a), doc.children(b));
    ca.len() == cb.len() && ca.iter().zip(cb).all(|(x, y)| nodes_equal(doc, *x, *y))
}

/// `Node.compareDocumentPosition(other)` bits, from this node's view.
fn document_position(doc: &Document, this: NodeId, other: NodeId) -> u32 {
    if this == other {
        return 0;
    }
    let chain = |n: NodeId| {
        let mut v = vec![n];
        let mut cur = doc.parent(n);
        while let Some(p) = cur {
            v.push(p);
            cur = doc.parent(p);
        }
        v.reverse();
        v
    };
    let (ca, cb) = (chain(this), chain(other));
    if ca[0] != cb[0] {
        // Different trees: disconnected, ordered consistently but arbitrarily.
        return 1 | 32 | if other.0 < this.0 { 2 } else { 4 };
    }
    let mut i = 0;
    while i < ca.len() && i < cb.len() && ca[i] == cb[i] {
        i += 1;
    }
    if i == ca.len() {
        return 16 | 4; // other is inside this
    }
    if i == cb.len() {
        return 8 | 2; // other contains this
    }
    let parent = ca[i - 1];
    let kids = doc.children(parent);
    let pa = kids.iter().position(|k| *k == ca[i]).unwrap_or(0);
    let pb = kids.iter().position(|k| *k == cb[i]).unwrap_or(0);
    if pb < pa { 2 } else { 4 }
}

/// Prepares the `<script>` elements an insertion just connected, in tree
/// order (HTML "prepare the script element"). External and module scripts
/// queue for the page pump; inline classic scripts run synchronously inside
/// the inserting call, as in every browser: feature tests and loaders read
/// the globals an injected script defines right after `appendChild` returns.
/// Empty inline scripts stay unstarted, so giving them text later runs them.
pub(crate) fn scripts_connected(it: &mut Interp, st: &Rc<RefCell<DomState>>, root: NodeId) {
    // Text inserted into a connected, not yet started script runs it.
    let parent = st.borrow().doc.parent(root);
    if let Some(p) = parent {
        script_children_changed(it, st, p);
    }
    let scripts: Vec<NodeId> = {
        let s = st.borrow();
        if !s.doc.is_in_document(root) {
            return;
        }
        crate::bindings::subtree_elements(&s.doc, root)
            .into_iter()
            .filter(|n| s.doc.tag_name(*n) == "script" && !s.executed_scripts.contains(n))
            .collect()
    };
    let mut prefetch: Vec<String> = Vec::new();
    for node in scripts {
        let job = {
            let s = st.borrow();
            // An earlier script in this batch may have moved or run it.
            if !s.doc.is_in_document(node) || s.executed_scripts.contains(&node) {
                continue;
            }
            let ty = s.doc.attr(node, "type").unwrap_or("").to_ascii_lowercase();
            let inline_classic = s.doc.attr(node, "src").is_none()
                && s.doc.attr(node, "nomodule").is_none()
                && crate::page::is_classic_script_type(&ty);
            if inline_classic {
                Some(s.doc.text_content(node))
            } else {
                None
            }
        };
        match job {
            None => {
                let mut s = st.borrow_mut();
                // Start the download now: the pump fetches pending scripts one
                // at a time, and a bundler's runtime inserts its chunks in a
                // burst (MDN: ~50, ~35ms each back to back).
                if let Some(src) = s.doc.attr(node, "src") {
                    let url = s.base.resolve(src);
                    if matches!(url.scheme.as_str(), "http" | "https") {
                        prefetch.push(url.to_string());
                    }
                }
                s.pending_scripts.push(node);
            }
            Some(source) if source.trim().is_empty() => {}
            Some(source) => run_inline_script(it, st, node, &source),
        }
    }
    if !prefetch.is_empty() && std::env::var_os("VEYRA_NO_PREFETCH").is_none() {
        let client = st.borrow().client.clone();
        if let Some(client) = client {
            client.prefetch(prefetch, veyra_net::ResourceType::Script);
        }
    }
}

/// Runs an inserted inline script now, with `document.currentScript` set.
/// Errors are reported like any uncaught script error, never thrown into the
/// code that inserted the element.
fn run_inline_script(it: &mut Interp, st: &Rc<RefCell<DomState>>, node: NodeId, source: &str) {
    let (prev_script, prev_base) = {
        let mut s = st.borrow_mut();
        s.executed_scripts.insert(node);
        (s.current_script.replace(node), s.script_base.take())
    };
    let name = format!("inline-script-inserted-{node:?}");
    it.note_source(&name, source);
    let prev_source = it.current_source.replace(name);
    let result = it.eval_script(source);
    it.current_source = prev_source;
    {
        let mut s = st.borrow_mut();
        s.current_script = prev_script;
        s.script_base = prev_base;
    }
    if let Err(e) = result {
        st.borrow_mut().script_errors.push(format!(
            "script error [inline, inserted] {}: {} [stack: {}]",
            e.kind,
            e.message,
            e.stack.join("; ")
        ));
        let filename = st.borrow().doc.url.to_string();
        crate::event_api::report_exception(it, st, &e, &filename);
    }
}

/// Scripts created by `innerHTML`/`insertAdjacentHTML` are marked "already
/// started" by the fragment parser and never run.
fn mark_parsed_scripts_started(s: &mut DomState, nodes: &[NodeId]) {
    for &n in nodes {
        for e in crate::bindings::subtree_elements(&s.doc, n) {
            if s.doc.tag_name(e) == "script" {
                s.executed_scripts.insert(e);
            }
        }
    }
}

/// A connected inline script that had no text when inserted runs once its
/// children change (HTML "children changed steps" for `<script>`).
fn script_children_changed(it: &mut Interp, st: &Rc<RefCell<DomState>>, node: NodeId) {
    let run = {
        let s = st.borrow();
        s.doc.tag_name(node) == "script"
            && s.doc.is_in_document(node)
            && !s.executed_scripts.contains(&node)
            && s.doc.attr(node, "src").is_none()
    };
    if run {
        scripts_connected(it, st, node);
    }
}

/// The `<option>`s a `<select>` owns: its option children and those of its
/// `<optgroup>` children, in tree order.
pub(crate) fn select_options(doc: &Document, select: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    for &c in doc.children(select) {
        match doc.tag_name(c) {
            "option" => out.push(c),
            "optgroup" => out.extend(doc.children(c).iter().copied().filter(|g| doc.tag_name(*g) == "option")),
            _ => {}
        }
    }
    out
}

/// An option's value: its `value` attribute, else its text with white space
/// stripped and collapsed.
pub(crate) fn option_value(doc: &Document, option: NodeId) -> String {
    match doc.attr(option, "value") {
        Some(v) => v.to_string(),
        None => doc.text_content(option).split_ascii_whitespace().collect::<Vec<_>>().join(" "),
    }
}

/// Converts ChildNode/ParentNode method arguments to nodes: node wrappers are
/// used as they are, anything else becomes a new text node.
fn nodes_from_args(it: &mut Interp, st: &Rc<RefCell<DomState>>, args: &[Value]) -> Result<Vec<NodeId>, JsError> {
    let mut out = Vec::with_capacity(args.len());
    for v in args {
        if v.is_object() {
            if let Ok(id) = node_of(it, v) {
                out.push(id);
                continue;
            }
        }
        let text = it.to_string(v)?.to_string();
        let t = st.borrow_mut().doc.alloc(NodeType::Text(text));
        out.push(t);
    }
    Ok(out)
}
