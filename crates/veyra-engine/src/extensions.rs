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
    /// Action badge state set through `chrome.action`. There is no toolbar
    /// yet, so this is the source the shell label and manager read.
    badges: HashMap<String, Badge>,
    /// The browser's tabs as of the last frame. `chrome.tabs.query`/`get`
    /// read this snapshot; mutations are queued for the browser to apply.
    tabs: Vec<TabInfo>,
    /// Last snapshot that fired create/remove/update/activate events.
    announced_tabs: Vec<TabInfo>,
    commands: Vec<HostCommand>,
    next_command: u64,
    calls: HashMap<u64, PendingCall>,
    /// Session-only permissions. Manifest permissions are granted at load;
    /// optional permissions start ungranted. Nothing persists yet.
    granted: HashMap<String, Vec<String>>,
    alarms: Vec<Alarm>,
    /// URLs an extension blocked, newest last, for the inspector and tests.
    pub blocked_requests: Vec<String>,
    clock_ms: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TabInfo {
    pub id: u64,
    pub url: String,
    pub title: String,
    pub active: bool,
    pub index: u32,
    pub window_id: u32,
}

#[derive(Debug)]
pub enum HostCommand {
    CreateTab { url: String, active: bool, call: u64 },
    UpdateTab { tab_id: u64, url: Option<String>, active: Option<bool>, call: u64 },
    RemoveTabs { tab_ids: Vec<u64>, call: u64 },
    ExecuteScript {
        extension_id: String,
        tab_id: Option<u64>,
        files: Vec<String>,
        source: Option<String>,
        all_frames: bool,
        world: String,
        call: u64,
    },
    InsertCss {
        extension_id: String,
        tab_id: Option<u64>,
        files: Vec<String>,
        code: Option<String>,
        call: u64,
    },
}

struct PendingCall {
    extension_id: String,
    callback: Option<Value>,
    resolve: Option<Rc<dyn Fn(&mut Interp, Value)>>,
}

