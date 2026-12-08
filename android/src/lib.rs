//! Minimal GameActivity shell for Veyra.
//!
//! The page is drawn into a software RGBA surface. AndroidX GameActivity owns
//! the window and supplies a real `InputConnection`; the shell mirrors the
//! focused page field (or the URL bar) into GameTextInput so the on-screen
//! keyboard can compose and commit text. A small chrome strip holds Back, the
//! current URL, and a loading bar; there are still no tabs or settings.

use std::time::{Duration, Instant};

use android_activity::input::{
    ImeOptions, InputEvent, InputType, KeyAction, Keycode, MotionAction, TextInputAction,
    TextInputState, TextSpan,
};
use android_activity::ndk::hardware_buffer_format::HardwareBufferFormat;
use android_activity::{AndroidApp, InputStatus, MainEvent, PollEvent};
use veyra_common::{Color, Point, Rect, Size};
use veyra_engine::{Browser, DevPanel, KeyInput, Page};
use veyra_layout::FontSpec;
use veyra_paint::{Canvas, FontSystem};

const DEFAULT_URL: &str = "https://example.com/";
const CHROME_DP: f32 = 56.0;
const CHROME_MIN_PX: f32 = 64.0;
const CHROME_MAX_PX: f32 = 180.0;
const LOADING_FRAME: Duration = Duration::from_millis(90);

#[unsafe(no_mangle)]
fn android_main(app: AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default().with_max_level(log::LevelFilter::Info),
    );
    log::info!("Veyra GameActivity android_main starting");
    run(app);
}

struct PageInput {
    text: String,
    caret: usize,
    anchor: usize,
    multiline: bool,
}

/// An owned snapshot of the chrome for one paint, so the page borrow and the
/// chrome borrow do not overlap.
struct ChromeView {
    width: f32,
    height: f32,
    scale: f32,
    url: String,
    url_focus: bool,
    url_draft: String,
    ime_selection: (usize, usize),
    can_back: bool,
    loading: bool,
    loading_phase: f32,
    dev_open: bool,
}

struct State {
    browser: Option<Browser>,
    viewport: (usize, usize),
    scale: f32,
    chrome_h: f32,
    drag_start: Option<(f32, f32)>,
    last_touch: (f32, f32),
    dragging: bool,
    /// The URL bar owns the IME instead of a page field.
    url_focus: bool,
    /// A page text field owns the IME.
    page_focus: bool,
    url_draft: String,
    ime_text: String,
    ime_selection: (usize, usize),
    loading_phase: f32,
    last_loading_frame: Instant,
    needs_render: bool,
    dev: DevPanel,
    /// The devtools console owns the IME instead of the URL bar or a page field.
    dev_focus: bool,
    /// Last physical window size, so toggling the sheet can relayout.
    last_px: (usize, usize),
}

impl State {
    fn new() -> State {
        State {
            browser: None,
            viewport: (0, 0),
            scale: 1.0,
            chrome_h: CHROME_MIN_PX,
            drag_start: None,
            last_touch: (0.0, 0.0),
            dragging: false,
            url_focus: false,
            page_focus: false,
            url_draft: String::new(),
            ime_text: String::new(),
            ime_selection: (0, 0),
            loading_phase: 0.0,
            last_loading_frame: Instant::now(),
            needs_render: true,
            dev: DevPanel::new(),
            dev_focus: false,
            last_px: (0, 0),
        }
    }

    fn resize(&mut self, width: usize, height: usize) {
        let width = width.max(1);
        let height = height.max(1);
        self.last_px = (width, height);
        let chrome = (CHROME_DP * self.scale).clamp(CHROME_MIN_PX, CHROME_MAX_PX);
        self.chrome_h = chrome.round();
        // The page lays out in CSS pixels, not physical pixels. Android's
        // display density is the page's devicePixelRatio; the chrome stays in
        // physical pixels because it owns the top strip of the framebuffer.
        let page_px = height.saturating_sub(self.chrome_h as usize).max(1);
        let css_w = (width as f32 / self.scale).max(1.0);
        // The devtools sheet takes over the whole page area, so the page behind
        // it lays out at a minimal viewport instead of half a phone screen.
        let css_h = if self.dev.open { 1.0 } else { (page_px as f32 / self.scale).max(1.0) };
        let viewport = (css_w.round() as usize, css_h.round() as usize);
        let changed = self.viewport != viewport;
        self.viewport = viewport;
        if let Some(browser) = self.browser.as_mut() {
            if changed {
                browser.set_viewport(Size::new(css_w, css_h));
            }
            browser.set_dpr(self.scale);
        }
        self.needs_render = true;
    }

