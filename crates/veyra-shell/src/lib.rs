//! Veyra's desktop shell: a framebuffer window with tabs, an address bar,
//! bookmarks, history and a small developer panel. Rendering is entirely
//! software; the window backend only supplies pixels and input events.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use minifb::{InputCallback, Key, KeyRepeat, MouseButton, MouseMode, Window, WindowOptions};

use veyra_gpu as gpu;
use veyra_common::{Color, EditCommand, Rect, Size, TextEdit};
use veyra_engine::devtools::highlight_color;
use veyra_engine::{dock_height, panel_rect, Browser, DevPanel, KeyInput, Page};
use veyra_paint::{Canvas, FontSystem};
use veyra_layout::FontSpec;

const TAB_H: f32 = 34.0;
const TOOL_H: f32 = 46.0;
const BOOK_H: f32 = 26.0;
const CHROME_H: f32 = TAB_H + TOOL_H + BOOK_H;
const TAB_W: f32 = 188.0;
const OVERLAY_W: f32 = 430.0;

const BG: Color = Color::rgb(22, 24, 29);
const BG2: Color = Color::rgb(30, 33, 40);
const BG3: Color = Color::rgb(42, 46, 56);
const FG: Color = Color::rgb(232, 236, 244);
const DIM: Color = Color::rgb(148, 158, 176);
const ACCENT: Color = Color::rgb(110, 231, 183);
const ACCENT_DARK: Color = Color::rgb(24, 62, 52);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Overlay {
    None,
    History,
    Bookmarks,
}

/// Characters the OS delivered for the keys typed this frame, already
/// resolved by the user's keyboard layout and auto-repeat.
struct TypedChars(Rc<RefCell<Vec<char>>>);

impl InputCallback for TypedChars {
    fn add_char(&mut self, uni_char: u32) {
        if let Some(c) = char::from_u32(uni_char) {
            if !c.is_control() {
                self.0.borrow_mut().push(c);
            }
        }
    }
}

struct Shell {
    browser: Browser,
    fonts: FontSystem,
    editing: bool,
    address: TextEdit,
    typed: Rc<RefCell<Vec<char>>>,
    clipboard: Option<arboard::Clipboard>,
    /// Fallback clipboard when the system one is unavailable.
    local_clipboard: String,
    overlay: Overlay,
    dev: DevPanel,
    /// (pointer y, panel height) while the dock's top edge is being dragged.
    dev_drag: Option<(f32, f32)>,
    status: String,
    /// Persistent disclosure for the extension runtime. It must stay visible
    /// because the MV3 background is a cooperative emulation, not a Worker.
    extension_label: String,
    mouse_down: bool,
    last_size: (usize, usize),
    last_tick: Instant,
    /// Drives the indeterminate progress bar while a page loads.
    spinner: f32,
    /// Set when input, navigation or a page change may alter the pixels. An
    /// idle browser skips render, composite and buffer conversion entirely.
    pending_render: bool,
    /// Reused across frames. Allocating a viewport-sized canvas and a `u32`
    /// framebuffer on every frame churned ~8 MB per frame at 60 fps for exactly
    /// the same bytes.
    frame: Option<Canvas>,
    buffer: Vec<u32>,
}

pub fn run(home: Option<String>) -> Result<(), String> {
    run_with_extensions(home, &[])
}

