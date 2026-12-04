//! Event dispatch (bubble phase) and browser default actions.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use veyra_dom::NodeId;
use veyra_js::{Interp, JsError, Value};
use veyra_js::value::{define, define_accessor, own_prop};

use crate::bindings::{arg, strict, wrap, wrappers};
use crate::state::{DomState, Listener, Mutation};

/// Returns the event path from `target` to the document, crossing shadow
/// boundaries through their hosts when the event is composed.
pub(crate) fn event_path(state: &DomState, target: NodeId, composed: bool) -> Vec<NodeId> {
    let mut chain = Vec::new();
    let mut cur = Some(target);
    while let Some(n) = cur {
        chain.push(n);
        if composed {
            if state.doc.is_shadow_root(n) {
                if let Some(host) = state.doc.shadow_hosts.get(&n).copied() {
                    cur = Some(host);
                    continue;
                }
            }
        }
        cur = state.doc.parent(n);
    }
    chain
}

pub fn dispatch_event(
    it: &mut Interp,
    state: &Rc<RefCell<DomState>>,
    target: NodeId,
    event_type: &str,
) -> Result<bool, JsError> {
    dispatch_event_object(it, state, target, event_type, None)
}

/// Dispatches an existing event object (or a fresh one) and preserves its
/// public fields. DOM `dispatchEvent` must use the object the page created so
/// listeners can read `detail`, `bubbles` and `composed`.
pub fn dispatch_event_object(
    it: &mut Interp,
    state: &Rc<RefCell<DomState>>,
    target: NodeId,
    fallback_type: &str,
    supplied: Option<Value>,
) -> Result<bool, JsError> {
    it.begin_turn();
    let fresh = !matches!(&supplied, Some(Value::Object(_)));
    let event = match supplied {
        Some(v @ Value::Object(_)) => v,
        _ => it.object(),
    };
    if fresh {
        if let Some(e) = event.as_object() {
            define(e, "bubbles", Value::Bool(true));
            define(e, "composed", Value::Bool(true));
            define(e, "cancelable", Value::Bool(true));
        }
    }
    let event_type = it
        .get_member(event.clone(), "type")
        .ok()
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .unwrap_or_else(|| fallback_type.to_string());
    let composed = it
        .get_member(event.clone(), "composed")
        .map(|v| v.truthy())
        .unwrap_or(true);
    let bubbles = it
        .get_member(event.clone(), "bubbles")
        .map(|v| v.truthy())
        .unwrap_or(true);
    let chain = {
        let s = state.borrow();
        event_path(&s, target, composed)
    };
    let walk_chain = if bubbles { chain.clone() } else { vec![target] };
    let handlers: Vec<Listener> = {
        let s = state.borrow();
        s.listeners
            .iter()
            .filter(|l| l.event == event_type && walk_chain.contains(&l.node))
            .cloned()
            .collect()
    };

    let prevented = Rc::new(Cell::new(false));
    let stopped = Rc::new(Cell::new(false));
    if let Some(e) = event.as_object() {
        define(e, "type", Value::string(event_type.clone()));
        define(e, "target", wrap(it, state, target));
        define(e, "currentTarget", wrap(it, state, target));
        if own_prop(e, "timeStamp").is_none() {
            define(e, "timeStamp", Value::Number(it.now_ms()));
        }
        let p = prevented.clone();
        define(e, "preventDefault", it.native("preventDefault", 0, move |_, _, _| {
            p.set(true);
            Ok(Value::Undefined)
        }));
        let sf = stopped.clone();
        define(e, "stopPropagation", it.native("stopPropagation", 0, move |_, _, _| {
            sf.set(true);
            Ok(Value::Undefined)
        }));
        let sf = stopped.clone();
        define(e, "stopImmediatePropagation", it.native("stopImmediatePropagation", 0, move |_, _, _| {
            sf.set(true);
            Ok(Value::Undefined)
        }));
        let st = state.clone();
        let path = chain.clone();
        define(e, "composedPath", it.native("composedPath", 0, move |it, _, _| {
            Ok(wrappers(it, &st, path.iter().copied()))
        }));
        if event_type == "click" {
            if own_prop(e, "button").is_none() {
                define(e, "button", Value::Number(0.0));
            }
            if own_prop(e, "clientX").is_none() {
                define(e, "clientX", Value::Number(0.0));
            }
            if own_prop(e, "clientY").is_none() {
                define(e, "clientY", Value::Number(0.0));
            }
            if own_prop(e, "detail").is_none() {
                define(e, "detail", Value::Number(1.0));
            }
        }
        if event_type == "keydown" || event_type == "keyup" || event_type == "keypress" {
            // Defaults only: the browser's own key events arrive with their
            // real `key`, `code` and modifiers already set.
            for (k, v) in [
                ("key", Value::string("")),
                ("code", Value::string("")),
                ("repeat", Value::Bool(false)),
                ("altKey", Value::Bool(false)),
                ("ctrlKey", Value::Bool(false)),
                ("metaKey", Value::Bool(false)),
                ("shiftKey", Value::Bool(false)),
                ("isComposing", Value::Bool(false)),
                ("location", Value::Number(0.0)),
            ] {
                if own_prop(e, k).is_none() {
                    define(e, k, v);
                }
            }
            if own_prop(e, "keyCode").is_none() {
                let key = own_prop(e, "key").and_then(|p| p.value.as_str().map(|s| s.to_string())).unwrap_or_default();
                let code = legacy_key_code(&key);
                define(e, "keyCode", Value::Number(code));
                define(e, "which", Value::Number(code));
                define(e, "charCode", Value::Number(if event_type == "keypress" { key.chars().next().map(|c| c as u32 as f64).unwrap_or(0.0) } else { 0.0 }));
            }
        }
    }

    for l in handlers {
        if stopped.get() {
            break;
        }
        if let Some(e) = event.as_object() {
            define(e, "currentTarget", wrap(it, state, l.node));
        }
        let this = wrap(it, state, l.node);
        let result = it.call_value(&l.callback, this, vec![event.clone()]);
        if l.once {
            state.borrow_mut().listeners.retain(|x| {
                !(x.node == l.node && strict(&x.callback, &l.callback) && x.event == event_type)
            });
        }
        if let Err(e) = result {
            it.output.push(format!("event handler error: {e}"));
        }
    }
    // Property handlers (`script.onload = …`, `img.onerror = …`) are part of
    // the event path as well. Bundler chunk loading resolves its promise in a
    // script's `onload`, so skipping these stalls every dynamic import and, in
    // turn, hydration.
    if !stopped.get() {
        let key = format!("on{event_type}");
        for node in walk_chain.clone() {
            if stopped.get() {
                break;
            }
            let target = wrap(it, state, node);
            let handler = it
                .get_member(target.clone(), &key)
                .unwrap_or(Value::Undefined);
            if handler.is_callable() {
                if let Some(e) = event.as_object() {
                    define(e, "currentTarget", target.clone());
                }
                let result = it.call_value(&handler, target, vec![event.clone()]);
                if let Err(e) = result {
                    it.output.push(format!("event handler error: {e}"));
                }
            }
        }
    }
    if let Some(e) = event.as_object() {
        define(e, "defaultPrevented", Value::Bool(prevented.get()));
    }

    // The default action belongs to the event, not to propagation:
    // `preventDefault()` cancels it, `stopPropagation()` does not. The other
    // way round let a page's `preventDefault()` on a link click navigate
    // anyway, and dropped checkbox toggles under a listener that only stopped
    // bubbling.
    if !prevented.get() {
        default_action(it, state, target, &event_type)?;
    }
    Ok(prevented.get())
}

