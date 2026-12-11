//! Unpacked extension packages and the manifest model shared by the browser
//! and the extension runtime.
//!
//! This crate owns disk-facing policy only. It does not execute JavaScript or
//! know about pages; `veyra-engine` builds the runtime on top of these types.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use veyra_common::json::{self, Json};
use veyra_common::Url;

pub mod crx;
pub mod fixture;
pub mod store;
pub mod xpi;
pub mod zip;

pub use crx::{
    chrome_id, install_crx, install_crx_replacing, parse_and_verify, CrxInspection, CrxInstall,
};
pub use store::{parse_update_manifest, webstore_crx_url, webstore_update_url, UpdateCheck};
pub use xpi::{amo_xpi_url, install_xpi, XpiInstall, XpiSignature, XpiSignatureStatus};

pub const MV1_UNSUPPORTED: &str =
    "Manifest V1 is unsupported (Chrome removed it); no extension code was run";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BackgroundKind {
    ServiceWorker,
    Page,
    Scripts,
}

#[derive(Clone, Debug)]
pub struct Background {
    pub kind: BackgroundKind,
    pub service_worker: Option<String>,
    pub scripts: Vec<String>,
    pub page: Option<String>,
    pub persistent: bool,
    pub module: bool,
}

#[derive(Clone, Debug)]
pub struct ContentScript {
    pub matches: Vec<String>,
    pub exclude_matches: Vec<String>,
    pub js: Vec<String>,
    pub css: Vec<String>,
    pub run_at: String,
    pub all_frames: bool,
}

#[derive(Clone, Debug, Default)]
pub struct WebAccessibleResource {
    pub resources: Vec<String>,
    pub matches: Vec<String>,
    pub extension_ids: Vec<String>,
    pub use_dynamic_url: bool,
}

#[derive(Clone, Debug)]
pub struct Action {
    pub default_popup: Option<String>,
    pub default_title: Option<String>,
    pub default_icon: Option<Json>,
}

#[derive(Clone, Debug)]
pub struct OptionsUi {
    pub page: String,
    pub open_in_tab: bool,
}

#[derive(Clone, Debug)]
pub struct Command {
    pub name: String,
    pub description: Option<String>,
    pub suggested_key: Option<Json>,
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
    pub optional_permissions: Vec<String>,
    pub host_permissions: Vec<String>,
    pub web_accessible_resources: Vec<WebAccessibleResource>,
    pub content_security_policy: Option<String>,
    pub action: Option<Action>,
    pub browser_action: Option<Action>,
    pub page_action: Option<Action>,
    pub options_ui: Option<OptionsUi>,
    pub options_page: Option<String>,
    pub icons: Option<Json>,
    pub commands: Vec<Command>,
    /// Optional base64 SPKI public key from MV2/MV3 packages.
    pub key: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ExtensionPackage {
    pub dir: PathBuf,
    pub manifest: Manifest,
    /// Deterministic ID for an unpacked directory, or the Chrome-derived ID
    /// when a CRX3 package supplied one.
    pub id: String,
}

#[derive(Debug)]
pub enum LoadError {
    Io(String),
    Manifest(String),
    Unsupported(String),
    /// A CRX/ZIP package failed its integrity, identity or path checks.
    Package(String),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Io(s)
            | LoadError::Manifest(s)
            | LoadError::Unsupported(s)
            | LoadError::Package(s) => f.write_str(s),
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
        let id = unpacked_id(&dir, "");
        Self::load_unpacked_inner(dir, id)
    }

    /// Load a directory with an externally derived ID (the CRX3 key ID).
    pub fn load_unpacked_with_id(
        dir: impl AsRef<Path>,
        id: impl Into<String>,
    ) -> Result<ExtensionPackage, LoadError> {
        let dir = dir
            .as_ref()
            .canonicalize()
            .map_err(|e| LoadError::Io(format!("extension directory {}: {e}", dir.as_ref().display())))?;
        Self::load_unpacked_inner(dir, id.into())
    }

