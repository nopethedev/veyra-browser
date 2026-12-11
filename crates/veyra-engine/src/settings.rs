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
    /// Page zoom in percent, the default for every site without its own value.
    pub page_zoom: u32,
    /// Per-origin zoom overrides, as `origin|percent`. Chrome keeps zoom per
    /// site, so this is where a site's own value lives.
    pub site_zoom: Vec<(String, u32)>,
    /// What the desktop colour scheme reports, when the shell can read it.
    /// Runtime only: it is not written to `settings.tsv`.
    pub desktop_dark: Option<bool>,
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
            site_zoom: Vec::new(),
            desktop_dark: None,
            file: None,
            dirty: false,
        }
    }
}

/// The zoom levels the menu, the shortcuts and the settings row step through,
/// in Chrome's order. No other value is offered.
pub const ZOOM_STEPS: [u32; 15] = [
    50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400, 500,
];

/// The ladder step for `percent`, or the nearest step inside the ladder.
pub fn normalize_zoom(percent: u32) -> u32 {
    let mut best = ZOOM_STEPS[0];
    let mut best_gap = u32::MAX;
    for step in ZOOM_STEPS {
        let gap = step.abs_diff(percent);
        if gap < best_gap {
            best = step;
            best_gap = gap;
        }
    }
    best
}

/// The next step up (`dir > 0`) or down from `percent`. Stays on the ends.
/// A value that is not on the ladder moves to the first real step in that
/// direction, so one press always lands on a step Chrome offers.
pub fn zoom_step(percent: u32, dir: i32) -> u32 {
    if let Some(index) = ZOOM_STEPS.iter().position(|step| *step == percent) {
        let next = if dir > 0 { index + 1 } else { index.saturating_sub(1) };
        return ZOOM_STEPS[next.min(ZOOM_STEPS.len() - 1)];
    }
    if dir > 0 {
        ZOOM_STEPS
            .iter()
            .copied()
            .find(|step| *step > percent)
            .unwrap_or(ZOOM_STEPS[ZOOM_STEPS.len() - 1])
    } else {
        ZOOM_STEPS
            .iter()
            .copied()
            .rev()
            .find(|step| *step < percent)
            .unwrap_or(ZOOM_STEPS[0])
    }
}