pub fn run_with_extensions(home: Option<String>, extensions: &[String]) -> Result<(), String> {
    let mut browser = Browser::new(Size::new(1280.0, 700.0));
    for dir in extensions {
        match browser.load_extension(dir) {
            Ok(id) => eprintln!("veyra: loaded extension {id} from {dir}"),
            Err(e) => eprintln!("veyra: extension {dir}: {e}"),
        }
    }
    for error in browser.extension_errors() {
        eprintln!("veyra: extension error: {error}");
    }
    // minifb exposes a framebuffer, not a display-density API, so the desktop
    // shell can only take a ratio from the environment. Android passes its
    // real display density. Page pixels are rasterised at this ratio and
    // composited down into the logical window.
    if let Ok(dpr) = std::env::var("VEYRA_DPR").unwrap_or_default().parse::<f32>() {
        browser.set_dpr(dpr);
    }
    if let Some(home) = home {
        if !home.trim().is_empty() {
            browser.navigate(&normalize_url(&home));
        }
    }
    let mut window = Window::new(
        "Veyra — independent browser",
        1280,
        820,
        WindowOptions {
            resize: true,
            ..WindowOptions::default()
        },
    )
    .map_err(|e| format!("cannot open a window: {e}"))?;
    window.set_target_fps(60);
    // Frames go to the screen through the GPU unless that is unavailable or
    // `VEYRA_RENDERER=cpu` asks for the window system's CPU copy. Declared
    // after `window` so it is dropped first: its surface uses the window.
    let mut presenter = gpu_presenter(&window);
    if presenter.is_some() {
        // The swap chain presents in step with the display; minifb's own
        // frame limiter would only add a second wait.
        window.set_target_fps(0);
    }
    // Holding a key repeats it after the usual half-second delay.
    window.set_key_repeat_delay(0.45);
    window.set_key_repeat_rate(0.035);
    let typed = Rc::new(RefCell::new(Vec::new()));
    window.set_input_callback(Box::new(TypedChars(typed.clone())));
    let extension_label = extension_label(&browser);
    let mut shell = Shell {
        browser,
        fonts: FontSystem::new(),
        editing: false,
        address: TextEdit::default(),
        typed,
        clipboard: arboard::Clipboard::new().ok(),
        local_clipboard: String::new(),
        overlay: Overlay::None,
        dev: DevPanel::new(),
        dev_drag: None,
        status: String::new(),
        extension_label,
        mouse_down: false,
        last_size: (0, 0),
        last_tick: Instant::now(),
        spinner: 0.0,
        pending_render: true,
        frame: None,
        buffer: Vec::new(),
    };
    shell.dev.height = load_dev_height();
    shell.resize(1280, 820);
    while window.is_open() {
        let (w, h) = window.get_size();
        if w < 360 || h < 240 {
            std::thread::sleep(Duration::from_millis(16));
            continue;
        }
        if (w, h) != shell.last_size {
            shell.resize(w, h);
        }
        // A panic inside one page (a script, a layout or paint bug) must not
        // take the whole browser down: the frame's engine work runs under
        // `catch_unwind`, and a page that panics is replaced by an error page.
        let frame = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            shell.handle_input(&mut window, w, h);
            if window.is_open() && shell.browser.poll() {
                // A page was installed: its first frame must be painted even
                // if no input arrived on this tick.
                shell.pending_render = true;
            }
        }));
        if let Err(payload) = frame {
            shell.browser.recover_from_panic(&panic_message(&payload));
        }
        if !window.is_open() {
            break;
        }
        if shell.browser.is_loading() {
            shell.spinner = (shell.spinner + 0.02).fract();
        } else {
            shell.spinner = 0.0;
        }
        if shell.editing {
            window.set_title("Veyra — type an address");
        } else if let Some(tab) = shell.browser.active_tab() {
            window.set_title(&format!("{} — Veyra", tab.title()));
        }
        let loading = shell.browser.is_loading();
        let page_changed = shell.active_page_needs_paint();
        if shell.pending_render || loading || page_changed {
            // With a GPU the frame is recorded and painted there; otherwise it
            // is rasterised on the CPU into `shell.buffer`.
            let gpu_frame = presenter.is_some();
            let mut recorded = None;
            let painted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if gpu_frame {
                    recorded = Some(shell.render_list(w, h));
                } else {
                    shell.render(w, h);
                }
            }));
            if let Err(payload) = painted {
                shell.browser.recover_from_panic(&panic_message(&payload));
                shell.frame = None;
                recorded = None;
                shell.render(w, h);
            }
            if loading {
                // The progress bar animates even when the page itself is
                // unchanged, so keep presenting frames until it stops.
                shell.pending_render = true;
            }
            let mut shown = false;
            if let Some(gpu) = presenter.as_mut() {
                let result = match &recorded {
                    Some(list) => gpu.present_list(list),
                    None => gpu.present(&shell.buffer, w, h),
                };
                match result {
                    Ok(_) => {
                        window.update();
                        shown = true;
                    }
                    Err(e) => {
                        eprintln!("veyra: GPU presentation failed ({e}); switching to the CPU path");
                        presenter = None;
                        window.set_target_fps(60);
                    }
                }
            }
            if !shown {
                if recorded.is_some() {
                    // The GPU failed on a recorded frame: rasterise it instead.
                    shell.render(w, h);
                }
                if let Err(e) = window.update_with_buffer(&shell.buffer, w, h) {
                    return Err(format!("framebuffer update failed: {e}"));
                }
            }
            shell.pending_render = false;
        } else {
            // No pixels changed. Pump the window's event queue without
            // uploading or converting a frame, so an idle page costs nothing.
            window.update();
            std::thread::sleep(Duration::from_millis(4));
        }
    }
    shell.browser.save_profile();
    save_dev_height(shell.dev.height);
    Ok(())
}

/// The GPU presenter for `window`, or None to present through the window
/// system on the CPU. `VEYRA_RENDERER=cpu` forces the CPU path and
/// `VEYRA_RENDERER=gpu` the GPU path; macOS defaults to the CPU path until
/// presenting on minifb's Metal-backed view has been verified there.
fn gpu_presenter(window: &Window) -> Option<gpu::GpuPresenter> {
    let choice = std::env::var("VEYRA_RENDERER").unwrap_or_default().to_ascii_lowercase();
    if choice == "cpu" || (cfg!(target_os = "macos") && choice != "gpu") {
        eprintln!("veyra: rendering on the CPU");
        return None;
    }
    let size = window.get_size();
    // SAFETY: the presenter is stored in a local declared after the window in
    // `run`, so it is dropped before the window it draws into.
    match unsafe { gpu::GpuPresenter::new(window, size.0, size.1) } {
        Ok(p) => {
            eprintln!("veyra: GPU rendering on {}", p.describe());
            Some(p)
        }
        Err(e) => {
            eprintln!("veyra: GPU unavailable ({e}); rendering on the CPU");
            None
        }
    }
}

impl Shell {
    fn resize(&mut self, w: usize, h: usize) {
        self.pending_render = true;
        self.last_size = (w, h);
        // The page lays out into the space the chrome and the dock leave. On a
        // phone the dock is a full-height sheet, so the page is kept at a
        // minimal viewport behind it rather than reflowing to a sliver.
        let content_h = if self.dev.open {
            if w < 700 {
                1.0
            } else {
                let dock = dock_height(w as f32, h as f32, CHROME_H, self.dev.height);
                (h as f32 - CHROME_H - dock).max(1.0)
            }
        } else {
            (h as f32 - CHROME_H).max(1.0)
        };
        self.browser.set_viewport(Size::new(w as f32, content_h));
    }

    fn toggle_devtools(&mut self, w: usize, h: usize) {
        let Shell { browser, dev, .. } = self;
        let open = !dev.open;
        match browser.active_page_mut() {
            Some(page) => dev.set_open(page, open),
            None => dev.open = open,
        }
        self.overlay = Overlay::None;
        self.dev.console_focus = false;
        self.dev_drag = None;
        self.resize(w, h);
    }

    fn dev_panel_rect(&self, w: usize, h: usize) -> veyra_common::Rect {
        let height = dock_height(w as f32, h as f32, CHROME_H, self.dev.height);
        panel_rect(w, h, CHROME_H, height)
    }

    fn active_page_mut(&mut self) -> Option<&mut Page> {
        self.browser.active_page_mut()
    }

    /// True when the active page would paint different pixels on this tick.
    fn active_page_needs_paint(&mut self) -> bool {
        self.browser
            .active_page_mut()
            .map(|page| page.needs_paint())
            .unwrap_or(false)
    }

    fn address_text(&self) -> String {
        self.browser
            .active_tab()
            .map(|t| t.url())
            .unwrap_or_else(|| "veyra://newtab".into())
    }

    fn navigate(&mut self, input: &str) {
        let url = normalize_url(input);
        if url.is_empty() {
            return;
        }
        self.browser.navigate(&url);
        self.editing = false;
        self.status.clear();
        let (w, h) = self.last_size;
        self.resize(w, h);
    }