fn default_action(
    it: &mut Interp,
    state: &Rc<RefCell<DomState>>,
    target: NodeId,
    event_type: &str,
) -> Result<(), JsError> {
    if event_type != "click" {
        return Ok(());
    }
    let mut navigation = None;
    let mut toggle: Option<(NodeId, bool)> = None;
    let mut submit_form: Option<NodeId> = None;
    {
        let s = state.borrow();
        let mut cur = Some(target);
        let mut depth = 0;
        while let Some(n) = cur {
            let tag = s.doc.tag_name(n);
            if tag == "a" {
                if let Some(href) = s.doc.attr(n, "href") {
                    if !href.starts_with('#')
                        && !href.to_ascii_lowercase().starts_with("javascript:")
                        && !href.to_ascii_lowercase().starts_with("mailto:")
                    {
                        navigation = Some(s.resolve(href));
                    }
                }
                break;
            }
            if tag == "input" {
                let ty = s.doc.attr(n, "type").unwrap_or("text").to_ascii_lowercase();
                if ty == "checkbox" || ty == "radio" {
                    let current = s
                        .checked
                        .get(&n)
                        .copied()
                        .unwrap_or_else(|| s.doc.attr(n, "checked").is_some());
                    toggle = Some((n, !current));
                }
                if ty == "submit" {
                    if let Some(form) = closest_tag(&s, n, "form") {
                        submit_form = Some(form);
                    }
                }
            }
            if tag == "button" {
                let ty = s.doc.attr(n, "type").unwrap_or("submit").to_ascii_lowercase();
                if ty == "submit" {
                    if let Some(form) = closest_tag(&s, n, "form") {
                        submit_form = Some(form);
                    }
                }
            }
            if tag == "form" {
                break;
            }
            cur = s.doc.parent(n);
            depth += 1;
            if depth > 200 {
                break;
            }
        }
    }
    if let Some((node, checked)) = toggle {
        let mut s = state.borrow_mut();
        s.checked.insert(node, checked);
        if checked {
            s.doc.set_attr(node, "checked", "");
        } else {
            s.doc.remove_attr(node, "checked");
        }
        s.mark_sibling_scope_dirty(node);
    }
    if let Some(form) = submit_form {
        submit_form_default(it, state, form, Some(target))?;
    }
    if let Some(url) = navigation {
        state.borrow_mut().navigation = Some(url);
    }
    Ok(())
}

