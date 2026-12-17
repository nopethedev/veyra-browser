//! Veyra's software rasteriser: canvas primitives, fonts, image cache and the
//! painter that turns a layout tree into pixels.

mod arabic_tables;
pub mod canvas;
pub mod display_list;
pub mod blur;
pub mod shadows;
pub mod fonts;
pub mod images;
pub mod painter;
pub mod shape;
pub mod svg;

pub use canvas::{paint_stats_reset, paint_stats_take, Canvas, PaintFrameStats};
pub use display_list::{DisplayList, DrawOp, LayerSource};
pub use fonts::{FontSystem, Glyph};
pub use images::{Image, ImageCache};
pub use painter::{page_background, paint_page, paint_region, record_page, FixedMode, PaintCache, PaintConfig, PaintKey};
pub use veyra_css::values::{gradient_repeat_range, sample_gradient_stops, GradientPaintStop};
