//! Tabs, session history, bookmarks and the persistent browser profile.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{mpsc, Arc};
use std::time::Duration;

/// How long one load step in the window may spend before the shell paints.
const FRAME_BUDGET: Duration = Duration::from_millis(300);

/// Wall-clock cap for one script turn in the window. Polymer hydration of a
/// watch page legitimately has timer turns several seconds long, so this is
/// a runaway safety net, not a frame scheduler; the frame budget still lets
/// the shell paint between load steps.
fn window_js_turn_limit_ms() -> u64 {
    std::env::var("VEYRA_WINDOW_JS_TURN_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(30_000)
}

/// How many stylesheets deep a complete save follows `@import` and `url()`.
/// A cycle stops earlier, because a URL that was already fetched is never
/// fetched again.
const MAX_CSS_DEPTH: usize = 8;

use veyra_common::{Point, Size, Url};
use veyra_net::{Client, Request, ResourceType};

use crate::extensions::ExtensionHost;
use crate::page::{fetch_document_with_service_worker_arc, LoadOptions, LoadStep, LoadedDocument, Page};

pub struct Tab {
    /// Stable ID for `chrome.tabs`; it does not change when tabs reorder.
    pub id: u64,
    pub page: Page,
    pub history: Vec<Url>,
    pub index: usize,
    pub scroll_positions: Vec<Point>,
    pub pinned: bool,
    /// Target of a navigation that has not finished loading yet, so the
    /// address bar shows where the tab is going, not where it still is.
    pub pending_url: Option<Url>,
}

impl Tab {
    pub fn title(&self) -> String {
        self.page.title()
    }

    pub fn url(&self) -> String {
        match &self.pending_url {
            Some(url) => url.to_string(),
            None => self.page.url.to_string(),
        }
    }

    pub fn can_go_back(&self) -> bool {
        self.index > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.index + 1 < self.history.len()
    }
}

#[derive(Clone, Debug)]
pub struct Bookmark {
    pub title: String,
    pub url: Url,
}

#[derive(Clone, Debug)]
pub struct HistoryEntry {
    pub title: String,
    pub url: Url,
    pub visits: u64,
}

/// A navigation in flight. The document request runs on a worker thread so a
/// slow origin never blocks the window, and the page is then assembled a step
/// per frame by `poll`.
struct PendingNavigation {
    url: Url,
    tab: usize,
    rx: mpsc::Receiver<LoadedDocument>,
    kind: NavKind,
    index: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NavKind {
    Navigate,
    Back,
    Forward,
    Reload,
}

pub struct Browser {
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub bookmarks: Vec<Bookmark>,
    pub history: Vec<HistoryEntry>,
    pub viewport: Size,
    /// Device pixels per CSS pixel for pages in this browser.
    pub dpr: f32,
    pub client: Arc<Client>,
    /// Shared port hub and shared-worker registry for this browser session.
    pub port_hub: Arc<crate::worker::PortHub>,
    pub shared_workers: Arc<crate::worker::SharedWorkerRegistry>,
    pub service_workers: Arc<crate::service_worker::ServiceWorkerRegistry>,
    pub profile: Option<PathBuf>,
    /// Loaded unpacked extensions, their background runtimes and persistence.
    pub extensions: Rc<RefCell<ExtensionHost>>,
    /// Preferences behind `veyra://settings`, saved to `settings.tsv` next to
    /// the profile file. The page and the navigation path share this handle.
    pub settings: Rc<RefCell<crate::settings::Settings>>,
    /// Saved files behind `veyra://downloads`, persisted to `downloads.tsv`
    /// next to the profile file.
    pub downloads: Rc<RefCell<crate::downloads::Downloads>>,
    /// Waiting for bytes, and then for the page to finish building.
    pending: Option<PendingNavigation>,
    building: Option<Page>,
    build_nav: Option<(usize, Option<usize>, NavKind)>,
    next_tab_id: u64,
}

impl Browser {
    pub fn new(viewport: Size) -> Browser {
        let client = Arc::new(Client::new().unwrap_or_else(|_| Client::default()));
        let port_hub = Arc::new(crate::worker::PortHub::default());
        let shared_workers = Arc::new(crate::worker::SharedWorkerRegistry::new(port_hub.clone()));
        let service_workers = Arc::new(crate::service_worker::ServiceWorkerRegistry::new(
            port_hub.clone(),
        ));
        let mut browser = Browser {
            tabs: Vec::new(),
            active: 0,
            bookmarks: Vec::new(),
            history: Vec::new(),
            viewport,
            dpr: 1.0,
            client,
            port_hub,
            shared_workers,
            service_workers,
            profile: default_profile(),
            extensions: ExtensionHost::new(None),
            settings: Rc::new(RefCell::new(crate::settings::Settings::default())),
            downloads: Rc::new(RefCell::new(crate::downloads::Downloads::new(
                crate::downloads::Downloads::default_dir(),
            ))),
            pending: None,
            building: None,
            build_nav: None,
            next_tab_id: 1,
        };
        browser.load_profile();
        browser.new_tab("veyra://newtab");
        browser
    }

    pub fn with_home(viewport: Size, home: &str) -> Browser {
        let mut b = Browser::new(viewport);
        b.navigate(home);
        b
    }

    fn alloc_tab_id(&mut self) -> u64 {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        id
    }

    fn extension_tab_snapshot(&self) -> Vec<crate::extensions::TabInfo> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| crate::extensions::TabInfo {
                id: tab.id,
                url: tab.url(),
                title: tab.title(),
                active: index == self.active,
                index: index as u32,
                window_id: 1,
            })
            .collect()
    }

    fn sync_extension_tabs(&self) {
        self.extensions
            .borrow_mut()
            .sync_tabs(self.extension_tab_snapshot());
    }

    /// Apply tab mutations that extension code queued during this frame.
    /// Results are delivered back into the background world that asked.
    fn apply_extension_commands(&mut self) {
        let commands = self.extensions.borrow_mut().take_commands();
        for command in commands {
            match command {
                crate::extensions::HostCommand::CreateTab { url, active, call } => {
                    let previous = self.active;
                    self.new_tab(&url);
                    if !active {
                        self.active = previous;
                    }
                    let tab = self.tabs.last().map(|t| crate::extensions::TabInfo {
                        id: t.id,
                        url: t.url(),
                        title: t.title(),
                        active: self.active == self.tabs.len() - 1,
                        index: (self.tabs.len() - 1) as u32,
                        window_id: 1,
                    });
                    let json = tab
                        .map(|t| crate::extensions::tab_info_json(&t))
                        .unwrap_or_else(|| "null".into());
                    self.extensions.borrow_mut().complete_call(call, &json);
                }
                crate::extensions::HostCommand::UpdateTab { tab_id, url, active, call } => {
                    if let Some(index) = self.tabs.iter().position(|t| t.id == tab_id) {
                        if active == Some(true) {
                            self.activate(index);
                        }
                        if let Some(url) = url {
                            self.active = index;
                            self.navigate(&url);
                        }
                    }
                    let tab = self
                        .tabs
                        .iter()
                        .position(|t| t.id == tab_id)
                        .map(|i| crate::extensions::TabInfo {
                            id: self.tabs[i].id,
                            url: self.tabs[i].url(),
                            title: self.tabs[i].title(),
                            active: i == self.active,
                            index: i as u32,
                            window_id: 1,
                        });
                    let json = tab
                        .map(|t| crate::extensions::tab_info_json(&t))
                        .unwrap_or_else(|| "null".into());
                    self.extensions.borrow_mut().complete_call(call, &json);
                }
                crate::extensions::HostCommand::RemoveTabs { tab_ids, call } => {
                    for id in tab_ids {
                        if let Some(index) = self.tabs.iter().position(|t| t.id == id) {
                            self.close_tab(index);
                        }
                    }
                    self.extensions.borrow_mut().complete_call(call, "null");
                }
                crate::extensions::HostCommand::ExecuteScript {
                    extension_id,
                    tab_id,
                    files,
                    source,
                    all_frames,
                    world,
                    call,
                } => {
                    let json = self.run_scripting_command(
                        &extension_id,
                        tab_id,
                        files,
                        source,
                        all_frames,
                        &world,
                    );
                    self.extensions.borrow_mut().complete_call(call, &json);
                }
                crate::extensions::HostCommand::InsertCss {
                    extension_id,
                    tab_id,
                    files,
                    code,
                    call,
                } => {
                    let json = self.run_scripting_css(&extension_id, tab_id, files, code);
                    self.extensions.borrow_mut().complete_call(call, &json);
                }
            }
        }
    }

    /// Resolve a tab target: an explicit ID or the active tab.
    fn scripting_tab(&self, tab_id: Option<u64>) -> Option<usize> {
        match tab_id {
            Some(id) => self.tabs.iter().position(|t| t.id == id),
            None => Some(self.active).filter(|i| *i < self.tabs.len()),
        }
    }

    fn run_scripting_command(
        &mut self,
        extension_id: &str,
        tab_id: Option<u64>,
        files: Vec<String>,
        source: Option<String>,
        all_frames: bool,
        world: &str,
    ) -> String {
        let _ = all_frames;
        if !world.eq_ignore_ascii_case("ISOLATED") {
            // A MAIN-world injection would share the page's heap; this slice
            // only runs isolated worlds, so say so rather than pretending.
            self.extensions
                .borrow_mut()
                .errors
                .push(format!("scripting: world {world} is unsupported (ISOLATED only)"));
            return "[]".into();
        }
        let Some(index) = self.scripting_tab(tab_id) else {
            return "[]".into();
        };
        let package_dir = self
            .extensions
            .borrow()
            .instance(extension_id)
            .map(|i| i.package.dir.clone());
        let Some(package_dir) = package_dir else {
            return "[]".into();
        };
        let mut script = source.unwrap_or_default();
        for file in files {
            if file.split('/').any(|p| p == ".." || p == ".") {
                self.extensions
                    .borrow_mut()
                    .errors
                    .push(format!("scripting: unsafe file path {file}"));
                return "[]".into();
            }
            match std::fs::read_to_string(package_dir.join(file.trim_start_matches('/'))) {
                Ok(text) => {
                    script.push('\n');
                    script.push_str(&text);
                }
                Err(e) => {
                    self.extensions
                        .borrow_mut()
                        .errors
                        .push(format!("scripting: file {file}: {e}"));
                    return "[]".into();
                }
            }
        }
        if script.trim().is_empty() {
            return "[]".into();
        }
        let page = &mut self.tabs[index].page;
        let page_url = page.url.to_string();
        match page.execute_extension_script(
            &script,
            "chrome.scripting",
            self.extensions.clone(),
            extension_id,
            &page_url,
        ) {
            Ok(value) => {
                let result = value.unwrap_or_else(|| "null".into());
                format!("[{{\"frameId\":0,\"result\":{result}}}]")
            }
            Err(e) => {
                self.extensions
                    .borrow_mut()
                    .errors
                    .push(format!("scripting: {e}"));
                "[]".into()
            }
        }
    }

    fn run_scripting_css(
        &mut self,
        extension_id: &str,
        tab_id: Option<u64>,
        files: Vec<String>,
        code: Option<String>,
    ) -> String {
        let Some(index) = self.scripting_tab(tab_id) else {
            return "null".into();
        };
        let package_dir = self
            .extensions
            .borrow()
            .instance(extension_id)
            .map(|i| i.package.dir.clone());
        let Some(package_dir) = package_dir else {
            return "null".into();
        };
        let mut css = code.unwrap_or_default();
        for file in files {
            if file.split('/').any(|p| p == ".." || p == ".") {
                self.extensions
                    .borrow_mut()
                    .errors
                    .push(format!("scripting: unsafe CSS path {file}"));
                return "null".into();
            }
            match std::fs::read_to_string(package_dir.join(file.trim_start_matches('/'))) {
                Ok(text) => {
                    css.push('\n');
                    css.push_str(&text);
                }
                Err(e) => {
                    self.extensions
                        .borrow_mut()
                        .errors
                        .push(format!("scripting: CSS file {file}: {e}"));
                    return "null".into();
                }
            }
        }
        if !css.trim().is_empty() {
            self.tabs[index].page.add_extension_css(&css);
        }
        "null".into()
    }

    fn options(&self) -> LoadOptions {
        let (scripts, user_scripts) = {
            let settings = self.settings.borrow();
            let scripts = !settings.block_scripts;
            let scripts_list = if settings.user_scripts {
                crate::settings::load_user_scripts(&settings.user_scripts_dir)
            } else {
                Vec::new()
            };
            (scripts, scripts_list)
        };
        LoadOptions {
            viewport: self.viewport,
            scripts,
            max_script_bytes: 64_000_000,
            dpr: self.dpr,
            storage_dir: self
                .profile
                .as_ref()
                .and_then(|p| p.parent().map(|p| p.to_path_buf())),
            extensions: self.extensions.borrow().package_dirs(),
            extensions_war: self.extensions.borrow().war_entries(),
            settings: Some(self.settings.clone()),
            extension_host: Some(self.extensions.clone()),
            user_scripts,
            downloads: Some(self.downloads.clone()),
            port_hub: Some(self.port_hub.clone()),
            shared_workers: Some(self.shared_workers.clone()),
            service_workers: Some(self.service_workers.clone()),
        }
    }

    pub fn active_tab(&self) -> Option<&Tab> {
        self.tabs.get(self.active)
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut Tab> {
        self.tabs.get_mut(self.active)
    }

    pub fn active_page_mut(&mut self) -> Option<&mut Page> {
        self.active_tab_mut().map(|t| &mut t.page)
    }

    pub fn open(&mut self, url: &str) -> &mut Tab {
        let mut page = Page::load_with_extension_host(
            self.client.clone(),
            url,
            self.options(),
            self.extensions.clone(),
        );
        self.attach_extensions(&mut page);
        self.record_visit(&page);
        let tab = Tab {
            id: self.alloc_tab_id(),
            history: vec![page.url.clone()],
            page,
            index: 0,
            scroll_positions: vec![Point::ZERO],
            pinned: false,
            pending_url: None,
        };
        if let Some(existing) = self.tabs.get_mut(self.active) {
            if existing.url() == "veyra://newtab" && existing.history.len() == 1 {
                *existing = tab;
                return &mut self.tabs[self.active];
            }
        }
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
        &mut self.tabs[self.active]
    }

    pub fn new_tab(&mut self, url: &str) {
        let mut page = Page::load_with_extension_host(
            self.client.clone(),
            url,
            self.options(),
            self.extensions.clone(),
        );
        self.attach_extensions(&mut page);
        self.record_visit(&page);
        let tab = Tab {
            id: self.alloc_tab_id(),
            history: vec![page.url.clone()],
            page,
            index: 0,
            scroll_positions: vec![Point::ZERO],
            pinned: false,
            pending_url: None,
        };
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
    }

    /// Open a package document as its own tab with an explicit viewport. Used
    /// for action popups and options pages; `chrome.*` is installed before the
    /// document's scripts run, exactly as for any `chrome-extension://` page.
    pub fn open_extension_surface(
        &mut self,
        extension_id: &str,
        path: &str,
        viewport: Size,
    ) -> Result<u64, String> {
        let dir = self
            .extensions
            .borrow()
            .instance(extension_id)
            .map(|i| i.package.dir.clone())
            .ok_or_else(|| format!("extension {extension_id} is not loaded"))?;
        let path = path.trim_start_matches('/');
        if path.is_empty()
            || path.split('/').any(|p| p == ".." || p == "." || p.is_empty())
            || path.contains('\\')
        {
            return Err(format!("unsafe extension page path {path:?}"));
        }
        if !dir.join(path).is_file() {
            return Err(format!(
                "extension {extension_id} has no page {path}"
            ));
        }
        let url = format!("chrome-extension://{extension_id}/{path}");
        let mut options = self.options();
        options.viewport = viewport;
        let mut page = Page::load_with_extension_host(
            self.client.clone(),
            &url,
            options,
            self.extensions.clone(),
        );
        self.attach_extensions(&mut page);
        let tab = Tab {
            id: self.alloc_tab_id(),
            history: vec![page.url.clone()],
            page,
            index: 0,
            scroll_positions: vec![Point::ZERO],
            pinned: false,
            pending_url: None,
        };
        let tab_id = tab.id;
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
        Ok(tab_id)
    }

    pub fn action_popup_path(&self, extension_id: &str) -> Option<String> {
        let host = self.extensions.borrow();
        let instance = host.instance(extension_id)?;
        let manifest = &instance.package.manifest;
        manifest
            .action
            .as_ref()
            .and_then(|a| a.default_popup.clone())
            .or_else(|| {
                manifest
                    .browser_action
                    .as_ref()
                    .and_then(|a| a.default_popup.clone())
            })
            .or_else(|| {
                manifest
                    .page_action
                    .as_ref()
                    .and_then(|a| a.default_popup.clone())
            })
    }

    pub fn options_page_path(&self, extension_id: &str) -> Option<String> {
        let host = self.extensions.borrow();
        let instance = host.instance(extension_id)?;
        let manifest = &instance.package.manifest;
        manifest
            .options_ui
            .as_ref()
            .map(|o| o.page.clone())
            .or_else(|| manifest.options_page.clone())
    }

    /// The action click surface. There is no toolbar yet, so this is the API a
    /// manager or test uses: it opens the declared popup at a fixed 400×600
    /// viewport (Chrome's maximum popup box is 800×600; content auto-sizing is
    /// not implemented). `Ok(None)` means the action declares no popup.
    pub fn click_action(&mut self, extension_id: &str) -> Result<Option<u64>, String> {
        let Some(path) = self.action_popup_path(extension_id) else {
            return Ok(None);
        };
        let tab = self.open_extension_surface(
            extension_id,
            &path,
            Size::new(400.0, 600.0),
        )?;
        Ok(Some(tab))
    }

    /// Open the extension's options page as a normal tab at the browser
    /// viewport. `options_ui.open_in_tab = false` is not honoured because there
    /// is no chrome://extensions page to embed it in.
    pub fn open_options_page(&mut self, extension_id: &str) -> Result<u64, String> {
        let path = self
            .options_page_path(extension_id)
            .ok_or_else(|| format!("extension {extension_id} declares no options page"))?;
        let viewport = self.viewport;
        self.open_extension_surface(extension_id, &path, viewport)
    }

    pub fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() {
            return;
        }
        // Drop work aimed at the tab being closed, and keep the rest pointing
        // at the tab it belongs to once indices shift.
        if self.pending.as_ref().map(|p| p.tab == index).unwrap_or(false) {
            self.pending = None;
        }
        if self.build_nav.as_ref().map(|(tab, _, _)| *tab == index).unwrap_or(false) {
            self.building = None;
            self.build_nav = None;
        }
        if let Some(pending) = self.pending.as_mut() {
            if pending.tab > index {
                pending.tab -= 1;
            }
        }
        if let Some((tab, _, _)) = self.build_nav.as_mut() {
            if *tab > index {
                *tab -= 1;
            }
        }
        self.tabs.remove(index);
        if self.tabs.is_empty() {
            self.new_tab("veyra://newtab");
            return;
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        } else if index < self.active {
            self.active -= 1;
        }
    }

    pub fn activate(&mut self, index: usize) {
        if index < self.tabs.len() {
            self.active = index;
        }
    }

    pub fn navigate(&mut self, url: &str) {
        self.begin_navigation(url, NavKind::Navigate, None);
    }

    /// Starts a navigation without waiting for it. The document is fetched on
    /// a worker thread; `poll` turns it into a page over the following frames,
    /// so the window keeps painting and accepting input meanwhile.
    fn begin_navigation(&mut self, url: &str, kind: NavKind, index: Option<usize>) {
        // A new navigation supersedes a build that is still assembling this
        // tab's previous page. Without this, pressing Back while a heavy page
        // boots leaves the old build running (and it can install itself after
        // the user has already left), keeping the UI blocked for its duration.
        if self.build_nav.as_ref().map(|(tab, _, _)| *tab == self.active).unwrap_or(false) {
            self.building = None;
            self.build_nav = None;
        }
        let target = Url::parse(url).unwrap_or_else(|| Url::parse("about:blank").unwrap());
        // New-tab pages are generated in memory: loading them inline keeps tab
        // creation instant and needs no thread.
        if target.scheme == "veyra" || target.scheme == "about" {
            let page = Page::load_with_client(self.client.clone(), &target.to_string(), self.options());
            self.install(self.active, index, kind, page);
            return;
        }
        let tab = self.active;
        let client = self.client.clone();
        let (tx, rx) = mpsc::channel();
        let request = target.to_string();
        let extension_dirs = self.options().extensions;
        let service_workers = self.service_workers.clone();
        std::thread::spawn(move || {
            let loaded = fetch_document_with_service_worker_arc(
                &client,
                &request,
                &extension_dirs,
                Some(&service_workers),
            );
            let _ = tx.send(loaded);
        });
        if let Some(t) = self.tabs.get_mut(tab) {
            t.pending_url = Some(target.clone());
        }
        self.pending = Some(PendingNavigation { url: target, tab, rx, kind, index });
    }

    /// Advances an in-flight navigation: collects the fetched document, then
    /// builds the page one bounded step per call. Returns true on the frame the
    /// new page is installed in the tab.
    pub fn poll(&mut self) -> bool {
        crate::extensions::ExtensionHost::pump_backgrounds(&self.extensions);
        self.extensions.borrow_mut().tick();
        self.apply_extension_commands();
        self.sync_extension_tabs();
        if let Some(pending) = self.pending.take() {
            match pending.rx.try_recv() {
                Ok(loaded) => {
                    let options = self.options();
                    let client = self.client.clone();
                    let mut page = Page::start_load(client, loaded, options);
                    page.set_frame_budget(Some(FRAME_BUDGET));
                    page.set_js_turn_limit_ms(window_js_turn_limit_ms());
                    crate::extensions::attach_extension_page(&self.extensions, &mut page);
                    // Run content scripts before poll_load dispatches
                    // DOMContentLoaded; otherwise `document.addEventListener`
                    // registrations in a store content script never fire.
                    self.attach_extensions(&mut page);
                    self.building = Some(page);
                    self.build_nav = Some((pending.tab, pending.index, pending.kind));
                }
                Err(mpsc::TryRecvError::Empty) => self.pending = Some(pending),
                Err(mpsc::TryRecvError::Disconnected) => {
                    // The worker died without answering: drop the navigation and
                    // clear the address we were showing.
                    if let Some(tab) = self.tabs.get_mut(pending.tab) {
                        tab.pending_url = None;
                    }
                }
            }
        }
        if let Some(page) = self.building.as_mut() {
            if page.poll_load() == LoadStep::Done {
                let page = self.building.take().expect("building page vanished");
                let (tab, index, kind) = self.build_nav.take().unwrap_or((self.active, None, NavKind::Navigate));
                self.install(tab, index, kind, page);
                return true;
            }
        }
        false
    }

    /// Drops whatever the engine was doing when it panicked and shows an
    /// error page in the tab instead. The page that panicked may be half
    /// mutated, so it is never touched again; other tabs stay as they were.
    pub fn recover_from_panic(&mut self, reason: &str) {
        let building = self.building.take().map(|p| p.url.to_string());
        let pending = self.pending.take().map(|p| p.url.to_string());
        let (tab, _, _) = self.build_nav.take().unwrap_or((self.active, None, NavKind::Navigate));
        let tab = tab.min(self.tabs.len().saturating_sub(1));
        let url = building
            .or(pending)
            .or_else(|| self.tabs.get(tab).map(|t| t.page.url.to_string()))
            .unwrap_or_default();
        let enc = |s: &str| {
            s.bytes()
                .map(|b| {
                    if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
                        (b as char).to_string()
                    } else {
                        format!("%{b:02X}")
                    }
                })
                .collect::<String>()
        };
        let crash = format!("veyra://crashed?url={}&reason={}", enc(&url), enc(reason));
        let page = Page::load_with_client(self.client.clone(), &crash, self.options());
        if let Some(t) = self.tabs.get_mut(tab) {
            t.pending_url = None;
            t.page = page;
        }
    }

    /// True while a navigation is waiting on the network or still building.
    pub fn is_loading(&self) -> bool {
        self.pending.is_some() || self.building.is_some()
    }

    pub fn loading_url(&self) -> Option<String> {
        if let Some(pending) = &self.pending {
            return Some(pending.url.to_string());
        }
        self.building.as_ref().map(|page| page.url.to_string())
    }

    /// Load an unpacked extension directory or a signed `.crx` file. The
    /// storage root follows the browser profile, so `storage.local` survives a
    /// normal browser restart. A CRX package is verified and extracted under
    /// `<profile>/extensions/<id>` before it is loaded.
    pub fn load_extension(&mut self, path: impl AsRef<std::path::Path>) -> Result<String, String> {
        let path = path.as_ref();
        let root = self.profile.as_ref().and_then(|p| p.parent().map(|p| p.to_path_buf()));
        self.extensions.borrow_mut().set_storage_root(root.clone());
        if path.is_dir() {
            return ExtensionHost::load_unpacked(&self.extensions, path);
        }
        let is_crx = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("crx"))
            .unwrap_or(false);
        if !is_crx || !path.is_file() {
            return Err(format!(
                "extension path is neither a directory nor a .crx file: {}",
                path.display()
            ));
        }
        let meta = std::fs::metadata(path)
            .map_err(|e| format!("extension {}: {e}", path.display()))?;
        if meta.len() > veyra_ext::crx::MAX_PACKAGE {
            return Err(format!(
                "extension {} is {} bytes, above the {} byte limit",
                path.display(),
                meta.len(),
                veyra_ext::crx::MAX_PACKAGE
            ));
        }
        let bytes = std::fs::read(path)
            .map_err(|e| format!("extension {}: {e}", path.display()))?;
        ExtensionHost::load_crx(&self.extensions, &bytes, root)
    }

    pub fn extension_errors(&self) -> Vec<String> {
        self.extensions.borrow().errors.clone()
    }

    pub fn extensions(&self) -> Vec<crate::extensions::ExtensionInfo> {
        self.extensions.borrow().list()
    }

    pub fn set_extension_enabled(&mut self, id: &str, enabled: bool) -> bool {
        self.extensions.borrow_mut().set_enabled(id, enabled)
    }

    pub fn uninstall_extension(&mut self, id: &str) -> bool {
        self.extensions.borrow_mut().uninstall(id)
    }

    fn extension_install_root(&self) -> PathBuf {
        self.profile
            .as_ref()
            .and_then(|p| p.parent().map(|p| p.to_path_buf()))
            .unwrap_or_else(std::env::temp_dir)
            .join("extensions")
    }

    fn fetch_package_bytes(&self, url: &str) -> Result<Vec<u8>, String> {
        let response = self
            .client
            .fetch(Request::get(url).kind(ResourceType::Other))
            .map_err(|e| format!("fetch {url}: {e}"))?;
        if response.status != 200 {
            return Err(format!("fetch {url}: HTTP {}", response.status));
        }
        if response.body.len() as u64 > veyra_ext::crx::MAX_PACKAGE {
            return Err(format!(
                "{url} is {} bytes, above the {} byte package limit",
                response.body.len(),
                veyra_ext::crx::MAX_PACKAGE
            ));
        }
        Ok(response.body)
    }

    fn set_install_note(&mut self, id: &str, note: String) {
        if let Some(inst) = self.extensions.borrow_mut().instance_mut(id) {
            inst.install_note = note;
        }
    }

    /// Install a Firefox XPI from bytes. Unsigned and self-signed packages are
    /// accepted; the signature status is recorded on the extension.
    pub fn install_xpi_bytes(&mut self, bytes: &[u8]) -> Result<String, String> {
        let root = self.extension_install_root();
        self.extensions.borrow_mut().set_storage_root(Some(root.clone()));
        ExtensionHost::load_xpi(&self.extensions, bytes, Some(root))
    }

    pub fn install_xpi_file(&mut self, path: impl AsRef<std::path::Path>) -> Result<String, String> {
        let path = path.as_ref();
        let meta = std::fs::metadata(path)
            .map_err(|e| format!("extension {}: {e}", path.display()))?;
        if meta.len() > veyra_ext::crx::MAX_PACKAGE {
            return Err(format!(
                "extension {} is {} bytes, above the {} byte limit",
                path.display(),
                meta.len(),
                veyra_ext::crx::MAX_PACKAGE
            ));
        }
        let bytes =
            std::fs::read(path).map_err(|e| format!("extension {}: {e}", path.display()))?;
        self.install_xpi_bytes(&bytes)
    }

    /// Install the latest XPI for an add-on slug from AMO's `.xpi` endpoint.
    pub fn install_from_amo(&mut self, slug: &str) -> Result<String, String> {
        self.install_xpi_url(&veyra_ext::amo_xpi_url(slug))
    }

    /// Testable AMO path: `<base>/firefox/downloads/latest/<slug>/latest.xpi`.
    pub fn install_from_amo_at(&mut self, base: &str, slug: &str) -> Result<String, String> {
        let url = format!(
            "{}/firefox/downloads/latest/{}/latest.xpi",
            base.trim_end_matches('/'),
            slug
        );
        self.install_xpi_url(&url)
    }

    pub fn install_xpi_url(&mut self, url: &str) -> Result<String, String> {
        let bytes = self.fetch_package_bytes(url)?;
        let id = self.install_xpi_bytes(&bytes)?;
        let existing = self
            .extensions
            .borrow()
            .instance(&id)
            .map(|i| i.install_note.clone())
            .unwrap_or_default();
        self.set_install_note(&id, format!("{existing}; downloaded from {url}"));
        Ok(id)
    }

    /// Install from Chrome's `update2/crx` endpoint using the extension ID.
    pub fn install_from_webstore(&mut self, id: &str) -> Result<String, String> {
        self.install_crx_url(&veyra_ext::webstore_crx_url(id), Some(id))
    }

    /// Testable Web Store path: `<base>/service/update2/crx?...`.
    pub fn install_from_webstore_at(&mut self, base: &str, id: &str) -> Result<String, String> {
        let url = veyra_ext::webstore_crx_url(id);
        let url = match url.split_once("service/update2/crx") {
            Some((_, rest)) => format!(
                "{}/service/update2/crx{}",
                base.trim_end_matches('/'),
                rest
            ),
            None => url,
        };
        self.install_crx_url(&url, Some(id))
    }

    /// Download and verify a CRX, rejecting an ID that does not match the
    /// requested one. Used by the Web Store install and update paths.
    pub fn install_crx_url(&mut self, url: &str, expected_id: Option<&str>) -> Result<String, String> {
        let bytes = self.fetch_package_bytes(url)?;
        let inspection = veyra_ext::parse_and_verify(&bytes).map_err(|e| e.to_string())?;
        if let Some(expected) = expected_id {
            if inspection.id != expected {
                return Err(format!(
                    "store returned extension {}, expected {expected}",
                    inspection.id
                ));
            }
        }
        let root = self.extension_install_root();
        self.extensions.borrow_mut().set_storage_root(Some(root.clone()));
        let id = ExtensionHost::load_crx(&self.extensions, &bytes, Some(root))?;
        self.set_install_note(
            &id,
            format!("crx: Chrome Web Store update2/crx ({url})"),
        );
        Ok(id)
    }

    /// Ask Chrome's update service whether a newer version exists.
    pub fn check_extension_update(&mut self, id: &str) -> Result<veyra_ext::UpdateCheck, String> {
        self.check_extension_update_at("https://clients2.google.com", id)
    }

    pub fn check_extension_update_at(
        &mut self,
        base: &str,
        id: &str,
    ) -> Result<veyra_ext::UpdateCheck, String> {
        let installed = self
            .extensions
            .borrow()
            .instance(id)
            .map(|i| i.package.manifest.version.clone())
            .ok_or_else(|| format!("extension {id} is not installed"))?;
        let url = veyra_ext::webstore_update_url(id, &installed);
        let url = match url.split_once("service/update2/crx") {
            Some((_, rest)) => format!(
                "{}/service/update2/crx{}",
                base.trim_end_matches('/'),
                rest
            ),
            None => url,
        };
        let response = self
            .client
            .fetch(Request::get(&url).kind(ResourceType::Other))
            .map_err(|e| format!("update check {url}: {e}"))?;
        if response.status != 200 {
            return Err(format!("update check {url}: HTTP {}", response.status));
        }
        let text = String::from_utf8_lossy(&response.body);
        Ok(veyra_ext::parse_update_manifest(&text))
    }

    /// Install a newer version if the update service offers one. The package
    /// directory is replaced and the background restarted; `storage.local`,
    /// the badge, granted permissions and alarms are kept. There is no rollback
    /// if the new package loads but misbehaves.
    pub fn update_extension(&mut self, id: &str) -> Result<String, String> {
        self.update_extension_at("https://clients2.google.com", id)
    }

    pub fn update_extension_at(&mut self, base: &str, id: &str) -> Result<String, String> {
        let installed = self
            .extensions
            .borrow()
            .instance(id)
            .map(|i| i.package.manifest.version.clone())
            .ok_or_else(|| format!("extension {id} is not installed"))?;
        let check = self.check_extension_update_at(base, id)?;
        if check.status != "ok" {
            return Ok(format!("no update: status {}", check.status));
        }
        let Some(version) = check.version.clone() else {
            return Ok("no update: manifest had no version".into());
        };
        if !veyra_ext::store::version_newer(&version, &installed) {
            return Ok(format!("already current at {installed}"));
        }
        let url = check
            .codebase
            .clone()
            .unwrap_or_else(|| veyra_ext::webstore_crx_url(id));
        let bytes = self.fetch_package_bytes(&url)?;
        let inspection = veyra_ext::parse_and_verify(&bytes).map_err(|e| e.to_string())?;
        if inspection.id != id {
            return Err(format!(
                "update returned extension {}, expected {id}",
                inspection.id
            ));
        }
        let dir = self
            .extensions
            .borrow()
            .instance(id)
            .map(|i| i.package.dir.clone())
            .ok_or_else(|| format!("extension {id} is not installed"))?;
        let installed_package = veyra_ext::install_crx_replacing(&bytes, &dir)
            .map_err(|e| e.to_string())?;
        let note = format!("updated {installed} -> {version} from {url}");
        crate::extensions::replace_extension(
            &self.extensions,
            id,
            installed_package.package,
            &note,
        )?;
        Ok(note)
    }

    fn attach_extensions(&self, page: &mut Page) {
        crate::extensions::attach_page(&self.extensions, page);
    }

    fn install(&mut self, tab_index: usize, index: Option<usize>, kind: NavKind, mut page: Page) {
        page.set_frame_budget(Some(FRAME_BUDGET));
        page.set_js_turn_limit_ms(window_js_turn_limit_ms());
        self.attach_extensions(&mut page);
        if kind == NavKind::Navigate {
            self.record_visit(&page);
        }
        if tab_index >= self.tabs.len() {
            let id = self.alloc_tab_id();
            self.tabs.push(Tab {
                id,
                history: vec![page.url.clone()],
                page,
                index: 0,
                scroll_positions: vec![Point::ZERO],
                pinned: false,
                pending_url: None,
            });
            self.active = self.tabs.len() - 1;
            self.save_profile();
            return;
        }
        let url = page.url.clone();
        let tab = &mut self.tabs[tab_index];
        tab.pending_url = None;
        tab.page = page;
        match kind {
            NavKind::Navigate => {
                tab.history.truncate(tab.index + 1);
                tab.history.push(url);
                tab.index = tab.history.len() - 1;
                tab.scroll_positions.push(Point::ZERO);
            }
            NavKind::Back | NavKind::Forward => {
                if let Some(index) = index {
                    tab.index = index;
                }
            }
            NavKind::Reload => {}
        }
        self.save_profile();
    }

    pub fn back(&mut self) {
        let (url, index) = {
            let Some(tab) = self.tabs.get(self.active) else { return };
            if tab.index == 0 {
                return;
            }
            (tab.history[tab.index - 1].to_string(), tab.index - 1)
        };
        self.begin_navigation(&url, NavKind::Back, Some(index));
    }

    pub fn forward(&mut self) {
        let (url, index) = {
            let Some(tab) = self.tabs.get(self.active) else { return };
            if tab.index + 1 >= tab.history.len() {
                return;
            }
            (tab.history[tab.index + 1].to_string(), tab.index + 1)
        };
        self.begin_navigation(&url, NavKind::Forward, Some(index));
    }

    pub fn reload(&mut self) {
        let url = self
            .active_tab()
            .map(|t| t.pending_url.clone().unwrap_or_else(|| t.page.url.clone()));
        if let Some(url) = url {
            self.begin_navigation(&url.to_string(), NavKind::Reload, None);
        }
    }

    pub fn set_viewport(&mut self, viewport: Size) {
        self.viewport = viewport;
        for tab in &mut self.tabs {
            tab.page.resize(viewport);
            tab.page.set_dpr(self.dpr);
        }
        if let Some(page) = self.building.as_mut() {
            page.resize(viewport);
            page.set_dpr(self.dpr);
        }
    }

    /// Changes the device-pixel ratio for new and existing pages. CSS layout
    /// and the viewport are untouched; the next paint is at the new density.
    pub fn set_dpr(&mut self, dpr: f32) {
        self.dpr = dpr.clamp(0.5, crate::page::MAX_DPR);
        for tab in &mut self.tabs {
            tab.page.set_dpr(self.dpr);
        }
        if let Some(page) = self.building.as_mut() {
            page.set_dpr(self.dpr);
        }
    }

    /// Applies the settings that change rendering to every open tab: the theme
    /// decides what `prefers-color-scheme` reports, so a page with a dark
    /// variant restyles on its next paint. Cheap to call every frame; a page
    /// whose value already matches is left alone.
    pub fn apply_settings(&mut self) {
        let dark = self.settings.borrow().prefers_dark();
        for tab in &mut self.tabs {
            tab.page.set_media_dark(dark);
        }
        if let Some(page) = self.building.as_mut() {
            page.set_media_dark(dark);
        }
    }

    pub fn bookmark_current(&mut self) {
        let Some(tab) = self.tabs.get(self.active) else { return };
        let url = tab.page.url.clone();
        if self.bookmarks.iter().any(|b| b.url == url) {
            self.bookmarks.retain(|b| b.url != url);
        } else {
            self.bookmarks.push(Bookmark { title: tab.page.title(), url });
        }
        self.save_profile();
    }

    pub fn is_bookmarked(&self) -> bool {
        self.tabs
            .get(self.active)
            .map(|t| self.bookmarks.iter().any(|b| b.url == t.page.url))
            .unwrap_or(false)
    }

    pub fn open_bookmark(&mut self, index: usize) {
        if let Some(url) = self.bookmarks.get(index).map(|b| b.url.to_string()) {
            self.navigate(&url);
        }
    }

    fn record_visit(&mut self, page: &Page) {
        let url = page.url.clone();
        if url.scheme == "veyra" {
            return;
        }
        let title = page.title();
        if let Some(last) = self.history.last_mut() {
            if last.url == url {
                last.visits += 1;
                last.title = title;
                self.save_profile();
                return;
            }
        }
        self.history.push(HistoryEntry { title, url, visits: 1 });
        if self.history.len() > 500 {
            self.history.remove(0);
        }
        self.save_profile();
    }

    pub fn history_for_url<'a>(&'a self, url: &str) -> Option<&'a HistoryEntry> {
        self.history.iter().find(|h| h.url.to_string() == url)
    }

    /// The file a save of this page uses: the last path segment, with `.html`
    /// added when it has no extension.
    fn page_file_name(page: &Page) -> String {
        let last = page.url.path.rsplit('/').find(|s| !s.is_empty()).unwrap_or("");
        let name = if last.is_empty() { "page".to_string() } else { last.to_string() };
        if name.contains('.') {
            name
        } else {
            format!("{name}.html")
        }
    }

    /// Writes the current page's source into the downloads folder and lists
    /// it. This is the Ctrl+S path: one file, exactly the bytes the server
    /// sent.
    pub fn save_page_source(&mut self) -> Result<PathBuf, String> {
        let Some(tab) = self.tabs.get(self.active) else {
            return Err("There is no page to save.".into());
        };
        let name = Browser::page_file_name(&tab.page);
        let source = tab.page.url.to_string();
        let text = tab.page.source.clone();
        let path = self.downloads.borrow().unique(&name);
        match std::fs::write(&path, text.as_bytes()) {
            Ok(()) => {
                let bytes = text.len() as u64;
                self.downloads
                    .borrow_mut()
                    .record(&name, &source, path.clone(), bytes, "done");
                Ok(path)
            }
            Err(e) => {
                let reason = format!("failed: {e}");
                self.downloads.borrow_mut().record(
                    &name,
                    &source,
                    path.clone(),
                    0,
                    &reason,
                );
                Err(reason)
            }
        }
    }

    /// Writes the page and its same-origin assets so it opens offline: the
    /// HTML references become `<page>_files/...` and each stylesheet's
    /// `url()`s point at the saved copies. Cross-origin references are left
    /// exactly as they were, and the count of each goes into the download row.
    pub fn save_page_complete(&mut self) -> Result<PathBuf, String> {
        use crate::downloads as dl;
        let Some(tab) = self.tabs.get(self.active) else {
            return Err("There is no page to save.".into());
        };
        let name = Browser::page_file_name(&tab.page);
        let source = tab.page.url.to_string();
        let text = tab.page.source.clone();
        let client = tab.page.client.clone();
        let index = self.downloads.borrow().unique(&name);
        let stem = index
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("page")
            .to_string();
        let files_dir_name = format!("{stem}_files");
        let assets_dir = index.with_file_name(&files_dir_name);
        let fail = |browser: &mut Browser, reason: String| {
            browser.downloads.borrow_mut().record(
                &name,
                &source,
                index.clone(),
                0,
                &format!("failed: {reason}"),
            );
            Err(reason)
        };
        // Discovery: the HTML's own references, then one level inside each
        // stylesheet. Each URL is fetched once.
        let (html_refs, html_left) = dl::html_refs(&text, &source);
        let mut urls: Vec<String> = Vec::new();
        let mut bodies: std::collections::HashMap<String, Vec<u8>> = std::collections::HashMap::new();
        let mut css_bodies: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        let mut pending: Vec<(String, bool, usize)> = html_refs
            .iter()
            .map(|r| (r.url.clone(), r.css, 1usize))
            .collect();
        let mut css_left = 0usize;
        // Following stops at eight stylesheets deep; a cycle is caught because
        // a URL that was already fetched is never fetched again.
        let mut too_deep = 0usize;
        let mut css_refs: std::collections::HashMap<String, Vec<dl::AssetRef>> = std::collections::HashMap::new();
        while let Some((url, is_css, depth)) = pending.pop() {
            if bodies.contains_key(&url) {
                continue;
            }
            let Some(target) = veyra_common::Url::parse(&url) else { continue };
            let body = if target.scheme == "file" {
                std::fs::read(&target.path).ok()
            } else {
                client
                    .fetch(Request::get(url.clone()).kind(ResourceType::Other))
                    .ok()
                    .map(|r| r.body)
            };
            let Some(body) = body else { continue };
            urls.push(url.clone());
            if is_css || target.path.ends_with(".css") {
                let css = String::from_utf8_lossy(&body).to_string();
                let (refs, left) = dl::css_refs(&css, &url);
                css_left += left;
                for r in &refs {
                    if bodies.contains_key(&r.url) || !r.css {
                        if !bodies.contains_key(&r.url) {
                            pending.push((r.url.clone(), false, depth));
                        }
                        continue;
                    }
                    if depth + 1 > MAX_CSS_DEPTH {
                        too_deep += 1;
                        continue;
                    }
                    pending.push((r.url.clone(), true, depth + 1));
                }
                css_refs.insert(url.clone(), refs);
                css_bodies.insert(url.clone(), css);
            }
            bodies.insert(url, body);
        }
        // Paths: keep each URL's directory, so same-named files never clash.
        let mut rel: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        for url in &urls {
            let mut path = dl::asset_rel_path(url);
            let mut n = 2;
            while rel.values().any(|p| p == &path) {
                let (stem_part, ext) = match path.rsplit_once('.') {
                    Some((s, e)) => (s.to_string(), format!(".{e}")),
                    None => (path.clone(), String::new()),
                };
                path = format!("{stem_part}-{n}{ext}");
                n += 1;
            }
            rel.insert(url.clone(), path);
        }
        if let Err(e) = std::fs::create_dir_all(&assets_dir) {
            return fail(self, e.to_string());
        }
        // Write the assets; a stylesheet has its url()s pointed at the saved
        // copies, relative to the stylesheet's own folder.
        let mut bytes = text.len() as u64;
        let mut saved = 0usize;
        for url in &urls {
            let Some(path) = rel.get(url) else { continue };
            let body = if let Some(css) = css_bodies.get(url) {
                let own = path.clone();
                let edits: Vec<(usize, usize, String)> = css_refs
                    .get(url)
                    .map(|refs| {
                        refs.iter()
                            .filter_map(|r| {
                                rel.get(&r.url).map(|to| {
                                    (r.start, r.end, dl::rel_between(&own, to))
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                dl::rewrite_spans(css, &edits).into_bytes()
            } else {
                bodies.get(url).cloned().unwrap_or_default()
            };
            let file = assets_dir.join(path);
            if let Some(dir) = file.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if std::fs::write(&file, &body).is_ok() {
                bytes += body.len() as u64;
                saved += 1;
            }
        }
        // The document: every same-origin reference now points into the folder.
        let edits: Vec<(usize, usize, String)> = html_refs
            .iter()
            .filter_map(|r| {
                rel.get(&r.url)
                    .map(|to| (r.start, r.end, format!("{files_dir_name}/{to}")))
            })
            .collect();
        let rewritten = edits.len();
        let html = dl::rewrite_spans(&text, &edits);
        if let Err(e) = std::fs::write(&index, html.as_bytes()) {
            return fail(self, e.to_string());
        }
        let left = html_left + css_left;
        let deep = if too_deep > 0 {
            format!(" · {too_deep} past the {MAX_CSS_DEPTH}-deep limit")
        } else {
            String::new()
        };
        let label = format!(
            "{name} + {saved} assets · {rewritten} links rewritten · {left} cross-origin left{deep}"
        );
        self.downloads
            .borrow_mut()
            .record(&label, &source, index.clone(), bytes, "done");
        Ok(index)
    }

    /// Prints the current page to PNG sheets in the downloads folder and
    /// lists the run. Returns the folder it wrote into.
    pub fn print_current(&mut self) -> Result<PathBuf, String> {
        let folder = self.downloads.borrow().dir.clone();
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return Err("There is no page to print.".into());
        };
        let source = tab.page.url.to_string();
        let name = Browser::page_file_name(&tab.page);
        let stem = name.rsplit_once('.').map(|(s, _)| s).unwrap_or(&name).to_string();
        match tab.page.print_pages(&folder, &format!("{stem}-print")) {
            Ok(files) => {
                let bytes: u64 = files
                    .iter()
                    .filter_map(|p| std::fs::metadata(p).ok().map(|m| m.len()))
                    .sum();
                let label = format!("{stem}-print ({}) sheets", files.len());
                self.downloads
                    .borrow_mut()
                    .record(&label, &source, folder.clone(), bytes, "done");
                Ok(folder)
            }
            Err(e) => {
                let reason = format!("failed: {e}");
                self.downloads.borrow_mut().record(
                    &format!("{stem}-print"),
                    &source,
                    folder,
                    0,
                    &reason,
                );
                Err(reason)
            }
        }
    }

    /// Prints the current page to a PDF in the downloads folder, on the paper
    /// the print dialog chose. The file name starts from the page title, so a
    /// saved print keeps the name the page gives itself.
    pub fn print_pdf_current(
        &mut self,
        paper: crate::print::Paper,
    ) -> Result<(PathBuf, usize), String> {
        let folder = self.downloads.borrow().dir.clone();
        let Some(tab) = self.tabs.get_mut(self.active) else {
            return Err("There is no page to print.".into());
        };
        let source = tab.page.url.to_string();
        let name = pdf_file_name(&tab.page.title(), &Browser::page_file_name(&tab.page));
        let path = self.downloads.borrow().unique(&name);
        match tab.page.print_pdf(paper) {
            Ok(out) => {
                if let Err(e) = std::fs::write(&path, &out.bytes) {
                    let reason = format!("failed: {e}");
                    self.downloads
                        .borrow_mut()
                        .record(&name, &source, folder, 0, &reason);
                    return Err(reason);
                }
                let bytes = out.bytes.len() as u64;
                let dropped = if out.dropped > 0 {
                    format!(" · {} chars need a font outside the base 14", out.dropped)
                } else {
                    String::new()
                };
                let label = format!("{name} ({} pages{dropped})", out.pages);
                self.downloads
                    .borrow_mut()
                    .record(&label, &source, path.clone(), bytes, "done");
                Ok((path, out.pages))
            }
            Err(e) => {
                let reason = format!("failed: {e}");
                self.downloads
                    .borrow_mut()
                    .record(&name, &source, folder, 0, &reason);
                Err(reason)
            }
        }
    }

    pub fn load_profile(&mut self) {
        let Some(path) = self.profile.clone() else { return };
        // Settings sit next to the profile file and load even when the profile
        // itself does not exist yet.
        let settings_file = path.parent().map(|d| d.join("settings.tsv"));
        self.settings = Rc::new(RefCell::new(crate::settings::Settings::load(settings_file)));
        let downloads_file = path.parent().map(|d| d.join("downloads.tsv"));
        self.downloads = Rc::new(RefCell::new(crate::downloads::Downloads::load(
            downloads_file,
            crate::downloads::Downloads::default_dir(),
        )));
        let Ok(text) = std::fs::read_to_string(path) else { return };
        for line in text.lines() {
            let mut parts = line.split('\t');
            match parts.next() {
                Some("B") => {
                    let title = unescape(parts.next().unwrap_or(""));
                    let url = parts.next().unwrap_or("");
                    if let Some(u) = Url::parse(url) {
                        self.bookmarks.push(Bookmark { title, url: u });
                    }
                }
                Some("H") => {
                    let title = unescape(parts.next().unwrap_or(""));
                    let url = parts.next().unwrap_or("");
                    let visits = parts.next().and_then(|v| v.parse().ok()).unwrap_or(1);
                    if let Some(u) = Url::parse(url) {
                        self.history.push(HistoryEntry { title, url: u, visits });
                    }
                }
                _ => {}
            }
        }
    }

    pub fn save_profile(&self) {
        let Some(path) = self.profile.clone() else { return };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        {
            let mut settings = self.settings.borrow_mut();
            if settings.file.is_none() {
                settings.file = path.parent().map(|d| d.join("settings.tsv"));
            }
            settings.save();
        }
        let mut out = String::new();
        for b in &self.bookmarks {
            out.push_str(&format!("B\t{}\t{}\n", escape(&b.title), b.url));
        }
        for h in &self.history {
            out.push_str(&format!("H\t{}\t{}\t{}\n", escape(&h.title), h.url, h.visits));
        }
        let _ = std::fs::write(path, out);
    }

    pub fn tab_summaries(&self) -> Vec<(String, String, bool)> {
        self.tabs
            .iter()
            .map(|t| (t.title(), t.url(), t.pinned))
            .collect()
    }
}

fn default_profile() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".veyra"))
        .or_else(|| std::env::var_os("USERPROFILE").map(|h| PathBuf::from(h).join(".veyra")))
        .map(|d| d.join("profile.tsv"))
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\t', "\\t").replace('\n', " ")
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('t') => out.push('\t'),
                Some('n') => out.push('\n'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::LoadOptions;

    #[test]
    fn a_new_navigation_cancels_a_stalled_build_for_the_tab() {
        let mut browser = Browser::new(Size::new(800.0, 600.0));
        let page = Page::load(
            "veyra://newtab",
            LoadOptions {
                viewport: browser.viewport,
                scripts: true,
                max_script_bytes: 1_000_000,
                dpr: 1.0,
                storage_dir: None,
                extensions: Vec::new(),
                extensions_war: Vec::new(),
                settings: None,
                extension_host: None,
                user_scripts: Vec::new(),
                downloads: None,
                port_hub: None,
                shared_workers: None,
                service_workers: None,
            },
        );
        browser.building = Some(page);
        browser.build_nav = Some((browser.active, None, NavKind::Navigate));
        browser.navigate("veyra://newtab");
        assert!(browser.building.is_none(), "stale build kept running");
        assert!(browser.build_nav.is_none());
    }
}

/// A PDF file name from the page title: path separators and control
/// characters become dashes, and an empty title falls back to the URL name.
fn pdf_file_name(title: &str, fallback: &str) -> String {
    let mut stem: String = title
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '-'
            } else {
                c
            }
        })
        .collect();
    stem = stem.trim().trim_matches('-').trim().to_string();
    if stem.is_empty() {
        stem = fallback
            .rsplit_once('.')
            .map(|(s, _)| s.to_string())
            .unwrap_or_else(|| fallback.to_string());
    }
    if stem.len() > 80 {
        stem.truncate(80);
        stem = stem.trim_end().to_string();
    }
    format!("{stem}.pdf")
}