    fn handle_input(&mut self, window: &mut Window, w: usize, h: usize) {
        let mut activity = false;
        let ctrl = window.is_key_down(Key::LeftCtrl) || window.is_key_down(Key::RightCtrl);
        let alt = window.is_key_down(Key::LeftAlt) || window.is_key_down(Key::RightAlt);
        let shift = window.is_key_down(Key::LeftShift) || window.is_key_down(Key::RightShift);

        let down = window.get_keys();
        if !down.is_empty() {
            activity = true;
        }
        if std::env::var_os("VEYRA_DEBUG_KEYS").is_some() && !down.is_empty() {
            eprintln!("[keys] down={down:?} typed={:?}", self.typed.borrow());
        }
        // Shortcuts fire once per press.
        for key in window.get_keys_pressed(KeyRepeat::No) {
            activity = true;
            match key {
                Key::F5 => self.browser.reload(),
                Key::F12 => self.toggle_devtools(w, h),
                Key::Escape => {
                    if self.dev.open {
                        if self.dev.picker {
                            self.dev.picker = false;
                        } else if self.dev.console_focus {
                            self.dev.console_focus = false;
                        } else {
                            self.toggle_devtools(w, h);
                        }
                    } else if self.editing {
                        self.editing = false;
                        self.address = TextEdit::default();
                        self.overlay = Overlay::None;
                    } else if self.overlay != Overlay::None {
                        self.overlay = Overlay::None;
                    } else {
                        self.forward_key("Escape", "Escape", ctrl, shift, alt, false);
                    }
                }
                Key::L if ctrl => self.start_editing(),
                Key::T if ctrl => {
                    self.browser.new_tab("veyra://newtab");
                    self.editing = false;
                }
                Key::W if ctrl => {
                    self.browser.close_tab(self.browser.active);
                    self.editing = false;
                }
                Key::R if ctrl => self.browser.reload(),
                Key::I if ctrl && shift => self.toggle_devtools(w, h),
                Key::H if ctrl => self.toggle_overlay(Overlay::History),
                Key::B if ctrl => self.toggle_overlay(Overlay::Bookmarks),
                Key::D if ctrl => {
                    self.browser.bookmark_current();
                    self.status = if self.browser.is_bookmarked() {
                        "Bookmark saved".into()
                    } else {
                        "Bookmark removed".into()
                    };
                }
                Key::Left if alt => self.browser.back(),
                Key::Right if alt => self.browser.forward(),
                Key::Enter => {
                    if self.dev.open && self.dev.console_focus {
                        let Shell { browser, dev, .. } = self;
                        if let Some(page) = browser.active_page_mut() {
                            dev.submit_console(page);
                        }
                    } else if self.editing {
                        let value = self.address.text.clone();
                        self.navigate(&value);
                    } else {
                        self.forward_key("Enter", "Enter", ctrl, shift, alt, false);
                    }
                }
                Key::Tab => {
                    if !self.editing {
                        self.forward_key("Tab", "Tab", ctrl, shift, alt, false);
                    }
                }
                Key::A if ctrl => self.edit_shortcut('a'),
                Key::C if ctrl => self.edit_shortcut('c'),
                Key::X if ctrl => self.edit_shortcut('x'),
                Key::V if ctrl => self.paste(),
                _ => {}
            }
        }

        // Editing and navigation keys repeat while held.
        for key in window.get_keys_pressed(KeyRepeat::Yes) {
            let name = match key {
                Key::Backspace => "Backspace",
                Key::Delete => "Delete",
                Key::Left if !alt => "ArrowLeft",
                Key::Right if !alt => "ArrowRight",
                Key::Up => "ArrowUp",
                Key::Down => "ArrowDown",
                Key::Home => "Home",
                Key::End => "End",
                Key::PageUp => "PageUp",
                Key::PageDown => "PageDown",
                _ => continue,
            };
            if self.dev.open && self.dev.console_focus {
                if name == "Backspace" {
                    self.dev.console_input.pop();
                }
                continue;
            }
            if self.editing {
                let cmd = match name {
                    "Backspace" => Some(EditCommand::Backspace { word: ctrl }),
                    "Delete" => Some(EditCommand::Delete { word: ctrl }),
                    "ArrowLeft" => Some(EditCommand::Left { select: shift, word: ctrl }),
                    "ArrowRight" => Some(EditCommand::Right { select: shift, word: ctrl }),
                    "Home" | "ArrowUp" => Some(EditCommand::Home { select: shift }),
                    "End" | "ArrowDown" => Some(EditCommand::End { select: shift }),
                    _ => None,
                };
                if let Some(cmd) = cmd {
                    self.address.apply(cmd);
                }
            } else {
                self.forward_key(name, name, ctrl, shift, alt, false);
            }
        }

        // Text the OS typed (layout-aware, auto-repeating).
        let typed: String = self.typed.borrow_mut().drain(..).collect();
        if !typed.is_empty() {
            activity = true;
        }
        if !typed.is_empty() && !ctrl && !alt {
            if self.dev.open && self.dev.console_focus {
                let Shell { browser, dev, .. } = self;
                if let Some(page) = browser.active_page_mut() {
                    for c in typed.chars() {
                        dev.console_key(page, "", Some(c));
                    }
                }
            } else if self.editing {
                self.address.insert(&typed);
            } else if let Some(page) = self.active_page_mut() {
                page.handle_text_input(&typed);
                if let Some(url) = page.take_navigation() {
                    self.navigate(&url.to_string());
                }
            }
        }

        // Content area clicking and wheel scrolling.
        let (mx, my) = window.get_mouse_pos(MouseMode::Discard).unwrap_or((-1.0, -1.0));
        let down = window.get_mouse_down(MouseButton::Left);
        let pressed = down && !self.mouse_down;
        let released = !down && self.mouse_down;
        if down || pressed {
            activity = true;
        }
        if self.dev.open {
            let panel = self.dev_panel_rect(w, h);
            // Dragging the dock's top edge resizes it; the page relayouts at
            // the new height on every step so no stale offset survives.
            if pressed && w >= 700 && (my as f32 - panel.y).abs() <= 6.0 {
                self.dev_drag = Some((my as f32, self.dev.height));
                activity = true;
            } else if let Some((start_y, start_h)) = self.dev_drag {
                if down {
                    let max = (h as f32 - CHROME_H - 120.0).max(140.0);
                    self.dev.height = (start_h + start_y - my as f32).clamp(140.0, max);
                    self.resize(w, h);
                    activity = true;
                }
                if released {
                    save_dev_height(self.dev.height);
                    self.dev_drag = None;
                }
            }
            if self.dev.picker && !down && my >= CHROME_H && (my as f32) < panel.y {
                let before = self.dev.hover;
                let Shell { browser, dev, .. } = self;
                if let Some(page) = browser.active_page_mut() {
                    dev.hover_at(page, mx as f32, my as f32 - CHROME_H);
                }
                if before != dev.hover {
                    activity = true;
                }
            }
        }
        self.mouse_down = down;
        if pressed && mx >= 0.0 && my >= 0.0 && self.dev_drag.is_none() {
            self.click(mx as f32, my as f32, w, h);
        }
        // Each axis scrolls its own direction. Feeding the vertical wheel into
        // the horizontal offset as well dragged the page sideways on every
        // notch down and back again on every notch up. Shift turns a vertical
        // wheel into a horizontal scroll, as in other browsers.
        let (wheel_x, wheel_y) = window.get_scroll_wheel().unwrap_or((0.0, 0.0));
        let (wheel_x, wheel_y) = if shift && wheel_x.abs() < 0.01 { (wheel_y, 0.0) } else { (wheel_x, wheel_y) };
        if wheel_x.abs() > 0.01 || wheel_y.abs() > 0.01 {
            activity = true;
        }
        if wheel_x.abs() > 0.01 || wheel_y.abs() > 0.01 {
            let panel_y = if self.dev.open { Some(self.dev_panel_rect(w, h).y) } else { None };
            match panel_y {
                Some(top) if (my as f32) >= top => {
                    let Shell { browser, dev, .. } = self;
                    if let Some(page) = browser.active_page_mut() {
                        dev.wheel(page, wheel_y * 120.0);
                    }
                }
                _ if my as f32 >= CHROME_H && self.overlay == Overlay::None => {
                    if let Some(page) = self.active_page_mut() {
                        // Whole pixels keep the incremental scroll path (shift the
                        // painted bitmap, rasterise only the exposed strip) usable.
                        let dx = (-wheel_x * 120.0).round();
                        let dy = (-wheel_y * 120.0).round();
                        page.scroll_by(dx, dy);
                    }
                }
                _ => {}
            }
        }

        // Timers and animation frames keep running even without input.
        if self.last_tick.elapsed() >= Duration::from_millis(16) {
            self.last_tick = Instant::now();
            if let Some(page) = self.active_page_mut() {
                page.run_timers_once();
                if page.needs_paint() {
                    activity = true;
                }
            }
        }
        if activity {
            self.pending_render = true;
        }
    }

