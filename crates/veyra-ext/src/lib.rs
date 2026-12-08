//! Unpacked extension packages and the deliberately small manifest model needed
//! by the first extension milestone.
//!
//! This crate owns disk-facing policy only. It does not execute JavaScript or
//! know about pages; `veyra-engine` builds the runtime on top of these types.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use veyra_common::json::{self, Json};
use veyra_common::Url;

#[derive(Clone, Debug)]
pub struct Background {
    /// MV3 service worker or MV2 background page entry. The runtime decides
    /// whether it behaves as a page or as the cooperative event-loop emulation.
    pub service_worker: Option<String>,
    pub scripts: Vec<String>,
    pub module: bool,
}

#[derive(Clone, Debug)]
pub struct ContentScript {
    pub matches: Vec<String>,
    pub js: Vec<String>,
    pub css: Vec<String>,
    pub run_at: String,
}

#[derive(Clone, Debug)]
pub struct Action {
    pub default_popup: Option<String>,
    pub default_title: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Manifest {
    pub text: String,
    pub raw: Json,
    pub name: String,
    pub version: String,
    pub version_name: Option<String>,
    pub manifest_version: u32,
    pub background: Option<Background>,
    pub content_scripts: Vec<ContentScript>,
    pub permissions: Vec<String>,
    pub host_permissions: Vec<String>,
    pub action: Option<Action>,
    pub options_page: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ExtensionPackage {
    pub dir: PathBuf,
    pub manifest: Manifest,
    /// Synthetic unpacked ID for this milestone. CRX3 IDs replace this when the
    /// store installer lands.
    pub id: String,
}

#[derive(Debug)]
pub enum LoadError {
    Io(String),
    Manifest(String),
    Unsupported(String),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Io(s) | LoadError::Manifest(s) | LoadError::Unsupported(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for LoadError {}

impl ExtensionPackage {
    pub fn load_unpacked(dir: impl AsRef<Path>) -> Result<ExtensionPackage, LoadError> {
        let dir = dir
            .as_ref()
            .canonicalize()
            .map_err(|e| LoadError::Io(format!("extension directory {}: {e}", dir.as_ref().display())))?;
        let manifest_path = dir.join("manifest.json");
        let text = std::fs::read_to_string(&manifest_path)
            .map_err(|e| LoadError::Io(format!("{}: {e}", manifest_path.display())))?;
        let manifest = Manifest::parse(&text)?;
        for script in manifest.content_scripts.iter().flat_map(|c| c.js.iter()) {
            require_file(&dir, script)?;
        }
        if let Some(background) = &manifest.background {
            if let Some(worker) = &background.service_worker {
                require_file(&dir, worker)?;
            }
            for script in &background.scripts {
                require_file(&dir, script)?;
            }
        }
        if let Some(options) = &manifest.options_page {
            require_file(&dir, options)?;
        }
        let id = unpacked_id(&dir, &manifest.name);
        Ok(ExtensionPackage { dir, manifest, id })
    }

    pub fn read_script(&self, path: &str) -> Result<String, LoadError> {
        let path = self.dir.join(path.trim_start_matches('/'));
        std::fs::read_to_string(&path).map_err(|e| LoadError::Io(format!("{}: {e}", path.display())))
    }

    pub fn background_scripts(&self) -> Vec<(String, String)> {
        let Some(background) = &self.manifest.background else { return Vec::new() };
        let mut paths = Vec::new();
        if let Some(worker) = &background.service_worker {
            paths.push(worker.clone());
        }
        paths.extend(background.scripts.iter().cloned());
        paths
            .into_iter()
            .filter_map(|path| self.read_script(&path).ok().map(|source| (path, source)))
            .collect()
    }
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Manifest, LoadError> {
        let raw = json::parse(text).map_err(|e| LoadError::Manifest(format!("manifest.json: {e}")))?;
        if !matches!(raw, Json::Obj(_)) {
            return Err(LoadError::Manifest("manifest.json must be an object".into()));
        }
        let manifest_version = raw
            .get("manifest_version")
            .and_then(Json::as_f64)
            .ok_or_else(|| LoadError::Manifest("manifest_version is required".into()))? as u32;
        if manifest_version == 1 {
            // Chrome dropped MV1. Parse it just far enough to report the truth
            // instead of running a half-supported extension.
            return Err(LoadError::Unsupported(
                "Manifest V1 is unsupported (Chrome removed it); no extension code was run".into(),
            ));
        }
        if manifest_version != 2 && manifest_version != 3 {
            return Err(LoadError::Unsupported(format!(
                "unsupported manifest_version {manifest_version}"
            )));
        }
        validate_extension_csp(&raw)?;
        let name = string_field(&raw, "name")?;
        let version = string_field(&raw, "version")?;
        let version_name = raw.get("version_name").and_then(Json::as_str).map(str::to_string);

        let background = match raw.get("background") {
            Some(bg @ Json::Obj(_)) => {
                let service_worker = bg.get("service_worker").and_then(Json::as_str).map(str::to_string);
                let scripts = match bg.get("scripts") {
                    Some(Json::Arr(items)) => items
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect(),
                    _ => Vec::new(),
                };
                if service_worker.is_none() && scripts.is_empty() {
                    None
                } else {
                    Some(Background {
                        service_worker,
                        scripts,
                        module: bg.get("type").and_then(Json::as_str) == Some("module"),
                    })
                }
            }
            _ => None,
        };

        let content_scripts = match raw.get("content_scripts") {
            Some(Json::Arr(items)) => {
                let mut out = Vec::new();
                for item in items {
                    let matches = strings(item.get("matches"));
                    if matches.is_empty() {
                        return Err(LoadError::Manifest("content_scripts entry has no matches".into()));
                    }
                    out.push(ContentScript {
                        matches,
                        js: strings(item.get("js")),
                        css: strings(item.get("css")),
                        run_at: item
                            .get("run_at")
                            .and_then(Json::as_str)
                            .unwrap_or("document_idle")
                            .to_string(),
                    });
                }
                out
            }
            _ => Vec::new(),
        };

        let permissions = strings(raw.get("permissions"));
        let host_permissions = strings(raw.get("host_permissions"));
        let action_obj = raw.get("action").or_else(|| raw.get("browser_action"));
        let action = action_obj.map(|a| Action {
            default_popup: a.get("default_popup").and_then(Json::as_str).map(str::to_string),
            default_title: a.get("default_title").and_then(Json::as_str).map(str::to_string),
        });
        let options_page = raw
            .get("options_page")
            .and_then(Json::as_str)
            .map(str::to_string)
            .or_else(|| {
                raw.get("options_ui")
                    .and_then(|o| o.get("page"))
                    .and_then(Json::as_str)
                    .map(str::to_string)
            });

        Ok(Manifest {
            text: text.to_string(),
            raw,
            name,
            version,
            version_name,
            manifest_version,
            background,
            content_scripts,
            permissions,
            host_permissions,
            action,
            options_page,
        })
    }

    pub fn content_scripts_for(&self, url: &str) -> Vec<&ContentScript> {
        self.content_scripts
            .iter()
            .filter(|script| script.matches.iter().any(|pattern| match_pattern(pattern, url)))
            .collect()
    }

    pub fn has_host_permission(&self, url: &str) -> bool {
        self.host_permissions
            .iter()
            .chain(self.permissions.iter().filter(|p| p.contains("://") || p.starts_with("<all_urls>")))
            .any(|pattern| match_pattern(pattern, url))
    }
}

fn validate_extension_csp(raw: &Json) -> Result<(), LoadError> {
    let Some(csp) = raw.get("content_security_policy") else { return Ok(()) };
    let policy = csp
        .get("extension_pages")
        .and_then(Json::as_str)
        .or_else(|| csp.as_str());
    let Some(policy) = policy else { return Ok(()) };
    let lower = policy.to_ascii_lowercase();
    if lower.contains("unsafe-eval") || lower.contains("unsafe-inline") {
        return Err(LoadError::Unsupported(
            "extension CSP allows unsafe-eval/unsafe-inline; extension code must not use dynamic or inline code"
                .into(),
        ));
    }
    if let Some(script_src) = lower.split("script-src").nth(1) {
        let script_src = script_src.split(';').next().unwrap_or("");
        if script_src.contains("http://") || script_src.contains("https://") {
            return Err(LoadError::Unsupported(
                "extension CSP allows remote script sources; extension code is package-local only".into(),
            ));
        }
    }
    Ok(())
}

fn string_field(raw: &Json, key: &str) -> Result<String, LoadError> {
    raw.get(key)
        .and_then(Json::as_str)
        .map(str::to_string)
        .ok_or_else(|| LoadError::Manifest(format!("{key} is required and must be a string")))
}

fn strings(value: Option<&Json>) -> Vec<String> {
    value
        .and_then(Json::as_array)
        .map(|items| items.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

fn require_file(dir: &Path, path: &str) -> Result<(), LoadError> {
    let relative = path.trim_start_matches('/');
    let full = dir.join(relative);
    if !full.is_file() {
        return Err(LoadError::Manifest(format!("declared file is missing: {path}")));
    }
    Ok(())
}

fn unpacked_id(dir: &Path, name: &str) -> String {
    let mut first = DefaultHasher::new();
    dir.hash(&mut first);
    name.hash(&mut first);
    let mut second = DefaultHasher::new();
    0x9e37_79b9_7f4a_7c15u64.hash(&mut second);
    dir.hash(&mut second);
    format!("{:016x}{:016x}", first.finish(), second.finish())
}

/// Match a Chrome match pattern against an absolute URL. This intentionally
/// supports the forms the first milestone needs rather than claiming the full
/// pattern grammar.
pub fn match_pattern(pattern: &str, url: &str) -> bool {
    if pattern == "<all_urls>" {
        return matches!(
            Url::parse(url).map(|u| u.scheme),
            Some(s) if matches!(s.as_str(), "http" | "https" | "file")
        );
    }
    let Some(url) = Url::parse(url) else { return false };
    let Some(rest) = pattern.split_once("://").map(|(scheme, rest)| (scheme, rest)) else {
        return false;
    };
    let scheme = rest.0;
    if scheme != "*" && scheme != "*" && !scheme.eq_ignore_ascii_case(&url.scheme) {
        return false;
    }
    let (host, path) = rest.1.split_once('/').unwrap_or((rest.1, ""));
    let host = host.trim_end_matches('/');
    if !host.is_empty() && host != "*" {
        if let Some(suffix) = host.strip_prefix("*.") {
            if !url.host.eq_ignore_ascii_case(suffix) && !url.host.ends_with(&format!(".{suffix}")) {
                return false;
            }
        } else if !url.host.eq_ignore_ascii_case(host) {
            return false;
        }
    }
    let path_pattern = format!("/{path}");
    glob_match(&path_pattern, &url.path)
}

fn glob_match(pattern: &str, text: &str) -> bool {
    fn go(pattern: &[char], text: &[char], pi: usize, ti: usize) -> bool {
        if pi == pattern.len() {
            return ti == text.len();
        }
        match pattern[pi] {
            '*' => {
                go(pattern, text, pi + 1, ti)
                    || (ti < text.len() && go(pattern, text, pi, ti + 1))
            }
            '?' => ti < text.len() && go(pattern, text, pi + 1, ti + 1),
            c => ti < text.len() && c == text[ti] && go(pattern, text, pi + 1, ti + 1),
        }
    }
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    go(&pattern, &text, 0, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_mv1_without_loading_it() {
        let err = Manifest::parse(r#"{"manifest_version":1,"name":"old","version":"1"}"#).unwrap_err();
        assert!(err.to_string().contains("Manifest V1 is unsupported"));
    }

    #[test]
    fn pattern_matching_covers_the_documented_subset() {
        assert!(match_pattern("<all_urls>", "https://example.com/a"));
        assert!(match_pattern("<all_urls>", "file:///tmp/a.html"));
        assert!(match_pattern("https://*/*", "https://example.com/a"));
        assert!(match_pattern("*://*/*", "http://example.com/a"));
        assert!(match_pattern("https://*.example.com/*", "https://a.example.com/a"));
        assert!(!match_pattern("https://example.com/*", "https://other.example/a"));
        assert!(!match_pattern("https://example.com/a*", "https://example.com/b"));
    }

    #[test]
    fn storage_round_trips_and_persists() {
        let dir = std::env::temp_dir().join(format!("veyra-ext-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut s = ExtensionStorage::new(Some(dir.clone()), "abc");
        s.set("count", Json::Num(3.0));
        assert_eq!(s.get("count"), Some(&Json::Num(3.0)));
        let s2 = ExtensionStorage::new(Some(dir.clone()), "abc");
        assert_eq!(s2.get("count"), Some(&Json::Num(3.0)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[derive(Clone, Debug)]
pub struct ExtensionStorage {
    path: Option<PathBuf>,
    values: Vec<(String, Json)>,
}

impl ExtensionStorage {
    pub fn new(root: Option<PathBuf>, id: &str) -> ExtensionStorage {
        let path = root.map(|root| root.join("extension-storage").join(format!("{id}.json")));
        let mut storage = ExtensionStorage { path, values: Vec::new() };
        storage.reload();
        storage
    }

    fn reload(&mut self) {
        let Some(path) = &self.path else { return };
        let Ok(text) = std::fs::read_to_string(path) else { return };
        let Ok(Json::Obj(entries)) = json::parse(&text) else { return };
        self.values = entries;
    }

    pub fn get(&self, key: &str) -> Option<&Json> {
        self.values.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn set(&mut self, key: &str, value: Json) {
        if let Some(entry) = self.values.iter_mut().find(|(k, _)| k == key) {
            entry.1 = value;
        } else {
            self.values.push((key.to_string(), value));
        }
        self.save();
    }

    pub fn remove(&mut self, key: &str) {
        self.values.retain(|(k, _)| k != key);
        self.save();
    }

    pub fn clear(&mut self) {
        self.values.clear();
        self.save();
    }

    pub fn as_object(&self) -> Json {
        Json::Obj(self.values.clone())
    }

    fn save(&self) {
        let Some(path) = &self.path else { return };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, self.as_object().stringify_pretty()).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}
