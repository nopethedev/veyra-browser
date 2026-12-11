//! `veyra://settings` is a real document with a bridge to the browser: the
//! extension rows it draws come from the live extension host, and a control
//! changes the same state a navigation reads. The two toggles are honoured on
//! the next load: the JavaScript sandbox stops page scripts, and user scripts
//! are read from the folder and matched by `@match`.

use std::path::{Path, PathBuf};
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

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("veyra-settings-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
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

    let browser = Browser::new(Size::new(800.0, 600.0));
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

    let browser = Browser::new(Size::new(800.0, 600.0));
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
}
