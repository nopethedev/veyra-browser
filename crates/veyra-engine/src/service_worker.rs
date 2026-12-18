//! ServiceWorker registration, lifecycle, fetch interception, messaging and
//! Cache Storage for one browser session.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, Weak};
use std::thread;
use std::time::{Duration, Instant};

use veyra_common::json::{parse as json_parse, Json};
use veyra_common::Url;
use veyra_js::{FetchResponse, Interp, JsError, ObjRef, Value};
use veyra_net::{CacheMode, Client, Credentials, Request, ResourceType, Response};

use crate::blob_urls::BlobUrls;
use crate::page::origin_of;
use crate::worker::{
    decode_wire, encode_for_hub, install_worker_common_natives, origin_string, resolve_against,
    set_worker_global, sync_worker_globals, PortHub, WireMessage, WorkerHost,
};

const WORKER_PRELUDE_JS: &str = concat!(
    include_str!("worker_prelude.js"),
    "\n",
    include_str!("ports.js"),
    "\n",
    include_str!("service_workers.js")
);
const SERVICE_PRELUDE_JS: &str = include_str!("service_workers.js");

// ---------------------------------------------------------------------------
// Public request / response types
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct SwFetchRequest {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub mode: String,
    pub destination: String,
    pub redirect: String,
    pub credentials: String,
    pub client_id: u64,
    pub client_url: String,
    pub referrer: String,
    pub preload_token: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct SwResponse {
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub url: String,
    pub response_type: String,
    pub redirected: bool,
}

impl SwResponse {
    pub fn into_fetch_response(self) -> FetchResponse {
        FetchResponse {
            status: self.status,
            url: self.url,
            headers: self.headers,
            body: String::from_utf8_lossy(&self.body).to_string(),
            bytes: Rc::new(self.body),
            redirected: self.redirected,
            response_type: self.response_type,
        }
    }

    pub fn into_net_response(self, fallback: &Url) -> Response {
        let url = Url::parse(&self.url).unwrap_or_else(|| fallback.clone());
        Response {
            url,
            status: self.status,
            reason: self.status_text,
            headers: self.headers,
            body: self.body,
            from_cache: true,
            redirects: Vec::new(),
            elapsed_ms: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// Registry state
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct WorkerSlot {
    id: u64,
    owner: u64,
    script_url: String,
    state: String,
    bytes: Vec<u8>,
    sender: Sender<SwCommand>,
    stop: Arc<AtomicBool>,
    skip: bool,
}

impl WorkerSlot {
    fn terminate(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.sender.send(SwCommand::Stop);
    }
}

#[derive(Clone, Debug)]
pub struct SwWorkerInfo {
    pub id: u64,
    pub script_url: String,
    pub state: String,
}

#[derive(Clone, Debug)]
struct PeriodicTag {
    tag: String,
    min_interval: f64,
}

struct Registration {
    origin: String,
    scope: String,
    script_url: String,
    active: Option<WorkerSlot>,
    waiting: Option<WorkerSlot>,
    installing: Option<WorkerSlot>,
    nav_preload_enabled: bool,
    nav_preload_header: String,
    sync_tags: Vec<String>,
    sync_inflight: Vec<String>,
    periodic_tags: Vec<PeriodicTag>,
    periodic_inflight: Vec<String>,
}

struct PreloadSlot {
    ready: bool,
    result: Option<Result<SwResponse, String>>,
}

struct ClientState {
    origin: String,
    url: String,
    owner: u64,
    controlled_by: Option<u64>,
    events: VecDeque<SwPageEvent>,
}

pub enum SwPageEvent {
    Message(WireMessage),
    ControllerChange,
    UpdateFound(String),
}

enum SwCommand {
    Activate,
    Fetch {
        request: SwFetchRequest,
        reply: Sender<Option<Result<SwResponse, String>>>,
    },
    Message {
        wire: WireMessage,
        source_client: u64,
    },
    Sync {
        tag: String,
    },
    PeriodicSync {
        tag: String,
    },
    Stop,
}

#[derive(Clone, Debug)]
struct CacheEntry {
    url: String,
    method: String,
    request_headers: Vec<(String, String)>,
    status: u16,
    status_text: String,
    response_headers: Vec<(String, String)>,
    body: Vec<u8>,
    response_url: String,
    response_type: String,
    redirected: bool,
    vary_names: Vec<String>,
}

struct SwInner {
    next_worker: u64,
    next_client: u64,
    next_preload: u64,
    registrations: HashMap<(String, String), Registration>,
    worker_reg: HashMap<u64, (String, String)>,
    clients: HashMap<u64, ClientState>,
    caches: HashMap<(String, String), Vec<CacheEntry>>,
    cache_order: HashMap<String, Vec<String>>,
    preloads: HashMap<u64, Arc<Mutex<PreloadSlot>>>,
    permissions: HashMap<(String, String), String>,
}

pub struct ServiceWorkerRegistry {
    hub: Arc<PortHub>,
    inner: Mutex<SwInner>,
}

impl Drop for ServiceWorkerRegistry {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.inner.lock() {
            for reg in inner.registrations.values_mut() {
                for slot in [reg.installing.take(), reg.waiting.take(), reg.active.take()]
                    .into_iter()
                    .flatten()
                {
                    slot.terminate();
                }
            }
        }
    }
}

fn json_obj(pairs: Vec<(&str, Json)>) -> Json {
    Json::Obj(
        pairs
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn json_stringify(j: &Json) -> String {
    // Compact serializer (the shared writer pretty-prints, which is also
    // valid JSON but bigger for cache bodies).
    fn write(j: &Json, out: &mut String) {
        match j {
            Json::Null => out.push_str("null"),
            Json::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            Json::Num(n) => {
                if n.fract() == 0.0 && n.abs() < 9e15 {
                    out.push_str(&format!("{}", *n as i64));
                } else {
                    out.push_str(&veyra_common::json::format_number(*n));
                }
            }
            Json::Str(s) => out.push_str(&veyra_common::json::quote(s)),
            Json::Arr(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(item, out);
                }
                out.push(']');
            }
            Json::Obj(entries) => {
                out.push('{');
                for (i, (k, v)) in entries.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&veyra_common::json::quote(k));
                    out.push(':');
                    write(v, out);
                }
                out.push('}');
            }
        }
    }
    let mut out = String::new();
    write(j, &mut out);
    out
}

fn json_headers(pairs: &[(String, String)]) -> Json {
    Json::Arr(
        pairs
            .iter()
            .map(|(k, v)| Json::Arr(vec![Json::string(k.clone()), Json::string(v.clone())]))
            .collect(),
    )
}

fn json_bytes(bytes: &[u8]) -> Json {
    Json::Arr(bytes.iter().map(|b| Json::Num(*b as f64)).collect())
}

fn ok_json() -> String {
    json_stringify(&json_obj(vec![("ok", Json::Bool(true))]))
}

fn error_json(name: &str, message: &str) -> String {
    json_stringify(&json_obj(vec![
        ("ok", Json::Bool(false)),
        ("name", Json::string(name)),
        ("message", Json::string(message)),
    ]))
}

fn registration_key(inner: &SwInner, scope: &str) -> Option<(String, String)> {
    inner
        .registrations
        .iter()
        .find(|(_, r)| r.scope == scope)
        .map(|(k, _)| k.clone())
}

fn parse_headers(j: Option<&Json>) -> Vec<(String, String)> {
    j.and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|p| {
                    let a = p.as_array()?;
                    Some((
                        a.first()?.as_str()?.to_string(),
                        a.get(1)?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn parse_bytes(j: Option<&Json>) -> Vec<u8> {
    j.and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_f64().map(|n| n as u8))
                .collect()
        })
        .unwrap_or_default()
}

fn header_value(headers: &[(String, String)], name: &str) -> String {
    let mut values = Vec::new();
    for (k, v) in headers {
        if k.eq_ignore_ascii_case(name) {
            values.push(v.as_str());
        }
    }
    values.join(", ")
}

fn strip_fragment(url: &str) -> String {
    url.split('#').next().unwrap_or(url).to_string()
}

fn normalize_match_url(url: &str, ignore_search: bool) -> String {
    let mut s = strip_fragment(url);
    if ignore_search {
        if let Some(i) = s.find('?') {
            s.truncate(i);
        }
    }
    s
}

fn vary_names(headers: &[(String, String)]) -> Vec<String> {
    let mut names = Vec::new();
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("vary") {
            for part in v.split(',') {
                let name = part.trim().to_ascii_lowercase();
                if !name.is_empty() && !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    names
}

fn scope_matches(scope: &str, url: &str) -> bool {
    let (Some(scope_u), Some(url_u)) = (Url::parse(scope), Url::parse(url)) else {
        return false;
    };
    if origin_of(scope) != origin_of(url) {
        return false;
    }
    url_u.path.starts_with(&scope_u.path)
}

fn worker_info(slot: &WorkerSlot) -> SwWorkerInfo {
    SwWorkerInfo {
        id: slot.id,
        script_url: slot.script_url.clone(),
        state: slot.state.clone(),
    }
}

fn worker_info_json(info: &SwWorkerInfo) -> Json {
    json_obj(vec![
        ("id", Json::Num(info.id as f64)),
        ("scriptURL", Json::string(info.script_url.clone())),
        ("state", Json::string(info.state.clone())),
    ])
}

fn slot_json(slot: &Option<WorkerSlot>) -> Json {
    match slot {
        Some(slot) => worker_info_json(&worker_info(slot)),
        None => Json::Null,
    }
}

fn registration_json(reg: &Registration) -> Json {
    json_obj(vec![
        ("scope", Json::string(reg.scope.clone())),
        ("scriptURL", Json::string(reg.script_url.clone())),
        ("installing", slot_json(&reg.installing)),
        ("waiting", slot_json(&reg.waiting)),
        ("active", slot_json(&reg.active)),
        ("periodicSync", Json::Arr(reg.periodic_tags.iter().map(|p| json_obj(vec![
            ("tag", Json::string(p.tag.clone())),
            ("minInterval", Json::Num(p.min_interval)),
        ])).collect())),
    ])
}

impl SwInner {
    fn cache_entries_mut(&mut self, origin: &str, name: &str) -> &mut Vec<CacheEntry> {
        let key = (origin.to_string(), name.to_string());
        if !self.caches.contains_key(&key) {
            self.caches.insert(key.clone(), Vec::new());
            let order = self.cache_order.entry(origin.to_string()).or_default();
            if !order.iter().any(|n| n == name) {
                order.push(name.to_string());
            }
        }
        self.caches.get_mut(&key).unwrap()
    }
}

/// Port hub shared by standalone pages created from the default options.
pub fn default_hub() -> Arc<PortHub> {
    static HUB: std::sync::OnceLock<Arc<PortHub>> = std::sync::OnceLock::new();
    HUB.get_or_init(|| Arc::new(PortHub::default())).clone()
}

/// Session registry shared by standalone pages created from default options.
pub fn default_registry() -> Arc<ServiceWorkerRegistry> {
    static REG: std::sync::OnceLock<Arc<ServiceWorkerRegistry>> = std::sync::OnceLock::new();
    REG.get_or_init(|| Arc::new(ServiceWorkerRegistry::new(default_hub()))).clone()
}

impl ServiceWorkerRegistry {
    pub fn new(hub: Arc<PortHub>) -> Self {
        ServiceWorkerRegistry {
            hub,
            inner: Mutex::new(SwInner {
                next_worker: 0,
                next_client: 0,
                next_preload: 0,
                registrations: HashMap::new(),
                worker_reg: HashMap::new(),
                clients: HashMap::new(),
                caches: HashMap::new(),
                cache_order: HashMap::new(),
                preloads: HashMap::new(),
                permissions: HashMap::new(),
            }),
        }
    }

    pub fn hub(&self) -> Arc<PortHub> {
        self.hub.clone()
    }

    // ---- Client registration ------------------------------------------------

    pub fn register_client(&self, origin: &str, url: &str, owner: u64) -> u64 {
        let mut inner = self.inner.lock().unwrap();
        inner.next_client += 1;
        let id = inner.next_client;
        let controller = inner
            .registrations
            .values()
            .filter(|r| r.origin == origin && r.active.is_some() && scope_matches(&r.scope, url))
            .max_by_key(|r| r.scope.len())
            .and_then(|r| r.active.as_ref().map(|a| a.id));
        inner.clients.insert(
            id,
            ClientState {
                origin: origin.to_string(),
                url: url.to_string(),
                owner,
                controlled_by: controller,
                events: VecDeque::new(),
            },
        );
        id
    }

    pub fn close_client(&self, client_id: u64) {
        if client_id == 0 {
            return;
        }
        let mut inner = self.inner.lock().unwrap();
        inner.clients.remove(&client_id);
        let to_promote: Vec<(String, String)> = inner
            .registrations
            .iter()
            .filter(|(_, reg)| {
                let Some(active) = reg.active.as_ref() else { return false };
                if reg.waiting.is_none() {
                    return false;
                }
                !inner
                    .clients
                    .values()
                    .any(|c| c.controlled_by == Some(active.id))
            })
            .map(|(k, _)| k.clone())
            .collect();
        for key in to_promote {
            self.promote_waiting_locked(&mut inner, &key);
        }
    }

    fn promote_waiting_locked(&self, inner: &mut SwInner, key: &(String, String)) -> bool {
        let Some(reg) = inner.registrations.get_mut(key) else { return false };
        let Some(mut slot) = reg.waiting.take() else { return false };
        if let Some(old) = reg.active.take() {
            old.terminate();
            inner.worker_reg.remove(&old.id);
        }
        reg.sync_inflight.clear();
        reg.periodic_inflight.clear();
        slot.state = "activating".into();
        let sender = slot.sender.clone();
        reg.active = Some(slot);
        let _ = sender.send(SwCommand::Activate);
        true
    }

    // ---- Registration -------------------------------------------------------

    fn validate_inputs(
        page_url: &str,
        script_input: &str,
        scope_input: Option<&str>,
    ) -> Result<(String, String, String, String), (String, String)> {
        let base = Url::parse(page_url).ok_or_else(|| {
            ("TypeError".to_string(), "Failed to register a ServiceWorker: Invalid document URL.".to_string())
        })?;
        let origin = origin_of(page_url);
        let script_url = resolve_against(page_url, script_input);
        let parsed = Url::parse(&script_url).ok_or_else(|| {
            ("TypeError".to_string(), format!("Failed to register a ServiceWorker: Invalid script URL '{script_input}'."))
        })?;
        if parsed.scheme != "http" && parsed.scheme != "https" {
            return Err((
                "TypeError".to_string(),
                format!("Failed to register a ServiceWorker: The URL protocol of the script ('{script_url}') is not supported."),
            ));
        }
        if origin_of(&script_url) != origin {
            return Err((
                "SecurityError".to_string(),
                format!("Failed to register a ServiceWorker: The origin of the provided scriptURL ('{}') does not match the current origin ('{}').", origin_of(&script_url), origin),
            ));
        }
        let mut script_url = script_url;
        if let Some(i) = script_url.find('#') {
            script_url.truncate(i);
        }
        // Default scope: the script's directory.
        let script_dir = {
            let clean = script_url.split('?').next().unwrap_or(&script_url);
            let cut = clean.rfind('/').map(|i| i + 1).unwrap_or(clean.len());
            clean[..cut].to_string()
        };
        let scope_url = match scope_input {
            Some(raw) => {
                let resolved = base.resolve(raw).to_string();
                let sp = Url::parse(&resolved).ok_or_else(|| {
                    ("TypeError".to_string(), format!("Failed to register a ServiceWorker: Invalid scope URL '{raw}'."))
                })?;
                if sp.scheme != "http" && sp.scheme != "https" {
                    return Err((
                        "TypeError".to_string(),
                        format!("Failed to register a ServiceWorker: The URL protocol of the scope ('{resolved}') is not supported."),
                    ));
                }
                if origin_of(&resolved) != origin {
                    return Err((
                        "SecurityError".to_string(),
                        format!("Failed to register a ServiceWorker: The origin of the provided scope ('{}') does not match the current origin ('{}').", origin_of(&resolved), origin),
                    ));
                }
                let mut s = resolved;
                if let Some(i) = s.find('#') {
                    s.truncate(i);
                }
                if let Some(i) = s.find('?') {
                    s.truncate(i);
                }
                s
            }
            None => script_dir.clone(),
        };
        let scope_path = Url::parse(&scope_url).map(|u| u.path).unwrap_or_default();
        let script_dir_path = Url::parse(&script_dir).map(|u| u.path).unwrap_or_default();
        if !scope_path.starts_with(&script_dir_path) {
            return Err((
                "SecurityError".to_string(),
                format!(
                    "Failed to register a ServiceWorker for scope ('{scope_url}') with script ('{script_url}'): The path of the provided scope ('{scope_path}') is not under the max scope allowed ('{script_dir_path}'). Adjust the scope, move the Service Worker script, or use the Service-Worker-Allowed HTTP header to allow the scope."
                ),
            ));
        }
        Ok((origin, script_url, scope_url, scope_path))
    }

    fn fetch_script(
        client: &Client,
        origin: &str,
        script_url: &str,
    ) -> Result<Vec<u8>, String> {
        let mut req = Request::get(script_url.to_string())
            .kind(ResourceType::Script)
            .initiator(origin)
            .cache_mode(CacheMode::Reload);
        req = req.header("Service-Worker", "script");
        let resp = client
            .fetch(req)
            .map_err(|e| format!("Failed to fetch the script '{script_url}': {e}"))?;
        if resp.status >= 400 {
            return Err(format!(
                "A bad HTTP response code ({}) was received when fetching the script '{}'.",
                resp.status, script_url
            ));
        }
        Ok(resp.body)
    }

    fn spawn_worker_locked(
        self: &Arc<Self>,
        inner: &mut SwInner,
        key: (String, String),
        script_url: String,
        bytes: Vec<u8>,
        scope: String,
        origin: String,
        client: Arc<Client>,
        blobs: Arc<BlobUrls>,
    ) -> WorkerSlot {
        inner.next_worker += 1;
        let worker_id = inner.next_worker;
        let owner = self.hub.alloc_owner();
        let (tx, rx) = channel::<SwCommand>();
        let stop = Arc::new(AtomicBool::new(false));
        let abort = Arc::new(AtomicBool::new(false));
        let start = SwThreadStart {
            worker_id,
            owner,
            scope: scope.clone(),
            script_url: script_url.clone(),
            origin: origin.clone(),
            bytes: bytes.clone(),
            client: client.clone(),
            blobs: blobs.clone(),
            hub: self.hub.clone(),
            stop: stop.clone(),
            abort: abort.clone(),
        };
        let weak = Arc::downgrade(self);
        let builder = thread::Builder::new().name(format!("veyra-sw-{worker_id}"));
        let handle = builder.spawn(move || {
            sw_thread_main(start, rx, weak);
        });
        if let Err(e) = handle {
            let _ = e;
        }
        let slot = WorkerSlot {
            id: worker_id,
            owner,
            script_url: script_url.clone(),
            state: "installing".into(),
            bytes: bytes.clone(),
            sender: tx,
            stop,
            skip: false,
        };
        inner.worker_reg.insert(worker_id, key.clone());
        if let Some(reg) = inner.registrations.get_mut(&key) {
            if let Some(old) = reg.installing.take() {
                old.terminate();
                inner.worker_reg.remove(&old.id);
            }
            reg.installing = Some(slot.clone());
            reg.script_url = script_url;
        }
        let update_scope = inner.registrations.get(&key).map(|r| r.scope.clone());
        if let Some(scope) = update_scope {
            for client in inner.clients.values_mut() {
                if client.origin == origin {
                    client.events.push_back(SwPageEvent::UpdateFound(scope.clone()));
                }
            }
        }
        slot
    }

    pub fn register(
        self: &Arc<Self>,
        page_url: &str,
        script_input: &str,
        scope_input: Option<&str>,
        client: Arc<Client>,
        blobs: Arc<BlobUrls>,
    ) -> String {
        let result = (|| -> Result<String, (String, String)> {
            let (origin, script_url, scope_url, scope_path) =
                Self::validate_inputs(page_url, script_input, scope_input)?;
            let bytes = Self::fetch_script(&client, &origin, &script_url)
                .map_err(|e| ("TypeError".to_string(), e))?;
            let key = (origin.clone(), scope_url.clone());
            let mut inner = self.inner.lock().unwrap();
            if let Some(reg) = inner.registrations.get(&key) {
                let active_same = reg
                    .active
                    .as_ref()
                    .map(|s| s.script_url == script_url && s.bytes == bytes)
                    .unwrap_or(false);
                let waiting_same = reg
                    .waiting
                    .as_ref()
                    .map(|s| s.script_url == script_url && s.bytes == bytes)
                    .unwrap_or(false);
                let installing_same = reg
                    .installing
                    .as_ref()
                    .map(|s| s.script_url == script_url && s.bytes == bytes)
                    .unwrap_or(false);
                if (active_same && reg.waiting.is_none() && reg.installing.is_none())
                    || waiting_same
                    || installing_same
                {
                    let mut info = registration_json(reg);
                    if let Json::Obj(entries) = &mut info {
                        entries.push(("ok".into(), Json::Bool(true)));
                    }
                    return Ok(json_stringify(&info));
                }
            }
            let _ = scope_path;
            inner.registrations.entry(key.clone()).or_insert_with(|| Registration {
                origin: origin.clone(),
                scope: scope_url.clone(),
                script_url: script_url.clone(),
                active: None,
                waiting: None,
                installing: None,
                nav_preload_enabled: false,
                nav_preload_header: "true".into(),
                sync_tags: Vec::new(),
                sync_inflight: Vec::new(),
                periodic_tags: Vec::new(),
                periodic_inflight: Vec::new(),
            });
            // A new script replaces any waiting/installing worker for this scope.
            if let Some(reg) = inner.registrations.get(&key) {
                if let Some(old) = reg.waiting.clone() {
                    old.terminate();
                    inner.worker_reg.remove(&old.id);
                }
            }
            if let Some(reg) = inner.registrations.get_mut(&key) {
                reg.waiting = None;
            }
            let slot = self.spawn_worker_locked(
                &mut inner,
                key.clone(),
                script_url,
                bytes,
                scope_url,
                origin,
                client,
                blobs,
            );
            let _ = slot;
            let info = inner
                .registrations
                .get(&key)
                .map(registration_json)
                .unwrap_or(Json::Null);
            let mut wrapper = info;
            if let Json::Obj(entries) = &mut wrapper {
                entries.push(("ok".into(), Json::Bool(true)));
            }
            Ok(json_stringify(&wrapper))
        })();
        match result {
            Ok(s) => s,
            Err((name, message)) => json_stringify(&json_obj(vec![
                ("ok", Json::Bool(false)),
                ("name", Json::string(name)),
                ("message", Json::string(message)),
            ])),
        }
    }

    pub fn update(
        self: &Arc<Self>,
        scope: &str,
        client: Arc<Client>,
        blobs: Arc<BlobUrls>,
    ) -> String {
        let result = (|| -> Result<String, (String, String)> {
            let (key, script_url, origin, scope_url) = {
                let inner = self.inner.lock().unwrap();
                let key = inner
                    .registrations
                    .iter()
                    .find(|(_, r)| r.scope == scope)
                    .map(|(k, _)| k.clone())
                    .ok_or_else(|| ("TypeError".to_string(), "Registration not found.".to_string()))?;
                let reg = inner.registrations.get(&key).unwrap();
                (key, reg.script_url.clone(), reg.origin.clone(), reg.scope.clone())
            };
            let script_bytes = Self::fetch_script(&client, &origin, &script_url)
                .map_err(|e| ("TypeError".to_string(), e))?;
            let mut inner = self.inner.lock().unwrap();
            let reg = inner.registrations.get(&key).unwrap();
            let active_same = reg
                .active
                .as_ref()
                .map(|s| s.script_url == script_url && s.bytes == script_bytes)
                .unwrap_or(false);
            let waiting_same = reg
                .waiting
                .as_ref()
                .map(|s| s.script_url == script_url && s.bytes == script_bytes)
                .unwrap_or(false);
            let installing_same = reg
                .installing
                .as_ref()
                .map(|s| s.script_url == script_url && s.bytes == script_bytes)
                .unwrap_or(false);
            let changed = !((active_same && reg.waiting.is_none() && reg.installing.is_none())
                || waiting_same
                || installing_same);
            if changed {
                if let Some(old) = reg.waiting.clone() {
                    old.terminate();
                    inner.worker_reg.remove(&old.id);
                }
                if let Some(reg) = inner.registrations.get_mut(&key) {
                    reg.waiting = None;
                }
                self.spawn_worker_locked(
                    &mut inner,
                    key.clone(),
                    script_url,
                    script_bytes,
                    scope_url,
                    origin,
                    client,
                    blobs,
                );
            }
            let mut info = registration_json(inner.registrations.get(&key).unwrap());
            if let Json::Obj(entries) = &mut info {
                entries.push(("ok".into(), Json::Bool(true)));
            }
            Ok(json_stringify(&info))
        })();
        match result {
            Ok(s) => s,
            Err((name, message)) => json_stringify(&json_obj(vec![
                ("ok", Json::Bool(false)),
                ("name", Json::string(name)),
                ("message", Json::string(message)),
            ])),
        }
    }

    pub fn unregister(&self, scope: &str) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let key = inner
            .registrations
            .iter()
            .find(|(_, r)| r.scope == scope)
            .map(|(k, _)| k.clone());
        let Some(key) = key else { return false };
        let Some(reg) = inner.registrations.remove(&key) else { return false };
        let mut removed_ids = Vec::new();
        for slot in [reg.installing, reg.waiting, reg.active].into_iter().flatten() {
            removed_ids.push(slot.id);
            slot.terminate();
            inner.worker_reg.remove(&slot.id);
        }
        let controlled: Vec<u64> = inner
            .clients
            .iter()
            .filter(|(_, c)| c.controlled_by.map(|id| removed_ids.contains(&id)).unwrap_or(false))
            .map(|(id, _)| *id)
            .collect();
        for cid in controlled {
            if let Some(client) = inner.clients.get_mut(&cid) {
                client.controlled_by = None;
                client.events.push_back(SwPageEvent::ControllerChange);
            }
        }
        true
    }

    pub fn registration_for_url(&self, page_url: &str) -> Option<String> {
        let origin = origin_of(page_url);
        let inner = self.inner.lock().unwrap();
        let mut matches: Vec<&Registration> = inner
            .registrations
            .values()
            .filter(|r| r.origin == origin && scope_matches(&r.scope, page_url))
            .collect();
        matches.sort_by_key(|r| std::cmp::Reverse(r.scope.len()));
        for reg in matches {
            if reg.active.is_some() || reg.waiting.is_some() || reg.installing.is_some() {
                return Some(json_stringify(&registration_json(reg)));
            }
        }
        None
    }

    pub fn registration_info(&self, scope: &str) -> Option<String> {
        let inner = self.inner.lock().unwrap();
        inner
            .registrations
            .values()
            .find(|r| r.scope == scope)
            .map(|r| json_stringify(&registration_json(r)))
    }

    pub fn all_registrations(&self, page_url: &str) -> String {
        let origin = origin_of(page_url);
        let inner = self.inner.lock().unwrap();
        let mut regs: Vec<&Registration> = inner
            .registrations
            .values()
            .filter(|r| r.origin == origin)
            .collect();
        regs.sort_by(|a, b| a.scope.cmp(&b.scope));
        let arr = Json::Arr(regs.iter().map(|r| registration_json(r)).collect());
        json_stringify(&arr)
    }

    pub fn active_registration_for_url(&self, page_url: &str) -> Option<String> {
        let origin = origin_of(page_url);
        let inner = self.inner.lock().unwrap();
        let mut matches: Vec<&Registration> = inner
            .registrations
            .values()
            .filter(|r| r.origin == origin && r.active.is_some() && scope_matches(&r.scope, page_url))
            .collect();
        matches.sort_by_key(|r| std::cmp::Reverse(r.scope.len()));
        matches.first().map(|r| json_stringify(&registration_json(r)))
    }

    pub fn has_controller(&self, client_id: u64) -> bool {
        let inner = self.inner.lock().unwrap();
        inner
            .clients
            .get(&client_id)
            .and_then(|c| c.controlled_by)
            .is_some()
    }

    pub fn controller_for_client(&self, client_id: u64) -> String {
        let inner = self.inner.lock().unwrap();
        let Some(client) = inner.clients.get(&client_id) else { return "null".into() };
        let Some(registry_id) = client.controlled_by else { return "null".into() };
        for reg in inner.registrations.values() {
            for slot in [reg.active.as_ref(), reg.waiting.as_ref(), reg.installing.as_ref()]
                .into_iter()
                .flatten()
            {
                if slot.id == registry_id {
                    return json_stringify(&worker_info_json(&worker_info(slot)));
                }
            }
        }
        "null".into()
    }

    // ---- Worker lifecycle hooks --------------------------------------------

    pub fn install_finished(&self, worker_id: u64) {
        let mut inner = self.inner.lock().unwrap();
        let Some(key) = inner.worker_reg.get(&worker_id).cloned() else { return };
        let mut removed_ids = Vec::new();
        {
            let Some(reg) = inner.registrations.get_mut(&key) else { return };
            if reg.installing.as_ref().map(|s| s.id) != Some(worker_id) {
                return;
            }
            let mut slot = reg.installing.take().unwrap();
            slot.state = "installed".into();
            if reg.active.is_none() || slot.skip {
                if let Some(old) = reg.active.take() {
                    removed_ids.push(old.id);
                    old.terminate();
                }
                slot.state = "activating".into();
                let sender = slot.sender.clone();
                reg.active = Some(slot);
                let _ = sender.send(SwCommand::Activate);
            } else {
                if let Some(old) = reg.waiting.take() {
                    removed_ids.push(old.id);
                    old.terminate();
                }
                reg.waiting = Some(slot);
            }
        }
        for id in removed_ids {
            inner.worker_reg.remove(&id);
        }
    }

    pub fn worker_failed(&self, worker_id: u64) {
        let mut inner = self.inner.lock().unwrap();
        let Some(key) = inner.worker_reg.remove(&worker_id) else { return };
        let mut promote = false;
        if let Some(reg) = inner.registrations.get_mut(&key) {
            if reg.installing.as_ref().map(|s| s.id) == Some(worker_id) {
                reg.installing = None;
            }
            if reg.waiting.as_ref().map(|s| s.id) == Some(worker_id) {
                reg.waiting = None;
            }
            if reg.active.as_ref().map(|s| s.id) == Some(worker_id) {
                reg.active = None;
                reg.sync_inflight.clear();
                reg.periodic_inflight.clear();
                promote = reg.waiting.is_some();
            }
        }
        if promote {
            self.promote_waiting_locked(&mut inner, &key);
        }
    }

    pub fn worker_activated(&self, worker_id: u64) {
        let mut inner = self.inner.lock().unwrap();
        let Some(key) = inner.worker_reg.get(&worker_id).cloned() else { return };
        let mut activated = false;
        if let Some(reg) = inner.registrations.get_mut(&key) {
            if let Some(active) = reg.active.as_mut() {
                if active.id == worker_id {
                    active.state = "activated".into();
                    activated = true;
                }
            }
        }
        if activated {
            Self::pump_sync_locked(&mut inner, &key);
            Self::pump_periodic_locked(&mut inner, &key);
        }
    }

    pub fn skip_waiting(&self, worker_id: u64) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let Some(key) = inner.worker_reg.get(&worker_id).cloned() else { return false };
        let Some(reg) = inner.registrations.get_mut(&key) else { return false };
        if let Some(inst) = reg.installing.as_mut() {
            if inst.id == worker_id {
                inst.skip = true;
                return true;
            }
        }
        if reg.waiting.as_ref().map(|s| s.id) == Some(worker_id) {
            return self.promote_waiting_locked(&mut inner, &key);
        }
        reg.active.as_ref().map(|s| s.id) == Some(worker_id)
    }

    pub fn claim(&self, worker_id: u64) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let Some(key) = inner.worker_reg.get(&worker_id).cloned() else { return false };
        let Some(reg) = inner.registrations.get(&key) else { return false };
        if reg.active.as_ref().map(|s| s.id) != Some(worker_id) {
            return false;
        }
        let origin = reg.origin.clone();
        let scope = reg.scope.clone();
        let info = worker_info(reg.active.as_ref().unwrap());
        let ids: Vec<u64> = inner
            .clients
            .iter()
            .filter(|(_, c)| {
                c.origin == origin && scope_matches(&scope, &c.url) && c.controlled_by != Some(worker_id)
            })
            .map(|(id, _)| *id)
            .collect();
        for cid in ids {
            if let Some(client) = inner.clients.get_mut(&cid) {
                client.controlled_by = Some(worker_id);
                client.events.push_back(SwPageEvent::ControllerChange);
            }
        }
        let _ = info;
        true
    }

    pub fn worker_info_by_id(&self, worker_id: u64) -> String {
        let inner = self.inner.lock().unwrap();
        let Some(key) = inner.worker_reg.get(&worker_id) else { return "null".into() };
        let Some(reg) = inner.registrations.get(key) else { return "null".into() };
        for slot in [reg.active.as_ref(), reg.waiting.as_ref(), reg.installing.as_ref()]
            .into_iter()
            .flatten()
        {
            if slot.id == worker_id {
                return json_stringify(&worker_info_json(&worker_info(slot)));
            }
        }
        "null".into()
    }

    pub fn self_registration(&self, worker_id: u64) -> String {
        let inner = self.inner.lock().unwrap();
        let Some(key) = inner.worker_reg.get(&worker_id) else { return "null".into() };
        inner
            .registrations
            .get(key)
            .map(|r| json_stringify(&registration_json(r)))
            .unwrap_or_else(|| "null".into())
    }

    // ---- Messaging ----------------------------------------------------------

    pub fn send_message_to_worker(&self, worker_id: u64, wire: WireMessage, source_client: u64) -> bool {
        let inner = self.inner.lock().unwrap();
        let Some(key) = inner.worker_reg.get(&worker_id) else { return false };
        let Some(reg) = inner.registrations.get(key) else { return false };
        for slot in [reg.active.as_ref(), reg.waiting.as_ref(), reg.installing.as_ref()]
            .into_iter()
            .flatten()
        {
            if slot.id == worker_id {
                return slot
                    .sender
                    .send(SwCommand::Message { wire, source_client })
                    .is_ok();
            }
        }
        false
    }

    pub fn worker_owner(&self, worker_id: u64) -> Option<u64> {
        let inner = self.inner.lock().unwrap();
        let key = inner.worker_reg.get(&worker_id)?;
        let reg = inner.registrations.get(key)?;
        for slot in [reg.active.as_ref(), reg.waiting.as_ref(), reg.installing.as_ref()]
            .into_iter()
            .flatten()
        {
            if slot.id == worker_id {
                return Some(slot.owner);
            }
        }
        None
    }

    pub fn client_owner(&self, client_id: u64) -> Option<(u64, String)> {
        let inner = self.inner.lock().unwrap();
        inner
            .clients
            .get(&client_id)
            .map(|c| (c.owner, c.url.clone()))
    }

    pub fn client_brief(&self, client_id: u64) -> Option<String> {
        let inner = self.inner.lock().unwrap();
        inner.clients.get(&client_id).map(|c| {
            json_stringify(&json_obj(vec![
                ("id", Json::Num(client_id as f64)),
                ("url", Json::string(c.url.clone())),
                ("type", Json::string("window")),
            ]))
        })
    }

    pub fn queue_client_message(&self, client_id: u64, wire: WireMessage) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if let Some(client) = inner.clients.get_mut(&client_id) {
            client.events.push_back(SwPageEvent::Message(wire));
            return true;
        }
        false
    }

    pub fn take_page_events(&self, client_id: u64) -> Vec<SwPageEvent> {
        let mut inner = self.inner.lock().unwrap();
        let Some(client) = inner.clients.get_mut(&client_id) else { return Vec::new() };
        client.events.drain(..).collect()
    }

    fn clients_for_worker(&self, worker_id: u64, include_uncontrolled: bool) -> Vec<(u64, String)> {
        let inner = self.inner.lock().unwrap();
        let Some(key) = inner.worker_reg.get(&worker_id) else { return Vec::new() };
        let Some(reg) = inner.registrations.get(key) else { return Vec::new() };
        inner
            .clients
            .iter()
            .filter(|(_, c)| {
                c.origin == reg.origin
                    && scope_matches(&reg.scope, &c.url)
                    && (c.controlled_by == Some(worker_id)
                        || (include_uncontrolled && c.controlled_by.is_none()))
            })
            .map(|(id, c)| (*id, c.url.clone()))
            .collect()
    }

    pub fn clients_match(&self, worker_id: u64, options_json: &str) -> String {
        let include = json_parse(options_json)
            .ok()
            .and_then(|j| j.get("includeUncontrolled").and_then(|v| v.as_bool()))
            .unwrap_or(false);
        let list = self.clients_for_worker(worker_id, include);
        let arr = Json::Arr(
            list.into_iter()
                .map(|(id, url)| {
                    json_obj(vec![
                        ("id", Json::Num(id as f64)),
                        ("url", Json::string(url)),
                        ("type", Json::string("window")),
                    ])
                })
                .collect(),
        );
        json_stringify(&arr)
    }

    pub fn clients_get(&self, worker_id: u64, id: u64) -> String {
        let list = self.clients_for_worker(worker_id, true);
        match list.into_iter().find(|(cid, _)| *cid == id) {
            Some((cid, url)) => json_stringify(&json_obj(vec![
                ("id", Json::Num(cid as f64)),
                ("url", Json::string(url)),
                ("type", Json::string("window")),
            ])),
            None => "null".into(),
        }
    }

    // ---- Navigation preload state ------------------------------------------

    fn nav_preload_set(&self, scope: &str, enabled: Option<bool>, header: Option<&str>) -> String {
        if let Some(h) = header {
            if h.contains('\r') || h.contains('\n') || h.contains('\0') {
                return error_json("TypeError", "Failed to execute 'setHeaderValue' on 'NavigationPreloadManager': Invalid header value.");
            }
        }
        let mut inner = self.inner.lock().unwrap();
        let Some(key) = registration_key(&inner, scope) else {
            return error_json("InvalidStateError", "Registration not found.");
        };
        let Some(reg) = inner.registrations.get_mut(&key) else {
            return error_json("InvalidStateError", "Registration not found.");
        };
        if let Some(v) = enabled {
            reg.nav_preload_enabled = v;
        }
        if let Some(h) = header {
            reg.nav_preload_header = h.to_string();
        }
        ok_json()
    }

    fn nav_preload_state(&self, scope: &str) -> String {
        let inner = self.inner.lock().unwrap();
        let Some(key) = registration_key(&inner, scope) else {
            return error_json("InvalidStateError", "Registration not found.");
        };
        let Some(reg) = inner.registrations.get(&key) else {
            return error_json("InvalidStateError", "Registration not found.");
        };
        json_stringify(&json_obj(vec![
            ("ok", Json::Bool(true)),
            ("enabled", Json::Bool(reg.nav_preload_enabled)),
            ("headerValue", Json::string(reg.nav_preload_header.clone())),
        ]))
    }

    fn start_preload(
        &self,
        client: Arc<Client>,
        url: &str,
        header: &str,
    ) -> (u64, Arc<Mutex<PreloadSlot>>) {
        let slot = Arc::new(Mutex::new(PreloadSlot { ready: false, result: None }));
        let token = {
            let mut inner = self.inner.lock().unwrap();
            inner.next_preload += 1;
            let token = inner.next_preload;
            inner.preloads.insert(token, slot.clone());
            token
        };
        let slot_thread = slot.clone();
        let url_thread = url.to_string();
        let header_thread = header.to_string();
        let _ = thread::Builder::new()
            .name("veyra-sw-preload".into())
            .spawn(move || {
                let req = Request::get(url_thread)
                    .kind(ResourceType::Document)
                    .cache_mode(CacheMode::Reload)
                    .header("Service-Worker-Navigation-Preload", &header_thread);
                let result = client.fetch(req).map(|resp| SwResponse {
                    status: resp.status,
                    status_text: resp.reason,
                    headers: resp.headers,
                    body: resp.body,
                    url: resp.url.to_string(),
                    response_type: "basic".into(),
                    redirected: !resp.redirects.is_empty(),
                }).map_err(|e| e.to_string());
                let mut guard = slot_thread.lock().unwrap();
                guard.result = Some(result);
                guard.ready = true;
            });
        (token, slot)
    }

    fn preload_poll(&self, token: u64) -> String {
        let slot = {
            let inner = self.inner.lock().unwrap();
            inner.preloads.get(&token).cloned()
        };
        let Some(slot) = slot else {
            return json_stringify(&json_obj(vec![("state", Json::string("none"))]));
        };
        let guard = slot.lock().unwrap();
        if !guard.ready {
            return json_stringify(&json_obj(vec![("state", Json::string("pending"))]));
        }
        match guard.result.as_ref() {
            Some(Ok(resp)) => json_stringify(&json_obj(vec![
                ("state", Json::string("done")),
                ("ok", Json::Bool(true)),
                ("response", json_obj(vec![
                    ("status", Json::Num(resp.status as f64)),
                    ("statusText", Json::string(resp.status_text.clone())),
                    ("headers", json_headers(&resp.headers)),
                    ("body", json_bytes(&resp.body)),
                    ("url", Json::string(resp.url.clone())),
                    ("type", Json::string(resp.response_type.clone())),
                    ("redirected", Json::Bool(resp.redirected)),
                ])),
            ])),
            Some(Err(e)) => json_stringify(&json_obj(vec![
                ("state", Json::string("done")),
                ("ok", Json::Bool(false)),
                ("error", Json::string(e.clone())),
            ])),
            None => json_stringify(&json_obj(vec![("state", Json::string("pending"))])),
        }
    }

    fn release_preload(&self, token: u64) {
        let mut inner = self.inner.lock().unwrap();
        inner.preloads.remove(&token);
    }

    fn wait_preload(slot: &Arc<Mutex<PreloadSlot>>) -> Option<Result<SwResponse, String>> {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            {
                let guard = slot.lock().unwrap();
                if guard.ready {
                    return guard.result.clone();
                }
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(1));
        }
    }

    // ---- Background Sync state ---------------------------------------------

    fn sync_register(&self, scope: &str, tag: &str) -> String {
        if tag.is_empty() {
            return error_json("TypeError", "The tag must not be empty.");
        }
        let mut inner = self.inner.lock().unwrap();
        let Some(key) = registration_key(&inner, scope) else {
            return error_json("InvalidStateError", "Registration not found.");
        };
        let Some(reg) = inner.registrations.get_mut(&key) else {
            return error_json("InvalidStateError", "Registration not found.");
        };
        if !reg.sync_tags.iter().any(|t| t == tag) {
            reg.sync_tags.push(tag.to_string());
        }
        ok_json()
    }

    fn sync_get_tags(&self, scope: &str) -> String {
        let inner = self.inner.lock().unwrap();
        let Some(key) = registration_key(&inner, scope) else {
            return error_json("InvalidStateError", "Registration not found.");
        };
        let Some(reg) = inner.registrations.get(&key) else {
            return error_json("InvalidStateError", "Registration not found.");
        };
        json_stringify(&json_obj(vec![
            ("ok", Json::Bool(true)),
            ("tags", Json::Arr(reg.sync_tags.iter().cloned().map(Json::string).collect())),
        ]))
    }

    fn sync_unregister(&self, scope: &str, tag: &str) -> String {
        let mut inner = self.inner.lock().unwrap();
        let Some(key) = registration_key(&inner, scope) else {
            return error_json("InvalidStateError", "Registration not found.");
        };
        let Some(reg) = inner.registrations.get_mut(&key) else {
            return error_json("InvalidStateError", "Registration not found.");
        };
        let before = reg.sync_tags.len();
        reg.sync_tags.retain(|t| t != tag);
        let removed = reg.sync_tags.len() != before;
        reg.sync_inflight.retain(|t| t != tag);
        json_stringify(&json_obj(vec![
            ("ok", Json::Bool(true)),
            ("removed", Json::Bool(removed)),
        ]))
    }

    fn pump_sync_locked(inner: &mut SwInner, key: &(String, String)) {
        let (sender, state) = {
            let Some(reg) = inner.registrations.get(key) else { return };
            let Some(slot) = reg.active.as_ref() else { return };
            (slot.sender.clone(), slot.state.clone())
        };
        if state != "activating" && state != "activated" {
            return;
        }
        let Some(reg) = inner.registrations.get_mut(key) else { return };
        let mut tags = Vec::new();
        for tag in reg.sync_tags.iter() {
            if !reg.sync_inflight.iter().any(|t| t == tag) {
                reg.sync_inflight.push(tag.clone());
                tags.push(tag.clone());
            }
        }
        for tag in tags {
            let _ = sender.send(SwCommand::Sync { tag });
        }
    }

    pub fn pump_sync(&self) {
        let mut inner = self.inner.lock().unwrap();
        let keys: Vec<(String, String)> = inner
            .registrations
            .iter()
            .filter(|(_, r)| !r.sync_tags.is_empty() && r.active.is_some())
            .map(|(k, _)| k.clone())
            .collect();
        for key in keys {
            Self::pump_sync_locked(&mut inner, &key);
        }
    }

    fn sync_pending_for_worker(&self, worker_id: u64, tag: &str) -> bool {
        let inner = self.inner.lock().unwrap();
        let Some(key) = inner.worker_reg.get(&worker_id) else { return false };
        let Some(reg) = inner.registrations.get(key) else { return false };
        if reg.active.as_ref().map(|s| s.id) != Some(worker_id) {
            return false;
        }
        reg.sync_tags.iter().any(|t| t == tag) && reg.sync_inflight.iter().any(|t| t == tag)
    }

    fn sync_claim(&self, worker_id: u64, tag: &str) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let Some(key) = inner.worker_reg.get(&worker_id).cloned() else { return false };
        let Some(reg) = inner.registrations.get_mut(&key) else { return false };
        if reg.active.as_ref().map(|s| s.id) != Some(worker_id) {
            return false;
        }
        if !reg.sync_tags.iter().any(|t| t == tag) {
            return false;
        }
        if reg.sync_inflight.iter().any(|t| t == tag) {
            return false;
        }
        reg.sync_inflight.push(tag.to_string());
        true
    }

    fn worker_sync_done(&self, worker_id: u64, tag: &str) {
        let mut inner = self.inner.lock().unwrap();
        let Some(key) = inner.worker_reg.get(&worker_id).cloned() else { return };
        let Some(reg) = inner.registrations.get_mut(&key) else { return };
        if reg.active.as_ref().map(|s| s.id) != Some(worker_id) {
            return;
        }
        reg.sync_tags.retain(|t| t != tag);
        reg.sync_inflight.retain(|t| t != tag);
    }

    fn worker_sync_failed(&self, worker_id: u64, tag: &str) {
        let mut inner = self.inner.lock().unwrap();
        let Some(key) = inner.worker_reg.get(&worker_id).cloned() else { return };
        let Some(reg) = inner.registrations.get_mut(&key) else { return };
        if reg.active.as_ref().map(|s| s.id) != Some(worker_id) {
            return;
        }
        reg.sync_inflight.retain(|t| t != tag);
    }

    // ---- Periodic Background Sync state ------------------------------------

    fn periodic_register(&self, scope: &str, tag: &str, min_interval: f64) -> String {
        if tag.is_empty() {
            return error_json("TypeError", "The tag must not be empty.");
        }
        if !min_interval.is_finite() || min_interval <= 0.0 {
            return error_json("TypeError", "The minInterval must be a positive number.");
        }
        let mut inner = self.inner.lock().unwrap();
        let Some(key) = registration_key(&inner, scope) else {
            return error_json("InvalidStateError", "Registration not found.");
        };
        let Some(reg) = inner.registrations.get_mut(&key) else {
            return error_json("InvalidStateError", "Registration not found.");
        };
        if let Some(existing) = reg.periodic_tags.iter_mut().find(|p| p.tag == tag) {
            existing.min_interval = min_interval;
        } else {
            reg.periodic_tags.push(PeriodicTag { tag: tag.to_string(), min_interval });
        }
        ok_json()
    }

    fn periodic_get_tags(&self, scope: &str) -> String {
        let inner = self.inner.lock().unwrap();
        let Some(key) = registration_key(&inner, scope) else {
            return error_json("InvalidStateError", "Registration not found.");
        };
        let Some(reg) = inner.registrations.get(&key) else {
            return error_json("InvalidStateError", "Registration not found.");
        };
        json_stringify(&json_obj(vec![
            ("ok", Json::Bool(true)),
            ("tags", Json::Arr(reg.periodic_tags.iter().map(|p| Json::string(p.tag.clone())).collect())),
        ]))
    }

    fn periodic_unregister(&self, scope: &str, tag: &str) -> String {
        let mut inner = self.inner.lock().unwrap();
        let Some(key) = registration_key(&inner, scope) else {
            return error_json("InvalidStateError", "Registration not found.");
        };
        let Some(reg) = inner.registrations.get_mut(&key) else {
            return error_json("InvalidStateError", "Registration not found.");
        };
        let before = reg.periodic_tags.len();
        reg.periodic_tags.retain(|p| p.tag != tag);
        let removed = reg.periodic_tags.len() != before;
        reg.periodic_inflight.retain(|t| t != tag);
        json_stringify(&json_obj(vec![
            ("ok", Json::Bool(true)),
            ("removed", Json::Bool(removed)),
        ]))
    }

    fn pump_periodic_locked(inner: &mut SwInner, key: &(String, String)) {
        let (sender, state) = {
            let Some(reg) = inner.registrations.get(key) else { return };
            let Some(slot) = reg.active.as_ref() else { return };
            (slot.sender.clone(), slot.state.clone())
        };
        if state != "activating" && state != "activated" {
            return;
        }
        let Some(reg) = inner.registrations.get_mut(key) else { return };
        let mut tags = Vec::new();
        for entry in reg.periodic_tags.iter() {
            if !reg.periodic_inflight.iter().any(|t| t == &entry.tag) {
                reg.periodic_inflight.push(entry.tag.clone());
                tags.push(entry.tag.clone());
            }
        }
        for tag in tags {
            let _ = sender.send(SwCommand::PeriodicSync { tag });
        }
    }

    pub fn pump_periodic(&self) {
        let mut inner = self.inner.lock().unwrap();
        let keys: Vec<(String, String)> = inner
            .registrations
            .iter()
            .filter(|(_, r)| !r.periodic_tags.is_empty() && r.active.is_some())
            .map(|(k, _)| k.clone())
            .collect();
        for key in keys {
            Self::pump_periodic_locked(&mut inner, &key);
        }
    }

    fn periodic_pending_for_worker(&self, worker_id: u64, tag: &str) -> bool {
        let inner = self.inner.lock().unwrap();
        let Some(key) = inner.worker_reg.get(&worker_id) else { return false };
        let Some(reg) = inner.registrations.get(key) else { return false };
        if reg.active.as_ref().map(|s| s.id) != Some(worker_id) {
            return false;
        }
        reg.periodic_tags.iter().any(|p| p.tag == tag)
            && reg.periodic_inflight.iter().any(|t| t == tag)
    }

    fn worker_periodic_done(&self, worker_id: u64, tag: &str) {
        let mut inner = self.inner.lock().unwrap();
        let Some(key) = inner.worker_reg.get(&worker_id).cloned() else { return };
        let Some(reg) = inner.registrations.get_mut(&key) else { return };
        if reg.active.as_ref().map(|s| s.id) != Some(worker_id) {
            return;
        }
        reg.periodic_tags.retain(|p| p.tag != tag);
        reg.periodic_inflight.retain(|t| t != tag);
    }

    fn worker_periodic_failed(&self, worker_id: u64, tag: &str) {
        // Keep the tag in flight so the page pump does not dispatch a duplicate
        // while the worker loop retries the rejected waitUntil.
        let inner = self.inner.lock().unwrap();
        let Some(key) = inner.worker_reg.get(&worker_id) else { return };
        let Some(reg) = inner.registrations.get(key) else { return };
        if reg.active.as_ref().map(|s| s.id) != Some(worker_id) {
            return;
        }
        let _ = tag;
    }

    // ---- Permissions approximation -----------------------------------------

    pub fn permission_state(&self, origin: &str, name: &str) -> String {
        let inner = self.inner.lock().unwrap();
        inner
            .permissions
            .get(&(origin.to_string(), name.to_string()))
            .cloned()
            .unwrap_or_else(|| "granted".into())
    }

    pub fn set_permission_state(&self, origin: &str, name: &str, state: &str) -> bool {
        let mut inner = self.inner.lock().unwrap();
        inner
            .permissions
            .insert((origin.to_string(), name.to_string()), state.to_string());
        true
    }

    // ---- Fetch interception -------------------------------------------------

    fn build_request_json(req: &SwFetchRequest) -> String {
        json_stringify(&json_obj(vec![
            ("url", Json::string(req.url.clone())),
            ("method", Json::string(req.method.clone())),
            ("headers", json_headers(&req.headers)),
            ("body", json_bytes(&req.body)),
            ("mode", Json::string(req.mode.clone())),
            ("destination", Json::string(req.destination.clone())),
            ("redirect", Json::string(req.redirect.clone())),
            ("credentials", Json::string(req.credentials.clone())),
            ("clientId", Json::Num(req.client_id as f64)),
            ("clientUrl", Json::string(req.client_url.clone())),
            ("referrer", Json::string(req.referrer.clone())),
            ("preloadToken", match req.preload_token {
                Some(t) => Json::Num(t as f64),
                None => Json::Null,
            }),
        ]))
    }

    fn run_fetch_on_worker(
        &self,
        worker_id: u64,
        sender: Sender<SwCommand>,
        req: SwFetchRequest,
    ) -> Option<Result<SwResponse, String>> {
        let (tx, rx) = channel();
        if sender
            .send(SwCommand::Fetch { request: req, reply: tx })
            .is_err()
        {
            return Some(Err(format!("Service worker {worker_id} is not running")));
        }
        match rx.recv_timeout(Duration::from_secs(15)) {
            Ok(result) => result,
            Err(_) => Some(Err("Service worker fetch did not respond".into())),
        }
    }

    pub fn dispatch_client_fetch(
        &self,
        client_id: u64,
        url: &str,
        method: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        redirect: &str,
        mode: &str,
        credentials: &str,
        destination: &str,
    ) -> Option<Result<SwResponse, String>> {
        if client_id == 0 {
            return None;
        }
        let (worker_id, sender, scope, client_url) = {
            let inner = self.inner.lock().unwrap();
            let client = inner.clients.get(&client_id)?;
            let target_origin = origin_of(url);
            if client.origin != target_origin {
                return None;
            }
            let ctrl = client.controlled_by?;
            let key = inner.worker_reg.get(&ctrl)?.clone();
            let reg = inner.registrations.get(&key)?;
            if !scope_matches(&reg.scope, url) {
                return None;
            }
            let slot = [reg.active.as_ref(), reg.waiting.as_ref(), reg.installing.as_ref()]
                .into_iter()
                .flatten()
                .find(|s| s.id == ctrl)?;
            (slot.id, slot.sender.clone(), reg.scope.clone(), client.url.clone())
        };
        let _ = scope;
        let req = SwFetchRequest {
            url: url.to_string(),
            method: method.to_uppercase(),
            headers: headers.to_vec(),
            body: body.map(|b| b.to_vec()).unwrap_or_default(),
            mode: mode.to_string(),
            destination: destination.to_string(),
            redirect: redirect.to_string(),
            credentials: if credentials.is_empty() { "same-origin".into() } else { credentials.to_string() },
            client_id,
            client_url,
            referrer: String::new(),
            preload_token: None,
        };
        self.run_fetch_on_worker(worker_id, sender, req)
    }

    pub fn dispatch_navigation(
        &self,
        client: &Arc<Client>,
        url: &str,
    ) -> Option<Result<SwResponse, String>> {
        self.dispatch_navigation_inner(url, Some(client.clone()))
    }

    pub fn dispatch_navigation_no_preload(&self, url: &str) -> Option<Result<SwResponse, String>> {
        self.dispatch_navigation_inner(url, None)
    }

    fn dispatch_navigation_inner(
        &self,
        url: &str,
        client: Option<Arc<Client>>,
    ) -> Option<Result<SwResponse, String>> {
        let parsed = Url::parse(url)?;
        if parsed.scheme != "http" && parsed.scheme != "https" {
            return None;
        }
        let origin = origin_of(url);
        let (worker_id, sender, preload_enabled, preload_header) = {
            let inner = self.inner.lock().unwrap();
            let mut matches: Vec<&Registration> = inner
                .registrations
                .values()
                .filter(|r| {
                    r.origin == origin
                        && scope_matches(&r.scope, url)
                        && r.active.is_some()
                })
                .collect();
            matches.sort_by_key(|r| std::cmp::Reverse(r.scope.len()));
            let reg = matches.first()?;
            let slot = reg.active.as_ref()?;
            (
                slot.id,
                slot.sender.clone(),
                reg.nav_preload_enabled,
                reg.nav_preload_header.clone(),
            )
        };
        let preload = if preload_enabled {
            client.map(|c| self.start_preload(c, url, &preload_header))
        } else {
            None
        };
        let preload_token = preload.as_ref().map(|(token, _)| *token);
        let req = SwFetchRequest {
            url: url.to_string(),
            method: "GET".into(),
            headers: Vec::new(),
            body: Vec::new(),
            mode: "navigate".into(),
            destination: "document".into(),
            redirect: "manual".into(),
            credentials: "include".into(),
            client_id: 0,
            client_url: String::new(),
            referrer: String::new(),
            preload_token,
        };
        let result = self.run_fetch_on_worker(worker_id, sender, req);
        let preload_result = preload
            .as_ref()
            .and_then(|(_, slot)| Self::wait_preload(slot));
        let final_result = match result {
            Some(r) => Some(r),
            None => match preload_result {
                Some(Ok(resp)) => Some(Ok(resp)),
                Some(Err(e)) => Some(Err(e)),
                None => None,
            },
        };
        if let Some((token, _)) = preload {
            self.release_preload(token);
        }
        final_result
    }

    // ---- Cache Storage ------------------------------------------------------

    fn parse_entry(j: &Json) -> Option<CacheEntry> {
        let url = j.get("url")?.as_str()?.to_string();
        let method = j
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or("GET")
            .to_uppercase();
        let request_headers = parse_headers(j.get("headers"));
        let status = j.get("status").and_then(|v| v.as_f64()).unwrap_or(200.0) as u16;
        let status_text = j
            .get("statusText")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let response_headers = parse_headers(j.get("responseHeaders"));
        let body = parse_bytes(j.get("body"));
        let response_url = j
            .get("responseUrl")
            .and_then(|v| v.as_str())
            .unwrap_or(&url)
            .to_string();
        let response_type = j
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("basic")
            .to_string();
        let redirected = j
            .get("redirected")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let vary_names = vary_names(&response_headers);
        Some(CacheEntry {
            url,
            method,
            request_headers,
            status,
            status_text,
            response_headers,
            body,
            response_url,
            response_type,
            redirected,
            vary_names,
        })
    }

    fn entry_json(e: &CacheEntry) -> Json {
        json_obj(vec![
            ("url", Json::string(e.url.clone())),
            ("method", Json::string(e.method.clone())),
            ("headers", json_headers(&e.request_headers)),
            ("status", Json::Num(e.status as f64)),
            ("statusText", Json::string(e.status_text.clone())),
            ("responseHeaders", json_headers(&e.response_headers)),
            ("body", json_bytes(&e.body)),
            ("responseUrl", Json::string(e.response_url.clone())),
            ("type", Json::string(e.response_type.clone())),
            ("redirected", Json::Bool(e.redirected)),
        ])
    }

    fn cache_open(&self, origin: &str, name: &str) -> bool {
        let mut inner = self.inner.lock().unwrap();
        inner.cache_entries_mut(origin, name);
        true
    }

    fn cache_has(&self, origin: &str, name: &str) -> bool {
        let inner = self.inner.lock().unwrap();
        inner.caches.contains_key(&(origin.to_string(), name.to_string()))
    }

    fn cache_drop(&self, origin: &str, name: &str) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let existed = inner.caches.remove(&(origin.to_string(), name.to_string())).is_some();
        if let Some(order) = inner.cache_order.get_mut(origin) {
            order.retain(|n| n != name);
        }
        existed
    }

    fn cache_names(&self, origin: &str) -> String {
        let inner = self.inner.lock().unwrap();
        let names = inner.cache_order.get(origin).cloned().unwrap_or_default();
        json_stringify(&Json::Arr(names.into_iter().map(Json::string).collect()))
    }

    fn cache_put(&self, origin: &str, name: &str, entry_json: &str) -> String {
        let Ok(j) = json_parse(entry_json) else {
            return "invalid cache entry".into();
        };
        let Some(entry) = Self::parse_entry(&j) else {
            return "invalid cache entry".into();
        };
        if entry.method != "GET" {
            return "Cache.put: request method must be GET".into();
        }
        let mut inner = self.inner.lock().unwrap();
        let entries = inner.cache_entries_mut(origin, name);
        entries.retain(|e| {
            !(normalize_match_url(&e.url, false) == normalize_match_url(&entry.url, false)
                && e.method == entry.method)
        });
        entries.push(entry);
        String::new()
    }

    fn cache_match_entry(entries: &[CacheEntry], req: &Json, opts: &Json) -> Option<CacheEntry> {
        let url = req.get("url")?.as_str()?;
        let method = req
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or("GET")
            .to_uppercase();
        let headers = parse_headers(req.get("headers"));
        let ignore_search = opts
            .get("ignoreSearch")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let ignore_method = opts
            .get("ignoreMethod")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let ignore_vary = opts
            .get("ignoreVary")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let target = normalize_match_url(url, ignore_search);
        for entry in entries {
            if !ignore_method && !entry.method.eq_ignore_ascii_case(&method) {
                continue;
            }
            if normalize_match_url(&entry.url, ignore_search) != target {
                continue;
            }
            if !ignore_vary {
                let mut ok = true;
                for name in &entry.vary_names {
                    if name == "*" {
                        ok = false;
                        break;
                    }
                    if header_value(&entry.request_headers, name) != header_value(&headers, name) {
                        ok = false;
                        break;
                    }
                }
                if !ok {
                    continue;
                }
            }
            return Some(entry.clone());
        }
        None
    }

    fn cache_match(&self, origin: &str, name: &str, req_json: &str, opts_json: &str) -> String {
        let (Ok(req), Ok(opts)) = (json_parse(req_json), json_parse(opts_json)) else {
            return "null".into();
        };
        let inner = self.inner.lock().unwrap();
        let entries = inner
            .caches
            .get(&(origin.to_string(), name.to_string()))
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        match Self::cache_match_entry(entries, &req, &opts) {
            Some(entry) => json_stringify(&Self::entry_json(&entry)),
            None => "null".into(),
        }
    }

    fn cache_match_all(&self, origin: &str, name: &str, req_json: &str, opts_json: &str) -> String {
        let (Ok(req), Ok(opts)) = (json_parse(req_json), json_parse(opts_json)) else {
            return "[]".into();
        };
        let inner = self.inner.lock().unwrap();
        let entries = inner
            .caches
            .get(&(origin.to_string(), name.to_string()))
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        let arr: Vec<Json> = entries
            .iter()
            .filter(|e| Self::cache_match_entry(std::slice::from_ref(*e), &req, &opts).is_some())
            .map(Self::entry_json)
            .collect();
        json_stringify(&Json::Arr(arr))
    }

    fn cache_delete(&self, origin: &str, name: &str, req_json: &str, opts_json: &str) -> bool {
        let (Ok(req), Ok(opts)) = (json_parse(req_json), json_parse(opts_json)) else {
            return false;
        };
        let mut inner = self.inner.lock().unwrap();
        let Some(entries) = inner.caches.get_mut(&(origin.to_string(), name.to_string())) else {
            return false;
        };
        let before = entries.len();
        entries.retain(|e| Self::cache_match_entry(std::slice::from_ref(e), &req, &opts).is_none());
        entries.len() != before
    }

    fn cache_keys(&self, origin: &str, name: &str, req_json: Option<&str>, opts_json: &str) -> String {
        let opts = json_parse(opts_json).unwrap_or(Json::Null);
        let req = req_json.and_then(|r| json_parse(r).ok());
        let inner = self.inner.lock().unwrap();
        let entries = inner
            .caches
            .get(&(origin.to_string(), name.to_string()))
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        let arr: Vec<Json> = entries
            .iter()
            .filter(|e| match &req {
                Some(r) => Self::cache_match_entry(std::slice::from_ref(*e), r, &opts).is_some(),
                None => true,
            })
            .map(|e| {
                json_obj(vec![
                    ("url", Json::string(e.url.clone())),
                    ("method", Json::string(e.method.clone())),
                    ("headers", json_headers(&e.request_headers)),
                ])
            })
            .collect();
        json_stringify(&Json::Arr(arr))
    }

    fn caches_match_any(&self, origin: &str, req_json: &str, opts_json: &str) -> String {
        let (Ok(req), Ok(opts)) = (json_parse(req_json), json_parse(opts_json)) else {
            return "null".into();
        };
        let inner = self.inner.lock().unwrap();
        let names = inner.cache_order.get(origin).cloned().unwrap_or_default();
        for name in names {
            if let Some(entries) = inner.caches.get(&(origin.to_string(), name)) {
                if let Some(entry) = Self::cache_match_entry(entries, &req, &opts) {
                    return json_stringify(&Self::entry_json(&entry));
                }
            }
        }
        "null".into()
    }

    fn cache_fetch(&self, client: &Client, origin: &str, url: &str) -> String {
        let mut req = Request::get(url.to_string())
            .kind(ResourceType::Fetch)
            .initiator(origin);
        req.credentials = Credentials::Include;
        match client.fetch(req) {
            Ok(resp) => json_stringify(&json_obj(vec![
                ("ok", Json::Bool(true)),
                ("status", Json::Num(resp.status as f64)),
                ("headers", json_headers(&resp.headers)),
                ("body", json_bytes(&resp.body)),
                ("url", Json::string(resp.url.to_string())),
            ])),
            Err(e) => json_stringify(&json_obj(vec![
                ("ok", Json::Bool(false)),
                ("error", Json::string(e.to_string())),
            ])),
        }
    }
}

