//! File System Access API and Origin Private File System against a real temp
//! directory.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::json;
use veyra_common::Size;
use veyra_engine::{LoadOptions, Page};

fn temp_root(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "veyra-fs-{label}-{}-{stamp}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn load(storage: &Path) -> Page {
    Page::load(
        "veyra://newtab",
        LoadOptions {
            viewport: Size::new(800.0, 600.0),
            scripts: true,
            max_script_bytes: 4_000_000,
            dpr: 1.0,
            storage_dir: Some(storage.to_path_buf()),
            extensions: Vec::new(),
            ..LoadOptions::default()
        },
    )
}

fn js(page: &mut Page, script: &str) -> String {
    match page.run_js(script) {
        Ok(s) => s,
        Err(e) => format!("<JS error: {e}>"),
    }
}

fn finish(page: &mut Page, label: &str) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        page.pump();
        let done = js(page, "String(window.DONE)");
        if done == "true" {
            return js(page, "JSON.stringify(window.RES)");
        }
        assert!(Instant::now() < deadline, "{label} did not finish; state={}", js(page, "JSON.stringify(window.RES)"));
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn set_hook(page: &mut Page, hook: serde_json::Value) {
    let text = serde_json::to_string(&hook).unwrap();
    js(page, &format!("window.__veyraFilePicker = {text};"));
}

