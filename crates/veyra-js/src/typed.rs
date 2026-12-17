//! `ArrayBuffer`, the typed array views and `DataView`.
//!
//! A buffer is one shared block of bytes; every view over it reads and writes
//! those bytes through its own element type, so `new Uint8Array(buf)` and
//! `new Float64Array(buf)` see each other's writes, element stores wrap (or
//! clamp, for `Uint8ClampedArray`) like the specification says, and binary
//! code (protobuf decoders, image and font parsers, WebAssembly glue, text
//! codecs) gets the bytes it wrote back.

use std::cell::RefCell;
use std::rc::Rc;

use crate::runtime::Interp;
use crate::value::*;

pub struct BufferData {
    pub bytes: Vec<u8>,
    pub detached: bool,
}

pub type Bytes = Rc<RefCell<BufferData>>;

pub fn new_bytes(bytes: Vec<u8>) -> Bytes {
    Rc::new(RefCell::new(BufferData { bytes, detached: false }))
}

pub fn buffer_is_detached(b: &Bytes) -> bool {
    b.borrow().detached
}

pub fn buffer_len(b: &Bytes) -> usize {
    let d = b.borrow();
    if d.detached { 0 } else { d.bytes.len() }
}

pub fn buffer_bytes(b: &Bytes) -> Vec<u8> {
    let d = b.borrow();
    if d.detached { Vec::new() } else { d.bytes.clone() }
}

/// Detaches a buffer: its length becomes 0 and further operations reject it.
pub fn detach_buffer(b: &Bytes) {
    let mut d = b.borrow_mut();
    d.detached = true;
    d.bytes.clear();
}

/// Largest buffer a page may allocate.
const MAX_BYTES: usize = 512 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaKind {
    I8,
    U8,
    U8C,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
    BI64,
    BU64,
}

impl TaKind {
    pub const ALL: [TaKind; 11] = [
        TaKind::I8,
        TaKind::U8,
        TaKind::U8C,
        TaKind::I16,
        TaKind::U16,
        TaKind::I32,
        TaKind::U32,
        TaKind::F32,
        TaKind::F64,
        TaKind::BI64,
        TaKind::BU64,
    ];

    pub fn name(self) -> &'static str {
        match self {
            TaKind::I8 => "Int8Array",
            TaKind::U8 => "Uint8Array",
            TaKind::U8C => "Uint8ClampedArray",
            TaKind::I16 => "Int16Array",
            TaKind::U16 => "Uint16Array",
            TaKind::I32 => "Int32Array",
            TaKind::U32 => "Uint32Array",
            TaKind::F32 => "Float32Array",
            TaKind::F64 => "Float64Array",
            TaKind::BI64 => "BigInt64Array",
            TaKind::BU64 => "BigUint64Array",
        }
    }

    pub fn size(self) -> usize {
        match self {
            TaKind::I8 | TaKind::U8 | TaKind::U8C => 1,
            TaKind::I16 | TaKind::U16 => 2,
            TaKind::I32 | TaKind::U32 | TaKind::F32 => 4,
            TaKind::F64 | TaKind::BI64 | TaKind::BU64 => 8,
        }
    }

    fn index(self) -> usize {
        TaKind::ALL.iter().position(|k| *k == self).unwrap_or(0)
    }

    pub fn is_bigint(self) -> bool {
        matches!(self, TaKind::BI64 | TaKind::BU64)
    }

    /// The element stored at `b` (exactly `size()` bytes).
    pub fn read(self, b: &[u8], little: bool) -> Value {
        let mut buf = [0u8; 8];
        let n = self.size();
        buf[..n].copy_from_slice(&b[..n]);
        if !little {
            buf[..n].reverse();
        }
        match self {
            TaKind::I8 => Value::Number(buf[0] as i8 as f64),
            TaKind::U8 | TaKind::U8C => Value::Number(buf[0] as f64),
            TaKind::I16 => Value::Number(i16::from_le_bytes([buf[0], buf[1]]) as f64),
            TaKind::U16 => Value::Number(u16::from_le_bytes([buf[0], buf[1]]) as f64),
            TaKind::I32 => Value::Number(i32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as f64),
            TaKind::U32 => Value::Number(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as f64),
            TaKind::F32 => Value::Number(f32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as f64),
            TaKind::F64 => Value::Number(f64::from_le_bytes(buf)),
            TaKind::BI64 => Value::BigInt(i64::from_le_bytes(buf) as i128),
            TaKind::BU64 => Value::BigInt(u64::from_le_bytes(buf) as i128),
        }
    }

    /// Encodes `v` as this element type (little endian unless `little` is
    /// false): integers wrap modulo 2^n, `Uint8ClampedArray` clamps and rounds
    /// half to even, floats narrow.
    pub fn encode(self, v: &Value, little: bool) -> [u8; 8] {
        let mut out = [0u8; 8];
        let num = || match v {
            Value::BigInt(b) => *b as f64,
            other => other.to_number(),
        };
        let int32 = || {
            let n = num();
            if !n.is_finite() {
                0u32
            } else {
                n.trunc().rem_euclid(4294967296.0) as u64 as u32
            }
        };
        let big = || -> i128 {
            match v {
                Value::BigInt(b) => *b,
                other => {
                    let n = other.to_number();
                    if n.is_finite() { n.trunc() as i128 } else { 0 }
                }
            }
        };
        let n = self.size();
        match self {
            TaKind::I8 | TaKind::U8 => out[0] = int32() as u8,
            TaKind::U8C => {
                let x = num();
                out[0] = if x.is_nan() || x <= 0.0 {
                    0
                } else if x >= 255.0 {
                    255
                } else {
                    x.round_ties_even() as u8
                };
            }
            TaKind::I16 | TaKind::U16 => out[..2].copy_from_slice(&(int32() as u16).to_le_bytes()),
            TaKind::I32 | TaKind::U32 => out[..4].copy_from_slice(&int32().to_le_bytes()),
            TaKind::F32 => out[..4].copy_from_slice(&(num() as f32).to_le_bytes()),
            TaKind::F64 => out.copy_from_slice(&num().to_le_bytes()),
            TaKind::BI64 | TaKind::BU64 => out.copy_from_slice(&(big() as u64).to_le_bytes()),
        }
        if !little {
            out[..n].reverse();
        }
        out
    }
}

