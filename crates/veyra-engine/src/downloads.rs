//! The download list behind `veyra://downloads`.
//!
//! Only three things write a file today: saving a page's source, saving a page
//! with its assets, and printing a page to PNG sheets. Each one records an
//! entry here, and the list is written to `downloads.tsv` next to the profile
//! file so it survives a restart. Nothing streams a network download yet.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::cell::RefCell;

use veyra_common::json::Json;
use veyra_common::util::{escape_html, human_bytes};

/// One saved file. `state` is `done` or `failed: <reason>`: a save that wrote
/// nothing is still listed, because a silent failure is worse than a row that
/// says why.
#[derive(Clone, Debug, PartialEq)]
pub struct Download {
    pub id: u64,
    /// File name on disk, or a short label for a multi-file save.
    pub name: String,
    /// The page the file came from.
    pub source: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub state: String,
}

impl Download {
    pub fn done(&self) -> bool {
        self.state == "done"
    }
}

pub struct Downloads {
    /// Where files are written: `~/Downloads` by default.
    pub dir: PathBuf,
    /// `downloads.tsv`, when the browser has a profile directory.
    pub file: Option<PathBuf>,
    pub entries: Vec<Download>,
    next_id: u64,
}

impl Downloads {
    pub fn new(dir: PathBuf) -> Downloads {
        Downloads { dir, file: None, entries: Vec::new(), next_id: 1 }
    }

    /// The folder a browser writes into: `~/Downloads`, or `./downloads` when
    /// there is no home directory.
    pub fn default_dir() -> PathBuf {
        match std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
            Some(home) => PathBuf::from(home).join("Downloads"),
            None => PathBuf::from("downloads"),
        }
    }

    /// Reads an existing list. A missing or unreadable file gives an empty
    /// list: the browser still starts, and the next save rewrites the file.
    pub fn load(file: Option<PathBuf>, dir: PathBuf) -> Downloads {
        let mut out = Downloads { dir, file: file.clone(), entries: Vec::new(), next_id: 1 };
        let Some(file) = file else { return out };
        let Ok(text) = std::fs::read_to_string(&file) else { return out };
        for line in text.lines() {
            // id \t state \t bytes \t name \t source \t path
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() != 6 {
                continue;
            }
            let Ok(id) = f[0].parse::<u64>() else { continue };
            let bytes = f[2].parse::<u64>().unwrap_or(0);
            out.entries.push(Download {
                id,
                name: f[3].to_string(),
                source: f[4].to_string(),
                path: PathBuf::from(f[5]),
                bytes,
                state: f[1].to_string(),
            });
            out.next_id = out.next_id.max(id + 1);
        }
        out
    }

    pub fn save(&self) {
        let Some(file) = &self.file else { return };
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let mut text = String::new();
        for d in &self.entries {
            let field = |s: &str| s.replace(['\t', '\n', '\r'], " ");
            text.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\n",
                d.id,
                field(&d.state),
                d.bytes,
                field(&d.name),
                field(&d.source),
                d.path.display()
            ));
        }
        let _ = std::fs::write(file, text);
    }

    /// Adds a row, saves the list and returns the new id. `folder` defaults to
    /// this list's directory, and a relative name lands inside it.
    pub fn record(&mut self, name: &str, source: &str, path: PathBuf, bytes: u64, state: &str) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.entries.push(Download {
            id,
            name: name.to_string(),
            source: source.to_string(),
            path,
            bytes,
            state: state.to_string(),
        });
        self.save();
        id
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.save();
    }

    /// A fresh path inside the folder that does not exist yet: `name`, then
    /// `name-2`, `name-3`…
    pub fn unique(&self, name: &str) -> PathBuf {
        let _ = std::fs::create_dir_all(&self.dir);
        let base = Path::new(name);
        let stem = base.file_stem().and_then(|s| s.to_str()).unwrap_or("download");
        let ext = base.extension().and_then(|s| s.to_str()).unwrap_or("");
        let mut n = 1;
        loop {
            let candidate = if n == 1 {
                name.to_string()
            } else if ext.is_empty() {
                format!("{stem}-{n}")
            } else {
                format!("{stem}-{n}.{ext}")
            };
            let path = self.dir.join(&candidate);
            if !path.exists() {
                return path;
            }
            n += 1;
        }
    }

    pub fn to_json(&self) -> Json {
        Json::Obj(vec![
            ("folder".into(), Json::Str(self.dir.display().to_string())),
            (
                "entries".into(),
                Json::Arr(
                    self.entries
                        .iter()
                        .map(|d| {
                            Json::Obj(vec![
                                ("id".into(), Json::Num(d.id as f64)),
                                ("name".into(), Json::Str(d.name.clone())),
                                ("source".into(), Json::Str(d.source.clone())),
                                ("path".into(), Json::Str(d.path.display().to_string())),
                                ("bytes".into(), Json::Num(d.bytes as f64)),
                                ("size".into(), Json::Str(human_bytes(d.bytes))),
                                ("state".into(), Json::Str(d.state.clone())),
                            ])
                        })
                        .collect(),
                ),
            ),
        ])
    }
}