/// Submits `form` as a browser does: a `submit` event the page may cancel,
/// then (for `method=get`) navigation to the action URL with the fields
/// URL-encoded into its query. Dispatching the event alone left every plain
/// HTML search form (a search box with no script handling it) doing nothing.
pub fn submit_form_default(
    it: &mut Interp,
    state: &Rc<RefCell<DomState>>,
    form: NodeId,
    submitter: Option<NodeId>,
) -> Result<(), JsError> {
    let prevented = dispatch_event(it, state, form, "submit")?;
    if prevented {
        return Ok(());
    }
    let url = {
        let s = state.borrow();
        form_submission_url(&s, form, submitter)
    };
    if let Some(url) = url {
        state.borrow_mut().navigation = Some(url);
    }
    Ok(())
}

/// The URL a GET submission of `form` navigates to; `None` for methods this
/// browser cannot navigate with (`post`, `dialog`).
pub fn form_submission_url(s: &DomState, form: NodeId, submitter: Option<NodeId>) -> Option<veyra_common::Url> {
    let pick = |name: &str| -> Option<String> {
        submitter
            .and_then(|b| s.doc.attr(b, &format!("form{name}")).map(|v| v.to_string()))
            .or_else(|| s.doc.attr(form, name).map(|v| v.to_string()))
    };
    let method = pick("method").unwrap_or_else(|| "get".into()).to_ascii_lowercase();
    if method != "get" {
        return None;
    }
    let action = pick("action").unwrap_or_default();
    let mut url = if action.trim().is_empty() { s.base.clone() } else { s.resolve(action.trim()) };
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut stack: Vec<NodeId> = s.doc.children(form).iter().rev().copied().collect();
    while let Some(n) = stack.pop() {
        stack.extend(s.doc.children(n).iter().rev().copied());
        if !s.doc.is_element(n) || s.doc.attr(n, "disabled").is_some() {
            continue;
        }
        let Some(name) = s.doc.attr(n, "name").filter(|v| !v.is_empty()) else { continue };
        let value_of = |n: NodeId| -> String {
            s.form_values
                .get(&n)
                .cloned()
                .or_else(|| s.doc.attr(n, "value").map(|v| v.to_string()))
                .unwrap_or_default()
        };
        match s.doc.tag_name(n) {
            "input" => {
                let ty = s.doc.attr(n, "type").unwrap_or("text").to_ascii_lowercase();
                match ty.as_str() {
                    "checkbox" | "radio" => {
                        let on = s.checked.get(&n).copied().unwrap_or_else(|| s.doc.attr(n, "checked").is_some());
                        if on {
                            let v = s.doc.attr(n, "value").unwrap_or("on").to_string();
                            pairs.push((name.to_string(), v));
                        }
                    }
                    "submit" | "image" | "button" | "reset" => {
                        if Some(n) == submitter {
                            pairs.push((name.to_string(), value_of(n)));
                        }
                    }
                    "file" => {}
                    _ => pairs.push((name.to_string(), value_of(n))),
                }
            }
            "button" => {
                if Some(n) == submitter {
                    pairs.push((name.to_string(), value_of(n)));
                }
            }
            "textarea" => {
                let v = s.form_values.get(&n).cloned().unwrap_or_else(|| s.doc.text_content(n));
                pairs.push((name.to_string(), v));
            }
            "select" => {
                let opts: Vec<NodeId> = {
                    let mut out = Vec::new();
                    let mut st: Vec<NodeId> = s.doc.children(n).iter().rev().copied().collect();
                    while let Some(o) = st.pop() {
                        if s.doc.tag_name(o) == "option" {
                            out.push(o);
                        }
                        st.extend(s.doc.children(o).iter().rev().copied());
                    }
                    out
                };
                let chosen = s
                    .form_values
                    .get(&n)
                    .cloned()
                    .or_else(|| {
                        opts.iter()
                            .find(|o| s.doc.attr(**o, "selected").is_some())
                            .or(opts.first())
                            .map(|o| s.doc.attr(*o, "value").map(|v| v.to_string()).unwrap_or_else(|| s.doc.text_content(*o).trim().to_string()))
                    });
                if let Some(v) = chosen {
                    pairs.push((name.to_string(), v));
                }
            }
            _ => {}
        }
    }
    let enc = |v: &str| -> String {
        let mut out = String::new();
        for b in v.bytes() {
            match b {
                b' ' => out.push('+'),
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'-' | b'.' | b'_' => out.push(b as char),
                _ => out.push_str(&format!("%{b:02X}")),
            }
        }
        out
    };
    let query: Vec<String> = pairs.iter().map(|(k, v)| format!("{}={}", enc(k), enc(v))).collect();
    url.query = Some(query.join("&"));
    url.fragment = None;
    Some(url)
}

