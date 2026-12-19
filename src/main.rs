//! Veyra command line entry point.

use std::process::ExitCode;

use veyra_common::Size;
use veyra_engine::{LoadOptions, Page};

/// Native stack for the thread that runs the engine. The HTML parser, the
/// style and layout passes and the JavaScript interpreter are all recursive,
/// and real pages nest deeply (minified bundles, thousand-level DOMs, deep
/// call chains). Windows gives the main thread only 1 MB, which a 400-frame
/// JS recursion already overflows, so heavy sites crashed the browser
/// outright. The size is reserved address space; pages are committed only as
/// the stack actually grows.
const ENGINE_STACK: usize = 512 * 1024 * 1024;

/// JS call depth that `ENGINE_STACK` affords with room to spare for layout.
const ENGINE_JS_DEPTH: usize = 10_000;

fn main() -> ExitCode {
    // macOS keeps windows on the main thread, so the stack is raised there
    // with a linker flag instead (see build.rs) and the engine runs in place.
    #[cfg(target_os = "macos")]
    {
        veyra_js::runtime::MAX_CALL_DEPTH.store(4_000, std::sync::atomic::Ordering::Relaxed);
        real_main()
    }
    #[cfg(not(target_os = "macos"))]
    {
        let engine = std::thread::Builder::new()
            .name("veyra".into())
            .stack_size(ENGINE_STACK)
            .spawn(|| {
                veyra_js::runtime::MAX_CALL_DEPTH
                    .store(ENGINE_JS_DEPTH, std::sync::atomic::Ordering::Relaxed);
                real_main()
            });
        match engine {
            Ok(handle) => handle.join().unwrap_or(ExitCode::FAILURE),
            // A system that refuses the reservation still gets a browser,
            // with the conservative depth limit.
            Err(_) => real_main(),
        }
    }
}