    fn browser(&mut self) -> &mut Browser {
        if self.browser.is_none() {
            let (w, h) = self.viewport;
            let size = Size::new(w.max(1) as f32, h.max(1) as f32);
            let mut browser = Browser::with_home(size, DEFAULT_URL);
            browser.set_dpr(self.scale);
            self.browser = Some(browser);
        }
        self.browser.as_mut().expect("browser initialized")
    }

    fn page(&mut self) -> Option<&mut Page> {
        self.browser.as_mut()?.active_page_mut()
    }

    fn current_url(&self) -> String {
        self.browser
            .as_ref()
            .and_then(|b| b.active_tab())
            .map(|t| t.url())
            .unwrap_or_default()
    }

    fn chrome_view(&self) -> ChromeView {
        ChromeView {
            width: self.viewport.0 as f32 * self.scale,
            height: self.chrome_h,
            scale: self.scale,
            url: self.current_url(),
            url_focus: self.url_focus,
            url_draft: self.url_draft.clone(),
            ime_selection: self.ime_selection,
            can_back: self.can_back(),
            loading: self
                .browser
                .as_ref()
                .map(|b| b.is_loading())
                .unwrap_or(false),
            loading_phase: self.loading_phase,
            dev_open: self.dev.open,
        }
    }

    fn can_back(&self) -> bool {
        self.browser
            .as_ref()
            .and_then(|b| b.active_tab())
            .map(|t| t.can_go_back())
            .unwrap_or(false)
    }

    fn navigate(&mut self, url: &str) {
        self.browser().navigate(url);
        self.needs_render = true;
    }

    fn back(&mut self) {
        if self.can_back() {
            self.browser().back();
        }
        self.needs_render = true;
    }

    fn dismiss_ime(&mut self, app: &AndroidApp) {
        if self.url_focus || self.page_focus || self.dev_focus {
            app.hide_soft_input(false);
        }
        self.url_focus = false;
        self.page_focus = false;
        self.dev_focus = false;
        self.url_draft.clear();
        self.ime_text.clear();
        self.needs_render = true;
    }

    fn focus_url(&mut self, app: &AndroidApp) {
        self.url_focus = true;
        self.page_focus = false;
        self.url_draft = self.current_url();
        self.ime_text = self.url_draft.clone();
        let n = self.url_draft.chars().count();
        self.ime_selection = (n, n);

        let mut options = ImeOptions::empty();
        options.set_action(TextInputAction::Go);
        app.set_ime_editor_info(
            InputType::TYPE_CLASS_TEXT
                | InputType::TYPE_TEXT_VARIATION_URI
                | InputType::TYPE_TEXT_FLAG_NO_SUGGESTIONS,
            TextInputAction::Go,
            options,
        );
        app.set_text_input_state(TextInputState {
            text: self.url_draft.clone(),
            selection: TextSpan { start: n, end: n },
            compose_region: None,
        });
        app.show_soft_input(false);
        self.needs_render = true;
    }

