//! The toolbar's three-dot menu and the page context menu: the item model, the
//! geometry (including the flip when there is no room below the anchor) and the
//! keyboard walk. The shell draws these rows and runs their actions.
//!
//! A disabled item must carry the reason it cannot work, because the menu shows
//! that reason on hover and under keyboard focus. `missing_reasons` states the
//! rule in one place and the tests hold every menu to it.

use veyra_common::Rect;

pub const MENU_W: f32 = 304.0;
// 19 rows and 5 separators have to fit below the toolbar in a 768px window,
// which is the smallest desktop size the shell supports.
pub const ROW_H: f32 = 30.0;
pub const SEP_H: f32 = 7.0;
pub const PAD: f32 = 6.0;
pub const EDGE: f32 = 8.0;
pub const NOTE_H: f32 = 28.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ItemKind {
    Action,
    Separator,
    /// The zoom row: label, minus, percent, plus, reset.
    Zoom,
}

#[derive(Clone, Debug)]
pub struct MenuItem {
    pub id: &'static str,
    pub label: &'static str,
    /// What the item does, shown in the footer while it is not disabled.
    pub hint: String,
    pub enabled: bool,
    /// Why the item cannot work. Empty only when `enabled` is true.
    pub reason: &'static str,
    pub kind: ItemKind,
    /// Draw a 1px separator above this row.
    pub divider: bool,
}

impl MenuItem {
    pub fn action(id: &'static str, label: &'static str, enabled: bool, reason: &'static str) -> MenuItem {
        MenuItem {
            id,
            label,
            hint: String::new(),
            enabled,
            reason,
            kind: ItemKind::Action,
            divider: false,
        }
    }

    pub fn separator() -> MenuItem {
        MenuItem {
            id: "",
            label: "",
            hint: String::new(),
            enabled: false,
            reason: "",
            kind: ItemKind::Separator,
            divider: false,
        }
    }

