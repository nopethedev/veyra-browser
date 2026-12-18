//! Veyra's layout engine: box tree construction, block/inline flow, flexbox,
//! grid, tables and text line breaking.

pub mod bidi;
pub mod font;
pub mod layout;

pub use font::{FontMetrics, FontSpec, ImageInfo, NoImages, SimpleMeasure, TextMeasure};
pub use layout::{
    layout_document, layout_document_at, relayout_subtree, svg_subtree_overrides, ElementMetrics,
    FormControlKind, FormInfo, ImagePlacement, LayoutBox, LayoutKind, LayoutTree, MarkerShape,
    PaintTextEdit, SvgStyleOverride, TextFragment, SCROLLBAR_WIDTH,
};