fn closest_tag(state: &DomState, node: NodeId, tag: &str) -> Option<NodeId> {
    let mut cur = Some(node);
    while let Some(n) = cur {
        if state.doc.tag_name(n) == tag {
            return Some(n);
        }
        cur = state.doc.parent(n);
    }
    None
}

pub fn records_to_array(
    it: &mut Interp,
    state: &Rc<RefCell<DomState>>,
    records: &[Mutation],
) -> Value {
    let mut out = Vec::new();
    for m in records {
        let obj = it.object();
        if let Some(o) = obj.as_object() {
            define(o, "type", Value::string(m.kind));
            define(o, "target", wrap(it, state, m.target));
            let added: Vec<Value> = m.added.iter().map(|n| wrap(it, state, *n)).collect();
            let removed: Vec<Value> = m.removed.iter().map(|n| wrap(it, state, *n)).collect();
            define(o, "addedNodes", it.array_from(added));
            define(o, "removedNodes", it.array_from(removed));
            define(
                o,
                "attributeName",
                m.attribute.as_ref().map(|a| Value::string(a.clone())).unwrap_or(Value::Null),
            );
        }
        out.push(obj);
    }
    it.array_from(out)
}

#[allow(dead_code)]
fn button_of(args: &[Value]) -> Value {
    arg(args, 0)
}

/// `KeyboardEvent.keyCode` for a `key` value; old scripts (and a lot of new
/// ones) still test `e.keyCode === 13`.
pub fn legacy_key_code(key: &str) -> f64 {
    match key {
        "Backspace" => 8.0,
        "Tab" => 9.0,
        "Enter" => 13.0,
        "Shift" => 16.0,
        "Control" => 17.0,
        "Alt" => 18.0,
        "Escape" => 27.0,
        " " => 32.0,
        "PageUp" => 33.0,
        "PageDown" => 34.0,
        "End" => 35.0,
        "Home" => 36.0,
        "ArrowLeft" => 37.0,
        "ArrowUp" => 38.0,
        "ArrowRight" => 39.0,
        "ArrowDown" => 40.0,
        "Delete" => 46.0,
        _ => {
            let mut chars = key.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphabetic() => c.to_ascii_uppercase() as u32 as f64,
                (Some(c), None) if c.is_ascii_digit() => c as u32 as f64,
                (Some(c), None) => match c {
                    ';' | ':' => 186.0,
                    '=' | '+' => 187.0,
                    ',' | '<' => 188.0,
                    '-' | '_' => 189.0,
                    '.' | '>' => 190.0,
                    '/' | '?' => 191.0,
                    '`' | '~' => 192.0,
                    '[' | '{' => 219.0,
                    '\\' | '|' => 220.0,
                    ']' | '}' => 221.0,
                    '\'' | '"' => 222.0,
                    _ => 0.0,
                },
                _ => 0.0,
            }
        }
    }
}
