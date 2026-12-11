//! Event dispatch (capture, target and bubble phases), listener
//! registration and browser default actions.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use veyra_dom::NodeId;
use veyra_js::{Interp, JsError, Value};
use veyra_js::value::{define, own_prop};

use crate::bindings::{arg, strict, wrap, wrappers};
use crate::state::{DomState, Listener, Mutation, QueuedRecord, WINDOW};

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

/// The tree `node` belongs to: the shadow root at the top of its parent
/// chain, or `None` for the document tree.
fn tree_root(doc: &veyra_dom::Document, node: NodeId) -> Option<NodeId> {
    let mut cur = Some(node);
    let mut last = node;
    while let Some(n) = cur {
        last = n;
        cur = doc.parent(n);
    }
    if doc.is_shadow_root(last) {
        Some(last)
    } else {
        None
    }
}

/// The target an event reports to a listener on `relative`: nodes inside a
/// shadow tree are retargeted to its host when the listener lives outside it.
fn retargeted_target(doc: &veyra_dom::Document, target: NodeId, relative: NodeId) -> NodeId {
    let mut t = target;
    loop {
        let Some(root) = tree_root(doc, t) else { return t };
        let Some(host) = doc.host_of(root) else { return t };
        if relative == host || doc.in_shadow_tree(relative, root) {
            return t;
        }
        t = host;
    }
}

/// Reads `addEventListener`'s third argument: a `useCapture` boolean or an
/// options object (`capture`, `once`, `signal`).
fn listener_options(it: &mut Interp, opt: Option<&Value>) -> (bool, bool, Option<Value>) {
    match opt {
        Some(o @ Value::Object(_)) => {
            let capture = it.get_member(o.clone(), "capture").map(|v| v.truthy()).unwrap_or(false);
            let once = it.get_member(o.clone(), "once").map(|v| v.truthy()).unwrap_or(false);
            let signal = it.get_member(o.clone(), "signal").ok().filter(|s| s.is_object());
            (capture, once, signal)
        }
        Some(v) => (v.truthy(), false, None),
        None => (false, false, None),
    }
}

/// `EventTarget.addEventListener` for a node or `WINDOW`. A listener is
/// registered once per (type, callback, capture); `{ signal }` removes it
/// when the signal aborts, and an already aborted signal adds nothing.
pub fn add_listener(it: &mut Interp, state: &Rc<RefCell<DomState>>, node: NodeId, args: &[Value]) -> Result<Value, JsError> {
    let event = it.to_string(&arg(args, 0))?.to_string();
    let callback = arg(args, 1);
    // A function or an EventListener object (`{ handleEvent() {} }`).
    if !callback.is_object() {
        return Ok(Value::Undefined);
    }
    let (capture, once, signal) = listener_options(it, args.get(2));
    if let Some(sig) = &signal {
        if it.get_member(sig.clone(), "aborted").map(|v| v.truthy()).unwrap_or(false) {
            return Ok(Value::Undefined);
        }
    }
    {
        let mut s = state.borrow_mut();
        let exists = s
            .listeners
            .iter()
            .any(|l| l.node == node && l.capture == capture && l.event == event && strict(&l.callback, &callback));
        if exists {
            return Ok(Value::Undefined);
        }
        s.listeners.push(Listener {
            node,
            event: event.clone(),
            callback: callback.clone(),
            once,
            capture,
            world: it.world_id,
        });
    }
    if let Some(sig) = signal {
        let st = state.clone();
        let remover = it.native("", 0, move |_, _, _| {
            st.borrow_mut().listeners.retain(|l| {
                !(l.node == node && l.capture == capture && l.event == event && strict(&l.callback, &callback))
            });
            Ok(Value::Undefined)
        });
        let add = it.get_member(sig.clone(), "addEventListener").unwrap_or(Value::Undefined);
        if add.is_callable() {
            it.call_value(&add, sig, vec![Value::string("abort"), remover])?;
        }
    }
    Ok(Value::Undefined)
}

