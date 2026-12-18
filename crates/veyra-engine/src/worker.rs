//! Dedicated Web Workers: a separate OS thread with its own JS interpreter
//! and global scope, structured-clone message channels, and lifecycle events.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use veyra_common::util::{header_get, parse_data_url};
use veyra_common::{Url, USER_AGENT};
use veyra_js::typed::{self, TaKind};
use veyra_js::value::{array_values, define, new_object, own_key_values, strict_eq, ObjKind};
use veyra_js::{FetchResponse, Host, Interp, JsError, ObjRef, Value};
use veyra_net::{Client, Credentials, RedirectMode, Request, ResourceType};

use crate::blob_urls::BlobUrls;
use crate::state::DomState;

const WORKER_PRELUDE_JS: &str = concat!(
    include_str!("worker_prelude.js"),
    "\n",
    include_str!("ports.js"),
    "\n",
    include_str!("xhr_worker.js")
);
const MAX_SCRIPT_BYTES: usize = 32 * 1024 * 1024;

// ---------------------------------------------------------------------------
// Structured clone wire format (Send-safe)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub enum WireValue {
    Undefined,
    Null,
    Bool(bool),
    Number(f64),
    BigInt(i128),
    String(String),
    Array {
        id: u32,
        items: Vec<WireValue>,
        holes: Option<Vec<bool>>,
    },
    Object {
        id: u32,
        props: Vec<(String, WireValue)>,
    },
    Date(f64),
    RegExp {
        source: String,
        flags: String,
    },
    Error {
        name: String,
        message: String,
    },
    Map {
        id: u32,
        entries: Vec<(WireValue, WireValue)>,
    },
    Set {
        id: u32,
        values: Vec<WireValue>,
    },
    BoxedBool(bool),
    BoxedNumber(f64),
    BoxedString(String),
    ArrayBuffer(Vec<u8>),
    TypedArray {
        kind: u8,
        bytes: Vec<u8>,
    },
    DataView {
        bytes: Vec<u8>,
    },
    Blob {
        id: u32,
        bytes: Vec<u8>,
        mime: String,
        name: Option<String>,
        last_modified: Option<f64>,
    },
    ImageBitmap {
        id: u32,
        width: f64,
        height: f64,
        bytes: Vec<u8>,
    },
    Port {
        id: u64,
    },
    Ref(u32),
}

#[derive(Debug)]
pub struct WireMessage {
    pub data: WireValue,
    pub ports: Vec<u64>,
}

#[derive(Clone, Debug)]
struct PortEndpoint {
    owner: u64,
    peer: u64,
    closed: bool,
}

#[derive(Default)]
struct PortHubInner {
    next_id: u64,
    next_owner: u64,
    endpoints: BTreeMap<u64, PortEndpoint>,
    inboxes: BTreeMap<u64, VecDeque<WireMessage>>,
}

/// Cross-thread message ports shared by pages, dedicated workers and shared
/// workers in one browser session. Every context (page, dedicated worker,
/// shared worker) gets a unique owner id from `alloc_owner`. Each endpoint has
/// one owner context at a time; transferring changes the owner and the old JS
/// wrapper is neutered on the sending side.
#[derive(Default)]
pub struct PortHub {
    inner: Mutex<PortHubInner>,
}

impl PortHub {
    pub fn alloc_owner(&self) -> u64 {
        let mut h = self.inner.lock().unwrap();
        h.next_owner += 1;
        h.next_owner
    }

    fn new_channel(&self, owner: u64) -> (u64, u64) {
        self.new_channel_owned(owner, owner)
    }

    pub(crate) fn new_channel_owned(&self, owner_a: u64, owner_b: u64) -> (u64, u64) {
        let mut h = self.inner.lock().unwrap();
        h.next_id += 1;
        let a = h.next_id;
        h.next_id += 1;
        let b = h.next_id;
        h.endpoints.insert(a, PortEndpoint { owner: owner_a, peer: b, closed: false });
        h.endpoints.insert(b, PortEndpoint { owner: owner_b, peer: a, closed: false });
        (a, b)
    }

    fn peer_owner(&self, id: u64, owner: u64) -> Option<u64> {
        let h = self.inner.lock().unwrap();
        let ep = h.endpoints.get(&id)?;
        if ep.owner != owner || ep.closed {
            return None;
        }
        let peer = h.endpoints.get(&ep.peer)?;
        if peer.closed {
            return None;
        }
        Some(peer.owner)
    }

    fn can_transfer(&self, id: u64, owner: u64) -> bool {
        let h = self.inner.lock().unwrap();
        match h.endpoints.get(&id) {
            Some(ep) => ep.owner == owner && !ep.closed,
            None => false,
        }
    }

    fn transfer(&self, id: u64, new_owner: u64) {
        let mut h = self.inner.lock().unwrap();
        if let Some(ep) = h.endpoints.get_mut(&id) {
            ep.owner = new_owner;
        }
    }

    fn send_to_peer(&self, id: u64, owner: u64, msg: WireMessage) -> bool {
        let peer = {
            let h = self.inner.lock().unwrap();
            let Some(ep) = h.endpoints.get(&id) else { return false };
            if ep.owner != owner || ep.closed {
                return false;
            }
            let Some(peer) = h.endpoints.get(&ep.peer) else { return false };
            if peer.closed {
                return false;
            }
            ep.peer
        };
        let mut h = self.inner.lock().unwrap();
        let Some(ep) = h.endpoints.get(&peer) else { return false };
        if ep.closed {
            return false;
        }
        h.inboxes.entry(peer).or_default().push_back(msg);
        true
    }

    fn close(&self, id: u64, owner: u64) {
        let mut h = self.inner.lock().unwrap();
        if let Some(ep) = h.endpoints.get_mut(&id) {
            if ep.owner == owner {
                ep.closed = true;
            }
        }
        h.inboxes.remove(&id);
    }

    pub(crate) fn close_owner(&self, owner: u64) {
        let mut h = self.inner.lock().unwrap();
        let mut drop_ids = Vec::new();
        for (&id, ep) in h.endpoints.iter_mut() {
            if ep.owner == owner {
                ep.closed = true;
                drop_ids.push(id);
            }
        }
        for id in drop_ids {
            h.inboxes.remove(&id);
        }
    }

    pub(crate) fn requeue(&self, endpoint_id: u64, wire: WireMessage) {
        let mut h = self.inner.lock().unwrap();
        if let Some(ep) = h.endpoints.get(&endpoint_id) {
            if !ep.closed {
                h.inboxes.entry(endpoint_id).or_default().push_front(wire);
            }
        }
    }

    pub(crate) fn take(&self, owner: u64, limit: usize) -> Vec<(u64, WireMessage)> {
        let mut h = self.inner.lock().unwrap();
        let mut out = Vec::new();
        if limit == 0 {
            return out;
        }
        let ids: Vec<u64> = h
            .endpoints
            .iter()
            .filter(|(_, ep)| ep.owner == owner && !ep.closed)
            .map(|(&id, _)| id)
            .collect();
        for id in ids {
            if out.len() >= limit {
                break;
            }
            let mut remove = false;
            if let Some(queue) = h.inboxes.get_mut(&id) {
                while out.len() < limit {
                    match queue.pop_front() {
                        Some(msg) => out.push((id, msg)),
                        None => break,
                    }
                }
                remove = queue.is_empty();
            }
            if remove {
                h.inboxes.remove(&id);
            }
        }
        out
    }
}

fn clone_error(msg: impl Into<String>) -> String {
    msg.into()
}

struct EncodeCtx {
    next_id: u32,
    memo: HashMap<usize, u32>,
    depth: usize,
    transfers: HashMap<usize, typed::Bytes>,
    transfer_bitmaps: Vec<Value>,
    transfer_bitmap_ptrs: HashSet<usize>,
    port_transfers: HashMap<usize, u64>,
    port_transfer_ids: HashSet<u64>,
    port_objs: Vec<(ObjRef, u64)>,
    transferred_ports: Vec<u64>,
    port_hub: Option<Arc<PortHub>>,
    target_owner: u64,
    kind_helper: Option<Value>,
}

impl EncodeCtx {
    fn id_for(&mut self, o: &ObjRef) -> (u32, bool) {
        let key = Rc::as_ptr(o) as usize;
        if let Some(id) = self.memo.get(&key) {
            return (*id, true);
        }
        let id = self.next_id;
        self.next_id += 1;
        self.memo.insert(key, id);
        (id, false)
    }
}

pub fn wire_from_value(it: &mut Interp, v: &Value) -> Result<WireValue, String> {
    wire_from_message(it, v, &Value::Undefined).map(|m| m.data)
}

/// Encodes a message and its optional transfer list. Transferables are only
/// detached after the whole object graph cloned successfully.
pub fn wire_from_message(it: &mut Interp, v: &Value, transfer: &Value) -> Result<WireMessage, String> {
    encode_message(it, v, transfer, None, 0, 0)
}

pub(crate) fn encode_for_hub(
    it: &mut Interp,
    v: &Value,
    transfer: &Value,
    hub: Arc<PortHub>,
    source_owner: u64,
    target_owner: u64,
) -> Result<WireMessage, String> {
    encode_message(it, v, transfer, Some(hub), source_owner, target_owner)
}

pub(crate) fn decode_wire(it: &mut Interp, msg: &WireMessage) -> Result<(Value, Vec<Value>), JsError> {
    decode_message(it, msg)
}

fn encode_message(
    it: &mut Interp,
    v: &Value,
    transfer: &Value,
    hub: Option<Arc<PortHub>>,
    source_owner: u64,
    target_owner: u64,
) -> Result<WireMessage, String> {
    let mut ctx = EncodeCtx {
        next_id: 1,
        memo: HashMap::new(),
        depth: 0,
        transfers: HashMap::new(),
        transfer_bitmaps: Vec::new(),
        transfer_bitmap_ptrs: HashSet::new(),
        port_transfers: HashMap::new(),
        port_transfer_ids: HashSet::new(),
        port_objs: Vec::new(),
        transferred_ports: Vec::new(),
        port_hub: hub.clone(),
        target_owner,
        kind_helper: it.get_global("__veyraStructuredKind"),
    };
    if !transfer.is_undefined() && !transfer.is_null() {
        let items = match array_values(transfer) {
            Some(items) => items,
            None => it
                .iterate(transfer)
                .map_err(|_| "The transfer list could not be read.".to_string())?,
        };
        for item in items {
            let Value::Object(o) = &item else {
                return Err("Value could not be cloned.".into());
            };
            let port_id = it
                .get_member(item.clone(), "__veyraPortId")
                .ok()
                .and_then(|x| x.as_f64())
                .filter(|n| *n >= 1.0)
                .map(|n| n as u64);
            if let Some(pid) = port_id {
                let key = Rc::as_ptr(o) as usize;
                let neutered = it
                    .get_member(item.clone(), "__veyraPortNeutered")
                    .map(|x| x.truthy())
                    .unwrap_or(false);
                if neutered || !ctx.port_transfer_ids.insert(pid) {
                    return Err("MessagePort is already in the transfer list.".into());
                }
                if ctx.port_transfers.contains_key(&key) {
                    return Err("MessagePort is already in the transfer list.".into());
                }
                match &hub {
                    Some(h) if h.can_transfer(pid, source_owner) => {}
                    _ => return Err("MessagePort is not active or is closed.".into()),
                }
                ctx.port_transfers.insert(key, pid);
                ctx.port_objs.push((o.clone(), pid));
                ctx.transferred_ports.push(pid);
                continue;
            }
            let buffer = match &o.borrow().kind {
                ObjKind::ArrayBuffer(b) => Some(b.clone()),
                _ => None,
            };
            if let Some(bytes) = buffer {
                let key = Rc::as_ptr(&bytes) as usize;
                if ctx.transfers.contains_key(&key) {
                    return Err("ArrayBuffer is already in the transfer list.".into());
                }
                if typed::buffer_is_detached(&bytes) {
                    return Err("ArrayBuffer is detached.".into());
                }
                ctx.transfers.insert(key, bytes);
                continue;
            }
            let is_bitmap = it
                .get_member(item.clone(), "_isImageBitmap")
                .map(|x| x.truthy())
                .unwrap_or(false);
            if is_bitmap {
                let key = Rc::as_ptr(o) as usize;
                if !ctx.transfer_bitmap_ptrs.insert(key) {
                    return Err("ImageBitmap is already in the transfer list.".into());
                }
                ctx.transfer_bitmaps.push(item.clone());
                continue;
            }
            return Err("Value could not be cloned.".into());
        }
    }
    let out = encode_value(it, v, &mut ctx)?;
    for bytes in ctx.transfers.values() {
        typed::detach_buffer(bytes);
    }
    if !ctx.transfer_bitmaps.is_empty() {
        let close = it.get_global("__veyraCloseImageBitmap");
        for bitmap in ctx.transfer_bitmaps {
            if let Some(close) = &close {
                if close.is_callable() {
                    let _ = it.call_value(close, Value::Undefined, vec![bitmap]);
                    continue;
                }
            }
            let close_fn = it.get_member(bitmap.clone(), "close").unwrap_or(Value::Undefined);
            let _ = it.call_value(&close_fn, bitmap, vec![]);
        }
    }
    if let Some(h) = &ctx.port_hub {
        for (obj, pid) in &ctx.port_objs {
            h.transfer(*pid, ctx.target_owner);
            let _ = it.set_member(Value::Object(obj.clone()), "__veyraPortNeutered", Value::Bool(true));
        }
    }
    Ok(WireMessage { data: out, ports: ctx.transferred_ports })
}

fn dom_exception(it: &mut Interp, name: &str, msg: impl Into<String>) -> JsError {
    let msg = msg.into();
    if let Some(ctor) = it.get_global("DOMException") {
        if ctor.is_callable() {
            if let Ok(v) = it.construct(
                &ctor,
                vec![Value::string(msg.clone()), Value::string(name)],
            ) {
                return JsError::throw(v);
            }
        }
    }
    JsError::type_error(format!("{name}: {msg}"))
}

fn data_clone_error(it: &mut Interp, msg: impl Into<String>) -> JsError {
    dom_exception(it, "DataCloneError", msg)
}

