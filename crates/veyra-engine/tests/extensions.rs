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

const TEST_CRX_KEY: &str = "-----BEGIN PRIVATE KEY-----
MIIEvAIBADANBgkqhkiG9w0BAQEFAASCBKYwggSiAgEAAoIBAQCzr0PJOXusEY4h
YmCdrjYxLTbHDR+PSA/bTJy2oj9WBKVN5wQHyDFniUIaLNMJQFfEdvzCS+QzoSgX
JW1LkA0gzu4zh9emE4M1J4ktXBJHHLDU1lt/lSBgjiX4tEBBNeqXKy82WV2hj0mW
4kB8W9uNT8Z+xALdi7XmmjBE90fNI5IobHS3+2OT1zYur3kHN0kz3YUPoOLkVtc/
bTSkD6Lsa6irWGrpUDVt43XQVN9x3xJXUqDfF2EonOPf22gQKMBIfDw5lvJMoQrm
0O8Sdu79rVVlOWwkfDT8xkCdgVh/bIr+T9TFdESYQhxUTGNYfH5fuiUx2G/X1KHN
njnKu1nnAgMBAAECggEAHdLXqnI1umVI36D82PnNxDMf+2vh3XNK282x2TJsLB0l
9ByFnmZg+jFdsmCBlUXZC3frE14V/hJ1SATjSNPGX2Kum15PByFdTsOa0NeOWmqY
WHX3xoum+GpqQlxl/yzcHMPYgz8pUPkqcAu/mPnaIsX8npUZcKeRb+QPDPNfjIcK
LLgCjEGJ0hMW1XXMymk/LnrmXpl/uK8FCBUzKjvlzxXaTDSegsWai01DTmMfrc2S
oWb6CsmuK7YOXkNF8pMTd55cwT/9xMipnh/jN8aKJdX21CnyKk7gExbmAK0YVZa1
womXm+3tjGMcfRNJ0jV0o4ECSAUFP6aphbIP0oKp6QKBgQDymU2TQiCvvAY/onam
faptw0jufFj/rWAyLiFXG0WteAohzpydhylywlKkytudAzIHve6/z3K4MjvKuwGM
qU6BVoV9xNFy84zByxWqDdP/XuyubR2rHhrle10TvnK8UC1LqoQ4PTg43Sg7p8w9
Y91XqybuUfHcl3dnwyV3vRv1kwKBgQC9nEOin/yfKFJpoEwxdmZvXDqimvjJ3SFz
7NoJ/xRXpgvwS5U2Yox+EcfHV10MSAC+RwtjECrgxOOKPjjEPVZRjWu5l/gkpsWj
wJwiH9sZUHlr2v5mFvKKYbfpXGg6pERmq85SgwlXYwEBL6vUpeJymNwZCEFTWvHL
sfHisp5+3QKBgFbnrg+Dj9wEOiTPmTt5JvVdEKJGL0egHya6ubzPiz1iFBcaQaZ4
xdNTY3GfLd7oRyLY2k8iDFGJxTuRlDOEbxgMG5P7TqCkOJcvnhomC/yeT6EIe6lS
BoaQk74/6jAldKR3eBgBbkOIjiIYsSSIwsDmEfMrrb29EMw97w0e1IY7AoGAeL53
+6mx75B32revjZf+Z0/uLvpNEA93bCEaQF9ljuM4mw8mt/lNykJ8XB7wLA/2GTWY
tL7o7zWySKiS8bS1sT1Dqm5yILTrCvpu8vQiTB6JE/vjIRPf4+uSeFLWNPHCdTdX
Lggv/KwZSa4X2FTCvYNGNdKh9vjlHXf1tw1UDSkCgYAblUzvf3376RFZPpYFywmX
LZGAvGplEUU3+K4gn+Id0YLrZ0yu4rV/WgYZJGvboC4ZlV1bRBuvk2fiwMeWvK50
9qKT1SD+DltIuufky8Ey4/Q3S4iHA5mQb+L9e6uEaKcEhFnPlpt5aRPDeb2XL+Q5
4p7JFkx3fD2fvEjF2kTc3g==
-----END PRIVATE KEY-----";

fn crx_fixture() -> veyra_ext::fixture::FixtureCrx {
    let manifest = br#"{
      "manifest_version": 3,
      "name": "Veyra CRX Probe",
      "version": "1.0.0",
      "background": {"service_worker": "background.js"},
      "content_scripts": [{"matches": ["<all_urls>"], "js": ["content.js"]}]
    }"#;
    let content = br#"document.documentElement.setAttribute('data-crx-id', chrome.runtime.id);