/// `EventTarget.removeEventListener`: matches type, callback and capture.
pub fn remove_listener(it: &mut Interp, state: &Rc<RefCell<DomState>>, node: NodeId, args: &[Value]) -> Result<Value, JsError> {
    let event = it.to_string(&arg(args, 0))?.to_string();
    let callback = arg(args, 1);
    let (capture, _, _) = listener_options(it, args.get(2));
    state.borrow_mut().listeners.retain(|l| {
        !(l.node == node && l.capture == capture && l.event == event && strict(&l.callback, &callback))
    });
    Ok(Value::Undefined)
}

/// Window events that a `<body>` content attribute handles (`<body
/// onload>` is `window.onload`).
const BODY_WINDOW_HANDLERS: &[&str] = &[
    "onload", "onunload", "onbeforeunload", "onpagehide", "onpageshow", "onhashchange", "onpopstate",
    "onmessage", "onresize", "onscroll", "onerror", "onfocus", "onblur", "ononline", "onoffline", "onstorage",
];

/// Compiles an `on…` content attribute (`<button onclick="go()">`) into
/// the handler function the event handler IDL attribute would hold.
fn attribute_handler(it: &mut Interp, state: &Rc<RefCell<DomState>>, node: NodeId, key: &str) -> Option<Value> {
    let source = {
        let s = state.borrow();
        let element = if node == WINDOW {
            if !BODY_WINDOW_HANDLERS.contains(&key) {
                return None;
            }
            s.doc.body()?
        } else {
            node
        };
        s.doc.attr(element, key)?.to_string()
    };
    let ctor = it.get_member(Value::Object(it.global.clone()), "Function").ok()?;
    let args = if key == "onerror" && node == WINDOW {
        vec![Value::string("event, source, lineno, colno, error"), Value::string(source)]
    } else {
        vec![Value::string("event"), Value::string(source)]
    };
    match it.call_value(&ctor, Value::Undefined, args) {
        Ok(f) if f.is_callable() => Some(f),
        Ok(_) => None,
        Err(e) => {
            it.output.push(format!("event handler error: {e}"));
            None
        }
    }
}

/// Calls an event handler (`onclick`, `window.onerror`) the way the event
/// handler processing algorithm does: `window.onerror` gets the error's
/// parts and cancels by returning true; any other handler cancels by
/// returning false.
fn call_event_handler(
    it: &mut Interp,
    handler: &Value,
    current: &Value,
    event: &Value,
    node: NodeId,
    event_type: &str,
    prevented: &Rc<Cell<bool>>,
) {
    let error_parts = node == WINDOW
        && event_type == "error"
        && event.as_object().map(|e| own_prop(e, "message").is_some()).unwrap_or(false);
    let args = if error_parts {
        ["message", "filename", "lineno", "colno", "error"]
            .iter()
            .map(|k| it.get_member(event.clone(), k).unwrap_or(Value::Undefined))
            .collect()
    } else {
        vec![event.clone()]
    };
    let cancel = match it.call_value(handler, current.clone(), args) {
        Ok(Value::Bool(true)) => error_parts,
        Ok(Value::Bool(false)) => !error_parts && event_type != "beforeunload",
        Ok(_) => false,
        Err(e) => {
            it.output.push(format!("event handler error: {e}"));
            false
        }
    };
    if cancel {
        prevented.set(true);
        if let Some(e) = event.as_object() {
            define(e, "defaultPrevented", Value::Bool(true));
        }
    }
}

/// `globalThis[name].prototype`, so browser-made events are `instanceof`
/// the page-visible constructor.
fn global_proto(it: &mut Interp, name: &str) -> Option<veyra_js::value::ObjRef> {
    let ctor = it.get_member(Value::Object(it.global.clone()), name).ok()?;
    it.get_member(ctor, "prototype").ok()?.as_object().cloned()
}