fn real_main() -> ExitCode {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let mut extensions = Vec::new();
    let mut args = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == "--load-extension" {
            if let Some(dir) = raw.get(i + 1) {
                extensions.push(dir.clone());
            }
            i += 2;
        } else if let Some(dir) = raw[i].strip_prefix("--load-extension=") {
            if !dir.is_empty() {
                extensions.push(dir.to_string());
            }
            i += 1;
        } else {
            args.push(raw[i].clone());
            i += 1;
        }
    }
    if args.is_empty() {
        return match veyra_shell::run_with_extensions(None, &extensions) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("veyra: {e}");
                ExitCode::FAILURE
            }
        };
    }
    match args[0].as_str() {
        "ui" => {
            let home = args.get(1).cloned();
            match veyra_shell::run_with_extensions(home, &extensions) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("veyra: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "shot" | "screenshot" => shot(&args[1..]),
        "chrome" => chrome(&args[1..]),
        "windows" => second_windows(&args[1..]),
        "dump" => dump(&args[1..]),
        "eval" => eval(&args[1..]),
        "pdf" => pdf(&args[1..]),
        "boxes" => boxes(&args[1..]),
        "fetch" => fetch(&args[1..]),
        "help" | "--help" | "-h" => {
            print_help();
            ExitCode::SUCCESS
        }
        "version" | "--version" | "-V" => {
            println!("veyra {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        url if url.starts_with("http://") || url.starts_with("https://") || url.contains('.') => {
            match veyra_shell::run_with_extensions(Some(url.to_string()), &extensions) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("veyra: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        other => {
            eprintln!("veyra: unknown command '{other}'");
            print_help();
            ExitCode::FAILURE
        }
    }
}

fn print_help() {
    println!(
        "Veyra — an independent desktop web browser with its own engine\n\n\
         Usage:\n\
         veyra [url]                     Open the browser window (optionally at a URL)\n\
         veyra ui [url]                  Same as above\n\
             --load-extension=<path>     Load an unpacked MV2/MV3 dir or signed .crx (repeatable)\n\
         veyra shot <url> <out.png>      Render a page headlessly to a PNG\n\
             --width N --height N --wait MS --scroll Y --script JS --full-page --dpr N\n\
             --zoom N                    Page zoom in percent: the CSS viewport\n\
                                         shrinks and the raster grows by N%\n\
         veyra chrome <out.png>          Draw the browser's own chrome to a PNG\n\
             --url U --width N --height N --menu --section NAME --wait MS\n\
         veyra windows <dir>             Two windows headless: frames with two\n\
             pages, one zoomed, then one closed\n\
             --width N --height N --left URL --right URL --zoom-right PCT\n\
         veyra dump <url>                Print document/render/JS diagnostics\n\
         --width N --height N --wait MS\n\
         veyra eval <url> <js>           Evaluate JavaScript after the page loads\n\
             --console --after MS         Print console output, keep the loop running\n\
         veyra boxes <url>               Print the layout box tree\n\
         veyra fetch <url>               Fetch a URL and print its body\n\
         veyra version | help\n"
    );
}

#[derive(Default)]
struct Flags {
    width: Option<f32>,
    height: Option<f32>,
    wait: u64,
    scroll: f32,
    dpr: Option<f32>,
    find: Option<String>,
    save: bool,
    print: bool,
    save_assets: bool,
    open_saved: bool,
    full_page: bool,
    console: bool,
    script: Option<String>,
    after: u64,
    /// `--hover X,Y`: pin `:hover` on the element at that viewport point.
    hover: Option<String>,
    /// `--focus SELECTOR`: focus the first match, so `:focus` rules apply.
    focus: Option<String>,
    /// `veyra chrome`: open the three-dot menu before the frame is drawn.
    menu: bool,
    /// `veyra chrome`: open the print dialog before the frame is drawn.
    print_dialog: bool,
    /// `veyra chrome`: click a settings sidebar section first.
    section: Option<String>,
    /// `veyra chrome`: the URL to show behind the chrome.
    url: Option<String>,
    /// `--zoom N`: page zoom in percent, as the browser's zoom row sets it.
    zoom: Option<f32>,
    /// `veyra windows`: the page each of the two windows opens at.
    left: Option<String>,
    right: Option<String>,
    /// `veyra windows`: the zoom percent the right window is set to.
    zoom_right: Option<u32>,
    /// `veyra chrome`: extension folders or `.crx` files to install first.
    extensions: Vec<String>,
    /// `veyra chrome --do STEP`: input steps run before the frame is drawn.
    do_steps: Vec<String>,
    positional: Vec<String>,
}

fn parse_flags(args: &[String]) -> Flags {
    let mut flags = Flags::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--width" => {
                flags.width = args.get(i + 1).and_then(|v| v.parse().ok());
                i += 2;
            }
            "--height" => {
                flags.height = args.get(i + 1).and_then(|v| v.parse().ok());
                i += 2;
            }
            "--wait" => {
                flags.wait = args.get(i + 1).and_then(|v| v.parse().ok()).unwrap_or(0);
                i += 2;
            }
            "--scroll" => {
                flags.scroll = args.get(i + 1).and_then(|v| v.parse().ok()).unwrap_or(0.0);
                i += 2;
            }
            "--dpr" => {
                flags.dpr = args.get(i + 1).and_then(|v| v.parse().ok());
                i += 2;
            }
            "--full-page" => {
                flags.full_page = true;
                i += 1;
            }
            "--console" => {
                flags.console = true;
                i += 1;
            }
            "--after" => {
                flags.after = args.get(i + 1).and_then(|v| v.parse().ok()).unwrap_or(0);
                i += 2;
            }
            "--script" => {
                flags.script = args.get(i + 1).cloned();
                i += 2;
            }
            "--do" => {
                if let Some(v) = args.get(i + 1) {
                    flags.do_steps.push(v.clone());
                }
                i += 2;
            }
            "--hover" => {
                flags.hover = args.get(i + 1).cloned();
                i += 2;
            }
            "--focus" => {
                flags.focus = args.get(i + 1).cloned();
                i += 2;
            }
            "--save" => {
                flags.save = true;
                i += 1;
            }
            "--print" => {
                flags.print = true;
                i += 1;
            }
            "--save-assets" => {
                flags.save_assets = true;
                i += 1;
            }
            "--open-saved" => {
                flags.open_saved = true;
                i += 1;
            }
            "--find" => {
                flags.find = args.get(i + 1).cloned();
                i += 2;
            }
            "--menu" => {
                flags.menu = true;
                i += 1;
            }
            "--print-dialog" => {
                flags.print_dialog = true;
                i += 1;
            }
            "--section" => {
                flags.section = args.get(i + 1).cloned();
                i += 2;
            }
            "--url" => {
                flags.url = args.get(i + 1).cloned();
                i += 2;
            }
            "--zoom" => {
                flags.zoom = args.get(i + 1).and_then(|v| v.parse().ok());
                i += 2;
            }
            "--left" => {
                flags.left = args.get(i + 1).cloned();
                i += 2;
            }
            "--right" => {
                flags.right = args.get(i + 1).cloned();
                i += 2;
            }
            "--zoom-right" => {
                flags.zoom_right = args.get(i + 1).and_then(|v| v.parse().ok());
                i += 2;
            }
            "--extension" => {
                if let Some(path) = args.get(i + 1) {
                    flags.extensions.push(path.clone());
                }
                i += 2;
            }
            other => {
                flags.positional.push(other.to_string());
                i += 1;
            }
        }
    }
    flags
}

