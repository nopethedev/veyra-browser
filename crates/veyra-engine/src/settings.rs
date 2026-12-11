//! Browser settings, the `veyra://settings` page and user scripts.
//!
//! Settings live in `settings.tsv` next to the profile file, so a setting
//! survives a restart without touching the profile's own bookmark/history
//! lines. The page itself is generated here and talks to the browser through
//! `window.veyra`, which exists only on `veyra://settings` documents.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use veyra_common::Url;
use veyra_js::value::define;
use veyra_js::{Interp, JsError, Value};

use crate::extensions::ExtensionHost;

/// One stored preference set. Defaults are the browser's normal behaviour, so
/// a fresh profile and a missing settings file read the same.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Do not run the page's own scripts (the "JavaScript sandbox"). Extension
    /// content scripts and user scripts still run, as in Chromium with
    /// JavaScript blocked for the site.
    pub block_scripts: bool,
    /// Run `*.user.js` files from `user_scripts_dir`.
    pub user_scripts: bool,
    /// Directory searched for user scripts.
    pub user_scripts_dir: PathBuf,
    /// Colours for the browser's own chrome and for `prefers-color-scheme`.
    pub theme: Theme,
    /// Address-bar search provider, one of `SEARCH_ENGINES`.
    pub search_engine: String,
    /// What the first window shows: `newtab` or `resume`.
    pub on_startup: String,
    /// Preferred text size in CSS pixels. Stored for the settings page; the
    /// renderer has one default text size, so this does not change a page yet.
    pub font_size: u32,
    /// Page zoom in percent. Stored; the renderer has no zoom yet.
    pub page_zoom: u32,
    /// Where the settings were read from; `None` keeps them in memory.
    pub file: Option<PathBuf>,
    /// A setting changed and the file is stale.
    pub dirty: bool,
}

/// Theme for the browser's own surfaces, and for the `prefers-color-scheme`
/// media feature that pages match against.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Theme {
    Light,
    Dark,
    System,
}

impl Theme {
    pub fn parse(value: &str) -> Theme {
        match value.trim().to_ascii_lowercase().as_str() {
            "dark" => Theme::Dark,
            "system" => Theme::System,
            _ => Theme::Light,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Theme::Light => "light",
            Theme::Dark => "dark",
            Theme::System => "system",
        }
    }

    /// The theme actually drawn. There is no desktop colour-scheme API in the
    /// window layer, so `system` resolves to light, as Chrome does on a light
    /// desktop.
    pub fn resolved(self) -> Theme {
        match self {
            Theme::System => Theme::Light,
            other => other,
        }
    }

    pub fn prefers_dark(self) -> bool {
        self.resolved() == Theme::Dark
    }
}

/// Address-bar search providers, in the order the settings page lists them.
/// `{q}` is replaced by the query.
pub const SEARCH_ENGINES: [(&str, &str, &str); 4] = [
    ("duckduckgo", "DuckDuckGo", "https://html.duckduckgo.com/html/?q={q}"),
    ("google", "Google", "https://www.google.com/search?q={q}"),
    ("bing", "Bing", "https://www.bing.com/search?q={q}"),
    ("brave", "Brave Search", "https://search.brave.com/search?q={q}"),
];

/// The query URL for `engine`, or DuckDuckGo's when the name is unknown.
pub fn search_url(engine: &str, query: &str) -> String {
    let encoded: String = query
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                (b as char).to_string()
            } else if b == b' ' {
                "+".to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    let template = SEARCH_ENGINES
        .iter()
        .find(|(id, _, _)| *id == engine)
        .map(|(_, _, url)| *url)
        .unwrap_or(SEARCH_ENGINES[0].2);
    template.replace("{q}", &encoded)
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            block_scripts: false,
            user_scripts: true,
            user_scripts_dir: PathBuf::from("user-scripts"),
            theme: Theme::System,
            search_engine: "duckduckgo".into(),
            on_startup: "newtab".into(),
            font_size: 16,
            page_zoom: 100,
            file: None,
            dirty: false,
        }
    }
}

