//! Windowed pages must not block the frame while an image downloads. The
//! workers fetch and decode off-thread; a pump picks the result up and the
//! page eventually paints it.

use std::sync::Arc;
use std::time::Duration;

use veyra_common::Size;
use veyra_engine::{fetch_document, LoadOptions, LoadStep, Page};
use veyra_net::testserver::{Route, TestServer};
use veyra_net::Client;

#[test]
fn a_windowed_page_loads_images_off_the_main_thread() {
    let png = veyra_paint::Canvas::new(4, 3).to_png();
    let server = TestServer::start(vec![
        Route::new(
            "/",
            200,
            "text/html",
            "<!doctype html><html><body><img src=\"/pixel.png\" width=\"80\" height=\"60\"></body></html>",
        ),
        Route::new("/pixel.png", 200, "image/png", png),
    ]);
    let client = Arc::new(Client::new().expect("client"));
    let url = format!("http://{}/", server.addr);
    let loaded = fetch_document(&client, &url, &[]);
    let mut page = Page::start_load(
        client,
        loaded,
        LoadOptions {
            viewport: Size::new(600.0, 400.0),
            scripts: false,
            max_script_bytes: 1_000_000,
            dpr: 1.0,
            storage_dir: None,
            extensions: Vec::new(),
            ..LoadOptions::default()
        },
    );
    page.set_frame_budget(Some(Duration::from_millis(300)));
    while page.poll_load() == LoadStep::Pending {}

    // The image is fetched by a worker; pumping drains it into the cache.
    let mut loaded_image = false;
    for _ in 0..200 {
        page.run_timers_once();
        if page.info().contains("images: 1 cached") {
            loaded_image = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(loaded_image, "async image never reached the page cache:\n{}", page.info());
}