#[test]
fn opfs_writes_are_atomic_abort_discards_and_reads_see_disk_changes() {
    let storage = temp_root("opfs-core");
    let mut page = load(&storage);

    // Create the root and a file, then commit through createWritable.
    js(
        &mut page,
        r#"
        window.DONE = false; window.RES = {};
        (async function () {
          try {
            var root = await navigator.storage.getDirectory();
            RES.root = [root.name, root.kind, root instanceof FileSystemDirectoryHandle];
            RES.perm = [await root.queryPermission(), await root.requestPermission({ mode: 'readwrite' })];
            RES.missing = await root.getFileHandle('missing.txt').then(function () { return 'ok'; }, function (e) { return e.name; });
            var f = await root.getFileHandle('doc.txt', { create: true });
            RES.file = [f.name, f.kind, f instanceof FileSystemFileHandle];
            var w = await f.createWritable();
            await w.write('initial');
            await w.close();
            var file = await f.getFile();
            RES.first = [await file.text(), file instanceof File, file.name, file.size];
            window.__doc = f;
          } catch (e) { RES.error = (e && e.name) + ':' + e.message; }
          window.DONE = true;
        })();
        "#,
    );
    let res: serde_json::Value = serde_json::from_str(&finish(&mut page, "create")).unwrap();
    assert!(res.get("error").is_none(), "{res}");
    assert_eq!(res["root"], json!(["", "directory", true]), "{res}");
    assert_eq!(res["perm"], json!(["granted", "granted"]), "{res}");
    assert_eq!(res["missing"], json!("NotFoundError"), "{res}");
    assert_eq!(res["file"], json!(["doc.txt", "file", true]), "{res}");
    assert_eq!(res["first"], json!(["initial", true, "doc.txt", 7]), "{res}");

    // Before close, the temporary stream has not touched the file on disk.
    js(
        &mut page,
        r#"
        window.DONE = false; window.RES = {};
        (async function () {
          try {
            var w = await window.__doc.createWritable();
            await w.write('pending');
            window.__w = w;
            RES.ready = true;
          } catch (e) { RES.error = (e && e.name) + ':' + e.message; }
          window.DONE = true;
        })();
        "#,
    );
    let res: serde_json::Value = serde_json::from_str(&finish(&mut page, "open close stream")).unwrap();
    assert_eq!(res["ready"], json!(true), "{res}");
    let doc_path = find_file(&storage, "doc.txt");
    assert_eq!(std::fs::read_to_string(&doc_path).unwrap(), "initial", "close must be atomic");
    js(
        &mut page,
        r#"
        window.DONE = false; window.RES = {};
        (async function () {
          try {
            await window.__w.close();
            RES.text = await (await window.__doc.getFile()).text();
          } catch (e) { RES.error = (e && e.name) + ':' + e.message; }
          window.DONE = true;
        })();
        "#,
    );
    let res: serde_json::Value = serde_json::from_str(&finish(&mut page, "close stream")).unwrap();
    assert_eq!(res["text"], json!("pending"), "{res}");
    assert_eq!(std::fs::read_to_string(&doc_path).unwrap(), "pending");

    // Aborted streams discard their data and leave the file untouched.
    js(
        &mut page,
        r#"
        window.DONE = false; window.RES = {};
        (async function () {
          try {
            var w = await window.__doc.createWritable();
            await w.write('discard me');
            window.__abort = w;
            RES.ready = true;
          } catch (e) { RES.error = (e && e.name) + ':' + e.message; }
          window.DONE = true;
        })();
        "#,
    );
    assert_eq!(finish(&mut page, "open abort stream"), "{\"ready\":true}");
    assert_eq!(std::fs::read_to_string(&doc_path).unwrap(), "pending");
    js(
        &mut page,
        r#"
        window.DONE = false; window.RES = {};
        (async function () {
          try {
            await window.__abort.abort();
            RES.text = await (await window.__doc.getFile()).text();
            RES.writeAfter = await window.__abort.write('x').then(function () { return 'ok'; }, function (e) { return e.name; });
          } catch (e) { RES.error = (e && e.name) + ':' + e.message; }
          window.DONE = true;
        })();
        "#,
    );
    let res: serde_json::Value = serde_json::from_str(&finish(&mut page, "abort stream")).unwrap();
    assert_eq!(res["text"], json!("pending"), "{res}");
    assert_eq!(res["writeAfter"], json!("TypeError"), "{res}");
    assert_eq!(std::fs::read_to_string(&doc_path).unwrap(), "pending");

    // External disk changes are visible through the still-open handle.
    std::fs::write(&doc_path, "external change").unwrap();
    js(
        &mut page,
        r#"
        window.DONE = false; window.RES = {};
        (async function () {
          try {
            RES.external = await (await window.__doc.getFile()).text();
          } catch (e) { RES.error = (e && e.name) + ':' + e.message; }
          window.DONE = true;
        })();
        "#,
    );
    let res: serde_json::Value = serde_json::from_str(&finish(&mut page, "external read")).unwrap();
    assert_eq!(res["external"], json!("external change"), "{res}");

    // write() accepts string, Blob, ArrayBuffer and typed arrays; seek,
    // truncate and keepExistingData affect the committed bytes.
    js(
        &mut page,
        r#"
        window.DONE = false; window.RES = {};
        (async function () {
          try {
            var f = window.__doc;
            var w = await f.createWritable();
            await w.write('0123456789');
            await w.seek(2);
            await w.write(new Blob(['AB']));
            await w.truncate(6);
            await w.write(new Uint8Array([33]).buffer);
            await w.write(new Uint8Array([63])); // '?'
            await w.close();
            RES.types = await (await f.getFile()).text();

            var w2 = await f.createWritable({ keepExistingData: true });
            await w2.seek(0);
            await w2.write('XYZ');
            await w2.close();
            RES.kept = await (await f.getFile()).text();

            // write params form and getWriter().
            var w3 = await f.createWritable();
            var writer = w3.getWriter();
            await writer.write({ type: 'write', data: 'hi' });
            await writer.write({ type: 'seek', position: 5 });
            await writer.write({ type: 'write', data: '!' });
            await writer.close();
            RES.params = await (await f.getFile()).text();

            // close() waits for writes even when callers do not await each write.
            var w4 = await f.createWritable();
            w4.write('a');
            w4.write(new Blob(['b']));
            w4.write(new Uint8Array([99]).buffer);
            await w4.close();
            RES.unawaited = await (await f.getFile()).text();
          } catch (e) { RES.error = (e && e.name) + ':' + e.message; }
          window.DONE = true;
        })();
        "#,
    );
    let res: serde_json::Value = serde_json::from_str(&finish(&mut page, "write forms")).unwrap();
    assert!(res.get("error").is_none(), "{res}");
    assert_eq!(res["types"], json!("01AB!?"), "{res}");
    assert_eq!(res["kept"], json!("XYZB!?"), "{res}");
    assert_eq!(res["params"], json!("hi\u{0}\u{0}\u{0}!"), "{res}");
    assert_eq!(res["unawaited"], json!("abc"), "{res}");

    let _ = std::fs::remove_dir_all(&storage);
}