/// Open a file or its folder in the desktop's default handler. Failures are
/// reported to the caller, which shows them in the page's status line.
pub fn reveal(path: &Path, folder: bool) -> Result<(), String> {
    let target = if folder {
        path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| path.to_path_buf())
    } else {
        path.to_path_buf()
    };
    if !target.exists() {
        return Err(format!("{} is not there any more", target.display()));
    }
    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(&target);
        c
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut c = std::process::Command::new("open");
        c.arg(&target);
        c
    };
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = std::process::Command::new("explorer");
        c.arg(&target);
        c
    };
    #[cfg(not(target_os = "android"))]
    {
        cmd.stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("could not open {}: {e}", target.display()))
    }
    #[cfg(target_os = "android")]
    {
        let _ = (target, folder);
        Err("opening a folder is not available on Android".to_string())
    }
}

/// Resolve an attribute against the page URL: absolute, protocol-relative,
/// root-relative or path-relative. `None` for mailto:, javascript: and other
/// schemes a save cannot fetch.
pub fn resolve_url(base: &str, raw: &str) -> Option<veyra_common::Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("javascript:") || lower.starts_with("mailto:") || lower.starts_with("tel:") || lower.starts_with("about:") {
        return None;
    }
    let base = veyra_common::Url::parse(base)?;
    let joined = if trimmed.starts_with("//") {
        format!("{}:{trimmed}", base.scheme)
    } else if trimmed.starts_with('/') {
        let port = base.port.map(|p| format!(":{p}")).unwrap_or_default();
        format!("{}://{}{port}{trimmed}", base.scheme, base.host)
    } else if lower.contains("://") {
        trimmed.to_string()
    } else {
        let dir = base.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        let port = base.port.map(|p| format!(":{p}")).unwrap_or_default();
        format!("{}://{}{port}{dir}/{trimmed}", base.scheme, base.host)
    };
    veyra_common::Url::parse(&joined)
}

/// One reference a saved page points at: a `<img src>`, `<link rel=stylesheet
/// href>` or `<script src>` in the HTML, or a `url()` in a stylesheet. The byte
/// range is in the document (or stylesheet) it came from.
#[derive(Clone, Debug, PartialEq)]
pub struct AssetRef {
    pub start: usize,
    pub end: usize,
    pub url: String,
    /// A stylesheet, so its own `url()` references are collected too.
    pub css: bool,
}

fn same_origin(a: &veyra_common::Url, b: &veyra_common::Url) -> bool {
    a.scheme == b.scheme && a.host == b.host && a.port == b.port
}

/// Where a reference was found, which decides how it is resolved and whether
/// its own references are followed.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RefKind {
    /// `<img src>`, `<script src>`, `<iframe src>`: one URL.
    Attr,
    /// `<link rel=stylesheet href>`: a stylesheet, so it is followed.
    Css,
}