impl Settings {
    /// Read `settings.tsv`. Unknown keys are ignored, so an older or newer
    /// file still loads.
    pub fn load(file: Option<PathBuf>) -> Settings {
        let mut settings = Settings {
            user_scripts_dir: file
                .as_ref()
                .and_then(|p| p.parent().map(|d| d.join("user-scripts")))
                .unwrap_or_else(|| PathBuf::from("user-scripts")),
            file: file.clone(),
            ..Settings::default()
        };
        let Some(path) = file else { return settings };
        let Ok(text) = std::fs::read_to_string(path) else { return settings };
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            match key.trim() {
                "block_scripts" => settings.block_scripts = value.trim() == "1",
                "user_scripts" => settings.user_scripts = value.trim() == "1",
                "user_scripts_dir" if !value.trim().is_empty() => {
                    settings.user_scripts_dir = PathBuf::from(value.trim())
                }
                "theme" => settings.theme = Theme::parse(value),
                "search_engine" => {
                    let name = value.trim().to_ascii_lowercase();
                    if SEARCH_ENGINES.iter().any(|(id, _, _)| *id == name) {
                        settings.search_engine = name;
                    }
                }
                "on_startup" => {
                    let mode = value.trim();
                    if mode == "newtab" || mode == "resume" {
                        settings.on_startup = mode.to_string();
                    }
                }
                "font_size" => {
                    if let Ok(size) = value.trim().parse::<u32>() {
                        settings.font_size = size.clamp(9, 32);
                    }
                }
                "page_zoom" => {
                    if let Ok(zoom) = value.trim().parse::<u32>() {
                        settings.page_zoom = zoom.clamp(50, 200);
                    }
                }
                _ => {}
            }
        }
        settings
    }

    pub fn save(&mut self) {
        let Some(path) = self.file.clone() else {
            self.dirty = false;
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let text = format!(
            "block_scripts={}\nuser_scripts={}\nuser_scripts_dir={}\ntheme={}\nfont_size={}\npage_zoom={}\nsearch_engine={}\non_startup={}\n",
            self.block_scripts as u8,
            self.user_scripts as u8,
            self.user_scripts_dir.display(),
            self.theme.name(),
            self.font_size,
            self.page_zoom,
            self.search_engine,
            self.on_startup
        );
        if std::fs::write(path, text).is_ok() {
            self.dirty = false;
        }
    }

    /// Change one boolean setting by the name the settings page uses.
    /// Returns false for an unknown key.
    pub fn set(&mut self, key: &str, value: bool) -> bool {
        match key {
            "blockScripts" => self.block_scripts = value,
            "userScripts" => self.user_scripts = value,
            _ => return false,
        }
        self.dirty = true;
        true
    }

    /// Change one text setting (`theme`, `searchEngine`, `onStartup`).
    pub fn set_text(&mut self, key: &str, value: &str) -> bool {
        match key {
            "theme" => self.theme = Theme::parse(value),
            "searchEngine" => {
                let name = value.trim().to_ascii_lowercase();
                if !SEARCH_ENGINES.iter().any(|(id, _, _)| *id == name) {
                    return false;
                }
                self.search_engine = name;
            }
            "onStartup" => match value.trim() {
                "newtab" => self.on_startup = "newtab".into(),
                "resume" => self.on_startup = "resume".into(),
                _ => return false,
            },
            _ => return false,
        }
        self.dirty = true;
        true
    }

    /// Change one numeric setting (`fontSize`, `pageZoom`).
    pub fn set_number(&mut self, key: &str, value: f64) -> bool {
        let value = value.round().max(0.0) as u32;
        match key {
            "fontSize" => self.font_size = value.clamp(9, 32),
            "pageZoom" => self.page_zoom = value.clamp(50, 200),
            _ => return false,
        }
        self.dirty = true;
        true
    }

    pub fn to_json(&self) -> veyra_common::json::Json {
        use veyra_common::json::Json;
        Json::Obj(vec![
            ("blockScripts".into(), Json::Bool(self.block_scripts)),
            ("userScripts".into(), Json::Bool(self.user_scripts)),
            (
                "userScriptsDir".into(),
                Json::Str(self.user_scripts_dir.display().to_string()),
            ),
            ("theme".into(), Json::Str(self.theme.name().into())),
            (
                "prefersDark".into(),
                Json::Bool(self.theme.resolved() == Theme::Dark),
            ),
            ("fontSize".into(), Json::Num(self.font_size as f64)),
            ("pageZoom".into(), Json::Num(self.page_zoom as f64)),
            (
                "searchEngine".into(),
                Json::Str(self.search_engine.clone()),
            ),
            ("onStartup".into(), Json::Str(self.on_startup.clone())),
            (
                "version".into(),
                Json::Str(env!("CARGO_PKG_VERSION").into()),
            ),
            (
                "engineBuild".into(),
                Json::Str(format!(
                    "veyra-engine {} · {} · {}",
                    env!("CARGO_PKG_VERSION"),
                    std::env::consts::OS,
                    std::env::consts::ARCH
                )),
            ),
        ])
    }
}

