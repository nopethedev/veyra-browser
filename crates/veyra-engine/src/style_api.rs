//! classList, inline style, dataset and getComputedStyle.

use std::cell::RefCell;
use std::rc::Rc;

use veyra_common::{Color, Size};
use veyra_css::values::{
    BorderStyle, BoxSizing, Direction, Display, Length, Overflow, Position, Visibility,
};
use veyra_css::style::{
    BackgroundRepeat, BackgroundSize, Cursor, FontStyle, TextDecoration, TextTransform,
};
use veyra_css::{ComputedStyle, PseudoElement};
use veyra_dom::NodeId;
use veyra_js::{Interp, Value};
use veyra_js::value::{define, define_accessor};

use crate::bindings::{arg, getter, getset, method};
use crate::state::DomState;

pub fn make_class_list(it: &mut Interp, state: &Rc<RefCell<DomState>>, node: NodeId) -> Value {
    let obj = it.object();
    let o = obj.as_object().unwrap().clone();
    let st = state.clone();
    method(it, &o, "add", 1, &st, node, |it, st, n, args| {
        for v in &args {
            let class = it.to_string(v)?;
            let mut s = st.borrow_mut();
            let mut classes = s.doc.classes(n);
            if !classes.contains(&class) {
                let old = s.doc.attr(n, "class").unwrap_or("").to_string();
                classes.push(class);
                s.doc.set_attr(n, "class", &classes.join(" "));
                s.mark_class_dirty(n, &old);
            }
        }
        Ok(Value::Undefined)
    });
    let st = state.clone();
    method(it, &o, "remove", 1, &st, node, |it, st, n, args| {
        for v in &args {
            let class = it.to_string(v)?;
            let mut s = st.borrow_mut();
            let mut classes = s.doc.classes(n);
            classes.retain(|c| c != &class);
            let value = classes.join(" ");
            // Removing a class the element does not have changes no style.
            // Dawn removes one from <html> on every turn, and each removal
            // restyled and relaid out the whole page every frame.
            let old = s.doc.attr(n, "class").unwrap_or("").to_string();
            let changed = s.doc.attr(n, "class") != Some(value.as_str());
            s.doc.set_attr(n, "class", &value);
            if changed {
                s.mark_class_dirty(n, &old);
            }
        }
        Ok(Value::Undefined)
    });
    let st = state.clone();
    method(it, &o, "toggle", 2, &st, node, |it, st, n, args| {
        let class = it.to_string(&arg(&args, 0))?;
        let force = args.get(1).map(|v| v.truthy());
        let mut s = st.borrow_mut();
        let mut classes = s.doc.classes(n);
        let has = classes.contains(&class);
        let want = force.unwrap_or(!has);
        if want && !has {
            classes.push(class);
        } else if !want && has {
            classes.retain(|c| c != &class);
        }
        let value = classes.join(" ");
        let old = s.doc.attr(n, "class").unwrap_or("").to_string();
        let changed = s.doc.attr(n, "class") != Some(value.as_str());
        s.doc.set_attr(n, "class", &value);
        if changed {
            s.mark_class_dirty(n, &old);
        }
        Ok(Value::Bool(want))
    });
    let st = state.clone();
    method(it, &o, "contains", 1, &st, node, |it, st, n, args| {
        let class = it.to_string(&arg(&args, 0))?;
        Ok(Value::Bool(st.borrow().doc.classes(n).contains(&class)))
    });
    // DOMTokenList.supports(): true only for the token lists browsers define
    // themselves. A class list has none, but the method must exist because
    // feature detection calls it.
    let st = state.clone();
    method(it, &o, "supports", 1, &st, node, |_, _, _, _| Ok(Value::Bool(false)));
    let st = state.clone();
    method(it, &o, "replace", 2, &st, node, |it, st, n, args| {
        let old = it.to_string(&arg(&args, 0))?;
        let new = it.to_string(&arg(&args, 1))?;
        let mut s = st.borrow_mut();
        let mut classes = s.doc.classes(n);
        let changed = if let Some(pos) = classes.iter().position(|c| c == &old) {
            classes[pos] = new;
            true
        } else {
            false
        };
        if changed {
            let old = s.doc.attr(n, "class").unwrap_or("").to_string();
            s.doc.set_attr(n, "class", &classes.join(" "));
            s.mark_class_dirty(n, &old);
        }
        Ok(Value::Bool(changed))
    });
    let st = state.clone();
    let len = it.native("length", 0, move |_, _, _| {
        Ok(Value::Number(st.borrow().doc.classes(node).len() as f64))
    });
    define_accessor(&o, "length", Some(len), None, false);
    let st = state.clone();
    getter(it, &o, "value", &st, node, |_, st, n| {
        Ok(Value::string(st.borrow().doc.attr(n, "class").unwrap_or("").to_string()))
    });
    let st = state.clone();
    method(it, &o, "item", 1, &st, node, |_it, st, n, args| {
        let i = arg(&args, 0).to_index();
        Ok(st
            .borrow()
            .doc
            .classes(n)
            .get(i)
            .map(|c| Value::string(c.clone()))
            .unwrap_or(Value::Null))
    });
    let st = state.clone();
    method(it, &o, "toString", 0, &st, node, |_, st, n, _| {
        Ok(Value::string(st.borrow().doc.attr(n, "class").unwrap_or("").to_string()))
    });
    let st = state.clone();
    let iter = it.native("Symbol.iterator", 0, move |it, _, _| {
        let values = st
            .borrow()
            .doc
            .classes(node)
            .into_iter()
            .map(Value::string)
            .collect();
        crate::bindings::array_iterator(it, values)
    });
    define(&o, "@@symbol:Symbol.iterator", iter.clone());
    define(&o, "values", iter);
    // DOMTokenList's other iteration members.
    let st = state.clone();
    let classes = move |st: &Rc<RefCell<DomState>>| -> Vec<String> { st.borrow().doc.classes(node) };
    let c1 = classes.clone();
    let st1 = st.clone();
    define(&o, "keys", it.native("keys", 0, move |it, _, _| {
        let n = c1(&st1).len();
        crate::bindings::array_iterator(it, (0..n).map(|i| Value::Number(i as f64)).collect())
    }));
    let c2 = classes.clone();
    let st2 = st.clone();
    define(&o, "entries", it.native("entries", 0, move |it, _, _| {
        let pairs = c2(&st2)
            .into_iter()
            .enumerate()
            .map(|(i, c)| it.array_from(vec![Value::Number(i as f64), Value::string(c)]))
            .collect();
        crate::bindings::array_iterator(it, pairs)
    }));
    let c3 = classes;
    let st3 = st;
    // The list is the call's receiver: capturing it would make a reference
    // cycle (a new classList object per access, never freed).
    define(&o, "forEach", it.native("forEach", 1, move |it, list, args| {
        let cb = arg(&args, 0);
        let this_arg = arg(&args, 1);
        for (i, c) in c3(&st3).into_iter().enumerate() {
            it.call_value(&cb, this_arg.clone(), vec![Value::string(c), Value::Number(i as f64), list.clone()])?;
        }
        Ok(Value::Undefined)
    }));
    obj
}

const STYLE_PROPS: &[&str] = &[
    "display", "position", "top", "right", "bottom", "left", "width", "height", "minWidth",
    "maxWidth", "minHeight", "maxHeight", "margin", "marginTop", "marginRight", "marginBottom",
    "marginLeft", "padding", "paddingTop", "paddingRight", "paddingBottom", "paddingLeft",
    "color", "backgroundColor", "background", "backgroundImage", "fontSize", "fontWeight",
    "fontFamily", "lineHeight", "letterSpacing", "textAlign", "textDecoration", "border",
    "borderWidth", "borderStyle", "borderColor", "borderRadius", "boxShadow", "opacity",
    "transform", "transformOrigin", "transition", "animation", "animationName",
    "animationDuration", "animationDelay", "animationIterationCount", "animationDirection",
    "animationFillMode", "animationPlayState", "animationTimingFunction",
    "animationTimeline", "animationRange", "animationRangeStart", "animationRangeEnd",
    "animationComposition", "timelineScope",
    "scrollTimelineName", "scrollTimelineAxis", "scrollTimeline",
    "viewTimelineName", "viewTimelineAxis", "viewTimelineInset", "viewTimeline",
    "transitionProperty", "transitionDuration", "transitionDelay", "transitionTimingFunction",
    "zIndex", "flex", "flexDirection",
    "justifyContent", "alignItems", "gap", "overflow", "overflowX", "overflowY", "cursor",
    "visibility", "objectFit", "objectPosition", "whiteSpace", "wordBreak", "gridTemplateColumns", "order",
];