/// A typed array (or, with `kind == U8`, a `DataView`) over a buffer.
#[derive(Clone)]
pub struct View {
    pub kind: TaKind,
    pub bytes: Bytes,
    /// The `ArrayBuffer` object the view reports as `.buffer`.
    pub buffer: ObjRef,
    pub offset: usize,
    /// Element count (bytes for a DataView).
    pub length: usize,
}

impl View {
    pub fn is_detached(&self) -> bool {
        self.bytes.borrow().detached
    }

    pub fn get(&self, i: usize) -> Option<Value> {
        if i >= self.length {
            return None;
        }
        let s = self.kind.size();
        let b = self.bytes.borrow();
        if b.detached {
            return None;
        }
        let at = self.offset + i * s;
        b.bytes.get(at..at + s).map(|slice| self.kind.read(slice, true))
    }

    pub fn set(&self, i: usize, v: &Value) {
        if i >= self.length {
            return;
        }
        let s = self.kind.size();
        let enc = self.kind.encode(v, true);
        let mut b = self.bytes.borrow_mut();
        if b.detached {
            return;
        }
        let at = self.offset + i * s;
        if let Some(slot) = b.bytes.get_mut(at..at + s) {
            slot.copy_from_slice(&enc[..s]);
        }
    }

    pub fn values(&self) -> Vec<Value> {
        (0..self.length).filter_map(|i| self.get(i)).collect()
    }

    /// The bytes this view covers.
    pub fn byte_vec(&self) -> Vec<u8> {
        let b = self.bytes.borrow();
        if b.detached {
            return Vec::new();
        }
        let end = (self.offset + self.length * self.kind.size()).min(b.bytes.len());
        b.bytes.get(self.offset..end).map(|s| s.to_vec()).unwrap_or_default()
    }
}

/// Prototypes the typed-array machinery creates objects with.
#[derive(Clone)]
pub struct TypedProtos {
    pub array_buffer: ObjRef,
    pub data_view: ObjRef,
    pub typed_array: ObjRef,
    pub kinds: Vec<ObjRef>,
}

impl TypedProtos {
    pub fn all(&self) -> Vec<ObjRef> {
        let mut v = vec![self.array_buffer.clone(), self.data_view.clone(), self.typed_array.clone()];
        v.extend(self.kinds.iter().cloned());
        v
    }
}

fn protos(it: &Interp) -> TypedProtos {
    it.typed.clone().expect("typed arrays installed")
}

/// A new, zeroed `ArrayBuffer` object.
pub fn new_buffer(it: &mut Interp, bytes: Vec<u8>) -> (ObjRef, Bytes) {
    let data: Bytes = new_bytes(bytes);
    let obj = it.object();
    let o = obj.as_object().unwrap().clone();
    {
        let mut b = o.borrow_mut();
        b.kind = ObjKind::ArrayBuffer(data.clone());
        b.proto = Some(protos(it).array_buffer);
    }
    (o, data)
}

/// A new typed array of `kind` holding `bytes` (a fresh buffer).
pub fn new_typed(it: &mut Interp, kind: TaKind, bytes: Vec<u8>) -> Value {
    let length = bytes.len() / kind.size();
    let (buffer, data) = new_buffer(it, bytes);
    make_view(it, kind, data, buffer, 0, length, None)
}

/// `Uint8Array` over a copy of `bytes`, for host APIs that hand bytes to
/// script (`TextEncoder`, `Response.arrayBuffer`).
pub fn uint8_array(it: &mut Interp, bytes: Vec<u8>) -> Value {
    new_typed(it, TaKind::U8, bytes)
}

/// A new `DataView` over a fresh buffer holding `bytes`.
pub fn new_data_view(it: &mut Interp, bytes: Vec<u8>) -> Value {
    let length = bytes.len();
    let (buffer, data) = new_buffer(it, bytes);
    let obj = it.object();
    let o = obj.as_object().unwrap().clone();
    {
        let mut b = o.borrow_mut();
        b.kind = ObjKind::DataView(Box::new(View {
            kind: TaKind::U8,
            bytes: data,
            buffer,
            offset: 0,
            length,
        }));
        b.proto = Some(protos(it).data_view);
    }
    Value::Object(o)
}

fn make_view(
    it: &mut Interp,
    kind: TaKind,
    bytes: Bytes,
    buffer: ObjRef,
    offset: usize,
    length: usize,
    into: Option<ObjRef>,
) -> Value {
    let o = match into {
        Some(o) => o,
        None => {
            let obj = it.object();
            let o = obj.as_object().unwrap().clone();
            o.borrow_mut().proto = Some(protos(it).kinds[kind.index()].clone());
            o
        }
    };
    o.borrow_mut().kind = ObjKind::TypedArray(Box::new(View { kind, bytes, buffer, offset, length }));
    Value::Object(o)
}

/// The view behind a typed array value.
pub fn view_of(v: &Value) -> Option<View> {
    match v {
        Value::Object(o) => match &o.borrow().kind {
            ObjKind::TypedArray(view) => Some((**view).clone()),
            _ => None,
        },
        _ => None,
    }
}

