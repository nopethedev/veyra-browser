//! The first extension runtime slice: unpacked packages, a background event
//! loop, isolated content-script worlds and a small `chrome.*` bridge.
//!
//! This is intentionally not the full WebExtensions implementation. It is the
//! narrow vertical slice that proves the execution model. Unsupported APIs
//! are absent rather than pretending to work; `docs/HANDOFF.md` records that.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use veyra_common::json::{self, Json};
use veyra_ext::{ExtensionPackage, ExtensionStorage, LoadError};
use veyra_js::value::{array_values, define, own_keys};
use veyra_js::{Interp, JsError, NullHost, Value};

use crate::page::Page;

pub struct ExtensionHost {
    storage_root: Option<PathBuf>,
    instances: Vec<ExtensionInstance>,
    /// Background initialization and content-script failures. They are kept
    /// instead of aborting the page, so the extension can be inspected.
    pub errors: Vec<String>,
    /// Cooperative MV3 idle timeout. A background world is dropped after this
    /// much inactivity and re-evaluated on the next message.
    idle_timeout: Duration,
    ports: HashMap<u64, PortState>,
    next_port: u64,
}

struct PortState {
    name: String,
    extension_id: String,
    page_url: String,
    to_background: Vec<String>,
    to_content: Vec<String>,
    closed: bool,
}

pub struct ExtensionInstance {
    pub package: ExtensionPackage,
    storage: Rc<RefCell<ExtensionStorage>>,
    background: Option<Interp>,
    background_listeners: Rc<RefCell<Vec<Value>>>,
    connect_listeners: Rc<RefCell<Vec<Value>>>,
    pub background_running: bool,
    pub enabled: bool,
    persistent: bool,
    last_activity: Instant,
}

#[derive(Clone, Debug)]
pub struct ExtensionInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub manifest_version: u32,
    pub enabled: bool,
    pub background_running: bool,
    pub persistent_background: bool,
}

impl ExtensionHost {
    pub fn new(storage_root: Option<PathBuf>) -> Rc<RefCell<ExtensionHost>> {
        Rc::new(RefCell::new(ExtensionHost {
            storage_root,
            instances: Vec::new(),
            errors: Vec::new(),
            idle_timeout: Duration::from_secs(30),
            ports: HashMap::new(),
            next_port: 1,
        }))
    }

    pub fn set_idle_timeout(&mut self, timeout: Duration) {
        self.idle_timeout = timeout;
    }

    /// Drop a background world without touching its storage. This is the
    /// suspend half of the cooperative MV3 lifecycle.
    pub fn suspend_background(&mut self, id: &str) {
        if let Some(inst) = self.instance_mut(id) {
            if let Some(mut background) = inst.background.take() {
                background.shutdown();
            }
            inst.background_running = false;
            inst.background_listeners.borrow_mut().clear();
        }
    }

    /// Run due timers in live background worlds. The interpreter is taken out
    /// of the host while it runs, because a port poll timer may call back into
    /// the host to drain its queue.
    pub fn pump_backgrounds(host: &Rc<RefCell<ExtensionHost>>) {
        let ids: Vec<String> = host
            .borrow()
            .instances
            .iter()
            .filter(|i| i.enabled && i.background_running && i.background.is_some())
            .map(|i| i.package.id.clone())
            .collect();
        for id in ids {
            let mut background = {
                let mut h = host.borrow_mut();
                h.instance_mut(&id).and_then(|i| i.background.take())
            };
            let Some(bg) = background.as_mut() else { continue };
            let now = bg.now + 16.0;
            let ran = bg.run_due_timers(now).unwrap_or(0);
            let _ = bg.run_microtasks();
            let mut h = host.borrow_mut();
            if let Some(inst) = h.instance_mut(&id) {
                if inst.enabled {
                    inst.background = background;
                    if ran > 0 {
                        inst.last_activity = Instant::now();
                    }
                } else if let Some(mut bg) = background {
                    bg.shutdown();
                }
            }
        }
    }