pub fn make_style(it: &mut Interp, state: &Rc<RefCell<DomState>>, node: NodeId) -> Value {
    // `el.style` is the same object on every access (as in Chromium), and this
    // builds one setter and one getter per entry in `STYLE_PROPS`: rebuilding
    // it made a single `el.style.width = …` assignment cost tens of
    // microseconds. Every accessor reads the live `style` attribute, so a
    // cached object always reports current values.
    if let Some(cached) = state.borrow().style_objects.get(&node) {
        return cached.clone();
    }
    let obj = it.object();
    let o = obj.as_object().unwrap().clone();
    let st = state.clone();
    method(it, &o, "setProperty", 3, &st, node, |it, st, n, args| {
        let name = it.to_string(&arg(&args, 0))?;
        let value = if arg(&args, 1).is_nullish() { String::new() } else { it.to_string(&arg(&args, 1))? };
        // `setProperty(name, value, "important")` is how scripts beat an
        // `!important` stylesheet rule (hiding banners, overlays).
        let important = args.get(2).and_then(|v| v.as_str()).map(|p| p.eq_ignore_ascii_case("important")).unwrap_or(false);
        let value = if important && !value.trim().is_empty() { format!("{} !important", value.trim()) } else { value };
        set_inline_style(st, n, &name, &value);
        Ok(Value::Undefined)
    });
    let st = state.clone();
    method(it, &o, "getPropertyPriority", 1, &st, node, |it, st, n, args| {
        let name = it.to_string(&arg(&args, 0))?;
        let raw = raw_inline_style(&st.borrow(), n, &name).unwrap_or_default();
        Ok(Value::string(if strip_important(&raw).1 { "important" } else { "" }))
    });
    let st = state.clone();
    method(it, &o, "getPropertyValue", 1, &st, node, |it, st, n, args| {
        let name = it.to_string(&arg(&args, 0))?;
        Ok(Value::string(get_inline_style(&st.borrow(), n, &name).unwrap_or_default()))
    });
    let st = state.clone();
    method(it, &o, "removeProperty", 1, &st, node, |it, st, n, args| {
        let name = it.to_string(&arg(&args, 0))?;
        let old = get_inline_style(&st.borrow(), n, &name).unwrap_or_default();
        set_inline_style(st, n, &name, "");
        Ok(Value::string(old))
    });
    let st = state.clone();
    getset(
        it,
        &o,
        "cssText",
        &st,
        node,
        |_, st, n| Ok(Value::string(st.borrow().doc.attr(n, "style").unwrap_or("").to_string())),
        |it, st, n, v| {
            let text = it.to_string(&v)?;
            let mut s = st.borrow_mut();
            s.doc.set_attr(n, "style", &text);
            s.mark_style_dirty(n);
            Ok(())
        },
    );
    for prop in STYLE_PROPS {
        let kebab = camel_to_kebab(prop);
        let get_kebab = kebab.clone();
        let set_kebab = kebab.clone();
        getset(
            it,
            &o,
            prop,
            state,
            node,
            move |_, st, n| Ok(Value::string(get_inline_style(&st.borrow(), n, &get_kebab).unwrap_or_default())),
            move |it, st, n, v| {
                set_inline_style(st, n, &set_kebab, &it.to_string(&v)?);
                Ok(())
            },
        );
    }
    state.borrow_mut().style_objects.insert(node, obj.clone());
    obj
}

fn set_inline_style(state: &Rc<RefCell<DomState>>, node: NodeId, prop: &str, value: &str) {
    let mut s = state.borrow_mut();
    let attr = s.doc.attr(node, "style");
    let mut decls = split_declarations(attr.unwrap_or(""));
    if let Some(entry) = decls.iter_mut().find(|(k, _)| k == prop) {
        if value.is_empty() {
            decls.retain(|(k, _)| k != prop);
        } else {
            entry.1 = value.to_string();
        }
    } else if !value.is_empty() {
        decls.push((prop.to_string(), value.to_string()));
    }
    let serialized = serialize_declarations(&decls);
    // Keep the attribute write, but do not widen an existing element-only
    // restyle to every descendant for identical CSS. Selectors can distinguish
    // a missing attribute from an empty one and can match the raw spelling.
    let changed = attr != Some(serialized.as_str());
    s.doc.set_attr(node, "style", &serialized);
    if changed {
        s.mark_style_dirty(node);
    } else if s.styles_seq != s.mutation_seq {
        // A reinserted subtree may still need layout. Keep the pending
        // style check so a quick child-list read cannot hide that work.
        s.quick_style_pending = true;
    }
}

/// `color: red; margin-top: 3px;`, the way Chromium writes a style
/// attribute back.
fn serialize_declarations(decls: &[(String, String)]) -> String {
    decls.iter().map(|(k, v)| format!("{k}: {v};")).collect::<Vec<_>>().join(" ")
}

/// Splits a declaration block on the `;`s that end declarations: not those
/// inside quotes, parentheses (`url("data:image/png;base64,…")`) or after
/// a backslash.
pub(crate) fn split_declarations(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let push = |piece: &str, out: &mut Vec<(String, String)>| {
        if let Some((k, v)) = piece.split_once(':') {
            let k = k.trim();
            if !k.is_empty() {
                out.push((k.to_ascii_lowercase_if_property(), v.trim().to_string()));
            }
        }
    };
    for (i, c) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match c {
            '\\' => escaped = true,
            '"' | '\'' => match quote {
                Some(q) if q == c => quote = None,
                None => quote = Some(c),
                _ => {}
            },
            '(' if quote.is_none() => depth += 1,
            ')' if quote.is_none() => depth = (depth - 1).max(0),
            ';' if quote.is_none() && depth == 0 => {
                push(&text[start..i], &mut out);
                start = i + 1;
            }
            _ => {}
        }
    }
    push(&text[start..], &mut out);
    out
}

trait PropertyName {
    fn to_ascii_lowercase_if_property(&self) -> String;
}
impl PropertyName for str {
    /// Property names are case-insensitive; custom properties (`--x`) are not.
    fn to_ascii_lowercase_if_property(&self) -> String {
        if self.starts_with("--") { self.to_string() } else { self.to_ascii_lowercase() }
    }
}

/// A declared value without its `!important`, and whether it had one.
fn strip_important(value: &str) -> (String, bool) {
    let v = value.trim_end();
    if let Some(i) = v.to_ascii_lowercase().rfind("!important") {
        if v[i + 10..].trim().is_empty() {
            return (v[..i].trim_end().to_string(), true);
        }
    }
    (v.to_string(), false)
}

fn raw_inline_style(state: &DomState, node: NodeId, prop: &str) -> Option<String> {
    let attr = state.doc.attr(node, "style")?;
    split_declarations(attr).into_iter().rev().find(|(k, _)| k == prop).map(|(_, v)| v)
}

fn get_inline_style(state: &DomState, node: NodeId, prop: &str) -> Option<String> {
    raw_inline_style(state, node, prop).map(|v| strip_important(&v).0)
}

pub fn make_dataset(it: &mut Interp, state: &Rc<RefCell<DomState>>, node: NodeId) -> Value {
    let obj = it.object();
    let pairs = state.borrow().doc.attr_pairs(node).to_vec();
    if let Some(o) = obj.as_object() {
        for (k, v) in pairs {
            if let Some(rest) = k.strip_prefix("data-") {
                let key = kebab_to_camel(rest);
                define(o, &key, Value::string(v));
            }
        }
    }
    obj
}

/// Browsers recalculate style on demand: a style written earlier in the same
/// script turn is already visible to `getComputedStyle`. The style cache is
/// only rebuilt between turns, so refresh it when the DOM moved on.
pub(crate) fn ensure_styles(st: &Rc<RefCell<DomState>>) {
    let vp = st.borrow().viewport;
    if st.borrow().styles.has_scroll_timeline_animations() && st.borrow().styles.timeline_env.is_none() {
        crate::page::update_timeline_env_from_state(st, vp);
    }
    let stale = {
        let mut s = st.borrow_mut();
        if s.styles.has_active_transitions() {
            s.render_transitions_now();
        }
        if s.styles.has_running_animations() {
            s.render_animations_now();
        }
        s.styles_seq != s.mutation_seq
    };
    if stale {
        st.borrow_mut().restyle_dirty();
    }
    // A stylesheet or inline edit can create a scroll-driven animation during
    // the restyle above. Build its geometry and apply it on this same read.
    if st.borrow().styles.has_scroll_timeline_animations()
        && st.borrow().styles.timeline_env.is_none()
    {
        let before = st.borrow().mutation_seq;
        crate::page::update_timeline_env_from_state(st, vp);
        if st.borrow().mutation_seq != before || st.borrow().styles_seq != st.borrow().mutation_seq {
            st.borrow_mut().restyle_dirty();
        }
    }
}