fn data_view_of(v: &Value) -> Option<View> {
    match v {
        Value::Object(o) => match &o.borrow().kind {
            ObjKind::DataView(view) => Some((**view).clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Bytes of a buffer source: an `ArrayBuffer`, a typed array or a DataView.
pub fn buffer_source_bytes(v: &Value) -> Option<Vec<u8>> {
    match v {
        Value::Object(o) => match &o.borrow().kind {
            ObjKind::ArrayBuffer(b) => Some(buffer_bytes(b)),
            ObjKind::TypedArray(view) | ObjKind::DataView(view) => Some(view.byte_vec()),
            _ => None,
        },
        _ => None,
    }
}

fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Value::Undefined)
}

/// Relative index (negative counts from the end), clamped to `[0, len]`.
fn rel(v: &Value, len: usize, default: usize) -> usize {
    if v.is_undefined() {
        return default;
    }
    let n = v.to_number();
    let n = if n.is_nan() { 0.0 } else { n.trunc() };
    if n < 0.0 {
        (len as f64 + n).max(0.0) as usize
    } else {
        (n as usize).min(len)
    }
}

fn this_view(this: &Value, method: &str) -> Result<View, JsError> {
    let view = view_of(this)
        .ok_or_else(|| JsError::type_error(format!("{method}: receiver is not a typed array")))?;
    if view.is_detached() {
        return Err(JsError::type_error(format!("{method}: buffer is detached")));
    }
    Ok(view)
}

pub fn install(it: &mut Interp, object_proto: &ObjRef, array_proto: &ObjRef, function_proto: &ObjRef) {
    let mk = |it: &mut Interp, parent: &ObjRef| {
        let obj = it.object();
        let o = obj.as_object().unwrap().clone();
        o.borrow_mut().proto = Some(parent.clone());
        o
    };
    let ab_proto = mk(it, object_proto);
    let dv_proto = mk(it, object_proto);
    let ta_proto = mk(it, object_proto);
    let kinds: Vec<ObjRef> = TaKind::ALL.iter().map(|_| mk(it, &ta_proto)).collect();
    it.typed = Some(TypedProtos {
        array_buffer: ab_proto.clone(),
        data_view: dv_proto.clone(),
        typed_array: ta_proto.clone(),
        kinds: kinds.clone(),
    });

    // ---- ArrayBuffer --------------------------------------------------
    let ab_ctor = it.native("ArrayBuffer", 1, |it, this, args| {
        let len = arg(&args, 0).to_index();
        if len > MAX_BYTES {
            return Err(JsError::range_error("Array buffer allocation failed"));
        }
        let data: Bytes = new_bytes(vec![0u8; len]);
        let o = match this.as_object() {
            Some(o) if it.constructing => o.clone(),
            _ => return Ok(Value::Object(new_buffer(it, vec![0u8; len]).0)),
        };
        o.borrow_mut().kind = ObjKind::ArrayBuffer(data);
        Ok(Value::Undefined)
    });
    link_ctor(&ab_ctor, &ab_proto, function_proto);
    if let Some(c) = ab_ctor.as_object() {
        define(c, "isView", it.native("isView", 1, |_, _, args| {
            Ok(Value::Bool(matches!(&arg(&args, 0), Value::Object(o) if matches!(o.borrow().kind, ObjKind::TypedArray(_) | ObjKind::DataView(_)))))
        }));
    }
    getter(it, &ab_proto, "byteLength", |_, this| match this {
        Value::Object(o) => match &o.borrow().kind {
            ObjKind::ArrayBuffer(b) => Ok(Value::Number(buffer_len(b) as f64)),
            _ => Ok(Value::Number(0.0)),
        },
        _ => Ok(Value::Number(0.0)),
    });
    getter(it, &ab_proto, "maxByteLength", |_, this| match this {
        Value::Object(o) => match &o.borrow().kind {
            ObjKind::ArrayBuffer(b) => Ok(Value::Number(buffer_len(b) as f64)),
            _ => Ok(Value::Number(0.0)),
        },
        _ => Ok(Value::Number(0.0)),
    });
    getter(it, &ab_proto, "resizable", |_, _| Ok(Value::Bool(false)));
    getter(it, &ab_proto, "detached", |_, this| match this {
        Value::Object(o) => match &o.borrow().kind {
            ObjKind::ArrayBuffer(b) => Ok(Value::Bool(buffer_is_detached(b))),
            _ => Ok(Value::Bool(false)),
        },
        _ => Ok(Value::Bool(false)),
    });
    method(it, &ab_proto, "slice", 2, |it, this, args| {
        let bytes = match &this {
            Value::Object(o) => match &o.borrow().kind {
                ObjKind::ArrayBuffer(b) => {
                    if buffer_is_detached(b) {
                        return Err(JsError::type_error("ArrayBuffer.prototype.slice: buffer is detached"));
                    }
                    buffer_bytes(b)
                }
                _ => return Err(JsError::type_error("ArrayBuffer.prototype.slice: receiver is not an ArrayBuffer")),
            },
            _ => return Err(JsError::type_error("ArrayBuffer.prototype.slice: receiver is not an ArrayBuffer")),
        };
        let len = bytes.len();
        let a = rel(&arg(&args, 0), len, 0);
        let b = rel(&arg(&args, 1), len, len).max(a);
        Ok(Value::Object(new_buffer(it, bytes[a..b].to_vec()).0))
    });
    define(&ab_proto, "@@symbol:Symbol.toStringTag", Value::string("ArrayBuffer"));
    it.set_global("ArrayBuffer", ab_ctor.clone());
    it.set_global("SharedArrayBuffer", ab_ctor);

    // ---- %TypedArray%.prototype --------------------------------------
    // Iterators come from a plain array of the current values.
    for name in ["keys", "values", "entries", "@@symbol:Symbol.iterator"] {
        let src = if name == "@@symbol:Symbol.iterator" { "values" } else { name };
        let array_method = own_prop(array_proto, src).map(|p| p.value);
        if let Some(m) = array_method {
            method(it, &ta_proto, name, 0, move |it, this, _| {
                let v = this_view(&this, "iterator")?;
                let arr = it.array_from(v.values());
                it.call_value(&m, arr, vec![])
            });
        }
    }
    method(it, &ta_proto, "join", 1, |it, this, args| {
        let v = this_view(&this, "join")?;
        let sep = if arg(&args, 0).is_undefined() { ",".to_string() } else { it.to_string(&arg(&args, 0))? };
        let mut out = String::new();
        for (i, x) in v.values().iter().enumerate() {
            if i > 0 {
                out.push_str(&sep);
            }
            out.push_str(&it.to_string(x)?);
        }
        Ok(Value::string(out))
    });
    method(it, &ta_proto, "toString", 0, |it, this, _| {
        let join = it.get_member(this.clone(), "join")?;
        it.call_value(&join, this, vec![])
    });
    method(it, &ta_proto, "toLocaleString", 0, |it, this, _| {
        let join = it.get_member(this.clone(), "join")?;
        it.call_value(&join, this, vec![])
    });
    method(it, &ta_proto, "at", 1, |_, this, args| {
        let v = this_view(&this, "at")?;
        let n = arg(&args, 0).to_number();
        let n = if n.is_nan() { 0.0 } else { n.trunc() };
        let i = if n < 0.0 { v.length as f64 + n } else { n };
        Ok(if i < 0.0 { Value::Undefined } else { v.get(i as usize).unwrap_or(Value::Undefined) })
    });
    fn same(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Number(x), Value::Number(y)) => x == y,
            (Value::BigInt(x), Value::BigInt(y)) => x == y,
            (Value::Number(x), Value::BigInt(y)) | (Value::BigInt(y), Value::Number(x)) => *x == *y as f64,
            _ => false,
        }
    }
    method(it, &ta_proto, "indexOf", 1, |_, this, args| {
        let v = this_view(&this, "indexOf")?;
        let from = rel(&arg(&args, 1), v.length, 0);
        let needle = arg(&args, 0);
        Ok(Value::Number((from..v.length).find(|i| v.get(*i).map(|x| same(&x, &needle)).unwrap_or(false)).map(|i| i as f64).unwrap_or(-1.0)))
    });
    method(it, &ta_proto, "lastIndexOf", 1, |_, this, args| {
        let v = this_view(&this, "lastIndexOf")?;
        let needle = arg(&args, 0);
        let start = if args.len() > 1 { rel(&arg(&args, 1), v.length, v.length).min(v.length.saturating_sub(1)) } else { v.length.saturating_sub(1) };
        if v.length == 0 {
            return Ok(Value::Number(-1.0));
        }
        Ok(Value::Number((0..=start).rev().find(|i| v.get(*i).map(|x| same(&x, &needle)).unwrap_or(false)).map(|i| i as f64).unwrap_or(-1.0)))
    });
    method(it, &ta_proto, "includes", 1, |_, this, args| {
        let v = this_view(&this, "includes")?;
        let needle = arg(&args, 0);
        let nan = matches!(needle, Value::Number(n) if n.is_nan());
        let from = rel(&arg(&args, 1), v.length, 0);
        Ok(Value::Bool((from..v.length).any(|i| match v.get(i) {
            Some(Value::Number(x)) if nan => x.is_nan(),
            Some(x) => same(&x, &needle),
            None => false,
        })))
    });
    // Callback methods: (value, index, array) like Array.prototype.
    fn each<F>(it: &mut Interp, this: &Value, args: &[Value], name: &str, mut f: F) -> Result<Option<Value>, JsError>
    where
        F: FnMut(usize, &Value, &Value) -> Option<Value>,
    {
        let v = this_view(this, name)?;
        let cb = arg(args, 0);
        if !cb.is_callable() {
            return Err(JsError::type_error(format!("{name}: callback is not a function")));
        }
        for i in 0..v.length {
            let x = v.get(i).unwrap_or(Value::Undefined);
            let r = it.call_value(&cb, arg(args, 1), vec![x.clone(), Value::Number(i as f64), this.clone()])?;
            if let Some(out) = f(i, &x, &r) {
                return Ok(Some(out));
            }
        }
        Ok(None)
    }
    method(it, &ta_proto, "forEach", 1, |it, this, args| {
        each(it, &this, &args, "forEach", |_, _, _| None)?;
        Ok(Value::Undefined)
    });
    method(it, &ta_proto, "some", 1, |it, this, args| {
        Ok(each(it, &this, &args, "some", |_, _, r| r.truthy().then_some(Value::Bool(true)))?.unwrap_or(Value::Bool(false)))
    });
    method(it, &ta_proto, "every", 1, |it, this, args| {
        Ok(each(it, &this, &args, "every", |_, _, r| (!r.truthy()).then_some(Value::Bool(false)))?.unwrap_or(Value::Bool(true)))
    });
    method(it, &ta_proto, "find", 1, |it, this, args| {
        Ok(each(it, &this, &args, "find", |_, x, r| r.truthy().then(|| x.clone()))?.unwrap_or(Value::Undefined))
    });
    method(it, &ta_proto, "findIndex", 1, |it, this, args| {
        Ok(each(it, &this, &args, "findIndex", |i, _, r| r.truthy().then_some(Value::Number(i as f64)))?.unwrap_or(Value::Number(-1.0)))
    });
    for (name, want_index) in [("findLast", false), ("findLastIndex", true)] {
        method(it, &ta_proto, name, 1, move |it, this, args| {
            let v = this_view(&this, name)?;
            let cb = arg(&args, 0);
            for i in (0..v.length).rev() {
                let x = v.get(i).unwrap_or(Value::Undefined);
                if it.call_value(&cb, arg(&args, 1), vec![x.clone(), Value::Number(i as f64), this.clone()])?.truthy() {
                    return Ok(if want_index { Value::Number(i as f64) } else { x });
                }
            }
            Ok(if want_index { Value::Number(-1.0) } else { Value::Undefined })
        });
    }
    for (name, rev) in [("reduce", false), ("reduceRight", true)] {
        method(it, &ta_proto, name, 1, move |it, this, args| {
            let v = this_view(&this, name)?;
            let cb = arg(&args, 0);
            let mut idx: Vec<usize> = (0..v.length).collect();
            if rev {
                idx.reverse();
            }
            let mut iter = idx.into_iter();
            let mut acc = if args.len() > 1 {
                arg(&args, 1)
            } else {
                match iter.next() {
                    Some(i) => v.get(i).unwrap_or(Value::Undefined),
                    None => return Err(JsError::type_error("Reduce of empty array with no initial value")),
                }
            };
            for i in iter {
                let x = v.get(i).unwrap_or(Value::Undefined);
                acc = it.call_value(&cb, Value::Undefined, vec![acc, x, Value::Number(i as f64), this.clone()])?;
            }
            Ok(acc)
        });
    }
    fn view_len(v: &View) -> usize {
        if v.is_detached() { 0 } else { v.length }
    }
    getter(it, &ta_proto, "length", |_, this| Ok(Value::Number(view_of(&this).map(|v| view_len(&v)).unwrap_or(0) as f64)));
    getter(it, &ta_proto, "byteLength", |_, this| {
        Ok(Value::Number(view_of(&this).map(|v| view_len(&v) * v.kind.size()).unwrap_or(0) as f64))
    });
    getter(it, &ta_proto, "byteOffset", |_, this| {
        Ok(Value::Number(view_of(&this).filter(|v| !v.is_detached()).map(|v| v.offset).unwrap_or(0) as f64))
    });
    getter(it, &ta_proto, "buffer", |_, this| Ok(view_of(&this).map(|v| Value::Object(v.buffer)).unwrap_or(Value::Undefined)));
    getter(it, &ta_proto, "@@symbol:Symbol.toStringTag", |_, this| {
        Ok(view_of(&this).map(|v| Value::string(v.kind.name())).unwrap_or(Value::Undefined))
    });
    method(it, &ta_proto, "set", 1, |it, this, args| {
        let target = this_view(&this, "set")?;
        let offset = arg(&args, 1).to_index();
        let src = arg(&args, 0);
        let values = match view_of(&src) {
            Some(v) => v.values(),
            None => array_like(it, &src)?,
        };
        if offset + values.len() > target.length {
            return Err(JsError::range_error("offset is out of bounds"));
        }
        for (i, v) in values.iter().enumerate() {
            target.set(offset + i, v);
        }
        Ok(Value::Undefined)
    });
    method(it, &ta_proto, "subarray", 2, |it, this, args| {
        let v = this_view(&this, "subarray")?;
        let a = rel(&arg(&args, 0), v.length, 0);
        let b = rel(&arg(&args, 1), v.length, v.length).max(a);
        Ok(make_view(it, v.kind, v.bytes.clone(), v.buffer.clone(), v.offset + a * v.kind.size(), b - a, None))
    });
    method(it, &ta_proto, "slice", 2, |it, this, args| {
        let v = this_view(&this, "slice")?;
        let a = rel(&arg(&args, 0), v.length, 0);
        let b = rel(&arg(&args, 1), v.length, v.length).max(a);
        let s = v.kind.size();
        let bytes = v.bytes.borrow().bytes[v.offset + a * s..v.offset + b * s].to_vec();
        Ok(new_typed(it, v.kind, bytes))
    });
    method(it, &ta_proto, "fill", 1, |it, this, args| {
        let v = this_view(&this, "fill")?;
        let value = if v.kind.is_bigint() { arg(&args, 0) } else { Value::Number(it.to_number_value(&arg(&args, 0))?) };
        let a = rel(&arg(&args, 1), v.length, 0);
        let b = rel(&arg(&args, 2), v.length, v.length);
        for i in a..b {
            v.set(i, &value);
        }
        Ok(this)
    });
    method(it, &ta_proto, "map", 1, |it, this, args| {
        let v = this_view(&this, "map")?;
        let f = arg(&args, 0);
        let this_arg = arg(&args, 1);
        let out = new_typed(it, v.kind, vec![0u8; v.length * v.kind.size()]);
        let ov = view_of(&out).unwrap();
        for i in 0..v.length {
            let x = v.get(i).unwrap_or(Value::Undefined);
            let r = it.call_value(&f, this_arg.clone(), vec![x, Value::Number(i as f64), this.clone()])?;
            ov.set(i, &r);
        }
        Ok(out)
    });
    method(it, &ta_proto, "filter", 1, |it, this, args| {
        let v = this_view(&this, "filter")?;
        let f = arg(&args, 0);
        let this_arg = arg(&args, 1);
        let mut kept: Vec<u8> = Vec::new();
        let s = v.kind.size();
        for i in 0..v.length {
            let x = v.get(i).unwrap_or(Value::Undefined);
            if it.call_value(&f, this_arg.clone(), vec![x, Value::Number(i as f64), this.clone()])?.truthy() {
                let b = v.bytes.borrow();
                kept.extend_from_slice(&b.bytes[v.offset + i * s..v.offset + (i + 1) * s]);
            }
        }
        Ok(new_typed(it, v.kind, kept))
    });
    method(it, &ta_proto, "reverse", 0, |_, this, _| {
        let v = this_view(&this, "reverse")?;
        let mut vals = v.values();
        vals.reverse();
        for (i, x) in vals.iter().enumerate() {
            v.set(i, x);
        }
        Ok(this)
    });
    method(it, &ta_proto, "toReversed", 0, |it, this, _| {
        let v = this_view(&this, "toReversed")?;
        let out = new_typed(it, v.kind, vec![0u8; v.length * v.kind.size()]);
        let ov = view_of(&out).unwrap();
        for (i, x) in v.values().iter().rev().enumerate() {
            ov.set(i, x);
        }
        Ok(out)
    });
    fn sort_values(it: &mut Interp, vals: &mut Vec<Value>, cmp: &Value) -> Result<(), JsError> {
        if cmp.is_callable() {
            crate::builtins::js_sort(it, vals, cmp)?;
        } else {
            vals.sort_by(|a, b| {
                let (x, y) = (a.to_number(), b.to_number());
                if let (Value::BigInt(p), Value::BigInt(q)) = (a, b) {
                    return p.cmp(q);
                }
                // NaN sorts last; -0 before +0.
                x.partial_cmp(&y).unwrap_or_else(|| x.is_nan().cmp(&y.is_nan()))
            });
        }
        Ok(())
    }
    method(it, &ta_proto, "sort", 1, |it, this, args| {
        let v = this_view(&this, "sort")?;
        let mut vals = v.values();
        sort_values(it, &mut vals, &arg(&args, 0))?;
        for (i, x) in vals.iter().enumerate() {
            v.set(i, x);
        }
        Ok(this)
    });
    method(it, &ta_proto, "toSorted", 1, |it, this, args| {
        let v = this_view(&this, "toSorted")?;
        let mut vals = v.values();
        sort_values(it, &mut vals, &arg(&args, 0))?;
        let out = new_typed(it, v.kind, vec![0u8; v.length * v.kind.size()]);
        let ov = view_of(&out).unwrap();
        for (i, x) in vals.iter().enumerate() {
            ov.set(i, x);
        }
        Ok(out)
    });
    method(it, &ta_proto, "with", 2, |it, this, args| {
        let v = this_view(&this, "with")?;
        let n = arg(&args, 0).to_number().trunc();
        let i = if n < 0.0 { v.length as f64 + n } else { n };
        if !(0.0..v.length as f64).contains(&i) {
            return Err(JsError::range_error("Invalid typed array index"));
        }
        let out = new_typed(it, v.kind, v.byte_vec());
        view_of(&out).unwrap().set(i as usize, &arg(&args, 1));
        Ok(out)
    });
    method(it, &ta_proto, "copyWithin", 2, |_, this, args| {
        let v = this_view(&this, "copyWithin")?;
        let len = v.length;
        let to = rel(&arg(&args, 0), len, 0);
        let from = rel(&arg(&args, 1), len, 0);
        let end = rel(&arg(&args, 2), len, len);
        let count = end.saturating_sub(from).min(len - to);
        let s = v.kind.size();
        let mut b = v.bytes.borrow_mut();
        let src = v.offset + from * s;
        b.bytes.copy_within(src..src + count * s, v.offset + to * s);
        drop(b);
        Ok(this)
    });

    // ---- the concrete constructors ----------------------------------
    for (ki, kind) in TaKind::ALL.iter().copied().enumerate() {
        let proto = kinds[ki].clone();
        let ctor = it.native(kind.name(), 3, move |it, this, args| {
            let into = match this.as_object() {
                Some(o) if it.constructing => Some(o.clone()),
                _ => None,
            };
            construct(it, kind, &args, into)
        });
        link_ctor(&ctor, &proto, function_proto);
        if let Some(c) = ctor.as_object() {
            define(c, "BYTES_PER_ELEMENT", Value::Number(kind.size() as f64));
            define(c, "from", it.native("from", 1, move |it, _, args| {
                let src = arg(&args, 0);
                let mut values = match view_of(&src) {
                    Some(v) => v.values(),
                    None => it.iterate(&src).or_else(|_| array_like(it, &src))?,
                };
                let f = arg(&args, 1);
                if f.is_callable() {
                    for (i, x) in values.iter_mut().enumerate() {
                        *x = it.call_value(&f, arg(&args, 2), vec![x.clone(), Value::Number(i as f64)])?;
                    }
                }
                let out = new_typed(it, kind, vec![0u8; values.len() * kind.size()]);
                let ov = view_of(&out).unwrap();
                for (i, x) in values.iter().enumerate() {
                    ov.set(i, x);
                }
                Ok(out)
            }));
            define(c, "of", it.native("of", 0, move |it, _, args| {
                let out = new_typed(it, kind, vec![0u8; args.len() * kind.size()]);
                let ov = view_of(&out).unwrap();
                for (i, x) in args.iter().enumerate() {
                    ov.set(i, x);
                }
                Ok(out)
            }));
        }
        define(&proto, "BYTES_PER_ELEMENT", Value::Number(kind.size() as f64));
        it.set_global(kind.name(), ctor);
    }

    // ---- DataView ------------------------------------------------------
    let dv_ctor = it.native("DataView", 3, |it, this, args| {
        let buf = arg(&args, 0);
        let (bytes, buffer) = match &buf {
            Value::Object(o) => match &o.borrow().kind {
                ObjKind::ArrayBuffer(b) => (b.clone(), o.clone()),
                _ => return Err(JsError::type_error("First argument to DataView constructor must be an ArrayBuffer")),
            },
            _ => return Err(JsError::type_error("First argument to DataView constructor must be an ArrayBuffer")),
        };
        if buffer_is_detached(&bytes) {
            return Err(JsError::type_error("Cannot construct a DataView from a detached ArrayBuffer"));
        }
        let total = bytes.borrow().bytes.len();
        let offset = arg(&args, 1).to_index();
        if offset > total {
            return Err(JsError::range_error("Start offset is outside the bounds of the buffer"));
        }
        let length = if arg(&args, 2).is_undefined() { total - offset } else { arg(&args, 2).to_index() };
        if offset + length > total {
            return Err(JsError::range_error("Invalid DataView length"));
        }
        let o = match this.as_object() {
            Some(o) if it.constructing => o.clone(),
            _ => {
                let obj = it.object();
                let o = obj.as_object().unwrap().clone();
                o.borrow_mut().proto = Some(protos(it).data_view);
                o
            }
        };
        o.borrow_mut().kind = ObjKind::DataView(Box::new(View { kind: TaKind::U8, bytes, buffer, offset, length }));
        Ok(Value::Object(o))
    });
    link_ctor(&dv_ctor, &dv_proto, function_proto);
    getter(it, &dv_proto, "buffer", |_, this| Ok(data_view_of(&this).map(|v| Value::Object(v.buffer)).unwrap_or(Value::Undefined)));
    getter(it, &dv_proto, "byteLength", |_, this| Ok(Value::Number(data_view_of(&this).filter(|v| !v.is_detached()).map(|v| v.length).unwrap_or(0) as f64)));
    getter(it, &dv_proto, "byteOffset", |_, this| Ok(Value::Number(data_view_of(&this).filter(|v| !v.is_detached()).map(|v| v.offset).unwrap_or(0) as f64)));
    for (kind, short) in [
        (TaKind::I8, "Int8"), (TaKind::U8, "Uint8"), (TaKind::I16, "Int16"), (TaKind::U16, "Uint16"),
        (TaKind::I32, "Int32"), (TaKind::U32, "Uint32"), (TaKind::F32, "Float32"), (TaKind::F64, "Float64"),
        (TaKind::BI64, "BigInt64"), (TaKind::BU64, "BigUint64"),
    ] {
        method(it, &dv_proto, &format!("get{short}"), 1, move |_, this, args| {
            let v = data_view_of(&this).ok_or_else(|| JsError::type_error("receiver is not a DataView"))?;
            let at = arg(&args, 0).to_index();
            let little = arg(&args, 1).truthy();
            let s = kind.size();
            if v.is_detached() {
                return Err(JsError::type_error("DataView buffer is detached"));
            }
            if at + s > v.length {
                return Err(JsError::range_error("Offset is outside the bounds of the DataView"));
            }
            let b = v.bytes.borrow();
            Ok(kind.read(&b.bytes[v.offset + at..v.offset + at + s], little))
        });
        method(it, &dv_proto, &format!("set{short}"), 2, move |it, this, args| {
            let v = data_view_of(&this).ok_or_else(|| JsError::type_error("receiver is not a DataView"))?;
            let at = arg(&args, 0).to_index();
            let value = if kind.is_bigint() { arg(&args, 1) } else { Value::Number(it.to_number_value(&arg(&args, 1))?) };
            let little = arg(&args, 2).truthy();
            let s = kind.size();
            if v.is_detached() {
                return Err(JsError::type_error("DataView buffer is detached"));
            }
            if at + s > v.length {
                return Err(JsError::range_error("Offset is outside the bounds of the DataView"));
            }
            let enc = kind.encode(&value, little);
            v.bytes.borrow_mut().bytes[v.offset + at..v.offset + at + s].copy_from_slice(&enc[..s]);
            Ok(Value::Undefined)
        });
    }
    define(&dv_proto, "@@symbol:Symbol.toStringTag", Value::string("DataView"));
    it.set_global("DataView", dv_ctor);

    // ---- text codecs ---------------------------------------------------
    let encoder = it.native("TextEncoder", 0, |it, this, _| {
        let o = match this.as_object() {
            Some(o) if it.constructing => o.clone(),
            _ => it.object().as_object().unwrap().clone(),
        };
        define(&o, "encoding", Value::string("utf-8"));
        Ok(Value::Object(o))
    });
    let enc_proto = it.object().as_object().unwrap().clone();
    link_ctor(&encoder, &enc_proto, function_proto);
    method(it, &enc_proto, "encode", 1, |it, _, args| {
        let s = if args.is_empty() { String::new() } else { it.to_string(&arg(&args, 0))? };
        Ok(uint8_array(it, s.into_bytes()))
    });
    method(it, &enc_proto, "encodeInto", 2, |it, _, args| {
        let s = it.to_string(&arg(&args, 0))?;
        let dest = view_of(&arg(&args, 1)).ok_or_else(|| JsError::type_error("encodeInto: destination is not a Uint8Array"))?;
        let mut read = 0usize;
        let mut written = 0usize;
        let mut buf = [0u8; 4];
        for ch in s.chars() {
            let e = ch.encode_utf8(&mut buf);
            if written + e.len() > dest.length {
                break;
            }
            for (k, b) in e.bytes().enumerate() {
                dest.set(written + k, &Value::Number(b as f64));
            }
            written += e.len();
            read += ch.len_utf16();
        }
        let out = it.object();
        if let Some(o) = out.as_object() {
            define(o, "read", Value::Number(read as f64));
            define(o, "written", Value::Number(written as f64));
        }
        Ok(out)
    });
    it.set_global("TextEncoder", encoder);

    let decoder = it.native("TextDecoder", 0, |it, this, args| {
        let label = if args.is_empty() { "utf-8".to_string() } else { it.to_string(&arg(&args, 0))?.to_ascii_lowercase() };
        let encoding = match label.trim() {
            "utf8" | "utf-8" | "unicode-1-1-utf-8" | "" => "utf-8",
            "utf-16" | "utf-16le" => "utf-16le",
            "utf-16be" => "utf-16be",
            "latin1" | "iso-8859-1" | "ascii" | "us-ascii" | "windows-1252" => "windows-1252",
            other => return Err(JsError::range_error(format!("The encoding label provided ('{other}') is invalid."))),
        };
        let fatal = it.get_member(arg(&args, 1), "fatal").map(|v| v.truthy()).unwrap_or(false);
        let ignore_bom = it.get_member(arg(&args, 1), "ignoreBOM").map(|v| v.truthy()).unwrap_or(false);
        let o = match this.as_object() {
            Some(o) if it.constructing => o.clone(),
            _ => it.object().as_object().unwrap().clone(),
        };
        define(&o, "encoding", Value::string(encoding));
        define(&o, "fatal", Value::Bool(fatal));
        define(&o, "ignoreBOM", Value::Bool(ignore_bom));
        Ok(Value::Object(o))
    });
    let dec_proto = it.object().as_object().unwrap().clone();
    link_ctor(&decoder, &dec_proto, function_proto);
    method(it, &dec_proto, "decode", 1, |it, this, args| {
        let input = arg(&args, 0);
        let bytes = match buffer_source_bytes(&input) {
            Some(b) => b,
            None if input.is_undefined() => Vec::new(),
            None => array_like(it, &input)?
                .iter()
                .map(|v| (v.to_number() as i64).rem_euclid(256) as u8)
                .collect(),
        };
        let encoding = it.get_member(this.clone(), "encoding")?.as_str().map(|s| s.to_string()).unwrap_or_else(|| "utf-8".into());
        let fatal = it.get_member(this.clone(), "fatal")?.truthy();
        let ignore_bom = it.get_member(this, "ignoreBOM")?.truthy();
        let text = match encoding.as_str() {
            "utf-16le" | "utf-16be" => {
                let be = encoding == "utf-16be";
                let units: Vec<u16> = bytes
                    .chunks_exact(2)
                    .map(|c| if be { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) })
                    .collect();
                let mut s = String::from_utf16_lossy(&units);
                if !ignore_bom && s.starts_with('\u{feff}') {
                    s.remove(0);
                }
                s
            }
            "windows-1252" => bytes.iter().map(|b| *b as char).collect(),
            _ => {
                let body = if !ignore_bom && bytes.starts_with(&[0xEF, 0xBB, 0xBF]) { &bytes[3..] } else { &bytes[..] };
                match std::str::from_utf8(body) {
                    Ok(s) => s.to_string(),
                    Err(_) if fatal => return Err(JsError::type_error("The encoded data was not valid for encoding utf-8")),
                    Err(_) => String::from_utf8_lossy(body).to_string(),
                }
            }
        };
        Ok(Value::string(text))
    });
    it.set_global("TextDecoder", decoder);
}

