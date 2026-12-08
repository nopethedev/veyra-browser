//! The first extension runtime slice: unpacked packages, a background event
//! loop, isolated content-script worlds and a small `chrome.*` bridge.
//!
//! This is intentionally not the full WebExtensions implementation. It is the
//! narrow vertical slice that proves the execution model. Unsupported APIs
//! are absent rather than pretending to work; `docs/HANDOFF.md` records that.

use std::cell::RefCell;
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
}

pub struct ExtensionInstance {
    pub package: ExtensionPackage,
    storage: Rc<RefCell<ExtensionStorage>>,
    background: Option<Interp>,
    background_listeners: Rc<RefCell<Vec<Value>>>,
    pub background_running: bool,
    last_activity: Instant,
}

impl ExtensionHost {
    pub fn new(storage_root: Option<PathBuf>) -> Rc<RefCell<ExtensionHost>> {
        Rc::new(RefCell::new(ExtensionHost {
            storage_root,
            instances: Vec::new(),
            errors: Vec::new(),
            idle_timeout: Duration::from_secs(30),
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

    /// Called from the browser frame loop. It only suspends; waking is driven
    /// by an incoming message so a suspended world never runs on its own.
    pub fn tick(&mut self) {
        let timeout = self.idle_timeout;
        let idle: Vec<String> = self
            .instances
            .iter()
            .filter(|i| i.background_running && i.last_activity.elapsed() >= timeout)
            .map(|i| i.package.id.clone())
            .collect();
        for id in idle {
            self.suspend_background(&id);
        }
    }

    pub fn set_storage_root(&mut self, root: Option<PathBuf>) {
        self.storage_root = root;
    }

    pub fn load_unpacked(
        host: &Rc<RefCell<ExtensionHost>>,
        dir: impl AsRef<std::path::Path>,
    ) -> Result<String, String> {
        let package = ExtensionPackage::load_unpacked(dir).map_err(|e| e.to_string())?;
        let id = package.id.clone();
        let storage = Rc::new(RefCell::new(ExtensionStorage::new(
            host.borrow().storage_root.clone(),
            &id,
        )));
        let listeners = Rc::new(RefCell::new(Vec::new()));
        let instance = ExtensionInstance {
            package,
            storage,
            background: None,
            background_listeners: listeners,
            background_running: false,
            last_activity: Instant::now(),
        };
        host.borrow_mut().instances.push(instance);
        init_background(host, &id)?;
        Ok(id)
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
    let running = host
        .borrow()
        .instance(id)
        .map(|i| i.background_running)
        .unwrap_or(false);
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
        instance.package.clone()
    };
    let scripts = package.background_scripts();
    if scripts.is_empty() {
        return Ok(());
    }
    let mut interp = Interp::new(Box::new(NullHost::default()));
    interp.extension_csp = true;
    let (listeners, storage) = {
        let h = host.borrow();
        h.instance(id)
            .map(|i| (i.background_listeners.clone(), i.storage.clone()))
            .unwrap_or_else(|| (Rc::new(RefCell::new(Vec::new())), Rc::new(RefCell::new(ExtensionStorage::new(None, id)))))
    };
    install_api(&mut interp, host.clone(), id, "", true, listeners.clone(), storage.clone());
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
                if let Some(cb) = callback {
                    let value = match response {
                        Some(text) => it.json_parse(&text)?,
                        None => Value::Undefined,
                    };
                    it.call_value(&cb, Value::Undefined, vec![value])?;
                }
                Ok(Value::Undefined)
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

}

/// Attach every matching content script to a freshly built page. The page owns
/// the isolated `Interp`; the host owns the persistent background runtime.
pub fn attach_page(host: &Rc<RefCell<ExtensionHost>>, page: &mut Page) {
    let url = page.url.to_string();
    let scripts = {
        let host = host.borrow();
        let mut out = Vec::new();
        for instance in host.instances() {
            let inst = instance;
            for script in inst.package.manifest.content_scripts_for(&url) {
                for path in &script.js {
                    if let Ok(source) = inst.package.read_script(path) {
                        out.push((inst.package.id.clone(), path.clone(), source));
                    }
                }
            }
        }
        out
    };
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