// ---------------------------------------------------------------------------
// Service worker thread
// ---------------------------------------------------------------------------

struct SwThreadStart {
    worker_id: u64,
    owner: u64,
    scope: String,
    script_url: String,
    origin: String,
    bytes: Vec<u8>,
    client: Arc<Client>,
    blobs: Arc<BlobUrls>,
    hub: Arc<PortHub>,
    stop: Arc<AtomicBool>,
    abort: Arc<AtomicBool>,
}

fn js_err(msg: impl Into<String>) -> JsError {
    JsError::type_error(msg)
}

fn get_global_call(it: &mut Interp, name: &str, args: Vec<Value>) -> Result<Value, JsError> {
    let f = it
        .get_global(name)
        .filter(|v| v.is_callable())
        .ok_or_else(|| js_err(format!("missing helper {name}")))?;
    it.call_value(&f, Value::Undefined, args)
}

fn pump_worker(it: &mut Interp, hub: &Arc<PortHub>, owner: u64, started: &Instant) {
    let elapsed = started.elapsed().as_secs_f64() * 1000.0;
    let _ = it.run_microtasks();
    let _ = it.run_due_timers_within(elapsed, None);
    let _ = it.run_microtasks();
    for (endpoint_id, wire) in hub.take(owner, 128) {
        if let Ok((data, ports)) = decode_wire(it, &wire) {
            let mut delivered = false;
            if let Some(dispatch) = it.get_global("__veyraPortDispatch") {
                if dispatch.is_callable() {
                    let ports_val = it.array_from(ports);
                    if let Ok(v) = it.call_value(
                        &dispatch,
                        Value::Undefined,
                        vec![Value::Number(endpoint_id as f64), data, ports_val],
                    ) {
                        delivered = v.truthy();
                    }
                }
            }
            if !delivered {
                // The port wrapper may not exist yet when a message arrives
                // before the command that transfers the port is processed.
                hub.requeue(endpoint_id, wire);
            }
        }
    }
}

