//! The element inspector: live DOM tree, hover picker, box model, computed
//! styles, matched cascade and a console with `$0`.
//!
//! This module owns both the data the panels show and their painting, so the
//! desktop shell and the Android sheet cannot drift apart. Selection is a
//! `NodeId` from the live `Document`; there is no parallel tree. The console
//! evaluates in a fresh isolated interpreter with the DOM bindings, not in the
//! page's JavaScript heap, so `$0` exists there and no eval entry point is
//! added to the page's global object.

use std::collections::HashSet;

use veyra_common::{Color, Rect};
use veyra_css::{ComputedStyle, Origin};
use veyra_dom::{Document, NodeId, NodeType};
use veyra_js::{Interp, NullHost, Value};
use veyra_layout::FontSpec;
use veyra_paint::{Canvas, FontSystem};

use crate::bindings;
use crate::page::Page;

const PANEL_BG: Color = Color::rgb(24, 26, 31);
const PANEL_BG2: Color = Color::rgb(31, 34, 41);
const PANEL_LINE: Color = Color::rgb(52, 57, 68);
const PANEL_FG: Color = Color::rgb(224, 229, 238);
const PANEL_DIM: Color = Color::rgb(148, 158, 176);
const PANEL_ACCENT: Color = Color::rgb(110, 231, 183);
const PANEL_SELECT: Color = Color::rgb(36, 66, 82);
const PANEL_ERROR: Color = Color::rgb(248, 113, 113);
const HEADER_H: f32 = 30.0;
const ROW_H: f32 = 19.0;
const FONT: f32 = 11.5;