/// The scheme, host and port of a URL, which is the key Chrome keeps zoom
/// under. Empty for text that is not a URL.
pub fn origin_of(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return String::new();
    };
    let rest = &url[scheme_end + 3..];
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    format!("{}://{}", &url[..scheme_end], &rest[..end])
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
                        settings.page_zoom = normalize_zoom(zoom);
                    }
                }
                "zoom_site" => {
                    if let Some((origin, percent)) = value.trim().rsplit_once('|') {
                        if let Ok(zoom) = percent.parse::<u32>() {
                            let origin = origin.trim();
                            if !origin.is_empty() {
                                settings.site_zoom.push((origin.to_string(), normalize_zoom(zoom)));
                            }
                        }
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
        let mut text = text;
        for (origin, percent) in &self.site_zoom {
            text.push_str(&format!("zoom_site={origin}|{percent}\n"));
        }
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

    /// The theme actually drawn: `system` follows the desktop value the shell
    /// read, and falls back to light when the desktop cannot be read.
    pub fn resolved_theme(&self) -> Theme {
        match self.theme {
            Theme::System => match self.desktop_dark {
                Some(true) => Theme::Dark,
                _ => Theme::Light,
            },
            other => other,
        }
    }

    pub fn prefers_dark(&self) -> bool {
        self.resolved_theme() == Theme::Dark
    }

    /// Zoom for `url`: the site's own value, else the global default.
    pub fn zoom_for(&self, url: &str) -> u32 {
        let origin = origin_of(url);
        self.site_zoom
            .iter()
            .find(|(site, _)| *site == origin)
            .map(|(_, percent)| *percent)
            .unwrap_or(self.page_zoom)
    }

    /// Stores a site's zoom. A value equal to the global default drops the
    /// entry, so the file only holds real overrides.
    pub fn set_site_zoom(&mut self, url: &str, percent: u32) {
        let origin = origin_of(url);
        if origin.is_empty() {
            return;
        }
        let percent = normalize_zoom(percent);
        self.site_zoom.retain(|(site, _)| *site != origin);
        if percent != self.page_zoom {
            self.site_zoom.push((origin, percent));
        }
        self.dirty = true;
    }

    /// Change one numeric setting (`fontSize`, `pageZoom`).
    pub fn set_number(&mut self, key: &str, value: f64) -> bool {
        let value = value.round().max(0.0) as u32;
        match key {
            "fontSize" => self.font_size = value.clamp(9, 32),
            "pageZoom" => self.page_zoom = normalize_zoom(value.clamp(50, 500)),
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
            ("prefersDark".into(), Json::Bool(self.prefers_dark())),
            (
                "desktopDark".into(),
                match self.desktop_dark {
                    Some(dark) => Json::Bool(dark),
                    None => Json::Null,
                },
            ),
            (
                "zoomSteps".into(),
                Json::Arr(ZOOM_STEPS.iter().map(|z| Json::Num(*z as f64)).collect()),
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
            ("engineBuild".into(), Json::Str(build_string())),
        ])
    }
}

/// The build string the About row and `veyra://about` both show.
pub fn build_string() -> String {
    format!(
        "veyra-engine {} · {} · {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    )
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
/// The object the install controls read: `{ ok, id }` or `{ ok: false,
/// reason }`. A failure always carries the reason the loader gave, so the
/// page shows it instead of doing nothing.
fn install_result(it: &Interp, result: Result<String, String>) -> Value {
    match result {
        Ok(id) => {
            let o = it.object();
            if let Some(r) = o.as_object() {
                define(r, "ok", Value::Bool(true));
                define(r, "id", Value::string(id));
            }
            o
        }
        Err(reason) => install_failure(it, &reason),
    }
}

fn install_failure(it: &Interp, reason: &str) -> Value {
    let o = it.object();
    if let Some(r) = o.as_object() {
        define(r, "ok", Value::Bool(false));
        define(r, "reason", Value::string(reason.to_string()));
    }
    o
}

/// The home folder the picker starts in. `HOME` on Unix, `USERPROFILE` on
/// Windows; `None` when neither is set.
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
}

/// One folder the picker shows: its name, full path and whether it holds a
/// `manifest.json`.
fn folder_json(it: &Interp, dir: &std::path::Path) -> Value {
    let o = it.object();
    if let Some(r) = o.as_object() {
        define(
            r,
            "name",
            Value::string(
                dir.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| dir.display().to_string()),
            ),
        );
        define(r, "path", Value::string(dir.display().to_string()));
        define(r, "manifest", Value::Bool(dir.join("manifest.json").is_file()));
    }
    o
}

/// `{ ok, path, parent, entries: [{ name, path, manifest }] }`, or
/// `{ ok: false, reason }` when the folder cannot be read. Only directories are
/// listed, and a leading dot hides one from the picker.
fn folder_listing(it: &Interp, raw: &str) -> Value {
    let start = if raw.is_empty() {
        home_dir()
    } else {
        Some(PathBuf::from(raw))
    };
    let Some(start) = start else {
        return install_failure(it, "no home folder is set; type the path instead");
    };
    let Ok(dir) = std::fs::canonicalize(&start) else {
        return install_failure(
            it,
            &format!("cannot read {}: the folder is not there", start.display()),
        );
    };
    let Ok(read) = std::fs::read_dir(&dir) else {
        return install_failure(it, &format!("cannot list {}", dir.display()));
    };
    let mut dirs: Vec<PathBuf> = read
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .filter(|path| {
            path.file_name()
                .map(|n| !n.to_string_lossy().starts_with('.'))
                .unwrap_or(false)
        })
        .collect();
    dirs.sort_by_key(|p| {
        p.file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    });
    let entries: Vec<Value> = dirs.iter().map(|p| folder_json(it, p)).collect();
    let o = it.object();
    if let Some(r) = o.as_object() {
        define(r, "ok", Value::Bool(true));
        define(r, "path", Value::string(dir.display().to_string()));
        match dir.parent() {
            Some(parent) => define(r, "parent", Value::string(parent.display().to_string())),
            None => define(r, "parent", Value::string(String::new())),
        }
        define(r, "entries", it.array_from(entries));
    }
    o
}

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
                            define(r, "source", Value::string(e.source.clone()));
                            define(r, "note", Value::string(e.install_note.clone()));
                            define(r, "dir", Value::string(e.dir.clone()));
                            define(r, "background", Value::string(e.background_kind.clone()));
                            define(r, "accessible", Value::Number(e.accessible as f64));
                            define(
                                r,
                                "permissions",
                                it.array_from(
                                    e.permissions
                                        .iter()
                                        .map(|p| Value::string(p.clone()))
                                        .collect(),
                                ),
                            );
                            define(
                                r,
                                "matches",
                                it.array_from(
                                    e.content_matches
                                        .iter()
                                        .map(|m| Value::string(m.clone()))
                                        .collect(),
                                ),
                            );
                            define(
                                r,
                                "runAt",
                                it.array_from(
                                    e.run_at.iter().map(|m| Value::string(m.clone())).collect(),
                                ),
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
                let ok = ExtensionHost::set_enabled_live(&h, &id, on);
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
        // extensions.browseFolder(path): folders only, for the in-app picker.
        define(
            root,
            "browseExtensionsFolder",
            it.native("veyra.browseExtensionsFolder", 1, move |it, _, args| {
                let raw = args
                    .first()
                    .map(|v| it.to_string(v))
                    .transpose()?
                    .unwrap_or_default();
                Ok(folder_listing(it, raw.trim()))
            }),
        );
        // extensions.loadUnpacked(path)
        let h = host.clone();
        define(
            root,
            "loadUnpackedExtension",
            it.native("veyra.loadUnpackedExtension", 1, move |it, _, args| {
                let path = args
                    .first()
                    .map(|v| it.to_string(v))
                    .transpose()?
                    .unwrap_or_default();
                Ok(install_result(it, ExtensionHost::load_unpacked(&h, path.trim())))
            }),
        );
        // extensions.installCrx(path): verified, then unpacked under the profile.
        let h = host.clone();
        let s = settings.clone();
        define(
            root,
            "installCrxExtension",
            it.native("veyra.installCrxExtension", 1, move |it, _, args| {
                let path = args
                    .first()
                    .map(|v| it.to_string(v))
                    .transpose()?
                    .unwrap_or_default();
                let path = path.trim().to_string();
                let root = s
                    .borrow()
                    .file
                    .as_ref()
                    .and_then(|f| f.parent().map(|p| p.to_path_buf()));
                let bytes = match std::fs::read(&path) {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        return Ok(install_failure(it, &format!("cannot read {path}: {e}")))
                    }
                };
                Ok(install_result(
                    it,
                    ExtensionHost::load_crx(&h, &bytes, root),
                ))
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
input[type=text]{flex:1;min-width:180px;font-family:inherit;font-size:12.5px;padding:5px 8px;border:1px solid #dadce0;border-radius:4px;background:#ffffff;color:#202124;}
button{font-family:inherit;font-size:12.5px;color:#1a73e8;background:#ffffff;border:1px solid #dadce0;border-radius:4px;padding:5px 11px;cursor:pointer;}
button:hover{background:#f1f3f4;}
button.danger:hover{background:#fdf3f2;}
.detail{padding:8px 16px 10px;background:#f8f9fa;border-bottom:1px solid #e8eaed;font-size:11.5px;color:#5f6368;}
.detail div{margin:1px 0;}
.bad{color:#b3261e;}
.brhead{display:flex;align-items:center;gap:8px;padding:8px 16px;border-top:1px solid #e8eaed;background:#f8f9fa;}
.brpath{flex:1;min-width:0;font-family:'DejaVu Sans Mono',monospace;font-size:11.5px;color:#3c4043;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;direction:ltr;}
.brlist{max-height:228px;overflow:auto;outline:2px solid transparent;}
.brlist:focus{outline-color:#1a73e8;}
.britem{display:flex;align-items:center;gap:8px;padding:7px 16px;border-bottom:1px solid #f1f3f4;font-size:12.5px;color:#202124;cursor:pointer;}
.britem:last-child{border-bottom:0;}
.britem.sel{background:#e8f0fe;}
.britem .tag{font-size:10.5px;color:#1e8e3e;border:1px solid #ceead6;border-radius:9px;padding:0 6px;}
.britem .where{color:#5f6368;font-size:10.5px;margin-left:auto;}
.brhint{padding:7px 16px;font-size:11px;color:#5f6368;background:#f8f9fa;border-top:1px solid #e8eaed;}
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
  <div class="row"><div class="grow"><div class="name">Theme</div><div class="sub">Light, dark, or follow the desktop. Applies to the toolbar, menus and this page, and to pages that use prefers-color-scheme. <span id="systemNote">System follows the desktop when it can be read.</span></div></div>
  <select id="theme"><option value="system">System</option><option value="light">Light</option><option value="dark">Dark</option></select></div>
  <div class="row"><div class="grow"><div class="name">Font size<span class="badge">not built yet</span></div><div class="sub">Stored, but the renderer has one default text size, so a page does not reflow yet.</div></div>
  <select id="fontSize"></select></div>
  <div class="row"><div class="grow"><div class="name">Page zoom</div><div class="sub">The default for sites without their own value. A site keeps its own zoom; Ctrl +, Ctrl − and Ctrl 0 change the page you are on.</div></div>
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
  <div class="row"><div class="grow"><div class="name">Location</div><div class="sub">Saved pages and printed sheets go to <span class="mono">~/Downloads</span>. The full list, with open and reveal, is on <a href="veyra://downloads">veyra://downloads</a> (Ctrl+J).</div></div></div>
  <div class="row"><div class="grow"><div class="name">Ask where to save each file<span class="badge">not built yet</span></div><div class="sub">Every save goes straight to the folder above; there is no picker yet.</div></div></div>
  <div class="row"><div class="grow"><div class="name">Streaming downloads<span class="badge">not built yet</span></div><div class="sub">The list is fed by Save page as, Save page with assets and Print. A link that downloads a file is not handled yet.</div></div></div>
</div>
</section>

<section class="pane" id="pane-extensions">
<h2>Extensions</h2>
<p class="lead">Extensions run in the in-process extension host. A Manifest V3 background is a cooperative event-loop emulation, not a Worker.</p>
<div class="card">
  <div class="row"><div class="grow"><div class="name">Load a package</div><div class="sub">A folder with a <span class="mono">manifest.json</span> (Manifest V2 or V3), or a signed <span class="mono">.crx</span> file. A CRX2 package is refused with its reason.</div></div></div>
  <div class="row"><input id="extPath" type="text" spellcheck="false" placeholder="/path/to/extension or /path/to/extension.crx"><button class="act" id="loadUnpacked">Load folder</button><button class="act" id="installCrx">Install .crx</button></div>
  <div class="row"><div class="grow"><div class="sub">Or browse: starts in your home folder. Arrows move, Enter opens (or loads a folder with <span class="mono">manifest.json</span>), Backspace goes up, Esc closes.</div></div><button class="act" id="extBrowse">Browse…</button></div>
  <div class="row" id="extMessage" hidden><div class="grow"><div class="sub" id="extMessageText"></div></div></div>
  <div id="extBrowser" hidden></div>
</div>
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
    var ladder = [50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400, 500];
    var box = $('fontSize');
    for (var i = 0; i < sizes.length; i++) {
      var o = el('option', '', sizes[i] + ' px');
      o.value = String(sizes[i]);
      box.appendChild(o);
    }
    var zbox = $('pageZoom');
    for (var z = 0; z < ladder.length; z++) {
      var oz = el('option', '', ladder[z] + '%');
      oz.value = String(ladder[z]);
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

  // The desktop colour scheme can change while this page is open.
  function renderDesktopNote() {
    var s = state.settings || {};
    var note = $('systemNote');
    if (!note) return;
    var text = s.desktopDark === true
      ? 'System: dark, read from the desktop.'
      : s.desktopDark === false
        ? 'System: light, read from the desktop.'
        : 'System: the desktop colour scheme could not be read here, so system draws light.';
    if (note.textContent !== text) note.textContent = text;
  }

  function renderSettings() {
    var s = state.settings || {};
    $('theme').value = s.theme || 'system';
    renderDesktopNote();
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

  function extMessage(text, bad) {
    var row = $('extMessage');
    var body = $('extMessageText');
    if (!row || !body) return;
    row.hidden = !text;
    body.textContent = text;
    body.className = bad ? 'sub bad' : 'sub';
  }

  function extensionRow(ext) {
    var row = el('div', 'row');
    var grow = el('div', 'grow');
    var title = ext.name + ' ' + ext.version;
    if (!ext.enabled) title += ' — disabled';
    grow.appendChild(el('div', 'name', title));
    var facts = ext.source + ' · manifest V' + ext.manifestVersion;
    if (ext.background && ext.background !== 'none') facts += ' · ' + ext.background;
    if (!ext.enabled) facts += ' · injects nothing';
    grow.appendChild(el('div', 'sub', facts));
    row.appendChild(grow);

    var toggle = el('input');
    toggle.type = 'checkbox';
    toggle.checked = !!ext.enabled;
    toggle.title = 'Enable or disable; the reload applies it';
    toggle.addEventListener('change', function () {
      if (!api.setExtensionEnabled(ext.id, toggle.checked)) {
        extMessage('Could not change ' + ext.name + '.', true);
      }
      refreshExtensions();
    });
    row.appendChild(toggle);

    var detail = el('button', '', 'Details');
    detail.addEventListener('click', function () {
      var box = row.nextSibling;
      if (box && box.className === 'detail') {
        row.parentNode.removeChild(box);
        return;
      }
      var body = el('div', 'detail sub');
      body.appendChild(el('div', '', 'id: ' + ext.id));
      body.appendChild(el('div', '', 'from: ' + ext.note + ' at ' + ext.dir));
      body.appendChild(el('div', '', 'permissions: ' + ((ext.permissions || []).join(', ') || 'none')));
      body.appendChild(el('div', '', 'content scripts: ' + ((ext.matches || []).join('  ') || 'none') +
        ((ext.runAt && ext.runAt.length) ? ' at ' + ext.runAt.join(', ') : '')));
      body.appendChild(el('div', '', 'web accessible resources: ' + (ext.accessible || 0) + ' path(s)'));
      row.parentNode.insertBefore(body, row.nextSibling);
    });
    row.appendChild(detail);

    var remove = el('button', 'danger', 'Remove');
    remove.addEventListener('click', function () {
      if (!api.uninstallExtension(ext.id)) return;
      refreshExtensions();
    });
    row.appendChild(remove);
    return row;
  }

  function renderExtensions() {
    var box = $('extensions');
    box.innerHTML = '';
    var list = state.extensions || [];
    if (!list.length) {
      box.appendChild(el('div', 'empty', 'No extensions are installed. Load a folder or a .crx above.'));
      return;
    }
    for (var i = 0; i < list.length; i++) {
      box.appendChild(extensionRow(list[i]));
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

  function bind(key, id, property, numeric) {
    var node = $(id);
    if (!node) return;
    node.addEventListener('change', function () {
      var value = property ? node[property] : node.value;
      state.settings = api.setSetting(key, numeric ? value * 1 : value);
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
  bind('fontSize', 'fontSize', 'value', true);
  bind('pageZoom', 'pageZoom', 'value', true);
  bind('searchEngine', 'searchEngine', 'value');
  bind('onStartup', 'onStartup', 'value');
  bind('blockScripts', 'blockScripts', 'checked');
  bind('userScripts', 'userScripts', 'checked');

  // A folder browser: home, folders only, keyboard first. Enter loads a folder
  // that holds manifest.json and opens the rest; Backspace goes up; Esc closes.
  var browser = { open: false, path: '', parent: null, entries: [], index: 0 };

  function browserRow(entry) {
    var row = el('div', 'britem');
    row.appendChild(el('span', '', entry.name));
    if (entry.manifest) row.appendChild(el('span', 'tag', 'manifest'));
    row.appendChild(el('span', 'where', entry.manifest ? 'Enter loads' : 'Enter opens'));
    if (entry.manifest) {
      var load = el('button', 'act', 'Load');
      load.addEventListener('click', function (ev) {
        ev.stopPropagation();
        loadFolderFromBrowser(entry.path);
      });
      row.appendChild(load);
    }
    row.addEventListener('click', function () {
      browser.index = entry.index;
      renderBrowser(true);
      if (entry.manifest) loadFolderFromBrowser(entry.path);
      else browseTo(entry.path);
    });
    return row;
  }

  function renderBrowser(focusList) {
    var host = $('extBrowser');
    if (!host) return;
    host.innerHTML = '';
    var head = el('div', 'brhead');
    var where = el('div', 'brpath');
    where.textContent = browser.path || '(home)';
    head.appendChild(where);
    var up = el('button', 'act', 'Up');
    up.disabled = !browser.parent;
    up.addEventListener('click', function () { browseTo(browser.parent || ''); });
    head.appendChild(up);
    var close = el('button', 'act', 'Close');
    close.addEventListener('click', closeBrowser);
    head.appendChild(close);
    host.appendChild(head);

    var list = el('div', 'brlist');
    list.id = 'extList';
    list.tabIndex = 0;
    if (!browser.entries.length) {
      list.appendChild(el('div', 'empty', 'No folders here.'));
    }
    for (var i = 0; i < browser.entries.length; i++) {
      var entry = browser.entries[i];
      entry.index = i;
      var row = browserRow(entry);
      if (i === browser.index) row.className = 'britem sel';
      list.appendChild(row);
    }
    list.addEventListener('keydown', function (ev) {
      var key = ev.key;
      if (key === 'ArrowDown' || key === 'ArrowUp') {
        ev.preventDefault();
        if (!browser.entries.length) return;
        var step = key === 'ArrowDown' ? 1 : -1;
        browser.index = (browser.index + step + browser.entries.length) % browser.entries.length;
        renderBrowser(true);
      } else if (key === 'Enter') {
        ev.preventDefault();
        var chosen = browser.entries[browser.index];
        if (!chosen) return;
        if (chosen.manifest) loadFolderFromBrowser(chosen.path);
        else browseTo(chosen.path);
      } else if (key === 'Backspace') {
        ev.preventDefault();
        if (browser.parent) browseTo(browser.parent);
      } else if (key === 'Escape') {
        ev.preventDefault();
        closeBrowser();
      }
    });
    host.appendChild(list);
    host.appendChild(el('div', 'brhint', 'Arrows move · Enter opens or loads · Backspace up · Esc closes'));
    host.hidden = false;
    browser.open = true;
    if (focusList !== false) list.focus();
  }

  function browseTo(path) {
    var result = api.browseExtensionsFolder(path || '');
    if (!result.ok) {
      extMessage(result.reason, true);
      return;
    }
    browser.path = result.path;
    browser.parent = result.parent;
    browser.entries = result.entries;
    browser.index = 0;
    renderBrowser(true);
  }

  function loadFolderFromBrowser(path) {
    var result = api.loadUnpackedExtension(path);
    extMessage(result.ok ? 'Loaded ' + result.id + '.' : result.reason, !result.ok);
    if (result.ok) {
      closeBrowser();
      refreshExtensions();
    }
  }

  function closeBrowser() {
    var host = $('extBrowser');
    if (host) {
      host.hidden = true;
      host.innerHTML = '';
    }
    browser.open = false;
  }

  var browseButton = $('extBrowse');
  if (browseButton) browseButton.addEventListener('click', function () { browseTo(''); });

  var loadButton = $('loadUnpacked');
  if (loadButton) loadButton.addEventListener('click', function () {
    var path = $('extPath').value || '';
    if (!path.trim()) { extMessage('Type the folder path first.', true); return; }
    var result = api.loadUnpackedExtension(path);
    extMessage(result.ok ? 'Loaded ' + result.id + '.' : result.reason, !result.ok);
    if (result.ok) { $('extPath').value = ''; refreshExtensions(); }
  });
  var crxButton = $('installCrx');
  if (crxButton) crxButton.addEventListener('click', function () {
    var path = $('extPath').value || '';
    if (!path.trim()) { extMessage('Type the .crx path first.', true); return; }
    var result = api.installCrxExtension(path);
    extMessage(result.ok ? 'Installed ' + result.id + '.' : result.reason, !result.ok);
    if (result.ok) { $('extPath').value = ''; refreshExtensions(); }
  });

  var initial = (window.location && window.location.hash ? window.location.hash : '').replace('#', '');
  show(initial);
  refresh();
  // Follow the desktop scheme while the page is open.
  setInterval(function () {
    if (!api) return;
    state.settings = api.getSettings();
    renderDesktopNote();
  }, 1500);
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
        assert_eq!(settings.page_zoom, 500, "the ladder tops out at 500");
        settings.set_number("pageZoom", 137.0);
        assert_eq!(settings.page_zoom, 125, "odd values snap to a ladder step");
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
    fn the_zoom_ladder_is_chrome_and_steps_stay_on_it() {
        assert_eq!(
            ZOOM_STEPS,
            [50, 67, 75, 80, 90, 100, 110, 125, 150, 175, 200, 250, 300, 400, 500]
        );
        for step in ZOOM_STEPS {
            assert_eq!(normalize_zoom(step), step, "{step} is already a step");
        }
        assert_eq!(zoom_step(100, 1), 110);
        assert_eq!(zoom_step(100, -1), 90);
        assert_eq!(zoom_step(50, -1), 50, "the ladder stops at 50");
        assert_eq!(zoom_step(500, 1), 500, "the ladder stops at 500");
        assert_eq!(zoom_step(200, 1), 250);
        assert_eq!(zoom_step(200, -1), 175);
        // A value that is not on the ladder moves to a real step.
        assert_eq!(normalize_zoom(137), 125);
        assert_eq!(zoom_step(137, 1), 150);
        assert_eq!(zoom_step(137, -1), 125);
        assert_eq!(normalize_zoom(3), 50);
        assert_eq!(normalize_zoom(999), 500);
    }

    #[test]
    fn site_zoom_is_kept_per_origin_and_survives_a_restart() {
        let path = temp_path("zoom.tsv");
        let _ = std::fs::remove_file(&path);
        let mut settings = Settings::load(Some(path.clone()));
        settings.set_site_zoom("https://example.com/a/b?x=1", 150);
        settings.set_site_zoom("https://other.test:8080/x", 90);
        assert_eq!(settings.zoom_for("https://example.com/other"), 150);
        assert_eq!(settings.zoom_for("https://other.test:8080/y"), 90);
        assert_eq!(settings.zoom_for("https://other.test/y"), 100, "the port is part of the key");
        assert_eq!(settings.zoom_for("https://third.test/"), 100);
        settings.save();
        let back = Settings::load(Some(path));
        assert_eq!(back.zoom_for("https://example.com/"), 150);
        assert_eq!(back.zoom_for("https://other.test:8080/"), 90);
        assert_eq!(back.page_zoom, 100);
    }

    #[test]
    fn a_site_zoom_equal_to_the_default_drops_the_override() {
        let mut settings = Settings::default();
        settings.set_site_zoom("https://example.com/", 150);
        assert_eq!(settings.zoom_for("https://example.com/"), 150);
        settings.set_site_zoom("https://example.com/", 100);
        assert!(settings.site_zoom.is_empty());
        assert_eq!(settings.zoom_for("https://example.com/"), 100);
    }

    #[test]
    fn font_size_and_zoom_are_separate_settings() {
        let mut settings = Settings::default();
        settings.set_number("fontSize", 18.0);
        settings.set_number("pageZoom", 150.0);
        assert_eq!(settings.font_size, 18);
        assert_eq!(settings.page_zoom, 150);
        assert_eq!(settings.zoom_for("https://example.com/"), 150);
        // Changing the font size does not move the zoom and the other way round.
        settings.set_number("fontSize", 13.0);
        assert_eq!(settings.page_zoom, 150);
        settings.set_number("pageZoom", 90.0);
        assert_eq!(settings.font_size, 13);
    }

    #[test]
    fn system_theme_follows_the_desktop_and_falls_back_to_light() {
        let mut settings = Settings::default();
        assert_eq!(settings.theme, Theme::System);
        assert_eq!(settings.desktop_dark, None);
        assert_eq!(settings.resolved_theme(), Theme::Light, "no desktop value: light");
        settings.desktop_dark = Some(true);
        assert_eq!(settings.resolved_theme(), Theme::Dark);
        settings.desktop_dark = Some(false);
        assert_eq!(settings.resolved_theme(), Theme::Light);
        // An explicit theme ignores the desktop.
        settings.theme = Theme::Dark;
        settings.desktop_dark = Some(false);
        assert_eq!(settings.resolved_theme(), Theme::Dark);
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