fn find_file(dir: &Path, name: &str) -> PathBuf {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&cur) else { continue };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                stack.push(p);
            } else if p.file_name().and_then(|n| n.to_str()) == Some(name) {
                return p;
            }
        }
    }
    panic!("file {name} not found under {}", dir.display());
}

#[test]
fn opfs_directories_iteration_order_resolve_and_remove_entry() {
    let storage = temp_root("opfs-dirs");
    let mut page = load(&storage);
    js(
        &mut page,
        r#"
        window.DONE = false; window.RES = {};
        (async function () {
          try {
            var root = await navigator.storage.getDirectory();
            await root.getFileHandle('z.txt', { create: true });
            await root.getFileHandle('a.txt', { create: true });
            var sub = await root.getDirectoryHandle('sub', { create: true });
            var deep = await sub.getDirectoryHandle('deep', { create: true });
            var nested = await deep.getFileHandle('nested.txt', { create: true });
            var w = await nested.createWritable();
            await w.write('nested');
            await w.close();

            RES.resolveRoot = await root.resolve(deep);
            RES.resolveNested = await root.resolve(nested);
            RES.resolveSelf = await root.resolve(root);
            RES.resolveFile = await root.resolve(await root.getFileHandle('a.txt'));
            RES.resolveOutside = await sub.resolve(await root.getFileHandle('a.txt'));

            var keys = [];
            for await (var k of root.keys()) keys.push(k);
            RES.keys = keys;
            var vals = [];
            for await (var v of root.values()) vals.push(v.name + ':' + v.kind);
            RES.values = vals;
            var ents = [];
            for await (var pair of root.entries()) ents.push(pair[0] + ':' + pair[1].kind);
            RES.entries = ents;
            var direct = [];
            for await (var d of root) direct.push(d[0]);
            RES.direct = direct;

            RES.wrong1 = await root.getFileHandle('sub').then(function () { return 'ok'; }, function (e) { return e.name; });
            RES.wrong2 = await root.getDirectoryHandle('a.txt').then(function () { return 'ok'; }, function (e) { return e.name; });
            RES.wrongCreate = await root.getDirectoryHandle('a.txt', { create: true }).then(function () { return 'ok'; }, function (e) { return e.name; });
            RES.missingDir = await root.getDirectoryHandle('nope').then(function () { return 'ok'; }, function (e) { return e.name; });
            RES.badName = await root.getFileHandle('bad/name', { create: true }).then(function () { return 'ok'; }, function (e) { return e.name; });
            RES.nonRecursive = await root.removeEntry('sub').then(function () { return 'ok'; }, function (e) { return e.name; });
            RES.stillThere = await root.getDirectoryHandle('sub').then(function () { return 'yes'; }, function (e) { return e.name; });
            await root.removeEntry('sub', { recursive: true });
            RES.removedDir = await root.getDirectoryHandle('sub').then(function () { return 'yes'; }, function (e) { return e.name; });
            await root.removeEntry('a.txt');
            RES.removedFile = await root.getFileHandle('a.txt').then(function () { return 'yes'; }, function (e) { return e.name; });
            RES.removeMissing = await root.removeEntry('ghost').then(function () { return 'ok'; }, function (e) { return e.name; });
          } catch (e) { RES.error = (e && e.name) + ':' + e.message + '\n' + (e && e.stack); }
          window.DONE = true;
        })();
        "#,
    );
    let raw = finish(&mut page, "dirs");
    let res: serde_json::Value = serde_json::from_str(&raw).unwrap_or_else(|e| panic!("bad json {raw}: {e}"));
    assert!(res.get("error").is_none(), "{res}");
    assert_eq!(res["keys"], json!(["a.txt", "sub", "z.txt"]), "{res}");
    assert_eq!(res["values"], json!(["a.txt:file", "sub:directory", "z.txt:file"]), "{res}");
    assert_eq!(res["entries"], json!(["a.txt:file", "sub:directory", "z.txt:file"]), "{res}");
    assert_eq!(res["direct"], json!(["a.txt", "sub", "z.txt"]), "{res}");
    assert_eq!(res["resolveRoot"], json!(["sub", "deep"]), "{res}");
    assert_eq!(res["resolveNested"], json!(["sub", "deep", "nested.txt"]), "{res}");
    assert_eq!(res["resolveSelf"], json!([]), "{res}");
    assert_eq!(res["resolveFile"], json!(["a.txt"]), "{res}");
    assert_eq!(res["resolveOutside"], json!(null), "{res}");
    assert_eq!(res["wrong1"], json!("TypeMismatchError"), "{res}");
    assert_eq!(res["wrong2"], json!("TypeMismatchError"), "{res}");
    assert_eq!(res["wrongCreate"], json!("TypeMismatchError"), "{res}");
    assert_eq!(res["missingDir"], json!("NotFoundError"), "{res}");
    assert_eq!(res["badName"], json!("TypeError"), "{res}");
    assert_eq!(res["nonRecursive"], json!("InvalidModificationError"), "{res}");
    assert_eq!(res["stillThere"], json!("yes"), "{res}");
    assert_eq!(res["removedDir"], json!("NotFoundError"), "{res}");
    assert_eq!(res["removedFile"], json!("NotFoundError"), "{res}");
    assert_eq!(res["removeMissing"], json!("NotFoundError"), "{res}");

    let _ = std::fs::remove_dir_all(&storage);
}

