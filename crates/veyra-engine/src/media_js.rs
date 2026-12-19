//! Page-facing JavaScript bindings for media elements and MSE.
//!
//! Element properties and methods go on the `HTMLMediaElement` and
//! `HTMLVideoElement` prototypes. The MSE objects themselves are small
//! JavaScript classes in the prelude; this module exposes the native bridge
//! functions they call (`__veyraMse*`, `__veyraSb*`).

use std::cell::RefCell;
use std::rc::Rc;

use veyra_dom::NodeId;
use veyra_js::value::{define, define_accessor};
use veyra_js::{Interp, JsError, ObjRef, Value};
use veyra_media::supported_mime;

use crate::bindings::{arg, node_of};
use crate::media_api::{MediaHub, merge_ranges};
use crate::state::DomState;

fn dom_error(it: &Interp, name: &str, message: &str) -> Value {
    let e = it.make_error("Error", message);
    if let Some(o) = e.as_object() {
        define(o, "name", Value::string(name));
    }
    e
}

fn time_ranges_value(it: &mut Interp, ranges: Vec<(f64, f64)>) -> Value {
    let obj = it.object();
    if let Some(o) = obj.as_object().cloned() {
        define(&o, "length", Value::Number(ranges.len() as f64));
        let r = ranges.clone();
        define(
            &o,
            "start",
            it.native("start", 1, move |it, _, args| {
                let i = it.to_number_value(&arg(&args, 0)).unwrap_or(-1.0) as i64;
                if i < 0 || i as usize >= r.len() {
                    return Err(JsError::throw(it.make_error("RangeError", "Index out of range")));
                }
                Ok(Value::Number(r[i as usize].0))
            }),
        );
        define(
            &o,
            "end",
            it.native("end", 1, move |it, _, args| {
                let i = it.to_number_value(&arg(&args, 0)).unwrap_or(-1.0) as i64;
                if i < 0 || i as usize >= ranges.len() {
                    return Err(JsError::throw(it.make_error("RangeError", "Index out of range")));
                }
                Ok(Value::Number(ranges[i as usize].1))
            }),
        );
    }
    obj
}

fn ranges_to_value(it: &mut Interp, r: &[(f64, f64)]) -> Value {
    let mut flat = Vec::with_capacity(r.len() * 2);
    for &(s, e) in r {
        flat.push(Value::Number(s));
        flat.push(Value::Number(e));
    }
    it.array_from(flat)
}

pub fn doc_media_src(s: &DomState, n: NodeId) -> String {
    let mut raw = s.doc.attr(n, "src").unwrap_or("").to_string();
    if raw.is_empty() {
        for c in s.doc.children(n).iter().copied() {
            if s.doc.tag_name(c) == "source" {
                if let Some(src) = s.doc.attr(c, "src") {
                    if !src.is_empty() {
                        raw = src.to_string();
                        break;
                    }
                }
            }
        }
    }
    if raw.is_empty() {
        String::new()
    } else {
        s.resolve(&raw).to_string()
    }
}

fn acc_get<F>(it: &mut Interp, proto: &ObjRef, name: &str, state: &Rc<RefCell<DomState>>, f: F)
where
    F: Fn(&mut Interp, &mut MediaHub, NodeId, bool) -> Result<Value, JsError> + 'static,
{
    let st = state.clone();
    let g = it.native(&format!("get {name}"), 0, move |it, this, _| {
        let n = node_of(it, &this)?;
        let mut s = st.borrow_mut();
        let video = s.doc.tag_name(n) == "video";
        let DomState { media, .. } = &mut *s;
        f(it, media, n, video)
    });
    define_accessor(proto, name, Some(g), None, true);
}

fn acc_set<F>(it: &mut Interp, proto: &ObjRef, name: &str, state: &Rc<RefCell<DomState>>, f: F)
where
    F: Fn(&mut Interp, &mut MediaHub, NodeId, bool, Value) -> Result<(), JsError> + 'static,
{
    let st = state.clone();
    let sfn = it.native(&format!("set {name}"), 1, move |it, this, args| {
        let n = node_of(it, &this)?;
        let v = arg(&args, 0);
        let mut s = st.borrow_mut();
        let video = s.doc.tag_name(n) == "video";
        let DomState { media, .. } = &mut *s;
        f(it, media, n, video, v)?;
        Ok(Value::Undefined)
    });
    define_accessor(proto, name, None, Some(sfn), true);
}

