//! Dedicated Web Workers: a separate OS thread with its own JS interpreter
//! and global scope, structured-clone message channels, and lifecycle events.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use veyra_common::util::parse_data_url;
use veyra_common::{Url, USER_AGENT};
use veyra_js::typed::{self, TaKind};
use veyra_js::value::{array_values, define, new_object, own_key_values, strict_eq, ObjKind};
use veyra_js::{FetchResponse, Host, Interp, JsError, ObjRef, Value};
use veyra_net::{CacheMode, Client, Credentials, RedirectMode, Request, ResourceType};

use crate::state::DomState;

const WORKER_PRELUDE_JS: &str = include_str!("worker_prelude.js");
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
    Ref(u32),
}

fn clone_error(msg: impl Into<String>) -> String {
    msg.into()
}

struct EncodeCtx {
    next_id: u32,
    memo: HashMap<usize, u32>,
    depth: usize,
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
    let mut ctx = EncodeCtx { next_id: 1, memo: HashMap::new(), depth: 0 };
    encode_value(it, v, &mut ctx)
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
                    ObjKind::ArrayBuffer(bytes) => Enc::ArrayBuffer(bytes.borrow().clone()),
                    ObjKind::TypedArray(view) => {
                        let kind = TaKind::ALL
                            .iter()
                            .position(|k| *k == view.kind)
                            .unwrap_or(1) as u8;
                        Enc::TypedArray(kind, view.byte_vec())
                    }
                    ObjKind::DataView(view) => Enc::DataView(view.byte_vec()),
                    ObjKind::Ordinary | ObjKind::Arguments => Enc::Ordinary,
                }
            };
            match enc {
                Enc::Function => Err(clone_error("function could not be cloned")),
                Enc::Promise => Err(clone_error("Promise object could not be cloned")),
                Enc::Generator => Err(clone_error("generator could not be cloned")),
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
    depth: usize,
}

pub fn value_from_wire(it: &mut Interp, wire: &WireValue) -> Result<Value, JsError> {
    let mut ctx = DecodeCtx { memo: HashMap::new(), depth: 0 };
    decode_value(it, wire, &mut ctx)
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
    Message(WireValue),
    Stop,
}

enum WorkerEvent {
    Message(WireValue),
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
    next_id: u64,
    workers: BTreeMap<u64, WorkerEntry>,
}

impl Default for WorkerRegistry {
    fn default() -> Self {
        WorkerRegistry { next_id: 0, workers: BTreeMap::new() }
    }
}

impl WorkerRegistry {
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

    fn post(&mut self, id: u64, msg: WireValue) {
        if let Some(entry) = self.workers.get_mut(&id) {
            if let Some(tx) = &entry.sender {
                let _ = tx.send(WorkerCommand::Message(msg));
            }
        }
    }

    fn terminate(&mut self, id: u64) {
        if let Some(entry) = self.workers.remove(&id) {
            terminate_entry(entry);
        }
    }

    fn contains(&self, id: u64) -> bool {
        self.workers.contains_key(&id)
    }