    fn focus_page(&mut self, app: &AndroidApp) {
        let Some(input) = focused_page_input(self.browser.as_ref()) else {
            return;
        };
        self.url_focus = false;
        self.page_focus = true;
        self.ime_text = input.text.clone();
        self.ime_selection = (input.caret, input.anchor);

        let mut input_type = InputType::TYPE_CLASS_TEXT
            | InputType::TYPE_TEXT_VARIATION_WEB_EDIT_TEXT
            | InputType::TYPE_TEXT_FLAG_NO_SUGGESTIONS;
        let action = if input.multiline {
            input_type |= InputType::TYPE_TEXT_FLAG_MULTI_LINE;
            TextInputAction::None
        } else {
            TextInputAction::Go
        };
        let mut options = ImeOptions::empty();
        options.set_action(action);
        app.set_ime_editor_info(input_type, action, options);
        app.set_text_input_state(TextInputState {
            text: input.text.clone(),
            selection: TextSpan { start: input.caret, end: input.anchor },
            compose_region: None,
        });
        app.show_soft_input(false);
        self.needs_render = true;
    }

    fn focus_dev(&mut self, app: &AndroidApp) {
        self.url_focus = false;
        self.page_focus = false;
        self.dev_focus = true;
        self.ime_text = self.dev.console_input.clone();
        let n = self.ime_text.chars().count();
        self.ime_selection = (n, n);
        let mut options = ImeOptions::empty();
        options.set_action(TextInputAction::Send);
        app.set_ime_editor_info(
            InputType::TYPE_CLASS_TEXT | InputType::TYPE_TEXT_FLAG_NO_SUGGESTIONS,
            TextInputAction::Send,
            options,
        );
        app.set_text_input_state(TextInputState {
            text: self.ime_text.clone(),
            selection: TextSpan { start: n, end: n },
            compose_region: None,
        });
        app.show_soft_input(false);
        self.needs_render = true;
    }

    fn toggle_dev(&mut self, app: &AndroidApp) {
        let open = !self.dev.open;
        self.dev_focus = false;
        self.dismiss_ime(app);
        let State { browser, dev, .. } = self;
        match browser.as_mut().and_then(|b| b.active_page_mut()) {
            Some(page) => dev.set_open(page, open),
            None => dev.open = open,
        }
        let (w, h) = self.last_px;
        self.resize(w, h);
        self.needs_render = true;
    }

    fn apply_ime(&mut self, state: &TextInputState) {
        log::info!(
            "ime state: {} chars, url={}, page={}",
            state.text.chars().count(),
            self.url_focus,
            self.page_focus
        );
        if self.dev_focus {
            self.dev.console_input = state.text.clone();
        } else if self.url_focus {
            self.url_draft = state.text.clone();
        } else if self.page_focus {
            let Some(input) = focused_page_input(self.browser.as_ref()) else {
                return;
            };
            if input.text != state.text {
                if let Some(page) = self.page() {
                    // The engine's public editing path is selection + insertion;
                    // an IME owns the whole field value, so replacing it is the
                    // honest mapping (and exercises the same input events).
                    page.handle_key_input(&KeyInput {
                        key: "a".into(),
                        code: "KeyA".into(),
                        ctrl: true,
                        shift: false,
                        alt: false,
                        repeat: false,
                    });
                    if state.text.is_empty() {
                        page.handle_key("Backspace", false);
                    } else {
                        page.handle_text_input(&state.text);
                    }
                }
            }
        }
        self.ime_text = state.text.clone();
        self.ime_selection = (state.selection.start, state.selection.end);
        self.needs_render = true;
    }

    fn submit_url(&mut self, app: &AndroidApp) {
        let typed = self.url_draft.trim().to_string();
        if typed.is_empty() {
            self.dismiss_ime(app);
            return;
        }
        let url = if typed.contains("://") || typed.starts_with("about:") {
            typed
        } else if typed.starts_with('/') {
            format!("file://{typed}")
        } else if typed == "localhost"
            || typed.starts_with("localhost:")
            || typed.starts_with("localhost/")
        {
            // Local development pages are plain HTTP; a public host would use
            // HTTPS by default.
            format!("http://{typed}")
        } else {
            format!("https://{typed}")
        };
        self.navigate(&url);
        self.dismiss_ime(app);
    }

    fn submit_page(&mut self, app: &AndroidApp) {
        let nav = if let Some(page) = self.page() {
            page.handle_key("Enter", false);
            page.take_navigation()
        } else {
            None
        };
        if let Some(url) = nav {
            self.navigate(&url.to_string());
        }
        self.dismiss_ime(app);
    }