fn encode_value(it: &mut Interp, v: &Value, ctx: &mut EncodeCtx) -> Result<WireValue, String> {
    if ctx.depth > 512 {
        return Err(clone_error("Maximum call stack size exceeded while cloning"));
    }
    match v {
        Value::Undefined => Ok(WireValue::Undefined),
        Value::Null => Ok(WireValue::Null),
        Value::Bool(b) => Ok(WireValue::Bool(*b)),
        Value::Number(n) => {
            if n.is_nan() {
                Ok(WireValue::Number(f64::NAN))
            } else if *n == f64::INFINITY {
                Ok(WireValue::Number(f64::INFINITY))
            } else if *n == f64::NEG_INFINITY {
                Ok(WireValue::Number(f64::NEG_INFINITY))
            } else if *n == 0.0 {
                Ok(WireValue::Number(0.0))
            } else {
                Ok(WireValue::Number(*n))
            }
        }
        Value::BigInt(b) => Ok(WireValue::BigInt(*b)),
        Value::String(s) => Ok(WireValue::String(s.to_string())),
        Value::Object(o) => {
            if o.borrow().proxy.is_some() {
                return Err(clone_error("Proxy object could not be cloned"));
            }
            if let Ok(pid) = it.get_member(v.clone(), "__veyraPortId") {
                if let Some(n) = pid.as_f64().filter(|n| *n >= 1.0) {
                    let key = Rc::as_ptr(o) as usize;
                    if let Some(id) = ctx.port_transfers.get(&key) {
                        return Ok(WireValue::Port { id: *id });
                    }
                    let _ = n;
                    return Err(clone_error("MessagePort object could not be cloned."));
                }
            }
            if let Some(helper) = ctx.kind_helper.clone() {
                if helper.is_callable() {
                    if let Ok(kind) = it.call_value(&helper, Value::Undefined, vec![v.clone()]) {
                        if let Some(kind) = kind.as_str() {
                            match kind {
                                "" => {}
                                "blob" | "file" => {
                                    let (id, seen) = ctx.id_for(o);
                                    if seen {
                                        return Ok(WireValue::Ref(id));
                                    }
                                    let bytes_val = it
                                        .get_member(v.clone(), "_bytes")
                                        .unwrap_or(Value::Undefined);
                                    let bytes = typed::view_of(&bytes_val)
                                        .map(|view| view.byte_vec())
                                        .unwrap_or_default();
                                    let mime = it
                                        .get_member(v.clone(), "type")
                                        .ok()
                                        .and_then(|m| m.as_str().map(str::to_string))
                                        .unwrap_or_default();
                                    let (name, last_modified) = if kind == "file" {
                                        let name = it
                                            .get_member(v.clone(), "name")
                                            .ok()
                                            .and_then(|m| m.as_str().map(str::to_string))
                                            .unwrap_or_default();
                                        let lm = it
                                            .get_member(v.clone(), "lastModified")
                                            .ok()
                                            .map(|m| m.to_number())
                                            .filter(|n| n.is_finite());
                                        (Some(name), lm)
                                    } else {
                                        (None, None)
                                    };
                                    return Ok(WireValue::Blob { id, bytes, mime, name, last_modified });
                                }
                                "imagebitmap" => {
                                    let (id, seen) = ctx.id_for(o);
                                    if seen {
                                        return Ok(WireValue::Ref(id));
                                    }
                                    let helper = it
                                        .get_global("__veyraImageBitmapData")
                                        .filter(|f| f.is_callable())
                                        .ok_or_else(|| "ImageBitmap could not be cloned.".to_string())?;
                                    let data = it
                                        .call_value(&helper, Value::Undefined, vec![v.clone()])
                                        .map_err(|_| "ImageBitmap could not be cloned.".to_string())?;
                                    if data.is_nullish() {
                                        return Err("ImageBitmap could not be cloned.".into());
                                    }
                                    let width = it.get_member(data.clone(), "width").map(|x| x.to_number()).unwrap_or(0.0);
                                    let height = it.get_member(data.clone(), "height").map(|x| x.to_number()).unwrap_or(0.0);
                                    let bytes_val = it.get_member(data, "bytes").unwrap_or(Value::Undefined);
                                    let bytes = typed::view_of(&bytes_val)
                                        .map(|view| view.byte_vec())
                                        .unwrap_or_default();
                                    return Ok(WireValue::ImageBitmap { id, width, height, bytes });
                                }
                                other => return Err(format!("{other} could not be cloned.")),
                            }
                        }
                    }
                }
            }
            enum Enc {
                Function,
                Promise,
                Generator,
                Array(Vec<Value>, Option<Vec<bool>>),
                Map(Vec<(Value, Value)>),
                Set(Vec<Value>),
                Date(f64),
                RegExp(String, String),
                Error(String),
                BoxedBool(bool),
                BoxedNumber(f64),
                BoxedString(String),
                ArrayBuffer(Vec<u8>),
                TypedArray(u8, Vec<u8>),
                DataView(Vec<u8>),
                DetachedBuffer,
                Ordinary,
            }
            let enc = {
                let b = o.borrow();
                match &b.kind {
                    ObjKind::Function(_) => Enc::Function,
                    ObjKind::Promise(_) => Enc::Promise,
                    ObjKind::Generator(_) => Enc::Generator,
                    ObjKind::Array(values) => Enc::Array(values.clone(), b.array_holes.clone()),
                    ObjKind::Map(entries) => Enc::Map(entries.clone()),
                    ObjKind::Set(values) => Enc::Set(values.clone()),
                    ObjKind::Date(ms) => Enc::Date(*ms),
                    ObjKind::RegExp { source, flags, .. } => Enc::RegExp(source.clone(), flags.clone()),
                    ObjKind::Error { name } => Enc::Error(name.clone()),
                    ObjKind::BooleanObj(v) => Enc::BoxedBool(*v),
                    ObjKind::NumberObj(v) => Enc::BoxedNumber(*v),
                    ObjKind::StringObj(v) => Enc::BoxedString(v.clone()),
                    ObjKind::ArrayBuffer(bytes) => {
                        if typed::buffer_is_detached(bytes) {
                            Enc::DetachedBuffer
                        } else {
                            Enc::ArrayBuffer(typed::buffer_bytes(bytes))
                        }
                    }
                    ObjKind::TypedArray(view) => {
                        if view.is_detached() {
                            Enc::DetachedBuffer
                        } else {
                            let kind = TaKind::ALL
                                .iter()
                                .position(|k| *k == view.kind)
                                .unwrap_or(1) as u8;
                            Enc::TypedArray(kind, view.byte_vec())
                        }
                    }
                    ObjKind::DataView(view) => {
                        if view.is_detached() {
                            Enc::DetachedBuffer
                        } else {
                            Enc::DataView(view.byte_vec())
                        }
                    }
                    ObjKind::Ordinary | ObjKind::Arguments => Enc::Ordinary,
                }
            };
            match enc {
                Enc::Function => Err(clone_error("function could not be cloned")),
                Enc::Promise => Err(clone_error("Promise object could not be cloned")),
                Enc::Generator => Err(clone_error("generator could not be cloned")),
                Enc::DetachedBuffer => Err(clone_error("ArrayBuffer is detached")),
                Enc::Array(values, holes) => {
                    let (id, seen) = ctx.id_for(o);
                    if seen {
                        return Ok(WireValue::Ref(id));
                    }
                    ctx.depth += 1;
                    let mut items = Vec::with_capacity(values.len());
                    for item in &values {
                        items.push(encode_value(it, item, ctx)?);
                    }
                    ctx.depth -= 1;
                    Ok(WireValue::Array { id, items, holes })
                }
                Enc::Map(entries) => {
                    let (id, seen) = ctx.id_for(o);
                    if seen {
                        return Ok(WireValue::Ref(id));
                    }
                    ctx.depth += 1;
                    let mut out = Vec::with_capacity(entries.len());
                    for (k, val) in &entries {
                        out.push((encode_value(it, k, ctx)?, encode_value(it, val, ctx)?));
                    }
                    ctx.depth -= 1;
                    Ok(WireValue::Map { id, entries: out })
                }
                Enc::Set(values) => {
                    let (id, seen) = ctx.id_for(o);
                    if seen {
                        return Ok(WireValue::Ref(id));
                    }
                    ctx.depth += 1;
                    let mut out = Vec::with_capacity(values.len());
                    for val in &values {
                        out.push(encode_value(it, val, ctx)?);
                    }
                    ctx.depth -= 1;
                    Ok(WireValue::Set { id, values: out })
                }
                Enc::Date(ms) => Ok(WireValue::Date(ms)),
                Enc::RegExp(source, flags) => Ok(WireValue::RegExp { source, flags }),
                Enc::Error(name) => {
                    let message = it
                        .get_member(Value::Object(o.clone()), "message")
                        .ok()
                        .and_then(|m| it.to_string(&m).ok())
                        .unwrap_or_default();
                    Ok(WireValue::Error { name, message })
                }
                Enc::BoxedBool(b) => Ok(WireValue::BoxedBool(b)),
                Enc::BoxedNumber(n) => Ok(WireValue::BoxedNumber(n)),
                Enc::BoxedString(s) => Ok(WireValue::BoxedString(s)),
                Enc::ArrayBuffer(data) => Ok(WireValue::ArrayBuffer(data)),
                Enc::TypedArray(kind, bytes) => Ok(WireValue::TypedArray { kind, bytes }),
                Enc::DataView(bytes) => Ok(WireValue::DataView { bytes }),
                Enc::Ordinary => {
                    let (id, seen) = ctx.id_for(o);
                    if seen {
                        return Ok(WireValue::Ref(id));
                    }
                    ctx.depth += 1;
                    let mut props = Vec::new();
                    for (k, val) in own_key_values(o) {
                        if k.starts_with("@@symbol:") {
                            continue;
                        }
                        props.push((k, encode_value(it, &val, ctx)?));
                    }
                    ctx.depth -= 1;
                    Ok(WireValue::Object { id, props })
                }
            }
        }
    }
}

struct DecodeCtx {
    memo: HashMap<u32, Value>,
    port_memo: HashMap<u64, Value>,
    depth: usize,
}

pub fn value_from_wire(it: &mut Interp, wire: &WireValue) -> Result<Value, JsError> {
    let mut ctx = DecodeCtx { memo: HashMap::new(), port_memo: HashMap::new(), depth: 0 };
    decode_value(it, wire, &mut ctx)
}

fn decode_port(it: &mut Interp, id: u64, ctx: &mut DecodeCtx) -> Result<Value, JsError> {
    if let Some(v) = ctx.port_memo.get(&id) {
        return Ok(v.clone());
    }
    let helper = it
        .get_global("__veyraMakePort")
        .filter(|f| f.is_callable())
        .ok_or_else(|| JsError::type_error("MessagePort constructor is unavailable"))?;
    let value = it.call_value(
        &helper,
        Value::Undefined,
        vec![Value::Number(id as f64)],
    )?;
    ctx.port_memo.insert(id, value.clone());
    Ok(value)
}

fn decode_message(it: &mut Interp, msg: &WireMessage) -> Result<(Value, Vec<Value>), JsError> {
    let mut ctx = DecodeCtx { memo: HashMap::new(), port_memo: HashMap::new(), depth: 0 };
    let data = decode_value(it, &msg.data, &mut ctx)?;
    let mut ports = Vec::with_capacity(msg.ports.len());
    for id in &msg.ports {
        ports.push(decode_port(it, *id, &mut ctx)?);
    }
    Ok((data, ports))
}

fn decode_value(it: &mut Interp, wire: &WireValue, ctx: &mut DecodeCtx) -> Result<Value, JsError> {
    if ctx.depth > 512 {
        return Err(JsError::type_error("structured clone nesting is too deep"));
    }
    match wire {
        WireValue::Undefined => Ok(Value::Undefined),
        WireValue::Null => Ok(Value::Null),
        WireValue::Bool(b) => Ok(Value::Bool(*b)),
        WireValue::Number(n) => Ok(Value::Number(*n)),
        WireValue::BigInt(b) => Ok(Value::BigInt(*b)),
        WireValue::String(s) => Ok(Value::string(s.clone())),
        WireValue::Ref(id) => ctx
            .memo
            .get(id)
            .cloned()
            .ok_or_else(|| JsError::type_error("invalid structured clone reference")),
        WireValue::Array { id, items, holes } => {
            let len = items.len();
            let placeholder = if let Some(h) = holes {
                it.array_with_holes(vec![Value::Undefined; len], h.clone())
            } else {
                it.array_from(vec![Value::Undefined; len])
            };
            ctx.memo.insert(*id, placeholder.clone());
            ctx.depth += 1;
            let mut decoded = Vec::with_capacity(len);
            for item in items {
                decoded.push(decode_value(it, item, ctx)?);
            }
            ctx.depth -= 1;
            if let Some(o) = placeholder.as_object() {
                o.borrow_mut().kind = ObjKind::Array(decoded);
            }
            Ok(placeholder)
        }
        WireValue::Object { id, props } => {
            let obj = it.object();
            ctx.memo.insert(*id, obj.clone());
            ctx.depth += 1;
            if let Some(o) = obj.as_object() {
                for (k, v) in props {
                    let val = decode_value(it, v, ctx)?;
                    define(o, k, val);
                }
            }
            ctx.depth -= 1;
            Ok(obj)
        }
        WireValue::Date(ms) => {
            let obj = new_object(Some(it.intrinsics.date_proto.clone()));
            set_kind_val(&obj, ObjKind::Date(*ms));
            Ok(Value::Object(obj))
        }
        WireValue::RegExp { source, flags } => {
            let obj = new_object(Some(it.intrinsics.regexp_proto.clone()));
            set_kind_val(
                &obj,
                ObjKind::RegExp { source: source.clone(), flags: flags.clone(), last_index: 0 },
            );
            Ok(Value::Object(obj))
        }
        WireValue::Error { name, message } => Ok(it.make_error(name, message)),
        WireValue::Map { id, entries } => {
            let obj = new_object(Some(it.intrinsics.map_proto.clone()));
            set_kind_val(&obj, ObjKind::Map(Vec::new()));
            let val = Value::Object(obj.clone());
            ctx.memo.insert(*id, val.clone());
            ctx.depth += 1;
            let mut decoded = Vec::with_capacity(entries.len());
            for (k, v) in entries {
                decoded.push((decode_value(it, k, ctx)?, decode_value(it, v, ctx)?));
            }
            ctx.depth -= 1;
            set_kind_val(&obj, ObjKind::Map(decoded));
            Ok(val)
        }
        WireValue::Set { id, values } => {
            let obj = new_object(Some(it.intrinsics.set_proto.clone()));
            set_kind_val(&obj, ObjKind::Set(Vec::new()));
            let val = Value::Object(obj.clone());
            ctx.memo.insert(*id, val.clone());
            ctx.depth += 1;
            let mut decoded = Vec::with_capacity(values.len());
            for v in values {
                decoded.push(decode_value(it, v, ctx)?);
            }
            ctx.depth -= 1;
            set_kind_val(&obj, ObjKind::Set(decoded));
            Ok(val)
        }
        WireValue::BoxedBool(b) => {
            let obj = new_object(Some(it.intrinsics.boolean_proto.clone()));
            set_kind_val(&obj, ObjKind::BooleanObj(*b));
            Ok(Value::Object(obj))
        }
        WireValue::BoxedNumber(n) => {
            let obj = new_object(Some(it.intrinsics.number_proto.clone()));
            set_kind_val(&obj, ObjKind::NumberObj(*n));
            Ok(Value::Object(obj))
        }
        WireValue::BoxedString(s) => {
            let obj = new_object(Some(it.intrinsics.string_proto.clone()));
            set_kind_val(&obj, ObjKind::StringObj(s.clone()));
            Ok(Value::Object(obj))
        }
        WireValue::ArrayBuffer(bytes) => {
            let (obj, _) = typed::new_buffer(it, bytes.clone());
            Ok(Value::Object(obj))
        }
        WireValue::TypedArray { kind, bytes } => {
            let k = TaKind::ALL
                .get(*kind as usize)
                .copied()
                .unwrap_or(TaKind::U8);
            Ok(typed::new_typed(it, k, bytes.clone()))
        }
        WireValue::DataView { bytes } => Ok(typed::new_data_view(it, bytes.clone())),
        WireValue::Blob { id, bytes, mime, name, last_modified } => {
            let bytes_val = typed::uint8_array(it, bytes.clone());
            let val = if let Some(name) = name {
                let helper = it
                    .get_global("__veyraMakeFile")
                    .filter(|f| f.is_callable())
                    .ok_or_else(|| JsError::type_error("File constructor is unavailable"))?;
                it.call_value(
                    &helper,
                    Value::Undefined,
                    vec![
                        bytes_val,
                        Value::string(name.clone()),
                        Value::string(mime.clone()),
                        Value::Number(last_modified.unwrap_or(0.0)),
                    ],
                )?
            } else {
                let helper = it
                    .get_global("__veyraMakeBlob")
                    .filter(|f| f.is_callable())
                    .ok_or_else(|| JsError::type_error("Blob constructor is unavailable"))?;
                it.call_value(
                    &helper,
                    Value::Undefined,
                    vec![bytes_val, Value::string(mime.clone())],
                )?
            };
            ctx.memo.insert(*id, val.clone());
            Ok(val)
        }
        WireValue::ImageBitmap { id, width, height, bytes } => {
            let bytes_val = typed::uint8_array(it, bytes.clone());
            let helper = it
                .get_global("__veyraImageBitmapCreate")
                .filter(|f| f.is_callable())
                .ok_or_else(|| JsError::type_error("ImageBitmap constructor is unavailable"))?;
            let val = it.call_value(
                &helper,
                Value::Undefined,
                vec![Value::Number(*width), Value::Number(*height), bytes_val],
            )?;
            ctx.memo.insert(*id, val.clone());
            Ok(val)
        }
        WireValue::Port { id } => decode_port(it, *id, ctx),
    }
}