/// One `*.user.js` file and the metadata header it declares.
#[derive(Clone, Debug)]
pub struct UserScript {
    pub name: String,
    pub source: String,
    pub matches: Vec<String>,
    pub includes: Vec<String>,
    pub excludes: Vec<String>,
}

/// Read every `*.user.js` file in `dir`, in name order. A file without a
/// `@match` or `@include` line is skipped: Chromium does not run a user script
/// with no target either, and running it everywhere would be a surprise.
pub fn load_user_scripts(dir: &Path) -> Vec<UserScript> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().map(|e| e == "js").unwrap_or(false))
        .filter(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().ends_with(".user.js"))
                .unwrap_or(false)
        })
        .collect();
    paths.sort();
    let mut out = Vec::new();
    for path in paths {
        let Ok(source) = std::fs::read_to_string(&path) else { continue };
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let mut script = UserScript {
            name: file_name.clone(),
            source,
            matches: Vec::new(),
            includes: Vec::new(),
            excludes: Vec::new(),
        };
        for line in script.source.lines() {
            let line = line.trim();
            if line.starts_with("// @") {
                let Some((key, value)) = line[4..].split_once(' ') else { continue };
                let value = value.trim();
                if value.is_empty() {
                    continue;
                }
                match key {
                    "name" => script.name = value.to_string(),
                    "match" => script.matches.push(value.to_string()),
                    "include" => script.includes.push(value.to_string()),
                    "exclude" => script.excludes.push(value.to_string()),
                    _ => {}
                }
            }
            // The metadata block is at the top of the file.
            if !line.starts_with("//") && !line.is_empty() && !line.starts_with("/*") {
                break;
            }
        }
        if script.matches.is_empty() && script.includes.is_empty() {
            continue;
        }
        out.push(script);
    }
    out
}

/// Whether a user script applies to `url`. `@match` uses Chrome's
/// scheme/host/path form with `*` wildcards; `@include` is a substring or
/// glob. `@exclude` wins over both.
pub fn applies(script: &UserScript, url: &Url) -> bool {
    let href = url.to_string();
    if script.excludes.iter().any(|p| pattern_matches(p, &href, url)) {
        return false;
    }
    script.matches.iter().any(|p| pattern_matches(p, &href, url))
        || script.includes.iter().any(|p| pattern_matches(p, &href, url))
}

fn pattern_matches(pattern: &str, href: &str, url: &Url) -> bool {
    let Some((scheme, rest)) = pattern.split_once("://") else {
        // `@include` that is not a URL: a glob against the whole address.
        return glob_matches(pattern, href);
    };
    if scheme != "*" && !scheme.eq_ignore_ascii_case(&url.scheme) {
        return false;
    }
    let (host, path) = match rest.split_once('/') {
        Some((host, path)) => (host, format!("/{path}")),
        None => (rest, "/".to_string()),
    };
    let host_ok = if host == "*" {
        true
    } else if let Some(suffix) = host.strip_prefix("*.") {
        url.host == suffix || url.host.ends_with(&format!(".{suffix}"))
    } else {
        host.eq_ignore_ascii_case(&url.host)
    };
    if !host_ok {
        return false;
    }
    let mut target = url.path.clone();
    if target.is_empty() {
        target.push('/');
    }
    if let Some(q) = &url.query {
        target.push('?');
        target.push_str(q);
    }
    glob_matches(&path, &target)
}