    fn enter(&mut self, app: &AndroidApp) {
        if self.dev_focus {
            let State { browser, dev, .. } = self;
            if let Some(page) = browser.as_mut().and_then(|b| b.active_page_mut()) {
                dev.submit_console(page);
            }
            self.ime_text.clear();
            self.focus_dev(app);
            self.needs_render = true;
        } else if self.url_focus {
            self.submit_url(app);
        } else if self.page_focus {
            self.submit_page(app);
        }
    }

    fn tap(&mut self, app: &AndroidApp, x: f32, y: f32) {
        log::info!("tap at {x:.0},{y:.0} (chrome_h {:.0})", self.chrome_h);
        if y < self.chrome_h {
            let (back, bar, dev) = chrome_rects(self.viewport.0 as f32 * self.scale, self.chrome_h, self.scale);
            if dev.contains(Point::new(x, y)) {
                self.toggle_dev(app);
                return;
            }
            if back.contains(Point::new(x, y)) || (x < bar.x && y < self.chrome_h) {
                if self.url_focus || self.page_focus {
                    self.dismiss_ime(app);
                } else {
                    self.back();
                }
            } else if bar.contains(Point::new(x, y)) {
                if !self.url_focus {
                    self.focus_url(app);
                }
            } else {
                self.dismiss_ime(app);
            }
            return;
        }

        if self.dev.open {
            let State { browser, dev, .. } = self;
            if let Some(page) = browser.as_mut().and_then(|b| b.active_page_mut()) {
                dev.click(page, x, y - self.chrome_h);
            }
            if !dev.open {
                let (w, h) = self.last_px;
                self.dismiss_ime(app);
                self.resize(w, h);
                self.needs_render = true;
                return;
            }
            if dev.console_focus {
                self.focus_dev(app);
            } else {
                self.dismiss_ime(app);
            }
            self.needs_render = true;
            return;
        }
        let scale = self.scale;
        let page_y = (y - self.chrome_h) / scale;
        let nav = self
            .browser()
            .active_page_mut()
            .and_then(|page| page.handle_click(x / scale, page_y));
        if let Some(url) = nav {
            self.dismiss_ime(app);
            self.navigate(&url.to_string());
            return;
        }
        if focused_page_input(self.browser.as_ref()).is_some() {
            log::info!("page input focused, showing IME");
            self.focus_page(app);
        } else {
            log::info!("no page input focused after click");
            self.dismiss_ime(app);
        }
        self.needs_render = true;
    }

    fn scroll(&mut self, dy: f32) {
        if let Some(page) = self.page() {
            page.scroll_by(0.0, dy);
        }
        self.needs_render = true;
    }
}

fn focused_page_input(browser: Option<&Browser>) -> Option<PageInput> {
    let page = browser?.active_tab().map(|t| &t.page)?;
    let s = page.state.borrow();
    let node = s.focused?;
    let tag = s.doc.tag_name(node);
    let editable = match tag {
        "textarea" => true,
        "input" => matches!(
            s.doc
                .attr(node, "type")
                .unwrap_or("text")
                .to_ascii_lowercase()
                .as_str(),
            "text" | "search" | "email" | "url" | "tel" | "password" | "number" | ""
        ),
        _ => false,
    };
    let blocked =
        s.doc.attr(node, "disabled").is_some() || s.doc.attr(node, "readonly").is_some();
    if !editable || blocked {
        return None;
    }
    let text = s.form_values.get(&node).cloned().unwrap_or_else(|| {
        if tag == "textarea" {
            s.doc.text_content(node)
        } else {
            s.doc.attr(node, "value").unwrap_or("").to_string()
        }
    });
    let n = text.chars().count();
    let (caret, anchor) = s.carets.get(&node).copied().unwrap_or((n, n));
    Some(PageInput {
        text,
        caret: caret.min(n),
        anchor: anchor.min(n),
        multiline: tag == "textarea",
    })
}