fn set_kind_val(obj: &ObjRef, kind: ObjKind) {
    let mut o = obj.borrow_mut();
    o.kind = kind;
}

// ---------------------------------------------------------------------------
// Worker registry and main-thread Worker binding
// ---------------------------------------------------------------------------

#[derive(Debug)]
enum WorkerCommand {
    Message(WireMessage),
    Stop,
}

enum WorkerEvent {
    Message(WireMessage),
    Error {
        message: String,
        filename: String,
        lineno: u32,
    },
}

struct WorkerDelivery {
    id: u64,
    js_obj: Value,
    listeners: Rc<RefCell<Vec<(String, Value)>>>,
    event: WorkerEvent,
}

struct WorkerEntry {
    js_obj: Value,
    sender: Option<Sender<WorkerCommand>>,
    receiver: Option<Receiver<WorkerEvent>>,
    stop: Option<Arc<AtomicBool>>,
    abort: Option<Arc<AtomicBool>>,
    join: Option<JoinHandle<()>>,
    listeners: Rc<RefCell<Vec<(String, Value)>>>,
    pending: VecDeque<WorkerEvent>,
}

pub struct WorkerRegistry {
    page_owner: u64,
    workers: BTreeMap<u64, WorkerEntry>,
    pub hub: Arc<PortHub>,
    pub shared_workers: Arc<SharedWorkerRegistry>,
}

impl Default for WorkerRegistry {
    fn default() -> Self {
        let hub = Arc::new(PortHub::default());
        let shared_workers = Arc::new(SharedWorkerRegistry::new(hub.clone()));
        WorkerRegistry::with_hub(hub, shared_workers)
    }
}

impl WorkerRegistry {
    pub fn with_hub(hub: Arc<PortHub>, shared_workers: Arc<SharedWorkerRegistry>) -> Self {
        let page_owner = hub.alloc_owner();
        WorkerRegistry {
            page_owner,
            workers: BTreeMap::new(),
            hub,
            shared_workers,
        }
    }

    pub fn with_hub_owner(
        hub: Arc<PortHub>,
        shared_workers: Arc<SharedWorkerRegistry>,
        owner: u64,
    ) -> Self {
        WorkerRegistry {
            page_owner: owner,
            workers: BTreeMap::new(),
            hub,
            shared_workers,
        }
    }

    pub fn owner(&self) -> u64 {
        self.page_owner
    }

    fn poll(&mut self) -> Vec<WorkerDelivery> {
        let mut out = Vec::new();
        for (&id, entry) in self.workers.iter_mut() {
            while let Some(ev) = entry.pending.pop_front() {
                out.push(WorkerDelivery {
                    id,
                    js_obj: entry.js_obj.clone(),
                    listeners: entry.listeners.clone(),
                    event: ev,
                });
            }
            let mut disconnected = false;
            if let Some(rx) = entry.receiver.take() {
                for _ in 0..256 {
                    match rx.try_recv() {
                        Ok(ev) => out.push(WorkerDelivery {
                            id,
                            js_obj: entry.js_obj.clone(),
                            listeners: entry.listeners.clone(),
                            event: ev,
                        }),
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            disconnected = true;
                            break;
                        }
                    }
                }
                if !disconnected {
                    entry.receiver = Some(rx);
                }
            }
        }
        out
    }

    fn post(&mut self, id: u64, msg: WireMessage) {
        if let Some(entry) = self.workers.get_mut(&id) {
            if let Some(tx) = &entry.sender {
                let _ = tx.send(WorkerCommand::Message(msg));
            }
        }
    }

    fn terminate(&mut self, id: u64) {
        self.hub.close_owner(id);
        if let Some(entry) = self.workers.remove(&id) {
            terminate_entry(entry);
        }
    }

    fn contains(&self, id: u64) -> bool {
        self.workers.contains_key(&id)
    }

    fn next_worker_id(&mut self) -> u64 {
        self.hub.alloc_owner()
    }

    pub fn terminate_all(&mut self) {
        let ids: Vec<u64> = self.workers.keys().copied().collect();
        let entries: Vec<WorkerEntry> = std::mem::take(&mut self.workers).into_values().collect();
        for entry in entries {
            terminate_entry(entry);
        }
        for id in ids {
            self.hub.close_owner(id);
        }
        self.hub.close_owner(self.page_owner);
    }
}

enum SharedCommand {
    Connect { port_id: u64 },
    Stop,
}

struct SharedWorkerInstance {
    owner_id: u64,
    sender: Sender<SharedCommand>,
    stop: Arc<AtomicBool>,
    abort: Arc<AtomicBool>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl Drop for SharedWorkerInstance {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.abort.store(true, Ordering::SeqCst);
        let _ = self.sender.send(SharedCommand::Stop);
        if let Ok(mut join) = self.join.lock() {
            let _ = join.take();
        }
    }
}

/// Shared workers live for the browser session and are keyed by origin and
/// name. Every page and dedicated worker in the session shares this registry
/// and the same port hub, so connections from different pages use distinct
/// owner ids on one hub.
pub struct SharedWorkerRegistry {
    hub: Arc<PortHub>,
    instances: Mutex<HashMap<(String, String), Arc<SharedWorkerInstance>>>,
}