fn run_lifecycle(it: &mut Interp, hub: &Arc<PortHub>, owner: u64, started: &Instant, kind: &str) -> bool {
    if get_global_call(it, "__veyraSwDispatchLifecycle", vec![Value::string(kind)]).is_err() {
        return false;
    }
    pump_worker(it, hub, owner, started);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if Instant::now() >= deadline {
            return false;
        }
        pump_worker(it, hub, owner, started);
        let poll = match get_global_call(it, "__veyraSwLifecyclePoll", vec![]) {
            Ok(v) => v.as_str().map(str::to_string).unwrap_or_default(),
            Err(_) => return false,
        };
        if poll.is_empty() {
            thread::sleep(Duration::from_millis(1));
            continue;
        }
        return json_parse(&poll)
            .ok()
            .and_then(|j| j.get("ok").and_then(|v| v.as_bool()))
            .unwrap_or(false);
    }
}

fn run_sync_event(
    it: &mut Interp,
    hub: &Arc<PortHub>,
    owner: u64,
    started: &Instant,
    tag: &str,
) -> bool {
    if get_global_call(it, "__veyraSwDispatchSync", vec![Value::string(tag.to_string())]).is_err() {
        return false;
    }
    pump_worker(it, hub, owner, started);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if Instant::now() >= deadline {
            return false;
        }
        pump_worker(it, hub, owner, started);
        let poll = match get_global_call(it, "__veyraSwLifecyclePoll", vec![]) {
            Ok(v) => v.as_str().map(str::to_string).unwrap_or_default(),
            Err(_) => return false,
        };
        if poll.is_empty() {
            thread::sleep(Duration::from_millis(1));
            continue;
        }
        return json_parse(&poll)
            .ok()
            .and_then(|j| j.get("ok").and_then(|v| v.as_bool()))
            .unwrap_or(false);
    }
}