/// Properties shown in the computed-style list. They are read from the
/// cascade's computed style, not from declarations.
pub const DEV_PROPERTIES: &[&str] = &[
    "display",
    "position",
    "width",
    "height",
    "margin",
    "padding",
    "border",
    "box-sizing",
    "color",
    "background-color",
    "font-family",
    "font-size",
    "font-weight",
    "line-height",
    "text-align",
    "overflow",
    "z-index",
    "opacity",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevTab {
    Dom,
    Styles,
    Console,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevRowKind {
    Element,
    Text,
    Comment,
    Document,
}

#[derive(Debug, Clone)]
pub struct DevRow {
    pub id: NodeId,
    pub depth: usize,
    pub label: String,
    pub kind: DevRowKind,
    pub has_children: bool,
    pub expanded: bool,
}

#[derive(Debug, Clone, Default)]
pub struct DevBoxModel {
    pub content: Rect,
    pub padding: Rect,
    pub border: Rect,
    pub margin: Rect,
    pub padding_widths: [f32; 4],
    pub border_widths: [f32; 4],
    pub margin_widths: [f32; 4],
}

#[derive(Debug, Clone)]
pub struct DevSelection {
    pub node: NodeId,
    pub label: String,
    pub box_model: Option<DevBoxModel>,
    pub styles: Vec<(String, String)>,
    pub matched: Vec<veyra_css::CascadedDeclaration>,
}

#[derive(Debug, Clone)]
pub struct DevConsoleEntry {
    pub input: String,
    pub output: String,
    pub error: bool,
}

#[derive(Debug, Clone)]
pub struct DevEval {
    pub ok: bool,
    pub kind: String,
    pub text: String,
}

#[derive(Debug, Clone, Copy)]
struct RowHit {
    y: f32,
    h: f32,
    id: NodeId,
    chevron: bool,
    chevron_x: f32,
}

#[derive(Debug, Clone, Copy)]
struct TabHit {
    rect: Rect,
    tab: DevTab,
}

/// Panel state shared by the desktop shell and the Android sheet.
pub struct DevPanel {
    pub open: bool,
    pub tab: DevTab,
    pub picker: bool,
    pub selected: Option<NodeId>,
    pub hover: Option<NodeId>,
    pub expanded: HashSet<NodeId>,
    pub tree_scroll: usize,
    pub style_scroll: usize,
    pub console_scroll: usize,
    pub console_input: String,
    pub console_focus: bool,
    pub log: Vec<DevConsoleEntry>,
    pub message: String,
    pub height: f32,
    row_hits: Vec<RowHit>,
    tab_hits: Vec<TabHit>,
    close_hit: Rect,
    pick_hit: Rect,
    input_hit: Rect,
    body: Rect,
}

impl Default for DevPanel {
    fn default() -> Self {
        DevPanel::new()
    }
}

impl DevPanel {
    pub fn new() -> DevPanel {
        DevPanel {
            open: false,
            tab: DevTab::Dom,
            picker: false,
            selected: None,
            hover: None,
            expanded: HashSet::new(),
            tree_scroll: 0,
            style_scroll: 0,
            console_scroll: 0,
            console_input: String::new(),
            console_focus: false,
            log: Vec::new(),
            message: String::new(),
            height: 260.0,
            row_hits: Vec::new(),
            tab_hits: Vec::new(),
            close_hit: Rect::ZERO,
            pick_hit: Rect::ZERO,
            input_hit: Rect::ZERO,
            body: Rect::ZERO,
        }
    }

    /// Opening expands the root and body so the tree starts usable, and turns
    /// the picker on so the first page click selects an element.
    pub fn set_open(&mut self, page: &Page, open: bool) {
        self.open = open;
        self.picker = open;
        self.console_focus = false;
        if open {
            let s = page.state.borrow();
            if let Some(html) = s.doc.document_element() {
                self.expanded.insert(html);
                if let Some(body) = s.doc.body {
                    self.expanded.insert(body);
                }
            }
        }
    }

    pub fn rows(&self, page: &Page) -> Vec<DevRow> {
        let s = page.state.borrow();
        let Some(root) = s.doc.document_element() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        fn walk(
            doc: &Document,
            node: NodeId,
            depth: usize,
            expanded: &HashSet<NodeId>,
            selected: Option<NodeId>,
            out: &mut Vec<DevRow>,
        ) {
            if out.len() >= 4000 {
                return;
            }
            let Some(n) = doc.node(node) else { return };
            // Whitespace between elements is a real text node, but devtools
            // hides it; showing dozens of `""` rows buries the elements.
            if matches!(n.node_type, NodeType::Text(_)) && n.node_value().unwrap_or("").trim().is_empty() {
                return;
            }
            let kind = match n.node_type {
                NodeType::Element(_) => DevRowKind::Element,
                NodeType::Text(_) => DevRowKind::Text,
                NodeType::Comment(_) => DevRowKind::Comment,
                _ => DevRowKind::Document,
            };
            let label = match kind {
                DevRowKind::Element => element_label(doc, node),
                DevRowKind::Text => {
                    let text = n.node_value().unwrap_or("").trim();
                    format!("\"{}\"", truncate(text, 60))
                }
                DevRowKind::Comment => format!("<!--{}-->", truncate(n.node_value().unwrap_or(""), 40)),
                DevRowKind::Document => "#document".into(),
            };
            let has_children = !n.children.is_empty();
            let is_open = expanded.contains(&node);
            out.push(DevRow {
                id: node,
                depth,
                label,
                kind,
                has_children,
                expanded: is_open,
            });
            if has_children && expanded.contains(&node) {
                for child in n.children.clone() {
                    walk(doc, child, depth + 1, expanded, selected, out);
                }
            }
        }
        walk(&s.doc, root, 0, &self.expanded, self.selected, &mut out);
        out
    }

    /// The element under a page-space point, as the picker sees it.
    pub fn hover_at(&mut self, page: &mut Page, x: f32, y: f32) {
        self.hover = page.devtools_pick(x, y);
    }

    /// A picker click: select the element and make sure its ancestors are
    /// expanded. The picker stays on, as in devtools, until it is toggled.
    pub fn pick(&mut self, page: &mut Page, x: f32, y: f32) {
        if let Some(node) = page.devtools_pick(x, y) {
            self.select(page, node);
        }
    }

    pub fn select(&mut self, page: &Page, node: NodeId) {
        self.selected = Some(node);
        let s = page.state.borrow();
        let mut cur = s.doc.parent(node);
        while let Some(n) = cur {
            self.expanded.insert(n);
            cur = s.doc.parent(n);
        }
        self.style_scroll = 0;
    }

    pub fn selection(&self, page: &mut Page) -> Option<DevSelection> {
        let node = self.selected?;
        let s = page.state.borrow();
        if s.doc.node(node).is_none() {
            return None;
        }
        drop(s);
        page.devtools_selection(node)
    }

    pub fn submit_console(&mut self, page: &mut Page) {
        let input = self.console_input.trim().to_string();
        if input.is_empty() {
            return;
        }
        let result = page.devtools_eval(&input, self.selected);
        self.console_input.clear();
        self.log.push(DevConsoleEntry {
            input,
            output: result.text,
            error: !result.ok,
        });
        if self.log.len() > 60 {
            self.log.remove(0);
        }
        self.console_scroll = self.log.len();
        self.console_focus = true;
    }

    /// Wheel over the panel scrolls the active tab's body.
    pub fn wheel(&mut self, page: &Page, dy: f32) {
        let delta = (dy / ROW_H).round() as isize;
        match self.tab {
            DevTab::Dom => {
                let rows = self.rows(page).len();
                let shift = (-delta).max(-(rows as isize));
                self.tree_scroll = (self.tree_scroll as isize + shift).max(0) as usize;
            }
            DevTab::Styles => {
                self.style_scroll = (self.style_scroll as isize - delta).max(0) as usize;
            }
            DevTab::Console => {
                self.console_scroll = (self.console_scroll as isize - delta).max(0) as usize;
            }
        }
    }

    /// Handle a click in panel coordinates (0,0 is the panel's top-left).
    /// Returns true when the click was consumed.
    pub fn click(&mut self, page: &mut Page, x: f32, y: f32) -> bool {
        if self.close_hit.contains(veyra_common::Point::new(x, y)) {
            self.open = false;
            return true;
        }
        if self.pick_hit.contains(veyra_common::Point::new(x, y)) {
            self.picker = !self.picker;
            return true;
        }
        for hit in self.tab_hits.clone() {
            if hit.rect.contains(veyra_common::Point::new(x, y)) {
                self.tab = hit.tab;
                self.console_focus = hit.tab == DevTab::Console;
                return true;
            }
        }
        if self.tab == DevTab::Dom {
            for hit in self.row_hits.clone() {
                if y >= hit.y && y < hit.y + hit.h {
                    if hit.chevron && x >= hit.chevron_x - 4.0 && x <= hit.chevron_x + 10.0 {
                        if self.expanded.contains(&hit.id) {
                            self.expanded.remove(&hit.id);
                        } else {
                            self.expanded.insert(hit.id);
                        }
                    }
                    self.select(page, hit.id);
                    self.picker = false;
                    self.console_focus = false;
                    return true;
                }
            }
        }
        if self.tab == DevTab::Console
            && self.input_hit.contains(veyra_common::Point::new(x, y))
        {
            self.console_focus = true;
            self.picker = false;
            return true;
        }
        false
    }

    /// True when a key belongs to the console rather than the page.
    pub fn console_key(&mut self, page: &mut Page, key: &str, text: Option<char>) -> bool {
        if !self.console_focus {
            return false;
        }
        match key {
            "Enter" => {
                self.submit_console(page);
                true
            }
            "Backspace" => {
                self.console_input.pop();
                true
            }
            "Escape" => {
                self.console_focus = false;
                true
            }
            _ => {
                if let Some(c) = text {
                    if !c.is_control() {
                        self.console_input.push(c);
                    }
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Paint the panel inside `rect`. Rows and tabs paint their own hit boxes.
    pub fn paint(
        &mut self,
        page: &mut Page,
        canvas: &mut Canvas,
        fonts: &FontSystem,
        rect: Rect,
    ) {
        self.row_hits.clear();
        self.tab_hits.clear();
        self.body = Rect::new(rect.x, rect.y + HEADER_H, rect.w, (rect.h - HEADER_H).max(1.0));
        let clip = rect;
        canvas.fill_rect(rect, PANEL_BG, clip);
        canvas.fill_rect(Rect::new(rect.x, rect.y, rect.w, 1.0), PANEL_LINE, clip);
        // Header: tabs on the left, picker and close on the right.
        canvas.fill_rect(Rect::new(rect.x, rect.y, rect.w, HEADER_H), PANEL_BG2, clip);
        let mut x = rect.x + 12.0;
        for (tab, name) in [(DevTab::Dom, "Elements"), (DevTab::Styles, "Styles"), (DevTab::Console, "Console")] {
            let w = text_width(fonts, name, FONT, true) + 20.0;
            let tr = Rect::new(x, rect.y, w, HEADER_H);
            draw_text(fonts, canvas, name, x + 10.0, rect.y, HEADER_H, FONT, true, if self.tab == tab { PANEL_FG } else { PANEL_DIM }, clip);
            if self.tab == tab {
                canvas.fill_rect(Rect::new(x + 8.0, rect.y + HEADER_H - 2.0, w - 16.0, 2.0), PANEL_ACCENT, clip);
            }
            self.tab_hits.push(TabHit { rect: tr, tab });
            x += w;
        }
        let pick_label = if self.picker { "Picking" } else { "Pick" };
        let pw = text_width(fonts, pick_label, FONT, false) + 16.0;
        self.pick_hit = Rect::new(rect.right() - pw - 34.0, rect.y + 4.0, pw, HEADER_H - 8.0);
        canvas.fill_round_rect(self.pick_hit, 4.0, if self.picker { PANEL_SELECT } else { PANEL_BG }, clip);
        draw_text(fonts, canvas, pick_label, self.pick_hit.x + 8.0, self.pick_hit.y, self.pick_hit.h, FONT, false, if self.picker { PANEL_ACCENT } else { PANEL_DIM }, clip);
        self.close_hit = Rect::new(rect.right() - 28.0, rect.y + 4.0, 22.0, HEADER_H - 8.0);
        draw_text(fonts, canvas, "x", self.close_hit.x + 7.0, self.close_hit.y, self.close_hit.h, FONT, false, PANEL_DIM, clip);

        let body = self.body;
        match self.tab {
            DevTab::Dom => self.paint_dom(page, canvas, fonts, body),
            DevTab::Styles => self.paint_styles(page, canvas, fonts, body),
            DevTab::Console => self.paint_console(page, canvas, fonts, body),
        }
    }

    fn paint_dom(&mut self, page: &Page, canvas: &mut Canvas, fonts: &FontSystem, body: Rect) {
        let rows = self.rows(page);
        let visible = (body.h / ROW_H).floor().max(1.0) as usize;
        let max_scroll = rows.len().saturating_sub(visible);
        self.tree_scroll = self.tree_scroll.min(max_scroll);
        let clip = body;
        for (i, row) in rows.iter().enumerate().skip(self.tree_scroll).take(visible) {
            let y = body.y + (i - self.tree_scroll) as f32 * ROW_H;
            let selected = self.selected == Some(row.id);
            if selected {
                canvas.fill_rect(Rect::new(body.x, y, body.w, ROW_H), PANEL_SELECT, clip);
            }
            let indent = body.x + 8.0 + row.depth as f32 * 12.0;
            if row.has_children {
                draw_text(fonts, canvas, if row.expanded { "v" } else { ">" }, indent, y, ROW_H, FONT, false, PANEL_DIM, clip);
            }
            let label_x = indent + 12.0;
            let color = match row.kind {
                DevRowKind::Element => PANEL_FG,
                DevRowKind::Text => Color::rgb(190, 180, 140),
                DevRowKind::Comment => PANEL_DIM,
                DevRowKind::Document => PANEL_DIM,
            };
            draw_text(fonts, canvas, &truncate(&row.label, ((body.right() - label_x) / 6.1).max(4.0) as usize), label_x, y, ROW_H, FONT, false, color, clip);
            self.row_hits.push(RowHit {
                y,
                h: ROW_H,
                id: row.id,
                chevron: row.has_children,
                chevron_x: indent,
            });
        }
        if rows.is_empty() {
            draw_text(fonts, canvas, "No document loaded.", body.x + 12.0, body.y + 8.0, ROW_H, FONT, false, PANEL_DIM, clip);
        }
    }

    fn paint_styles(&mut self, page: &mut Page, canvas: &mut Canvas, fonts: &FontSystem, body: Rect) {
        let clip = body;
        let mut y = body.y + 4.0;
        let Some(sel) = self.selection(page) else {
            draw_text(fonts, canvas, "Select an element with the picker or the Elements tree.", body.x + 12.0, y, ROW_H, FONT, false, PANEL_DIM, clip);
            return;
        };
        let scroll = self.style_scroll as f32 * ROW_H;
        y -= scroll;
        let mut line = |canvas: &mut Canvas, text: &str, color: Color, bold: bool, y: &mut f32| {
            if *y + ROW_H >= body.y && *y <= body.bottom() {
                draw_text(fonts, canvas, &truncate(text, ((body.w - 24.0) / 5.9).max(8.0) as usize), body.x + 12.0, *y, ROW_H, FONT, bold, color, clip);
            }
            *y += ROW_H;
        };
        line(canvas, &sel.label, PANEL_ACCENT, true, &mut y);
        if let Some(b) = &sel.box_model {
            line(canvas, "Box model (px)", PANEL_DIM, true, &mut y);
            line(canvas, &format!("content   {:.1} x {:.1}", b.content.w, b.content.h), PANEL_FG, false, &mut y);
            line(canvas, &format!("padding   {:.1} {:.1} {:.1} {:.1}", b.padding_widths[0], b.padding_widths[1], b.padding_widths[2], b.padding_widths[3]), PANEL_FG, false, &mut y);
            line(canvas, &format!("border    {:.1} {:.1} {:.1} {:.1}", b.border_widths[0], b.border_widths[1], b.border_widths[2], b.border_widths[3]), PANEL_FG, false, &mut y);
            line(canvas, &format!("margin    {:.1} {:.1} {:.1} {:.1}", b.margin_widths[0], b.margin_widths[1], b.margin_widths[2], b.margin_widths[3]), PANEL_FG, false, &mut y);
            line(canvas, &format!("border-box {:.1} x {:.1} at {:.1}, {:.1}", b.border.w, b.border.h, b.border.x, b.border.y), PANEL_FG, false, &mut y);
        }
        line(canvas, "Computed", PANEL_DIM, true, &mut y);
        for (name, value) in &sel.styles {
            line(canvas, &format!("{name}: {value}"), PANEL_FG, false, &mut y);
        }
        line(canvas, "Matched cascade (winner per property)", PANEL_DIM, true, &mut y);
        for m in &sel.matched {
            let origin = match m.origin {
                Origin::UserAgent => "UA",
                Origin::User => "user",
                Origin::Author => "author",
            };
            line(
                canvas,
                &format!(
                    "{} {{ {}: {}{} }} [{}]",
                    m.selector,
                    m.property,
                    m.value,
                    if m.important { " !important" } else { "" },
                    origin
                ),
                PANEL_FG,
                false,
                &mut y,
            );
        }
    }

    fn paint_console(&mut self, page: &mut Page, canvas: &mut Canvas, fonts: &FontSystem, body: Rect) {
        let clip = body;
        let input_h = 30.0;
        let log_h = (body.h - input_h).max(1.0);
        let line_h = 16.0;
        let visible = (log_h / line_h).floor().max(1.0) as usize;
        let total: usize = self.log.iter().map(|e| 1 + e.output.lines().count().max(1)).sum();
        let max_scroll = total.saturating_sub(visible);
        self.console_scroll = self.console_scroll.min(max_scroll);
        let mut lines: Vec<(String, Color)> = Vec::new();
        for e in &self.log {
            lines.push((format!("> {}", e.input), PANEL_ACCENT));
            for l in e.output.lines() {
                lines.push((format!("  {l}"), if e.error { PANEL_ERROR } else { PANEL_FG }));
            }
        }
        let start = lines.len().saturating_sub(visible).min(self.console_scroll);
        for (i, (text, color)) in lines.iter().skip(start).take(visible).enumerate() {
            draw_text(fonts, canvas, &truncate(text, ((body.w - 24.0) / 5.9).max(8.0) as usize), body.x + 12.0, body.y + i as f32 * line_h, line_h, FONT, false, *color, clip);
        }
        if lines.is_empty() {
            draw_text(fonts, canvas, "Evaluate in an isolated devtools world. $0 is the selected element.", body.x + 12.0, body.y + 4.0, line_h, FONT, false, PANEL_DIM, clip);
        }
        let iy = body.bottom() - input_h;
        canvas.fill_rect(Rect::new(body.x, iy, body.w, input_h), PANEL_BG2, clip);
        self.input_hit = Rect::new(body.x + 8.0, iy + 3.0, body.w - 16.0, input_h - 6.0);
        canvas.stroke_round_rect(self.input_hit, 4.0, 1.0, if self.console_focus { PANEL_ACCENT } else { PANEL_LINE }, clip);
        let text = if self.console_input.is_empty() {
            if self.console_focus { "$0".to_string() } else { "> click to type an expression".to_string() }
        } else {
            format!("> {}", self.console_input)
        };
        draw_text(fonts, canvas, &truncate(&text, ((body.w - 36.0) / 5.9).max(8.0) as usize), self.input_hit.x + 8.0, self.input_hit.y, self.input_hit.h, FONT, false, if self.console_focus || !self.console_input.is_empty() { PANEL_FG } else { PANEL_DIM }, clip);
        let _ = page;
    }
}

impl Page {
    /// The element under a page-space point (scroll added), climbing from the
    /// hit layout box to its nearest element ancestor.
    pub fn devtools_pick(&mut self, x: f32, y: f32) -> Option<NodeId> {
        self.ensure_layout();
        let scroll = self.state.borrow().scroll;
        let point = veyra_common::Point::new(x + scroll.x, y + scroll.y);
        let hit = self.layout.as_ref()?.hit_test(point)?;
        let s = self.state.borrow();
        let mut n = hit;
        while !s.doc.is_element(n) && n != s.doc.root {
            n = s.doc.parent(n)?;
        }
        if s.doc.is_element(n) { Some(n) } else { None }
    }

    /// Page-space border box of a node, for the hover highlight.
    pub fn devtools_box(&mut self, node: NodeId) -> Option<Rect> {
        self.ensure_layout();
        let s = self.state.borrow();
        if let Some(metrics) = s.layout_metrics().get(&node) {
            return Some(metrics.border_box);
        }
        s.layout_boxes().get(&node).copied()
    }

    /// Box model plus computed values and the winning declaration per property.
    pub fn devtools_selection(&mut self, node: NodeId) -> Option<DevSelection> {
        self.ensure_layout();
        let s = self.state.borrow();
        let mut el = node;
        while !s.doc.is_element(el) {
            el = s.doc.parent(el)?;
        }
        let label = element_label(&s.doc, el);
        let style = s.styles.style(el).clone();
        let box_model = box_model_of(&s, el);
        drop(s);
        let styles = computed_style_lines(&style, box_model.as_ref());
        let s = self.state.borrow();
        let matched = s.styles.winning_declarations(&s.doc, el, DEV_PROPERTIES);
        drop(s);
        Some(DevSelection { node: el, label, box_model, styles, matched })
    }

    /// Border box model only, for the picker overlay.
    pub fn devtools_box_model(&mut self, node: NodeId) -> Option<DevBoxModel> {
        self.ensure_layout();
        let s = self.state.borrow();
        box_model_of(&s, node)
    }

    /// Evaluate an expression in a fresh isolated devtools interpreter with
    /// the DOM bindings installed and `$0` bound to the selected node. The
    /// page's own global object is untouched.
    pub fn devtools_eval(&mut self, source: &str, selected: Option<NodeId>) -> DevEval {
        let mut js = Interp::new(Box::new(NullHost::default()));
        {
            let _registry = js.enter_registry();
            bindings::install(&mut js, self.state.clone());
        }
        let selected_value = match selected {
            Some(node) => bindings::wrap(&mut js, &self.state, node),
            None => Value::Null,
        };
        js.set_global("$0", selected_value);
        js.note_source("<devtools>", source);
        js.current_source = Some("<devtools>".into());
        match js.eval_script(source) {
            Ok(value) => {
                let _ = js.run_microtasks();
                let kind = value.type_of().to_string();
                let text = format_value(&mut js, &value);
                DevEval { ok: true, kind, text }
            }
            Err(e) => DevEval {
                ok: false,
                kind: "error".into(),
                text: format!("{e}"),
            },
        }
    }
}

fn box_model_of(s: &crate::state::DomState, node: NodeId) -> Option<DevBoxModel> {
    let mut el = node;
    while !s.doc.is_element(el) {
        el = s.doc.parent(el)?;
    }
    let style = s.styles.style(el);
    let border_box = s
        .layout_metrics()
        .get(&el)
        .map(|m| m.border_box)
        .or_else(|| s.layout_boxes().get(&el).copied())?;
    let parent_w = s
        .doc
        .parent(el)
        .and_then(|p| s.layout_boxes().get(&p))
        .map(|r| r.w)
        .unwrap_or(border_box.w);
    let border = style.border_edges_width();
    let pad = style.padding;
    let pad_widths = [
        pad.top.resolve_or(parent_w, 0.0),
        pad.right.resolve_or(parent_w, 0.0),
        pad.bottom.resolve_or(parent_w, 0.0),
        pad.left.resolve_or(parent_w, 0.0),
    ];
    let margin = style.margin;
    let margin_widths = [
        margin.top.resolve_or(parent_w, 0.0),
        margin.right.resolve_or(parent_w, 0.0),
        margin.bottom.resolve_or(parent_w, 0.0),
        margin.left.resolve_or(parent_w, 0.0),
    ];
    let border_rect = border_box;
    let padding_rect = Rect::new(
        border_box.x + border.left,
        border_box.y + border.top,
        (border_box.w - border.left - border.right).max(0.0),
        (border_box.h - border.top - border.bottom).max(0.0),
    );
    let content = Rect::new(
        padding_rect.x + pad_widths[3],
        padding_rect.y + pad_widths[0],
        (padding_rect.w - pad_widths[1] - pad_widths[3]).max(0.0),
        (padding_rect.h - pad_widths[0] - pad_widths[2]).max(0.0),
    );
    let margin_rect = Rect::new(
        border_rect.x - margin_widths[3],
        border_rect.y - margin_widths[0],
        border_rect.w + margin_widths[1] + margin_widths[3],
        border_rect.h + margin_widths[0] + margin_widths[2],
    );
    Some(DevBoxModel {
        content,
        padding: padding_rect,
        border: border_rect,
        margin: margin_rect,
        padding_widths: pad_widths,
        border_widths: [border.top, border.right, border.bottom, border.left],
        margin_widths,
    })
}

fn element_label(doc: &Document, node: NodeId) -> String {
    let mut label = format!("<{}", doc.tag_name(node));
    if let Some(id) = doc.attr(node, "id") {
        if !id.is_empty() {
            label.push('#');
            label.push_str(&truncate(id, 24));
        }
    }
    if let Some(class) = doc.attr(node, "class") {
        let mut classes = class.split_ascii_whitespace().filter(|c| !c.is_empty());
        for _ in 0..3 {
            if let Some(c) = classes.next() {
                label.push('.');
                label.push_str(&truncate(c, 18));
            }
        }
        if classes.next().is_some() {
            label.push_str("...");
        }
    }
    label.push('>');
    label
}

fn computed_style_lines(style: &ComputedStyle, b: Option<&DevBoxModel>) -> Vec<(String, String)> {
    let px = |v: f32| format!("{}px", round(v));
    let display = match style.display {
        veyra_css::Display::None => "none",
        veyra_css::Display::Block if style.flow_root => "flow-root",
        veyra_css::Display::Block => "block",
        veyra_css::Display::Inline => "inline",
        veyra_css::Display::InlineBlock => "inline-block",
        veyra_css::Display::Flex => "flex",
        veyra_css::Display::InlineFlex => "inline-flex",
        veyra_css::Display::Grid => "grid",
        veyra_css::Display::InlineGrid => "inline-grid",
        veyra_css::Display::ListItem => "list-item",
        veyra_css::Display::Table => "table",
        veyra_css::Display::InlineTable => "inline-table",
        veyra_css::Display::Contents => "contents",
        other => return vec![("display".into(), format!("{other:?}").to_ascii_lowercase())],
    };
    let position = match style.position {
        veyra_css::Position::Static => "static",
        veyra_css::Position::Relative => "relative",
        veyra_css::Position::Absolute => "absolute",
        veyra_css::Position::Fixed => "fixed",
        veyra_css::Position::Sticky => "sticky",
    };
    let overflow = match (style.overflow_x, style.overflow_y) {
        (veyra_css::Overflow::Visible, veyra_css::Overflow::Visible) => "visible".to_string(),
        (x, y) => format!("{:?} {:?}", x, y).to_ascii_lowercase(),
    };
    let (w, h) = b
        .map(|b| (px(b.content.w), px(b.content.h)))
        .unwrap_or_else(|| (px(0.0), px(0.0)));
    let edges = |v: [f32; 4]| format!("{} {} {} {}", round(v[0]), round(v[1]), round(v[2]), round(v[3]));
    let mut out = vec![
        ("display".into(), display.to_string()),
        ("position".into(), position.to_string()),
        ("width".into(), w),
        ("height".into(), h),
        (
            "margin".into(),
            b.map(|b| edges(b.margin_widths)).unwrap_or_else(|| "0 0 0 0".into()),
        ),
        (
            "padding".into(),
            b.map(|b| edges(b.padding_widths)).unwrap_or_else(|| "0 0 0 0".into()),
        ),
        (
            "border".into(),
            b.map(|b| edges(b.border_widths)).unwrap_or_else(|| "0 0 0 0".into()),
        ),
        (
            "box-sizing".into(),
            match style.box_sizing {
                veyra_css::BoxSizing::ContentBox => "content-box",
                veyra_css::BoxSizing::BorderBox => "border-box",
            }
            .into(),
        ),
        ("color".into(), color_css(style.color)),
        ("background-color".into(), color_css(style.background_color)),
        ("font-family".into(), style.font_family.clone()),
        ("font-size".into(), px(style.font_size)),
        ("font-weight".into(), style.font_weight.to_string()),
        (
            "line-height".into(),
            if style.line_height_normal { "normal".into() } else { px(style.line_height) },
        ),
        ("text-align".into(), format!("{:?}", style.text_align).to_ascii_lowercase()),
        ("overflow".into(), overflow),
        (
            "z-index".into(),
            if style.z_index_auto { "auto".into() } else { style.z_index.to_string() },
        ),
        ("opacity".into(), format!("{}", round(style.opacity))),
    ];
    out.retain(|(_, v)| !v.is_empty());
    out
}

fn color_css(c: Color) -> String {
    if c.a == 255 {
        format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
    } else {
        format!("rgba({}, {}, {}, {})", c.r, c.g, c.b, round(c.a as f32 / 255.0))
    }
}

fn round(v: f32) -> String {
    if (v - v.round()).abs() < 0.05 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.1}")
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

fn text_width(fonts: &FontSystem, text: &str, size: f32, bold: bool) -> f32 {
    let spec = FontSpec {
        family: "DejaVu Sans".into(),
        size,
        weight: if bold { 700 } else { 400 },
        italic: false,
        letter_spacing: 0.0,
    };
    text.chars().filter(|c| *c != '\n' && *c != '\r').map(|c| fonts.glyph(&spec, c).advance).sum()
}

fn draw_text(
    fonts: &FontSystem,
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

/// Type-aware one-level formatting for console results.
fn format_value(js: &mut Interp, value: &Value) -> String {
    if value.is_undefined() {
        return "undefined".into();
    }
    if value.is_null() {
        return "null".into();
    }
    if let Some(s) = value.as_str() {
        return quote(s);
    }
    if let Some(n) = value.as_f64() {
        return veyra_js::value::number_to_string(n);
    }
    if let Some(b) = value.as_bigint() {
        return format!("{b}n");
    }
    match value.type_of() {
        "boolean" => return if value.truthy() { "true".into() } else { "false".into() },
        "function" => {
            let name = value
                .as_object()
                .and_then(|o| o.borrow().props.get("name").map(|p| p.value.clone()))
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default();
            return if name.is_empty() { "ƒ ()".into() } else { format!("ƒ {name}()") };
        }
        "symbol" => return value.to_string_primitive(),
        _ => {}
    }
    let Some(obj) = value.as_object() else {
        return value.to_string_primitive();
    };
    let obj_ref = obj.borrow();
    if let Some(node) = obj_ref.props.get("__node").and_then(|p| p.value.as_f64()) {
        drop(obj_ref);
        return format!("<DOM node {}>", node as u32);
    }
    drop(obj_ref);
    let is_array = veyra_js::value::is_array(value);
    let keys = js.enumerable_own_keys(obj).unwrap_or_default();
    let mut parts = Vec::new();
    if is_array {
        let len = js
            .get_member(value.clone(), "length")
            .ok()
            .and_then(|v| v.as_f64())
            .unwrap_or(keys.len() as f64) as usize;
        for (i, v) in veyra_js::value::array_values(value)
            .unwrap_or_default()
            .iter()
            .take(8)
            .enumerate()
        {
            parts.push(format_short(js, v, i));
        }
        if len > parts.len() {
            parts.push("…".into());
        }
        format!("Array({len}) [{}]", parts.join(", "))
    } else {
        for key in keys.iter().take(6) {
            let v = obj.borrow().props.get(key).map(|p| p.value.clone());
            parts.push(match v {
                Some(v) => format!("{key}: {}", format_short(js, &v, 0)),
                None => format!("{key}: …"),
            });
        }
        if keys.len() > 6 {
            parts.push("…".into());
        }
        format!("{{{}}}", parts.join(", "))
    }
}

fn format_short(js: &mut Interp, v: &Value, _index: usize) -> String {
    if v.is_undefined() {
        return "undefined".into();
    }
    if v.is_null() {
        return "null".into();
    }
    if let Some(s) = v.as_str() {
        return quote(s);
    }
    if let Some(n) = v.as_f64() {
        return veyra_js::value::number_to_string(n);
    }
    match v.type_of() {
        "boolean" => return if v.truthy() { "true".into() } else { "false".into() },
        "function" => return "ƒ".into(),
        _ => {}
    }
    if let Some(obj) = v.as_object() {
        if veyra_js::value::is_array(v) {
            let len = js
                .get_member(v.clone(), "length")
                .ok()
                .and_then(|n| n.as_f64())
                .unwrap_or(0.0) as usize;
            return format!("Array({len})");
        }
        if obj.borrow().props.contains_key("__node") {
            return "<DOM node>".into();
        }
        return "{…}".into();
    }
    v.to_string_primitive()
}

fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Phone-sized windows get a full-height sheet; wider ones keep the docked
/// height the user dragged. Pure so both shells and the tests agree.
pub fn dock_height(window_w: f32, window_h: f32, chrome_h: f32, wanted: f32) -> f32 {
    let content = (window_h - chrome_h).max(1.0);
    if window_w < 700.0 {
        content
    } else {
        wanted.clamp(140.0, (content - 120.0).max(140.0))
    }
}

pub fn highlight_color(part: &str) -> Color {
    match part {
        "content" => Color::rgba(74, 144, 226, 70),
        "padding" => Color::rgba(107, 191, 89, 70),
        "border" => Color::rgba(217, 169, 74, 90),
        _ => Color::rgba(217, 122, 74, 55),
    }
}

pub fn panel_rect(window_w: usize, window_h: usize, chrome_h: f32, height: f32) -> Rect {
    let h = height.min((window_h as f32 - chrome_h).max(1.0));
    Rect::new(0.0, window_h as f32 - h, window_w as f32, h)
}