#[test]
fn opfs_persists_across_reload_under_profile_storage() {
    let storage = temp_root("opfs-persist");
    {
        let mut page = load(&storage);
        js(
            &mut page,
            r#"
            window.DONE = false; window.RES = {};
            (async function () {
              try {
                var root = await navigator.storage.getDirectory();
                var dir = await root.getDirectoryHandle('keep', { create: true });
                var f = await dir.getFileHandle('note.txt', { create: true });
                var w = await f.createWritable();
                await w.write('persisted');
                await w.close();
                RES.ok = true;
              } catch (e) { RES.error = (e && e.name) + ':' + e.message; }
              window.DONE = true;
            })();
            "#,
        );
        let res: serde_json::Value = serde_json::from_str(&finish(&mut page, "persist write")).unwrap();
        assert_eq!(res["ok"], json!(true), "{res}");
    }
    assert!(storage.join("opfs").is_dir(), "OPFS root is under the profile storage directory");
    {
        let mut page = load(&storage);
        js(
            &mut page,
            r#"
            window.DONE = false; window.RES = {};
            (async function () {
              try {
                var root = await navigator.storage.getDirectory();
                var dir = await root.getDirectoryHandle('keep');
                var f = await dir.getFileHandle('note.txt');
                RES.text = await (await f.getFile()).text();
              } catch (e) { RES.error = (e && e.name) + ':' + e.message; }
              window.DONE = true;
            })();
            "#,
        );
        let res: serde_json::Value = serde_json::from_str(&finish(&mut page, "persist read")).unwrap();
        assert_eq!(res["text"], json!("persisted"), "{res}");
    }
    let _ = std::fs::remove_dir_all(&storage);
}