    pub fn zoom(percent: u32, enabled: bool, reason: &'static str) -> MenuItem {
        MenuItem {
            id: "zoom",
            label: "Zoom",
            hint: format!("{percent}%"),
            enabled,
            reason,
            kind: ItemKind::Zoom,
            divider: false,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> MenuItem {
        self.hint = hint.into();
        self
    }

    pub fn divided(mut self) -> MenuItem {
        self.divider = true;
        self
    }

    /// A disabled row that says why, or an enabled row.
    pub fn off(id: &'static str, label: &'static str, reason: &'static str) -> MenuItem {
        MenuItem::action(id, label, false, reason)
    }
}

/// An open menu: its items, where it was opened from, where it was placed, and
/// which row the pointer or the keyboard is on.
#[derive(Clone, Debug)]
pub struct Menu {
    pub items: Vec<MenuItem>,
    pub anchor: Rect,
    pub focus: Option<usize>,
    pub hover: Option<usize>,
    /// Footer text: the hovered or focused row's hint, or the reason it is off.
    pub note: String,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub flipped: bool,
    /// A context menu opens with its left edge at the pointer; the toolbar
    /// menu right-aligns with its button.
    pub align_left: bool,
}

impl Menu {
    pub fn new(items: Vec<MenuItem>, anchor: Rect, win_w: f32, win_h: f32) -> Menu {
        let mut menu = Menu {
            items,
            anchor,
            focus: None,
            hover: None,
            note: String::new(),
            x: 0.0,
            y: 0.0,
            w: MENU_W,
            h: 0.0,
            flipped: false,
            align_left: false,
        };
        menu.place(win_w, win_h);
        menu
    }

    /// Height the rows need, including padding, separators and the footer.
    pub fn required_height(&self) -> f32 {
        let mut h = PAD * 2.0;
        for item in &self.items {
            h += match item.kind {
                ItemKind::Separator => SEP_H,
                _ => ROW_H,
            };
            if item.divider {
                h += SEP_H;
            }
        }
        if self.has_note() {
            h += NOTE_H;
        }
        h
    }

    pub fn has_note(&self) -> bool {
        self.items
            .iter()
            .any(|i| !i.hint.is_empty() || !i.reason.is_empty())
    }

    /// Places the menu under its anchor, or above it when there is no room
    /// below, and keeps it inside the window on both axes.
    pub fn place(&mut self, win_w: f32, win_h: f32) {
        let w = MENU_W.min((win_w - EDGE * 2.0).max(160.0));
        let h = self.required_height().min((win_h - EDGE * 2.0).max(80.0));
        self.w = w;
        self.h = h;
        let below = self.anchor.y + self.anchor.h + 4.0;
        let above = self.anchor.y - h - 4.0;
        let room_below = below + h <= win_h - EDGE;
        let (y, flipped) = if room_below {
            (below, false)
        } else if above >= EDGE {
            (above, true)
        } else {
            ((win_h - h - EDGE).max(EDGE), true)
        };
        // Right-align with the anchor, the way the three-dot button does. A
        // context menu puts its left edge at the pointer instead.
        let wanted = if self.align_left {
            self.anchor.x
        } else {
            self.anchor.x + self.anchor.w - w
        };
        let x = wanted.clamp(EDGE, (win_w - w - EDGE).max(EDGE));
        self.x = x;
        self.y = y;
        self.flipped = flipped;
    }

    pub fn rect(&self) -> Rect {
        Rect::new(self.x, self.y, self.w, self.h)
    }

    /// Row rectangle for `index`, in window coordinates.
    pub fn row_rect(&self, index: usize) -> Rect {
        let mut y = self.y + PAD;
        for (i, item) in self.items.iter().enumerate() {
            if item.divider {
                y += SEP_H;
            }
            let h = match item.kind {
                ItemKind::Separator => SEP_H,
                _ => ROW_H,
            };
            if i == index {
                return Rect::new(self.x, y, self.w, h);
            }
            y += h;
        }
        Rect::new(self.x, y, self.w, 0.0)
    }

    pub fn note_rect(&self) -> Rect {
        let h = if self.has_note() { NOTE_H } else { 0.0 };
        Rect::new(self.x, self.y + self.h - PAD - h, self.w, h)
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        let r = self.rect();
        x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h
    }

    /// The selectable item under a point. The zoom row counts as one item.
    pub fn item_at(&self, x: f32, y: f32) -> Option<usize> {
        if !self.contains(x, y) {
            return None;
        }
        self.items.iter().enumerate().find_map(|(i, item)| {
            if item.kind == ItemKind::Separator {
                return None;
            }
            let r = self.row_rect(i);
            (x >= r.x && x <= r.x + r.w && y >= r.y && y < r.y + r.h).then_some(i)
        })
    }

    /// The three zoom buttons (minus, reset, plus) of the zoom row.
    pub fn zoom_buttons(&self) -> Option<[Rect; 3]> {
        let index = self
            .items
            .iter()
            .position(|i| i.kind == ItemKind::Zoom)?;
        let row = self.row_rect(index);
        let size = 22.0;
        let plus = Rect::new(row.x + row.w - 10.0 - size, row.y + (row.h - size) / 2.0, size, size);
        let reset = Rect::new(plus.x - size - 2.0, plus.y, size, size);
        let minus = Rect::new(reset.x - 46.0 - size, plus.y, size, size);
        Some([minus, reset, plus])
    }

    pub fn set_hover(&mut self, x: f32, y: f32) {
        self.hover = self.item_at(x, y);
        self.sync_note();
    }

    pub fn sync_note(&mut self) {
        let index = self.hover.or(self.focus);
        self.note = match index.and_then(|i| self.items.get(i)) {
            Some(item) if item.kind == ItemKind::Separator => String::new(),
            Some(item) if !item.enabled => item.reason.to_string(),
            Some(item) => item.hint.clone(),
            None => String::new(),
        };
    }

    /// Puts the keyboard focus on the first selectable row.
    pub fn focus_first(&mut self) {
        self.focus = (0..self.items.len()).find(|i| self.selectable(*i));
        self.sync_note();
    }

    fn selectable(&self, index: usize) -> bool {
        self.items
            .get(index)
            .map(|i| i.kind != ItemKind::Separator && i.enabled)
            .unwrap_or(false)
    }

    /// Moves the focus by `step` rows, skipping separators and disabled rows,
    /// as Chrome does. It does not wrap.
    pub fn move_focus(&mut self, step: isize) {
        let len = self.items.len() as isize;
        if len == 0 {
            return;
        }
        let mut index = self.focus.map(|i| i as isize).unwrap_or(if step > 0 { -1 } else { len });
        loop {
            index += step;
            if index < 0 || index >= len {
                return;
            }
            if self.selectable(index as usize) {
                self.focus = Some(index as usize);
                self.hover = None;
                self.sync_note();
                return;
            }
        }
    }

    pub fn focused(&self) -> Option<&MenuItem> {
        self.focus.and_then(|i| self.items.get(i))
    }

    /// Ids of rows that break the disabled-with-reason rule.
    pub fn missing_reasons(&self) -> Vec<&'static str> {
        self.items
            .iter()
            .filter(|i| i.kind != ItemKind::Separator)
            .filter(|i| (!i.enabled && i.reason.trim().is_empty()) || (i.enabled && !i.reason.is_empty()))
            .map(|i| i.id)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(anchor: Rect) -> Menu {
        Menu::new(
            vec![
                MenuItem::action("new_tab", "New tab", true, ""),
                MenuItem::action("new_window", "New window", false, "One window only."),
                MenuItem::separator(),
                MenuItem::off("downloads", "Downloads", "No download manager."),
                MenuItem::zoom(100, false, "Page zoom is not built yet."),
            ],
            anchor,
            1024.0,
            768.0,
        )
    }

    #[test]
    fn the_menu_opens_below_the_button_when_there_is_room() {
        let menu = sample(Rect::new(960.0, 40.0, 32.0, 30.0));
        assert!(!menu.flipped);
        assert!(menu.y >= 40.0 + 30.0);
        assert!(menu.y + menu.h <= 768.0);
    }

    #[test]
    fn the_menu_flips_above_the_button_when_the_bottom_is_too_close() {
        let menu = sample(Rect::new(960.0, 700.0, 32.0, 30.0));
        assert!(menu.flipped);
        assert!(menu.y + menu.h <= 700.0);
        assert!(menu.y >= EDGE);
    }

    #[test]
    fn the_menu_stays_inside_the_window_at_the_right_edge() {
        let menu = sample(Rect::new(1000.0, 40.0, 24.0, 30.0));
        assert!(menu.x >= EDGE);
        assert!(menu.x + menu.w <= 1024.0 - EDGE + 0.01);
    }

    #[test]
    fn a_point_selects_the_row_under_it() {
        let menu = sample(Rect::new(960.0, 40.0, 32.0, 30.0));
        let first = menu.row_rect(0);
        assert_eq!(menu.item_at(first.x + 20.0, first.y + 4.0), Some(0));
        let downloads = menu.row_rect(4);
        assert_eq!(menu.item_at(downloads.x + 20.0, downloads.y + 4.0), Some(4));
        assert_eq!(menu.item_at(menu.x - 30.0, menu.y), None);
    }

    #[test]
    fn keyboard_focus_skips_separators_and_disabled_rows() {
        let mut menu = sample(Rect::new(960.0, 40.0, 32.0, 30.0));
        menu.focus_first();
        assert_eq!(menu.focused().map(|i| i.id), Some("new_tab"));
        menu.move_focus(1);
        // new_window, the separator and downloads are not reachable, and the
        // zoom row is disabled too, so the focus stays on the last item.
        assert_eq!(menu.focused().map(|i| i.id), Some("new_tab"));
        menu.move_focus(-1);
        assert_eq!(menu.focused().map(|i| i.id), Some("new_tab"));
    }

    #[test]
    fn a_disabled_row_always_carries_its_reason() {
        let menu = sample(Rect::new(960.0, 40.0, 32.0, 30.0));
        assert!(menu.missing_reasons().is_empty());
        let mut broken = sample(Rect::new(960.0, 40.0, 32.0, 30.0));
        broken.items[1].reason = "";
        assert_eq!(broken.missing_reasons(), vec!["new_window"]);
    }

    #[test]
    fn hovering_a_disabled_row_shows_its_reason() {
        let mut menu = sample(Rect::new(960.0, 40.0, 32.0, 30.0));
        let row = menu.row_rect(1);
        menu.set_hover(row.x + 10.0, row.y + 6.0);
        assert_eq!(menu.note, "One window only.");
        let row = menu.row_rect(0);
        menu.set_hover(row.x + 10.0, row.y + 6.0);
        assert_eq!(menu.note, "");
    }

    #[test]
    fn a_context_menu_opens_with_its_left_edge_at_the_pointer() {
        let mut menu = sample(Rect::new(300.0, 400.0, 0.0, 0.0));
        menu.align_left = true;
        menu.place(1024.0, 768.0);
        assert!((menu.x - 300.0).abs() < 0.01);
        assert!(menu.y >= 400.0);
    }

    #[test]
    fn the_zoom_row_has_three_buttons_in_order() {
        let menu = sample(Rect::new(960.0, 40.0, 32.0, 30.0));
        let [minus, reset, plus] = menu.zoom_buttons().expect("zoom row");
        assert!(minus.x < reset.x && reset.x < plus.x);
        assert!((minus.w - plus.w).abs() < 0.01);
    }
}