fn handle_sync(
    it: &mut Interp,
    hub: &Arc<PortHub>,
    owner: u64,
    started: &Instant,
    worker_id: u64,
    tag: &str,
    weak: &Weak<ServiceWorkerRegistry>,
) -> bool {
    let ok = run_sync_event(it, hub, owner, started, tag);
    pump_worker(it, hub, owner, started);
    if let Some(reg) = weak.upgrade() {
        if ok {
            reg.worker_sync_done(worker_id, tag);
        } else {
            reg.worker_sync_failed(worker_id, tag);
        }
    }
    ok
}

fn run_periodic_event(
    it: &mut Interp,
    hub: &Arc<PortHub>,
    owner: u64,
    started: &Instant,
    tag: &str,
) -> bool {
    if get_global_call(it, "__veyraSwDispatchPeriodicSync", vec![Value::string(tag.to_string())]).is_err() {
        return false;
    }
    pump_worker(it, hub, owner, started);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if Instant::now() >= deadline {
            return false;
        }
        pump_worker(it, hub, owner, started);
        let poll = match get_global_call(it, "__veyraSwLifecyclePoll", vec![]) {
            Ok(v) => v.as_str().map(str::to_string).unwrap_or_default(),
            Err(_) => return false,
        };
        if poll.is_empty() {
            thread::sleep(Duration::from_millis(1));
            continue;
        }
        return json_parse(&poll)
            .ok()
            .and_then(|j| j.get("ok").and_then(|v| v.as_bool()))
            .unwrap_or(false);
    }
}

