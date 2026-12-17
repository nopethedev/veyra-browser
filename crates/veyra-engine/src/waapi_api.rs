//! Web Animations API surface for CSS animations and transitions.
//!
//! `getAnimations()` returns live `CSSAnimation` and `CSSTransition` objects
//! backed by ids in the style engine. Properties read the current clock, and
//! the methods change the engine's animation records.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use veyra_css::cascade::{WaapiAnimationInfo, WaapiKind, WaapiTiming};
use veyra_dom::NodeId;
use veyra_js::value::{define, define_accessor, define_with};
use veyra_js::{Interp, JsError, Value};

use crate::bindings::{arg, wrap};
use crate::state::DomState;

fn kind_byte(kind: WaapiKind) -> u8 {
    match kind {
        WaapiKind::Animation => 0,
        WaapiKind::Transition => 1,
    }
}

fn key(kind: WaapiKind, id: u64) -> (u8, u64) {
    (kind_byte(kind), id)
}

fn info_at(st: &Rc<RefCell<DomState>>, kind: WaapiKind, id: u64) -> Option<WaapiAnimationInfo> {
    st.borrow().styles.waapi_info(kind, id, Instant::now())
}

fn mark_changed(st: &Rc<RefCell<DomState>>, node: Option<NodeId>) {
    if let Some(node) = node {
        let mut s = st.borrow_mut();
        s.mark_style_dirty(node);
    }
}

fn timing_value(it: &mut Interp, timing: &WaapiTiming) -> Value {
    let obj = it.object();
    if let Some(o) = obj.as_object() {
        define(o, "delay", Value::Number(timing.delay_ms));
        define(o, "endDelay", Value::Number(0.0));
        define(o, "iterationStart", Value::Number(0.0));
        define(o, "iterations", Value::Number(timing.iterations));
        define(o, "duration", Value::Number(timing.duration_ms));
        define(o, "direction", Value::string(timing.direction));
        define(o, "fill", Value::string(timing.fill));
        define(o, "easing", Value::string(timing.easing.clone()));
    }
    obj
}

fn computed_timing_value(it: &mut Interp, info: Option<&WaapiAnimationInfo>) -> Value {
    let obj = it.object();
    if let Some(o) = obj.as_object() {
        if let Some(info) = info {
            let t = &info.timing;
            let active_duration = if t.iterations.is_infinite() {
                f64::INFINITY
            } else {
                t.duration_ms * t.iterations
            };
            let local_time = if info.play_state == "idle" {
                Value::Null
            } else {
                Value::Number(info.current_time_ms.unwrap_or(0.0) - t.delay_ms)
            };
            define(o, "delay", Value::Number(t.delay_ms));
            define(o, "endDelay", Value::Number(0.0));
            define(o, "iterationStart", Value::Number(0.0));
            define(o, "iterations", Value::Number(t.iterations));
            define(o, "duration", Value::Number(t.duration_ms));
            define(o, "direction", Value::string(t.direction));
            define(o, "fill", Value::string(t.fill));
            define(o, "easing", Value::string(t.easing.clone()));
            define(o, "activeDuration", Value::Number(active_duration));
            define(o, "endTime", Value::Number(info.end_time_ms));
            define(o, "localTime", local_time);
            define(
                o,
                "progress",
                info.progress
                    .map(|p| Value::Number(p as f64))
                    .unwrap_or(Value::Null),
            );
            define(
                o,
                "currentIteration",
                info.current_iteration
                    .map(Value::Number)
                    .unwrap_or(Value::Null),
            );
        } else {
            define(o, "delay", Value::Number(0.0));
            define(o, "endDelay", Value::Number(0.0));
            define(o, "iterationStart", Value::Number(0.0));
            define(o, "iterations", Value::Number(1.0));
            define(o, "duration", Value::Number(0.0));
            define(o, "direction", Value::string("normal"));
            define(o, "fill", Value::string("none"));
            define(o, "easing", Value::string("linear"));
            define(o, "activeDuration", Value::Number(0.0));
            define(o, "endTime", Value::Number(0.0));
            define(o, "localTime", Value::Null);
            define(o, "progress", Value::Null);
            define(o, "currentIteration", Value::Null);
        }
    }
    obj
}

