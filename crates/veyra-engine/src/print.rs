//! Printing: paper geometry, print-media layout and pagination for the PDF
//! writer in [`crate::pdf`].
//!
//! The page is laid out once at the paper's content width with `@media print`
//! in effect, exactly as the print media pass requires. The resulting
//! continuous column is then cut into pages at the paper content height,
//! honouring `break-before`/`break-after: page` and `break-inside: avoid`
//! where the engine can see them. The on-screen viewport and media are
//! restored afterwards, so nothing about the screen page changes.

use veyra_common::Size;
use veyra_css::style::BreakPage;
use veyra_layout::TextMeasure;

use crate::page::Page;
use crate::pdf;

/// CSS pixels per millimetre at the 96 dpi CSS reference resolution.
const PX_PER_MM: f32 = 96.0 / 25.4;
/// Points per CSS pixel.
const PT_PER_PX: f32 = 72.0 / 96.0;

/// A paper size from the print dialog.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Paper {
    pub size: PaperSize,
    pub landscape: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PaperSize {
    A4,
    Letter,
}

impl PaperSize {
    /// Portrait width and height in millimetres.
    pub fn mm(self) -> (f32, f32) {
        match self {
            PaperSize::A4 => (210.0, 297.0),
            PaperSize::Letter => (215.9, 279.4),
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            PaperSize::A4 => "A4",
            PaperSize::Letter => "Letter",
        }
    }

    pub fn next(self) -> PaperSize {
        match self {
            PaperSize::A4 => PaperSize::Letter,
            PaperSize::Letter => PaperSize::A4,
        }
    }
}

/// The margins every printed page keeps: 12.7 mm (half an inch), the same
/// default Chrome's print dialog starts from.
pub const MARGIN_MM: f32 = 12.7;

impl Paper {
    pub fn a4() -> Paper {
        Paper { size: PaperSize::A4, landscape: false }
    }

    pub fn letter() -> Paper {
        Paper { size: PaperSize::Letter, landscape: false }
    }

    /// Label shown in the dialog and the status line, e.g. `A4 portrait`.
    pub fn label(&self) -> String {
        format!(
            "{} {}",
            self.size.name(),
            if self.landscape { "landscape" } else { "portrait" }
        )
    }

    /// Paper width and height in millimetres, honouring the orientation.
    pub fn mm(&self) -> (f32, f32) {
        let (w, h) = self.size.mm();
        if self.landscape {
            (h, w)
        } else {
            (w, h)
        }
    }

    /// The content box a page lays its document into, in CSS pixels.
    pub fn content_css(&self) -> Size {
        let (w, h) = self.mm();
        Size::new(
            (w - 2.0 * MARGIN_MM) * PX_PER_MM,
            (h - 2.0 * MARGIN_MM) * PX_PER_MM,
        )
    }

    /// The media box in points, and the margin in points.
    pub fn media_pt(&self) -> (f32, f32) {
        let (w, h) = self.mm();
        (w * PT_PER_PX * PX_PER_MM, h * PT_PER_PX * PX_PER_MM)
    }

    pub fn margin_pt(&self) -> f32 {
        MARGIN_MM * PX_PER_MM * PT_PER_PX
    }
}

/// What a print run produced.
pub struct PrintOutput {
    pub bytes: Vec<u8>,
    pub pages: usize,
    /// Characters the base-14 WinAnsi encoding could not carry.
    pub dropped: usize,
}

impl Page {
    /// The number of pages this page prints on with `paper`.
    pub fn print_page_count(&mut self, paper: Paper) -> Result<usize, String> {
        let content = paper.content_css();
        self.print_layout(paper, |page| Ok(page.page_ranges(content.h).len()))
    }