fn acc_getset<F, S>(
    it: &mut Interp,
    proto: &ObjRef,
    name: &str,
    state: &Rc<RefCell<DomState>>,
    get: F,
    set: S,
) where
    F: Fn(&mut Interp, &mut MediaHub, NodeId, bool) -> Result<Value, JsError> + 'static,
    S: Fn(&mut Interp, &mut MediaHub, NodeId, bool, Value) -> Result<(), JsError> + 'static,
{
    let st = state.clone();
    let g = it.native(&format!("get {name}"), 0, move |it, this, _| {
        let n = node_of(it, &this)?;
        let mut s = st.borrow_mut();
        let video = s.doc.tag_name(n) == "video";
        let DomState { media, .. } = &mut *s;
        get(it, media, n, video)
    });
    let st = state.clone();
    let sfn = it.native(&format!("set {name}"), 1, move |it, this, args| {
        let n = node_of(it, &this)?;
        let v = arg(&args, 0);
        let mut s = st.borrow_mut();
        let video = s.doc.tag_name(n) == "video";
        let DomState { media, .. } = &mut *s;
        set(it, media, n, video, v)?;
        Ok(Value::Undefined)
    });
    define_accessor(proto, name, Some(g), Some(sfn), true);
}

fn push_method<F>(
    it: &mut Interp,
    proto: &ObjRef,
    name: &str,
    len: usize,
    state: &Rc<RefCell<DomState>>,
    f: F,
) where
    F: Fn(&mut Interp, &Rc<RefCell<DomState>>, NodeId, bool, Vec<Value>) -> Result<Value, JsError> + 'static,
{
    let st = state.clone();
    let fun = it.native(name, len, move |it, this, args| {
        let n = node_of(it, &this)?;
        let video = st.borrow().doc.tag_name(n) == "video";
        f(it, &st, n, video, args)
    });
    define(proto, name, fun);
}

pub fn install(it: &mut Interp, state: &Rc<RefCell<DomState>>) {
    install_element_props(it, state);
    install_mse_bridge(it, state);
}