/// Wildcard match: `*` matches any run of characters.
fn glob_matches(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    // Iterative wildcard match: O(len(p) * len(t)) worst case, fine for a URL.
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None::<usize>, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            pi += 1;
            mark = ti;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Install `window.veyra` on a `veyra://settings` document. Only that document
/// gets it; a normal page has no path to these natives.
pub fn install_bridge(
    it: &mut Interp,
    settings: Rc<RefCell<Settings>>,
    host: Rc<RefCell<ExtensionHost>>,
) {
    let veyra = it.object();
    if let Some(root) = veyra.as_object() {
        // settings.get()
        let s = settings.clone();
        define(
            root,
            "getSettings",
            it.native("veyra.getSettings", 0, move |it, _, _| {
                let json = s.borrow().to_json().stringify_pretty();
                it.json_parse(&json)
                    .map_err(|e| JsError::type_error(format!("{e}")))
            }),
        );
        // settings.set(key, value) -> the new settings
        let s = settings.clone();
        define(
            root,
            "setSetting",
            it.native("veyra.setSetting", 2, move |it, _, args| {
                let key = args
                    .first()
                    .map(|v| it.to_string(v))
                    .transpose()?
                    .unwrap_or_default();
                // The value keeps its JS type: checkboxes pass a boolean, the
                // selects pass a string, and the font-size/zoom selects pass a
                // number.
                let value = args.get(1).cloned().unwrap_or(Value::Bool(false));
                let mut current = s.borrow_mut();
                let ok = match &value {
                    Value::Number(n) => current.set_number(&key, *n),
                    Value::String(text) => current.set_text(&key, &text.to_string()),
                    other => current.set(&key, other.truthy()),
                };
                if !ok {
                    return Err(JsError::type_error(format!(
                        "veyra.setSetting: unknown setting {key:?}"
                    )));
                }
                current.save();
                let json = current.to_json().stringify_pretty();
                drop(current);
                it.json_parse(&json)
                    .map_err(|e| JsError::type_error(format!("{e}")))
            }),
        );
        // extensions.list()
        let h = host.clone();
        define(
            root,
            "listExtensions",
            it.native("veyra.listExtensions", 0, move |it, _, _| {
                let list = h.borrow().list();
                let values: Vec<Value> = list
                    .iter()
                    .map(|e| {
                        let o = it.object();
                        if let Some(r) = o.as_object() {
                            define(r, "id", Value::string(e.id.clone()));
                            define(r, "name", Value::string(e.name.clone()));
                            define(r, "version", Value::string(e.version.clone()));
                            define(
                                r,
                                "manifestVersion",
                                Value::Number(e.manifest_version as f64),
                            );
                            define(r, "enabled", Value::Bool(e.enabled));
                            define(r, "badge", Value::string(e.badge_text.clone()));
                            define(
                                r,
                                "backgroundRunning",
                                Value::Bool(e.background_running),
                            );
                        }
                        o
                    })
                    .collect();
                Ok(it.array_from(values))
            }),
        );
        // extensions.setEnabled(id, on)
        let h = host.clone();
        define(
            root,
            "setExtensionEnabled",
            it.native("veyra.setExtensionEnabled", 2, move |it, _, args| {
                let id = args
                    .first()
                    .map(|v| it.to_string(v))
                    .transpose()?
                    .unwrap_or_default();
                let on = args.get(1).map(|v| v.truthy()).unwrap_or(false);
                let ok = h.borrow_mut().set_enabled(&id, on);
                Ok(Value::Bool(ok))
            }),
        );
        // extensions.uninstall(id)
        let h = host.clone();
        define(
            root,
            "uninstallExtension",
            it.native("veyra.uninstallExtension", 1, move |it, _, args| {
                let id = args
                    .first()
                    .map(|v| it.to_string(v))
                    .transpose()?
                    .unwrap_or_default();
                let ok = h.borrow_mut().uninstall(&id);
                Ok(Value::Bool(ok))
            }),
        );
        // userScripts.list()
        let s = settings.clone();
        define(
            root,
            "listUserScripts",
            it.native("veyra.listUserScripts", 0, move |it, _, _| {
                let dir = s.borrow().user_scripts_dir.clone();
                let values: Vec<Value> = load_user_scripts(&dir)
                    .iter()
                    .map(|script| {
                        let o = it.object();
                        if let Some(r) = o.as_object() {
                            define(r, "name", Value::string(script.name.clone()));
                            define(
                                r,
                                "matches",
                                it.array_from(
                                    script
                                        .matches
                                        .iter()
                                        .chain(script.includes.iter())
                                        .map(|m| Value::string(m.clone()))
                                        .collect(),
                                ),
                            );
                        }
                        o
                    })
                    .collect();
                Ok(it.array_from(values))
            }),
        );
    }
    it.set_global("veyra", veyra);
}

/// The `veyra://settings` document: a sidebar of sections and a content pane,
/// in the shape of `chrome://settings`. Every control calls `window.veyra`,
/// so a row can never show a state the browser does not have. A row whose
/// behaviour is not implemented says so on the row instead of pretending.
pub fn settings_html() -> String {
    r##"<!doctype html>
<html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Veyra settings</title>
<style>
*{box-sizing:border-box}
html,body{margin:0;padding:0;height:100%}
body{font-family:Arial,'DejaVu Sans',sans-serif;font-size:13px;color:#202124;background:#ffffff;display:flex;flex-direction:column;}
.top{height:52px;display:flex;align-items:center;padding:0 20px;border-bottom:1px solid #dadce0;background:#ffffff;}
.top h1{font-size:16px;font-weight:normal;margin:0;color:#202124;}
.top .brand{font-weight:bold;color:#202124;}
.wrap{display:flex;align-items:stretch;flex:1;min-height:0;}
.side{width:228px;flex:0 0 228px;padding:12px 8px 40px;background:#f8f9fa;border-right:1px solid #dadce0;}
.nav{display:block;width:100%;text-align:left;font-family:inherit;font-size:13px;color:#3c4043;background:transparent;border:0;border-radius:14px;padding:7px 14px;margin:1px 0;cursor:pointer;}
.nav:hover{background:#e8eaed;}
.nav.on{background:#e8f0fe;color:#1a73e8;}
.main{flex:1;min-width:0;padding:22px 28px 60px;}
.pane{display:none;max-width:680px;}
.pane.on{display:block;}
h2{font-size:18px;font-weight:normal;margin:4px 0 4px;color:#202124;}
.lead{color:#5f6368;font-size:12px;line-height:1.5;margin:0 0 16px;}
.card{border:1px solid #dadce0;border-radius:8px;margin:0 0 16px;overflow:hidden;background:#ffffff;}
.row{display:flex;align-items:center;gap:16px;padding:10px 16px;min-height:40px;border-bottom:1px solid #e8eaed;}
.row:last-child{border-bottom:0;}
.grow{flex:1;min-width:0;}
.name{font-size:13px;color:#202124;line-height:1.4;}
.sub{font-size:11.5px;color:#5f6368;line-height:1.4;margin-top:2px;}
.badge{display:inline-block;font-size:10.5px;color:#5f6368;border:1px solid #dadce0;border-radius:9px;padding:0 6px;margin-left:6px;}
select{font-family:inherit;font-size:13px;padding:4px 6px;border:1px solid #dadce0;border-radius:4px;background:#ffffff;color:#202124;min-width:148px;}
select:disabled{color:#80868b;background:#f1f3f4;}
input[type=checkbox]{width:15px;height:15px;margin:0;}
button.act{font-family:inherit;font-size:13px;color:#1a73e8;background:#ffffff;border:1px solid #dadce0;border-radius:4px;padding:5px 12px;cursor:pointer;}
button.act:hover{background:#f1f3f4;}
button.act:disabled{color:#80868b;cursor:default;background:#f8f9fa;}
button.act:disabled:hover{background:#f8f9fa;}
button.danger{font-family:inherit;font-size:12px;color:#b3261e;background:#ffffff;border:1px solid #dadce0;border-radius:4px;padding:4px 10px;cursor:pointer;}
button.danger:hover{background:#fdf3f2;}
.mono{font-family:'DejaVu Sans Mono','Courier New',monospace;font-size:12px;}
.empty{padding:14px 16px;font-size:12px;color:#5f6368;}
@media (max-width:720px){
  .wrap{display:block;}
  .side{width:auto;flex:none;border-right:0;border-bottom:1px solid #dadce0;padding:6px 6px;}
  .nav{display:inline-block;width:auto;margin:2px 2px;padding:5px 10px;}
  .main{padding:14px;}
  .row{flex-wrap:wrap;gap:8px 12px;}
  .row select{width:100%;}
}
</style></head>
<body>
<header class="top"><h1><span class="brand">Veyra</span> Settings</h1></header>
<div class="wrap">
<nav class="side" id="sections">
<button class="nav" id="nav-appearance">Appearance</button>
<button class="nav" id="nav-search">Search engine</button>
<button class="nav" id="nav-startup">On startup</button>
<button class="nav" id="nav-privacy">Privacy and security</button>
<button class="nav" id="nav-downloads">Downloads</button>
<button class="nav" id="nav-extensions">Extensions</button>
<button class="nav" id="nav-languages">Languages</button>
<button class="nav" id="nav-about">About Veyra</button>
</nav>
<main class="main">

<section class="pane" id="pane-appearance">
<h2>Appearance</h2>
<p class="lead">Colours for the browser's own chrome and for pages that ask for a colour scheme.</p>
<div class="card">
  <div class="row"><div class="grow"><div class="name">Theme</div><div class="sub">Light, dark, or follow the desktop. Applies to the toolbar, menus and this page, and to pages that use prefers-color-scheme. There is no desktop colour-scheme API in the window layer, so "system" draws light.</div></div>
  <select id="theme"><option value="system">System</option><option value="light">Light</option><option value="dark">Dark</option></select></div>
  <div class="row"><div class="grow"><div class="name">Font size<span class="badge">not built yet</span></div><div class="sub">Stored, but the renderer has one default text size, so a page does not reflow yet.</div></div>
  <select id="fontSize"></select></div>
  <div class="row"><div class="grow"><div class="name">Page zoom<span class="badge">not built yet</span></div><div class="sub">Stored, but zoom is not wired into layout or paint yet, so pages keep their size.</div></div>
  <select id="pageZoom"></select></div>
</div>
</section>

<section class="pane" id="pane-search">
<h2>Search engine</h2>
<p class="lead">Used when the text typed in the address bar is not a URL.</p>
<div class="card">
  <div class="row"><div class="grow"><div class="name">Search engine</div><div class="sub">The next address-bar search uses this provider.</div></div>
  <select id="searchEngine"></select></div>
  <div class="row"><div class="grow"><div class="name">Manage search engines<span class="badge">not built yet</span></div><div class="sub">There is no list of custom engines yet; the four built-in providers are the whole set.</div></div></div>
</div>
</section>

<section class="pane" id="pane-startup">
<h2>On startup</h2>
<div class="card">
  <div class="row"><div class="grow"><div class="name">When Veyra starts<span class="badge">not built yet</span></div><div class="sub">Stored. The profile keeps tabs and history, but restoring the session on launch is not wired yet, so the window always opens the New Tab page.</div></div>
  <select id="onStartup"><option value="newtab">Open the New Tab page</option><option value="resume">Continue where you left off</option></select></div>
</div>
</section>

<section class="pane" id="pane-privacy">
<h2>Privacy and security</h2>
<div class="card">
  <div class="row"><div class="grow"><div class="name">JavaScript sandbox</div><div class="sub">Blocks the page's own scripts from the next load. Extension content scripts and user scripts still run.</div></div>
  <input type="checkbox" id="blockScripts"></div>
  <div class="row"><div class="grow"><div class="name">User scripts</div><div class="sub">Runs *.user.js files from <span class="mono" id="scriptsDir">user-scripts</span> from the next load.</div></div>
  <input type="checkbox" id="userScripts"></div>
  <div class="row"><div class="grow"><div class="name">Block third-party cookies<span class="badge">not built yet</span></div><div class="sub">The network layer keeps one cookie jar; there is no cross-site cookie policy yet.</div></div></div>
  <div class="row"><div class="grow"><div class="name">Safe Browsing<span class="badge">not built yet</span></div><div class="sub">No blocklist download and no interstitial exist.</div></div></div>
</div>
</section>

<section class="pane" id="pane-downloads">
<h2>Downloads</h2>
<div class="card">
  <div class="row"><div class="grow"><div class="name">Location<span class="badge">not built yet</span></div><div class="sub">The engine has no download manager, so no file is saved yet and there is no folder to pick.</div></div></div>
  <div class="row"><div class="grow"><div class="name">Ask where to save each file<span class="badge">not built yet</span></div><div class="sub">Needs the download manager above.</div></div></div>
</div>
</section>

<section class="pane" id="pane-extensions">
<h2>Extensions</h2>
<p class="lead">Extensions run in the in-process extension host. A Manifest V3 background is a cooperative event-loop emulation, not a Worker.</p>
<div class="card" id="extensions"><div class="empty">Loading…</div></div>
<h2>User scripts</h2>
<div class="card" id="userScriptList"><div class="empty">Loading…</div></div>
</section>

<section class="pane" id="pane-languages">
<h2>Languages</h2>
<div class="card">
  <div class="row"><div class="grow"><div class="name">Language<span class="badge">not built yet</span></div><div class="sub">English (US). Only DejaVu Sans and DejaVu Sans Mono are bundled; no language pack can be added yet.</div></div></div>
  <div class="row"><div class="grow"><div class="name">Spell check<span class="badge">not built yet</span></div><div class="sub">No dictionary is loaded, so text fields are not checked.</div></div></div>
</div>
</section>

<section class="pane" id="pane-about">
<h2>About Veyra</h2>
<p class="lead">Veyra is an independent browser with its own engine: HTML parsing, CSS, layout, paint and JavaScript live in this repository.</p>
<div class="card">
  <div class="row"><div class="grow"><div class="name">Version</div><div class="sub mono" id="version">…</div></div></div>
  <div class="row"><div class="grow"><div class="name">Engine build</div><div class="sub mono" id="engineBuild">…</div></div></div>
  <div class="row"><div class="grow"><div class="name">Update check</div><div class="sub" id="updateState">Not checked.</div></div>
  <button class="act" id="checkUpdates" disabled>Check for updates</button></div>
  <div class="row"><div class="grow"><div class="name">Extension updates</div><div class="sub">Installed extensions can check their own update manifest from the extensions list.</div></div></div>
</div>
</section>

</main>
</div>
<script>
(function () {
  var api = window.veyra;
  var state = { settings: {}, extensions: [] };
  var SECTIONS = ['appearance', 'search', 'startup', 'privacy', 'downloads', 'extensions', 'languages', 'about'];

  function $(id) { return document.getElementById(id); }

  function el(tag, className, text) {
    var node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function show(name) {
    var known = false;
    var i;
    for (i = 0; i < SECTIONS.length; i++) if (SECTIONS[i] === name) known = true;
    if (!known) name = 'appearance';
    for (i = 0; i < SECTIONS.length; i++) {
      var id = SECTIONS[i];
      var pane = $('pane-' + id);
      var nav = $('nav-' + id);
      if (pane) pane.className = id === name ? 'pane on' : 'pane';
      if (nav) nav.className = id === name ? 'nav on' : 'nav';
    }
  }

  function fillSizes() {
    var sizes = [12, 13, 14, 15, 16, 18, 20];
    var box = $('fontSize');
    for (var i = 0; i < sizes.length; i++) {
      var o = el('option', '', sizes[i] + ' px');
      o.value = String(sizes[i]);
      box.appendChild(o);
    }
    var zooms = [50, 67, 80, 90, 100, 110, 125, 150, 175, 200];
    var zbox = $('pageZoom');
    for (var z = 0; z < zooms.length; z++) {
      var oz = el('option', '', zooms[z] + '%');
      oz.value = String(zooms[z]);
      zbox.appendChild(oz);
    }
    var engines = [['duckduckgo', 'DuckDuckGo'], ['google', 'Google'], ['bing', 'Bing'], ['brave', 'Brave Search']];
    var ebox = $('searchEngine');
    for (var e = 0; e < engines.length; e++) {
      var oe = el('option', '', engines[e][1]);
      oe.value = engines[e][0];
      ebox.appendChild(oe);
    }
  }

  function renderSettings() {
    var s = state.settings || {};
    $('theme').value = s.theme || 'system';
    $('fontSize').value = String(s.fontSize || 16);
    $('pageZoom').value = String(s.pageZoom || 100);
    $('searchEngine').value = s.searchEngine || 'duckduckgo';
    $('onStartup').value = s.onStartup || 'newtab';
    $('blockScripts').checked = !!s.blockScripts;
    $('userScripts').checked = !!s.userScripts;
    $('scriptsDir').textContent = s.userScriptsDir || 'user-scripts';
    $('version').textContent = s.version || '';
    $('engineBuild').textContent = s.engineBuild || '';
    $('updateState').textContent = 'Not checked — the browser update check is not built yet.';
  }

  function renderExtensions() {
    var box = $('extensions');
    box.innerHTML = '';
    var list = state.extensions || [];
    if (!list.length) {
      box.appendChild(el('div', 'empty', 'No extensions are installed.'));
      return;
    }
    for (var i = 0; i < list.length; i++) {
      (function (ext) {
        var row = el('div', 'row');
        var grow = el('div', 'grow');
        grow.appendChild(el('div', 'name', ext.name + ' ' + ext.version));
        grow.appendChild(el('div', 'sub', 'Manifest V' + ext.manifestVersion + ' · ' + ext.id + (ext.badge ? ' · badge ' + ext.badge : '')));
        row.appendChild(grow);
        var toggle = el('input');
        toggle.type = 'checkbox';
        toggle.checked = !!ext.enabled;
        toggle.addEventListener('change', function () {
          api.setExtensionEnabled(ext.id, toggle.checked);
          refreshExtensions();
        });
        row.appendChild(toggle);
        var remove = el('button', 'danger', 'Remove');
        remove.addEventListener('click', function () {
          if (!api.uninstallExtension(ext.id)) return;
          refreshExtensions();
        });
        row.appendChild(remove);
        box.appendChild(row);
      })(list[i]);
    }
  }

  function renderUserScripts() {
    var box = $('userScriptList');
    box.innerHTML = '';
    var list = api.listUserScripts();
    if (!list.length) {
      box.appendChild(el('div', 'empty', 'No user scripts found. Put *.user.js files in the folder above.'));
      return;
    }
    for (var i = 0; i < list.length; i++) {
      var row = el('div', 'row');
      var grow = el('div', 'grow');
      grow.appendChild(el('div', 'name', list[i].name));
      grow.appendChild(el('div', 'sub', list[i].matches.join('  ')));
      row.appendChild(grow);
      box.appendChild(row);
    }
  }

  function refreshExtensions() {
    state.extensions = api.listExtensions();
    renderExtensions();
  }

  function refresh() {
    if (!api) return;
    state.settings = api.getSettings();
    renderSettings();
    refreshExtensions();
    renderUserScripts();
  }

  function bind(key, id, property) {
    var node = $(id);
    if (!node) return;
    node.addEventListener('change', function () {
      var value = property ? node[property] : node.value;
      state.settings = api.setSetting(key, value);
      renderSettings();
    });
  }

  for (var i = 0; i < SECTIONS.length; i++) {
    (function (id) {
      var nav = $('nav-' + id);
      if (nav) nav.addEventListener('click', function () { show(id); });
    })(SECTIONS[i]);
  }

  fillSizes();
  bind('theme', 'theme', 'value');
  bind('fontSize', 'fontSize', 'value');
  bind('pageZoom', 'pageZoom', 'value');
  bind('searchEngine', 'searchEngine', 'value');
  bind('onStartup', 'onStartup', 'value');
  bind('blockScripts', 'blockScripts', 'checked');
  bind('userScripts', 'userScripts', 'checked');

  var initial = (window.location && window.location.hash ? window.location.hash : '').replace('#', '');
  show(initial);
  refresh();
})();
</script>
</body></html>"##
        .to_string()
}

#[cfg(test)]
mod settings_tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("veyra-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    #[test]
    fn a_first_run_gets_clean_defaults() {
        let settings = Settings::default();
        assert_eq!(settings.theme, Theme::System);
        // No desktop colour-scheme API in the window layer, so `system` is light.
        assert_eq!(settings.theme.resolved(), Theme::Light);
        assert!(!settings.theme.prefers_dark());
        assert_eq!(settings.search_engine, "duckduckgo");
        assert_eq!(settings.on_startup, "newtab");
        assert_eq!(settings.font_size, 16);
        assert_eq!(settings.page_zoom, 100);
        assert!(!settings.block_scripts);
        assert!(settings.user_scripts);
    }

    #[test]
    fn settings_survive_a_save_and_load() {
        let path = temp_path("roundtrip.tsv");
        let _ = std::fs::remove_file(&path);
        let mut settings = Settings::load(Some(path.clone()));
        assert!(settings.set_text("theme", "dark"));
        assert!(settings.set_text("searchEngine", "brave"));
        assert!(settings.set_text("onStartup", "resume"));
        assert!(settings.set_number("fontSize", 18.0));
        assert!(settings.set_number("pageZoom", 125.0));
        assert!(settings.set("blockScripts", true));
        assert!(settings.set("userScripts", false));
        settings.save();
        let back = Settings::load(Some(path));
        assert_eq!(back.theme, Theme::Dark);
        assert!(back.theme.prefers_dark());
        assert_eq!(back.search_engine, "brave");
        assert_eq!(back.on_startup, "resume");
        assert_eq!(back.font_size, 18);
        assert_eq!(back.page_zoom, 125);
        assert!(back.block_scripts);
        assert!(!back.user_scripts);
    }

    #[test]
    fn unknown_keys_and_values_are_rejected_without_touching_the_file() {
        let mut settings = Settings::default();
        assert!(!settings.set("nonsense", true));
        assert!(!settings.set_text("searchEngine", "not-an-engine"));
        assert!(!settings.set_text("onStartup", "somewhere"));
        assert!(!settings.set_number("nonsense", 3.0));
        assert_eq!(settings.search_engine, "duckduckgo");
        settings.set_number("pageZoom", 1000.0);
        assert_eq!(settings.page_zoom, 200);
        settings.set_number("fontSize", 1.0);
        assert_eq!(settings.font_size, 9);
    }

    #[test]
    fn an_old_file_without_the_new_keys_still_loads() {
        let path = temp_path("old.tsv");
        std::fs::write(&path, "block_scripts=1\nuser_scripts=0\n").unwrap();
        let settings = Settings::load(Some(path));
        assert!(settings.block_scripts);
        assert!(!settings.user_scripts);
        assert_eq!(settings.theme, Theme::System);
        assert_eq!(settings.page_zoom, 100);
    }

    #[test]
    fn every_search_engine_builds_a_query_url() {
        assert_eq!(
            search_url("google", "rust lang"),
            "https://www.google.com/search?q=rust+lang"
        );
        assert!(search_url("bing", "a&b").contains("a%26b"));
        assert!(search_url("unknown-engine", "x").starts_with("https://html.duckduckgo.com/"));
    }

    #[test]
    fn the_settings_page_has_a_sidebar_section_for_each_pane() {
        let html = settings_html();
        for id in [
            "appearance",
            "search",
            "startup",
            "privacy",
            "downloads",
            "extensions",
            "languages",
            "about",
        ] {
            assert!(html.contains(&format!("id=\"pane-{id}\"")), "no {id} pane");
            assert!(html.contains(&format!("id=\"nav-{id}\"")), "no {id} sidebar row");
        }
        // A row that cannot work yet says so on the row.
        assert!(html.contains("not built yet"));
        assert!(html.contains("id=\"checkUpdates\""));
        assert!(html.contains("disabled"));
    }
}
