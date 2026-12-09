//! The GPU renderer must draw what the software rasteriser draws. Renders a
//! page that uses every primitive both ways and compares the pixels. Skipped
//! (with a note) on machines without any GPU adapter, software ones included.

use veyra_common::Size;
use veyra_engine::{LoadOptions, Page};

const PAGE: &str = r#"<!doctype html><html><head><style>
body { margin: 0; font: 15px/1.5 sans-serif; background: #f6f7fb; }
.card { margin: 12px; padding: 12px; background: #fff; border: 1px solid #dde; border-radius: 10px; box-shadow: 0 4px 10px rgba(0,0,0,.2); }
.grad { height: 30px; background: linear-gradient(90deg, #ff5f6d, #ffc371); border-radius: 6px; }
.grad2 { height: 30px; background: linear-gradient(160deg, rgba(0,0,255,.8), transparent); }
.pill { display: inline-block; padding: 2px 10px; border-radius: 999px; background: #ece9ff; color: #5b4dff; }
.ring { width: 40px; height: 40px; border: 3px solid #1f9d55; border-radius: 50%; }
.faded { opacity: .45; background: #000; color: #fff; padding: 6px; }
.rot { width: 60px; height: 30px; background: #d64545; transform: rotate(12deg); margin: 16px; }
.clip { font-size: 26px; font-weight: 800; background: linear-gradient(90deg, #5b4dff, #ff2d87); -webkit-background-clip: text; background-clip: text; color: transparent; }
ul li { color: #333; } a { color: #0645ad; text-decoration: underline; }
img { width: 48px; height: 48px; border-radius: 8px; }
</style></head><body>
<div class=card><h1>Heading <span class=pill>pill</span></h1><p>Body text with <a href=#>a link</a>, <b>bold</b> and <i>italic</i>.</p>
<ul><li>one</li><li>two</li></ul><input type=checkbox checked> <input type=radio checked> <input type=text value="field"></div>
<div class=card><div class=grad></div><div class=grad2></div><div class=ring></div></div>
<div class=card><div class=faded>Half-transparent group with <b>text</b></div><div class=rot></div><div class=clip>Gradient text</div></div>
<div class=card><img src="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAIAAAD91JpzAAAAFklEQVR4nGP4z8DAsICBkYHh////DAAbnwSeV1P3pgAAAABJRU5ErkJggg=="></div>
</body></html>"#;

#[test]
fn gpu_rendering_matches_the_software_rasteriser() {
    let (device, queue, name) = match veyra_gpu::headless_device() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("skipped: {e}");
            return;
        }
    };
    let path = std::env::temp_dir().join(format!("veyra-gpu-match-{}.html", std::process::id()));
    std::fs::write(&path, PAGE).unwrap();
    let mut page = Page::load(
        &format!("file://{}", path.display()),
        LoadOptions { viewport: Size::new(900.0, 900.0), scripts: false, max_script_bytes: 0, dpr: 1.0, storage_dir: None, extensions: Vec::new(), ..LoadOptions::default() },
    );
    page.pump();
    page.invalidate_paint();
    let cpu = page.paint().clone();
    let list = page.display_list();
    let mut renderer = veyra_gpu::Renderer::new(&device);
    let gpu = veyra_gpu::render_to_rgba(&device, &queue, &mut renderer, &list);
    assert_eq!(gpu.len(), cpu.pixels.len());
    let mut worst = 0u8;
    let mut far = 0usize;
    for (a, b) in cpu.pixels.chunks_exact(4).zip(gpu.chunks_exact(4)) {
        let d = (0..3).map(|k| a[k].abs_diff(b[k])).max().unwrap();
        worst = worst.max(d);
        if d > 32 {
            far += 1;
        }
    }
    let total = cpu.width * cpu.height;
    eprintln!("{name}: worst channel difference {worst}, {far} of {total} pixels differ by more than 32");
    // Rounding differs by a step or two; a transformed layer's jagged edge
    // may pick a neighbouring source pixel. Anything more is a real bug.
    assert!(far * 2000 < total, "{far} pixels differ visibly");
}