#[test]
fn picker_hooks_drive_real_reads_writes_and_cancel() {
    let root = temp_root("picker");
    let picked = root.join("picked");
    std::fs::create_dir_all(&picked).unwrap();
    let input = root.join("input.txt");
    let input2 = root.join("input2.txt");
    let save = root.join("saved.txt");
    std::fs::write(&input, "from-disk").unwrap();
    std::fs::write(&input2, "second").unwrap();
    std::fs::write(picked.join("inside.txt"), "inside").unwrap();

    let mut page = load(&root.join("profile"));

    // Hook an open picker; read the file and keep the handle.
    set_hook(
        &mut page,
        json!({
            "openFile": input.to_string_lossy(),
            "saveFile": save.to_string_lossy(),
            "directory": picked.to_string_lossy()
        }),
    );
    js(
        &mut page,
        r#"
        window.DONE = false; window.RES = {};
        (async function () {
          try {
            var handles = await showOpenFilePicker({
              types: [{ description: 'Text', accept: { 'text/plain': ['.txt'] } }],
              multiple: false,
              excludeAcceptAllOption: false
            });
            RES.count = handles.length;
            var h = handles[0];
            window.__open = h;
            RES.handle = [h.name, h.kind, h instanceof FileSystemFileHandle];
            RES.perm = [await h.queryPermission({ mode: 'read' }), await h.requestPermission({ mode: 'readwrite' })];
            var f = await h.getFile();
            RES.text = await f.text();
            RES.file = [f instanceof File, f.name, f.size];
          } catch (e) { RES.error = (e && e.name) + ':' + e.message; }
          window.DONE = true;
        })();
        "#,
    );
    let res: serde_json::Value = serde_json::from_str(&finish(&mut page, "open picker")).unwrap();
    assert!(res.get("error").is_none(), "{res}");
    assert_eq!(res["count"], json!(1), "{res}");
    assert_eq!(res["handle"], json!(["input.txt", "file", true]), "{res}");
    assert_eq!(res["perm"], json!(["granted", "granted"]), "{res}");
    assert_eq!(res["text"], json!("from-disk"), "{res}");
    assert_eq!(res["file"], json!([true, "input.txt", 9]), "{res}");

    // Changing the file on disk is visible through the open handle.
    std::fs::write(&input, "changed on disk").unwrap();
    js(
        &mut page,
        r#"
        window.DONE = false; window.RES = {};
        (async function () {
          try { RES.text = await (await window.__open.getFile()).text(); }
          catch (e) { RES.error = (e && e.name) + ':' + e.message; }
          window.DONE = true;
        })();
        "#,
    );
    let res: serde_json::Value = serde_json::from_str(&finish(&mut page, "re-read open handle")).unwrap();
    assert_eq!(res["text"], json!("changed on disk"), "{res}");

    // Save picker writes a new file on close, not before.
    js(
        &mut page,
        r#"
        window.DONE = false; window.RES = {};
        (async function () {
          try {
            var h = await showSaveFilePicker({ types: [{ description: 'Text', accept: { 'text/plain': ['.txt'] } }] });
            window.__save = h;
            RES.name = h.name;
            var w = await h.createWritable();
            await w.write('saved bytes');
            window.__saveW = w;
            RES.ready = true;
          } catch (e) { RES.error = (e && e.name) + ':' + e.message; }
          window.DONE = true;
        })();
        "#,
    );
    let res: serde_json::Value = serde_json::from_str(&finish(&mut page, "save picker")).unwrap();
    assert!(res.get("error").is_none(), "{res}");
    assert_eq!(res["name"], json!("saved.txt"), "{res}");
    assert!(!save.exists(), "save picker stream does not write before close");
    js(
        &mut page,
        r#"
        window.DONE = false; window.RES = {};
        (async function () {
          try {
            await window.__saveW.close();
            RES.text = await (await window.__save.getFile()).text();
          } catch (e) { RES.error = (e && e.name) + ':' + e.message; }
          window.DONE = true;
        })();
        "#,
    );
    let res: serde_json::Value = serde_json::from_str(&finish(&mut page, "save close")).unwrap();
    assert_eq!(res["text"], json!("saved bytes"), "{res}");
    assert_eq!(std::fs::read_to_string(&save).unwrap(), "saved bytes");

    // Directory picker exposes real directory operations.
    js(
        &mut page,
        r#"
        window.DONE = false; window.RES = {};
        (async function () {
          try {
            var dir = await showDirectoryPicker();
            RES.dir = [dir.name, dir.kind, dir instanceof FileSystemDirectoryHandle];
            var existing = await dir.getFileHandle('inside.txt');
            RES.inside = await (await existing.getFile()).text();
            var f = await dir.getFileHandle('from-picker.txt', { create: true });
            var w = await f.createWritable();
            await w.write(new Uint8Array([112, 105, 99, 107]));
            await w.write('er');
            await w.close();
            RES.written = await (await f.getFile()).text();
            await dir.removeEntry('inside.txt');
            RES.removed = await dir.getFileHandle('inside.txt').then(function () { return 'yes'; }, function (e) { return e.name; });
            RES.resolve = await dir.resolve(f);
          } catch (e) { RES.error = (e && e.name) + ':' + e.message; }
          window.DONE = true;
        })();
        "#,
    );
    let res: serde_json::Value = serde_json::from_str(&finish(&mut page, "directory picker")).unwrap();
    assert!(res.get("error").is_none(), "{res}");
    assert_eq!(res["dir"], json!(["picked", "directory", true]), "{res}");
    assert_eq!(res["inside"], json!("inside"), "{res}");
    assert_eq!(res["written"], json!("picker"), "{res}");
    assert_eq!(res["removed"], json!("NotFoundError"), "{res}");
    assert_eq!(res["resolve"], json!(["from-picker.txt"]), "{res}");
    assert_eq!(std::fs::read_to_string(picked.join("from-picker.txt")).unwrap(), "picker");
    assert!(!picked.join("inside.txt").exists());

    // multiple and wrong-kind/missing errors.
    set_hook(
        &mut page,
        json!({ "openFiles": [input.to_string_lossy(), input2.to_string_lossy()] }),
    );
    js(
        &mut page,
        r#"
        window.DONE = false; window.RES = {};
        (async function () {
          try {
            var many = await showOpenFilePicker({ multiple: true });
            RES.many = many.map(function (h) { return h.name; });
            var one = await showOpenFilePicker({ multiple: false });
            RES.one = one.length;
          } catch (e) { RES.error = (e && e.name) + ':' + e.message; }
          window.DONE = true;
        })();
        "#,
    );
    let res: serde_json::Value = serde_json::from_str(&finish(&mut page, "multiple picker")).unwrap();
    assert_eq!(res["many"], json!(["input.txt", "input2.txt"]), "{res}");
    assert_eq!(res["one"], json!(1), "{res}");

    set_hook(&mut page, json!({ "openFile": root.join("missing.txt").to_string_lossy() }));
    js(
        &mut page,
        r#"
        window.DONE = false; window.RES = {};
        (async function () {
          RES.notFound = await showOpenFilePicker().then(function () { return 'ok'; }, function (e) { return e.name; });
          window.DONE = true;
        })();
        "#,
    );
    let res: serde_json::Value = serde_json::from_str(&finish(&mut page, "missing picker")).unwrap();
    assert_eq!(res["notFound"], json!("NotFoundError"), "{res}");

    set_hook(&mut page, json!({ "saveFile": picked.to_string_lossy(), "directory": input.to_string_lossy() }));
    js(
        &mut page,
        r#"
        window.DONE = false; window.RES = {};
        (async function () {
          RES.saveWrong = await showSaveFilePicker().then(function () { return 'ok'; }, function (e) { return e.name; });
          RES.dirWrong = await showDirectoryPicker().then(function () { return 'ok'; }, function (e) { return e.name; });
          window.DONE = true;
        })();
        "#,
    );
    let res: serde_json::Value = serde_json::from_str(&finish(&mut page, "wrong kind picker")).unwrap();
    assert_eq!(res["saveWrong"], json!("TypeMismatchError"), "{res}");
    assert_eq!(res["dirWrong"], json!("TypeMismatchError"), "{res}");

    // Scripted cancellation rejects with AbortError for every picker.
    set_hook(&mut page, json!({ "cancel": true }));
    js(
        &mut page,
        r#"
        window.DONE = false; window.RES = {};
        (async function () {
          RES.open = await showOpenFilePicker().then(function () { return 'ok'; }, function (e) { return e.name; });
          RES.save = await showSaveFilePicker().then(function () { return 'ok'; }, function (e) { return e.name; });
          RES.dir = await showDirectoryPicker().then(function () { return 'ok'; }, function (e) { return e.name; });
          window.DONE = true;
        })();
        "#,
    );
    let res: serde_json::Value = serde_json::from_str(&finish(&mut page, "cancel picker")).unwrap();
    assert_eq!(res["open"], json!("AbortError"), "{res}");
    assert_eq!(res["save"], json!("AbortError"), "{res}");
    assert_eq!(res["dir"], json!("AbortError"), "{res}");

    set_hook(&mut page, json!({ "cancelOpen": true, "saveFile": save.to_string_lossy() }));
    js(
        &mut page,
        r#"
        window.DONE = false; window.RES = {};
        (async function () {
          RES.open = await showOpenFilePicker().then(function () { return 'ok'; }, function (e) { return e.name; });
          RES.save = await showSaveFilePicker().then(function (h) { return h.name; }, function (e) { return e.name; });
          window.__veyraFilePicker = undefined;
          RES.noHook = await showOpenFilePicker().then(function () { return 'ok'; }, function (e) { return e.name; });
          window.DONE = true;
        })();
        "#,
    );
    let res: serde_json::Value = serde_json::from_str(&finish(&mut page, "cancel open picker")).unwrap();
    assert_eq!(res["open"], json!("AbortError"), "{res}");
    assert_eq!(res["save"], json!("saved.txt"), "{res}");
    assert_eq!(res["noHook"], json!("AbortError"), "{res}");

    let _ = std::fs::remove_dir_all(&root);
}
