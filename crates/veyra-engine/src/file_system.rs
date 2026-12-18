//! File System Access API and Origin Private File System storage.
//!
//! The JS side in `file_system.js` owns handles and streams. This module
//! provides the real filesystem operations behind it: the OPFS root is a
//! directory under the browser's storage directory, one folder per origin,
//! and writes are committed with a temporary file plus rename on close.

use std::cell::RefCell;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use veyra_common::json::Json;
use veyra_common::util::{base64_decode, base64_encode};
use veyra_js::{Interp, Value};

use crate::state::DomState;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(1);

fn ok_obj(entries: Vec<(&str, Json)>) -> String {
    let mut all = vec![("ok", Json::Bool(true))];
    all.extend(entries);
    Json::obj(all).stringify_pretty()
}

fn err_obj(name: &str, message: &str) -> String {
    Json::obj(vec![
        ("ok", Json::Bool(false)),
        ("name", Json::string(name)),
        ("message", Json::string(message)),
    ])
    .stringify_pretty()
}

fn io_err(e: io::Error, path: &str) -> String {
    match e.kind() {
        io::ErrorKind::NotFound => err_obj("NotFoundError", &format!("The file or directory '{path}' was not found.")),
        io::ErrorKind::PermissionDenied => err_obj("NotAllowedError", &format!("Permission denied for '{path}'.")),
        io::ErrorKind::AlreadyExists => err_obj("InvalidModificationError", &format!("'{path}' already exists.")),
        _ => err_obj("InvalidModificationError", &format!("{path}: {e}")),
    }
}

fn mtime_ms(md: &fs::Metadata) -> f64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as f64)
        .unwrap_or(0.0)
}

fn kind_of(md: &fs::Metadata) -> &'static str {
    if md.is_dir() {
        "directory"
    } else {
        "file"
    }
}

fn stat_path(path: &str) -> String {
    match fs::metadata(path) {
        Ok(md) => ok_obj(vec![
            ("kind", Json::string(kind_of(&md))),
            ("size", Json::Num(md.len() as f64)),
            ("lastModified", Json::Num(mtime_ms(&md))),
        ]),
        Err(e) => {
            if e.kind() == io::ErrorKind::NotFound {
                err_obj("NotFoundError", &format!("The file or directory '{path}' was not found."))
            } else {
                io_err(e, path)
            }
        }
    }
}

fn read_path(path: &str) -> String {
    match fs::metadata(path) {
        Ok(md) if md.is_dir() => {
            return err_obj("TypeMismatchError", &format!("'{path}' is a directory."));
        }
        Ok(_) => {}
        Err(e) => return io_err(e, path),
    }
    match fs::read(path) {
        Ok(bytes) => {
            let mtime = fs::metadata(path).map(|md| mtime_ms(&md)).unwrap_or(0.0);
            ok_obj(vec![
                ("base64", Json::string(base64_encode(&bytes))),
                ("size", Json::Num(bytes.len() as f64)),
                ("lastModified", Json::Num(mtime)),
            ])
        }
        Err(e) => io_err(e, path),
    }
}

fn write_path(path: &str, base64: &str) -> String {
    let Some(bytes) = base64_decode(base64) else {
        return err_obj("InvalidStateError", "The write data is not valid base64.");
    };
    if path.is_empty() {
        return err_obj("NotFoundError", "The path is empty.");
    }
    match fs::metadata(path) {
        Ok(md) if md.is_dir() => {
            return err_obj("TypeMismatchError", &format!("'{path}' is a directory."));
        }
        Ok(_) => {}
        Err(e) if e.kind() != io::ErrorKind::NotFound => return io_err(e, path),
        Err(_) => {}
    }
    let target = Path::new(path);
    let parent = target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    if let Err(e) = fs::create_dir_all(parent) {
        return io_err(e, path);
    }
    let base = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let n = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    let tmp = parent.join(format!(".{base}.veyra-tmp-{}-{n}", std::process::id()));
    if let Err(e) = fs::write(&tmp, &bytes) {
        let _ = fs::remove_file(&tmp);
        return io_err(e, path);
    }
    if let Err(e) = fs::rename(&tmp, target) {
        // On platforms where rename cannot replace an existing file, retry
        // after removing the target. Same-directory rename is atomic on Unix.
        if target.exists() && fs::remove_file(target).is_ok() && fs::rename(&tmp, target).is_ok() {
            return ok_obj(vec![("size", Json::Num(bytes.len() as f64))]);
        }
        let _ = fs::remove_file(&tmp);
        return io_err(e, path);
    }
    ok_obj(vec![("size", Json::Num(bytes.len() as f64))])
}