    fn load_unpacked_inner(dir: PathBuf, id: String) -> Result<ExtensionPackage, LoadError> {
        let manifest_path = dir.join("manifest.json");
        let text = std::fs::read_to_string(&manifest_path)
            .map_err(|e| LoadError::Io(format!("{}: {e}", manifest_path.display())))?;
        let manifest = Manifest::parse(&text)?;
        let id = if id.is_empty() { unpacked_id(&dir, &manifest.name) } else { id };
        for script in manifest.content_scripts.iter().flat_map(|c| c.js.iter()) {
            require_file(&dir, script)?;
        }
        for script in manifest.content_scripts.iter().flat_map(|c| c.css.iter()) {
            require_file(&dir, script)?;
        }
        if let Some(background) = &manifest.background {
            if let Some(worker) = &background.service_worker {
                require_file(&dir, worker)?;
            }
            if let Some(page) = &background.page {
                require_file(&dir, page)?;
                for script in background_page_scripts(&dir, page)? {
                    require_file(&dir, &script)?;
                }
            }
            for script in &background.scripts {
                require_file(&dir, script)?;
            }
        }
        if let Some(options) = &manifest.options_page {
            require_file(&dir, options)?;
        }
        if let Some(options) = &manifest.options_ui {
            require_file(&dir, &options.page)?;
        }
        Ok(ExtensionPackage { dir, manifest, id })
    }

    pub fn read_script(&self, path: &str) -> Result<String, LoadError> {
        let path = self.dir.join(path.trim_start_matches('/'));
        std::fs::read_to_string(&path).map_err(|e| LoadError::Io(format!("{}: {e}", path.display())))
    }

    /// Every background entry script in evaluation order. A background page is
    /// represented by its external `<script src>` files; inline scripts are
    /// rejected by manifest loading because extension contexts forbid them.
    pub fn background_script_paths(&self) -> Result<Vec<String>, LoadError> {
        let Some(background) = &self.manifest.background else { return Ok(Vec::new()) };
        let mut paths = Vec::new();
        if let Some(worker) = &background.service_worker {
            paths.push(worker.clone());
        }
        if let Some(page) = &background.page {
            paths.extend(background_page_scripts(&self.dir, page)?);
        }
        paths.extend(background.scripts.iter().cloned());
        Ok(paths)
    }

    pub fn background_scripts(&self) -> Vec<(String, String)> {
        let Ok(paths) = self.background_script_paths() else { return Vec::new() };
        paths
            .into_iter()
            .filter_map(|path| self.read_script(&path).ok().map(|source| (path, source)))
            .collect()
    }