    /// Page `index` of the print layout as a bitmap the print dialog shows,
    /// with the page count. The bitmap is the paper's content area at one CSS
    /// pixel per pixel; the dialog scales it.
    pub fn print_preview(
        &mut self,
        paper: Paper,
        index: usize,
    ) -> Result<(veyra_paint::Canvas, usize), String> {
        let content = paper.content_css();
        self.print_layout(paper, |page| {
            let ranges = page.page_ranges(content.h);
            let pages = ranges.len();
            let top = ranges
                .get(index.min(pages.saturating_sub(1)))
                .map(|r| r.0)
                .unwrap_or(0.0);
            page.state.borrow_mut().scroll = veyra_common::Point::new(0.0, top);
            page.invalidate_paint();
            Ok((page.paint().clone(), pages))
        })
    }

    /// Prints this page as PDF bytes on `paper`. The layout is built in print
    /// media at the paper's content width; the screen state is restored before
    /// this returns.
    pub fn print_pdf(&mut self, paper: Paper) -> Result<PrintOutput, String> {
        self.print_layout(paper, |page| {
            let document = page.pdf_document(paper);
            let pages = document.pages.len();
            if std::env::var_os("VEYRA_DEBUG_PRINT").is_some() {
                let l = page.layout.as_ref().expect("print layout");
                eprintln!(
                    "PRINT paper={} viewport={:?} content={:?} pages={pages}",
                    paper.label(),
                    l.viewport,
                    l.content_size
                );
            }
            let (bytes, dropped) = pdf::write(&document);
            Ok(PrintOutput { bytes, pages, dropped })
        })
    }

    /// Runs `f` with this page laid out in print media at the paper's content
    /// size, then puts the screen layout back exactly as it was.
    fn print_layout<T>(
        &mut self,
        paper: Paper,
        f: impl FnOnce(&mut Page) -> Result<T, String>,
    ) -> Result<T, String> {
        let saved_viewport = self.viewport;
        let saved_dpr = self.dpr;
        let saved_scroll = self.state.borrow().scroll;
        let content = paper.content_css();
        self.printing = true;
        self.viewport = Size::new(content.w, content.h);
        self.dpr = 1.0;
        self.invalidate_paint();
        self.rebuild();
        let restored = |page: &mut Page| {
            page.printing = false;
            page.viewport = saved_viewport;
            page.dpr = saved_dpr;
            page.state.borrow_mut().scroll = saved_scroll;
            page.invalidate_paint();
            page.rebuild();
        };
        if self.layout.is_none() {
            restored(self);
            return Err("the page produced no layout to print".into());
        }
        let result = f(self);
        restored(self);
        result
    }

