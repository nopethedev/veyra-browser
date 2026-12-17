//! Native bridge functions used by the prelude's `EventSource` class.

use veyra_js::host::EsEvent;
use veyra_js::value::define;
use veyra_js::{Interp, JsError, Value};

pub fn install(it: &mut Interp) {
    it.set_global(
        "__veyraEsOpen",
        it.native("__veyraEsOpen", 2, |it, _, args| {
            let url = args
                .first()
                .map(|v| it.to_string(v))
                .transpose()?
                .unwrap_or_default();
            let with_credentials = args.get(1).map(|v| v.truthy()).unwrap_or(false);
            match it.host.es_open(&url, with_credentials) {
                Ok(id) => Ok(Value::Number(id as f64)),
                Err(e) => Err(throw_dom(it, "SyntaxError", &e)),
            }
        }),
    );

    it.set_global(
        "__veyraEsClose",
        it.native("__veyraEsClose", 1, |it, _, args| {
            let id = arg_id(&args);
            it.host.es_close(id);
            Ok(Value::Undefined)
        }),
    );

    it.set_global(
        "__veyraEsPoll",
        it.native("__veyraEsPoll", 0, |it, _, _| {
            let events = it.host.es_poll();
            let mut values = Vec::with_capacity(events.len());
            for ev in events {
                let obj = it.object();
                if let Some(o) = obj.as_object() {
                    match ev {
                        EsEvent::Open { id } => {
                            define(o, "id", Value::Number(id as f64));
                            define(o, "type", Value::string("open"));
                        }
                        EsEvent::Message {
                            id,
                            event,
                            data,
                            last_event_id,
                            origin,
                        } => {
                            define(o, "id", Value::Number(id as f64));
                            define(o, "type", Value::string("message"));
                            define(o, "event", Value::string(event));
                            define(o, "data", Value::string(data));
                            define(o, "lastEventId", Value::string(last_event_id));
                            define(o, "origin", Value::string(origin));
                        }
                        EsEvent::Error { id, message, fatal } => {
                            define(o, "id", Value::Number(id as f64));
                            define(o, "type", Value::string("error"));
                            define(o, "message", Value::string(message));
                            define(o, "fatal", Value::Bool(fatal));
                        }
                    }
                }
                values.push(obj);
            }
            Ok(it.array_from(values))
        }),
    );
}

fn arg_id(args: &[Value]) -> u64 {
    args.first()
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| v as u64)
        .unwrap_or(0)
}

fn throw_dom(it: &mut Interp, name: &'static str, message: &str) -> JsError {
    if let Some(ctor) = it.get_global("DOMException") {
        if ctor.is_callable() {
            if let Ok(v) = it.construct(
                &ctor,
                vec![Value::string(message), Value::string(name)],
            ) {
                return JsError::throw(v);
            }
        }
    }
    match name {
        "SyntaxError" => JsError::syntax_error(message),
        "RangeError" => JsError::range_error(message),
        _ => JsError::type_error(message),
    }
}
