//! Renders a page with the software painter and with the GPU renderer and
//! reports how far apart the two pictures are.
//!
//!   cargo run --release -p veyra-gpu --example gpucompare -- <url> [out-prefix] [scroll-y]
//!
//! Writes `<out-prefix>-pair.png` (CPU left, GPU right) and
//! `<out-prefix>-diff.png` (differences amplified) when a prefix is given.
use veyra_common::Point;
use veyra_engine::{LoadOptions, Page};
use veyra_paint::Canvas;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let Some(url) = args.get(1) else {
        eprintln!("usage: gpucompare <url> [out-prefix] [scroll-y]");
        std::process::exit(2);
    };
    let prefix = args.get(2).cloned();
    let scroll_y: f32 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(0.0);
    let mut page = Page::load(url, LoadOptions::default());
    page.pump();
    if scroll_y > 0.0 {
        page.set_scroll(Point::new(0.0, scroll_y));
    }
    page.invalidate_paint();
    let t = std::time::Instant::now();
    let cpu = page.paint().clone();
    let cpu_ms = t.elapsed().as_secs_f64() * 1000.0;
    let t = std::time::Instant::now();
    let list = page.display_list();
    let record_ms = t.elapsed().as_secs_f64() * 1000.0;
    let (device, queue, name) = veyra_gpu::headless_device().expect("GPU");
    let mut renderer = veyra_gpu::Renderer::new(&device);
    let _ = veyra_gpu::render_to_rgba(&device, &queue, &mut renderer, &list);
    let t = std::time::Instant::now();
    let gpu = veyra_gpu::render_to_rgba(&device, &queue, &mut renderer, &list);
    let gpu_ms = t.elapsed().as_secs_f64() * 1000.0;

    let (w, h) = (cpu.width, cpu.height);
    let mut max = 0u8;
    let mut over2 = 0usize;
    let mut over32 = 0usize;
    let mut diff = Canvas::new(w, h);
    for i in 0..w * h {
        let a = &cpu.pixels[i * 4..i * 4 + 3];
        let b = &gpu[i * 4..i * 4 + 3];
        let d = a.iter().zip(b).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
        max = max.max(d);
        if d > 2 {
            over2 += 1;
        }
        if d > 32 {
            over32 += 1;
        }
        let v = 255u8.saturating_sub(d.saturating_mul(8));
        diff.pixels[i * 4..i * 4 + 3].copy_from_slice(&[255, v, v]);
    }
    let total = (w * h) as f64;
    println!(
        "{url}\n  device: {name}\n  ops: {}\n  cpu paint {cpu_ms:.1} ms | record {record_ms:.1} ms + gpu render+readback {gpu_ms:.1} ms\n  pixels differing >2: {:.3}%  >32: {:.3}%  max channel diff {max}",
        list.len_deep(),
        over2 as f64 * 100.0 / total,
        over32 as f64 * 100.0 / total,
    );
    if let Some(prefix) = prefix {
        let mut pair = Canvas::new(w * 2 + 8, h);
        pair.fill(veyra_common::Color::rgb(40, 40, 40));
        for y in 0..h {
            let row = w * 4;
            let dst = y * (w * 2 + 8) * 4;
            pair.pixels[dst..dst + row].copy_from_slice(&cpu.pixels[y * row..y * row + row]);
            let dst2 = dst + (w + 8) * 4;
            pair.pixels[dst2..dst2 + row].copy_from_slice(&gpu[y * row..y * row + row]);
        }
        pair.save_png(std::path::Path::new(&format!("{prefix}-pair.png"))).unwrap();
        diff.save_png(std::path::Path::new(&format!("{prefix}-diff.png"))).unwrap();
    }
}
