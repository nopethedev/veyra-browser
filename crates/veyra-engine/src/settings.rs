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
    /// Where the settings were read from; `None` keeps them in memory.
    pub file: Option<PathBuf>,
    /// A setting changed and the file is stale.
    pub dirty: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            block_scripts: false,
            user_scripts: true,
            user_scripts_dir: PathBuf::from("user-scripts"),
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
            "block_scripts={}\nuser_scripts={}\nuser_scripts_dir={}\n",
            self.block_scripts as u8,
            self.user_scripts as u8,
            self.user_scripts_dir.display()
        );
        if std::fs::write(path, text).is_ok() {
            self.dirty = false;
        }
    }

    /// Change one setting by the name the settings page uses. Returns false
    /// for an unknown key.
    pub fn set(&mut self, key: &str, value: bool) -> bool {
        match key {
            "blockScripts" => self.block_scripts = value,
            "userScripts" => self.user_scripts = value,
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
                let value = args.get(1).map(|v| v.truthy()).unwrap_or(false);
                let mut current = s.borrow_mut();
                if !current.set(&key, value) {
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

/// The `veyra://settings` document. The controls are plain form elements; the
/// page script calls `window.veyra` and re-renders from the reply, so the
/// page never shows a state the browser does not have.
pub fn settings_html() -> String {
    r#"<!doctype html>
<html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Veyra settings</title>
<style>
*{box-sizing:border-box}
body{margin:0;font-family:Arial,'DejaVu Sans',sans-serif;background:#f6f7f9;color:#1f2328;}
header{background:#fff;border-bottom:1px solid #d8dce2;padding:16px 32px;display:flex;align-items:center;gap:12px;}
header h1{font-size:20px;margin:0;letter-spacing:-.2px;}
header .dot{color:#1a73e8;}
main{max-width:860px;margin:24px auto 60px;padding:0 20px;}
section{background:#fff;border:1px solid #d8dce2;border-radius:12px;margin-bottom:18px;overflow:hidden;}
section h2{font-size:15px;margin:0;padding:14px 18px;border-bottom:1px solid #eceef1;background:#fbfbfc;}
.row{display:flex;align-items:center;gap:14px;padding:14px 18px;border-bottom:1px solid #f0f2f4;}
.row:last-child{border-bottom:0;}
.row .grow{flex:1;min-width:0;}
.row .name{font-size:14px;font-weight:bold;}
.row .sub{font-size:12px;color:#5f6771;margin-top:2px;word-break:break-all;}
.row .badge{font-size:11px;border:1px solid #d8dce2;border-radius:9px;padding:1px 7px;color:#5f6771;}
button{font-family:inherit;font-size:12px;border:1px solid #c9ced6;background:#fff;color:#1f2328;border-radius:7px;padding:6px 11px;cursor:pointer;}
button:hover{background:#f1f3f6;}
button.danger{color:#b3261e;border-color:#e6c3c0;}
button.danger:hover{background:#fdf3f2;}
.toggle{display:flex;align-items:center;gap:8px;font-size:13px;color:#3c434c;}
.toggle input{width:16px;height:16px;}
.note{padding:12px 18px;font-size:12px;color:#5f6771;background:#fbfbfc;border-top:1px solid #eceef1;}
.empty{padding:16px 18px;font-size:13px;color:#5f6771;}
code{background:#f1f3f6;border-radius:4px;padding:1px 5px;font-size:12px;}
</style></head>
<body>
<header><h1>Veyra settings<span class="dot">.</span></h1></header>
<main>
<section>
<h2>Privacy and scripts</h2>
<div class="row"><div class="grow"><div class="name">JavaScript sandbox</div><div class="sub">Block the page's own scripts. Applies to the next page load.</div></div>
<label class="toggle"><input type="checkbox" id="blockScripts"> Block</label></div>
<div class="row"><div class="grow"><div class="name">User scripts</div><div class="sub">Run <code>*.user.js</code> files from the folder below. Applies to the next page load.</div></div>
<label class="toggle"><input type="checkbox" id="userScripts"> Run</label></div>
<div class="note">User-script folder: <code id="scriptsDir">user-scripts</code></div>
</section>
<section>
<h2>Extensions</h2>
<div id="extensions"><div class="empty">Loading…</div></div>
</section>
<section>
<h2>User scripts found</h2>
<div id="userScriptList"><div class="empty">Loading…</div></div>
</section>
</main>
<script>
(function () {
  var api = window.veyra;
  var state = {settings: {}, extensions: []};

  function el(tag, className, text) {
    var node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function renderSettings() {
    var s = state.settings || {};
    document.getElementById('blockScripts').checked = !!s.blockScripts;
    document.getElementById('userScripts').checked = !!s.userScripts;
    document.getElementById('scriptsDir').textContent = s.userScriptsDir || '';
  }

  function renderExtensions() {
    var box = document.getElementById('extensions');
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
        var label = el('label', 'toggle');
        var toggle = el('input');
        toggle.type = 'checkbox';
        toggle.checked = !!ext.enabled;
        toggle.addEventListener('change', function () {
          api.setExtensionEnabled(ext.id, toggle.checked);
          refreshExtensions();
        });
        label.appendChild(toggle);
        label.appendChild(el('span', '', 'On'));
        var remove = el('button', 'danger', 'Remove');
        remove.addEventListener('click', function () {
          if (!api.uninstallExtension(ext.id)) return;
          refreshExtensions();
        });
        row.appendChild(label);
        row.appendChild(remove);
        box.appendChild(row);
      })(list[i]);
    }
  }

  function renderUserScripts() {
    var box = document.getElementById('userScriptList');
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

  ['blockScripts', 'userScripts'].forEach(function (id) {
    document.getElementById(id).addEventListener('change', function (e) {
      var key = id === 'blockScripts' ? 'blockScripts' : 'userScripts';
      state.settings = api.setSetting(key, e.target.checked);
      renderSettings();
    });
  });

  refresh();
})();
</script>
</body></html>"#
        .to_string()
}