fn effect_object(
    it: &mut Interp,
    st: &Rc<RefCell<DomState>>,
    kind: WaapiKind,
    id: u64,
    node: NodeId,
    fallback: &WaapiTiming,
) -> Value {
    let k = key(kind, id);
    if let Some(v) = st.borrow().waapi_effects.get(&k) {
        return v.clone();
    }
    let obj = it.object();
    let Some(o) = obj.as_object().cloned() else { return obj };
    let target = wrap(it, st, node);
    define(&o, "target", target);
    define(&o, "pseudoElement", Value::Null);
    define(&o, "composite", Value::string("replace"));

    let st_get = st.clone();
    let fallback_timing = timing_value(it, fallback);
    define_accessor(
        &o,
        "timing",
        Some(it.native("get timing", 0, move |it, _, _| {
            let info = info_at(&st_get, kind, id);
            let timing = info
                .as_ref()
                .map(|i| i.timing.clone())
                .unwrap_or_else(|| fallback_of(&fallback_timing));
            Ok(timing_value(it, &timing))
        })),
        None,
        true,
    );

    let st_get = st.clone();
    let fallback_timing2 = timing_value(it, fallback);
    define(
        &o,
        "getTiming",
        it.native("getTiming", 0, move |it, _, _| {
            let info = info_at(&st_get, kind, id);
            let timing = info
                .as_ref()
                .map(|i| i.timing.clone())
                .unwrap_or_else(|| fallback_of(&fallback_timing2));
            Ok(timing_value(it, &timing))
        }),
    );

    let st_get = st.clone();
    let fallback_timing3 = timing_value(it, fallback);
    define(
        &o,
        "getComputedTiming",
        it.native("getComputedTiming", 0, move |it, _, _| {
            let info = info_at(&st_get, kind, id);
            if let Some(info) = info {
                Ok(computed_timing_value(it, Some(&info)))
            } else {
                let timing = fallback_of(&fallback_timing3);
                let info = WaapiAnimationInfo {
                    kind,
                    id,
                    node,
                    name: String::new(),
                    play_state: "idle",
                    current_time_ms: None,
                    timing,
                    active_time_ms: 0.0,
                    progress: None,
                    current_iteration: None,
                    end_time_ms: 0.0,
                    playback_rate: 1.0,
                };
                Ok(computed_timing_value(it, Some(&info)))
            }
        }),
    );

    st.borrow_mut().waapi_effects.insert(k, obj.clone());
    obj
}

fn fallback_of(obj: &Value) -> WaapiTiming {
    let get = |name: &str, default: f64| -> f64 {
        if let Some(o) = obj.as_object() {
            if let Some(p) = o.borrow().props.get(name) {
                if let Value::Number(n) = p.value {
                    return n;
                }
            }
        }
        default
    };
    let get_str = |name: &str, default: &str| -> String {
        if let Some(o) = obj.as_object() {
            if let Some(p) = o.borrow().props.get(name) {
                if let Value::String(s) = &p.value {
                    return s.to_string();
                }
            }
        }
        default.to_string()
    };
    let direction = match get_str("direction", "normal").as_str() {
        "reverse" => "reverse",
        "alternate" => "alternate",
        "alternate-reverse" => "alternate-reverse",
        _ => "normal",
    };
    let fill = match get_str("fill", "none").as_str() {
        "forwards" => "forwards",
        "backwards" => "backwards",
        "both" => "both",
        _ => "none",
    };
    WaapiTiming {
        delay_ms: get("delay", 0.0),
        duration_ms: get("duration", 0.0),
        iterations: get("iterations", 1.0),
        direction,
        fill,
        easing: get_str("easing", "linear"),
    }
}

fn finish_error(it: &mut Interp, message: &str) -> JsError {
    let err = it.make_error("Error", message);
    let _ = it.set_member(err.clone(), "name", Value::string("InvalidStateError"));
    JsError::throw(err)
}