fn handle_periodic_sync(
    it: &mut Interp,
    hub: &Arc<PortHub>,
    owner: u64,
    started: &Instant,
    worker_id: u64,
    tag: &str,
    weak: &Weak<ServiceWorkerRegistry>,
) -> bool {
    let ok = run_periodic_event(it, hub, owner, started, tag);
    pump_worker(it, hub, owner, started);
    if let Some(reg) = weak.upgrade() {
        if ok {
            reg.worker_periodic_done(worker_id, tag);
        } else {
            reg.worker_periodic_failed(worker_id, tag);
        }
    }
    ok
}

fn parse_sw_response(j: &Json) -> Option<SwResponse> {
    let status = j.get("status").and_then(|v| v.as_f64()).unwrap_or(200.0) as u16;
    let status_text = j
        .get("statusText")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let headers = parse_headers(j.get("headers"));
    let body = parse_bytes(j.get("body"));
    let url = j
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let response_type = j
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("basic")
        .to_string();
    let redirected = j
        .get("redirected")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    Some(SwResponse {
        status,
        status_text,
        headers,
        body,
        url,
        response_type,
        redirected,
    })
}

fn handle_fetch(
    it: &mut Interp,
    hub: &Arc<PortHub>,
    owner: u64,
    started: &Instant,
    request: &SwFetchRequest,
    reply: Sender<Option<Result<SwResponse, String>>>,
) {
    let req_json = ServiceWorkerRegistry::build_request_json(request);
    let begin = get_global_call(it, "__veyraSwFetchBegin", vec![Value::string(req_json)]);
    let mode = match begin {
        Ok(v) => v.as_str().map(str::to_string).unwrap_or_default(),
        Err(e) => {
            let _ = reply.send(Some(Err(format!("fetch event failed: {}", e.message))));
            return;
        }
    };
    if mode == "none" {
        let _ = reply.send(None);
        return;
    }
    pump_worker(it, hub, owner, started);
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if Instant::now() >= deadline {
            let _ = reply.send(Some(Err("Service worker fetch handler timed out".into())));
            return;
        }
        pump_worker(it, hub, owner, started);
        let poll = match get_global_call(it, "__veyraSwFetchPoll", vec![]) {
            Ok(v) => v.as_str().map(str::to_string).unwrap_or_default(),
            Err(e) => {
                let _ = reply.send(Some(Err(format!("fetch handler failed: {}", e.message))));
                return;
            }
        };
        if poll.is_empty() {
            thread::sleep(Duration::from_millis(1));
            continue;
        }
        let Ok(j) = json_parse(&poll) else {
            let _ = reply.send(Some(Err("invalid fetch response".into())));
            return;
        };
        if j.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
            match j.get("response").and_then(parse_sw_response) {
                Some(resp) => {
                    let _ = reply.send(Some(Ok(resp)));
                }
                None => {
                    let _ = reply.send(Some(Err("invalid Response from respondWith".into())));
                }
            }
        } else {
            let message = j
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("respondWith rejected")
                .to_string();
            let _ = reply.send(Some(Err(message)));
        }
        return;
    }
}

