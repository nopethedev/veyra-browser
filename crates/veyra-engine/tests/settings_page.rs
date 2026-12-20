//! `veyra://settings` is a real document with a bridge to the browser: the
//! extension rows it draws come from the live extension host, and a control
//! changes the same state a navigation reads. The two toggles are honoured on
//! the next load: the JavaScript sandbox stops page scripts, and user scripts
//! are read from the folder and matched by `@match`.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use veyra_common::Size;
use veyra_engine::settings::Settings;
use veyra_engine::{Browser, Page};
use veyra_net::testserver::{Route, TestServer};

fn eval(page: &mut Page, script: &str) -> String {
    match page.js.eval_script(script) {
        Ok(v) => page.js.to_string(&v).unwrap_or_else(|e| format!("<{e}>")),
        Err(e) => format!("<JS error: {e}>"),
    }
}

/// Serializes HOME changes: the tests in this binary run in parallel, and
/// every one of them must start with HOME pointing at its own scratch tree so
/// Browser::new never reads or writes the real ~/.veyra/settings.tsv.
static HOME_LOCK: Mutex<()> = Mutex::new(());

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("veyra-settings-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Point HOME at `dir` until the returned guard is dropped, restoring the old
/// value afterwards. Keep the guard alive for the whole test.
fn temp_home(dir: &Path) -> (std::sync::MutexGuard<'static, ()>, Option<OsString>) {
    let guard = HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var_os("HOME");
    std::env::set_var("HOME", dir);
    (guard, previous)
}

fn restore_home(previous: Option<OsString>) {
    match previous {
        Some(value) => std::env::set_var("HOME", value),
        None => std::env::remove_var("HOME"),
    }
}

fn settle(browser: &mut Browser) {
    for _ in 0..200 {
        if browser.poll() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    if let Some(page) = browser.active_page_mut() {
        page.run_event_loop_for(200);
    }
}

fn load(mut browser: Browser, url: &str) -> Browser {
    browser.open(url);
    settle(&mut browser);
    browser
}

#[test]
fn the_settings_page_lists_toggles_and_removes_a_live_extension() {
    let dir = scratch("extensions");
    let (_home, previous_home) = temp_home(&dir);
    let mut browser = Browser::new(Size::new(1000.0, 700.0));
    browser.profile = Some(dir.join("profile.tsv"));
    browser.load_profile();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mv3-probe");
    let id = browser.load_extension(&fixture).expect("extension installs");

    let mut browser = load(browser, "veyra://settings");
    let page = browser.active_page_mut().unwrap();
    assert_eq!(eval(page, "document.title"), "Veyra settings");
    // The header is the chrome://settings shape: the brand and the title.
    assert_eq!(
        eval(page, "document.querySelector('header h1').textContent"),
        "Veyra Settings"
    );
    // A sidebar row per section, and only the first pane is shown.
    assert_eq!(eval(page, "document.querySelectorAll('nav .nav').length"), "8");
    assert_eq!(
        eval(page, "document.getElementById('pane-appearance').className"),
        "pane on"
    );
    // The bridge is the only path to these natives.
    assert_eq!(eval(page, "typeof window.veyra"), "object");
    assert_eq!(eval(page, "veyra.listExtensions().length"), "1");
    assert_eq!(eval(page, "veyra.listExtensions()[0].id"), id);
    // The page draws the rows it fetched, not a placeholder.
    assert_eq!(eval(page, "document.querySelectorAll('#extensions .row').length"), "1");
    assert!(
        eval(page, "document.getElementById('extensions').textContent").contains("MV3 Probe"),
        "the extension row shows its name"
    );
    assert!(
        eval(page, "veyra.getSettings().userScriptsDir").contains("user-scripts"),
        "the page shows the folder its scripts come from"
    );
    assert_eq!(eval(page, "veyra.getSettings().blockScripts"), "false");

    // A toggle from the page changes the host, not a copy of it.
    assert_eq!(
        eval(&mut browser.active_page_mut().unwrap(), &format!("veyra.setExtensionEnabled('{id}', false)")),
        "true"
    );
    assert!(!browser.extensions()[0].enabled, "disabling the extension reaches the host");

    // And the setting persists next to the profile file.
    let page = browser.active_page_mut().unwrap();
    assert_eq!(eval(page, "veyra.setSetting('blockScripts', true).blockScripts"), "true");
    let saved = std::fs::read_to_string(dir.join("settings.tsv")).unwrap();
    assert!(saved.contains("block_scripts=1"), "settings.tsv holds the toggle: {saved:?}");
    let restored = Settings::load(Some(dir.join("settings.tsv")));
    assert!(restored.block_scripts, "the toggle survives a reload");

    let page = browser.active_page_mut().unwrap();
    assert_eq!(eval(page, &format!("veyra.uninstallExtension('{id}')")), "true");
    assert_eq!(eval(page, "veyra.listExtensions().length"), "0");
    assert!(browser.extensions().is_empty(), "the extension is gone from the host");
    drop(_home);
    restore_home(previous_home);
}

#[test]
fn the_javascript_sandbox_stops_page_scripts_for_the_next_load() {
    let server = TestServer::start(vec![Route::new(
        "/page",
        200,
        "text/html",
        "<!doctype html><title>sandbox</title><script>window.__ran = 1;</script><p>text</p>",
    )]);
    let url = server.url("/page");

    let dir = scratch("sandbox");
    let (_home, previous_home) = temp_home(&dir);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    browser.load_profile();
    let mut browser = load(browser, &url);
    assert_eq!(eval(browser.active_page_mut().unwrap(), "window.__ran"), "1");

    browser.settings.borrow_mut().block_scripts = true;
    let url = url.clone();
    let mut browser = load(browser, &url);
    let page = browser.active_page_mut().unwrap();
    assert_eq!(eval(page, "window.__ran"), "undefined", "the sandbox stops the page script");
    assert_eq!(page.scripts_run, 0);

    // The settings page is chrome: its own controls still work with the
    // sandbox on, so the setting can be turned off again.
    let mut browser = load(browser, "veyra://settings");
    let page = browser.active_page_mut().unwrap();
    assert_eq!(eval(page, "document.querySelectorAll('#extensions .row').length"), "0");
    assert_eq!(eval(page, "document.getElementById('blockScripts').checked"), "true");

    // Off again: the same document runs its script.
    browser.settings.borrow_mut().block_scripts = false;
    let mut browser = load(browser, &url);
    assert_eq!(eval(browser.active_page_mut().unwrap(), "window.__ran"), "1");
    drop(_home);
    restore_home(previous_home);
}

#[test]
fn user_scripts_run_before_page_scripts_and_respect_their_match() {
    let dir = scratch("user-scripts");
    std::fs::create_dir_all(dir.join("user-scripts")).unwrap();
    std::fs::write(
        dir.join("user-scripts/marker.user.js"),
        "// ==UserScript==\n// @name Marker\n// @match http://*/*\n// ==/UserScript==\nwindow.__userScript = 42;\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("user-scripts/never.user.js"),
        "// ==UserScript==\n// @name Never\n// @match https://example.invalid/*\n// ==/UserScript==\nwindow.__wrongHost = 1;\n",
    )
    .unwrap();

    let server = TestServer::start(vec![Route::new(
        "/page",
        200,
        "text/html",
        "<!doctype html><title>user scripts</title><script>window.__pageSaw = window.__userScript;</script><p>text</p>",
    )]);
    let url = server.url("/page");

    let (_home, previous_home) = temp_home(&dir);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    browser.load_profile();
    browser.settings.borrow_mut().user_scripts_dir = dir.join("user-scripts");
    let mut browser = load(browser, &url);
    let page = browser.active_page_mut().unwrap();
    assert_eq!(eval(page, "window.__userScript"), "42");
    // The script ran first: the page's own script already sees the value.
    assert_eq!(eval(page, "window.__pageSaw"), "42");
    assert_eq!(eval(page, "window.__wrongHost"), "undefined");

    // The toggle stops them without deleting the files.
    browser.settings.borrow_mut().user_scripts = false;
    let mut browser = load(browser, &url);
    assert_eq!(eval(browser.active_page_mut().unwrap(), "window.__userScript"), "undefined");
    assert!(dir.join("user-scripts/marker.user.js").exists());
    drop(_home);
    restore_home(previous_home);
}

/// Copies the MV3 probe fixture into `dir` so a picker can load it.
fn copy_fixture(dir: &Path) -> PathBuf {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mv3-probe");
    std::fs::create_dir_all(dir).unwrap();
    for name in ["manifest.json", "background.js", "content.js"] {
        std::fs::copy(src.join(name), dir.join(name)).unwrap();
    }
    dir.to_path_buf()
}

/// Press a key on the focused list the way a keyboard does.
fn key(page: &mut Page, key: &str) {
    let js = format!(
        "document.getElementById('extList').dispatchEvent(new KeyboardEvent('keydown', {{ key: {key:?}, bubbles: true }}))"
    );
    let _ = eval(page, &js);
}

#[test]
fn the_folder_browser_lists_folders_and_loads_a_folder_with_keys() {
    let dir = scratch("picker");
    let home = dir.join("home");
    std::fs::create_dir_all(home.join("alpha")).unwrap();
    copy_fixture(&home.join("probe"));
    std::fs::write(home.join("notes.txt"), "not a folder").unwrap();
    std::fs::create_dir_all(home.join(".hidden")).unwrap();
    let start = home.display().to_string();

    let (_home, previous_home) = temp_home(&home);
    let mut browser = Browser::new(Size::new(1000.0, 700.0));
    browser.profile = Some(dir.join("profile.tsv"));
    browser.load_profile();
    let mut browser = load(browser, "veyra://settings");
    let page = browser.active_page_mut().unwrap();
    eval(page, "document.getElementById('nav-extensions').click()");

    // Folders only, dot folders hidden, sorted, manifest flagged, parent given.
    let listing = eval(
        page,
        &format!(
            "(function(){{var r=window.veyra.browseExtensionsFolder({start:?});\
             return r.ok + '|' + r.path + '|' + r.entries.map(function(e){{return e.name + (e.manifest?':1':':0');}}).join(',');}})()"
        ),
    );
    assert_eq!(
        listing,
        format!("true|{start}|alpha:0,probe:1"),
        "listing: {listing}"
    );

    // An empty path starts at home.
    let home_start = eval(
        page,
        "(function(){var r=window.veyra.browseExtensionsFolder('');return r.ok?r.path:'none';})()",
    );
    if let Some(expected) = std::env::var_os("HOME") {
        assert_eq!(
            home_start,
            std::fs::canonicalize(expected).unwrap().display().to_string(),
            "the picker starts at home"
        );
    }

    // A folder that is not there gives the reason the pane shows.
    let missing = eval(
        page,
        &format!(
            "(function(){{var r=window.veyra.browseExtensionsFolder({:?});return r.ok+'|'+r.reason;}})()",
            home.join("nope").display().to_string()
        ),
    );
    assert!(missing.starts_with("false|cannot read"), "missing: {missing}");
    assert!(missing.contains("not there"), "missing: {missing}");

    // The pane's Browse button starts at home, which temp_home() already
    // points at the test tree for the whole test.
    eval(page, "document.getElementById('extBrowse').click()");
    let first = eval(
        page,
        "document.getElementById('extBrowser').hidden + '|' + document.querySelectorAll('.britem').length + '|' + document.querySelector('.britem.sel').textContent",
    );
    assert!(first.starts_with("false|2|alpha"), "browser: {first}");

    // The first row is "alpha", which has no manifest: Enter opens it.
    key(page, "Enter");
    let opened = eval(
        page,
        "document.querySelectorAll('.britem').length + '|' + document.querySelector('.brpath').textContent",
    );
    assert!(opened.starts_with("0|"), "alpha has no folders: {opened}");
    assert!(opened.ends_with("alpha"), "opened: {opened}");

    // Backspace goes up, ArrowDown moves to "probe", Enter loads it because
    // the folder holds a manifest.json.
    key(page, "Backspace");
    key(page, "ArrowDown");
    key(page, "Enter");
    let loaded = eval(
        page,
        "window.veyra.listExtensions().length + '|' + document.getElementById('extBrowser').hidden + '|' + document.getElementById('extMessageText').textContent",
    );
    assert!(loaded.starts_with("1|true|Loaded "), "loaded: {loaded}");

    // Esc closes the browser without changing anything.
    eval(page, "document.getElementById('extBrowse').click()");
    key(page, "Escape");
    let closed = eval(page, "String(document.getElementById('extBrowser').hidden)");
    assert_eq!(closed, "true");
    drop(_home);
    restore_home(previous_home);
    let _ = std::fs::remove_dir_all(&dir);
}