#[derive(Clone, Debug)]
struct Alarm {
    extension_id: String,
    name: String,
    when_ms: f64,
    period_ms: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct Badge {
    pub text: String,
    pub color: Option<String>,
}

struct PortState {
    name: String,
    extension_id: String,
    page_url: String,
    to_background: Vec<String>,
    to_content: Vec<String>,
    closed: bool,
}

/// Listener stores for one JavaScript world. Background and extension-page
/// worlds own one each; content worlds keep theirs on the page.
#[derive(Default)]
pub struct WorldListeners {
    pub message: Vec<Value>,
    pub connect: Vec<Value>,
    pub alarm: Vec<Value>,
    pub tab_created: Vec<Value>,
    pub tab_updated: Vec<Value>,
    pub tab_removed: Vec<Value>,
    pub tab_activated: Vec<Value>,
    /// MV2 `webRequest.onBeforeRequest` listeners that asked for blocking.
    pub web_request: Vec<Value>,
    /// MV2 `webRequest.onBeforeSendHeaders` blocking listeners.
    pub web_request_send_headers: Vec<Value>,
    /// MV2 `webRequest.onHeadersReceived` blocking listeners.
    pub web_request_headers_received: Vec<Value>,
    /// `permissions.onAdded` / `onRemoved`; grants happen at install time,
    /// but published MV3 bundles subscribe to both at startup.
    pub permission_added: Vec<Value>,
    pub permission_removed: Vec<Value>,
    pub command: Vec<Value>,
    pub runtime_installed: Vec<Value>,
    pub runtime_startup: Vec<Value>,
    pub context_menu: Vec<Value>,
}

pub type Listeners = Rc<RefCell<WorldListeners>>;

pub struct ExtensionInstance {
    pub package: ExtensionPackage,
    storage: Rc<RefCell<ExtensionStorage>>,
    background: Option<Interp>,
    listeners: Listeners,
    pub background_running: bool,
    pub enabled: bool,
    persistent: bool,
    last_activity: Instant,
    /// MV3 `declarative_net_request` rules loaded from the package at install.
    dnr_rules: Vec<DnrRule>,
    /// How the package arrived and, for XPI, its signature status.
    pub install_note: String,
}

/// One parsed `declarativeNetRequest` rule. Only the subset the engine can
/// evaluate is represented: block/allow by substring `urlFilter` and
/// `resourceTypes`. Priority decides between competing rules.
#[derive(Clone, Debug)]
pub struct DnrRule {
    pub priority: u64,
    pub action: String,
    /// `action.redirect.url` for a `redirect` rule.
    pub redirect: Option<String>,
    pub url_filter: Option<String>,
    pub resource_types: Vec<String>,
    pub request_domains: Vec<String>,
    pub excluded_request_domains: Vec<String>,
}

/// The two `webRequest` phases whose listeners may change header lists.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HeaderPhase {
    Request,
    Response,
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
    pub badge_text: String,
    pub badge_color: Option<String>,
    /// `unpacked`, `crx`, an XPI signature status, or an update record.
    pub install_note: String,
    /// `unpacked`, `crx` or `xpi`: how the package arrived.
    pub source: String,
    /// The package folder on disk.
    pub dir: String,
    pub permissions: Vec<String>,
    /// The match patterns content scripts claim, deduplicated.
    pub content_matches: Vec<String>,
    /// The `run_at` points the content scripts ask for.
    pub run_at: Vec<String>,
    /// `service worker`, `event page (persistent)`, `event page` or `none`.
    pub background_kind: String,
    /// How many `web_accessible_resources` paths the package lists.
    pub accessible: usize,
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
            badges: HashMap::new(),
            tabs: Vec::new(),
            announced_tabs: Vec::new(),
            commands: Vec::new(),
            next_command: 1,
            calls: HashMap::new(),
            granted: HashMap::new(),
            alarms: Vec::new(),
            blocked_requests: Vec::new(),
            clock_ms: 0.0,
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
            inst.listeners.borrow_mut().message.clear();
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
        self.advance_alarms(16.0);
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
                badge_text: self.badges.get(&i.package.id).map(|b| b.text.clone()).unwrap_or_default(),
                badge_color: self.badges.get(&i.package.id).and_then(|b| b.color.clone()),
                install_note: i.install_note.clone(),
                source: i
                    .install_note
                    .split(':')
                    .next()
                    .unwrap_or("unpacked")
                    .to_string(),
                dir: i.package.dir.display().to_string(),
                permissions: i.package.manifest.permissions.clone(),
                content_matches: {
                    let mut all: Vec<String> = Vec::new();
                    for script in &i.package.manifest.content_scripts {
                        for m in &script.matches {
                            if !all.contains(m) {
                                all.push(m.clone());
                            }
                        }
                    }
                    all
                },
                run_at: i
                    .package
                    .manifest
                    .content_scripts
                    .iter()
                    .map(|c| c.run_at.clone())
                    .collect(),
                background_kind: match &i.package.manifest.background {
                    None => "none".into(),
                    Some(bg) if !bg.scripts.is_empty() && bg.persistent => {
                        "event page (persistent)".into()
                    }
                    Some(bg) if !bg.scripts.is_empty() => "event page".into(),
                    Some(_) => "service worker".into(),
                },
                accessible: i
                    .package
                    .manifest
                    .web_accessible_resources
                    .iter()
                    .map(|w| w.resources.len())
                    .sum(),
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
                inst.listeners.borrow_mut().message.clear();
                inst.listeners.borrow_mut().connect.clear();
            }
            self.save_state();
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
        self.badges.remove(id);
        self.granted.remove(id);
        self.alarms.retain(|a| a.extension_id != id);
        self.calls.retain(|_, c| c.extension_id != id);
        self.save_state();
        true
    }

    /// The manager's toggle. It can start a stopped background again, which
    /// `set_enabled` alone cannot do without the shared handle.
    pub fn set_enabled_live(
        host: &Rc<RefCell<ExtensionHost>>,
        id: &str,
        enabled: bool,
    ) -> bool {
        let changed = host.borrow_mut().set_enabled(id, enabled);
        if !changed || !enabled {
            return changed;
        }
        let running = host
            .borrow()
            .instance(id)
            .map(|i| i.background_running)
            .unwrap_or(true);
        if !running {
            let _ = init_background(host, id);
        }
        changed
    }

    pub fn set_storage_root(&mut self, root: Option<PathBuf>) {
        self.storage_root = root;
    }

    /// `web_accessible_resources` per installed extension, for the page side's
    /// resource gate.
    pub fn war_entries(&self) -> Vec<(String, Vec<veyra_ext::WebAccessibleResource>)> {
        self.instances
            .iter()
            .map(|i| (i.package.id.clone(), i.package.manifest.web_accessible_resources.clone()))
            .collect()
    }

    /// Where the enabled flags live: `extensions.tsv` in the profile root,
    /// next to `settings.tsv`. One line per extension: `id<TAB>enabled`.
    fn state_path(&self) -> Option<PathBuf> {
        self.storage_root.as_ref().map(|r| r.join("extensions.tsv"))
    }

    /// The enabled flag each installed ID was left with last run.
    fn load_state(&self) -> HashMap<String, bool> {
        let mut out = HashMap::new();
        let Some(path) = self.state_path() else { return out };
        let Ok(text) = std::fs::read_to_string(path) else { return out };
        for line in text.lines() {
            let mut parts = line.split('\t');
            let (Some(id), Some(flag)) = (parts.next(), parts.next()) else { continue };
            out.insert(id.to_string(), flag != "off");
        }
        out
    }

    fn save_state(&self) {
        let Some(path) = self.state_path() else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut text = String::new();
        for inst in &self.instances {
            text.push_str(&format!(
                "{}\t{}\n",
                inst.package.id,
                if inst.enabled { "on" } else { "off" }
            ));
        }
        let _ = std::fs::write(&path, text);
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
        let version = installed.package.manifest.version.clone();
        let id = register_package(host, installed.package)?;
        if let Some(inst) = host.borrow_mut().instance_mut(&id) {
            inst.install_note = format!("crx: signature verified, version {version}");
        }
        Ok(id)
    }

    /// Install a Firefox XPI from bytes. The engine records the XPI signature
    /// status (unsigned, or signed with digests checked but PKCS#7 unverified)
    /// instead of claiming full AMO signature verification.
    pub fn load_xpi(
        host: &Rc<RefCell<ExtensionHost>>,
        bytes: &[u8],
        root: Option<PathBuf>,
    ) -> Result<String, String> {
        let root = root.unwrap_or_else(|| std::env::temp_dir().join("veyra-extensions"));
        let installed = veyra_ext::install_xpi(bytes, &root).map_err(|e| e.to_string())?;
        let note = format!(
            "xpi: {} ({})",
            installed.signature.status.as_str(),
            installed.signature.detail
        );
        let id = register_package(host, installed.package)?;
        if let Some(inst) = host.borrow_mut().instance_mut(&id) {
            inst.install_note = note;
        }
        Ok(id)
    }

    /// Replace the browser's tab snapshot and fire create/remove/update/
    /// activate events for the difference. Extensions without the `tabs`
    /// permission get no events, matching Chrome's access rule.
    pub fn sync_tabs(&mut self, tabs: Vec<TabInfo>) {
        let previous = std::mem::replace(&mut self.announced_tabs, tabs.clone());
        self.tabs = tabs.clone();
        if previous.is_empty() && self.announced_tabs.len() == tabs.len() {
            return;
        }
        let mut events: Vec<(String, String)> = Vec::new();
        for tab in &tabs {
            match previous.iter().find(|t| t.id == tab.id) {
                None => events.push(("created".into(), tab_json(tab))),
                Some(old) => {
                    if old.url != tab.url || old.title != tab.title {
                        events.push(("updated".into(), tab_json(tab)));
                    }
                    if !old.active && tab.active {
                        events.push(("activated".into(), tab_json(tab)));
                    }
                }
            }
        }
        for old in &previous {
            if !tabs.iter().any(|t| t.id == old.id) {
                events.push(("removed".into(), tab_json(old)));
            }
        }
        if events.is_empty() {
            return;
        }
        for (kind, payload) in events {
            let ids: Vec<String> = self
                .instances
                .iter()
                .filter(|i| i.enabled && has_tabs_permission(&i.package))
                .map(|i| i.package.id.clone())
                .collect();
            for id in ids {
                self.fire(&id, &kind, &payload);
            }
        }
    }

    fn fire(&mut self, id: &str, kind: &str, payload: &str) {
        let Some(inst) = self.instances.iter_mut().find(|i| i.package.id == id) else {
            return;
        };
        let Some(mut background) = inst.background.take() else { return };
        let listeners = {
            let world = inst.listeners.borrow();
            match kind {
                "created" => world.tab_created.clone(),
                "updated" => world.tab_updated.clone(),
                "removed" => world.tab_removed.clone(),
                "activated" => world.tab_activated.clone(),
                kind => {
                    let _ = kind;
                    Vec::new()
                }
            }
        };
        if let Ok(value) = background.json_parse(payload) {
            for listener in listeners {
                let _ = background.call_value(&listener, Value::Undefined, vec![value.clone()]);
            }
            let _ = background.run_microtasks();
        }
        if let Some(inst) = self.instances.iter_mut().find(|i| i.package.id == id) {
            inst.background = Some(background);
        }
    }

    pub fn tab_snapshot(&self) -> Vec<TabInfo> {
        self.tabs.clone()
    }

    pub fn queue_command(&mut self, command: HostCommand) {
        self.commands.push(command);
    }

    pub fn take_commands(&mut self) -> Vec<HostCommand> {
        std::mem::take(&mut self.commands)
    }

    /// Register a deferred response. The browser answers with
    /// `complete_command` after it has applied the tab/scripting operation.
    pub fn alloc_call(
        &mut self,
        extension_id: &str,
        callback: Option<Value>,
        resolve: Option<Rc<dyn Fn(&mut Interp, Value)>>,
    ) -> u64 {
        let id = self.next_command;
        self.next_command += 1;
        self.calls.insert(
            id,
            PendingCall {
                extension_id: extension_id.to_string(),
                callback,
                resolve,
            },
        );
        id
    }

    /// Deliver a command result to the background world that asked for it.
    pub fn complete_call(&mut self, call_id: u64, value_json: &str) {
        let Some(call) = self.calls.remove(&call_id) else { return };
        let Some(inst) = self.instances.iter_mut().find(|i| i.package.id == call.extension_id) else {
            return;
        };
        let Some(mut background) = inst.background.take() else { return };
        let value = background.json_parse(value_json).unwrap_or(Value::Undefined);
        if let Some(callback) = call.callback {
            let _ = background.call_value(&callback, Value::Undefined, vec![value.clone()]);
        }
        if let Some(resolve) = call.resolve {
            resolve(&mut background, value);
        }
        let _ = background.run_microtasks();
        if let Some(inst) = self.instances.iter_mut().find(|i| i.package.id == call.extension_id) {
            inst.background = Some(background);
        }
    }

    /// Advance the extension alarm clock and fire due alarms. Called with a
    /// small step from `tick`, or directly by a probe that wants determinism.
    pub fn advance_alarms(&mut self, ms: f64) {
        self.clock_ms += ms.max(0.0);
        let now = self.clock_ms;
        let mut due: Vec<(String, String, f64, Option<f64>)> = Vec::new();
        let mut keep = Vec::new();
        for alarm in self.alarms.drain(..) {
            if alarm.when_ms <= now {
                due.push((
                    alarm.extension_id.clone(),
                    alarm.name.clone(),
                    alarm.when_ms,
                    alarm.period_ms,
                ));
                if let Some(period) = alarm.period_ms {
                    keep.push(Alarm {
                        when_ms: now + period,
                        ..alarm
                    });
                }
            } else {
                keep.push(alarm);
            }
        }
        self.alarms = keep;
        for (extension_id, name, scheduled, period) in due {
            let payload = Json::Obj(vec![
                ("name".into(), Json::Str(name)),
                ("scheduledTime".into(), Json::Num(scheduled)),
                (
                    "periodInMinutes".into(),
                    period.map(|p| Json::Num(p / 60_000.0)).unwrap_or(Json::Null),
                ),
            ]);
            let Some(inst) = self.instances.iter_mut().find(|i| i.package.id == extension_id) else {
                continue;
            };
            let Some(mut background) = inst.background.take() else { continue };
            let listeners = inst.listeners.borrow().alarm.clone();
            if let Ok(value) = background.json_parse(&payload.stringify_pretty()) {
                for listener in listeners {
                    let _ = background.call_value(&listener, Value::Undefined, vec![value.clone()]);
                }
                let _ = background.run_microtasks();
            }
            if let Some(inst) = self.instances.iter_mut().find(|i| i.package.id == extension_id) {
                inst.background = Some(background);
            }
        }
    }

    pub fn create_alarm(&mut self, extension_id: &str, name: &str, when_ms: f64, period_ms: Option<f64>) {
        self.alarms.retain(|a| !(a.extension_id == extension_id && a.name == name));
        self.alarms.push(Alarm {
            extension_id: extension_id.to_string(),
            name: name.to_string(),
            when_ms,
            period_ms,
        });
    }

    pub fn clear_alarm(&mut self, extension_id: &str, name: Option<&str>) -> bool {
        let before = self.alarms.len();
        self.alarms.retain(|a| {
            a.extension_id != extension_id || name.map(|n| a.name != n).unwrap_or(false)
        });
        self.alarms.len() != before
    }

    pub fn alarms_json(&self, extension_id: &str) -> Json {
        Json::Arr(
            self.alarms
                .iter()
                .filter(|a| a.extension_id == extension_id)
                .map(|a| {
                    Json::Obj(vec![
                        ("name".into(), Json::Str(a.name.clone())),
                        ("scheduledTime".into(), Json::Num(a.when_ms)),
                        (
                            "periodInMinutes".into(),
                            a.period_ms.map(|p| Json::Num(p / 60_000.0)).unwrap_or(Json::Null),
                        ),
                    ])
                })
                .collect(),
        )
    }

    pub fn grant_manifest_permissions(&mut self, id: &str, permissions: &[String], origins: &[String]) {
        let entry = self.granted.entry(id.to_string()).or_default();
        for permission in permissions.iter().chain(origins.iter()) {
            if !entry.contains(permission) {
                entry.push(permission.clone());
            }
        }
    }

    pub fn granted(&self, id: &str) -> Vec<String> {
        self.granted.get(id).cloned().unwrap_or_default()
    }

    pub fn set_granted(&mut self, id: &str, list: Vec<String>) {
        self.granted.insert(id.to_string(), list);
    }

    /// Package roots keyed by extension ID, for `chrome-extension://` pages.
    pub fn package_dirs(&self) -> Vec<(String, PathBuf)> {
        self.instances
            .iter()
            .filter(|i| i.enabled)
            .map(|i| (i.package.id.clone(), i.package.dir.clone()))
            .collect()
    }

    pub fn set_badge_text(&mut self, id: &str, text: &str) {
        self.badges.entry(id.to_string()).or_default().text = text.to_string();
    }

    pub fn set_badge_color(&mut self, id: &str, color: String) {
        self.badges.entry(id.to_string()).or_default().color = Some(color);
    }

    pub fn badge(&self, id: &str) -> Option<Badge> {
        self.badges.get(id).cloned()
    }

    pub fn instances(&self) -> impl Iterator<Item = &ExtensionInstance> {
        self.instances.iter()
    }

    fn note_blocked(&mut self, entry: String) {
        if self.blocked_requests.len() >= 1000 {
            self.blocked_requests.remove(0);
        }
        self.blocked_requests.push(entry);
    }

    /// Number of MV3 declarative rules loaded for diagnostics and acceptance.
    pub fn dnr_rule_count(&self, id: &str) -> usize {
        self.instance(id).map(|i| i.dnr_rules.len()).unwrap_or(0)
    }

    /// The action an enabled extension wants for this request. MV3 DNR rules
    /// are evaluated first (highest priority wins; at one priority a block
    /// beats a redirect, which beats an allow); MV2 blocking `webRequest`
    /// listeners run afterwards and only for URLs the extension has a host
    /// permission for.
    pub fn request_action(&mut self, url: &str, kind: &str) -> veyra_net::intercept::Action {
        use veyra_net::intercept::Action;
        fn rank(action: &Action) -> u8 {
            match action {
                Action::Block => 2,
                Action::Redirect(_) => 1,
                Action::Allow => 0,
            }
        }
        let mut best: Option<(u64, Action)> = None;
        for instance in &self.instances {
            if !instance.enabled {
                continue;
            }
            for rule in &instance.dnr_rules {
                if !dnr_rule_matches(rule, url, kind) {
                    continue;
                }
                let action = match rule.action.as_str() {
                    "allow" => Action::Allow,
                    "redirect" => match &rule.redirect {
                        Some(target) => Action::Redirect(target.clone()),
                        None => continue,
                    },
                    _ => Action::Block,
                };
                best = match best {
                    None => Some((rule.priority, action)),
                    Some((priority, current)) => {
                        if rule.priority > priority
                            || (rule.priority == priority && rank(&action) > rank(&current))
                        {
                            Some((rule.priority, action))
                        } else {
                            Some((priority, current))
                        }
                    }
                };
            }
        }
        if let Some((_, action)) = best {
            match &action {
                Action::Block => {
                    self.note_blocked(format!("{url} (declarativeNetRequest)"));
                    return action;
                }
                Action::Redirect(target) => {
                    self.note_blocked(format!("{url} -> {target} (declarativeNetRequest)"));
                    return action;
                }
                // An allow rule only cancels lower-priority rules; MV2
                // listeners still run, as in Chromium.
                Action::Allow => {}
            }
        }
        let ids: Vec<String> = self
            .instances
            .iter()
            .filter(|i| {
                i.enabled
                    && i.package.manifest.permissions.iter().any(|p| p == "webRequest")
                    && host_permission_matches(&host_patterns(&i.package), url)
            })
            .map(|i| i.package.id.clone())
            .collect();
        for id in ids {
            match web_request_action(self, &id, url, kind) {
                Action::Allow => {}
                Action::Block => {
                    self.note_blocked(format!("{url} (webRequest, {id})"));
                    return Action::Block;
                }
                Action::Redirect(target) => {
                    self.note_blocked(format!("{url} -> {target} (webRequest, {id})"));
                    return Action::Redirect(target);
                }
            }
        }
        Action::Allow
    }

    /// Whether an enabled extension blocks this request (redirects are not
    /// blocks; `request_action` is the full answer).
    pub fn blocks_request(&mut self, url: &str, kind: &str) -> bool {
        matches!(
            self.request_action(url, kind),
            veyra_net::intercept::Action::Block
        )
    }

    /// Run MV2 `onBeforeSendHeaders`/`onHeadersReceived` listeners for this URL
    /// and replace the header list where a listener returned one.
    pub fn rewrite_headers(
        &mut self,
        url: &str,
        kind: &str,
        phase: HeaderPhase,
        headers: &mut Vec<(String, String)>,
    ) {
        let ids: Vec<String> = self
            .instances
            .iter()
            .filter(|i| {
                i.enabled
                    && i.package.manifest.permissions.iter().any(|p| p == "webRequest")
                    && host_permission_matches(&host_patterns(&i.package), url)
            })
            .map(|i| i.package.id.clone())
            .collect();
        for id in ids {
            web_request_headers(self, &id, url, kind, phase, headers);
        }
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
    pub fn storage_json(&self) -> Json {
        self.storage.borrow().as_object()
    }

    pub fn storage_handle(&self) -> Rc<RefCell<ExtensionStorage>> {
        self.storage.clone()
    }
}

