//! Phase 1a extension acceptance: an unpacked MV3 fixture must modify the page
//! through an isolated content world, round-trip a message to its background
//! runtime, and persist `storage.local` across a browser restart.

use std::path::{Path, PathBuf};
use std::time::Duration;

use veyra_common::Size;
use veyra_engine::{Browser, LoadOptions, Page};

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mv3-probe")
}

fn fixture_mv2() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mv2-probe")
}

fn fixture_event() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mv2-event")
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "veyra-ext-{}-{name}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn page_url(dir: &Path) -> String {
    let path = dir.join("page.html");
    std::fs::write(
        &path,
        r#"<!doctype html><html><body><p id="page">page</p>
        <script>window.__veyraPageGlobal = "page-only";</script>
        </body></html>"#,
    )
    .unwrap();
    format!("file://{}", path.display())
}

fn eval(page: &mut Page, script: &str) -> String {
    let value = page.js.eval_script(script).expect("page script failed");
    page.js.to_string(&value).expect("result is not a string")
}

fn open_with_extension(profile: &Path, url: &str) -> (Browser, String, String) {
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(profile.to_path_buf());
    let id = browser.load_extension(fixture()).expect("fixture loads");
    let errors = browser.extension_errors();
    assert!(errors.is_empty(), "extension errors: {errors:?}");
    browser.open(url);
    let (url, _) = (url.to_string(), ());
    (browser, id, url)
}