fn handle_message(
    it: &mut Interp,
    hub: &Arc<PortHub>,
    owner: u64,
    started: &Instant,
    wire: &WireMessage,
    source_client: u64,
    weak: &Weak<ServiceWorkerRegistry>,
) {
    let Ok((data, ports)) = decode_wire(it, wire) else { return };
    let source_json = weak
        .upgrade()
        .and_then(|r| r.client_brief(source_client))
        .unwrap_or_else(|| "null".into());
    let ports_val = it.array_from(ports);
    let _ = get_global_call(
        it,
        "__veyraSwDeliverMessage",
        vec![data, ports_val, Value::string(source_json)],
    );
    pump_worker(it, hub, owner, started);
}

fn sw_thread_main(
    start: SwThreadStart,
    rx: Receiver<SwCommand>,
    weak: Weak<ServiceWorkerRegistry>,
) {
    let started = Instant::now();
    let worker_id = start.worker_id;
    let owner = start.owner;
    let hub = start.hub.clone();
    let stop = start.stop.clone();
    let abort = start.abort.clone();

    let host = WorkerHost {
        client: start.client.clone(),
        blobs: start.blobs.clone(),
        base: start.script_url.clone(),
        origin: start.origin.clone(),
        start: started,
        seed: 0x9e3779b97f4a7c15u64.wrapping_add(worker_id.wrapping_mul(0x9e3779b97f4a7c15)),
        logs: Vec::new(),
        preloaded_url: Some(start.script_url.clone()),
        preloaded: Some(start.bytes.clone()),
    };
    let mut it = Interp::new(Box::new(host));
    it.set_now(0.0);
    it.abort_flag = Some(abort.clone());

    it.set_global("__veyraWorkerKind", Value::string("serviceworker"));
    install_worker_common_natives(
        &mut it,
        start.client.clone(),
        start.blobs.clone(),
        start.origin.clone(),
        start.script_url.clone(),
        start.script_url.clone(),
        Some(start.bytes.clone()),
        false,
    );
    crate::worker::install_port_helpers(&mut it, hub.clone(), owner);
    install_worker_natives(
        &mut it,
        weak.clone(),
        worker_id,
        owner,
        &start.scope,
        &start.script_url,
        &start.origin,
        hub.clone(),
        start.client.clone(),
        start.blobs.clone(),
    );

    let _ = it.eval_script(WORKER_PRELUDE_JS);
    sync_worker_globals(&mut it);
    for name in [
        "ServiceWorkerGlobalScope",
        "ExtendableEvent",
        "InstallEvent",
        "ActivateEvent",
        "FetchEvent",
        "ExtendableMessageEvent",
        "SyncEvent",
        "PeriodicSyncEvent",
        "Client",
        "WindowClient",
        "Cache",
        "CacheStorage",
        "caches",
        "clients",
        "skipWaiting",
        "registration",
        "scope",
    ] {
        if let Ok(v) = it.get_member(Value::Object(it.global.clone()), name) {
            it.set_global(name, v);
        }
    }
    let _ = it.eval_script(
        "(function(){try{Object.defineProperty(globalThis,Symbol.toStringTag,{value:'ServiceWorkerGlobalScope',configurable:true});Object.defineProperty(globalThis,'constructor',{value:ServiceWorkerGlobalScope,configurable:true,writable:true});}catch(e){}})()",
    );

    let source = String::from_utf8_lossy(&start.bytes).to_string();
    let prev = it.current_source.replace(start.script_url.clone());
    let script_result = it.eval_script(&source);
    it.current_source = prev;
    if script_result.is_err() {
        if let Some(reg) = weak.upgrade() {
            reg.worker_failed(worker_id);
        }
        return;
    }

    // Install event, then waitUntil settles. A rejected waitUntil fails install.
    if !run_lifecycle(&mut it, &hub, owner, &started, "install") {
        if let Some(reg) = weak.upgrade() {
            reg.worker_failed(worker_id);
        }
        return;
    }
    pump_worker(&mut it, &hub, owner, &started);
    if let Some(reg) = weak.upgrade() {
        reg.install_finished(worker_id);
    }

    let mut activated = false;
    let mut sync_retries: Vec<(String, Instant)> = Vec::new();
    let mut periodic_retries: Vec<(String, Instant)> = Vec::new();
    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        pump_worker(&mut it, &hub, owner, &started);
        let now = Instant::now();
        let mut due_sync = Vec::new();
        sync_retries.retain(|(tag, at)| {
            if *at <= now {
                due_sync.push(tag.clone());
                false
            } else {
                true
            }
        });
        for tag in due_sync {
            let claimed = weak
                .upgrade()
                .map(|r| r.sync_claim(worker_id, &tag))
                .unwrap_or(false);
            if claimed && !handle_sync(&mut it, &hub, owner, &started, worker_id, &tag, &weak) {
                sync_retries.push((tag, Instant::now() + Duration::from_millis(120)));
            }
        }
        let mut due_periodic = Vec::new();
        periodic_retries.retain(|(tag, at)| {
            if *at <= now {
                due_periodic.push(tag.clone());
                false
            } else {
                true
            }
        });
        for tag in due_periodic {
            let pending = weak
                .upgrade()
                .map(|r| r.periodic_pending_for_worker(worker_id, &tag))
                .unwrap_or(false);
            if pending
                && !handle_periodic_sync(&mut it, &hub, owner, &started, worker_id, &tag, &weak)
            {
                periodic_retries.push((tag, Instant::now() + Duration::from_millis(120)));
            }
        }
        match rx.try_recv() {
            Ok(SwCommand::Stop) | Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
            Ok(SwCommand::Activate) => {
                if activated {
                    continue;
                }
                activated = true;
                let ok = run_lifecycle(&mut it, &hub, owner, &started, "activate");
                pump_worker(&mut it, &hub, owner, &started);
                if let Some(reg) = weak.upgrade() {
                    if ok {
                        reg.worker_activated(worker_id);
                    } else {
                        reg.worker_failed(worker_id);
                    }
                }
                if !ok {
                    break;
                }
            }
            Ok(SwCommand::Fetch { request, reply }) => {
                handle_fetch(&mut it, &hub, owner, &started, &request, reply);
            }
            Ok(SwCommand::Message { wire, source_client }) => {
                handle_message(&mut it, &hub, owner, &started, &wire, source_client, &weak);
            }
            Ok(SwCommand::Sync { tag }) => {
                let pending = weak
                    .upgrade()
                    .map(|r| r.sync_pending_for_worker(worker_id, &tag))
                    .unwrap_or(false);
                if pending && !handle_sync(&mut it, &hub, owner, &started, worker_id, &tag, &weak) {
                    sync_retries.push((tag, Instant::now() + Duration::from_millis(120)));
                }
            }
            Ok(SwCommand::PeriodicSync { tag }) => {
                let pending = weak
                    .upgrade()
                    .map(|r| r.periodic_pending_for_worker(worker_id, &tag))
                    .unwrap_or(false);
                if pending
                    && !handle_periodic_sync(&mut it, &hub, owner, &started, worker_id, &tag, &weak)
                {
                    periodic_retries.push((tag, Instant::now() + Duration::from_millis(120)));
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                thread::sleep(Duration::from_millis(1));
            }
        }
    }
    hub.close_owner(owner);
}