    /// Builds the PDF document for the current (print-media) layout.
    fn pdf_document(&self, paper: Paper) -> pdf::Document {
        let layout = self.layout.as_ref().expect("print layout");
        let content = paper.content_css();
        let (media_w, media_h) = paper.media_pt();
        let margin = paper.margin_pt();
        let ranges = self.page_ranges(content.h);
        let scale = PT_PER_PX;

        // Backgrounds and pictures come first, text after, so text stays on
        // top the way it does on screen for ordinary in-flow content.
        struct Background {
            top: f32,
            rect: (f32, f32, f32, f32),
            color: (u8, u8, u8),
        }
        let mut backgrounds: Vec<Background> = Vec::new();
        let mut images: Vec<(veyra_common::Rect, std::sync::Arc<veyra_paint::images::Image>)> =
            Vec::new();
        let mut links: Vec<(veyra_common::Rect, String)> = Vec::new();
        {
            let s = self.state.borrow();
            for node in s.doc.elements_in_document_order() {
                let Some(rect) = layout.boxes.get(&node) else { continue };
                let style = s.styles.style(node);
                let color = style.background_color;
                if color.a > 5 && rect.w > 0.5 && rect.h > 0.5 {
                    backgrounds.push(Background {
                        top: rect.y,
                        rect: (rect.x, rect.y, rect.w, rect.h),
                        color: (color.r, color.g, color.b),
                    });
                }
                if s.doc.tag_name(node) == "a" {
                    if let Some(href) = s.doc.attr(node, "href") {
                        let url = s.base.resolve(href);
                        if matches!(url.scheme.as_str(), "http" | "https") && rect.w > 1.0 && rect.h > 1.0 {
                            links.push((*rect, url.to_string()));
                        }
                    }
                }
            }
            for placement in &layout.images {
                if let Some(image) = s.images.get(&placement.url) {
                    images.push((placement.rect, image));
                }
            }
        }
        // Background order: an ancestor's background must sit under its
        // children's. Document order gives that for in-flow content.
        backgrounds.sort_by(|a, b| a.top.partial_cmp(&b.top).unwrap_or(std::cmp::Ordering::Equal));

        let mut pages = Vec::with_capacity(ranges.len());
        for (top, bottom) in &ranges {
            let (top, bottom) = (*top, *bottom);
            let map_y = |y: f32| margin + (y - top) * scale;
            let map_x = |x: f32| margin + x * scale;
            let mut ops: Vec<pdf::Op> = Vec::new();
            for background in &backgrounds {
                let (bx, by, bw, bh) = background.rect;
                let y0 = by.max(top);
                let y1 = (by + bh).min(bottom);
                if y1 - y0 < 0.5 {
                    continue;
                }
                ops.push(pdf::Op::Fill {
                    x: map_x(bx),
                    y: map_y(y0),
                    w: bw * scale,
                    h: (y1 - y0) * scale,
                    color: background.color,
                });
            }
            for (rect, image) in &images {
                let y0 = rect.y.max(top);
                let y1 = (rect.y + rect.h).min(bottom);
                if y1 - y0 < 0.5 {
                    continue;
                }
                // A picture cut by a page edge keeps its place: the box is
                // cropped to the part this page shows.
                let offset = y0 - rect.y;
                ops.push(pdf::Op::Image {
                    x: map_x(rect.x),
                    y: map_y(y0),
                    w: rect.w * scale,
                    h: (y1 - y0) * scale,
                    image: std::sync::Arc::new(sub_image(image, offset, y1 - y0, rect.h)),
                });
            }
            for fragment in &layout.texts {
                if fragment.baseline < top || fragment.baseline >= bottom {
                    continue;
                }
                if fragment.opacity <= 0.02 || fragment.text.trim().is_empty() {
                    continue;
                }
                let mono = is_mono(&fragment.font.family);
                let bold = fragment.font.weight >= 600;
                let italic = fragment.font.italic;
                let color = (fragment.color.r, fragment.color.g, fragment.color.b);
                // One word per `Tj`, placed at the x this engine measured, so
                // a viewer's Helvetica advances never drift a line apart.
                let mut start = 0;
                let bytes = fragment.text.as_bytes();
                let mut i = 0;
                let push_word = |from: usize, to: usize, ops: &mut Vec<pdf::Op>| {
                    if from >= to {
                        return;
                    }
                    let word = &fragment.text[from..to];
                    if word.trim().is_empty() {
                        return;
                    }
                    let prefix = &fragment.text[..from];
                    let offset = self.fonts.measure(prefix, &fragment.font);
                    ops.push(pdf::Op::Text {
                        x: map_x(fragment.rect.x + offset),
                        baseline: map_y(fragment.baseline),
                        size: fragment.font.size * scale,
                        bold,
                        italic,
                        mono,
                        letter_spacing: fragment.font.letter_spacing * scale,
                        color,
                        text: word.to_string(),
                    });
                };
                while i < bytes.len() {
                    let ch = fragment.text[i..].chars().next().unwrap();
                    if ch.is_whitespace() {
                        push_word(start, i, &mut ops);
                        start = i + ch.len_utf8();
                    }
                    i += ch.len_utf8();
                }
                push_word(start, bytes.len(), &mut ops);
            }
            for (rect, uri) in &links {
                let y0 = rect.y.max(top);
                let y1 = (rect.y + rect.h).min(bottom);
                if y1 - y0 < 0.5 {
                    continue;
                }
                ops.push(pdf::Op::Link {
                    x: map_x(rect.x),
                    y: map_y(y0),
                    w: rect.w * scale,
                    h: (y1 - y0) * scale,
                    uri: uri.clone(),
                });
            }
            pages.push(pdf::Page { width: media_w, height: media_h, ops });
        }
        pdf::Document {
            title: self.title(),
            subject: self.url.to_string(),
            pages,
        }
    }

