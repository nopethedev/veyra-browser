//! IndexedDB must outlive a page: write records, drop the page, load it again
//! from the same profile directory, read them back and walk a cursor.
use std::path::PathBuf;
use std::time::{Duration, Instant};

use veyra_common::Size;
use veyra_engine::{LoadOptions, Page};

fn fixture() -> String {
    format!(
        "file://{}/../../tests/fixtures/idb.html",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn load(storage: &PathBuf) -> Page {
    Page::load(
        &fixture(),
        LoadOptions {
            viewport: Size::new(800.0, 600.0),
            scripts: true,
            max_script_bytes: 2_000_000,
            dpr: 1.0,
            storage_dir: Some(storage.clone()),
            extensions: Vec::new(),
            ..LoadOptions::default()
        },
    )
}

fn finish(page: &mut Page, label: &str) -> serde_json::Value {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        page.pump();
        let done = page.run_js("String(window.DONE)").unwrap_or_default();
        if done == "true" {
            let out = page.run_js("JSON.stringify(window.RES)").expect("RES");
            return serde_json::from_str(&out).expect("RES json");
        }
        assert!(Instant::now() < deadline, "{label} did not finish");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn records_survive_reload_and_cursors_walk_them() {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let storage = std::env::temp_dir().join(format!(
        "veyra-idb-{}-{stamp}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&storage);
    std::fs::create_dir_all(&storage).unwrap();

    {
        let mut page = load(&storage);
        page.run_js(
            r#"
            window.DONE = false; window.RES = {};
            (function () {
              var req = indexedDB.open('persist', 1);
              req.onupgradeneeded = function (e) {
                var db = e.target.result;
                var s = db.createObjectStore('items', { keyPath: 'id' });
                s.createIndex('by_name', 'name');
              };
              req.onerror = function (e) { RES.error = String(e.target.error); DONE = true; };
              req.onsuccess = function (e) {
                var db = e.target.result;
                var tx = db.transaction('items', 'readwrite');
                var s = tx.objectStore('items');
                s.put({ id: 2, name: 'beta' });
                s.put({ id: 1, name: 'alpha' });
                s.put({ id: 3, name: 'gamma' });
                tx.oncomplete = function () { db.close(); DONE = true; };
                tx.onerror = function (e) { RES.error = String(e.target.error); DONE = true; };
              };
            })();
            "#,
        )
        .unwrap();
        let out = finish(&mut page, "write");
        assert!(out.get("error").is_none(), "{out}");
    }

    let files: Vec<PathBuf> = walk(&storage);
    assert_eq!(files.len(), 1, "one profile file per origin+database: {files:?}");
    assert!(files[0].extension().unwrap() == "json");

    {
        let mut page = load(&storage);
        page.run_js(
            r#"
            window.DONE = false; window.RES = {};
            (function () {
              var req = indexedDB.open('persist');
              req.onerror = function (e) { RES.error = String(e.target.error); DONE = true; };
              req.onsuccess = function (e) {
                var db = e.target.result;
                var tx = db.transaction('items');
                var s = tx.objectStore('items');
                var all = s.getAll();
                all.onsuccess = function () { RES.all = all.result; };
                var byName = s.index('by_name').getAll();
                byName.onsuccess = function () { RES.byName = byName.result.map(function (r) { return r.name; }); };
                var keys = [];
                var cur = s.openCursor();
                cur.onsuccess = function () {
                  var c = cur.result;
                  if (!c) { RES.cursor = keys; return; }
                  keys.push(c.key);
                  c.continue();
                };
                tx.oncomplete = function () { db.close(); DONE = true; };
                tx.onerror = function (e) { RES.error = String(e.target.error); DONE = true; };
              };
            })();
            "#,
        )
        .unwrap();
        let out = finish(&mut page, "reload read");
        assert!(out.get("error").is_none(), "{out}");
        assert_eq!(out["all"].as_array().unwrap().len(), 3, "{out}");
        assert_eq!(out["byName"], serde_json::json!(["alpha", "beta", "gamma"]), "{out}");
        assert_eq!(out["cursor"], serde_json::json!([1, 2, 3]), "{out}");
    }

    let _ = std::fs::remove_dir_all(&storage);
}

fn walk(dir: &PathBuf) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return out };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}