/// The style a `getComputedStyle` read applies to: the element's own, or a
/// generated pseudo element's. A pseudo that generates no box still has a
/// declaration in a browser: the initial values of every property.
fn style_for(
    s: &DomState,
    node: NodeId,
    pseudo: Option<PseudoElement>,
) -> Rc<ComputedStyle> {
    match pseudo {
        Some(p) => s
            .styles
            .pseudo_style_rc(node, p)
            .unwrap_or_else(|| Rc::new(ComputedStyle::initial())),
        None => s.styles.style_rc(node),
    }
}

pub fn make_computed_style(
    it: &mut Interp,
    state: &Rc<RefCell<DomState>>,
    node: NodeId,
    pseudo: Option<PseudoElement>,
) -> Value {
    let obj = it.object();
    let o = obj.as_object().unwrap().clone();
    let st = state.clone();
    method(it, &o, "getPropertyValue", 1, &st, node, move |it, st, n, args| {
        let name = it.to_string(&arg(&args, 0))?;
        ensure_styles(st);
        let s = st.borrow();
        if pseudo.is_none()
            && matches!(name.as_str(), "grid-template-columns" | "grid-template-rows")
        {
            if let Some(v) = used_grid_tracks(&s, n, &name) {
                return Ok(Value::string(v));
            }
        }
        let style = style_for(&s, n, pseudo);
        if name == "content" {
            return Ok(Value::string(content_value(&style, pseudo)));
        }
        if name == "transform" {
            return Ok(Value::string(transform_value(&style, s.layout_boxes().get(&n).copied())));
        }
        Ok(Value::string(computed_value(&style, &name)))
    });
    for prop in [
        "display", "position", "color", "backgroundColor", "fontSize", "fontWeight", "width",
        "height", "margin", "marginTop", "marginRight", "marginBottom", "marginLeft",
        "padding", "paddingTop", "paddingRight", "paddingBottom", "paddingLeft", "opacity",
        "visibility", "zIndex", "borderRadius", "overflow", "transform", "textDecoration",
        "textDecorationLine", "gridTemplateColumns", "gridTemplateRows", "rowGap", "columnGap",
        "lineHeight", "fontFamily", "fontStyle", "letterSpacing", "wordSpacing", "textAlign",
        "textTransform", "direction", "whiteSpace", "gap", "top", "left", "right", "bottom",
        "flex", "flexWrap", "gridColumn", "gridRow",
        "backgroundImage", "backgroundSize", "backgroundRepeat",
        "justifyItems", "justifySelf", "alignItems", "alignSelf", "justifyContent",
        "alignContent", "gridTemplateAreas", "gridAutoColumns", "gridAutoRows", "flexDirection",
        "flexGrow", "flexShrink", "flexBasis", "minWidth", "maxWidth", "minHeight", "maxHeight",
        "boxSizing", "objectFit", "objectPosition", "cursor", "border", "borderWidth", "borderStyle", "borderColor",
        "transitionProperty", "transitionDuration", "transitionDelay", "transitionTimingFunction",
        "transition", "animationName", "animationDuration", "animationDelay",
        "animationIterationCount", "animationDirection", "animationFillMode",
        "animationPlayState", "animationTimingFunction", "animation", "content",
        "animationTimeline", "animationRange", "animationRangeStart", "animationRangeEnd",
        "animationComposition", "timelineScope",
        "scrollTimelineName", "scrollTimelineAxis", "scrollTimeline",
        "viewTimelineName", "viewTimelineAxis", "viewTimelineInset", "viewTimeline",
        "listStyleType", "listStylePosition",
    ] {
        let kebab = camel_to_kebab(prop);
        getter(it, &o, prop, state, node, move |_, st, n| {
            ensure_styles(st);
            // `width`/`height` report the *used* value once a box exists, as
            // Chromium does: an auto-width block reads back as its laid-out
            // pixels, not the string "auto". Scripts that measure a container
            // through getComputedStyle depend on it. A pseudo element has no
            // box of its own in `s.boxes`, so it keeps the computed value.
            if kebab == "width" || kebab == "height" {
                if pseudo.is_none() {
                    if let Some(v) = used_dimension(st, n, kebab == "height") {
                        return Ok(Value::string(v));
                    }
                }
            }
            // The initial `min-width`/`min-height: auto` computes to 0px, but a
            // flex/grid item keeps `auto` because it is a real automatic
            // minimum there (CSS Sizing 3 §5.2).
            if (kebab == "min-width" || kebab == "min-height") && pseudo.is_none() {
                let (auto, flex_or_grid) = {
                    let s = st.borrow();
                    let style = s.styles.style(n);
                    let is_auto = if kebab == "min-width" {
                        style.min_width.is_auto()
                    } else {
                        style.min_height.is_auto()
                    };
                    let parent = s.doc.parent(n).map(|p| s.styles.style(p).display);
                    (
                        is_auto,
                        matches!(
                            parent,
                            Some(Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid)
                        ),
                    )
                };
                if auto && flex_or_grid {
                    return Ok(Value::string("auto"));
                }
            }
            let s = st.borrow();
            if pseudo.is_none()
                && matches!(kebab.as_str(), "grid-template-columns" | "grid-template-rows")
            {
                if let Some(v) = used_grid_tracks(&s, n, &kebab) {
                    return Ok(Value::string(v));
                }
            }
            let style = style_for(&s, n, pseudo);
            if kebab == "content" {
                return Ok(Value::string(content_value(&style, pseudo)));
            }
            if kebab == "transform" {
                return Ok(Value::string(transform_value(&style, s.layout_boxes().get(&n).copied())));
            }
            Ok(Value::string(computed_value(&style, &kebab)))
        });
    }
    obj
}

/// Writes the current animated values of one Web Animations object into the
/// target's inline style, the way `Animation.commitStyles()` does. The
/// animation keeps running; callers usually cancel it afterwards.
pub(crate) fn commit_animation_styles(
    st: &Rc<RefCell<DomState>>,
    kind: veyra_css::cascade::WaapiKind,
    id: u64,
) -> Option<NodeId> {
    ensure_styles(st);
    let now = std::time::Instant::now();
    let base = {
        let s = st.borrow();
        let info = s.styles.waapi_info(kind, id, now)?;
        s.styles.style_rc(info.node)
    };
    let (node, frame, keys) = {
        let s = st.borrow();
        s.styles.waapi_commit_style(kind, id, &base, now)?
    };
    let rect = st.borrow().layout_boxes().get(&node).copied();
    let mut updates = Vec::new();
    for key in keys {
        let value = if key == "transform" {
            transform_value(&frame, rect)
        } else {
            computed_value(&frame, &key)
        };
        if !value.is_empty() {
            updates.push((key, value));
        }
    }
    for (key, value) in updates {
        set_inline_style(st, node, &key, &value);
    }
    Some(node)
}

/// `content` as Chromium serializes it. An element's `content` is `normal`
/// (its children are its content); a generated pseudo without content computes
/// to `none`, while `::marker` keeps `normal`. A string value is quoted.
fn content_value(style: &ComputedStyle, pseudo: Option<PseudoElement>) -> String {
    match (&style.content, pseudo) {
        (Some(v), _) => veyra_css::style::content_css(v),
        (None, None) | (None, Some(PseudoElement::Marker)) => "normal".into(),
        (None, Some(_)) => "none".into(),
    }
}

/// `transform` as Chromium serialises it: the matrix with percentages
/// resolved against the element's border box.
fn transform_value(style: &ComputedStyle, rect: Option<veyra_common::Rect>) -> String {
    let (w, h) = rect.map(|r| (r.w, r.h)).unwrap_or((0.0, 0.0));
    match style.transform.map(|t| t.resolve(w, h)) {
        Some(t) => {
            let n = |v: f32| {
                let r = (v * 1e6).round() / 1e6;
                if r == r.trunc() { format!("{}", r as i64) } else { format!("{r}") }
            };
            format!("matrix({}, {}, {}, {}, {}, {})", n(t.a), n(t.b), n(t.c), n(t.d), n(t.e), n(t.f))
        }
        None => "none".into(),
    }
}