    /// Called from the browser frame loop. It only suspends; waking is driven
    /// by an incoming message so a suspended world never runs on its own.
    pub fn tick(&mut self) {
        let timeout = self.idle_timeout;
        let idle: Vec<String> = self
            .instances
            .iter()
            .filter(|i| i.enabled && !i.persistent && i.background_running && i.last_activity.elapsed() >= timeout)
            .map(|i| i.package.id.clone())
            .collect();
        for id in idle {
            self.suspend_background(&id);
        }
    }

    /// The manager-facing view. It is stable enough for the shell and CLI to
    /// list extensions without reaching into their JavaScript state.
    pub fn list(&self) -> Vec<ExtensionInfo> {
        self.instances
            .iter()
            .map(|i| ExtensionInfo {
                id: i.package.id.clone(),
                name: i.package.manifest.name.clone(),
                version: i.package.manifest.version.clone(),
                manifest_version: i.package.manifest.manifest_version,
                enabled: i.enabled,
                background_running: i.background_running,
                persistent_background: i.persistent,
            })
            .collect()
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> bool {
        if let Some(inst) = self.instance_mut(id) {
            inst.enabled = enabled;
            if !enabled {
                if let Some(mut background) = inst.background.take() {
                    background.shutdown();
                }
                inst.background_running = false;
                inst.background_listeners.borrow_mut().clear();
                inst.connect_listeners.borrow_mut().clear();
            }
            true
        } else {
            false
        }
    }

    pub fn uninstall(&mut self, id: &str) -> bool {
        let Some(pos) = self.instances.iter().position(|i| i.package.id == id) else {
            return false;
        };
        let mut removed = self.instances.remove(pos);
        if let Some(mut background) = removed.background.take() {
            background.shutdown();
        }
        removed.storage.borrow().delete();
        true
    }

    pub fn set_storage_root(&mut self, root: Option<PathBuf>) {
        self.storage_root = root;
    }

    pub fn load_unpacked(
        host: &Rc<RefCell<ExtensionHost>>,
        dir: impl AsRef<std::path::Path>,
    ) -> Result<String, String> {
        let package = ExtensionPackage::load_unpacked(dir).map_err(|e| e.to_string())?;
        register_package(host, package)
    }

    /// Install a signed CRX3 package under `root` and load it. The package is
    /// verified and its ID derived from the signing key before extraction, so
    /// a tampered archive or a key that disagrees with the signed ID never
    /// reaches the extension loader.
    pub fn load_crx(
        host: &Rc<RefCell<ExtensionHost>>,
        bytes: &[u8],
        root: Option<PathBuf>,
    ) -> Result<String, String> {
        let inspection = veyra_ext::crx::parse_and_verify(bytes).map_err(|e| e.to_string())?;
        if host.borrow().instance(&inspection.id).is_some() {
            return Err(format!("extension {} is already installed", inspection.id));
        }
        let root = root
            .unwrap_or_else(|| std::env::temp_dir().join("veyra-extensions"))
            .join("extensions");
        let dir = root.join(&inspection.id);
        let installed = veyra_ext::install_crx(bytes, &dir).map_err(|e| e.to_string())?;
        register_package(host, installed.package)
    }

    pub fn instances(&self) -> impl Iterator<Item = &ExtensionInstance> {
        self.instances.iter()
    }

    pub fn instance(&self, id: &str) -> Option<&ExtensionInstance> {
        self.instances.iter().find(|i| i.package.id == id)
    }

    pub fn summary(&self) -> Vec<String> {
        self.instances
            .iter()
            .map(|i| {
                format!(
                    "{} {} ({}){}",
                    i.package.manifest.name,
                    i.package.manifest.version,
                    i.package.id,
                    if i.background_running {
                        ", background running"
                    } else {
                        ", no background"
                    }
                )
            })
            .collect()
    }
}

impl ExtensionInstance {
    pub fn dispatch_message(
        &mut self,
        message_json: &str,
        sender_url: &str,
    ) -> Option<String> {
        let Some(background) = self.background.as_mut() else { return None };
        let message = background.json_parse(message_json).ok()?;
        let sender = background.object();
        if let Some(o) = sender.as_object() {
            define(o, "id", Value::string(self.package.id.clone()));
            define(o, "url", Value::string(sender_url.to_string()));
        }
        let response: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let response_cb = response.clone();
        let send_response = background.native("sendResponse", 1, move |it, _, args| {
            let value = args.first().cloned().unwrap_or(Value::Undefined);
            if let Ok(text) = it.json_stringify(&value) {
                *response_cb.borrow_mut() = Some(text);
            }
            Ok(Value::Undefined)
        });
        let listeners = self.background_listeners.borrow().clone();
        for listener in listeners {
            if let Err(e) = background.call_value(
                &listener,
                Value::Undefined,
                vec![message.clone(), sender.clone(), send_response.clone()],
            ) {
                // A listener throwing must not stop the remaining listeners or
                // take down the browser; the error is exposed on the host.
                eprintln!("[extension {}] onMessage: {e}", self.package.id);
            }
        }
        // Async sendResponse is delivered in this cooperative model by
        // draining microtasks and already-due 0ms timers after the listener
        // returns. A response scheduled with a long timer is not waited for.
        let _ = background.run_microtasks();
        let now = background.now + 1_000.0;
        let _ = background.run_due_timers(now);
        let out = response.borrow().clone();
        out
    }