    pub fn has_host_permission(&self, url: &str) -> bool {
        self.manifest
            .host_permissions
            .iter()
            .chain(self.manifest.permissions.iter().filter(|p| p.contains("://") || p.starts_with("<all_urls>")))
            .any(|pattern| match_pattern(pattern, url))
    }
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Manifest, LoadError> {
        let raw = json::parse(text).map_err(|e| LoadError::Manifest(format!("manifest.json: {e}")))?;
        if !matches!(raw, Json::Obj(_)) {
            return Err(LoadError::Manifest("manifest.json must be an object".into()));
        }
        let manifest_version_raw = raw
            .get("manifest_version")
            .and_then(Json::as_f64)
            .ok_or_else(|| LoadError::Manifest("manifest_version is required".into()))?;
        if !manifest_version_raw.is_finite() || manifest_version_raw.fract() != 0.0 {
            return Err(LoadError::Manifest(
                "manifest_version must be an integer".into(),
            ));
        }
        let manifest_version = manifest_version_raw as u32;
        if manifest_version == 1 {
            return Err(LoadError::Unsupported(MV1_UNSUPPORTED.into()));
        }
        if manifest_version != 2 && manifest_version != 3 {
            return Err(LoadError::Unsupported(format!(
                "unsupported manifest_version {manifest_version}"
            )));
        }
        let name = string_field(&raw, "name")?;
        if name.trim().is_empty() {
            return Err(LoadError::Manifest("name must not be empty".into()));
        }
        let version = string_field(&raw, "version")?;
        if version.trim().is_empty() {
            return Err(LoadError::Manifest("version must not be empty".into()));
        }
        if !valid_version(&version) {
            return Err(LoadError::Manifest(format!(
                "version must be 1-4 dot-separated integers: {version}"
            )));
        }
        let version_name = raw.get("version_name").and_then(Json::as_str).map(str::to_string);

        let background = parse_background(&raw, manifest_version)?;
        let content_scripts = parse_content_scripts(&raw)?;
        let permissions = string_array(raw.get("permissions"), "permissions")?;
        let optional_permissions = string_array(raw.get("optional_permissions"), "optional_permissions")?;
        let host_permissions = string_array(raw.get("host_permissions"), "host_permissions")?;
        for pattern in host_permissions.iter().chain(permissions.iter().filter(|p| p.contains("://") || p.starts_with("<all_urls>"))) {
            validate_match_pattern(pattern, "host permission")?;
        }
        if manifest_version == 3
            && permissions
                .iter()
                .any(|p| p.contains("://") || p.starts_with("<all_urls>"))
        {
            return Err(LoadError::Manifest(
                "MV3 host patterns belong in host_permissions, not permissions".into(),
            ));
        }
        for pattern in optional_permissions
            .iter()
            .filter(|p| p.contains("://") || p.starts_with("<all_urls>"))
        {
            validate_match_pattern(pattern, "optional host permission")?;
        }

        let web_accessible_resources = parse_war(&raw, manifest_version)?;
        let content_security_policy = parse_csp(&raw)?;
        let action = parse_action(raw.get("action"))?;
        let browser_action = parse_action(raw.get("browser_action"))?;
        let page_action = parse_action(raw.get("page_action"))?;
        if manifest_version == 3 && (browser_action.is_some() || page_action.is_some()) {
            return Err(LoadError::Manifest(
                "MV3 must use action, not browser_action/page_action".into(),
            ));
        }
        if manifest_version == 2 && action.is_some() {
            return Err(LoadError::Manifest(
                "MV2 must use browser_action/page_action, not action".into(),
            ));
        }

        let options_page = raw.get("options_page").and_then(Json::as_str).map(str::to_string);
        let options_ui = match raw.get("options_ui") {
            Some(o @ Json::Obj(_)) => {
                let page = o
                    .get("page")
                    .and_then(Json::as_str)
                    .ok_or_else(|| LoadError::Manifest("options_ui.page is required".into()))?;
                Some(OptionsUi {
                    page: page.to_string(),
                    open_in_tab: o.get("open_in_tab").and_then(Json::as_bool).unwrap_or(false),
                })
            }
            Some(_) => return Err(LoadError::Manifest("options_ui must be an object".into())),
            None => None,
        };

        let icons = match raw.get("icons") {
            Some(icons @ Json::Obj(_)) => {
                for (size, path) in icons.as_object_entries().unwrap_or(&[]) {
                    if size.parse::<u32>().is_err() {
                        return Err(LoadError::Manifest(format!(
                            "icons key is not a pixel size: {size}"
                        )));
                    }
                    let path = path.as_str().ok_or_else(|| {
                        LoadError::Manifest("icons values must be strings".into())
                    })?;
                    validate_package_path(path, "icons")?;
                }
                Some(icons.clone())
            }
            Some(_) => return Err(LoadError::Manifest("icons must be an object".into())),
            None => None,
        };

        let commands = parse_commands(raw.get("commands"))?;
        let key = raw.get("key").and_then(Json::as_str).map(str::to_string);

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
            optional_permissions,
            host_permissions,
            web_accessible_resources,
            content_security_policy,
            action,
            browser_action,
            page_action,
            options_ui,
            options_page,
            icons,
            commands,
            key,
        })
    }

    pub fn content_scripts_for(&self, url: &str) -> Vec<&ContentScript> {
        self.content_scripts
            .iter()
            .filter(|script| {
                script.matches.iter().any(|pattern| match_pattern(pattern, url))
                    && !script.exclude_matches.iter().any(|pattern| match_pattern(pattern, url))
            })
            .collect()
    }

    /// Whether a page at `page_url` may read the package path `path`.
    ///
    /// A path is readable only when an entry lists it and, when the entry has
    /// `matches`, the page URL matches one of them (MV3 requires at least
    /// one). An extension's own pages are handled by the caller.
    pub fn allows_resource(&self, page_url: &str, path: &str) -> bool {
        let path = path.trim_start_matches('/');
        self.web_accessible_resources.iter().any(|entry| {
            let listed = entry
                .resources
                .iter()
                .any(|p| resource_pattern_matches(p, path));
            listed
                && (entry.matches.is_empty()
                    || entry.matches.iter().any(|m| match_pattern(m, page_url)))
        })
    }

    pub fn declared_key(&self) -> Option<&str> {
        self.key.as_deref()
    }
}

