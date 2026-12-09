//! Manual acceptance harness for extensions installed from the real stores.
//!
//! ```text
//! cargo run -p veyra-engine --example live_extension -- ubo-lite
//! cargo run -p veyra-engine --example live_extension -- dark-reader
//! cargo run -p veyra-engine --example live_extension -- json-viewer
//! cargo run -p veyra-engine --example live_extension -- clearurls
//! ```
//!
//! It prints the store result, derived id, manifest/background state, the
//! content-script probe and the mode-specific page observation. This is not a
//! unit test: it needs the public internet and the live stores.

use std::path::PathBuf;
use std::time::Duration;

use veyra_common::Size;
use veyra_engine::{Browser, Page};

fn eval(page: &mut Page, script: &str) -> String {
    match page.js.eval_script(script) {
        Ok(v) => page.js.to_string(&v).unwrap_or_else(|e| format!("<{e}>")),
        Err(e) => format!("<JS error: {e}>"),
    }
}

fn wait_for_page(browser: &mut Browser) {
    for _ in 0..4000 {
        if browser.poll() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "ubo-lite".into());
    let dir = PathBuf::from(format!("/tmp/veyra-live-{mode}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let mut browser = Browser::new(Size::new(1280.0, 900.0));
    browser.profile = Some(dir.join("profile.tsv"));

    let (kind, key) = match mode.as_str() {
        "ubo-lite" => ("store", "ddkjiahejlhfcafbddmgiahcphecmpfh"),
        "dark-reader" => ("store", "eimadpbcbfnmbkopoojfekhnkhdbieeh"),
        "json-viewer" => ("store", "aimiinbnnkboolefkjlenlgimcabobli"),
        "json-viewer-real" => ("store", "aimiinbnnkboelefkjlenlgimcabobli"),
        "clearurls" => ("store", "lckanjgmijmafbedllaakclkaicjfmnk"),
        "clearurls-amo" => ("amo", "clearurls"),
        "ubo-amo" => ("amo", "ublock-origin-lite"),
        other => {
            eprintln!("unknown mode {other}");
            std::process::exit(2);
        }
    };
    let installed = if kind == "amo" {
        browser.install_from_amo(key)
    } else {
        browser.install_from_webstore(key)
    };
    match &installed {
        Ok(id) => println!("STORE ok id={id}"),
        Err(e) => {
            println!("STORE failed: {e}");
            std::process::exit(1);
        }
    }
    let id = installed.unwrap();
    for info in browser.extensions() {
        println!(
            "INFO id={} name={:?} version={} mv={} enabled={} background_running={} persistent={} note={:?}",
            info.id,
            info.name,
            info.version,
            info.manifest_version,
            info.enabled,
            info.background_running,
            info.persistent_background,
            info.install_note
        );
    }
    println!("ERRORS {:?}", browser.extension_errors());
    let host = browser.extensions.clone();

    let url = std::env::var("VEYRA_ACCEPT_URL").ok().as_deref().map(str::to_string);
    let url = url.as_deref().unwrap_or(match mode.as_str() {
        "dark-reader" => "https://example.com/",
        "json-viewer" | "json-viewer-real" => "https://api.github.com/repos/rust-lang/rust",
        "clearurls" | "clearurls-amo" => "https://en.wikipedia.org/wiki/URL?utm_source=newsletter&utm_medium=email&utm_campaign=veyra",
        _ => "https://www.theguardian.com/international",
    });
    browser.navigate(url);
    wait_for_page(&mut browser);
    // Extensions may open their own welcome tab from onInstalled; make sure
    // the observation is made on the page we asked for.
    for _ in 0..2 {
        let active = browser.tabs.get(browser.active).map(|t| t.page.url.to_string());
        if active.as_deref() != Some(url) {
            browser.navigate(url);
            wait_for_page(&mut browser);
        }
    }
    if let Some(i) = browser.tabs.iter().position(|t| t.page.url.to_string().starts_with(url)) {
        browser.active = i;
    }
    // Pages and extension worlds advance on the browser clock; a harness that
    // only pumps the page never delivers port messages between them.
    for _ in 0..25 {
        browser.poll();
        if let Some(page) = browser.active_page_mut() {
            page.run_event_loop_for(100);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let Some(page) = browser.active_page_mut() else {
        println!("PAGE missing");
        std::process::exit(1);
    };
    page.run_event_loop_for(6000);
    println!("PAGE url={}", page.url);
    println!("PAGE errors={:?}", page.errors);
    {
        let log = page.console.borrow();
        for line in log.iter().take(30) {
            println!("CONSOLE {line}");
        }
    }

    match mode.as_str() {
        "ubo-lite" | "ubo-amo" => {
            println!("DNR rules={}", host.borrow().dnr_rule_count(&id));
            let blocked = host.borrow().blocked_requests.clone();
            println!("DNR blocked_requests={} sample={:?}", blocked.len(), blocked.iter().take(5).collect::<Vec<_>>());
            for probe in [
                "pagead2.googlesyndication.com",
                "securepubads.g.doubleclick.net",
                "www.googletagmanager.com",
            ] {
                let blocked = host
                    .borrow_mut()
                    .blocks_request(&format!("https://{probe}/probe.js"), "script");
                println!("DNR {probe} blocked={blocked}");
            }
            println!(
                "PAGE adsbygoogle={} googletag={} gpt={}",
                eval(page, "typeof window.adsbygoogle"),
                eval(page, "typeof window.googletag"),
                eval(page, "typeof window.gpt")
            );
            println!(
                "PAGE scripts={}",
                eval(page, "document.scripts.length")
            );
        }
        "dark-reader" => {
            let png = page.screenshot_png();
            let _ = std::fs::write("/tmp/dark-reader.png", png);
            println!(
                "PAGE style_tags={} html_bg={} body_bg={} body_color={}",
                eval(page, "document.querySelectorAll('style').length"),
                eval(page, "getComputedStyle(document.documentElement).backgroundColor"),
                eval(page, "getComputedStyle(document.body).backgroundColor"),
                eval(page, "getComputedStyle(document.body).color"),
            );
            println!(
                "PAGE scheme={} dark_styles={} bg={} text={}",
                eval(page, "document.documentElement.getAttribute('data-darkreader-scheme')"),
                eval(
                    page,
                    "Array.from(document.querySelectorAll('style')).filter(s => s.textContent.indexOf('darkreader') >= 0 || (s.getAttribute('class')||'').indexOf('darkreader') >= 0).length"
                ),
                eval(page, "getComputedStyle(document.body).backgroundColor"),
                eval(page, "getComputedStyle(document.body).color")
            );
        }
        "json-viewer" | "json-viewer-real" => {
            println!(
                "PAGE style_count={} html_style={:?} body_style={:?} meta_cs={:?} html_bg={}",
                eval(page, "document.querySelectorAll('style').length"),
                eval(page, "document.documentElement.getAttribute('style') || ''"),
                eval(page, "document.body.getAttribute('style') || ''"),
                eval(page, "document.querySelector('meta[name=color-scheme]')?.content || ''"),
                eval(page, "getComputedStyle(document.documentElement).backgroundColor")
            );
            println!(
                "PAGE ct={} body_class={} body_start={:?} spans={}",
                eval(page, "document.contentType || ''"),
                eval(page, "document.body.className"),
                eval(page, "document.body.innerText.slice(0, 80)"),
                eval(page, "document.querySelectorAll('span').length")
            );
            println!("PAGE html_head={:?}", eval(page, "document.body.innerHTML.slice(0, 300)"));
        }
        "clearurls" | "clearurls-amo" => {
            println!(
                "PAGE href={} search={:?} referrer={:?}",
                eval(page, "location.href"),
                eval(page, "location.search"),
                eval(page, "document.referrer")
            );
            let blocked = host.borrow().blocked_requests.clone();
            println!("NET redirected/blocked={}", blocked.len());
            for entry in blocked.iter().take(5) {
                println!("NET {entry}");
            }
        }
        _ => {}
    }

    println!(
        "AFTER background_running={:?} errors={:?}",
        browser.extensions().iter().map(|i| (i.id.clone(), i.background_running)).collect::<Vec<_>>(),
        browser.extension_errors()
    );
    let _ = id;
    let _ = std::fs::remove_dir_all(&dir);
}