/// Builds a typed array for `new Kind(...)`.
fn construct(it: &mut Interp, kind: TaKind, args: &[Value], into: Option<ObjRef>) -> Result<Value, JsError> {
    let first = arg(args, 0);
    let s = kind.size();
    // A view over an existing buffer.
    let buffer = match &first {
        Value::Object(o) => match &o.borrow().kind {
            ObjKind::ArrayBuffer(b) => Some((b.clone(), o.clone())),
            _ => None,
        },
        _ => None,
    };
    let made = if let Some((bytes, buf_obj)) = buffer {
        if buffer_is_detached(&bytes) {
            return Err(JsError::type_error(format!("Cannot construct a {} from a detached ArrayBuffer", kind.name())));
        }
        let total = bytes.borrow().bytes.len();
        let offset = arg(args, 1).to_index();
        if offset % s != 0 {
            return Err(JsError::range_error(format!("start offset of {} should be a multiple of {s}", kind.name())));
        }
        if offset > total {
            return Err(JsError::range_error(format!("Start offset {offset} is outside the bounds of the buffer")));
        }
        let length = if arg(args, 2).is_undefined() {
            if (total - offset) % s != 0 {
                return Err(JsError::range_error(format!("byte length of {} should be a multiple of {s}", kind.name())));
            }
            (total - offset) / s
        } else {
            arg(args, 2).to_index()
        };
        if offset + length * s > total {
            return Err(JsError::range_error(format!("Invalid typed array length: {length}")));
        }
        make_view(it, kind, bytes, buf_obj, offset, length, into)
    } else {
        let values: Option<Vec<Value>> = match &first {
            Value::Undefined => Some(Vec::new()),
            Value::Object(_) => match view_of(&first) {
                Some(v) => Some(v.values()),
                None => Some(it.iterate(&first).or_else(|_| array_like(it, &first))?),
            },
            _ => {
                // ToIndex: any primitive length is truncated toward zero
                // (`new Uint8Array(80.25)` has 80 elements, `"8"` has 8);
                // only negative and infinite lengths throw.
                let n = first.to_number();
                let n = if n.is_nan() { 0.0 } else { n.trunc() };
                if n < 0.0 || n > 9_007_199_254_740_991.0 {
                    return Err(JsError::range_error(format!("Invalid typed array length: {n}")));
                }
                let len = n as usize;
                if len * s > MAX_BYTES {
                    return Err(JsError::range_error("Array buffer allocation failed"));
                }
                let (buf_obj, bytes) = new_buffer(it, vec![0u8; len * s]);
                return Ok(make_view(it, kind, bytes, buf_obj, 0, len, into));
            }
        };
        let values = values.unwrap_or_default();
        let (buf_obj, bytes) = new_buffer(it, vec![0u8; values.len() * s]);
        let out = make_view(it, kind, bytes, buf_obj, 0, values.len(), into);
        let ov = view_of(&out).unwrap();
        for (i, x) in values.iter().enumerate() {
            let x = if kind.is_bigint() { x.clone() } else { Value::Number(it.to_number_value(x)?) };
            ov.set(i, &x);
        }
        out
    };
    Ok(made)
}