    fn start_editing(&mut self) {
        self.editing = true;
        self.address = TextEdit::new(&self.address_text());
        self.address.apply(EditCommand::SelectAll);
    }

    /// Sends a key to the page; follows a navigation it caused (Enter in a
    /// search box) and copies what Ctrl+C/X returned.
    fn forward_key(&mut self, key: &str, code: &str, ctrl: bool, shift: bool, alt: bool, repeat: bool) {
        if self.editing {
            return;
        }
        let input = KeyInput { key: key.to_string(), code: code.to_string(), ctrl, shift, alt, repeat };
        let mut nav = None;
        let mut copied = None;
        if let Some(page) = self.active_page_mut() {
            copied = page.handle_key_input(&input);
            nav = page.take_navigation();
        }
        if let Some(text) = copied {
            self.set_clipboard(&text);
        }
        if let Some(url) = nav {
            self.navigate(&url.to_string());
        }
    }

    /// Ctrl+A / Ctrl+C / Ctrl+X in the address bar or the page.
    fn edit_shortcut(&mut self, letter: char) {
        if self.editing {
            match letter {
                'a' => {
                    self.address.apply(EditCommand::SelectAll);
                }
                'c' | 'x' => {
                    let text = self.address.selected_text();
                    if !text.is_empty() {
                        self.set_clipboard(&text);
                        if letter == 'x' {
                            self.address.insert("");
                        }
                    }
                }
                _ => {}
            }
            return;
        }
        let l = letter.to_string();
        let code = format!("Key{}", letter.to_ascii_uppercase());
        self.forward_key(&l, &code, true, false, false, false);
    }

    fn paste(&mut self) {
        let text = self.get_clipboard();
        if text.is_empty() {
            return;
        }
        if self.editing {
            self.address.insert(&text.replace(['\r', '\n'], " "));
        } else if let Some(page) = self.active_page_mut() {
            page.paste_text(&text);
        }
    }

    fn set_clipboard(&mut self, text: &str) {
        self.local_clipboard = text.to_string();
        if let Some(cb) = self.clipboard.as_mut() {
            let _ = cb.set_text(text.to_string());
        }
    }

    fn get_clipboard(&mut self) -> String {
        if let Some(cb) = self.clipboard.as_mut() {
            if let Ok(t) = cb.get_text() {
                return t;
            }
        }
        self.local_clipboard.clone()
    }

    fn toggle_overlay(&mut self, overlay: Overlay) {
        self.overlay = if self.overlay == overlay { Overlay::None } else { overlay };
    }