/// The same-origin references in a document, in the order they appear, plus
/// how many references were left alone because they point at another origin.
///
/// Covered: `<img src|srcset|style>`, `<script src>`, `<link rel=stylesheet
/// href>`, `<iframe src>` and `url(...)` in any `style` attribute. Every other
/// attribute is left exactly as it was.
pub fn html_refs(html: &str, base: &str) -> (Vec<AssetRef>, usize) {
    let Some(base_url) = veyra_common::Url::parse(base) else {
        return (Vec::new(), 0);
    };
    let mut refs: Vec<AssetRef> = Vec::new();
    let mut left = 0usize;
    let lower = html.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut push = |start: usize, end: usize, value: &str, css: bool, left: &mut usize| {
        if value.trim().is_empty() || value.starts_with('#') || value.starts_with("data:") {
            return;
        }
        match resolve_url(base, value) {
            Some(url) if same_origin(&base_url, &url) => refs.push(AssetRef {
                start,
                end,
                url: url.to_string(),
                css,
            }),
            Some(_) => *left += 1,
            None => {}
        }
    };
    let mut i = 0;
    while let Some(at) = lower[i..].find('<') {
        let tag_start = i + at;
        let name_end = bytes[tag_start..]
            .iter()
            .position(|b| b.is_ascii_whitespace() || *b == b'>')
            .map(|p| tag_start + p)
            .unwrap_or(lower.len());
        let tag = &lower[tag_start + 1..name_end];
        let kind = match tag {
            "img" => Some(RefKind::Attr),
            "script" => Some(RefKind::Attr),
            "iframe" | "frame" => Some(RefKind::Attr),
            "link" => Some(RefKind::Css),
            _ => None,
        };
        if tag.is_empty() {
            i = name_end.max(tag_start + 1);
            continue;
        }
        // The tag body ends at the first `>` outside quotes.
        let mut j = name_end;
        let mut quote: Option<u8> = None;
        while j < bytes.len() {
            let b = bytes[j];
            match quote {
                Some(q) if b == q => quote = None,
                Some(_) => {}
                None if b == b'"' || b == b'\'' => quote = Some(b),
                None if b == b'>' => break,
                None => {}
            }
            j += 1;
        }
        let mut is_stylesheet = kind.is_some();
        if kind == Some(RefKind::Css) {
            // Only a stylesheet link is followed and rewritten; an icon or a
            // preload is not part of the offline copy.
            is_stylesheet = attr_value(&lower, name_end, j, "rel")
                .map(|(_, _, v)| v.contains("stylesheet"))
                .unwrap_or(false);
        }
        if is_stylesheet {
            let attr = if kind == Some(RefKind::Css) { "href" } else { "src" };
            if let Some((start, end, value)) = attr_value(&lower, name_end, j, attr) {
                push(start, end, &value, kind == Some(RefKind::Css), &mut left);
            }
            if kind == Some(RefKind::Attr) {
                if let Some((start, end, value)) = attr_value(&lower, name_end, j, "srcset") {
                    for (s, e, candidate) in srcset_urls(&lower, start, end) {
                        push(s, e, &candidate, false, &mut left);
                    }
                }
            }
        }
        // A `style` attribute can appear on any tag.
        if let Some((start, end, value)) = attr_value(&lower, name_end, j, "style") {
            for (s, e, url) in css_url_spans(&lower, start, end) {
                let _ = &value;
                push(s, e, &url, false, &mut left);
            }
        }
        i = j.max(name_end + 1);
    }
    refs.sort_by_key(|r| r.start);
    refs.dedup_by_key(|r| r.start);
    (refs, left)
}

/// The URL spans in a `srcset` value: each candidate is a URL, then an
/// optional descriptor.
fn srcset_urls(text: &str, start: usize, end: usize) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let value = &text[start..end];
    let mut offset = 0;
    for candidate in value.split(',') {
        let lead = candidate.len() - candidate.trim_start().len();
        let trimmed = candidate.trim();
        if !trimmed.is_empty() {
            let url = trimmed.split_whitespace().next().unwrap_or("");
            let at = start + offset + lead;
            out.push((at, at + url.len(), url.to_string()));
        }
        offset += candidate.len() + 1;
    }
    out
}

