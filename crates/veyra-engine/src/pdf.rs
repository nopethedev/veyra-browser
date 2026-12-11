//! A small PDF 1.4 writer, written here so printing needs no new dependency.
//!
//! The writer takes a page list of draw operations in page coordinates (origin
//! top-left, y down, points) and writes a file a normal viewer opens: catalog,
//! page tree, one content stream per page, annotations for links, and image
//! XObjects for pictures.
//!
//! Text uses the base-14 fonts (Helvetica and its bold/italic faces, Courier
//! for fixed-pitch runs) with `/Encoding /WinAnsiEncoding` and **no**
//! `/Widths`: a base-14 font already carries the standard Adobe metrics in
//! every viewer, so its widths are correct by definition. That is the honest
//! choice for this chunk — see `docs/HANDOFF.md` for what it costs (the text is
//! real text and copies and searches, but the viewer's Helvetica advances
//! replace our font's own again inside a word).
//!
//! Streams are stored uncompressed (zlib "stored" blocks for images), so the
//! bytes are readable with any tool and no deflate code is needed.

use std::sync::Arc;

use veyra_paint::images::Image;

/// One printed page, in points (72 per inch).
pub struct Page {
    pub width: f32,
    pub height: f32,
    pub ops: Vec<Op>,
}

/// A draw operation in page coordinates: origin top-left, y down, points.
pub enum Op {
    /// A run of one word: `baseline` is the baseline's y from the page top.
    Text {
        x: f32,
        baseline: f32,
        size: f32,
        bold: bool,
        italic: bool,
        mono: bool,
        letter_spacing: f32,
        color: (u8, u8, u8),
        text: String,
    },
    /// A filled rectangle, used for element backgrounds.
    Fill { x: f32, y: f32, w: f32, h: f32, color: (u8, u8, u8) },
    /// A picture, drawn into `rect`.
    Image { x: f32, y: f32, w: f32, h: f32, image: Arc<Image> },
    /// A clickable link over `rect`.
    Link { x: f32, y: f32, w: f32, h: f32, uri: String },
}

pub struct Document {
    pub title: String,
    pub subject: String,
    pub pages: Vec<Page>,
}

/// The four base-14 families this writer uses, in object order.
fn font_base_name(mono: bool, bold: bool, italic: bool) -> &'static str {
    match (mono, bold, italic) {
        (true, true, true) => "Courier-BoldOblique",
        (true, true, false) => "Courier-Bold",
        (true, false, true) => "Courier-Oblique",
        (true, false, false) => "Courier",
        (false, true, true) => "Helvetica-BoldOblique",
        (false, true, false) => "Helvetica-Bold",
        (false, false, true) => "Helvetica-Oblique",
        (false, false, false) => "Helvetica",
    }
}

/// The `/F` resource name for one face, so the content stream can select it.
fn font_resource(mono: bool, bold: bool, italic: bool) -> &'static str {
    match (mono, bold, italic) {
        (true, true, true) => "/F8",
        (true, true, false) => "/F7",
        (true, false, true) => "/F6",
        (true, false, false) => "/F5",
        (false, true, true) => "/F4",
        (false, true, false) => "/F3",
        (false, false, true) => "/F2",
        (false, false, false) => "/F1",
    }
}

