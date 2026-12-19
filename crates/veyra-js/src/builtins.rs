//! Built-in objects and functions of the Veyra JavaScript engine.

use std::cell::RefCell;
use std::rc::Rc;

use crate::runtime::Interp;
use crate::value::*;
use unicode_normalization::UnicodeNormalization;


/// A protocol-level iterator: `next()` plus `Symbol.iterator` returning itself.
fn make_iterator(it: &mut Interp, values: Vec<Value>) -> Value {
    let obj = it.object();
    let Some(o) = obj.as_object().cloned() else { return obj };
    let cursor = Rc::new(RefCell::new(0usize));
    let items = Rc::new(values);
    let next = it.native("next", 0, {
        let cursor = cursor.clone();
        let items = items.clone();
        move |it, _, _| {
            let i = *cursor.borrow();
            let result = it.object();
            if let Some(ro) = result.as_object() {
                if i < items.len() {
                    define(ro, "value", items[i].clone());
                    define(ro, "done", Value::Bool(false));
                } else {
                    define(ro, "value", Value::Undefined);
                    define(ro, "done", Value::Bool(true));
                }
            }
            *cursor.borrow_mut() = i + 1;
            Ok(result)
        }
    });
    define(&o, "next", next);
    let self_iter = it.native("@@iterator", 0, |_, this, _| Ok(this));
    define(&o, "@@symbol:Symbol.iterator", self_iter);
    obj
}