impl SharedWorkerRegistry {
    pub fn new(hub: Arc<PortHub>) -> Self {
        SharedWorkerRegistry {
            hub,
            instances: Mutex::new(HashMap::new()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn connect(
        &self,
        origin: &str,
        name: &str,
        script_url: String,
        fetch_base: String,
        doc_base: String,
        is_module: bool,
        preloaded: Option<Vec<u8>>,
        client: Arc<Client>,
        blobs: Arc<BlobUrls>,
        client_owner: u64,
    ) -> Result<u64, String> {
        let key = (origin.to_string(), name.to_string());
        let instance = {
            let mut map = self.instances.lock().unwrap();
            if let Some(existing) = map.get(&key) {
                existing.clone()
            } else {
                let owner_id = self.hub.alloc_owner();
                let (cmd_tx, cmd_rx) = channel::<SharedCommand>();
                let stop = Arc::new(AtomicBool::new(false));
                let abort = Arc::new(AtomicBool::new(false));
                let start = SharedWorkerStart {
                    client,
                    blobs,
                    seed: 0x9e3779b97f4a7c15u64
                        .wrapping_add(owner_id.wrapping_mul(0x9e3779b97f4a7c15)),
                    owner_id,
                    hub: self.hub.clone(),
                    script_url,
                    fetch_base,
                    doc_base,
                    is_module,
                    preloaded,
                    name: name.to_string(),
                };
                let stop_t = stop.clone();
                let abort_t = abort.clone();
                let spawned = thread::Builder::new()
                    .name(format!("veyra-shared-{owner_id}"))
                    .spawn(move || {
                        shared_worker_thread_main(start, cmd_rx, stop_t, abort_t);
                    });
                let handle = match spawned {
                    Ok(h) => h,
                    Err(e) => return Err(format!("Failed to start shared worker thread: {e}")),
                };
                let inst = Arc::new(SharedWorkerInstance {
                    owner_id,
                    sender: cmd_tx,
                    stop,
                    abort,
                    join: Mutex::new(Some(handle)),
                });
                map.insert(key, inst.clone());
                inst
            }
        };
        let (client_port, shared_port) = self.hub.new_channel_owned(client_owner, instance.owner_id);
        if instance
            .sender
            .send(SharedCommand::Connect { port_id: shared_port })
            .is_err()
        {
            return Err("Shared worker is not running".to_string());
        }
        Ok(client_port)
    }
}

fn terminate_entry(entry: WorkerEntry) {
    if let Some(stop) = &entry.stop {
        stop.store(true, Ordering::SeqCst);
    }
    if let Some(abort) = &entry.abort {
        abort.store(true, Ordering::SeqCst);
    }
    if let Some(tx) = &entry.sender {
        let _ = tx.send(WorkerCommand::Stop);
    }
    // Drop sender/receiver so pending messages are discarded immediately.
    drop(entry.sender);
    drop(entry.receiver);
    drop(entry.join);
}

struct WorkerStart {
    client: Arc<Client>,
    blobs: Arc<BlobUrls>,
    seed: u64,
    worker_id: u64,
    parent_owner: u64,
    hub: Arc<PortHub>,
    shared_workers: Arc<SharedWorkerRegistry>,
    service_workers: Option<Arc<crate::service_worker::ServiceWorkerRegistry>>,
    script_url: String,
    fetch_base: String,
    doc_base: String,
    is_module: bool,
    preloaded: Option<Vec<u8>>,
}

struct SharedWorkerStart {
    client: Arc<Client>,
    blobs: Arc<BlobUrls>,
    seed: u64,
    owner_id: u64,
    hub: Arc<PortHub>,
    script_url: String,
    fetch_base: String,
    doc_base: String,
    is_module: bool,
    preloaded: Option<Vec<u8>>,
    name: String,
}

pub(crate) struct WorkerHost {
    pub(crate) client: Arc<Client>,
    pub(crate) blobs: Arc<BlobUrls>,
    pub(crate) base: String,
    pub(crate) origin: String,
    pub(crate) start: Instant,
    pub(crate) seed: u64,
    pub(crate) logs: Vec<String>,
    pub(crate) preloaded_url: Option<String>,
    pub(crate) preloaded: Option<Vec<u8>>,
}

impl Host for WorkerHost {
    fn blob_url_put(&mut self, url: &str, bytes: &[u8], mime: &str) -> bool {
        self.blobs.put(url, bytes.to_vec(), mime);
        true
    }
    fn blob_url_get(&mut self, url: &str) -> Option<(Vec<u8>, String)> {
        self.blobs.get(url).map(|e| (e.bytes, e.mime))
    }
    fn blob_url_revoke(&mut self, url: &str) {
        self.blobs.revoke(url);
    }

    fn log(&mut self, level: &str, message: &str) {
        self.logs.push(format!("{level}: {message}"));
    }

    fn fetch(
        &mut self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        redirect: &str,
        mode: &str,
        credentials: &str,
    ) -> Result<FetchResponse, String> {
        let target_str = resolve_against(&self.base, url);
        let target = Url::parse(&target_str)
            .ok_or_else(|| format!("{}: invalid URL {url}", method.to_uppercase()))?;
        let mode = match mode {
            "cors" | "no-cors" | "same-origin" => mode,
            _ => return Err(format!("fetch: invalid mode {mode:?}")),
        };
        if !matches!(credentials, "" | "omit" | "same-origin" | "include") {
            return Err(format!("fetch: invalid credentials mode {credentials:?}"));
        }
        if target.scheme == "blob" {
            let entry = self.blobs.get(&target_str).or_else(|| {
                if self.preloaded_url.as_deref() == Some(target_str.as_str()) {
                    self.preloaded.clone().map(|bytes| crate::blob_urls::BlobEntry {
                        bytes,
                        mime: String::new(),
                    })
                } else {
                    None
                }
            });
            let entry = entry.ok_or_else(|| {
                format!("Failed to fetch: revoked or unknown blob: URL {target_str}")
            })?;
            let mut out_headers = Vec::new();
            if !entry.mime.is_empty() {
                out_headers.push(("content-type".to_string(), entry.mime));
            }
            out_headers.push(("content-length".to_string(), entry.bytes.len().to_string()));
            return Ok(FetchResponse {
                status: 200,
                url: target_str,
                headers: out_headers,
                body: String::from_utf8_lossy(&entry.bytes).to_string(),
                bytes: Rc::new(entry.bytes),
                redirected: false,
                response_type: "basic".into(),
            });
        }
        if target.scheme == "data" {
            let d = parse_data_url(&target_str).ok_or_else(|| format!("Failed to fetch: bad data URL"))?;
            let body = String::from_utf8_lossy(&d.bytes).to_string();
            return Ok(FetchResponse {
                status: 200,
                url: target_str,
                headers: vec![("content-type".into(), d.mime)],
                body,
                bytes: Rc::new(d.bytes),
                redirected: false,
                response_type: "basic".into(),
            });
        }
        if target.scheme == "file" {
            let bytes = read_file_url(&target)?;
            let body = String::from_utf8_lossy(&bytes).to_string();
            return Ok(FetchResponse {
                status: 200,
                url: target_str,
                headers: Vec::new(),
                body,
                bytes: Rc::new(bytes),
                redirected: false,
                response_type: "basic".into(),
            });
        }
        if target.scheme != "http" && target.scheme != "https" {
            return Err(format!("Failed to fetch: unsupported URL scheme '{}'", target.scheme));
        }
        let cross = crate::page::origin_of(&target_str) != self.origin;
        if mode == "same-origin" && cross {
            return Err(format!(
                "CORS request blocked: {url} is cross-origin in same-origin mode"
            ));
        }
        let mut method = method.to_ascii_uppercase();
        let mut body = body.map(|b| b.to_vec());
        let include_credentials = credentials == "include"
            || (credentials == "same-origin" && !cross)
            || credentials.is_empty();
        let mut request_headers: Vec<(String, String)> = headers
            .iter()
            .filter(|(k, _)| {
                !matches!(
                    k.to_ascii_lowercase().as_str(),
                    "host" | "content-length" | "connection" | "origin" | "cookie"
                )
            })
            .cloned()
            .collect();
        if mode == "no-cors" {
            if !crate::page::is_simple_method(&method) {
                return Err(format!("fetch: {method} is not allowed in no-cors mode"));
            }
            request_headers.retain(|(k, v)| crate::page::is_safelisted_header(k, v));
        }
        if mode == "cors" && cross && crate::page::needs_preflight(&method, &request_headers) {
            crate::page::cors_preflight(
                &self.client,
                &target,
                &self.origin,
                include_credentials,
                &method,
                &request_headers,
            )?;
        }
        let mut current = target;
        let mut redirected = false;
        for _hop in 0..=20 {
            let current_str = current.to_string();
            let cross_here = crate::page::origin_of(&current_str) != self.origin;
            let same_here = !cross_here;
            let mut req = if method == "POST" {
                Request::post(current_str.clone(), body.clone().unwrap_or_default())
            } else {
                Request::get(current_str.clone())
            };
            req.method = method.clone();
            req = req
                .kind(ResourceType::Fetch)
                .redirect(RedirectMode::Manual)
                .initiator(&self.origin);
            req.credentials = if include_credentials && (credentials == "include" || same_here) {
                Credentials::Include
            } else {
                Credentials::Omit
            };
            for (k, v) in &request_headers {
                req = req.header(k, v);
            }
            if mode == "cors" && cross_here {
                req = req.header("Origin", &self.origin);
            } else if mode == "no-cors" && method != "GET" && method != "HEAD" {
                req = req.header("Origin", &self.origin);
            }
            let resp = self
                .client
                .fetch(req)
                .map_err(|e| format!("{} {url}: {e}", method.to_uppercase()))?;
            if mode == "cors" && cross_here {
                crate::page::cors_allows(&resp.headers, &self.origin, include_credentials)?;
            }
            let location = if matches!(resp.status, 301 | 302 | 303 | 307 | 308) {
                header_get(&resp.headers, "location").map(|s| s.to_string())
            } else {
                None
            };
            if let Some(loc) = location {
                match redirect {
                    "error" => {
                        return Err(format!("fetch: redirect to {loc} not allowed in redirect=error mode"));
                    }
                    "manual" => {
                        return Ok(FetchResponse {
                            status: 0,
                            url: String::new(),
                            headers: vec![],
                            body: String::new(),
                            bytes: Rc::new(Vec::new()),
                            redirected: false,
                            response_type: "opaqueredirect".into(),
                        });
                    }
                    _ => {}
                }
                let next = current.resolve(&loc);
                if mode == "same-origin" && crate::page::origin_of(&next.to_string()) != self.origin {
                    return Err(format!("CORS request blocked: redirect to {next} leaves same-origin mode"));
                }
                if crate::page::origin_of(&next.to_string()) != crate::page::origin_of(&current_str) {
                    request_headers.retain(|(k, _)| !k.eq_ignore_ascii_case("authorization"));
                }
                if resp.status == 303
                    || (matches!(resp.status, 301 | 302) && method != "GET" && method != "HEAD")
                {
                    method = "GET".into();
                    body = None;
                }
                current = next;
                redirected = true;
                continue;
            }
            if mode == "no-cors" && cross_here {
                return Ok(FetchResponse {
                    status: 0,
                    url: String::new(),
                    headers: vec![],
                    body: String::new(),
                    bytes: Rc::new(Vec::new()),
                    redirected: false,
                    response_type: "opaque".into(),
                });
            }
            let exposed = if mode == "cors" && cross_here {
                crate::page::exposed_cors_headers(&resp.headers)
            } else {
                resp.headers
                    .iter()
                    .filter(|(k, _)| {
                        !matches!(k.to_ascii_lowercase().as_str(), "set-cookie" | "set-cookie2")
                    })
                    .cloned()
                    .collect()
            };
            return Ok(FetchResponse {
                status: resp.status,
                url: resp.url.to_string(),
                headers: exposed,
                body: String::from_utf8_lossy(&resp.body).to_string(),
                bytes: Rc::new(resp.body),
                redirected,
                response_type: if mode == "cors" && cross_here {
                    "cors".into()
                } else {
                    "basic".into()
                },
            });
        }
        Err(format!("{} {url}: too many redirects", method.to_uppercase()))
    }

    fn now_ms(&mut self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }

    fn random(&mut self) -> f64 {
        self.seed = self
            .seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((self.seed >> 11) as f64) / ((1u64 << 53) as f64)
    }
}

pub(crate) fn resolve_against(base: &str, url: &str) -> String {
    let trimmed = url.trim();
    match Url::parse(base) {
        Some(b) => b.resolve(trimmed).to_string(),
        None => trimmed.to_string(),
    }
}

fn read_file_url(url: &Url) -> Result<Vec<u8>, String> {
    let mut path = url.path.clone();
    if path.len() >= 3 && path.as_bytes()[0] == b'/' && path.as_bytes()[2] == b':' {
        path.remove(0);
    }
    let path = veyra_common::util::percent_decode(&path);
    std::fs::read(&path).map_err(|e| format!("{url}: {e}"))
}

fn load_url_bytes(
    client: &Client,
    blobs: &Arc<BlobUrls>,
    origin: &str,
    url: &Url,
    preloaded_url: Option<&str>,
    preloaded: Option<&[u8]>,
) -> Result<(Vec<u8>, String), String> {
    if preloaded_url == Some(url.to_string().as_str()) {
        if let Some(bytes) = preloaded {
            return Ok((bytes.to_vec(), url.to_string()));
        }
    }
    match url.scheme.as_str() {
        "data" => {
            let d = parse_data_url(&url.to_string())
                .ok_or_else(|| "malformed data: URL".to_string())?;
            Ok((d.bytes, url.to_string()))
        }
        "blob" => blobs
            .get(&url.to_string())
            .map(|e| (e.bytes, url.to_string()))
            .ok_or_else(|| "revoked or unknown blob: URL".to_string()),
        "file" => Ok((read_file_url(url)?, url.to_string())),
        "http" | "https" => {
            let cross = crate::page::origin_of(&url.to_string()) != origin;
            let mut req = Request::get(url.to_string())
                .kind(ResourceType::Script)
                .initiator(origin);
            if cross {
                req = req.header("Origin", origin);
            }
            let resp = client.fetch(req).map_err(|e| e.to_string())?;
            if resp.status >= 400 {
                return Err(format!("HTTP {}", resp.status));
            }
            if cross {
                crate::page::cors_allows(&resp.headers, origin, false)
                    .map_err(|e| format!("CORS blocked script {url}: {e}"))?;
            }
            if resp.body.len() > MAX_SCRIPT_BYTES {
                return Err("script is too large".into());
            }
            Ok((resp.body, resp.url.to_string()))
        }
        other => Err(format!("unsupported URL scheme '{other}'")),
    }
}

fn js_error(msg: impl Into<String>) -> JsError {
    JsError {
        kind: "Error",
        message: msg.into(),
        value: None,
        stack: Vec::new(),
        line: 0,
    }
}

fn error_line(e: &JsError) -> u32 {
    if e.line > 0 {
        return e.line;
    }
    for s in &e.stack {
        if let Some(idx) = s.find("line ") {
            let digits: String = s[idx + 5..].chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse::<u32>() {
                if n > 0 {
                    return n;
                }
            }
        }
    }
    0
}

fn js_error_info(it: &mut Interp, e: &JsError, filename: &str) -> (String, String, u32) {
    let message = if e.kind == "throw" {
        let text = match &e.value {
            Some(v) => it.to_string(v).unwrap_or_else(|_| "Uncaught exception".into()),
            None => "Uncaught exception".into(),
        };
        if text.starts_with("Uncaught") {
            text
        } else {
            format!("Uncaught {text}")
        }
    } else if e.message.is_empty() {
        e.kind.to_string()
    } else {
        format!("{}: {}", e.kind, e.message)
    };
    (message, filename.to_string(), error_line(e))
}

fn send_worker_error(
    it: &mut Interp,
    tx: &Sender<WorkerEvent>,
    stop: &Arc<AtomicBool>,
    closed: &Arc<AtomicBool>,
    filename: &str,
    e: &JsError,
) {
    if stop.load(Ordering::SeqCst) || closed.load(Ordering::SeqCst) {
        return;
    }
    let (message, filename, lineno) = js_error_info(it, e, filename);
    let _ = tx.send(WorkerEvent::Error { message, filename, lineno });
}

fn worker_id_of(it: &mut Interp, this: &Value) -> Result<u64, JsError> {
    let id = it.get_member(this.clone(), "__workerId")?;
    id.as_f64()
        .filter(|n| *n >= 1.0)
        .map(|n| n as u64)
        .ok_or_else(|| JsError::type_error("Illegal invocation"))
}

#[derive(Clone)]
struct WorkerCtorEnv {
    base: String,
    doc_base: String,
    origin: String,
    client: Arc<Client>,
    blobs: Arc<BlobUrls>,
    hub: Arc<PortHub>,
    shared_workers: Arc<SharedWorkerRegistry>,
    service_workers: Option<Arc<crate::service_worker::ServiceWorkerRegistry>>,
    registry: Rc<RefCell<WorkerRegistry>>,
    owner: u64,
}

pub fn install(it: &mut Interp, state: Rc<RefCell<DomState>>) {
    let env = {
        let s = state.borrow();
        let reg = s.workers.clone();
        let hub = reg.borrow().hub.clone();
        let shared_workers = reg.borrow().shared_workers.clone();
        let service_workers = s.service_workers.clone();
        let owner = reg.borrow().owner();
        let base = s.base.to_string();
        let client = s
            .client
            .clone()
            .unwrap_or_else(|| Arc::new(Client::new().unwrap_or_default()));
        let origin = origin_string(&s.base);
        WorkerCtorEnv {
            base: base.clone(),
            doc_base: base,
            origin,
            client,
            blobs: s.blob_urls.clone(),
            hub,
            shared_workers,
            service_workers,
            registry: reg,
            owner,
        }
    };
    install_worker_ctor(it, env.clone());
    install_port_helpers(it, env.hub.clone(), env.owner);
    install_shared_worker_connect(it, env);
}

fn install_worker_ctor(it: &mut Interp, env: WorkerCtorEnv) {
    let proto_val = it.object();
    let proto = proto_val.as_object().unwrap().clone();

    let env_pm = env.clone();
    define(
        &proto,
        "postMessage",
        it.native("postMessage", 2, move |it, this, args| {
            let id = worker_id_of(it, &this)?;
            let value = args.first().cloned().unwrap_or(Value::Undefined);
            let transfer = args.get(1).cloned().unwrap_or(Value::Undefined);
            let wire = encode_message(
                it,
                &value,
                &transfer,
                Some(env_pm.hub.clone()),
                env_pm.owner,
                id,
            )
            .map_err(|e| {
                data_clone_error(it, format!("Failed to execute 'postMessage' on 'Worker': {e}"))
            })?;
            env_pm.registry.borrow_mut().post(id, wire);
            Ok(Value::Undefined)
        }),
    );

    let env_term = env.clone();
    define(
        &proto,
        "terminate",
        it.native("terminate", 0, move |it, this, _| {
            let id = worker_id_of(it, &this)?;
            env_term.registry.borrow_mut().terminate(id);
            Ok(Value::Undefined)
        }),
    );

    let env_add = env.clone();
    define(
        &proto,
        "addEventListener",
        it.native("addEventListener", 2, move |it, this, args| {
            let id = worker_id_of(it, &this)?;
            let typ = match args.first() {
                Some(v) => it.to_string(v)?,
                None => return Ok(Value::Undefined),
            };
            if let Some(cb) = args.get(1).cloned() {
                if cb.is_callable() {
                    let listeners = env_add
                        .registry
                        .borrow()
                        .workers
                        .get(&id)
                        .map(|e| e.listeners.clone());
                    if let Some(ls) = listeners {
                        let mut l = ls.borrow_mut();
                        if !l.iter().any(|(t, f)| t == &typ && strict_eq(f, &cb)) {
                            l.push((typ, cb));
                        }
                    }
                }
            }
            Ok(Value::Undefined)
        }),
    );

    let env_rm = env.clone();
    define(
        &proto,
        "removeEventListener",
        it.native("removeEventListener", 2, move |it, this, args| {
            let id = worker_id_of(it, &this)?;
            let typ = match args.first() {
                Some(v) => it.to_string(v)?,
                None => return Ok(Value::Undefined),
            };
            if let Some(cb) = args.get(1).cloned() {
                let listeners = env_rm
                    .registry
                    .borrow()
                    .workers
                    .get(&id)
                    .map(|e| e.listeners.clone());
                if let Some(ls) = listeners {
                    ls.borrow_mut().retain(|(t, f)| !(t == &typ && strict_eq(f, &cb)));
                }
            }
            Ok(Value::Undefined)
        }),
    );

    define(
        &proto,
        "@@symbol:Symbol.toStringTag",
        Value::string("Worker"),
    );

    let env_ctor = env;
    let ctor = it.native("Worker", 1, move |it, this, args| {
        construct_worker(it, &env_ctor, this, &args)
    });
    if let Some(c) = ctor.as_object() {
        define(c, "prototype", Value::Object(proto.clone()));
    }
    define(&proto, "constructor", ctor.clone());
    it.set_global("Worker", ctor);
}

fn install_shared_worker_connect(it: &mut Interp, env: WorkerCtorEnv) {
    let f = it.native("__veyraSharedWorkerConnect", 3, move |it, _, args| {
        let raw = it.to_string(&args.first().cloned().unwrap_or(Value::Undefined))?;
        let name = it.to_string(&args.get(1).cloned().unwrap_or(Value::Undefined))?;
        let typ = it.to_string(&args.get(2).cloned().unwrap_or(Value::Undefined))?;
        let is_module = match typ.as_str() {
            "classic" | "" => false,
            "module" => true,
            other => {
                return Err(JsError::type_error(format!(
                    "Failed to construct 'SharedWorker': The provided value '{other}' is not a valid enum value of type WorkerType."
                )))
            }
        };
        let resolved = resolve_against(&env.base, &raw);
        let parsed = Url::parse(&resolved).ok_or_else(|| {
            JsError::type_error(format!("Failed to construct 'SharedWorker': Invalid URL '{raw}'"))
        })?;
        let script_url = resolved.clone();
        let mut preloaded: Option<Vec<u8>> = None;
        match parsed.scheme.as_str() {
            "http" | "https" => {
                let target_origin = origin_string(&parsed);
                if target_origin != env.origin {
                    return Err(dom_exception(
                        it,
                        "SecurityError",
                        format!(
                            "Failed to construct 'SharedWorker': The script at '{script_url}' cannot be accessed from origin '{}'.",
                            env.origin
                        ),
                    ));
                }
            }
            "blob" => match env.blobs.get(&script_url) {
                Some(entry) => preloaded = Some(entry.bytes),
                None => {
                    return Err(JsError::type_error(format!(
                        "Failed to construct 'SharedWorker': Failed to load script '{script_url}'"
                    )))
                }
            },
            other => {
                return Err(dom_exception(
                    it,
                    "SecurityError",
                    format!(
                        "Failed to construct 'SharedWorker': The URL provided ('{script_url}') has unsupported scheme '{other}'."
                    ),
                ))
            }
        }
        let fetch_base = if matches!(parsed.scheme.as_str(), "http" | "https" | "file") {
            script_url.clone()
        } else {
            env.base.clone()
        };
        let port_id = env
            .shared_workers
            .connect(
                &env.origin,
                &name,
                script_url,
                fetch_base,
                env.doc_base.clone(),
                is_module,
                preloaded,
                env.client.clone(),
                env.blobs.clone(),
                env.owner,
            )
            .map_err(|e| {
                JsError::type_error(format!("Failed to construct 'SharedWorker': {e}"))
            })?;
        Ok(Value::Number(port_id as f64))
    });
    it.set_global("__veyraSharedWorkerConnect", f.clone());
    define(&it.global, "__veyraSharedWorkerConnect", f);
}

pub(crate) fn install_port_helpers(it: &mut Interp, hub: Arc<PortHub>, owner: u64) {
    let h = hub.clone();
    let channel = it.native("__veyraPortChannel", 0, move |it, _, _| {
        let (a, b) = h.new_channel(owner);
        Ok(it.array_from(vec![Value::Number(a as f64), Value::Number(b as f64)]))
    });
    it.set_global("__veyraPortChannel", channel.clone());
    define(&it.global, "__veyraPortChannel", channel);

    let h = hub.clone();
    let post = it.native("__veyraPortPost", 3, move |it, _, args| {
        let id = args
            .first()
            .and_then(|v| v.as_f64())
            .filter(|n| *n >= 1.0)
            .map(|n| n as u64)
            .ok_or_else(|| JsError::type_error("Illegal invocation"))?;
        let value = args.get(1).cloned().unwrap_or(Value::Undefined);
        let transfer = args.get(2).cloned().unwrap_or(Value::Undefined);
        port_post_message(it, &h, owner, id, &value, &transfer)
    });
    it.set_global("__veyraPortPost", post.clone());
    define(&it.global, "__veyraPortPost", post);

    let h = hub.clone();
    let close = it.native("__veyraPortClose", 1, move |it, _, args| {
        if let Some(id) = args.first().and_then(|v| v.as_f64()).filter(|n| *n >= 1.0) {
            h.close(id as u64, owner);
        }
        let _ = it;
        Ok(Value::Undefined)
    });
    it.set_global("__veyraPortClose", close.clone());
    define(&it.global, "__veyraPortClose", close);
}

fn port_post_message(
    it: &mut Interp,
    hub: &Arc<PortHub>,
    owner: u64,
    id: u64,
    value: &Value,
    transfer: &Value,
) -> Result<Value, JsError> {
    let Some(target_owner) = hub.peer_owner(id, owner) else {
        return Ok(Value::Undefined);
    };
    let msg = encode_message(
        it,
        value,
        transfer,
        Some(hub.clone()),
        owner,
        target_owner,
    )
    .map_err(|e| {
        data_clone_error(
            it,
            format!("Failed to execute 'postMessage' on 'MessagePort': {e}"),
        )
    })?;
    hub.send_to_peer(id, owner, msg);
    Ok(Value::Undefined)
}

fn construct_worker(
    it: &mut Interp,
    env: &WorkerCtorEnv,
    this: Value,
    args: &[Value],
) -> Result<Value, JsError> {
    if !it.constructing {
        return Err(JsError::type_error(
            "Failed to construct 'Worker': Please use the 'new' operator, this DOM object constructor cannot be called as a function.",
        ));
    }
    let obj = match this.as_object() {
        Some(o) if it.constructing => o.clone(),
        _ => return Err(JsError::type_error("Failed to construct 'Worker'")),
    };
    let url_arg = args.first().cloned().unwrap_or(Value::Undefined);
    if url_arg.is_nullish() {
        return Err(JsError::type_error("Failed to construct 'Worker': 1 argument required, but only 0 present."));
    }
    let raw_url = it.to_string(&url_arg)?;
    let mut is_module = false;
    if let Some(opts) = args.get(1) {
        if !opts.is_nullish() {
            let t = it.get_member(opts.clone(), "type")?;
            if !t.is_nullish() && !t.is_undefined() {
                let s = it.to_string(&t)?;
                match s.as_str() {
                    "classic" | "" => is_module = false,
                    "module" => is_module = true,
                    other => {
                        return Err(JsError::type_error(format!(
                            "Failed to construct 'Worker': The provided value '{other}' is not a valid enum value of type WorkerType."
                        )))
                    }
                }
            }
        }
    }

    let base_str = env.base.clone();
    let resolved = resolve_against(&base_str, &raw_url);
    let parsed = Url::parse(&resolved).ok_or_else(|| {
        JsError::type_error(format!("Failed to construct 'Worker': Invalid URL '{raw_url}'"))
    })?;
    let script_url = resolved.clone();
    let fetch_base = if matches!(parsed.scheme.as_str(), "http" | "https" | "file") {
        script_url.clone()
    } else {
        base_str.clone()
    };
    let mut preloaded: Option<Vec<u8>> = None;
    let mut immediate_error: Option<String> = None;
    match parsed.scheme.as_str() {
        "http" | "https" => {}
        "data" => match parse_data_url(&script_url) {
            Some(d) => preloaded = Some(d.bytes),
            None => {
                immediate_error = Some(format!(
                    "Failed to load worker script: malformed data: URL '{script_url}'"
                ))
            }
        },
        "blob" => match env.blobs.get(&script_url) {
            Some(entry) => preloaded = Some(entry.bytes),
            None => {
                immediate_error = Some(format!(
                    "Failed to load worker script: revoked or unknown blob URL '{script_url}'"
                ))
            }
        },
        "file" => {}
        other => {
            immediate_error = Some(format!(
                "Failed to construct 'Worker': The URL provided ('{script_url}') has unsupported scheme '{other}'."
            ))
        }
    }

    let id = env.registry.borrow_mut().next_worker_id();
    define(&obj, "__workerId", Value::Number(id as f64));
    define(&obj, "__workerUrl", Value::string(script_url.clone()));
    define(&obj, "onmessage", Value::Null);
    define(&obj, "onerror", Value::Null);
    define(&obj, "onmessageerror", Value::Null);

    let listeners: Rc<RefCell<Vec<(String, Value)>>> = Rc::new(RefCell::new(Vec::new()));
    let mut entry = WorkerEntry {
        js_obj: Value::Object(obj.clone()),
        sender: None,
        receiver: None,
        stop: None,
        abort: None,
        join: None,
        listeners,
        pending: VecDeque::new(),
    };

    if let Some(message) = immediate_error {
        entry.pending.push_back(WorkerEvent::Error {
            message,
            filename: script_url,
            lineno: 0,
        });
    } else {
        let (cmd_tx, cmd_rx) = channel::<WorkerCommand>();
        let (ev_tx, ev_rx) = channel::<WorkerEvent>();
        let stop = Arc::new(AtomicBool::new(false));
        let abort = Arc::new(AtomicBool::new(false));
        let start = WorkerStart {
            client: env.client.clone(),
            blobs: env.blobs.clone(),
            seed: 0x9e3779b97f4a7c15u64.wrapping_add((id as u64).wrapping_mul(0x9e3779b97f4a7c15)),
            worker_id: id,
            parent_owner: env.owner,
            hub: env.hub.clone(),
            shared_workers: env.shared_workers.clone(),
            service_workers: env.service_workers.clone(),
            script_url: script_url.clone(),
            fetch_base,
            doc_base: env.doc_base.clone(),
            is_module,
            preloaded: preloaded.clone(),
        };
        let stop_t = stop.clone();
        let abort_t = abort.clone();
        let ev_tx_main = ev_tx;
        let spawned = thread::Builder::new()
            .name(format!("veyra-worker-{id}"))
            .spawn(move || {
                worker_thread_main(start, cmd_rx, ev_tx_main, stop_t, abort_t);
            });
        match spawned {
            Ok(handle) => {
                entry.sender = Some(cmd_tx);
                entry.receiver = Some(ev_rx);
                entry.stop = Some(stop);
                entry.abort = Some(abort);
                entry.join = Some(handle);
            }
            Err(e) => {
                let _ = ev_rx;
                entry.pending.push_back(WorkerEvent::Error {
                    message: format!("Failed to start worker thread: {e}"),
                    filename: script_url,
                    lineno: 0,
                });
            }
        }
    }

    env.registry.borrow_mut().workers.insert(id, entry);
    Ok(Value::Object(obj))
}

pub(crate) fn origin_string(url: &Url) -> String {
    if matrix_origin_scheme(&url.scheme) && !url.host.is_empty() {
        let mut s = format!("{}://{}", url.scheme, url.host);
        if let Some(p) = url.port {
            let default = (url.scheme == "https" && p == 443) || (url.scheme == "http" && p == 80);
            if !default {
                s.push(':');
                s.push_str(&p.to_string());
            }
        }
        s
    } else {
        "null".into()
    }
}

fn matrix_origin_scheme(s: &str) -> bool {
    matches!(s, "http" | "https" | "ws" | "wss" | "ftp")
}

fn worker_location_value(it: &mut Interp, url: &Url, href: &str) -> Value {
    let obj = it.object();
    if let Some(o) = obj.as_object() {
        let mut host = url.host.clone();
        if let Some(p) = url.port {
            host.push(':');
            host.push_str(&p.to_string());
        }
        define(o, "href", Value::string(href.to_string()));
        define(o, "origin", Value::string(origin_string(url)));
        define(o, "protocol", Value::string(format!("{}:", url.scheme)));
        define(o, "host", Value::string(host));
        define(o, "hostname", Value::string(url.host.clone()));
        define(o, "port", Value::string(url.port.map(|p| p.to_string()).unwrap_or_default()));
        define(o, "pathname", Value::string(if url.path.is_empty() { "/".into() } else { url.path.clone() }));
        define(
            o,
            "search",
            Value::string(url.query.as_ref().map(|q| format!("?{q}")).unwrap_or_default()),
        );
        define(
            o,
            "hash",
            Value::string(url.fragment.as_ref().map(|f| format!("#{f}")).unwrap_or_default()),
        );
        let href_c = href.to_string();
        define(
            o,
            "toString",
            it.native("toString", 0, move |_, _, _| Ok(Value::string(href_c.clone()))),
        );
        let href_c = href.to_string();
        define(
            o,
            "toJSON",
            it.native("toJSON", 0, move |_, _, _| Ok(Value::string(href_c.clone()))),
        );
    }
    obj
}

fn worker_navigator_value(it: &mut Interp) -> Value {
    let obj = it.object();
    if let Some(o) = obj.as_object() {
        define(o, "userAgent", Value::string(USER_AGENT));
        define(o, "appName", Value::string("Netscape"));
        define(
            o,
            "appVersion",
            Value::string(format!("5.0 ({})", USER_AGENT)),
        );
        define(o, "platform", Value::string("Linux x86_64"));
        define(o, "language", Value::string("en-US"));
        define(
            o,
            "languages",
            it.array_from(vec![Value::string("en-US"), Value::string("en")]),
        );
        define(o, "onLine", Value::Bool(true));
        define(o, "hardwareConcurrency", Value::Number(4.0));
        define(o, "cookieEnabled", Value::Bool(false));
        define(o, "product", Value::string("Gecko"));
        define(o, "vendor", Value::string(""));
        define(o, "webdriver", Value::Bool(false));
    }
    obj
}

pub(crate) fn set_worker_global(it: &mut Interp, name: &str, value: Value) {
    it.set_global(name, value.clone());
    define(&it.global, name, value);
}

// ---------------------------------------------------------------------------
// Worker thread
// ---------------------------------------------------------------------------

pub(crate) fn install_worker_common_natives(
    it: &mut Interp,
    client: Arc<Client>,
    blobs: Arc<BlobUrls>,
    origin: String,
    base: String,
    script_url: String,
    preloaded: Option<Vec<u8>>,
    is_module: bool,
) {
    {
        let client = client.clone();
        let blobs = blobs.clone();
        let origin = origin.clone();
        let base = base.clone();
        let preloaded_url = script_url.clone();
        let preloaded = preloaded.clone();
        let import_fn = it.native("importScripts", 1, move |it, _, args| {
            if is_module {
                return Err(JsError::type_error(
                    "Failed to execute 'importScripts' on 'WorkerGlobalScope': Module scripts don't support importScripts().",
                ));
            }
            for a in args {
                let raw = it.to_string(&a)?;
                let resolved = resolve_against(&base, &raw);
                let url = Url::parse(&resolved).ok_or_else(|| {
                    JsError::type_error(format!("Failed to execute 'importScripts': Invalid URL '{raw}'"))
                })?;
                let (bytes, _) = load_url_bytes(
                    &client,
                    &blobs,
                    &origin,
                    &url,
                    Some(preloaded_url.as_str()),
                    preloaded.as_deref(),
                )
                .map_err(|e| js_error(format!("Failed to execute 'importScripts': {e}")))?;
                let source = String::from_utf8_lossy(&bytes).to_string();
                let prev = it.current_source.replace(resolved.clone());
                let result = it.eval_script(&source);
                it.current_source = prev;
                result?;
            }
            Ok(Value::Undefined)
        });
        set_worker_global(it, "importScripts", import_fn);
    }

    {
        let http = it.native("__veyraHttp", 5, |it, _, args| {
            let method = it.to_string(&args.first().cloned().unwrap_or(Value::Undefined))?.to_string();
            let url = it.to_string(&args.get(1).cloned().unwrap_or(Value::Undefined))?.to_string();
            let mut headers = Vec::new();
            if let Some(items) = args.get(2).and_then(|v| array_values(v)) {
                for pair in items {
                    let kv = array_values(&pair).unwrap_or_default();
                    if kv.len() == 2 {
                        headers.push((it.to_string(&kv[0])?.to_string(), it.to_string(&kv[1])?.to_string()));
                    }
                }
            }
            let body = match args.get(3).filter(|v| !v.is_nullish()) {
                Some(v) => Some(it.request_body_bytes(v)?),
                None => None,
            };
            let credentials = if args.get(4).map(|v| v.truthy()).unwrap_or(false) {
                "include"
            } else {
                "same-origin"
            };
            let resp = it
                .host
                .fetch(&method, &url, &headers, body.as_deref(), "follow", "cors", credentials)
                .map_err(JsError::type_error)?;
            let mut header_text = String::new();
            for (k, v) in &resp.headers {
                header_text.push_str(k);
                header_text.push_str(": ");
                header_text.push_str(v);
                header_text.push_str("\r\n");
            }
            let bytes = typed::uint8_array(it, resp.bytes.as_ref().clone());
            let out = it.object();
            if let Some(o) = out.as_object() {
                define(o, "status", Value::Number(resp.status as f64));
                define(o, "url", Value::string(if resp.url.is_empty() { url } else { resp.url.clone() }));
                define(o, "headers", Value::string(header_text));
                define(o, "text", Value::string(resp.body));
                define(o, "bytes", bytes);
            }
            Ok(out)
        });
        set_worker_global(it, "__veyraHttp", http);
    }

    let global_val = Value::Object(it.global.clone());
    set_worker_global(it, "self", global_val);
    let href = script_url.clone();
    let loc_url = Url::parse(&href).unwrap_or_else(|| Url::parse("http://localhost/").unwrap());
    let loc = worker_location_value(it, &loc_url, &href);
    set_worker_global(it, "location", loc);
    let nav = worker_navigator_value(it);
    set_worker_global(it, "navigator", nav);

    {
        it.set_global("__veyraBlobUrlPut", it.native("__veyraBlobUrlPut", 3, |it, _, args| {
            let url = match args.first() {
                Some(v) => it.to_string(v).unwrap_or_default(),
                None => String::new(),
            };
            let bytes = args
                .get(1)
                .and_then(|v| typed::buffer_source_bytes(v))
                .unwrap_or_default();
            let mime = match args.get(2) {
                Some(v) => it.to_string(v).unwrap_or_default(),
                None => String::new(),
            };
            Ok(Value::Bool(it.host.blob_url_put(&url, &bytes, &mime)))
        }));
        it.set_global("__veyraBlobUrlGet", it.native("__veyraBlobUrlGet", 1, |it, _, args| {
            let url = match args.first() {
                Some(v) => it.to_string(v).unwrap_or_default(),
                None => String::new(),
            };
            Ok(match it.host.blob_url_get(&url) {
                Some((bytes, _)) => typed::uint8_array(it, bytes),
                None => Value::Undefined,
            })
        }));
        it.set_global("__veyraBlobUrlType", it.native("__veyraBlobUrlType", 1, |it, _, args| {
            let url = match args.first() {
                Some(v) => it.to_string(v).unwrap_or_default(),
                None => String::new(),
            };
            Ok(match it.host.blob_url_get(&url) {
                Some((_, mime)) => Value::string(mime),
                None => Value::Undefined,
            })
        }));
        it.set_global("__veyraBlobUrlRevoke", it.native("__veyraBlobUrlRevoke", 1, |it, _, args| {
            let url = match args.first() {
                Some(v) => it.to_string(v).unwrap_or_default(),
                None => String::new(),
            };
            it.host.blob_url_revoke(&url);
            Ok(Value::Undefined)
        }));
    }
}

pub(crate) fn sync_worker_globals(it: &mut Interp) {
    for name in [
        "addEventListener",
        "removeEventListener",
        "dispatchEvent",
        "MessageChannel",
        "MessagePort",
        "XMLHttpRequest",
        "Worker",
        "SharedWorker",
        "WorkerGlobalScope",
        "DedicatedWorkerGlobalScope",
        "SharedWorkerGlobalScope",
    ] {
        if let Ok(v) = it.get_member(Value::Object(it.global.clone()), name) {
            it.set_global(name, v);
        }
    }
}

fn deliver_registry_events(
    it: &mut Interp,
    reg_rc: &Rc<RefCell<WorkerRegistry>>,
) -> bool {
    let deliveries = reg_rc.borrow_mut().poll();
    let mut any = false;
    for d in deliveries {
        if !reg_rc.borrow().contains(d.id) {
            continue;
        }
        if deliver_one(it, d) {
            any = true;
        }
    }
    any
}

fn worker_thread_main(
    start: WorkerStart,
    rx: Receiver<WorkerCommand>,
    tx: Sender<WorkerEvent>,
    stop: Arc<AtomicBool>,
    abort: Arc<AtomicBool>,
) {
    let loop_start = Instant::now();
    let worker_id = start.worker_id;
    let port_hub = start.hub.clone();
    let worker_origin = origin_string(
        &Url::parse(&start.doc_base).unwrap_or_else(|| Url::parse("http://localhost/").unwrap()),
    );
    let local_registry = Rc::new(RefCell::new(WorkerRegistry::with_hub_owner(
        start.hub.clone(),
        start.shared_workers.clone(),
        worker_id,
    )));
    let sw_registry = start.service_workers.clone();
    let sw_client_id = sw_registry
        .as_ref()
        .map(|r| r.register_client(&worker_origin, &start.script_url, worker_id))
        .unwrap_or(0);

    let _ = (|| {
        let host = WorkerHost {
            client: start.client.clone(),
            blobs: start.blobs.clone(),
            base: start.fetch_base.clone(),
            origin: worker_origin.clone(),
            start: loop_start,
            seed: start.seed,
            logs: Vec::new(),
            preloaded_url: Some(start.script_url.clone()),
            preloaded: start.preloaded.clone(),
        };
        let mut it = Interp::new(Box::new(host));
        it.set_now(0.0);
        it.abort_flag = Some(abort.clone());

        let closed = Arc::new(AtomicBool::new(false));
        {
            let closed_c = closed.clone();
            let stop_c = stop.clone();
            let tx_c = tx.clone();
            let hub_c = port_hub.clone();
            let parent_owner = start.parent_owner;
            let pm = it.native("postMessage", 2, move |it, _, args| {
                if closed_c.load(Ordering::SeqCst) || stop_c.load(Ordering::SeqCst) {
                    return Ok(Value::Undefined);
                }
                let value = args.first().cloned().unwrap_or(Value::Undefined);
                let transfer = args.get(1).cloned().unwrap_or(Value::Undefined);
                let wire = encode_message(
                    it,
                    &value,
                    &transfer,
                    Some(hub_c.clone()),
                    worker_id,
                    parent_owner,
                )
                .map_err(|e| {
                    data_clone_error(it, format!("Failed to execute 'postMessage' on 'DedicatedWorkerGlobalScope': {e}"))
                })?;
                let _ = tx_c.send(WorkerEvent::Message(wire));
                Ok(Value::Undefined)
            });
            set_worker_global(&mut it, "postMessage", pm);
        }
        install_port_helpers(&mut it, port_hub.clone(), worker_id);
        {
            let closed_c = closed.clone();
            let close_fn = it.native("close", 0, move |_, _, _| {
                closed_c.store(true, Ordering::SeqCst);
                Ok(Value::Undefined)
            });
            set_worker_global(&mut it, "close", close_fn);
        }
        install_worker_common_natives(
            &mut it,
            start.client.clone(),
            start.blobs.clone(),
            worker_origin.clone(),
            start.fetch_base.clone(),
            start.script_url.clone(),
            start.preloaded.clone(),
            start.is_module,
        );
        let env = WorkerCtorEnv {
            base: start.script_url.clone(),
            doc_base: start.doc_base.clone(),
            origin: worker_origin.clone(),
            client: start.client.clone(),
            blobs: start.blobs.clone(),
            hub: port_hub.clone(),
            shared_workers: start.shared_workers.clone(),
            service_workers: start.service_workers.clone(),
            registry: local_registry.clone(),
            owner: worker_id,
        };
        install_worker_ctor(&mut it, env.clone());
        install_shared_worker_connect(&mut it, env);
        set_worker_global(&mut it, "onmessage", Value::Null);
        set_worker_global(&mut it, "onerror", Value::Null);
        set_worker_global(&mut it, "onmessageerror", Value::Null);
        set_worker_global(&mut it, "__veyraWorkerKind", Value::string("dedicated"));

        if let Err(e) = it.eval_script(WORKER_PRELUDE_JS) {
            send_worker_error(&mut it, &tx, &stop, &closed, &start.script_url, &e);
            return;
        }
        sync_worker_globals(&mut it);
        if let Some(sw) = &sw_registry {
            if sw_client_id != 0 {
                crate::service_worker::install_worker_client(
                    &mut it,
                    sw.clone(),
                    sw_client_id,
                    worker_id,
                    worker_origin.clone(),
                    start.script_url.clone(),
                    start.client.clone(),
                    start.blobs.clone(),
                );
            }
        }
        let _ = it.eval_script(
            "(function(){try{Object.defineProperty(globalThis,Symbol.toStringTag,{value:'DedicatedWorkerGlobalScope',configurable:true});Object.defineProperty(globalThis,'constructor',{value:DedicatedWorkerGlobalScope,configurable:true,writable:true});}catch(e){}})()",
        );

        // Load and evaluate the worker script.
        let entry_url = start.script_url.clone();
        let mut module_loader: Option<WorkerModuleLoader> = if start.is_module {
            Some(WorkerModuleLoader::new(
                entry_url.clone(),
                start.preloaded.clone(),
                start.doc_base.clone(),
                start.blobs.clone(),
            ))
        } else {
            None
        };
        let result: Result<(), (String, String, u32)> = if let Some(loader) = module_loader.as_mut() {
            loader.load_root(&mut it, &start.client, &worker_origin)
        } else {
            match load_url_bytes_parse(
                &start.client,
                &start.blobs,
                &worker_origin,
                &entry_url,
                start.preloaded.as_deref(),
            ) {
                Ok((bytes, final_url)) => {
                    let source = String::from_utf8_lossy(&bytes).to_string();
                    let prev = it.current_source.replace(final_url.clone());
                    let res = it.eval_script(&source);
                    it.current_source = prev;
                    match res {
                        Ok(_) => Ok(()),
                        Err(e) => {
                            let (message, _, line) = js_error_info(&mut it, &e, &final_url);
                            Err((message, final_url, line))
                        }
                    }
                }
                Err(e) => Err((format!("Failed to load worker script: {e}"), entry_url.clone(), 0)),
            }
        };
        if let Err((message, filename, lineno)) = result {
            if !stop.load(Ordering::SeqCst) && !closed.load(Ordering::SeqCst) {
                let _ = tx.send(WorkerEvent::Error { message, filename, lineno });
            }
            return;
        }

        // Event loop: messages, child worker events, ports, timers, microtasks.
        loop {
            if stop.load(Ordering::SeqCst) || closed.load(Ordering::SeqCst) {
                break;
            }
            let mut disconnected = false;
            loop {
                match rx.try_recv() {
                    Ok(WorkerCommand::Message(wire)) => {
                        if stop.load(Ordering::SeqCst) || closed.load(Ordering::SeqCst) {
                            break;
                        }
                        let res = deliver_worker_message(&mut it, &wire);
                        if let Err(e) = res {
                            if e.kind != "__Suspend" {
                                send_worker_error(&mut it, &tx, &stop, &closed, &entry_url, &e);
                            }
                        }
                        if let Err(e) = it.run_microtasks() {
                            if e.kind != "__Suspend" {
                                send_worker_error(&mut it, &tx, &stop, &closed, &entry_url, &e);
                            }
                        }
                    }
                    Ok(WorkerCommand::Stop) => {
                        stop.store(true, Ordering::SeqCst);
                        disconnected = true;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            if disconnected || stop.load(Ordering::SeqCst) || closed.load(Ordering::SeqCst) {
                break;
            }
            deliver_registry_events(&mut it, &local_registry);
            if let Err(e) = deliver_worker_ports(&mut it, &port_hub, worker_id) {
                if e.kind != "__Suspend" {
                    send_worker_error(&mut it, &tx, &stop, &closed, &entry_url, &e);
                }
            }
            if let Some(sw) = &sw_registry {
                if sw_client_id != 0 {
                    crate::service_worker::deliver_page_events(&mut it, sw, sw_client_id);
                }
            }
            if let Err(e) = it.run_microtasks() {
                if e.kind != "__Suspend" {
                    send_worker_error(&mut it, &tx, &stop, &closed, &entry_url, &e);
                }
            }
            let elapsed = loop_start.elapsed().as_secs_f64() * 1000.0;
            match it.run_due_timers_within(elapsed, None) {
                Ok(_) => {}
                Err(e) => {
                    if e.kind != "__Suspend" {
                        send_worker_error(&mut it, &tx, &stop, &closed, &entry_url, &e);
                    }
                }
            }
            if let Err(e) = it.run_microtasks() {
                if e.kind != "__Suspend" {
                    send_worker_error(&mut it, &tx, &stop, &closed, &entry_url, &e);
                }
            }
            if let Some(loader) = module_loader.as_mut() {
                for (message, filename, lineno) in loader.pump(&mut it, &start.client, &worker_origin) {
                    if !stop.load(Ordering::SeqCst) && !closed.load(Ordering::SeqCst) {
                        let _ = tx.send(WorkerEvent::Error { message, filename, lineno });
                    }
                }
            }
            thread::sleep(Duration::from_millis(1));
        }
    })();

    local_registry.borrow_mut().terminate_all();
    port_hub.close_owner(worker_id);
    if let Some(sw) = &sw_registry {
        if sw_client_id != 0 {
            sw.close_client(sw_client_id);
        }
    }
}

fn dispatch_connect_event(it: &mut Interp, port_id: u64) -> Result<(), JsError> {
    let make_port = it
        .get_global("__veyraMakePort")
        .filter(|f| f.is_callable())
        .ok_or_else(|| JsError::type_error("port factory missing"))?;
    let port_val = it.call_value(
        &make_port,
        Value::Undefined,
        vec![Value::Number(port_id as f64)],
    )?;
    let ev = it.object();
    if let Some(o) = ev.as_object() {
        define(o, "type", Value::string("connect"));
        define(o, "ports", it.array_from(vec![port_val]));
        define(o, "target", Value::Object(it.global.clone()));
        define(o, "currentTarget", Value::Object(it.global.clone()));
        define(o, "srcElement", Value::Object(it.global.clone()));
        define(o, "defaultPrevented", Value::Bool(false));
        let prevent = it.native("preventDefault", 0, |it, this, _| {
            let _ = it.set_member(this, "defaultPrevented", Value::Bool(true));
            Ok(Value::Undefined)
        });
        define(o, "preventDefault", prevent);
        define(
            o,
            "stopPropagation",
            it.native("stopPropagation", 0, |_, _, _| Ok(Value::Undefined)),
        );
        define(
            o,
            "stopImmediatePropagation",
            it.native("stopImmediatePropagation", 0, |_, _, _| Ok(Value::Undefined)),
        );
    }
    let dispatch = it
        .get_global("__veyraWorkerDispatch")
        .ok_or_else(|| JsError::type_error("worker dispatcher missing"))?;
    it.call_value(&dispatch, Value::Undefined, vec![Value::string("connect"), ev])?;
    Ok(())
}

fn shared_worker_thread_main(
    start: SharedWorkerStart,
    rx: Receiver<SharedCommand>,
    stop: Arc<AtomicBool>,
    abort: Arc<AtomicBool>,
) {
    let loop_start = Instant::now();
    let owner_id = start.owner_id;
    let port_hub = start.hub.clone();
    let worker_origin = origin_string(
        &Url::parse(&start.doc_base).unwrap_or_else(|| Url::parse("http://localhost/").unwrap()),
    );

    let _ = (|| {
        let host = WorkerHost {
            client: start.client.clone(),
            blobs: start.blobs.clone(),
            base: start.fetch_base.clone(),
            origin: worker_origin.clone(),
            start: loop_start,
            seed: start.seed,
            logs: Vec::new(),
            preloaded_url: Some(start.script_url.clone()),
            preloaded: start.preloaded.clone(),
        };
        let mut it = Interp::new(Box::new(host));
        it.set_now(0.0);
        it.abort_flag = Some(abort.clone());

        install_port_helpers(&mut it, port_hub.clone(), owner_id);
        install_worker_common_natives(
            &mut it,
            start.client.clone(),
            start.blobs.clone(),
            worker_origin.clone(),
            start.fetch_base.clone(),
            start.script_url.clone(),
            start.preloaded.clone(),
            start.is_module,
        );
        set_worker_global(&mut it, "__veyraWorkerKind", Value::string("shared"));
        set_worker_global(&mut it, "name", Value::string(start.name.clone()));
        set_worker_global(&mut it, "onconnect", Value::Null);

        if it.eval_script(WORKER_PRELUDE_JS).is_err() {
            return;
        }
        sync_worker_globals(&mut it);
        let _ = it.eval_script(
            "(function(){try{Object.defineProperty(globalThis,Symbol.toStringTag,{value:'SharedWorkerGlobalScope',configurable:true});Object.defineProperty(globalThis,'constructor',{value:SharedWorkerGlobalScope,configurable:true,writable:true});}catch(e){}})()",
        );

        let entry_url = start.script_url.clone();
        let mut module_loader: Option<WorkerModuleLoader> = if start.is_module {
            Some(WorkerModuleLoader::new(
                entry_url.clone(),
                start.preloaded.clone(),
                start.doc_base.clone(),
                start.blobs.clone(),
            ))
        } else {
            None
        };
        let result: Result<(), (String, String, u32)> = if let Some(loader) = module_loader.as_mut() {
            loader.load_root(&mut it, &start.client, &worker_origin)
        } else {
            match load_url_bytes_parse(
                &start.client,
                &start.blobs,
                &worker_origin,
                &entry_url,
                start.preloaded.as_deref(),
            ) {
                Ok((bytes, final_url)) => {
                    let source = String::from_utf8_lossy(&bytes).to_string();
                    let prev = it.current_source.replace(final_url.clone());
                    let res = it.eval_script(&source);
                    it.current_source = prev;
                    match res {
                        Ok(_) => Ok(()),
                        Err(e) => {
                            let (message, _, line) = js_error_info(&mut it, &e, &final_url);
                            Err((message, final_url, line))
                        }
                    }
                }
                Err(e) => Err((format!("Failed to load shared worker script: {e}"), entry_url.clone(), 0)),
            }
        };
        if result.is_err() {
            return;
        }
        let mut deferred_connects: Vec<u64> = Vec::new();

        loop {
            if stop.load(Ordering::SeqCst) || abort.load(Ordering::SeqCst) {
                break;
            }
            let mut disconnected = false;
            loop {
                match rx.try_recv() {
                    Ok(SharedCommand::Connect { port_id }) => {
                        let pending = module_loader
                            .as_ref()
                            .map(|l| l.root_pending())
                            .unwrap_or(false);
                        if pending {
                            deferred_connects.push(port_id);
                        } else if module_loader
                            .as_ref()
                            .map(|l| l.root_failed())
                            .unwrap_or(false)
                        {
                            // The module root rejected; no handlers exist.
                        } else {
                            if let Err(e) = dispatch_connect_event(&mut it, port_id) {
                                it.host.log("error", &format!("shared worker connect: {e}"));
                            }
                            let _ = it.run_microtasks();
                        }
                    }
                    Ok(SharedCommand::Stop) => {
                        disconnected = true;
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
            if disconnected || stop.load(Ordering::SeqCst) || abort.load(Ordering::SeqCst) {
                break;
            }
            if let Err(e) = deliver_worker_ports(&mut it, &port_hub, owner_id) {
                if e.kind != "__Suspend" {
                    it.host.log("error", &format!("shared worker port: {e}"));
                }
            }
            if let Err(e) = it.run_microtasks() {
                if e.kind != "__Suspend" {
                    it.host.log("error", &format!("shared worker microtasks: {e}"));
                }
            }
            let elapsed = loop_start.elapsed().as_secs_f64() * 1000.0;
            if let Err(e) = it.run_due_timers_within(elapsed, None) {
                if e.kind != "__Suspend" {
                    it.host.log("error", &format!("shared worker timers: {e}"));
                }
            }
            if let Err(e) = it.run_microtasks() {
                if e.kind != "__Suspend" {
                    it.host.log("error", &format!("shared worker microtasks: {e}"));
                }
            }
            let module_errors = if let Some(loader) = module_loader.as_mut() {
                loader.pump(&mut it, &start.client, &worker_origin)
            } else {
                Vec::new()
            };
            for (message, filename, lineno) in module_errors {
                it.host.log(
                    "error",
                    &format!("shared worker module error [{filename}:{lineno}]: {message}"),
                );
            }
            if let Some(loader) = module_loader.as_ref() {
                if loader.root_failed() {
                    deferred_connects.clear();
                } else if !loader.root_pending() && !deferred_connects.is_empty() {
                    let queued = std::mem::take(&mut deferred_connects);
                    for port_id in queued {
                        if let Err(e) = dispatch_connect_event(&mut it, port_id) {
                            it.host.log("error", &format!("shared worker connect: {e}"));
                        }
                    }
                    let _ = it.run_microtasks();
                }
            }
            thread::sleep(Duration::from_millis(1));
        }
    })();

    port_hub.close_owner(owner_id);
}

fn load_url_bytes_parse(
    client: &Client,
    blobs: &Arc<BlobUrls>,
    origin: &str,
    entry_url: &str,
    preloaded: Option<&[u8]>,
) -> Result<(Vec<u8>, String), String> {
    if let Some(bytes) = preloaded {
        return Ok((bytes.to_vec(), entry_url.to_string()));
    }
    let url = Url::parse(entry_url).ok_or_else(|| format!("invalid URL '{entry_url}'"))?;
    load_url_bytes(client, blobs, origin, &url, None, None)
}

fn deliver_worker_message(it: &mut Interp, wire: &WireMessage) -> Result<(), JsError> {
    let (data, ports) = decode_message(it, wire)?;
    let ev = it.object();
    if let Some(o) = ev.as_object() {
        define(o, "type", Value::string("message"));
        define(o, "data", data);
        define(o, "target", Value::Object(it.global.clone()));
        define(o, "currentTarget", Value::Object(it.global.clone()));
        define(o, "srcElement", Value::Object(it.global.clone()));
        define(o, "origin", Value::string(""));
        define(o, "lastEventId", Value::string(""));
        define(o, "ports", it.array_from(ports));
        define(o, "defaultPrevented", Value::Bool(false));
        let prevent = it.native("preventDefault", 0, |it, this, _| {
            let _ = it.set_member(this, "defaultPrevented", Value::Bool(true));
            Ok(Value::Undefined)
        });
        define(o, "preventDefault", prevent);
        define(
            o,
            "stopPropagation",
            it.native("stopPropagation", 0, |_, _, _| Ok(Value::Undefined)),
        );
        define(
            o,
            "stopImmediatePropagation",
            it.native("stopImmediatePropagation", 0, |_, _, _| Ok(Value::Undefined)),
        );
    }
    let dispatch = it
        .get_global("__veyraWorkerDispatch")
        .ok_or_else(|| JsError::type_error("worker message dispatcher missing"))?;
    it.call_value(&dispatch, Value::Undefined, vec![Value::string("message"), ev])?;
    Ok(())
}

fn deliver_port_message(
    it: &mut Interp,
    endpoint_id: u64,
    wire: &WireMessage,
) -> Result<bool, JsError> {
    let (data, ports) = decode_message(it, wire)?;
    let Some(dispatch) = it.get_global("__veyraPortDispatch").filter(|f| f.is_callable()) else {
        return Ok(false);
    };
    let ports_val = it.array_from(ports);
    let res = it.call_value(
        &dispatch,
        Value::Undefined,
        vec![Value::Number(endpoint_id as f64), data, ports_val],
    )?;
    Ok(res.truthy())
}

fn deliver_worker_ports(
    it: &mut Interp,
    hub: &Arc<PortHub>,
    worker_id: u64,
) -> Result<bool, JsError> {
    let msgs = hub.take(worker_id, 256);
    let mut any = false;
    for (endpoint_id, wire) in msgs {
        if deliver_port_message(it, endpoint_id, &wire)? {
            any = true;
        }
    }
    Ok(any)
}

// ---------------------------------------------------------------------------
// Module worker loader
// ---------------------------------------------------------------------------

type ModuleErr = (String, String, u32);

#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkerModuleState {
    Preparing,
    Ready,
    Evaluating,
    Waiting,
    Done,
    Failed,
}

struct WorkerModuleRecord {
    module: Rc<veyra_js::ast::ModuleAst>,
    live_namespace: Value,
    resolved: HashMap<String, String>,
    order: Vec<String>,
    state: WorkerModuleState,
    run: Option<Rc<RefCell<veyra_js::runtime::ModuleRun>>>,
    exports: HashMap<String, Value>,
    error: Option<ModuleErr>,
    dependents: Vec<String>,
    waiters: Vec<(Value, Value)>,
    entry: bool,
}

enum WorkerModuleOutcome {
    Done,
    Pending,
    Cycle,
    Failed(ModuleErr),
}

struct WorkerModuleLoader {
    root_key: String,
    root_source: Option<Vec<u8>>,
    root_used: bool,
    doc_base: String,
    blobs: Arc<BlobUrls>,
    records: HashMap<String, Rc<RefCell<WorkerModuleRecord>>>,
    pending_errors: Vec<ModuleErr>,
}

impl WorkerModuleLoader {
    fn new(root_key: String, root_source: Option<Vec<u8>>, doc_base: String, blobs: Arc<BlobUrls>) -> Self {
        WorkerModuleLoader {
            root_key,
            root_source,
            root_used: false,
            doc_base,
            blobs,
            records: HashMap::new(),
            pending_errors: Vec::new(),
        }
    }

    fn root_pending(&self) -> bool {
        self.records
            .get(&self.root_key)
            .map(|r| {
                matches!(
                    r.borrow().state,
                    WorkerModuleState::Preparing
                        | WorkerModuleState::Ready
                        | WorkerModuleState::Evaluating
                        | WorkerModuleState::Waiting
                )
            })
            .unwrap_or(false)
    }

    fn root_failed(&self) -> bool {
        self.records
            .get(&self.root_key)
            .map(|r| r.borrow().state == WorkerModuleState::Failed)
            .unwrap_or(false)
    }

    fn load_root(
        &mut self,
        it: &mut Interp,
        client: &Client,
        origin: &str,
    ) -> Result<(), ModuleErr> {
        let key = self.root_key.clone();
        let rec = self.prepare(it, client, origin, &key)?;
        rec.borrow_mut().entry = true;
        match self.evaluate(it, &key) {
            WorkerModuleOutcome::Failed(e) => Err(e),
            _ => Ok(()),
        }
    }

    fn resolve_spec(&self, spec: &str, importer: &str) -> Result<String, String> {
        let base = if matches!(
            Url::parse(importer).map(|u| u.scheme),
            Some(ref s) if matches!(s.as_str(), "http" | "https" | "file" | "chrome-extension")
        ) {
            importer.to_string()
        } else {
            self.doc_base.clone()
        };
        let base_url = Url::parse(&base).ok_or_else(|| format!("invalid module base URL {base}"))?;
        Ok(base_url.resolve(spec).to_string())
    }

    fn source_for(
        &mut self,
        client: &Client,
        key: &str,
        origin: &str,
    ) -> Result<String, ModuleErr> {
        let bytes = if key == self.root_key && !self.root_used {
            self.root_used = true;
            if let Some(src) = &self.root_source {
                src.clone()
            } else {
                let url = Url::parse(key)
                    .ok_or_else(|| (format!("module {key}: bad URL"), key.to_string(), 0))?;
                load_url_bytes(client, &self.blobs, origin, &url, None, None)
                    .map_err(|e| (format!("Failed to load module script '{key}': {e}"), key.to_string(), 0))?
                    .0
            }
        } else {
            let url = Url::parse(key)
                .ok_or_else(|| (format!("module {key}: bad URL"), key.to_string(), 0))?;
            load_url_bytes(client, &self.blobs, origin, &url, Some(key), None)
                .map_err(|e| (format!("Failed to load module script '{key}': {e}"), key.to_string(), 0))?
                .0
        };
        Ok(String::from_utf8_lossy(&bytes).to_string())
    }

    fn prepare(
        &mut self,
        it: &mut Interp,
        client: &Client,
        origin: &str,
        key: &str,
    ) -> Result<Rc<RefCell<WorkerModuleRecord>>, ModuleErr> {
        if let Some(rec) = self.records.get(key) {
            let rec = rec.clone();
            let (state, err) = {
                let b = rec.borrow();
                (b.state, b.error.clone())
            };
            if state == WorkerModuleState::Failed {
                return Err(err.unwrap_or_else(|| {
                    (format!("module {key}: evaluation failed"), key.to_string(), 0)
                }));
            }
            return Ok(rec);
        }
        if self.records.len() > 250 {
            return Err((
                "module graph exceeded 250 modules".into(),
                key.to_string(),
                0,
            ));
        }
        let source = self.source_for(client, key, origin)?;
        it.note_source(key, &source);
        let module = veyra_js::parser::parse_module(&source)
            .map_err(|e| (format!("SyntaxError: {}", e.message), key.to_string(), e.line))?;
        let module = Rc::new(module);
        let live_namespace = it.object();
        let rec = Rc::new(RefCell::new(WorkerModuleRecord {
            module: module.clone(),
            live_namespace,
            resolved: HashMap::new(),
            order: Vec::new(),
            state: WorkerModuleState::Preparing,
            run: None,
            exports: HashMap::new(),
            error: None,
            dependents: Vec::new(),
            waiters: Vec::new(),
            entry: false,
        }));
        self.records.insert(key.to_string(), rec.clone());

        let mut specs: Vec<String> = Vec::new();
        for import in &module.imports {
            specs.push(import.source.clone());
        }
        for (source, _, _) in &module.reexports {
            specs.push(source.clone());
        }
        for source in &module.export_all {
            specs.push(source.clone());
        }
        let mut seen = HashSet::new();
        specs.retain(|s| seen.insert(s.clone()));
        let mut resolved_map: HashMap<String, String> = HashMap::new();
        let mut order: Vec<String> = Vec::new();
        for spec in specs {
            let resolved = match self.resolve_spec(&spec, key) {
                Ok(r) => r,
                Err(e) => {
                    let err = (e, key.to_string(), 0);
                    let mut r = rec.borrow_mut();
                    r.state = WorkerModuleState::Failed;
                    r.error = Some(err.clone());
                    return Err(err);
                }
            };
            resolved_map.insert(spec, resolved.clone());
            order.push(resolved);
        }
        for dep in order.clone() {
            if dep == key {
                continue;
            }
            if let Err(e) = self.prepare(it, client, origin, &dep) {
                let mut r = rec.borrow_mut();
                r.state = WorkerModuleState::Failed;
                r.error = Some(e.clone());
                return Err(e);
            }
        }
        {
            let mut r = rec.borrow_mut();
            r.resolved = resolved_map;
            r.order = order;
            r.state = WorkerModuleState::Ready;
        }
        Ok(rec)
    }

    fn run_error(&mut self, it: &mut Interp, key: &str, run: &Rc<RefCell<veyra_js::runtime::ModuleRun>>) -> ModuleErr {
        let err = run.borrow().error.clone();
        match err {
            Some(e) => {
                let (message, filename, line) = js_error_info(it, &e, key);
                (message, filename, line)
            }
            None => (format!("module {key}: evaluation failed"), key.to_string(), 0),
        }
    }

    fn evaluate(&mut self, it: &mut Interp, key: &str) -> WorkerModuleOutcome {
        let rec = match self.records.get(key) {
            Some(r) => r.clone(),
            None => {
                return WorkerModuleOutcome::Failed((
                    format!("module {key}: not prepared"),
                    key.to_string(),
                    0,
                ))
            }
        };
        let state = rec.borrow().state;
        match state {
            WorkerModuleState::Done => return WorkerModuleOutcome::Done,
            WorkerModuleState::Failed => {
                return WorkerModuleOutcome::Failed(rec.borrow().error.clone().unwrap_or_else(
                    || (format!("module {key}: evaluation failed"), key.to_string(), 0),
                ))
            }
            WorkerModuleState::Waiting => {
                if rec.borrow().run.is_some() {
                    return WorkerModuleOutcome::Pending;
                }
            }
            WorkerModuleState::Evaluating | WorkerModuleState::Preparing => {
                return WorkerModuleOutcome::Cycle
            }
            WorkerModuleState::Ready => {}
        }
        rec.borrow_mut().state = WorkerModuleState::Evaluating;
        let (order, resolved) = {
            let r = rec.borrow();
            (r.order.clone(), r.resolved.clone())
        };
        for dep in &order {
            let dep_rec = match self.records.get(dep) {
                Some(r) => r.clone(),
                None => {
                    let e = (format!("module {dep}: not prepared"), dep.clone(), 0);
                    self.finish_failure(it, key, e.clone());
                    return WorkerModuleOutcome::Failed(e);
                }
            };
            match self.evaluate(it, dep) {
                WorkerModuleOutcome::Done | WorkerModuleOutcome::Cycle => {}
                WorkerModuleOutcome::Pending => {
                    {
                        let mut d = dep_rec.borrow_mut();
                        if !d.dependents.iter().any(|k| k == key) {
                            d.dependents.push(key.to_string());
                        }
                    }
                    rec.borrow_mut().state = WorkerModuleState::Waiting;
                    return WorkerModuleOutcome::Pending;
                }
                WorkerModuleOutcome::Failed(e) => {
                    self.finish_failure(it, key, e.clone());
                    return WorkerModuleOutcome::Failed(e);
                }
            }
        }
        let module = rec.borrow().module.clone();
        let mut imports: HashMap<String, Value> = HashMap::new();
        for binding in &module.imports {
            let dep_rec = resolved
                .get(&binding.source)
                .and_then(|k| self.records.get(k))
                .cloned();
            let ns = dep_rec
                .as_ref()
                .map(|r| r.borrow().exports.clone())
                .unwrap_or_default();
            if let Some(name) = &binding.default {
                imports.insert(
                    name.clone(),
                    ns.get("default").cloned().unwrap_or(Value::Undefined),
                );
            }
            if let Some(name) = &binding.namespace {
                let value = dep_rec
                    .as_ref()
                    .map(|r| r.borrow().live_namespace.clone())
                    .unwrap_or_else(|| namespace_object(it, &ns));
                imports.insert(name.clone(), value);
            }
            for (imported, local) in &binding.named {
                imports.insert(
                    local.clone(),
                    ns.get(imported).cloned().unwrap_or(Value::Undefined),
                );
            }
        }
        let live_namespace = rec.borrow().live_namespace.clone();
        let run = it.start_module_run(&module, &imports, key, Some(live_namespace));
        let run_state = run.borrow().state;
        rec.borrow_mut().run = Some(run.clone());
        match run_state {
            veyra_js::runtime::ModuleRunState::Done => {
                self.finish_success(it, key);
                WorkerModuleOutcome::Done
            }
            veyra_js::runtime::ModuleRunState::Failed => {
                let e = self.run_error(it, key, &run);
                self.finish_failure(it, key, e.clone());
                WorkerModuleOutcome::Failed(e)
            }
            veyra_js::runtime::ModuleRunState::Running => {
                rec.borrow_mut().state = WorkerModuleState::Waiting;
                WorkerModuleOutcome::Pending
            }
        }
    }

    fn finish_success(&mut self, it: &mut Interp, key: &str) {
        let rec = match self.records.get(key) {
            Some(r) => r.clone(),
            None => return,
        };
        if rec.borrow().state == WorkerModuleState::Done {
            return;
        }
        let module = rec.borrow().module.clone();
        let live = rec.borrow().live_namespace.clone();
        let direct = rec
            .borrow()
            .run
            .as_ref()
            .map(|r| r.borrow().exports.clone())
            .unwrap_or_default();
        let resolved = rec.borrow().resolved.clone();
        let mut namespace = direct;
        for (source, imported, exported) in &module.reexports {
            let dep = resolved
                .get(source)
                .and_then(|k| self.records.get(k))
                .map(|r| r.borrow().exports.clone())
                .unwrap_or_default();
            let value = if imported == "*" {
                namespace_object(it, &dep)
            } else {
                dep.get(imported).cloned().unwrap_or(Value::Undefined)
            };
            namespace.insert(exported.clone(), value);
        }
        for source in &module.export_all {
            if let Some(dep) = resolved
                .get(source)
                .and_then(|k| self.records.get(k))
                .map(|r| r.borrow().exports.clone())
            {
                for (name, value) in dep {
                    if name != "default" {
                        namespace.entry(name).or_insert(value);
                    }
                }
            }
        }
        if let Some(o) = live.as_object() {
            for (name, value) in &namespace {
                define(&o, name, value.clone());
            }
            define(&o, "__esModule", Value::Bool(true));
        }
        {
            let mut r = rec.borrow_mut();
            r.exports = namespace;
            r.state = WorkerModuleState::Done;
            r.run = None;
            r.error = None;
        }
        let waiters = {
            let mut r = rec.borrow_mut();
            std::mem::take(&mut r.waiters)
        };
        for (resolve, _reject) in waiters {
            let _ = it.call_value(&resolve, Value::Undefined, vec![live.clone()]);
        }
        let parents = {
            let mut r = rec.borrow_mut();
            std::mem::take(&mut r.dependents)
        };
        for parent in parents {
            let _ = self.evaluate(it, &parent);
        }
    }

    fn finish_failure(&mut self, it: &mut Interp, key: &str, err: ModuleErr) {
        let rec = match self.records.get(key) {
            Some(r) => r.clone(),
            None => return,
        };
        if rec.borrow().state == WorkerModuleState::Failed {
            return;
        }
        {
            let mut r = rec.borrow_mut();
            r.state = WorkerModuleState::Failed;
            r.error = Some(err.clone());
            r.run = None;
        }
        if rec.borrow().entry {
            self.pending_errors.push(err.clone());
        }
        let waiters = {
            let mut r = rec.borrow_mut();
            std::mem::take(&mut r.waiters)
        };
        let msg = format!("module {}: {}", err.1, err.0);
        for (_resolve, reject) in waiters {
            let e = it.make_error("TypeError", &msg);
            let _ = it.call_value(&reject, Value::Undefined, vec![e]);
        }
        let parents = {
            let mut r = rec.borrow_mut();
            std::mem::take(&mut r.dependents)
        };
        for parent in parents {
            let _ = self.evaluate(it, &parent);
        }
    }

    fn poll_runs(&mut self, it: &mut Interp) {
        loop {
            let mut done_keys: Vec<String> = Vec::new();
            let mut failed_keys: Vec<(String, Rc<RefCell<veyra_js::runtime::ModuleRun>>)> = Vec::new();
            for (key, rec) in self.records.iter() {
                let r = rec.borrow();
                if r.state != WorkerModuleState::Waiting {
                    continue;
                }
                if let Some(run) = &r.run {
                    match run.borrow().state {
                        veyra_js::runtime::ModuleRunState::Done => done_keys.push(key.clone()),
                        veyra_js::runtime::ModuleRunState::Failed => {
                            failed_keys.push((key.clone(), run.clone()))
                        }
                        veyra_js::runtime::ModuleRunState::Running => {}
                    }
                }
            }
            if done_keys.is_empty() && failed_keys.is_empty() {
                break;
            }
            for key in done_keys {
                self.finish_success(it, &key);
            }
            for (key, run) in failed_keys {
                let err = self.run_error(it, &key, &run);
                self.finish_failure(it, &key, err);
            }
        }
    }

    fn flush_pending_imports(&mut self, it: &mut Interp, client: &Client, origin: &str) {
        for _ in 0..32 {
            let pending = it.take_pending_imports();
            if pending.is_empty() {
                return;
            }
            for (specifier, import_base, resolve, reject) in pending {
                let base = if import_base.is_empty() {
                    self.doc_base.clone()
                } else {
                    import_base
                };
                let resolved = match self.resolve_spec(&specifier, &base) {
                    Ok(r) => r,
                    Err(e) => {
                        let msg = format!("module {base}: {e}");
                        let err = it.make_error("TypeError", &msg);
                        let _ = it.call_value(&reject, Value::Undefined, vec![err]);
                        continue;
                    }
                };
                let prepared = if self.records.contains_key(&resolved) {
                    match self.records.get(&resolved) {
                        Some(rec) if rec.borrow().state == WorkerModuleState::Failed => {
                            Err(rec.borrow().error.clone().unwrap_or_else(|| {
                                (format!("module {resolved}: evaluation failed"), resolved.clone(), 0)
                            }))
                        }
                        _ => Ok(()),
                    }
                } else {
                    self.prepare(it, client, origin, &resolved).map(|_| ())
                };
                if let Err(e) = prepared {
                    let msg = format!("module {}: {}", e.1, e.0);
                    let err = it.make_error("TypeError", &msg);
                    let _ = it.call_value(&reject, Value::Undefined, vec![err]);
                    continue;
                }
                let outcome = match self.evaluate(it, &resolved) {
                    WorkerModuleOutcome::Done | WorkerModuleOutcome::Cycle => {
                        let ns = self
                            .records
                            .get(&resolved)
                            .map(|r| r.borrow().live_namespace.clone())
                            .unwrap_or(Value::Undefined);
                        Ok(Some(ns))
                    }
                    WorkerModuleOutcome::Pending => {
                        if let Some(rec) = self.records.get(&resolved) {
                            rec.borrow_mut().waiters.push((resolve.clone(), reject.clone()));
                        }
                        Ok(None)
                    }
                    WorkerModuleOutcome::Failed(e) => Err(e),
                };
                match outcome {
                    Ok(Some(ns)) => {
                        let _ = it.call_value(&resolve, Value::Undefined, vec![ns]);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        let msg = format!("module {}: {}", e.1, e.0);
                        let err = it.make_error("TypeError", &msg);
                        let _ = it.call_value(&reject, Value::Undefined, vec![err]);
                    }
                }
            }
            let _ = it.run_microtasks();
            self.poll_runs(it);
            let _ = it.run_microtasks();
        }
    }

    fn pump(&mut self, it: &mut Interp, client: &Client, origin: &str) -> Vec<ModuleErr> {
        let _ = it.run_microtasks();
        self.poll_runs(it);
        self.flush_pending_imports(it, client, origin);
        let _ = it.run_microtasks();
        self.poll_runs(it);
        self.flush_pending_imports(it, client, origin);
        let _ = it.run_microtasks();
        self.poll_runs(it);
        std::mem::take(&mut self.pending_errors)
    }
}

fn namespace_object(it: &Interp, ns: &HashMap<String, Value>) -> Value {
    let obj = it.object();
    if let Some(o) = obj.as_object() {
        for (name, value) in ns {
            define(o, name, value.clone());
        }
        define(o, "__esModule", Value::Bool(true));
    }
    obj
}

// ---------------------------------------------------------------------------
// Main-thread event delivery
// ---------------------------------------------------------------------------

/// Delivers queued worker messages/errors to page JavaScript. Returns true when
/// an event reached the page.
pub fn deliver_events(it: &mut Interp, state: &Rc<RefCell<DomState>>) -> bool {
    let deliveries = {
        let reg_rc = match state.try_borrow() {
            Ok(s) => s.workers.clone(),
            Err(_) => return false,
        };
        let mut reg = reg_rc.borrow_mut();
        reg.poll()
    };
    let mut any = false;
    for d in deliveries {
        let alive = match state.try_borrow() {
            Ok(s) => s.workers.clone(),
            Err(_) => continue,
        };
        if !alive.borrow().contains(d.id) {
            continue;
        }
        if deliver_one(it, d) {
            any = true;
        }
    }
    let (hub, owner) = match state.try_borrow() {
        Ok(s) => {
            let reg = s.workers.clone();
            let r = reg.borrow();
            (r.hub.clone(), r.owner())
        }
        Err(_) => return any,
    };
    for (endpoint_id, wire) in hub.take(owner, 256) {
        match deliver_port_message(it, endpoint_id, &wire) {
            Ok(true) => any = true,
            Ok(false) => {}
            Err(e) => it
                .host
                .log("error", &format!("port message delivery: {e}")),
        }
    }
    let sw = match state.try_borrow() {
        Ok(s) => s
            .service_workers
            .clone()
            .map(|r| (r, s.sw_client_id)),
        Err(_) => None,
    };
    if let Some((registry, client_id)) = sw {
        if client_id != 0
            && crate::service_worker::deliver_page_events(it, &registry, client_id)
        {
            any = true;
        }
    }
    any
}

fn deliver_one(it: &mut Interp, d: WorkerDelivery) -> bool {
    let (kind, event_val) = match &d.event {
        WorkerEvent::Message(wire) => {
            let (data, ports) = match decode_message(it, wire) {
                Ok(v) => v,
                Err(e) => {
                    it.host.log("error", &format!("worker message clone: {e}"));
                    return false;
                }
            };
            let ev = it.object();
            if let Some(o) = ev.as_object() {
                define(o, "type", Value::string("message"));
                define(o, "data", data);
                define(o, "target", d.js_obj.clone());
                define(o, "currentTarget", d.js_obj.clone());
                define(o, "srcElement", d.js_obj.clone());
                define(o, "origin", Value::string(""));
                define(o, "lastEventId", Value::string(""));
                define(o, "ports", it.array_from(ports));
                define(o, "defaultPrevented", Value::Bool(false));
                let prevent = it.native("preventDefault", 0, |it, this, _| {
                    let _ = it.set_member(this, "defaultPrevented", Value::Bool(true));
                    Ok(Value::Undefined)
                });
                define(o, "preventDefault", prevent);
                define(
                    o,
                    "stopPropagation",
                    it.native("stopPropagation", 0, |_, _, _| Ok(Value::Undefined)),
                );
                define(
                    o,
                    "stopImmediatePropagation",
                    it.native("stopImmediatePropagation", 0, |_, _, _| Ok(Value::Undefined)),
                );
            }
            ("message", ev)
        }
        WorkerEvent::Error { message, filename, lineno } => {
            let ev = it.object();
            if let Some(o) = ev.as_object() {
                define(o, "type", Value::string("error"));
                define(o, "message", Value::string(message.clone()));
                define(o, "filename", Value::string(filename.clone()));
                define(o, "lineno", Value::Number(*lineno as f64));
                define(o, "colno", Value::Number(0.0));
                define(o, "error", it.make_error("Error", message));
                define(o, "target", d.js_obj.clone());
                define(o, "currentTarget", d.js_obj.clone());
                define(o, "srcElement", d.js_obj.clone());
                define(o, "cancelable", Value::Bool(true));
                define(o, "defaultPrevented", Value::Bool(false));
                let prevent = it.native("preventDefault", 0, |it, this, _| {
                    let _ = it.set_member(this, "defaultPrevented", Value::Bool(true));
                    Ok(Value::Undefined)
                });
                define(o, "preventDefault", prevent);
                define(
                    o,
                    "stopPropagation",
                    it.native("stopPropagation", 0, |_, _, _| Ok(Value::Undefined)),
                );
                define(
                    o,
                    "stopImmediatePropagation",
                    it.native("stopImmediatePropagation", 0, |_, _, _| Ok(Value::Undefined)),
                );
            }
            ("error", ev)
        }
    };
    let mut handled = false;
    let prop = format!("on{kind}");
    let handler = it
        .get_member(d.js_obj.clone(), &prop)
        .unwrap_or(Value::Null);
    if handler.is_callable() {
        handled = true;
        if let Err(e) = it.call_value(&handler, d.js_obj.clone(), vec![event_val.clone()]) {
            it.host.log("error", &format!("Uncaught {e}"));
        }
    }
    let listeners = d.listeners.borrow().clone();
    for (typ, f) in listeners {
        if typ == kind {
            handled = true;
            if let Err(e) = it.call_value(&f, d.js_obj.clone(), vec![event_val.clone()]) {
                it.host.log("error", &format!("Uncaught {e}"));
            }
        }
    }
    handled
}