fn install_element_props(it: &mut Interp, state: &Rc<RefCell<DomState>>) {
    let (me, vi) = {
        let s = state.borrow();
        (
            s.interface_protos.get("HTMLMediaElement").and_then(|v| v.as_object().cloned()),
            s.interface_protos.get("HTMLVideoElement").and_then(|v| v.as_object().cloned()),
        )
    };
    let Some(me) = me else { return };

    acc_get(it, &me, "readyState", state, |_, hub, n, video| {
        Ok(Value::Number(hub.element(n, video).ready_state as f64))
    });
    acc_get(it, &me, "networkState", state, |_, hub, n, video| {
        Ok(Value::Number(hub.element(n, video).network_state as f64))
    });
    acc_get(it, &me, "currentSrc", state, |_, hub, n, video| {
        Ok(Value::string(hub.element(n, video).src.clone()))
    });
    acc_get(it, &me, "duration", state, |_, hub, n, video| {
        let el = hub.element(n, video);
        let mut d = el.duration;
        if !d.is_finite() {
            if let Some(ms) = el.mse_id.and_then(|id| hub.mse.get(&id)) {
                d = ms.duration;
            }
        }
        Ok(Value::Number(d))
    });
    acc_getset(
        it,
        &me,
        "currentTime",
        state,
        |_, hub, n, video| Ok(Value::Number(hub.element(n, video).current_time)),
        |it, hub, n, _, v| {
            let t = it.to_number_value(&v).unwrap_or(0.0);
            if t.is_finite() {
                hub.seek(n, t);
            }
            Ok(())
        },
    );
    acc_get(it, &me, "paused", state, |_, hub, n, video| {
        Ok(Value::Bool(hub.element(n, video).paused))
    });
    acc_get(it, &me, "ended", state, |_, hub, n, video| {
        Ok(Value::Bool(hub.element(n, video).ended))
    });
    acc_get(it, &me, "seeking", state, |_, hub, n, video| {
        Ok(Value::Bool(hub.element(n, video).seeking))
    });
    acc_getset(
        it,
        &me,
        "muted",
        state,
        |_, hub, n, video| Ok(Value::Bool(hub.element(n, video).muted)),
        |_, hub, n, video, v| {
            hub.element(n, video).muted = v.truthy();
            Ok(())
        },
    );
    acc_getset(
        it,
        &me,
        "volume",
        state,
        |_, hub, n, video| Ok(Value::Number(hub.element(n, video).volume)),
        |it, hub, n, video, v| {
            let vol = it.to_number_value(&v).unwrap_or(1.0);
            hub.element(n, video).volume = vol.clamp(0.0, 1.0);
            Ok(())
        },
    );
    acc_getset(
        it,
        &me,
        "playbackRate",
        state,
        |_, hub, n, video| Ok(Value::Number(hub.element(n, video).playback_rate)),
        |it, hub, n, video, v| {
            let r = it.to_number_value(&v).unwrap_or(1.0);
            if r.is_finite() {
                hub.element(n, video).playback_rate = r.clamp(0.0, 16.0);
            }
            Ok(())
        },
    );
    acc_getset(
        it,
        &me,
        "defaultPlaybackRate",
        state,
        |_, hub, n, video| Ok(Value::Number(hub.element(n, video).default_playback_rate)),
        |it, hub, n, video, v| {
            let r = it.to_number_value(&v).unwrap_or(1.0);
            if r.is_finite() {
                hub.element(n, video).default_playback_rate = r.clamp(0.0, 16.0);
            }
            Ok(())
        },
    );
    acc_get(it, &me, "buffered", state, |it, hub, n, video| {
        let mut r = hub.element(n, video).buffered.clone();
        merge_ranges(&mut r);
        Ok(time_ranges_value(it, r))
    });
    acc_get(it, &me, "played", state, |it, hub, n, video| {
        let t = hub.element(n, video).current_time;
        let r = if t > 0.0 { vec![(0.0, t)] } else { Vec::new() };
        Ok(time_ranges_value(it, r))
    });
    acc_get(it, &me, "seekable", state, |it, hub, n, video| {
        let d = hub.element(n, video).duration;
        let r = if d.is_finite() && d > 0.0 { vec![(0.0, d)] } else { Vec::new() };
        Ok(time_ranges_value(it, r))
    });
    acc_get(it, &me, "error", state, |it, hub, n, video| {
        let el = hub.element(n, video);
        Ok(match &el.error {
            None => Value::Null,
            Some((code, msg)) => {
                let o = it.object();
                if let Some(obj) = o.as_object() {
                    define(obj, "code", Value::Number(*code as f64));
                    define(obj, "message", Value::string(msg.clone()));
                }
                o
            }
        })
    });

    // src reflects the attribute and starts a load when set.
    {
        let st = state.clone();
        let g = it.native("get src", 0, move |it, this, _| {
            let n = node_of(it, &this)?;
            let s = st.borrow();
            Ok(Value::string(doc_media_src(&s, n)))
        });
        let st = state.clone();
        let sfn = it.native("set src", 1, move |it, this, args| {
            let n = node_of(it, &this)?;
            let v = it.to_string(&arg(&args, 0))?;
            crate::bindings::set_attribute(&st, n, "src", &v);
            let (is_video, resolved) = {
                let s = st.borrow();
                (s.doc.tag_name(n) == "video", doc_media_src(&s, n))
            };
            st.borrow_mut().media.load(n, is_video, resolved);
            Ok(Value::Undefined)
        });
        define_accessor(&me, "src", Some(g), Some(sfn), true);
    }

    push_method(it, &me, "load", 0, state, |_, st, n, is_video, _| {
        let resolved = {
            let s = st.borrow();
            doc_media_src(&s, n)
        };
        st.borrow_mut().media.load(n, is_video, resolved);
        Ok(Value::Undefined)
    });
    push_method(it, &me, "play", 0, state, |it, st, n, is_video, _| {
        let (p, d) = it.new_promise();
        let result = {
            let mut s = st.borrow_mut();
            {
                let DomState { media, doc, base, mutation_seq, .. } = &mut *s;
                media.sync_from_doc(doc, base, *mutation_seq);
            }
            let r = s.media.play(n, is_video);
            if r.is_ok() {
                if let Some(el) = s.media.element_if(n) {
                    el.pending_play.push_back(d.clone());
                }
            }
            r
        };
        if let Err((name, msg)) = result {
            let e = dom_error(it, name, &msg);
            it.reject_promise(&d, e);
        }
        Ok(p)
    });
    push_method(it, &me, "pause", 0, state, |_, st, n, _, _| {
        st.borrow_mut().media.pause(n);
        Ok(Value::Undefined)
    });
    push_method(it, &me, "fastSeek", 1, state, |it, st, n, _, args| {
        let t = it.to_number_value(&arg(&args, 0)).unwrap_or(0.0);
        st.borrow_mut().media.seek(n, t);
        Ok(Value::Undefined)
    });
    push_method(it, &me, "canPlayType", 1, state, |it, _, _, _, args| {
        let ty = it.to_string(&arg(&args, 0))?.to_ascii_lowercase();
        let ans = if supported_mime(&ty) {
            if ty.contains("codecs=") { "probably" } else { "maybe" }
        } else if ty.starts_with("video/mp4") || ty.starts_with("audio/mp4") {
            "maybe"
        } else {
            ""
        };
        crate::media_api::trace(format!("video.canPlayType({ty:?}) -> {ans:?}"));
        Ok(Value::string(ans))
    });

    // videoWidth/videoHeight live on HTMLVideoElement in the spec, but the
    // element wrappers resolve through HTMLMediaElement here, so both carry
    // the accessors; audio elements read 0.
    acc_get(it, &me, "videoWidth", state, |_, hub, n, _| {
        Ok(Value::Number(hub.element(n, true).video_width as f64))
    });
    acc_get(it, &me, "videoHeight", state, |_, hub, n, _| {
        Ok(Value::Number(hub.element(n, true).video_height as f64))
    });
    if let Some(vi) = vi {
        acc_get(it, &vi, "videoWidth", state, |_, hub, n, _| {
            Ok(Value::Number(hub.element(n, true).video_width as f64))
        });
        acc_get(it, &vi, "videoHeight", state, |_, hub, n, _| {
            Ok(Value::Number(hub.element(n, true).video_height as f64))
        });
    }
}