fn chrome_rects(width: f32, height: f32, scale: f32) -> (Rect, Rect, Rect) {
    let pad = (7.0 * scale).max(6.0);
    let size = (height - pad * 2.0).max(1.0);
    let back = Rect::new(pad, pad, size, size);
    let x = back.right() + (9.0 * scale).max(6.0);
    let dev = Rect::new(width - pad - size, pad, size, size);
    let bar = Rect::new(
        x,
        pad,
        (dev.x - x - (7.0 * scale).max(6.0)).max(1.0),
        (height - pad * 2.0).max(1.0),
    );
    (back, bar, dev)
}

fn draw_text(
    canvas: &mut Canvas,
    fonts: &FontSystem,
    spec: &FontSpec,
    text: &str,
    x: f32,
    baseline: f32,
    color: Color,
    clip: Rect,
) -> f32 {
    let mut pen = x;
    for ch in text.chars() {
        let g = fonts.glyph(spec, ch);
        let gx = (pen + g.xmin as f32).round() as i32;
        let gy = (baseline - g.ymin as f32 - g.height as f32).round() as i32;
        canvas.draw_glyph(&g, gx, gy, color, clip, 1.0);
        pen += g.advance.round() + spec.letter_spacing;
    }
    pen
}

fn text_width(fonts: &FontSystem, spec: &FontSpec, text: &str) -> f32 {
    text.chars()
        .map(|ch| fonts.glyph(spec, ch).advance.round() + spec.letter_spacing)
        .sum()
}

fn paint_chrome(view: &ChromeView, fonts: &FontSystem) -> Canvas {
    let width = view.width;
    let height = view.height;
    let mut canvas = Canvas::new(width as usize, height as usize);
    let clip = Rect::new(0.0, 0.0, width, height);
    canvas.fill_rect(clip, Color::rgb(232, 234, 237), clip);

    let (back, bar, dev) = chrome_rects(width, height, view.scale);
    let back_color = if view.can_back {
        Color::rgb(60, 64, 67)
    } else {
        Color::rgb(154, 160, 166)
    };
    canvas.fill_round_rect(back, back.w * 0.5, Color::rgb(248, 249, 250), clip);
    let back_spec = FontSpec {
        family: "sans-serif".into(),
        size: 26.0 * view.scale,
        weight: 700,
        italic: false,
        letter_spacing: 0.0,
    };
    let chevron = "<";
    let cw = text_width(fonts, &back_spec, chevron);
    draw_text(
        &mut canvas,
        fonts,
        &back_spec,
        chevron,
        back.x + (back.w - cw) * 0.5,
        back.y + back.h * 0.5 + back_spec.size * 0.34,
        back_color,
        clip,
    );

    canvas.fill_round_rect(dev, dev.w * 0.5, Color::rgb(248, 249, 250), clip);
    if view.dev_open {
        canvas.stroke_round_rect(dev, dev.w * 0.5, 2.0 * view.scale, Color::rgb(26, 115, 232), clip);
    }
    let dev_spec = FontSpec {
        family: "sans-serif".into(),
        size: 14.0 * view.scale,
        weight: 700,
        italic: false,
        letter_spacing: 0.0,
    };
    let dev_label = "{}";
    let dw = text_width(fonts, &dev_spec, dev_label);
    draw_text(
        &mut canvas,
        fonts,
        &dev_spec,
        dev_label,
        dev.x + (dev.w - dw) * 0.5,
        dev.y + dev.h * 0.5 + dev_spec.size * 0.34,
        if view.dev_open { Color::rgb(26, 115, 232) } else { Color::rgb(60, 64, 67) },
        clip,
    );

    if view.url_focus {
        canvas.fill_round_rect(bar, 18.0 * view.scale, Color::WHITE, clip);
        canvas.stroke_round_rect(
            bar,
            18.0 * view.scale,
            2.0 * view.scale,
            Color::rgb(26, 115, 232),
            clip,
        );
    } else {
        canvas.fill_round_rect(bar, 18.0 * view.scale, Color::rgb(255, 255, 255), clip);
        canvas.stroke_round_rect(
            bar,
            18.0 * view.scale,
            1.0,
            Color::rgb(218, 220, 224),
            clip,
        );
    }

    let text_spec = FontSpec {
        family: "sans-serif".into(),
        size: 16.0 * view.scale,
        weight: 400,
        italic: false,
        letter_spacing: 0.0,
    };
    let text = if view.url_focus {
        view.url_draft.clone()
    } else {
        view.url.clone()
    };
    let padding = 14.0 * view.scale;
    let available = (bar.w - padding * 2.0).max(1.0);
    let full_width = text_width(fonts, &text_spec, &text);
    // URLs are right-aligned once they overflow, so the host and path stay
    // readable; the left side is clipped by the bar's clip rectangle.
    let tx = if full_width > available {
        bar.right() - padding - full_width
    } else {
        bar.x + padding
    };
    let baseline = bar.y + bar.h * 0.5 + text_spec.size * 0.34;
    let text_clip = Rect::new(
        bar.x + padding,
        bar.y + 2.0,
        available,
        (bar.h - 4.0).max(1.0),
    );
    draw_text(
        &mut canvas,
        fonts,
        &text_spec,
        &text,
        tx,
        baseline,
        Color::rgb(32, 33, 36),
        text_clip,
    );

    if view.url_focus {
        let (start, end) = view.ime_selection;
        let caret_char = start.min(end);
        let prefix: String = text.chars().take(caret_char).collect();
        let cx = tx + text_width(fonts, &text_spec, &prefix);
        if cx >= text_clip.x && cx <= text_clip.right() - 1.0 {
            canvas.fill_rect(
                Rect::new(cx, bar.y + 8.0 * view.scale, 2.0, bar.h - 16.0 * view.scale),
                Color::rgb(26, 115, 232),
                text_clip,
            );
        }
    }

    if view.loading {
        let track = Rect::new(0.0, height - (3.0 * view.scale).max(2.0), width, 3.0 * view.scale);
        canvas.fill_rect(track, Color::rgb(189, 193, 198), clip);
        let seg = width * 0.28;
        let x = (width + seg) * view.loading_phase - seg;
        canvas.fill_rect(
            Rect::new(x, track.y, seg, track.h),
            Color::rgb(26, 115, 232),
            clip,
        );
    }

    canvas
}