    /// Cuts the laid-out column into page-sized ranges, honouring forced
    /// breaks and `break-inside: avoid` boxes.
    pub fn page_ranges(&self, content_h: f32) -> Vec<(f32, f32)> {
        let height = content_h.max(1.0);
        let total = self
            .layout
            .as_ref()
            .map(|l| l.content_size.h.max(height))
            .unwrap_or(height);
        let mut forced: Vec<f32> = Vec::new();
        let mut avoids: Vec<(f32, f32)> = Vec::new();
        if let Some(layout) = self.layout.as_ref() {
            let s = self.state.borrow();
            for node in s.doc.elements_in_document_order() {
                let Some(rect) = layout.boxes.get(&node) else { continue };
                let style = s.styles.style(node);
                if style.break_before == BreakPage::Page && rect.y > 0.5 {
                    forced.push(rect.y);
                }
                if style.break_after == BreakPage::Page {
                    forced.push(rect.y + rect.h);
                }
                if style.break_inside_avoid && rect.h > 0.5 && rect.h <= height {
                    avoids.push((rect.y, rect.y + rect.h));
                }
            }
        }
        forced.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        forced.dedup_by(|a, b| (*a - *b).abs() < 0.5);

        let mut ranges = Vec::new();
        let mut start = 0.0;
        // A hard ceiling on the loop: a document cannot have more pages than
        // one per CSS pixel of content.
        let mut guard = 0;
        while start < total - 0.05 && guard < 100_000 {
            guard += 1;
            let mut end = start + height;
            if let Some(next) = forced.iter().find(|f| **f > start + 0.5 && **f <= end) {
                end = *next;
            } else {
                for (a, _b) in &avoids {
                    if *a > start + 0.5 && *a < end {
                        end = end.min(*a);
                    }
                }
            }
            let end = end.max(start + 1.0).min(total);
            ranges.push((start, end));
            if end >= total - 0.05 {
                break;
            }
            start = end;
        }
        if ranges.is_empty() {
            ranges.push((0.0, height));
        }
        ranges
    }
}

/// True for a fixed-pitch family, which the PDF writer maps to Courier.
fn is_mono(family: &str) -> bool {
    let lower = family.to_ascii_lowercase();
    ["mono", "courier", "consolas", "fixed", "menlo"].iter().any(|m| lower.contains(m))
}

/// The part of `image` shown for a box of `box_h` CSS px whose content starts
/// `offset` px down the box, `visible` px of it on this page.
fn sub_image(
    image: &veyra_paint::images::Image,
    offset: f32,
    visible: f32,
    box_h: f32,
) -> veyra_paint::images::Image {
    if box_h <= 0.0 || (offset <= 0.01 && visible >= box_h - 0.01) {
        return veyra_paint::images::Image::from_rgba(
            image.width,
            image.height,
            image.pixels.clone(),
        );
    }
    let top = ((offset / box_h) * image.height as f32).floor().max(0.0) as usize;
    let rows = (((visible / box_h) * image.height as f32).ceil() as usize).max(1);
    let top = top.min(image.height.saturating_sub(1));
    let rows = rows.min(image.height - top);
    let mut pixels = Vec::with_capacity(image.width * rows * 4);
    pixels.extend_from_slice(&image.pixels[top * image.width * 4..(top + rows) * image.width * 4]);
    veyra_paint::images::Image::from_rgba(image.width, rows, pixels)
}
