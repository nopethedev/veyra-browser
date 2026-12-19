//! Veyra's desktop shell: a framebuffer window with tabs, an address bar,
//! bookmarks, history, a three-dot menu, a page context menu and a small
//! developer panel. Rendering is entirely software; the window backend only
//! supplies pixels and input events.

mod menu;
pub mod windows;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use minifb::{InputCallback, Key, KeyRepeat, MouseButton, MouseMode, Window, WindowOptions};

use veyra_gpu as gpu;
use veyra_common::{Color, EditCommand, Rect, Size, TextEdit};
use veyra_engine::devtools::highlight_color;
use veyra_engine::print::Paper;
use veyra_engine::{dock_height, panel_rect, Browser, DevPanel, KeyInput, Page};
use veyra_paint::{Canvas, FontSystem};
use veyra_layout::FontSpec;

const TAB_H: f32 = 34.0;
const TOOL_H: f32 = 46.0;
const BOOK_H: f32 = 26.0;
const CHROME_H: f32 = TAB_H + TOOL_H + BOOK_H;
const TAB_W: f32 = 188.0;
const OVERLAY_W: f32 = 430.0;

/// The page paints at `CSS viewport x density` pixels, and the zoom divides
/// the viewport while it multiplies the density, so a zoom change does not
/// change the canvas size. This cap only bites on a very large window or a
/// big display ratio: above it the density stops growing and the composite
/// scales the rest of the way.
const MAX_FRAMEBUFFER_PIXELS: f64 = 32.0 * 1024.0 * 1024.0;

/// Highest density the page is asked for. 8.0 is 500% on a 1.0 display and
/// 400% on a 2.0 one; `Page::set_dpr` clamps to the same number.
const MAX_DENSITY: f32 = 8.0;

/// Find in page state: the query being typed, the matches it produced and the
/// one the user is standing on. `None` when the bar is closed.
struct FindBar {
    query: TextEdit,
    /// The text the matches were computed for, so typing recomputes only when
    /// the query actually changed.
    searched: String,
    matches: Vec<veyra_engine::FindMatch>,
    index: usize,
}

impl FindBar {
    fn new() -> FindBar {
        FindBar { query: TextEdit::default(), searched: String::new(), matches: Vec::new(), index: 0 }
    }

    fn count(&self) -> usize {
        self.matches.len()
    }

    /// Steps the active match, wrapping at both ends. Returns the new index.
    fn step(&mut self, back: bool) {
        if self.matches.is_empty() {
            self.index = 0;
            return;
        }
        let n = self.matches.len();
        self.index = if back { (self.index + n - 1) % n } else { (self.index + 1) % n };
    }
}

/// The print dialog: the paper, the orientation, the page count and the
/// first page of the print layout as a preview. Ctrl+P, the menu row and the
/// snapshot path all open it instead of printing at once.
struct PrintDialog {
    paper: Paper,
    /// Row the keyboard focus is on: 0 paper, 1 orientation, 2 save.
    focus: usize,
    /// Pages this document prints on with `paper`, when the preview layout ran.
    pages: Option<usize>,
    /// Page 1 of the print layout, one CSS pixel per pixel.
    preview: Option<Canvas>,
    /// Why the preview could not be made, if it could not.
    error: Option<String>,
}

impl PrintDialog {
    fn new(paper: Paper) -> PrintDialog {
        PrintDialog { paper, focus: 0, pages: None, preview: None, error: None }
    }

    /// The row the dialog reports, e.g. `3 pages on A4 portrait`.
    fn summary(&self) -> String {
        let paper = self.paper.label();
        match self.pages {
            Some(1) => format!("1 page on {paper}"),
            Some(n) => format!("{n} pages on {paper}"),
            None => format!("no page count yet on {paper}"),
        }
    }
}

/// Where the print dialog's controls sit in window coordinates.
struct PrintRects {
    panel: Rect,
    /// Page 1 thumbnail. `None` when the window is too narrow to show one.
    preview: Option<Rect>,
    /// Paper and orientation rows.
    rows: [Rect; 2],
    /// The page count line.
    pages: Rect,
    save: Rect,
    close: Rect,
}

/// Device pixels per CSS pixel for the page: `base * zoom`, cut down to keep
/// the canvas under [`MAX_FRAMEBUFFER_PIXELS`].
fn page_density(base: f32, zoom: f32, css: Size) -> f32 {
    let wanted = (base * zoom).clamp(0.5, MAX_DENSITY);
    let area = css.w as f64 * css.h as f64;
    if !(area > 0.0) {
        return wanted;
    }
    let allowed = (MAX_FRAMEBUFFER_PIXELS / area).sqrt() as f32;
    wanted.min(allowed).max(0.5)
}

/// Colours of the browser's own surfaces. Light is Chrome's light chrome:
/// white toolbar, grey tab strip, one blue accent. Dark keeps the same
/// structure with the palette Chrome uses on a dark desktop.
#[derive(Clone, Copy, Debug)]
struct Palette {
    /// Toolbar, bookmarks bar and menus.
    surface: Color,
    /// The tab strip behind the tabs.
    tabstrip: Color,
    /// Address bar fill, hover fills, chips.
    raised: Color,
    /// 1px separators and borders.
    line: Color,
    fg: Color,
    dim: Color,
    accent: Color,
    /// Tinted background behind a focused or selected row.
    accent_soft: Color,
    menu_border: Color,
    /// Flat translucent strips that stand in for a blurred shadow.
    shadow_soft: Color,
    shadow_mid: Color,
    scroll_track: Color,
    scroll_thumb: Color,
}

impl Palette {
    fn of(dark: bool) -> Palette {
        if dark {
            Palette {
                surface: Color::rgb(41, 42, 45),
                tabstrip: Color::rgb(32, 33, 36),
                raised: Color::rgb(53, 54, 58),
                line: Color::rgb(60, 64, 67),
                fg: Color::rgb(232, 234, 237),
                dim: Color::rgb(154, 160, 166),
                accent: Color::rgb(138, 180, 248),
                accent_soft: Color::rgb(27, 58, 87),
                menu_border: Color::rgb(60, 64, 67),
                shadow_soft: Color::rgba(0, 0, 0, 40),
                shadow_mid: Color::rgba(0, 0, 0, 70),
                scroll_track: Color::rgba(255, 255, 255, 14),
                scroll_thumb: Color::rgba(255, 255, 255, 70),
            }
        } else {
            Palette {
                surface: Color::rgb(255, 255, 255),
                tabstrip: Color::rgb(222, 225, 230),
                raised: Color::rgb(241, 243, 244),
                line: Color::rgb(218, 220, 224),
                fg: Color::rgb(32, 33, 36),
                dim: Color::rgb(95, 99, 104),
                accent: Color::rgb(26, 115, 232),
                accent_soft: Color::rgb(232, 240, 254),
                menu_border: Color::rgb(218, 220, 224),
                shadow_soft: Color::rgba(0, 0, 0, 18),
                shadow_mid: Color::rgba(0, 0, 0, 30),
                scroll_track: Color::rgba(0, 0, 0, 18),
                scroll_thumb: Color::rgba(0, 0, 0, 90),
            }
        }
    }
}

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

/// The state every window of one process shares: the profile file, the
/// settings (so zoom per site, theme and search engine agree), the extension
/// runtimes, the downloads list, and the history and bookmarks. What stays per
/// window is the page, its viewport, its scroll offset, its find bar and the
/// zoom in effect there.
pub struct Session {
    profile: Option<std::path::PathBuf>,
    settings: Rc<RefCell<veyra_engine::Settings>>,
    downloads: Rc<RefCell<veyra_engine::Downloads>>,
    extensions: Rc<RefCell<veyra_engine::extensions::ExtensionHost>>,
    history: Vec<veyra_engine::HistoryEntry>,
    bookmarks: Vec<veyra_engine::Bookmark>,
    /// Device pixels per CSS pixel the desktop asked for, before zoom.
    base_dpr: f32,
    /// Desktop colour scheme: 2 not read, 1 dark, 0 light. One thread per
    /// process keeps it current and every window reads the same value.
    desktop: Arc<AtomicI32>,
}

impl Session {
    /// Takes the shared handles from `browser`, which has already loaded the
    /// profile, the settings and the downloads list.
    fn from(browser: &Browser, base_dpr: f32, desktop: Arc<AtomicI32>) -> Session {
        Session {
            profile: browser.profile.clone(),
            settings: Rc::clone(&browser.settings),
            downloads: Rc::clone(&browser.downloads),
            extensions: Rc::clone(&browser.extensions),
            history: browser.history.clone(),
            bookmarks: browser.bookmarks.clone(),
            base_dpr,
            desktop,
        }
    }

    /// A session over a throwaway profile, for headless frames and tests: no
    /// file in the user's home is read or written.
    pub fn ephemeral(tag: &str) -> Session {
        let dir = std::env::temp_dir().join(format!("veyra-session-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let mut seed = Browser::new(Size::new(1024.0, 700.0));
        seed.profile = Some(dir.join("profile.tsv"));
        seed.history.clear();
        seed.bookmarks.clear();
        seed.settings = Rc::new(RefCell::new(veyra_engine::Settings::load(None)));
        seed.downloads = Rc::new(RefCell::new(veyra_engine::Downloads::new(dir.join("downloads"))));
        Session::from(&seed, 1.0, Arc::new(AtomicI32::new(2)))
    }

    /// Hands the shared state to one window's browser, replacing the copies it
    /// loaded for itself.
    fn adopt(&self, browser: &mut Browser) {
        browser.profile = self.profile.clone();
        browser.settings = Rc::clone(&self.settings);
        browser.downloads = Rc::clone(&self.downloads);
        browser.extensions = Rc::clone(&self.extensions);
        browser.history = self.history.clone();
        browser.bookmarks = self.bookmarks.clone();
        browser.apply_settings();
    }

    /// Folds what one window visited into the shared lists, keeping the first
    /// entry for a URL another window already recorded.
    fn merge(&mut self, browser: &Browser) {
        for entry in &browser.history {
            if !self.history.iter().any(|h| h.url == entry.url) {
                self.history.push(entry.clone());
            }
        }
        for bookmark in &browser.bookmarks {
            if !self.bookmarks.iter().any(|b| b.url == bookmark.url) {
                self.bookmarks.push(bookmark.clone());
            }
        }
    }

    /// Writes the profile once, through `browser` after its lists were
    /// replaced with the merged ones.
    fn write(&self, browser: &mut Browser) {
        self.adopt(browser);
        browser.save_profile();
    }
}

/// A request from one window to open another: `Ctrl+N`, the menu row, or a
/// link whose `target` is `_blank`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowRequest {
    /// The page to open at; `None` opens the start page.
    pub url: Option<String>,
}

pub(crate) struct Shell {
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
    /// Colours for the current theme.
    p: Palette,
    /// The toolbar's three-dot menu, when it is open.
    menu: Option<menu::Menu>,
    /// The page context menu, when it is open.
    ctx: Option<menu::Menu>,
    /// Right button state, so one press opens the context menu once.
    right_down: bool,
    /// Last pointer position, for button hover states.
    pointer: (f32, f32),
    /// The three-dot button keeps a focus ring after Escape closes the menu,
    /// as the focus returns to the button.
    menu_focus_ring: bool,
    /// Device pixels per CSS pixel the display asked for, before zoom.
    base_dpr: f32,
    /// Zoom percent in effect, so a change of URL or settings is noticed.
    zoom_used: u32,
    /// Desktop colour scheme: 2 not read, 1 dark, 0 light. A thread keeps it
    /// current because minifb has no colour-scheme API.
    desktop: Arc<AtomicI32>,
    last_desktop: Option<bool>,
    /// The find bar over the page, when it is open.
    find: Option<FindBar>,
    /// The print dialog, when it is open.
    print: Option<PrintDialog>,
    /// A window the user asked for while this one had the focus. The run loop
    /// reads it and opens the window; the shell itself cannot.
    window_request: Option<WindowRequest>,
    /// The link under the pointer when the context menu opened.
    context_link: Option<String>,
    /// Text-editing state at the pointer when the context menu opened.
    context_info: Option<veyra_engine::ContextMenuInfo>,
    /// Left button press is selecting in page content.
    page_dragging: bool,
    /// Last page CSS position sent to a drag move, to skip repeats.
    last_page_move: Option<(f32, f32)>,
}

pub fn run(home: Option<String>) -> Result<(), String> {
    run_with_extensions(home, &[])
}

pub fn run_with_extensions(home: Option<String>, extensions: &[String]) -> Result<(), String> {
    // The seed browser loads the profile, the settings, the downloads list and
    // the extensions. Its shared handles go into `Session`, which every window
    // adopts, so two windows agree about the profile, the zoom per site, the
    // lists and the extension runtimes.
    let mut seed = Browser::new(Size::new(1280.0, 700.0));
    for dir in extensions {
        match seed.load_extension(dir) {
            Ok(id) => eprintln!("veyra: loaded extension {id} from {dir}"),
            Err(e) => eprintln!("veyra: extension {dir}: {e}"),
        }
    }
    for error in seed.extension_errors() {
        eprintln!("veyra: extension error: {error}");
    }
    // minifb exposes a framebuffer, not a display-density API, so the desktop
    // shell can only take a ratio from the environment. Android passes its
    // real display density. Page pixels are rasterised at this ratio and
    // composited down into the logical window.
    if let Ok(dpr) = std::env::var("VEYRA_DPR").unwrap_or_default().parse::<f32>() {
        seed.set_dpr(dpr);
    }
    let base_dpr = std::env::var("VEYRA_DPR")
        .unwrap_or_default()
        .parse::<f32>()
        .unwrap_or(1.0)
        .clamp(0.5, 4.0);
    let desktop = Arc::new(AtomicI32::new(2));
    spawn_desktop_scheme_watcher(desktop.clone());
    let session = Session::from(&seed, base_dpr, desktop);
    drop(seed);

    // One event loop drives every window. Each pass pumps each window's own
    // queue, paints it into its own surface and routes its keys to its own
    // page; the shells live in `Windows`, which owns the shared session.
    let mut windows = windows::Windows::new(session);
    let home = home.filter(|h| !h.trim().is_empty());
    let first = windows.open(home.as_deref(), 1280, 820);
    if let Some(shell) = windows.get_mut(first) {
        shell.dev.height = load_dev_height();
    }
    let mut screens = vec![Screen::open(&mut windows, first, 0)?];
    while !windows.quits() {
        let mut wanted: Vec<Option<String>> = Vec::new();
        let mut closed: Vec<u64> = Vec::new();
        for screen in screens.iter_mut() {
            let id = screen.id;
            if !screen.window.is_open() {
                closed.push(id);
                continue;
            }
            let (w, h) = screen.window.get_size();
            if w < 360 || h < 240 {
                std::thread::sleep(Duration::from_millis(16));
                continue;
            }
            // The window the user last clicked or typed into takes the focus,
            // and with it the decisions that belong to one window (which page
            // the title bar names, which one the menu would open in).
            if screen.window.is_active() {
                windows.focus(id);
            }
            let Some(shell) = windows.get_mut(id) else { continue };
            if (w, h) != shell.last_size {
                shell.resize(w, h);
            }
            // A panic inside one page (a script, a layout or paint bug) must
            // not take the browser down: the frame's engine work runs under
            // `catch_unwind`, the page that panicked is replaced by an error
            // page, and the other windows keep painting.
            let frame = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                shell.handle_input(&mut screen.window, w, h);
                if screen.window.is_open() && shell.browser.poll() {
                    // A page was installed: its first frame must be painted
                    // even if no input arrived on this tick.
                    shell.pending_render = true;
                }
            }));
            if let Err(payload) = frame {
                shell.browser.recover_from_panic(&panic_message(&payload));
            }
            if !screen.window.is_open() {
                closed.push(id);
                continue;
            }
            // Ctrl+N, the menu row and a `target="_blank"` link ask for a new
            // window; the window is created after this pass, so the shells
            // being walked stay borrowed once.
            if let Some(request) = shell.take_window_request() {
                wanted.push(request.url);
            }
            if shell.browser.is_loading() {
                shell.spinner = (shell.spinner + 0.02).fract();
            } else {
                shell.spinner = 0.0;
            }
            if shell.editing {
                screen.window.set_title("Veyra — type an address");
            } else if let Some(tab) = shell.browser.active_tab() {
                screen.window.set_title(&format!("{} — Veyra", tab.title()));
            }
            let loading = shell.browser.is_loading();
            let page_changed = shell.active_page_needs_paint();
            if shell.pending_render || loading || page_changed {
                // With a GPU the frame is recorded and painted there; otherwise
                // it is rasterised on the CPU into `shell.buffer`.
                let gpu_frame = screen.presenter.is_some();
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
                if let Some(gpu) = screen.presenter.as_mut() {
                    let result = match &recorded {
                        Some(list) => gpu.present_list(list),
                        None => gpu.present(&shell.buffer, w, h),
                    };
                    match result {
                        Ok(_) => {
                            screen.window.update();
                            shown = true;
                        }
                        Err(e) => {
                            eprintln!(
                                "veyra: GPU presentation failed ({e}); this window switches to the CPU path"
                            );
                            screen.presenter = None;
                            screen.window.set_target_fps(60);
                        }
                    }
                }
                if !shown {
                    if recorded.is_some() {
                        // The GPU failed on a recorded frame: rasterise it.
                        shell.render(w, h);
                    }
                    if let Err(e) = screen.window.update_with_buffer(&shell.buffer, w, h) {
                        eprintln!("veyra: framebuffer update failed ({e}); closing this window");
                        closed.push(id);
                    }
                }
                shell.pending_render = false;
            } else {
                // No pixels changed. Pump the window's event queue without
                // uploading or converting a frame, so an idle page costs
                // nothing.
                screen.window.update();
                std::thread::sleep(Duration::from_millis(4));
            }
        }

        // Closing one window leaves the others running; closing the last one
        // ends the loop below.
        for id in closed.drain(..) {
            windows.close(id);
            if let Some(index) = screens.iter().position(|screen| screen.id == id) {
                screens.remove(index);
            }
        }
        if windows.quits() {
            break;
        }
        for url in wanted.drain(..) {
            let index = screens.len();
            let id = windows.open(url.as_deref(), 1280, 820);
            match Screen::open(&mut windows, id, index) {
                Ok(screen) => screens.push(screen),
                Err(e) => {
                    eprintln!("veyra: cannot open the second window ({e}); keeping the open ones");
                    windows.close(id);
                }
            }
        }
    }
    // The profile is written once for the process, from the shared lists after
    // every window's visits were folded in.
    let dev_height = windows
        .focused()
        .and_then(|id| windows.get_mut(id))
        .map(|shell| shell.dev.height);
    windows.save();
    if let Some(height) = dev_height {
        save_dev_height(height);
    }
    Ok(())
}