/// A byte in `WinAnsiEncoding` for `c`, or `None` when the encoding has no
/// glyph for it (CJK, emoji and the rest of the world outside the base-14
/// fonts' coverage; those characters are counted and dropped, never faked).
fn win_ansi(c: char) -> Option<u8> {
    let code = c as u32;
    if (0x20..=0x7e).contains(&code) {
        return Some(code as u8);
    }
    // The typographic characters a page actually uses, at their WinAnsi codes.
    let mapped = match c {
        '\u{00A0}' => 0xa0,
        '\u{2018}' => 0x91,
        '\u{2019}' => 0x92,
        '\u{201C}' => 0x93,
        '\u{201D}' => 0x94,
        '\u{2022}' => 0x95,
        '\u{2013}' => 0x96,
        '\u{2014}' => 0x97,
        '\u{2026}' => 0x85,
        '\u{20AC}' => 0x80,
        '\u{2122}' => 0x99,
        '\u{00A9}' => 0xa9,
        '\u{00AE}' => 0xae,
        '\u{00B0}' => 0xb0,
        '\u{00B7}' => 0xb7,
        '\u{00D7}' => 0xd7,
        '\u{00F7}' => 0xf7,
        _ => {
            if (0xa0..=0xff).contains(&code) {
                code as u8
            } else {
                return None;
            }
        }
    };
    Some(mapped)
}

/// Encodes `text` for a WinAnsi string, returning the bytes and how many
/// characters the encoding could not carry.
fn encode_text(text: &str) -> (Vec<u8>, usize) {
    let mut out = Vec::with_capacity(text.len());
    let mut dropped = 0;
    for c in text.chars() {
        match win_ansi(c) {
            Some(b) => out.push(b),
            None => dropped += 1,
        }
    }
    (out, dropped)
}

fn escape(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 2);
    for &b in bytes {
        match b {
            b'(' | b')' | b'\\' => {
                out.push(b'\\');
                out.push(b);
            }
            _ => out.push(b),
        }
    }
    out
}

fn number(value: f32) -> String {
    if value.fract().abs() < 0.0005 {
        format!("{value:.1}")
    } else {
        format!("{value:.3}")
    }
}

/// zlib stream made of uncompressed blocks: two header bytes, stored blocks of
/// at most 65535 bytes, then the Adler-32 of the input.
fn zlib_stored(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 65535 * 5 + 16);
    out.extend_from_slice(&[0x78, 0x01]);
    let mut offset = 0;
    if data.is_empty() {
        out.extend_from_slice(&[0x01, 0x00, 0x00, 0xff, 0xff]);
    }
    while offset < data.len() {
        let len = (data.len() - offset).min(65535);
        let last = offset + len == data.len();
        out.push(if last { 1 } else { 0 });
        out.extend_from_slice(&(len as u16).to_le_bytes());
        out.extend_from_slice(&(!(len as u16)).to_le_bytes());
        out.extend_from_slice(&data[offset..offset + len]);
        offset += len;
    }
    let mut a: u32 = 1;
    let mut b: u32 = 0;
    for &byte in data {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    out.extend_from_slice(&((b << 16) | a).to_be_bytes());
    out
}

/// RGBA pixels flattened onto white, as RGB for a DeviceRGB image.
fn rgba_to_rgb(image: &Image) -> Vec<u8> {
    let mut out = Vec::with_capacity(image.width * image.height * 3);
    for pixel in image.pixels.chunks_exact(4) {
        let alpha = pixel[3] as u32;
        for channel in 0..3 {
            let c = pixel[channel] as u32;
            out.push(((c * alpha + 255 * (255 - alpha)) / 255) as u8);
        }
    }
    out
}

struct Builder {
    objects: Vec<Option<Vec<u8>>>,
}

impl Builder {
    fn new() -> Builder {
        Builder { objects: Vec::new() }
    }

    fn reserve(&mut self) -> usize {
        self.objects.push(None);
        self.objects.len()
    }

    fn set(&mut self, id: usize, body: Vec<u8>) {
        self.objects[id - 1] = Some(body);
    }

    fn add(&mut self, body: Vec<u8>) -> usize {
        let id = self.reserve();
        self.set(id, body);
        id
    }

    fn stream(&mut self, dict: &str, data: &[u8]) -> usize {
        let mut body = Vec::new();
        body.extend_from_slice(format!("<< {dict} /Length {} >>\nstream\n", data.len()).as_bytes());
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        self.add(body)
    }