fn install_mse_bridge(it: &mut Interp, state: &Rc<RefCell<DomState>>) {
    let st = state.clone();
    it.set_global(
        "__veyraMseCreate",
        it.native("__veyraMseCreate", 0, move |_, _, _| {
            Ok(Value::Number(st.borrow_mut().media.mse_create() as f64))
        }),
    );
    let st = state.clone();
    it.set_global(
        "__veyraMseUrl",
        it.native("__veyraMseUrl", 2, move |it, _, args| {
            let id = it.to_number_value(&arg(&args, 0)).unwrap_or(0.0) as u64;
            let url = it.to_string(&arg(&args, 1))?;
            st.borrow_mut().media.mse_register_url(id, &url);
            Ok(Value::Undefined)
        }),
    );
    let st = state.clone();
    it.set_global(
        "__veyraMseAddSourceBuffer",
        it.native("__veyraMseAddSourceBuffer", 2, move |it, _, args| {
            let id = it.to_number_value(&arg(&args, 0)).unwrap_or(0.0) as u64;
            let mime = it.to_string(&arg(&args, 1))?;
            let mut s = st.borrow_mut();
            match s.media.mse_add_source_buffer(id, &mime) {
                Ok(sb) => Ok(Value::Number(sb as f64)),
                Err((name, msg)) => Err(JsError::throw(dom_error(it, name, &msg))),
            }
        }),
    );
    let st = state.clone();
    it.set_global(
        "__veyraMseState",
        it.native("__veyraMseState", 1, move |it, _, args| {
            let id = it.to_number_value(&arg(&args, 0)).unwrap_or(0.0) as u64;
            let s = st.borrow();
            let rs = s.media.mse.get(&id).map(|m| m.ready_state).unwrap_or("closed");
            Ok(Value::string(rs))
        }),
    );
    let st = state.clone();
    it.set_global(
        "__veyraMseGetDuration",
        it.native("__veyraMseGetDuration", 1, move |it, _, args| {
            let id = it.to_number_value(&arg(&args, 0)).unwrap_or(0.0) as u64;
            let s = st.borrow();
            Ok(Value::Number(s.media.mse.get(&id).map(|m| m.duration).unwrap_or(f64::NAN)))
        }),
    );
    let st = state.clone();
    it.set_global(
        "__veyraMseSetDuration",
        it.native("__veyraMseSetDuration", 2, move |it, _, args| {
            let id = it.to_number_value(&arg(&args, 0)).unwrap_or(0.0) as u64;
            let d = it.to_number_value(&arg(&args, 1)).unwrap_or(f64::NAN);
            let mut s = st.borrow_mut();
            if let Some(ms) = s.media.mse.get_mut(&id) {
                ms.duration = d;
                if let Some(node) = ms.attached_to {
                    if let Some(el) = s.media.element_if(node) {
                        if d.is_finite() && d >= 0.0 {
                            el.duration = d;
                        }
                    }
                }
            }
            Ok(Value::Undefined)
        }),
    );
    let st = state.clone();
    it.set_global(
        "__veyraMseEndOfStream",
        it.native("__veyraMseEndOfStream", 2, move |it, _, args| {
            let id = it.to_number_value(&arg(&args, 0)).unwrap_or(0.0) as u64;
            let err = arg(&args, 1).as_str().unwrap_or("").to_string();
            let mut s = st.borrow_mut();
            match s.media.ms_end_of_stream(id, &err) {
                Ok(()) => Ok(Value::Undefined),
                Err((name, msg)) => Err(JsError::throw(dom_error(it, name, &msg))),
            }
        }),
    );
    let st = state.clone();
    it.set_global(
        "__veyraMseBuffered",
        it.native("__veyraMseBuffered", 1, move |it, _, args| {
            let id = it.to_number_value(&arg(&args, 0)).unwrap_or(0.0) as u64;
            let mut s = st.borrow_mut();
            let mut all = Vec::new();
            if let Some(ms) = s.media.mse.get(&id) {
                for sb in &ms.sbs {
                    if let Some(sb) = s.media.sbs.get(sb) {
                        all.extend(sb.buffered.iter().copied());
                    }
                }
            }
            merge_ranges(&mut all);
            Ok(ranges_to_value(it, &all))
        }),
    );
    for (name, op) in [
        ("__veyraSbUpdating", 0u8),
        ("__veyraSbBuffered", 1),
        ("__veyraSbAbort", 2),
        ("__veyraSbRemove", 3),
        ("__veyraSbChangeType", 4),
        ("__veyraSbGetMode", 5),
        ("__veyraSbSetMode", 6),
        ("__veyraSbGetTimestampOffset", 7),
        ("__veyraSbSetTimestampOffset", 8),
        ("__veyraSbGetAppendWindowStart", 9),
        ("__veyraSbSetAppendWindowStart", 10),
        ("__veyraSbGetAppendWindowEnd", 11),
        ("__veyraSbSetAppendWindowEnd", 12),
    ] {
        let st = state.clone();
        let len = match op {
            3 | 4 => 3,
            6 | 8 | 10 | 12 => 2,
            _ => 1,
        };
        it.set_global(
            name,
            it.native(name, len, move |it, _, args| {
                let sb_id = it.to_number_value(&arg(&args, 0)).unwrap_or(0.0) as u64;
                let mut s = st.borrow_mut();
                let media = &mut s.media;
                match op {
                    0 => Ok(Value::Bool(media.sbs.get(&sb_id).map(|b| b.updating).unwrap_or(false))),
                    1 => {
                        let r = media.sbs.get(&sb_id).map(|b| b.buffered.clone()).unwrap_or_default();
                        Ok(ranges_to_value(it, &r))
                    }
                    2 => {
                        media.sb_abort(sb_id);
                        Ok(Value::Undefined)
                    }
                    3 => {
                        let a = it.to_number_value(&arg(&args, 1)).unwrap_or(0.0);
                        let b = it.to_number_value(&arg(&args, 2)).unwrap_or(0.0);
                        media.sb_remove(sb_id, a, b);
                        Ok(Value::Undefined)
                    }
                    4 => {
                        let mime = it.to_string(&arg(&args, 1))?;
                        match media.sb_change_type(sb_id, &mime) {
                            Ok(()) => Ok(Value::Undefined),
                            Err((n2, msg)) => Err(JsError::throw(dom_error(it, n2, &msg))),
                        }
                    }
                    5 => Ok(Value::string(
                        media.sbs.get(&sb_id).map(|b| b.mode.clone()).unwrap_or_else(|| "segments".into()),
                    )),
                    6 => {
                        let mode = it.to_string(&arg(&args, 1))?;
                        if mode == "segments" || mode == "sequence" {
                            if let Some(sb) = media.sbs.get_mut(&sb_id) {
                                sb.mode = mode;
                            }
                        } else {
                            return Err(JsError::throw(it.make_error("TypeError", "Invalid mode")));
                        }
                        Ok(Value::Undefined)
                    }
                    7 => Ok(Value::Number(
                        media.sbs.get(&sb_id).map(|b| b.timestamp_offset).unwrap_or(0.0),
                    )),
                    8 => {
                        let v = it.to_number_value(&arg(&args, 1)).unwrap_or(0.0);
                        if let Some(sb) = media.sbs.get_mut(&sb_id) {
                            sb.timestamp_offset = if v.is_finite() { v } else { 0.0 };
                        }
                        Ok(Value::Undefined)
                    }
                    9 => Ok(Value::Number(
                        media.sbs.get(&sb_id).map(|b| b.append_window_start).unwrap_or(0.0),
                    )),
                    10 => {
                        let v = it.to_number_value(&arg(&args, 1)).unwrap_or(0.0);
                        if let Some(sb) = media.sbs.get_mut(&sb_id) {
                            sb.append_window_start = v.max(0.0);
                        }
                        Ok(Value::Undefined)
                    }
                    11 => Ok(Value::Number(
                        media.sbs.get(&sb_id).map(|b| b.append_window_end).unwrap_or(f64::INFINITY),
                    )),
                    12 => {
                        let v = it.to_number_value(&arg(&args, 1)).unwrap_or(f64::INFINITY);
                        if let Some(sb) = media.sbs.get_mut(&sb_id) {
                            sb.append_window_end = v.max(0.0);
                        }
                        Ok(Value::Undefined)
                    }
                    _ => Ok(Value::Undefined),
                }
            }),
        );
    }
    let st = state.clone();
    it.set_global(
        "__veyraSbAppend",
        it.native("__veyraSbAppend", 2, move |it, _, args| {
            let sb_id = it.to_number_value(&arg(&args, 0)).unwrap_or(0.0) as u64;
            let bytes = match it.request_body_bytes(&arg(&args, 1)) {
                Ok(b) => b,
                Err(_) => return Err(JsError::type_error("appendBuffer requires an ArrayBuffer or ArrayBufferView")),
            };
            let mut s = st.borrow_mut();
            match s.media.sb_append(sb_id, &bytes) {
                Ok(()) => Ok(Value::Undefined),
                Err((name, msg)) => Err(JsError::throw(dom_error(it, name, &msg))),
            }
        }),
    );
    let st = state.clone();
    it.set_global(
        "__veyraMseTakeEvents",
        it.native("__veyraMseTakeEvents", 0, move |it, _, _| {
            let events = st.borrow_mut().media.take_mse_events();
            Ok(it.array_from(events.into_iter().map(Value::string).collect()))
        }),
    );
    it.set_global(
        "__veyraMseSupported",
        it.native("__veyraMseSupported", 1, move |it, _, args| {
            let mime = it.to_string(&arg(&args, 0))?;
            let ok = supported_mime(&mime);
            crate::media_api::trace(format!("MediaSource.isTypeSupported({mime:?}) -> {ok}"));
            Ok(Value::Bool(ok))
        }),
    );
}