/// Two windows in one process, headless: different pages, a different zoom in
/// one of them, then the first closes while the second stays alive. Writes the
/// frames into `dir` and prints the window set as one JSON line.
fn second_windows(args: &[String]) -> ExitCode {
    let flags = parse_flags(args);
    let Some(dir) = flags.positional.first() else {
        eprintln!(
            "usage: veyra windows <dir> [--width N] [--height N] \
             [--left URL] [--right URL] [--zoom-right PCT]"
        );
        return ExitCode::FAILURE;
    };
    let width = flags.width.unwrap_or(1024.0) as usize;
    let height = flags.height.unwrap_or(768.0) as usize;
    let left = flags.left.clone().unwrap_or_else(|| "veyra://newtab".into());
    let right = flags.right.clone().unwrap_or_else(|| "veyra://about".into());
    let zoom_right = flags.zoom_right.unwrap_or(150);
    match veyra_shell::windows::proof(
        std::path::Path::new(dir),
        width,
        height,
        &left,
        &right,
        zoom_right,
    ) {
        Ok(summary) => {
            println!("{summary}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("veyra: {e}");
            ExitCode::FAILURE
        }
    }
}

fn load_page(url: &str, flags: &Flags) -> Page {
    let trace = std::env::var_os("VEYRA_DEBUG_LOAD").is_some();
    let t_load = std::time::Instant::now();
    // Zoom shrinks the CSS viewport and raises the raster density, exactly as
    // the shell does, so a shot at 200% is laid out at half the width and
    // rasterised at twice the pixels per CSS pixel.
    let zoom = (flags.zoom.unwrap_or(100.0) / 100.0).clamp(0.5, 5.0);
    let mut page = Page::load(
        url,
        LoadOptions {
            viewport: Size::new(
                flags.width.unwrap_or(1280.0) / zoom,
                flags.height.unwrap_or(900.0) / zoom,
            ),
            scripts: true,
            max_script_bytes: 64_000_000,
            dpr: flags.dpr.unwrap_or(1.0) * zoom,
            storage_dir: std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(|h| std::path::PathBuf::from(h).join(".veyra")),
            extensions: Vec::new(),
            ..LoadOptions::default()
        },
    );
    if trace { eprintln!("CLI Page::load ms={}", t_load.elapsed().as_millis()); }
    let t_pump = std::time::Instant::now();
    page.pump();
    if trace { eprintln!("CLI pump ms={}", t_pump.elapsed().as_millis()); }
    if flags.wait > 0 {
        let t_wait_pump = std::time::Instant::now();
        page.run_event_loop_for(flags.wait);
        if trace { eprintln!("CLI event loop ms={}", t_wait_pump.elapsed().as_millis()); }
    }
    if flags.scroll > 0.0 {
        page.set_scroll(veyra_common::Point::new(0.0, flags.scroll));
    }
    page
}

fn shot(args: &[String]) -> ExitCode {
    let flags = parse_flags(args);
    if flags.positional.len() < 2 {
        eprintln!(
            "usage: veyra shot <url> <out.png> [--width N] [--height N] [--wait MS] [--after MS] [--scroll Y] \
             [--full-page] [--script JS] [--hover X,Y] [--focus SELECTOR]"
        );
        return ExitCode::FAILURE;
    }
    let url = &flags.positional[0];
    let out = &flags.positional[1];
    let mut page = load_page(url, &flags);
    if let Some(js) = &flags.script {
        if let Err(e) = page.run_js(js) {
            eprintln!("script error: {e}");
        }
    }
    if flags.after > 0 {
        page.run_event_loop_for(flags.after);
    }
    // Live-state pseudo-classes, so a :hover or :focus rule can be rendered
    // and compared. A normal load leaves both unset.
    if flags.hover.is_some() || flags.focus.is_some() {
        if let Some(sel) = &flags.focus {
            let js = format!(
                "(function(){{var e=document.querySelector({sel:?}); if(e&&e.focus) e.focus();}})()"
            );
            if let Err(e) = page.run_js(&js) {
                eprintln!("focus script error: {e}");
            }
        }
        let focus = page.state.borrow().focused;
        let hover = match flags.hover.as_deref() {
            Some(spec) => match spec.split_once(',') {
                Some((x, y)) => {
                    let x = x.trim().parse::<f32>().unwrap_or(0.0);
                    let y = y.trim().parse::<f32>().unwrap_or(0.0);
                    page.node_at(x, y)
                }
                None => {
                    eprintln!("veyra: --hover takes X,Y");
                    None
                }
            },
            None => None,
        };
        if std::env::var_os("VEYRA_DEBUG_SHOT").is_some() {
            let s = page.state.borrow();
            eprintln!(
                "shot state: hover={:?} focus={:?}",
                hover.map(|n| (s.doc.tag_name(n).to_string(), s.doc.attr(n, "class").unwrap_or(""))),
                focus.map(|n| s.doc.tag_name(n).to_string())
            );
        }
        page.set_style_state(hover, focus);
    }
    let png = if flags.full_page {
        page.screenshot_full_png()
    } else {
        page.screenshot_png()
    };
    if let Err(e) = std::fs::write(out, &png) {
        eprintln!("veyra: cannot write {out}: {e}");
        return ExitCode::FAILURE;
    }
    println!("{}", page.info());
    if flags.console {
        for line in page.console.borrow().iter() {
            eprintln!("console: {line}");
        }
    }
    for e in &page.errors {
        eprintln!("error: {e}");
    }
    println!("saved {out} ({} bytes)", png.len());
    ExitCode::SUCCESS
}

/// Parse `--do` steps for the headless browser driver.
fn parse_actions(steps: &[String]) -> Vec<veyra_shell::SnapshotAction> {
    use veyra_shell::SnapshotAction as A;
    let mut out = Vec::new();
    let nums = |s: &str| -> Vec<f32> { s.split(',').filter_map(|v| v.trim().parse::<f32>().ok()).collect() };
    for step in steps {
        let (name, arg) = step.split_once(':').unwrap_or((step.as_str(), ""));
        let n = nums(arg);
        let a = match name {
            "move" if n.len() >= 2 => A::Move(n[0], n[1]),
            "down" if n.len() >= 2 => A::Down(n[0], n[1]),
            "up" if n.len() >= 2 => A::Up(n[0], n[1]),
            "click" if n.len() >= 2 => A::Click(n[0], n[1], 1),
            "dblclick" if n.len() >= 2 => A::Click(n[0], n[1], 2),
            "tripleclick" if n.len() >= 2 => A::Click(n[0], n[1], 3),
            "rclick" if n.len() >= 2 => A::RightClick(n[0], n[1]),
            "drag" if n.len() >= 4 => A::Drag(n[0], n[1], n[2], n[3]),
            "key" => {
                let mut parts = arg.split(':');
                let key = parts.next().unwrap_or("").to_string();
                let (mut ctrl, mut shift, mut alt) = (false, false, false);
                for m in parts {
                    match m.to_ascii_lowercase().as_str() {
                        "ctrl" => ctrl = true,
                        "shift" => shift = true,
                        "alt" => alt = true,
                        _ => {}
                    }
                }
                A::Key { key, ctrl, shift, alt }
            }
            "type" => A::Type(arg.to_string()),
            "clipboard" => A::Clipboard(arg.to_string()),
            "paste" => A::Paste,
            "menuitem" => A::MenuItem(arg.to_string()),
            "scroll" => A::Scroll(n.first().copied().unwrap_or(0.0)),
            "wait" => A::Wait(arg.parse::<u64>().unwrap_or(0)),
            other => {
                eprintln!("veyra: unknown --do step: {other}");
                continue;
            }
        };
        out.push(a);
    }
    out
}

/// `veyra chrome`: the browser's own UI, drawn by the same shell code the
/// window uses, so the toolbar menu and the settings page can be checked on a
/// machine with no display.
fn chrome(args: &[String]) -> ExitCode {
    let flags = parse_flags(args);
    let Some(out) = flags.positional.first() else {
        eprintln!(
            "usage: veyra chrome <out.png> [--url U] [--width N] [--height N] [--menu] \
             [--section NAME] [--extension PATH] [--wait MS]"
        );
        return ExitCode::FAILURE;
    };
    let wait = if flags.wait > 0 { flags.wait } else { 20_000 };
    let opts = veyra_shell::Snapshot {
        url: flags.url.clone().unwrap_or_else(|| "veyra://settings".into()),
        width: flags.width.unwrap_or(1024.0) as usize,
        height: flags.height.unwrap_or(768.0) as usize,
        menu: flags.menu,
        print_dialog: flags.print_dialog,
        section: flags.section.clone(),
        find: flags.find.clone(),
        save: flags.save,
        print: flags.print,
        save_assets: flags.save_assets,
        open_saved: flags.open_saved,
        extensions: flags.extensions.clone(),
        script: flags.script.clone(),
        wait: std::time::Duration::from_millis(wait),
        actions: parse_actions(&flags.do_steps),
    };
    match veyra_shell::snapshot(opts, std::path::Path::new(out)) {
        Ok(()) => {
            println!("saved {out}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("veyra: {e}");
            ExitCode::FAILURE
        }
    }
}

fn dump(args: &[String]) -> ExitCode {
    let flags = parse_flags(args);
    let Some(url) = flags.positional.first() else {
        eprintln!("usage: veyra dump <url> [--width N] [--height N] [--wait MS]");
        return ExitCode::FAILURE;
    };
    let page = load_page(url, &flags);
    println!("{}", page.info());
    println!("--- console ---");
    for line in page.console.borrow().iter() {
        println!("{line}");
    }
    println!("--- errors ---");
    for e in &page.errors {
        println!("{e}");
    }
    println!("--- text ---");
    let text = {
        let s = page.state.borrow();
        s.doc.text_content(s.doc.root)
    };
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    println!("{}", truncate_chars(&compact, 4000));
    ExitCode::SUCCESS
}

fn eval(args: &[String]) -> ExitCode {
    let flags = parse_flags(args);
    if flags.positional.len() < 2 {
        eprintln!("usage: veyra eval <url> <javascript> [--width N] [--height N] [--wait MS]");
        return ExitCode::FAILURE;
    }
    let mut page = load_page(&flags.positional[0], &flags);
    match page.run_js(&flags.positional[1]) {
        Ok(v) => {
            println!("{v}");
            if flags.after > 0 {
                page.run_event_loop_for(flags.after);
            }
            for e in &page.errors {
                eprintln!("error: {e}");
            }
            if flags.console {
                let lines = page.console.borrow();
                for line in lines.iter() {
                    eprintln!("console: {line}");
                }
            }
            if let Some(report) = veyra_js::profile_report() {
                eprintln!("{report}");
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("JavaScript error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `veyra pdf <url> <out.pdf> [--paper a4|letter] [--landscape]`: prints the
/// page through the same print path the browser uses, then writes the file.
fn pdf(args: &[String]) -> ExitCode {
    use veyra_engine::print::{Paper, PaperSize};
    let mut paper = Paper::a4();
    let mut filtered: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--paper" => {
                if let Some(v) = args.get(i + 1) {
                    paper.size = match v.to_ascii_lowercase().as_str() {
                        "letter" | "us-letter" => PaperSize::Letter,
                        _ => PaperSize::A4,
                    };
                    i += 1;
                }
            }
            "--landscape" => paper.landscape = true,
            other => filtered.push(other.to_string()),
        }
        i += 1;
    }
    let flags = parse_flags(&filtered);
    if flags.positional.len() < 2 {
        eprintln!("usage: veyra pdf <url> <out.pdf> [--paper a4|letter] [--landscape] [--width N] [--height N]");
        return ExitCode::FAILURE;
    }
    let out = flags.positional[1].clone();
    let mut page = load_page(&flags.positional[0], &flags);
    match page.print_pdf(paper) {
        Ok(result) => {
            if let Err(e) = std::fs::write(&out, &result.bytes) {
                eprintln!("veyra: {e}");
                return ExitCode::FAILURE;
            }
            println!(
                "wrote {out} · {} pages · {} bytes · paper {} · {} chars outside the base 14 fonts",
                result.pages,
                result.bytes.len(),
                paper.label(),
                result.dropped
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("veyra: {e}");
            ExitCode::FAILURE
        }
    }
}

fn boxes(args: &[String]) -> ExitCode {
    let flags = parse_flags(args);
    let Some(url) = flags.positional.first() else {
        eprintln!("usage: veyra boxes <url>");
        return ExitCode::FAILURE;
    };
    let mut page = load_page(url, &flags);
    page.rebuild();
    println!("{}", page.info());
    if let Some(layout) = &page.layout {
        if let Some(root) = &layout.root {
            print_box(root, 0);
        }
        for t in &layout.texts {
            println!("TEXT {:?} rect={:?} baseline={}", t.text, t.rect, t.baseline);
        }
    }
    ExitCode::SUCCESS
}

fn print_box(b: &veyra_layout::LayoutBox, depth: usize) {
    println!(
        "{}{} node={:?} rect=({:.1},{:.1},{:.1},{:.1}) display={:?}",
        "  ".repeat(depth),
        b.tag,
        b.node,
        b.rect.x,
        b.rect.y,
        b.rect.w,
        b.rect.h,
        b.style.display
    );
    if b.style.background_color.a > 0 {
        println!(
            "{}  bg={:?} radius={}",
            "  ".repeat(depth),
            b.style.background_color,
            b.style.border_radius
        );
    }
    for c in &b.children {
        print_box(c, depth + 1);
    }
}

fn fetch(args: &[String]) -> ExitCode {
    let Some(url) = args.first() else {
        eprintln!("usage: veyra fetch <url>");
        return ExitCode::FAILURE;
    };
    let client = match veyra_net::Client::new() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("veyra: {e}");
            return ExitCode::FAILURE;
        }
    };
    match client.get_text(url) {
        Ok(resp) => {
            println!("HTTP {} {} ({})", resp.status, resp.reason, resp.url);
            for (k, v) in &resp.headers {
                println!("{k}: {v}");
            }
            println!();
            print!("{}", String::from_utf8_lossy(&resp.body));
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("veyra: {e}");
            ExitCode::FAILURE
        }
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}
