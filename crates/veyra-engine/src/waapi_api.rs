//! Web Animations API surface for CSS animations and transitions.
//!
//! `getAnimations()` returns live `CSSAnimation` and `CSSTransition` objects
//! backed by ids in the style engine. Properties read the current clock, and
//! the methods change the engine's animation records.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use veyra_css::cascade::{TimelineBinding, TimelineScroller, WaapiAnimationInfo, WaapiKind, WaapiTimelineInfo, WaapiTiming};
use veyra_css::style::{AnimationTimelineSpec, CompositeOperation, ScrollScroller, TimelineAxis, TimelineInset};
use veyra_css::parser::{Declaration, KeyframeStep};
use veyra_dom::NodeId;
use veyra_js::value::{array_values, define, define_accessor, define_with, is_array};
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
    let st_comp = st.clone();
    define_accessor(
        &o,
        "composite",
        Some(it.native("get composite", 0, move |_, _, _| {
            let info = info_at(&st_comp, kind, id);
            let comp = info.map(|i| i.composite).unwrap_or("replace");
            Ok(Value::string(comp))
        })),
        None,
        true,
    );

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
                    is_css: true,
                    timeline: None,
                    composite: "replace",
                    replace_state: "active",
                };
                Ok(computed_timing_value(it, Some(&info)))
            }
        }),
    );

    let st_eff_upd = st.clone();
    define(
        &o,
        "updateTiming",
        it.native("updateTiming", 1, move |it, _, args| {
            let value = arg(&args, 0);
            update_timing_value(it, &st_eff_upd, kind, id, &value)?;
            Ok(Value::Undefined)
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

fn timeline_object(
    it: &mut Interp,
    st: &Rc<RefCell<DomState>>,
    info: &WaapiTimelineInfo,
    kind: WaapiKind,
    id: u64,
) -> Value {
    let obj = it.object();
    let Some(o) = obj.as_object().cloned() else { return obj };
    let ctor_name = if info.kind == "view" { "ViewTimeline" } else { "ScrollTimeline" };
    if let Some(ctor) = it.get_global(ctor_name) {
        if let Ok(Value::Object(proto)) = it.get_member(ctor, "prototype") {
            o.borrow_mut().proto = Some(proto);
        }
    }
    define(&o, "_kind", Value::string(info.kind));
    define(&o, "_axis", Value::string(info.axis));
    define(&o, "_inset", Value::string(info.inset.clone()));
    let source = match info.source {
        Some(n) => wrap(it, st, n),
        None => Value::Null,
    };
    define(&o, "_source", source.clone());
    define(&o, "source", source);
    let subject = match (info.kind == "view", info.subject) {
        (true, Some(n)) => wrap(it, st, n),
        _ => Value::Null,
    };
    define(&o, "_subject", subject.clone());
    define(&o, "subject", subject);
    define(&o, "axis", Value::string(info.axis));
    define(&o, "inset", Value::string(info.inset.clone()));
    let st_cur = st.clone();
    define_accessor(
        &o,
        "currentTime",
        Some(it.native("get currentTime", 0, move |it, _, _| {
            let progress = info_at(&st_cur, kind, id)
                .and_then(|i| i.timeline)
                .and_then(|t| t.progress);
            let Some(p) = progress else { return Ok(Value::Null) };
            let v = it.object();
            if let Some(vo) = v.as_object() {
                define(vo, "value", Value::Number(p as f64 * 100.0));
                define(vo, "unit", Value::string("percent"));
            }
            Ok(v)
        })),
        None,
        true,
    );
    obj
}

fn animation_object(it: &mut Interp, st: &Rc<RefCell<DomState>>, info: &WaapiAnimationInfo) -> Value {
    let k = key(info.kind, info.id);
    if let Some(v) = st.borrow().waapi_objects.get(&k) {
        return v.clone();
    }
    let obj = it.object();
    let Some(o) = obj.as_object().cloned() else { return obj };
    if let Some(ctor_name) = match info.kind {
        WaapiKind::Animation if info.is_css => Some("CSSAnimation"),
        WaapiKind::Animation => Some("Animation"),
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
        WaapiKind::Animation if info.is_css => {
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
        WaapiKind::Animation => {}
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

    let st_replace = st.clone();
    define_accessor(
        &o,
        "replaceState",
        Some(it.native("get replaceState", 0, move |_, _, _| {
            let state = info_at(&st_replace, kind, id)
                .map(|i| i.replace_state)
                .unwrap_or("active");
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
            let rate = info.playback_rate;
            let start = if rate.abs() > 1e-9 {
                it.now_ms() - current / rate
            } else {
                it.now_ms() - current
            };
            Ok(Value::Number(start))
        })),
        Some(set_start),
        true,
    );

    let st_tl = st.clone();
    define_accessor(
        &o,
        "timeline",
        Some(it.native("get timeline", 0, move |it, this, _| {
            let Some(tl) = info_at(&st_tl, kind, id).and_then(|i| i.timeline) else {
                return Ok(Value::Null);
            };
            if let Ok(cached) = it.get_member(this.clone(), "__veyra_timeline_obj") {
                if cached.is_object() {
                    return Ok(cached);
                }
            }
            let obj = timeline_object(it, &st_tl, &tl, kind, id);
            let _ = it.set_member(this.clone(), "__veyra_timeline_obj", obj.clone());
            Ok(obj)
        })),
        None,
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
    let st_set_rate = st.clone();
    let set_rate = it.native("set playbackRate", 1, move |_, _, args| {
        let rate = arg(&args, 0).to_number();
        if !rate.is_finite() {
            return Err(JsError::type_error("playbackRate must be a finite number"));
        }
        let node = {
            let mut s = st_set_rate.borrow_mut();
            match s.styles.waapi_set_playback_rate(kind, id, rate, Instant::now()) {
                Ok(n) => n,
                Err("TypeError") => {
                    return Err(JsError::type_error("playbackRate must be a finite number"))
                }
                Err(_) => None,
            }
        };
        mark_changed(&st_set_rate, node);
        Ok(Value::Undefined)
    });
    define_accessor(
        &o,
        "playbackRate",
        Some(it.native("get playbackRate", 0, move |_, _, _| {
            let rate = info_at(&st_fin, kind, id)
                .map(|i| i.playback_rate)
                .unwrap_or(0.0);
            Ok(Value::Number(rate))
        })),
        Some(set_rate),
        true,
    );

    let st_upd = st.clone();
    define(
        &o,
        "__veyra_updateTiming",
        it.native("__veyra_updateTiming", 1, move |it, _, args| {
            let value = arg(&args, 0);
            update_timing_value(it, &st_upd, kind, id, &value)?;
            Ok(Value::Undefined)
        }),
    );
    let st_rate_upd = st.clone();
    define(
        &o,
        "updatePlaybackRate",
        it.native("updatePlaybackRate", 1, move |_, _, args| {
            let rate = arg(&args, 0).to_number();
            if !rate.is_finite() {
                return Err(JsError::type_error("playbackRate must be a finite number"));
            }
            let node = {
                let mut s = st_rate_upd.borrow_mut();
                match s.styles.waapi_set_playback_rate(kind, id, rate, Instant::now()) {
                    Ok(n) => n,
                    Err("TypeError") => {
                        return Err(JsError::type_error("playbackRate must be a finite number"))
                    }
                    Err(_) => None,
                }
            };
            mark_changed(&st_rate_upd, node);
            Ok(Value::Undefined)
        }),
    );

    let st_comp_set = st.clone();
    define(
        &o,
        "__veyra_updateComposite",
        it.native("__veyra_updateComposite", 1, move |_, _, args| {
            let Some(comp) = arg(&args, 0).as_str().and_then(CompositeOperation::parse) else {
                return Err(JsError::type_error("invalid composite operation"));
            };
            let node = st_comp_set
                .borrow_mut()
                .styles
                .waapi_set_composite(kind, id, comp);
            mark_changed(&st_comp_set, node);
            Ok(Value::Undefined)
        }),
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
                let before = info_at(&st_m, kind, id).map(|i| i.play_state);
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
                    5 => Ok(crate::style_api::commit_animation_styles(&st_m, kind, id)),
                    6 => Ok(st_m.borrow_mut().styles.waapi_persist(kind, id)),
                    _ => Ok(None),
                };
                match result {
                    Ok(node) => {
                        let invalidate = match op {
                            1 | 4 => matches!(
                                before.as_deref(),
                                Some("finished") | Some("idle") | None
                            ),
                            2 => before.is_some(),
                            _ => false,
                        };
                        if invalidate {
                            st_m.borrow_mut().waapi_promises.remove(&key(kind, id));
                        }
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

fn default_timing() -> WaapiTiming {
    WaapiTiming {
        delay_ms: 0.0,
        duration_ms: 0.0,
        iterations: 1.0,
        direction: "normal",
        fill: "none",
        easing: "linear".to_string(),
    }
}

fn direction_static(s: &str) -> &'static str {
    match s.trim().to_ascii_lowercase().as_str() {
        "reverse" => "reverse",
        "alternate" => "alternate",
        "alternate-reverse" => "alternate-reverse",
        _ => "normal",
    }
}

fn fill_static(s: &str) -> &'static str {
    match s.trim().to_ascii_lowercase().as_str() {
        "forwards" => "forwards",
        "backwards" => "backwards",
        "both" => "both",
        _ => "none",
    }
}

fn apply_timing_value(
    it: &mut Interp,
    value: &Value,
    timing: &mut WaapiTiming,
    number_is_duration: bool,
) -> Result<(), JsError> {
    if value.is_nullish() || value.is_undefined() {
        return Ok(());
    }
    if let Some(n) = value.as_f64() {
        if number_is_duration && n.is_finite() {
            timing.duration_ms = n.max(0.0);
        }
        return Ok(());
    }
    if value.as_object().is_none() {
        return Ok(());
    }
    if let Ok(v) = it.get_member(value.clone(), "duration") {
        if !v.is_undefined() && !v.is_null() {
            if let Some(n) = v.as_f64() {
                if n.is_finite() {
                    timing.duration_ms = n.max(0.0);
                }
            } else if let Some(s) = v.as_str() {
                let s = s.trim();
                if !s.eq_ignore_ascii_case("auto") {
                    if let Ok(n) = s.parse::<f64>() {
                        if n.is_finite() {
                            timing.duration_ms = n.max(0.0);
                        }
                    }
                } else {
                    timing.duration_ms = 0.0;
                }
            }
        }
    }
    if let Ok(v) = it.get_member(value.clone(), "delay") {
        if !v.is_undefined() && !v.is_null() {
            let n = v.to_number();
            if n.is_finite() {
                timing.delay_ms = n;
            }
        }
    }
    if let Ok(v) = it.get_member(value.clone(), "iterations") {
        if !v.is_undefined() && !v.is_null() {
            let n = v.to_number();
            if !n.is_nan() {
                timing.iterations = n.max(0.0);
            }
        }
    }
    if let Ok(v) = it.get_member(value.clone(), "direction") {
        if let Some(s) = v.as_str() {
            timing.direction = direction_static(s);
        }
    }
    if let Ok(v) = it.get_member(value.clone(), "fill") {
        if let Some(s) = v.as_str() {
            timing.fill = fill_static(s);
        }
    }
    if let Ok(v) = it.get_member(value.clone(), "easing") {
        if let Some(s) = v.as_str() {
            let s = s.trim();
            if !s.is_empty() {
                timing.easing = s.to_string();
            }
        }
    }
    Ok(())
}

fn update_timing_value(
    it: &mut Interp,
    st: &Rc<RefCell<DomState>>,
    kind: WaapiKind,
    id: u64,
    value: &Value,
) -> Result<(), JsError> {
    let base = info_at(st, kind, id).map(|i| i.timing);
    let mut timing = base.unwrap_or_else(default_timing);
    apply_timing_value(it, value, &mut timing, false)?;
    let node = {
        let mut s = st.borrow_mut();
        s.styles
            .waapi_update_timing(kind, id, &timing, Instant::now())
    };
    mark_changed(st, node);
    Ok(())
}

fn css_property_name(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed == "offset"
        || trimmed == "easing"
        || trimmed == "composite"
    {
        return None;
    }
    if trimmed.starts_with("--") {
        return Some(trimmed.to_string());
    }
    let mut out = String::with_capacity(trimmed.len() + 4);
    for ch in trimmed.chars() {
        if ch.is_ascii_uppercase() {
            out.push('-');
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    if out == "css-float" {
        return Some("float".to_string());
    }
    Some(out)
}

fn is_length_property(prop: &str) -> bool {
    matches!(
        prop,
        "width"
            | "height"
            | "min-width"
            | "min-height"
            | "max-width"
            | "max-height"
            | "top"
            | "right"
            | "bottom"
            | "left"
            | "margin"
            | "margin-top"
            | "margin-right"
            | "margin-bottom"
            | "margin-left"
            | "padding"
            | "padding-top"
            | "padding-right"
            | "padding-bottom"
            | "padding-left"
            | "border-width"
            | "border-top-width"
            | "border-right-width"
            | "border-bottom-width"
            | "border-left-width"
            | "border-radius"
            | "border-top-left-radius"
            | "border-top-right-radius"
            | "border-bottom-left-radius"
            | "border-bottom-right-radius"
            | "font-size"
            | "letter-spacing"
            | "row-gap"
            | "column-gap"
            | "gap"
            | "outline-width"
            | "outline-offset"
            | "text-indent"
    )
}

fn js_css_value(prop: &str, value: &Value) -> Option<String> {
    if let Some(s) = value.as_str() {
        let s = s.trim();
        if s.is_empty() {
            return None;
        }
        return Some(s.to_string());
    }
    if let Some(n) = value.as_f64() {
        if !n.is_finite() {
            return None;
        }
        let num = if (n - n.round()).abs() < 1e-9 {
            format!("{}", n.round() as i64)
        } else {
            format!("{}", n)
        };
        if is_length_property(prop) {
            return Some(if n == 0.0 { "0px".to_string() } else { format!("{num}px") });
        }
        return Some(num);
    }
    None
}

fn keyframe_value_to_declarations(
    it: &mut Interp,
    value: &Value,
    out: &mut Vec<(String, String)>,
) -> Result<(), JsError> {
    let Some(obj) = value.as_object().cloned() else {
        return Ok(());
    };
    let keys = it.enumerable_own_keys(&obj)?;
    for key in keys {
        let Some(prop) = css_property_name(&key) else { continue };
        let Ok(v) = it.get_member(value.clone(), &key) else { continue };
        if let Some(css) = js_css_value(&prop, &v) {
            out.push((prop, css));
        }
    }
    Ok(())
}

fn parse_script_keyframes(
    it: &mut Interp,
    keyframes: &Value,
) -> Result<Vec<KeyframeStep>, JsError> {
    let mut frames: Vec<(Option<f32>, Vec<(String, String)>, Option<CompositeOperation>)> = Vec::new();
    if is_array(keyframes) {
        let items = array_values(keyframes).unwrap_or_default();
        for item in items {
            let mut decls = Vec::new();
            keyframe_value_to_declarations(it, &item, &mut decls)?;
            let offset = match it.get_member(item.clone(), "offset") {
                Ok(Value::Number(n)) if n.is_finite() => Some((n as f32).clamp(0.0, 1.0)),
                _ => None,
            };
            let composite = it
                .get_member(item.clone(), "composite")
                .ok()
                .and_then(|v| v.as_str().and_then(CompositeOperation::parse));
            frames.push((offset, decls, composite));
        }
    } else if let Some(obj) = keyframes.as_object().cloned() {
        let keys = it.enumerable_own_keys(&obj)?;
        let mut props: Vec<(String, Vec<Value>)> = Vec::new();
        let mut max_len = 0usize;
        // Property-indexed keyframe object special keys apply to every
        // keyframe generated from the object.
        let object_composite = match it.get_member(keyframes.clone(), "composite") {
            Ok(v) if !v.is_undefined() && !v.is_null() => Some(
                v.as_str()
                    .and_then(CompositeOperation::parse)
                    .ok_or_else(|| JsError::type_error("Invalid composite operation"))?,
            ),
            _ => None,
        };
        let object_offset = match it.get_member(keyframes.clone(), "offset") {
            Ok(Value::Number(n)) if n.is_finite() => Some((n as f32).clamp(0.0, 1.0)),
            _ => None,
        };
        for key in keys {
            let Some(prop) = css_property_name(&key) else { continue };
            let Ok(v) = it.get_member(keyframes.clone(), &key) else { continue };
            let vals = if let Some(arr) = array_values(&v) {
                arr
            } else {
                vec![v]
            };
            if vals.is_empty() {
                continue;
            }
            max_len = max_len.max(vals.len());
            props.push((prop, vals));
        }
        if max_len > 0 {
            for i in 0..max_len {
                let mut decls = Vec::new();
                for (prop, vals) in &props {
                    let v = &vals[i.min(vals.len() - 1)];
                    if let Some(css) = js_css_value(prop, v) {
                        decls.push((prop.clone(), css));
                    }
                }
                frames.push((object_offset, decls, object_composite));
            }
        }
    }
    let n = frames.len();
    let mut explicit: Vec<Option<f32>> = frames.iter().map(|f| f.0).collect();
    if n > 0 {
        if explicit[0].is_none() {
            explicit[0] = Some(0.0);
        }
        if n == 1 {
            if frames[0].0.is_none() {
                explicit[0] = Some(1.0);
            }
        } else if explicit[n - 1].is_none() {
            explicit[n - 1] = Some(1.0);
        }
    }
    let mut offsets = vec![0.0f32; n];
    for i in 0..n {
        if let Some(v) = explicit[i] {
            offsets[i] = v.clamp(0.0, 1.0);
            continue;
        }
        let prev = (0..i)
            .rev()
            .find_map(|j| explicit[j].map(|v| (j, v)))
            .unwrap_or((0, 0.0));
        let next = ((i + 1)..n)
            .find_map(|j| explicit[j].map(|v| (j, v)))
            .unwrap_or((n - 1, 1.0));
        let denom = (next.0.saturating_sub(prev.0)).max(1) as f32;
        offsets[i] = prev.1 + (next.1 - prev.1) * ((i - prev.0) as f32 / denom);
    }
    let mut steps = Vec::with_capacity(n);
    for (i, (_, decls, composite)) in frames.into_iter().enumerate() {
        let declarations = decls
            .into_iter()
            .map(|(name, value)| Declaration {
                name,
                value,
                important: false,
            })
            .collect();
        steps.push(KeyframeStep {
            offsets: vec![offsets[i]],
            declarations,
            composite,
        });
    }
    Ok(steps)
}

/// Creates a live script-driven animation record from a KeyframeEffect object
/// and returns its cached `Animation` object. Returns null if the effect has no
/// target element.
fn parse_script_timeline(
    it: &mut Interp,
    timeline: &Value,
) -> Option<TimelineBinding> {
    if timeline.is_nullish() || timeline.is_undefined() || timeline.as_object().is_none() {
        return None;
    }
    let kind = it
        .get_member(timeline.clone(), "_kind")
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))?;
    let axis = it
        .get_member(timeline.clone(), "_axis")
        .ok()
        .and_then(|v| v.as_str().and_then(TimelineAxis::parse))
        .unwrap_or(TimelineAxis::Block);
    let inset_s = it
        .get_member(timeline.clone(), "_inset")
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_else(|| "auto".into());
    let (inset_start, inset_end) = veyra_css::style::parse_timeline_inset_pair_str(&inset_s);
    if kind == "view" {
        let subj = it
            .get_member(timeline.clone(), "_subject")
            .ok()
            .or_else(|| it.get_member(timeline.clone(), "subject").ok())
            .unwrap_or(Value::Null);
        if subj.is_nullish() || subj.is_undefined() {
            return None;
        }
        let node = crate::bindings::node_of(it, &subj).ok()?;
        return Some(TimelineBinding::View {
            subject: node,
            scroller: TimelineScroller::Nearest,
            axis,
            inset_start,
            inset_end,
        });
    }
    if kind == "scroll" {
        let src = it
            .get_member(timeline.clone(), "_source")
            .ok()
            .or_else(|| it.get_member(timeline.clone(), "source").ok())
            .unwrap_or(Value::Null);
        let scroller = if src.is_nullish() || src.is_undefined() {
            TimelineScroller::Root
        } else if let Ok(n) = crate::bindings::node_of(it, &src) {
            TimelineScroller::Node(n)
        } else {
            TimelineScroller::Root
        };
        return Some(TimelineBinding::Scroll { scroller, axis });
    }
    None
}

pub fn create_animation_from_effect(
    it: &mut Interp,
    st: &Rc<RefCell<DomState>>,
    effect: Value,
    idle: bool,
    timeline_arg: Value,
) -> Result<Value, JsError> {
    let target = match it.get_member(effect.clone(), "_target") {
        Ok(v) => v,
        Err(_) => return Ok(Value::Null),
    };
    if target.is_nullish() || target.is_undefined() {
        return Ok(Value::Null);
    }
    let node = match crate::bindings::node_of(it, &target) {
        Ok(n) => n,
        Err(_) => return Ok(Value::Null),
    };
    let keyframes = it
        .get_member(effect.clone(), "_keyframes")
        .unwrap_or(Value::Undefined);
    let timing_val = it
        .get_member(effect.clone(), "_timing")
        .unwrap_or(Value::Undefined);
    let steps = parse_script_keyframes(it, &keyframes)?;
    let composite = it
        .get_member(effect.clone(), "_composite")
        .ok()
        .and_then(|v| v.as_str().and_then(CompositeOperation::parse))
        .or_else(|| {
            it.get_member(effect.clone(), "composite")
                .ok()
                .and_then(|v| v.as_str().and_then(CompositeOperation::parse))
        })
        .unwrap_or(CompositeOperation::Replace);
    let mut timing = default_timing();
    apply_timing_value(it, &timing_val, &mut timing, true)?;
    let mut timeline_val = timeline_arg;
    if timeline_val.is_nullish() || timeline_val.is_undefined() {
        timeline_val = it
            .get_member(effect.clone(), "_timelineOption")
            .unwrap_or(Value::Undefined);
    }
    let timeline = parse_script_timeline(it, &timeline_val);
    let has_timeline = timeline.is_some();
    let now = Instant::now();
    let id = {
        let mut s = st.borrow_mut();
        let id = s
            .styles
            .create_script_animation(node, steps, timing, idle, timeline, composite, now);
        s.waapi_effects.insert((0, id), effect.clone());
        s.mark_style_dirty(node);
        id
    };
    if has_timeline {
        let vp = st.borrow().viewport;
        crate::page::update_timeline_env_from_state(st, vp);
    }
    let info = {
        let s = st.borrow();
        s.styles.waapi_info(WaapiKind::Animation, id, Instant::now())
    };
    let Some(info) = info else {
        return Ok(Value::Null);
    };
    let anim = animation_object(it, st, &info);
    let _ = it.set_member(effect, "_animation", anim.clone());
    Ok(anim)
}

pub fn element_animate(
    it: &mut Interp,
    st: &Rc<RefCell<DomState>>,
    node: NodeId,
    args: Vec<Value>,
) -> Result<Value, JsError> {
    let target = wrap(it, st, node);
    let keyframes = arg(&args, 0);
    let options = arg(&args, 1);
    let ctor = match it.get_global("KeyframeEffect") {
        Some(c) => c,
        None => return Ok(Value::Null),
    };
    let effect = it.construct(&ctor, vec![target, keyframes, options])?;
    let anim = create_animation_from_effect(it, st, effect.clone(), false, Value::Undefined)?;
    if anim.is_object() {
        Ok(anim)
    } else {
        let obj = it.object();
        if let Some(o) = obj.as_object().cloned() {
            if let Some(ctor) = it.get_global("Animation") {
                if let Ok(Value::Object(proto)) = it.get_member(ctor, "prototype") {
                    o.borrow_mut().proto = Some(proto);
                }
            }
            define(&o, "effect", effect);
            define(&o, "playState", Value::string("idle"));
            define(&o, "currentTime", Value::Null);
            define(&o, "startTime", Value::Null);
            for name in ["play", "pause", "cancel", "finish", "reverse", "persist"] {
                define(&o, name, it.native(name, 0, |_, _, _| Ok(Value::Undefined)));
            }
        }
        Ok(obj)
    }
}

/// Installs native helpers used by the prelude's Animation constructor.
pub fn install(it: &mut Interp, state: &Rc<RefCell<DomState>>) {
    let st = state.clone();
    let create = it.native("__veyraCreateAnimation", 2, move |it, _, args| {
        let effect = arg(&args, 0);
        let timeline = arg(&args, 1);
        create_animation_from_effect(it, &st, effect, true, timeline)
    });
    define_with(
        &it.global.clone(),
        "__veyraCreateAnimation",
        create,
        true,
        false,
        true,
    );
}