/// `length` + indexed reads of an array-like.
fn array_like(it: &mut Interp, v: &Value) -> Result<Vec<Value>, JsError> {
    if let Some(vals) = array_values(v) {
        return Ok(vals);
    }
    if !v.is_object() {
        return Ok(Vec::new());
    }
    let len = it.get_member(v.clone(), "length")?.to_index().min(MAX_BYTES);
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        out.push(it.get_member_index(v, i)?);
    }
    Ok(out)
}

fn link_ctor(ctor: &Value, proto: &ObjRef, function_proto: &ObjRef) {
    if let Some(c) = ctor.as_object() {
        define_with(c, "prototype", Value::Object(proto.clone()), false, false, false);
        if c.borrow().proto.is_none() {
            c.borrow_mut().proto = Some(function_proto.clone());
        }
    }
    define_with(proto, "constructor", ctor.clone(), true, false, true);
}

fn method<F>(it: &mut Interp, obj: &ObjRef, name: &str, len: usize, f: F)
where
    F: Fn(&mut Interp, Value, Vec<Value>) -> Result<Value, JsError> + 'static,
{
    let func = it.native(name, len, f);
    define_with(obj, name, func, true, false, true);
}

fn getter<F>(it: &mut Interp, obj: &ObjRef, name: &str, f: F)
where
    F: Fn(&mut Interp, Value) -> Result<Value, JsError> + 'static,
{
    let func = it.native(&format!("get {name}"), 0, move |it, this, _| f(it, this));
    define_accessor(obj, name, Some(func), None, false);
}