fn timeline_spec_css(spec: &veyra_css::style::AnimationTimelineSpec) -> String {
    use veyra_css::style::AnimationTimelineSpec;
    match spec {
        AnimationTimelineSpec::Auto => "auto".into(),
        AnimationTimelineSpec::None => "none".into(),
        AnimationTimelineSpec::Named(n) => n.clone(),
        AnimationTimelineSpec::Scroll { scroller, axis } => {
            let s = match scroller {
                veyra_css::style::ScrollScroller::Nearest => "nearest",
                veyra_css::style::ScrollScroller::Root => "root",
                veyra_css::style::ScrollScroller::SelfElement => "self",
            };
            if *axis == veyra_css::style::TimelineAxis::Block && *scroller == veyra_css::style::ScrollScroller::Nearest {
                "scroll()".into()
            } else if *scroller == veyra_css::style::ScrollScroller::Nearest {
                format!("scroll({})", axis.css())
            } else {
                format!("scroll({} {})", s, axis.css())
            }
        }
        AnimationTimelineSpec::View { axis, inset_start, inset_end } => {
            let mut parts = Vec::new();
            if *axis != veyra_css::style::TimelineAxis::Block {
                parts.push(axis.css().to_string());
            }
            if *inset_start != veyra_css::style::TimelineInset::Auto
                || *inset_end != veyra_css::style::TimelineInset::Auto
            {
                parts.push(inset_start.css());
                if inset_end != inset_start {
                    parts.push(inset_end.css());
                }
            }
            if parts.is_empty() {
                "view()".into()
            } else {
                format!("view({})", parts.join(" "))
            }
        }
    }
}

fn range_edge_css(edge: veyra_css::style::AnimationRangeEdge, end: bool) -> String {
    use veyra_css::style::{AnimationRangeEdge, TimelineInset};
    let _ = TimelineInset::Auto;
    match edge {
        AnimationRangeEdge::Normal => "normal".into(),
        AnimationRangeEdge::Offset { name, percent, px } => {
            let mut out = String::new();
            if let Some(n) = name {
                out.push_str(n.css());
            }
            if let Some(p) = percent {
                if !out.is_empty() { out.push(' '); }
                out.push_str(&format!("{}%", css_num(p * 100.0)));
            } else if let Some(v) = px {
                if !out.is_empty() { out.push(' '); }
                out.push_str(&format!("{}px", css_num(v)));
            } else if let Some(n) = name {
                let _ = end;
                // Named range without an offset keeps the default edge percent.
                let _ = n;
            }
            if out.is_empty() { "normal".into() } else { out }
        }
    }
}

fn grid_track_css(t: &veyra_css::values::GridTrack) -> String {
    use veyra_css::values::GridTrack as G;
    let bound = |px: f32, pct: f32| -> String {
        if pct != 0.0 {
            if px != 0.0 {
                format!("calc({}px + {pct}%)", css_num(px))
            } else {
                format!("{pct}%")
            }
        } else {
            format!("{}px", css_num(px))
        }
    };
    match t {
        G::Px(v) => format!("{}px", css_num(*v)),
        G::Percent(p) => format!("{p}%"),
        G::Fr(f) => format!("{f}fr"),
        G::MinMax(min, max) => {
            if max.is_finite() {
                format!("minmax({}px, {}px)", css_num(*min), css_num(*max))
            } else {
                format!("minmax({}px, 1fr)", css_num(*min))
            }
        }
        G::MinMaxPct { min_px, min_pct, max_px, max_pct } => {
            format!(
                "minmax({}, {})",
                bound(*min_px, *min_pct),
                bound(*max_px, *max_pct)
            )
        }
        G::MinMaxFlex { min_px, min_pct, auto_min, flex } => {
            if *auto_min {
                format!("minmax(auto, {flex}fr)")
            } else {
                format!("minmax({}, {flex}fr)", bound(*min_px, *min_pct))
            }
        }
        G::MinMaxIntrinsic { min_px, min_pct, auto_min, max } => {
            let lo = if *auto_min {
                "auto".to_string()
            } else {
                bound(*min_px, *min_pct)
            };
            let hi = match max {
                veyra_css::values::TrackKeyword::Auto => "auto",
                veyra_css::values::TrackKeyword::MinContent => "min-content",
                veyra_css::values::TrackKeyword::MaxContent => "max-content",
            };
            format!("minmax({lo}, {hi})")
        }
        G::Auto => "auto".into(),
        G::MinContent => "min-content".into(),
        G::MaxContent => "max-content".into(),
        G::AutoRepeat { tracks, fit } => {
            let inner = tracks
                .iter()
                .map(grid_track_css)
                .collect::<Vec<_>>()
                .join(" ");
            format!("repeat({}, {inner})", if *fit { "auto-fit" } else { "auto-fill" })
        }
    }
}