    fn next_worker_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn terminate_all(&mut self) {
        let entries: Vec<WorkerEntry> = std::mem::take(&mut self.workers).into_values().collect();
        for entry in entries {
            terminate_entry(entry);
        }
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
    script_url: String,
    fetch_base: String,
    doc_base: String,
    is_module: bool,
    preloaded: Option<Vec<u8>>,
}

struct WorkerHost {
    client: Arc<Client>,
    base: String,
    origin: String,
    start: Instant,
    seed: u64,
    logs: Vec<String>,
    preloaded_url: Option<String>,
    preloaded: Option<Vec<u8>>,
}

impl Host for WorkerHost {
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
        _mode: &str,
        credentials: &str,
    ) -> Result<FetchResponse, String> {
        let target = resolve_against(&self.base, url);
        let parsed = Url::parse(&target)
            .ok_or_else(|| format!("{}: invalid URL {url}", method.to_uppercase()))?;
        if parsed.scheme == "data" {
            let d = parse_data_url(&target).ok_or_else(|| format!("Failed to fetch: bad data URL"))?;
            let body = String::from_utf8_lossy(&d.bytes).to_string();
            return Ok(FetchResponse {
                status: 200,
                url: target,
                headers: vec![("content-type".into(), d.mime)],
                body,
                bytes: Rc::new(d.bytes),
                redirected: false,
                response_type: "basic".into(),
            });
        }
        if parsed.scheme == "file" {
            let bytes = read_file_url(&parsed)?;
            let body = String::from_utf8_lossy(&bytes).to_string();
            return Ok(FetchResponse {
                status: 200,
                url: target,
                headers: Vec::new(),
                body,
                bytes: Rc::new(bytes),
                redirected: false,
                response_type: "basic".into(),
            });
        }
        if parsed.scheme == "blob" {
            if self.preloaded_url.as_deref() == Some(target.as_str()) {
                if let Some(bytes) = &self.preloaded {
                    let body = String::from_utf8_lossy(bytes).to_string();
                    return Ok(FetchResponse {
                        status: 200,
                        url: target,
                        headers: Vec::new(),
                        body,
                        bytes: Rc::new(bytes.clone()),
                        redirected: false,
                        response_type: "basic".into(),
                    });
                }
            }
            return Err(format!("Failed to fetch: blob URL not available in worker: {target}"));
        }
        if parsed.scheme != "http" && parsed.scheme != "https" {
            return Err(format!("Failed to fetch: unsupported URL scheme '{}'", parsed.scheme));
        }
        let req = Request {
            url: target.clone(),
            method: method.to_ascii_uppercase(),
            headers: headers.to_vec(),
            body: body.map(|b| b.to_vec()),
            resource_type: ResourceType::Fetch,
            initiator: Some(self.origin.clone()),
            top_level: false,
            credentials: if credentials == "omit" {
                Credentials::Omit
            } else {
                Credentials::Include
            },
            cache_mode: CacheMode::Default,
            redirect: match redirect {
                "manual" => RedirectMode::Manual,
                "error" => RedirectMode::Error,
                _ => RedirectMode::Follow,
            },
        };
        let resp = self
            .client
            .fetch(req)
            .map_err(|e| format!("Failed to fetch: {e}"))?;
        let body = String::from_utf8_lossy(&resp.body).to_string();
        Ok(FetchResponse {
            status: resp.status,
            url: resp.url.to_string(),
            headers: resp.headers,
            body,
            bytes: Rc::new(resp.body),
            redirected: !resp.redirects.is_empty(),
            response_type: "basic".into(),
        })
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

fn resolve_against(base: &str, url: &str) -> String {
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
        "blob" => Err("blob: URL is not available inside the worker".into()),
        "file" => Ok((read_file_url(url)?, url.to_string())),
        "http" | "https" => {
            let resp = client
                .fetch(Request::get(url.to_string()).kind(ResourceType::Script))
                .map_err(|e| e.to_string())?;
            if resp.status >= 400 {
                return Err(format!("HTTP {}", resp.status));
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

pub fn install(it: &mut Interp, state: Rc<RefCell<DomState>>) {
    let proto_val = it.object();
    let proto = proto_val.as_object().unwrap().clone();

    let st = state.clone();
    define(
        &proto,
        "postMessage",
        it.native("postMessage", 1, move |it, this, args| {
            let id = worker_id_of(it, &this)?;
            let value = args.first().cloned().unwrap_or(Value::Undefined);
            let wire = wire_from_value(it, &value).map_err(|e| {
                JsError::type_error(format!(
                    "Failed to execute 'postMessage' on 'Worker': {e}"
                ))
            })?;
            let reg = st.borrow().workers.clone();
            reg.borrow_mut().post(id, wire);
            Ok(Value::Undefined)
        }),
    );

    let st = state.clone();
    define(
        &proto,
        "terminate",
        it.native("terminate", 0, move |it, this, _| {
            let id = worker_id_of(it, &this)?;
            let reg = st.borrow().workers.clone();
            reg.borrow_mut().terminate(id);
            Ok(Value::Undefined)
        }),
    );

    let st = state.clone();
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
                    let reg = st.borrow().workers.clone();
                    let listeners = reg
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

    let st = state.clone();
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
                let reg = st.borrow().workers.clone();
                let listeners = reg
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

    let st = state.clone();
    let ctor = it.native("Worker", 1, move |it, this, args| {
        construct_worker(it, &st, this, &args)
    });
    if let Some(c) = ctor.as_object() {
        define(c, "prototype", Value::Object(proto.clone()));
    }
    define(&proto, "constructor", ctor.clone());
    it.set_global("Worker", ctor);
}

fn construct_worker(
    it: &mut Interp,
    state: &Rc<RefCell<DomState>>,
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

    let (base, client) = {
        let s = state.borrow();
        let base = s.base.clone();
        let client = s
            .client
            .clone()
            .unwrap_or_else(|| Arc::new(Client::new().unwrap_or_default()));
        (base, client)
    };
    let base_str = base.to_string();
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
    let origin = origin_string(&base);

    let mut preloaded: Option<Vec<u8>> = None;
    let mut immediate_error: Option<String> = None;
    match parsed.scheme.as_str() {
        "http" | "https" => {
            if !base.same_origin(&parsed) {
                immediate_error = Some(format!(
                    "Failed to construct 'Worker': Script at '{}' cannot be accessed from origin '{}'.",
                    script_url, origin
                ));
            }
        }
        "data" => match parse_data_url(&script_url) {
            Some(d) => preloaded = Some(d.bytes),
            None => {
                immediate_error = Some(format!(
                    "Failed to load worker script: malformed data: URL '{script_url}'"
                ))
            }
        },
        "blob" => {
            let lookup = it.get_global("__veyraBlobBytes").filter(|f| f.is_callable());
            let bytes = match lookup {
                Some(f) => it
                    .call_value(&f, Value::Undefined, vec![Value::string(script_url.clone())])
                    .ok()
                    .and_then(|v| typed::view_of(&v).map(|view| view.byte_vec())),
                None => None,
            };
            match bytes {
                Some(b) => preloaded = Some(b),
                None => {
                    immediate_error = Some(format!(
                        "Failed to load worker script: revoked or unknown blob URL '{script_url}'"
                    ))
                }
            }
        }
        "file" => {}
        other => {
            immediate_error = Some(format!(
                "Failed to construct 'Worker': The URL provided ('{script_url}') has unsupported scheme '{other}'."
            ))
        }
    }

    let (reg_rc, id) = {
        let reg_rc = state.borrow().workers.clone();
        let id = reg_rc.borrow_mut().next_worker_id();
        (reg_rc, id)
    };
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
            client,
            script_url: script_url.clone(),
            fetch_base,
            doc_base: base_str.clone(),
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

    reg_rc.borrow_mut().workers.insert(id, entry);
    Ok(Value::Object(obj))
}

fn origin_string(url: &Url) -> String {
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

fn set_worker_global(it: &mut Interp, name: &str, value: Value) {
    it.set_global(name, value.clone());
    define(&it.global, name, value);
}

// ---------------------------------------------------------------------------
// Worker thread
// ---------------------------------------------------------------------------

fn worker_thread_main(
    start: WorkerStart,
    rx: Receiver<WorkerCommand>,
    tx: Sender<WorkerEvent>,
    stop: Arc<AtomicBool>,
    abort: Arc<AtomicBool>,
) {
    let loop_start = Instant::now();
    let host = WorkerHost {
        client: start.client.clone(),
        base: start.fetch_base.clone(),
        origin: origin_string(
            &Url::parse(&start.doc_base).unwrap_or_else(|| Url::parse("http://localhost/").unwrap()),
        ),
        start: loop_start,
        seed: 0x9e3779b97f4a7c15,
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
        let pm = it.native("postMessage", 1, move |it, _, args| {
            if closed_c.load(Ordering::SeqCst) || stop_c.load(Ordering::SeqCst) {
                return Ok(Value::Undefined);
            }
            let value = args.first().cloned().unwrap_or(Value::Undefined);
            let wire = wire_from_value(it, &value).map_err(|e| {
                JsError::type_error(format!(
                    "Failed to execute 'postMessage' on 'DedicatedWorkerGlobalScope': {e}"
                ))
            })?;
            let _ = tx_c.send(WorkerEvent::Message(wire));
            Ok(Value::Undefined)
        });
        set_worker_global(&mut it, "postMessage", pm);
    }
    {
        let closed_c = closed.clone();
        let close_fn = it.native("close", 0, move |_, _, _| {
            closed_c.store(true, Ordering::SeqCst);
            Ok(Value::Undefined)
        });
        set_worker_global(&mut it, "close", close_fn);
    }
    {
        let client = start.client.clone();
        let base = start.fetch_base.clone();
        let preloaded_url = start.script_url.clone();
        let preloaded = start.preloaded.clone();
        let is_module = start.is_module;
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
        set_worker_global(&mut it, "importScripts", import_fn);
    }

    let global_val = Value::Object(it.global.clone());
    set_worker_global(&mut it, "self", global_val);
    let href = start.script_url.clone();
    let loc_url = Url::parse(&href).unwrap_or_else(|| Url::parse("http://localhost/").unwrap());
    let loc = worker_location_value(&mut it, &loc_url, &href);
    set_worker_global(&mut it, "location", loc);
    let nav = worker_navigator_value(&mut it);
    set_worker_global(&mut it, "navigator", nav);
    set_worker_global(&mut it, "onmessage", Value::Null);
    set_worker_global(&mut it, "onerror", Value::Null);
    set_worker_global(&mut it, "onmessageerror", Value::Null);

    if let Err(e) = it.eval_script(WORKER_PRELUDE_JS) {
        send_worker_error(&mut it, &tx, &stop, &closed, &start.script_url, &e);
        return;
    }
    // Expose the JS listener helpers as bare globals too (and keep `self.*`).
    for name in ["addEventListener", "removeEventListener", "dispatchEvent"] {
        if let Ok(v) = it.get_member(Value::Object(it.global.clone()), name) {
            it.set_global(name, v);
        }
    }

    // Load and evaluate the worker script.
    let entry_url = start.script_url.clone();
    let result: Result<(), (String, String, u32)> = if start.is_module {
        let mut loader = WorkerModuleLoader::new(
            entry_url.clone(),
            start.preloaded.clone(),
            start.doc_base.clone(),
        );
        loader.load_root(&mut it, &start.client, &origin_string(&loc_url))
    } else {
        match load_url_bytes_parse(&start.client, &entry_url, start.preloaded.as_deref()) {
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

    // Event loop: messages, timers, microtasks.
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
        thread::sleep(Duration::from_millis(1));
    }
}

fn load_url_bytes_parse(
    client: &Client,
    entry_url: &str,
    preloaded: Option<&[u8]>,
) -> Result<(Vec<u8>, String), String> {
    if let Some(bytes) = preloaded {
        return Ok((bytes.to_vec(), entry_url.to_string()));
    }
    let url = Url::parse(entry_url).ok_or_else(|| format!("invalid URL '{entry_url}'"))?;
    load_url_bytes(client, &url, None, None)
}

fn deliver_worker_message(it: &mut Interp, wire: &WireValue) -> Result<(), JsError> {
    let data = value_from_wire(it, wire)?;
    let ev = it.object();
    if let Some(o) = ev.as_object() {
        define(o, "type", Value::string("message"));
        define(o, "data", data);
        define(o, "target", Value::Object(it.global.clone()));
        define(o, "currentTarget", Value::Object(it.global.clone()));
        define(o, "srcElement", Value::Object(it.global.clone()));
        define(o, "origin", Value::string(""));
        define(o, "lastEventId", Value::string(""));
        define(o, "ports", it.array_from(Vec::new()));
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

// ---------------------------------------------------------------------------
// Module worker loader
// ---------------------------------------------------------------------------

type ModuleErr = (String, String, u32);

struct WorkerModuleLoader {
    root_key: String,
    root_source: Option<Vec<u8>>,
    root_used: bool,
    doc_base: String,
    cache: HashMap<String, HashMap<String, Value>>,
    namespaces: HashMap<String, ObjRef>,
    stack: Vec<String>,
    count: usize,
}

impl WorkerModuleLoader {
    fn new(root_key: String, root_source: Option<Vec<u8>>, doc_base: String) -> Self {
        WorkerModuleLoader {
            root_key,
            root_source,
            root_used: false,
            doc_base,
            cache: HashMap::new(),
            namespaces: HashMap::new(),
            stack: Vec::new(),
            count: 0,
        }
    }

    fn load_root(
        &mut self,
        it: &mut Interp,
        client: &Client,
        origin: &str,
    ) -> Result<(), ModuleErr> {
        let key = self.root_key.clone();
        self.load(it, client, origin, &key).map(|_| ())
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
                load_url_bytes(client, &url, None, None)
                    .map_err(|e| (format!("Failed to load module script '{key}': {e}"), key.to_string(), 0))?
                    .0
            }
        } else {
            let url = Url::parse(key)
                .ok_or_else(|| (format!("module {key}: bad URL"), key.to_string(), 0))?;
            load_url_bytes(client, &url, Some(key), None)
                .map_err(|e| (format!("Failed to load module script '{key}': {e}"), key.to_string(), 0))?
                .0
        };
        let _ = origin;
        Ok(String::from_utf8_lossy(&bytes).to_string())
    }

    fn load(
        &mut self,
        it: &mut Interp,
        client: &Client,
        origin: &str,
        key: &str,
    ) -> Result<HashMap<String, Value>, ModuleErr> {
        if let Some(ns) = self.cache.get(key) {
            return Ok(ns.clone());
        }
        if self.stack.iter().any(|s| s == key) {
            return Ok(HashMap::new());
        }
        if self.count > 250 {
            return Err(("module graph exceeded 250 modules".into(), key.to_string(), 0));
        }
        self.count += 1;
        self.stack.push(key.to_string());
        let res = self.load_inner(it, client, origin, key);
        self.stack.pop();
        res
    }

    fn load_inner(
        &mut self,
        it: &mut Interp,
        client: &Client,
        origin: &str,
        key: &str,
    ) -> Result<HashMap<String, Value>, ModuleErr> {
        let source = self.source_for(client, key, origin)?;
        it.note_source(key, &source);
        let module = veyra_js::parser::parse_module(&source)
            .map_err(|e| (format!("SyntaxError: {}", e.message), key.to_string(), e.line))?;
        let live_namespace = it.object();
        let live_obj = live_namespace.as_object().unwrap().clone();
        self.namespaces.insert(key.to_string(), live_obj.clone());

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
        specs.sort();
        specs.dedup();
        let mut deps: HashMap<String, HashMap<String, Value>> = HashMap::new();
        let mut resolved_map: HashMap<String, String> = HashMap::new();
        for spec in specs {
            let resolved = self
                .resolve_spec(&spec, key)
                .map_err(|m| (m, key.to_string(), 0))?;
            let child = self.load(it, client, origin, &resolved)?;
            resolved_map.insert(spec.clone(), resolved);
            deps.insert(spec, child);
        }

        let mut imports: HashMap<String, Value> = HashMap::new();
        for binding in &module.imports {
            let ns = deps.get(&binding.source).cloned().unwrap_or_default();
            if let Some(name) = &binding.default {
                imports.insert(
                    name.clone(),
                    ns.get("default").cloned().unwrap_or(Value::Undefined),
                );
            }
            if let Some(name) = &binding.namespace {
                let live = resolved_map
                    .get(&binding.source)
                    .and_then(|r| self.namespaces.get(r))
                    .cloned();
                let value = match live {
                    Some(o) => Value::Object(o),
                    None => namespace_object(it, &ns),
                };
                imports.insert(name.clone(), value);
            }
            for (imported, local) in &binding.named {
                imports.insert(
                    local.clone(),
                    ns.get(imported).cloned().unwrap_or(Value::Undefined),
                );
            }
        }

        let exports = it
            .eval_module_into(&module, &imports, key, Some(&live_namespace))
            .map_err(|e| {
                let (msg, _, line) = js_error_info(it, &e, key);
                (msg, key.to_string(), line)
            })?;
        let mut namespace = exports;
        for (source, imported, exported) in &module.reexports {
            let ns = deps.get(source).cloned().unwrap_or_default();
            let value = if imported == "*" {
                namespace_object(it, &ns)
            } else {
                ns.get(imported).cloned().unwrap_or(Value::Undefined)
            };
            namespace.insert(exported.clone(), value);
        }
        for source in &module.export_all {
            if let Some(ns) = deps.get(source) {
                for (name, value) in ns {
                    if name != "default" {
                        namespace.entry(name.clone()).or_insert_with(|| value.clone());
                    }
                }
            }
        }
        for (name, value) in &namespace {
            define(&live_obj, name, value.clone());
        }
        define(&live_obj, "__esModule", Value::Bool(true));
        self.cache.insert(key.to_string(), namespace.clone());

        // Dynamic imports queued while the module evaluated.
        let pending = it.take_pending_imports();
        for (specifier, import_base, resolve, reject) in pending {
            let base_key = if import_base.is_empty() {
                key.to_string()
            } else {
                import_base.to_string()
            };
            let loaded = self
                .resolve_spec(&specifier, &base_key)
                .and_then(|resolved| {
                    self.load(it, client, origin, &resolved)
                        .map(|ns| (resolved, ns))
                        .map_err(|(m, _, _)| m)
                });
            match loaded {
                Ok((resolved, ns)) => {
                    let obj = self
                        .namespaces
                        .get(&resolved)
                        .cloned()
                        .map(Value::Object)
                        .unwrap_or_else(|| namespace_object(it, &ns));
                    let _ = it.call_value(&resolve, Value::Undefined, vec![obj]);
                }
                Err(message) => {
                    let err = it.make_error("TypeError", &message);
                    let _ = it.call_value(&reject, Value::Undefined, vec![err]);
                }
            }
        }
        Ok(namespace)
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
    any
}

fn deliver_one(it: &mut Interp, d: WorkerDelivery) -> bool {
    let (kind, event_val) = match &d.event {
        WorkerEvent::Message(wire) => {
            let data = match value_from_wire(it, wire) {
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
                define(o, "ports", it.array_from(Vec::new()));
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