/// The quoted value of `attr` inside `tag`, as a byte range and text.
fn attr_value(tag: &str, from: usize, to: usize, attr: &str) -> Option<(usize, usize, String)> {
    let body = &tag[from..to];
    let mut at = 0;
    while let Some(found) = body[at..].find(attr) {
        let key = at + found;
        // `src` must be the whole attribute name, not the tail of `data-src`.
        let before_ok = key == 0
            || body[..key]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_whitespace());
        let mut k = key + attr.len();
        while body[k..].starts_with(' ') {
            k += 1;
        }
        if !before_ok || !body[k..].starts_with('=') {
            at = key + attr.len();
            continue;
        }
        k += 1;
        while body[k..].starts_with(' ') {
            k += 1;
        }
        let q = body[k..].chars().next()?;
        if q != '"' && q != '\'' {
            // An unquoted value (`rel=stylesheet`) runs to whitespace or `>`.
            let start = from + k;
            let len = tag[start..to]
                .find(|c: char| c.is_ascii_whitespace())
                .unwrap_or(to - start);
            return Some((start, start + len, tag[start..start + len].to_string()));
        }
        let start = from + k + 1;
        let value = &tag[start..];
        let end = start + value.find(q)?;
        return Some((start, end, tag[start..end].to_string()));
    }
    None
}

/// `url(...)` spans inside a style attribute or a stylesheet, between two byte
/// offsets of `text`.
fn css_url_spans(text: &str, from: usize, to: usize) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let slice = &text[from..to];
    let lower = slice.to_ascii_lowercase();
    let mut at = 0;
    while let Some(found) = lower[at..].find("url(") {
        let open = at + found;
        let mut k = open + 4;
        while slice.as_bytes().get(k).is_some_and(|b| b.is_ascii_whitespace()) {
            k += 1;
        }
        let quote = slice.as_bytes().get(k).copied().filter(|b| *b == b'"' || *b == b'\'');
        let value_start = if quote.is_some() { k + 1 } else { k };
        let close = quote.unwrap_or(b')');
        let Some(len) = slice.as_bytes()[value_start..].iter().position(|b| *b == close) else {
            break;
        };
        let value = slice[value_start..value_start + len].trim().to_string();
        out.push((from + value_start, from + value_start + len, value));
        at = value_start + len;
    }
    out
}

/// The same-origin references in a stylesheet: `url(...)` values and
/// `@import` targets (both the quoted string form and `url()`), plus how many
/// were left alone for pointing at another origin. `@import` entries are
/// marked `css`, so the caller follows them; the cycle guard and the depth
/// limit live there.
pub fn css_refs(css: &str, base: &str) -> (Vec<AssetRef>, usize) {
    let Some(base_url) = veyra_common::Url::parse(base) else {
        return (Vec::new(), 0);
    };
    let mut refs: Vec<AssetRef> = Vec::new();
    let mut left = 0usize;
    let mut push = |start: usize, end: usize, value: &str, css: bool, left: &mut usize| {
        if value.trim().is_empty() || value.starts_with('#') || value.starts_with("data:") {
            return;
        }
        match resolve_url(base, value) {
            Some(url) if same_origin(&base_url, &url) => refs.push(AssetRef {
                start,
                end,
                url: url.to_string(),
                css,
            }),
            Some(_) => *left += 1,
            None => {}
        }
    };
    for (start, end, value) in css_url_spans(css, 0, css.len()) {
        // `@import url(x.css)` is a stylesheet, not an image.
        let before = css[..start].trim_end();
        let before = before.trim_end_matches(['"', '\'']).trim_end();
        let is_import = before.ends_with("@import");
        push(start, end, &value, is_import, &mut left);
    }
    // `@import "x.css";`
    let lower = css.to_ascii_lowercase();
    let mut at = 0;
    while let Some(found) = lower[at..].find("@import") {
        let mut k = at + found + "@import".len();
        while css.as_bytes().get(k).is_some_and(|b| b.is_ascii_whitespace()) {
            k += 1;
        }
        let q = css.as_bytes().get(k).copied();
        if q == Some(b'"') || q == Some(b'\'') {
            let start = k + 1;
            if let Some(len) = css.as_bytes()[start..].iter().position(|b| Some(*b) == q) {
                push(start, start + len, &css[start..start + len], true, &mut left);
                at = start + len;
                continue;
            }
        }
        at = k;
    }
    refs.sort_by_key(|r| r.start);
    refs.dedup_by_key(|r| r.start);
    (refs, left)
}

/// Applies byte-range replacements. Ranges must not overlap; they are applied
/// from the end so earlier offsets stay valid.
pub fn rewrite_spans(text: &str, edits: &[(usize, usize, String)]) -> String {
    let mut sorted: Vec<&(usize, usize, String)> = edits.iter().collect();
    sorted.sort_by(|a, b| b.0.cmp(&a.0));
    let mut out = text.to_string();
    for (start, end, with) in sorted {
        if *start <= *end && *end <= out.len() {
            out.replace_range(*start..*end, with);
        }
    }
    out
}