// ---------------------------------------------------------------------------
// Worker-side native bindings
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn install_worker_natives(
    it: &mut Interp,
    weak: Weak<ServiceWorkerRegistry>,
    worker_id: u64,
    owner: u64,
    scope: &str,
    script_url: &str,
    origin: &str,
    hub: Arc<PortHub>,
    client: Arc<Client>,
    _blobs: Arc<BlobUrls>,
) {
    let meta = json_stringify(&json_obj(vec![
        ("workerId", Json::Num(worker_id as f64)),
        ("scope", Json::string(scope.to_string())),
        ("scriptURL", Json::string(script_url.to_string())),
        ("origin", Json::string(origin.to_string())),
    ]));
    set_worker_global(it, "__veyraSwMeta", Value::string(meta));

    let w = weak.clone();
    it.set_global(
        "__veyraSwSkipWaiting",
        it.native("__veyraSwSkipWaiting", 0, move |_, _, _| {
            let ok = w.upgrade().map(|r| r.skip_waiting(worker_id)).unwrap_or(false);
            Ok(Value::Bool(ok))
        }),
    );
    let w = weak.clone();
    it.set_global(
        "__veyraSwClientsClaim",
        it.native("__veyraSwClientsClaim", 0, move |_, _, _| {
            let ok = w.upgrade().map(|r| r.claim(worker_id)).unwrap_or(false);
            Ok(Value::Bool(ok))
        }),
    );
    let w = weak.clone();
    it.set_global(
        "__veyraSwClientsMatch",
        it.native("__veyraSwClientsMatch", 1, move |it, _, args| {
            let opts = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let out = w
                .upgrade()
                .map(|r| r.clients_match(worker_id, &opts))
                .unwrap_or_else(|| "[]".into());
            Ok(Value::string(out))
        }),
    );
    let w = weak.clone();
    it.set_global(
        "__veyraSwClientsGet",
        it.native("__veyraSwClientsGet", 1, move |it, _, args| {
            let id = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let id: u64 = id.parse().unwrap_or(0);
            let out = w
                .upgrade()
                .map(|r| r.clients_get(worker_id, id))
                .unwrap_or_else(|| "null".into());
            Ok(Value::string(out))
        }),
    );
    let w = weak.clone();
    it.set_global(
        "__veyraSwSelfRegistration",
        it.native("__veyraSwSelfRegistration", 0, move |_, _, _| {
            let out = w
                .upgrade()
                .map(|r| r.self_registration(worker_id))
                .unwrap_or_else(|| "null".into());
            Ok(Value::string(out))
        }),
    );
    let w = weak.clone();
    let hub_post = hub.clone();
    it.set_global(
        "__veyraSwPostClient",
        it.native("__veyraSwPostClient", 3, move |it, _, args| {
            let client_id = args
                .first()
                .and_then(|v| v.as_f64().or_else(|| it.to_string(v).ok().and_then(|s| s.parse().ok())))
                .unwrap_or(0.0) as u64;
            let value = args.get(1).cloned().unwrap_or(Value::Undefined);
            let transfer = args.get(2).cloned().unwrap_or(Value::Undefined);
            let Some(reg) = w.upgrade() else { return Ok(Value::Undefined) };
            let Some((target_owner, _)) = reg.client_owner(client_id) else {
                return Ok(Value::Undefined);
            };
            let wire = encode_for_hub(
                it,
                &value,
                &transfer,
                hub_post.clone(),
                owner,
                target_owner,
            )
            .map_err(|e| js_err(format!("postMessage: {e}")))?;
            reg.queue_client_message(client_id, wire);
            Ok(Value::Undefined)
        }),
    );
    install_registration_natives(it, weak.clone());
    install_permission_natives(it, weak.clone(), origin.to_string());
    install_cache_natives(it, weak, origin.to_string(), client);
}

// ---------------------------------------------------------------------------
// Cache + page native bindings
// ---------------------------------------------------------------------------

fn cache_origin_closure(
    it: &mut Interp,
    weak: Weak<ServiceWorkerRegistry>,
    origin: String,
    client: Arc<Client>,
) {
    let w = weak.clone();
    let o = origin.clone();
    it.set_global(
        "__veyraCacheOpen",
        it.native("__veyraCacheOpen", 1, move |it, _, args| {
            let name = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let ok = w.upgrade().map(|r| r.cache_open(&o, &name)).unwrap_or(false);
            Ok(Value::Bool(ok))
        }),
    );
    let w = weak.clone();
    let o = origin.clone();
    it.set_global(
        "__veyraCacheHas",
        it.native("__veyraCacheHas", 1, move |it, _, args| {
            let name = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let ok = w.upgrade().map(|r| r.cache_has(&o, &name)).unwrap_or(false);
            Ok(Value::Bool(ok))
        }),
    );
    let w = weak.clone();
    let o = origin.clone();
    it.set_global(
        "__veyraCacheDrop",
        it.native("__veyraCacheDrop", 1, move |it, _, args| {
            let name = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let ok = w.upgrade().map(|r| r.cache_drop(&o, &name)).unwrap_or(false);
            Ok(Value::Bool(ok))
        }),
    );
    let w = weak.clone();
    let o = origin.clone();
    it.set_global(
        "__veyraCacheNames",
        it.native("__veyraCacheNames", 0, move |_, _, _| {
            let out = w
                .upgrade()
                .map(|r| r.cache_names(&o))
                .unwrap_or_else(|| "[]".into());
            Ok(Value::string(out))
        }),
    );
    let w = weak.clone();
    let o = origin.clone();
    it.set_global(
        "__veyraCachePut",
        it.native("__veyraCachePut", 2, move |it, _, args| {
            let name = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let entry = args.get(1).map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let err = w
                .upgrade()
                .map(|r| r.cache_put(&o, &name, &entry))
                .unwrap_or_else(|| "cache storage unavailable".into());
            Ok(Value::string(err))
        }),
    );
    let w = weak.clone();
    let o = origin.clone();
    it.set_global(
        "__veyraCacheMatch",
        it.native("__veyraCacheMatch", 3, move |it, _, args| {
            let name = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let req = args.get(1).map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let opts = args.get(2).map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let out = w
                .upgrade()
                .map(|r| r.cache_match(&o, &name, &req, &opts))
                .unwrap_or_else(|| "null".into());
            Ok(Value::string(out))
        }),
    );
    let w = weak.clone();
    let o = origin.clone();
    it.set_global(
        "__veyraCacheMatchAll",
        it.native("__veyraCacheMatchAll", 3, move |it, _, args| {
            let name = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let req = args.get(1).map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let opts = args.get(2).map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let out = w
                .upgrade()
                .map(|r| r.cache_match_all(&o, &name, &req, &opts))
                .unwrap_or_else(|| "[]".into());
            Ok(Value::string(out))
        }),
    );
    let w = weak.clone();
    let o = origin.clone();
    it.set_global(
        "__veyraCacheDeleteMatches",
        it.native("__veyraCacheDeleteMatches", 3, move |it, _, args| {
            let name = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let req = args.get(1).map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let opts = args.get(2).map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let ok = w
                .upgrade()
                .map(|r| r.cache_delete(&o, &name, &req, &opts))
                .unwrap_or(false);
            Ok(Value::Bool(ok))
        }),
    );
    let w = weak.clone();
    let o = origin.clone();
    it.set_global(
        "__veyraCacheKeys",
        it.native("__veyraCacheKeys", 3, move |it, _, args| {
            let name = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let req = args.get(1).and_then(|v| v.as_str().map(str::to_string));
            let opts = args.get(2).map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let out = w
                .upgrade()
                .map(|r| r.cache_keys(&o, &name, req.as_deref(), &opts))
                .unwrap_or_else(|| "[]".into());
            Ok(Value::string(out))
        }),
    );
    let w = weak.clone();
    let o = origin.clone();
    it.set_global(
        "__veyraCacheMatchAny",
        it.native("__veyraCacheMatchAny", 2, move |it, _, args| {
            let req = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let opts = args.get(1).map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let out = w
                .upgrade()
                .map(|r| r.caches_match_any(&o, &req, &opts))
                .unwrap_or_else(|| "null".into());
            Ok(Value::string(out))
        }),
    );
    let w = weak.clone();
    let o = origin.clone();
    let c = client.clone();
    it.set_global(
        "__veyraCacheFetch",
        it.native("__veyraCacheFetch", 1, move |it, _, args| {
            let url = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let out = w
                .upgrade()
                .map(|r| r.cache_fetch(&c, &o, &url))
                .unwrap_or_else(|| {
                    json_stringify(&json_obj(vec![
                        ("ok", Json::Bool(false)),
                        ("error", Json::string("cache storage unavailable")),
                    ]))
                });
            Ok(Value::string(out))
        }),
    );
}

