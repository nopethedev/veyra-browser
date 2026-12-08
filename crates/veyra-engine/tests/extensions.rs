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