    fn click(&mut self, x: f32, y: f32, w: usize, h: usize) {
        if self.dev.open {
            let panel = self.dev_panel_rect(w, h);
            if x >= panel.x && y >= panel.y {
                let Shell { browser, dev, .. } = self;
                if let Some(page) = browser.active_page_mut() {
                    dev.click(page, x - panel.x, y - panel.y);
                }
                if !dev.open {
                    self.resize(w, h);
                }
                self.pending_render = true;
                return;
            }
            if self.dev.picker && y >= CHROME_H {
                let Shell { browser, dev, .. } = self;
                if let Some(page) = browser.active_page_mut() {
                    dev.pick(page, x, y - CHROME_H);
                }
                self.pending_render = true;
                return;
            }
        }
        if self.overlay != Overlay::None {
            if x > w as f32 - OVERLAY_W {
                if y < TAB_H && x > w as f32 - 32.0 {
                    self.overlay = Overlay::None;
                    return;
                }
                if self.overlay == Overlay::History {
                    let idx = ((y - 60.0) / 38.0).floor() as isize;
                    if idx >= 0 {
                        let len = self.browser.history.len();
                        let start = len.saturating_sub(24);
                        let entries: Vec<String> = self.browser.history[start..]
                            .iter()
                            .rev()
                            .map(|e| e.url.to_string())
                            .collect();
                        if let Some(url) = entries.get(idx as usize).cloned() {
                            self.navigate(&url);
                        }
                    }
                } else if self.overlay == Overlay::Bookmarks {
                    let idx = ((y - 60.0) / 38.0).floor() as isize;
                    if idx >= 0 {
                        if let Some(url) = self.browser.bookmarks.get(idx as usize).map(|b| b.url.to_string()) {
                            self.navigate(&url);
                        }
                    }
                }
                return;
            }
            self.overlay = Overlay::None;
        }
        if y < TAB_H {
            let idx = ((x - 8.0) / (TAB_W + 4.0)).floor() as isize;
            if idx >= 0 && (idx as usize) < self.browser.tabs.len() {
                let left = 8.0 + idx as f32 * (TAB_W + 4.0);
                if x > left + TAB_W - 26.0 {
                    self.browser.close_tab(idx as usize);
                } else {
                    self.browser.activate(idx as usize);
                    self.editing = false;
                }
            } else if x >= 8.0 + self.browser.tabs.len() as f32 * (TAB_W + 4.0) {
                self.browser.new_tab("veyra://newtab");
                self.editing = false;
            }
            return;
        }
        if y < TAB_H + TOOL_H {
            if x < 44.0 {
                self.browser.back();
            } else if x < 78.0 {
                self.browser.forward();
            } else if x < 112.0 {
                self.browser.reload();
            } else if x < 152.0 {
                self.toggle_devtools(w, h);
            } else if x > w as f32 - 44.0 {
                self.browser.bookmark_current();
                self.status = if self.browser.is_bookmarked() {
                    "Bookmark saved".into()
                } else {
                    "Bookmark removed".into()
                };
            } else if x > w as f32 - 86.0 {
                self.toggle_overlay(Overlay::History);
            } else if !self.editing {
                self.start_editing();
            }
            return;
        }
        if y < CHROME_H {
            let mut bx = 10.0;
            for i in 0..self.browser.bookmarks.len() {
                let title = self.browser.bookmarks[i].title.chars().take(18).collect::<String>();
                let bw = (title.chars().count() as f32 * 7.2 + 26.0).min(200.0);
                if x >= bx && x <= bx + bw {
                    let url = self.browser.bookmarks[i].url.to_string();
                    self.navigate(&url);
                    return;
                }
                bx += bw + 6.0;
            }
            return;
        }
        let cx = x;
        let cy = y - CHROME_H;
        let mut nav = None;
        if let Some(page) = self.active_page_mut() {
            nav = page.handle_click(cx, cy);
            if page.reload_requested() {
                self.browser.reload();
            }
        }
        if let Some(url) = nav {
            self.navigate(&url.to_string());
        }
        let (_, ch) = (w, h);
        let _ = ch;
    }

    fn render(&mut self, w: usize, h: usize) -> &[u32] {
        let mut canvas = match self.frame.take() {
            Some(canvas) if canvas.width == w && canvas.height == h && !canvas.is_recording() => canvas,
            _ => Canvas::new(w, h),
        };
        self.compose(&mut canvas, w, h);
        canvas.to_u32_buffer(&mut self.buffer);
        self.frame = Some(canvas);
        &self.buffer
    }

    /// The whole window frame as a display list for the GPU: chrome and
    /// overlays drawn by the same code as `render`, the page embedded as its
    /// recorded display list.
    fn render_list(&mut self, w: usize, h: usize) -> veyra_paint::DisplayList {
        let mut canvas = Canvas::recording(w, h, true);
        self.compose(&mut canvas, w, h);
        canvas.into_display_list()
    }