#[test]
fn fixture_isolated_dom_and_message_round_trip() {
    let dir = scratch("slice");
    let url = page_url(&dir);
    let (mut browser, id, _) = open_with_extension(&dir.join("profile.tsv"), &url);
    let page = browser.active_page_mut().expect("active page");
    page.pump();

    // Visible content-script mutation.
    assert_eq!(
        eval(
            page,
            "document.getElementById('veyra-extension-probe') !== null",
        ),
        "true"
    );
    assert_eq!(
        eval(
            page,
            "document.getElementById('veyra-extension-probe').textContent",
        ),
        "content script: Veyra MV3 Probe"
    );

    // The content script read the page DOM and round-tripped through the
    // background runtime synchronously in this slice.
    assert_eq!(
        eval(
            page,
            "document.documentElement.getAttribute('data-veyra-ext-reply')",
        ),
        "pong"
    );
    assert_eq!(
        eval(
            page,
            "document.documentElement.getAttribute('data-veyra-ext-id')",
        ),
        id
    );
    assert_eq!(
        eval(
            page,
            "document.documentElement.getAttribute('data-veyra-ext-manifest')",
        ),
        "Veyra MV3 Probe"
    );
    assert_eq!(
        eval(
            page,
            "document.documentElement.getAttribute('data-veyra-ext-url')",
        ),
        format!("chrome-extension://{id}/content.js")
    );
    assert_eq!(
        eval(
            page,
            "document.documentElement.getAttribute('data-veyra-ext-background')",
        ),
        "cooperative-emulation"
    );

    // Isolation one way: page globals are invisible to both the content world
    // and the background world.
    assert_eq!(
        eval(
            page,
            "document.documentElement.getAttribute('data-veyra-ext-page-global')",
        ),
        "undefined"
    );
    assert_eq!(
        eval(
            page,
            "document.documentElement.getAttribute('data-veyra-ext-background-page-global')",
        ),
        "undefined"
    );

    // Isolation the other way: the extension's global is invisible to page JS.
    assert_eq!(eval(page, "typeof window.__veyraExtensionGlobal"), "undefined");
    assert_eq!(eval(page, "window.__veyraPageGlobal"), "page-only");
    assert_eq!(
        eval(
            page,
            "document.documentElement.getAttribute('data-veyra-ext-visits')",
        ),
        "1"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn background_suspends_and_wakes_on_a_message() {
    let dir = scratch("wake");
    let url = page_url(&dir);
    let (mut browser, id, _) = open_with_extension(&dir.join("profile.tsv"), &url);
    {
        let host = browser.extensions.clone();
        host.borrow_mut().set_idle_timeout(Duration::ZERO);
        host.borrow_mut().tick();
        assert!(!host.borrow().instance(&id).unwrap().background_running);
    }

    let page = browser.active_page_mut().unwrap();
    page.pump();
    // The content world still has the bridge after suspension. Sending a
    // message must re-evaluate the background script and register its listener
    // again before the message is delivered.
    page.extension_worlds[0]
        .js
        .eval_script(
            "chrome.runtime.sendMessage({type:'ping'}, function(r){             document.documentElement.setAttribute('data-veyra-ext-wake', r.reply);             });",
        )
        .expect("wake message sends");
    assert_eq!(
        eval(
            page,
            "document.documentElement.getAttribute('data-veyra-ext-wake')",
        ),
        "pong"
    );
    assert!(browser.extensions.borrow().instance(&id).unwrap().background_running);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn storage_local_survives_a_browser_restart() {
    let dir = scratch("storage");
    let url = page_url(&dir);
    let profile = dir.join("profile.tsv");

    let (mut first, _, _) = open_with_extension(&profile, &url);
    {
        let page = first.active_page_mut().unwrap();
        page.pump();
        assert_eq!(
            eval(
                page,
                "document.documentElement.getAttribute('data-veyra-ext-visits')",
            ),
            "1"
        );
    }
    drop(first);

    let (mut second, _, _) = open_with_extension(&profile, &url);
    {
        let page = second.active_page_mut().unwrap();
        page.pump();
        assert_eq!(
            eval(
                page,
                "document.documentElement.getAttribute('data-veyra-ext-visits')",
            ),
            "2"
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn extension_csp_blocks_eval_and_new_function() {
    let dir = scratch("csp");
    let url = page_url(&dir);
    let (mut browser, _, _) = open_with_extension(&dir.join("profile.tsv"), &url);
    let page = browser.active_page_mut().unwrap();
    page.pump();
    // Content worlds are the only place a test can reach the extension bridge;
    // the fixture itself must not depend on dynamic code.
    let world = &mut page.extension_worlds[0].js;
    assert!(world.eval_source("1 + 1").is_err());
    let ctor = world
        .eval_script("typeof Function")
        .expect("Function lookup works");
    assert_eq!(world.to_string(&ctor).unwrap(), "function");
    assert!(world.eval_script("new Function('return 1')()").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn manifest_only_page_load_is_unaffected() {
    // Keep a plain page load in this test file so the extension tests cannot
    // hide a regression in the ordinary content path.
    let dir = scratch("plain");
    let mut page = Page::load(&page_url(&dir), LoadOptions::default());
    page.pump();
    assert_eq!(
        eval(&mut page, "document.getElementById('page').textContent"),
        "page"
    );
    let _ = std::fs::remove_dir_all(&dir);
}


#[test]
fn mv2_persistent_background_and_async_response() {
    let dir = scratch("mv2");
    let url = page_url(&dir);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    let id = browser.load_extension(fixture_mv2()).expect("MV2 fixture loads");
    assert!(browser.extension_errors().is_empty(), "{:?}", browser.extension_errors());
    browser.open(&url);
    // The first pump evaluates the content script and posts to the port; the
    // browser tick runs the background port's timer, and the next pump
    // delivers the reply back to the content world.
    for _ in 0..4 {
        browser.poll();
        if let Some(page) = browser.active_page_mut() {
            page.pump();
        }
    }
    {
        let page = browser.active_page_mut().expect("active page");
        page.pump();
        assert_eq!(
            eval(page, "document.getElementById('veyra-mv2-probe').textContent"),
            "content script: Veyra MV2 Persistent Probe"
        );
        assert_eq!(
            eval(page, "document.documentElement.getAttribute('data-veyra-mv2-reply')"),
            "mv2-pong"
        );
        assert_eq!(
            eval(page, "document.documentElement.getAttribute('data-veyra-mv2-kind')"),
            "mv2-persistent"
        );
        assert_eq!(
            eval(page, "document.documentElement.getAttribute('data-veyra-mv2-manifest-version')"),
            "2"
        );
        assert_eq!(
            eval(page, "document.documentElement.getAttribute('data-veyra-port-message')"),
            "welcome:probe-port"
        );
    }
    {
        let host = browser.extensions.clone();
        host.borrow_mut().set_idle_timeout(Duration::ZERO);
        host.borrow_mut().tick();
        assert!(
            host.borrow().instance(&id).unwrap().background_running,
            "persistent MV2 background must not be suspended"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mv2_event_page_suspends_and_wakes() {
    let dir = scratch("event");
    let url = page_url(&dir);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    let id = browser.load_extension(fixture_event()).expect("event fixture loads");
    browser.open(&url);
    {
        let page = browser.active_page_mut().unwrap();
        page.pump();
        assert_eq!(
            eval(page, "document.documentElement.getAttribute('data-veyra-event-reply')"),
            "event-pong"
        );
        assert_eq!(
            eval(page, "document.documentElement.getAttribute('data-veyra-event-kind')"),
            "mv2-event-page"
        );
    }
    {
        let host = browser.extensions.clone();
        host.borrow_mut().set_idle_timeout(Duration::ZERO);
        host.borrow_mut().tick();
        assert!(!host.borrow().instance(&id).unwrap().background_running);
    }
    {
        let page = browser.active_page_mut().unwrap();
        page.extension_worlds[0]
            .js
            .eval_script(
                "chrome.runtime.sendMessage({type:'event-ping'}, function(r){ \
                 document.documentElement.setAttribute('data-veyra-event-wake', r.reply); });",
            )
            .expect("wake message sends");
        assert_eq!(
            eval(page, "document.documentElement.getAttribute('data-veyra-event-wake')"),
            "event-pong"
        );
    }
    assert!(browser.extensions.borrow().instance(&id).unwrap().background_running);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn manager_installs_two_disables_and_uninstalls_without_clobbering() {
    let dir = scratch("manager");
    let url = page_url(&dir);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    let mv3 = browser.load_extension(fixture()).expect("MV3 fixture loads");
    let mv2 = browser.load_extension(fixture_mv2()).expect("MV2 fixture loads");
    assert_ne!(mv3, mv2);
    let listed = browser.extensions();
    assert_eq!(listed.len(), 2, "{listed:?}");
    assert!(listed.iter().all(|e| e.enabled));
    assert!(listed.iter().any(|e| e.name == "Veyra MV3 Probe"));
    assert!(listed.iter().any(|e| e.name == "Veyra MV2 Persistent Probe"));

    assert!(browser.set_extension_enabled(&mv2, false));
    browser.open(&url);
    {
        let page = browser.active_page_mut().unwrap();
        page.pump();
        assert_eq!(
            eval(page, "document.getElementById('veyra-extension-probe') !== null"),
            "true"
        );
        assert_eq!(
            eval(page, "document.getElementById('veyra-mv2-probe') === null"),
            "true"
        );
    }
    assert!(!browser.extensions().iter().find(|e| e.id == mv2).unwrap().enabled);

    assert!(browser.set_extension_enabled(&mv2, true));
    assert!(browser.uninstall_extension(&mv3));
    assert!(!browser.uninstall_extension(&mv3), "second uninstall is a no-op");
    let listed = browser.extensions();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, mv2);

    browser.open(&url);
    {
        let page = browser.active_page_mut().unwrap();
        page.pump();
        assert_eq!(
            eval(page, "document.getElementById('veyra-extension-probe') === null"),
            "true"
        );
        assert_eq!(
            eval(page, "document.getElementById('veyra-mv2-probe') !== null"),
            "true"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}