fn parse_background(raw: &Json, manifest_version: u32) -> Result<Option<Background>, LoadError> {
    let Some(bg @ Json::Obj(_)) = raw.get("background") else {
        if raw.get("background").is_some() {
            return Err(LoadError::Manifest("background must be an object".into()));
        }
        return Ok(None);
    };
    let service_worker = optional_string_field(bg, "service_worker", "background.service_worker")?;
    let page = optional_string_field(bg, "page", "background.page")?;
    let scripts = string_array(bg.get("scripts"), "background.scripts")?;
    for path in service_worker.iter().chain(page.iter()).chain(scripts.iter()) {
        validate_package_path(path, "background script")?;
    }
    let module = match bg.get("type") {
        None => false,
        Some(Json::Str(kind)) if kind == "module" => true,
        Some(Json::Str(kind)) => {
            return Err(LoadError::Manifest(format!(
                "unsupported background.type {kind}"
            )))
        }
        Some(_) => return Err(LoadError::Manifest("background.type must be a string".into())),
    };
    let persistent = match bg.get("persistent") {
        None => manifest_version == 2,
        Some(Json::Bool(value)) => *value,
        Some(_) => return Err(LoadError::Manifest("background.persistent must be a boolean".into())),
    };
    if manifest_version == 3 {
        if page.is_some() || !scripts.is_empty() {
            return Err(LoadError::Manifest(
                "MV3 background supports service_worker, not scripts/page".into(),
            ));
        }
        if service_worker.is_none() {
            return Ok(None);
        }
        if persistent {
            return Err(LoadError::Manifest(
                "MV3 service workers cannot be persistent".into(),
            ));
        }
        return Ok(Some(Background {
            kind: BackgroundKind::ServiceWorker,
            service_worker,
            scripts,
            page,
            persistent: false,
            module,
        }));
    }
    if service_worker.is_some() {
        return Err(LoadError::Manifest(
            "MV2 background cannot declare service_worker".into(),
        ));
    }
    if page.is_some() && !scripts.is_empty() {
        return Err(LoadError::Manifest(
            "MV2 background cannot declare both page and scripts".into(),
        ));
    }
    if page.is_some() {
        return Ok(Some(Background {
            kind: BackgroundKind::Page,
            service_worker: None,
            scripts,
            page,
            persistent,
            module: false,
        }));
    }
    if scripts.is_empty() {
        return Ok(None);
    }
    Ok(Some(Background {
        kind: BackgroundKind::Scripts,
        service_worker: None,
        scripts,
        page: None,
        persistent,
        module: false,
    }))
}

