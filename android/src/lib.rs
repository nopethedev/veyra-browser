//! Minimal NativeActivity shell for Veyra.
//!
//! There is deliberately no browser chrome: the page owns the screen. A tap
//! opens the soft keyboard only when a text field took focus, a drag scrolls,
//! and Android's back key walks the tab history.

use std::time::Duration;

use android_activity::input::{InputEvent, KeyAction, KeyMapChar, Keycode, MotionAction, TextInputAction};
use android_activity::ndk::hardware_buffer_format::HardwareBufferFormat;
use android_activity::{AndroidApp, InputStatus, MainEvent, PollEvent};
use veyra_common::Size;
use veyra_engine::{Browser, KeyInput, Page};

const DEFAULT_URL: &str = "https://example.com/";

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default().with_max_level(log::LevelFilter::Info),
    );
    log::info!("Veyra android_main starting");

    // android-activity's NativeActivity backend must poll events on the
    // thread that owns the Android looper. Keep the whole iteration loop here.
    run(app);
}

struct State {
    browser: Option<Browser>,
    viewport: (usize, usize),
    drag_start: Option<(f32, f32)>,
    last_touch: (f32, f32),
    dragging: bool,
    ime_text: String,
    needs_render: bool,
}

impl State {
    fn new() -> State {
        State {
            browser: None,
            viewport: (0, 0),
            drag_start: None,
            last_touch: (0.0, 0.0),
            dragging: false,
            ime_text: String::new(),
            needs_render: true,
        }
    }

    fn resize(&mut self, width: usize, height: usize) {
        let width = width.max(1);
        let height = height.max(1);
        if self.viewport == (width, height) {
            return;
        }
        self.viewport = (width, height);
        if let Some(browser) = self.browser.as_mut() {
            browser.set_viewport(Size::new(width as f32, height as f32));
        }
        self.needs_render = true;
    }

    fn browser(&mut self) -> &mut Browser {
        if self.browser.is_none() {
            let (w, h) = self.viewport;
            let size = Size::new(w.max(1) as f32, h.max(1) as f32);
            self.browser = Some(Browser::with_home(size, DEFAULT_URL));
        }
        self.browser.as_mut().expect("browser initialized")
    }

    fn page(&mut self) -> Option<&mut Page> {
        self.browser.as_mut()?.active_page_mut()
    }

    fn navigate(&mut self, url: &str) {
        self.browser().navigate(url);
        self.ime_text.clear();
        self.needs_render = true;
    }

    fn back(&mut self) {
        let can_back = self
            .browser
            .as_ref()
            .and_then(|b| b.active_tab())
            .map(|t| t.can_go_back())
            .unwrap_or(false);
        if can_back {
            self.browser().back();
            self.ime_text.clear();
            self.needs_render = true;
        }
    }

    fn focused_editable(&self) -> bool {
        let Some(page) = self.browser.as_ref().and_then(|b| b.active_tab().map(|t| &t.page)) else {
            return false;
        };
        let state = page.state.borrow();
        let Some(node) = state.focused else { return false };
        matches!(state.doc.tag_name(node), "input" | "textarea")
    }

    fn tap(&mut self, x: f32, y: f32) {
        let nav = self
            .browser()
            .active_page_mut()
            .and_then(|page| page.handle_click(x, y));
        if let Some(url) = nav {
            self.navigate(&url.to_string());
        } else {
            self.needs_render = true;
        }
    }

    fn scroll(&mut self, dy: f32) {
        if let Some(page) = self.page() {
            page.scroll_by(0.0, dy);
        }
        self.needs_render = true;
    }

    fn text(&mut self, new: &str) {
        let old = std::mem::take(&mut self.ime_text);
        if let Some(inserted) = new.strip_prefix(old.as_str()) {
            if !inserted.is_empty() {
                if let Some(page) = self.page() {
                    page.handle_text_input(inserted);
                }
            }
            self.ime_text = new.to_string();
        } else if old.starts_with(new) {
            for _ in new.len()..old.len() {
                if let Some(page) = self.page() {
                    page.handle_key("Backspace", false);
                }
            }
            self.ime_text = new.to_string();
        } else {
            // Selection replacement or an IME rewrite: select all in the
            // focused field and insert the new state through the normal input
            // path so the page's value and events stay authoritative.
            if let Some(page) = self.page() {
                page.handle_key_input(&KeyInput {
                    key: "a".into(),
                    code: "KeyA".into(),
                    ctrl: true,
                    shift: false,
                    alt: false,
                    repeat: false,
                });
                page.handle_text_input(new);
            }
            self.ime_text = new.to_string();
        }
        self.needs_render = true;
    }

    fn enter(&mut self) {
        let nav = if let Some(page) = self.page() {
            page.handle_key("Enter", false);
            page.take_navigation()
        } else {
            None
        };
        if let Some(url) = nav {
            self.navigate(&url.to_string());
        }
    }
}