/// Fires a plain event built by the browser (`load`, `scroll`,
/// `readystatechange`): `bubbles` as the event's definition says, not
/// cancelable.
pub fn fire_event(
    it: &mut Interp,
    state: &Rc<RefCell<DomState>>,
    target: NodeId,
    event_type: &str,
    bubbles: bool,
) -> Result<bool, JsError> {
    let event = it.object();
    if let Some(e) = event.as_object() {
        if let Some(proto) = global_proto(it, "Event") {
            e.borrow_mut().proto = Some(proto);
        }
        define(e, "type", Value::string(event_type));
        define(e, "bubbles", Value::Bool(bubbles));
        define(e, "cancelable", Value::Bool(false));
        define(e, "composed", Value::Bool(false));
        define(e, "isTrusted", Value::Bool(true));
    }
    dispatch_event_object(it, state, target, event_type, Some(event))
}

/// Reports an uncaught exception the way a browser does: an `ErrorEvent`
/// at the window, seen by `window.onerror` (called with message, source,
/// line, column and error) and `addEventListener('error')`.
pub fn report_exception(it: &mut Interp, state: &Rc<RefCell<DomState>>, error: &JsError, filename: &str) {
    let event = it.object();
    if let Some(e) = event.as_object() {
        if let Some(proto) = global_proto(it, "ErrorEvent") {
            e.borrow_mut().proto = Some(proto);
        }
        // The interpreter appends where it stopped (" at offset 5").
        let text = match error.message.rfind(" at offset ") {
            Some(i) if error.message[i + 11..].chars().all(|c| c.is_ascii_digit()) => &error.message[..i],
            _ => error.message.as_str(),
        };
        let message = if text.is_empty() {
            format!("Uncaught {}", error.kind)
        } else {
            format!("Uncaught {}: {}", error.kind, text)
        };
        // Errors the engine raised itself have no JS object yet: make the
        // `TypeError`/`ReferenceError` instance a thrown one would be.
        let thrown = match &error.value {
            Some(v) => v.clone(),
            None => {
                let ctor = it.get_member(Value::Object(it.global.clone()), error.kind).unwrap_or(Value::Undefined);
                if ctor.is_callable() {
                    it.call_value(&ctor, Value::Undefined, vec![Value::string(text)]).unwrap_or(Value::Null)
                } else {
                    Value::Null
                }
            }
        };
        define(e, "type", Value::string("error"));
        define(e, "message", Value::string(message));
        define(e, "filename", Value::string(filename));
        define(e, "lineno", Value::Number(error.line as f64));
        define(e, "colno", Value::Number(1.0));
        define(e, "error", thrown);
        define(e, "bubbles", Value::Bool(false));
        define(e, "cancelable", Value::Bool(true));
        define(e, "composed", Value::Bool(false));
        define(e, "isTrusted", Value::Bool(true));
    }
    let _ = dispatch_event_object(it, state, WINDOW, "error", Some(event));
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
        if target == WINDOW {
            vec![WINDOW]
        } else {
            let mut chain = event_path(&s, target, composed);
            // The document's parent in an event path is the window, except
            // for `load` (an image's load never reaches `window.onload`).
            if chain.last() == Some(&s.doc.root) && event_type != "load" {
                chain.push(WINDOW);
            }
            chain
        }
    };
    let handlers: Vec<Listener> = {
        let s = state.borrow();
        s.listeners
            .iter()
            .filter(|l| l.world == it.world_id && l.event == event_type && chain.contains(&l.node))
            .cloned()
            .collect()
    };

    let prevented = Rc::new(Cell::new(false));
    // `stopPropagation` lets the current node's listeners finish;
    // `stopImmediatePropagation` stops at once.
    let stopped = Rc::new(Cell::new(false));
    let stopped_now = Rc::new(Cell::new(false));
    if let Some(e) = event.as_object() {
        define(e, "type", Value::string(event_type.clone()));
        define(e, "target", wrap(it, state, target));
        define(e, "currentTarget", wrap(it, state, target));
        if own_prop(e, "timeStamp").is_none() {
            define(e, "timeStamp", Value::Number(it.now_ms()));
        }
        let p = prevented.clone();
        define(e, "defaultPrevented", Value::Bool(false));
        define(e, "preventDefault", it.native("preventDefault", 0, move |_, this, _| {
            p.set(true);
            // Later listeners read `defaultPrevented` during the dispatch.
            if let Some(o) = this.as_object() {
                define(o, "defaultPrevented", Value::Bool(true));
            }
            Ok(Value::Undefined)
        }));
        let sf = stopped.clone();
        define(e, "stopPropagation", it.native("stopPropagation", 0, move |_, _, _| {
            sf.set(true);
            Ok(Value::Undefined)
        }));
        let sf = stopped.clone();
        let sn = stopped_now.clone();
        define(e, "stopImmediatePropagation", it.native("stopImmediatePropagation", 0, move |_, _, _| {
            sf.set(true);
            sn.set(true);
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

    // DOM dispatch: capture listeners from the root down to the target's
    // parent, then every listener on the target (capturing ones first, as
    // Chromium does), then, for a bubbling event, non-capturing listeners
    // from the parent back up. A property handler (`onclick = …`, or the
    // `onclick` attribute) runs with its node's non-capturing listeners.
    let mut phases: Vec<(NodeId, u8)> = chain.iter().skip(1).rev().map(|&n| (n, 1u8)).collect();
    phases.push((target, 2));
    if bubbles {
        phases.extend(chain.iter().skip(1).map(|&n| (n, 3u8)));
    }
    let key = format!("on{event_type}");
    for (node, phase) in phases {
        if stopped.get() {
            break;
        }
        let mut here: Vec<&Listener> = handlers
            .iter()
            .filter(|l| {
                l.node == node
                    && match phase {
                        1 => l.capture,
                        3 => !l.capture,
                        _ => true,
                    }
            })
            .collect();
        if phase == 2 {
            here.sort_by_key(|l| !l.capture);
        }
        // Only nodes script can observe need a wrapper: one with listeners,
        // one script already touched (it may have an `on…` property), or one
        // carrying an `on…` attribute.
        let observable = !here.is_empty()
            || (phase != 1
                && (node == WINDOW || {
                    let s = state.borrow();
                    s.wrappers.contains_key(&node) || s.doc.attr(node, &key).is_some()
                }));
        if !observable {
            continue;
        }
        let current = wrap(it, state, node);
        let seen_target = if node == WINDOW {
            target
        } else {
            retargeted_target(&state.borrow().doc, target, node)
        };
        if let Some(e) = event.as_object() {
            define(e, "currentTarget", current.clone());
            define(e, "target", wrap(it, state, seen_target));
            define(e, "eventPhase", Value::Number(phase as f64));
        }
        // The event handler (`onclick`) sits in the listener list where it
        // was first set. A content attribute was set by the parser, before
        // any script listener; a property set from script is taken to come
        // after the node's listeners.
        let mut late_handler = None;
        let mut early_handler = None;
        if phase != 1 {
            let property = it.get_member(current.clone(), &key).unwrap_or(Value::Undefined);
            if property.is_callable() {
                late_handler = Some(property);
            } else {
                early_handler = attribute_handler(it, state, node, &key);
            }
        }
        for l in here {
            if stopped_now.get() {
                break;
            }
            // Capturing listeners on the target still run first.
            if !l.capture {
                if let Some(handler) = early_handler.take() {
                    call_event_handler(it, &handler, &current, &event, node, &event_type, &prevented);
                    if stopped_now.get() {
                        break;
                    }
                }
            }
            // A listener an earlier one removed does not run.
            let live = state.borrow().listeners.iter().any(|x| {
                x.node == l.node && x.capture == l.capture && x.event == l.event && strict(&x.callback, &l.callback)
            });
            if !live {
                continue;
            }
            if l.once {
                state.borrow_mut().listeners.retain(|x| {
                    !(x.node == l.node && x.capture == l.capture && x.event == l.event && strict(&x.callback, &l.callback))
                });
            }
            let (func, this) = if l.callback.is_callable() {
                (l.callback.clone(), current.clone())
            } else {
                // An EventListener object: `{ handleEvent(e) { … } }`.
                (it.get_member(l.callback.clone(), "handleEvent").unwrap_or(Value::Undefined), l.callback.clone())
            };
            if !func.is_callable() {
                continue;
            }
            if let Err(e) = it.call_value(&func, this, vec![event.clone()]) {
                it.output.push(format!("event handler error: {e}"));
            }
        }
        if let Some(handler) = early_handler.or(late_handler) {
            if !stopped_now.get() {
                call_event_handler(it, &handler, &current, &event, node, &event_type, &prevented);
            }
        }
    }
    if let Some(e) = event.as_object() {
        define(e, "eventPhase", Value::Number(0.0));
        define(e, "currentTarget", Value::Null);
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
    if event_type != "click" || target == WINDOW {
        return Ok(());
    }
    let mut navigation = None;
    // `target="_blank"` asks for a new window. The shell owns windows, so the
    // engine reports the request and leaves this document where it is.
    let mut new_window = None;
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
                        let url = s.resolve(href);
                        let blank = s
                            .doc
                            .attr(n, "target")
                            .map(|t| t.trim().eq_ignore_ascii_case("_blank"))
                            .unwrap_or(false);
                        if blank {
                            new_window = Some(url);
                        } else {
                            navigation = Some(url);
                        }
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
    if let Some(url) = new_window {
        state.borrow_mut().new_window = Some(url);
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

/// Calls each MutationObserver with the records queued for it since the
/// last checkpoint, in the order the observers were created. Returns true
/// when a callback ran. A throwing callback is reported to `window.onerror`
/// and the others still run.
pub fn deliver_mutation_records(it: &mut Interp, state: &Rc<RefCell<DomState>>) -> Result<bool, JsError> {
    let batches = {
        let mut s = state.borrow_mut();
        if !s.mutation_delivery_pending {
            return Ok(false);
        }
        s.mutation_delivery_pending = false;
        let mut order: Vec<(u64, Value, Option<Value>)> = Vec::new();
        for obs in &s.observers {
            if !order.iter().any(|(id, _, _)| *id == obs.id) {
                order.push((obs.id, obs.callback.clone(), obs.owner.clone()));
            }
        }
        let mut batches = Vec::new();
        for (id, callback, owner) in order {
            if let Some(records) = s.observer_queues.remove(&id) {
                if !records.is_empty() {
                    batches.push((callback, owner, records));
                }
            }
        }
        s.observer_queues.clear();
        batches
    };
    let ran = !batches.is_empty();
    for (callback, owner, records) in batches {
        let list = records_to_array(it, state, &records);
        let this = owner.unwrap_or(Value::Undefined);
        if let Err(e) = it.call_value(&callback, this.clone(), vec![list, this]) {
            let filename = state.borrow().doc.url.to_string();
            report_exception(it, state, &e, &filename);
        }
    }
    Ok(ran)
}

pub fn records_to_array(
    it: &mut Interp,
    state: &Rc<RefCell<DomState>>,
    records: &[QueuedRecord],
) -> Value {
    let mut out = Vec::new();
    for record in records {
        let m: &Mutation = &record.mutation;
        let obj = it.object();
        if let Some(o) = obj.as_object() {
            define(o, "oldValue", record.old_value.clone().map(Value::string).unwrap_or(Value::Null));
            define(o, "attributeNamespace", Value::Null);
            define(o, "previousSibling", Value::Null);
            define(o, "nextSibling", Value::Null);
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