fn dispatch_message_in(
    background: &mut Interp,
    id: &str,
    listeners: Vec<Value>,
    message_json: &str,
    sender_url: &str,
) -> Option<String> {
    let message = background.json_parse(message_json).ok()?;
    let sender = background.object();
    if let Some(o) = sender.as_object() {
        define(o, "id", Value::string(id.to_string()));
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
    for listener in listeners {
        if let Err(e) = background.call_value(
            &listener,
            Value::Undefined,
            vec![message.clone(), sender.clone(), send_response.clone()],
        ) {
            // A listener throwing must not stop the remaining listeners or
            // take down the browser; the error is exposed on the host.
            eprintln!("[extension {id}] onMessage: {e}");
        }
    }
    // Async sendResponse is delivered in this cooperative model by draining
    // microtasks and already-due 0ms timers after the listener returns. A
    // response scheduled with a long timer is not waited for.
    let _ = background.run_microtasks();
    let now = background.now + 1_000.0;
    let _ = background.run_due_timers(now);
    let out = response.borrow().clone();
    out
}

fn wake_background(host: &Rc<RefCell<ExtensionHost>>, id: &str) -> Result<(), String> {
    {
        let mut h = host.borrow_mut();
        if let Some(inst) = h.instance_mut(id) {
            inst.listeners.borrow_mut().message.clear();
            inst.listeners.borrow_mut().connect.clear();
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
    // The background interpreter must not run while the host is borrowed:
    // a native it calls (tabs.query, storage, ports) borrows the host too.
    let (mut background, listeners) = {
        let mut h = host.borrow_mut();
        let inst = h.instance_mut(id)?;
        inst.last_activity = Instant::now();
        let background = inst.background.take();
        let listeners = inst.listeners.borrow().message.clone();
        (background, listeners)
    };
    let mut background = background.take()?;
    let out = dispatch_message_in(&mut background, id, listeners, message, sender_url);
    if let Some(inst) = host.borrow_mut().instance_mut(id) {
        inst.background = Some(background);
    }
    out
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
    let (listeners, storage) = {
        let h = host.borrow();
        h.instance(id)
            .map(|i| (i.listeners.clone(), i.storage.clone()))
            .unwrap_or_else(|| (Rc::new(RefCell::new(WorldListeners::default())), Rc::new(RefCell::new(ExtensionStorage::new(None, id)))))
    };
    install_api(
        &mut interp,
        host.clone(),
        id,
        "",
        true,
        listeners.clone(),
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
                Ok(m) => {
                    let mut loader = ModuleLoader {
                        interp: &mut interp,
                        package: &package,
                        done: HashMap::new(),
                        active: Vec::new(),
                    };
                    loader
                        .run(&path, &m)
                        .map(|_| ())
                        .map_err(JsError::type_error)
                }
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
    if !failed {
        // Chrome fires runtime.onInstalled after the first top-level run;
        // extensions configure themselves there, so installs that skip it
        // start half-initialized (Dark Reader seeds its store this way).
        let installed = listeners.borrow().runtime_installed.clone();
        if !installed.is_empty() {
            if let Ok(details) = interp.json_parse("{\"reason\":\"install\"}") {
                for listener in installed {
                    let _ = interp.call_value(&listener, Value::Undefined, vec![details.clone()]);
                }
                let _ = interp.run_microtasks();
            }
        }
    }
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

/// Resolve an ES module specifier against the importing file. Extension
/// packages only use root-relative or `./`/`../` specifiers.
fn module_path(from: &str, source: &str) -> Option<String> {
    if source.contains("://") || source.starts_with("data:") {
        return None;
    }
    let mut parts: Vec<&str> = if source.starts_with('/') {
        Vec::new()
    } else {
        from.rsplit_once('/').map(|(dir, _)| dir.split('/').collect()).unwrap_or_default()
    };
    for part in source.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    Some(parts.join("/"))
}

/// Minimal ES module graph loader for extension backgrounds. Chrome lets an
/// MV3 service worker import its own files; the JS runtime evaluates one
/// module at a time, so dependencies are evaluated first and their exported
/// bindings are passed in as the importer's import map. Cycles see whatever
/// the partially evaluated dependency exported so far, which is the subset a
/// background needs at startup.
struct ModuleLoader<'a> {
    interp: &'a mut Interp,
    package: &'a veyra_ext::ExtensionPackage,
    done: HashMap<String, HashMap<String, Value>>,
    active: Vec<String>,
}

impl ModuleLoader<'_> {
    fn run(
        &mut self,
        path: &str,
        ast: &veyra_js::ast::ModuleAst,
    ) -> Result<HashMap<String, Value>, String> {
        let mut imports = HashMap::new();
        for binding in &ast.imports {
            let dep = module_path(path, &binding.source)
                .ok_or_else(|| format!("unsupported module specifier {}", binding.source))?;
            let exports = self.load(&dep)?;
            if let Some(local) = &binding.default {
                if let Some(value) = exports.get("default") {
                    imports.insert(local.clone(), value.clone());
                }
            }
            if let Some(local) = &binding.namespace {
                let ns = self.interp.object();
                if let Some(obj) = ns.as_object() {
                    for (name, value) in &exports {
                        define(obj, name, value.clone());
                    }
                }
                imports.insert(local.clone(), ns);
            }
            for (imported, local) in &binding.named {
                if let Some(value) = exports.get(imported) {
                    imports.insert(local.clone(), value.clone());
                }
            }
        }
        self.interp
            .eval_module(ast, &imports, path)
            .map_err(|e| format!("{path}: {e}"))
    }

    fn load(&mut self, path: &str) -> Result<HashMap<String, Value>, String> {
        if let Some(done) = self.done.get(path) {
            return Ok(done.clone());
        }
        if self.active.iter().any(|p| p == path) {
            return Ok(HashMap::new());
        }
        let source = self
            .package
            .read_script(path)
            .map_err(|e| format!("{path}: {e}"))?;
        let ast = parse_module_source(&source)?;
        self.active.push(path.to_string());
        self.interp.note_source(path, &source);
        let result = self.run(path, &ast)?;
        self.active.pop();
        self.done.insert(path.to_string(), result.clone());
        Ok(result)
    }
}

fn storage_put(it: &mut Interp, result: &Value, key: &str, value: Json) -> Result<(), JsError> {
    let value = it.json_parse(&value.stringify_pretty())?;
    if let Some(obj) = result.as_object() {
        define(obj, key, value);
    }
    Ok(())
}


fn respond(it: &mut Interp, args: &[Value], value: Value) -> Result<Value, JsError> {
    if let Some(cb) = args.iter().find(|v| v.is_callable()).cloned() {
        it.call_value(&cb, Value::Undefined, vec![value])?;
        Ok(Value::Undefined)
    } else {
        let (promise, data) = it.new_promise();
        it.resolve_promise(&data, value);
        Ok(promise)
    }
}

fn deferred_call(
    it: &mut Interp,
    host: &Rc<RefCell<ExtensionHost>>,
    extension_id: &str,
    args: &[Value],
    command: impl FnOnce(u64) -> HostCommand,
) -> Result<Value, JsError> {
    let callback = args.iter().find(|v| v.is_callable()).cloned();
    if let Some(callback) = callback {
        let call = host
            .borrow_mut()
            .alloc_call(extension_id, Some(callback), None);
        host.borrow_mut().queue_command(command(call));
        Ok(Value::Undefined)
    } else {
        let (promise, data) = it.new_promise();
        let resolve_data = data.clone();
        let call = host.borrow_mut().alloc_call(
            extension_id,
            None,
            Some(Rc::new(move |it: &mut Interp, value: Value| {
                it.resolve_promise(&resolve_data, value);
            })),
        );
        host.borrow_mut().queue_command(command(call));
        Ok(promise)
    }
}

fn number_of(it: &mut Interp, value: &Value) -> Option<f64> {
    it.to_number_value(value).ok().filter(|n| n.is_finite())
}

fn member(it: &mut Interp, object: &Value, key: &str) -> Option<Value> {
    it.get_member(object.clone(), key)
        .ok()
        .filter(|v| !v.is_undefined())
}

fn bool_member(it: &mut Interp, object: &Value, key: &str) -> Option<bool> {
    member(it, object, key).and_then(|v| match v {
        Value::Bool(b) => Some(b),
        _ => None,
    })
}

fn number_member(it: &mut Interp, object: &Value, key: &str) -> Option<f64> {
    member(it, object, key).and_then(|v| number_of(it, &v))
}

fn string_member(it: &mut Interp, object: &Value, key: &str) -> Option<String> {
    member(it, object, key).and_then(|v| it.to_string(&v).ok())
}

fn string_list_member(it: &mut Interp, object: &Value, key: &str) -> Vec<String> {
    match member(it, object, key) {
        Some(Value::String(s)) => vec![s.to_string()],
        Some(value) => array_values(&value)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| it.to_string(v).ok())
                    .collect()
            })
            .unwrap_or_default(),
        None => Vec::new(),
    }
}

pub fn tab_info_json(tab: &TabInfo) -> String {
    tab_json_value(tab).stringify_pretty()
}

fn tab_json_value(tab: &TabInfo) -> Json {
    Json::Obj(vec![
        ("id".into(), Json::Num(tab.id as f64)),
        ("url".into(), Json::Str(tab.url.clone())),
        ("title".into(), Json::Str(tab.title.clone())),
        ("active".into(), Json::Bool(tab.active)),
        ("index".into(), Json::Num(tab.index as f64)),
        ("windowId".into(), Json::Num(tab.window_id as f64)),
    ])
}