    fn compose(&mut self, canvas: &mut Canvas, w: usize, h: usize) {
        let mut canvas = canvas;
        canvas.fill(BG);
        canvas.fill_rect(Rect::new(0.0, 0.0, w as f32, TAB_H), BG, Rect::new(0.0, 0.0, w as f32, h as f32));
        canvas.fill_rect(Rect::new(0.0, TAB_H, w as f32, TOOL_H), BG2, Rect::new(0.0, 0.0, w as f32, h as f32));
        canvas.fill_rect(Rect::new(0.0, TAB_H + TOOL_H, w as f32, BOOK_H), BG, Rect::new(0.0, 0.0, w as f32, h as f32));

        self.draw_tabs(&mut canvas, w);
        self.draw_toolbar(&mut canvas, w);
        self.draw_bookmarks(&mut canvas, w, h);

        let mut scroll_state = None;
        let mut highlight = None;
        let Shell { browser, dev, .. } = self;
        if let Some(page) = browser.active_page_mut() {
            // `paint` returns a cached bitmap until the page, scroll offset or
            // viewport changes, so idle frames only composite instead of
            // laying out and rasterizing the whole document again.
            let viewport_h = page.viewport.h;
            scroll_state = Some((page.content_size(), page.scroll(), viewport_h));
            let dst = Rect::new(0.0, CHROME_H, (w as f32).max(1.0), viewport_h.max(1.0));
            let clip = Rect::new(0.0, CHROME_H, w as f32, (h as f32 - CHROME_H).max(1.0));
            if canvas.is_recording() {
                canvas.composite_list(page.display_list(), dst, 1.0, clip);
            } else {
                let content = page.paint();
                canvas.composite(content, dst, 1.0, clip);
            }
            if dev.open && dev.picker {
                if let Some(node) = dev.hover {
                    if let Some(b) = page.devtools_box_model(node) {
                        highlight = Some((b, page.scroll()));
                    }
                }
            }
        }
        if let Some((b, scroll)) = highlight {
            // Standard devtools colours, outermost first: margin orange,
            // border yellow, padding green, content blue. The fills are
            // translucent, so the nested boxes tint each other.
            let clip = Rect::new(0.0, CHROME_H, w as f32, (h as f32 - CHROME_H).max(1.0));
            for (part, r) in [
                ("margin", b.margin),
                ("border", b.border),
                ("padding", b.padding),
                ("content", b.content),
            ] {
                let screen = Rect::new(r.x - scroll.x, CHROME_H + r.y - scroll.y, r.w, r.h);
                canvas.fill_rect(screen, highlight_color(part), clip);
            }
        }
        if let Some((content_size, scroll, viewport_h)) = scroll_state {
            self.draw_scrollbar(&mut canvas, content_size, scroll, w, h, viewport_h);
        }

        if self.dev.open {
            let rect = self.dev_panel_rect(w, h);
            let Shell { browser, dev, fonts, .. } = self;
            match browser.active_page_mut() {
                Some(page) => dev.paint(page, &mut canvas, fonts, rect),
                None => canvas.fill_rect(rect, Color::rgb(24, 26, 31), Rect::new(0.0, 0.0, w as f32, h as f32)),
            }
        }

        if self.browser.is_loading() {
            let full = w as f32;
            let clip = Rect::new(0.0, 0.0, full, h as f32);
            let bar_w = (full * 0.22).max(60.0);
            let x = (full - bar_w) * self.spinner;
            canvas.fill_rect(Rect::new(0.0, CHROME_H - 2.0, full, 2.0), BG3, clip);
            canvas.fill_rect(Rect::new(x, CHROME_H - 2.0, bar_w, 2.0), ACCENT, clip);
        }

        if self.overlay != Overlay::None {
            self.draw_overlay(&mut canvas, w, h);
        }

        if !self.extension_label.is_empty() && !self.dev.open {
            let label = self.extension_label.clone();
            draw_text(&mut self.fonts, &mut canvas, &label, 12.0, h as f32 - 34.0, 24.0, 11.0, false, DIM, Rect::new(0.0, 0.0, w as f32, h as f32));
        }
        if !self.status.is_empty() && !self.dev.open {
            let status = self.status.clone();
            let bg = Rect::new(12.0, h as f32 - 34.0, (status.chars().count() as f32 * 7.4 + 24.0).min(w as f32 - 24.0), 24.0);
            canvas.fill_round_rect(bg, 8.0, BG3, Rect::new(0.0, 0.0, w as f32, h as f32));
            draw_text(&mut self.fonts, &mut canvas, &status, bg.x + 12.0, bg.y, bg.h, 12.0, false, FG, Rect::new(0.0, 0.0, w as f32, h as f32));
        }

    }

    fn draw_tabs(&mut self, canvas: &mut Canvas, w: usize) {
        let clip = Rect::new(0.0, 0.0, w as f32, TAB_H);
        let count = self.browser.tabs.len();
        for i in 0..count {
            let x = 8.0 + i as f32 * (TAB_W + 4.0);
            if x > w as f32 - 40.0 {
                break;
            }
            let active = i == self.browser.active;
            let r = Rect::new(x, 4.0, TAB_W, TAB_H - 4.0);
            canvas.fill_round_rect(r, 8.0, if active { BG2 } else { BG }, clip);
            if active {
                canvas.fill_rect(Rect::new(x + 8.0, TAB_H - 2.0, TAB_W - 16.0, 2.0), ACCENT, clip);
            }
            let title = self.browser.tabs[i].title();
            let title = truncate(&title, 22);
            draw_text(&mut self.fonts, canvas, &title, x + 12.0, r.y, r.h, 12.0, active, if active { FG } else { DIM }, clip);
            draw_text(&mut self.fonts, canvas, "x", x + TAB_W - 20.0, r.y, r.h, 12.0, false, DIM, clip);
        }
        let plus_x = 8.0 + count as f32 * (TAB_W + 4.0);
        if plus_x < w as f32 - 30.0 {
            draw_text(&mut self.fonts, canvas, "+", plus_x + 8.0, 0.0, TAB_H, 18.0, false, DIM, clip);
        }
    }

    fn draw_toolbar(&mut self, canvas: &mut Canvas, w: usize) {
        let y = TAB_H;
        let clip = Rect::new(0.0, y, w as f32, TOOL_H);
        for (label, x, enabled) in [
            ("<", 16.0, self.browser.active_tab().map(|t| t.can_go_back()).unwrap_or(false)),
            (">", 50.0, self.browser.active_tab().map(|t| t.can_go_forward()).unwrap_or(false)),
            ("R", 84.0, true),
        ] {
            draw_text(
                &mut self.fonts,
                canvas,
                label,
                x,
                y,
                TOOL_H,
                17.0,
                true,
                if enabled { FG } else { BG3 },
                clip,
            );
        }
        draw_text(
            &mut self.fonts,
            canvas,
            "{}",
            116.0,
            y,
            TOOL_H,
            12.0,
            true,
            if self.dev.open { ACCENT } else { DIM },
            clip,
        );
        let url_x = 152.0;
        let url_w = (w as f32 - url_x - 100.0).max(80.0);
        let bar = Rect::new(url_x, y + 8.0, url_w, 30.0);
        canvas.fill_round_rect(bar, 9.0, BG, clip);
        canvas.stroke_round_rect(bar, 9.0, 1.0, if self.editing { ACCENT } else { BG3 }, clip);
        if self.editing {
            // Text with selection and caret, scrolled so the caret shows.
            let spec = FontSpec { family: "DejaVu Sans".into(), size: 12.5, weight: 400, italic: false, letter_spacing: 0.0 };
            let chars: Vec<char> = self.address.text.chars().collect();
            let width = |fonts: &FontSystem, n: usize| -> f32 {
                let s: String = chars[..n.min(chars.len())].iter().collect();
                text_width(fonts, &s, &spec)
            };
            let inner_w = url_w - 24.0;
            let caret_px = width(&self.fonts, self.address.caret);
            let scroll = (caret_px - inner_w + 4.0).max(0.0);
            let x0 = url_x + 12.0 - scroll;
            let field = Rect::new(url_x + 8.0, bar.y, url_w - 16.0, bar.h);
            let fclip = clip.intersection(&field);
            if self.address.has_selection() {
                let (a, b) = self.address.selection();
                let (xa, xb) = (x0 + width(&self.fonts, a), x0 + width(&self.fonts, b));
                canvas.fill_rect(Rect::new(xa, bar.y + 6.0, xb - xa, 18.0), ACCENT_DARK, fclip);
            }
            let text = self.address.text.clone();
            draw_text(&mut self.fonts, canvas, &text, x0, bar.y, bar.h, 12.5, false, FG, fclip);
            canvas.fill_rect(Rect::new((x0 + caret_px).round(), bar.y + 6.0, 1.5, 18.0), ACCENT, fclip);
        } else {
            let shown = self.address_text();
            let chars = (url_w / 6.5) as usize;
            let shown = tail(&shown, chars.saturating_sub(4));
            draw_text(&mut self.fonts, canvas, &shown, url_x + 12.0, bar.y, bar.h, 12.5, false, DIM, clip);
        }
        let star = if self.browser.is_bookmarked() { "*" } else { "+" };
        draw_text(&mut self.fonts, canvas, star, w as f32 - 38.0, y, TOOL_H, 18.0, false, if self.browser.is_bookmarked() { ACCENT } else { DIM }, clip);
        draw_text(&mut self.fonts, canvas, "H", w as f32 - 76.0, y, TOOL_H, 13.0, true, DIM, clip);
        if !self.status.is_empty() && !self.dev.open {
            let status = self.status.clone();
            draw_text(&mut self.fonts, canvas, &status, w as f32 - 330.0, y, TOOL_H, 11.0, false, DIM, clip);
        }
    }