/// The path an asset is saved at under the page's `_files` folder, keeping its
/// directory so two `logo.png` files in different folders do not collide.
pub fn asset_rel_path(url: &str) -> String {
    let Some(url) = veyra_common::Url::parse(url) else {
        return "asset".into();
    };
    let mut segments: Vec<String> = url
        .path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(|s| {
            let cleaned: String = s
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '_' })
                .collect();
            if cleaned.is_empty() { "_".into() } else { cleaned }
        })
        .collect();
    if segments.is_empty() {
        segments.push("index".into());
    }
    if let Some(q) = &url.query {
        let tag: String = q
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        if !tag.is_empty() {
            let last = segments.last_mut().expect("a segment");
            let (stem, ext) = match last.rsplit_once('.') {
                Some((s, e)) => (s.to_string(), format!(".{e}")),
                None => (last.clone(), String::new()),
            };
            *last = format!("{stem}-{}{ext}", &tag[..tag.len().min(16)]);
        }
    }
    segments.join("/")
}

/// The relative link from one saved file to another, both relative to the
/// `_files` folder. `css/site.css` to `logo.png` is `../logo.png`.
pub fn rel_between(from: &str, to: &str) -> String {
    let from_parts: Vec<&str> = from.split('/').collect();
    let to_parts: Vec<&str> = to.split('/').collect();
    let from_dirs = &from_parts[..from_parts.len().saturating_sub(1)];
    let to_dirs = &to_parts[..to_parts.len().saturating_sub(1)];
    let mut common = 0;
    while common < from_dirs.len() && common < to_dirs.len() && from_dirs[common] == to_dirs[common] {
        common += 1;
    }
    let mut out = String::new();
    for _ in common..from_dirs.len() {
        out.push_str("../");
    }
    out.push_str(&to_parts[common..].join("/"));
    out
}

/// Install `window.veyra.downloads` on a `veyra://downloads` document. Only
/// that document gets it, the same way the settings bridge is scoped.
pub fn install_bridge(it: &mut veyra_js::Interp, list: Rc<RefCell<Downloads>>) {
    use veyra_js::value::define;
    use veyra_js::Value;

    let veyra = it.object();
    if let Some(root) = veyra.as_object() {
        let ns = it.object();
        if let Some(dl) = ns.as_object() {
            let l = list.clone();
            define(
                dl,
                "list",
                it.native("downloads.list", 0, move |it, _, _| {
                    let json = l.borrow().to_json().stringify_pretty();
                    it.json_parse(&json)
                        .map_err(|e| veyra_js::JsError::type_error(format!("{e}")))
                }),
            );
            let l = list.clone();
            define(
                dl,
                "open",
                it.native("downloads.open", 1, move |_, _, args| {
                    let id = args.first().map(|v| v.to_number());
                    let Some(entry) = id
                        .and_then(|id| l.borrow().entries.iter().find(|d| d.id == id as u64).cloned())
                    else {
                        return Ok(Value::Bool(false));
                    };
                    Ok(match reveal(&entry.path, false) {
                        Ok(()) => Value::Bool(true),
                        Err(e) => Value::string(e),
                    })
                }),
            );
            let l = list.clone();
            define(
                dl,
                "reveal",
                it.native("downloads.reveal", 1, move |_, _, args| {
                    let id = args.first().map(|v| v.to_number());
                    let Some(entry) = id
                        .and_then(|id| l.borrow().entries.iter().find(|d| d.id == id as u64).cloned())
                    else {
                        return Ok(Value::Bool(false));
                    };
                    Ok(match reveal(&entry.path, true) {
                        Ok(()) => Value::Bool(true),
                        Err(e) => Value::string(e),
                    })
                }),
            );
            let l = list;
            define(
                dl,
                "folder",
                it.native("downloads.folder", 0, move |_, _, _| {
                    Ok(Value::string(l.borrow().dir.display().to_string()))
                }),
            );
        }
        define(root, "downloads", ns);
    }
    it.set_global("veyra", veyra);
}

