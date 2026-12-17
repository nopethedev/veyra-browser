//! Native bridge functions used by the prelude's `WebSocket` class.

use veyra_js::host::WsEvent;
use veyra_js::value::{array_values, define};
use veyra_js::{Interp, JsError, Value};

pub fn install(it: &mut Interp) {
    it.set_global(
        "__veyraWsOpen",
        it.native("__veyraWsOpen", 2, |it, _, args| {
            let url = args
                .first()
                .map(|v| it.to_string(v))
                .transpose()?
                .unwrap_or_default();
            let pv = args.get(1).cloned().unwrap_or(Value::Undefined);
            let mut protocols = Vec::new();
            if let Some(items) = array_values(&pv) {
                for item in items {
                    protocols.push(it.to_string(&item)?);
                }
            }
            match it.host.ws_open(&url, &protocols) {
                Ok(id) => Ok(Value::Number(id as f64)),
                Err(e) => Err(throw_dom(it, "SyntaxError", &e)),
            }
        }),
    );

    it.set_global(
        "__veyraWsSendText",
        it.native("__veyraWsSendText", 2, |it, _, args| {
            let id = arg_id(&args);
            let text = args
                .get(1)
                .map(|v| it.to_string(v))
                .transpose()?
                .unwrap_or_default();
            let ok = it.host.ws_send(id, false, text.as_bytes()).is_ok();
            Ok(Value::Bool(ok))
        }),
    );

    it.set_global(
        "__veyraWsSendBinary",
        it.native("__veyraWsSendBinary", 2, |it, _, args| {
            let id = arg_id(&args);
            let data = args.get(1).cloned().unwrap_or(Value::Undefined);
            let bytes = it.request_body_bytes(&data)?;
            let ok = it.host.ws_send(id, true, &bytes).is_ok();
            Ok(Value::Bool(ok))
        }),
    );

    it.set_global(
        "__veyraWsClose",
        it.native("__veyraWsClose", 4, |it, _, args| {
            let id = arg_id(&args);
            let has_code = args.get(1).map(|v| v.truthy()).unwrap_or(false);
            let code = args
                .get(2)
                .and_then(|v| v.as_f64())
                .map(|v| v as u16);
            let reason = args
                .get(3)
                .map(|v| it.to_string(v))
                .transpose()?
                .unwrap_or_default();
            it.host.ws_close(id, if has_code { code } else { None }, &reason);
            Ok(Value::Undefined)
        }),
    );

    it.set_global(
        "__veyraWsBuffered",
        it.native("__veyraWsBuffered", 1, |it, _, args| {
            let id = arg_id(&args);
            Ok(Value::Number(it.host.ws_buffered(id) as f64))
        }),
    );

    it.set_global(
        "__veyraWsPoll",
        it.native("__veyraWsPoll", 0, |it, _, _| {
            let events = it.host.ws_poll();
            let mut values = Vec::with_capacity(events.len());
            for ev in events {
                let obj = it.object();
                if let Some(o) = obj.as_object() {
                    match ev {
                        WsEvent::Open {
                            id,
                            protocol,
                            extensions,
                        } => {
                            define(o, "id", Value::Number(id as f64));
                            define(o, "type", Value::string("open"));
                            define(o, "protocol", Value::string(protocol));
                            define(o, "extensions", Value::string(extensions));
                        }
                        WsEvent::Text { id, text } => {
                            define(o, "id", Value::Number(id as f64));
                            define(o, "type", Value::string("message"));
                            define(o, "binary", Value::Bool(false));
                            define(o, "data", Value::string(text));
                        }
                        WsEvent::Binary { id, data } => {
                            define(o, "id", Value::Number(id as f64));
                            define(o, "type", Value::string("message"));
                            define(o, "binary", Value::Bool(true));
                            let (buffer, _) = veyra_js::typed::new_buffer(it, data);
                            define(o, "data", Value::Object(buffer));
                        }
                        WsEvent::Error { id, message } => {
                            define(o, "id", Value::Number(id as f64));
                            define(o, "type", Value::string("error"));
                            define(o, "message", Value::string(message));
                        }
                        WsEvent::Close {
                            id,
                            code,
                            reason,
                            was_clean,
                        } => {
                            define(o, "id", Value::Number(id as f64));
                            define(o, "type", Value::string("close"));
                            define(o, "code", Value::Number(code as f64));
                            define(o, "reason", Value::string(reason));
                            define(o, "wasClean", Value::Bool(was_clean));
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