fn list_path(path: &str) -> String {
    match fs::metadata(path) {
        Ok(md) if !md.is_dir() => {
            return err_obj("TypeMismatchError", &format!("'{path}' is not a directory."));
        }
        Ok(_) => {}
        Err(e) => return io_err(e, path),
    }
    let rd = match fs::read_dir(path) {
        Ok(rd) => rd,
        Err(e) => return io_err(e, path),
    };
    let mut entries: Vec<(String, &'static str)> = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let kind = match entry.file_type() {
            Ok(ft) if ft.is_dir() => "directory",
            Ok(_) => "file",
            Err(_) => "file",
        };
        entries.push((name, kind));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let arr = entries
        .into_iter()
        .map(|(name, kind)| {
            Json::obj(vec![
                ("name", Json::string(name)),
                ("kind", Json::string(kind)),
            ])
        })
        .collect();
    ok_obj(vec![("entries", Json::Arr(arr))])
}

fn mkdir_path(path: &str) -> String {
    match fs::metadata(path) {
        Ok(md) if md.is_dir() => return ok_obj(vec![]),
        Ok(_) => return err_obj("TypeMismatchError", &format!("'{path}' is a file.")),
        Err(e) if e.kind() != io::ErrorKind::NotFound => return io_err(e, path),
        Err(_) => {}
    }
    match fs::create_dir_all(path) {
        Ok(()) => ok_obj(vec![]),
        Err(e) => io_err(e, path),
    }
}

fn remove_path(path: &str, recursive: bool) -> String {
    let md = match fs::metadata(path) {
        Ok(md) => md,
        Err(e) => return io_err(e, path),
    };
    if md.is_dir() {
        if recursive {
            match fs::remove_dir_all(path) {
                Ok(()) => ok_obj(vec![]),
                Err(e) => io_err(e, path),
            }
        } else {
            let non_empty = fs::read_dir(path)
                .map(|mut rd| rd.next().is_some())
                .unwrap_or(false);
            if non_empty {
                return err_obj(
                    "InvalidModificationError",
                    &format!("The directory '{path}' is not empty; pass recursive: true."),
                );
            }
            match fs::remove_dir(path) {
                Ok(()) => ok_obj(vec![]),
                Err(e) => io_err(e, path),
            }
        }
    } else {
        match fs::remove_file(path) {
            Ok(()) => ok_obj(vec![]),
            Err(e) => io_err(e, path),
        }
    }
}

/// Installs the native filesystem operations used by `file_system.js`.
pub fn install(it: &mut Interp, state: &Rc<RefCell<DomState>>) {
    let origin = crate::page::origin_of(&state.borrow().base.to_string());
    let base_dir = state
        .borrow()
        .storage_dir
        .clone()
        .unwrap_or_else(|| std::env::temp_dir().join("veyra-data"));
    let mut key = String::with_capacity(origin.len() * 2);
    for byte in origin.as_bytes() {
        use std::fmt::Write as _;
        let _ = write!(key, "{byte:02x}");
    }
    let opfs_root = base_dir.join("opfs").join(key);

    let root = opfs_root.clone();
    it.set_global(
        "__veyraFsRoot",
        it.native("__veyraFsRoot", 0, move |_, _, _| {
            let _ = fs::create_dir_all(&root);
            Ok(Value::string(root.to_string_lossy().to_string()))
        }),
    );
    it.set_global(
        "__veyraFsStat",
        it.native("__veyraFsStat", 1, |it, _, args| {
            let path = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            Ok(Value::string(stat_path(&path)))
        }),
    );
    it.set_global(
        "__veyraFsRead",
        it.native("__veyraFsRead", 1, |it, _, args| {
            let path = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            Ok(Value::string(read_path(&path)))
        }),
    );
    it.set_global(
        "__veyraFsWrite",
        it.native("__veyraFsWrite", 2, |it, _, args| {
            let path = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let data = args.get(1).map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            Ok(Value::string(write_path(&path, &data)))
        }),
    );
    it.set_global(
        "__veyraFsList",
        it.native("__veyraFsList", 1, |it, _, args| {
            let path = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            Ok(Value::string(list_path(&path)))
        }),
    );
    it.set_global(
        "__veyraFsMkdir",
        it.native("__veyraFsMkdir", 1, |it, _, args| {
            let path = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            Ok(Value::string(mkdir_path(&path)))
        }),
    );
    it.set_global(
        "__veyraFsRemove",
        it.native("__veyraFsRemove", 2, |it, _, args| {
            let path = args.first().map(|v| it.to_string(v)).transpose()?.unwrap_or_default();
            let recursive = args.get(1).map(|v| v.truthy()).unwrap_or(false);
            Ok(Value::string(remove_path(&path, recursive)))
        }),
    );
}