/// One on-screen window: its GPU presenter, its minifb window and the id of the
/// shell that draws into it and routes its input. Field order is drop order,
/// and a presenter's surface belongs to its window, so the presenter is
/// declared first and dropped first.
struct Screen {
    presenter: Option<gpu::GpuPresenter>,
    window: Window,
    id: u64,
}

impl Screen {
    /// Creates the window for shell `id` and gives it its own keyboard buffer.
    /// `index` only sets the starting position, so a second window does not
    /// land exactly on the first.
    fn open(windows: &mut windows::Windows, id: u64, index: usize) -> Result<Screen, String> {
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
        window.set_position(64 + 28 * index as isize, 48 + 28 * index as isize);
        window.set_target_fps(60);
        // Holding a key repeats it after the usual half-second delay.
        window.set_key_repeat_delay(0.45);
        window.set_key_repeat_rate(0.035);
        if let Some(shell) = windows.get_mut(id) {
            // Text the OS typed is delivered per window, into that window's
            // own buffer, so a layout-aware character never reaches the wrong
            // page.
            window.set_input_callback(Box::new(TypedChars(shell.typed.clone())));
        }
        // Frames go to the screen through the GPU unless that is unavailable
        // or `VEYRA_RENDERER=cpu` asks for the window system's CPU copy.
        let presenter = gpu_presenter(&window);
        if presenter.is_some() {
            // The swap chain presents in step with the display; minifb's own
            // frame limiter would only add a second wait.
            window.set_target_fps(0);
        }
        Ok(Screen { presenter, window, id })
    }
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

/// One shell frame drawn without a window, for screenshots and tests.
pub struct Snapshot {
    pub url: String,
    pub width: usize,
    pub height: usize,
    /// Open the three-dot menu before the frame is drawn.
    pub menu: bool,
    /// Click a settings sidebar section before the frame is drawn.
    pub section: Option<String>,
    /// Open the find bar with this query before the frame is drawn.
    pub find: Option<String>,
    /// Open the print dialog, with its real page count and page 1, before the
    /// frame is drawn.
    pub print_dialog: bool,
    /// Save the loaded page into a temporary downloads folder, then show
    /// `veyra://downloads`, so a shot can prove the list has a real row.
    pub save: bool,
    /// With `save`, also print the page to PNG sheets first.
    pub print: bool,
    /// With `save`, save the page with its assets and rewritten links.
    pub save_assets: bool,
    /// With `save`, open the saved file from disk instead of Downloads.
    pub open_saved: bool,
    /// Extension packages to install before the first navigation, so the
    /// Extensions pane can be shown with a real one in it.
    pub extensions: Vec<String>,
    /// JavaScript to run after the page settles, before the frame is drawn.
    pub script: Option<String>,
    /// Longest time to wait for the page to finish loading.
    pub wait: Duration,
    /// Input steps run against the real shell after the page settles, before
    /// the frame is drawn (used for headless text-editing screenshots).
    pub actions: Vec<SnapshotAction>,
}

/// One headless input step for `veyra chrome --do`.
#[derive(Clone, Debug)]
pub enum SnapshotAction {
    /// Move the pointer (page CSS pixels, viewport origin).
    Move(f32, f32),
    /// Press the left button in page content.
    Down(f32, f32),
    /// Release the left button in page content.
    Up(f32, f32),
    Click(f32, f32, u8),
    RightClick(f32, f32),
    Drag(f32, f32, f32, f32),
    /// A key with modifiers: "a", "ArrowLeft", "Escape", "Insert", "Enter"...
    Key { key: String, ctrl: bool, shift: bool, alt: bool },
    /// Typed characters.
    Type(String),
    /// Put text into the clipboard through the shell's clipboard path.
    Clipboard(String),
    /// Paste from the clipboard.
    Paste,
    /// Activate a row of the open context menu by item id.
    MenuItem(String),
    /// Scroll the page vertically by dy CSS pixels.
    Scroll(f32),
    /// Let timers and rendering run for ms milliseconds.
    Wait(u64),
}

impl Default for Snapshot {
    fn default() -> Self {
        Snapshot {
            url: "veyra://newtab".into(),
            width: 1024,
            height: 768,
            menu: false,
            section: None,
            find: None,
            print_dialog: false,
            save: false,
            print: false,
            save_assets: false,
            open_saved: false,
            extensions: Vec::new(),
            script: None,
            wait: Duration::from_secs(20),
            actions: Vec::new(),
        }
    }
}

/// Draws one shell frame (chrome and page) and writes it as a PNG. Nothing in
/// this path needs a window, so the menu, the settings page and the phone width
/// can be captured on a machine without a display.
pub fn snapshot(opts: Snapshot, out: &std::path::Path) -> Result<(), String> {
    let w = opts.width.max(360);
    let h = opts.height.max(240);
    let mut browser = Browser::new(Size::new(w as f32, (h as f32 - CHROME_H).max(1.0)));
    browser.apply_settings();
    if !opts.extensions.is_empty() {
        // A throwaway profile next to nothing else: the pane lists what was
        // loaded and the toggles write to this profile's `extensions.tsv`.
        let profile = std::env::temp_dir().join(format!("veyra-snapshot-profile-{w}x{h}"));
        let _ = std::fs::remove_dir_all(&profile);
        let _ = std::fs::create_dir_all(&profile);
        browser.profile = Some(profile.join("profile.tsv"));
        for path in &opts.extensions {
            match browser.load_extension(path) {
                Ok(id) => eprintln!("extension {id} loaded from {path}"),
                Err(e) => eprintln!("extension {path} failed: {e}"),
            }
        }
    }
    let engine = browser.settings.borrow().search_engine.clone();
    let url = normalize_url(&opts.url, &engine);
    browser.navigate(&url);
    let started = Instant::now();
    loop {
        browser.poll();
        if !browser.is_loading() || started.elapsed() >= opts.wait {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if let Some(section) = opts.section.as_deref() {
        if let Some(page) = browser.active_page_mut() {
            // The settings page switches sections from a click on its sidebar,
            // so the screenshot path uses the same control a user does.
            let js = format!(
                "(function(){{var n=document.getElementById('nav-{section}'); if(n) n.click();}})()"
            );
            if let Err(e) = page.run_js(&js) {
                eprintln!("veyra: section click failed: {e}");
            }
        }
        for _ in 0..4 {
            browser.poll();
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    if let Some(script) = opts.script.as_deref() {
        if let Some(page) = browser.active_page_mut() {
            if let Err(e) = page.run_js(script) {
                eprintln!("veyra: script failed: {e}");
            }
        }
        for _ in 0..6 {
            browser.poll();
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    if opts.save {
        // A throwaway folder: the shot must not write into the user's
        // downloads, and the page has to show the same list the save wrote.
        let dir = std::env::temp_dir().join(format!("veyra-snapshot-dl-{w}x{h}"));
        let _ = std::fs::remove_dir_all(&dir);
        browser.downloads = std::rc::Rc::new(std::cell::RefCell::new(
            veyra_engine::Downloads::new(dir),
        ));
        let saved = if opts.save_assets {
            browser.save_page_complete()
        } else {
            browser.save_page_source()
        };
        match &saved {
            Ok(path) => eprintln!("saved {}", path.display()),
            Err(e) => eprintln!("save failed: {e}"),
        }
        if opts.print {
            match browser.print_current() {
                Ok(folder) => eprintln!("printed to {}", folder.display()),
                Err(e) => eprintln!("print failed: {e}"),
            }
        }
        match (opts.open_saved, &saved) {
            (true, Ok(path)) => browser.navigate(&format!("file://{}", path.display())),
            _ => browser.navigate("veyra://downloads"),
        }
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10) {
            browser.poll();
            if !browser.is_loading() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    let mut shell = Shell::headless(browser);
    shell.resize(w, h);
    if opts.menu {
        shell.open_main_menu(w, h);
    }
    if let Some(query) = opts.find.clone() {
        shell.open_find();
        if let Some(bar) = shell.find.as_mut() {
            bar.query = TextEdit::new(&query);
        }
        shell.find_refresh();
    }
    if opts.print_dialog {
        shell.open_print();
    }
    if !opts.actions.is_empty() {
        shell.run_snapshot_actions(&opts.actions, w, h);
    }
    let mut canvas = Canvas::new(w, h);
    shell.compose(&mut canvas, w, h);
    canvas.save_png(out).map_err(|e| format!("cannot write {}: {e}", out.display()))?;
    Ok(())
}

impl Shell {
    /// A shell with no window: the same drawing and input code, for snapshots
    /// and for tests of the menus.
    fn headless(browser: Browser) -> Shell {
        Shell::with_browser(
            browser,
            Rc::new(RefCell::new(Vec::new())),
            1.0,
            Arc::new(AtomicI32::new(2)),
        )
    }

    /// A window's shell on the shared session: the browser it loads into takes
    /// its settings, extensions, downloads and lists from `session`, so every
    /// window agrees about them.
    pub(crate) fn join(session: &Session, url: Option<&str>) -> Shell {
        let mut browser = Browser::new(Size::new(1280.0, 700.0));
        session.adopt(&mut browser);
        let mut shell = Shell::with_browser(
            browser,
            Rc::new(RefCell::new(Vec::new())),
            session.base_dpr,
            session.desktop.clone(),
        );
        shell.extension_label = extension_label(&shell.browser);
        if let Some(url) = url {
            if !url.trim().is_empty() {
                shell.navigate(url);
            }
        }
        shell
    }

    /// The fields every shell starts with; the input buffer and the shared
    /// state are passed in because a window owns its own keyboard buffer.
    fn with_browser(
        browser: Browser,
        typed: Rc<RefCell<Vec<char>>>,
        base_dpr: f32,
        desktop: Arc<AtomicI32>,
    ) -> Shell {
        let palette_dark = browser_settings_dark(&browser);
        Shell {
            browser,
            fonts: FontSystem::new(),
            editing: false,
            address: TextEdit::default(),
            typed,
            clipboard: None,
            local_clipboard: String::new(),
            overlay: Overlay::None,
            dev: DevPanel::new(),
            dev_drag: None,
            status: String::new(),
            extension_label: String::new(),
            mouse_down: false,
            last_size: (0, 0),
            last_tick: Instant::now(),
            spinner: 0.0,
            pending_render: true,
            frame: None,
            buffer: Vec::new(),
            p: Palette::of(palette_dark),
            menu: None,
            ctx: None,
            right_down: false,
            pointer: (-1.0, -1.0),
            menu_focus_ring: false,
            base_dpr,
            zoom_used: 0,
            desktop,
            last_desktop: None,
            find: None,
            print: None,
            window_request: None,
            context_link: None,
            context_info: None,
            page_dragging: false,
            last_page_move: None,
        }
    }

    /// The window this shell asked for, if any, leaving the request empty.
    pub(crate) fn take_window_request(&mut self) -> Option<WindowRequest> {
        self.window_request.take()
    }

    /// Asks the run loop for a new window at `url` (`None` is the start page).
    pub(crate) fn request_window(&mut self, url: Option<String>) {
        self.window_request = Some(WindowRequest { url });
    }

    /// The URL the focused tab is showing.
    pub(crate) fn url(&self) -> String {
        self.address_text()
    }

    /// Zoom percent this window has in effect for its page.
    pub(crate) fn zoom(&self) -> u32 {
        self.zoom_percent()
    }

    /// The find bar's query, when the bar is open in this window.
    pub(crate) fn find_query(&self) -> Option<String> {
        self.find.as_ref().map(|bar| bar.query.text.clone())
    }

    pub(crate) fn resize(&mut self, w: usize, h: usize) {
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
        // Zoom shrinks the CSS viewport, so layout reflows and media queries
        // see the narrower width, and raises the raster density by the same
        // factor, so glyphs are rasterised at the zoom instead of scaled. The
        // painted page is still exactly the size of the window.
        let zoom = self.zoom_scale();
        self.zoom_used = self.zoom_percent();
        let css = Size::new((w as f32 / zoom).max(1.0), (content_h / zoom).max(1.0));
        self.browser.set_viewport(css);
        self.browser.set_dpr(page_density(self.base_dpr, zoom, css));
    }

    /// Zoom percent for the page in front of the user.
    fn zoom_percent(&self) -> u32 {
        self.browser.settings.borrow().zoom_for(&self.address_text())
    }

    fn zoom_scale(&self) -> f32 {
        self.zoom_percent() as f32 / 100.0
    }

    /// Steps the zoom ladder, stores the new value for the site and relayouts.
    pub(crate) fn zoom_by(&mut self, which: i32, w: usize, h: usize) {
        let current = self.zoom_percent();
        let next = match which {
            0 => 100,
            n if n > 0 => veyra_engine::settings::zoom_step(current, 1),
            _ => veyra_engine::settings::zoom_step(current, -1),
        };
        self.set_zoom(next, w, h);
    }

    fn set_zoom(&mut self, percent: u32, w: usize, h: usize) {
        let percent = veyra_engine::settings::normalize_zoom(percent);
        let url = self.address_text();
        {
            let mut settings = self.browser.settings.borrow_mut();
            settings.set_site_zoom(&url, percent);
            settings.save();
        }
        self.zoom_used = percent;
        self.resize(w, h);
        self.status = format!("Zoom {percent}%");
        self.pending_render = true;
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

    pub(crate) fn navigate(&mut self, input: &str) {
        let engine = self.browser.settings.borrow().search_engine.clone();
        let url = normalize_url(input, &engine);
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
        // The desktop colour scheme can change while the window is open; the
        // watcher thread reads it and the pages restyle on the next frame.
        let scheme = match self.desktop.load(Ordering::Relaxed) {
            1 => Some(true),
            0 => Some(false),
            _ => None,
        };
        if scheme != self.last_desktop {
            self.last_desktop = scheme;
            self.browser.settings.borrow_mut().desktop_dark = scheme;
            self.pending_render = true;
        }
        // A tab switch or a navigation can change the site's zoom.
        if self.zoom_percent() != self.zoom_used {
            self.resize(w, h);
            activity = true;
        }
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
        // Losing the window's focus closes an open menu, as in Chrome.
        if self.menu_open() && !window.is_active() {
            self.close_menus();
            activity = true;
        }

        // Shortcuts fire once per press.
        for key in window.get_keys_pressed(KeyRepeat::No) {
            activity = true;
            // While a menu is open it is modal: arrows move, Enter activates,
            // Escape closes, and every other key is swallowed.
            if self.menu_open() {
                match key {
                    Key::Down => {
                        if let Some(m) = self.focused_menu_mut() {
                            m.move_focus(1);
                        }
                    }
                    Key::Up => {
                        if let Some(m) = self.focused_menu_mut() {
                            m.move_focus(-1);
                        }
                    }
                    Key::Enter => self.activate_focused(w, h),
                    _ => self.close_menus(),
                }
                self.pending_render = true;
                continue;
            }
            // The print dialog is modal: its rows take the arrows, Enter saves
            // and Escape cancels. Every other key goes nowhere.
            if self.print.is_some() {
                match key {
                    Key::Escape => self.close_print(),
                    Key::Enter => self.print_save(),
                    Key::Left => self.print_adjust(-1),
                    Key::Right => self.print_adjust(1),
                    Key::Up => self.print_focus(-1),
                    Key::Down | Key::Tab => self.print_focus(1),
                    Key::P if ctrl => self.close_print(),
                    _ => {}
                }
                self.pending_render = true;
                continue;
            }
            match key {
                Key::Menu => self.open_main_menu(w, h),
                Key::F if alt => self.open_main_menu(w, h),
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
                    } else if self.find.is_some() {
                        self.close_find();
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
                Key::F if ctrl => self.open_find(),
                Key::P if ctrl => self.open_print(),
                Key::S if ctrl => self.save_page(false),
                Key::U if ctrl => self.view_source(),
                Key::J if ctrl => self.navigate("veyra://downloads"),
                Key::N if ctrl => self.request_window(None),
                Key::Equal if ctrl => self.zoom_by(1, w, h),
                Key::NumPadPlus if ctrl => self.zoom_by(1, w, h),
                Key::Minus if ctrl => self.zoom_by(-1, w, h),
                Key::NumPadMinus if ctrl => self.zoom_by(-1, w, h),
                Key::Key0 if ctrl => self.zoom_by(0, w, h),
                Key::Left if alt => self.browser.back(),
                Key::Right if alt => self.browser.forward(),
                Key::Enter => {
                    if self.dev.open && self.dev.console_focus {
                        let Shell { browser, dev, .. } = self;
                        if let Some(page) = browser.active_page_mut() {
                            dev.submit_console(page);
                        }
                    } else if self.find.is_some() {
                        self.find_step(shift);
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
                Key::Insert if ctrl && !shift => self.edit_shortcut('c'),
                Key::Insert if shift && !ctrl => self.paste(),
                _ => {}
            }
        }

        // Editing and navigation keys repeat while held.
        for key in window.get_keys_pressed(KeyRepeat::Yes) {
            if self.menu_open() || self.print.is_some() {
                continue;
            }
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
            if self.find.is_some() {
                let cmd = match name {
                    "Backspace" => Some(EditCommand::Backspace { word: ctrl }),
                    "Delete" => Some(EditCommand::Delete { word: ctrl }),
                    "ArrowLeft" | "Home" => Some(EditCommand::Home { select: false }),
                    "ArrowRight" | "End" => Some(EditCommand::End { select: false }),
                    _ => None,
                };
                if let Some(cmd) = cmd {
                    if let Some(bar) = self.find.as_mut() {
                        bar.query.apply(cmd);
                    }
                    self.find_refresh();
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
        // The print dialog's letters: `a` switches the paper, `o` flips the
        // orientation and `s` saves, alongside the arrows.
        if self.print.is_some() && !typed.is_empty() && !ctrl && !alt {
            for c in typed.chars() {
                match c.to_ascii_lowercase() {
                    'a' => self.print_next_paper(),
                    'o' => self.print_toggle_orientation(),
                    's' => {
                        self.print_save();
                        break;
                    }
                    _ => {}
                }
            }
        } else if !typed.is_empty() && !ctrl && !alt && !self.menu_open() {
            if self.dev.open && self.dev.console_focus {
                let Shell { browser, dev, .. } = self;
                if let Some(page) = browser.active_page_mut() {
                    for c in typed.chars() {
                        dev.console_key(page, "", Some(c));
                    }
                }
            } else if self.find.is_some() {
                if let Some(bar) = self.find.as_mut() {
                    bar.query.insert(&typed);
                }
                self.find_refresh();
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
        self.pointer = (mx, my);
        let down = window.get_mouse_down(MouseButton::Left);
        let pressed = down && !self.mouse_down;
        let released = !down && self.mouse_down;
        if down || pressed {
            activity = true;
        }
        // Pointer hover moves the menu's highlight and its footer note.
        if self.menu_open() {
            let before = self
                .menu
                .as_ref()
                .or(self.ctx.as_ref())
                .map(|m| (m.hover, m.note.clone()));
            if let Some(m) = self.focused_menu_mut() {
                if mx >= 0.0 && my >= 0.0 {
                    m.set_hover(mx, my);
                }
            }
            let after = self
                .menu
                .as_ref()
                .or(self.ctx.as_ref())
                .map(|m| (m.hover, m.note.clone()));
            if before != after {
                activity = true;
            }
        }
        // Right button: the page context menu. One press opens it once.
        let right = window.get_mouse_down(MouseButton::Right);
        let right_pressed = right && !self.right_down;
        self.right_down = right;
        if right_pressed && mx >= 0.0 && my >= 0.0 && self.dev_drag.is_none() {
            self.open_context_menu(mx, my, w, h);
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
                let zoom = self.zoom_scale();
                let Shell { browser, dev, .. } = self;
                if let Some(page) = browser.active_page_mut() {
                    dev.hover_at(page, mx as f32 / zoom, (my as f32 - CHROME_H) / zoom);
                }
                if before != dev.hover {
                    activity = true;
                }
            }
        }
        self.mouse_down = down;
        if pressed && mx >= 0.0 && my >= 0.0 && self.dev_drag.is_none() {
            let (x, y) = (mx as f32, my as f32);
            // The bar is on top of the page: a press inside it never reaches
            // the document. A press on a highlight stands on that match.
            let over_page = y >= CHROME_H
                && !self.menu_open()
                && self.overlay == Overlay::None
                && self.print.is_none()
                && !(self.dev.open && y >= self.dev_panel_rect(w, h).y)
                && !(self.dev.open && self.dev.picker);
            if over_page && self.active_page_mut().is_some() && !self.find_bar_click(x, y, w) && self.find_match_at(x, y).is_none() {
                // A left press in page content starts a text selection (or a
                // field caret); the release finishes it in `handle_pointer_up`.
                let zoom = self.zoom_scale();
                let (px, py) = (x / zoom, (y - CHROME_H) / zoom);
                if let Some(page) = self.active_page_mut() {
                    page.handle_pointer_down(px, py, 0, shift);
                }
                self.page_dragging = true;
                self.last_page_move = Some((px, py));
                self.pending_render = true;
                activity = true;
            } else if !self.find_bar_click(x, y, w) {
                if let Some(i) = self.find_match_at(x, y) {
                    if let Some(bar) = self.find.as_mut() {
                        bar.index = i;
                    }
                    self.pending_render = true;
                    activity = true;
                }
                self.click(x, y, w, h);
            } else {
                activity = true;
            }
        }
        if self.page_dragging && down && mx >= 0.0 && my >= 0.0 {
            let zoom = self.zoom_scale();
            let (px, py) = (mx as f32 / zoom, (my as f32 - CHROME_H) / zoom);
            if self.last_page_move != Some((px, py)) {
                self.last_page_move = Some((px, py));
                if let Some(page) = self.active_page_mut() {
                    page.handle_pointer_move(px, py);
                }
                activity = true;
                self.pending_render = true;
            }
        }
        if self.page_dragging && released {
            self.page_dragging = false;
            let zoom = self.zoom_scale();
            let (px, py) = (mx as f32 / zoom, (my as f32 - CHROME_H) / zoom);
            let (mut nav, mut blank, mut reload) = (None, None, false);
            if let Some(page) = self.active_page_mut() {
                nav = page.handle_pointer_up(px, py);
                blank = page.take_new_window();
                reload = page.reload_requested();
                if reload {
                    self.browser.reload();
                }
            }
            if let Some(url) = blank {
                self.request_window(Some(url.to_string()));
            } else if let Some(url) = nav {
                self.navigate(&url.to_string());
            }
            activity = true;
            self.pending_render = true;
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
                Some(top) if (my as f32) >= top && self.print.is_none() => {
                    let Shell { browser, dev, .. } = self;
                    if let Some(page) = browser.active_page_mut() {
                        dev.wheel(page, wheel_y * 120.0);
                    }
                }
                _ if my as f32 >= CHROME_H
                    && self.overlay == Overlay::None
                    && !self.menu_open()
                    && self.print.is_none() =>
                {
                    // The wheel arrives in window pixels; the page scrolls in
                    // CSS pixels, so the deltas divide by the zoom.
                    let zoom = self.zoom_scale();
                    if let Some(page) = self.active_page_mut() {
                        // Whole pixels keep the incremental scroll path (shift the
                        // painted bitmap, rasterise only the exposed strip) usable.
                        let dx = (-wheel_x * 120.0 / zoom).round();
                        let dy = (-wheel_y * 120.0 / zoom).round();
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

    fn clipboard_handle(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            self.clipboard = arboard::Clipboard::new().ok();
        }
        self.clipboard.as_mut()
    }

    fn set_clipboard(&mut self, text: &str) {
        self.local_clipboard = text.to_string();
        if let Some(cb) = self.clipboard_handle() {
            let _ = cb.set_text(text.to_string());
        }
    }

    fn get_clipboard(&mut self) -> String {
        if let Some(cb) = self.clipboard_handle() {
            if let Ok(t) = cb.get_text() {
                return t;
            }
        }
        self.local_clipboard.clone()
    }

    fn toggle_overlay(&mut self, overlay: Overlay) {
        self.overlay = if self.overlay == overlay { Overlay::None } else { overlay };
    }

    // ---- menus ----------------------------------------------------------

    /// The three-dot button at the right end of the toolbar.
    fn menu_button(&self, w: usize) -> Rect {
        Rect::new(w as f32 - 40.0, TAB_H + 8.0, 32.0, 30.0)
    }

    fn bookmark_button(&self, w: usize) -> Rect {
        Rect::new(w as f32 - 76.0, TAB_H + 8.0, 32.0, 30.0)
    }

    fn history_button(&self, w: usize) -> Rect {
        Rect::new(w as f32 - 112.0, TAB_H + 8.0, 32.0, 30.0)
    }


    /// Every row the three-dot menu shows. A row that cannot work yet is
    /// listed with the reason it is off; the menu draws that reason on hover
    /// and under keyboard focus.
    /// Opens the find bar and clears the previous query: Ctrl+F starts a new
    /// search, as it does in Chrome.
    fn open_find(&mut self) {
        self.find = Some(FindBar::new());
        self.editing = false;
        self.overlay = Overlay::None;
        self.menu = None;
        self.status.clear();
        self.pending_render = true;
    }

    /// Closes the bar and drops the highlights: nothing stays tinted on the
    /// page once the bar is gone.
    fn close_find(&mut self) {
        if self.find.take().is_some() {
            self.pending_render = true;
        }
    }

    /// Recomputes the matches when the query changed, and jumps to the first
    /// one. A query with no matches keeps the page where it is.
    fn find_refresh(&mut self) {
        let Some(mut bar) = self.find.take() else { return };
        let query = bar.query.text.clone();
        if query != bar.searched {
            bar.searched = query.clone();
            bar.matches = self
                .browser
                .active_page_mut()
                .map(|p| p.find(&query))
                .unwrap_or_default();
            bar.index = 0;
        }
        let target = bar.matches.get(bar.index).cloned();
        self.find = Some(bar);
        if let (Some(m), Some(page)) = (target, self.browser.active_page_mut()) {
            page.scroll_into_view(m.bounds());
        }
        self.pending_render = true;
    }

    /// Moves to the previous or next match, wrapping, and scrolls it into
    /// view.
    fn find_step(&mut self, back: bool) {
        let Some(mut bar) = self.find.take() else { return };
        if bar.matches.is_empty() && !bar.query.text.trim().is_empty() {
            bar.searched.clear();
        }
        bar.step(back);
        let target = bar.matches.get(bar.index).cloned();
        self.find = Some(bar);
        if let (Some(m), Some(page)) = (target, self.browser.active_page_mut()) {
            page.scroll_into_view(m.bounds());
        }
        self.pending_render = true;
    }

    /// Saves the page's source, or the page plus its assets, into the
    /// downloads folder and says where it went.
    fn save_page(&mut self, with_assets: bool) {
        let result = if with_assets {
            self.browser.save_page_complete()
        } else {
            self.browser.save_page_source()
        };
        self.status = match result {
            Ok(path) => format!("Saved to {}", path.display()),
            Err(e) => format!("Could not save: {e}"),
        };
        self.pending_render = true;
    }

    // ---- print ----------------------------------------------------------

    /// Opens the print dialog at A4 portrait, with the real page count and a
    /// preview of page 1. Ctrl+P, the menu row and the snapshot path use it.
    fn open_print(&mut self) {
        if self.print.is_some() {
            return;
        }
        self.menu = None;
        self.ctx = None;
        self.overlay = Overlay::None;
        self.find = None;
        self.editing = false;
        self.status.clear();
        self.print = Some(PrintDialog::new(Paper::a4()));
        self.print_refresh();
    }

    fn close_print(&mut self) {
        if self.print.take().is_some() {
            self.pending_render = true;
        }
    }

    /// Lays the page out in print media on the dialog's paper and stores the
    /// page count and page 1. Runs on open and on a paper change only: it is a
    /// whole print layout plus one paint.
    fn print_refresh(&mut self) {
        let Some(paper) = self.print.as_ref().map(|d| d.paper) else { return };
        let result = match self.browser.active_page_mut() {
            Some(page) => page.print_preview(paper, 0),
            None => Err("there is no page to print".to_string()),
        };
        if let Some(dialog) = self.print.as_mut() {
            match result {
                Ok((canvas, pages)) => {
                    dialog.preview = Some(canvas);
                    dialog.pages = Some(pages);
                    dialog.error = None;
                }
                Err(e) => {
                    dialog.preview = None;
                    dialog.pages = None;
                    dialog.error = Some(e);
                }
            }
        }
        self.pending_render = true;
    }

    /// Cycles the paper size, then rebuilds the preview.
    fn print_next_paper(&mut self) {
        if let Some(dialog) = self.print.as_mut() {
            dialog.paper.size = dialog.paper.size.next();
        }
        self.print_refresh();
    }

    /// Flips portrait and landscape, then rebuilds the preview.
    fn print_toggle_orientation(&mut self) {
        if let Some(dialog) = self.print.as_mut() {
            dialog.paper.landscape = !dialog.paper.landscape;
        }
        self.print_refresh();
    }

    /// Moves the keyboard focus between the paper row, the orientation row and
    /// the save button.
    fn print_focus(&mut self, step: isize) {
        if let Some(dialog) = self.print.as_mut() {
            dialog.focus = ((dialog.focus as isize + step).rem_euclid(3)) as usize;
        }
        self.pending_render = true;
    }

    /// Changes the value of the focused row: the paper size (there are only
    /// two, so either arrow switches) or the orientation.
    fn print_adjust(&mut self, _step: i32) {
        let focus = self.print.as_ref().map(|d| d.focus).unwrap_or(0);
        match focus {
            0 => self.print_next_paper(),
            1 => self.print_toggle_orientation(),
            _ => {}
        }
    }

    /// Saves the page as a PDF on the dialog's paper. A PDF failure falls back
    /// to the PNG sheets in the same downloads folder.
    fn print_save(&mut self) {
        let Some(paper) = self.print.as_ref().map(|d| d.paper) else { return };
        let result = self.browser.print_pdf_current(paper);
        self.print_finish(result);
    }

    /// Closes the dialog and reports what happened. `Err` runs the PNG-sheet
    /// fallback, so the user still has the sheets when the PDF path fails.
    fn print_finish(&mut self, pdf: Result<(std::path::PathBuf, usize), String>) {
        self.print = None;
        self.status = match pdf {
            Ok((path, pages)) => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.display().to_string());
                let folder = path
                    .parent()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default();
                let noun = if pages == 1 { "page" } else { "pages" };
                format!("Saved {name} ({pages} {noun}) to {folder} — open Downloads to see it")
            }
            Err(reason) => match self.browser.print_current() {
                Ok(folder) => format!(
                    "PDF failed ({reason}); wrote PNG sheets instead to {}",
                    folder.display()
                ),
                Err(e) => format!("Could not print: PDF failed ({reason}); PNG failed ({e})"),
            },
        };
        self.pending_render = true;
    }

    /// The dialog's controls in window coordinates. The preview is dropped on
    /// a narrow window, where the rows take the whole panel width.
    fn print_rects(&self, w: usize, h: usize) -> PrintRects {
        let wf = w as f32;
        let hf = h as f32;
        let preview_column = 240.0f32;
        let pad = 16.0f32;
        let with_preview = wf >= 620.0 && hf >= 420.0;
        let width = (wf - 24.0).min(if with_preview { 640.0 } else { 420.0 }).max(280.0);
        // Header, two rows, the page count line, the save button, the hint and
        // the padding: the smallest panel that holds them all.
        let body: f32 = 32.0 + 30.0 + 2.0 * 40.0 + 24.0 + 40.0 + 20.0;
        let height = if with_preview {
            (hf - 40.0).min(440.0).max(body.min(hf - 20.0))
        } else {
            body.min(hf - 20.0)
        };
        let panel = Rect::new(
            ((wf - width) / 2.0).round(),
            ((hf - height) / 2.0).round(),
            width,
            height,
        );
        let column_x = if with_preview { panel.x + pad * 2.0 + preview_column } else { panel.x + pad };
        let column_w = if with_preview {
            panel.w - (pad * 3.0 + preview_column)
        } else {
            panel.w - pad * 2.0
        };
        let top = panel.y + 46.0;
        let rows = [
            Rect::new(column_x, top, column_w, 34.0),
            Rect::new(column_x, top + 40.0, column_w, 34.0),
        ];
        let pages = Rect::new(column_x, top + 82.0, column_w, 24.0);
        let save = Rect::new(
            panel.x + pad,
            panel.y + panel.h - pad - 20.0 - 40.0,
            panel.w - pad * 2.0,
            40.0,
        );
        let close = Rect::new(panel.x + panel.w - 38.0, panel.y + 8.0, 28.0, 28.0);
        let preview = if with_preview {
            let content = self
                .print
                .as_ref()
                .map(|d| d.paper.content_css())
                .unwrap_or_else(|| Size::new(1.0, 1.0));
            let max_h = (save.y - 12.0 - top).max(60.0);
            let scale = (preview_column / content.w).min(max_h / content.h);
            let pw = content.w * scale;
            let ph = content.h * scale;
            Some(Rect::new(
                panel.x + pad,
                top + (max_h - ph) / 2.0,
                pw,
                ph,
            ))
        } else {
            None
        };
        PrintRects { panel, preview, rows, pages, save, close }
    }

    /// A press while the dialog is open: its rows, its buttons, or a press
    /// outside that cancels. The dialog is modal, so nothing else sees it.
    fn print_click(&mut self, x: f32, y: f32, w: usize, h: usize) {
        let rects = self.print_rects(w, h);
        let point = veyra_common::Point::new(x, y);
        if rects.close.contains(point) || !rects.panel.contains(point) {
            self.close_print();
        } else if rects.save.contains(point) {
            self.print_save();
        } else if rects.rows[0].contains(point) {
            if let Some(dialog) = self.print.as_mut() {
                dialog.focus = 0;
            }
            self.print_next_paper();
        } else if rects.rows[1].contains(point) {
            if let Some(dialog) = self.print.as_mut() {
                dialog.focus = 1;
            }
            self.print_toggle_orientation();
        } else if let Some(dialog) = self.print.as_mut() {
            dialog.focus = 2;
        }
        self.pending_render = true;
    }

    /// The print dialog: a dim backdrop, the paper and orientation rows, the
    /// page count, page 1 as a thumbnail and the Save as PDF button.
    fn draw_print_dialog(&mut self, canvas: &mut Canvas, w: usize, h: usize) {
        let p = self.p;
        let full = Rect::new(0.0, 0.0, w as f32, h as f32);
        canvas.fill_rect(full, Color::rgba(0, 0, 0, 120), full);
        let Some(dialog) = self.print.take() else { return };
        let rects = self.print_rects(w, h);
        let panel = rects.panel;
        canvas.fill_round_rect(Rect::new(panel.x + 2.0, panel.y + 6.0, panel.w, panel.h), 12.0, p.shadow_mid, full);
        canvas.fill_round_rect(panel, 12.0, p.surface, full);
        canvas.stroke_round_rect(panel, 12.0, 1.0, p.line, full);

        draw_text(&mut self.fonts, canvas, "Print", panel.x + 16.0, panel.y + 10.0, 26.0, 14.0, true, p.fg, full);
        let hover_close = rects.close.contains(veyra_common::Point::new(self.pointer.0, self.pointer.1));
        if hover_close {
            canvas.fill_round_rect(rects.close, 6.0, p.raised, full);
        }
        draw_text(&mut self.fonts, canvas, "×", rects.close.x + 9.0, rects.close.y, rects.close.h, 16.0, false, p.dim, full);

        // Rows: paper and orientation, each with its value and two arrows.
        let values = [
            dialog.paper.size.name().to_string(),
            if dialog.paper.landscape { "Landscape".into() } else { "Portrait".into() },
        ];
        for (i, row) in rects.rows.iter().enumerate() {
            let focused = dialog.focus == i;
            canvas.fill_round_rect(*row, 7.0, if focused { p.accent_soft } else { p.raised }, full);
            if focused {
                canvas.stroke_round_rect(*row, 7.0, 1.0, p.accent, full);
            }
            draw_text(&mut self.fonts, canvas, if i == 0 { "Paper" } else { "Orientation" }, row.x + 12.0, row.y, row.h, 12.0, false, p.dim, full);
            draw_text(&mut self.fonts, canvas, &values[i], row.x + 104.0, row.y, row.h, 13.0, true, p.fg, full);
            draw_text(&mut self.fonts, canvas, "‹", row.right() - 46.0, row.y, row.h, 15.0, false, p.dim, full);
            draw_text(&mut self.fonts, canvas, "›", row.right() - 24.0, row.y, row.h, 15.0, false, p.dim, full);
        }
        let summary = dialog.summary();
        draw_text(&mut self.fonts, canvas, &summary, rects.pages.x, rects.pages.y, rects.pages.h, 12.0, false, if dialog.error.is_some() { p.dim } else { p.fg }, full);
        if let Some(error) = dialog.error.as_deref() {
            draw_text(&mut self.fonts, canvas, &truncate(error, 48), rects.pages.x, rects.pages.y + 20.0, 18.0, 11.0, false, p.dim, full);
        }

        // Page 1 as a thumbnail: the print layout the dialog asked the page for.
        if let (Some(open), Some(preview)) = (rects.preview, dialog.preview.as_ref()) {
            canvas.fill_rect(Rect::new(open.x + 1.0, open.y + 2.0, open.w, open.h), p.shadow_soft, full);
            // The print canvas is the paper's content box: white paper under it.
            canvas.fill_rect(open, Color::WHITE, full);
            canvas.composite(preview, open, 1.0, full);
            canvas.stroke_round_rect(open, 1.0, 1.0, p.line, full);
            let label = match dialog.pages {
                Some(n) if n > 1 => format!("page 1 of {n}"),
                _ => "page 1".to_string(),
            };
            draw_text(&mut self.fonts, canvas, &label, open.x, open.y + open.h + 2.0, 18.0, 10.5, false, p.dim, full);
        }

        // The save button, focused by Tab and run by Enter.
        canvas.fill_round_rect(rects.save, 8.0, p.accent, full);
        if dialog.focus == 2 {
            canvas.stroke_round_rect(Rect::new(rects.save.x - 3.0, rects.save.y - 3.0, rects.save.w + 6.0, rects.save.h + 6.0), 10.0, 1.0, p.accent, full);
        }
        draw_text(&mut self.fonts, canvas, "Save as PDF", rects.save.x + 14.0, rects.save.y, rects.save.h, 13.0, true, Color::WHITE, full);
        draw_text(&mut self.fonts, canvas, "Enter", rects.save.right() - 54.0, rects.save.y, rects.save.h, 11.0, false, Color::WHITE, full);
        let hint = "← → change · Tab moves · Enter saves · Esc cancels";
        draw_text(&mut self.fonts, canvas, hint, panel.x + 16.0, rects.save.y + rects.save.h + 2.0, 18.0, 10.5, false, p.dim, full);

        self.print = Some(dialog);
    }

    /// Opens the page's source in a new tab as read-only text.
    fn view_source(&mut self) {
        let Some(url) = self
            .browser
            .tabs
            .get(self.browser.active)
            .map(|t| t.page.url.to_string())
        else {
            return;
        };
        if url.starts_with("veyra://") || url.starts_with("about:") {
            self.status = "This page is browser chrome, not a document, so it has no source.".into();
            return;
        }
        let encoded = veyra_common::util::percent_encode(&url, b"");
        self.browser.new_tab(&format!("veyra://source?url={encoded}"));
        self.editing = false;
        self.pending_render = true;
    }

    /// Handles a press on the find bar. Returns true when the press was the
    /// bar's, so the page does not also see it.
    fn find_bar_click(&mut self, x: f32, y: f32, w: usize) -> bool {
        if self.find.is_none() {
            return false;
        }
        let point = veyra_common::Point::new(x, y);
        if !self.find_bar_rect(w).contains(point) {
            return false;
        }
        let [prev, next, close] = self.find_buttons(w);
        if close.contains(point) {
            self.close_find();
        } else if prev.contains(point) {
            self.find_step(true);
        } else if next.contains(point) {
            self.find_step(false);
        }
        true
    }

    /// The find bar's box in window coordinates: top right of the page area.
    fn find_bar_rect(&self, w: usize) -> Rect {
        let width = 348.0f32.min(w as f32 - 24.0).max(200.0);
        Rect::new(w as f32 - width - 16.0, CHROME_H + 8.0, width, 38.0)
    }

    /// The bar's three buttons: previous, next, close.
    fn find_buttons(&self, w: usize) -> [Rect; 3] {
        let bar = self.find_bar_rect(w);
        let size = 26.0;
        let y = bar.y + (bar.h - size) / 2.0;
        [
            Rect::new(bar.right() - 3.0 * (size + 2.0) - 6.0, y, size, size),
            Rect::new(bar.right() - 2.0 * (size + 2.0) - 6.0, y, size, size),
            Rect::new(bar.right() - (size + 2.0) - 6.0, y, size, size),
        ]
    }

    /// Which match, if any, is under a window point. The same zoom and scroll
    /// arithmetic as every other pointer path, so a click and a highlight
    /// always agree.
    fn find_match_at(&self, x: f32, y: f32) -> Option<usize> {
        let bar = self.find.as_ref()?;
        let page = &self.browser.tabs.get(self.browser.active)?.page;
        let zoom = self.zoom_scale();
        let scroll = page.scroll();
        let css_x = x / zoom + scroll.x;
        let css_y = (y - CHROME_H) / zoom + scroll.y;
        bar.matches
            .iter()
            .position(|m| m.rects.iter().any(|r| r.contains(veyra_common::Point::new(css_x, css_y))))
    }

    fn main_menu_items(&self) -> Vec<menu::MenuItem> {
        use menu::MenuItem as I;
        let bookmarks = self.browser.bookmarks.len();
        vec![
            I::action("new_tab", "New tab", true, "").with_hint("Ctrl+T"),
            I::action("new_window", "New window", true, "").with_hint("Ctrl+N · a window of its own"),
            I::off(
                "new_incognito",
                "New incognito window",
                "Private browsing is not built into the engine yet.",
            ),
            I::separator(),
            I::action("history", "History", true, "").with_hint("Ctrl+H · pages you visited"),
            I::action("downloads", "Downloads", true, "")
                .with_hint("Ctrl+J · saved files, with open and reveal"),
            I::action("bookmarks", "Bookmarks", true, "").with_hint(match bookmarks {
                0 => "No bookmarks yet · Ctrl+D saves one".to_string(),
                n => format!("{n} saved"),
            }),
            I::separator(),
            I::zoom(self.zoom_percent(), true, "").with_hint(format!(
                "{}% · Ctrl + zooms in, Ctrl − out, Ctrl 0 resets · stored per site",
                self.zoom_percent()
            )),
            I::separator(),
            I::action("print", "Print…", true, "")
                .with_hint("Ctrl+P · A4 or Letter, portrait or landscape, then Save as PDF"),
            I::action("find", "Find in page", true, "")
                .with_hint("Ctrl+F · Enter goes to the next match, Esc closes"),
            I::action("cut", "Cut", true, "").with_hint("The address bar or the page selection"),
            I::action("copy", "Copy", true, "").with_hint("The address bar or the page selection"),
            I::action("paste", "Paste", true, "").with_hint("The clipboard"),
            I::separator(),
            I::off("cast", "Cast…", "There is no cast target discovery yet."),
            I::action("save", "Save page as…", true, "")
                .with_hint("Ctrl+S · the source the server sent, into the downloads folder"),
            I::action("save_all", "Save page with assets", true, "")
                .with_hint("The page plus its same-origin images, styles and scripts"),
            I::off("share", "Share…", "There is no share sheet on this platform."),
            I::separator(),
            I::action("settings", "Settings", true, "").with_hint("veyra://settings"),
            I::action("help", "Help", true, "").with_hint("Opens the About section of settings"),
            I::action("about", "About Veyra", true, "")
                .with_hint("Version, engine build and platform"),
        ]
    }

    /// The page context menu. Rows follow the tab's state: back and forward
    /// are off, with the reason, when there is nowhere to go.
    fn context_menu_items(&self) -> Vec<menu::MenuItem> {
        use menu::MenuItem as I;
        let (can_back, can_forward) = self
            .browser
            .active_tab()
            .map(|t| (t.can_go_back(), t.can_go_forward()))
            .unwrap_or((false, false));
        vec![
            I::action("back", "Back", can_back, "There is no earlier page in this tab."),
            I::action("forward", "Forward", can_forward, "There is no later page in this tab."),
            I::action("reload", "Reload", true, "").with_hint("F5"),
            I::separator(),
            I::action("save", "Save page as…", true, "")
                .with_hint("Ctrl+S · the source the server sent"),
            I::off(
                "copy_link",
                "Copy link address",
                "Link detection under the pointer is not built yet.",
            ),
            I::action("inspect", "Inspect", true, "")
                .with_hint("Opens the panel and picks the element under the pointer"),
            I::action("view_source", "View page source", true, "")
                .with_hint("Ctrl+U · read-only source in a new tab"),
        ]
    }

    fn open_main_menu(&mut self, w: usize, h: usize) {
        self.overlay = Overlay::None;
        self.editing = false;
        let items = self.main_menu_items();
        let mut opened = menu::Menu::new(items, self.menu_button(w), w as f32, h as f32);
        opened.focus_first();
        self.menu = Some(opened);
        self.ctx = None;
        self.menu_focus_ring = true;
        self.pending_render = true;
    }

    /// Rows of the page content context menu: text editing first, then link
    /// rows when the pointer is on a link, then the page rows.
    fn page_context_menu_items(
        &self,
        info: Option<veyra_engine::ContextMenuInfo>,
        clip_has_text: bool,
    ) -> Vec<menu::MenuItem> {
        use menu::MenuItem as I;
        let (can_back, can_forward) = self
            .browser
            .active_tab()
            .map(|t| (t.can_go_back(), t.can_go_forward()))
            .unwrap_or((false, false));
        let has_sel = info.as_ref().map(|i| i.has_selection).unwrap_or(false);
        let editable = info.as_ref().map(|i| i.editable).unwrap_or(false);
        let has_text = info.as_ref().map(|i| i.has_text).unwrap_or(false);
        let link = info.as_ref().and_then(|i| i.link.clone());
        let mut items = vec![
            I::action("copy", "Copy", has_sel, "Select text first.").with_hint("Ctrl+C"),
            I::action(
                "cut",
                "Cut",
                editable && has_sel,
                if editable { "Select text first." } else { "Cut works only in an editable field." },
            )
            .with_hint("Ctrl+X"),
            I::action(
                "paste",
                "Paste",
                editable && clip_has_text,
                if !editable {
                    "Paste works only in an editable field."
                } else {
                    "The clipboard has no text."
                },
            )
            .with_hint("Ctrl+V"),
            I::action("select_all", "Select All", has_text, "There is no text to select.").with_hint("Ctrl+A"),
        ];
        if link.is_some() {
            items.push(I::separator());
            items.push(I::action("open_link", "Open link in new tab", true, ""));
            items.push(I::action("copy_link", "Copy link address", true, ""));
        }
        items.extend([
            I::separator(),
            I::action("back", "Back", can_back, "There is no earlier page in this tab."),
            I::action("forward", "Forward", can_forward, "There is no later page in this tab."),
            I::action("reload", "Reload", true, "").with_hint("F5"),
            I::separator(),
            I::action("save", "Save page as\u{2026}", true, "")
                .with_hint("Ctrl+S \u{b7} the source the server sent"),
            I::action("inspect", "Inspect", true, "")
                .with_hint("Opens the panel and picks the element under the pointer"),
            I::action("view_source", "View page source", true, "")
                .with_hint("Ctrl+U \u{b7} read-only source in a new tab"),
        ]);
        items
    }

    fn open_context_menu(&mut self, x: f32, y: f32, w: usize, h: usize) {
        self.overlay = Overlay::None;
        let zoom = self.zoom_scale();
        let info = if y >= CHROME_H {
            self.browser
                .active_page_mut()
                .and_then(|p| p.context_menu_info(x / zoom, (y - CHROME_H) / zoom))
        } else {
            None
        };
        // A page that cancelled `contextmenu` gets no menu.
        if info.is_none() && y >= CHROME_H && self.browser.active_page_mut().is_some() {
            return;
        }
        self.context_link = info.as_ref().and_then(|i| i.link.clone());
        self.context_info = info.clone();
        let clip_has = !self.get_clipboard().is_empty();
        let items = if y >= CHROME_H {
            self.page_context_menu_items(info.clone(), clip_has)
        } else {
            self.context_menu_items()
        };
        let mut opened = menu::Menu::new(items, Rect::new(x, y, 0.0, 0.0), w as f32, h as f32);
        opened.align_left = true;
        opened.place(w as f32, h as f32);
        // The pointer opened the menu; no row starts keyboard-focused, and
        // the row under the pointer carries the hover highlight instead.
        opened.focus = None;
        opened.hover = None;
        opened.note.clear();
        self.menu = None;
        self.ctx = Some(opened);
        self.pending_render = true;
    }

    fn close_menus(&mut self) {
        let closed = self.menu.take().is_some() | self.ctx.take().is_some();
        if closed {
            self.pending_render = true;
        }
    }

    fn menu_open(&self) -> bool {
        self.menu.is_some() || self.ctx.is_some()
    }

    /// The menu that owns the keyboard focus: the toolbar menu if it is open,
    /// else the context menu.
    fn focused_menu_mut(&mut self) -> Option<&mut menu::Menu> {
        if self.menu.is_some() {
            self.menu.as_mut()
        } else {
            self.ctx.as_mut()
        }
    }

    /// Runs the row the keyboard focus is on.
    fn activate_focused(&mut self, w: usize, h: usize) {
        let id = self
            .menu
            .as_ref()
            .and_then(|m| m.focused())
            .or_else(|| self.ctx.as_ref().and_then(|m| m.focused()))
            .map(|item| item.id);
        if let Some(id) = id {
            self.run_menu_action(id, w, h);
        }
    }

    fn run_menu_action(&mut self, id: &str, w: usize, h: usize) {
        self.menu = None;
        self.ctx = None;
        match id {
            "new_tab" => {
                self.browser.new_tab("veyra://newtab");
                self.editing = false;
            }
            "new_window" => self.request_window(None),
            "history" => self.overlay = Overlay::History,
            "bookmarks" => self.overlay = Overlay::Bookmarks,
            "cut" => self.edit_shortcut('x'),
            "copy" => self.edit_shortcut('c'),
            "paste" => self.paste(),
            "select_all" => {
                if self.editing {
                    self.address.apply(EditCommand::SelectAll);
                } else if let Some(page) = self.active_page_mut() {
                    page.select_all();
                }
            }
            "open_link" => {
                if let Some(link) = self.context_link.clone() {
                    self.browser.new_tab(&link);
                }
            }
            "copy_link" => {
                if let Some(link) = self.context_link.clone() {
                    self.set_clipboard(&link);
                }
            }
            "settings" => self.navigate("veyra://settings"),
            "help" => self.navigate("veyra://settings#about"),
            "about" => self.navigate("veyra://about"),
            "downloads" => self.navigate("veyra://downloads"),
            "find" => self.open_find(),
            "print" => self.open_print(),
            "save" => self.save_page(false),
            "save_all" => self.save_page(true),
            "view_source" => self.view_source(),
            "back" => self.browser.back(),
            "forward" => self.browser.forward(),
            "reload" => self.browser.reload(),
            "inspect" => {
                if !self.dev.open {
                    self.toggle_devtools(w, h);
                }
                self.dev.picker = true;
            }
            _ => {}
        }
        self.resize(w, h);
        self.pending_render = true;
    }

    /// The find bar: a query field, the match count, previous, next and close.
    fn draw_find_bar(&mut self, canvas: &mut Canvas, w: usize) {
        let Some(bar) = self.find.as_ref() else { return };
        let rect = self.find_bar_rect(w);
        let buttons = self.find_buttons(w);
        let query = bar.query.text.clone();
        let count = bar.count();
        let index = bar.index;
        let p = self.p;
        let clip = Rect::new(0.0, 0.0, w as f32, 4000.0);
        canvas.fill_rect(
            Rect::new(rect.x + 1.0, rect.y + 2.0, rect.w, rect.h),
            p.shadow_soft,
            clip,
        );
        canvas.fill_round_rect(rect, 8.0, p.surface, clip);
        canvas.stroke_round_rect(rect, 8.0, 1.0, p.line, clip);
        let text_x = rect.x + 12.0;
        let text_w = (buttons[0].x - text_x - 8.0).max(20.0);
        if query.is_empty() {
            draw_text(
                &mut self.fonts,
                canvas,
                "Find in page",
                text_x,
                rect.y,
                rect.h,
                13.0,
                false,
                p.dim,
                clip,
            );
        } else {
            draw_text(
                &mut self.fonts,
                canvas,
                &query,
                text_x,
                rect.y,
                rect.h,
                13.0,
                false,
                p.fg,
                clip,
            );
        }
        if !query.is_empty() {
            let label = if count == 0 {
                "No results".to_string()
            } else {
                format!("{} of {}", index + 1, count)
            };
            draw_text(
                &mut self.fonts,
                canvas,
                &label,
                text_x + text_w - 62.0,
                rect.y,
                rect.h,
                11.5,
                false,
                if count == 0 { p.dim } else { p.fg },
                clip,
            );
        }
        for (button, glyph, size) in [
            (buttons[0], "▲", 10.0f32),
            (buttons[1], "▼", 10.0),
            (buttons[2], "×", 15.0),
        ] {
            let hover = self.pointer.0 >= button.x
                && self.pointer.0 <= button.right()
                && self.pointer.1 >= button.y
                && self.pointer.1 <= button.y + button.h;
            if hover {
                canvas.fill_round_rect(button, 5.0, p.raised, clip);
            }
            draw_text(
                &mut self.fonts,
                canvas,
                glyph,
                button.x + size * 0.45,
                button.y,
                button.h,
                size + 3.0,
                true,
                if count == 0 && glyph != "×" { p.dim } else { p.fg },
                clip,
            );
        }
    }

    fn draw_menu(&mut self, canvas: &mut Canvas, menu: &menu::Menu, w: usize, h: usize) {
        let p = self.p;
        let clip = Rect::new(0.0, 0.0, w as f32, h as f32);
        let r = menu.rect();
        // A flat, offset edge instead of a blur: no gradients anywhere.
        canvas.fill_round_rect(Rect::new(r.x + 1.0, r.y + 3.0, r.w, r.h), 8.0, p.shadow_mid, clip);
        canvas.fill_round_rect(Rect::new(r.x + 2.0, r.y + 6.0, r.w, r.h), 8.0, p.shadow_soft, clip);
        canvas.fill_round_rect(r, 8.0, p.surface, clip);
        canvas.stroke_round_rect(r, 8.0, 1.0, p.menu_border, clip);
        for (i, item) in menu.items.iter().enumerate() {
            let row = menu.row_rect(i);
            if item.divider {
                canvas.fill_rect(
                    Rect::new(r.x + 10.0, row.y - menu::SEP_H + 4.0, r.w - 20.0, 1.0),
                    p.line,
                    clip,
                );
            }
            match item.kind {
                menu::ItemKind::Separator => {
                    canvas.fill_rect(
                        Rect::new(r.x + 10.0, row.y + row.h / 2.0, r.w - 20.0, 1.0),
                        p.line,
                        clip,
                    );
                }
                menu::ItemKind::Action => {
                    let hot = Rect::new(row.x + 4.0, row.y + 1.0, row.w - 8.0, row.h - 2.0);
                    if item.enabled && menu.hover == Some(i) {
                        canvas.fill_round_rect(hot, 4.0, p.raised, clip);
                    }
                    if item.enabled && menu.focus == Some(i) {
                        canvas.fill_round_rect(hot, 4.0, p.accent_soft, clip);
                        canvas.stroke_round_rect(hot, 4.0, 1.0, p.accent, clip);
                    }
                    let color = if item.enabled { p.fg } else { p.dim };
                    draw_text(
                        &mut self.fonts,
                        canvas,
                        item.label,
                        row.x + 16.0,
                        row.y,
                        row.h,
                        13.0,
                        false,
                        color,
                        clip,
                    );
                    if !item.enabled {
                        // Context-menu rows explain why they are off; the
                        // browser-menu rows that are not built say so.
                        let note = if item.reason.is_empty() || item.reason == "not built" {
                            "not built"
                        } else {
                            ""
                        };
                        if !note.is_empty() {
                            draw_text(
                                &mut self.fonts,
                                canvas,
                                note,
                                row.x + row.w - 74.0,
                                row.y,
                                row.h,
                                10.5,
                                false,
                                p.dim,
                                clip,
                            );
                        }
                    }
                }
                menu::ItemKind::Zoom => {
                    draw_text(
                        &mut self.fonts,
                        canvas,
                        item.label,
                        row.x + 16.0,
                        row.y,
                        row.h,
                        13.0,
                        false,
                        p.dim,
                        clip,
                    );
                    if let Some([minus, reset, plus]) = menu.zoom_buttons() {
                        for (button, glyph) in [(minus, "−"), (plus, "+")] {
                            canvas.fill_round_rect(button, 4.0, p.raised, clip);
                            draw_text(
                                &mut self.fonts,
                                canvas,
                                glyph,
                                button.x + 7.0,
                                button.y,
                                button.h,
                                15.0,
                                true,
                                p.dim,
                                clip,
                            );
                        }
                        canvas.fill_round_rect(reset, 4.0, p.raised, clip);
                        draw_text(
                            &mut self.fonts,
                            canvas,
                            "↺",
                            reset.x + 6.0,
                            reset.y,
                            reset.h,
                            13.0,
                            false,
                            p.dim,
                            clip,
                        );
                        let percent = format!("{}%", self.zoom_percent());
                        draw_text(
                            &mut self.fonts,
                            canvas,
                            &percent,
                            minus.x + minus.w + 6.0,
                            row.y,
                            row.h,
                            12.0,
                            false,
                            p.dim,
                            clip,
                        );
                    }
                }
            }
        }
        if menu.has_note() && !menu.note.is_empty() {
            let note = menu.note_rect();
            canvas.fill_rect(Rect::new(note.x + 1.0, note.y, note.w - 2.0, 1.0), p.line, clip);
            let text = truncate(&menu.note, ((note.w - 32.0) / 5.6) as usize);
            draw_text(
                &mut self.fonts,
                canvas,
                &text,
                note.x + 16.0,
                note.y,
                note.h,
                11.0,
                false,
                p.dim,
                clip,
            );
        }
    }

    pub(crate) fn click(&mut self, x: f32, y: f32, w: usize, h: usize) {
        // Any press takes the focus away from the three-dot button.
        self.menu_focus_ring = false;
        // The print dialog is modal: a press is its own or it cancels.
        if self.print.is_some() {
            self.print_click(x, y, w, h);
            return;
        }
        // A click inside an open menu activates its row; a click anywhere else
        // closes the menu and stops there, so it cannot also navigate.
        if self.menu_open() {
            let mut action = None;
            let mut zoom_button = None;
            let mut inside = false;
            if let Some(m) = self.focused_menu_mut() {
                inside = m.contains(x, y);
                if let Some(index) = m.item_at(x, y) {
                    let item = &m.items[index];
                    if item.kind == menu::ItemKind::Zoom {
                        // −1 the minus, 1 the plus, 0 the reset arrow.
                        zoom_button = Some(
                            m.zoom_buttons()
                                .map(|[minus, _reset, plus]| {
                                    if x >= minus.x - 6.0 && x <= minus.x + minus.w + 6.0 {
                                        -1
                                    } else if x >= plus.x - 6.0 && x <= plus.x + plus.w + 6.0 {
                                        1
                                    } else {
                                        0
                                    }
                                })
                                .unwrap_or(0),
                        );
                    } else if item.enabled {
                        action = Some(item.id);
                    }
                }
                m.set_hover(x, y);
            }
            if !inside {
                self.close_menus();
                return;
            }
            if let Some(which) = zoom_button {
                self.zoom_by(which, w, h);
            }
            if let Some(id) = action {
                self.run_menu_action(id, w, h);
            }
            self.pending_render = true;
            return;
        }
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
                let zoom = self.zoom_scale();
                let Shell { browser, dev, .. } = self;
                if let Some(page) = browser.active_page_mut() {
                    dev.pick(page, x / zoom, (y - CHROME_H) / zoom);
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
            } else if x >= w as f32 - 40.0 {
                self.open_main_menu(w, h);
            } else if x >= w as f32 - 76.0 {
                self.browser.bookmark_current();
                self.status = if self.browser.is_bookmarked() {
                    "Bookmark saved".into()
                } else {
                    "Bookmark removed".into()
                };
            } else if w >= 560 && x >= w as f32 - 112.0 {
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
        // A pointer offset in window pixels maps to CSS pixels by dividing by
        // the zoom, so a click lands on the element under it at every level.
        let zoom = self.zoom_scale();
        let cx = x / zoom;
        let cy = (y - CHROME_H) / zoom;
        let mut nav = None;
        // A `target="_blank"` link opens a window of its own and leaves this
        // document where it is; every other link navigates in place.
        let mut blank = None;
        if let Some(page) = self.active_page_mut() {
            nav = page.handle_click(cx, cy);
            blank = page.take_new_window();
            if page.reload_requested() {
                self.browser.reload();
            }
        }
        if let Some(url) = blank {
            self.request_window(Some(url.to_string()));
        } else if let Some(url) = nav {
            self.navigate(&url.to_string());
        }
        let (_, ch) = (w, h);
        let _ = ch;
    }

    pub(crate) fn render(&mut self, w: usize, h: usize) -> &[u32] {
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

    /// Run headless input steps for `veyra chrome --do`.
    fn run_snapshot_actions(&mut self, actions: &[SnapshotAction], w: usize, h: usize) {
        let ch = CHROME_H;
        let press = |shell: &mut Shell, x: f32, y: f32, shift: bool| {
            let zoom = shell.zoom_scale();
            if let Some(page) = shell.active_page_mut() {
                page.handle_pointer_down(x / zoom, y / zoom, 0, shift);
            }
            shell.page_dragging = true;
            shell.last_page_move = Some((x, y));
            shell.pending_render = true;
        };
        let release = |shell: &mut Shell, x: f32, y: f32| {
            shell.page_dragging = false;
            let zoom = shell.zoom_scale();
            let mut nav = None;
            let mut blank = None;
            if let Some(page) = shell.active_page_mut() {
                nav = page.handle_pointer_up(x / zoom, y / zoom);
                blank = page.take_new_window();
            }
            if let Some(url) = blank {
                shell.request_window(Some(url.to_string()));
            } else if let Some(url) = nav {
                shell.navigate(&url.to_string());
            }
            shell.pending_render = true;
        };
        for action in actions {
            match action {
                SnapshotAction::Move(x, y) => {
                    let (wx, wy) = (*x, *y + ch);
                    self.pointer = (wx, wy);
                    if self.page_dragging {
                        let zoom = self.zoom_scale();
                        if let Some(page) = self.active_page_mut() {
                            page.handle_pointer_move(wx / zoom, wy / zoom);
                        }
                    }
                    if self.menu_open() {
                        if let Some(m) = self.focused_menu_mut() {
                            m.set_hover(wx, wy);
                        }
                    }
                    self.pending_render = true;
                }
                SnapshotAction::Down(x, y) => {
                    self.pointer = (*x, *y + ch);
                    press(self, *x, *y + ch, false);
                }
                SnapshotAction::Up(x, y) => {
                    self.pointer = (*x, *y + ch);
                    release(self, *x, *y + ch);
                }
                SnapshotAction::Click(x, y, count) => {
                    self.pointer = (*x, *y + ch);
                    for _ in 0..(*count).max(1) {
                        press(self, *x, *y + ch, false);
                        release(self, *x, *y + ch);
                    }
                }
                SnapshotAction::RightClick(x, y) => {
                    let (wx, wy) = (*x, *y + ch);
                    self.pointer = (wx, wy);
                    // A right press opens the context menu; when the page has
                    // no text selection yet it first runs the page's
                    // `contextmenu` default action, as a real right click does.
                    let zoom = self.zoom_scale();
                    if self.active_page_mut().is_some() && !self.menu_open() {
                        if let Some(page) = self.active_page_mut() {
                            let _ = page.context_menu_info(wx / zoom, wy / zoom);
                        }
                    }
                    self.open_context_menu(wx, wy, w, h);
                }
                SnapshotAction::Drag(x1, y1, x2, y2) => {
                    self.pointer = (*x1, *y1 + ch);
                    press(self, *x1, *y1 + ch, false);
                    let steps = 8;
                    for i in 1..=steps {
                        let t = i as f32 / steps as f32;
                        let (x, y) = (x1 + (x2 - x1) * t, y1 + (y2 - y1) * t);
                        self.pointer = (x, y + ch);
                        let zoom = self.zoom_scale();
                        if let Some(page) = self.active_page_mut() {
                            page.handle_pointer_move(x / zoom, (y + ch) / zoom);
                        }
                    }
                    release(self, *x2, *y2 + ch);
                }
                SnapshotAction::Key { key, ctrl, shift, alt } => {
                    self.snapshot_key(key, *ctrl, *shift, *alt, w, h);
                }
                SnapshotAction::Type(text) => {
                    if self.editing {
                        self.address.insert(text);
                    } else if let Some(page) = self.active_page_mut() {
                        page.handle_text_input(text);
                        if let Some(url) = page.take_navigation() {
                            self.navigate(&url.to_string());
                        }
                    }
                    self.pending_render = true;
                }
                SnapshotAction::Clipboard(text) => self.set_clipboard(text),
                SnapshotAction::Paste => self.paste(),
                SnapshotAction::MenuItem(id) => {
                    let xy = self.focused_menu_mut().and_then(|m| {
                        m.items
                            .iter()
                            .position(|it| it.id == *id)
                            .filter(|&i| m.items[i].enabled && m.items[i].kind == menu::ItemKind::Action)
                            .map(|i| {
                                let r = m.row_rect(i);
                                (r.x + r.w * 0.5, r.y + r.h * 0.5)
                            })
                    });
                    if let Some((x, y)) = xy {
                        self.pointer = (x, y);
                        // A pointer press inside the open menu activates the row;
                        // clicking a row leaves the page selection alone.
                        self.run_menu_action(id, w, h);
                        self.close_menus();
                        self.pending_render = true;
                    }
                }
                SnapshotAction::Scroll(dy) => {
                    if let Some(page) = self.active_page_mut() {
                        page.scroll_by(0.0, *dy);
                    }
                    self.pending_render = true;
                }
                SnapshotAction::Wait(ms) => {
                    let end = std::time::Instant::now() + Duration::from_millis(*ms);
                    while std::time::Instant::now() < end {
                        self.browser.poll();
                        std::thread::sleep(Duration::from_millis(4));
                    }
                    self.pending_render = true;
                }
            }
        }
        // Let the last paint settle through the browser loop.
        let end = std::time::Instant::now() + Duration::from_millis(40);
        while std::time::Instant::now() < end {
            self.browser.poll();
            std::thread::sleep(Duration::from_millis(4));
        }
        self.compose_actions_done();
    }

    fn compose_actions_done(&mut self) {
        self.pending_render = true;
    }

    /// One key press for the headless driver: same rules as the window loop
    /// for the address bar, menus, fields and page selection.
    fn snapshot_key(&mut self, key: &str, ctrl: bool, shift: bool, alt: bool, w: usize, h: usize) {
        if self.menu_open() {
            match key {
                "ArrowDown" => {
                    if let Some(m) = self.focused_menu_mut() {
                        m.move_focus(1);
                    }
                }
                "ArrowUp" => {
                    if let Some(m) = self.focused_menu_mut() {
                        m.move_focus(-1);
                    }
                }
                "Enter" | " " => {
                    let focused = self
                        .focused_menu_mut()
                        .and_then(|m| m.focus.filter(|&i| m.items.get(i).map(|it| it.enabled && it.kind == menu::ItemKind::Action).unwrap_or(false)).map(|i| m.items[i].id));
                    if let Some(id) = focused {
                        self.run_menu_action(id, w, h);
                    }
                }
                _ => self.close_menus(),
            }
            self.pending_render = true;
            return;
        }
        if key == "Escape" {
            if self.print.is_some() {
                self.close_print();
            } else if self.find.is_some() {
                self.find = None;
            } else if self.editing {
                self.editing = false;
            } else {
                // Escape drops a page selection first, then reaches the page.
                let had_sel = self
                    .active_page_mut()
                    .map(|p| p.has_selection())
                    .unwrap_or(false);
                if had_sel {
                    if let Some(page) = self.active_page_mut() {
                        page.clear_selection();
                    }
                } else {
                    self.forward_key("Escape", "Escape", false, false, false, false);
                }
            }
            self.pending_render = true;
            return;
        }
        if self.print.is_some() {
            self.forward_key(key, key, ctrl, shift, alt, false);
            return;
        }
        if ctrl && !alt {
            match key.to_ascii_lowercase().as_str() {
                "a" => self.edit_shortcut('a'),
                "c" => self.edit_shortcut('c'),
                "x" => self.edit_shortcut('x'),
                "v" => self.paste(),
                s if s == "s" && self.editing => self.edit_shortcut('s'),
                _ => {
                    let l = key.to_ascii_lowercase();
                    let code = format!("Key{}", l.to_ascii_uppercase());
                    self.forward_key(&l, &code, true, false, false, false);
                }
            }
            self.pending_render = true;
            return;
        }
        if key.eq_ignore_ascii_case("Insert") && shift && !ctrl {
            self.paste();
            self.pending_render = true;
            return;
        }
        if key.eq_ignore_ascii_case("Insert") && ctrl && !shift {
            self.edit_shortcut('c');
            self.pending_render = true;
            return;
        }
        if key.chars().count() == 1 && !ctrl && !alt {
            let ch = key.chars().next().unwrap();
            if self.editing {
                self.address.insert(&ch.to_string());
            } else {
                if self.find.is_some() {
                    if let Some(bar) = self.find.as_mut() {
                        bar.query.insert(&ch.to_string());
                    }
                    self.find_refresh();
                } else if let Some(page) = self.active_page_mut() {
                    page.handle_text_input(&key.to_string());
                    if let Some(url) = page.take_navigation() {
                        self.navigate(&url.to_string());
                    }
                }
            }
            self.pending_render = true;
            return;
        }
        if key == "Enter" {
            if self.find.is_some() {
                self.find_step(shift);
            } else if self.editing {
                let value = self.address.text.clone();
                self.navigate(&value);
            } else {
                self.forward_key("Enter", "Enter", ctrl, shift, alt, false);
            }
        } else {
            let code = match key {
                "ArrowLeft" | "ArrowRight" | "ArrowUp" | "ArrowDown" | "Home" | "End" | "PageUp" | "PageDown" | "Tab" => key,
                other => other,
            };
            self.forward_key(key, code, ctrl, shift, alt, false);
        }
        self.pending_render = true;
    }

    pub(crate) fn compose(&mut self, canvas: &mut Canvas, w: usize, h: usize) {
        let mut canvas = canvas;
        // The theme can change from the settings page, so the palette is taken
        // from the settings on every frame; pages restyle for
        // `prefers-color-scheme` here too.
        self.p = Palette::of(browser_settings_dark(&self.browser));
        self.browser.apply_settings();
        canvas.fill(self.p.surface);
        canvas.fill_rect(Rect::new(0.0, 0.0, w as f32, TAB_H), self.p.tabstrip, Rect::new(0.0, 0.0, w as f32, h as f32));
        canvas.fill_rect(Rect::new(0.0, TAB_H, w as f32, TOOL_H), self.p.surface, Rect::new(0.0, 0.0, w as f32, h as f32));
        canvas.fill_rect(Rect::new(0.0, TAB_H + TOOL_H, w as f32, BOOK_H), self.p.surface, Rect::new(0.0, 0.0, w as f32, h as f32));
        canvas.fill_rect(Rect::new(0.0, CHROME_H - 1.0, w as f32, 1.0), self.p.line, Rect::new(0.0, 0.0, w as f32, h as f32));

        self.draw_tabs(&mut canvas, w);
        self.draw_toolbar(&mut canvas, w);
        self.draw_bookmarks(&mut canvas, w, h);

        let mut scroll_state = None;
        let mut highlight = None;
        let zoom = self.zoom_scale();
        let Shell { browser, dev, .. } = self;
        if let Some(page) = browser.active_page_mut() {
            // `paint` returns a cached bitmap until the page, scroll offset or
            // viewport changes, so idle frames only composite instead of
            // laying out and rasterizing the whole document again. The canvas
            // is viewport x dpr = window x zoom, so it fills the window at the
            // zoom's own resolution.
            let viewport_h = page.viewport.h * zoom;
            let content = page.content_size();
            scroll_state = Some((
                Size::new(content.w * zoom, content.h * zoom),
                page.scroll(),
                viewport_h,
            ));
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
                let screen = Rect::new(
                    (r.x - scroll.x) * zoom,
                    CHROME_H + (r.y - scroll.y) * zoom,
                    r.w * zoom,
                    r.h * zoom,
                );
                canvas.fill_rect(screen, highlight_color(part), clip);
            }
        }
        if let Some((content_size, scroll, viewport_h)) = scroll_state {
            self.draw_scrollbar(&mut canvas, content_size, scroll, w, h, viewport_h);
        }

        // Find in page: every match is tinted on the page and the current one
        // is stronger. The tint goes through the same zoom and scroll maths as
        // a click, so a highlight and a hit test agree.
        if let Some(bar) = self.find.as_ref() {
            let clip = Rect::new(0.0, CHROME_H, w as f32, (h as f32 - CHROME_H).max(1.0));
            let zoom = self.zoom_scale();
            let scroll = self
                .browser
                .tabs
                .get(self.browser.active)
                .map(|t| t.page.scroll())
                .unwrap_or_default();
            for (i, m) in bar.matches.iter().enumerate() {
                let color = if i == bar.index {
                    Color::rgba(255, 138, 0, 130)
                } else {
                    Color::rgba(255, 214, 0, 110)
                };
                // Every fragment of the match is tinted, so a match that
                // wraps or crosses an inline element reads as one hit.
                for r in &m.rects {
                    let screen = Rect::new(
                        (r.x - scroll.x) * zoom,
                        CHROME_H + (r.y - scroll.y) * zoom,
                        (r.w * zoom).max(1.0),
                        (r.h * zoom).max(1.0),
                    );
                    canvas.fill_rect(screen, color, clip);
                }
            }
        }
        self.draw_find_bar(&mut canvas, w);
        if self.print.is_some() {
            self.draw_print_dialog(&mut canvas, w, h);
        }

        if self.dev.open {
            let rect = self.dev_panel_rect(w, h);
            let Shell { browser, dev, fonts, .. } = self;
            match browser.active_page_mut() {
                Some(page) => dev.paint(page, &mut canvas, fonts, rect),
                None => canvas.fill_rect(rect, self.p.raised, Rect::new(0.0, 0.0, w as f32, h as f32)),
            }
        }

        if self.browser.is_loading() {
            let full = w as f32;
            let clip = Rect::new(0.0, 0.0, full, h as f32);
            let bar_w = (full * 0.22).max(60.0);
            let x = (full - bar_w) * self.spinner;
            canvas.fill_rect(Rect::new(0.0, CHROME_H - 2.0, full, 2.0), self.p.line, clip);
            canvas.fill_rect(Rect::new(x, CHROME_H - 2.0, bar_w, 2.0), self.p.accent, clip);
        }

        if self.overlay != Overlay::None {
            self.draw_overlay(&mut canvas, w, h);
        }

        // Menus paint last: they float above the page, the overlays and the
        // developer panel. Taking them out of the shell keeps the fonts
        // borrowable while a menu is drawn.
        if let Some(opened) = self.menu.take() {
            self.draw_menu(&mut canvas, &opened, w, h);
            self.menu = Some(opened);
        }
        if let Some(opened) = self.ctx.take() {
            self.draw_menu(&mut canvas, &opened, w, h);
            self.ctx = Some(opened);
        }

        if !self.extension_label.is_empty() && !self.dev.open {
            let label = self.extension_label.clone();
            draw_text(&mut self.fonts, &mut canvas, &label, 12.0, h as f32 - 34.0, 24.0, 11.0, false, self.p.dim, Rect::new(0.0, 0.0, w as f32, h as f32));
        }
        if !self.status.is_empty() && !self.dev.open {
            let status = self.status.clone();
            let bg = Rect::new(12.0, h as f32 - 34.0, (status.chars().count() as f32 * 7.4 + 24.0).min(w as f32 - 24.0), 24.0);
            canvas.fill_round_rect(bg, 8.0, self.p.raised, Rect::new(0.0, 0.0, w as f32, h as f32));
            draw_text(&mut self.fonts, &mut canvas, &status, bg.x + 12.0, bg.y, bg.h, 12.0, false, self.p.fg, Rect::new(0.0, 0.0, w as f32, h as f32));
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
            canvas.fill_round_rect(r, 8.0, if active { self.p.surface } else { self.p.tabstrip }, clip);
            if active {
                canvas.fill_rect(Rect::new(x + 8.0, TAB_H - 2.0, TAB_W - 16.0, 2.0), self.p.accent, clip);
            }
            let title = self.browser.tabs[i].title();
            let title = truncate(&title, 22);
            draw_text(&mut self.fonts, canvas, &title, x + 12.0, r.y, r.h, 12.0, active, if active { self.p.fg } else { self.p.dim }, clip);
            draw_text(&mut self.fonts, canvas, "x", x + TAB_W - 20.0, r.y, r.h, 12.0, false, self.p.dim, clip);
        }
        let plus_x = 8.0 + count as f32 * (TAB_W + 4.0);
        if plus_x < w as f32 - 30.0 {
            draw_text(&mut self.fonts, canvas, "+", plus_x + 8.0, 0.0, TAB_H, 18.0, false, self.p.dim, clip);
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
                if enabled { self.p.fg } else { self.p.line },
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
            if self.dev.open { self.p.accent } else { self.p.dim },
            clip,
        );
        let url_x = 152.0;
        let url_w = (w as f32 - url_x - 116.0).max(80.0);
        let bar = Rect::new(url_x, y + 8.0, url_w, 30.0);
        canvas.fill_round_rect(bar, 9.0, self.p.raised, clip);
        canvas.stroke_round_rect(bar, 9.0, 1.0, if self.editing { self.p.accent } else { self.p.line }, clip);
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
                canvas.fill_rect(Rect::new(xa, bar.y + 6.0, xb - xa, 18.0), self.p.accent_soft, fclip);
            }
            let text = self.address.text.clone();
            draw_text(&mut self.fonts, canvas, &text, x0, bar.y, bar.h, 12.5, false, self.p.fg, fclip);
            canvas.fill_rect(Rect::new((x0 + caret_px).round(), bar.y + 6.0, 1.5, 18.0), self.p.accent, fclip);
        } else {
            let shown = self.address_text();
            let chars = (url_w / 6.5) as usize;
            let shown = tail(&shown, chars.saturating_sub(4));
            draw_text(&mut self.fonts, canvas, &shown, url_x + 12.0, bar.y, bar.h, 12.5, false, self.p.dim, clip);
        }
        let star = if self.browser.is_bookmarked() { "*" } else { "+" };
        let star_color = if self.browser.is_bookmarked() { self.p.accent } else { self.p.dim };
        draw_text(&mut self.fonts, canvas, star, w as f32 - 68.0, y, TOOL_H, 18.0, false, star_color, clip);
        if w >= 560 {
            draw_text(&mut self.fonts, canvas, "H", w as f32 - 104.0, y, TOOL_H, 13.0, true, self.p.dim, clip);
        }
        // The three-dot button: hover and open states, and three round dots.
        let button = self.menu_button(w);
        let hovered = self.pointer.0 >= button.x
            && self.pointer.0 <= button.x + button.w
            && self.pointer.1 >= button.y
            && self.pointer.1 <= button.y + button.h;
        if hovered || self.menu.is_some() || self.menu_focus_ring {
            let fill = if self.menu.is_some() { self.p.accent_soft } else { self.p.raised };
            canvas.fill_round_rect(button, 4.0, fill, clip);
        }
        if self.menu_focus_ring && self.menu.is_none() {
            canvas.stroke_round_rect(button, 4.0, 1.0, self.p.accent, clip);
        }
        for dot in 0..3 {
            canvas.fill_round_rect(
                Rect::new(button.x + 14.0, button.y + 11.0 + dot as f32 * 5.0, 4.0, 4.0),
                2.0,
                self.p.fg,
                clip,
            );
        }
        if !self.status.is_empty() && !self.dev.open {
            let status = self.status.clone();
            draw_text(&mut self.fonts, canvas, &status, w as f32 - 330.0, y, TOOL_H, 11.0, false, self.p.dim, clip);
        }
    }

    fn draw_bookmarks(&mut self, canvas: &mut Canvas, w: usize, h: usize) {
        let y = TAB_H + TOOL_H;
        let clip = Rect::new(0.0, y, w as f32, BOOK_H);
        canvas.fill_rect(Rect::new(0.0, y, w as f32, BOOK_H), self.p.surface, clip);
        let mut x = 10.0;
        let bookmarks: Vec<(String, String)> = self
            .browser
            .bookmarks
            .iter()
            .map(|b| (b.title.clone(), b.url.to_string()))
            .collect();
        if bookmarks.is_empty() {
            draw_text(&mut self.fonts, canvas, "No bookmarks yet — press Ctrl+D to save this page", 12.0, y, BOOK_H, 11.0, false, self.p.dim, clip);
            return;
        }
        for (title, _url) in &bookmarks {
            let label = truncate(title, 20);
            let bw = (label.chars().count() as f32 * 7.1 + 22.0).min(200.0);
            if x + bw > w as f32 - 8.0 {
                break;
            }
            canvas.fill_round_rect(Rect::new(x, y + 4.0, bw, BOOK_H - 8.0), 6.0, self.p.raised, clip);
            draw_text(&mut self.fonts, canvas, &label, x + 10.0, y + 4.0, BOOK_H - 8.0, 11.0, false, self.p.fg, clip);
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
        canvas.fill_round_rect(track, 3.0, self.p.scroll_track, Rect::new(0.0, CHROME_H, w as f32, content_h));
        let frac = content_h / total;
        let thumb_h = (track.h * frac).max(28.0);
        let max_scroll = (total - content_h).max(1.0);
        let pos = (scroll.y / max_scroll).clamp(0.0, 1.0);
        let thumb = Rect::new(track.x, track.y + (track.h - thumb_h) * pos, track.w, thumb_h);
        canvas.fill_round_rect(thumb, 3.0, self.p.scroll_thumb, Rect::new(0.0, CHROME_H, w as f32, content_h));
    }

    fn draw_overlay(&mut self, canvas: &mut Canvas, w: usize, h: usize) {
        let x = w as f32 - OVERLAY_W;
        let clip = Rect::new(x, 0.0, OVERLAY_W, h as f32);
        canvas.fill_rect(Rect::new(x, 0.0, OVERLAY_W, h as f32), self.p.surface, clip);
        canvas.fill_rect(Rect::new(x, 0.0, 1.0, h as f32), self.p.line, clip);
        let title = match self.overlay {
            Overlay::History => "History",
            Overlay::Bookmarks => "Bookmarks",
            Overlay::None => "",
        };
        draw_text(&mut self.fonts, canvas, title, x + 20.0, 0.0, 44.0, 14.0, true, self.p.fg, clip);
        draw_text(&mut self.fonts, canvas, "x", w as f32 - 28.0, 0.0, 44.0, 14.0, false, self.p.dim, clip);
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
                    draw_text(&mut self.fonts, canvas, "No history yet.", x + 20.0, y, 18.0, 12.0, false, self.p.dim, clip);
                }
                for (title, url) in entries {
                    draw_text(&mut self.fonts, canvas, &truncate(&title, 46), x + 20.0, y, 18.0, 12.0, false, self.p.fg, clip);
                    draw_text(&mut self.fonts, canvas, &truncate(&url, 58), x + 20.0, y + 18.0, 16.0, 10.5, false, self.p.dim, clip);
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
                    draw_text(&mut self.fonts, canvas, "No bookmarks. Press Ctrl+D on a page.", x + 20.0, y, 18.0, 12.0, false, self.p.dim, clip);
                }
                for (title, url) in entries {
                    draw_text(&mut self.fonts, canvas, &truncate(&title, 46), x + 20.0, y, 18.0, 12.0, false, self.p.fg, clip);
                    draw_text(&mut self.fonts, canvas, &truncate(&url, 58), x + 20.0, y + 18.0, 16.0, 10.5, false, self.p.dim, clip);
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


/// Turns address-bar text into a URL. Text that is not a URL goes to the
/// search engine the settings name.
fn normalize_url(input: &str, search_engine: &str) -> String {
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
    veyra_engine::settings::search_url(search_engine, input)
}

/// Whether the browser's settings ask for the dark palette. `system` follows
/// the value the desktop reported, and is light when that cannot be read.
fn browser_settings_dark(browser: &Browser) -> bool {
    browser.settings.borrow().prefers_dark()
}

/// Keeps `slot` at 1 (dark), 0 (light) or 2 (cannot read) by asking the
/// desktop every two seconds. minifb has no colour-scheme API, so the shell
/// asks the desktop itself; a thread keeps the window loop from blocking on it.
fn spawn_desktop_scheme_watcher(slot: Arc<AtomicI32>) {
    std::thread::spawn(move || loop {
        let value = match read_desktop_scheme() {
            Some(true) => 1,
            Some(false) => 0,
            None => 2,
        };
        slot.store(value, Ordering::Relaxed);
        std::thread::sleep(Duration::from_millis(2000));
    });
}

/// The desktop's colour scheme, or `None` when this platform gives no answer
/// (a headless machine, no settings daemon, a desktop that has no such key).
fn read_desktop_scheme() -> Option<bool> {
    use std::process::Command;
    if cfg!(target_os = "linux") {
        let out = Command::new("gsettings")
            .args(["get", "org.gnome.desktop.interface", "color-scheme"])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
        if text.contains("dark") {
            return Some(true);
        }
        if text.contains("light") || text.contains("default") {
            return Some(false);
        }
        return None;
    }
    if cfg!(target_os = "macos") {
        // `defaults read` fails when the light appearance is in use.
        let out = Command::new("defaults")
            .args(["read", "-g", "AppleInterfaceStyle"])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
        return Some(!out.status.success() || text.contains("dark"));
    }
    if cfg!(target_os = "windows") {
        let out = Command::new("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
                "/v",
                "AppsUseLightTheme",
            ])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
        if text.contains("0x0") {
            return Some(true);
        }
        if text.contains("0x1") {
            return Some(false);
        }
        return None;
    }
    None
}

#[cfg(test)]
mod ui_tests {
    use super::*;
    use veyra_engine::print::PaperSize;

    fn shell(width: usize, height: usize) -> Shell {
        let browser = Browser::new(Size::new(width as f32, (height as f32 - CHROME_H).max(1.0)));
        Shell::headless(browser)
    }

    fn row_of(shell: &Shell, id: &str) -> Rect {
        let menu = shell.menu.as_ref().expect("a menu is open");
        let index = menu
            .items
            .iter()
            .position(|item| item.id == id)
            .unwrap_or_else(|| panic!("no row {id}"));
        menu.row_rect(index)
    }

    #[test]
    fn the_toolbar_menu_lists_every_chrome_row() {
        let shell = shell(1024, 768);
        let items = shell.main_menu_items();
        let ids: Vec<&str> = items.iter().map(|item| item.id).collect();
        for wanted in [
            "new_tab", "new_window", "new_incognito", "history", "downloads", "bookmarks",
            "zoom", "print", "find", "cut", "copy", "paste", "cast", "save", "share",
            "settings", "help", "about",
        ] {
            assert!(ids.contains(&wanted), "the menu has no {wanted} row");
        }
        let menu = menu::Menu::new(items, Rect::new(980.0, 40.0, 32.0, 30.0), 1024.0, 768.0);
        assert!(menu.missing_reasons().is_empty());
    }

    #[test]
    fn the_page_context_menu_lists_the_page_actions() {
        let shell = shell(1024, 768);
        let items = shell.context_menu_items();
        let ids: Vec<&str> = items.iter().map(|item| item.id).collect();
        for wanted in ["back", "forward", "reload", "save", "copy_link", "inspect", "view_source"] {
            assert!(ids.contains(&wanted), "the context menu has no {wanted} row");
        }
        let menu = menu::Menu::new(items, Rect::new(400.0, 300.0, 0.0, 0.0), 1024.0, 768.0);
        assert!(menu.missing_reasons().is_empty());
        let back = menu.items.iter().find(|item| item.id == "back").unwrap();
        assert!(!back.enabled, "a fresh tab has nowhere to go back to");
        assert!(!back.reason.is_empty());
    }

    #[test]
    fn the_menu_opens_under_the_button_and_closes_again() {
        let mut shell = shell(1024, 768);
        shell.open_main_menu(1024, 768);
        let opened = shell.menu.as_ref().expect("the menu is open");
        assert!(!opened.flipped, "there is room below the button");
        assert_eq!(opened.focused().map(|item| item.id), Some("new_tab"));
        shell.close_menus();
        assert!(!shell.menu_open());
    }

    #[test]
    fn the_menu_flips_when_the_window_is_too_short_for_it_below() {
        let mut shell = shell(900, 320);
        shell.open_main_menu(900, 320);
        let opened = shell.menu.as_ref().expect("the menu is open");
        assert!(opened.flipped);
        assert!(opened.y >= menu::EDGE - 0.01);
        assert!(opened.y + opened.h <= 320.0);
    }

    #[test]
    fn a_click_outside_the_menu_closes_it() {
        let mut shell = shell(1024, 768);
        shell.open_main_menu(1024, 768);
        shell.click(200.0, 400.0, 1024, 768);
        assert!(!shell.menu_open(), "an outside click closes the menu");
    }

    #[test]
    fn a_disabled_row_shows_its_reason_and_clicking_it_does_nothing() {
        let mut shell = shell(1024, 768);
        shell.open_main_menu(1024, 768);
        let row = row_of(&shell, "cast");
        shell.click(row.x + 20.0, row.y + 6.0, 1024, 768);
        let opened = shell.menu.as_ref().expect("the menu stays open on a disabled row");
        assert_eq!(opened.note, "There is no cast target discovery yet.");
    }

    #[test]
    fn the_zoom_row_reports_the_current_value_and_is_enabled() {
        let mut shell = shell(1024, 768);
        shell.set_zoom(125, 1024, 768);
        let items = shell.main_menu_items();
        let zoom = items
            .iter()
            .find(|item| item.kind == menu::ItemKind::Zoom)
            .expect("a zoom row");
        assert!(zoom.enabled, "the zoom row works now");
        assert!(zoom.reason.is_empty());
        assert!(zoom.hint.contains("125%"), "hint is {:?}", zoom.hint);
        assert!(!items.iter().any(|i| i.kind == menu::ItemKind::Zoom && i.hint.contains("not built")));
    }

    #[test]
    fn zoom_shrinks_the_css_viewport_and_grows_the_raster() {
        let mut shell = shell(1024, 768);
        shell.set_zoom(200, 1024, 768);
        assert_eq!(shell.zoom_percent(), 200);
        assert_eq!(shell.zoom_scale(), 2.0);
        let page = shell.browser.active_page_mut().expect("a page");
        assert!((page.viewport.w - 512.0).abs() < 0.5, "CSS width {}", page.viewport.w);
        assert!(page.state.borrow().dpr > 1.99, "raster density follows the zoom");
        shell.set_zoom(67, 1024, 768);
        let page = shell.browser.active_page_mut().expect("a page");
        assert!((page.viewport.w - 1024.0 / 0.67).abs() < 1.0, "CSS width {}", page.viewport.w);
    }

    #[test]
    fn five_hundred_percent_rasters_instead_of_scaling() {
        let mut shell = shell(1024, 768);
        shell.set_zoom(500, 1024, 768);
        let page = shell.browser.active_page_mut().expect("a page");
        assert!((page.viewport.w - 204.8).abs() < 0.5, "CSS width {}", page.viewport.w);
        let state = page.state.borrow();
        assert!((state.dpr - 5.0).abs() < 0.01, "density {}", state.dpr);
        drop(state);
        // The canvas is the window, so the 5x density is real pixels, not an
        // upscale.
        let canvas = page.viewport.w * 5.0;
        assert!((canvas - 1024.0).abs() < 2.0, "canvas width {canvas}");
    }

    #[test]
    fn the_framebuffer_cap_stops_the_density_on_a_huge_window() {
        // 1024x768 at 500% still paints 1024x662: the cap does not bite.
        let css = Size::new(1024.0 / 5.0, 662.0 / 5.0);
        assert!((page_density(1.0, 5.0, css) - 5.0).abs() < 0.01);
        assert!((page_density(2.0, 4.0, Size::new(1024.0 / 4.0, 662.0 / 4.0)) - 8.0).abs() < 0.01);
        // A 3840x2400 CSS page at 2x would paint 36.9 MP, so the density
        // drops and the last stretch is scaled.
        let big = Size::new(3840.0, 2400.0);
        let d = page_density(1.0, 2.0, big);
        assert!(d < 2.0, "density {d}");
        let pixels = (big.w as f64 * d as f64) * (big.h as f64 * d as f64);
        assert!(pixels <= MAX_FRAMEBUFFER_PIXELS + 1.0, "{pixels}");
    }

    #[test]
    fn a_site_keeps_its_own_zoom() {
        let mut shell = shell(1024, 768);
        shell.browser.navigate("https://example.com/a");
        shell.set_zoom(150, 1024, 768);
        assert_eq!(shell.zoom_percent(), 150);
        shell.browser.navigate("https://other.test/");
        assert_eq!(shell.zoom_percent(), 100, "another site starts at the default");
        shell.browser.navigate("https://example.com/b");
        assert_eq!(shell.zoom_percent(), 150, "the first site kept its zoom");
    }

    fn menu_item<'a>(items: &'a [menu::MenuItem], id: &str) -> &'a menu::MenuItem {
        items.iter().find(|i| i.id == id).unwrap_or_else(|| panic!("no {id} row"))
    }

    #[test]
    fn every_wired_menu_row_is_enabled_and_the_rest_say_why() {
        let shell = shell(1024, 768);
        let items = shell.main_menu_items();
        for id in ["downloads", "find", "print", "save", "save_all", "help", "about", "settings"] {
            let row = menu_item(&items, id);
            assert!(row.enabled, "{id} must work");
            assert!(row.reason.is_empty(), "{id} has a reason while enabled");
        }
        // A second window is real: the row is enabled and names its key.
        let new_window = menu_item(&items, "new_window");
        assert!(new_window.enabled, "New window is a working row");
        assert!(new_window.hint.contains("Ctrl+N"), "{}", new_window.hint);
        for id in ["new_incognito", "cast", "share"] {
            let row = menu_item(&items, id);
            assert!(!row.enabled, "{id} is still not built");
            assert!(!row.reason.is_empty());
        }
        let ctx = shell.context_menu_items();
        assert!(menu_item(&ctx, "view_source").enabled);
        assert!(menu_item(&ctx, "save").enabled);
    }

    /// A shell with a small local document of known words open.
    fn shell_with_page(text: &str) -> Shell {
        let dir = std::env::temp_dir().join(format!(
            "veyra-shell-find-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("find.html");
        std::fs::write(
            &path,
            format!("<!doctype html><body style=\"margin:8px;font-size:16px\">{text}</body>"),
        )
        .unwrap();
        let mut shell = shell(1024, 768);
        shell.browser.navigate(&format!("file://{}", path.display()));
        for _ in 0..400 {
            if !shell.browser.is_loading() {
                break;
            }
            shell.browser.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if let Some(page) = shell.browser.active_page_mut() {
            page.run_event_loop_for(100);
        }
        shell
    }

    #[test]
    fn the_find_bar_counts_and_steps_through_the_matches() {
        let mut shell = shell_with_page("cat one<br>two cat<br>three cat four");
        shell.open_find();
        if let Some(bar) = shell.find.as_mut() {
            bar.query = TextEdit::new("cat");
        }
        shell.find_refresh();
        let bar = shell.find.as_ref().expect("bar open");
        assert_eq!(bar.count(), 3, "three matches");
        assert_eq!(bar.index, 0);
        shell.find_step(false);
        assert_eq!(shell.find.as_ref().unwrap().index, 1);
        shell.find_step(true);
        shell.find_step(true);
        assert_eq!(shell.find.as_ref().unwrap().index, 2, "back from the first wraps");
        // A query with no matches says so and does not move.
        if let Some(bar) = shell.find.as_mut() {
            bar.query = TextEdit::new("zebra");
        }
        shell.find_refresh();
        assert_eq!(shell.find.as_ref().unwrap().count(), 0);
        // Closing drops the highlights.
        shell.close_find();
        assert!(shell.find.is_none());
    }

    #[test]
    fn a_highlight_is_hit_tested_through_the_zoom() {
        let mut shell = shell_with_page("cat one<br>two cat<br>three cat four");
        shell.open_find();
        if let Some(bar) = shell.find.as_mut() {
            bar.query = TextEdit::new("cat");
        }
        shell.find_refresh();
        let second = shell.find.as_ref().unwrap().matches[1].bounds();
        for zoom in [1.0f32, 1.5, 0.67] {
            shell.set_zoom((zoom * 100.0) as u32, 1024, 768);
            let scroll = shell
                .browser
                .tabs
                .get(shell.browser.active)
                .map(|t| t.page.scroll())
                .unwrap_or_default();
            let x = (second.x + second.w / 2.0 - scroll.x) * zoom;
            let y = CHROME_H + (second.y + second.h / 2.0 - scroll.y) * zoom;
            assert_eq!(
                shell.find_match_at(x, y),
                Some(1),
                "zoom {zoom}: the middle of the second match is match 1"
            );
            assert_ne!(shell.find_match_at(x, y - 40.0), Some(1), "a point above misses it");
        }
    }

    #[test]
    fn escape_returns_the_focus_ring_to_the_button() {
        let mut shell = shell(1024, 768);
        shell.open_main_menu(1024, 768);
        assert!(shell.menu_focus_ring);
        shell.close_menus();
        assert!(shell.menu_focus_ring, "focus returns to the three-dot button");
        shell.click(300.0, 400.0, 1024, 768);
        assert!(!shell.menu_focus_ring, "a press elsewhere drops the ring");
    }

    /// A shell with a local page open and a throwaway downloads folder, so a
    /// print test never writes into the user's own folder.
    fn shell_for_print(tag: &str) -> (Shell, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "veyra-shell-print-{tag}-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let page = dir.join("p.html");
        std::fs::write(
            &page,
            "<!doctype html><title>Print me</title>\
             <body style=\"margin:8px;font:16px/24px sans-serif\">\
             <h1>Print me</h1><p>One two three four five.</p></body>",
        )
        .unwrap();
        let mut shell = shell(1024, 768);
        shell.browser.downloads = Rc::new(RefCell::new(veyra_engine::Downloads::new(
            dir.join("dl"),
        )));
        shell.browser.navigate(&format!("file://{}", page.display()));
        for _ in 0..400 {
            if !shell.browser.is_loading() {
                break;
            }
            shell.browser.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        if let Some(page) = shell.browser.active_page_mut() {
            page.run_event_loop_for(100);
        }
        let downloads = dir.join("dl");
        (shell, downloads)
    }

    fn pdf_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
        std::fs::read_dir(dir)
            .map(|entries| {
                entries
                    .filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("pdf"))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn ctrl_p_opens_the_print_dialog_with_the_real_page_count() {
        let (mut shell, _downloads) = shell_for_print("open");
        shell.open_print();
        let dialog = shell.print.as_ref().expect("the dialog is open");
        assert_eq!(dialog.paper, Paper::a4());
        assert_eq!(dialog.summary().split(' ').next(), Some("1"), "one page: {}", dialog.summary());
        assert!(dialog.preview.is_some(), "page 1 is previewed");
        assert!(dialog.error.is_none(), "{:?}", dialog.error);
        // Escape closes it again.
        shell.close_print();
        assert!(shell.print.is_none());
    }

    #[test]
    fn the_dialog_keys_change_the_paper_and_the_orientation() {
        let (mut shell, _downloads) = shell_for_print("keys");
        shell.open_print();
        // The paper row starts focused: either arrow switches A4 and Letter.
        assert_eq!(shell.print.as_ref().unwrap().focus, 0);
        shell.print_adjust(1);
        let dialog = shell.print.as_ref().unwrap();
        assert_eq!(dialog.paper.size, PaperSize::Letter);
        assert_eq!(dialog.summary().split(' ').last(), Some("portrait"));
        // Tab moves to the orientation row, which flips in place.
        shell.print_focus(1);
        assert_eq!(shell.print.as_ref().unwrap().focus, 1);
        shell.print_adjust(1);
        let dialog = shell.print.as_ref().unwrap();
        assert!(dialog.paper.landscape, "the orientation row flipped");
        assert_eq!(dialog.summary().split(' ').last(), Some("landscape"));
        assert!(dialog.pages.unwrap() >= 1, "a landscape layout still counts pages");
        // `a` switches the paper back, as the row's arrow does.
        shell.print_next_paper();
        assert_eq!(shell.print.as_ref().unwrap().paper.size, PaperSize::A4);
    }

    #[test]
    fn saving_from_the_dialog_writes_a_pdf_and_a_download_row() {
        let (mut shell, downloads) = shell_for_print("save");
        shell.open_print();
        shell.print_save();
        assert!(shell.print.is_none(), "saving closes the dialog");
        assert!(shell.status.contains("Saved"), "status is {:?}", shell.status);
        let files = pdf_files(&downloads);
        assert_eq!(files.len(), 1, "one PDF in the downloads folder: {files:?}");
        let bytes = std::fs::read(&files[0]).unwrap();
        assert!(bytes.starts_with(b"%PDF-1.4"), "a real PDF file");
        let row = shell
            .browser
            .downloads
            .borrow()
            .entries
            .last()
            .cloned()
            .expect("a downloads row");
        assert!(row.name.contains(".pdf"), "row is {:?}", row.name);
        assert!(row.bytes > 0);
    }

    #[test]
    fn a_pdf_failure_falls_back_to_the_png_sheets() {
        let (mut shell, downloads) = shell_for_print("fallback");
        shell.open_print();
        shell.print_finish(Err("the page refused".into()));
        assert!(shell.print.is_none());
        assert!(shell.status.starts_with("PDF failed"), "status is {:?}", shell.status);
        assert!(shell.status.contains("PNG"), "status is {:?}", shell.status);
        let sheets: Vec<String> = std::fs::read_dir(&downloads)
            .map(|entries| {
                entries
                    .filter_map(|e| e.ok())
                    .map(|e| e.file_name().to_string_lossy().to_string())
                    .filter(|n| n.starts_with("p-print") && n.ends_with(".png"))
                    .collect()
            })
            .unwrap_or_default();
        assert!(!sheets.is_empty(), "the fallback wrote PNG sheets");
    }

    #[test]
    fn the_print_dialog_fits_a_phone_and_a_desktop() {
        for (w, h) in [(1024usize, 768usize), (412, 915)] {
            let mut shell = shell(w, h);
            shell.open_print();
            let rects = shell.print_rects(w, h);
            let panel = rects.panel;
            assert!(panel.x >= 0.0 && panel.y >= 0.0, "{w}x{h}: panel at {panel:?}");
            assert!(
                panel.x + panel.w <= w as f32 && panel.y + panel.h <= h as f32,
                "{w}x{h}: panel {panel:?} spills out"
            );
            for r in [rects.rows[0], rects.rows[1], rects.pages, rects.save, rects.close] {
                assert!(
                    r.x >= panel.x && r.x + r.w <= panel.x + panel.w,
                    "{w}x{h}: {r:?} is outside the panel {panel:?}"
                );
                assert!(
                    r.y >= panel.y && r.y + r.h <= panel.y + panel.h,
                    "{w}x{h}: {r:?} is outside the panel {panel:?}"
                );
            }
            if w < 620 {
                assert!(rects.preview.is_none(), "{w}: a narrow window drops the thumbnail");
            } else {
                assert!(rects.preview.is_some(), "{w}: a wide window shows the thumbnail");
            }
            shell.close_print();
        }
    }

    #[test]
    fn the_palette_follows_the_theme() {
        assert_ne!(Palette::of(false).surface, Palette::of(true).surface);
        assert_ne!(Palette::of(false).tabstrip, Palette::of(true).tabstrip);
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_url;

    #[test]
    fn addresses_keep_their_scheme_and_paths_open_files() {
        let ddg = "duckduckgo";
        assert_eq!(normalize_url("file:///tmp/a.html", ddg), "file:///tmp/a.html");
        assert_eq!(normalize_url("data:text/html,hi", ddg), "data:text/html,hi");
        assert_eq!(normalize_url("HTTPS://Example.com", ddg), "HTTPS://Example.com");
        assert_eq!(normalize_url("/home/me/page.html", ddg), "file:///home/me/page.html");
        assert_eq!(normalize_url("C:\\pages\\a.html", ddg), "file:///C:/pages/a.html");
        assert_eq!(normalize_url("example.com", ddg), "https://example.com");
        assert_eq!(
            normalize_url("rust lang", ddg),
            "https://html.duckduckgo.com/html/?q=rust+lang"
        );
    }

    #[test]
    fn the_chosen_search_engine_builds_the_query_url() {
        assert_eq!(
            normalize_url("rust lang", "google"),
            "https://www.google.com/search?q=rust+lang"
        );
        assert!(normalize_url("a&b", "brave").starts_with("https://search.brave.com/search?q=a%26b"));
    }
}