fn permissions_json(granted: &[String]) -> Json {
    let mut permissions = Vec::new();
    let mut origins = Vec::new();
    for entry in granted {
        if entry.contains("://") || entry == "<all_urls>" {
            origins.push(Json::Str(entry.clone()));
        } else {
            permissions.push(Json::Str(entry.clone()));
        }
    }
    Json::Obj(vec![
        ("permissions".into(), Json::Arr(permissions)),
        ("origins".into(), Json::Arr(origins)),
    ])
}

fn define_event(
    it: &mut Interp,
    object: &Rc<RefCell<veyra_js::value::Object>>,
    name: &str,
    listeners: Listeners,
    pick: fn(&mut WorldListeners) -> &mut Vec<Value>,
) {
    let event = it.object();
    if let Some(e) = event.as_object() {
        let store = listeners.clone();
        define(
            e,
            "addListener",
            it.native("addListener", 1, move |_, _, args| {
                if let Some(cb) = args.first().filter(|v| v.is_callable()) {
                    pick(&mut store.borrow_mut()).push(cb.clone());
                }
                Ok(Value::Undefined)
            }),
        );
        let store = listeners;
        define(
            e,
            "removeListener",
            it.native("removeListener", 1, move |_, _, args| {
                let Some(cb) = args.first() else { return Ok(Value::Undefined) };
                pick(&mut store.borrow_mut()).retain(|v| !v.same_value_zero(cb));
                Ok(Value::Undefined)
            }),
        );
    }
    define(object, name, event);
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
        let listeners = inst.listeners.borrow().connect.clone();
        (inst.background.take(), listeners)
    };
    if std::env::var_os("VEYRA_DEBUG_EXT").is_some() {
        eprintln!(
            "PORT open id={port_id} ext={extension_id} name={name:?} background={} listeners={}",
            background.is_some(),
            listeners.len()
        );
    }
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

/// `fetch()` for an extension background: package resources only. A background
/// world has no network client, and a store background's startup fetch is its
/// own theme, locale or manifest file. The result is a thenable, so
/// `await fetch(...)` settles without a real promise object.
fn package_fetch(
    it: &mut Interp,
    host: &Rc<RefCell<ExtensionHost>>,
    id: &str,
    url: &str,
) -> Result<Value, JsError> {
    let parsed = veyra_common::Url::parse(url)
        .ok_or_else(|| JsError::type_error(format!("fetch: invalid URL {url}")))?;
    if parsed.scheme != "chrome-extension" || parsed.host != id {
        return Err(JsError::type_error(format!(
            "fetch: {url} is not a package resource; a background world can only fetch chrome-extension://{id}/..."
        )));
    }
    let bytes = {
        let h = host.borrow();
        let inst = h
            .instance(id)
            .ok_or_else(|| JsError::type_error("extension is not loaded"))?;
        crate::page::extension_path(&[(id.to_string(), inst.package.dir.clone())], &parsed)
            .and_then(|path| std::fs::read(path).ok())
    };
    let found = bytes.is_some();
    let body = bytes.unwrap_or_default();
    let text = String::from_utf8_lossy(&body).to_string();
    let response = package_response(it, url, found, &text);
    // `then` hands the callback a plain response, never this thenable: a
    // promise resolved with a thenable that resolves to itself loops forever.
    let then_url = url.to_string();
    let then_text = text.clone();
    if let Some(r) = response.as_object() {
        define(
            r,
            "then",
            it.native("then", 2, move |it, _, args| {
                let Some(on_ok) = args.first().filter(|v| v.is_callable()).cloned() else {
                    return Ok(Value::Undefined);
                };
                let plain = package_response(it, &then_url, found, &then_text);
                it.call_value(&on_ok, Value::Undefined, vec![plain])
            }),
        );
    }
    Ok(response)
}