pub fn install(it: &mut Interp) {
    install_eval(it);
    let object_proto = it.intrinsics.object_proto.clone();
    let function_proto = it.intrinsics.function_proto.clone();
    let array_proto = it.intrinsics.array_proto.clone();
    let string_proto = it.intrinsics.string_proto.clone();
    let number_proto = it.intrinsics.number_proto.clone();
    let boolean_proto = it.intrinsics.boolean_proto.clone();
    let error_proto = it.intrinsics.error_proto.clone();
    let type_error_proto = it.intrinsics.type_error_proto.clone();
    let range_error_proto = it.intrinsics.range_error_proto.clone();
    let syntax_error_proto = it.intrinsics.syntax_error_proto.clone();
    let reference_error_proto = it.intrinsics.reference_error_proto.clone();
    let date_proto = it.intrinsics.date_proto.clone();
    let regexp_proto = it.intrinsics.regexp_proto.clone();
    let map_proto = it.intrinsics.map_proto.clone();
    let set_proto = it.intrinsics.set_proto.clone();
    let promise_proto = it.intrinsics.promise_proto.clone();

    macro_rules! method {
        ($obj:expr, $name:expr, $len:expr, $f:expr) => {{
            let f = it.native($name, $len, $f);
            define(&$obj, $name, f);
        }};
    }
    macro_rules! getter {
        ($obj:expr, $name:expr, $f:expr) => {{
            let f = it.native($name, 0, $f);
            define_accessor(&$obj, $name, Some(f), None, false);
        }};
    }

    // ------------------------------------------------------------------
    // Object
    // ------------------------------------------------------------------
    method!(object_proto, "toString", 0, |it, this, _| {
        // `Symbol.toStringTag` names the object when it is a string: typed
        // arrays, Map/Set subclasses, and webpack's module namespace objects
        // (`[object Module]`, which ES-module interop code tests for).
        if this.is_object() {
            let custom = it.get_member(this.clone(), "@@symbol:Symbol.toStringTag")?;
            if let Some(t) = custom.as_str() {
                return Ok(Value::string(format!("[object {t}]")));
            }
        }
        Ok(Value::string(format!("[object {}]", tag(&this))))
    });
    method!(object_proto, "toLocaleString", 0, |it, this, _| Ok(Value::string(it.to_string(&this)?)));
    method!(object_proto, "valueOf", 0, |_, this, _| Ok(this));
    let proto_get = it.native("get __proto__", 0, |_, this, _| {
        Ok(this
            .as_object()
            .and_then(|o| o.borrow().proto.clone())
            .map(Value::Object)
            .unwrap_or(Value::Null))
    });
    let proto_set = it.native("set __proto__", 1, |_, this, args| {
        if let Some(o) = this.as_object() {
            match arg(&args, 0) {
                Value::Null => set_object_proto(&o, None),
                Value::Object(proto) => set_object_proto(&o, Some(proto)),
                _ => {}
            }
        }
        Ok(Value::Undefined)
    });
    define_accessor(&object_proto, "__proto__", Some(proto_get), Some(proto_set), false);
    method!(object_proto, "hasOwnProperty", 1, |it, this, args| {
        let key = it.to_property_key(&arg(&args, 0))?;
        let obj = to_object(it, &this)?;
        if let Some(d) = it.proxy_own_descriptor(&obj, &key)? {
            return Ok(Value::Bool(d.is_object()));
        }
        Ok(Value::Bool(own_prop(&obj, &key).is_some()))
    });
    method!(object_proto, "propertyIsEnumerable", 1, |it, this, args| {
        let key = it.to_property_key(&arg(&args, 0))?;
        let obj = to_object(it, &this)?;
        let enumerable = own_prop(&obj, &key).map(|p| p.enumerable).unwrap_or(false);
        Ok(Value::Bool(enumerable))
    });
    method!(object_proto, "isPrototypeOf", 1, |_, this, args| {
        let proto = match this.as_object() {
            Some(p) => p.clone(),
            None => return Ok(Value::Bool(false)),
        };
        let mut cur = arg(&args, 0).as_object().and_then(|o| o.borrow().proto.clone());
        let mut depth = 0;
        while let Some(o) = cur {
            if Rc::ptr_eq(&o, &proto) {
                return Ok(Value::Bool(true));
            }
            cur = o.borrow().proto.clone();
            depth += 1;
            if depth > 200 {
                break;
            }
        }
        Ok(Value::Bool(false))
    });

    let object_ctor = it.native("Object", 1, |it, _, args| {
        match args.first() {
            None | Some(Value::Null) | Some(Value::Undefined) => Ok(it.object()),
            Some(Value::Object(_)) => Ok(args[0].clone()),
            Some(v) => Ok(Value::Object(to_object(it, v)?)),
        }
    });
    define(&object_proto, "constructor", object_ctor.clone());
    if let Some(o) = object_ctor.as_object() {
        define(o, "prototype", Value::Object(object_proto.clone()));
    }

    let object_ctor_ref = object_ctor.clone();
    macro_rules! object_static {
        ($name:expr, $len:expr, $f:expr) => {{
            let f = it.native($name, $len, $f);
            if let Some(o) = object_ctor_ref.as_object() {
                define(o, $name, f);
            }
        }};
    }
    object_static!("keys", 1, |it, _, args| {
        let keys = match arg(&args, 0).as_object() {
            Some(o) => it.enumerable_own_keys(o)?.into_iter().map(Value::string).collect(),
            None => Vec::new(),
        };
        Ok(it.array_from(keys))
    });
    object_static!("values", 1, |it, _, args| {
        let values = match arg(&args, 0).as_object() {
            Some(o) => it.enumerable_own_entries(o)?.into_iter().map(|(_, v)| v).collect(),
            None => Vec::new(),
        };
        Ok(it.array_from(values))
    });
    object_static!("entries", 1, |it, _, args| {
        let obj = arg(&args, 0);
        let mut out = Vec::new();
        if let Some(o) = obj.as_object() {
            for (k, v) in it.enumerable_own_entries(o)? {
                out.push(it.array_from(vec![Value::string(k), v]));
            }
        }
        Ok(it.array_from(out))
    });
    object_static!("assign", 2, |it, _, args| {
        let target = arg(&args, 0);
        let tobj = to_object(it, &target)?;
        for src in args.iter().skip(1) {
            if let Some(so) = src.as_object() {
                // Sources are read through [[Get]], so accessor properties
                // contribute their current value.
                // …and written through [[Set]]: setters run (`Object.assign(
                // el.style, { color })`) and a proxy target sees its `set` trap.
                for (k, v) in it.spread_values(so)? {
                    it.set_member(Value::Object(tobj.clone()), &k, v)?;
                }
            }
        }
        Ok(Value::Object(tobj))
    });
    object_static!("create", 2, |it, _, args| {
        let proto = match args.first() {
            Some(Value::Null) => None,
            Some(Value::Object(o)) => Some(o.clone()),
            // Bundler helper functions sometimes pass an undefined superclass
            // when transpiling mixins; treat it like a null prototype rather
            // than aborting the whole bundle.
            _ => None,
        };
        let obj = new_object(proto);
        if let Some(props) = args.get(1).and_then(|v| v.as_object()) {
            let names = own_keys(props);
            for name in names {
                let desc = it.get_member(Value::Object(props.clone()), &name)?;
                apply_descriptor(it, &obj, &name, &desc)?;
            }
        }
        Ok(Value::Object(obj))
    });
    object_static!("getPrototypeOf", 1, |it, _, args| {
        let obj = to_object(it, &arg(&args, 0))?;
        let p = obj.borrow().proto.clone();
        Ok(p.map(Value::Object).unwrap_or(Value::Null))
    });
    object_static!("setPrototypeOf", 2, |it, _, args| {
        let obj = to_object(it, &arg(&args, 0))?;
        let proto = match arg(&args, 1) {
            Value::Null => None,
            Value::Object(o) => Some(o),
            _ => return Err(JsError::type_error("prototype must be an object or null")),
        };
        set_object_proto(&obj, proto);
        Ok(Value::Object(obj))
    });
    object_static!("defineProperty", 3, |it, _, args| {
        let obj = to_object(it, &arg(&args, 0))?;
        let key = it.to_property_key(&arg(&args, 1))?;
        apply_descriptor(it, &obj, &key, &arg(&args, 2))?;
        Ok(Value::Object(obj))
    });
    object_static!("defineProperties", 2, |it, _, args| {
        let obj = to_object(it, &arg(&args, 0))?;
        if let Some(props) = arg(&args, 1).as_object() {
            let keys = own_keys(&props);
            for key in keys {
                let desc = it.get_member(Value::Object(props.clone()), &key)?;
                apply_descriptor(it, &obj, &key, &desc)?;
            }
        }
        Ok(Value::Object(obj))
    });
    object_static!("getOwnPropertyDescriptor", 2, |it, _, args| {
        let obj = to_object(it, &arg(&args, 0))?;
        let key = it.to_property_key(&arg(&args, 1))?;
        if let Some(d) = it.proxy_own_descriptor(&obj, &key)? {
            return Ok(d);
        }
        // `lastIndex` is an own data property of every RegExp instance
        // (libraries such as is-regex probe for it); it lives in the
        // object's internal slot here, so describe it from there.
        if key == "lastIndex" {
            let idx = match &obj.borrow().kind {
                ObjKind::RegExp { last_index, .. } => Some(*last_index),
                _ => None,
            };
            if let Some(idx) = idx {
                let d = it.object();
                if let Some(o) = d.as_object() {
                    define(o, "value", Value::Number(idx as f64));
                    define(o, "writable", Value::Bool(true));
                    define(o, "enumerable", Value::Bool(false));
                    define(o, "configurable", Value::Bool(false));
                }
                return Ok(d);
            }
        }
        let prop = match own_prop(&obj, &key) {
            Some(p) => p,
            None => return Ok(Value::Undefined),
        };
        let d = it.object();
        if let Some(o) = d.as_object() {
            if let Some(get) = prop.get.clone() {
                define(o, "get", get);
            }
            if let Some(set) = prop.set.clone() {
                define(o, "set", set);
            }
            if prop.get.is_none() {
                define(o, "value", prop.value.clone());
                define(o, "writable", Value::Bool(prop.writable));
            }
            define(o, "enumerable", Value::Bool(prop.enumerable));
            define(o, "configurable", Value::Bool(prop.configurable));
        }
        Ok(d)
    });
    object_static!("getOwnPropertyNames", 1, |it, _, args| {
        let obj = arg(&args, 0);
        let mut names = Vec::new();
        if let Some(o) = obj.as_object() {
            for k in own_keys(o) {
                names.push(Value::string(k));
            }
            for (k, _) in o.borrow().props.iter() {
                if !names.iter().any(|n| n.as_str() == Some(k.as_str())) {
                    names.push(Value::string(k.clone()));
                }
            }
        }
        Ok(it.array_from(names))
    });
    object_static!("getOwnPropertySymbols", 1, |it, _, _| {
        Ok(it.array_from(Vec::new()))
    });
    object_static!("getOwnPropertyDescriptors", 1, |it, _, args| {
        let out = it.object();
        let Some(o) = out.as_object().cloned() else { return Ok(out) };
        let Some(obj) = arg(&args, 0).as_object().cloned() else { return Ok(out) };
        // Every own string key, including non-enumerable ones. Class methods
        // are non-enumerable, and libraries copy methods through this table.
        let keys: Vec<String> = {
            let mut keys = own_keys(&obj);
            for (k, _) in obj.borrow().props.iter() {
                if !keys.contains(k) {
                    keys.push(k.clone());
                }
            }
            keys
        };
        for k in keys {
            let Some(p) = own_prop(&obj, &k) else { continue };
            let desc = it.object();
            if let Some(d) = desc.as_object() {
                if p.get.is_some() || p.set.is_some() {
                    define(d, "get", p.get.clone().unwrap_or(Value::Undefined));
                    define(d, "set", p.set.clone().unwrap_or(Value::Undefined));
                } else {
                    define(d, "value", p.value);
                    define(d, "writable", Value::Bool(p.writable));
                }
                define(d, "enumerable", Value::Bool(p.enumerable));
                define(d, "configurable", Value::Bool(p.configurable));
            }
            define(&o, &k, desc);
        }
        Ok(out)
    });
    object_static!("freeze", 1, |_, _, args| {
        if let Some(o) = arg(&args, 0).as_object() {
            let mut obj = o.borrow_mut();
            obj.extensible = false;
            let keys: Vec<String> = obj.props.keys().cloned().collect();
            for k in keys {
                if let Some(p) = obj.props.get_mut(&k) {
                    p.writable = false;
                    p.configurable = false;
                }
            }
            bump_shape(&mut obj);
            if let ObjKind::Array(_) = obj.kind {
                // Array elements live outside `props`; blocking growth below is
                // enough for the common freeze-and-mutate pattern.
            }
        }
        Ok(arg(&args, 0))
    });
    object_static!("seal", 1, |_, _, args| {
        if let Some(o) = arg(&args, 0).as_object() {
            let mut obj = o.borrow_mut();
            obj.extensible = false;
            let keys: Vec<String> = obj.props.keys().cloned().collect();
            for k in keys {
                if let Some(p) = obj.props.get_mut(&k) {
                    p.configurable = false;
                }
            }
            bump_shape(&mut obj);
        }
        Ok(arg(&args, 0))
    });
    object_static!("preventExtensions", 1, |_, _, args| {
        if let Some(o) = arg(&args, 0).as_object() {
            prevent_extensions(&o);
        }
        Ok(arg(&args, 0))
    });
    // Frozen: not extensible and every own property non-configurable and
    // (for data properties) non-writable. Sealed: not extensible and every
    // property non-configurable. Primitives count as both.
    object_static!("isFrozen", 1, |_, _, args| {
        let frozen = arg(&args, 0)
            .as_object()
            .map(|o| {
                let o = o.borrow();
                !o.extensible
                    && o.props.values().all(|p| !p.configurable && (p.get.is_some() || p.set.is_some() || !p.writable))
                    && !matches!(&o.kind, ObjKind::Array(v) if !v.is_empty())
            })
            .unwrap_or(true);
        Ok(Value::Bool(frozen))
    });
    object_static!("isSealed", 1, |_, _, args| {
        let sealed = arg(&args, 0)
            .as_object()
            .map(|o| {
                let o = o.borrow();
                !o.extensible && o.props.values().all(|p| !p.configurable)
            })
            .unwrap_or(true);
        Ok(Value::Bool(sealed))
    });
    // Vue's reactivity (and immer, and MobX) asks this of every object it
    // observes; the missing function threw before any component mounted.
    object_static!("isExtensible", 1, |_, _, args| {
        Ok(Value::Bool(arg(&args, 0).as_object().map(|o| o.borrow().extensible).unwrap_or(false)))
    });
    object_static!("fromEntries", 1, |it, _, args| {
        let entries = it.iterate(&arg(&args, 0))?;
        let obj = it.object();
        if let Some(o) = obj.as_object() {
            for e in entries {
                let pair = it.iterate(&e)?;
                let k = it.to_property_key(&pair.first().cloned().unwrap_or(Value::Undefined))?;
                define(o, &k, pair.get(1).cloned().unwrap_or(Value::Undefined));
            }
        }
        Ok(obj)
    });
    object_static!("hasOwn", 2, |it, _, args| {
        let obj = to_object(it, &arg(&args, 0))?;
        let key = it.to_property_key(&arg(&args, 1))?;
        Ok(Value::Bool(own_prop(&obj, &key).is_some()))
    });
    object_static!("is", 2, |_, _, args| {
        let (a, b) = (arg(&args, 0), arg(&args, 1));
        let same = match (&a, &b) {
            (Value::Number(x), Value::Number(y)) => {
                (x.is_nan() && y.is_nan()) || (x == y && x.is_sign_negative() == y.is_sign_negative())
            }
            _ => strict_eq(&a, &b),
        };
        Ok(Value::Bool(same))
    });

    // ------------------------------------------------------------------
    // Function
    // ------------------------------------------------------------------
    method!(function_proto, "call", 1, |it, this, args| {
        if !this.is_callable() {
            return Err(JsError::type_error("Function.prototype.call called on non-function"));
        }
        let this_arg = arg(&args, 0);
        let rest = args.iter().skip(1).cloned().collect();
        it.call_value(&this, this_arg, rest)
    });
    method!(function_proto, "apply", 2, |it, this, args| {
        if !this.is_callable() {
            return Err(JsError::type_error("Function.prototype.apply called on non-function"));
        }
        let this_arg = arg(&args, 0);
        let list = match args.get(1) {
            Some(Value::Null) | Some(Value::Undefined) | None => Vec::new(),
            Some(v) => array_like_values(v).unwrap_or_default(),
        };
        it.call_value(&this, this_arg, list)
    });
    method!(function_proto, "bind", 1, |it, this, args| {
        if !this.is_callable() {
            return Err(JsError::type_error("Function.prototype.bind called on non-function"));
        }
        let target = this.clone();
        let bound_this = arg(&args, 0);
        let bound_args: Vec<Value> = args.iter().skip(1).cloned().collect();
        // Chromium prints a bound function as `function () { [native code] }`
        // and gives it the name `bound <target>`, so the native itself stays
        // unnamed and only the `name` property carries the prefix.
        let target_name = it.get_member(target.clone(), "name")?;
        let target_name = it.to_string(&target_name)?;
        let bound = it.native(&format!("bound {target_name}"), 0, move |it, _this, call_args| {
            let mut all = bound_args.clone();
            all.extend(call_args);
            it.call_value(&target, bound_this.clone(), all)
        });
        Ok(bound)
    });
    method!(function_proto, "toString", 0, |it, this, _| {
        // `Function.prototype.toString` must reveal whether a value is an ES
        // class: feature detection in Polymer and other libraries runs
        // `/\bclass\b/.test(class{}.toString())` to decide between
        // `Reflect.construct` and the legacy `.apply` path.
        if let Some(obj) = this.as_object() {
            if let ObjKind::Function(Func::User(u)) = &obj.borrow().kind {
                let name = u.node.name.clone().unwrap_or_default();
                if u.is_class_ctor {
                    return Ok(Value::string(if name.is_empty() {
                        "class {}".to_string()
                    } else {
                        format!("class {name} {{}}")
                    }));
                }
                // A user function prints the exact text it was parsed from,
                // which is what V8, SpiderMonkey and JavaScriptCore all do and
                // what code that detects wrappers (`/native code/`) relies on.
                if let Some(span) = &u.node.span {
                    return Ok(Value::string(span.text()));
                }
                return Ok(Value::string(if name.is_empty() {
                    "function () { [native code] }".to_string()
                } else {
                    format!("function {name}() {{ [native code] }}")
                }));
            }
            if let ObjKind::Function(Func::Native(n)) = &obj.borrow().kind {
                // The printed name matters: lodash and other libraries detect a
                // value's constructor by comparing `fn.toString()` strings, so
                // every native returning the same text makes `Object` look
                // like `DataView` (its branch then clones `undefined.buffer`).
                // The printed name matters (lodash tells `Object` from
                // `DataView` by comparing these strings), but the parameter
                // list must stay empty: engines print builtins as
                // `function Map() { [native code] }`, and lodash's
                // native-detection regex only accepts the empty form.
                // A bound function is the exception: Chromium prints it
                // without a name at all, and only `.name` says `bound x`.
                if n.name.starts_with("bound ") {
                    return Ok(Value::string("function () { [native code] }"));
                }
                return Ok(Value::string(if n.name.is_empty() {
                    "function () { [native code] }".to_string()
                } else {
                    format!("function {name}() {{ [native code] }}", name = n.name)
                }));
            }
        }
        Ok(Value::string(it.to_string(&this)?))
    });

    let function_ctor = it.native("Function", 1, |it, _, args| {
        if it.extension_csp {
            return Err(JsError::type_error(
                "EvalError: Function constructor is disabled in an extension context (extension CSP)",
            ));
        }
        let params: Vec<String> = args
            .iter()
            .take(args.len().saturating_sub(1))
            .map(|v| it.to_string(v).unwrap_or_default())
            .collect();
        let body = args.last().map(|v| it.to_string(v).unwrap_or_default()).unwrap_or_default();
        let src = format!("function anonymous({}) {{\n{body}\n}}", params.join(","));
        it.eval_expression(&src)
    });
    define(&function_proto, "constructor", function_ctor.clone());
    if let Some(o) = function_ctor.as_object() {
        define(o, "prototype", Value::Object(function_proto.clone()));
    }

    // ------------------------------------------------------------------
    // Array
    // ------------------------------------------------------------------
    method!(array_proto, "push", 1, |_, this, args| {
        // Array.prototype.push is generic: any object is a valid receiver,
        // with a missing/non-index `length` treated as zero (V8 behaviour).
        let mut values = array_like_values(&this)
            .or_else(|| this.is_object().then(Vec::new))
            .ok_or_else(|| JsError::type_error("Array.prototype.push called on non-array"))?;
        values.extend(args);
        store_array_values(&this, &values);
        Ok(Value::Number(values.len() as f64))
    });
    method!(array_proto, "pop", 0, |_, this, _| {
        let mut values = array_like_values(&this).unwrap_or_default();
        let v = values.pop().unwrap_or(Value::Undefined);
        store_array_values(&this, &values);
        Ok(v)
    });
    method!(array_proto, "shift", 0, |_, this, _| {
        let mut values = array_like_values(&this).unwrap_or_default();
        let v = if values.is_empty() { Value::Undefined } else { values.remove(0) };
        store_array_values(&this, &values);
        Ok(v)
    });
    method!(array_proto, "unshift", 1, |_, this, args| {
        let mut values = array_like_values(&this).unwrap_or_default();
        let mut new_values: Vec<Value> = args;
        new_values.extend(values);
        values = new_values;
        store_array_values(&this, &values);
        Ok(Value::Number(values.len() as f64))
    });
    method!(array_proto, "join", 1, |it, this, args| {
        let values = array_like_values(&this).unwrap_or_default();
        let sep = args.first().map(|v| it.to_string(v).unwrap_or_default()).unwrap_or_else(|| ",".into());
        let sep = if args.is_empty() { ",".to_string() } else { sep };
        let mut parts = Vec::new();
        for v in values {
            if v.is_nullish() {
                parts.push(String::new());
            } else {
                parts.push(it.to_string(&v)?);
            }
        }
        Ok(Value::string(parts.join(&sep)))
    });
    method!(array_proto, "toString", 0, |it, this, _| {
        let values = array_like_values(&this).unwrap_or_default();
        let mut parts = Vec::new();
        for v in values {
            if v.is_nullish() {
                parts.push(String::new());
            } else {
                parts.push(it.to_string(&v)?);
            }
        }
        Ok(Value::string(parts.join(",")))
    });
    method!(array_proto, "slice", 2, |it, this, args| {
        let values = array_like_values(&this).unwrap_or_default();
        let len = values.len() as i64;
        let start = normalize_index(arg(&args, 0).to_number(), len);
        let end = if args.len() > 1 {
            normalize_index(arg(&args, 1).to_number(), len)
        } else {
            len
        };
        let out: Vec<Value> = if start < end {
            values[start as usize..end as usize].to_vec()
        } else {
            Vec::new()
        };
        Ok(it.array_from(out))
    });
    method!(array_proto, "copyWithin", 2, |_, this, args| {
        let mut values = array_like_values(&this)
            .or_else(|| this.is_object().then(Vec::new))
            .ok_or_else(|| JsError::type_error("Array.prototype.copyWithin called on non-object"))?;
        let len = values.len() as i64;
        let target = normalize_index(arg(&args, 0).to_number(), len);
        let start = normalize_index(arg(&args, 1).to_number(), len);
        let end = if args.len() > 2 {
            normalize_index(arg(&args, 2).to_number(), len)
        } else {
            len
        };
        let count = (end - start).min(len - target).max(0);
        if count > 0 {
            // Copy backwards when the destination overlaps the source from
            // the front, so elements are not clobbered before being read.
            if target > start && target < start + count {
                for i in (0..count).rev() {
                    values[(target + i) as usize] = values[(start + i) as usize].clone();
                }
            } else {
                for i in 0..count {
                    values[(target + i) as usize] = values[(start + i) as usize].clone();
                }
            }
        }
        store_array_values(&this, &values);
        Ok(this)
    });
    method!(array_proto, "splice", 2, |it, this, args| {
        let mut values = array_like_values(&this).unwrap_or_default();
        let len = values.len() as i64;
        let start = normalize_index(arg(&args, 0).to_number(), len);
        let delete = if args.len() < 2 {
            (len - start).max(0)
        } else {
            (arg(&args, 1).to_number().max(0.0) as i64).min(len - start)
        };
        let removed: Vec<Value> = values[start as usize..(start + delete) as usize].to_vec();
        let items: Vec<Value> = args.iter().skip(2).cloned().collect();
        values.splice(start as usize..(start + delete) as usize, items);
        store_array_values(&this, &values);
        Ok(it.array_from(removed))
    });
    method!(array_proto, "concat", 1, |it, this, args| {
        let mut out = array_like_values(&this).unwrap_or_default();
        let mut holes = array_holes(&this).unwrap_or_else(|| vec![false; out.len()]);
        for a in args {
            if is_array(&a) {
                let values = array_values(&a).unwrap_or_default();
                let mut more = array_holes(&a).unwrap_or_else(|| vec![false; values.len()]);
                more.resize(values.len(), false);
                out.extend(values);
                holes.extend(more);
            } else {
                out.push(a);
                holes.push(false);
            }
        }
        Ok(it.array_with_holes(out, holes))
    });
    method!(array_proto, "indexOf", 1, |_, this, args| {
        let values = array_like_values(&this).unwrap_or_default();
        let needle = arg(&args, 0);
        let start = arg(&args, 1).to_number().max(0.0) as usize;
        for (i, v) in values.iter().enumerate().skip(start) {
            if strict_eq(v, &needle) {
                return Ok(Value::Number(i as f64));
            }
        }
        Ok(Value::Number(-1.0))
    });
    method!(array_proto, "lastIndexOf", 1, |_, this, args| {
        let values = array_like_values(&this).unwrap_or_default();
        let needle = arg(&args, 0);
        for (i, v) in values.iter().enumerate().rev() {
            if strict_eq(v, &needle) {
                return Ok(Value::Number(i as f64));
            }
        }
        Ok(Value::Number(-1.0))
    });
    method!(array_proto, "includes", 1, |_, this, args| {
        let values = array_like_values(&this).unwrap_or_default();
        let needle = arg(&args, 0);
        Ok(Value::Bool(values.iter().any(|v| v.same_value_zero(&needle))))
    });
    method!(array_proto, "forEach", 1, |it, this, args| {
        let cb = arg(&args, 0);
        let this_arg = arg(&args, 1);
        let values = array_like_values(&this).unwrap_or_default();
        let holes = array_holes(&this).unwrap_or_else(|| vec![false; values.len()]);
        let arr = this.clone();
        for (i, v) in values.into_iter().enumerate() {
            if holes.get(i).copied().unwrap_or(false) {
                continue;
            }
            it.call_value(&cb, this_arg.clone(), vec![v, Value::Number(i as f64), arr.clone()])?;
        }
        Ok(Value::Undefined)
    });
    method!(array_proto, "map", 1, |it, this, args| {
        let cb = arg(&args, 0);
        let this_arg = arg(&args, 1);
        let values = array_like_values(&this).unwrap_or_default();
        let holes = array_holes(&this).unwrap_or_else(|| vec![false; values.len()]);
        let arr = this.clone();
        let mut out = Vec::new();
        for (i, v) in values.into_iter().enumerate() {
            if holes.get(i).copied().unwrap_or(false) {
                continue;
            }
            out.push(it.call_value(&cb, this_arg.clone(), vec![v, Value::Number(i as f64), arr.clone()])?);
        }
        Ok(it.array_from(out))
    });
    method!(array_proto, "set", 2, |_, this, args| {
        let src = arg(&args, 0);
        let offset = arg(&args, 1).to_index();
        let src_vals = array_like_values(&src).unwrap_or_default();
        let mut vals = array_like_values(&this).unwrap_or_default();
        for (i, v) in src_vals.into_iter().enumerate() {
            let idx = offset + i;
            if idx >= vals.len() {
                vals.resize(idx + 1, Value::Undefined);
            }
            vals[idx] = v;
        }
        store_array_values(&this, &vals);
        Ok(Value::Undefined)
    });
    method!(array_proto, "subarray", 2, |_, this, args| {
        let vals = array_like_values(&this).unwrap_or_default();
        let start = arg(&args, 0).to_index().min(vals.len());
        let end = if args.len() > 1 && !arg(&args, 1).is_undefined() {
            arg(&args, 1).to_index().min(vals.len())
        } else {
            vals.len()
        };
        let slice = if start <= end { vals[start..end].to_vec() } else { Vec::new() };
        Ok(Value::Object(new_array(slice, this.as_object().and_then(|o| o.borrow().proto.clone()).unwrap_or_else(|| new_object(None)))))
    });
    method!(array_proto, "filter", 1, |it, this, args| {
        let cb = arg(&args, 0);
        let this_arg = arg(&args, 1);
        let values = array_like_values(&this).unwrap_or_default();
        let holes = array_holes(&this).unwrap_or_else(|| vec![false; values.len()]);
        let arr = this.clone();
        let mut out = Vec::new();
        for (i, v) in values.into_iter().enumerate() {
            if holes.get(i).copied().unwrap_or(false) {
                continue;
            }
            if it
                .call_value(&cb, this_arg.clone(), vec![v.clone(), Value::Number(i as f64), arr.clone()])?
                .truthy()
            {
                out.push(v);
            }
        }
        Ok(it.array_from(out))
    });
    method!(array_proto, "reduce", 1, |it, this, args| {
        let cb = arg(&args, 0);
        let values = array_like_values(&this).unwrap_or_default();
        let arr = this.clone();
        let mut iter = values.into_iter().enumerate();
        let mut acc = if args.len() > 1 {
            arg(&args, 1)
        } else {
            match iter.next() {
                Some((_, v)) => v,
                None => return Err(JsError::type_error("reduce of empty array with no initial value")),
            }
        };
        for (i, v) in iter {
            acc = it.call_value(&cb, Value::Undefined, vec![acc, v, Value::Number(i as f64), arr.clone()])?;
        }
        Ok(acc)
    });
    method!(array_proto, "reduceRight", 1, |it, this, args| {
        let cb = arg(&args, 0);
        let values = array_like_values(&this).unwrap_or_default();
        let arr = this.clone();
        let len = values.len();
        let mut idx = len;
        let mut acc = if args.len() > 1 {
            arg(&args, 1)
        } else {
            if len == 0 {
                return Err(JsError::type_error("reduce of empty array with no initial value"));
            }
            idx = len - 1;
            values[idx].clone()
        };
        while idx > 0 {
            idx -= 1;
            acc = it.call_value(&cb, Value::Undefined, vec![acc, values[idx].clone(), Value::Number(idx as f64), arr.clone()])?;
        }
        Ok(acc)
    });
    method!(array_proto, "some", 1, |it, this, args| {
        let cb = arg(&args, 0);
        let values = array_like_values(&this).unwrap_or_default();
        let arr = this.clone();
        for (i, v) in values.into_iter().enumerate() {
            if it.call_value(&cb, Value::Undefined, vec![v, Value::Number(i as f64), arr.clone()])?.truthy() {
                return Ok(Value::Bool(true));
            }
        }
        Ok(Value::Bool(false))
    });
    method!(array_proto, "every", 1, |it, this, args| {
        let cb = arg(&args, 0);
        let values = array_like_values(&this).unwrap_or_default();
        let arr = this.clone();
        for (i, v) in values.into_iter().enumerate() {
            if !it.call_value(&cb, Value::Undefined, vec![v, Value::Number(i as f64), arr.clone()])?.truthy() {
                return Ok(Value::Bool(false));
            }
        }
        Ok(Value::Bool(true))
    });
    method!(array_proto, "find", 1, |it, this, args| {
        let cb = arg(&args, 0);
        let values = array_like_values(&this).unwrap_or_default();
        let arr = this.clone();
        for (i, v) in values.into_iter().enumerate() {
            if it.call_value(&cb, Value::Undefined, vec![v.clone(), Value::Number(i as f64), arr.clone()])?.truthy() {
                return Ok(v);
            }
        }
        Ok(Value::Undefined)
    });
    method!(array_proto, "findIndex", 1, |it, this, args| {
        let cb = arg(&args, 0);
        let values = array_like_values(&this).unwrap_or_default();
        let arr = this.clone();
        for (i, v) in values.into_iter().enumerate() {
            if it.call_value(&cb, Value::Undefined, vec![v, Value::Number(i as f64), arr.clone()])?.truthy() {
                return Ok(Value::Number(i as f64));
            }
        }
        Ok(Value::Number(-1.0))
    });
    method!(array_proto, "findLast", 1, |it, this, args| {
        let cb = arg(&args, 0);
        let values = array_like_values(&this).unwrap_or_default();
        let arr = this.clone();
        for (i, v) in values.into_iter().enumerate().rev() {
            if it.call_value(&cb, Value::Undefined, vec![v.clone(), Value::Number(i as f64), arr.clone()])?.truthy() {
                return Ok(v);
            }
        }
        Ok(Value::Undefined)
    });
    method!(array_proto, "findLastIndex", 1, |it, this, args| {
        let cb = arg(&args, 0);
        let values = array_like_values(&this).unwrap_or_default();
        let arr = this.clone();
        for (i, v) in values.into_iter().enumerate().rev() {
            if it.call_value(&cb, Value::Undefined, vec![v, Value::Number(i as f64), arr.clone()])?.truthy() {
                return Ok(Value::Number(i as f64));
            }
        }
        Ok(Value::Number(-1.0))
    });
    method!(array_proto, "toReversed", 0, |it, this, _| {
        let mut values = array_like_values(&this).unwrap_or_default();
        values.reverse();
        Ok(it.array_from(values))
    });
    method!(array_proto, "toSorted", 1, |it, this, args| {
        let mut values = array_like_values(&this).unwrap_or_default();
        js_sort(it, &mut values, &arg(&args, 0))?;
        Ok(it.array_from(values))
    });
    method!(array_proto, "reverse", 0, |_, this, _| {
        let mut values = array_like_values(&this).unwrap_or_default();
        values.reverse();
        store_array_values(&this, &values);
        Ok(this)
    });
    method!(array_proto, "sort", 1, |it, this, args| {
        let mut values = array_like_values(&this).unwrap_or_default();
        js_sort(it, &mut values, &arg(&args, 0))?;
        store_array_values(&this, &values);
        Ok(this)
    });
    method!(array_proto, "fill", 1, |_, this, args| {
        let mut values = array_like_values(&this).unwrap_or_default();
        let len = values.len() as i64;
        let start = normalize_index(arg(&args, 1).to_number(), len);
        let end = if args.len() > 2 { normalize_index(arg(&args, 2).to_number(), len) } else { len };
        for i in start..end {
            if i < len {
                values[i as usize] = arg(&args, 0);
            }
        }
        store_array_values(&this, &values);
        Ok(this)
    });
    method!(array_proto, "flat", 0, |it, this, args| {
        let depth = if args.is_empty() { 1 } else { arg(&args, 0).to_number() as i32 };
        let values = array_like_values(&this).unwrap_or_default();
        let mut out = Vec::new();
        flatten(it, values, depth, &mut out);
        Ok(it.array_from(out))
    });
    method!(array_proto, "flatMap", 1, |it, this, args| {
        let cb = arg(&args, 0);
        let values = array_like_values(&this).unwrap_or_default();
        let arr = this.clone();
        let mut out = Vec::new();
        for (i, v) in values.into_iter().enumerate() {
            let r = it.call_value(&cb, Value::Undefined, vec![v, Value::Number(i as f64), arr.clone()])?;
            if is_array(&r) {
                out.extend(array_values(&r).unwrap_or_default());
            } else {
                out.push(r);
            }
        }
        Ok(it.array_from(out))
    });
    method!(array_proto, "at", 1, |_, this, args| {
        let values = array_like_values(&this).unwrap_or_default();
        let len = values.len() as i64;
        let i = normalize_index(arg(&args, 0).to_number(), len);
        Ok(values.get(i as usize).cloned().unwrap_or(Value::Undefined))
    });
    // keys/entries return Array Iterators (`.next()`), not arrays.
    method!(array_proto, "keys", 0, |it, this, _| {
        let len = array_like_values(&this).map(|v| v.len()).unwrap_or(0);
        Ok(make_iterator(it, (0..len).map(|i| Value::Number(i as f64)).collect()))
    });
    method!(array_proto, "values", 0, |it, this, _| {
        Ok(it.array_from(array_like_values(&this).unwrap_or_default()))
    });
    method!(array_proto, "entries", 0, |it, this, _| {
        let values = array_like_values(&this).unwrap_or_default();
        let pairs = values
            .into_iter()
            .enumerate()
            .map(|(i, v)| it.array_from(vec![Value::Number(i as f64), v]))
            .collect();
        Ok(make_iterator(it, pairs))
    });

    let array_ctor = it.native("Array", 1, |it, _, args| {
        if args.len() == 1 {
            if let Value::Number(n) = args[0] {
                if n >= 0.0 && n.fract() == 0.0 && n < MAX_ARRAY_LIKE as f64 {
                    let len = n as usize;
                    return Ok(it.array_with_holes(vec![Value::Undefined; len], vec![true; len]));
                }
                return Err(JsError::range_error("invalid array length"));
            }
        }
        Ok(it.array_from(args))
    });
    define(&array_proto, "constructor", array_ctor.clone());
    if let Some(o) = array_ctor.as_object() {
        define(o, "prototype", Value::Object(array_proto.clone()));
    }
    let array_ctor_ref = array_ctor.clone();
    macro_rules! array_static {
        ($name:expr, $len:expr, $f:expr) => {{
            let f = it.native($name, $len, $f);
            if let Some(o) = array_ctor_ref.as_object() {
                define(o, $name, f);
            }
        }};
    }
    array_static!("isArray", 1, |_, _, args| Ok(Value::Bool(is_array(&arg(&args, 0)))));
    array_static!("of", 0, |it, _, args| Ok(it.array_from(args)));
    array_static!("from", 2, |it, _, args| {
        let v = arg(&args, 0);
        let map = args.get(1).filter(|m| m.is_callable()).cloned();
        let this_arg = arg(&args, 2);
        // A generic iterable is stepped one value at a time, and closed
        // (`return()`) if the map function throws: core-js tests exactly
        // this before trusting the native collections.
        let builtin = match &v {
            Value::String(_) => true,
            Value::Object(o) => matches!(
                o.borrow().kind,
                ObjKind::Array(_) | ObjKind::TypedArray(_) | ObjKind::Set(_) | ObjKind::Map(_) | ObjKind::Arguments
            ),
            _ => false,
        };
        let method = if builtin || v.is_nullish() {
            Value::Undefined
        } else {
            it.get_member(v.clone(), "@@symbol:Symbol.iterator")?
        };
        let from_iterator = if method.is_callable() {
            let iter = it.call_value(&method, v.clone(), Vec::new())?;
            match array_values(&iter) {
                Some(values) => Err(values),
                None => Ok(iter),
            }
        } else {
            Err(Vec::new())
        };
        if let (true, Ok(iter)) = (method.is_callable(), &from_iterator) {
            let iter = iter.clone();
            let next = it.get_member(iter.clone(), "next")?;
            let mut out = Vec::new();
            loop {
                let step = it.call_value(&next, iter.clone(), Vec::new())?;
                if it.get_member(step.clone(), "done")?.truthy() {
                    break;
                }
                let value = it.get_member(step, "value")?;
                let value = match &map {
                    Some(f) => match it.call_value(f, this_arg.clone(), vec![value, Value::Number(out.len() as f64)]) {
                        Ok(v) => v,
                        Err(e) => {
                            let _ = it.close_iterator(&iter);
                            return Err(e);
                        }
                    },
                    None => value,
                };
                out.push(value);
                if out.len() > 50_000_000 {
                    return Err(JsError::range_error("Invalid array length"));
                }
            }
            return Ok(it.array_from(out));
        }
        let values = if let (true, Err(values)) = (method.is_callable(), from_iterator) {
            values
        } else if builtin {
            it.iterate(&v)?
        } else if v.is_nullish() {
            return Err(JsError::type_error("Cannot convert undefined or null to object"));
        } else {
            // An array-like; anything without a length (`Array.from({})`,
            // `Array.from(5)`) is empty.
            array_like_values(&v).unwrap_or_default()
        };
        if let Some(map) = map {
            let mut out = Vec::new();
            for (i, value) in values.into_iter().enumerate() {
                out.push(it.call_value(&map, this_arg.clone(), vec![value, Value::Number(i as f64)])?);
            }
            Ok(it.array_from(out))
        } else {
            Ok(it.array_from(values))
        }
    });

    // ------------------------------------------------------------------
    // String
    // ------------------------------------------------------------------
    method!(string_proto, "toString", 0, |_, this, _| Ok(Value::string(require_string(&this)?)));
    // Strings iterate by code point.
    method!(string_proto, "@@symbol:Symbol.iterator", 0, |it, this, _| {
        let s = require_string(&this)?;
        let chars = s.chars().map(|c| Value::string(c.to_string())).collect();
        Ok(make_iterator(it, chars))
    });
    method!(string_proto, "valueOf", 0, |_, this, _| Ok(Value::string(require_string(&this)?)));
    method!(string_proto, "charAt", 1, |_, this, args| {
        let s = require_string(&this)?;
        let i = arg(&args, 0).to_number().max(0.0) as usize;
        Ok(Value::string(s.chars().nth(i).map(|c| c.to_string()).unwrap_or_default()))
    });
    method!(string_proto, "charCodeAt", 1, |_, this, args| {
        let s = require_string(&this)?;
        let i = arg(&args, 0).to_number().max(0.0) as usize;
        Ok(Value::Number(
            s.chars()
                .nth(i)
                .map(|c| crate::value::surrogate_unit(c).map(|u| u as f64).unwrap_or(c as u32 as f64))
                .unwrap_or(f64::NAN),
        ))
    });
    method!(string_proto, "codePointAt", 1, |_, this, args| {
        let s = require_string(&this)?;
        let i = arg(&args, 0).to_number().max(0.0) as usize;
        Ok(Value::Number(
            s.chars()
                .nth(i)
                .map(|c| crate::value::surrogate_unit(c).map(|u| u as f64).unwrap_or(c as u32 as f64))
                .unwrap_or(f64::NAN),
        ))
    });
    method!(string_proto, "at", 1, |_, this, args| {
        let s = require_string(&this)?;
        let chars: Vec<char> = s.chars().collect();
        let len = chars.len() as i64;
        let i = normalize_index(arg(&args, 0).to_number(), len);
        Ok(Value::string(chars.get(i as usize).map(|c| c.to_string()).unwrap_or_default()))
    });
    method!(string_proto, "includes", 1, |_, this, args| {
        let s = require_string(&this)?;
        let needle = require_string(&arg(&args, 0))?;
        Ok(Value::Bool(s.contains(&needle)))
    });
    method!(string_proto, "indexOf", 1, |_, this, args| {
        let s = require_string(&this)?;
        let needle = require_string(&arg(&args, 0))?;
        let start = arg(&args, 1).to_number().max(0.0) as usize;
        let start = char_to_byte(&s, start);
        Ok(Value::Number(match s[start..].find(&needle) {
            Some(i) => byte_to_char(&s, start + i) as f64,
            None => -1.0,
        }))
    });
    method!(string_proto, "lastIndexOf", 1, |_, this, args| {
        let s = require_string(&this)?;
        let needle = require_string(&arg(&args, 0))?;
        let chars: Vec<char> = s.chars().collect();
        let pat: Vec<char> = needle.chars().collect();
        let len = chars.len() as i64;
        // `fromIndex` defaults to +Infinity and NaN counts as +Infinity.
        // Negative values are relative to the end of the string.
        let from = match arg(&args, 1) {
            Value::Undefined => len,
            v => {
                let n = v.to_number();
                if n.is_nan() {
                    len
                } else if n < 0.0 {
                    (len as f64 + n.trunc()).max(0.0) as i64
                } else {
                    n.trunc().min(len as f64) as i64
                }
            }
        };
        if pat.is_empty() {
            return Ok(Value::Number(from as f64));
        }
        if pat.len() > chars.len() {
            return Ok(Value::Number(-1.0));
        }
        let hi = (from as usize).min(chars.len() - pat.len());
        let found = (0..=hi).rev().find(|&k| chars[k..k + pat.len()] == pat[..]);
        Ok(Value::Number(match found {
            Some(i) => i as f64,
            None => -1.0,
        }))
    });
    method!(string_proto, "startsWith", 1, |_, this, args| {
        let s = require_string(&this)?;
        let needle = require_string(&arg(&args, 0))?;
        Ok(Value::Bool(s.starts_with(&needle)))
    });
    method!(string_proto, "endsWith", 1, |_, this, args| {
        let s = require_string(&this)?;
        let needle = require_string(&arg(&args, 0))?;
        Ok(Value::Bool(s.ends_with(&needle)))
    });
    method!(string_proto, "slice", 2, |_, this, args| {
        let s = require_string(&this)?;
        let chars: Vec<char> = s.chars().collect();
        let len = chars.len() as i64;
        let start = normalize_index(arg(&args, 0).to_number(), len);
        let end = if args.len() > 1 { normalize_index(arg(&args, 1).to_number(), len) } else { len };
        if start >= end {
            return Ok(Value::string(""));
        }
        Ok(Value::string(chars[start as usize..end as usize].iter().collect::<String>()))
    });
    method!(string_proto, "substring", 2, |_, this, args| {
        let s = require_string(&this)?;
        let chars: Vec<char> = s.chars().collect();
        let len = chars.len() as i64;
        let mut start = arg(&args, 0).to_number().max(0.0).min(len as f64) as i64;
        let mut end = if args.len() > 1 { arg(&args, 1).to_number().max(0.0).min(len as f64) as i64 } else { len };
        if start > end {
            std::mem::swap(&mut start, &mut end);
        }
        Ok(Value::string(chars[start as usize..end as usize].iter().collect::<String>()))
    });
    method!(string_proto, "substr", 2, |_, this, args| {
        let s = require_string(&this)?;
        let chars: Vec<char> = s.chars().collect();
        let len = chars.len() as i64;
        let start = normalize_index(arg(&args, 0).to_number(), len);
        let count = if args.len() > 1 { arg(&args, 1).to_number().max(0.0) as i64 } else { len - start };
        let end = (start + count).min(len);
        Ok(Value::string(chars[start as usize..end as usize].iter().collect::<String>()))
    });
    method!(string_proto, "split", 2, |it, this, args| {
        let s = require_string(&this)?;
        let limit = if args.len() > 1 && !arg(&args, 1).is_undefined() {
            Some(arg(&args, 1).to_number().max(0.0) as usize)
        } else {
            None
        };
        let parts: Vec<String> = if args.is_empty() || arg(&args, 0).is_undefined() {
            vec![s.clone()]
        } else if let Some((src, flags)) = it.regexp_parts(&arg(&args, 0)) {
            let re = it.regex_for(&src, &flags)?;
            regex_split(&re, &s)
        } else {
            let sep = it.to_string(&arg(&args, 0))?;
            if sep.is_empty() {
                s.chars().map(|c| c.to_string()).collect()
            } else {
                s.split(&sep).map(|p| p.to_string()).collect()
            }
        };
        let parts: Vec<Value> = parts
            .into_iter()
            .take(limit.unwrap_or(usize::MAX))
            .map(Value::string)
            .collect();
        Ok(it.array_from(parts))
    });
    method!(string_proto, "trim", 0, |_, this, _| Ok(Value::string(require_string(&this)?.trim().to_string())));
    method!(string_proto, "trimStart", 0, |_, this, _| Ok(Value::string(require_string(&this)?.trim_start().to_string())));
    method!(string_proto, "trimEnd", 0, |_, this, _| Ok(Value::string(require_string(&this)?.trim_end().to_string())));
    method!(string_proto, "toUpperCase", 0, |_, this, _| Ok(Value::string(require_string(&this)?.to_uppercase())));
    method!(string_proto, "toLowerCase", 0, |_, this, _| Ok(Value::string(require_string(&this)?.to_lowercase())));
    method!(string_proto, "repeat", 1, |_, this, args| {
        let s = require_string(&this)?;
        let n = arg(&args, 0).to_number().max(0.0) as usize;
        if n > 1_000_000 {
            return Err(JsError::range_error("invalid count value"));
        }
        Ok(Value::string(s.repeat(n)))
    });
    method!(string_proto, "padStart", 2, |it, this, args| {
        let s = require_string(&this)?;
        let target = arg(&args, 0).to_number().max(0.0) as usize;
        if target > MAX_ARRAY_LIKE {
            return Err(JsError::range_error("invalid string length"));
        }
        let pad = if args.len() > 1 { it.to_string(&arg(&args, 1))? } else { " ".into() };
        Ok(Value::string(pad_string(&s, target, &pad, true)))
    });
    method!(string_proto, "padEnd", 2, |it, this, args| {
        let s = require_string(&this)?;
        let target = arg(&args, 0).to_number().max(0.0) as usize;
        if target > MAX_ARRAY_LIKE {
            return Err(JsError::range_error("invalid string length"));
        }
        let pad = if args.len() > 1 { it.to_string(&arg(&args, 1))? } else { " ".into() };
        Ok(Value::string(pad_string(&s, target, &pad, false)))
    });
    method!(string_proto, "concat", 1, |it, this, args| {
        let mut s = require_string(&this)?;
        for a in args {
            s.push_str(&it.to_string(&a)?);
        }
        Ok(Value::string(s))
    });
    method!(string_proto, "localeCompare", 1, |it, this, args| {
        let a = require_string(&this)?;
        let b = it.to_string(&arg(&args, 0))?;
        Ok(Value::Number(match a.cmp(&b) {
            std::cmp::Ordering::Less => -1.0,
            std::cmp::Ordering::Equal => 0.0,
            std::cmp::Ordering::Greater => 1.0,
        }))
    });
    method!(string_proto, "replace", 2, |it, this, args| {
        let s = require_string(&this)?;
        let replacement = arg(&args, 1);
        let search = arg(&args, 0);
        if let Some((src, flags)) = it.regexp_parts(&search) {
            let re = it.regex_for(&src, &flags)?;
            let all = flags.contains('g');
            return replace_regex(it, &s, &re, &replacement, all);
        }
        let needle = it.to_string(&search)?;
        Ok(Value::string(replace_one(it, &s, &needle, &replacement)?))
    });
    method!(string_proto, "replaceAll", 2, |it, this, args| {
        let s = require_string(&this)?;
        let replacement = arg(&args, 1);
        let search = arg(&args, 0);
        if let Some((src, flags)) = it.regexp_parts(&search) {
            let re = it.regex_for(&src, &flags)?;
            return replace_regex(it, &s, &re, &replacement, true);
        }
        let needle = it.to_string(&search)?;
        let mut out = String::new();
        let mut rest = s.as_str();
        while let Some(i) = rest.find(&needle) {
            out.push_str(&rest[..i]);
            out.push_str(&it.to_string(&replacement)?);
            rest = &rest[i + needle.len()..];
        }
        out.push_str(rest);
        Ok(Value::string(out))
    });
    method!(string_proto, "match", 1, |it, this, args| {
        let s = require_string(&this)?;
        let (src, flags) = if let Some(parts) = it.regexp_parts(&arg(&args, 0)) {
            parts
        } else {
            (it.to_string(&arg(&args, 0))?, String::new())
        };
        let re = it.regex_for(&src, &flags)?;
        if flags.contains('g') {
            let vals: Vec<Value> = re.find_iter(&s).map(|m| Value::string(m.as_str(&s).to_string())).collect();
            return Ok(if vals.is_empty() { Value::Null } else { it.array_from(vals) });
        }
        Ok(match_regex_result(it, &re, &s))
    });
    method!(string_proto, "search", 1, |it, this, args| {
        let s = require_string(&this)?;
        let (src, flags) = if let Some(parts) = it.regexp_parts(&arg(&args, 0)) {
            parts
        } else {
            (it.to_string(&arg(&args, 0))?, String::new())
        };
        let re = it.regex_for(&src, &flags)?;
        Ok(Value::Number(match re.find(&s) {
            Some(m) => byte_to_char(&s, m.start()) as f64,
            None => -1.0,
        }))
    });
    method!(string_proto, "matchAll", 1, |it, this, args| {
        let s = require_string(&this)?;
        let (mut src, mut flags) = if let Some(parts) = it.regexp_parts(&arg(&args, 0)) {
            parts
        } else {
            (it.to_string(&arg(&args, 0))?, String::new())
        };
        if !flags.contains('g') {
            flags.push('g');
        }
        if !flags.contains('u') {
            // Regress handles Unicode code points; flag is a hint only.
        }
        let re = it.regex_for(&src, &flags)?;
        let mut out = Vec::new();
        let input = s.clone();
        for m in re.find_iter(&s) {
            let arr = it.array_from(match_values(&s, &m));
            if let Some(o) = arr.as_object().cloned() {
                define_match_extras(it, &o, &input, &m);
            }
            out.push(arr);
        }
        src.clear();
        Ok(it.array_from(out))
    });
    method!(string_proto, "normalize", 0, |it, this, args| {
        let s = require_string(&this)?;
        let form = match args.first() {
            None => "NFC".to_string(),
            Some(v) if v.is_undefined() => "NFC".to_string(),
            Some(v) => it.to_string(v)?,
        };
        let out: String = match form.as_str() {
            "NFC" => s.nfc().collect(),
            "NFD" => s.nfd().collect(),
            "NFKC" => s.nfkc().collect(),
            "NFKD" => s.nfkd().collect(),
            _ => {
                return Err(JsError::range_error(
                    "The normalization form should be one of NFC, NFD, NFKC, NFKD",
                ))
            }
        };
        Ok(Value::string(out))
    });
    // Veyra stores strings as UTF-8, so an unpaired surrogate cannot survive
    // the lexer (it becomes U+FFFD there); every representable string is well
    // formed and `toWellFormed` is the identity.
    method!(string_proto, "isWellFormed", 0, |_, this, _| {
        let s = require_string(&this)?;
        Ok(Value::Bool(crate::value::string_is_well_formed(&s)))
    });
    method!(string_proto, "toWellFormed", 0, |_, this, _| {
        let s = require_string(&this)?;
        Ok(Value::string(crate::value::string_to_well_formed(&s)))
    });


    // Binary data: ArrayBuffer, the typed arrays, DataView and the text
    // codecs, all over shared bytes (see typed.rs).
    crate::typed::install(it, &object_proto, &array_proto, &function_proto);

    let atomics = it.object();
    if let Some(a) = atomics.as_object() {
        for name in ["add", "sub", "and", "or", "xor", "exchange", "compareExchange"] {
            define(a, name, it.native(name, 3, |_, _, _| Ok(Value::Number(0.0))));
        }
        define(a, "load", it.native("load", 2, |_, _, _| Ok(Value::Number(0.0))));
        define(a, "store", it.native("store", 3, |_, _, _| Ok(Value::Number(0.0))));
        define(a, "notify", it.native("notify", 3, |_, _, _| Ok(Value::Number(0.0))));
        define(a, "wait", it.native("wait", 4, |_, _, _| Ok(Value::string("not-equal"))));
    }
    it.set_global("Atomics", atomics);

    let node_ctor = it.native("Node", 0, |it, _, _| Ok(it.object()));
    if let Some(o) = node_ctor.as_object() {
        for (name, value) in [
            ("ELEMENT_NODE", 1.0),
            ("TEXT_NODE", 3.0),
            ("COMMENT_NODE", 8.0),
            ("DOCUMENT_NODE", 9.0),
            ("DOCUMENT_FRAGMENT_NODE", 11.0),
        ] {
            define(o, name, Value::Number(value));
        }
    }
    if let Some(o) = node_ctor.as_object() {
        // DOM feature detection reads Node.prototype before deciding which
        // accessor implementation to install.
        define(o, "prototype", it.object());
    }
    it.set_global("Node", node_ctor);



    let symbol_ctor = it.native("Symbol", 0, |it, _, args| {
        let desc = args
            .first()
            .map(|v| it.to_string(v))
            .transpose()?
            .unwrap_or_default();
        let id = it.symbol_seq;
        it.symbol_seq += 1;
        Ok(Value::string(format!("@@symbol:{desc}:{id}")))
    });
    if let Some(o) = symbol_ctor.as_object() {
        define(o, "for", it.native("for", 1, |it, _, args| {
            let key = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            if let Some(sym) = it.symbol_registry.get(&key) {
                return Ok(Value::string(sym.clone()));
            }
            let sym = format!("@@symbol:for:{key}");
            it.symbol_registry.insert(key, sym.clone());
            Ok(Value::string(sym))
        }));
        define(o, "keyFor", it.native("keyFor", 1, |it, _, args| {
            let sym = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            for (k, v) in &it.symbol_registry {
                if *v == sym {
                    return Ok(Value::string(k.clone()));
                }
            }
            Ok(Value::Undefined)
        }));
        define(o, "iterator", Value::string("@@symbol:Symbol.iterator"));
        define(o, "asyncIterator", Value::string("@@symbol:Symbol.asyncIterator"));
        define(o, "toStringTag", Value::string("@@symbol:Symbol.toStringTag"));
        define(o, "hasInstance", Value::string("@@symbol:Symbol.hasInstance"));
        define(o, "toPrimitive", Value::string("@@symbol:Symbol.toPrimitive"));
        // The remaining well-known symbols. Polyfill suites (core-js, babel
        // helpers) read them during feature detection.
        for name in [
            "species", "match", "matchAll", "replace", "search", "split",
            "isConcatSpreadable", "unscopables", "dispose", "asyncDispose",
        ] {
            define(o, name, Value::string(format!("@@symbol:Symbol.{name}")));
        }
    }
    {
        let proto = it.intrinsics.symbol_proto.clone();
        define(&proto, "toString", it.native("toString", 0, |_, this, _| {
            Ok(Value::string(format!("Symbol({})", symbol_description(&this).unwrap_or_default())))
        }));
        define(&proto, "valueOf", it.native("valueOf", 0, |_, this, _| Ok(this)));
        define(&proto, "@@symbol:Symbol.toPrimitive", it.native("[Symbol.toPrimitive]", 1, |_, this, _| Ok(this)));
        define(&proto, "@@symbol:Symbol.toStringTag", Value::string("Symbol"));
        let getter = it.native("description", 0, |_, this, _| {
            Ok(symbol_description(&this).map(Value::string).unwrap_or(Value::Undefined))
        });
        crate::value::define_accessor(&proto, "description", Some(getter), None, false);
        define(&proto, "constructor", symbol_ctor.clone());
        if let Some(o) = symbol_ctor.as_object() {
            define(o, "prototype", Value::Object(proto));
        }
    }
    it.set_global("Symbol", symbol_ctor);

    let proxy_ctor = it.native("Proxy", 2, |it, _, args| {
        let target = args
            .first()
            .and_then(|v| v.as_object())
            .cloned()
            .ok_or_else(|| JsError::type_error("Proxy target must be an object"))?;
        let handler = args
            .get(1)
            .and_then(|v| v.as_object())
            .cloned()
            .ok_or_else(|| JsError::type_error("Proxy handler must be an object"))?;
        // A proxy of a function is callable and constructible: `apply` and
        // `construct` traps, else the target itself.
        let callable = matches!(target.borrow().kind, ObjKind::Function(_));
        let obj = if callable {
            let (t, h) = (target.clone(), handler.clone());
            let f = it.native("proxy", 0, move |it, this, args| {
                if it.constructing {
                    return match it.proxy_trap(&h, "construct")? {
                        Some(trap) => {
                            let list = it.array_from(args);
                            it.call_value(&trap, Value::Object(h.clone()), vec![Value::Object(t.clone()), list, Value::Object(t.clone())])
                        }
                        None => it.construct(&Value::Object(t.clone()), args),
                    };
                }
                match it.proxy_trap(&h, "apply")? {
                    Some(trap) => {
                        let list = it.array_from(args);
                        it.call_value(&trap, Value::Object(h.clone()), vec![Value::Object(t.clone()), this, list])
                    }
                    None => it.call_value(&Value::Object(t.clone()), this, args),
                }
            });
            let o = f.as_object().cloned().ok_or_else(|| JsError::type_error("Proxy"))?;
            set_object_proto(&o, target.borrow().proto.clone());
            o
        } else {
            new_object(target.borrow().proto.clone())
        };
        {
            let mut o = obj.borrow_mut();
            if !callable {
                o.props = target.borrow().props.clone();
            }
            o.proxy = Some((target, handler));
            bump_shape(&mut o);
        }
        Ok(Value::Object(obj))
    });
    it.set_global("Function", it.native("Function", 1, |it, _, args| {
        if it.extension_csp {
            return Err(JsError::type_error(
                "EvalError: Function constructor is disabled in an extension context (extension CSP)",
            ));
        }
        // Dynamic functions are compiled in the global scope, like the web
        // API. Feature detectors (MediaWiki's startup is one) probe this.
        let split = args.len().saturating_sub(1);
        let mut params = Vec::new();
        for v in &args[..split] {
            params.push(it.to_string(v)?);
        }
        let body = match args.last() {
            Some(v) => it.to_string(v)?,
            None => String::new(),
        };
        let source = format!(
            "(function anonymous({}\n) {{\n{}\n}})",
            params.join(","),
            body
        );
        it.eval_script(&source)
    }));
    it.set_global("Proxy", proxy_ctor);

    let string_ctor = it.native("String", 1, |it, this, args| {
        let s = if args.is_empty() {
            String::new()
        } else if args[0].is_symbol() && !it.constructing {
            // `String(sym)` is the one implicit-free symbol conversion.
            format!("Symbol({})", symbol_description(&args[0]).unwrap_or_default())
        } else {
            it.to_string(&args[0])?
        };
        if it.constructing {
            if let Some(o) = this.as_object() {
                set_kind(&o, ObjKind::StringObj(s));
                return Ok(Value::Undefined);
            }
        }
        Ok(Value::string(s))
    });
    define(&string_proto, "constructor", string_ctor.clone());
    if let Some(o) = string_ctor.as_object() {
        define(o, "prototype", Value::Object(string_proto.clone()));
        define(o, "raw", it.native("raw", 1, |it, _, args| {
            // String.raw reads the call site's `raw` strings (any array-like),
            // interleaving the substitutions.
            let strings = args.first().cloned().unwrap_or(Value::Undefined);
            if strings.is_nullish() {
                return Err(JsError::type_error("String.raw: first argument must be an object"));
            }
            let raw = it.get_member(strings, "raw")?;
            if raw.is_nullish() {
                return Err(JsError::type_error("String.raw: raw strings are missing"));
            }
            let len = it.get_member(raw.clone(), "length")?;
            let len = it.to_number_value(&len)?;
            let len = if len.is_finite() && len > 0.0 { len as usize } else { 0 };
            let mut out = String::new();
            for i in 0..len {
                let part = it.get_member(raw.clone(), &i.to_string())?;
                out.push_str(&it.to_string(&part)?);
                if i + 1 < len {
                    if let Some(v) = args.get(i + 1) {
                        out.push_str(&it.to_string(v)?);
                    }
                }
            }
            Ok(Value::string(out))
        }));
        define(o, "fromCharCode", it.native("fromCharCode", 1, |_, _, args| {
            let s: String = args
                .iter()
                .filter_map(|v| {
                    let unit = v.to_u32() as u16;
                    if (0xD800..=0xDFFF).contains(&unit) {
                        Some(crate::value::lone_surrogate(unit))
                    } else {
                        char::from_u32(unit as u32)
                    }
                })
                .collect();
            Ok(Value::string(s))
        }));
        define(o, "fromCodePoint", it.native("fromCodePoint", 1, |_, _, args| {
            let s: String = args
                .iter()
                .filter_map(|v| char::from_u32(v.to_u32()))
                .collect();
            Ok(Value::string(s))
        }));
    }

    // ------------------------------------------------------------------
    // Number / Boolean
    // ------------------------------------------------------------------
    method!(number_proto, "valueOf", 0, |_, this, _| Ok(Value::Number(require_number(&this)?)));
    method!(number_proto, "toString", 1, |_, this, args| {
        let n = require_number(&this)?;
        let radix = if args.is_empty() { 10 } else { arg(&args, 0).to_number() as u32 };
        Ok(Value::string(number_radix(n, radix)))
    });
    method!(number_proto, "toFixed", 1, |_, this, args| {
        let n = require_number(&this)?;
        let digits = arg(&args, 0).to_number().clamp(0.0, 100.0) as usize;
        Ok(Value::string(format!("{n:.digits$}")))
    });
    method!(number_proto, "toPrecision", 1, |_, this, args| {
        let n = require_number(&this)?;
        if args.is_empty() || arg(&args, 0).is_undefined() {
            return Ok(Value::string(number_to_string(n)));
        }
        let p = arg(&args, 0).to_number().clamp(0.0, 100.0) as usize;
        Ok(Value::string(format!("{n:.p$}")))
    });
    method!(number_proto, "toExponential", 1, |_, this, args| {
        let n = require_number(&this)?;
        let digits = if args.is_empty() { 6 } else { arg(&args, 0).to_number().clamp(0.0, 100.0) as usize };
        Ok(Value::string(format!("{n:.digits$e}")))
    });

    let number_ctor = it.native("Number", 1, |it, this, args| {
        let n = if args.is_empty() {
            0.0
        } else {
            it.to_number_value(&args[0])?
        };
        if it.constructing {
            if let Some(o) = this.as_object() {
                set_kind(&o, ObjKind::NumberObj(n));
                return Ok(Value::Undefined);
            }
        }
        Ok(Value::Number(n))
    });
    define(&number_proto, "constructor", number_ctor.clone());
    if let Some(o) = number_ctor.as_object() {
        define(o, "prototype", Value::Object(number_proto.clone()));
        for (name, value) in [
            ("MAX_VALUE", f64::MAX),
            ("MIN_VALUE", f64::MIN_POSITIVE),
            ("MAX_SAFE_INTEGER", 9_007_199_254_740_991.0),
            ("MIN_SAFE_INTEGER", -9_007_199_254_740_991.0),
            ("POSITIVE_INFINITY", f64::INFINITY),
            ("NEGATIVE_INFINITY", f64::NEG_INFINITY),
            ("NaN", f64::NAN),
            ("EPSILON", f64::EPSILON),
        ] {
            define(o, name, Value::Number(value));
        }
        define(o, "isNaN", it.native("isNaN", 1, |_, _, args| Ok(Value::Bool(arg(&args, 0).is_number_nan()))));
        define(o, "isFinite", it.native("isFinite", 1, |_, _, args| {
            Ok(Value::Bool(matches!(arg(&args, 0), Value::Number(n) if n.is_finite())))
        }));
        define(o, "isInteger", it.native("isInteger", 1, |_, _, args| {
            Ok(Value::Bool(matches!(arg(&args, 0), Value::Number(n) if n.is_finite() && n.fract() == 0.0)))
        }));
        define(o, "isSafeInteger", it.native("isSafeInteger", 1, |_, _, args| {
            Ok(Value::Bool(matches!(arg(&args, 0), Value::Number(n) if n.is_finite() && n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0)))
        }));
        define(o, "parseInt", it.native("parseInt", 2, |it, _, args| Ok(Value::Number(parse_int_js(&it.to_string(&arg(&args, 0))?, arg(&args, 1).to_number() as u32)))));
        define(o, "parseFloat", it.native("parseFloat", 1, |it, _, args| {
            let s = it.to_string(&arg(&args, 0))?;
            Ok(Value::Number(parse_float_js(&s)))
        }));
    }

    let boolean_ctor = it.native("Boolean", 1, |it, this, args| {
        let b = arg(&args, 0).truthy();
        if it.constructing {
            if let Some(o) = this.as_object() {
                set_kind(&o, ObjKind::BooleanObj(b));
                return Ok(Value::Undefined);
            }
        }
        Ok(Value::Bool(b))
    });
    method!(boolean_proto, "valueOf", 0, |_, this, _| Ok(Value::Bool(require_boolean(&this)?)));
    method!(boolean_proto, "toString", 0, |_, this, _| Ok(Value::string(require_boolean(&this)?.to_string())));
    define(&boolean_proto, "constructor", boolean_ctor.clone());
    if let Some(o) = boolean_ctor.as_object() {
        define(o, "prototype", Value::Object(boolean_proto.clone()));
    }

    // ------------------------------------------------------------------
    // Math, JSON, console
    // ------------------------------------------------------------------
    let math = it.object();
    if let Some(m) = math.as_object() {
        for (name, value) in [
            ("PI", std::f64::consts::PI),
            ("E", std::f64::consts::E),
            ("LN2", std::f64::consts::LN_2),
            ("LN10", std::f64::consts::LN_10),
            ("LOG2E", std::f64::consts::LOG2_E),
            ("LOG10E", std::f64::consts::LOG10_E),
            ("SQRT2", std::f64::consts::SQRT_2),
            ("SQRT1_2", std::f64::consts::FRAC_1_SQRT_2),
        ] {
            define(m, name, Value::Number(value));
        }
        macro_rules! math1 {
            ($name:expr, $f:expr) => {{
                let f = it.native($name, 1, move |it, _, args| {
                    let x = it.to_number_value(&arg(&args, 0))?;
                    Ok(Value::Number($f(x)))
                });
                define(m, $name, f);
            }};
        }
        math1!("abs", f64::abs);
        math1!("ceil", f64::ceil);
        math1!("floor", f64::floor);
        math1!("round", |x: f64| (x + 0.5).floor());
        math1!("trunc", f64::trunc);
        math1!("sqrt", f64::sqrt);
        math1!("cbrt", f64::cbrt);
        math1!("exp", f64::exp);
        math1!("expm1", f64::exp_m1);
        math1!("log", f64::ln);
        math1!("log1p", f64::ln_1p);
        math1!("log2", f64::log2);
        math1!("log10", f64::log10);
        math1!("sin", f64::sin);
        math1!("cos", f64::cos);
        math1!("tan", f64::tan);
        math1!("sinh", f64::sinh);
        math1!("cosh", f64::cosh);
        math1!("tanh", f64::tanh);
        math1!("asin", f64::asin);
        math1!("acos", f64::acos);
        math1!("atan", f64::atan);
        math1!("asinh", f64::asinh);
        math1!("acosh", f64::acosh);
        math1!("atanh", f64::atanh);
        math1!("sign", f64::signum);
        math1!("fround", |x: f64| x as f32 as f64);
        define(m, "pow", it.native("pow", 2, |it, _, args| {
            Ok(Value::Number(it.to_number_value(&arg(&args, 0))?.powf(it.to_number_value(&arg(&args, 1))?)))
        }));
        define(m, "atan2", it.native("atan2", 2, |it, _, args| {
            Ok(Value::Number(it.to_number_value(&arg(&args, 0))?.atan2(it.to_number_value(&arg(&args, 1))?)))
        }));
        define(m, "hypot", it.native("hypot", 2, |it, _, args| {
            let mut sum = 0.0;
            for a in &args {
                let n = it.to_number_value(a)?;
                sum += n * n;
            }
            Ok(Value::Number(sum.sqrt()))
        }));
        define(m, "min", it.native("min", 2, |it, _, args| {
            let mut best = f64::INFINITY;
            for a in &args {
                let n = it.to_number_value(a)?;
                if n.is_nan() {
                    return Ok(Value::Number(f64::NAN));
                }
                best = best.min(n);
            }
            Ok(Value::Number(best))
        }));
        define(m, "max", it.native("max", 2, |it, _, args| {
            let mut best = f64::NEG_INFINITY;
            for a in &args {
                let n = it.to_number_value(a)?;
                if n.is_nan() {
                    return Ok(Value::Number(f64::NAN));
                }
                best = best.max(n);
            }
            Ok(Value::Number(best))
        }));
        define(m, "random", it.native("random", 0, |it, _, _| Ok(Value::Number(it.random()))));
        define(m, "imul", it.native("imul", 2, |_, _, args| {
            Ok(Value::Number((arg(&args, 0).to_i32().wrapping_mul(arg(&args, 1).to_i32())) as f64))
        }));
        define(m, "clz32", it.native("clz32", 1, |_, _, args| {
            Ok(Value::Number(arg(&args, 0).to_u32().leading_zeros() as f64))
        }));
    }
    it.set_global("Math", math);

    let json_obj = it.object();
    if let Some(j) = json_obj.as_object() {
        define(j, "stringify", it.native("stringify", 1, |it, _, args| {
            match it.json_stringify_with(&arg(&args, 0), &arg(&args, 1), &arg(&args, 2))? {
                Some(s) => Ok(Value::string(s)),
                None => Ok(Value::Undefined),
            }
        }));
        define(j, "parse", it.native("parse", 2, |it, _, args| {
            let s = it.to_string(&arg(&args, 0))?;
            let value = it.json_parse(&s)?;
            let reviver = arg(&args, 1);
            if !reviver.is_callable() {
                return Ok(value);
            }
            let holder = new_object(Some(it.intrinsics.object_proto.clone()));
            define(&holder, "", value);
            it.json_revive(&holder, "", &reviver)
        }));
    }
    it.set_global("JSON", json_obj);

    let console = it.object();
    if let Some(c) = console.as_object() {
        macro_rules! logger {
            ($name:expr, $level:expr) => {{
                let f = it.native($name, 0, move |it, _, args| {
                    let mut parts = Vec::new();
                    for a in &args {
                        parts.push(it.to_string(a)?);
                    }
                    let msg = parts.join(" ");
                    it.output.push(msg.clone());
                    it.host.log($level, &msg);
                    Ok(Value::Undefined)
                });
                define(c, $name, f);
            }};
        }
        logger!("log", "info");
        logger!("info", "info");
        logger!("warn", "warn");
        logger!("error", "error");
        logger!("debug", "debug");
    }
    it.set_global("console", console);

    // ------------------------------------------------------------------
    // Errors
    // ------------------------------------------------------------------
    for (name, proto) in [
        ("Error", error_proto.clone()),
        ("TypeError", type_error_proto.clone()),
        ("RangeError", range_error_proto.clone()),
        ("SyntaxError", syntax_error_proto.clone()),
        ("ReferenceError", reference_error_proto.clone()),
    ] {
        let kind = name.to_string();
        let ctor = it.native(name, 1, move |it, _, args| {
            let msg = match args.first() {
                Some(v) if !v.is_undefined() => it.to_string(v)?,
                _ => String::new(),
            };
            let err = it.make_error(&kind, &msg);
            // ES2022 `new Error(message, { cause })`: an options object with a
            // `cause` property (own or inherited) installs it as a non-enumerable
            // own property. Libraries wrap errors this way and read `.cause`.
            if let Some(Value::Object(options)) = args.get(1) {
                if has_property(options, "cause") {
                    let cause = it.get_member(Value::Object(options.clone()), "cause")?;
                    if let Some(obj) = err.as_object() {
                        define_with(obj, "cause", cause, true, false, true);
                    }
                }
            }
            Ok(err)
        });
        define(&proto, "constructor", ctor.clone());
        define(&proto, "name", Value::string(name));
        define(&proto, "message", Value::string(""));
        // Error.prototype.toString: `name: message`, reading both through the
        // prototype chain so subclasses that set `prototype.name` show it.
        method!(proto, "toString", 0, |it, this, _| {
            if !this.is_object() {
                return Err(JsError::type_error("Error.prototype.toString called on non-object"));
            }
            let name = it.get_member(this.clone(), "name")?;
            let name = if name.is_undefined() { "Error".to_string() } else { it.to_string(&name)?.to_string() };
            let msg = it.get_member(this.clone(), "message")?;
            let msg = if msg.is_undefined() { String::new() } else { it.to_string(&msg)?.to_string() };
            Ok(Value::string(match (name.is_empty(), msg.is_empty()) {
                (true, _) => msg,
                (_, true) => name,
                _ => format!("{name}: {msg}"),
            }))
        });
        if let Some(o) = ctor.as_object() {
            define(o, "prototype", Value::Object(proto.clone()));
        }
        it.set_global(name, ctor);
    }

    // ------------------------------------------------------------------
    // Date
    // ------------------------------------------------------------------
    let date_ctor = it.native("Date", 7, |it, this, args| {
        let now = system_now_ms();
        if !it.constructing {
            return Ok(Value::string(format_date(now)));
        }
        let ms = if args.is_empty() {
            now
        } else if args.len() == 1 {
            match &args[0] {
                Value::String(s) => parse_date(s),
                v => v.to_number(),
            }
        } else {
            let y = args[0].to_number() as i64;
            let m = args.get(1).map(|v| v.to_number() as i64).unwrap_or(0);
            let d = args.get(2).map(|v| v.to_number() as i64).unwrap_or(1);
            let hh = args.get(3).map(|v| v.to_number() as i64).unwrap_or(0);
            let mm = args.get(4).map(|v| v.to_number() as i64).unwrap_or(0);
            let ss = args.get(5).map(|v| v.to_number() as i64).unwrap_or(0);
            let milli = args.get(6).map(|v| v.to_number() as i64).unwrap_or(0);
            (days_from_civil(y, (m + 1) as u32, d.max(1) as u32) * 86_400_000
                + hh * 3_600_000
                + mm * 60_000
                + ss * 1000
                + milli) as f64
        };
        if let Some(o) = this.as_object() {
            set_kind(&o, ObjKind::Date(ms));
            return Ok(Value::Undefined);
        }
        Ok(Value::string(format_date(ms)))
    });
    method!(date_proto, "valueOf", 0, |_, this, _| Ok(Value::Number(require_date(&this)?)));
    method!(date_proto, "getTime", 0, |_, this, _| Ok(Value::Number(require_date(&this)?)));
    method!(date_proto, "toISOString", 0, |_, this, _| Ok(Value::string(format_date(require_date(&this)?))));
    method!(date_proto, "toJSON", 0, |_, this, _| Ok(Value::string(format_date(require_date(&this)?))));
    method!(date_proto, "toString", 0, |_, this, _| Ok(Value::string(format_date(require_date(&this)?))));
    method!(date_proto, "toLocaleDateString", 0, |_, this, _| {
        let (y, m, d, _, _, _, _) = date_parts(require_date(&this)?);
        Ok(Value::string(format!("{}/{}/{}", m + 1, d, y)))
    });
    method!(date_proto, "toLocaleTimeString", 0, |_, this, _| {
        let (_, _, _, hh, mm, ss, _) = date_parts(require_date(&this)?);
        Ok(Value::string(format!("{hh:02}:{mm:02}:{ss:02}")))
    });
    method!(date_proto, "toUTCString", 0, |_, this, _| {
        Ok(Value::string(utc_date_string(require_date(&this)?)))
    });
    method!(date_proto, "toGMTString", 0, |_, this, _| {
        Ok(Value::string(utc_date_string(require_date(&this)?)))
    });
    method!(date_proto, "toDateString", 0, |_, this, _| {
        let ms = require_date(&this)?;
        if !ms.is_finite() {
            return Ok(Value::string("Invalid Date"));
        }
        let (y, m, d, ..) = date_parts(ms);
        Ok(Value::string(format!(
            "{} {} {} {}",
            WEEKDAYS[weekday(ms) as usize], MONTHS[m as usize], d, y
        )))
    });
    method!(date_proto, "toLocaleString", 0, |_, this, _| {
        let (y, m, d, hh, mm, ss, _) = date_parts(require_date(&this)?);
        Ok(Value::string(format!("{}/{}/{}, {:02}:{:02}:{:02}", m + 1, d, y, hh, mm, ss)))
    });
    for (name, index) in [
        ("getFullYear", 0),
        ("getUTCFullYear", 0),
        ("getMonth", 1),
        ("getUTCMonth", 1),
        ("getDate", 2),
        ("getUTCDate", 2),
        ("getDay", 6),
        ("getUTCDay", 6),
        ("getHours", 3),
        ("getUTCHours", 3),
        ("getMinutes", 4),
        ("getUTCMinutes", 4),
        ("getSeconds", 5),
        ("getUTCSeconds", 5),
        ("getMilliseconds", 7),
        ("getUTCMilliseconds", 7),
    ] {
        let f = it.native(name, 0, move |_, this, _| {
            let ms = require_date(&this)?;
            let parts = date_parts(ms);
            let v = match index {
                0 => parts.0 as f64,
                1 => parts.1 as f64,
                2 => parts.2 as f64,
                3 => parts.3 as f64,
                4 => parts.4 as f64,
                5 => parts.5 as f64,
                6 => weekday(ms),
                _ => parts.6 as f64,
            };
            Ok(Value::Number(v))
        });
        define(&date_proto, name, f);
    }
    // Date mutators. Veyra runs in UTC (getTimezoneOffset is 0), so the local
    // and UTC forms compute the same value. Out-of-range components normalise
    // the way the spec requires (`setDate(0)` is the last day of the previous
    // month), which calendar code relies on.
    define(&date_proto, "setTime", it.native("setTime", 1, |it, this, args| {
        require_date(&this)?;
        let ms = it.to_number_value(&arg(&args, 0))?;
        if let Value::Object(o) = &this {
            set_kind(&o, ObjKind::Date(ms));
        }
        Ok(Value::Number(ms))
    }));
    let setters: [(&str, usize); 15] = [
        ("setMilliseconds", 1),
        ("setUTCMilliseconds", 1),
        ("setSeconds", 2),
        ("setUTCSeconds", 2),
        ("setMinutes", 3),
        ("setUTCMinutes", 3),
        ("setHours", 4),
        ("setUTCHours", 4),
        ("setDate", 1),
        ("setUTCDate", 1),
        ("setMonth", 2),
        ("setUTCMonth", 2),
        ("setFullYear", 3),
        ("setUTCFullYear", 3),
        ("setYear", 1),
    ];
    for (name, arity) in setters {
        define(&date_proto, name, it.native(name, arity, move |it, this, args| {
            let (y0, mo0, d0, hh0, mi0, ss0, milli0) = current_date_parts(&this)?;
            let mut num = |i: usize| -> Result<Option<i64>, JsError> {
                match args.get(i) {
                    None | Some(Value::Undefined) => Ok(None),
                    Some(v) => Ok(Some(it.to_number_value(v)? as i64)),
                }
            };
            let (mut y, mut mo, mut d) = (y0, mo0, d0);
            let (mut hh, mut mi, mut ss, mut milli) = (hh0, mi0, ss0, milli0);
            match name {
                "setMilliseconds" | "setUTCMilliseconds" => {
                    milli = num(0)?.unwrap_or(milli);
                }
                "setSeconds" | "setUTCSeconds" => {
                    ss = num(0)?.unwrap_or(ss);
                    if let Some(v) = num(1)? { milli = v; }
                }
                "setMinutes" | "setUTCMinutes" => {
                    mi = num(0)?.unwrap_or(mi);
                    if let Some(v) = num(1)? { ss = v; }
                    if let Some(v) = num(2)? { milli = v; }
                }
                "setHours" | "setUTCHours" => {
                    hh = num(0)?.unwrap_or(hh);
                    if let Some(v) = num(1)? { mi = v; }
                    if let Some(v) = num(2)? { ss = v; }
                    if let Some(v) = num(3)? { milli = v; }
                }
                "setDate" | "setUTCDate" => {
                    d = num(0)?.unwrap_or(d);
                }
                "setMonth" | "setUTCMonth" => {
                    mo = num(0)?.unwrap_or(mo);
                    if let Some(v) = num(1)? { d = v; }
                }
                "setFullYear" | "setUTCFullYear" => {
                    y = num(0)?.unwrap_or(y);
                    if let Some(v) = num(1)? { mo = v; }
                    if let Some(v) = num(2)? { d = v; }
                }
                _ => {
                    // Legacy `setYear`: two-digit years mean 19xx.
                    let mut v = num(0)?.unwrap_or(y);
                    if (0..=99).contains(&v) {
                        v += 1900;
                    }
                    y = v;
                }
            }
            set_date_parts(&this, (y, mo, d, hh, mi, ss, milli))
        }));
    }
    define(&date_proto, "getTimezoneOffset", it.native("getTimezoneOffset", 0, |_, _, _| Ok(Value::Number(0.0))));
    define(&date_proto, "constructor", date_ctor.clone());
    if let Some(o) = date_ctor.as_object() {
        define(o, "prototype", Value::Object(date_proto.clone()));
        define(o, "now", it.native("now", 0, |_, _, _| Ok(Value::Number(system_now_ms()))));
        define(o, "parse", it.native("parse", 1, |it, _, args| {
            Ok(Value::Number(parse_date(&it.to_string(&arg(&args, 0))?)))
        }));
        define(o, "UTC", it.native("UTC", 7, |it, _, args| {
            let y = it.to_number_value(&arg(&args, 0))? as i64;
            let m = it.to_number_value(&arg(&args, 1))? as i64;
            let d = it.to_number_value(&arg(&args, 2))? as i64;
            let hh = it.to_number_value(&arg(&args, 3))? as i64;
            let mm = it.to_number_value(&arg(&args, 4))? as i64;
            let ss = it.to_number_value(&arg(&args, 5))? as i64;
            let milli = it.to_number_value(&arg(&args, 6))? as i64;
            Ok(Value::Number(
                (days_from_civil(y, (m + 1) as u32, d.max(1) as u32) * 86_400_000
                    + hh * 3_600_000
                    + mm * 60_000
                    + ss * 1000
                    + milli) as f64,
            ))
        }));
    }
    it.set_global("Date", date_ctor);

    // ------------------------------------------------------------------
    // RegExp
    // ------------------------------------------------------------------
    let regexp_ctor = it.native("RegExp", 2, |it, this, args| {
        let (source, flags) = match args.first() {
            Some(Value::Object(o)) => {
                if let ObjKind::RegExp { source, flags, .. } = &o.borrow().kind {
                    (source.clone(), flags.clone())
                } else {
                    (it.to_string(&args[0])?, String::new())
                }
            }
            Some(v) if !v.is_undefined() => (it.to_string(v)?, String::new()),
            _ => (String::new(), String::new()),
        };
        // An undefined flags argument keeps the pattern's own flags
        // (`new RegExp(re, undefined)`); it is not the string "undefined".
        let flags = match args.get(1) {
            Some(v) if !v.is_undefined() => it.to_string(v)?,
            _ => flags,
        };
        if let Some(bad) = flags.chars().find(|c| !"dgimsuvy".contains(*c)) {
            return Err(JsError::syntax_error(format!(
                "Invalid flags supplied to RegExp constructor '{flags}' (invalid flag '{bad}')"
            )));
        }
        let obj = match this.as_object() {
            Some(o) if it.constructing => o.clone(),
            _ => Rc::new(RefCell::new(Object {
                shape: crate::value::next_shape_id(),
                version: 0,
                proto: Some(it.intrinsics.regexp_proto.clone()),
                props: Default::default(),
                kind: ObjKind::Ordinary,
                array_holes: None,
                extensible: true,
                proxy: None,
            })),
        };
        set_kind(&obj, ObjKind::RegExp { source, flags, last_index: 0 });
        Ok(Value::Object(obj))
    });
    method!(regexp_proto, "test", 1, |it, this, args| {
        let (src, flags) = it.regexp_parts(&this).ok_or_else(|| JsError::type_error("not a regexp"))?;
        let s = it.to_string(&arg(&args, 0))?;
        let found = regexp_match_at(it, &this, &src, &flags, &s)?;
        Ok(Value::Bool(found.is_some()))
    });
    method!(regexp_proto, "exec", 1, |it, this, args| {
        let (src, flags) = it.regexp_parts(&this).ok_or_else(|| JsError::type_error("not a regexp"))?;
        let s = it.to_string(&arg(&args, 0))?;
        let caps = regexp_match_at(it, &this, &src, &flags, &s)?;
        match caps {
            Some(m) => {
                let arr = it.array_from(match_values(&s, &m));
                if let Some(o) = arr.as_object().cloned() {
                    define_match_extras(it, &o, &s, &m);
                }
                Ok(arr)
            }
            None => Ok(Value::Null),
        }
    });
    method!(regexp_proto, "toString", 0, |it, this, _| Ok(Value::string(it.to_string(&this)?)));
    getter!(regexp_proto, "source", |it, this, _| {
        let (src, _) = it.regexp_parts(&this).ok_or_else(|| JsError::type_error("not a regexp"))?;
        Ok(Value::string(src))
    });
    getter!(regexp_proto, "flags", |it, this, _| {
        let (_, flags) = it.regexp_parts(&this).ok_or_else(|| JsError::type_error("not a regexp"))?;
        Ok(Value::string(flags))
    });
    getter!(regexp_proto, "global", |it, this, _| Ok(Value::Bool(it.regexp_parts(&this).map(|(_, f)| f.contains('g')).unwrap_or(false))));
    getter!(regexp_proto, "ignoreCase", |it, this, _| Ok(Value::Bool(it.regexp_parts(&this).map(|(_, f)| f.contains('i')).unwrap_or(false))));
    getter!(regexp_proto, "multiline", |it, this, _| Ok(Value::Bool(it.regexp_parts(&this).map(|(_, f)| f.contains('m')).unwrap_or(false))));
    getter!(regexp_proto, "dotAll", |it, this, _| Ok(Value::Bool(it.regexp_parts(&this).map(|(_, f)| f.contains('s')).unwrap_or(false))));
    getter!(regexp_proto, "sticky", |it, this, _| Ok(Value::Bool(it.regexp_parts(&this).map(|(_, f)| f.contains('y')).unwrap_or(false))));
    getter!(regexp_proto, "unicode", |it, this, _| Ok(Value::Bool(it.regexp_parts(&this).map(|(_, f)| f.contains('u')).unwrap_or(false))));
    getter!(regexp_proto, "hasIndices", |it, this, _| Ok(Value::Bool(it.regexp_parts(&this).map(|(_, f)| f.contains('d')).unwrap_or(false))));
    let last_index_get = it.native("lastIndex", 0, |_, this, _| {
        let obj = this.as_object().ok_or_else(|| JsError::type_error("not a regexp"))?;
        let idx = match &obj.borrow().kind {
            ObjKind::RegExp { last_index, .. } => *last_index,
            _ => 0,
        };
        Ok(Value::Number(idx as f64))
    });
    let last_index_set = it.native("lastIndex", 1, |_, this, args| {
        if let Some(obj) = this.as_object() {
            if let ObjKind::RegExp { last_index, .. } = &mut obj.borrow_mut().kind {
                *last_index = arg(&args, 0).to_index();
            }
        }
        Ok(Value::Undefined)
    });
    define_accessor(&regexp_proto, "lastIndex", Some(last_index_get), Some(last_index_set), false);
    define(&regexp_proto, "constructor", regexp_ctor.clone());
    if let Some(o) = regexp_ctor.as_object() {
        define(o, "prototype", Value::Object(regexp_proto.clone()));
    }
    it.set_global("RegExp", regexp_ctor);

    // Array iteration protocol. Polyfills feature-detect this before using
    // native Map/Set constructors with their own iterators.
    let array_values_iter = it.native("values", 0, |it, this, _| {
        let values = array_values(&this).or_else(|| array_like_values(&this)).unwrap_or_default();
        Ok(make_iterator(it, values))
    });
    define(&array_proto, "values", array_values_iter.clone());
    define(&array_proto, "@@symbol:Symbol.iterator", array_values_iter);

    // ------------------------------------------------------------------
    // Map / Set
    // ------------------------------------------------------------------
    let map_ctor = it.native("Map", 0, |it, this, args| {
        let obj = match this.as_object() {
            Some(o) if it.constructing => o.clone(),
            _ => Rc::new(RefCell::new(Object {
                shape: crate::value::next_shape_id(),
                version: 0,
                proto: Some(it.intrinsics.map_proto.clone()),
                props: Default::default(),
                kind: ObjKind::Ordinary,
                array_holes: None,
                extensible: true,
                proxy: None,
            })),
        };
        set_kind(&obj, ObjKind::Map(Vec::new()));
        if let Some(Value::Object(init)) = args.first() {
            let entries = it.iterate(&Value::Object(init.clone()))?;
            for e in entries {
                let pair = it.iterate(&e)?;
                let k = pair.first().cloned().unwrap_or(Value::Undefined);
                let v = pair.get(1).cloned().unwrap_or(Value::Undefined);
                if let ObjKind::Map(m) = &mut obj.borrow_mut().kind {
                    if !m.iter().any(|(ek, _)| ek.same_value_zero(&k)) {
                        m.push((k, v));
                    }
                }
            }
        }
        Ok(Value::Object(obj))
    });
    method!(map_proto, "set", 2, |_, this, args| {
        let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Map"))?;
        // Keys are normalised: -0 is stored as +0 (core-js tests exactly
        // this and replaces the whole Map when it fails).
        let key = match arg(&args, 0) {
            Value::Number(n) if n == 0.0 => Value::Number(0.0),
            k => k,
        };
        let value = arg(&args, 1);
        if let ObjKind::Map(m) = &mut obj.borrow_mut().kind {
            if let Some(entry) = m.iter_mut().find(|(k, _)| k.same_value_zero(&key)) {
                entry.1 = value;
            } else {
                m.push((key, value));
            }
        }
        Ok(this)
    });
    method!(map_proto, "get", 1, |_, this, args| {
        let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Map"))?;
        let key = arg(&args, 0);
        if let ObjKind::Map(m) = &obj.borrow().kind {
            Ok(m.iter().find(|(k, _)| k.same_value_zero(&key)).map(|(_, v)| v.clone()).unwrap_or(Value::Undefined))
        } else {
            Ok(Value::Undefined)
        }
    });
    method!(map_proto, "has", 1, |_, this, args| {
        let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Map"))?;
        let key = arg(&args, 0);
        if let ObjKind::Map(m) = &obj.borrow().kind {
            Ok(Value::Bool(m.iter().any(|(k, _)| k.same_value_zero(&key))))
        } else {
            Ok(Value::Bool(false))
        }
    });
    method!(map_proto, "delete", 1, |_, this, args| {
        let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Map"))?;
        let key = arg(&args, 0);
        let mut removed = false;
        if let ObjKind::Map(m) = &mut obj.borrow_mut().kind {
            let before = m.len();
            m.retain(|(k, _)| !k.same_value_zero(&key));
            removed = m.len() != before;
        }
        Ok(Value::Bool(removed))
    });
    method!(map_proto, "clear", 0, |_, this, _| {
        if let Some(obj) = this.as_object() {
            if let ObjKind::Map(m) = &mut obj.borrow_mut().kind {
                m.clear();
            }
        }
        Ok(Value::Undefined)
    });
    method!(map_proto, "forEach", 1, |it, this, args| {
        let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Map"))?;
        let cb = arg(&args, 0);
        let entries = if let ObjKind::Map(m) = &obj.borrow().kind { m.clone() } else { Vec::new() };
        for (k, v) in entries {
            it.call_value(&cb, Value::Undefined, vec![v, k, this.clone()])?;
        }
        Ok(Value::Undefined)
    });
    method!(map_proto, "keys", 0, |it, this, _| {
        let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Map"))?;
        let keys = if let ObjKind::Map(m) = &obj.borrow().kind { m.iter().map(|(k, _)| k.clone()).collect() } else { Vec::new() };
        Ok(make_iterator(it, keys))
    });
    method!(map_proto, "values", 0, |it, this, _| {
        let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Map"))?;
        let vals = if let ObjKind::Map(m) = &obj.borrow().kind { m.iter().map(|(_, v)| v.clone()).collect() } else { Vec::new() };
        Ok(make_iterator(it, vals))
    });
    method!(map_proto, "entries", 0, |it, this, _| {
        let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Map"))?;
        let entries = if let ObjKind::Map(m) = &obj.borrow().kind { m.clone() } else { Vec::new() };
        let pairs: Vec<Value> = entries.into_iter().map(|(k, v)| it.array_from(vec![k, v])).collect();
        Ok(make_iterator(it, pairs))
    });
    getter!(map_proto, "size", |_, this, _| {
        let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Map"))?;
        let len = if let ObjKind::Map(m) = &obj.borrow().kind { m.len() } else { 0 };
        Ok(Value::Number(len as f64))
    });
    let entries_iter = { map_proto.borrow().props.get("entries").map(|p| p.value.clone()) };
    if let Some(entries) = entries_iter {
        define(&map_proto, "@@symbol:Symbol.iterator", entries);
    }
    define(&map_proto, "constructor", map_ctor.clone());
    if let Some(o) = map_ctor.as_object() {
        define(o, "prototype", Value::Object(map_proto.clone()));
    }
    it.set_global("Map", map_ctor.clone());
    it.set_global("WeakMap", map_ctor);

    let set_ctor = it.native("Set", 0, |it, this, args| {
        let obj = match this.as_object() {
            Some(o) if it.constructing => o.clone(),
            _ => Rc::new(RefCell::new(Object {
                shape: crate::value::next_shape_id(),
                version: 0,
                proto: Some(it.intrinsics.set_proto.clone()),
                props: Default::default(),
                kind: ObjKind::Ordinary,
                array_holes: None,
                extensible: true,
                proxy: None,
            })),
        };
        set_kind(&obj, ObjKind::Set(Vec::new()));
        if let Some(v) = args.first() {
            for value in it.iterate(v)? {
                if let ObjKind::Set(s) = &mut obj.borrow_mut().kind {
                    if !s.iter().any(|x| x.same_value_zero(&value)) {
                        s.push(value);
                    }
                }
            }
        }
        Ok(Value::Object(obj))
    });
    method!(set_proto, "add", 1, |_, this, args| {
        let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Set"))?;
        let value = match arg(&args, 0) {
            Value::Number(n) if n == 0.0 => Value::Number(0.0),
            v => v,
        };
        if let ObjKind::Set(s) = &mut obj.borrow_mut().kind {
            if !s.iter().any(|x| x.same_value_zero(&value)) {
                s.push(value);
            }
        }
        Ok(this)
    });
    method!(set_proto, "has", 1, |_, this, args| {
        let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Set"))?;
        let value = arg(&args, 0);
        if let ObjKind::Set(s) = &obj.borrow().kind {
            Ok(Value::Bool(s.iter().any(|x| x.same_value_zero(&value))))
        } else {
            Ok(Value::Bool(false))
        }
    });
    method!(set_proto, "delete", 1, |_, this, args| {
        let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Set"))?;
        let value = arg(&args, 0);
        let mut removed = false;
        if let ObjKind::Set(s) = &mut obj.borrow_mut().kind {
            let before = s.len();
            s.retain(|x| !x.same_value_zero(&value));
            removed = s.len() != before;
        }
        Ok(Value::Bool(removed))
    });
    method!(set_proto, "clear", 0, |_, this, _| {
        if let Some(obj) = this.as_object() {
            if let ObjKind::Set(s) = &mut obj.borrow_mut().kind {
                s.clear();
            }
        }
        Ok(Value::Undefined)
    });
    method!(set_proto, "forEach", 1, |it, this, args| {
        let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Set"))?;
        let cb = arg(&args, 0);
        let values = if let ObjKind::Set(s) = &obj.borrow().kind { s.clone() } else { Vec::new() };
        for v in values {
            it.call_value(&cb, Value::Undefined, vec![v.clone(), v, this.clone()])?;
        }
        Ok(Value::Undefined)
    });
    method!(set_proto, "values", 0, |it, this, _| {
        let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Set"))?;
        let values = if let ObjKind::Set(s) = &obj.borrow().kind { s.clone() } else { Vec::new() };
        Ok(make_iterator(it, values))
    });
    method!(set_proto, "keys", 0, |it, this, _| {
        let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Set"))?;
        let values = if let ObjKind::Set(s) = &obj.borrow().kind { s.clone() } else { Vec::new() };
        Ok(make_iterator(it, values))
    });
    method!(set_proto, "entries", 0, |it, this, _| {
        let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Set"))?;
        let values = if let ObjKind::Set(s) = &obj.borrow().kind { s.clone() } else { Vec::new() };
        let pairs: Vec<Value> = values.into_iter().map(|v| it.array_from(vec![v.clone(), v])).collect();
        Ok(make_iterator(it, pairs))
    });
    getter!(set_proto, "size", |_, this, _| {
        let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Set"))?;
        let len = if let ObjKind::Set(s) = &obj.borrow().kind { s.len() } else { 0 };
        Ok(Value::Number(len as f64))
    });
    let values_iter = { set_proto.borrow().props.get("values").map(|p| p.value.clone()) };
    if let Some(values) = values_iter {
        define(&set_proto, "@@symbol:Symbol.iterator", values);
    }
    define(&set_proto, "constructor", set_ctor.clone());
    if let Some(o) = set_ctor.as_object() {
        define(o, "prototype", Value::Object(set_proto.clone()));
    }
    it.set_global("Set", set_ctor.clone());
    it.set_global("WeakSet", set_ctor);

    // ------------------------------------------------------------------
    // WeakRef / FinalizationRegistry
    // ------------------------------------------------------------------
    // JavaScript cannot observe collection timing, so holding the target
    // strongly is a conforming implementation of WeakRef. Engine code and
    // pages allocate far too little for this to retain significant memory.
    let weak_ref_ctor = it.native("WeakRef", 1, |it, this, args| {
        let obj = match this.as_object() {
            Some(o) if it.constructing => o.clone(),
            _ => Rc::new(RefCell::new(Object {
                shape: crate::value::next_shape_id(),
                version: 0,
                proto: Some(it.intrinsics.object_proto.clone()),
                props: Default::default(),
                kind: ObjKind::Ordinary,
                array_holes: None,
                extensible: true,
                proxy: None,
            })),
        };
        define(&obj, "__weakTarget", arg(&args, 0));
        define(
            &obj,
            "deref",
            it.native("deref", 0, |it, this, _| {
                let target = it.get_member(this, "__weakTarget")?;
                Ok(target)
            }),
        );
        Ok(Value::Object(obj))
    });
    if let Some(o) = weak_ref_ctor.as_object() {
        define(o, "prototype", it.object());
    }
    it.set_global("WeakRef", weak_ref_ctor);

    let finalization_ctor = it.native("FinalizationRegistry", 1, |it, this, _args| {
        let obj = match this.as_object() {
            Some(o) if it.constructing => o.clone(),
            _ => Rc::new(RefCell::new(Object {
                shape: crate::value::next_shape_id(),
                version: 0,
                proto: Some(it.intrinsics.object_proto.clone()),
                props: Default::default(),
                kind: ObjKind::Ordinary,
                array_holes: None,
                extensible: true,
                proxy: None,
            })),
        };
        define(&obj, "register", it.native("register", 2, |_, _, _| Ok(Value::Undefined)));
        define(&obj, "unregister", it.native("unregister", 1, |_, _, _| Ok(Value::Bool(false))));
        define(&obj, "cleanupSome", it.native("cleanupSome", 0, |_, _, _| Ok(Value::Undefined)));
        Ok(Value::Object(obj))
    });
    if let Some(o) = finalization_ctor.as_object() {
        define(o, "prototype", it.object());
    }
    it.set_global("FinalizationRegistry", finalization_ctor);

    // ------------------------------------------------------------------
    // Promise
    // ------------------------------------------------------------------
    let promise_ctor = it.native("Promise", 1, |it, _, args| {
        let (promise, data) = it.new_promise();
        if let Some(executor) = args.first().cloned() {
            let resolve = it.native("resolve", 1, {
                let data = data.clone();
                move |it, _, args| {
                    it.resolve_promise(&data, args.first().cloned().unwrap_or(Value::Undefined));
                    Ok(Value::Undefined)
                }
            });
            let reject = it.native("reject", 1, {
                let data = data.clone();
                move |it, _, args| {
                    it.reject_promise(&data, args.first().cloned().unwrap_or(Value::Undefined));
                    Ok(Value::Undefined)
                }
            });
            if let Err(e) = it.call_value(&executor, Value::Undefined, vec![resolve, reject]) {
                let v = it.error_value(&e);
                it.reject_promise(&data, v);
            }
        }
        Ok(promise)
    });
    method!(promise_proto, "then", 2, |it, this, args| {
        let data = promise_data(&this)?;
        Ok(it.promise_then(&data, arg(&args, 0), arg(&args, 1)))
    });
    method!(promise_proto, "catch", 1, |it, this, args| {
        let data = promise_data(&this)?;
        Ok(it.promise_then(&data, Value::Undefined, arg(&args, 0)))
    });
    method!(promise_proto, "finally", 1, |it, this, args| {
        let data = promise_data(&this)?;
        let cb = arg(&args, 0);
        let on_f = it.native("", 1, {
            let cb = cb.clone();
            move |it, _, args| {
                if cb.is_callable() {
                    it.call_value(&cb, Value::Undefined, vec![])?;
                }
                Ok(args.first().cloned().unwrap_or(Value::Undefined))
            }
        });
        let on_r = it.native("", 1, {
            let cb = cb.clone();
            move |it, _, args| {
                if cb.is_callable() {
                    it.call_value(&cb, Value::Undefined, vec![])?;
                }
                Err(JsError::throw(args.first().cloned().unwrap_or(Value::Undefined)))
            }
        });
        Ok(it.promise_then(&data, on_f, on_r))
    });
    define(&promise_proto, "constructor", promise_ctor.clone());
    if let Some(o) = promise_ctor.as_object() {
        define(o, "prototype", Value::Object(promise_proto.clone()));
        define(o, "resolve", it.native("resolve", 1, |it, _, args| {
            let v = arg(&args, 0);
            if matches!(v.as_object().map(|o| matches!(o.borrow().kind, ObjKind::Promise(_))), Some(true)) {
                return Ok(v);
            }
            let (p, data) = it.new_promise();
            it.resolve_promise(&data, v);
            Ok(p)
        }));
        define(o, "reject", it.native("reject", 1, |it, _, args| {
            let (p, data) = it.new_promise();
            it.reject_promise(&data, arg(&args, 0));
            Ok(p)
        }));
        define(o, "all", it.native("all", 1, |it, _, args| {
            let list = it.iterate(&arg(&args, 0))?;
            let (result, result_data) = it.new_promise();
            let n = list.len();
            if n == 0 {
                it.resolve_promise(&result_data, it.array_from(Vec::new()));
                return Ok(result);
            }
            let state = Rc::new(RefCell::new((vec![Value::Undefined; n], 0usize)));
            for (i, v) in list.into_iter().enumerate() {
                let entry = it.native("", 1, {
                    let state = state.clone();
                    let result_data = result_data.clone();
                    move |it, _, args| {
                        let value = args.first().cloned().unwrap_or(Value::Undefined);
                        let done = {
                            let mut s = state.borrow_mut();
                            s.0[i] = value;
                            s.1 += 1;
                            s.1 == s.0.len()
                        };
                        if done {
                            let values = state.borrow().0.clone();
                            it.resolve_promise(&result_data, it.array_from(values));
                        }
                        Ok(Value::Undefined)
                    }
                });
                let rejected = it.native("", 1, {
                    let result_data = result_data.clone();
                    move |it, _, args| {
                        it.reject_promise(&result_data, args.first().cloned().unwrap_or(Value::Undefined));
                        Ok(Value::Undefined)
                    }
                });
                let p = if matches!(v.as_object().map(|o| matches!(o.borrow().kind, ObjKind::Promise(_))), Some(true)) {
                    v
                } else {
                    let (p, d) = it.new_promise();
                    it.resolve_promise(&d, v);
                    p
                };
                if let Ok(data) = promise_data(&p) {
                    it.promise_then(&data, entry, rejected);
                }
            }
            Ok(result)
        }));
        define(o, "allSettled", it.native("allSettled", 1, |it, _, args| {
            let list = it.iterate(&arg(&args, 0))?;
            let (result, result_data) = it.new_promise();
            let n = list.len();
            if n == 0 {
                it.resolve_promise(&result_data, it.array_from(Vec::new()));
                return Ok(result);
            }
            let state = Rc::new(RefCell::new((vec![Value::Undefined; n], 0usize)));
            for (i, v) in list.into_iter().enumerate() {
                let make_handler = |status: &'static str| -> Value {
                    let state = state.clone();
                    let result_data = result_data.clone();
                    it.native("", 1, move |it, _, args| {
                        let value = args.first().cloned().unwrap_or(Value::Undefined);
                        let entry = it.object();
                        if let Some(eo) = entry.as_object() {
                            define(eo, "status", Value::string(status));
                            if status == "fulfilled" {
                                define(eo, "value", value);
                            } else {
                                define(eo, "reason", value);
                            }
                        }
                        let done = {
                            let mut s = state.borrow_mut();
                            s.0[i] = entry;
                            s.1 += 1;
                            s.1 == s.0.len()
                        };
                        if done {
                            let values = state.borrow().0.clone();
                            it.resolve_promise(&result_data, it.array_from(values));
                        }
                        Ok(Value::Undefined)
                    })
                };
                let fulfilled = make_handler("fulfilled");
                let rejected = make_handler("rejected");
                let p = if matches!(v.as_object().map(|o| matches!(o.borrow().kind, ObjKind::Promise(_))), Some(true)) {
                    v
                } else {
                    let (p, d) = it.new_promise();
                    it.resolve_promise(&d, v);
                    p
                };
                if let Ok(data) = promise_data(&p) {
                    it.promise_then(&data, fulfilled, rejected);
                }
            }
            Ok(result)
        }));
        define(o, "any", it.native("any", 1, |it, _, args| {
            let list = it.iterate(&arg(&args, 0))?;
            let (result, result_data) = it.new_promise();
            let n = list.len();
            if n == 0 {
                let err = it.make_error("AggregateError", "All promises were rejected");
                it.reject_promise(&result_data, err);
                return Ok(result);
            }
            let errors: Rc<RefCell<(Vec<Value>, usize)>> = Rc::new(RefCell::new((Vec::new(), n)));
            for v in list {
                let errors = errors.clone();
                let ok_data = result_data.clone();
                let ok = it.native("", 1, move |it, _, args| {
                    it.resolve_promise(&ok_data, args.first().cloned().unwrap_or(Value::Undefined));
                    Ok(Value::Undefined)
                });
                let fail = it.native("", 1, {
                    let errors = errors.clone();
                    let result_data = result_data.clone();
                    move |it, _, args| {
                        let all_failed = {
                            let mut e = errors.borrow_mut();
                            e.0.push(args.first().cloned().unwrap_or(Value::Undefined));
                            e.1 = e.1.saturating_sub(1);
                            e.1 == 0
                        };
                        if all_failed {
                            let err = it.make_error("AggregateError", "All promises were rejected");
                            it.reject_promise(&result_data, err);
                        }
                        Ok(Value::Undefined)
                    }
                });
                let p = if matches!(v.as_object().map(|o| matches!(o.borrow().kind, ObjKind::Promise(_))), Some(true)) {
                    v
                } else {
                    let (p, d) = it.new_promise();
                    it.resolve_promise(&d, v);
                    p
                };
                if let Ok(data) = promise_data(&p) {
                    it.promise_then(&data, ok, fail);
                }
            }
            Ok(result)
        }));
        define(o, "race", it.native("race", 1, |it, _, args| {
            let list = it.iterate(&arg(&args, 0))?;
            let (result, result_data) = it.new_promise();
            for v in list {
                let resolve = it.native("", 1, {
                    let d = result_data.clone();
                    move |it, _, args| {
                        it.resolve_promise(&d, args.first().cloned().unwrap_or(Value::Undefined));
                        Ok(Value::Undefined)
                    }
                });
                let reject = it.native("", 1, {
                    let d = result_data.clone();
                    move |it, _, args| {
                        it.reject_promise(&d, args.first().cloned().unwrap_or(Value::Undefined));
                        Ok(Value::Undefined)
                    }
                });
                let p = if matches!(v.as_object().map(|o| matches!(o.borrow().kind, ObjKind::Promise(_))), Some(true)) {
                    v
                } else {
                    let (p, d) = it.new_promise();
                    it.resolve_promise(&d, v);
                    p
                };
                if let Ok(data) = promise_data(&p) {
                    it.promise_then(&data, resolve, reject);
                }
            }
            Ok(result)
        }));
        // ES2024 `Promise.withResolvers`: the standard way to hand a
        // promise's resolve/reject pair to code that settles it later (used by
        // app registries that resolve once a lazily loaded chunk arrives).
        define(o, "withResolvers", it.native("withResolvers", 0, |it, _, _| {
            let (promise, data) = it.new_promise();
            let resolve = it.native("", 1, {
                let d = data.clone();
                move |it, _, args| {
                    it.resolve_promise(&d, args.first().cloned().unwrap_or(Value::Undefined));
                    Ok(Value::Undefined)
                }
            });
            let reject = it.native("", 1, {
                let d = data.clone();
                move |it, _, args| {
                    it.reject_promise(&d, args.first().cloned().unwrap_or(Value::Undefined));
                    Ok(Value::Undefined)
                }
            });
            let out = new_object(None);
            define(&out, "promise", promise);
            define(&out, "resolve", resolve);
            define(&out, "reject", reject);
            Ok(Value::Object(out))
        }));
    }
    it.set_global("Promise", promise_ctor);

    // ------------------------------------------------------------------
    // Globals, timers, fetch, encoding
    // ------------------------------------------------------------------
    it.set_global("Object", object_ctor);
    // Reflect is part of the standard object-model surface. Libraries use it
    // heavily for proxy traps and receiver-preserving property access.
    let reflect = it.object();
    if let Some(r) = reflect.as_object().cloned() {
        define(&r, "get", it.native("get", 2, |it, _, args| {
            let target = arg(&args, 0);
            let key = it.to_property_key(&arg(&args, 1))?;
            let receiver = args.get(2).cloned().unwrap_or_else(|| target.clone());
            match target.as_object() {
                Some(obj) => it.get_from_object(obj, &key, &receiver),
                None => it.get_member(target, &key),
            }
        }));
        define(&r, "set", it.native("set", 3, |it, _, args| {
            let target = arg(&args, 0);
            let key = it.to_property_key(&arg(&args, 1))?;
            let value = arg(&args, 2);
            if target.as_object().is_some() {
                it.set_member(target, &key, value)?;
                return Ok(Value::Bool(true));
            }
            Ok(Value::Bool(false))
        }));
        define(&r, "has", it.native("has", 2, |it, _, args| {
            let target = arg(&args, 0);
            let key = it.to_property_key(&arg(&args, 1))?;
            match target.as_object() {
                Some(o) => Ok(Value::Bool(it.has_property_of(&o.clone(), &key)?)),
                None => Err(JsError::type_error("Reflect.has called on non-object")),
            }
        }));
        define(&r, "deleteProperty", it.native("deleteProperty", 2, |it, _, args| {
            let target = arg(&args, 0);
            let key = it.to_property_key(&arg(&args, 1))?;
            Ok(Value::Bool(it.delete_member(&target, &key)))
        }));
        // Every own key, enumerable or not, symbols last; a proxy answers
        // through its `ownKeys` trap.
        define(&r, "ownKeys", it.native("ownKeys", 1, |it, _, args| {
            let Some(o) = arg(&args, 0).as_object().cloned() else {
                return Err(JsError::type_error("Reflect.ownKeys called on non-object"));
            };
            let proxy = o.borrow().proxy.clone();
            if let Some((target, handler)) = proxy {
                if let Some(trap) = it.proxy_trap(&handler, "ownKeys")? {
                    return it.call_value(&trap, Value::Object(handler), vec![Value::Object(target)]);
                }
                let inner = it.get_member(Value::Object(it.global.clone()), "Reflect")?;
                let f = it.get_member(inner, "ownKeys")?;
                return it.call_value(&f, Value::Undefined, vec![Value::Object(target)]);
            }
            let mut keys: Vec<String> = Vec::new();
            match &o.borrow().kind {
                ObjKind::Array(v) => keys.extend((0..v.len()).map(|i| i.to_string())),
                ObjKind::StringObj(st) => keys.extend((0..st.chars().count()).map(|i| i.to_string())),
                _ => {}
            }
            let mut indices: Vec<(usize, String)> = Vec::new();
            let mut strings = Vec::new();
            let mut symbols = Vec::new();
            for k in o.borrow().props.keys() {
                if keys.contains(k) {
                    continue;
                }
                if k.starts_with("@@symbol:") {
                    symbols.push(k.clone());
                } else if let Some(i) = crate::value::parse_index(k) {
                    indices.push((i, k.clone()));
                } else {
                    strings.push(k.clone());
                }
            }
            indices.sort_by_key(|(i, _)| *i);
            keys.extend(indices.into_iter().map(|(_, k)| k));
            keys.extend(strings);
            keys.extend(symbols);
            Ok(it.array_from(keys.into_iter().map(Value::string).collect()))
        }));
        define(&r, "getPrototypeOf", it.native("getPrototypeOf", 1, |_, _, args| {
            Ok(arg(&args, 0)
                .as_object()
                .and_then(|o| o.borrow().proto.clone())
                .map(Value::Object)
                .unwrap_or(Value::Null))
        }));
        define(&r, "setPrototypeOf", it.native("setPrototypeOf", 2, |_, _, args| {
            let target = arg(&args, 0);
            let proto = arg(&args, 1).as_object().cloned();
            if let Some(o) = target.as_object() {
                set_object_proto(&o, proto);
                Ok(Value::Bool(true))
            } else {
                Ok(Value::Bool(false))
            }
        }));
        define(&r, "apply", it.native("apply", 3, |it, _, args| {
            let f = arg(&args, 0);
            let this = arg(&args, 1);
            let list = args.get(2).map(|v| it.iterate(v)).transpose()?.unwrap_or_default();
            it.call_value(&f, this, list)
        }));
        define(&r, "construct", it.native("construct", 2, |it, _, args| {
            let list = args.get(1).map(|v| it.iterate(v)).transpose()?.unwrap_or_default();
            let new_target = args.get(2).filter(|v| v.is_callable()).cloned();
            it.construct_with_new_target(&arg(&args, 0), list, new_target)
        }));
        define(&r, "defineProperty", it.native("defineProperty", 3, |it, _, args| {
            let target = arg(&args, 0);
            let key = it.to_property_key(&arg(&args, 1))?;
            match target.as_object() {
                Some(o) => {
                    apply_descriptor(it, &o, &key, &arg(&args, 2))?;
                    Ok(Value::Bool(true))
                }
                None => Ok(Value::Bool(false)),
            }
        }));
        define(&r, "getOwnPropertyDescriptor", it.native("getOwnPropertyDescriptor", 2, |it, _, args| {
            let key = it.to_property_key(&arg(&args, 1))?;
            let prop = match arg(&args, 0).as_object().and_then(|o| own_prop(&o, &key)) {
                Some(p) => p,
                None => return Ok(Value::Undefined),
            };
            let d = it.object();
            if let Some(o) = d.as_object() {
                if let Some(get) = prop.get.clone() { define(o, "get", get); }
                if let Some(set) = prop.set.clone() { define(o, "set", set); }
                if prop.get.is_none() {
                    define(o, "value", prop.value.clone());
                    define(o, "writable", Value::Bool(prop.writable));
                }
                define(o, "enumerable", Value::Bool(prop.enumerable));
                define(o, "configurable", Value::Bool(prop.configurable));
            }
            Ok(d)
        }));
        define(&r, "isExtensible", it.native("isExtensible", 1, |_, _, args| {
            match arg(&args, 0).as_object() {
                Some(o) => Ok(Value::Bool(o.borrow().extensible)),
                None => Err(JsError::type_error("Reflect.isExtensible called on non-object")),
            }
        }));
        define(&r, "preventExtensions", it.native("preventExtensions", 1, |_, _, args| {
            match arg(&args, 0).as_object() {
                Some(o) => {
                    prevent_extensions(&o);
                    Ok(Value::Bool(true))
                }
                None => Err(JsError::type_error("Reflect.preventExtensions called on non-object")),
            }
        }));
    }
    it.set_global("Reflect", reflect);
    it.set_global("Function", function_ctor);
    it.set_global("Array", array_ctor);
    it.set_global("String", string_ctor);
    it.set_global("Number", number_ctor);
    let bigint_ctor = it.native("BigInt", 1, |_, _, args| {
        let v = arg(&args, 0);
        match &v {
            Value::BigInt(n) => Ok(Value::BigInt(*n)),
            Value::Bool(b) => Ok(Value::BigInt(if *b { 1 } else { 0 })),
            Value::Number(n) => {
                if !n.is_finite() || n.fract() != 0.0 {
                    return Err(JsError::range_error(
                        "The number cannot be converted to a BigInt because it is not an integer",
                    ));
                }
                if *n < i128::MIN as f64 || *n > i128::MAX as f64 {
                    return Err(JsError::range_error("BigInt out of range"));
                }
                Ok(Value::BigInt(*n as i128))
            }
            Value::String(text) => {
                let t = text.trim();
                // StringToBigInt: an empty or all-whitespace string is 0n.
                if t.is_empty() {
                    return Ok(Value::BigInt(0));
                }
                let (negative, body) = match t.strip_prefix('-') {
                    Some(rest) => (true, rest),
                    None => (false, t.strip_prefix('+').unwrap_or(t)),
                };
                let (radix, digits) = if let Some(d) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
                    (16, d)
                } else if let Some(d) = body.strip_prefix("0o").or_else(|| body.strip_prefix("0O")) {
                    (8, d)
                } else if let Some(d) = body.strip_prefix("0b").or_else(|| body.strip_prefix("0B")) {
                    (2, d)
                } else {
                    (10, body)
                };
                let parsed = if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
                    None
                } else {
                    i128::from_str_radix(digits, radix).ok()
                };
                match parsed {
                    Some(n) => Ok(Value::BigInt(if negative { -n } else { n })),
                    None => Err(JsError::syntax_error(
                        "Cannot convert the string to a BigInt",
                    )),
                }
            }
            _ => Err(JsError::type_error("Cannot convert value to a BigInt")),
        }
    });
    {
        let proto = it.intrinsics.bigint_proto.clone();
        define(&proto, "toString", it.native("toString", 0, |it, this, args| {
            let n = match this {
                Value::BigInt(n) => n,
                _ => return Err(JsError::type_error("BigInt.prototype.toString requires that 'this' be a BigInt")),
            };
            let radix = match args.first() {
                Some(v) if !v.is_undefined() => it.to_number_value(v)? as u32,
                _ => 10,
            };
            if !(2..=36).contains(&radix) {
                return Err(JsError::range_error("toString() radix must be between 2 and 36"));
            }
            Ok(Value::string(bigint_to_radix(n, radix)))
        }));
        define(&proto, "toLocaleString", it.native("toLocaleString", 0, |_, this, _| {
            Ok(Value::string(match this {
                Value::BigInt(n) => n.to_string(),
                _ => String::new(),
            }))
        }));
        define(&proto, "valueOf", it.native("valueOf", 0, |_, this, _| Ok(this)));
        define(&proto, "@@symbol:Symbol.toStringTag", Value::string("BigInt"));
        define(&proto, "constructor", bigint_ctor.clone());
        if let Some(o) = bigint_ctor.as_object() {
            define(o, "prototype", Value::Object(proto));
        }
    }
    it.set_global("BigInt", bigint_ctor);
    it.set_global("Boolean", boolean_ctor);
    it.set_global("globalThis", Value::Object(it.global.clone()));
    it.set_global("undefined", Value::Undefined);
    it.set_global("NaN", Value::Number(f64::NAN));
    it.set_global("Infinity", Value::Number(f64::INFINITY));
    it.set_global("parseInt", it.native("parseInt", 2, |it, _, args| {
        Ok(Value::Number(parse_int_js(&it.to_string(&arg(&args, 0))?, arg(&args, 1).to_number() as u32)))
    }));
    it.set_global("parseFloat", it.native("parseFloat", 1, |it, _, args| {
        Ok(Value::Number(parse_float_js(&it.to_string(&arg(&args, 0))?)))
    }));
    it.set_global("isNaN", it.native("isNaN", 1, |it, _, args| {
        Ok(Value::Bool(it.to_number_value(&arg(&args, 0))?.is_nan()))
    }));
    it.set_global("isFinite", it.native("isFinite", 1, |it, _, args| {
        Ok(Value::Bool(it.to_number_value(&arg(&args, 0))?.is_finite()))
    }));
    it.set_global("setTimeout", it.native("setTimeout", 2, |it, _, args| {
        let cb = arg(&args, 0);
        let delay = arg(&args, 1).to_number();
        Ok(Value::Number(it.add_timer(cb, delay, false, args.iter().skip(2).cloned().collect())))
    }));
    it.set_global("setInterval", it.native("setInterval", 2, |it, _, args| {
        let cb = arg(&args, 0);
        let delay = arg(&args, 1).to_number();
        Ok(Value::Number(it.add_timer(cb, delay, true, args.iter().skip(2).cloned().collect())))
    }));
    it.set_global("clearTimeout", it.native("clearTimeout", 1, |it, _, args| {
        it.clear_timer(arg(&args, 0).to_number());
        Ok(Value::Undefined)
    }));
    it.set_global("clearInterval", it.native("clearInterval", 1, |it, _, args| {
        it.clear_timer(arg(&args, 0).to_number());
        Ok(Value::Undefined)
    }));
    it.set_global("structuredClone", it.native("structuredClone", 1, |it, _, args| {
        clone_structured(it, &arg(&args, 0), 0)
    }));
    // `DOMException` (Web IDL): platform APIs and libraries throw it, and
    // React's DOM client constructs one while setting up a root.
    {
        let proto = new_object(Some(it.intrinsics.error_proto.clone()));
        define(&proto, "name", Value::string("Error"));
        define(&proto, "message", Value::string(""));
        let legacy: [(&str, f64); 24] = [
            ("INDEX_SIZE_ERR", 1.0),
            ("DOMSTRING_SIZE_ERR", 2.0),
            ("HIERARCHY_REQUEST_ERR", 3.0),
            ("WRONG_DOCUMENT_ERR", 4.0),
            ("INVALID_CHARACTER_ERR", 5.0),
            ("NO_DATA_ALLOWED_ERR", 6.0),
            ("NO_MODIFICATION_ALLOWED_ERR", 7.0),
            ("NOT_FOUND_ERR", 8.0),
            ("NOT_SUPPORTED_ERR", 9.0),
            ("INUSE_ATTRIBUTE_ERR", 10.0),
            ("INVALID_STATE_ERR", 11.0),
            ("SYNTAX_ERR", 12.0),
            ("INVALID_MODIFICATION_ERR", 13.0),
            ("NAMESPACE_ERR", 14.0),
            ("INVALID_ACCESS_ERR", 15.0),
            ("VALIDATION_ERR", 16.0),
            ("TYPE_MISMATCH_ERR", 17.0),
            ("SECURITY_ERR", 18.0),
            ("NETWORK_ERR", 19.0),
            ("ABORT_ERR", 20.0),
            ("URL_MISMATCH_ERR", 21.0),
            ("QUOTA_EXCEEDED_ERR", 22.0),
            ("TIMEOUT_ERR", 23.0),
            ("DATA_CLONE_ERR", 25.0),
        ];
        // Legacy `code` values, which are stable per name in the spec.
        let code_for = |name: &str| -> f64 {
            match name {
                "IndexSizeError" => 1.0,
                "HierarchyRequestError" => 3.0,
                "WrongDocumentError" => 4.0,
                "InvalidCharacterError" => 5.0,
                "NoModificationAllowedError" => 7.0,
                "NotFoundError" => 8.0,
                "NotSupportedError" => 9.0,
                "InvalidStateError" => 11.0,
                "SyntaxError" => 12.0,
                "InvalidModificationError" => 13.0,
                "NamespaceError" => 14.0,
                "InvalidAccessError" => 15.0,
                "TypeMismatchError" => 17.0,
                "SecurityError" => 18.0,
                "NetworkError" => 19.0,
                "AbortError" => 20.0,
                "URLMismatchError" => 21.0,
                "QuotaExceededError" => 22.0,
                "TimeoutError" => 23.0,
                "InvalidNodeTypeError" => 24.0,
                "DataCloneError" => 25.0,
                _ => 0.0,
            }
        };
        for (name, value) in legacy {
            define(&proto, name, Value::Number(value));
        }
        define(&proto, "toString", it.native("toString", 0, |it, this, _| {
            let name = it.get_member(this.clone(), "name")?;
            let name = it.to_string(&name)?;
            let message = it.get_member(this, "message")?;
            let message = it.to_string(&message)?;
            if message.is_empty() {
                Ok(Value::string(name))
            } else {
                Ok(Value::string(format!("{name}: {message}")))
            }
        }));
        let exception_proto = proto.clone();
        let ctor = it.native("DOMException", 2, move |it, _, args| {
            let message = match args.first() {
                Some(v) if !matches!(v, Value::Undefined) => it.to_string(v)?,
                _ => String::new(),
            };
            let name = match args.get(1) {
                Some(v) if !matches!(v, Value::Undefined) && !matches!(v, Value::Null) => it.to_string(v)?,
                _ => "Error".to_string(),
            };
            let obj = new_object(Some(exception_proto.clone()));
            define(&obj, "name", Value::string(name.clone()));
            define(&obj, "message", Value::string(message.clone()));
            define(&obj, "code", Value::Number(code_for(&name)));
            if !message.is_empty() {
                define(&obj, "stack", Value::string(format!("{name}: {message}")));
            }
            Ok(Value::Object(obj))
        });
        if let Some(o) = ctor.as_object() {
            define(o, "prototype", Value::Object(proto.clone()));
            for (name, value) in legacy {
                define(o, name, Value::Number(value));
            }
        }
        define(&proto, "constructor", ctor.clone());
        it.set_global("DOMException", ctor);
    }
    // `reportError()` reports an exception to the console without throwing
    // it, which is how bundlers surface errors from async callbacks.
    it.set_global("reportError", it.native("reportError", 1, |it, _, args| {
        let value = arg(&args, 0);
        let message = it.to_string(&value).unwrap_or_else(|_| "Uncaught error".into());
        it.host.log("error", &format!("Uncaught {message}"));
        Ok(Value::Undefined)
    }));
    it.set_global("queueMicrotask", it.native("queueMicrotask", 1, |it, _, args| {
        let cb = arg(&args, 0);
        it.microtasks.push_back(Box::new(move |it: &mut Interp| {
            it.call_value(&cb, Value::Undefined, vec![])?;
            Ok(())
        }));
        Ok(Value::Undefined)
    }));
    it.set_global("fetch", it.native("fetch", 1, |it, _, args| {
        let input = arg(&args, 0);
        // `fetch(input, init)` also accepts a Request; stringifying one yields
        // "[object Object]" and the request goes to a nonsense URL.
        let request_like = input.as_object().is_some();
        let is_request = request_like
            && it
                .get_member(input.clone(), "__isRequest")
                .map(|v| v.truthy())
                .unwrap_or(false);
        let url = if is_request {
            it.get_member(input.clone(), "__req_url")
                .ok()
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_default()
        } else if request_like {
            match it.get_member(input.clone(), "url") {
                Ok(v) if v.as_str().is_some() => it.to_string(&v)?,
                _ => match it.get_member(input.clone(), "href") {
                    Ok(v) if v.as_str().is_some() => it.to_string(&v)?,
                    _ => it.to_string(&input)?,
                },
            }
        } else {
            it.to_string(&input)?
        };
        let mut method = "GET".to_string();
        let mut headers: Vec<(String, String)> = Vec::new();
        let mut body: Option<Vec<u8>> = None;
        let mut redirect = "follow".to_string();
        let mut mode = "cors".to_string();
        let mut credentials = "same-origin".to_string();
        let mut signal: Option<Value> = None;
        if is_request {
            // Read the Request's internal state, not its public properties:
            // page code can shadow `url`, `method` or `body` with
            // Object.defineProperty; native fetch still uses the original
            // request slots (YouTube probes this before booting).
            if let Ok(m) = it.get_member(input.clone(), "__req_method") {
                if let Some(m) = m.as_str() {
                    if !m.is_empty() {
                        method = m.to_uppercase();
                    }
                }
            }
            if let Ok(h) = it.get_member(input.clone(), "__req_headers") {
                if !h.is_nullish() {
                    headers = header_init_pairs(it, Some(h))?;
                }
            }
            if let Ok(m) = it.get_member(input.clone(), "__req_mode") {
                if let Some(m) = m.as_str() {
                    mode = m.to_string();
                }
            }
            if let Ok(c) = it.get_member(input.clone(), "__req_credentials") {
                if let Some(c) = c.as_str() {
                    credentials = c.to_string();
                }
            }
            if let Ok(r) = it.get_member(input.clone(), "__req_redirect") {
                if let Some(r) = r.as_str() {
                    redirect = r.to_string();
                }
            }
            if let Ok(b) = it.get_member(input.clone(), "__body_bytes") {
                if let Some(items) = array_values(&b) {
                    if !items.is_empty() {
                        body = Some(items.iter().map(|v| v.to_index() as u8).collect());
                    }
                }
            }
            if body.is_none() {
                if let Ok(b) = it.get_member(input.clone(), "__body") {
                    if let Some(b) = b.as_str() {
                        if !b.is_empty() {
                            body = Some(b.as_bytes().to_vec());
                        }
                    }
                }
            }
        } else if request_like {
            if let Ok(m) = it.get_member(input.clone(), "method") {
                if let Some(m) = m.as_str() {
                    if !m.is_empty() {
                        method = m.to_uppercase();
                    }
                }
            }
            if let Ok(h) = it.get_member(input.clone(), "headers") {
                if !h.is_nullish() {
                    headers = header_init_pairs(it, Some(h))?;
                }
            }
            if let Ok(m) = it.get_member(input.clone(), "mode") {
                if let Some(m) = m.as_str() {
                    mode = m.to_string();
                }
            }
            if let Ok(c) = it.get_member(input.clone(), "credentials") {
                if let Some(c) = c.as_str() {
                    credentials = c.to_string();
                }
            }
        }
        if let Some(opts) = args.get(1).and_then(|v| v.as_object()) {
            let opts_value = Value::Object(opts.clone());
            if let Ok(r) = it.get_member(opts_value.clone(), "redirect") {
                if let Some(r) = r.as_str() {
                    redirect = r.to_string();
                }
            }
            if let Ok(m) = it.get_member(opts_value.clone(), "mode") {
                if let Some(m) = m.as_str() {
                    mode = m.to_string();
                }
            }
            if let Ok(c) = it.get_member(opts_value.clone(), "credentials") {
                if let Some(c) = c.as_str() {
                    credentials = c.to_string();
                }
            }
            if let Ok(s) = it.get_member(opts_value.clone(), "signal") {
                if !s.is_nullish() {
                    signal = Some(s);
                }
            }
            if let Ok(m) = it.get_member(opts_value.clone(), "method") {
                if !m.is_undefined() {
                    method = it.to_string(&m)?.to_uppercase();
                }
            }
            if let Ok(b) = it.get_member(opts_value.clone(), "body") {
                if !b.is_undefined() {
                    body = Some(it.request_body_bytes(&b)?);
                }
            }
            if let Ok(h) = it.get_member(opts_value, "headers") {
                if !h.is_nullish() {
                    headers = header_init_pairs(it, Some(h))?;
                }
            }
        }
        if std::env::var_os("VEYRA_DEBUG_FETCH").is_some() {
            eprintln!(
                "  fetch-builtin {method} {} headers={} request_like={} body={}",
                &url.chars().take(70).collect::<String>(),
                headers.len(),
                request_like,
                body.as_ref().map(|b| b.len()).unwrap_or(0)
            );
        }
        if let Some(sig) = &signal {
            if it.get_member(sig.clone(), "aborted").map(|v| v.truthy()).unwrap_or(false) {
                let (p, d) = it.new_promise();
                let err = it.make_error("AbortError", "The operation was aborted.");
                it.reject_promise(&d, err);
                return Ok(p);
            }
        }
        match it
            .host
            .fetch(&method, &url, &headers, body.as_deref(), &redirect, &mode, &credentials)
        {
            Ok(resp) => {
                if let Some(sig) = &signal {
                    if it.get_member(sig.clone(), "aborted").map(|v| v.truthy()).unwrap_or(false) {
                        let (p, d) = it.new_promise();
                        let err = it.make_error("AbortError", "The operation was aborted.");
                        it.reject_promise(&d, err);
                        return Ok(p);
                    }
                }
                let response = make_response(it, resp);
                let (p, d) = it.new_promise();
                it.resolve_promise(&d, response);
                Ok(p)
            }
            Err(msg) => {
                let (p, d) = it.new_promise();
                let err = it.make_error("TypeError", &format!("fetch failed: {msg}"));
                it.reject_promise(&d, err);
                Ok(p)
            }
        }
    }));
    it.set_global("encodeURIComponent", it.native("encodeURIComponent", 1, |it, _, args| {
        Ok(Value::string(percent_encode(&it.to_string(&arg(&args, 0))?, false)))
    }));
    it.set_global("decodeURIComponent", it.native("decodeURIComponent", 1, |it, _, args| {
        Ok(Value::string(percent_decode(&it.to_string(&arg(&args, 0))?)))
    }));
    it.set_global("encodeURI", it.native("encodeURI", 1, |it, _, args| {
        Ok(Value::string(percent_encode(&it.to_string(&arg(&args, 0))?, true)))
    }));
    it.set_global("decodeURI", it.native("decodeURI", 1, |it, _, args| {
        Ok(Value::string(percent_decode(&it.to_string(&arg(&args, 0))?)))
    }));
    // atob/btoa work on "binary strings": one character per byte (Latin-1),
    // not UTF-8. Decoding a base64 image or key through UTF-8 turned every
    // byte above 0x7F into U+FFFD.
    it.set_global("btoa", it.native("btoa", 1, |it, _, args| {
        let text = it.to_string(&arg(&args, 0))?;
        let mut bytes = Vec::with_capacity(text.len());
        for c in text.chars() {
            if c as u32 > 0xFF {
                return Err(dom_exception(
                    it,
                    "InvalidCharacterError",
                    "Failed to execute 'btoa' on 'Window': The string to be encoded contains characters outside of the Latin1 range.",
                ));
            }
            bytes.push(c as u32 as u8);
        }
        Ok(Value::string(base64_encode(&bytes)))
    }));
    it.set_global("atob", it.native("atob", 1, |it, _, args| {
        let s = it.to_string(&arg(&args, 0))?;
        match forgiving_base64_decode(&s) {
            Some(bytes) => Ok(Value::string(bytes.iter().map(|&b| b as char).collect::<String>())),
            None => Err(dom_exception(
                it,
                "InvalidCharacterError",
                "Failed to execute 'atob' on 'Window': The string to be decoded is not correctly encoded.",
            )),
        }
    }));

    // ------------------------------------------------------------------
    // URL / URLSearchParams
    // ------------------------------------------------------------------
    let url_ctor = it.native("URL", 1, |it, this, args| {
        let input = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
        let parsed = if let Some(base) = args.get(1).filter(|v| !v.is_undefined() && !v.is_null()) {
            let base = it.to_string(base)?;
            veyra_common::Url::parse(&base).map(|b| b.resolve(&input))
        } else {
            veyra_common::Url::parse(&input)
        };
        let url = parsed.ok_or_else(|| JsError::type_error("Invalid URL"))?;
        let obj = match this.as_object() {
            Some(o) if it.constructing => Value::Object(o.clone()),
            _ => it.object(),
        };
        populate_url(it, &obj, &url);
        Ok(obj)
    });
    if let Some(o) = url_ctor.as_object() {
        define(o, "canParse", it.native("canParse", 1, |it, _, args| {
            let input = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let parsed = if let Some(base) = args.get(1).filter(|v| !v.is_undefined()) {
                let base = it.to_string(base)?;
                veyra_common::Url::parse(&base).map(|b| b.resolve(&input))
            } else {
                veyra_common::Url::parse(&input)
            };
            Ok(Value::Bool(parsed.is_some()))
        }));
    }
    it.set_global("URL", url_ctor);

    let params_ctor = it.native("URLSearchParams", 0, |it, this, args| {
        let obj = match this.as_object() {
            Some(o) if it.constructing => Value::Object(o.clone()),
            _ => it.object(),
        };
        let entries: Vec<(String, String)> = match args.first() {
            Some(Value::String(s)) => parse_query(s),
            Some(Value::Object(o)) => {
                // A URLSearchParams instance keeps its own entries.
                if let Ok(existing) = it.get_member(Value::Object(o.clone()), "__entries") {
                    if !existing.is_undefined() {
                        params_entries(it, &existing)
                    } else {
                        own_key_values(o)
                            .into_iter()
                            .map(|(k, v)| Ok((k, it.to_string(&v)?)))
                            .collect::<Result<Vec<_>, JsError>>()?
                    }
                } else {
                    Vec::new()
                }
            }
            _ => Vec::new(),
        };
        set_params_entries(it, &obj, &entries);
        Ok(obj)
    });
    if let Some(o) = params_ctor.as_object().cloned() {
        let proto = it.object();
        if let Some(p) = proto.as_object().cloned() {
            define_params_api(it, &p);
        }
        define(&o, "prototype", proto);
    }
    it.set_global("URLSearchParams", params_ctor);

    // ------------------------------------------------------------------
    // Intl
    // ------------------------------------------------------------------
    let intl = it.object();
    if let Some(i) = intl.as_object().cloned() {
        let nf = it.native("NumberFormat", 0, |it, this, args| {
            let obj = match this.as_object() {
                Some(o) if it.constructing => Value::Object(o.clone()),
                _ => it.object(),
            };
            let mut min_frac = 0.0;
            let mut max_frac = 3.0;
            let mut grouping = true;
            let mut style = "decimal".to_string();
            let mut currency = "USD".to_string();
            if let Some(opts) = args.get(1).and_then(|v| v.as_object()) {
                let ov = Value::Object(opts.clone());
                if let Ok(v) = it.get_member(ov.clone(), "minimumFractionDigits") {
                    if !v.is_undefined() { min_frac = v.to_number(); }
                }
                if let Ok(v) = it.get_member(ov.clone(), "maximumFractionDigits") {
                    if !v.is_undefined() { max_frac = v.to_number(); }
                }
                if let Ok(v) = it.get_member(ov.clone(), "useGrouping") {
                    grouping = v.truthy();
                }
                if let Ok(v) = it.get_member(ov.clone(), "style") {
                    if let Some(s) = v.as_str() { style = s.to_string(); }
                }
                if let Ok(v) = it.get_member(ov, "currency") {
                    if let Some(s) = v.as_str() { currency = s.to_string(); }
                }
            }
            if let Some(o) = obj.as_object() {
                define(o, "__minFrac", Value::Number(min_frac));
                define(o, "__maxFrac", Value::Number(max_frac));
                define(o, "__group", Value::Bool(grouping));
                define(o, "__style", Value::string(style));
                define(o, "__currency", Value::string(currency));
            }
            Ok(obj)
        });
        if let Some(nfo) = nf.as_object().cloned() {
            let nf_proto = it.object();
            if let Some(np) = nf_proto.as_object().cloned() {
            define(&np, "format", it.native("format", 1, |it, this, args| {
                let n = it.to_number_value(&arg(&args, 0))?;
                let min = it.get_member(this.clone(), "__minFrac").ok().map(|v| v.to_number()).unwrap_or(0.0) as usize;
                let max = it.get_member(this.clone(), "__maxFrac").ok().map(|v| v.to_number()).unwrap_or(3.0) as usize;
                let group = it.get_member(this.clone(), "__group").ok().map(|v| v.truthy()).unwrap_or(true);
                let style = it.get_member(this.clone(), "__style").ok().and_then(|v| v.as_str().map(|s| s.to_string())).unwrap_or_else(|| "decimal".into());
                let currency = it.get_member(this.clone(), "__currency").ok().and_then(|v| v.as_str().map(|s| s.to_string())).unwrap_or_else(|| "USD".into());
                let mut text = format_grouped(n, min, max, group);
                if style == "percent" {
                    text = format_grouped(n * 100.0, min, max, group);
                    text.push('%');
                } else if style == "currency" {
                    let symbol = if currency.eq_ignore_ascii_case("USD") { "$" } else if currency.eq_ignore_ascii_case("EUR") { "€" } else if currency.eq_ignore_ascii_case("GBP") { "£" } else { "" };
                    text = format!("{symbol}{text}");
                }
                Ok(Value::string(text))
            }));
            define(&np, "resolvedOptions", it.native("resolvedOptions", 0, |it, this, _| {
                let out = it.object();
                if let Some(o) = out.as_object() {
                    define(o, "minimumFractionDigits", it.get_member(this.clone(), "__minFrac").unwrap_or(Value::Number(0.0)));
                    define(o, "maximumFractionDigits", it.get_member(this.clone(), "__maxFrac").unwrap_or(Value::Number(3.0)));
                }
                Ok(out)
            }));
            // UI code splits a formatted number into styled parts (currency
            // symbol, integer, fraction) and renders each separately.
            define(&np, "formatToParts", it.native("formatToParts", 1, |it, this, args| {
                let format = it.get_member(this.clone(), "format")?;
                let text = it.call_value(&format, this.clone(), vec![arg(&args, 0)])?;
                let s = text.as_str().map(|x| x.to_string()).unwrap_or_default();
                let split = s.find(|c: char| c.is_ascii_digit()).unwrap_or(0);
                let mut parts = Vec::new();
                if split > 0 {
                    let part = it.object();
                    if let Some(p) = part.as_object() {
                        define(p, "type", Value::string("currency"));
                        define(p, "value", Value::string(s[..split].to_string()));
                    }
                    parts.push(part);
                }
                let part = it.object();
                if let Some(p) = part.as_object() {
                    define(p, "type", Value::string("integer"));
                    define(p, "value", Value::string(s[split..].to_string()));
                }
                parts.push(part);
                let out = it.array_from(parts);
                Ok(out)
            }));
            }
            define(&nfo, "supportedLocalesOf", it.native("supportedLocalesOf", 1, |it, _, _| Ok(it.array_from(vec![]))));
            define(&nfo, "prototype", nf_proto);
        }
        define(&i, "NumberFormat", nf);

        let dtf = it.native("DateTimeFormat", 0, |it, this, _| {
            let obj = match this.as_object() {
                Some(o) if it.constructing => Value::Object(o.clone()),
                _ => it.object(),
            };
            Ok(obj)
        });
        if let Some(df) = dtf.as_object().cloned() {
            let proto = it.object();
            if let Some(p) = proto.as_object().cloned() {
                define(&p, "format", it.native("format", 1, |_, _, args| {
                    let ms = arg(&args, 0).to_number();
                    let (y, m, d, ..) = date_parts(ms);
                    Ok(Value::string(format!("{}/{}/{}", m + 1, d, y)))
                }));
                define(&p, "resolvedOptions", it.native("resolvedOptions", 0, |it, _, _| Ok(it.object())));
            }
            define(&df, "prototype", proto);
        }
        define(&i, "DateTimeFormat", dtf);
        let collator = it.native("Collator", 0, |it, this, _| {
            Ok(match this.as_object() {
                Some(o) if it.constructing => Value::Object(o.clone()),
                _ => it.object(),
            })
        });
        if let Some(co) = collator.as_object().cloned() {
            let proto = it.object();
            if let Some(p) = proto.as_object().cloned() {
                define(&p, "compare", it.native("compare", 2, |it, _, args| {
                    let a = it.to_string(&arg(&args, 0))?;
                    let b = it.to_string(&arg(&args, 1))?;
                    Ok(Value::Number(match a.cmp(&b) { std::cmp::Ordering::Less => -1.0, std::cmp::Ordering::Equal => 0.0, std::cmp::Ordering::Greater => 1.0 }))
                }));
            }
            define(&co, "prototype", proto);
        }
        define(&i, "Collator", collator);
        // ------------------------------------------------------------------
        // Intl.ListFormat ("a, b, and c") — GitHub's landing bundle builds one
        // at module scope, so a missing constructor stops the whole app from
        // mounting.
        // ------------------------------------------------------------------
        let lf = it.native("ListFormat", 0, |it, _, args| {
            let obj = it.object();
            let opts = arg(&args, 1);
            let style = it
                .get_member(opts.clone(), "style")
                .ok()
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_else(|| "long".into());
            let kind = it
                .get_member(opts, "type")
                .ok()
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_else(|| "conjunction".into());
            if let Some(o) = obj.as_object() {
                define(o, "__style", Value::string(style));
                define(o, "__type", Value::string(kind));
            }
            Ok(obj)
        });
        if let Some(lfo) = lf.as_object().cloned() {
            let proto = it.object();
            if let Some(p) = proto.as_object().cloned() {
                // Joins the list with the locale's conjunction/disjunction,
                // matching en output: "a, b, and c" / "a, b, or c" / "a, b, c".
                fn join_list(items: &[String], kind: &str) -> String {
                    match items.len() {
                        0 => String::new(),
                        1 => items[0].clone(),
                        2 => {
                            let word = match kind {
                                "disjunction" => " or ",
                                "unit" => ", ",
                                _ => " and ",
                            };
                            format!("{}{}{}", items[0], word, items[1])
                        }
                        _ => {
                            let mut out = items[..items.len() - 1].join(", ");
                            out.push_str(match kind {
                                "disjunction" => ", or ",
                                "unit" => ", ",
                                _ => ", and ",
                            });
                            out.push_str(&items[items.len() - 1]);
                            out
                        }
                    }
                }
                define(&p, "format", it.native("format", 1, |it, this, args| {
                    let kind = it
                        .get_member(this, "__type")
                        .ok()
                        .and_then(|v| v.as_str().map(|s| s.to_string()))
                        .unwrap_or_else(|| "conjunction".into());
                    let mut items = Vec::new();
                    for v in it.iterate(&arg(&args, 0)).unwrap_or_default() {
                        items.push(it.to_string(&v)?);
                    }
                    Ok(Value::string(join_list(&items, &kind)))
                }));
                define(&p, "formatToParts", it.native("formatToParts", 1, |it, this, args| {
                    let kind = it
                        .get_member(this.clone(), "__type")
                        .ok()
                        .and_then(|v| v.as_str().map(|s| s.to_string()))
                        .unwrap_or_else(|| "conjunction".into());
                    let mut items = Vec::new();
                    for v in it.iterate(&arg(&args, 0)).unwrap_or_default() {
                        items.push(it.to_string(&v)?);
                    }
                    let mut parts = Vec::new();
                    for (i, item) in items.iter().enumerate() {
                        if i > 0 {
                            let lit = if i == items.len() - 1 {
                                match kind.as_str() {
                                    "disjunction" => ", or ",
                                    "unit" => ", ",
                                    _ => ", and ",
                                }
                            } else {
                                ", "
                            };
                            let part = it.object();
                            if let Some(o) = part.as_object() {
                                define(o, "type", Value::string("literal"));
                                define(o, "value", Value::string(lit));
                            }
                            parts.push(part);
                        }
                        let part = it.object();
                        if let Some(o) = part.as_object() {
                            define(o, "type", Value::string("element"));
                            define(o, "value", Value::string(item.clone()));
                        }
                        parts.push(part);
                    }
                    Ok(it.array_from(parts))
                }));
                define(&p, "resolvedOptions", it.native("resolvedOptions", 0, |it, this, _| {
                    let out = it.object();
                    if let Some(o) = out.as_object() {
                        define(o, "locale", Value::string("en"));
                        define(o, "style", it.get_member(this.clone(), "__style").unwrap_or(Value::string("long")));
                        define(o, "type", it.get_member(this, "__type").unwrap_or(Value::string("conjunction")));
                    }
                    Ok(out)
                }));
            }
            define(&lfo, "supportedLocalesOf", it.native("supportedLocalesOf", 1, |it, _, args| {
                let list = it.iterate(&arg(&args, 0)).unwrap_or_default();
                Ok(it.array_from(list))
            }));
            define(&lfo, "prototype", proto);
        }
        define(&i, "ListFormat", lf);

        // ------------------------------------------------------------------
        // Intl.Locale — a BCP-47 tag with `language`, `region`, `baseName` and
        // `maximize()/minimize()`, enough for feature detection and sorting.
        // ------------------------------------------------------------------
        let locale = it.native("Locale", 1, |it, _, args| {
            let tag = it.to_string(&arg(&args, 0)).unwrap_or_else(|_| "en".into());
            let obj = it.object();
            if let Some(o) = obj.as_object() {
                let parts: Vec<&str> = tag.split(['-', '_']).filter(|p| !p.is_empty()).collect();
                let language = parts.first().map(|p| p.to_lowercase()).unwrap_or_else(|| "en".into());
                let region = parts
                    .iter()
                    .find(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_uppercase()))
                    .map(|p| p.to_string())
                    .unwrap_or_default();
                define(o, "language", Value::string(language));
                define(o, "baseName", Value::string(tag.clone()));
                define(o, "region", Value::string(region));
                define(o, "calendar", Value::string("gregory"));
                define(o, "numberingSystem", Value::string("latn"));
                define(o, "hourCycle", Value::string("h23"));
                define(o, "toString", it.native("toString", 0, move |_, _, _| Ok(Value::string(tag.clone()))));
            }
            Ok(obj)
        });
        define(&i, "Locale", locale);

        // ------------------------------------------------------------------
        // Intl.Segmenter — grapheme/word/sentence segmentation. GitHub's
        // bundle constructs one at module scope; the segments themselves are
        // what text measuring and truncation code iterate over.
        // ------------------------------------------------------------------
        let segmenter = it.native("Segmenter", 0, |it, this, args| {
            // `new Intl.Segmenter()` must hand back the instance the runtime
            // created (whose prototype carries `segment`), not a fresh object.
            let obj = match this.as_object() {
                Some(o) if it.constructing => Value::Object(o.clone()),
                _ => it.object(),
            };
            let granularity = it
                .get_member(arg(&args, 1), "granularity")
                .ok()
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_else(|| "grapheme".into());
            if let Some(o) = obj.as_object() {
                define(o, "__granularity", Value::string(granularity));
            }
            Ok(obj)
        });
        if let Some(so) = segmenter.as_object().cloned() {
            let proto = it.object();
            if let Some(p) = proto.as_object().cloned() {
                define(&p, "segment", it.native("segment", 1, |it, this, args| {
                    let text = it.to_string(&arg(&args, 0))?;
                    let granularity = it
                        .get_member(this, "__granularity")
                        .ok()
                        .and_then(|v| v.as_str().map(|s| s.to_string()))
                        .unwrap_or_else(|| "grapheme".into());
                    // Word granularity groups runs of word characters and runs
                    // of separators; grapheme granularity yields characters.
                    let mut ranges: Vec<(usize, usize)> = Vec::new();
                    if granularity == "word" {
                        let mut start = 0usize;
                        let mut prev_word: Option<bool> = None;
                        for (idx, ch) in text.char_indices() {
                            let is_word = ch.is_alphanumeric() || ch == '\'' || ch == '_';
                            match prev_word {
                                None => {
                                    prev_word = Some(is_word);
                                    start = idx;
                                }
                                Some(was) if was != is_word => {
                                    ranges.push((start, idx));
                                    start = idx;
                                    prev_word = Some(is_word);
                                }
                                _ => {}
                            }
                        }
                        if prev_word.is_some() {
                            ranges.push((start, text.len()));
                        }
                    } else {
                        for (idx, ch) in text.char_indices() {
                            ranges.push((idx, idx + ch.len_utf8()));
                        }
                    }
                    let items: Vec<Value> = ranges
                        .iter()
                        .map(|(a, b)| {
                            let part = it.object();
                            if let Some(o) = part.as_object() {
                                let slice = &text[*a..*b];
                                define(o, "segment", Value::string(slice));
                                define(o, "index", Value::Number(*a as f64));
                                define(o, "input", Value::string(text.clone()));
                                define(
                                    o,
                                    "isWordLike",
                                    Value::Bool(
                                        granularity == "word"
                                            && slice.chars().any(|c| c.is_alphanumeric()),
                                    ),
                                );
                            }
                            part
                        })
                        .collect();
                    let out = it.array_from(items);
                    if let Some(o) = out.as_object().cloned() {
                        let input = text.clone();
                        define(&o, "containing", it.native("containing", 1, move |it, _, args| {
                            let idx = arg(&args, 0).to_number().max(0.0) as usize;
                            let found = ranges
                                .iter()
                                .find(|(a, b)| idx >= *a && idx < *b)
                                .cloned()
                                .or_else(|| ranges.last().cloned());
                            let part = it.object();
                            if let (Some(p), Some((a, b))) = (part.as_object().cloned(), found) {
                                define(&p, "segment", Value::string(input[a..b].to_string()));
                                define(&p, "index", Value::Number(a as f64));
                                define(&p, "input", Value::string(input.clone()));
                            }
                            Ok(part)
                        }));
                    }
                    Ok(out)
                }));
                define(&p, "resolvedOptions", it.native("resolvedOptions", 0, |it, this, _| {
                    let out = it.object();
                    if let Some(o) = out.as_object() {
                        define(o, "locale", Value::string("en"));
                        define(o, "granularity", it.get_member(this, "__granularity").unwrap_or(Value::string("grapheme")));
                    }
                    Ok(out)
                }));
            }
            define(&so, "supportedLocalesOf", it.native("supportedLocalesOf", 1, |it, _, args| {
                let list = it.iterate(&arg(&args, 0)).unwrap_or_default();
                Ok(it.array_from(list))
            }));
            define(&so, "prototype", proto);
        }
        define(&i, "Segmenter", segmenter);

        // Intl.RelativeTimeFormat — "in 2 days" / "2 days ago". Analystics and
        // relative-time elements call this on every render.
        let rtf = it.native("RelativeTimeFormat", 0, |it, this, args| {
            let obj = match this.as_object() {
                Some(o) if it.constructing => Value::Object(o.clone()),
                _ => it.object(),
            };
            let numeric = it
                .get_member(arg(&args, 1), "numeric")
                .ok()
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_else(|| "always".into());
            if let Some(o) = obj.as_object() {
                define(o, "__numeric", Value::string(numeric));
            }
            Ok(obj)
        });
        if let Some(ro) = rtf.as_object().cloned() {
            let proto = it.object();
            if let Some(p) = proto.as_object().cloned() {
                define(&p, "format", it.native("format", 2, |it, this, args| {
                    let value = arg(&args, 0).to_number();
                    let unit = arg(&args, 1).as_str().map(|s| s.to_string()).unwrap_or_else(|| "day".into());
                    let numeric = it.get_member(this, "__numeric").ok().and_then(|v| v.as_str().map(|s| s.to_string())).unwrap_or_else(|| "always".into());
                    if numeric == "auto" {
                        let label = match (value, unit.as_str()) {
                            (0.0, "day") => Some("today"),
                            (-1.0, "day") => Some("yesterday"),
                            (1.0, "day") => Some("tomorrow"),
                            _ => None,
                        };
                        if let Some(l) = label {
                            return Ok(Value::string(l));
                        }
                    }
                    let n = value.abs();
                    let singular = n == 1.0;
                    let name = if singular { unit.trim_end_matches('s').to_string() } else { format!("{}{}", unit.trim_end_matches('s'), "s") };
                    let text = if value < 0.0 {
                        format!("{} {} ago", number_to_string(n), name)
                    } else {
                        format!("in {} {}", number_to_string(n), name)
                    };
                    Ok(Value::string(text))
                }));
                define(&p, "formatToParts", it.native("formatToParts", 2, |it, this, args| {
                    let format = it.get_member(this.clone(), "format")?;
                    let text = it.call_value(&format, this.clone(), vec![arg(&args, 0), arg(&args, 1)])?;
                    let part = it.object();
                    if let Some(po) = part.as_object() {
                        define(po, "type", Value::string("literal"));
                        define(po, "value", text);
                    }
                    let out = it.array_from(vec![part]);
                    Ok(out)
                }));
                define(&p, "resolvedOptions", it.native("resolvedOptions", 0, |it, this, _| {
                    let out = it.object();
                    if let Some(o) = out.as_object() {
                        define(o, "locale", Value::string("en"));
                        define(o, "numeric", it.get_member(this, "__numeric").unwrap_or(Value::string("always")));
                        define(o, "style", Value::string("long"));
                    }
                    Ok(out)
                }));
            }
            define(&ro, "supportedLocalesOf", it.native("supportedLocalesOf", 1, |it, _, args| {
                let list = it.iterate(&arg(&args, 0)).unwrap_or_default();
                Ok(it.array_from(list))
            }));
            define(&ro, "prototype", proto);
        }
        define(&i, "RelativeTimeFormat", rtf);

        // Intl.PluralRules — English plural categories.
        let pr = it.native("PluralRules", 0, |it, this, _| {
            let obj = match this.as_object() {
                Some(o) if it.constructing => Value::Object(o.clone()),
                _ => it.object(),
            };
            Ok(obj)
        });
        if let Some(pro) = pr.as_object().cloned() {
            let proto = it.object();
            if let Some(p) = proto.as_object().cloned() {
                define(&p, "select", it.native("select", 1, |_, _, args| {
                    let n = arg(&args, 0).to_number();
                    let category = if n == 1.0 { "one" } else { "other" };
                    Ok(Value::string(category))
                }));
                define(&p, "resolvedOptions", it.native("resolvedOptions", 0, |it, _, _| {
                    let out = it.object();
                    if let Some(o) = out.as_object() {
                        define(o, "locale", Value::string("en"));
                        define(o, "type", Value::string("cardinal"));
                        define(o, "pluralCategories", it.array_from(vec![Value::string("one"), Value::string("other")]));
                    }
                    Ok(out)
                }));
            }
            define(&pro, "supportedLocalesOf", it.native("supportedLocalesOf", 1, |it, _, args| {
                let list = it.iterate(&arg(&args, 0)).unwrap_or_default();
                Ok(it.array_from(list))
            }));
            define(&pro, "prototype", proto);
        }
        define(&i, "PluralRules", pr);

        // Intl.DisplayNames — used for region/language labels. Falling back to
        // the requested code keeps the output readable without CLDR data.
        let dn = it.native("DisplayNames", 0, |it, this, args| {
            let obj = match this.as_object() {
                Some(o) if it.constructing => Value::Object(o.clone()),
                _ => it.object(),
            };
            let dn_type = it
                .get_member(arg(&args, 1), "type")
                .ok()
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_else(|| "language".into());
            if let Some(o) = obj.as_object() {
                define(o, "__type", Value::string(dn_type));
            }
            Ok(obj)
        });
        if let Some(dno) = dn.as_object().cloned() {
            let proto = it.object();
            if let Some(p) = proto.as_object().cloned() {
                define(&p, "of", it.native("of", 1, |it, _, args| {
                    let code = it.to_string(&arg(&args, 0))?;
                    Ok(Value::string(code))
                }));
                define(&p, "resolvedOptions", it.native("resolvedOptions", 0, |it, this, _| {
                    let out = it.object();
                    if let Some(o) = out.as_object() {
                        define(o, "locale", Value::string("en"));
                        define(o, "type", it.get_member(this, "__type").unwrap_or(Value::string("language")));
                        define(o, "fallback", Value::string("code"));
                    }
                    Ok(out)
                }));
            }
            define(&dno, "supportedLocalesOf", it.native("supportedLocalesOf", 1, |it, _, args| {
                let list = it.iterate(&arg(&args, 0)).unwrap_or_default();
                Ok(it.array_from(list))
            }));
            define(&dno, "prototype", proto);
        }
        define(&i, "DisplayNames", dn);
        define(&i, "getCanonicalLocales", it.native("getCanonicalLocales", 1, |it, _, args| {
            let v = arg(&args, 0);
            let list = it.iterate(&v).unwrap_or_default();
            Ok(it.array_from(list))
        }));
    }
    it.set_global("Intl", intl);

    // ------------------------------------------------------------------
    // crypto (random source lives in the host)
    // ------------------------------------------------------------------
    let crypto = it.object();
    if let Some(c) = crypto.as_object().cloned() {
        define(&c, "getRandomValues", it.native("getRandomValues", 1, |it, _, args| {
            let target = arg(&args, 0);
            if let Some(view) = crate::typed::view_of(&target) {
                // Fill the view's bytes, whatever its element type.
                let n = view.length * view.kind.size();
                if n > 65536 {
                    return Err(JsError::range_error("The ArrayBufferView's byte length exceeds the number of bytes of entropy available via this API (65536)"));
                }
                let mut b = view.bytes.borrow_mut();
                if b.detached {
                    return Err(JsError::type_error("ArrayBufferView's buffer is detached"));
                }
                for i in 0..n {
                    b.bytes[view.offset + i] = (it.random() * 256.0).floor() as u8;
                }
                return Ok(target);
            }
            let len = match &target {
                Value::Object(o) => match &o.borrow().kind {
                    ObjKind::Array(v) => v.len(),
                    _ => 0,
                },
                _ => 0,
            };
            for i in 0..len {
                let n = (it.random() * 256.0).floor();
                it.set_member(target.clone(), &i.to_string(), Value::Number(n))?;
            }
            Ok(target)
        }));
        define(&c, "randomUUID", it.native("randomUUID", 0, |it, _, _| {
            let mut bytes = [0u8; 16];
            for b in bytes.iter_mut() {
                *b = (it.random() * 256.0).floor() as u8;
            }
            bytes[6] = (bytes[6] & 0x0f) | 0x40;
            bytes[8] = (bytes[8] & 0x3f) | 0x80;
            let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            Ok(Value::string(format!(
                "{}-{}-{}-{}-{}",
                &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32]
            )))
        }));
        define(&c, "subtle", it.object());
    }
    it.set_global("crypto", crypto);

    // ------------------------------------------------------------------
    // Fetch API constructors
    // ------------------------------------------------------------------
    let headers_ctor = it.native("Headers", 1, |it, this, args| {
        let obj = match this.as_object() {
            Some(o) if it.constructing => Value::Object(o.clone()),
            _ => it.object(),
        };
        let entries = header_init_pairs(it, args.first().cloned())?;
        set_params_entries(it, &obj, &entries);
        Ok(obj)
    });
    if let Some(o) = headers_ctor.as_object().cloned() {
        // The methods live on Headers.prototype, where `new Headers()`
        // instances find them.
        let proto = new_object(Some(it.intrinsics.object_proto.clone()));
        define_headers_api(it, &proto);
        define(&proto, "constructor", headers_ctor.clone());
        define(&proto, "@@symbol:Symbol.toStringTag", Value::string("Headers"));
        define(&o, "prototype", Value::Object(proto));
    }
    it.set_global("Headers", headers_ctor.clone());

    let response_ctor = it.native("Response", 1, |it, this, args| {
        let obj = match this.as_object() {
            Some(o) if it.constructing => Value::Object(o.clone()),
            _ => it.object(),
        };
        let (body, body_bytes): (String, Vec<u8>) = match args.first() {
            Some(v) if !v.is_nullish() => {
                let mut raw = crate::typed::buffer_source_bytes(&v);
                if raw.is_none() {
                    if let Ok(b) = it.get_member(v.clone(), "_bytes") {
                        raw = crate::typed::buffer_source_bytes(&b);
                    }
                }
                if let Some(bytes) = raw {
                    (String::from_utf8_lossy(&bytes).to_string(), bytes)
                } else {
                    let text = it.to_string(v)?;
                    (text.clone(), text.into_bytes())
                }
            }
            _ => (String::new(), Vec::new()),
        };
        let mut status = 200.0;
        let mut status_text = String::new();
        let mut headers = make_headers(it, None);
        if let Some(init) = args.get(1).and_then(|v| v.as_object()) {
            let iv = Value::Object(init.clone());
            if let Ok(v) = it.get_member(iv.clone(), "status") {
                if !v.is_undefined() { status = v.to_number(); }
            }
            if let Ok(v) = it.get_member(iv.clone(), "statusText") {
                status_text = it.to_string(&v)?;
            }
            if let Ok(v) = it.get_member(iv.clone(), "headers") {
                headers = make_headers(it, Some(v));
            }
        }
        if let Some(o) = obj.as_object() {
            define(o, "status", Value::Number(status));
            define(o, "statusText", Value::string(status_text));
            define(o, "ok", Value::Bool(status >= 200.0 && status < 300.0));
            define(o, "url", Value::string(""));
            define(o, "redirected", Value::Bool(false));
            define(o, "type", Value::string("default"));
            define(o, "bodyUsed", Value::Bool(false));
            define(o, "headers", headers);
            define(o, "__body", Value::string(body.clone()));
            define(
                o,
                "__body_bytes",
                it.array_from(body_bytes.iter().map(|b| Value::Number(*b as f64)).collect()),
            );
            // `Response.body`: a ReadableStream over the bytes, so streaming
            // consumers (media loaders that call `getReader()`) can read the
            // body instead of finding `undefined` and retrying the request.
            let body_stream = body_bytes.clone();
            define_accessor(
                o,
                "body",
                Some(it.native("get body", 0, move |it, _, _| {
                    let helper = it.get_member(Value::Object(it.global.clone()), "__veyraByteStream")?;
                    let bytes = crate::typed::uint8_array(it, body_stream.clone());
                    it.call_value(&helper, Value::Undefined, vec![bytes])
                })),
                None,
                true,
            );
            define(o, "text", it.native("text", 0, {
                let body = body.clone();
                move |it, _, _| {
                    let (p, d) = it.new_promise();
                    it.resolve_promise(&d, Value::string(body.clone()));
                    Ok(p)
                }
            }));
            define(o, "json", it.native("json", 0, {
                let body = body.clone();
                move |it, _, _| {
                    let (p, d) = it.new_promise();
                    match it.json_parse(&body) {
                        Ok(v) => it.resolve_promise(&d, v),
                        Err(e) => { let ev = it.error_value(&e); it.reject_promise(&d, ev); }
                    }
                    Ok(p)
                }
            }));
            define(o, "arrayBuffer", it.native("arrayBuffer", 0, {
                let raw = body_bytes.clone();
                move |it, _, _| {
                    let (p, d) = it.new_promise();
                    let (buf, _) = crate::typed::new_buffer(it, raw.clone());
                    it.resolve_promise(&d, Value::Object(buf));
                    Ok(p)
                }
            }));
            define(o, "bytes", it.native("bytes", 0, {
                let raw = body_bytes.clone();
                move |it, _, _| {
                    let (p, d) = it.new_promise();
                    let arr = crate::typed::uint8_array(it, raw.clone());
                    it.resolve_promise(&d, arr);
                    Ok(p)
                }
            }));
            define(o, "clone", it.native("clone", 0, |_, this, _| Ok(this)));
        }
        Ok(obj)
    });
    it.set_global("Response", response_ctor);

    let request_ctor = it.native("Request", 1, |it, this, args| {
        let obj = match this.as_object() {
            Some(o) if it.constructing => Value::Object(o.clone()),
            _ => it.object(),
        };
        let input_request = args
            .first()
            .and_then(|v| v.as_object())
            .filter(|o| {
                it.get_member(Value::Object((*o).clone()), "__isRequest")
                    .map(|v| v.truthy())
                    .unwrap_or(false)
            });
        let url = if let Some(o) = &input_request {
            it.get_member(Value::Object((*o).clone()), "__req_url")
                .ok()
                .and_then(|v| v.as_str().map(|s| s.to_string()))
                .unwrap_or_default()
        } else {
            args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default()
        };
        let mut method = "GET".to_string();
        let mut mode = "cors".to_string();
        let mut credentials = "same-origin".to_string();
        let mut redirect = "follow".to_string();
        let mut headers = make_headers(it, None);
        let mut body = String::new();
        let mut body_bytes: Option<Vec<u8>> = None;
        if let Some(o) = &input_request {
            let iv = Value::Object((*o).clone());
            if let Ok(v) = it.get_member(iv.clone(), "__req_method") {
                if let Some(s) = v.as_str() { method = s.to_uppercase(); }
            }
            if let Ok(v) = it.get_member(iv.clone(), "__req_mode") {
                if let Some(s) = v.as_str() { mode = s.to_string(); }
            }
            if let Ok(v) = it.get_member(iv.clone(), "__req_credentials") {
                if let Some(s) = v.as_str() { credentials = s.to_string(); }
            }
            if let Ok(v) = it.get_member(iv.clone(), "__req_redirect") {
                if let Some(s) = v.as_str() { redirect = s.to_string(); }
            }
            if let Ok(v) = it.get_member(iv.clone(), "__req_headers") {
                headers = make_headers(it, Some(v));
            }
            if let Ok(v) = it.get_member(iv.clone(), "__body") {
                if let Some(s) = v.as_str() { body = s.to_string(); }
            }
            if let Ok(v) = it.get_member(iv.clone(), "__body_bytes") {
                if let Some(items) = array_values(&v) {
                    if !items.is_empty() {
                        body_bytes = Some(items.iter().map(|v| v.to_index() as u8).collect());
                    }
                }
            }
        }
        if let Some(init) = args.get(1).and_then(|v| v.as_object()) {
            let iv = Value::Object(init.clone());
            if let Ok(v) = it.get_member(iv.clone(), "method") {
                if !v.is_undefined() { method = it.to_string(&v)?.to_uppercase(); }
            }
            if let Ok(v) = it.get_member(iv.clone(), "headers") {
                headers = make_headers(it, Some(v));
            }
            if let Ok(v) = it.get_member(iv.clone(), "mode") {
                if let Some(v) = v.as_str() { mode = v.to_string(); }
            }
            if let Ok(v) = it.get_member(iv.clone(), "credentials") {
                if let Some(v) = v.as_str() { credentials = v.to_string(); }
            }
            if let Ok(v) = it.get_member(iv.clone(), "redirect") {
                if let Some(v) = v.as_str() { redirect = v.to_string(); }
            }
            if let Ok(v) = it.get_member(iv.clone(), "body") {
                if !v.is_nullish() {
                    body_bytes = Some(it.request_body_bytes(&v)?);
                    body = it.to_string(&v)?;
                }
            }
        }
        if let Some(o) = obj.as_object() {
            define(o, "__isRequest", Value::Bool(true));
            define(o, "__req_url", Value::string(url.clone()));
            define(o, "__req_method", Value::string(method.clone()));
            define(o, "__req_mode", Value::string(mode.clone()));
            define(o, "__req_credentials", Value::string(credentials.clone()));
            define(o, "__req_redirect", Value::string(redirect.clone()));
            define(o, "__req_headers", headers.clone());
            define(o, "url", Value::string(url));
            define(o, "method", Value::string(method));
            define(o, "mode", Value::string(mode));
            define(o, "credentials", Value::string(credentials));
            define(o, "redirect", Value::string(redirect));
            define(o, "headers", headers);
            define(o, "bodyUsed", Value::Bool(false));
            define(o, "__body", Value::string(body.clone()));
            if let Some(bytes) = body_bytes {
                let packed = it.array_from(bytes.iter().map(|b| Value::Number(*b as f64)).collect());
                define(o, "__body_bytes", packed);
            }
            define(o, "text", it.native("text", 0, {
                let body = body.clone();
                move |it, _, _| {
                    let (p, d) = it.new_promise();
                    it.resolve_promise(&d, Value::string(body.clone()));
                    Ok(p)
                }
            }));
        }
        Ok(obj)
    });
    it.set_global("Request", request_ctor);

    // ------------------------------------------------------------------
    // Small platform stubs: feature detection must not crash, and the
    // object shapes below match what libraries touch during startup.
    // ------------------------------------------------------------------
    let wasm = it.object();
    if let Some(w) = wasm.as_object().cloned() {
        let reject = |it: &mut Interp, _: Value, _: Vec<Value>| {
            let (p, d) = it.new_promise();
            let e = it.make_error("Error", "WebAssembly is not supported by Veyra");
            it.reject_promise(&d, e);
            Ok(p)
        };
        define(&w, "instantiate", it.native("instantiate", 1, reject));
        define(&w, "compile", it.native("compile", 1, reject));
        define(&w, "validate", it.native("validate", 1, |_, _, _| Ok(Value::Bool(false))));
        define(&w, "Module", it.native("Module", 1, |it, _, _| Ok(it.object())));
        define(&w, "Instance", it.native("Instance", 1, |it, _, _| Ok(it.object())));
        define(&w, "Memory", it.native("Memory", 1, |it, _, _| Ok(it.object())));
    }
    it.set_global("WebAssembly", wasm);

    let audio_ctor = it.native("Audio", 1, |it, this, args| {
        let obj = match this.as_object() {
            Some(o) if it.constructing => Value::Object(o.clone()),
            _ => it.object(),
        };
        let src = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
        if let Some(o) = obj.as_object() {
            define(o, "src", Value::string(src));
            define(o, "currentTime", Value::Number(0.0));
            define(o, "duration", Value::Number(0.0));
            define(o, "volume", Value::Number(1.0));
            define(o, "paused", Value::Bool(true));
            define(o, "ended", Value::Bool(false));
            define(o, "loop", Value::Bool(false));
            define(o, "muted", Value::Bool(false));
            define(o, "play", it.native("play", 0, |it, _, _| {
                let (p, d) = it.new_promise();
                it.resolve_promise(&d, Value::Undefined);
                Ok(p)
            }));
            define(o, "pause", it.native("pause", 0, |_, _, _| Ok(Value::Undefined)));
            define(o, "load", it.native("load", 0, |_, _, _| Ok(Value::Undefined)));
            define(o, "canPlayType", it.native("canPlayType", 1, |_, _, _| Ok(Value::string("maybe"))));
            define(o, "addEventListener", it.native("addEventListener", 2, |_, _, _| Ok(Value::Undefined)));
            define(o, "removeEventListener", it.native("removeEventListener", 2, |_, _, _| Ok(Value::Undefined)));
        }
        Ok(obj)
    });
    it.set_global("Audio", audio_ctor);

    let worker_ctor = it.native("Worker", 1, |it, this, args| {
        let obj = match this.as_object() {
            Some(o) if it.constructing => Value::Object(o.clone()),
            _ => it.object(),
        };
        let url = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
        if let Some(o) = obj.as_object() {
            define(o, "__workerUrl", Value::string(url));
            define(o, "onmessage", Value::Null);
            define(o, "onerror", Value::Null);
            define(o, "postMessage", it.native("postMessage", 1, |_, _, _| Ok(Value::Undefined)));
            define(o, "terminate", it.native("terminate", 0, |_, _, _| Ok(Value::Undefined)));
            define(o, "addEventListener", it.native("addEventListener", 2, |_, _, _| Ok(Value::Undefined)));
            define(o, "removeEventListener", it.native("removeEventListener", 2, |_, _, _| Ok(Value::Undefined)));
        }
        Ok(obj)
    });
    it.set_global("Worker", worker_ctor);

    let message_port_ctor = it.native("MessagePort", 0, |it, _, _| Ok(it.object()));
    it.set_global("MessagePort", message_port_ctor);
    it.set_global("MessageChannel", it.native("MessageChannel", 0, |it, _, _| Ok(make_message_channel(it))));

    it.set_global("requestIdleCallback", it.native("requestIdleCallback", 1, |it, _, args| {
        // The callback gets an IdleDeadline; scripts call
        // `deadline.timeRemaining()` unguarded.
        let cb = arg(&args, 0);
        let started = it.host.now_ms();
        let deadline = it.object();
        if let Some(o) = deadline.as_object() {
            define(o, "didTimeout", Value::Bool(false));
            define(o, "timeRemaining", it.native("timeRemaining", 0, move |it, _, _| {
                Ok(Value::Number((50.0 - (it.host.now_ms() - started)).max(0.0)))
            }));
        }
        let id = it.add_timer(cb, 1.0, false, vec![deadline]);
        Ok(Value::Number(id))
    }));
    it.set_global("cancelIdleCallback", it.native("cancelIdleCallback", 1, |it, _, args| {
        it.clear_timer(arg(&args, 0).to_number());
        Ok(Value::Undefined)
    }));
    seal_builtin_members(it);
}