    pub fn storage_json(&self) -> Json {
        self.storage.borrow().as_object()
    }

    pub fn storage_handle(&self) -> Rc<RefCell<ExtensionStorage>> {
        self.storage.clone()
    }
}

fn wake_background(host: &Rc<RefCell<ExtensionHost>>, id: &str) -> Result<(), String> {
    {
        let mut h = host.borrow_mut();
        if let Some(inst) = h.instance_mut(id) {
            inst.background_listeners.borrow_mut().clear();
            inst.connect_listeners.borrow_mut().clear();
            inst.background_running = false;
        }
    }
    init_background(host, id)
}

/// Deliver a content-script message, waking a suspended background world
/// first. This is the event that drives the cooperative suspend/wake model.
pub fn send_message(
    host: &Rc<RefCell<ExtensionHost>>,
    id: &str,
    message: &str,
    sender_url: &str,
) -> Option<String> {
    let (running, enabled) = host
        .borrow()
        .instance(id)
        .map(|i| (i.background_running, i.enabled))
        .unwrap_or((false, false));
    if !enabled {
        return None;
    }
    if !running && wake_background(host, id).is_err() {
        return None;
    }
    let mut host = host.borrow_mut();
    let inst = host.instance_mut(id)?;
    inst.last_activity = Instant::now();
    inst.dispatch_message(message, sender_url)
}

fn init_background(host: &Rc<RefCell<ExtensionHost>>, id: &str) -> Result<(), String> {
    let package = {
        let h = host.borrow();
        let Some(instance) = h.instance(id) else { return Ok(()) };
        if !instance.enabled {
            return Ok(());
        }
        instance.package.clone()
    };
    let scripts = package.background_scripts();
    if scripts.is_empty() {
        return Ok(());
    }
    let mut interp = Interp::new(Box::new(NullHost::default()));
    interp.extension_csp = true;
    let (listeners, connect_listeners, storage) = {
        let h = host.borrow();
        h.instance(id)
            .map(|i| (i.background_listeners.clone(), i.connect_listeners.clone(), i.storage.clone()))
            .unwrap_or_else(|| (Rc::new(RefCell::new(Vec::new())), Rc::new(RefCell::new(Vec::new())), Rc::new(RefCell::new(ExtensionStorage::new(None, id)))))
    };
    install_api(
        &mut interp,
        host.clone(),
        id,
        "",
        true,
        listeners.clone(),
        connect_listeners,
        storage.clone(),
    );
    let module = package
        .manifest
        .background
        .as_ref()
        .map(|b| b.module)
        .unwrap_or(false);
    let mut first_error = None;
    for (path, source) in scripts {
        interp.note_source(&path, &source);
        let result: Result<(), JsError> = if module {
            match crate::extensions::parse_module_source(&source) {
                Ok(m) => interp.eval_module(&m, &HashMap::new(), &path).map(|_| ()),
                Err(e) => Err(JsError::syntax_error(e)),
            }
        } else {
            interp.eval_script(&source).map(|_| ())
        };
        if let Err(e) = result {
            let msg = format!("{}: {e}", path);
            if first_error.is_none() {
                first_error = Some(msg.clone());
            }
            host.borrow_mut().errors.push(format!("background {id}: {msg}"));
        }
    }
    let failed = first_error.is_some();
    {
        let mut h = host.borrow_mut();
        if let Some(inst) = h.instance_mut(id) {
            inst.background = Some(interp);
            inst.background_running = !failed;
        }
    }
    if let Some(err) = first_error {
        return Err(format!("background for {id} failed: {err}"));
    }
    Ok(())
}

fn parse_module_source(source: &str) -> Result<veyra_js::ast::ModuleAst, String> {
    veyra_js::parser::parse_module(source).map_err(|e| format!("{} at line {}", e.message, e.line))
}

fn storage_put(it: &mut Interp, result: &Value, key: &str, value: Json) -> Result<(), JsError> {
    let value = it.json_parse(&value.stringify_pretty())?;
    if let Some(obj) = result.as_object() {
        define(obj, key, value);
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PortSide {
    Content,
    Background,
}

fn drain_port_messages(
    it: &mut Interp,
    host: &Rc<RefCell<ExtensionHost>>,
    port_id: u64,
    side: PortSide,
    listeners: &Rc<RefCell<Vec<Value>>>,
) -> Result<(), JsError> {
    let queued = host
        .borrow_mut()
        .take_port_messages(port_id, side == PortSide::Background);
    for text in queued {
        let message = it.json_parse(&text)?;
        for listener in listeners.borrow().clone() {
            it.call_value(&listener, Value::Undefined, vec![message.clone(), Value::Undefined])?;
        }
    }
    Ok(())
}

fn make_port_object(
    it: &mut Interp,
    host: Rc<RefCell<ExtensionHost>>,
    port_id: u64,
    side: PortSide,
) -> Value {
    let (name, extension_id, page_url) = host
        .borrow()
        .ports
        .get(&port_id)
        .map(|p| (p.name.clone(), p.extension_id.clone(), p.page_url.clone()))
        .unwrap_or_default();
    let port = it.object();
    let Some(obj) = port.as_object() else { return port };
    define(obj, "name", Value::string(name));
    define(
        obj,
        "sender",
        {
            let sender = it.object();
            if let Some(s) = sender.as_object() {
                define(s, "id", Value::string(extension_id));
                define(s, "url", Value::string(page_url));
            }
            sender
        },
    );

    let post_host = host.clone();
    define(
        obj,
        "postMessage",
        it.native("postMessage", 1, move |it, _, args| {
            if let Some(message) = args.first() {
                let text = it.json_stringify(message)?;
                post_host
                    .borrow_mut()
                    .port_post(port_id, side == PortSide::Background, text);
            }
            Ok(Value::Undefined)
        }),
    );

    let message_listeners: Rc<RefCell<Vec<Value>>> = Rc::new(RefCell::new(Vec::new()));
    let disconnect_listeners: Rc<RefCell<Vec<Value>>> = Rc::new(RefCell::new(Vec::new()));
    let timer_id: Rc<Cell<f64>> = Rc::new(Cell::new(0.0));
    let notified_disconnect = Rc::new(Cell::new(false));

    let on_message = it.object();
    if let Some(events) = on_message.as_object() {
        let store = message_listeners.clone();
        let add_host = host.clone();
        define(
            events,
            "addListener",
            it.native("addListener", 1, move |it, _, args| {
                if let Some(cb) = args.first().filter(|v| v.is_callable()) {
                    store.borrow_mut().push(cb.clone());
                    drain_port_messages(it, &add_host, port_id, side, &store)?;
                }
                Ok(Value::Undefined)
            }),
        );
        let store = message_listeners.clone();
        define(
            events,
            "removeListener",
            it.native("removeListener", 1, move |_, _, args| {
                let Some(cb) = args.first() else { return Ok(Value::Undefined) };
                store.borrow_mut().retain(|v| !v.same_value_zero(cb));
                Ok(Value::Undefined)
            }),
        );
    }
    define(obj, "onMessage", on_message);

    let on_disconnect = it.object();
    if let Some(events) = on_disconnect.as_object() {
        let store = disconnect_listeners.clone();
        define(
            events,
            "addListener",
            it.native("addListener", 1, move |_, _, args| {
                if let Some(cb) = args.first().filter(|v| v.is_callable()) {
                    store.borrow_mut().push(cb.clone());
                }
                Ok(Value::Undefined)
            }),
        );
        let store = disconnect_listeners.clone();
        define(
            events,
            "removeListener",
            it.native("removeListener", 1, move |_, _, args| {
                let Some(cb) = args.first() else { return Ok(Value::Undefined) };
                store.borrow_mut().retain(|v| !v.same_value_zero(cb));
                Ok(Value::Undefined)
            }),
        );
    }
    define(obj, "onDisconnect", on_disconnect);

    let disconnect_host = host.clone();
    let disconnect_timer = timer_id.clone();
    define(
        obj,
        "disconnect",
        it.native("disconnect", 0, move |it, _, _| {
            disconnect_host.borrow_mut().disconnect_port(port_id);
            let id = disconnect_timer.get();
            if id != 0.0 {
                it.clear_timer(id);
            }
            Ok(Value::Undefined)
        }),
    );

    // A 1ms cooperative poll. Background worlds and content worlds each have
    // their own timer queue, but the queue itself lives on the host, so no JS
    // value ever crosses worlds.
    let poll_host = host.clone();
    let poll_messages = message_listeners.clone();
    let poll_disconnects = disconnect_listeners.clone();
    let poll_timer = timer_id.clone();
    let poll_notified = notified_disconnect.clone();
    let poll = it.native("portPoll", 0, move |it, _, _| {
        drain_port_messages(it, &poll_host, port_id, side, &poll_messages)?;
        let closed = poll_host.borrow_mut().port_closed(port_id);
        if closed && !poll_notified.get() {
            poll_notified.set(true);
            for listener in poll_disconnects.borrow().clone() {
                let detail = it.object();
                if let Some(d) = detail.as_object() {
                    define(d, "name", Value::string("disconnected"));
                }
                it.call_value(&listener, Value::Undefined, vec![detail])?;
            }
            let id = poll_timer.get();
            if id != 0.0 {
                it.clear_timer(id);
            }
        }
        Ok(Value::Undefined)
    });
    let id = it.add_timer(poll, 1.0, true, Vec::new());
    timer_id.set(id);
    port
}

fn open_port(
    host: &Rc<RefCell<ExtensionHost>>,
    extension_id: &str,
    name: &str,
    page_url: &str,
) -> Result<u64, String> {
    let (running, enabled) = host
        .borrow()
        .instance(extension_id)
        .map(|i| (i.background_running, i.enabled))
        .unwrap_or((false, false));
    if !enabled {
        return Err(format!("extension {extension_id} is disabled"));
    }
    if !running {
        wake_background(host, extension_id)?;
    }
    let port_id = host.borrow_mut().alloc_port(name, extension_id, page_url);
    // Take the background interpreter out while the onConnect listeners run:
    // a listener is allowed to call port.postMessage, which borrows the host.
    let (mut background, listeners) = {
        let mut h = host.borrow_mut();
        let Some(inst) = h.instance_mut(extension_id) else {
            return Err(format!("extension {extension_id} is not loaded"));
        };
        let listeners = inst.connect_listeners.borrow().clone();
        (inst.background.take(), listeners)
    };
    if let Some(bg) = background.as_mut() {
        let port = make_port_object(bg, host.clone(), port_id, PortSide::Background);
        for listener in listeners {
            if let Err(e) = bg.call_value(&listener, Value::Undefined, vec![port.clone()]) {
                host.borrow_mut()
                    .errors
                    .push(format!("background {extension_id} onConnect: {e}"));
            }
        }
        let _ = bg.run_microtasks();
    }
    if let Some(bg) = background {
        if let Some(inst) = host.borrow_mut().instance_mut(extension_id) {
            inst.background = Some(bg);
        }
    }
    Ok(port_id)
}

/// Install the shared `chrome.*` / `browser.*` compatibility object in one
/// JavaScript world. Background and content scripts get the same bridge; only
/// their sender URL and listener store differ.
pub fn install_api(
    it: &mut Interp,
    host: Rc<RefCell<ExtensionHost>>,
    id: &str,
    page_url: &str,
    is_background: bool,
    listeners: Rc<RefCell<Vec<Value>>>,
    connect_listeners: Rc<RefCell<Vec<Value>>>,
    storage_values: Rc<RefCell<ExtensionStorage>>,
) {
    let extension_id = id.to_string();
    let page_url = page_url.to_string();

    let manifest_text = host
        .borrow()
        .instance(id)
        .map(|i| i.package.manifest.text.clone())
        .unwrap_or_else(|| "{}".to_string());

    let runtime = it.object();
    if let Some(o) = runtime.as_object() {
        define(o, "id", Value::string(extension_id.clone()));
        let manifest_json = manifest_text.clone();
        define(
            o,
            "getManifest",
            it.native("getManifest", 0, move |it, _, _| {
                it.json_parse(&manifest_json).or_else(|_| Ok(it.object()))
            }),
        );
        let ext_id = extension_id.clone();
        define(
            o,
            "getURL",
            it.native("getURL", 1, move |it, _, args| {
                let path = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
                Ok(Value::string(format!(
                    "chrome-extension://{ext_id}/{}",
                    path.trim_start_matches('/')
                )))
            }),
        );

        let on_message = it.object();
        if let Some(e) = on_message.as_object() {
            let store = listeners.clone();
            define(
                e,
                "addListener",
                it.native("addListener", 1, move |_, _, args| {
                    if let Some(cb) = args.first().filter(|v| v.is_callable()) {
                        store.borrow_mut().push(cb.clone());
                    }
                    Ok(Value::Undefined)
                }),
            );
            let store = listeners.clone();
            define(
                e,
                "removeListener",
                it.native("removeListener", 1, move |_, _, args| {
                    let Some(cb) = args.first() else { return Ok(Value::Undefined) };
                    store.borrow_mut().retain(|v| !v.same_value_zero(cb));
                    Ok(Value::Undefined)
                }),
            );
        }
        define(o, "onMessage", on_message);

        let on_connect = it.object();
        if let Some(e) = on_connect.as_object() {
            let store = connect_listeners.clone();
            define(
                e,
                "addListener",
                it.native("addListener", 1, move |_, _, args| {
                    if let Some(cb) = args.first().filter(|v| v.is_callable()) {
                        store.borrow_mut().push(cb.clone());
                    }
                    Ok(Value::Undefined)
                }),
            );
            let store = connect_listeners.clone();
            define(
                e,
                "removeListener",
                it.native("removeListener", 1, move |_, _, args| {
                    let Some(cb) = args.first() else { return Ok(Value::Undefined) };
                    store.borrow_mut().retain(|v| !v.same_value_zero(cb));
                    Ok(Value::Undefined)
                }),
            );
        }
        define(o, "onConnect", on_connect);

        let connect_host = host.clone();
        let connect_id = extension_id.clone();
        let connect_url = page_url.clone();
        define(
            o,
            "connect",
            it.native("connect", 1, move |it, _, args| {
                let name = match args.first() {
                    Some(Value::String(name)) => name.to_string(),
                    Some(Value::Object(obj)) => {
                        let value = it.get_member(Value::Object(obj.clone()), "name")?;
                        if value.is_undefined() {
                            String::new()
                        } else {
                            it.to_string(&value)?
                        }
                    }
                    Some(value) if !value.is_undefined() => it.to_string(value)?,
                    _ => String::new(),
                };
                let port_id = open_port(&connect_host, &connect_id, &name, &connect_url)
                    .map_err(JsError::type_error)?;
                Ok(make_port_object(it, connect_host.clone(), port_id, PortSide::Content))
            }),
        );

        let bridge = host.clone();
        let send_id = extension_id.clone();
        let sender_url = page_url.clone();
        let background = is_background;
        define(
            o,
            "sendMessage",
            it.native("sendMessage", 2, move |it, _, args| {
                let Some(message) = args.first() else { return Ok(Value::Undefined) };
                let callback = args
                    .iter()
                    .skip(1)
                    .find(|v| v.is_callable())
                    .cloned();
                if background {
                    // A background script talking to itself has no useful
                    // recipient in this slice. Returning undefined is explicit.
                    return Ok(Value::Undefined);
                }
                let text = it.json_stringify(message)?;
                let response = send_message(&bridge, &send_id, &text, &sender_url);
                let value = match response {
                    Some(text) => it.json_parse(&text)?,
                    None => Value::Undefined,
                };
                if let Some(cb) = callback {
                    it.call_value(&cb, Value::Undefined, vec![value])?;
                    Ok(Value::Undefined)
                } else {
                    // MV3 and Firefox-style callers expect a promise when no
                    // callback is supplied. The cooperative pump has already
                    // run, so resolve it with the response (or undefined).
                    let (promise, data) = it.new_promise();
                    it.resolve_promise(&data, value);
                    Ok(promise)
                }
            }),
        );
    }

    let storage = it.object();
    if let Some(o) = storage.as_object() {
        let local = it.object();
        if let Some(lo) = local.as_object() {
            let get_store = storage_values.clone();
            define(
                lo,
                "get",
                it.native("get", 2, move |it, _, args| {
                    let keys = args.first().cloned().unwrap_or(Value::Null);
                    let callback = args.iter().skip(1).find(|v| v.is_callable()).cloned();
                    let result = it.object();
                    match keys {
                        Value::Null | Value::Undefined => {
                            let all = get_store.borrow().as_object();
                            if let Json::Obj(entries) = all {
                                for (key, value) in entries {
                                    storage_put(it, &result, &key, value)?;
                                }
                            }
                        }
                        Value::String(key) => {
                            let value = get_store.borrow().get(&key).cloned();
                            if let Some(value) = value {
                                storage_put(it, &result, &key, value)?;
                            }
                        }
                        Value::Object(obj) => {
                            // An object argument is a defaults object in Chrome.
                            for key in own_keys(&obj) {
                                let default = it.get_member(Value::Object(obj.clone()), &key)?;
                                let stored = get_store.borrow().get(&key).cloned();
                                if let Some(stored) = stored {
                                    storage_put(it, &result, &key, stored)?;
                                } else if !default.is_undefined() {
                                    if let Some(obj) = result.as_object() {
                                        define(obj, &key, default);
                                    }
                                }
                            }
                        }
                        other => {
                            if let Some(items) = array_values(&other) {
                                for item in items {
                                    let key = it.to_string(&item)?;
                                    let value = get_store.borrow().get(&key).cloned();
                                    if let Some(value) = value {
                                        storage_put(it, &result, &key, value)?;
                                    }
                                }
                            }
                        }
                    }
                    if let Some(cb) = callback {
                        it.call_value(&cb, Value::Undefined, vec![result.clone()])?;
                    }
                    Ok(result)
                }),
            );

            let set_store = storage_values.clone();
            define(
                lo,
                "set",
                it.native("set", 2, move |it, _, args| {
                    let Some(input) = args.first() else { return Ok(Value::Undefined) };
                    let callback = args.iter().skip(1).find(|v| v.is_callable()).cloned();
                    if let Some(obj) = input.as_object() {
                        for key in own_keys(obj) {
                            let value = it.get_member(Value::Object(obj.clone()), &key)?;
                            if value.is_undefined() {
                                continue;
                            }
                            let text = it.json_stringify(&value)?;
                            if let Ok(json) = json::parse(&text) {
                                set_store.borrow_mut().set(&key, json);
                            }
                        }
                    }
                    if let Some(cb) = callback {
                        it.call_value(&cb, Value::Undefined, vec![])?;
                    }
                    Ok(Value::Undefined)
                }),
            );

            let remove_store = storage_values.clone();
            define(
                lo,
                "remove",
                it.native("remove", 2, move |it, _, args| {
                    if let Some(key) = args.first() {
                        let key = it.to_string(key)?;
                        remove_store.borrow_mut().remove(&key);
                    }
                    Ok(Value::Undefined)
                }),
            );

            let clear_store = storage_values.clone();
            define(
                lo,
                "clear",
                it.native("clear", 1, move |_, _, _| {
                    clear_store.borrow_mut().clear();
                    Ok(Value::Undefined)
                }),
            );
        }
        define(o, "local", local.clone());
        // There is no sync service in this slice. Exposing the local store
        // under the sync name keeps extensions from crashing, but the UI and
        // HANDOFF label it as local-only rather than pretending it syncs.
        define(o, "sync", local);
    }

    let chrome = it.object();
    if let Some(o) = chrome.as_object() {
        define(o, "runtime", runtime.clone());
        define(o, "storage", storage.clone());
    }
    it.set_global("chrome", chrome.clone());
    // Firefox's promise namespace is deliberately the same object for this
    // slice: the APIs installed here have callback semantics, so pretending
    // the calls return promises would be worse than exposing the callback API.
    it.set_global("browser", chrome);
}

impl ExtensionHost {
    fn instance_mut(&mut self, id: &str) -> Option<&mut ExtensionInstance> {
        self.instances.iter_mut().find(|i| i.package.id == id)
    }

    fn alloc_port(&mut self, name: &str, extension_id: &str, page_url: &str) -> u64 {
        let id = self.next_port;
        self.next_port += 1;
        self.ports.insert(
            id,
            PortState {
                name: name.to_string(),
                extension_id: extension_id.to_string(),
                page_url: page_url.to_string(),
                to_background: Vec::new(),
                to_content: Vec::new(),
                closed: false,
            },
        );
        id
    }

    fn port_post(&mut self, id: u64, from_background: bool, text: String) {
        let Some(port) = self.ports.get_mut(&id) else { return };
        if port.closed {
            return;
        }
        if from_background {
            port.to_content.push(text);
        } else {
            port.to_background.push(text);
        }
    }

    fn take_port_messages(&mut self, id: u64, from_background: bool) -> Vec<String> {
        let Some(port) = self.ports.get_mut(&id) else { return Vec::new() };
        if from_background {
            std::mem::take(&mut port.to_background)
        } else {
            std::mem::take(&mut port.to_content)
        }
    }

    fn disconnect_port(&mut self, id: u64) {
        if let Some(port) = self.ports.get_mut(&id) {
            port.closed = true;
        }
    }

    fn port_closed(&mut self, id: u64) -> bool {
        self.ports.get(&id).map(|p| p.closed).unwrap_or(true)
    }
}

/// Attach every matching content script to a freshly built page. The page owns
/// the isolated `Interp`; the host owns the persistent background runtime.
pub fn attach_page(host: &Rc<RefCell<ExtensionHost>>, page: &mut Page) {
    let url = page.url.to_string();
    let (styles, scripts) = {
        let host = host.borrow();
        let mut styles = Vec::new();
        let mut scripts = Vec::new();
        for instance in host.instances() {
            let inst = instance;
            if !inst.enabled {
                continue;
            }
            for script in inst.package.manifest.content_scripts_for(&url) {
                for path in &script.css {
                    if let Ok(source) = inst.package.read_script(path) {
                        styles.push((inst.package.id.clone(), path.clone(), source));
                    }
                }
                for path in &script.js {
                    if let Ok(source) = inst.package.read_script(path) {
                        scripts.push((inst.package.id.clone(), path.clone(), source));
                    }
                }
            }
        }
        (styles, scripts)
    };
    for (id, path, source) in styles {
        page.add_extension_css(&source);
        let _ = id;
        let _ = path;
    }
    for (id, path, source) in scripts {
        let name = format!("{id}:{path}");
        if let Err(e) = page.run_extension_script(&source, &name, host.clone(), &id, &url) {
            host.borrow_mut().errors.push(format!("content {name}: {e}"));
        }
    }
}

/// Convert a load error into the text shown by the shell/CLI. Kept here so the
/// installer has one place to grow when CRX3 and XPI land.
pub fn load_error_text(error: LoadError) -> String {
    error.to_string()
}

fn register_package(
    host: &Rc<RefCell<ExtensionHost>>,
    package: ExtensionPackage,
) -> Result<String, String> {
    let id = package.id.clone();
    if host.borrow().instance(&id).is_some() {
        return Err(format!("extension {id} is already installed"));
    }
    let persistent = package
        .manifest
        .background
        .as_ref()
        .map(|b| b.persistent)
        .unwrap_or(false);
    let storage_root = host.borrow().storage_root.clone();
    let instance = ExtensionInstance {
        package,
        storage: Rc::new(RefCell::new(ExtensionStorage::new(storage_root, &id))),
        background: None,
        background_listeners: Rc::new(RefCell::new(Vec::new())),
        connect_listeners: Rc::new(RefCell::new(Vec::new())),
        background_running: false,
        enabled: true,
        persistent,
        last_activity: Instant::now(),
    };
    host.borrow_mut().instances.push(instance);
    init_background(host, &id)?;
    Ok(id)
}