fn animation_object(it: &mut Interp, st: &Rc<RefCell<DomState>>, info: &WaapiAnimationInfo) -> Value {
    let k = key(info.kind, info.id);
    if let Some(v) = st.borrow().waapi_objects.get(&k) {
        return v.clone();
    }
    let obj = it.object();
    let Some(o) = obj.as_object().cloned() else { return obj };
    if let Some(ctor_name) = match info.kind {
        WaapiKind::Animation => Some("CSSAnimation"),
        WaapiKind::Transition => Some("CSSTransition"),
    } {
        if let Some(ctor) = it.get_global(ctor_name) {
            if let Ok(Value::Object(proto)) = it.get_member(ctor, "prototype") {
                o.borrow_mut().proto = Some(proto);
            }
        }
    }
    let kind = info.kind;
    let id = info.id;
    let node = info.node;
    let name = info.name.clone();
    let fallback_timing = info.timing.clone();

    define_with(
        &o,
        "__veyra_waapi_kind",
        Value::Number(kind_byte(kind) as f64),
        false,
        false,
        false,
    );
    define_with(
        &o,
        "__veyra_waapi_id",
        Value::Number(id as f64),
        false,
        false,
        false,
    );

    match kind {
        WaapiKind::Animation => {
            let n = name.clone();
            define_accessor(
                &o,
                "animationName",
                Some(it.native("get animationName", 0, move |_, _, _| {
                    Ok(Value::string(n.clone()))
                })),
                None,
                true,
            );
        }
        WaapiKind::Transition => {
            let p = name.clone();
            define_accessor(
                &o,
                "transitionProperty",
                Some(it.native("get transitionProperty", 0, move |_, _, _| {
                    Ok(Value::string(p.clone()))
                })),
                None,
                true,
            );
        }
    }

    let st_state = st.clone();
    define_accessor(
        &o,
        "playState",
        Some(it.native("get playState", 0, move |_, _, _| {
            let state = info_at(&st_state, kind, id)
                .map(|i| i.play_state)
                .unwrap_or("idle");
            Ok(Value::string(state))
        })),
        None,
        true,
    );

    let st_time = st.clone();
    let st_get_time = st.clone();
    let set_time = it.native("set currentTime", 1, move |_it, _, args| {
        let v = arg(&args, 0);
        let value = if v.is_nullish() {
            None
        } else {
            let n = v.to_number();
            if !n.is_finite() {
                return Err(JsError::type_error("currentTime must be a finite number"));
            }
            Some(n)
        };
        let node = {
            let mut s = st_time.borrow_mut();
            s.styles
                .waapi_set_current_time(kind, id, value, Instant::now())
        };
        mark_changed(&st_time, node);
        Ok(Value::Undefined)
    });
    define_accessor(
        &o,
        "currentTime",
        Some(it.native("get currentTime", 0, move |_, _, _| {
            let info = info_at(&st_get_time, kind, id);
            match info.and_then(|i| i.current_time_ms) {
                Some(ms) => Ok(Value::Number(ms)),
                None => Ok(Value::Null),
            }
        })),
        Some(set_time),
        true,
    );

    let st_start = st.clone();
    let st_get_start = st.clone();
    let set_start = it.native("set startTime", 1, move |it, _, args| {
        let v = arg(&args, 0);
        if v.is_nullish() {
            return Ok(Value::Undefined);
        }
        let n = v.to_number();
        if !n.is_finite() {
            return Err(JsError::type_error("startTime must be a finite number"));
        }
        let now = it.now_ms();
        let node = {
            let mut s = st_start.borrow_mut();
            s.styles
                .waapi_set_current_time(kind, id, Some(now - n), Instant::now())
        };
        mark_changed(&st_start, node);
        Ok(Value::Undefined)
    });
    define_accessor(
        &o,
        "startTime",
        Some(it.native("get startTime", 0, move |it, _, _| {
            let info = match info_at(&st_get_start, kind, id) {
                Some(i) => i,
                None => return Ok(Value::Null),
            };
            if info.play_state != "running" {
                return Ok(Value::Null);
            }
            let current = info.current_time_ms.unwrap_or(0.0);
            Ok(Value::Number(it.now_ms() - current))
        })),
        Some(set_start),
        true,
    );

    let st_effect = st.clone();
    define_accessor(
        &o,
        "effect",
        Some(it.native("get effect", 0, move |it, _, _| {
            Ok(effect_object(it, &st_effect, kind, id, node, &fallback_timing))
        })),
        None,
        true,
    );

    let st_fin = st.clone();
    define_accessor(
        &o,
        "playbackRate",
        Some(it.native("get playbackRate", 0, move |_, _, _| {
            let rate = info_at(&st_fin, kind, id)
                .map(|i| i.playback_rate)
                .unwrap_or(0.0);
            Ok(Value::Number(rate))
        })),
        None,
        true,
    );

    // Event handler properties that scripts commonly assign.
    define(&o, "onfinish", Value::Null);
    define(&o, "oncancel", Value::Null);
    define(&o, "pending", Value::Bool(false));

    for (method_name, op) in [
        ("pause", 0u8),
        ("play", 1),
        ("cancel", 2),
        ("finish", 3),
        ("reverse", 4),
        ("commitStyles", 5),
        ("persist", 6),
    ] {
        let st_m = st.clone();
        define(
            &o,
            method_name,
            it.native(method_name, 0, move |it, _, _| {
                let now = Instant::now();
                let result: Result<Option<NodeId>, JsError> = match op {
                    0 => {
                        let n = { st_m.borrow_mut().styles.waapi_pause(kind, id, now) };
                        Ok(n)
                    }
                    1 => {
                        let n = { st_m.borrow_mut().styles.waapi_play(kind, id, now) };
                        Ok(n)
                    }
                    2 => {
                        let n = { st_m.borrow_mut().styles.waapi_cancel(kind, id, now) };
                        Ok(n)
                    }
                    3 => match st_m.borrow_mut().styles.waapi_finish(kind, id, now) {
                        Ok(n) => Ok(n),
                        Err("InvalidStateError") => Err(finish_error(
                            it,
                            "Cannot finish an animation with an infinite iteration count",
                        )),
                        Err(_) => Ok(None),
                    },
                    4 => {
                        let n = { st_m.borrow_mut().styles.waapi_reverse(kind, id, now) };
                        Ok(n)
                    }
                    _ => Ok(None),
                };
                match result {
                    Ok(node) => {
                        mark_changed(&st_m, node);
                        Ok(Value::Undefined)
                    }
                    Err(e) => Err(e),
                }
            }),
        );
    }

    // A resolved-ready promise and a finished promise that resolves once the
    // engine reports the animation finished.
    let (ready, ready_data) = it.new_promise();
    it.resolve_promise(&ready_data, obj.clone());
    define(&o, "ready", ready);
    let st_done = st.clone();
    define_accessor(
        &o,
        "finished",
        Some(it.native("get finished", 0, move |it, this, _| {
            let k = key(kind, id);
            if let Some(p) = st_done.borrow().waapi_promises.get(&k) {
                return Ok(p.clone());
            }
            let (p, data) = it.new_promise();
            let state = info_at(&st_done, kind, id).map(|i| i.play_state);
            match state {
                Some("finished") => it.resolve_promise(&data, this.clone()),
                Some("idle") | None => {
                    let err = it.make_error("Error", "The animation was cancelled");
                    let _ = it.set_member(err.clone(), "name", Value::string("AbortError"));
                    it.reject_promise(&data, err);
                }
                _ => {
                    st_done.borrow_mut().waapi_waiters.push((
                        kind_byte(kind),
                        id,
                        this.clone(),
                        data.clone(),
                    ));
                }
            }
            st_done.borrow_mut().waapi_promises.insert(k, p.clone());
            Ok(p)
        })),
        None,
        true,
    );

    st.borrow_mut().waapi_objects.insert(k, obj.clone());
    obj
}

