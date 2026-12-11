//! The process's set of windows.
//!
//! One process runs one event loop over a list of these. Each window owns its
//! shell, and with it its page, viewport, scroll offset, find bar and keyboard
//! buffer. Everything that must agree between windows — the profile file, the
//! settings (so the zoom stored per site, the theme and the search engine are
//! the same everywhere), the extension runtimes, the downloads list and the
//! history and bookmarks — lives once in the [`crate::Session`] these windows
//! share.
//!
//! Closing a window removes it and folds what it visited into the shared
//! lists; the others keep running. Closing the last one empties the set, and
//! the run loop then quits and writes the profile once.

use std::path::Path;

use veyra_paint::Canvas;

use crate::{Session, Shell};

/// One window in the set: the id the run loop uses to match it with its
/// on-screen window, and the shell that draws into it.
pub(crate) struct Managed {
    pub id: u64,
    pub shell: Shell,
}

pub(crate) struct Windows {
    session: Session,
    windows: Vec<Managed>,
    next_id: u64,
    focused: Option<u64>,
}

impl Windows {
    pub(crate) fn new(session: Session) -> Windows {
        Windows { session, windows: Vec::new(), next_id: 1, focused: None }
    }

    /// Opens a window at `url` (`None` is the start page), laid out at `w` by
    /// `h`, and gives it the focus. Returns its id.
    pub(crate) fn open(&mut self, url: Option<&str>, w: usize, h: usize) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let mut shell = Shell::join(&self.session, url);
        // The dock height is a process-wide preference, not a page fact.
        shell.dev.height = crate::load_dev_height();
        shell.resize(w, h);
        self.windows.push(Managed { id, shell });
        self.focused = Some(id);
        id
    }

    pub(crate) fn len(&self) -> usize {
        self.windows.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.windows.is_empty()
    }

    /// True when the last window has closed: the process should quit then.
    pub(crate) fn quits(&self) -> bool {
        self.windows.is_empty()
    }

    pub(crate) fn ids(&self) -> Vec<u64> {
        self.windows.iter().map(|window| window.id).collect()
    }

    /// The window that has the focus: the one opened or clicked last.
    pub(crate) fn focused(&self) -> Option<u64> {
        self.focused
    }

    /// Moves the focus to `id`, as a click or a keystroke in that window does.
    pub(crate) fn focus(&mut self, id: u64) -> bool {
        if self.windows.iter().any(|window| window.id == id) {
            self.focused = Some(id);
            true
        } else {
            false
        }
    }

    pub(crate) fn get_mut(&mut self, id: u64) -> Option<&mut Shell> {
        self.windows.iter_mut().find(|window| window.id == id).map(|window| &mut window.shell)
    }

    /// Closes one window. What it visited and bookmarked goes into the shared
    /// lists first; the focus moves to the last window left.
    pub(crate) fn close(&mut self, id: u64) -> bool {
        let Some(index) = self.windows.iter().position(|window| window.id == id) else {
            return false;
        };
        let gone = self.windows.remove(index);
        self.session.merge(&gone.shell.browser);
        // The windows that stay see the closed window's visits at once, so the
        // history overlay of either one lists them.
        for window in &mut self.windows {
            window.shell.browser.history = self.session.history.clone();
            window.shell.browser.bookmarks = self.session.bookmarks.clone();
        }
        if self.focused == Some(id) {
            self.focused = self.windows.last().map(|window| window.id);
        }
        true
    }

    /// Writes the profile once for the process, after folding every window's
    /// visits in. A single writer keeps the file from being rewritten once per
    /// window at exit.
    pub(crate) fn save(&mut self) {
        for window in &self.windows {
            self.session.merge(&window.shell.browser);
        }
        if let Some(first) = self.windows.first_mut() {
            self.session.write(&mut first.shell.browser);
        }
    }
}

/// Draws `id`'s frame to `out`. Shared by the headless proof and the tests.
fn frame(windows: &mut Windows, id: u64, w: usize, h: usize, out: &Path) -> Result<(), String> {
    let shell = windows.get_mut(id).ok_or_else(|| format!("there is no window {id}"))?;
    shell.resize(w, h);
    let mut canvas = Canvas::new(w, h);
    shell.compose(&mut canvas, w, h);
    canvas.save_png(out).map_err(|e| format!("cannot write {}: {e}", out.display()))
}