/// ECMAScript built-in members are non-enumerable: `Object.keys(Math)`,
/// `for (k in [])` and `Object.keys(fn)` see none of them. Applied once,
/// after the built-ins exist and before any page script, to every global
/// constructor or namespace object, its prototype and the intrinsic
/// prototypes. (Web IDL members installed later stay enumerable, as in
/// browsers.)
fn seal_builtin_members(it: &mut Interp) {
    fn seal(o: &ObjRef) {
        for p in o.borrow_mut().props.values_mut() {
            p.enumerable = false;
        }
    }
    let global = it.global.clone();
    let values: Vec<Value> = global.borrow().props.values().map(|p| p.value.clone()).collect();
    for v in values {
        let Value::Object(o) = v else { continue };
        if Rc::ptr_eq(&o, &global) {
            continue;
        }
        seal(&o);
        let proto = o.borrow().props.get("prototype").map(|p| p.value.clone());
        if let Some(Value::Object(p)) = proto {
            seal(&p);
        }
    }
    for p in it.intrinsics.protos() {
        seal(p);
    }
    for p in [it.intrinsics.object_proto.clone(), it.intrinsics.function_proto.clone()] {
        seal(&p);
    }
}

// ----------------------------------------------------------------------
// Helpers
// ----------------------------------------------------------------------

fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Value::Undefined)
}

fn to_object(it: &mut Interp, value: &Value) -> Result<ObjRef, JsError> {
    match value {
        Value::Object(o) => Ok(o.clone()),
        Value::Undefined | Value::Null => {
            Err(JsError::type_error("cannot convert undefined or null to object"))
        }
        Value::String(s) => {
            let obj = new_object(Some(it.intrinsics.string_proto.clone()));
            set_kind(&obj, ObjKind::StringObj(s.to_string()));
            Ok(obj)
        }
        Value::Number(n) => {
            let obj = new_object(Some(it.intrinsics.number_proto.clone()));
            set_kind(&obj, ObjKind::NumberObj(*n));
            Ok(obj)
        }
        Value::Bool(b) => {
            let obj = new_object(Some(it.intrinsics.boolean_proto.clone()));
            set_kind(&obj, ObjKind::BooleanObj(*b));
            Ok(obj)
        }
        Value::BigInt(_) => Ok(new_object(Some(it.intrinsics.object_proto.clone()))),
    }
}

fn apply_descriptor(it: &mut Interp, obj: &ObjRef, key: &str, desc: &Value) -> Result<(), JsError> {
    let dobj = desc
        .as_object()
        .ok_or_else(|| JsError::type_error("property descriptor must be an object"))?;
    let d = Value::Object(dobj.clone());
    let has = |name: &str| own_prop(dobj, name).is_some();
    let existing = own_prop(obj, key);

    if has("get") || has("set") {
        // Read descriptor slots directly. Walking the descriptor's prototype can
        // invoke an inherited accessor that is unrelated to the definition.
        let get = own_prop(dobj, "get").map(|p| p.value).unwrap_or(Value::Undefined);
        let set = own_prop(dobj, "set").map(|p| p.value).unwrap_or(Value::Undefined);
        let old_get = existing.as_ref().and_then(|p| p.get.clone());
        let old_set = existing.as_ref().and_then(|p| p.set.clone());
        define_accessor(
            obj,
            key,
            if get.is_callable() { Some(get) } else { old_get },
            if set.is_callable() { Some(set) } else { old_set },
            if has("enumerable") {
                it.get_member(d.clone(), "enumerable").map(|v| v.truthy()).unwrap_or(false)
            } else {
                existing.as_ref().map(|p| p.enumerable).unwrap_or(false)
            },
        );
        return Ok(());
    }

    let value = if has("value") {
        it.get_member(d.clone(), "value").unwrap_or(Value::Undefined)
    } else {
        existing.as_ref().map(|p| p.value.clone()).unwrap_or(Value::Undefined)
    };
    // When redefining an existing property, omitted attributes keep their
    // current values; new properties default to false.
    let writable = if has("writable") {
        it.get_member(d.clone(), "writable").map(|v| v.truthy()).unwrap_or(false)
    } else {
        existing.as_ref().map(|p| p.writable).unwrap_or(false)
    };
    let enumerable = if has("enumerable") {
        it.get_member(d.clone(), "enumerable").map(|v| v.truthy()).unwrap_or(false)
    } else {
        existing.as_ref().map(|p| p.enumerable).unwrap_or(false)
    };
    let configurable = if has("configurable") {
        it.get_member(d, "configurable").map(|v| v.truthy()).unwrap_or(false)
    } else {
        existing.as_ref().map(|p| p.configurable).unwrap_or(false)
    };
    define_with(obj, key, value, writable, enumerable, configurable);
    Ok(())
}