fn parse_content_scripts(raw: &Json) -> Result<Vec<ContentScript>, LoadError> {
    let Some(Json::Arr(items)) = raw.get("content_scripts") else {
        if raw.get("content_scripts").is_some() {
            return Err(LoadError::Manifest("content_scripts must be an array".into()));
        }
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for item in items {
        if !matches!(item, Json::Obj(_)) {
            return Err(LoadError::Manifest("content_scripts entries must be objects".into()));
        }
        let matches = string_array(item.get("matches"), "content_scripts.matches")?;
        if matches.is_empty() {
            return Err(LoadError::Manifest("content_scripts entry has no matches".into()));
        }
        for pattern in &matches {
            validate_match_pattern(pattern, "content_scripts.matches")?;
        }
        let exclude_matches = string_array(item.get("exclude_matches"), "content_scripts.exclude_matches")?;
        for pattern in &exclude_matches {
            validate_match_pattern(pattern, "content_scripts.exclude_matches")?;
        }
        let js = string_array(item.get("js"), "content_scripts.js")?;
        let css = string_array(item.get("css"), "content_scripts.css")?;
        if js.is_empty() && css.is_empty() {
            return Err(LoadError::Manifest(
                "content_scripts entry must declare js or css".into(),
            ));
        }
        let run_at = match item.get("run_at") {
            None => "document_idle".to_string(),
            Some(Json::Str(value)) => value.to_string(),
            Some(_) => {
                return Err(LoadError::Manifest(
                    "content_scripts.run_at must be a string".into(),
                ))
            }
        };
        if !matches!(run_at.as_str(), "document_start" | "document_end" | "document_idle") {
            return Err(LoadError::Manifest(format!("unsupported content_scripts.run_at {run_at}")));
        }
        out.push(ContentScript {
            matches,
            exclude_matches,
            js,
            css,
            run_at,
            all_frames: match item.get("all_frames") {
                None => false,
                Some(Json::Bool(value)) => *value,
                Some(_) => {
                    return Err(LoadError::Manifest(
                        "content_scripts.all_frames must be a boolean".into(),
                    ))
                }
            },
        });
    }
    Ok(out)
}

fn parse_war(raw: &Json, manifest_version: u32) -> Result<Vec<WebAccessibleResource>, LoadError> {
    let Some(value) = raw.get("web_accessible_resources") else { return Ok(Vec::new()) };
    let Json::Arr(items) = value else {
        return Err(LoadError::Manifest("web_accessible_resources must be an array".into()));
    };
    let mut out = Vec::new();
    for item in items {
        match item {
            Json::Str(resource) => {
                validate_package_path(resource, "web_accessible_resources")?;
                out.push(WebAccessibleResource {
                    resources: vec![resource.clone()],
                    ..Default::default()
                });
            }
            obj @ Json::Obj(_) => {
                let resources = string_array(obj.get("resources"), "web_accessible_resources.resources")?;
                if resources.is_empty() {
                    return Err(LoadError::Manifest(
                        "MV3 web_accessible_resources entry has no resources".into(),
                    ));
                }
                for resource in &resources {
                    validate_package_path(resource, "web_accessible_resources.resources")?;
                }
                let matches = string_array(obj.get("matches"), "web_accessible_resources.matches")?;
                if manifest_version == 3 && matches.is_empty() {
                    return Err(LoadError::Manifest(
                        "MV3 web_accessible_resources entry has no matches".into(),
                    ));
                }
                for pattern in &matches {
                    validate_match_pattern(pattern, "web_accessible_resources.matches")?;
                }
                out.push(WebAccessibleResource {
                    resources,
                    matches,
                    extension_ids: string_array(obj.get("extension_ids"), "web_accessible_resources.extension_ids")?,
                    use_dynamic_url: match obj.get("use_dynamic_url") {
                        None => false,
                        Some(Json::Bool(value)) => *value,
                        Some(_) => {
                            return Err(LoadError::Manifest(
                                "use_dynamic_url must be a boolean".into(),
                            ))
                        }
                    },
                });
            }
            _ => return Err(LoadError::Manifest("web_accessible_resources entries must be strings or objects".into())),
        }
    }
    Ok(out)
}

fn parse_csp(raw: &Json) -> Result<Option<String>, LoadError> {
    let Some(csp) = raw.get("content_security_policy") else { return Ok(None) };
    let policy = match csp {
        Json::Str(policy) => policy,
        obj @ Json::Obj(_) => obj
            .get("extension_pages")
            .and_then(Json::as_str)
            .ok_or_else(|| LoadError::Manifest("content_security_policy.extension_pages is required".into()))?,
        _ => return Err(LoadError::Manifest("content_security_policy must be a string or object".into())),
    };
    let lower = policy.to_ascii_lowercase();
    if lower.contains("unsafe-eval") || lower.contains("unsafe-inline") {
        return Err(LoadError::Unsupported(
            "extension CSP allows unsafe-eval/unsafe-inline; extension code must not use dynamic or inline code".into(),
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
    Ok(Some(policy.to_string()))
}

fn parse_action(value: Option<&Json>) -> Result<Option<Action>, LoadError> {
    let Some(value) = value else { return Ok(None) };
    let Json::Obj(_) = value else {
        return Err(LoadError::Manifest("action must be an object".into()));
    };
    let default_popup = optional_string_field(value, "default_popup", "action.default_popup")?;
    if let Some(popup) = &default_popup {
        validate_package_path(popup, "action.default_popup")?;
    }
    Ok(Some(Action {
        default_popup,
        default_title: optional_string_field(value, "default_title", "action.default_title")?,
        default_icon: value.get("default_icon").cloned(),
    }))
}

fn parse_commands(value: Option<&Json>) -> Result<Vec<Command>, LoadError> {
    let Some(value) = value else { return Ok(Vec::new()) };
    let Json::Obj(_) = value else {
        return Err(LoadError::Manifest("commands must be an object".into()));
    };
    let mut out = Vec::new();
    for (name, spec) in value.as_object_entries().unwrap_or(&[]) {
        if !matches!(spec, Json::Obj(_)) {
            return Err(LoadError::Manifest(format!("commands.{name} must be an object")));
        }
        out.push(Command {
            name: name.clone(),
            description: spec.get("description").and_then(Json::as_str).map(str::to_string),
            suggested_key: spec.get("suggested_key").cloned(),
        });
    }
    Ok(out)
}

fn optional_string_field(raw: &Json, key: &str, field: &str) -> Result<Option<String>, LoadError> {
    match raw.get(key) {
        None => Ok(None),
        Some(Json::Str(value)) => Ok(Some(value.to_string())),
        Some(_) => Err(LoadError::Manifest(format!("{field} must be a string"))),
    }
}

fn valid_version(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    (1..=4).contains(&parts.len())
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.chars().all(|c| c.is_ascii_digit())
                && (part.len() == 1 || !part.starts_with('0'))
        })
}

fn string_array(value: Option<&Json>, field: &str) -> Result<Vec<String>, LoadError> {
    let Some(value) = value else { return Ok(Vec::new()) };
    let Json::Arr(items) = value else {
        return Err(LoadError::Manifest(format!("{field} must be an array")));
    };
    let mut out = Vec::new();
    for item in items {
        out.push(
            item.as_str()
                .ok_or_else(|| LoadError::Manifest(format!("{field} entries must be strings")))?
                .to_string(),
        );
    }
    Ok(out)
}

fn string_field(raw: &Json, key: &str) -> Result<String, LoadError> {
    raw.get(key)
        .and_then(Json::as_str)
        .map(str::to_string)
        .ok_or_else(|| LoadError::Manifest(format!("{key} is required and must be a string")))
}

fn require_file(dir: &Path, path: &str) -> Result<(), LoadError> {
    validate_package_path(path, "declared file")?;
    let full = dir.join(path.trim_start_matches('/'));
    if !full.is_file() {
        return Err(LoadError::Manifest(format!("declared file is missing: {path}")));
    }
    Ok(())
}

fn validate_package_path(path: &str, field: &str) -> Result<(), LoadError> {
    // Chrome accepts a root-relative path such as `/js/background.js` in a
    // manifest (uBlock Origin Lite ships one), so one leading slash is fine;
    // protocol-relative and traversal paths still are not.
    if path.is_empty()
        || path.starts_with("//")
        || path.contains("://")
        || path.split('/').any(|part| part == ".." || part == ".")
        || path.contains('\\')
    {
        return Err(LoadError::Manifest(format!("{field} has an unsafe path: {path}")));
    }
    Ok(())
}

/// A syntax check for the match patterns the loader accepts. This is stricter
/// than Chrome only for exotic schemes and is deliberately reported as a
/// manifest error rather than silently matching nothing.
pub fn validate_match_pattern(pattern: &str, field: &str) -> Result<(), LoadError> {
    if pattern == "<all_urls>" {
        return Ok(());
    }
    let Some((scheme, rest)) = pattern.split_once("://") else {
        return Err(LoadError::Manifest(format!("{field}: invalid match pattern {pattern}")));
    };
    if !matches!(scheme, "*" | "http" | "https" | "file" | "ftp") {
        return Err(LoadError::Manifest(format!("{field}: unsupported scheme in {pattern}")));
    }
    if !rest.contains('/') {
        return Err(LoadError::Manifest(format!("{field}: match pattern has no path: {pattern}")));
    }
    Ok(())
}

fn background_page_scripts(dir: &Path, page: &str) -> Result<Vec<String>, LoadError> {
    let full = dir.join(page.trim_start_matches('/'));
    let html = std::fs::read_to_string(&full)
        .map_err(|e| LoadError::Io(format!("{}: {e}", full.display())))?;
    let lower = html.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("<script") {
        let start = pos + rel;
        let Some(end_rel) = lower[start..].find('>') else {
            return Err(LoadError::Manifest("unterminated <script> in background page".into()));
        };
        let end = start + end_rel;
        let tag = &html[start + 7..end];
        let Some(close_rel) = lower[end..].find("</script") else {
            return Err(LoadError::Manifest("unterminated <script> in background page".into()));
        };
        let body_end = end + close_rel;
        let body = html[end + 1..body_end].trim();
        let attrs = tag.to_ascii_lowercase();
        if let Some(src_at) = attrs.find("src=") {
            let src = tag[src_at + 4..].trim();
            let src = src
                .strip_prefix('"')
                .and_then(|s| s.split('"').next())
                .or_else(|| src.strip_prefix('\'').and_then(|s| s.split('\'').next()))
                .unwrap_or(src)
                .trim();
            if src.is_empty() || src.starts_with("http://") || src.starts_with("https://") || src.starts_with("javascript:") {
                return Err(LoadError::Manifest("background page script must be package-local".into()));
            }
            validate_package_path(src, "background page script")?;
            out.push(src.to_string());
        } else if !body.is_empty() {
            return Err(LoadError::Unsupported(
                "inline script in a background page is rejected by extension CSP; use <script src>".into(),
            ));
        }
        pos = body_end + 8;
    }
    Ok(out)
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
/// Whether a `web_accessible_resources` glob (`img/*`, `*.png`, a plain path)
/// covers a package path. Leading `/` is ignored on both sides.
pub fn resource_pattern_matches(pattern: &str, path: &str) -> bool {
    glob_match(pattern.trim_start_matches('/'), path.trim_start_matches('/'))
}

pub fn match_pattern(pattern: &str, url: &str) -> bool {
    if pattern == "<all_urls>" {
        return matches!(
            Url::parse(url).map(|u| u.scheme),
            Some(s) if matches!(s.as_str(), "http" | "https" | "file" | "ftp")
        );
    }
    let Some(url) = Url::parse(url) else { return false };
    let Some((scheme, rest)) = pattern.split_once("://") else { return false };
    if scheme != "*" && !scheme.eq_ignore_ascii_case(&url.scheme) {
        return false;
    }
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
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
    glob_match(&format!("/{path}"), &url.path)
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
    fn parses_mv2_page_background_and_war_list() {
        let m = Manifest::parse(
            r#"{
              "manifest_version":2,"name":"mv2","version":"1",
              "background":{"page":"bg.html","persistent":false},
              "content_scripts":[{"matches":["https://example.com/*"],
                "exclude_matches":["https://example.com/private/*"],
                "js":["a.js"],"css":["a.css"],"run_at":"document_end","all_frames":true}],
              "permissions":["storage","https://example.com/*"],
              "optional_permissions":["tabs"],
              "web_accessible_resources":["img/a.png"],
              "content_security_policy":"script-src 'self'; object-src 'self'",
              "browser_action":{"default_title":"A","default_popup":"popup.html"},
              "options_ui":{"page":"options.html","open_in_tab":true},
              "icons":{"16":"i.png"},
              "commands":{"run":{"description":"Run"}}
            }"#,
        ).unwrap();
        assert_eq!(m.background.unwrap().kind, BackgroundKind::Page);
        assert_eq!(m.content_scripts[0].run_at, "document_end");
        assert!(m.content_scripts[0].all_frames);
        assert_eq!(m.web_accessible_resources[0].resources, ["img/a.png"]);
        assert_eq!(m.optional_permissions, ["tabs"]);
        assert!(m.browser_action.is_some());
        assert_eq!(m.options_ui.unwrap().page, "options.html");
        assert_eq!(m.commands[0].name, "run");
    }

    #[test]
    fn parses_mv3_war_objects_and_rejects_mixed_action_forms() {
        let m = Manifest::parse(
            r#"{
              "manifest_version":3,"name":"mv3","version":"1",
              "background":{"service_worker":"bg.js"},
              "content_scripts":[{"matches":["<all_urls>"],"js":["cs.js"]}],
              "web_accessible_resources":[{"resources":["img/*"],"matches":["<all_urls>"],"extension_ids":["abc"]}],
              "content_security_policy":{"extension_pages":"script-src 'self'; object-src 'self'"},
              "action":{"default_popup":"popup.html"},
              "host_permissions":["https://*/*"]
            }"#,
        ).unwrap();
        assert_eq!(m.background.unwrap().kind, BackgroundKind::ServiceWorker);
        assert_eq!(m.web_accessible_resources[0].matches, ["<all_urls>"]);
        assert!(m.action.is_some());
        assert!(Manifest::parse(
            r#"{"manifest_version":3,"name":"x","version":"1","browser_action":{}}"#
        ).is_err());
    }

    #[test]
    fn rejects_invalid_versions_and_mv3_host_permissions_in_permissions() {
        assert!(Manifest::parse(
            r#"{"manifest_version":2.5,"name":"x","version":"1"}"#
        ).is_err());
        assert!(Manifest::parse(
            r#"{"manifest_version":3,"name":"x","version":"1.2.3.4.5"}"#
        ).is_err());
        let err = Manifest::parse(
            r#"{"manifest_version":3,"name":"x","version":"1","permissions":["https://example.com/*"]}"#,
        ).unwrap_err();
        assert!(err.to_string().contains("host_permissions"));
    }

    #[test]
    fn rejects_mixed_background_forms_and_empty_content_scripts() {
        assert!(Manifest::parse(
            r#"{"manifest_version":2,"name":"x","version":"1",
                "background":{"page":"bg.html","scripts":["bg.js"]}}"#
        ).is_err());
        assert!(Manifest::parse(
            r#"{"manifest_version":3,"name":"x","version":"1",
                "background":{"service_worker":"bg.js","scripts":["other.js"]}}"#
        ).is_err());
        assert!(Manifest::parse(
            r#"{"manifest_version":2,"name":"x","version":"1",
                "content_scripts":[{"matches":["<all_urls>"]}]}"#
        ).is_err());
    }

    #[test]
    fn mv3_war_requires_matches_and_actions_are_exclusive() {
        assert!(Manifest::parse(
            r#"{"manifest_version":3,"name":"x","version":"1",
                "web_accessible_resources":[{"resources":["a.png"]}]}"#
        ).is_err());
        assert!(Manifest::parse(
            r#"{"manifest_version":2,"name":"x","version":"1","action":{}}"#
        ).is_err());
        assert!(Manifest::parse(
            r#"{"manifest_version":3,"name":"x","version":"1","page_action":{}}"#
        ).is_err());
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

    /// Remove this extension's persisted store. The in-memory values remain
    /// valid for worlds that already hold the handle; they just stop saving.
    pub fn delete(&self) {
        if let Some(path) = &self.path {
            let _ = std::fs::remove_file(path);
        }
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