/// Two windows in one process, for `veyra windows`: different pages, a
/// different zoom in one of them, then the first closes while the second stays
/// alive. Frames land in `dir`; the summary is one JSON line.
pub fn proof(
    dir: &Path,
    width: usize,
    height: usize,
    left: &str,
    right: &str,
    zoom_right: u32,
) -> Result<String, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot make {}: {e}", dir.display()))?;
    let mut windows = Windows::new(Session::ephemeral("windows-proof"));
    let a = windows.open(Some(left), width, height);
    let b = windows.open(Some(right), width, height);
    if let Some(shell) = windows.get_mut(b) {
        shell.set_zoom(zoom_right, width, height);
    }
    let (url_a, zoom_a) = {
        let shell = windows.get_mut(a).ok_or("the first window went away")?;
        (shell.url(), shell.zoom())
    };
    let (url_b, zoom_b) = {
        let shell = windows.get_mut(b).ok_or("the second window went away")?;
        (shell.url(), shell.zoom())
    };
    frame(&mut windows, a, width, height, &dir.join("window-a.png"))?;
    frame(&mut windows, b, width, height, &dir.join("window-b.png"))?;
    let open_before = windows.len();
    let closed = windows.close(a);
    let alive = windows.len();
    let quits_after_one = windows.quits();
    frame(&mut windows, b, width, height, &dir.join("window-b-after-a-closed.png"))?;
    let last = windows.close(b);
    let quits_after_last = windows.quits();
    let summary = format!(
        "{{\"width\":{width},\"height\":{height},\"open_{}\":{},\"closed\":{},\"alive\":{},\"quits_after_one\":{},\"zoom_a\":{},\"zoom_b\":{},\"url_a\":{url_a:?},\"url_b\":{url_b:?},\"closed_last\":{},\"quits_after_last\":{}}}",
        "before", open_before, closed, alive, quits_after_one, zoom_a, zoom_b, last, quits_after_last
    );
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Session, TAB_H, TOOL_H};

    fn manager(tag: &str) -> Windows {
        Windows::new(Session::ephemeral(tag))
    }

    #[test]
    fn a_second_window_opens_beside_the_first() {
        let mut windows = manager("open");
        let a = windows.open(None, 1024, 768);
        let b = windows.open(Some("veyra://about"), 1024, 768);
        assert_ne!(a, b, "each window gets its own id");
        assert_eq!(windows.len(), 2);
        assert_eq!(windows.ids(), vec![a, b]);
        assert!(!windows.quits(), "two windows are open");
        assert_eq!(windows.focused(), Some(b), "the new window has the focus");
        assert_eq!(
            windows.get_mut(b).unwrap().url(),
            "veyra://about",
            "the new window opens at the requested page"
        );
        assert_eq!(
            windows.get_mut(a).unwrap().url(),
            "veyra://newtab",
            "the first window keeps the start page"
        );
    }

    #[test]
    fn closing_one_of_two_leaves_the_other_alive() {
        let mut windows = manager("close-one");
        let a = windows.open(None, 1024, 768);
        let b = windows.open(Some("veyra://about"), 1024, 768);
        assert!(windows.close(a), "the first window closes");
        assert_eq!(windows.len(), 1);
        assert!(!windows.quits(), "one window is still open");
        assert_eq!(windows.ids(), vec![b]);
        assert_eq!(windows.get_mut(a).is_none(), true, "the closed window is gone");
        assert_eq!(windows.focused(), Some(b), "the focus moves to the window left");
        assert!(windows.close(a) == false, "closing it twice does nothing");
        assert_eq!(windows.len(), 1);
    }

    #[test]
    fn closing_the_last_window_quits() {
        let mut windows = manager("close-last");
        let a = windows.open(None, 800, 600);
        let b = windows.open(None, 800, 600);
        assert!(windows.close(a));
        assert!(!windows.quits());
        assert!(windows.close(b));
        assert!(windows.quits(), "the last window closing ends the process");
        assert_eq!(windows.len(), 0);
        assert!(windows.is_empty());
        assert_eq!(windows.focused(), None);
    }

    #[test]
    fn each_window_keeps_its_own_page_zoom_find_bar_and_keyboard_buffer() {
        let mut windows = manager("isolation");
        let a = windows.open(Some("veyra://newtab"), 1024, 768);
        let b = windows.open(Some("veyra://about"), 1024, 768);
        {
            let shell = windows.get_mut(a).unwrap();
            shell.set_zoom(150, 1024, 768);
            shell.open_find();
            shell.typed.borrow_mut().push('x');
        }
        let (zoom_a, zoom_b) = (
            windows.get_mut(a).unwrap().zoom(),
            windows.get_mut(b).unwrap().zoom(),
        );
        assert_eq!(zoom_a, 150, "the first window is at 150%");
        assert_eq!(zoom_b, 100, "the second window is still at 100%");
        assert_eq!(windows.get_mut(a).unwrap().find_query().as_deref(), Some(""));
        assert_eq!(windows.get_mut(b).unwrap().find_query(), None, "no find bar there");
        assert_eq!(windows.get_mut(a).unwrap().typed.borrow().len(), 1);
        assert_eq!(windows.get_mut(b).unwrap().typed.borrow().len(), 0, "typed text stays in its own window");
        assert_eq!(windows.get_mut(a).unwrap().url(), "veyra://newtab");
        assert_eq!(windows.get_mut(b).unwrap().url(), "veyra://about");
    }

    #[test]
    fn the_windows_share_one_set_of_settings_extensions_and_downloads() {
        let mut windows = manager("shared");
        let a = windows.open(None, 1024, 768);
        let b = windows.open(None, 800, 600);
        let (sa, sb) = (
            windows.get_mut(a).unwrap().browser.settings.clone(),
            windows.get_mut(b).unwrap().browser.settings.clone(),
        );
        assert!(std::rc::Rc::ptr_eq(&sa, &sb), "one settings handle for both windows");
        let (da, db) = (
            windows.get_mut(a).unwrap().browser.downloads.clone(),
            windows.get_mut(b).unwrap().browser.downloads.clone(),
        );
        assert!(std::rc::Rc::ptr_eq(&da, &db), "one downloads list for both windows");
        let (ea, eb) = (
            windows.get_mut(a).unwrap().browser.extensions.clone(),
            windows.get_mut(b).unwrap().browser.extensions.clone(),
        );
        assert!(std::rc::Rc::ptr_eq(&ea, &eb), "one extension host for both windows");
        // A setting changed in one window is the setting the other reads.
        windows.get_mut(a).unwrap().browser.settings.borrow_mut().search_engine = "DuckDuckGo".into();
        assert_eq!(
            windows.get_mut(b).unwrap().browser.settings.borrow().search_engine,
            "DuckDuckGo"
        );
    }

    #[test]
    fn input_reaches_only_the_window_it_was_given_to() {
        let mut windows = manager("routing");
        let a = windows.open(None, 1024, 768);
        let b = windows.open(None, 1024, 768);
        // A press in the second window's toolbar starts editing there.
        windows.get_mut(b).unwrap().click(600.0, TAB_H + TOOL_H / 2.0, 1024, 768);
        assert!(windows.get_mut(b).unwrap().editing, "the press started editing in its window");
        assert!(!windows.get_mut(a).unwrap().editing, "the other window is untouched");
        // A window request is read once, by the loop that owns the windows.
        windows.get_mut(a).unwrap().request_window(Some("veyra://about".into()));
        let request = windows.get_mut(a).unwrap().take_window_request();
        assert_eq!(request, Some(crate::WindowRequest { url: Some("veyra://about".into()) }));
        assert_eq!(windows.get_mut(a).unwrap().take_window_request(), None, "taken once");
    }

    #[test]
    fn closing_a_window_keeps_what_it_saved() {
        let mut windows = manager("saved");
        let a = windows.open(Some("veyra://about"), 800, 600);
        let b = windows.open(None, 800, 600);
        windows.get_mut(a).unwrap().browser.bookmark_current();
        assert!(windows.close(a));
        // What the closed window saved is in the shared list the window that
        // stays can see, so nothing it collected is lost with it.
        let bookmarks = windows.get_mut(b).unwrap().browser.bookmarks.clone();
        assert!(
            bookmarks.iter().any(|entry| entry.url.to_string().contains("about")),
            "the closed window's bookmark is in the shared list: {:?}",
            bookmarks.iter().map(|e| e.url.to_string()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn the_headless_proof_shows_two_windows_and_survives_one_closing() {
        let dir = std::env::temp_dir().join(format!("veyra-proof-test-{}", std::process::id()));
        let left = "veyra://newtab";
        let right = "veyra://about";
        let summary = proof(&dir, 640, 480, left, right, 150).expect("the proof renders");
        assert!(summary.contains("\"open_before\":2"), "{summary}");
        assert!(summary.contains("\"alive\":1"), "{summary}");
        assert!(summary.contains("\"quits_after_one\":false"), "{summary}");
        assert!(summary.contains("\"zoom_a\":100"), "{summary}");
        assert!(summary.contains("\"zoom_b\":150"), "{summary}");
        assert!(summary.contains("\"quits_after_last\":true"), "{summary}");
        for name in ["window-a.png", "window-b.png", "window-b-after-a-closed.png"] {
            assert!(dir.join(name).is_file(), "{name} was written");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