fn run(app: AndroidApp) {
    let mut state = State::new();
    state.scale = (app.config().density().unwrap_or(160) as f32 / 160.0).clamp(1.0, 4.0);
    if let Some(window) = app.native_window() {
        state.resize(
            window.width().max(1) as usize,
            window.height().max(1) as usize,
        );
    }
    state.browser();

    loop {
        app.poll_events(Some(Duration::from_millis(16)), |event| match event {
            PollEvent::Timeout | PollEvent::Wake => {}
            PollEvent::Main(event) => match event {
                MainEvent::InitWindow { .. }
                | MainEvent::WindowResized { .. }
                | MainEvent::ConfigChanged { .. } => {
                    state.scale =
                        (app.config().density().unwrap_or(160) as f32 / 160.0).clamp(1.0, 4.0);
                    if let Some(window) = app.native_window() {
                        state.resize(
                            window.width().max(1) as usize,
                            window.height().max(1) as usize,
                        );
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
                                if state.dragging && dy.abs() > 1.0 && y >= state.chrome_h && !state.dev.open {
                                    // Touch deltas are physical; the document scrolls in CSS px.
                                    state.scroll(dy / state.scale);
                                }
                            }
                            MotionAction::Up => {
                                let tap = !state.dragging;
                                state.drag_start = None;
                                state.dragging = false;
                                if tap {
                                    state.tap(&app, x, y);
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
                                Keycode::Enter => state.enter(&app),
                                Keycode::Del => {
                                    if state.page_focus {
                                        if let Some(page) = state.page() {
                                            page.handle_key("Backspace", false);
                                        }
                                        state.needs_render = true;
                                    }
                                }
                                _ => {}
                            }
                        }
                        InputStatus::Handled
                    }
                    InputEvent::TextEvent(text) => {
                        state.apply_ime(&text);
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
                            state.enter(&app);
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
            if state.dev.open {
                state.toggle_dev(&app);
            } else if state.url_focus || state.page_focus || state.dev_focus {
                state.dismiss_ime(&app);
            } else {
                state.back();
            }
        }

        // GameActivity normally emits TextEvent, but the state is also readable
        // at any time. Poll it so a missed event can never leave a focused
        // field out of sync with the IME.
        if state.url_focus || state.page_focus {
            let ime = app.text_input_state();
            if ime.text != state.ime_text
                || (ime.selection.start, ime.selection.end) != state.ime_selection
            {
                state.apply_ime(&ime);
            }
        }

        let mut nav = None;
        let mut loading = false;
        if let Some(browser) = state.browser.as_mut() {
            if browser.poll() {
                state.needs_render = true;
            }
            loading = browser.is_loading();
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
        if loading {
            let now = Instant::now();
            if now.duration_since(state.last_loading_frame) >= LOADING_FRAME {
                state.last_loading_frame = now;
                state.loading_phase = (state.loading_phase + 0.06) % 1.0;
                state.needs_render = true;
            }
        } else {
            state.loading_phase = 0.0;
        }

        if state.needs_render {
            let view = state.chrome_view();
            let State { browser, dev, .. } = &mut state;
            if let Some(page) = browser.as_mut().and_then(|b| b.active_page_mut()) {
                present(&app, page, &view, dev);
                state.needs_render = false;
            }
        }
    }
}

fn present(app: &AndroidApp, page: &mut Page, view: &ChromeView, dev: &mut DevPanel) {
    let Some(window) = app.native_window() else { return };
    let win_w = window.width().max(1) as usize;
    let win_h = window.height().max(1) as usize;
    let fonts = page.fonts.clone();
    let chrome = paint_chrome(view, &fonts);
    let chrome_h = view.height as usize;
    let sheet = if dev.open {
        let mut canvas = Canvas::new(win_w, win_h.saturating_sub(chrome_h).max(1));
        let rect = Rect::new(0.0, 0.0, canvas.width as f32, canvas.height as f32);
        dev.paint(page, &mut canvas, &fonts, rect);
        Some(canvas)
    } else {
        None
    };
    let canvas = page.paint();
    let w = win_w.min(canvas.width.max(1));
    // The sheet is painted below the chrome for the whole window; the page
    // canvas is only a minimal viewport while the sheet covers it.
    let h = if sheet.is_some() { win_h } else { win_h.min(canvas.height.max(1)) };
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
    let height = buffer.height().min(win_h);
    let width = buffer.width().min(win_w);
    let bits = buffer.bits().cast::<u32>();
    if bits.is_null() {
        return;
    }
    for y in 0..height {
        let dst = y * stride;
        if y < chrome_h {
            let src = y * chrome.width;
            for x in 0..width.min(chrome.width) {
                let i = (src + x) * 4;
                let r = chrome.pixels[i] as u32;
                let g = chrome.pixels[i + 1] as u32;
                let b = chrome.pixels[i + 2] as u32;
                unsafe {
                    *bits.add(dst + x) = r | (g << 8) | (b << 16) | 0xff00_0000;
                }
            }
            // A narrow window can leave the right side of the chrome row
            // unpainted; keep it the chrome background instead of stale pixels.
            for x in chrome.width..width {
                unsafe {
                    *bits.add(dst + x) = 0xffe8eaed;
                }
            }
            continue;
        }
        let src_row = y - chrome_h;
        let source = sheet.as_ref().unwrap_or(canvas);
        if src_row >= source.height {
            continue;
        }
        let src = src_row * source.width;
        for x in 0..width.min(source.width) {
            let i = (src + x) * 4;
            let r = source.pixels[i] as u32;
            let g = source.pixels[i + 1] as u32;
            let b = source.pixels[i + 2] as u32;
            unsafe {
                *bits.add(dst + x) = r | (g << 8) | (b << 16) | 0xff00_0000;
            }
        }
    }
}