fn used_grid_tracks(st: &DomState, node: NodeId, name: &str) -> Option<String> {
    let (columns, rows) = st.grid_tracks.get(&node)?;
    let sizes = if name == "grid-template-columns" { columns } else { rows };
    if sizes.is_empty() {
        return Some("none".into());
    }
    Some(
        sizes
            .iter()
            .map(|v| format!("{}px", css_num(*v)))
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn computed_value(style: &ComputedStyle, name: &str) -> String {
    match name {
        "animation-composition" => {
            if style.animation_compositions.is_empty() {
                "replace".into()
            } else {
                style.animation_compositions.iter().map(|c| c.css()).collect::<Vec<_>>().join(", ")
            }
        }
        "timeline-scope" => {
            if style.timeline_scope.is_empty() {
                "none".into()
            } else {
                style.timeline_scope.join(", ")
            }
        }
        "animation-timeline" => {
            if style.animation_timelines.is_empty() {
                "auto".into()
            } else {
                style.animation_timelines.iter().map(timeline_spec_css).collect::<Vec<_>>().join(", ")
            }
        }
        "animation-range-start" => {
            if style.animation_range_starts.is_empty() {
                "normal".into()
            } else {
                style.animation_range_starts.iter().map(|e| range_edge_css(*e, false)).collect::<Vec<_>>().join(", ")
            }
        }
        "animation-range-end" => {
            if style.animation_range_ends.is_empty() {
                "normal".into()
            } else {
                style.animation_range_ends.iter().map(|e| range_edge_css(*e, true)).collect::<Vec<_>>().join(", ")
            }
        }
        "animation-range" => {
            let starts = if style.animation_range_starts.is_empty() {
                vec![veyra_css::style::AnimationRangeEdge::Normal]
            } else { style.animation_range_starts.clone() };
            let ends = if style.animation_range_ends.is_empty() {
                vec![veyra_css::style::AnimationRangeEdge::Normal]
            } else { style.animation_range_ends.clone() };
            let n = starts.len().max(ends.len());
            (0..n)
                .map(|i| {
                    let s = range_edge_css(starts[i % starts.len()], false);
                    let e = range_edge_css(ends[i % ends.len()], true);
                    if s == e { s } else { format!("{s} {e}") }
                })
                .collect::<Vec<_>>()
                .join(", ")
        }
        "scroll-timeline-name" => {
            if style.scroll_timeline_names.is_empty() { "none".into() }
            else { style.scroll_timeline_names.join(", ") }
        }
        "scroll-timeline-axis" => {
            if style.scroll_timeline_axes.is_empty() { "block".into() }
            else { style.scroll_timeline_axes.iter().map(|a| a.css()).collect::<Vec<_>>().join(", ") }
        }
        "view-timeline-name" => {
            if style.view_timeline_names.is_empty() { "none".into() }
            else { style.view_timeline_names.join(", ") }
        }
        "view-timeline-axis" => {
            if style.view_timeline_axes.is_empty() { "block".into() }
            else { style.view_timeline_axes.iter().map(|a| a.css()).collect::<Vec<_>>().join(", ") }
        }
        "view-timeline-inset" => {
            if style.view_timeline_insets.is_empty() { "auto".into() }
            else {
                style.view_timeline_insets.iter().map(|(a, b)| {
                    if a == b { a.css() } else { format!("{} {}", a.css(), b.css()) }
                }).collect::<Vec<_>>().join(", ")
            }
        }
        "display" => {
            if style.flow_root && style.display == Display::Block {
                "flow-root".into()
            } else {
                display_name(style.display).into()
            }
        }
        "list-style-type" => style.list_style_type.css_name().into(),
        "list-style-position" => match style.list_style_position {
            veyra_css::style::ListStylePosition::Inside => "inside",
            veyra_css::style::ListStylePosition::Outside => "outside",
        }
        .into(),
        "container-type" => match style.container_type {
            veyra_css::style::ContainerType::Normal => "normal".into(),
            veyra_css::style::ContainerType::InlineSize => "inline-size".into(),
            veyra_css::style::ContainerType::Size => "size".into(),
        },
        "position" => match style.position {
            Position::Static => "static",
            Position::Relative => "relative",
            Position::Absolute => "absolute",
            Position::Fixed => "fixed",
            Position::Sticky => "sticky",
        }
        .into(),
        "color" => color_css(style.color),
        "background-color" => color_css(style.background_color),
        "background-image" => background_image_css(style),
        // Chromium repeats these lists to the number of background layers,
        // but with no layers it keeps just the first value (a lone `no-repeat`
        // stays `no-repeat`, and a second list item is dropped).
        "background-repeat" => {
            let n = style.background_layers.len().max(1);
            (0..n)
                .map(|i| background_repeat_name(style.background_repeat_at(i)))
                .collect::<Vec<_>>()
                .join(", ")
        }
        "background-size" => {
            let n = style.background_layers.len().max(1);
            (0..n)
                .map(|i| background_size_css(style.background_size_at(i)))
                .collect::<Vec<_>>()
                .join(", ")
        }
        "content" => content_value(style, None),
        "font-size" => format!("{}px", css_num(style.font_size)),
        "font-weight" => style.font_weight.to_string(),
        "line-height" => {
            if style.line_height_normal {
                "normal".into()
            } else {
                format!("{}px", css_num(style.line_height))
            }
        }
        "font-family" => style
            .font_family
            .split(',')
            .map(family_css)
            .collect::<Vec<_>>()
            .join(", "),
        "letter-spacing" => {
            if style.letter_spacing == 0.0 {
                "normal".to_string()
            } else {
                format!("{}px", css_num(style.letter_spacing))
            }
        }
        "text-align" => match style.text_align {
            veyra_css::values::TextAlign::Start => "start",
            veyra_css::values::TextAlign::End => "end",
            veyra_css::values::TextAlign::Left => "left",
            veyra_css::values::TextAlign::Right => "right",
            veyra_css::values::TextAlign::Center => "center",
            veyra_css::values::TextAlign::WebkitCenter => "-webkit-center",
            veyra_css::values::TextAlign::Justify => "justify",
        }
        .into(),
        "white-space" => match style.white_space {
            veyra_css::values::WhiteSpace::Normal => "normal",
            veyra_css::values::WhiteSpace::Nowrap => "nowrap",
            veyra_css::values::WhiteSpace::Pre => "pre",
            veyra_css::values::WhiteSpace::PreWrap => "pre-wrap",
            veyra_css::values::WhiteSpace::PreLine => "pre-line",
            veyra_css::values::WhiteSpace::BreakSpaces => "break-spaces",
        }
        .into(),
        "width" | "height" => {
            let v = if name == "width" { style.width } else { style.height };
            length_css(v)
        }
        "min-width" => length_css_min(style.min_width),
        "min-height" => length_css_min(style.min_height),
        "box-sizing" => match style.box_sizing {
            BoxSizing::ContentBox => "content-box",
            BoxSizing::BorderBox => "border-box",
        }
        .into(),
        "cursor" => match style.cursor {
            Cursor::Auto => "auto",
            Cursor::Default => "default",
            Cursor::Pointer => "pointer",
            Cursor::Text => "text",
            Cursor::Move => "move",
            Cursor::NotAllowed => "not-allowed",
            Cursor::Crosshair => "crosshair",
            Cursor::Wait => "wait",
            Cursor::Help => "help",
            Cursor::Grab => "grab",
            Cursor::Grabbing => "grabbing",
            Cursor::ZoomIn => "zoom-in",
        }
        .into(),
        "font-style" => match style.font_style {
            FontStyle::Normal => "normal",
            FontStyle::Italic => "italic",
            FontStyle::Oblique => "oblique",
        }
        .into(),
        "text-transform" => match style.text_transform {
            TextTransform::None => "none",
            TextTransform::Uppercase => "uppercase",
            TextTransform::Lowercase => "lowercase",
            TextTransform::Capitalize => "capitalize",
        }
        .into(),
        "word-spacing" => {
            if style.word_spacing == 0.0 {
                "normal".to_string()
            } else {
                format!("{}px", css_num(style.word_spacing))
            }
        }
        "direction" => match style.direction {
            Direction::Ltr => "ltr",
            Direction::Rtl => "rtl",
        }
        .into(),
        "border-width" => {
            let b = style.border_edges_width();
            sides_css([
                format!("{}px", css_num(b.top)),
                format!("{}px", css_num(b.right)),
                format!("{}px", css_num(b.bottom)),
                format!("{}px", css_num(b.left)),
            ])
        }
        "border-style" => sides_css(style.border_style.map(border_style_name)),
        "border-color" => sides_css(style.border_color.map(color_css)),
        // Per-side longhands (`borderTopWidth`, `borderLeftColor`, ...), which
        // scripts and the comparison harness read directly.
        "border-top-width" | "border-right-width" | "border-bottom-width" | "border-left-width"
        | "border-top-style" | "border-right-style" | "border-bottom-style" | "border-left-style"
        | "border-top-color" | "border-right-color" | "border-bottom-color" | "border-left-color"
        | "border-top" | "border-right" | "border-bottom" | "border-left" => {
            let side = match name.split('-').nth(1).unwrap_or("top") {
                "top" => 0,
                "right" => 1,
                "bottom" => 2,
                _ => 3,
            };
            let b = style.border_edges_width();
            let width = format!("{}px", css_num([b.top, b.right, b.bottom, b.left][side]));
            let st = border_style_name(style.border_style[side]).to_string();
            let color = color_css(style.border_color[side]);
            if name.ends_with("-width") {
                width
            } else if name.ends_with("-style") {
                st
            } else if name.ends_with("-color") {
                color
            } else {
                format!("{width} {st} {color}")
            }
        }
        "border" => {
            // Chromium only serializes the shorthand when every side agrees;
            // a mixed border reads back as the empty string.
            let b = style.border_edges_width();
            let widths = [b.top, b.right, b.bottom, b.left];
            let same_width = widths.iter().all(|w| *w == widths[0]);
            let same_style = style.border_style.iter().all(|s| *s == style.border_style[0]);
            let same_color = style.border_color.iter().all(|c| *c == style.border_color[0]);
            if same_width && same_style && same_color {
                format!(
                    "{}px {} {}",
                    css_num(widths[0]),
                    border_style_name(style.border_style[0]),
                    color_css(style.border_color[0])
                )
            } else {
                String::new()
            }
        }
        // `max-*` starts at `none`, not `auto`.
        "max-width" => length_css_max(style.max_width),
        "max-height" => length_css_max(style.max_height),
        "margin" => format!(
            "{} {} {} {}",
            length_css(style.margin.top), length_css(style.margin.right),
            length_css(style.margin.bottom), length_css(style.margin.left)
        ),
        "margin-top" => length_css(style.margin.top),
        "margin-right" => length_css(style.margin.right),
        "margin-bottom" => length_css(style.margin.bottom),
        "margin-left" => length_css(style.margin.left),
        "padding" => format!(
            "{} {} {} {}",
            length_css(style.padding.top), length_css(style.padding.right),
            length_css(style.padding.bottom), length_css(style.padding.left)
        ),
        "padding-top" => length_css(style.padding.top),
        "padding-right" => length_css(style.padding.right),
        "padding-bottom" => length_css(style.padding.bottom),
        "padding-left" => length_css(style.padding.left),
        "grid-template-columns" | "grid-template-rows" => {
            let tracks = if name == "grid-template-columns" {
                &style.grid_columns
            } else {
                &style.grid_rows
            };
            tracks
                .iter()
                .map(grid_track_css)
                .collect::<Vec<_>>()
                .join(" ")
        }
        "justify-items" => align_name(style.justify_items).into(),
        "justify-self" => align_name(style.justify_self).into(),
        "align-items" => align_name(style.align_items).into(),
        "align-self" => align_name(style.align_self).into(),
        "justify-content" => align_name(style.justify_content).into(),
        "align-content" => align_name(style.align_content).into(),
        "grid-area" => style.grid_area.clone().unwrap_or_else(|| "auto".into()),
        "grid-template-areas" => style
            .grid_areas
            .iter()
            .map(|row| format!("\"{}\"", row.join(" ")))
            .collect::<Vec<_>>()
            .join(" "),
        "grid-column-start" => format_placement(&style.grid_column_start),
        "grid-column-end" => format_placement(&style.grid_column_end),
        "grid-row-start" => format_placement(&style.grid_row_start),
        "grid-row-end" => format_placement(&style.grid_row_end),
        "grid-column" => format!(
            "{} / {}",
            format_placement(&style.grid_column_start),
            format_placement(&style.grid_column_end)
        ),
        "top" => length_css(style.top),
        "right" => length_css(style.right),
        "bottom" => length_css(style.bottom),
        "left" => length_css(style.left),
        "flex-direction" => match style.flex_direction {
            veyra_css::values::FlexDirection::Row => "row",
            veyra_css::values::FlexDirection::RowReverse => "row-reverse",
            veyra_css::values::FlexDirection::Column => "column",
            veyra_css::values::FlexDirection::ColumnReverse => "column-reverse",
        }
        .into(),
        "flex-wrap" => match style.flex_wrap {
            veyra_css::values::FlexWrap::NoWrap => "nowrap",
            veyra_css::values::FlexWrap::Wrap => "wrap",
            veyra_css::values::FlexWrap::WrapReverse => "wrap-reverse",
        }
        .into(),
        // Chromium serializes the shorthand as grow, shrink, basis.
        "flex" => format!(
            "{} {} {}",
            css_num(style.flex_grow),
            css_num(style.flex_shrink),
            length_css(style.flex_basis)
        ),
        "grid-row" => format!(
            "{} / {}",
            format_placement(&style.grid_row_start),
            format_placement(&style.grid_row_end)
        ),
        "gap" => {
            let row = css_num(style.row_gap.resolve_or(0.0, 0.0));
            let column = css_num(style.column_gap.resolve_or(0.0, 0.0));
            if row == column {
                format!("{row}px")
            } else {
                format!("{row}px {column}px")
            }
        }
        "row-gap" => format!("{}px", css_num(style.row_gap.resolve_or(0.0, 0.0))),
        "column-gap" => format!("{}px", css_num(style.column_gap.resolve_or(0.0, 0.0))),
        "opacity" => css_num(style.opacity),
        "transition-property" => {
            if style.transition_properties.is_empty() {
                "all".into()
            } else {
                style.transition_properties.join(", ")
            }
        }
        "transition-duration" => {
            let d = if style.transition_durations.is_empty() {
                vec![0.0]
            } else {
                style.transition_durations.clone()
            };
            d.iter().map(|ms| time_css_ms(*ms)).collect::<Vec<_>>().join(", ")
        }
        "transition-delay" => {
            let d = if style.transition_delays.is_empty() {
                vec![0.0]
            } else {
                style.transition_delays.clone()
            };
            d.iter().map(|ms| time_css_ms(*ms)).collect::<Vec<_>>().join(", ")
        }
        "transition-timing-function" => {
            if style.transition_timings.is_empty() {
                "ease".into()
            } else {
                style.transition_timings.iter().map(|t| t.css()).collect::<Vec<_>>().join(", ")
            }
        }
        "transition" => {
            let props: Vec<String> = if style.transition_properties.is_empty() {
                vec!["all".into()]
            } else {
                style.transition_properties.clone()
            };
            let n = props
                .len()
                .max(style.transition_durations.len())
                .max(style.transition_delays.len())
                .max(style.transition_timings.len())
                .max(1);
            let mut out = Vec::new();
            for i in 0..n {
                let p = &props[i % props.len()];
                let d = style.transition_durations.get(i % style.transition_durations.len().max(1)).copied().unwrap_or(0.0);
                let delay = style.transition_delays.get(i % style.transition_delays.len().max(1)).copied().unwrap_or(0.0);
                let timing = style.transition_timings.get(i % style.transition_timings.len().max(1)).copied().unwrap_or(veyra_css::style::TransitionTiming::Ease);
                let mut part = format!("{p} {} {}", time_css_ms(d), timing.css());
                if delay != 0.0 {
                    part.push(' ');
                    part.push_str(&time_css_ms(delay));
                }
                out.push(part);
            }
            out.join(", ")
        }
        "animation-name" => {
            if style.animation_names.is_empty() {
                "none".into()
            } else {
                style.animation_names.join(", ")
            }
        }
        "animation-duration" => {
            let d = if style.animation_durations.is_empty() {
                vec![0.0]
            } else {
                style.animation_durations.clone()
            };
            d.iter().map(|ms| time_css_ms(*ms)).collect::<Vec<_>>().join(", ")
        }
        "animation-delay" => {
            let d = if style.animation_delays.is_empty() {
                vec![0.0]
            } else {
                style.animation_delays.clone()
            };
            d.iter().map(|ms| time_css_ms(*ms)).collect::<Vec<_>>().join(", ")
        }
        "animation-iteration-count" => {
            let d = if style.animation_iteration_counts.is_empty() {
                vec![1.0]
            } else {
                style.animation_iteration_counts.clone()
            };
            d.iter()
                .map(|n| {
                    if n.is_infinite() {
                        "infinite".to_string()
                    } else {
                        css_num(*n)
                    }
                })
                .collect::<Vec<_>>()
                .join(", ")
        }
        "animation-direction" => {
            if style.animation_directions.is_empty() {
                "normal".into()
            } else {
                style
                    .animation_directions
                    .iter()
                    .map(|d| d.css())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        }
        "animation-fill-mode" => {
            if style.animation_fill_modes.is_empty() {
                "none".into()
            } else {
                style
                    .animation_fill_modes
                    .iter()
                    .map(|d| d.css())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        }
        "animation-play-state" => {
            if style.animation_play_states.is_empty() {
                "running".into()
            } else {
                style
                    .animation_play_states
                    .iter()
                    .map(|d| d.css())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        }
        "animation-timing-function" => {
            if style.animation_timings.is_empty() {
                "ease".into()
            } else {
                style
                    .animation_timings
                    .iter()
                    .map(|t| t.css())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        }
        "animation" => {
            let names: Vec<String> = if style.animation_names.is_empty() {
                vec!["none".into()]
            } else {
                style.animation_names.clone()
            };
            let n = names
                .len()
                .max(style.animation_durations.len())
                .max(style.animation_delays.len())
                .max(style.animation_iteration_counts.len())
                .max(style.animation_directions.len())
                .max(style.animation_fill_modes.len())
                .max(style.animation_play_states.len())
                .max(style.animation_timings.len())
                .max(1);
            let mut out = Vec::new();
            for i in 0..n {
                let name = &names[i % names.len()];
                let dur = style.animation_durations.get(i % style.animation_durations.len().max(1)).copied().unwrap_or(0.0);
                let delay = style.animation_delays.get(i % style.animation_delays.len().max(1)).copied().unwrap_or(0.0);
                let timing = style.animation_timings.get(i % style.animation_timings.len().max(1)).copied().unwrap_or(veyra_css::style::TransitionTiming::Ease);
                let count = style.animation_iteration_counts.get(i % style.animation_iteration_counts.len().max(1)).copied().unwrap_or(1.0);
                let direction = style.animation_directions.get(i % style.animation_directions.len().max(1)).copied().unwrap_or(veyra_css::style::AnimationDirection::Normal);
                let fill = style.animation_fill_modes.get(i % style.animation_fill_modes.len().max(1)).copied().unwrap_or(veyra_css::style::AnimationFillMode::None);
                let state = style.animation_play_states.get(i % style.animation_play_states.len().max(1)).copied().unwrap_or(veyra_css::style::AnimationPlayState::Running);
                let count_text = if count.is_infinite() { "infinite".to_string() } else { css_num(count) };
                out.push(format!(
                    "{} {} {} {} {} {} {} {}",
                    time_css_ms(dur), timing.css(), time_css_ms(delay), count_text,
                    direction.css(), fill.css(), state.css(), name
                ));
            }
            out.join(", ")
        }
        "visibility" => match style.visibility {
            Visibility::Visible => "visible",
            Visibility::Hidden => "hidden",
            Visibility::Collapse => "collapse",
        }
        .into(),
        "object-fit" => style.object_fit.css().into(),
        "object-position" => format!(
            "{} {}",
            length_css(style.object_position.0),
            length_css(style.object_position.1)
        ),
        "text-decoration" | "text-decoration-line" => match style.text_decoration {
            TextDecoration::Underline => "underline",
            TextDecoration::LineThrough => "line-through",
            TextDecoration::Overline => "overline",
            TextDecoration::None => "none",
        }
        .into(),
        "z-index" => {
            if style.z_index_auto {
                "auto".into()
            } else {
                style.z_index.to_string()
            }
        }
        "border-radius" => format!("{}px", css_num(style.border_radius)),
        "mask-image" | "-webkit-mask-image" => match &style.mask_image {
            Some(url) => format!("url(\"{url}\")"),
            None => "none".into(),
        },
        "float" | "css-float" => match style.float {
            veyra_css::values::Float::None => "none",
            veyra_css::values::Float::Left => "left",
            veyra_css::values::Float::Right => "right",
        }
        .into(),
        "clear" => match style.clear {
            veyra_css::values::Clear::None => "none",
            veyra_css::values::Clear::Left => "left",
            veyra_css::values::Clear::Right => "right",
            veyra_css::values::Clear::Both => "both",
        }
        .into(),
        "overflow" | "overflow-x" | "overflow-y" => {
            let name_is = |a: &str, b: &str| a == b;
            let name_of = |o: Overflow| -> String { match o {
                Overflow::Visible => "visible",
                Overflow::Hidden => "hidden",
                Overflow::Scroll => "scroll",
                Overflow::Auto => "auto",
                Overflow::Clip => "clip",
            }.to_string() };
            // CSS Overflow: a visible axis computes to auto when the other
            // axis is not visible (Chromium reports auto scroll, not
            // visible scroll).
            let mut x = style.overflow_x;
            let mut y = style.overflow_y;
            if x == Overflow::Visible && y != Overflow::Visible {
                x = Overflow::Auto;
            }
            if y == Overflow::Visible && x != Overflow::Visible {
                y = Overflow::Auto;
            }
            if name_is(name, "overflow-x") {
                name_of(x)
            } else if name_is(name, "overflow-y") {
                name_of(y)
            } else if x == y {
                name_of(x)
            } else {
                format!("{} {}", name_of(x), name_of(y))
            }
        }
        "transform" => style
            .transform
            .map(|t| format!("matrix({},{},{},{},{},{})", t.a, t.b, t.c, t.d, t.e, t.f))
            .unwrap_or_else(|| "none".into()),
        other => style.custom_properties.get(other).cloned().unwrap_or_default(),
    }
}

fn format_placement(p: &veyra_css::values::GridPlacement) -> String {
    match p {
        veyra_css::values::GridPlacement::Auto => "auto".into(),
        veyra_css::values::GridPlacement::Line(n) => n.to_string(),
        veyra_css::values::GridPlacement::Span(n) => format!("span {n}"),
        veyra_css::values::GridPlacement::Named(name, 1) => name.clone(),
        veyra_css::values::GridPlacement::Named(name, n) => format!("{name} {n}"),
    }
}

fn display_name(d: Display) -> &'static str {
    match d {
        Display::None => "none",
        Display::Block => "block",
        Display::Inline => "inline",
        Display::InlineBlock => "inline-block",
        Display::Flex => "flex",
        Display::InlineFlex => "inline-flex",
        Display::Grid => "grid",
        Display::InlineGrid => "inline-grid",
        Display::ListItem => "list-item",
        Display::Table => "table",
        Display::InlineTable => "inline-table",
        Display::TableRow => "table-row",
        Display::TableCell => "table-cell",
        Display::TableRowGroup => "table-row-group",
        Display::TableHeaderGroup => "table-header-group",
        Display::TableFooterGroup => "table-footer-group",
        Display::TableColumn => "table-column",
        Display::TableColumnGroup => "table-column-group",
        Display::TableCaption => "table-caption",
        Display::Contents => "contents",
    }
}

fn align_name(a: veyra_css::values::Align) -> &'static str {
    use veyra_css::values::Align;
    match a {
        Align::Auto => "auto",
        Align::Start => "start",
        Align::End => "end",
        Align::Center => "center",
        Align::Stretch => "stretch",
        Align::Baseline => "baseline",
        Align::SpaceBetween => "space-between",
        Align::SpaceAround => "space-around",
        Align::SpaceEvenly => "space-evenly",
    }
}

/// Serializes one font family the way Chromium does: names that are not plain
/// identifiers are double quoted (`"DejaVu Sans"`), generic families are not.
fn family_css(family: &str) -> String {
    let name = family.trim().trim_matches('"').trim_matches('\'').trim();
    let generic = matches!(
        name.to_ascii_lowercase().as_str(),
        "serif"
            | "sans-serif"
            | "monospace"
            | "cursive"
            | "fantasy"
            | "system-ui"
            | "ui-serif"
            | "ui-sans-serif"
            | "ui-monospace"
            | "ui-rounded"
            | "math"
            | "emoji"
            | "fangsong"
    );
    let needs_quotes = name.is_empty()
        || name.chars().any(|c| c.is_whitespace())
        || name.chars().next().is_some_and(|c| c.is_ascii_digit());
    if needs_quotes && !generic {
        format!("\"{}\"", name.replace('"', "\\\""))
    } else {
        name.to_string()
    }
}

fn background_repeat_name(r: BackgroundRepeat) -> &'static str {
    match r {
        BackgroundRepeat::Repeat => "repeat",
        BackgroundRepeat::NoRepeat => "no-repeat",
        BackgroundRepeat::RepeatX => "repeat-x",
        BackgroundRepeat::RepeatY => "repeat-y",
    }
}

/// Chromium serializes both axes: `background-size: 10px` reads back as
/// `10px auto`, and only `auto auto` collapses to `auto`.
fn background_size_css(size: BackgroundSize) -> String {
    match size {
        BackgroundSize::Auto => "auto".into(),
        BackgroundSize::Cover => "cover".into(),
        BackgroundSize::Contain => "contain".into(),
        BackgroundSize::Explicit(w, h) => format!("{} {}", length_css(w), length_css(h)),
    }
}

/// `background-image` as Chromium serializes it: the layers in CSS order, the
/// first one painting on top.
fn background_image_css(style: &ComputedStyle) -> String {
    if style.background_layers.is_empty() {
        return "none".into();
    }
    style
        .background_layers
        .iter()
        .map(|layer| {
            if let Some(url) = &layer.image {
                format!("url(\"{url}\")")
            } else if let Some(g) = &layer.gradient_style {
                gradient_style_css(g)
            } else if let Some((angle, stops)) = &layer.gradient {
                gradient_css(*angle, stops)
            } else {
                "none".into()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn gradient_style_css(g: &veyra_css::values::GradientStyle) -> String {
    use veyra_common::ColorSpace;
    use veyra_css::values::{GradientKind, GradientLength, RadialShape, RadialSize};
    let mut parts = Vec::new();
    let name = match (g.kind, g.repeating) {
        (GradientKind::Linear, false) => "linear-gradient",
        (GradientKind::Linear, true) => "repeating-linear-gradient",
        (GradientKind::Radial, false) => "radial-gradient",
        (GradientKind::Radial, true) => "repeating-radial-gradient",
        (GradientKind::Conic, false) => "conic-gradient",
        (GradientKind::Conic, true) => "repeating-conic-gradient",
    };
    let mut prefix: Vec<String> = Vec::new();
    match g.kind {
        GradientKind::Linear => {
            if (g.angle - 180.0).abs() > 1e-4 {
                prefix.push(format!("{}deg", css_num(g.angle)));
            }
        }
        GradientKind::Radial => {
            prefix.push(match g.shape {
                RadialShape::Circle => "circle".into(),
                RadialShape::Ellipse => "ellipse".into(),
            });
            match g.size {
                RadialSize::ClosestSide => prefix.push("closest-side".into()),
                RadialSize::FarthestSide => prefix.push("farthest-side".into()),
                RadialSize::ClosestCorner => prefix.push("closest-corner".into()),
                RadialSize::FarthestCorner => {}
                RadialSize::Explicit(rx, ry) => {
                    prefix.push(gradient_length_css(rx));
                    if g.shape == RadialShape::Ellipse {
                        prefix.push(gradient_length_css(ry));
                    }
                }
            }
            let default_center = |l: GradientLength| matches!(l, GradientLength::Percent(p) if (p - 0.5).abs() <= 1e-4);
            if !default_center(g.center.0) || !default_center(g.center.1) {
                prefix.push(format!("at {} {}", gradient_length_css(g.center.0), gradient_length_css(g.center.1)));
            }
        }
        GradientKind::Conic => {
            if g.from_deg.abs() > 1e-4 {
                prefix.push(format!("from {}deg", css_num(g.from_deg)));
            }
            let default_center = |l: GradientLength| matches!(l, GradientLength::Percent(p) if (p - 0.5).abs() <= 1e-4);
            if !default_center(g.center.0) || !default_center(g.center.1) {
                prefix.push(format!("at {} {}", gradient_length_css(g.center.0), gradient_length_css(g.center.1)));
            }
        }
    }
    if g.space != ColorSpace::Srgb || g.hue != veyra_common::HueInterpolation::Shorter {
        let space = match g.space {
            ColorSpace::Srgb => "srgb",
            ColorSpace::SrgbLinear => "srgb-linear",
            ColorSpace::DisplayP3 => "display-p3",
            ColorSpace::A98Rgb => "a98-rgb",
            ColorSpace::ProphotoRgb => "prophoto-rgb",
            ColorSpace::Rec2020 => "rec2020",
            ColorSpace::XyzD65 => "xyz",
            ColorSpace::XyzD50 => "xyz-d50",
            ColorSpace::Lab => "lab",
            ColorSpace::Lch => "lch",
            ColorSpace::Oklab => "oklab",
            ColorSpace::Oklch => "oklch",
            ColorSpace::Hsl => "hsl",
            ColorSpace::Hwb => "hwb",
        };
        let mut m = format!("in {space}");
        if g.hue != veyra_common::HueInterpolation::Shorter {
            let h = match g.hue {
                veyra_common::HueInterpolation::Shorter => "shorter",
                veyra_common::HueInterpolation::Longer => "longer",
                veyra_common::HueInterpolation::Increasing => "increasing",
                veyra_common::HueInterpolation::Decreasing => "decreasing",
            };
            m.push_str(&format!(" {h} hue"));
        }
        prefix.push(m);
    }
    if !prefix.is_empty() {
        parts.push(prefix.join(" "));
    }
    for (idx, stop) in g.stops.iter().enumerate() {
        if idx > 0 {
            if let Some(h) = stop.hint_before {
                parts.push(format!("{}%", css_num(h * 100.0)));
            }
        }
        let mut s = color_css(stop.color);
        if let Some(p) = stop.position {
            s.push_str(&format!(" {}%", css_num(p * 100.0)));
        }
        parts.push(s);
    }
    format!("{name}({})", parts.join(", "))
}

fn gradient_length_css(l: veyra_css::values::GradientLength) -> String {
    match l {
        veyra_css::values::GradientLength::Percent(p) => format!("{}%", css_num(p * 100.0)),
        veyra_css::values::GradientLength::Px(v) => format!("{}px", css_num(v)),
    }
}

fn gradient_css(angle: f32, stops: &[veyra_css::values::GradientStop]) -> String {
    let mut parts = Vec::new();
    // 180deg is the default `to bottom`, which Chromium leaves implicit.
    if angle != 180.0 {
        parts.push(format!("{}deg", css_num(angle)));
    }
    for stop in stops {
        let mut s = color_css(stop.color);
        if let Some(p) = stop.position {
            s.push_str(&format!(" {}%", css_num(p * 100.0)));
        }
        parts.push(s);
    }
    format!("linear-gradient({})", parts.join(", "))
}

fn color_css(c: Color) -> String {
    if c.a == 255 {
        format!("rgb({}, {}, {})", c.r, c.g, c.b)
    } else {
        // Chromium prints the shortest alpha form (0, 0.5, 0.502), not a
        // fixed three-decimal expansion like 0.000.
        let mut alpha = format!("{:.2}", c.a as f32 / 255.0);
        while alpha.ends_with('0') {
            alpha.pop();
        }
        if alpha.ends_with('.') {
            alpha.pop();
        }
        format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, alpha)
    }
}

/// Serializes a CSS number the way browsers do: at most six significant
/// digits, trailing zeros dropped (`13.333333px` prints as `13.3333px`).
fn time_css_ms(ms: f32) -> String {
    if !ms.is_finite() || ms == 0.0 {
        return "0s".into();
    }
    let s = ms as f64 / 1000.0;
    format!("{}s", crate::style_api::css_num(s as f32))
}

pub fn css_num(v: f32) -> String {
    if !v.is_finite() {
        return if v.is_nan() { "0".into() } else { v.to_string() };
    }
    if v == 0.0 {
        return "0".into();
    }
    let a = v.abs() as f64;
    let exp = a.log10().floor() as i32;
    let decimals = (5 - exp).max(0) as usize;
    let mut s = format!("{:.*}", decimals, a);
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if v < 0.0 {
        format!("-{s}")
    } else {
        s
    }
}

/// Initial `min-width`/`min-height` is `auto`, which computes to `0px` for a
/// normal box (Chromium prints 0px, not the keyword).
fn length_css_min(l: Length) -> String {
    match l {
        Length::Auto => "0px".into(),
        other => length_css(other),
    }
}

/// Serializes four border sides the way Chromium's shorthand does: one value
/// when they all agree, otherwise all four in top/right/bottom/left order.
fn sides_css(sides: [String; 4]) -> String {
    if sides.iter().all(|s| *s == sides[0]) {
        sides[0].clone()
    } else {
        sides.join(" ")
    }
}

fn border_style_name(s: BorderStyle) -> String {
    match s {
        BorderStyle::None => "none",
        BorderStyle::Hidden => "hidden",
        BorderStyle::Solid => "solid",
        BorderStyle::Dashed => "dashed",
        BorderStyle::Dotted => "dotted",
        BorderStyle::Double => "double",
        BorderStyle::Groove => "groove",
        BorderStyle::Ridge => "ridge",
        BorderStyle::Inset => "inset",
        BorderStyle::Outset => "outset",
    }
    .into()
}

/// The used content-box (or border-box, for `box-sizing: border-box`) size of
/// an element that has a layout box. `None` means the element has no box (or
/// is a non-replaced inline), and the caller should report the specified
/// value instead.
fn used_dimension(st: &Rc<RefCell<DomState>>, node: NodeId, vertical: bool) -> Option<String> {
    {
        let s = st.borrow();
        let style = s.styles.style(node);
        if matches!(style.display, Display::None | Display::Contents) {
            return None;
        }
        let replaced = matches!(
            s.doc.tag_name(node),
            "img" | "svg" | "video" | "canvas" | "iframe" | "object"
        );
        if style.display == Display::Inline && !replaced {
            return None;
        }
    }
    crate::page::Page::flush_layout(st);
    let s = st.borrow();
    let style = s.styles.style(node);
    if !s.styles.styles.contains_key(&node) {
        return None;
    }
    let rect = crate::dom_api::geometry_of(st, node);
    let padding = style.padding.to_edges(rect.w);
    let border = style.border_edges_width();
    let extra = if vertical {
        padding.vertical() + border.vertical()
    } else {
        padding.horizontal() + border.horizontal()
    };
    let used = if vertical { rect.h } else { rect.w };
    let value = if style.box_sizing == BoxSizing::BorderBox {
        used
    } else {
        used - extra
    };
    Some(format!("{}px", css_num(value.max(0.0))))
}

fn length_css_max(l: Length) -> String {
    match l {
        Length::Auto => "none".into(),
        Length::MaxContent => "max-content".into(),
        Length::MinContent => "min-content".into(),
        Length::FitContent => "fit-content".into(),
        other => length_css(other),
    }
}

fn length_css(l: Length) -> String {
    match l {
        Length::Auto => "auto".into(),
        Length::MaxContent => "max-content".into(),
        Length::MinContent => "min-content".into(),
        Length::FitContent => "fit-content".into(),
        Length::Px(px) => format!("{}px", css_num(px)),
        Length::Percent(p) => format!("{}%", css_num(p)),
        Length::Calc { px, pct } => format!("calc({}px + {}%)", css_num(px), css_num(pct)),
        Length::ClampPct { lo, hi, px } => {
            format!("clamp({}%, {}px, {}%)", css_num(lo), css_num(px), css_num(hi))
        }
        Length::Clamped { min, max, px, pct } => {
            let preferred = if pct == 0.0 {
                format!("{}px", css_num(px))
            } else {
                format!("calc({}px + {}%)", css_num(px), css_num(pct))
            };
            if min == f32::NEG_INFINITY {
                format!("min({preferred}, {}px)", css_num(max))
            } else if max == f32::INFINITY {
                format!("max({}px, {preferred})", css_num(min))
            } else {
                format!("clamp({}px, {preferred}, {}px)", css_num(min), css_num(max))
            }
        }
    }
}

pub fn camel_to_kebab(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn kebab_to_camel(s: &str) -> String {
    let mut out = String::new();
    let mut upper = false;
    for c in s.chars() {
        if c == '-' {
            upper = true;
        } else if upper {
            out.push(c.to_ascii_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

pub fn media_matches(query: &str, viewport: Size, dark: bool) -> bool {
    // Delegate to the stylesheet media-query parser so `screen and (…)`,
    // `not`, `only` and ranges behave the same as they do for CSS rules.
    let queries = veyra_css::parser::parse_media_list(query);
    let env = veyra_css::values::MediaEnv {
        viewport,
        prefers_dark: dark,
        ..Default::default()
    };
    veyra_css::parser::media_matches(&queries, &env)
}