/// The response fields `fetch()` callers read, without a `then`.
fn package_response(it: &mut Interp, url: &str, found: bool, text: &str) -> Value {
    let response = it.object();
    if let Some(r) = response.as_object() {
        define(r, "ok", Value::Bool(found));
        define(r, "status", Value::Number(if found { 200.0 } else { 404.0 }));
        define(
            r,
            "statusText",
            Value::string(if found { "OK" } else { "Not Found" }),
        );
        define(r, "url", Value::string(url.to_string()));
        let text_value = Value::string(text.to_string());
        define(
            r,
            "text",
            it.native("text", 0, move |_, _, _| Ok(text_value.clone())),
        );
        let json_text = text.to_string();
        define(
            r,
            "json",
            it.native("json", 0, move |it, _, _| {
                it.json_parse(&json_text)
                    .map_err(|e| JsError::type_error(format!("{e}")))
            }),
        );
    }
    response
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
    listeners: Listeners,
    storage_values: Rc<RefCell<ExtensionStorage>>,
) {
    let extension_id = id.to_string();
    let page_url = page_url.to_string();
    // Both extension worlds are classic worker-like globals: published
    // bundles (uBlock Origin Lite's ext-compat) read `self`, not just
    // `globalThis`.
    let global = it.global_object();
    it.set_global("self", Value::Object(global));
    // Worker-like extension worlds expose navigator; Dark Reader's bundle
    // reads it during startup to choose its platform path.
    if it.get_global("navigator").is_none() {
        let navigator = it.object();
        if let Some(o) = navigator.as_object() {
            define(
                o,
                "userAgent",
                Value::string(
                    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 \
                     (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36"
                        .to_string(),
                ),
            );
            define(o, "language", Value::string("en-US".to_string()));
            let languages = it.array_from(vec![Value::string("en-US".to_string())]);
            define(o, "languages", languages);
            define(o, "platform", Value::string("Linux x86_64".to_string()));
            define(o, "onLine", Value::Bool(true));
        }
        it.set_global("navigator", navigator);
    }

    let manifest_text = host
        .borrow()
        .instance(id)
        .map(|i| i.package.manifest.text.clone())
        .unwrap_or_else(|| "{}".to_string());
    let has_web_request = host
        .borrow()
        .instance(id)
        .map(|i| i.package.manifest.permissions.iter().any(|p| p == "webRequest"))
        .unwrap_or(false);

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
                        store.borrow_mut().message.push(cb.clone());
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
                    store.borrow_mut().message.retain(|v| !v.same_value_zero(cb));
                    Ok(Value::Undefined)
                }),
            );
        }
        define(
            o,
            "setUninstallURL",
            it.native("setUninstallURL", 1, |it, _, args| respond(it, &args, Value::Undefined)),
        );
        define(
            o,
            "getPlatformInfo",
            it.native("runtime.getPlatformInfo", 1, |it, _, args| {
                let info = it
                    .json_parse(r#"{"os":"linux","arch":"x86-64","nacl_arch":"x86-64"}"#)
                    .unwrap_or_else(|_| it.object());
                respond(it, &args, info)
            }),
        );
        define(o, "onMessage", on_message);
        define_event(it, o, "onInstalled", listeners.clone(), |w| &mut w.runtime_installed);
        define_event(it, o, "onStartup", listeners.clone(), |w| &mut w.runtime_startup);

        let on_connect = it.object();
        if let Some(e) = on_connect.as_object() {
            let store = listeners.clone();
            define(
                e,
                "addListener",
                it.native("addListener", 1, move |_, _, args| {
                    if let Some(cb) = args.first().filter(|v| v.is_callable()) {
                        store.borrow_mut().connect.push(cb.clone());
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
                    store.borrow_mut().connect.retain(|v| !v.same_value_zero(cb));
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

    // A background world has no DOM bindings, so it has no `fetch` at all.
    // Store backgrounds read their own package assets with
    // `fetch(chrome.runtime.getURL(...))` and await it during startup (JSON
    // Viewer's default theme); without it the async body rejects and the port
    // listener is never registered.
    if is_background {
        let fetch_host = host.clone();
        let fetch_id = extension_id.clone();
        it.set_global(
            "fetch",
            it.native("fetch", 1, move |it, _, args| {
                let url = it.to_string(&args.first().cloned().unwrap_or(Value::Undefined))?;
                package_fetch(it, &fetch_host, &fetch_id, &url)
            }),
        );
    }

    let privileged = is_background || page_url.starts_with("chrome-extension://");
    let tabs_api = it.object();
    let alarms_api = it.object();
    let permissions_api = it.object();
    if privileged {
        let snapshot_host = host.clone();
        if let Some(o) = tabs_api.as_object() {
            define(
                o,
                "query",
                it.native("tabs.query", 2, move |it, _, args| {
                    let info = args.first().cloned().unwrap_or(Value::Undefined);
                    let active_filter = bool_member(it, &info, "active");
                    let current_filter = bool_member(it, &info, "currentWindow");
                    let url_filter = string_list_member(it, &info, "url");
                    let tabs = snapshot_host.borrow().tab_snapshot();
                    let mut out = Vec::new();
                    for tab in tabs {
                        if active_filter == Some(true) && !tab.active {
                            continue;
                        }
                        if active_filter == Some(false) && tab.active {
                            continue;
                        }
                        if current_filter == Some(true) && tab.window_id != 1 {
                            continue;
                        }
                        if !url_filter.is_empty()
                            && !url_filter.iter().any(|pattern| {
                                pattern == &tab.url
                                    || veyra_ext::match_pattern(pattern, &tab.url)
                            })
                        {
                            continue;
                        }
                        out.push(tab_json_value(&tab));
                    }
                    let value = it
                        .json_parse(&Json::Arr(out).stringify_pretty())
                        .unwrap_or_else(|_| it.object());
                    respond(it, &args, value)
                }),
            );
            let get_host = host.clone();
            define(
                o,
                "get",
                it.native("tabs.get", 2, move |it, _, args| {
                    let id = args.first().and_then(|v| number_of(it, v)).unwrap_or(0.0) as u64;
                    let tab = get_host
                        .borrow()
                        .tab_snapshot()
                        .into_iter()
                        .find(|t| t.id == id);
                    let value = match tab {
                        Some(tab) => it
                            .json_parse(&tab_json_value(&tab).stringify_pretty())
                            .unwrap_or(Value::Undefined),
                        None => Value::Undefined,
                    };
                    respond(it, &args, value)
                }),
            );
            let current_host = host.clone();
            define(
                o,
                "getCurrent",
                it.native("tabs.getCurrent", 1, move |it, _, args| {
                    let tab = current_host
                        .borrow()
                        .tab_snapshot()
                        .into_iter()
                        .find(|t| t.active);
                    let value = match tab {
                        Some(tab) => it
                            .json_parse(&tab_json_value(&tab).stringify_pretty())
                            .unwrap_or(Value::Undefined),
                        None => Value::Undefined,
                    };
                    respond(it, &args, value)
                }),
            );
            let create_host = host.clone();
            let create_id = extension_id.clone();
            define(
                o,
                "create",
                it.native("tabs.create", 2, move |it, _, args| {
                    let props = args.first().cloned().unwrap_or(Value::Undefined);
                    let url = string_member(it, &props, "url").unwrap_or_else(|| "veyra://newtab".into());
                    let active = bool_member(it, &props, "active").unwrap_or(true);
                    deferred_call(it, &create_host, &create_id, &args, |call| {
                        HostCommand::CreateTab { url, active, call }
                    })
                }),
            );
            let update_host = host.clone();
            let update_id = extension_id.clone();
            define(
                o,
                "update",
                it.native("tabs.update", 3, move |it, _, args| {
                    let tab_id = args.first().and_then(|v| number_of(it, v)).unwrap_or(0.0) as u64;
                    let props = args.get(1).cloned().unwrap_or(Value::Undefined);
                    let url = string_member(it, &props, "url");
                    let active = bool_member(it, &props, "active");
                    deferred_call(it, &update_host, &update_id, &args, |call| {
                        HostCommand::UpdateTab { tab_id, url, active, call }
                    })
                }),
            );
            let remove_host = host.clone();
            let remove_id = extension_id.clone();
            define(
                o,
                "remove",
                it.native("tabs.remove", 2, move |it, _, args| {
                    let mut ids = Vec::new();
                    if let Some(first) = args.first() {
                        if let Some(items) = array_values(first) {
                            for item in items {
                                if let Some(n) = number_of(it, &item) {
                                    ids.push(n as u64);
                                }
                            }
                        } else if let Some(n) = number_of(it, first) {
                            ids.push(n as u64);
                        }
                    }
                    deferred_call(it, &remove_host, &remove_id, &args, |call| {
                        HostCommand::RemoveTabs { tab_ids: ids, call }
                    })
                }),
            );
            define_event(it, o, "onCreated", listeners.clone(), |w| &mut w.tab_created);
            define_event(it, o, "onUpdated", listeners.clone(), |w| &mut w.tab_updated);
            define_event(it, o, "onRemoved", listeners.clone(), |w| &mut w.tab_removed);
            define_event(it, o, "onActivated", listeners.clone(), |w| &mut w.tab_activated);
        }

        let create_host = host.clone();
        let create_id = extension_id.clone();
        if let Some(o) = alarms_api.as_object() {
            define(
                o,
                "create",
                it.native("alarms.create", 2, move |it, _, args| {
                    let mut name = String::from("");
                    let mut info = args.first().cloned().unwrap_or(Value::Undefined);
                    if let Some(Value::String(n)) = args.first() {
                        name = n.to_string();
                        info = args.get(1).cloned().unwrap_or(Value::Undefined);
                    }
                    let delay = number_member(it, &info, "delayInMinutes");
                    let period = number_member(it, &info, "periodInMinutes");
                    let when = number_member(it, &info, "when");
                    let when_ms = if let Some(when) = when {
                        let now_epoch = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis() as f64)
                            .unwrap_or(0.0);
                        let clock = create_host.borrow().clock_ms;
                        clock + (when - now_epoch).max(0.0)
                    } else {
                        let clock = create_host.borrow().clock_ms;
                        let delay_minutes = delay.or(period).unwrap_or(0.0);
                        clock + delay_minutes.max(0.0) * 60_000.0
                    };
                    create_host.borrow_mut().create_alarm(
                        &create_id,
                        &name,
                        when_ms,
                        period.map(|p| p * 60_000.0),
                    );
                    Ok(Value::Undefined)
                }),
            );
            let clear_host = host.clone();
            let clear_id = extension_id.clone();
            define(
                o,
                "clear",
                it.native("alarms.clear", 2, move |it, _, args| {
                    let name = match args.first() {
                        Some(v) => Some(it.to_string(v)?),
                        None => None,
                    };
                    let cleared = clear_host
                        .borrow_mut()
                        .clear_alarm(&clear_id, name.as_deref());
                    respond(it, &args, Value::Bool(cleared))
                }),
            );
            let all_host = host.clone();
            let all_id = extension_id.clone();
            define(
                o,
                "clearAll",
                it.native("alarms.clearAll", 1, move |it, _, args| {
                    let cleared = all_host.borrow_mut().clear_alarm(&all_id, None);
                    respond(it, &args, Value::Bool(cleared))
                }),
            );
            let list_host = host.clone();
            let list_id = extension_id.clone();
            define(
                o,
                "getAll",
                it.native("alarms.getAll", 1, move |it, _, args| {
                    let list = list_host.borrow().alarms_json(&list_id);
                    let value = it
                        .json_parse(&list.stringify_pretty())
                        .unwrap_or_else(|_| it.object());
                    respond(it, &args, value)
                }),
            );
            define_event(it, o, "onAlarm", listeners.clone(), |w| &mut w.alarm);
        }

        let (declared, optional, origins) = host
            .borrow()
            .instance(&extension_id)
            .map(|i| {
                (
                    i.package.manifest.permissions.clone(),
                    i.package.manifest.optional_permissions.clone(),
                    i.package.manifest.host_permissions.clone(),
                )
            })
            .unwrap_or_default();
        if let Some(o) = permissions_api.as_object() {
            let contains_host = host.clone();
            let contains_id = extension_id.clone();
            define(
                o,
                "contains",
                it.native("permissions.contains", 2, move |it, _, args| {
                    let wanted = args.first().cloned().unwrap_or(Value::Undefined);
                    let granted = contains_host.borrow().granted(&contains_id);
                    let requested: Vec<String> = string_list_member(it, &wanted, "permissions")
                        .into_iter()
                        .chain(string_list_member(it, &wanted, "origins"))
                        .collect();
                    let has_all = requested.iter().all(|p| granted.contains(p));
                    respond(it, &args, Value::Bool(has_all))
                }),
            );
            let all_granted_host = host.clone();
            let all_granted_id = extension_id.clone();
            define(
                o,
                "getAll",
                it.native("permissions.getAll", 1, move |it, _, args| {
                    let granted = all_granted_host.borrow().granted(&all_granted_id);
                    let value = it
                        .json_parse(&permissions_json(&granted).stringify_pretty())
                        .unwrap_or_else(|_| it.object());
                    respond(it, &args, value)
                }),
            );
            let request_host = host.clone();
            let request_id = extension_id.clone();
            let request_optional = optional.clone();
            define(
                o,
                "request",
                it.native("permissions.request", 2, move |it, _, args| {
                    let wanted = args.first().cloned().unwrap_or(Value::Undefined);
                    let requested: Vec<String> = string_list_member(it, &wanted, "permissions")
                        .into_iter()
                        .chain(string_list_member(it, &wanted, "origins"))
                        .collect();
                    // No prompt UI exists, so only permissions the manifest
                    // already declared optional can be granted.
                    let allowed = requested
                        .iter()
                        .all(|p| request_optional.contains(p));
                    if allowed {
                        let mut granted = request_host.borrow().granted(&request_id);
                        for p in &requested {
                            if !granted.contains(p) {
                                granted.push(p.clone());
                            }
                        }
                        request_host.borrow_mut().set_granted(&request_id, granted);
                    }
                    respond(it, &args, Value::Bool(allowed))
                }),
            );
            let remove_host = host.clone();
            let remove_id = extension_id.clone();
            let remove_optional = optional.clone();
            let remove_declared = declared.clone();
            let remove_origins = origins.clone();
            define(
                o,
                "remove",
                it.native("permissions.remove", 2, move |it, _, args| {
                    let wanted = args.first().cloned().unwrap_or(Value::Undefined);
                    let requested: Vec<String> = string_list_member(it, &wanted, "permissions")
                        .into_iter()
                        .chain(string_list_member(it, &wanted, "origins"))
                        .collect();
                    let removable = requested.iter().all(|p| {
                        remove_optional.contains(p)
                            && !remove_declared.contains(p)
                            && !remove_origins.contains(p)
                    });
                    if removable {
                        let mut granted = remove_host.borrow().granted(&remove_id);
                        granted.retain(|p| !requested.contains(p));
                        remove_host.borrow_mut().set_granted(&remove_id, granted);
                    }
                    respond(it, &args, Value::Bool(removable))
                }),
            );
            define_event(it, o, "onAdded", listeners.clone(), |w| &mut w.permission_added);
            define_event(it, o, "onRemoved", listeners.clone(), |w| &mut w.permission_removed);
        }
    }

    let web_request_api = it.object();
    if privileged {
        let wr_listeners = listeners.clone();
        let on_before = it.object();
        if let Some(o) = on_before.as_object() {
            define(
                o,
                "addListener",
                it.native("webRequest.addListener", 3, move |it, _, args| {
                    let callback = args.first().filter(|v| v.is_callable()).cloned();
                    let blocking = args
                        .get(2)
                        .and_then(array_values)
                        .map(|opts| {
                            opts.iter()
                                .any(|v| it.to_string(v).map(|s| s == "blocking").unwrap_or(false))
                        })
                        .unwrap_or(false);
                    if blocking {
                        if let Some(callback) = callback {
                            wr_listeners.borrow_mut().web_request.push(callback);
                        }
                    }
                    Ok(Value::Undefined)
                }),
            );
        }
        if let Some(o) = web_request_api.as_object() {
            define(o, "onBeforeRequest", on_before);
            // Header phases fire for real: a listener gets the header list and
            // may replace it (ClearURLs strips its own bookkeeping headers).
            let send = web_request_header_event(
                it,
                listeners.clone(),
                "webRequest.onBeforeSendHeaders",
                |w| &mut w.web_request_send_headers,
            );
            define(o, "onBeforeSendHeaders", send);
            let received = web_request_header_event(
                it,
                listeners.clone(),
                "webRequest.onHeadersReceived",
                |w| &mut w.web_request_headers_received,
            );
            define(o, "onHeadersReceived", received);
            // Read-only phases exist so MV2 bundles that subscribe at startup
            // do not crash. They never fire: nothing reads their result yet.
            for name in [
                "onSendHeaders",
                "onBeforeRedirect",
                "onResponseStarted",
                "onCompleted",
                "onErrorOccurred",
            ] {
                let event = it.object();
                if let Some(e) = event.as_object() {
                    define(
                        e,
                        "addListener",
                        it.native("webRequest.addListener", 0, |_, _, _| Ok(Value::Undefined)),
                    );
                    define(
                        e,
                        "removeListener",
                        it.native("webRequest.removeListener", 0, |_, _, _| Ok(Value::Undefined)),
                    );
                    define(
                        e,
                        "hasListener",
                        it.native("webRequest.hasListener", 0, |_, _, _| Ok(Value::Bool(false))),
                    );
                }
                define(o, name, event);
            }
        }
    }
    let scripting_api = it.object();
    if privileged {
        let exec_host = host.clone();
        let exec_id = extension_id.clone();
        if let Some(o) = scripting_api.as_object() {
            define(
                o,
                "executeScript",
                it.native("scripting.executeScript", 2, move |it, _, args| {
                    let injection = args.first().cloned().unwrap_or(Value::Undefined);
                    let target = member(it, &injection, "target").unwrap_or(Value::Undefined);
                    let tab_id = number_member(it, &target, "tabId").map(|n| n as u64);
                    let files = string_list_member(it, &injection, "files");
                    let world = string_member(it, &injection, "world")
                        .unwrap_or_else(|| "ISOLATED".into());
                    let function = member(it, &injection, "func");
                    // The engine keeps no source text for closures, so a
                    // function value cannot be serialized into another world.
                    // A source string is accepted as a Veyra extension; files
                    // are the portable path.
                    let source = match function {
                        Some(Value::String(code)) => Some(code.to_string()),
                        Some(f) if f.is_undefined() => None,
                        Some(_) => {
                            return Err(veyra_js::JsError::type_error(
                                "chrome.scripting.executeScript: func must be a source string; \
                                 this engine does not retain function source text (use files)",
                            ))
                        }
                        None => None,
                    };
                    deferred_call(it, &exec_host, &exec_id, &args, |call| {
                        HostCommand::ExecuteScript {
                            extension_id: exec_id.clone(),
                            tab_id,
                            files,
                            source,
                            all_frames: false,
                            world,
                            call,
                        }
                    })
                }),
            );
            let css_host = host.clone();
            let css_id = extension_id.clone();
            define(
                o,
                "insertCSS",
                it.native("scripting.insertCSS", 2, move |it, _, args| {
                    let injection = args.first().cloned().unwrap_or(Value::Undefined);
                    let target = member(it, &injection, "target").unwrap_or(Value::Undefined);
                    let tab_id = number_member(it, &target, "tabId").map(|n| n as u64);
                    let files = string_list_member(it, &injection, "files");
                    let code = string_member(it, &injection, "css");
                    deferred_call(it, &css_host, &css_id, &args, |call| {
                        HostCommand::InsertCss {
                            extension_id: css_id.clone(),
                            tab_id,
                            files,
                            code,
                            call,
                        }
                    })
                }),
            );
        }
    }

    let action = it.object();
    if let Some(o) = action.as_object() {
        let set_host = host.clone();
        let set_id = extension_id.clone();
        define(
            o,
            "setBadgeText",
            it.native("setBadgeText", 1, move |it, _, args| {
                let detail = args.first().cloned().unwrap_or(Value::Undefined);
                let text = it
                    .get_member(detail, "text")
                    .ok()
                    .filter(|v| !v.is_undefined())
                    .and_then(|v| it.to_string(&v).ok())
                    .unwrap_or_default();
                set_host.borrow_mut().set_badge_text(&set_id, &text);
                Ok(Value::Undefined)
            }),
        );
        let get_host = host.clone();
        let get_id = extension_id.clone();
        define(
            o,
            "getBadgeText",
            it.native("getBadgeText", 1, move |it, _, args| {
                let text = get_host
                    .borrow()
                    .badge(&get_id)
                    .map(|b| b.text)
                    .unwrap_or_default();
                if let Some(cb) = args.iter().find(|v| v.is_callable()).cloned() {
                    it.call_value(&cb, Value::Undefined, vec![Value::string(text.clone())])?;
                }
                Ok(Value::string(text))
            }),
        );
        let get_color_host = host.clone();
        let get_color_id = extension_id.clone();
        define(
            o,
            "getBadgeBackgroundColor",
            it.native("getBadgeBackgroundColor", 1, move |it, _, args| {
                let color = get_color_host
                    .borrow()
                    .badge(&get_color_id)
                    .and_then(|b| b.color.clone())
                    .unwrap_or_else(|| "#000000".into());
                if let Some(cb) = args.iter().find(|v| v.is_callable()).cloned() {
                    it.call_value(&cb, Value::Undefined, vec![Value::string(color.clone())])?;
                }
                Ok(Value::string(color))
            }),
        );
        let color_host = host.clone();
        let color_id = extension_id.clone();
        define(
            o,
            "setBadgeBackgroundColor",
            it.native("setBadgeBackgroundColor", 1, move |it, _, args| {
                let detail = args.first().cloned().unwrap_or(Value::Undefined);
                let color = it.get_member(detail, "color").ok();
                let value = match color {
                    Some(v) if !v.is_undefined() => {
                        if let Some(items) = array_values(&v) {
                            let mut parts = Vec::new();
                            for item in items.iter().take(3) {
                                let n = it.to_number_value(item).unwrap_or(0.0).clamp(0.0, 255.0) as u8;
                                parts.push(format!("{n:02x}"));
                            }
                            format!("#{}", parts.concat())
                        } else {
                            it.to_string(&v).unwrap_or_default()
                        }
                    }
                    _ => String::new(),
                };
                if !value.is_empty() {
                    color_host.borrow_mut().set_badge_color(&color_id, value);
                }
                Ok(Value::Undefined)
            }),
        );
    }

    let commands_api = it.object();
    if let Some(o) = commands_api.as_object() {
        define(
            o,
            "getAll",
            it.native("commands.getAll", 1, |it, _, args| respond(it, &args, it.array_from(Vec::new()))),
        );
        define_event(it, o, "onCommand", listeners.clone(), |w| &mut w.command);
    }
    let context_menus = it.object();
    if let Some(o) = context_menus.as_object() {
        define(
            o,
            "create",
            it.native("contextMenus.create", 2, |it, _, args| {
                respond(it, &args, Value::Number(1.0))
            }),
        );
        define(
            o,
            "removeAll",
            it.native("contextMenus.removeAll", 1, |it, _, args| respond(it, &args, Value::Undefined)),
        );
        define_event(it, o, "onClicked", listeners.clone(), |w| &mut w.context_menu);
    }
    let extension_api = it.object();
    if let Some(o) = extension_api.as_object() {
        define(
            o,
            "isAllowedFileSchemeAccess",
            it.native("extension.isAllowedFileSchemeAccess", 1, |it, _, args| {
                respond(it, &args, Value::Bool(false))
            }),
        );
    }

    let chrome = it.object();
    if let Some(o) = chrome.as_object() {
        define(o, "runtime", runtime.clone());
        define(o, "storage", storage.clone());
        if privileged {
            define(o, "tabs", tabs_api.clone());
            define(o, "alarms", alarms_api.clone());
            define(o, "permissions", permissions_api.clone());
            define(o, "scripting", scripting_api.clone());
            define(o, "commands", commands_api.clone());
            define(o, "contextMenus", context_menus.clone());
            if has_web_request {
                define(o, "webRequest", web_request_api.clone());
            }
        }
        define(o, "action", action.clone());
        define(o, "extension", extension_api.clone());
        // MV2 extensions reach the same badge surface through browserAction
        // and pageAction. Only the badge calls exist; no popup or click
        // dispatch is claimed.
        define(o, "browserAction", action.clone());
        define(o, "pageAction", action);
    }
    it.set_global("chrome", chrome);
    // Firefox's promise namespace. The shim wraps the callback APIs above so
    // `browser.tabs.query(...).then(...)` works; APIs with no implementation
    // reject with a message naming them.
    if let Err(e) = it.eval_script(crate::browser_compat::BROWSER_SHIM) {
        host.borrow_mut()
            .errors
            .push(format!("[{id}] browser promise shim: {e}"));
    }
}

impl ExtensionHost {
    pub(crate) fn instance_mut(&mut self, id: &str) -> Option<&mut ExtensionInstance> {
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
        if std::env::var_os("VEYRA_DEBUG_EXT").is_some() {
            eprintln!(
                "PORT post id={id} from_background={from_background} bytes={} closed={}",
                text.len(),
                port.closed
            );
        }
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
        let out = if from_background {
            std::mem::take(&mut port.to_background)
        } else {
            std::mem::take(&mut port.to_content)
        };
        if !out.is_empty() && std::env::var_os("VEYRA_DEBUG_EXT").is_some() {
            eprintln!(
                "PORT take id={id} for_background={from_background} count={}",
                out.len()
            );
        }
        out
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

/// Install the `chrome.*` bridge in an extension page's own world and switch
/// the page to extension CSP. Called before the page's scripts run, so a
/// popup that calls `chrome.runtime` at top level works.
pub fn attach_extension_page(
    host: &Rc<RefCell<ExtensionHost>>,
    page: &mut Page,
) -> bool {
    if page.url.scheme != "chrome-extension" {
        return false;
    }
    let (id, storage) = {
        let host = host.borrow();
        let Some(instance) = host.instance(&page.url.host) else {
            return false;
        };
        (instance.package.id.clone(), instance.storage_handle())
    };
    page.extension_page = true;
    page.js.extension_csp = true;
    // A page world has its own onMessage/onConnect listeners; sharing the
    // background's list would deliver page messages to background callbacks.
    install_api(
        &mut page.js,
        host.clone(),
        &id,
        &page.url.to_string(),
        false,
        Rc::new(RefCell::new(WorldListeners::default())),
        storage,
    );
    true
}

/// Attach every matching content script to a freshly built page. The page owns
/// the isolated `Interp`; the host owns the persistent background runtime.
pub fn attach_page(host: &Rc<RefCell<ExtensionHost>>, page: &mut Page) {
    if page.extensions_attached {
        return;
    }
    page.extensions_attached = true;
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
    if std::env::var_os("VEYRA_DEBUG_EXT").is_some() {
        let ready = page
            .js
            .eval_script("document.readyState")
            .map(|v| page.js.to_string(&v).unwrap_or_default())
            .unwrap_or_default();
        eprintln!("attach_page {url} styles={} scripts={} ready={ready}", styles.len(), scripts.len());
    }
    for (id, path, source) in styles {
        page.add_extension_css(&source);
        let _ = id;
        let _ = path;
    }
    page.extension_host = Some(host.clone());
    for (id, path, source) in scripts {
        let name = format!("{id}:{path}");
        // `document_start` runs now, before `DOMContentLoaded`; the other two
        // points are run by `Page::finish_load` at their own moment.
        let run_at = run_at_for(&host, &id, &path);
        if run_at == "document_start" {
            if let Err(e) = page.run_extension_script(&source, &name, host.clone(), &id, &url) {
                host.borrow_mut().errors.push(format!("content {name}: {e}"));
            }
        } else {
            page.deferred_content
                .push((id.clone(), name, source, run_at));
        }
    }
}

/// The `run_at` the script at `path` asked for. A script listed by two
/// entries runs at the earlier point.
fn run_at_for(host: &Rc<RefCell<ExtensionHost>>, id: &str, path: &str) -> String {
    let host = host.borrow();
    let Some(inst) = host.instance(id) else { return "document_idle".into() };
    let mut point = "document_idle";
    for script in &inst.package.manifest.content_scripts {
        if script.js.iter().any(|p| p == path) && script.run_at == "document_start" {
            point = "document_start";
        }
    }
    point.to_string()
}

/// Convert a load error into the text shown by the shell/CLI. Kept here so the
/// installer has one place to grow when CRX3 and XPI land.
pub fn load_error_text(error: LoadError) -> String {
    error.to_string()
}

pub fn has_tabs_permission(package: &ExtensionPackage) -> bool {
    package
        .manifest
        .permissions
        .iter()
        .any(|p| p == "tabs" || p == "<all_urls>" || p.contains("://"))
}

fn tab_json(tab: &TabInfo) -> String {
    Json::Obj(vec![
        ("id".into(), Json::Num(tab.id as f64)),
        ("url".into(), Json::Str(tab.url.clone())),
        ("title".into(), Json::Str(tab.title.clone())),
        ("active".into(), Json::Bool(tab.active)),
        ("index".into(), Json::Num(tab.index as f64)),
        ("windowId".into(), Json::Num(tab.window_id as f64)),
    ])
    .stringify_pretty()
}

/// Read the extension's `declarative_net_request` rule files. Missing files,
/// unsupported action types and regex filters are skipped; the engine only
/// claims the documented subset.
fn load_dnr_rules(package: &ExtensionPackage) -> Vec<DnrRule> {
    let permissions = &package.manifest.permissions;
    let declares = permissions.iter().any(|p| {
        p == "declarativeNetRequest" || p == "declarativeNetRequestWithHostAccess"
    });
    if !declares {
        return Vec::new();
    }
    let Some(dnr) = package.manifest.raw.get("declarative_net_request") else {
        return Vec::new();
    };
    let mut rules = Vec::new();
    for resource in dnr
        .get("rule_resources")
        .and_then(|r| r.as_array())
        .unwrap_or(&[])
    {
        if resource.get("enabled").and_then(|e| e.as_bool()) == Some(false) {
            continue;
        }
        let Some(path) = resource.get("path").and_then(|p| p.as_str()) else {
            continue;
        };
        if path.split('/').any(|part| part == ".." || part == ".") {
            continue;
        }
        // Store manifests use root-relative paths (`/rulesets/...`); joining
        // that directly would escape the package directory.
        let Ok(text) =
            std::fs::read_to_string(package.dir.join(path.trim_start_matches('/')))
        else {
            continue;
        };
        let Ok(Json::Arr(list)) = json::parse(&text) else {
            continue;
        };
        for rule in list {
            let action = rule
                .get("action")
                .and_then(|a| a.get("type"))
                .and_then(|t| t.as_str())
                .unwrap_or("block");
            if action != "block" && action != "allow" && action != "redirect" {
                continue;
            }
            let redirect = rule
                .get("action")
                .and_then(|a| a.get("redirect"))
                .and_then(|r| r.get("url"))
                .and_then(|u| u.as_str())
                .map(|u| u.to_string());
            // A redirect rule without a target cannot be honoured, and
            // treating it as a block would break the page instead.
            if action == "redirect" && redirect.is_none() {
                continue;
            }
            let condition = rule.get("condition");
            let url_filter = condition
                .and_then(|c| c.get("urlFilter"))
                .and_then(|f| f.as_str())
                .map(|f| f.to_string());
            let resource_types = condition
                .and_then(|c| c.get("resourceTypes"))
                .and_then(|t| t.as_array())
                .map(|list| {
                    list.iter()
                        .filter_map(|t| t.as_str().map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let string_list = |key: &str| {
                condition
                    .and_then(|c| c.get(key))
                    .and_then(|v| v.as_array())
                    .map(|list| {
                        list.iter()
                            .filter_map(|v| v.as_str().map(|s| s.to_ascii_lowercase()))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let request_domains: Vec<String> = string_list("requestDomains");
            // Chrome rejects a rule with no condition; a manifest rule that
            // only uses `regexFilter` (unsupported here) must not degrade to
            // match-everything.
            if url_filter.is_none() && request_domains.is_empty() {
                continue;
            }
            rules.push(DnrRule {
                request_domains,
                excluded_request_domains: string_list("excludedRequestDomains"),
                priority: rule
                    .get("priority")
                    .and_then(|p| p.as_f64())
                    .unwrap_or(1.0)
                    .max(0.0) as u64,
                action: action.to_string(),
                redirect,
                url_filter,
                resource_types,
            });
        }
    }
    rules
}

fn dnr_rule_matches(rule: &DnrRule, url: &str, kind: &str) -> bool {
    let host = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .rsplit('@')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let domain_matches = |domain: &str| {
        host == domain
            || (host.ends_with(domain)
                && host.len() > domain.len()
                && host.as_bytes()[host.len() - domain.len() - 1] == b'.')
    };
    if !rule.request_domains.is_empty() && !rule.request_domains.iter().any(|d| domain_matches(d)) {
        return false;
    }
    if rule.excluded_request_domains.iter().any(|d| domain_matches(d)) {
        return false;
    }
    if !rule.resource_types.is_empty()
        && !rule
            .resource_types
            .iter()
            .any(|t| t == "all" || t.eq_ignore_ascii_case(kind))
    {
        return false;
    }
    let Some(filter) = &rule.url_filter else {
        // A rule can be scoped only by requestDomains/resourceTypes.
        return true;
    };
    dnr_url_filter_matches(filter, url)
}

/// Chrome's `urlFilter` subset used by real rulesets: `||domain` host anchors,
/// `|` start/end anchors, `*` wildcards, and `^` as a separator (anything but
/// a letter, digit, `_-.%`, or the end of the URL).
fn dnr_url_filter_matches(filter: &str, url: &str) -> bool {
    let url = url.to_ascii_lowercase();
    let filter = filter.to_ascii_lowercase();
    let (mut pattern, domain_anchor) = match filter.strip_prefix("||") {
        Some(rest) => (rest, true),
        None => (filter.as_str(), false),
    };
    let start_anchor = pattern.starts_with('|');
    if start_anchor {
        pattern = &pattern[1..];
    }
    let end_anchor = pattern.ends_with('|');
    if end_anchor {
        pattern = &pattern[..pattern.len() - 1];
    }
    if pattern.is_empty() {
        return true;
    }

    let match_at = |start: usize| -> bool {
        let mut p = pattern.chars().peekable();
        let mut i = start;
        let bytes = url.as_bytes();
        while let Some(c) = p.next() {
            match c {
                '*' => {
                    while p.peek() == Some(&'*') {
                        p.next();
                    }
                    let rest: String = p.clone().collect();
                    if rest.is_empty() {
                        return !end_anchor;
                    }
                    let mut j = i;
                    while j <= url.len() {
                        if url.is_char_boundary(j) && dnr_match_from(&rest, &url[j..], end_anchor) {
                            return true;
                        }
                        j += 1;
                    }
                    return false;
                }
                '^' => {
                    let sep = i >= bytes.len()
                        || !(bytes[i].is_ascii_alphanumeric()
                            || matches!(bytes[i], b'_' | b'-' | b'.' | b'%'));
                    if !sep {
                        return false;
                    }
                }
                ch => {
                    if i >= url.len() || !url[i..].starts_with(ch) {
                        return false;
                    }
                    i += ch.len_utf8();
                }
            }
        }
        !end_anchor || i == url.len()
    };

    if domain_anchor {
        // The host token ends at the first separator or wildcard; it matches
        // the exact host or a subdomain of it, never a path substring.
        let host_end = pattern
            .find(|c: char| c == '^' || c == '/' || c == '*' || c == ':')
            .unwrap_or(pattern.len());
        let token = &pattern[..host_end];
        let host = url
            .split_once("://")
            .map(|(_, rest)| rest)
            .unwrap_or(&url)
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("")
            .rsplit('@')
            .next()
            .unwrap_or("")
            .split(':')
            .next()
            .unwrap_or("");
        let host_match = host == token
            || (host.ends_with(token)
                && host.len() > token.len()
                && host.as_bytes()[host.len() - token.len() - 1] == b'.');
        if !host_match {
            return false;
        }
        // Match the remainder against the URL from the end of the host.
        let Some(offset) = url.find(host) else { return false };
        return dnr_match_from(&pattern[host_end..], &url[offset + host.len()..], end_anchor);
    }
    if start_anchor {
        return match_at(0);
    }
    // Unanchored filters match anywhere in the URL.
    (0..=url.len()).any(|i| url.is_char_boundary(i) && match_at(i))
}

fn dnr_match_from(pattern: &str, text: &str, end_anchor: bool) -> bool {
    if pattern.is_empty() {
        return !end_anchor || text.is_empty();
    }
    let mut p = pattern.chars().peekable();
    let mut i = 0;
    while let Some(c) = p.next() {
        match c {
            '*' => {
                while p.peek() == Some(&'*') {
                    p.next();
                }
                let rest: String = p.clone().collect();
                if rest.is_empty() {
                    return !end_anchor;
                }
                for (j, _) in text.char_indices().chain(std::iter::once((text.len(), ' '))) {
                    if dnr_match_from(&rest, &text[j..], end_anchor) {
                        return true;
                    }
                }
                return false;
            }
            '^' => {
                if i < text.len() {
                    let c = text.as_bytes()[i];
                    if c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b'%') {
                        return false;
                    }
                }
            }
            ch => {
                if !text[i..].starts_with(ch) {
                    return false;
                }
                i += ch.len_utf8();
            }
        }
    }
    !end_anchor || i == text.len()
}

/// Host patterns as MV2 keeps them: `host_permissions` plus any `permissions`
/// entry that looks like a match pattern.
fn host_patterns(package: &ExtensionPackage) -> Vec<String> {
    let manifest = &package.manifest;
    let mut patterns = manifest.host_permissions.clone();
    patterns.extend(
        manifest
            .permissions
            .iter()
            .filter(|p| p.contains("://"))
            .cloned(),
    );
    patterns
}

fn host_permission_matches(patterns: &[String], url: &str) -> bool {
    let Some(parsed) = veyra_common::Url::parse(url) else {
        return false;
    };
    for pattern in patterns {
        if pattern == "<all_urls>" {
            return true;
        }
        let Some((scheme, rest)) = pattern.split_once("://") else {
            continue;
        };
        if scheme != "*" && !scheme.eq_ignore_ascii_case(&parsed.scheme) {
            continue;
        }
        let host = rest.split('/').next().unwrap_or(rest);
        if host == "*" {
            return true;
        }
        if let Some(suffix) = host.strip_prefix("*.") {
            if parsed.host.ends_with(suffix) {
                return true;
            }
        } else if parsed.host.eq_ignore_ascii_case(host) {
            return true;
        }
    }
    false
}

/// Build one `webRequest` event object whose blocking listeners are stored
/// in the given listener list. Header events get the same shape as
/// `onBeforeRequest` so a bundle that subscribes blindly does not crash.
fn web_request_header_event(
    it: &mut Interp,
    listeners: Listeners,
    name: &'static str,
    slot: fn(&mut WorldListeners) -> &mut Vec<Value>,
) -> Value {
    let event = it.object();
    if let Some(e) = event.as_object() {
        define(
            e,
            "addListener",
            it.native(name, 3, move |it, _, args| {
                let callback = args.first().filter(|v| v.is_callable()).cloned();
                let blocking = args
                    .get(2)
                    .and_then(array_values)
                    .map(|opts| {
                        opts.iter()
                            .any(|v| it.to_string(v).map(|s| s == "blocking").unwrap_or(false))
                    })
                    .unwrap_or(false);
                if blocking {
                    if let Some(callback) = callback {
                        slot(&mut listeners.borrow_mut()).push(callback);
                    }
                }
                Ok(Value::Undefined)
            }),
        );
        define(
            e,
            "removeListener",
            it.native("webRequest.removeListener", 0, |_, _, _| Ok(Value::Undefined)),
        );
        define(
            e,
            "hasListener",
            it.native("webRequest.hasListener", 0, |_, _, _| Ok(Value::Bool(false))),
        );
    }
    event
}

/// Turn a listener's return value into a header list. `None` means the
/// listener did not return one, so the current list stays.
fn header_list_from(
    it: &mut Interp,
    value: Value,
    phase: HeaderPhase,
) -> Option<Vec<(String, String)>> {
    let key = match phase {
        HeaderPhase::Request => "requestHeaders",
        HeaderPhase::Response => "responseHeaders",
    };
    let list = it.get_member(value, key).ok()?;
    let items = array_values(&list)?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let name = it
            .get_member(item.clone(), "name")
            .ok()
            .and_then(|v| it.to_string(&v).ok())?;
        if name.is_empty() {
            continue;
        }
        let value = it
            .get_member(item, "value")
            .ok()
            .and_then(|v| it.to_string(&v).ok())
            .unwrap_or_default();
        out.push((name, value));
    }
    Some(out)
}

/// Run the blocking `onBeforeSendHeaders`/`onHeadersReceived` listeners of one
/// extension and apply the header list each one returns.
fn web_request_headers(
    host: &mut ExtensionHost,
    id: &str,
    url: &str,
    kind: &str,
    phase: HeaderPhase,
    headers: &mut Vec<(String, String)>,
) {
    let Some(instance) = host.instance_mut(id) else {
        return;
    };
    let listeners = {
        let l = instance.listeners.borrow();
        match phase {
            HeaderPhase::Request => l.web_request_send_headers.clone(),
            HeaderPhase::Response => l.web_request_headers_received.clone(),
        }
    };
    if listeners.is_empty() {
        return;
    }
    let Some(mut background) = instance.background.take() else {
        return;
    };
    let info = background.object();
    if let Some(o) = info.as_object() {
        let key = match phase {
            HeaderPhase::Request => "requestHeaders",
            HeaderPhase::Response => "responseHeaders",
        };
        let list = background.array_from(
            headers
                .iter()
                .map(|(k, v)| {
                    let h = background.object();
                    if let Some(r) = h.as_object() {
                        define(r, "name", Value::string(k.clone()));
                        define(r, "value", Value::string(v.clone()));
                    }
                    h
                })
                .collect(),
        );
        define(o, "url", Value::string(url.to_string()));
        define(o, "method", Value::string("GET"));
        define(o, "type", Value::string(kind.to_string()));
        define(o, "tabId", Value::Number(-1.0));
        define(o, "frameId", Value::Number(0.0));
        define(o, "requestId", Value::string(format!("veyra-{url}")));
        define(o, "timeStamp", Value::Number(background.now));
        define(o, key, list);
    }
    for listener in listeners {
        match background.call_value(&listener, Value::Undefined, vec![info.clone()]) {
            Ok(value) => {
                if let Some(next) = header_list_from(&mut background, value, phase) {
                    *headers = next;
                }
            }
            Err(e) => host
                .errors
                .push(format!("[{id}] webRequest header listener: {e}")),
        }
    }
    let _ = background.run_microtasks();
    if let Some(instance) = host.instance_mut(id) {
        instance.background = Some(background);
    }
}

/// Run the blocking `onBeforeRequest` listeners of one extension. The
/// background interpreter is taken out first so a listener that calls back
/// into the browser does not see the host borrowed.
fn web_request_action(
    host: &mut ExtensionHost,
    id: &str,
    url: &str,
    kind: &str,
) -> veyra_net::intercept::Action {
    use veyra_net::intercept::Action;
    let Some(instance) = host.instance_mut(id) else {
        return Action::Allow;
    };
    let listeners = instance.listeners.borrow().web_request.clone();
    if listeners.is_empty() {
        return Action::Allow;
    }
    let Some(mut background) = instance.background.take() else {
        // A suspended event page has no listener yet; the request is allowed.
        return Action::Allow;
    };
    let info = background.object();
    if let Some(o) = info.as_object() {
        define(o, "url", Value::string(url.to_string()));
        define(o, "method", Value::string("GET"));
        define(o, "type", Value::string(kind.to_string()));
        define(o, "tabId", Value::Number(-1.0));
        define(o, "frameId", Value::Number(0.0));
        define(o, "requestId", Value::string(format!("veyra-{url}")));
        define(o, "timeStamp", Value::Number(background.now));
    }
    let mut action = Action::Allow;
    for listener in listeners {
        match background.call_value(&listener, Value::Undefined, vec![info.clone()]) {
            Ok(value) => {
                let cancel = background
                    .get_member(value.clone(), "cancel")
                    .map(|v| v.truthy())
                    .unwrap_or(false);
                if cancel {
                    action = Action::Block;
                    break;
                }
                // `redirectUrl` is what clearurls-style extensions return:
                // the same request, minus its tracking parameters.
                let redirect = match background.get_member(value, "redirectUrl") {
                    Ok(Value::String(s)) if !s.is_empty() => Some(s.to_string()),
                    _ => None,
                };
                if let Some(target) = redirect {
                    action = Action::Redirect(target);
                    break;
                }
            }
            Err(e) => host.errors.push(format!("[{id}] onBeforeRequest: {e}")),
        }
    }
    let _ = background.run_microtasks();
    if let Some(instance) = host.instance_mut(id) {
        instance.background = Some(background);
    }
    action
}

fn request_kind(resource_type: veyra_net::ResourceType) -> &'static str {
    use veyra_net::ResourceType;
    match resource_type {
        ResourceType::Document => "main_frame",
        ResourceType::StyleSheet => "stylesheet",
        ResourceType::Script => "script",
        ResourceType::Image => "image",
        ResourceType::Font => "font",
        ResourceType::Fetch => "xmlhttprequest",
        ResourceType::Other => "other",
    }
}

/// Install the thread's request filter. Rules are read from the host on every
/// request, so installing, disabling or removing an extension needs no
/// re-installation.
pub fn install_request_filter(host: &Rc<RefCell<ExtensionHost>>) {
    use veyra_net::intercept::Action;
    let weak = Rc::downgrade(host);
    let request = {
        let weak = weak.clone();
        move |url: &str, resource_type: veyra_net::ResourceType| -> Action {
            let Some(host) = weak.upgrade() else {
                return Action::Allow;
            };
            let action = host
                .borrow_mut()
                .request_action(url, request_kind(resource_type));
            action
        }
    };
    let request_headers = {
        let weak = weak.clone();
        move |url: &str, resource_type: veyra_net::ResourceType, headers: &mut Vec<(String, String)>| {
            let Some(host) = weak.upgrade() else {
                return;
            };
            host.borrow_mut().rewrite_headers(
                url,
                request_kind(resource_type),
                HeaderPhase::Request,
                headers,
            );
        }
    };
    let response_headers = {
        let weak = weak.clone();
        move |url: &str, resource_type: veyra_net::ResourceType, headers: &mut Vec<(String, String)>| {
            let Some(host) = weak.upgrade() else {
                return;
            };
            host.borrow_mut().rewrite_headers(
                url,
                request_kind(resource_type),
                HeaderPhase::Response,
                headers,
            );
        }
    };
    veyra_net::intercept::set_hooks(Some(Rc::new(veyra_net::intercept::Hooks {
        request: Box::new(request),
        request_headers: Box::new(request_headers),
        response_headers: Box::new(response_headers),
    })));
}

/// Swap an installed extension's package after a verified update, preserving
/// its storage, badge, granted permissions and alarms. The background world is
/// shut down and re-initialized from the new package.
pub fn replace_extension(
    host: &Rc<RefCell<ExtensionHost>>,
    id: &str,
    package: ExtensionPackage,
    note: &str,
) -> Result<(), String> {
    {
        let mut h = host.borrow_mut();
        let Some(inst) = h.instance_mut(id) else {
            return Err(format!("extension {id} is not installed"));
        };
        if package.id != id {
            return Err(format!(
                "update package id {} does not match installed {id}",
                package.id
            ));
        }
        if let Some(mut background) = inst.background.take() {
            background.shutdown();
        }
        inst.background_running = false;
        inst.dnr_rules = load_dnr_rules(&package);
        inst.package = package;
        inst.install_note = note.to_string();
        let mut listeners = inst.listeners.borrow_mut();
        listeners.web_request.clear();
        listeners.web_request_send_headers.clear();
        listeners.web_request_headers_received.clear();
        listeners.message.clear();
    }
    init_background(host, id)?;
    Ok(())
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
    let dnr_rules = load_dnr_rules(&package);
    let instance = ExtensionInstance {
        package,
        storage: Rc::new(RefCell::new(ExtensionStorage::new(storage_root, &id))),
        background: None,
        listeners: Rc::new(RefCell::new(WorldListeners::default())),
        background_running: false,
        enabled: true,
        persistent,
        last_activity: Instant::now(),
        dnr_rules,
        install_note: "unpacked".into(),
    };
    let was_enabled = host.borrow().load_state().get(&id).copied().unwrap_or(true);
    let mut instance = instance;
    instance.enabled = was_enabled;
    let manifest_permissions = instance.package.manifest.permissions.clone();
    let host_permissions = instance.package.manifest.host_permissions.clone();
    let enabled = instance.enabled;
    host.borrow_mut().instances.push(instance);
    host.borrow_mut()
        .grant_manifest_permissions(&id, &manifest_permissions, &host_permissions);
    if enabled {
        init_background(host, &id)?;
    }
    install_request_filter(host);
    Ok(id)
}

#[cfg(test)]
mod dnr_matcher_tests {
    use super::*;

    fn rule(domains: Vec<&str>, types: Vec<&str>) -> DnrRule {
        DnrRule {
            priority: 40,
            action: "block".into(),
            redirect: None,
            url_filter: None,
            resource_types: types.into_iter().map(str::to_string).collect(),
            request_domains: domains.into_iter().map(str::to_string).collect(),
            excluded_request_domains: Vec::new(),
        }
    }

    #[test]
    fn request_domains_and_url_filters_match_like_chrome() {
        let r = rule(vec!["googlesyndication.com"], vec!["script"]);
        assert!(dnr_rule_matches(&r, "https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js", "script"));
        assert!(dnr_rule_matches(&r, "https://googlesyndication.com/x.js", "script"));
        assert!(!dnr_rule_matches(&r, "https://notgooglesyndication.com/x.js", "script"));
        assert!(!dnr_rule_matches(&r, "https://pagead2.googlesyndication.com/x.js", "image"));

        let r = rule(vec![], vec![]);
        let mut r = r;
        r.url_filter = Some("||doubleclick.net^".into());
        assert!(dnr_rule_matches(&r, "https://securepubads.g.doubleclick.net/tag/js/gpt.js", "script"));
        assert!(!dnr_rule_matches(&r, "https://doubleclick.net.example.com/x", "script"));

        r.url_filter = Some("|https://ads.example/".into());
        assert!(dnr_rule_matches(&r, "https://ads.example/x", "image"));
        assert!(!dnr_rule_matches(&r, "https://sub.ads.example/x", "image"));

        r.url_filter = Some("*/track?*".into());
        assert!(dnr_rule_matches(&r, "https://a.example/track?id=1", "xmlhttprequest"));
        assert!(!dnr_rule_matches(&r, "https://a.example/track", "xmlhttprequest"));
    }
}