fn tag(v: &Value) -> &'static str {
    match v {
        Value::Undefined => "Undefined",
        Value::Null => "Null",
        Value::Bool(_) => "Boolean",
        Value::Number(_) => "Number",
        Value::BigInt(_) => "BigInt",
        Value::String(_) => "String",
        Value::Object(o) => match &o.borrow().kind {
            ObjKind::Array(_) => "Array",
            ObjKind::Function(_) => "Function",
            ObjKind::Error { .. } => "Error",
            ObjKind::Date(_) => "Date",
            ObjKind::RegExp { .. } => "RegExp",
            ObjKind::Map(_) => "Map",
            ObjKind::Set(_) => "Set",
            ObjKind::Promise(_) => "Promise",
            ObjKind::NumberObj(_) => "Number",
            ObjKind::StringObj(_) => "String",
            ObjKind::BooleanObj(_) => "Boolean",
            _ => "Object",
        },
    }
}

fn require_string(this: &Value) -> Result<String, JsError> {
    match this {
        Value::String(s) => Ok(s.to_string()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Bool(b) => Ok(b.to_string()),
        Value::Undefined => Ok("undefined".into()),
        Value::Null => Ok("null".into()),
        Value::BigInt(n) => Ok(n.to_string()),
        Value::Object(o) => match &o.borrow().kind {
            ObjKind::StringObj(s) => Ok(s.clone()),
            _ => Ok(this.to_string_primitive()),
        },
    }
}

fn require_number(this: &Value) -> Result<f64, JsError> {
    match this {
        Value::Number(n) => Ok(*n),
        Value::Object(o) => match &o.borrow().kind {
            ObjKind::NumberObj(n) => Ok(*n),
            _ => Err(JsError::type_error("Number.prototype method called on incompatible receiver")),
        },
        _ => Err(JsError::type_error("Number.prototype method called on incompatible receiver")),
    }
}

fn require_boolean(this: &Value) -> Result<bool, JsError> {
    match this {
        Value::Bool(b) => Ok(*b),
        Value::Object(o) => match &o.borrow().kind {
            ObjKind::BooleanObj(b) => Ok(*b),
            _ => Err(JsError::type_error("Boolean.prototype method called on incompatible receiver")),
        },
        _ => Err(JsError::type_error("Boolean.prototype method called on incompatible receiver")),
    }
}

fn require_date(this: &Value) -> Result<f64, JsError> {
    let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Date"))?;
    match &obj.borrow().kind {
        ObjKind::Date(ms) => Ok(*ms),
        _ => Err(JsError::type_error("not a Date")),
    }
}

fn promise_data(this: &Value) -> Result<Rc<RefCell<PromiseData>>, JsError> {
    let obj = this.as_object().ok_or_else(|| JsError::type_error("not a Promise"))?;
    match &obj.borrow().kind {
        ObjKind::Promise(d) => Ok(d.clone()),
        _ => Err(JsError::type_error("not a Promise")),
    }
}

const MAX_ARRAY_LIKE: usize = 10_000_000;

fn array_like_values(this: &Value) -> Option<Vec<Value>> {
    // Typed arrays keep their elements in the buffer, not in properties:
    // `fn.apply(null, bytes)`, `Array.prototype.slice.call(bytes)`.
    if let Some(view) = crate::typed::view_of(this) {
        return Some(view.values());
    }
    match this {
        Value::String(s) => Some(s.chars().map(|c| Value::string(c.to_string())).collect()),
        Value::Object(o) => {
            let o = o.borrow();
            if let ObjKind::Array(v) = &o.kind {
                return Some(v.clone());
            }
            let len = o.props.get("length").map(|p| p.value.to_index());
            // Never materialize an array-like whose declared length is beyond
            // what we can safely allocate. Pages can expose bogus or enormous
            // `length` values; allocating them aborts the whole browser.
            let len = len.filter(|len| *len <= MAX_ARRAY_LIKE);
            len.map(|len| {
                (0..len)
                    .map(|i| o.props.get(&i.to_string()).map(|p| p.value.clone()).unwrap_or(Value::Undefined))
                    .collect()
            })
        }
        _ => None,
    }
}

fn array_holes(this: &Value) -> Option<Vec<bool>> {
    if let Value::Object(o) = this {
        return o.borrow().array_holes.clone();
    }
    None
}

fn store_array_values(this: &Value, values: &[Value]) {
    if let Some(obj) = this.as_object() {
        let mut o = obj.borrow_mut();
        if let ObjKind::Array(v) = &mut o.kind {
            v.clear();
            v.extend_from_slice(values);
            o.array_holes = None;
            return;
        }
        let old = o.props.get("length").map(|p| p.value.to_index()).unwrap_or(0);
        for i in old..values.len() {
            o.props.insert(i.to_string(), Prop::data(Value::Undefined, true));
        }
        for (i, v) in values.iter().enumerate() {
            o.props.insert(i.to_string(), Prop::data(v.clone(), true));
        }
        o.props.insert("length".into(), Prop::data(Value::Number(values.len() as f64), false));
        bump_shape(&mut o);
        bump_version(&mut o);
    }
}

fn normalize_index(n: f64, len: i64) -> i64 {
    if n.is_nan() {
        return 0;
    }
    let n = n.trunc() as i64;
    if n < 0 {
        (len + n).max(0)
    } else {
        n.min(len)
    }
}

fn flatten(it: &Interp, values: Vec<Value>, depth: i32, out: &mut Vec<Value>) {
    for v in values {
        if depth > 0 && is_array(&v) {
            flatten(it, array_values(&v).unwrap_or_default(), depth - 1, out);
        } else {
            out.push(v);
        }
    }
}

/// `index`, `input` and (for patterns with named groups) `groups` on a
/// match array.
fn define_match_extras(it: &mut Interp, o: &ObjRef, s: &str, m: &regress::Match) {
    define(o, "index", Value::Number(byte_to_char(s, m.start()) as f64));
    define(o, "input", Value::string(s.to_string()));
    let mut named = m.named_groups().peekable();
    if named.peek().is_none() {
        define(o, "groups", Value::Undefined);
        return;
    }
    let groups = new_object(None);
    for (name, range) in named {
        let value = range.map(|r| Value::string(s[r].to_string())).unwrap_or(Value::Undefined);
        define(&groups, name, value);
    }
    let _ = it;
    define(o, "groups", Value::Object(groups));
}

fn match_values(s: &str, m: &regress::Match) -> Vec<Value> {
    let mut values = vec![Value::string(s[m.range.clone()].to_string())];
    for g in &m.captures {
        values.push(
            g.clone()
                .map(|r| Value::string(s[r].to_string()))
                .unwrap_or(Value::Undefined),
        );
    }
    values
}

fn match_regex_result(it: &mut Interp, re: &regress::Regex, s: &str) -> Value {
    match re.find(s) {
        Some(m) => {
            let arr = it.array_from(match_values(s, &m));
            if let Some(o) = arr.as_object().cloned() {
                define_match_extras(it, &o, s, &m);
            }
            arr
        }
        None => Value::Null,
    }
}

fn regex_split(re: &regress::Regex, s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut last = 0usize;
    for m in re.find_iter(s) {
        let (start, end) = (m.start(), m.end());
        out.push(s[last..start].to_string());
        for g in &m.captures {
            out.push(g.clone().map(|r| s[r].to_string()).unwrap_or_default());
        }
        last = end;
        if start == end {
            if last >= s.len() {
                break;
            }
            let next = s[last..].chars().next().map(|c| last + c.len_utf8()).unwrap_or(last + 1);
            if next <= last {
                break;
            }
            last = next;
        }
    }
    out.push(s[last..].to_string());
    out
}

fn replace_one(it: &mut Interp, s: &str, needle: &str, replacement: &Value) -> Result<String, JsError> {
    match s.find(needle) {
        Some(i) => {
            let end = i + needle.len();
            let rep = if replacement.is_callable() {
                let args = vec![
                    Value::string(needle.to_string()),
                    Value::Number(byte_to_char(s, i) as f64),
                    Value::string(s.to_string()),
                ];
                let r = it.call_value(replacement, Value::Undefined, args)?;
                it.to_string(&r)?
            } else {
                let template = it.to_string(replacement)?;
                get_substitution(s, i, end, &[], None, &template)
            };
            Ok(format!("{}{}{}", &s[..i], rep, &s[end..]))
        }
        None => Ok(s.to_string()),
    }
}

/// GetSubstitution: expands `$$`, `$&`, `` $` ``, `$'`, `$1`–`$99` and
/// `$<name>` in a replacement template, in one left-to-right pass (text a
/// capture inserts is never expanded again).
fn get_substitution(
    s: &str,
    start: usize,
    end: usize,
    captures: &[Option<String>],
    named: Option<&[(String, Option<String>)]>,
    template: &str,
) -> String {
    if !template.contains('$') {
        return template.to_string();
    }
    let chars: Vec<char> = template.chars().collect();
    let mut out = String::with_capacity(template.len());
    let mut i = 0;
    let m = captures.len();
    while i < chars.len() {
        let c = chars[i];
        if c != '$' || i + 1 >= chars.len() {
            out.push(c);
            i += 1;
            continue;
        }
        let next = chars[i + 1];
        match next {
            '$' => {
                out.push('$');
                i += 2;
            }
            '&' => {
                out.push_str(&s[start..end]);
                i += 2;
            }
            '`' => {
                out.push_str(&s[..start]);
                i += 2;
            }
            '\'' => {
                out.push_str(&s[end..]);
                i += 2;
            }
            '0'..='9' => {
                let d1 = next.to_digit(10).unwrap() as usize;
                let two = chars.get(i + 2).and_then(|c| c.to_digit(10)).map(|d2| d1 * 10 + d2 as usize);
                match two {
                    Some(n) if n >= 1 && n <= m => {
                        out.push_str(captures[n - 1].as_deref().unwrap_or(""));
                        i += 3;
                    }
                    _ if d1 >= 1 && d1 <= m => {
                        out.push_str(captures[d1 - 1].as_deref().unwrap_or(""));
                        i += 2;
                    }
                    _ => {
                        out.push('$');
                        i += 1;
                    }
                }
            }
            '<' => match named {
                Some(groups) => match chars[i + 2..].iter().position(|c| *c == '>') {
                    Some(close) => {
                        let name: String = chars[i + 2..i + 2 + close].iter().collect();
                        if let Some((_, v)) = groups.iter().find(|(n, _)| *n == name) {
                            out.push_str(v.as_deref().unwrap_or(""));
                        }
                        i += 3 + close;
                    }
                    None => {
                        out.push('$');
                        i += 1;
                    }
                },
                None => {
                    out.push('$');
                    i += 1;
                }
            },
            _ => {
                out.push('$');
                i += 1;
            }
        }
    }
    out
}

fn replace_regex(
    it: &mut Interp,
    s: &str,
    re: &regress::Regex,
    replacement: &Value,
    all: bool,
) -> Result<Value, JsError> {
    let mut out = String::new();
    let mut last = 0usize;
    for m in re.find_iter(s) {
        let (start, end) = (m.start(), m.end());
        out.push_str(&s[last..start]);
        let named: Vec<(String, Option<String>)> =
            m.named_groups().map(|(n, r)| (n.to_string(), r.map(|r| s[r].to_string()))).collect();
        let rep = if replacement.is_callable() {
            let mut args = match_values(s, &m);
            args.push(Value::Number(byte_to_char(s, start) as f64));
            args.push(Value::string(s.to_string()));
            // Patterns with named groups pass the groups object last.
            if !named.is_empty() {
                let groups = new_object(None);
                for (n, v) in &named {
                    define(&groups, n, v.clone().map(Value::string).unwrap_or(Value::Undefined));
                }
                args.push(Value::Object(groups));
            }
            let called = it.call_value(replacement, Value::Undefined, args)?;
            it.to_string(&called)?
        } else {
            let template = it.to_string(replacement)?;
            let captures: Vec<Option<String>> = m.captures.iter().map(|g| g.clone().map(|r| s[r].to_string())).collect();
            get_substitution(s, start, end, &captures, if named.is_empty() { None } else { Some(&named) }, &template)
        };
        out.push_str(&rep);
        last = end;
        if !all {
            break;
        }
        if start == end && last < s.len() {
            let step = s[last..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
            out.push_str(&s[last..last + step]);
            last += step;
        }
    }
    out.push_str(&s[last..]);
    Ok(Value::string(out))
}

fn pad_string(s: &str, target: usize, pad: &str, start: bool) -> String {
    let len = s.chars().count();
    if len >= target || pad.is_empty() {
        return s.to_string();
    }
    let mut fill = String::new();
    while len + fill.chars().count() < target {
        fill.push_str(pad);
    }
    let fill: String = fill.chars().take(target - len).collect();
    if start {
        format!("{fill}{s}")
    } else {
        format!("{s}{fill}")
    }
}

    /// One `lastIndex`-respecting match, shared by `RegExp.prototype.test` and
    /// `exec`. With `g` the search starts at `lastIndex` and runs forward; with
    /// `y` (sticky) the match must *start* exactly there, which is what
    /// tokenizers built on sticky regular expressions depend on.
    ///
    /// Both flags write `lastIndex` after the attempt: the end of the match, one
    /// past an empty match (in code points, as the spec counts), or 0 on
    /// failure.
    fn regexp_match_at(
        it: &mut Interp,
        this: &Value,
        src: &str,
        flags: &str,
        s: &str,
    ) -> Result<Option<regress::Match>, JsError> {
        let re = it.regex_for(src, flags)?;
        let sticky = flags.contains('y');
        let has_last = sticky || flags.contains('g');
        let last = if has_last {
            it.get_member(this.clone(), "lastIndex")?.to_index()
        } else {
            0
        };
        let start = char_to_byte(s, last).min(s.len());
        let mut found = re.find_from(s, start).next();
        if sticky && found.as_ref().map(|m| m.start() != start).unwrap_or(false) {
            found = None;
        }
        if has_last {
            let next = match &found {
                Some(m) => {
                    let end = byte_to_char(s, m.end());
                    if m.end() == m.start() { end + 1 } else { end }
                }
                None => 0,
            };
            it.set_member(this.clone(), "lastIndex", Value::Number(next as f64))?;
        }
        Ok(found)
    }

    fn char_to_byte(s: &str, char_idx: usize) -> usize {
    s.char_indices().nth(char_idx).map(|(i, _)| i).unwrap_or(s.len())
}

fn byte_to_char(s: &str, byte_idx: usize) -> usize {
    s[..byte_idx.min(s.len())].chars().count()
}

fn number_radix(n: f64, radix: u32) -> String {
    if radix == 10 || !n.is_finite() || n.fract() != 0.0 || radix < 2 || radix > 36 {
        return number_to_string(n);
    }
    let negative = n < 0.0;
    let mut v = n.abs() as u64;
    if v == 0 {
        return "0".into();
    }
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    while v > 0 {
        out.push(digits[(v % radix as u64) as usize]);
        v /= radix as u64;
    }
    if negative {
        out.push(b'-');
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

fn parse_int_js(s: &str, radix: u32) -> f64 {
    let s = s.trim();
    let (neg, s) = if let Some(rest) = s.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = s.strip_prefix('+') {
        (false, rest)
    } else {
        (false, s)
    };
    let mut radix = radix;
    let mut body = s;
    if radix == 0 || radix == 16 {
        if let Some(rest) = body.strip_prefix("0x").or_else(|| body.strip_prefix("0X")) {
            radix = 16;
            body = rest;
        }
    }
    if radix == 0 {
        radix = 10;
    }
    if !(2..=36).contains(&radix) {
        return f64::NAN;
    }
    let mut value = 0.0;
    let mut any = false;
    for c in body.chars() {
        let d = match c.to_digit(radix) {
            Some(d) => d,
            None => break,
        };
        value = value * radix as f64 + d as f64;
        any = true;
    }
    if !any {
        return f64::NAN;
    }
    if neg {
        -value
    } else {
        value
    }
}

fn parse_float_js(s: &str) -> f64 {
    let t = s.trim_start();
    let mut end = 0usize;
    let bytes = t.as_bytes();
    let mut seen_dot = false;
    let mut seen_e = false;
    if end < bytes.len() && (bytes[end] == b'+' || bytes[end] == b'-') {
        end += 1;
    }
    while end < bytes.len() {
        let c = bytes[end];
        if c.is_ascii_digit() {
            end += 1;
        } else if c == b'.' && !seen_dot && !seen_e {
            seen_dot = true;
            end += 1;
        } else if (c == b'e' || c == b'E') && !seen_e {
            seen_e = true;
            end += 1;
            if end < bytes.len() && (bytes[end] == b'+' || bytes[end] == b'-') {
                end += 1;
            }
        } else {
            break;
        }
    }
    t[..end].parse().unwrap_or(f64::NAN)
}

fn percent_encode(s: &str, uri: bool) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')')
            || (uri && matches!(b, b';' | b',' | b'/' | b'?' | b':' | b'@' | b'&' | b'=' | b'+' | b'$' | b'#' | b'[' | b']'));
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
    }
    out
}

/// A `DOMException` with the given name when the page defines one,
/// otherwise an Error carrying that name.
fn dom_exception(it: &mut Interp, name: &str, message: &str) -> JsError {
    let ctor = it.get_member(Value::Object(it.global.clone()), "DOMException").unwrap_or(Value::Undefined);
    if ctor.is_callable() {
        if let Ok(v) = it.construct(&ctor, vec![Value::string(message), Value::string(name)]) {
            return JsError::throw(v);
        }
    }
    let mut e = JsError::type_error(message);
    e.kind = "Error";
    e
}

/// The WHATWG "forgiving-base64 decode": ASCII whitespace is ignored, the
/// padding is optional, and anything else malformed is an error.
fn forgiving_base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut data: Vec<u8> = s.bytes().filter(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\x0c' | b'\r')).collect();
    if data.len() % 4 == 0 {
        if data.ends_with(b"==") {
            data.truncate(data.len() - 2);
        } else if data.ends_with(b"=") {
            data.truncate(data.len() - 1);
        }
    }
    if data.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for c in data {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buffer = (buffer << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut vals = Vec::new();
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => 64,
            b'\n' | b'\r' | b' ' | b'\t' => continue,
            _ => return None,
        };
        vals.push(v);
    }
    let mut out = Vec::new();
    for chunk in vals.chunks(4) {
        if chunk.len() < 2 {
            break;
        }
        let n = ((chunk[0] as u32) << 18)
            | ((chunk[1] as u32) << 12)
            | ((chunk.get(2).copied().unwrap_or(64).min(63) as u32) << 6)
            | chunk.get(3).copied().unwrap_or(64).min(63) as u32;
        out.push((n >> 16) as u8);
        if chunk.get(2).copied().unwrap_or(64) != 64 {
            out.push((n >> 8) as u8);
        }
        if chunk.get(3).copied().unwrap_or(64) != 64 {
            out.push(n as u8);
        }
    }
    Some(out)
}

fn system_now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

fn parse_date(s: &str) -> f64 {
    let s = s.trim();
    let date = s.split('T').next().unwrap_or(s);
    let mut parts = date.split('-');
    let y: i64 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(1970);
    let m: u32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(1);
    let d: u32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(1);
    let mut time = s.split('T').nth(1).unwrap_or("00:00:00");
    // ISO timezone suffixes (`Z`, `+HH:MM`, `-HHMM`) offset the wall clock.
    // Obfuscated page code uses Date arithmetic to pick array slots.
    let mut tz_minutes: i64 = 0;
    if let Some(rest) = time.strip_suffix('Z').or_else(|| time.strip_suffix('z')) {
        time = rest;
    } else if let Some(pos) = time.rfind(|c| c == '+' || c == '-') {
        let sign: i64 = if time.as_bytes()[pos] == b'+' { 1 } else { -1 };
        let tz = &time[pos + 1..];
        time = &time[..pos];
        let (oh, om) = if let Some((a, b)) = tz.split_once(':') {
            (a.parse::<i64>().unwrap_or(0), b.parse::<i64>().unwrap_or(0))
        } else if tz.len() >= 3 {
            (tz[..2].parse::<i64>().unwrap_or(0), tz[2..].parse::<i64>().unwrap_or(0))
        } else {
            (tz.parse::<i64>().unwrap_or(0), 0)
        };
        tz_minutes = sign * (oh * 60 + om);
    }
    let mut tp = time.split(':');
    let hh: i64 = tp.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let mm: i64 = tp.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let ss_part = tp.next().unwrap_or("0");
    let mut sp = ss_part.split('.');
    let ss: i64 = sp.next().and_then(|p| p.parse().ok()).unwrap_or(0);
    let frac: String = sp.next().unwrap_or("").chars().take(3).collect();
    let milli: i64 = format!("{frac:0<3}").parse().unwrap_or(0);
    (days_from_civil(y, m, d) * 86_400_000 + hh * 3_600_000 + mm * 60_000 + ss * 1000 + milli
        - tz_minutes * 60_000) as f64
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

/// Current local (UTC) date parts, widened for arithmetic in the setters.
fn current_date_parts(this: &Value) -> Result<(i64, i64, i64, i64, i64, i64, i64), JsError> {
    let ms = require_date(this)?;
    let p = date_parts(ms);
    Ok((p.0, p.1 as i64, p.2 as i64, p.3, p.4, p.5, p.6))
}

/// Writes a date assembled from parts back into the receiver, normalising
/// out-of-range months, days and time components, and returns the new time.
fn set_date_parts(
    this: &Value,
    parts: (i64, i64, i64, i64, i64, i64, i64),
) -> Result<Value, JsError> {
    let ms = require_date(this)?;
    if !ms.is_finite() {
        return Ok(Value::Number(f64::NAN));
    }
    let (y, mo, d, hh, mi, ss, milli) = parts;
    let months = y * 12 + mo;
    let year = months.div_euclid(12);
    let month = months.rem_euclid(12) as u32;
    let days = days_from_civil(year, month + 1, 1) + (d - 1);
    let value = (days * 86_400_000 + hh * 3_600_000 + mi * 60_000 + ss * 1000 + milli) as f64;
    if let Value::Object(o) = this {
        set_kind(&o, ObjKind::Date(value));
    }
    Ok(Value::Number(value))
}

fn date_parts(ms: f64) -> (i64, u32, u32, i64, i64, i64, i64) {
    if !ms.is_finite() {
        return (1970, 0, 1, 0, 0, 0, 0);
    }
    let secs = (ms / 1000.0).floor() as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    (y, m - 1, d, rem / 3600, (rem % 3600) / 60, rem % 60, (ms as i64).rem_euclid(1000))
}

fn weekday(ms: f64) -> f64 {
    let days = (ms / 86_400_000.0).floor() as i64;
    ((days + 4).rem_euclid(7)) as f64
}

fn format_date(ms: f64) -> String {
    if !ms.is_finite() {
        return "Invalid Date".into();
    }
    let (y, m, d, hh, mm, ss, milli) = date_parts(ms);
    format!("{y:04}-{:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}.{milli:03}Z", m + 1)
}

/// Deep-copies arrays, plain objects and dates for `structuredClone`.
/// Functions, promises, maps, sets and cycles are rejected like the web API.
fn clone_structured(it: &mut Interp, v: &Value, depth: usize) -> Result<Value, JsError> {
    if depth > 64 {
        return Err(JsError::type_error(
            "structuredClone: object is too deeply nested or circular",
        ));
    }
    if let Some(values) = array_values(v) {
        let mut out = Vec::with_capacity(values.len());
        for item in &values {
            out.push(clone_structured(it, item, depth + 1)?);
        }
        return Ok(it.array_from(out));
    }
    if let Some(src) = v.as_object() {
        let date = match &src.borrow().kind {
            ObjKind::Date(t) => Some(*t),
            ObjKind::Map(_) | ObjKind::Set(_) | ObjKind::Promise(_) | ObjKind::Function(_) => {
                return Err(JsError::type_error(
                    "structuredClone: value cannot be cloned",
                ))
            }
            _ => None,
        };
        if let Some(t) = date {
            let obj = new_object(Some(it.intrinsics.date_proto.clone()));
            set_kind(&obj, ObjKind::Date(t));
            return Ok(Value::Object(obj));
        }
        let obj = it.object();
        let target = obj.as_object().unwrap().clone();
        for (k, val) in own_key_values(&src) {
            let cloned = clone_structured(it, &val, depth + 1)?;
            define(&target, &k, cloned);
        }
        return Ok(obj);
    }
    Ok(v.clone())
}

/// A working `MessageChannel`. React's scheduler is the main user: it posts a
/// message and waits for the port's `message` event to perform the next unit of
/// work, so a channel whose listeners are ignored stalls every render.
fn make_message_channel(it: &mut Interp) -> Value {
    let channel = it.object();
    let port1 = it.object();
    let port2 = it.object();
    type PortListeners = Rc<std::cell::RefCell<Vec<(String, Value)>>>;
    let listeners1: PortListeners = Rc::new(std::cell::RefCell::new(Vec::new()));
    let listeners2: PortListeners = Rc::new(std::cell::RefCell::new(Vec::new()));
    let ports = [
        (port1.clone(), port2.clone(), listeners1.clone(), listeners2.clone()),
        (port2.clone(), port1.clone(), listeners2.clone(), listeners1.clone()),
    ];
    for (port, peer, mine, theirs) in ports {
        let Some(o) = port.as_object().cloned() else { continue };
        define(&o, "onmessage", Value::Null);
        define(&o, "onmessageerror", Value::Null);
        define(&o, "start", it.native("start", 0, |_, _, _| Ok(Value::Undefined)));
        define(&o, "close", it.native("close", 0, |_, _, _| Ok(Value::Undefined)));
        let add = mine.clone();
        define(&o, "addEventListener", it.native("addEventListener", 2, move |it, _, args| {
            let event = it.to_string(&arg(&args, 0))?;
            let cb = arg(&args, 1);
            if std::env::var_os("VEYRA_DEBUG_MSGCH").is_some() {
                eprintln!("[veyra] MessagePort.addEventListener({event})");
            }
            add.borrow_mut().push((event, cb));
            Ok(Value::Undefined)
        }));
        let remove = mine.clone();
        define(&o, "removeEventListener", it.native("removeEventListener", 2, move |it, _, args| {
            let event = it.to_string(&arg(&args, 0))?;
            let cb = arg(&args, 1);
            let cb_obj = cb.as_object();
            remove.borrow_mut().retain(|(name, listener)| {
                if *name != event {
                    return true;
                }
                match (listener.as_object(), cb_obj.as_ref()) {
                    (Some(a), Some(b)) => !Rc::ptr_eq(a, b),
                    _ => true,
                }
            });
            Ok(Value::Undefined)
        }));
        define(&o, "postMessage", it.native("postMessage", 1, move |it, _, args| {
            let data = arg(&args, 0);
            if std::env::var_os("VEYRA_DEBUG_MSGCH").is_some() {
                eprintln!("[veyra] MessagePort.postMessage");
            }
            let peer_port = peer.clone();
            let peer_listeners = theirs.clone();
            let task = it.native("message", 0, move |it, _, _| {
                let event = it.object();
                if let Some(eo) = event.as_object() {
                    define(eo, "type", Value::string("message"));
                    define(eo, "data", data.clone());
                    define(eo, "target", peer_port.clone());
                    define(eo, "currentTarget", peer_port.clone());
                    define(eo, "source", Value::Null);
                    define(eo, "ports", it.array_from(vec![]));
                }
                let handlers: Vec<Value> = peer_listeners
                    .borrow()
                    .iter()
                    .filter(|(name, _)| name == "message" || name == "messageerror")
                    .map(|(_, cb)| cb.clone())
                    .collect();
                for cb in handlers {
                    it.call_value(&cb, peer_port.clone(), vec![event.clone()])?;
                }
                let onmessage = it.get_member(peer_port.clone(), "onmessage")?;
                if onmessage.is_callable() {
                    it.call_value(&onmessage, peer_port.clone(), vec![event.clone()])?;
                }
                Ok(Value::Undefined)
            });
            it.add_timer(task, 0.0, false, vec![]);
            Ok(Value::Undefined)
        }));
    }
    if let Some(o) = channel.as_object() {
        define(o, "port1", port1);
        define(o, "port2", port2);
    }
    channel
}

fn populate_url(it: &mut Interp, obj: &Value, url: &veyra_common::Url) {
    let some = obj.as_object().cloned();
    let Some(o) = some else { return };
    let host = if let Some(port) = url.port {
        format!("{}:{port}", url.host)
    } else {
        url.host.clone()
    };
    let origin = url
        .origin()
        .map(|o| {
            let default_port = (o.scheme == "http" && o.port == 80) || (o.scheme == "https" && o.port == 443);
            if default_port { format!("{}://{}", o.scheme, o.host) } else { format!("{}://{}:{}", o.scheme, o.host, o.port) }
        })
        .unwrap_or_else(|| "null".into());
    for (name, value) in [
        ("href", url.to_string()),
        ("protocol", format!("{}:", url.scheme)),
        ("host", host),
        ("hostname", url.host.clone()),
        ("pathname", url.path.clone()),
        ("search", url.query.as_ref().map(|q| format!("?{q}")).unwrap_or_default()),
        ("hash", url.fragment.as_ref().map(|f| format!("#{f}")).unwrap_or_default()),
        ("origin", origin),
        ("username", url.username.clone()),
        ("password", url.password.clone()),
    ] {
        define(&o, name, Value::string(value));
    }
    let params = it.object();
    if let Some(p) = params.as_object().cloned() {
        define_params_api(it, &p);
        let entries = url.query.as_ref().map(|q| parse_query(q)).unwrap_or_default();
        set_params_entries(it, &params, &entries);
    }
    define(&o, "searchParams", params);
    // `String(url)` and template literals stringify through toString; without
    // these a URL turned into "[object Object]" and `new URL(x, someUrl)` — the
    // pattern bundlers use for chunk URLs — failed with "Invalid URL".
    let href = Value::string(url.to_string());
    define(
        &o,
        "toString",
        it.native("toString", 0, move |_, _, _| Ok(href.clone())),
    );
    let href_json = Value::string(url.to_string());
    define(
        &o,
        "toJSON",
        it.native("toJSON", 0, move |_, _, _| Ok(href_json.clone())),
    );
    let href_prim = Value::string(url.to_string());
    define(
        &o,
        "toPrimitive",
        it.native("toPrimitive", 0, move |_, _, _| Ok(href_prim.clone())),
    );
}

fn params_entries(it: &mut Interp, value: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Ok(items) = it.get_member(value.clone(), "__entries") else { return out };
    let Some(items) = array_values(&items) else { return out };
    for item in items {
        if let Some(pair) = array_values(&item) {
            let key = pair.first().map(|v| it.to_string(v).unwrap_or_default()).unwrap_or_default();
            let val = pair.get(1).map(|v| it.to_string(v).unwrap_or_default()).unwrap_or_default();
            out.push((key, val));
        }
    }
    out
}

fn set_params_entries(it: &mut Interp, obj: &Value, entries: &[(String, String)]) {
    let arr = it.array_from(
        entries
            .iter()
            .map(|(k, v)| it.array_from(vec![Value::string(k.clone()), Value::string(v.clone())]))
            .collect(),
    );
    if let Some(o) = obj.as_object() {
        define(o, "__entries", arr);
    }
}

fn find_param(entries: &[(String, String)], name: &str) -> Option<String> {
    entries.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
}

fn define_params_api(it: &mut Interp, o: &ObjRef) {
    define(o, "get", it.native("get", 1, |it, this, args| {
        let name = it.to_string(&arg(&args, 0))?;
        let entries = params_entries(it, &this);
        Ok(find_param(&entries, &name).map(Value::string).unwrap_or(Value::Null))
    }));
    define(o, "getAll", it.native("getAll", 1, |it, this, args| {
        let name = it.to_string(&arg(&args, 0))?;
        let entries = params_entries(it, &this);
        Ok(it.array_from(entries.into_iter().filter(|(k, _)| *k == name).map(|(_, v)| Value::string(v)).collect()))
    }));
    define(o, "has", it.native("has", 1, |it, this, args| {
        let name = it.to_string(&arg(&args, 0))?;
        let entries = params_entries(it, &this);
        Ok(Value::Bool(entries.iter().any(|(k, _)| *k == name)))
    }));
    define(o, "append", it.native("append", 2, |it, this, args| {
        let name = it.to_string(&arg(&args, 0))?;
        let value = it.to_string(&arg(&args, 1))?;
        let mut entries = params_entries(it, &this);
        entries.push((name, value));
        set_params_entries(it, &this, &entries);
        Ok(Value::Undefined)
    }));
    define(o, "set", it.native("set", 2, |it, this, args| {
        let name = it.to_string(&arg(&args, 0))?;
        let value = it.to_string(&arg(&args, 1))?;
        let mut entries = params_entries(it, &this);
        if let Some(pos) = entries.iter().position(|(k, _)| *k == name) {
            entries.retain(|(k, _)| *k != name);
            entries.insert(pos.min(entries.len()), (name, value));
        } else {
            entries.push((name, value));
        }
        set_params_entries(it, &this, &entries);
        Ok(Value::Undefined)
    }));
    define(o, "delete", it.native("delete", 1, |it, this, args| {
        let name = it.to_string(&arg(&args, 0))?;
        let mut entries = params_entries(it, &this);
        entries.retain(|(k, _)| *k != name);
        set_params_entries(it, &this, &entries);
        Ok(Value::Undefined)
    }));
    define(o, "toString", it.native("toString", 0, |it, this, _| {
        let entries = params_entries(it, &this);
        Ok(Value::string(entries.iter().map(|(k, v)| format!("{}={}", form_encode(k), form_encode(v))).collect::<Vec<_>>().join("&")))
    }));
    define(o, "keys", it.native("keys", 0, |it, this, _| {
        let entries = params_entries(it, &this);
        let values = entries.into_iter().map(|(k, _)| Value::string(k)).collect();
        Ok(make_iterator(it, values))
    }));
    define(o, "values", it.native("values", 0, |it, this, _| {
        let entries = params_entries(it, &this);
        let values = entries.into_iter().map(|(_, v)| Value::string(v)).collect();
        Ok(make_iterator(it, values))
    }));
    // `URLSearchParams` is iterable (react-router builds query objects with
    // `Object.fromEntries(new URLSearchParams(search))`).
    let entries = it.native("entries", 0, |it, this, _| {
        let entries = params_entries(it, &this);
        let pairs = entries.into_iter().map(|(k, v)| it.array_from(vec![Value::string(k), Value::string(v)])).collect();
        Ok(make_iterator(it, pairs))
    });
    define(o, "entries", entries.clone());
    define(o, "@@symbol:Symbol.iterator", entries);
    define(o, "forEach", it.native("forEach", 1, |it, this, args| {
        let cb = arg(&args, 0);
        let entries = params_entries(it, &this);
        for (k, v) in entries {
            it.call_value(&cb, Value::Undefined, vec![Value::string(v), Value::string(k), this.clone()])?;
        }
        Ok(Value::Undefined)
    }));
    define(o, "sort", it.native("sort", 0, |it, this, _| {
        let mut entries = params_entries(it, &this);
        entries.sort_by(|a, b| a.0.cmp(&b.0));
        set_params_entries(it, &this, &entries);
        Ok(Value::Undefined)
    }));
    define(o, "size", Value::Number(0.0));
}

fn header_init_pairs(it: &mut Interp, init: Option<Value>) -> Result<Vec<(String, String)>, JsError> {
    let mut out = Vec::new();
    match init {
        Some(Value::String(s)) => {
            for line in s.split('\n') {
                if let Some((k, v)) = line.split_once(':') {
                    out.push((k.trim().to_string(), v.trim().to_string()));
                }
            }
        }
        Some(Value::Object(o)) => {
            if let Ok(existing) = it.get_member(Value::Object(o.clone()), "__entries") {
                if !existing.is_undefined() {
                    return Ok(params_entries(it, &Value::Object(o.clone())));
                }
            }
            // Headers are often built from a Map or any other iterable of
            // [name, value] pairs; those carry no own enumerable keys, so a
            // plain property walk would silently drop every header.
            let map_entries = match &o.borrow().kind {
                ObjKind::Map(entries) => Some(entries.clone()),
                _ => None,
            };
            if let Some(entries) = map_entries {
                for (k, v) in entries {
                    out.push((it.to_string(&k)?, it.to_string(&v)?));
                }
                return Ok(out);
            }
            let is_array = matches!(&o.borrow().kind, ObjKind::Array(_));
            let mut pairs: Option<Vec<Value>> = None;
            if is_array {
                pairs = array_values(&Value::Object(o.clone()));
            } else {
                let iterable = it
                    .get_member(Value::Object(o.clone()), "@@symbol:Symbol.iterator")
                    .map(|v| !v.is_nullish())
                    .unwrap_or(false);
                if iterable {
                    pairs = it.iterate(&Value::Object(o.clone())).ok();
                }
            }
            if let Some(pairs) = pairs {
                for pair in pairs {
                    if let Some(items) = array_values(&pair) {
                        if items.len() >= 2 {
                            out.push((it.to_string(&items[0])?, it.to_string(&items[1])?));
                        }
                    }
                }
                return Ok(out);
            }
            for (k, v) in own_key_values(&o) {
                out.push((k, it.to_string(&v)?));
            }
        }
        _ => {}
    }
    Ok(out)
}

fn make_headers(it: &mut Interp, init: Option<Value>) -> Value {
    let obj = it.object();
    if let Some(o) = obj.as_object().cloned() {
        // A response's headers are a Headers instance.
        let proto = it
            .get_member(Value::Object(it.global.clone()), "Headers")
            .and_then(|c| it.get_member(c, "prototype"))
            .ok()
            .and_then(|p| p.as_object().cloned());
        match proto {
            Some(p) => set_object_proto(&o, Some(p)),
            None => define_headers_api(it, &o),
        }
        let entries = header_init_pairs(it, init).unwrap_or_default();
        set_params_entries(it, &obj, &entries);
    }
    obj
}

fn define_headers_api(it: &mut Interp, o: &ObjRef) {
    define(o, "get", it.native("get", 1, |it, this, args| {
        // Every value of the name, joined by ", ".
        let name = it.to_string(&arg(&args, 0))?.to_lowercase();
        let values: Vec<String> = params_entries(it, &this)
            .into_iter()
            .filter(|(k, _)| k.to_lowercase() == name)
            .map(|(_, v)| v)
            .collect();
        Ok(if values.is_empty() { Value::Null } else { Value::string(values.join(", ")) })
    }));
    define(o, "has", it.native("has", 1, |it, this, args| {
        let name = it.to_string(&arg(&args, 0))?.to_lowercase();
        let entries = params_entries(it, &this);
        Ok(Value::Bool(entries.iter().any(|(k, _)| k.to_lowercase() == name)))
    }));
    define(o, "set", it.native("set", 2, |it, this, args| {
        let name = it.to_string(&arg(&args, 0))?;
        let value = it.to_string(&arg(&args, 1))?;
        let mut entries = params_entries(it, &this);
        entries.retain(|(k, _)| !k.eq_ignore_ascii_case(&name));
        entries.push((name, value));
        set_params_entries(it, &this, &entries);
        Ok(Value::Undefined)
    }));
    define(o, "append", it.native("append", 2, |it, this, args| {
        let name = it.to_string(&arg(&args, 0))?;
        let value = it.to_string(&arg(&args, 1))?;
        let mut entries = params_entries(it, &this);
        entries.push((name, value));
        set_params_entries(it, &this, &entries);
        Ok(Value::Undefined)
    }));
    define(o, "delete", it.native("delete", 1, |it, this, args| {
        let name = it.to_string(&arg(&args, 0))?;
        let mut entries = params_entries(it, &this);
        entries.retain(|(k, _)| !k.eq_ignore_ascii_case(&name));
        set_params_entries(it, &this, &entries);
        Ok(Value::Undefined)
    }));
    define(o, "forEach", it.native("forEach", 1, |it, this, args| {
        let cb = arg(&args, 0);
        let entries = params_entries(it, &this);
        for (k, v) in entries {
            it.call_value(&cb, Value::Undefined, vec![Value::string(v), Value::string(k), this.clone()])?;
        }
        Ok(Value::Undefined)
    }));
    // Iteration yields lower-cased names in sorted order with the values of
    // a repeated name joined by ", " (set-cookie stays separate), as an
    // iterator: `headers.entries().next()`, `for (const [k, v] of headers)`.
    fn sorted_pairs(it: &mut Interp, this: &Value) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        for (k, v) in params_entries(it, this) {
            let k = k.to_ascii_lowercase();
            match out.iter_mut().find(|(n, _)| *n == k && k != "set-cookie") {
                Some((_, existing)) => {
                    existing.push_str(", ");
                    existing.push_str(&v);
                }
                None => out.push((k, v)),
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }
    fn iterator(it: &mut Interp, values: Vec<Value>) -> Result<Value, JsError> {
        let array = it.array_from(values);
        let method = it.get_member(array.clone(), "@@symbol:Symbol.iterator")?;
        it.call_value(&method, array, Vec::new())
    }
    let entries = it.native("entries", 0, |it, this, _| {
        let pairs = sorted_pairs(it, &this);
        let values = pairs.into_iter().map(|(k, v)| it.array_from(vec![Value::string(k), Value::string(v)])).collect();
        iterator(it, values)
    });
    define(o, "entries", entries.clone());
    define(o, "@@symbol:Symbol.iterator", entries);
    define(o, "keys", it.native("keys", 0, |it, this, _| {
        let values = sorted_pairs(it, &this).into_iter().map(|(k, _)| Value::string(k)).collect();
        iterator(it, values)
    }));
    define(o, "values", it.native("values", 0, |it, this, _| {
        let values = sorted_pairs(it, &this).into_iter().map(|(_, v)| Value::string(v)).collect();
        iterator(it, values)
    }));
    define(o, "getSetCookie", it.native("getSetCookie", 0, |it, this, _| {
        let values = params_entries(it, &this)
            .into_iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
            .map(|(_, v)| Value::string(v))
            .collect();
        Ok(it.array_from(values))
    }));
}

fn parse_query(query: &str) -> Vec<(String, String)> {
    query
        .trim_start_matches('?')
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| match pair.split_once('=') {
            Some((k, v)) => (form_decode(k), form_decode(v)),
            None => (form_decode(pair), String::new()),
        })
        .collect()
}

fn form_decode(s: &str) -> String {
    percent_decode(&s.replace('+', " "))
}

fn form_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'*');
        if keep {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn format_grouped(n: f64, min_frac: usize, max_frac: usize, grouping: bool) -> String {
    if !n.is_finite() {
        return if n.is_nan() { "NaN".into() } else if n > 0.0 { "∞".into() } else { "-∞".into() };
    }
    let negative = n < 0.0;
    let text = format!("{:.max_frac$}", n.abs());
    let (int_part, frac_part) = match text.split_once('.') {
        Some((a, b)) => (a.to_string(), b.to_string()),
        None => (text, String::new()),
    };
    let mut frac_part = frac_part;
    while frac_part.len() > min_frac && frac_part.ends_with('0') {
        frac_part.pop();
    }
    let mut int_part = int_part;
    if grouping {
        let mut grouped = String::new();
        let digits: Vec<char> = int_part.chars().collect();
        for (i, c) in digits.iter().enumerate() {
            if i > 0 && (digits.len() - i) % 3 == 0 {
                grouped.push(',');
            }
            grouped.push(*c);
        }
        int_part = grouped;
    }
    let mut out = if frac_part.is_empty() { int_part } else { format!("{int_part}.{frac_part}") };
    if negative {
        out.insert(0, '-');
    }
    out
}

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

fn utc_date_string(ms: f64) -> String {
    if !ms.is_finite() {
        return "Invalid Date".into();
    }
    let (y, m, d, hh, mm, ss, _) = date_parts(ms);
    format!(
        "{}, {:02} {} {} {:02}:{:02}:{:02} GMT",
        WEEKDAYS[weekday(ms) as usize], d, MONTHS[m as usize], y, hh, mm, ss
    )
}

fn make_response(it: &mut Interp, resp: crate::host::FetchResponse) -> Value {
    let obj = it.object();
    // Captured before the fields are moved into the response object below.
    let clone_status = resp.status;
    let clone_url = resp.url.to_string();
    let clone_headers = resp.headers.clone();
    let clone_redirected = resp.redirected;
    let clone_type = resp.response_type.clone();
    let raw = resp.bytes.clone();
    if let Some(o) = obj.as_object() {
        define(o, "status", Value::Number(resp.status as f64));
        define(o, "ok", Value::Bool(resp.status >= 200 && resp.status < 300));
        define(o, "url", Value::string(resp.url));
        define(o, "redirected", Value::Bool(resp.redirected));
        define(o, "type", Value::string(resp.response_type));
        define(o, "statusText", Value::string(String::new()));
        define(o, "bodyUsed", Value::Bool(false));
        let body_stream = raw.clone();
        define_accessor(
            o,
            "body",
            Some(it.native("get body", 0, move |it, _, _| {
                let helper = it.get_member(Value::Object(it.global.clone()), "__veyraByteStream")?;
                let bytes = crate::typed::uint8_array(it, (*body_stream).clone());
                it.call_value(&helper, Value::Undefined, vec![bytes])
            })),
            None,
            true,
        );
        let headers = it.object();
        if let Some(h) = headers.as_object() {
            let list = resp.headers.clone();
            define(h, "get", it.native("get", 1, move |it, _, args| {
                let name = it.to_string(&arg(&args, 0))?.to_lowercase();
                Ok(list
                    .iter()
                    .find(|(k, _)| k.to_lowercase() == name)
                    .map(|(_, v)| Value::string(v.clone()))
                    .unwrap_or(Value::Null))
            }));
        }
        define(o, "headers", headers);
        let body = resp.body;
        define(o, "__body", Value::string(body.clone()));
        define(
            o,
            "__body_bytes",
            it.array_from(raw.iter().map(|b| Value::Number(*b as f64)).collect()),
        );
        define(o, "text", it.native("text", 0, {
            let body = body.clone();
            move |it, _, _| {
                let (p, d) = it.new_promise();
                it.resolve_promise(&d, Value::string(body.clone()));
                Ok(p)
            }
        }));
        // Binary bodies: the exact bytes, as an ArrayBuffer or Uint8Array.
        define(o, "arrayBuffer", it.native("arrayBuffer", 0, {
            let raw = raw.clone();
            move |it, _, _| {
                let (p, d) = it.new_promise();
                let (buf, _) = crate::typed::new_buffer(it, (*raw).clone());
                it.resolve_promise(&d, Value::Object(buf));
                Ok(p)
            }
        }));
        define(o, "bytes", it.native("bytes", 0, {
            let raw = raw.clone();
            move |it, _, _| {
                let (p, d) = it.new_promise();
                let arr = crate::typed::uint8_array(it, (*raw).clone());
                it.resolve_promise(&d, arr);
                Ok(p)
            }
        }));
        define(o, "blob", it.native("blob", 0, {
            let body = body.clone();
            let ty = resp
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            move |it, _, _| {
                let (p, d) = it.new_promise();
                let ctor = it.get_member(Value::Object(it.global.clone()), "Blob")?;
                let parts = it.array_from(vec![Value::string(body.clone())]);
                let opts = it.object();
                if let Some(o) = opts.as_object() {
                    define(o, "type", Value::string(ty.clone()));
                }
                let blob = it.construct(&ctor, vec![parts, opts])?;
                it.resolve_promise(&d, blob);
                Ok(p)
            }
        }));
        define(o, "json", it.native("json", 0, {
            let body = body.clone();
            move |it, _, _| {
                let (p, d) = it.new_promise();
                match it.json_parse(&body) {
                    Ok(v) => it.resolve_promise(&d, v),
                    Err(e) => {
                        let ev = it.error_value(&e);
                        it.reject_promise(&d, ev);
                    }
                }
                Ok(p)
            }
        }));
        // `clone()` hands back an independent Response over the same body, so
        // one consumer can read text while another parses JSON (icon managers
        // fetch an SVG once and clone it per request, for example).
        let clone_body = body.clone();
        define(o, "clone", it.native("clone", 0, move |it, _, _| {
            Ok(make_response(
                it,
                crate::host::FetchResponse {
                    status: clone_status,
                    url: clone_url.clone(),
                    headers: clone_headers.clone(),
                    body: clone_body.clone(),
                    bytes: raw.clone(),
                    redirected: clone_redirected,
                    response_type: clone_type.clone(),
                },
            ))
        }));
    }
    obj
}

trait NumberExt {
    fn is_number_nan(&self) -> bool;
}

impl NumberExt for Value {
    fn is_number_nan(&self) -> bool {
        matches!(self, Value::Number(n) if n.is_nan())
    }

}

/// Global `eval`. Page-inserted instrumentation and some Google loaders call
/// `eval` as a free identifier, so it must exist on the global object and in
/// global scope lookup.
fn install_eval(it: &mut Interp) {
    let eval_fn = it.native("eval", 1, |it, _, args| {
        let Some(src) = args.first() else { return Ok(Value::Undefined) };
        let Value::String(text) = src else { return Ok(src.clone()) };
        it.eval_source(text)
    });
    it.set_global("eval", eval_fn);
}

/// The description of a symbol value (`@@symbol:<desc>:<id>`,
/// `@@symbol:for:<key>` or a well-known `@@symbol:Symbol.<name>`).
fn symbol_description(v: &Value) -> Option<String> {
    let s = v.as_str()?;
    let body = s.strip_prefix("@@symbol:")?;
    if body.starts_with("Symbol.") {
        return Some(body.to_string());
    }
    if let Some(key) = body.strip_prefix("for:") {
        return Some(key.to_string());
    }
    Some(match body.rfind(':') {
        Some(i) => body[..i].to_string(),
        None => body.to_string(),
    })
}

/// A bigint in the given radix, lower-case digits, `-` for negatives.
fn bigint_to_radix(n: i128, radix: u32) -> String {
    if radix == 10 {
        return n.to_string();
    }
    let negative = n < 0;
    let mut m = n.unsigned_abs();
    if m == 0 {
        return "0".into();
    }
    let mut digits = Vec::new();
    while m > 0 {
        digits.push(std::char::from_digit((m % radix as u128) as u32, radix).unwrap_or('0'));
        m /= radix as u128;
    }
    if negative {
        digits.push('-');
    }
    digits.iter().rev().collect()
}

/// Array.prototype.sort's ordering: `undefined` last without consulting the
/// comparator, the rest by the comparator (or by string value), stably.
/// A merge sort that accepts any comparator, including an inconsistent one
/// (`() => Math.random() - 0.5` shuffles are common), where the standard
/// library's sort panics; a throwing comparator aborts with its error.
pub fn js_sort(it: &mut Interp, values: &mut Vec<Value>, comparator: &Value) -> Result<(), JsError> {
    let (mut defined, undefined): (Vec<Value>, Vec<Value>) = values.drain(..).partition(|v| !v.is_undefined());
    if comparator.is_callable() {
        let cmp = comparator.clone();
        merge_sort(&mut defined, &mut |a: &Value, b: &Value| -> Result<bool, JsError> {
            // true when b must come before a.
            let r = it.call_value(&cmp, Value::Undefined, vec![a.clone(), b.clone()])?;
            Ok(it.to_number_value(&r)? > 0.0)
        })?;
    } else {
        let mut keyed: Vec<(String, Value)> = Vec::with_capacity(defined.len());
        for v in defined.drain(..) {
            keyed.push((it.to_string(&v)?, v));
        }
        // Code unit order, as JS compares strings.
        keyed.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
        defined = keyed.into_iter().map(|(_, v)| v).collect();
    }
    values.extend(defined);
    values.extend(undefined);
    Ok(())
}

fn merge_sort(
    v: &mut Vec<Value>,
    after: &mut dyn FnMut(&Value, &Value) -> Result<bool, JsError>,
) -> Result<(), JsError> {
    let n = v.len();
    if n < 2 {
        return Ok(());
    }
    let mut buf = v.clone();
    let mut width = 1;
    while width < n {
        let mut start = 0;
        while start < n {
            let mid = (start + width).min(n);
            let end = (start + 2 * width).min(n);
            let (mut i, mut j, mut k) = (start, mid, start);
            while i < mid && j < end {
                if after(&v[i], &v[j])? {
                    buf[k] = v[j].clone();
                    j += 1;
                } else {
                    buf[k] = v[i].clone();
                    i += 1;
                }
                k += 1;
            }
            while i < mid {
                buf[k] = v[i].clone();
                i += 1;
                k += 1;
            }
            while j < end {
                buf[k] = v[j].clone();
                j += 1;
                k += 1;
            }
            start = end;
        }
        std::mem::swap(v, &mut buf);
        width *= 2;
    }
    Ok(())
}