fn install_registration_natives(it: &mut Interp, weak: Weak<ServiceWorkerRegistry>) {
    let w = weak.clone();
    it.set_global(
        "__veyraSwNavPreloadEnable",
        it.native("__veyraSwNavPreloadEnable", 1, move |it, _, args| {
            let scope = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let out = w
                .upgrade()
                .map(|r| r.nav_preload_set(&scope, Some(true), None))
                .unwrap_or_else(|| error_json("InvalidStateError", "Registration not found."));
            Ok(Value::string(out))
        }),
    );
    let w = weak.clone();
    it.set_global(
        "__veyraSwNavPreloadDisable",
        it.native("__veyraSwNavPreloadDisable", 1, move |it, _, args| {
            let scope = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let out = w
                .upgrade()
                .map(|r| r.nav_preload_set(&scope, Some(false), None))
                .unwrap_or_else(|| error_json("InvalidStateError", "Registration not found."));
            Ok(Value::string(out))
        }),
    );
    let w = weak.clone();
    it.set_global(
        "__veyraSwNavPreloadSetHeader",
        it.native("__veyraSwNavPreloadSetHeader", 2, move |it, _, args| {
            let scope = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let value = args.get(1).map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let out = w
                .upgrade()
                .map(|r| r.nav_preload_set(&scope, None, Some(&value)))
                .unwrap_or_else(|| error_json("InvalidStateError", "Registration not found."));
            Ok(Value::string(out))
        }),
    );
    let w = weak.clone();
    it.set_global(
        "__veyraSwNavPreloadState",
        it.native("__veyraSwNavPreloadState", 1, move |it, _, args| {
            let scope = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let out = w
                .upgrade()
                .map(|r| r.nav_preload_state(&scope))
                .unwrap_or_else(|| error_json("InvalidStateError", "Registration not found."));
            Ok(Value::string(out))
        }),
    );
    let w = weak.clone();
    it.set_global(
        "__veyraSwSyncRegister",
        it.native("__veyraSwSyncRegister", 2, move |it, _, args| {
            let scope = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let tag = args.get(1).map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let out = w
                .upgrade()
                .map(|r| r.sync_register(&scope, &tag))
                .unwrap_or_else(|| error_json("InvalidStateError", "Registration not found."));
            Ok(Value::string(out))
        }),
    );
    let w = weak.clone();
    it.set_global(
        "__veyraSwSyncGetTags",
        it.native("__veyraSwSyncGetTags", 1, move |it, _, args| {
            let scope = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let out = w
                .upgrade()
                .map(|r| r.sync_get_tags(&scope))
                .unwrap_or_else(|| error_json("InvalidStateError", "Registration not found."));
            Ok(Value::string(out))
        }),
    );
    let w = weak.clone();
    it.set_global(
        "__veyraSwSyncUnregister",
        it.native("__veyraSwSyncUnregister", 2, move |it, _, args| {
            let scope = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let tag = args.get(1).map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let out = w
                .upgrade()
                .map(|r| r.sync_unregister(&scope, &tag))
                .unwrap_or_else(|| error_json("InvalidStateError", "Registration not found."));
            Ok(Value::string(out))
        }),
    );
    let w = weak.clone();
    it.set_global(
        "__veyraSwPeriodicRegister",
        it.native("__veyraSwPeriodicRegister", 3, move |it, _, args| {
            let scope = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let tag = args.get(1).map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let min_interval = args
                .get(2)
                .and_then(|v| v.as_f64().or_else(|| it.to_string(v).ok().and_then(|s| s.parse().ok())))
                .unwrap_or(0.0);
            let out = w
                .upgrade()
                .map(|r| r.periodic_register(&scope, &tag, min_interval))
                .unwrap_or_else(|| error_json("InvalidStateError", "Registration not found."));
            Ok(Value::string(out))
        }),
    );
    let w = weak.clone();
    it.set_global(
        "__veyraSwPeriodicGetTags",
        it.native("__veyraSwPeriodicGetTags", 1, move |it, _, args| {
            let scope = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let out = w
                .upgrade()
                .map(|r| r.periodic_get_tags(&scope))
                .unwrap_or_else(|| error_json("InvalidStateError", "Registration not found."));
            Ok(Value::string(out))
        }),
    );
    let w = weak.clone();
    it.set_global(
        "__veyraSwPeriodicUnregister",
        it.native("__veyraSwPeriodicUnregister", 2, move |it, _, args| {
            let scope = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let tag = args.get(1).map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let out = w
                .upgrade()
                .map(|r| r.periodic_unregister(&scope, &tag))
                .unwrap_or_else(|| error_json("InvalidStateError", "Registration not found."));
            Ok(Value::string(out))
        }),
    );
    let w = weak;
    it.set_global(
        "__veyraSwPreloadPoll",
        it.native("__veyraSwPreloadPoll", 1, move |it, _, args| {
            let token = args
                .first()
                .and_then(|v| v.as_f64().or_else(|| it.to_string(v).ok().and_then(|s| s.parse().ok())))
                .unwrap_or(0.0) as u64;
            let out = w
                .upgrade()
                .map(|r| r.preload_poll(token))
                .unwrap_or_else(|| json_stringify(&json_obj(vec![("state", Json::string("none"))])));
            Ok(Value::string(out))
        }),
    );
}

fn install_permission_natives(it: &mut Interp, weak: Weak<ServiceWorkerRegistry>, origin: String) {
    let w = weak.clone();
    let o = origin.clone();
    it.set_global(
        "__veyraPermissionsState",
        it.native("__veyraPermissionsState", 1, move |it, _, args| {
            let name = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let out = w
                .upgrade()
                .map(|r| r.permission_state(&o, &name))
                .unwrap_or_else(|| "granted".into());
            Ok(Value::string(out))
        }),
    );
    let w = weak;
    let o = origin;
    it.set_global(
        "__veyraPermissionsSetState",
        it.native("__veyraPermissionsSetState", 2, move |it, _, args| {
            let name = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let state = args.get(1).map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let ok = w
                .upgrade()
                .map(|r| r.set_permission_state(&o, &name, &state))
                .unwrap_or(false);
            Ok(Value::Bool(ok))
        }),
    );
}

fn install_cache_natives(
    it: &mut Interp,
    weak: Weak<ServiceWorkerRegistry>,
    origin: String,
    client: Arc<Client>,
) {
    cache_origin_closure(it, weak, origin, client);
}

/// Adds the page's `navigator.serviceWorker`, cache storage natives and the
/// Cache API JS shim. Called from `bindings::install` after the DOM globals.
pub fn install_page(it: &mut Interp, state: Rc<RefCell<crate::state::DomState>>) {
    let (registry, client_id, owner, origin, page_url, client, blobs) = {
        let s = state.borrow();
        let Some(registry) = s.service_workers.clone() else {
            return;
        };
        let client_id = s.sw_client_id;
        let owner = s.workers.borrow().owner();
        let origin = origin_of(&s.base.to_string());
        let page_url = s.base.to_string();
        let client = s
            .client
            .clone()
            .unwrap_or_else(|| Arc::new(Client::new().unwrap_or_default()));
        (registry, client_id, owner, origin, page_url, client, s.blob_urls.clone())
    };
    install_container_natives(it, &registry, client_id, owner, origin, page_url, client, blobs);
}

/// Adds `navigator.serviceWorker` to a dedicated worker global. The worker is
/// registered as a ServiceWorker client so it can observe controllerchange.
#[allow(clippy::too_many_arguments)]
pub fn install_worker_client(
    it: &mut Interp,
    registry: Arc<ServiceWorkerRegistry>,
    client_id: u64,
    owner: u64,
    origin: String,
    worker_url: String,
    client: Arc<Client>,
    blobs: Arc<BlobUrls>,
) {
    install_container_natives(it, &registry, client_id, owner, origin, worker_url, client, blobs);
}

#[allow(clippy::too_many_arguments)]
fn install_container_natives(
    it: &mut Interp,
    registry: &Arc<ServiceWorkerRegistry>,
    client_id: u64,
    owner: u64,
    origin: String,
    page_url: String,
    client: Arc<Client>,
    blobs: Arc<BlobUrls>,
) {
    let registry = registry.clone();
    cache_origin_closure(it, Arc::downgrade(&registry), origin.clone(), client.clone());

    let r = registry.clone();
    let page = page_url.clone();
    let c = client.clone();
    let b = blobs.clone();
    it.set_global(
        "__veyraSwRegister",
        it.native("__veyraSwRegister", 2, move |it, _, args| {
            let script = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let scope = match args.get(1) {
                Some(v) if !v.is_nullish() => Some(it.to_string(v)?),
                _ => None,
            };
            let out = r.register(&page, &script, scope.as_deref(), c.clone(), b.clone());
            Ok(Value::string(out))
        }),
    );
    let r = registry.clone();
    it.set_global(
        "__veyraSwUnregister",
        it.native("__veyraSwUnregister", 1, move |it, _, args| {
            let scope = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            Ok(Value::Bool(r.unregister(&scope)))
        }),
    );
    let r = registry.clone();
    let c = client.clone();
    let b = blobs.clone();
    it.set_global(
        "__veyraSwUpdate",
        it.native("__veyraSwUpdate", 1, move |it, _, args| {
            let scope = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let out = r.update(&scope, c.clone(), b.clone());
            Ok(Value::string(out))
        }),
    );
    let r = registry.clone();
    it.set_global(
        "__veyraSwRegistrationInfo",
        it.native("__veyraSwRegistrationInfo", 1, move |it, _, args| {
            let scope = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            Ok(Value::string(
                r.registration_info(&scope).unwrap_or_else(|| "null".into()),
            ))
        }),
    );
    let r = registry.clone();
    let page = page_url.clone();
    it.set_global(
        "__veyraSwGetRegistration",
        it.native("__veyraSwGetRegistration", 1, move |it, _, args| {
            let url = args
                .first()
                .filter(|v| !v.is_nullish())
                .map(|v| it.to_string(v))
                .transpose()?
                .unwrap_or_else(|| page.clone());
            let resolved = resolve_against(&page, &url);
            Ok(Value::string(
                r.registration_for_url(&resolved).unwrap_or_else(|| "null".into()),
            ))
        }),
    );
    let r = registry.clone();
    let page = page_url.clone();
    it.set_global(
        "__veyraSwGetRegistrations",
        it.native("__veyraSwGetRegistrations", 0, move |_, _, _| {
            Ok(Value::string(r.all_registrations(&page)))
        }),
    );
    let r = registry.clone();
    let page = page_url.clone();
    it.set_global(
        "__veyraSwActiveForPage",
        it.native("__veyraSwActiveForPage", 0, move |_, _, _| {
            Ok(Value::string(
                r.active_registration_for_url(&page).unwrap_or_else(|| "null".into()),
            ))
        }),
    );
    let r = registry.clone();
    it.set_global(
        "__veyraSwController",
        it.native("__veyraSwController", 0, move |_, _, _| {
            Ok(Value::string(r.controller_for_client(client_id)))
        }),
    );
    let r = registry.clone();
    it.set_global(
        "__veyraSwWorkerInfo",
        it.native("__veyraSwWorkerInfo", 1, move |it, _, args| {
            let id = args
                .first()
                .and_then(|v| v.as_f64().or_else(|| it.to_string(v).ok().and_then(|s| s.parse().ok())))
                .unwrap_or(0.0) as u64;
            Ok(Value::string(r.worker_info_by_id(id)))
        }),
    );
    let r = registry.clone();
    let hub = registry.hub();
    it.set_global(
        "__veyraSwPostMessage",
        it.native("__veyraSwPostMessage", 3, move |it, _, args| {
            let worker_id = args
                .first()
                .and_then(|v| v.as_f64().or_else(|| it.to_string(v).ok().and_then(|s| s.parse().ok())))
                .unwrap_or(0.0) as u64;
            let value = args.get(1).cloned().unwrap_or(Value::Undefined);
            let transfer = args.get(2).cloned().unwrap_or(Value::Undefined);
            let Some(target_owner) = r.worker_owner(worker_id) else {
                return Err(js_err("ServiceWorker is not running"));
            };
            let wire = encode_for_hub(it, &value, &transfer, hub.clone(), owner, target_owner)
                .map_err(|e| js_err(format!("postMessage: {e}")))?;
            if !r.send_message_to_worker(worker_id, wire, client_id) {
                return Err(js_err("ServiceWorker is not running"));
            }
            Ok(Value::Undefined)
        }),
    );
    install_registration_natives(it, Arc::downgrade(&registry));
    install_permission_natives(it, Arc::downgrade(&registry), origin.clone());

    // Runtime shim: Cache API plus the navigator.serviceWorker container.
    if let Err(e) = it.eval_script(SERVICE_PRELUDE_JS) {
        let _ = e;
    }
    for name in [
        "ServiceWorkerContainer",
        "ServiceWorkerRegistration",
        "ServiceWorker",
        "CacheStorage",
        "Cache",
        "caches",
    ] {
        if let Ok(v) = it.get_member(Value::Object(it.global.clone()), name) {
            it.set_global(name, v);
        }
    }
}

// ---------------------------------------------------------------------------
// Page message/controller delivery helper, called from worker::deliver_events
// ---------------------------------------------------------------------------

pub fn deliver_page_events(
    it: &mut Interp,
    registry: &Arc<ServiceWorkerRegistry>,
    client_id: u64,
) -> bool {
    // Let promise callbacks from the current turn run first so a tag that is
    // registered then unregistered in one chain never dispatches in between.
    if it.microtasks.is_empty() {
        registry.pump_sync();
        registry.pump_periodic();
    }
    let mut any = false;
    for event in registry.take_page_events(client_id) {
        match event {
            SwPageEvent::UpdateFound(scope) => {
                if let Some(f) = it.get_global("__veyraSwPageUpdateFound") {
                    if f.is_callable() {
                        let _ = it.call_value(&f, Value::Undefined, vec![Value::string(scope)]);
                        any = true;
                    }
                }
            }
            SwPageEvent::ControllerChange => {
                if let Some(f) = it.get_global("__veyraSwPageControllerChange") {
                    if f.is_callable() {
                        let _ = it.call_value(&f, Value::Undefined, vec![]);
                        any = true;
                    }
                }
            }
            SwPageEvent::Message(wire) => {
                if let Ok((data, ports)) = decode_wire(it, &wire) {
                    if let Some(f) = it.get_global("__veyraSwPageMessage") {
                        if f.is_callable() {
                            let ports_val = it.array_from(ports);
                            let _ = it.call_value(&f, Value::Undefined, vec![data, ports_val]);
                            any = true;
                        }
                    }
                }
            }
        }
    }
    any
}