    fn draw_bookmarks(&mut self, canvas: &mut Canvas, w: usize, h: usize) {
        let y = TAB_H + TOOL_H;
        let clip = Rect::new(0.0, y, w as f32, BOOK_H);
        canvas.fill_rect(Rect::new(0.0, y, w as f32, BOOK_H), BG2, clip);
        let mut x = 10.0;
        let bookmarks: Vec<(String, String)> = self
            .browser
            .bookmarks
            .iter()
            .map(|b| (b.title.clone(), b.url.to_string()))
            .collect();
        if bookmarks.is_empty() {
            draw_text(&mut self.fonts, canvas, "No bookmarks yet — press Ctrl+D to save this page", 12.0, y, BOOK_H, 11.0, false, DIM, clip);
            return;
        }
        for (title, _url) in &bookmarks {
            let label = truncate(title, 20);
            let bw = (label.chars().count() as f32 * 7.1 + 22.0).min(200.0);
            if x + bw > w as f32 - 8.0 {
                break;
            }
            canvas.fill_round_rect(Rect::new(x, y + 4.0, bw, BOOK_H - 8.0), 6.0, BG3, clip);
            draw_text(&mut self.fonts, canvas, &label, x + 10.0, y + 4.0, BOOK_H - 8.0, 11.0, false, FG, clip);
            x += bw + 6.0;
        }
        let _ = h;
    }

    fn draw_scrollbar(
        &mut self,
        canvas: &mut Canvas,
        content_size: Size,
        scroll: veyra_common::Point,
        w: usize,
        h: usize,
        viewport_h: f32,
    ) {
        let content_h = viewport_h.max(1.0);
        let _ = h;
        let total = content_size.h.max(content_h);
        if total <= content_h + 1.0 {
            return;
        }
        let track = Rect::new(w as f32 - 7.0, CHROME_H + 2.0, 6.0, content_h - 4.0);
        canvas.fill_round_rect(track, 3.0, Color::rgba(255, 255, 255, 14), Rect::new(0.0, CHROME_H, w as f32, content_h));
        let frac = content_h / total;
        let thumb_h = (track.h * frac).max(28.0);
        let max_scroll = (total - content_h).max(1.0);
        let pos = (scroll.y / max_scroll).clamp(0.0, 1.0);
        let thumb = Rect::new(track.x, track.y + (track.h - thumb_h) * pos, track.w, thumb_h);
        canvas.fill_round_rect(thumb, 3.0, Color::rgba(255, 255, 255, 70), Rect::new(0.0, CHROME_H, w as f32, content_h));
    }

    fn draw_overlay(&mut self, canvas: &mut Canvas, w: usize, h: usize) {
        let x = w as f32 - OVERLAY_W;
        let clip = Rect::new(x, 0.0, OVERLAY_W, h as f32);
        canvas.fill_rect(Rect::new(x, 0.0, OVERLAY_W, h as f32), Color::rgb(18, 20, 25), clip);
        canvas.fill_rect(Rect::new(x, 0.0, 1.0, h as f32), BG3, clip);
        let title = match self.overlay {
            Overlay::History => "History",
            Overlay::Bookmarks => "Bookmarks",
            Overlay::None => "",
        };
        draw_text(&mut self.fonts, canvas, title, x + 20.0, 0.0, 44.0, 14.0, true, FG, clip);
        draw_text(&mut self.fonts, canvas, "x", w as f32 - 28.0, 0.0, 44.0, 14.0, false, DIM, clip);
        match self.overlay {
            Overlay::History => {
                let mut y = 60.0;
                let entries: Vec<(String, String)> = self
                    .browser
                    .history
                    .iter()
                    .rev()
                    .take(24)
                    .map(|e| (e.title.clone(), e.url.to_string()))
                    .collect();
                if entries.is_empty() {
                    draw_text(&mut self.fonts, canvas, "No history yet.", x + 20.0, y, 18.0, 12.0, false, DIM, clip);
                }
                for (title, url) in entries {
                    draw_text(&mut self.fonts, canvas, &truncate(&title, 46), x + 20.0, y, 18.0, 12.0, false, FG, clip);
                    draw_text(&mut self.fonts, canvas, &truncate(&url, 58), x + 20.0, y + 18.0, 16.0, 10.5, false, DIM, clip);
                    y += 38.0;
                    if y > h as f32 - 30.0 {
                        break;
                    }
                }
            }
            Overlay::Bookmarks => {
                let mut y = 60.0;
                let entries: Vec<(String, String)> = self
                    .browser
                    .bookmarks
                    .iter()
                    .map(|b| (b.title.clone(), b.url.to_string()))
                    .collect();
                if entries.is_empty() {
                    draw_text(&mut self.fonts, canvas, "No bookmarks. Press Ctrl+D on a page.", x + 20.0, y, 18.0, 12.0, false, DIM, clip);
                }
                for (title, url) in entries {
                    draw_text(&mut self.fonts, canvas, &truncate(&title, 46), x + 20.0, y, 18.0, 12.0, false, FG, clip);
                    draw_text(&mut self.fonts, canvas, &truncate(&url, 58), x + 20.0, y + 18.0, 16.0, 10.5, false, DIM, clip);
                    y += 38.0;
                    if y > h as f32 - 30.0 {
                        break;
                    }
                }
            }
            Overlay::None => {}
        }
    }

}