document.documentElement.setAttribute('data-crx-name', chrome.runtime.getManifest().name);"#;
    veyra_ext::fixture::make_crx(
        TEST_CRX_KEY,
        &[
            ("manifest.json", &manifest[..]),
            ("background.js", &b"chrome.runtime.id;"[..]),
            ("content.js", &content[..]),
        ],
    )
    .expect("signed fixture")
}

#[test]
fn crx_install_verifies_signature_and_runs_the_package() {
    let dir = scratch("crx");
    let url = page_url(&dir);
    let fixture = crx_fixture();
    let crx_path = dir.join("probe.crx");
    std::fs::write(&crx_path, &fixture.bytes).unwrap();
    let profile = dir.join("profile.tsv");

    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(profile.clone());
    let id = browser.load_extension(&crx_path).expect("CRX installs");
    assert_eq!(id, fixture.id, "ID must be derived from the signing key");
    assert!(id.chars().all(|c| ('a'..='p').contains(&c)));
    assert!(browser.extension_errors().is_empty(), "{:?}", browser.extension_errors());
    // The package is extracted under the profile, not left in a temp staging dir.
    let installed = dir.join("extensions").join(&id).join("manifest.json");
    assert!(installed.is_file(), "missing {}", installed.display());

    browser.open(&url);
    let page = browser.active_page_mut().expect("active page");
    page.pump();
    assert_eq!(
        eval(page, "document.documentElement.getAttribute('data-crx-id')"),
        id
    );
    assert_eq!(
        eval(page, "document.documentElement.getAttribute('data-crx-name')"),
        "Veyra CRX Probe"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn crx_install_rejects_a_tampered_package_without_writing_anything() {
    let dir = scratch("crx-bad");
    let fixture = crx_fixture();
    let mut bytes = fixture.bytes.clone();
    let last = bytes.len() - 1;
    bytes[last] ^= 0x20;
    let crx_path = dir.join("tampered.crx");
    std::fs::write(&crx_path, &bytes).unwrap();

    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    let err = browser
        .load_extension(&crx_path)
        .expect_err("tampered CRX must be refused");
    assert!(err.contains("signature"), "{err}");
    assert!(browser.extensions().is_empty());
    assert!(!dir.join("extensions").join(&fixture.id).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

fn fixture_page() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/page-probe")
}

#[test]
fn extension_pages_load_package_resources_under_extension_csp() {
    let dir = scratch("page");
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    let id = browser.load_extension(fixture_page()).expect("page fixture loads");

    let info = browser
        .extensions()
        .into_iter()
        .find(|e| e.id == id)
        .expect("listed");
    assert_eq!(info.badge_text, "7", "background set the badge");
    assert_eq!(info.badge_color.as_deref(), Some("#0c2238"));

    let url = format!("chrome-extension://{id}/page.html");
    browser.open(&url);
    let page = browser.active_page_mut().expect("active page");
    page.pump();
    assert_eq!(page.url.to_string(), url);
    assert_eq!(
        eval(page, "document.documentElement.getAttribute('data-page-js')"),
        "ran"
    );
    assert_eq!(
        eval(page, "document.documentElement.getAttribute('data-page-id')"),
        id
    );
    assert_eq!(eval(page, "document.title"), "Probe Page JS");
    assert_eq!(
        eval(page, "getComputedStyle(document.getElementById('title')).color"),
        "rgb(10, 20, 30)"
    );

    // Extension CSP: inline and remote scripts are refused, a package script
    // still runs, and the refusals are recorded rather than silent.
    let bad = format!("chrome-extension://{id}/bad.html");
    browser.open(&bad);
    let page = browser.active_page_mut().expect("active page");
    page.pump();
    assert_eq!(
        eval(page, "document.documentElement.getAttribute('data-inline')"),
        "null"
    );
    assert_eq!(
        eval(page, "document.documentElement.getAttribute('data-remote')"),
        "null"
    );
    assert_eq!(
        eval(page, "document.documentElement.getAttribute('data-good')"),
        "ran"
    );
    let errors = page.extension_errors.clone();
    assert!(
        errors.iter().any(|e| e.contains("CSP blocked script inline")),
        "{errors:?}"
    );
    assert!(
        errors.iter().any(|e| e.contains("CSP blocked script https://example.com/remote.js")),
        "{errors:?}"
    );

    // A request that tries to climb out of the package is refused.
    let escape = format!("chrome-extension://{id}/%2e%2e/%2e%2e/etc/passwd");
    browser.open(&escape);
    let page = browser.active_page_mut().expect("active page");
    page.pump();
    let body = eval(page, "document.body.textContent");
    assert!(!body.contains("root:"), "package escape leaked host file contents");

    // The badge disappears with the extension.
    assert!(browser.uninstall_extension(&id));
    assert!(browser.extensions().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

fn fixture_apis() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/apis-probe")
}

fn send_to_background(page: &mut Page, script: &str) {
    page.extension_worlds[0]
        .js
        .eval_script(script)
        .expect("background message");
}

#[test]
fn tabs_alarms_and_permissions_run_against_the_browser() {
    let dir = scratch("apis");
    let url = page_url(&dir);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    let id = browser.load_extension(fixture_apis()).expect("APIs fixture loads");
    browser.open(&url);
    // Two polls make the tab snapshot and the created event settle.
    browser.poll();
    browser.poll();

    {
        let page = browser.active_page_mut().unwrap();
        page.pump();
        assert_eq!(
            eval(page, "document.documentElement.getAttribute('data-apis-probe')"),
            "ready"
        );

        // tabs.query sees the real tab list, with exactly one active tab.
        send_to_background(
            page,
            "chrome.runtime.sendMessage({type:'tabs'}, function(r){ \
             document.documentElement.setAttribute('data-tabs-query', JSON.stringify(r)); });",
        );
        let query = eval(page, "document.documentElement.getAttribute('data-tabs-query')");
        assert!(query.contains("\"count\":1"), "{query}");
        assert!(query.contains("\"active\":1"), "{query}");

        // Manifest permissions are granted; declared-optional permissions are
        // requestable without a prompt; undeclared ones are refused.
        send_to_background(
            page,
            "chrome.runtime.sendMessage({type:'perm'}, function(r){ \
             document.documentElement.setAttribute('data-perm', JSON.stringify(r)); });",
        );
        let perm = eval(page, "document.documentElement.getAttribute('data-perm')");
        assert!(perm.contains("\"tabs\":true"), "{perm}");
        send_to_background(
            page,
            "chrome.runtime.sendMessage({type:'request'}, function(r){ \
             document.documentElement.setAttribute('data-request', JSON.stringify(r)); });",
        );
        let request = eval(page, "document.documentElement.getAttribute('data-request')");
        assert!(request.contains("\"optional\":true"), "{request}");
        assert!(request.contains("\"undeclared\":false"), "{request}");

        // Alarms are scheduled and listed before the clock advances.
        send_to_background(
            page,
            "chrome.runtime.sendMessage({type:'alarm'}, function(r){ \
             document.documentElement.setAttribute('data-alarm', JSON.stringify(r)); });",
        );
        let alarm = eval(page, "document.documentElement.getAttribute('data-alarm')");
        assert!(alarm.contains("\"alarms\":1"), "{alarm}");
        assert!(alarm.contains("\"name\":\"probe\""), "{alarm}");
    }

    browser.extensions.borrow_mut().advance_alarms(100.0);
    {
        let storage = browser
            .extensions
            .borrow()
            .instance(&id)
            .unwrap()
            .storage_json();
        assert!(
            storage.stringify_pretty().contains("\"fired\": \"probe\""),
            "{}",
            storage.stringify_pretty()
        );
    }

    // tabs.create is applied by the browser, and its callback sees the tab.
    let new_url = page_url(&dir);
    {
        let page = browser.active_page_mut().unwrap();
        send_to_background(
            page,
            &format!(
                "chrome.runtime.sendMessage({{type:'create', url:{new_url:?}}}, function(r){{ \
                 document.documentElement.setAttribute('data-create', JSON.stringify(r)); }});"
            ),
        );
    }
    browser.poll();
    assert_eq!(browser.tabs.len(), 2, "tabs.create opened a tab");
    let storage = browser
        .extensions
        .borrow()
        .instance(&id)
        .unwrap()
        .storage_json();
    let text = storage.stringify_pretty();
    assert!(text.contains("\"created\":"), "{text}");
    assert!(text.contains("\"tabCreatedEvent\":"), "{text}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn scripting_injects_a_function_and_css_into_a_tab() {
    let dir = scratch("scripting");
    let url = page_url(&dir);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    let id = browser.load_extension(fixture_apis()).expect("APIs fixture loads");
    browser.open(&url);
    browser.poll();
    let tab_id = browser.tabs[browser.active].id;

    {
        let page = browser.active_page_mut().unwrap();
        page.pump();
        send_to_background(
            page,
            &format!(
                "chrome.runtime.sendMessage({{type:'script', tabId:{tab_id}}}, function(r){{}});"
            ),
        );
    }
    browser.poll();
    {
        let page = browser.active_page_mut().unwrap();
        page.pump();
        assert_eq!(
            eval(page, "document.documentElement.getAttribute('data-scripted')"),
            "from-scripting"
        );
    }
    let storage = browser
        .extensions
        .borrow()
        .instance(&id)
        .unwrap()
        .storage_json()
        .stringify_pretty();
    assert!(storage.contains("\"scripted\": \"page\""), "{storage}");

    {
        let page = browser.active_page_mut().unwrap();
        send_to_background(
            page,
            &format!(
                "chrome.runtime.sendMessage({{type:'css', tabId:{tab_id}}}, function(r){{}});"
            ),
        );
    }
    browser.poll();
    {
        let page = browser.active_page_mut().unwrap();
        page.pump();
        assert_eq!(
            eval(page, "getComputedStyle(document.getElementById('page')).color"),
            "rgb(1, 2, 3)"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn fixture_net() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/net-probe")
}

fn fixture_dnr() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/dnr-probe")
}

#[test]
fn mv2_web_request_cancels_a_script_request() {
    use veyra_net::testserver::{Route, TestServer};
    let server = TestServer::start(vec![
        Route::new(
            "/page.html",
            200,
            "text/html",
            r#"<!doctype html><html><body><p id="page">net</p>
            <script src="/ok.js"></script>
            <script src="/blocked.js"></script>
            </body></html>"#,
        ),
        Route::new("/ok.js", 200, "text/javascript", "window.__ok = 1;"),
        Route::new(
            "/blocked.js",
            200,
            "text/javascript",
            "window.__blocked = 1;",
        ),
    ]);
    let url = format!("http://{}/page.html", server.addr);
    let dir = scratch("mv2-net");
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    browser.load_extension(fixture_net()).expect("fixture loads");
    browser.open(&url);
    browser.poll();
    {
        let page = browser.active_page_mut().unwrap();
        page.pump();
        assert_eq!(eval(page, "String(window.__ok)"), "1");
        assert_eq!(eval(page, "String(window.__blocked)"), "undefined");
    }
    let requested = server.requests.lock().unwrap().clone();
    assert!(
        !requested.iter().any(|r| r.contains("/blocked.js")),
        "blocked script reached the server: {requested:?}"
    );
    let blocked = browser.extensions.borrow().blocked_requests.clone();
    assert!(blocked.iter().any(|u| u.contains("/blocked.js")), "{blocked:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn fixture_async_port() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mv3-async-port")
}

#[test]
fn mv3_async_on_connect_registers_a_port_listener() {
    use veyra_net::testserver::{Route, TestServer};
    let server = TestServer::start(vec![Route::new(
        "/page.html",
        200,
        "text/html",
        "<!doctype html><html><body><p>async</p></body></html>",
    )]);
    let url = server.url("/page.html");
    let dir = scratch("mv3-async-port");
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    browser.load_extension(fixture_async_port()).expect("fixture loads");
    browser.open(&url);
    for _ in 0..40 {
        browser.poll();
        if let Some(page) = browser.active_page_mut() {
            page.run_event_loop_for(50);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let page = browser.active_page_mut().unwrap();
    assert_eq!(
        eval(page, "document.documentElement.getAttribute('data-dom-content')"),
        "seen",
        "a document_start content script must still see DOMContentLoaded"
    );
    assert_eq!(
        eval(page, "document.documentElement.getAttribute('data-async')"),
        "blue:init:probe-asset:1",
        "the async onConnect listener never answered the port"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn fixture_redirect() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/redirect-probe")
}

#[test]
fn mv2_web_request_redirects_and_rewrites_headers() {
    use veyra_net::testserver::{Route, TestServer};
    let server = TestServer::start(vec![Route::new(
        "/clean",
        200,
        "text/html",
        r#"<!doctype html><html><body><p id="page">clean</p>
        <script>window.__search = location.search;</script></body></html>"#,
    )
    .with_header("X-Remove-Me", "1")]);
    let url = format!(
        "{}?utm_source=newsletter&utm_medium=email&utm_campaign=veyra",
        server.url("/clean")
    );
    let dir = scratch("mv2-redirect");
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    browser.load_extension(fixture_redirect()).expect("fixture loads");
    browser.open(&url);
    browser.poll();
    {
        let page = browser.active_page_mut().unwrap();
        page.pump();
        assert_eq!(eval(page, "location.href"), server.url("/clean"));
        assert_eq!(eval(page, "String(window.__search)"), "");
    }
    // The redirect replaces the request before connection: the server must
    // never see the tracking query.
    let requested = server.requests.lock().unwrap().clone();
    assert_eq!(requested.len(), 1, "redirect replaced the request: {requested:?}");
    assert!(!requested[0].contains("utm_source"), "{requested:?}");
    let raw = server.raw_requests.lock().unwrap().clone();
    assert!(
        raw[0].to_ascii_lowercase().contains("x-probe: veyra"),
        "onBeforeSendHeaders did not add the header: {raw:?}"
    );
    // The response-header listener drops a header the server did send.
    let response = browser
        .client
        .fetch(veyra_net::Request::get(server.url("/clean")))
        .expect("fetch");
    assert!(
        !response
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("x-remove-me")),
        "onHeadersReceived did not remove the header: {:?}",
        response.headers
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mv3_dnr_blocks_a_stylesheet_request() {
    use veyra_net::testserver::{Route, TestServer};
    let server = TestServer::start(vec![
        Route::new(
            "/page.html",
            200,
            "text/html",
            r#"<!doctype html><html><head>
            <link rel="stylesheet" href="/track.css">
            </head><body><p id="target">dnr</p></body></html>"#,
        ),
        Route::new(
            "/track.css",
            200,
            "text/css",
            "#target { color: rgb(9, 9, 9); }",
        ),
    ]);
    let url = format!("http://{}/page.html", server.addr);
    let dir = scratch("dnr-net");
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    browser.load_extension(fixture_dnr()).expect("fixture loads");
    browser.open(&url);
    browser.poll();
    {
        let page = browser.active_page_mut().unwrap();
        page.pump();
        assert_eq!(
            eval(page, "getComputedStyle(document.getElementById('target')).color"),
            "rgb(0, 0, 0)"
        );
    }
    let requested = server.requests.lock().unwrap().clone();
    assert!(
        !requested.iter().any(|r| r.contains("/track.css")),
        "blocked stylesheet reached the server: {requested:?}"
    );
    let blocked = browser.extensions.borrow().blocked_requests.clone();
    assert!(blocked.iter().any(|u| u.contains("/track.css")), "{blocked:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn xpi_bytes(version: &str, signed: bool) -> Vec<u8> {
    let name = if signed { "Veyra XPI Signed" } else { "Veyra XPI Probe" };
    let manifest = format!(
        r#"{{"manifest_version":2,"name":"{name}","version":"{version}"}}"#
    );
    let mut files: Vec<(&str, &[u8])> = vec![("manifest.json", manifest.as_bytes())];
    let digest_file;
    let mut mf = String::from("Manifest-Version: 1.0\n\n");
    if signed {
        mf.push_str(&format!(
            "Name: manifest.json\nSHA256-Digest: {}\n\n",
            veyra_ext::xpi::sha256_base64(manifest.as_bytes())
        ));
        digest_file = mf.into_bytes();
        files.push(("META-INF/manifest.mf", &digest_file));
        files.push(("META-INF/mozilla.rsa", b"placeholder"));
    }
    veyra_ext::fixture::build_zip(&files, 8)
}

#[test]
fn amo_xpi_installs_and_records_signature_status() {
    use veyra_net::testserver::{Route, TestServer};
    let unsigned = xpi_bytes("1.0", false);
    let signed = xpi_bytes("1.0", true);
    let server = TestServer::start(vec![
        Route::new(
            "/firefox/downloads/latest/xpi-probe/latest.xpi",
            200,
            "application/x-xpinstall",
            unsigned,
        ),
        Route::new("/signed.xpi", 200, "application/x-xpinstall", signed),
        Route::new("/broken.xpi", 200, "application/x-xpinstall", b"not a zip".to_vec()),
    ]);
    let dir = scratch("amo");
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    let id = browser
        .install_from_amo_at(&server.origin(), "xpi-probe")
        .expect("AMO XPI installs");
    let infos = browser.extensions();
    assert_eq!(infos.len(), 1);
    assert_eq!(infos[0].id, id);
    assert_eq!(infos[0].name, "Veyra XPI Probe");
    assert!(infos[0].install_note.contains("unsigned"), "{}", infos[0].install_note);
    assert!(infos[0].install_note.contains("/latest.xpi"), "{}", infos[0].install_note);

    let signed_id = browser
        .install_xpi_url(&server.url("/signed.xpi"))
        .expect("self-signed XPI installs");
    let signed_info = browser
        .extensions()
        .into_iter()
        .find(|i| i.id == signed_id)
        .expect("signed extension listed");
    assert!(signed_info.install_note.contains("self-signed"), "{}", signed_info.install_note);

    assert!(browser.install_xpi_url(&server.url("/broken.xpi")).is_err());
    assert_eq!(browser.extensions().len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

fn crx_versioned(version: &str) -> veyra_ext::fixture::FixtureCrx {
    let manifest = format!(
        r#"{{"manifest_version":3,"name":"Veyra Store Probe","version":"{version}",
            "background":{{"service_worker":"background.js"}}}}"#
    );
    veyra_ext::fixture::make_crx(
        TEST_CRX_KEY,
        &[
            ("manifest.json", manifest.as_bytes()),
            ("background.js", &b"chrome.runtime.id;"[..]),
        ],
    )
    .expect("signed fixture")
}

#[test]
fn webstore_update2_installs_and_updates_a_newer_version() {
    use veyra_net::testserver::{Route, TestServer};
    let v1 = crx_versioned("1.0.0");
    let v2 = crx_versioned("2.0.0");
    let id = v1.id.clone();
    let package_server = TestServer::start(vec![
        Route::new("/v1.crx", 200, "application/x-chrome-extension", v1.bytes.clone()),
        Route::new("/v2.crx", 200, "application/x-chrome-extension", v2.bytes.clone()),
    ]);
    let xml = format!(
        r#"<?xml version="1.0"?><gupdate xmlns="http://www.google.com/update2/response" protocol="2.0">
        <app appid="{id}"><updatecheck status="ok" version="2.0.0" codebase="{}"/></app></gupdate>"#,
        package_server.url("/v2.crx")
    );
    let check_server = TestServer::start(vec![Route::new(
        "/service/update2/crx",
        200,
        "application/xml",
        xml,
    )]);
    let dir = scratch("store");
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    let installed = browser
        .install_crx_url(&package_server.url("/v1.crx"), Some(&id))
        .expect("web store CRX installs");
    assert_eq!(installed, id);
    assert_eq!(browser.extensions()[0].version, "1.0.0");

    let check = browser
        .check_extension_update_at(&check_server.origin(), &id)
        .expect("update check");
    assert_eq!(check.status, "ok");
    assert_eq!(check.version.as_deref(), Some("2.0.0"));

    let note = browser
        .update_extension_at(&check_server.origin(), &id)
        .expect("update installs");
    assert!(note.contains("1.0.0 -> 2.0.0"), "{note}");
    assert_eq!(browser.extensions()[0].version, "2.0.0");
    assert!(browser.extensions()[0].install_note.contains("updated"));

    let again = browser
        .update_extension_at(&check_server.origin(), &id)
        .expect("second update check");
    assert!(again.contains("already current"), "{again}");
    let requested = check_server.requests.lock().unwrap().clone();
    assert!(
        requested
            .iter()
            .any(|r| r.contains("x=id%3D") && r.contains("%26v%3D1.0.0")),
        "update check did not include the installed version: {requested:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn webstore_install_path_rejects_a_mismatched_id() {
    use veyra_net::testserver::{Route, TestServer};
    let fixture = crx_versioned("1.0.0");
    let server = TestServer::start(vec![Route::new(
        "/service/update2/crx",
        200,
        "application/x-chrome-extension",
        fixture.bytes.clone(),
    )]);
    let dir = scratch("store-id");
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    let other = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    assert!(browser
        .install_from_webstore_at(&server.origin(), other)
        .is_err());
    assert!(browser.extensions().is_empty());
    let requested = server.requests.lock().unwrap().clone();
    assert!(requested[0].contains("x=id%3Daaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"), "{requested:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn browser_promise_shim_wraps_callback_apis_and_rejects_missing_ones() {
    let dir = scratch("shim");
    let url = page_url(&dir);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    let id = browser
        .load_extension(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/browser-shim"))
        .expect("shim fixture loads");
    browser.open(&url);
    browser.poll();
    {
        let page = browser.active_page_mut().unwrap();
        send_to_background(page, "chrome.runtime.sendMessage({type:'promise'}, function(){});");
    }
    for _ in 0..6 {
        browser.poll();
    }
    let storage = browser
        .extensions
        .borrow()
        .instance(&id)
        .unwrap()
        .storage_json()
        .stringify_pretty();
    assert!(storage.contains("\"promiseTabs\": 1") || storage.contains("\"promiseTabs\": 2"), "{storage}");
    assert!(storage.contains("\"callbackTabs\": 1") || storage.contains("\"callbackTabs\": 2"), "{storage}");
    assert!(
        storage.contains("browser.bookmarks.getTree is not implemented by Veyra"),
        "{storage}"
    );
    assert!(!storage.contains("\"bookmarks\": \"resolved\""), "{storage}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn action_popup_and_options_pages_are_real_extension_documents() {
    let dir = scratch("ui");
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    let id = browser
        .load_extension(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ui-probe"))
        .expect("UI fixture loads");
    let popup_tab = browser.click_action(&id).expect("popup opens").expect("popup declared");
    assert_eq!(browser.tabs[browser.active].id, popup_tab);
    {
        let page = browser.active_page_mut().unwrap();
        page.pump();
        assert_eq!(page.url.scheme, "chrome-extension");
        assert_eq!(page.url.path, "/popup.html");
        assert_eq!(page.viewport.w, 400.0);
        assert_eq!(page.viewport.h, 600.0);
        assert_eq!(eval(page, "document.title"), format!("popup:{id}"));
        assert_eq!(eval(page, "document.body.getAttribute('data-badge')"), "7");
        assert_eq!(eval(page, "String(window.inlineRan)"), "undefined");
        assert!(page.extension_errors.iter().any(|e| e.contains("inline")), "{:?}", page.extension_errors);
    }

    let options_tab = browser.open_options_page(&id).expect("options opens");
    assert_eq!(browser.tabs[browser.active].id, options_tab);
    {
        let page = browser.active_page_mut().unwrap();
        page.pump();
        assert_eq!(page.url.path, "/options.html");
        assert_eq!(eval(page, "document.title"), format!("options:{id}"));
        assert_eq!(eval(page, "document.body.getAttribute('data-badge')"), "7");
    }
    let infos = browser.extensions();
    assert_eq!(infos[0].badge_text, "7");
    assert_eq!(infos[0].badge_color.as_deref(), Some("#336699"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Writes an unpacked extension into `dir/ext` and returns the folder.
fn write_ext(dir: &Path, manifest: &str, files: &[(&str, &str)]) -> PathBuf {
    let ext = dir.join("ext");
    std::fs::create_dir_all(ext.join("img")).unwrap();
    std::fs::write(ext.join("manifest.json"), manifest).unwrap();
    for (name, body) in files {
        std::fs::write(ext.join(name), body).unwrap();
    }
    ext
}

fn http_page(server_url: &str) -> String {
    format!("{server_url}page")
}

#[test]
fn content_scripts_run_on_matching_urls_only_and_read_the_page_dom() {
    use veyra_net::testserver::{Route, TestServer};
    let dir = scratch("match");
    let ext = write_ext(
        &dir,
        r#"{"manifest_version":3,"name":"Match Probe","version":"1.2.3",
            "content_scripts":[{"matches":["file:///*"],"js":["content.js"],
            "css":["style.css"],"run_at":"document_start"}]}"#,
        &[
            (
                "content.js",
                "document.body.setAttribute('data-injected', document.getElementById('page').textContent);",
            ),
            ("style.css", "body{background-color:rgb(1,2,3)}"),
        ],
    );
    let server = TestServer::start(vec![Route::new(
        "/page",
        200,
        "text/html",
        r#"<!doctype html><body><p id="page">http</p></body>"#,
    )]);
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    let id = browser.load_extension(&ext).expect("probe loads");
    let info = browser
        .extensions()
        .into_iter()
        .find(|i| i.id == id)
        .expect("listed");
    assert_eq!(info.version, "1.2.3");
    assert_eq!(info.source, "unpacked");
    assert_eq!(info.content_matches, vec!["file:///*".to_string()]);
    assert_eq!(info.run_at, vec!["document_start".to_string()]);

    let file_url = page_url(&dir);
    browser.open(&file_url);
    {
        let page = browser.active_page_mut().unwrap();
        page.pump();
        // The content script reads the page DOM from its isolated world.
        assert_eq!(eval(page, "document.body.getAttribute('data-injected')"), "page");
        // Its CSS applies to the page.
        assert_eq!(
            eval(page, "getComputedStyle(document.body).backgroundColor"),
            "rgb(1, 2, 3)"
        );
    }

    browser.open(&http_page(&server.url("")));
    {
        let page = browser.active_page_mut().unwrap();
        page.pump();
        assert_eq!(eval(page, "String(document.body.getAttribute('data-injected'))"), "null");
        assert!(
            page.extension_worlds.is_empty(),
            "no world on a non-matching URL"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_disabled_extension_injects_nothing_and_stays_disabled_after_a_restart() {
    let dir = scratch("disabled");
    let ext = write_ext(
        &dir,
        r#"{"manifest_version":3,"name":"Toggle Probe","version":"0.4.0",
            "content_scripts":[{"matches":["file:///*"],"js":["content.js"]}]}"#,
        &[(
            "content.js",
            "document.body.setAttribute('data-toggle', 'on');",
        )],
    );
    let profile = dir.join("profile.tsv");
    let file_url = page_url(&dir);
    {
        let mut browser = Browser::new(Size::new(800.0, 600.0));
        browser.profile = Some(profile.clone());
        let id = browser.load_extension(&ext).expect("probe loads");
        assert!(browser.set_extension_enabled(&id, false), "the toggle takes");
        browser.open(&file_url);
        let page = browser.active_page_mut().unwrap();
        page.pump();
        assert_eq!(eval(page, "String(document.body.getAttribute('data-toggle'))"), "null");
        assert!(page.extension_worlds.is_empty(), "a disabled extension injects nothing");
    }
    // A restart: same profile, same package. The flag came back from disk.
    let mut again = Browser::new(Size::new(800.0, 600.0));
    again.profile = Some(profile.clone());
    let id = again.load_extension(&ext).expect("probe loads again");
    let info = again
        .extensions()
        .into_iter()
        .find(|i| i.id == id)
        .expect("listed");
    assert!(!info.enabled, "the toggle survived the restart");
    assert!(profile.parent().unwrap().join("extensions.tsv").exists());
    again.open(&file_url);
    let page = again.active_page_mut().unwrap();
    page.pump();
    assert_eq!(eval(page, "String(document.body.getAttribute('data-toggle'))"), "null");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn web_accessible_resources_serve_only_the_listed_paths() {
    use veyra_common::Url;
    let dir = scratch("war");
    let ext = write_ext(
        &dir,
        r#"{"manifest_version":3,"name":"WAR Probe","version":"1.0",
            "web_accessible_resources":[{"resources":["img/*"],"matches":["https://allowed.test/*"]}]}"#,
        &[("secret.txt", "private"), ("page.html", "<p>own page</p>")],
    );
    std::fs::write(ext.join("img/ok.png"), b"png").unwrap();
    let package = veyra_ext::ExtensionPackage::load_unpacked(&ext).expect("manifest");
    let id = package.id.clone();
    let dirs = vec![(id.clone(), ext.clone())];
    let war = vec![(
        id.clone(),
        package.manifest.web_accessible_resources.clone(),
    )];
    let listed = Url::parse(&format!("chrome-extension://{id}/img/ok.png")).unwrap();
    let unlisted = Url::parse(&format!("chrome-extension://{id}/secret.txt")).unwrap();
    let allowed_page = Url::parse("https://allowed.test/index.html").unwrap();
    let other_page = Url::parse("https://elsewhere.test/index.html").unwrap();
    let own_page = Url::parse(&format!("chrome-extension://{id}/page.html")).unwrap();

    assert!(
        veyra_engine::extension_readable(&dirs, &war, &allowed_page, &listed).is_some(),
        "a listed path is served"
    );
    assert!(
        veyra_engine::extension_readable(&dirs, &war, &allowed_page, &unlisted).is_none(),
        "a path that is not listed is refused"
    );
    assert!(
        veyra_engine::extension_readable(&dirs, &war, &other_page, &listed).is_none(),
        "a page that the entry's matches do not cover is refused"
    );
    assert!(
        veyra_engine::extension_readable(&dirs, &war, &own_page, &unlisted).is_some(),
        "the extension's own pages read their whole package"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_crx_install_keeps_its_version_and_folder_and_a_tampered_one_is_rejected() {
    let dir = scratch("crxverify");
    let fixture = crx_fixture();
    let good = dir.join("probe.crx");
    std::fs::write(&good, &fixture.bytes).unwrap();
    let profile = dir.join("profile.tsv");
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(profile.clone());
    let id = browser.load_extension(&good).expect("signed CRX installs");
    let info = browser
        .extensions()
        .into_iter()
        .find(|i| i.id == id)
        .expect("listed");
    assert_eq!(info.version, "1.0.0");
    assert_eq!(info.source, "crx", "{}", info.install_note);
    assert!(info.install_note.contains("signature verified"), "{}", info.install_note);
    assert_eq!(
        PathBuf::from(&info.dir),
        dir.join("extensions").join(&id),
        "installed under the profile"
    );

    let mut tampered = fixture.bytes.clone();
    let last = tampered.len() - 1;
    tampered[last] ^= 0x40;
    let bad = dir.join("tampered.crx");
    std::fs::write(&bad, &tampered).unwrap();
    let err = browser.load_extension(&bad).unwrap_err();
    assert!(err.contains("signature"), "{err}");
    assert_eq!(browser.extensions().len(), 1, "the tampered file installed nothing");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_crx2_package_is_rejected_with_its_reason() {
    let dir = scratch("crx2");
    let mut crx2 = Vec::new();
    crx2.extend_from_slice(b"Cr24");
    crx2.extend_from_slice(&2u32.to_le_bytes());
    crx2.extend_from_slice(&0u32.to_le_bytes());
    crx2.extend_from_slice(&[0u8; 32]);
    let path = dir.join("old.crx");
    std::fs::write(&path, &crx2).unwrap();
    let mut browser = Browser::new(Size::new(800.0, 600.0));
    browser.profile = Some(dir.join("profile.tsv"));
    let err = browser.load_extension(&path).unwrap_err();
    assert!(err.contains("CRX2 is not supported"), "{err}");
    assert!(err.contains("CRX3"), "the reason says what to do instead: {err}");
    assert!(browser.extensions().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