pub fn get_animations(
    it: &mut Interp,
    st: &Rc<RefCell<DomState>>,
    node: Option<NodeId>,
) -> Result<Value, JsError> {
    crate::style_api::ensure_styles(st);
    let now = Instant::now();
    let infos = st.borrow().styles.waapi_animations(node, now);
    let values = infos
        .iter()
        .map(|info| animation_object(it, st, info))
        .collect();
    Ok(it.array_from(values))
}

/// Add a no-crash `Animation`-shaped object for `element.animate()` callers
/// when the script asks for animations that the CSS engine does not own.
pub fn script_animation(it: &mut Interp, _effect: Value) -> Value {
    let obj = it.object();
    let Some(o) = obj.as_object().cloned() else { return obj };
    if let Some(ctor) = it.get_global("Animation") {
        if let Ok(Value::Object(proto)) = it.get_member(ctor, "prototype") {
            o.borrow_mut().proto = Some(proto);
        }
    }
    define(&o, "currentTime", Value::Number(0.0));
    define(&o, "startTime", Value::Null);
    define(&o, "playState", Value::string("finished"));
    define(&o, "playbackRate", Value::Number(1.0));
    define(&o, "onfinish", Value::Null);
    define(&o, "oncancel", Value::Null);
    define(&o, "pending", Value::Bool(false));
    define(&o, "effect", it.object());
    for name in [
        "play",
        "pause",
        "cancel",
        "finish",
        "reverse",
        "commitStyles",
        "persist",
        "updatePlaybackRate",
        "addEventListener",
        "removeEventListener",
    ] {
        define(&o, name, it.native(name, 0, |_, _, _| Ok(Value::Undefined)));
    }
    let (p, d) = it.new_promise();
    it.resolve_promise(&d, obj.clone());
    define(&o, "finished", p.clone());
    define(&o, "ready", p);
    obj
}