/// Pen advance of `text` as `draw_text` lays it out.
fn text_width(fonts: &FontSystem, text: &str, spec: &FontSpec) -> f32 {
    text.chars().filter(|c| *c != '\n' && *c != '\r').map(|c| fonts.glyph(spec, c).advance).sum()
}

fn shell_state_path() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(std::path::PathBuf::from))
        .map(|h| h.join(".veyra").join("shell.tsv"))
}

/// The dock height the user left behind, so opening devtools next session
/// restores it. Missing or invalid state means the default 260px.
fn load_dev_height() -> f32 {
    let Some(path) = shell_state_path() else { return 260.0 };
    let Ok(text) = std::fs::read_to_string(path) else { return 260.0 };
    text.lines()
        .find_map(|line| line.strip_prefix("D\t"))
        .and_then(|v| v.trim().parse::<f32>().ok())
        .filter(|h| h.is_finite() && *h >= 140.0)
        .unwrap_or(260.0)
}

fn save_dev_height(height: f32) {
    let Some(path) = shell_state_path() else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, format!("D\t{height}\n"));
}

fn extension_label(browser: &Browser) -> String {
    let infos = browser.extensions();
    if infos.is_empty() {
        return String::new();
    }
    let instances: Vec<String> = infos
        .iter()
        .map(|i| {
            let badge = if i.badge_text.is_empty() {
                String::new()
            } else {
                format!(" [badge {}]", i.badge_text)
            };
            format!(
                "{} {} (MV{}{}){}",
                i.name,
                i.version,
                i.manifest_version,
                if i.enabled { "" } else { ", disabled" },
                badge
            )
        })
        .collect();
    let mut features = Vec::new();
    if infos.iter().any(|i| i.manifest_version == 2) {
        features.push("MV2 backgrounds: persistent/event pages");
    }
    if infos.iter().any(|i| i.manifest_version == 3) {
        features.push("MV3 background: cooperative event-loop emulation");
    }
    format!(
        "ext: {} · {} · storage.sync: local-only",
        instances.join(", "),
        features.join(" · ")
    )
}

fn draw_text(
    fonts: &mut FontSystem,
    canvas: &mut Canvas,
    text: &str,
    x: f32,
    top: f32,
    height: f32,
    size: f32,
    bold: bool,
    color: Color,
    clip: Rect,
) {
    let spec = FontSpec {
        family: "DejaVu Sans".into(),
        size,
        weight: if bold { 700 } else { 400 },
        italic: false,
        letter_spacing: 0.0,
    };
    // Vertically center the font's line box inside the control, rather than
    // treating the caller's offset as a baseline (which left glyphs clipped by
    // the top edge of toolbars and rows).
    let (ascent, descent) = fonts.ascent_descent(&spec);
    let baseline = top + ((height - ascent - descent).max(0.0) / 2.0) + ascent;
    let mut pen = x;
    for ch in text.chars() {
        if ch == '\n' || ch == '\r' {
            continue;
        }
        let g = fonts.glyph(&spec, ch);
        let gx = (pen + g.xmin as f32).round() as i32;
        let gy = (baseline - g.ymin as f32 - g.height as f32).round() as i32;
        canvas.draw_glyph(&g, gx, gy, color, clip, 1.0);
        pen += g.advance;
    }
}

/// Text of a caught panic, for the error page.
fn panic_message(payload: &Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "internal error".to_string()
    }
}

fn truncate(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn tail(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        return s.to_string();
    }
    s.chars().skip(count - max).collect()
}


fn normalize_url(input: &str) -> String {
    let input = input.trim();
    if input.is_empty() {
        return "veyra://newtab".into();
    }
    let lower = input.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("veyra://")
        || lower.starts_with("about:")
        || lower.starts_with("file:")
        || lower.starts_with("data:")
    {
        return input.to_string();
    }
    // A local path (`/home/me/page.html`, `C:\pages\a.html`) opens the file.
    let bytes = input.as_bytes();
    let windows_drive = bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/');
    if input.starts_with('/') || windows_drive {
        let path = input.replace('\\', "/");
        return if path.starts_with('/') { format!("file://{path}") } else { format!("file:///{path}") };
    }
    if input.contains('.') && !input.contains(' ') {
        return format!("https://{input}");
    }
    format!("https://html.duckduckgo.com/html/?q={}", percent_encode(input))
}

fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[allow(dead_code)]
fn unused(_: &Shell) {
    let _ = ACCENT_DARK;
}

#[cfg(test)]
mod tests {
    use super::normalize_url;

    #[test]
    fn addresses_keep_their_scheme_and_paths_open_files() {
        assert_eq!(normalize_url("file:///tmp/a.html"), "file:///tmp/a.html");
        assert_eq!(normalize_url("data:text/html,hi"), "data:text/html,hi");
        assert_eq!(normalize_url("HTTPS://Example.com"), "HTTPS://Example.com");
        assert_eq!(normalize_url("/home/me/page.html"), "file:///home/me/page.html");
        assert_eq!(normalize_url("C:\\pages\\a.html"), "file:///C:/pages/a.html");
        assert_eq!(normalize_url("example.com"), "https://example.com");
        assert_eq!(normalize_url("rust lang"), "https://html.duckduckgo.com/html/?q=rust+lang");
    }
}