    fn finish(self, root: usize, info: usize) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n");
        let mut offsets = Vec::new();
        for (i, body) in self.objects.iter().enumerate() {
            let Some(body) = body else {
                // A reserved but unused object is written as null, so the
                // numbering in the file stays the numbering in the xref.
                offsets.push(out.len());
                out.extend_from_slice(format!("{} 0 obj\nnull\nendobj\n", i + 1).as_bytes());
                continue;
            };
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(body);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n", self.objects.len() + 1).as_bytes());
        out.extend_from_slice(b"0000000000 65535 f \n");
        for offset in &offsets {
            out.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root {} 0 R /Info {} 0 R >>\nstartxref\n{}\n%%EOF\n",
                self.objects.len() + 1,
                root,
                info,
                xref
            )
            .as_bytes(),
        );
        out
    }
}

/// Writes the document as PDF bytes, and says how many characters the base-14
/// WinAnsi encoding could not carry.
pub fn write(doc: &Document) -> (Vec<u8>, usize) {
    let mut builder = Builder::new();
    let catalog = builder.reserve();
    let pages_id = builder.reserve();

    // The eight base-14 faces, always present so any page can pick one.
    let mut fonts = std::collections::HashMap::new();
    for (mono, bold, italic) in [
        (false, false, false),
        (false, false, true),
        (false, true, false),
        (false, true, true),
        (true, false, false),
        (true, false, true),
        (true, true, false),
        (true, true, true),
    ] {
        let base = font_base_name(mono, bold, italic);
        let body = format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /{base} /Encoding /WinAnsiEncoding >>"
        );
        let id = builder.add(body.into_bytes());
        fonts.insert((mono, bold, italic), id);
    }

    // One XObject per distinct picture, shared by every page that draws it.
    let mut images: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    let mut image_names: std::collections::HashMap<usize, String> = std::collections::HashMap::new();
    let mut next_image = 1;
    let mut dropped = 0;
    let mut page_ids = Vec::new();

    for page in &doc.pages {
        let mut content: Vec<u8> = Vec::new();
        let mut annots: Vec<usize> = Vec::new();
        let mut used_images: Vec<(String, usize)> = Vec::new();
        let height = page.height;

        for op in &page.ops {
            match op {
                Op::Fill { x, y, w, h, color } => {
                    if *w <= 0.0 || *h <= 0.0 {
                        continue;
                    }
                    content.extend_from_slice(
                        format!(
                            "q\n{} {} {} rg\n{} {} {} {} re f\nQ\n",
                            number(color.0 as f32 / 255.0),
                            number(color.1 as f32 / 255.0),
                            number(color.2 as f32 / 255.0),
                            number(*x),
                            number(height - y - h),
                            number(*w),
                            number(*h)
                        )
                        .as_bytes(),
                    );
                }
                Op::Image { x, y, w, h, image } => {
                    if *w <= 0.5 || *h <= 0.5 || image.width == 0 || image.height == 0 {
                        continue;
                    }
                    let key = Arc::as_ptr(image) as usize;
                    if !images.contains_key(&key) {
                        let name = format!("Im{next_image}");
                        next_image += 1;
                        let rgb = rgba_to_rgb(image);
                        let data = zlib_stored(&rgb);
                        let dict = format!(
                            "/Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode",
                            image.width, image.height
                        );
                        let id = builder.stream(&dict, &data);
                        images.insert(key, id);
                        image_names.insert(key, name);
                    }
                    let name = image_names.get(&key).expect("image name").clone();
                    used_images.push((name.clone(), *images.get(&key).expect("image id")));
                    content.extend_from_slice(
                        format!(
                            "q\n{} 0 0 {} {} {} cm\n/{} Do\nQ\n",
                            number(*w),
                            number(*h),
                            number(*x),
                            number(height - y - h),
                            name
                        )
                        .as_bytes(),
                    );
                }
                Op::Text {
                    x,
                    baseline,
                    size,
                    bold,
                    italic,
                    mono,
                    letter_spacing,
                    color,
                    text,
                } => {
                    let (bytes, lost) = encode_text(text);
                    dropped += lost;
                    if bytes.is_empty() || *size <= 0.0 {
                        continue;
                    }
                    let resource = font_resource(*mono, *bold, *italic);
                    content.extend_from_slice(
                        format!(
                            "BT\n{} {} {} rg\n{} {} Tf\n",
                            number(color.0 as f32 / 255.0),
                            number(color.1 as f32 / 255.0),
                            number(color.2 as f32 / 255.0),
                            resource,
                            number(*size)
                        )
                        .as_bytes(),
                    );
                    if letter_spacing.abs() > 0.001 {
                        content.extend_from_slice(format!("{} Tc\n", number(*letter_spacing)).as_bytes());
                    }
                    content.extend_from_slice(
                        format!(
                            "1 0 0 1 {} {} Tm\n(",
                            number(*x),
                            number(height - baseline)
                        )
                        .as_bytes(),
                    );
                    content.extend_from_slice(&escape(&bytes));
                    content.extend_from_slice(b") Tj\nET\n");
                }
                Op::Link { x, y, w, h, uri } => {
                    if *w <= 0.0 || *h <= 0.0 {
                        continue;
                    }
                    let (bytes, _) = encode_text(uri);
                    let body = format!(
                        "<< /Type /Annot /Subtype /Link /Rect [{} {} {} {}] /Border [0 0 0] /A << /S /URI /URI ({}) >> >>",
                        number(*x),
                        number(height - y - h),
                        number(x + w),
                        number(height - y),
                        String::from_utf8_lossy(&escape(&bytes))
                    );
                    annots.push(builder.add(body.into_bytes()));
                }
            }
        }

        let content_id = builder.stream("", &content);
        let mut page_body = format!(
            "<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 {} {}] /Resources << /Font << /F1 {} 0 R /F2 {} 0 R /F3 {} 0 R /F4 {} 0 R /F5 {} 0 R /F6 {} 0 R /F7 {} 0 R /F8 {} 0 R >>",
            number(page.width),
            number(height),
            fonts[&(false, false, false)],
            fonts[&(false, false, true)],
            fonts[&(false, true, false)],
            fonts[&(false, true, true)],
            fonts[&(true, false, false)],
            fonts[&(true, false, true)],
            fonts[&(true, true, false)],
            fonts[&(true, true, true)],
        );
        if !used_images.is_empty() {
            page_body.push_str(" /XObject << ");
            for (name, id) in &used_images {
                page_body.push_str(&format!("/{name} {id} 0 R "));
            }
            page_body.push_str(">>");
        }
        page_body.push_str(" >>");
        if !annots.is_empty() {
            page_body.push_str(" /Annots [");
            for id in &annots {
                page_body.push_str(&format!("{id} 0 R "));
            }
            page_body.push(']');
        }
        page_body.push_str(&format!(" /Contents {content_id} 0 R >>"));
        page_ids.push(builder.add(page_body.into_bytes()));
    }

    let mut kids = String::new();
    for id in &page_ids {
        kids.push_str(&format!("{id} 0 R "));
    }
    builder.set(
        pages_id,
        format!("<< /Type /Pages /Count {} /Kids [{}] >>", page_ids.len(), kids).into_bytes(),
    );
    builder.set(
        catalog,
        format!("<< /Type /Catalog /Pages {pages_id} 0 R >>").into_bytes(),
    );
    let info = builder.add(
        format!(
            "<< /Title ({}) /Subject ({}) /Producer (Veyra) >>",
            String::from_utf8_lossy(&escape(&encode_text(&doc.title).0)),
            String::from_utf8_lossy(&escape(&encode_text(&doc.subject).0))
        )
        .into_bytes(),
    );
    (builder.finish(catalog, info), dropped)
}