fn run(app: AndroidApp) {
    let mut state = State::new();
    if let Some(window) = app.native_window() {
        state.resize(window.width().max(1) as usize, window.height().max(1) as usize);
    }
    state.browser();

    loop {
        app.poll_events(Some(Duration::from_millis(16)), |event| match event {
            PollEvent::Timeout | PollEvent::Wake => {}
            PollEvent::Main(event) => match event {
                MainEvent::InitWindow { .. } | MainEvent::WindowResized { .. } => {
                    if let Some(window) = app.native_window() {
                        state.resize(window.width().max(1) as usize, window.height().max(1) as usize);
                    }
                }
                MainEvent::ContentRectChanged { .. } => {
                    let rect = app.content_rect();
                    state.resize(
                        (rect.right - rect.left).max(1) as usize,
                        (rect.bottom - rect.top).max(1) as usize,
                    );
                }
                MainEvent::RedrawNeeded { .. } => state.needs_render = true,
                _ => {}
            },
            _ => {}
        });

        let mut back = false;
        if let Ok(mut events) = app.input_events_iter() {
            loop {
                let read = events.next(|event| match event {
                    InputEvent::MotionEvent(motion) => {
                        let Some(pointer) = motion.pointers().next() else {
                            return InputStatus::Unhandled;
                        };
                        let (x, y) = (pointer.x(), pointer.y());
                        match motion.action() {
                            MotionAction::Down => {
                                state.drag_start = Some((x, y));
                                state.last_touch = (x, y);
                                state.dragging = false;
                            }
                            MotionAction::Move => {
                                let dy = state.last_touch.1 - y;
                                state.last_touch = (x, y);
                                if let Some((sx, sy)) = state.drag_start {
                                    if (x - sx).abs() + (y - sy).abs() > 12.0 {
                                        state.dragging = true;
                                    }
                                }
                                if state.dragging && dy.abs() > 0.5 {
                                    state.scroll(dy);
                                }
                            }
                            MotionAction::Up => {
                                let tap = !state.dragging;
                                state.drag_start = None;
                                state.dragging = false;
                                if tap {
                                    state.tap(x, y);
                                    if state.focused_editable() {
                                        app.show_soft_input(false);
                                    } else {
                                        app.hide_soft_input(false);
                                    }
                                }
                            }
                            MotionAction::Cancel => {
                                state.drag_start = None;
                                state.dragging = false;
                            }
                            _ => {}
                        }
                        InputStatus::Handled
                    }
                    InputEvent::KeyEvent(key) => {
                        if key.action() == KeyAction::Down {
                            match key.key_code() {
                                Keycode::Back => back = true,
                                Keycode::Enter => state.enter(),
                                Keycode::Del => {
                                    if let Some(page) = state.page() {
                                        page.handle_key("Backspace", false);
                                    }
                                    state.needs_render = true;
                                }
                                _ => {
                                    // NativeActivity cannot host a full IME
                                    // InputConnection, but soft keyboards still
                                    // deliver key events for basic text. Map them
                                    // through the device's key character map.
                                    if let Ok(map) = app.device_key_character_map(key.device_id()) {
                                        if let Ok(KeyMapChar::Unicode(ch)) =
                                            map.get(key.key_code(), key.meta_state())
                                        {
                                            if state.focused_editable() {
                                                if let Some(page) = state.page() {
                                                    page.handle_text_input(&ch.to_string());
                                                }
                                                state.needs_render = true;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        InputStatus::Handled
                    }
                    InputEvent::TextEvent(text) => {
                        state.text(&text.text);
                        InputStatus::Handled
                    }
                    InputEvent::TextAction(action) => {
                        if matches!(
                            action,
                            TextInputAction::Go
                                | TextInputAction::Search
                                | TextInputAction::Done
                                | TextInputAction::Send
                        ) {
                            state.enter();
                            app.hide_soft_input(false);
                        }
                        InputStatus::Handled
                    }
                    _ => InputStatus::Unhandled,
                });
                if !read {
                    break;
                }
            }
        }
        if back {
            if state.focused_editable() {
                app.hide_soft_input(false);
            } else {
                state.back();
            }
        }

        let mut nav = None;
        if let Some(browser) = state.browser.as_mut() {
            if browser.poll() {
                state.needs_render = true;
            }
            if let Some(page) = browser.active_page_mut() {
                page.run_timers_once();
                if page.needs_paint() {
                    state.needs_render = true;
                }
                nav = page.take_navigation();
            }
        }
        if let Some(url) = nav {
            state.navigate(&url.to_string());
        }

        if state.needs_render {
            if let Some(page) = state.browser.as_mut().and_then(|b| b.active_page_mut()) {
                present(&app, page, &mut state.needs_render);
            }
        }
    }
}

fn present(app: &AndroidApp, page: &mut Page, needs_render: &mut bool) {
    let Some(window) = app.native_window() else { return };
    let win_w = window.width().max(1) as usize;
    let win_h = window.height().max(1) as usize;
    let canvas = page.paint();
    let w = win_w.min(canvas.width.max(1));
    let h = win_h.min(canvas.height.max(1));
    if w == 0 || h == 0 {
        return;
    }
    if let Err(e) = window.set_buffers_geometry(
        win_w as i32,
        win_h as i32,
        Some(HardwareBufferFormat::R8G8B8A8_UNORM),
    ) {
        log::warn!("set_buffers_geometry: {e}");
        return;
    }
    let Ok(mut buffer) = window.lock(None) else {
        return;
    };
    let stride = buffer.stride();
    let height = buffer.height().min(h);
    let width = buffer.width().min(w);
    let bits = buffer.bits().cast::<u32>();
    if bits.is_null() {
        return;
    }
    for y in 0..height {
        let src = y * canvas.width;
        let dst = y * stride;
        for x in 0..width {
            let i = (src + x) * 4;
            let r = canvas.pixels[i] as u32;
            let g = canvas.pixels[i + 1] as u32;
            let b = canvas.pixels[i + 2] as u32;
            // RGBA_8888 memory order is R,G,B,A on little endian.
            unsafe {
                *bits.add(dst + x) = r | (g << 8) | (b << 16) | 0xff00_0000;
            }
        }
    }
    *needs_render = false;
}