/// The `veyra://downloads` document. It lists what the browser saved, with an
/// open and a reveal action per row, and fills itself from `window.veyra`.
pub fn downloads_html() -> String {
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>Downloads</title>
<style>
  body {{ margin: 0; background: #fff; color: #202124; font-family: system-ui, "DejaVu Sans", Arial, sans-serif; font-size: 14px; }}
  .wrap {{ max-width: 880px; margin: 0 auto; padding: 28px 20px 48px; }}
  h1 {{ font-size: 22px; font-weight: 600; margin: 0 0 4px; }}
  .lead {{ color: #5f6368; margin: 0 0 20px; }}
  .bar {{ display: flex; align-items: center; gap: 12px; padding: 10px 14px; border: 1px solid #dadce0; border-radius: 8px; margin-bottom: 18px; }}
  .bar .path {{ flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: #3c4043; }}
  .mono {{ font-family: ui-monospace, "DejaVu Sans Mono", monospace; font-size: 12px; }}
  table {{ width: 100%; border-collapse: collapse; }}
  th {{ text-align: left; font-size: 12px; font-weight: 600; color: #5f6368; text-transform: uppercase; letter-spacing: .04em; padding: 0 8px 8px; border-bottom: 1px solid #dadce0; }}
  td {{ padding: 10px 8px; border-bottom: 1px solid #f1f3f4; vertical-align: top; }}
  .name {{ font-weight: 500; }}
  .sub {{ color: #5f6368; font-size: 12px; margin-top: 2px; word-break: break-all; }}
  .state-ok {{ color: #188038; }}
  .state-bad {{ color: #c5221f; }}
  button {{ font: inherit; font-size: 12px; border: 1px solid #dadce0; background: #fff; color: #1a73e8; border-radius: 6px; padding: 5px 10px; cursor: pointer; }}
  button:hover {{ background: #f1f6fe; }}
  .empty {{ border: 1px dashed #dadce0; border-radius: 8px; padding: 28px; text-align: center; color: #5f6368; }}
  .note {{ color: #80868b; font-size: 12px; margin-top: 22px; line-height: 1.5; }}
  .hint {{ color: #c5221f; font-size: 12px; }}
</style></head><body><div class="wrap">
  <h1>Downloads</h1>
  <p class="lead">Files this browser saved. Saving a page and printing both land here.</p>
  <div class="bar"><span class="mono path" id="folder">…</span>
    <button id="reveal-folder">Open folder</button></div>
  <div id="list"></div>
  <p class="note" id="note">Nothing has been saved yet. Press Ctrl+S to save the page's source, Ctrl+P to print it to PNG sheets, or use the menu.</p>
  <p class="hint" id="hint"></p>
</div>
<script>
  var api = window.veyra && window.veyra.downloads;
  function el(tag, cls, text) {{
    var n = document.createElement(tag);
    if (cls) n.className = cls;
    if (text != null) n.textContent = text;
    return n;
  }}
  function render() {{
    var box = document.getElementById('list');
    box.textContent = '';
    if (!api) {{ document.getElementById('hint').textContent = 'The download bridge is missing.'; return; }}
    var data = api.list();
    document.getElementById('folder').textContent = data.folder || '';
    var entries = data.entries || [];
    if (!entries.length) {{
      var empty = el('div', 'empty', 'No saved files yet.');
      box.appendChild(empty);
      return;
    }}
    document.getElementById('note').textContent =
      entries.length + (entries.length === 1 ? ' file.' : ' files.');
    var table = el('table');
    var head = el('tr');
    ['Name', 'Size', 'State', 'Source', ''].forEach(function (h) {{ head.appendChild(el('th', '', h)); }});
    table.appendChild(head);
    entries.forEach(function (d) {{
      var tr = el('tr');
      var cell = el('td');
      cell.appendChild(el('div', 'name', d.name));
      cell.appendChild(el('div', 'sub mono', d.path));
      tr.appendChild(cell);
      tr.appendChild(el('td', 'sub', d.size));
      var st = el('td');
      st.appendChild(el('span', d.state === 'done' ? 'state-ok' : 'state-bad', d.state));
      tr.appendChild(st);
      var src = el('td');
      src.appendChild(el('div', 'sub', d.source));
      tr.appendChild(src);
      var act = el('td');
      ['Open', 'Reveal'].forEach(function (label, i) {{
        var b = el('button', '', label);
        b.onclick = function () {{
          var r = i ? api.reveal(d.id) : api.open(d.id);
          if (typeof r === 'string') document.getElementById('hint').textContent = r;
        }};
        act.appendChild(b);
        act.appendChild(document.createTextNode(' '));
      }});
      tr.appendChild(act);
      table.appendChild(tr);
    }});
    box.appendChild(table);
  }}
  var reveal = document.getElementById('reveal-folder');
  reveal.onclick = function () {{
    if (!api) return;
    var folder = api.folder ? api.folder() : '';
    if (folder) {{
      var r = api.reveal(api.list().entries.length ? api.list().entries[0].id : 0);
      if (typeof r === 'string') document.getElementById('hint').textContent = r;
    }}
  }};
  render();
</script></body></html>"#
    )
}

/// `veyra://source?url=<target>`: the target's bytes as escaped `text/plain`
/// in a `<pre>`, read-only, in a tab of its own. It is the page as the server
/// sent it, before any script touches the DOM.
pub fn source_html(body: &str, target: &str) -> String {
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>Source: {title}</title>
<style>
  body {{ margin: 0; background: #fff; }}
  .bar {{ position: sticky; top: 0; display: flex; gap: 10px; align-items: baseline; padding: 8px 14px; border-bottom: 1px solid #dadce0; background: #f8f9fa; font-family: system-ui, "DejaVu Sans", Arial, sans-serif; font-size: 12px; color: #3c4043; }}
  .bar .tag {{ color: #5f6368; }}
  .bar .u {{ overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }}
  pre {{ margin: 0; padding: 14px 16px 40px; font-family: ui-monospace, "DejaVu Sans Mono", monospace; font-size: 12.5px; line-height: 1.5; color: #202124; white-space: pre-wrap; word-break: break-word; }}
</style></head><body>
<div class="bar"><span class="tag">View source — read only</span><span class="u">{title}</span></div>
<pre>{body}</pre>
</body></html>"#,
        title = escape_html(target),
        body = escape_html(body)
    )
}

/// `veyra://about`: the version, the engine and the build string the settings
/// page shows in its About row, on one small light page.
pub fn about_html() -> String {
    let version = env!("CARGO_PKG_VERSION");
    let build = crate::settings::build_string();
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>About Veyra</title>
<style>
  body {{ margin: 0; background: #fff; color: #202124; font-family: system-ui, "DejaVu Sans", Arial, sans-serif; }}
  .wrap {{ max-width: 620px; margin: 0 auto; padding: 44px 24px; }}
  h1 {{ font-size: 26px; font-weight: 600; margin: 0 0 6px; letter-spacing: -0.01em; }}
  .tag {{ color: #5f6368; margin: 0 0 26px; }}
  .row {{ display: flex; gap: 18px; padding: 11px 0; border-top: 1px solid #f1f3f4; }}
  .k {{ width: 120px; color: #5f6368; font-size: 13px; }}
  .v {{ flex: 1; font-family: ui-monospace, "DejaVu Sans Mono", monospace; font-size: 12.5px; word-break: break-all; }}
  .note {{ margin-top: 26px; color: #80868b; font-size: 12px; line-height: 1.55; }}
  a {{ color: #1a73e8; text-decoration: none; }}
</style></head><body><div class="wrap">
  <h1>Veyra</h1>
  <p class="tag">A browser written from scratch: HTML, CSS, layout, paint and JavaScript.</p>
  <div class="row"><div class="k">Version</div><div class="v">{version}</div></div>
  <div class="row"><div class="k">Engine</div><div class="v">Veyra {version} (veyra-html, veyra-css, veyra-layout, veyra-js)</div></div>
  <div class="row"><div class="k">Build</div><div class="v">{build}</div></div>
  <div class="row"><div class="k">Platform</div><div class="v">{platform}</div></div>
  <p class="note">This page is built into the browser. <a href="veyra://settings">Settings</a> has the same build string under About.</p>
</div></body></html>"#,
        version = escape_html(version),
        build = escape_html(&build),
        platform = escape_html(&format!("{} {}", std::env::consts::OS, std::env::consts::ARCH))
    )
}
