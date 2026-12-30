//! Computed styles: the resolved result of the cascade for one element.

use std::rc::Rc;
use std::collections::HashMap;

use veyra_common::{Color, ColorProfiles, Edges, Size, Url};

use crate::values::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontStyle {
    Normal,
    Italic,
    Oblique,
}

/// `container-type`: which axes of this element are query containers. Children
/// resolve `cqw`/`cqh` against the nearest ancestor that is not `Normal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContainerType {
    #[default]
    Normal,
    InlineSize,
    Size,
}

/// `container-type` / the type half of the `container` shorthand.
pub fn container_type_of(v: &str) -> ContainerType {
    if v.split_whitespace().any(|k| k == "size") {
        ContainerType::Size
    } else if v.split_whitespace().any(|k| k == "inline-size") {
        ContainerType::InlineSize
    } else {
        ContainerType::Normal
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextDecoration {
    None,
    Underline,
    LineThrough,
    Overline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextTransform {
    None,
    Uppercase,
    Lowercase,
    Capitalize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WordBreak {
    Normal,
    BreakAll,
    KeepAll,
    BreakWord,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverflowWrap {
    Normal,
    BreakWord,
    Anywhere,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VerticalAlign {
    Baseline,
    Top,
    Middle,
    Bottom,
    TextTop,
    TextBottom,
    Sub,
    Super,
    Length(f32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BackgroundClip {
    #[default]
    BorderBox,
    PaddingBox,
    ContentBox,
    /// Clip the background to the element's text (gradient headings).
    Text,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundOrigin {
    BorderBox,
    PaddingBox,
    ContentBox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackgroundRepeat {
    Repeat,
    NoRepeat,
    RepeatX,
    RepeatY,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BackgroundSize {
    Auto,
    Cover,
    Contain,
    Explicit(Length, Length),
}

/// One background layer, in CSS order: the first layer paints on top. The
/// engine supports one image and one gradient, but either may appear at any
/// position in the list, so the order is preserved.
#[derive(Debug, Clone, PartialEq)]
pub struct BackgroundLayer {
    pub image: Option<Url>,
    pub gradient: Option<(f32, Vec<GradientStop>)>,
    pub gradient_style: Option<GradientStyle>,
}

/// Web Animations composite operation, used by `KeyframeEffect.composite`,
/// keyframe-level `composite`, and CSS `animation-composition`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CompositeOperation {
    #[default]
    Replace,
    Add,
    Accumulate,
}

impl CompositeOperation {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "replace" => Some(CompositeOperation::Replace),
            "add" => Some(CompositeOperation::Add),
            "accumulate" => Some(CompositeOperation::Accumulate),
            _ => None,
        }
    }
    pub fn css(self) -> &'static str {
        match self {
            CompositeOperation::Replace => "replace",
            CompositeOperation::Add => "add",
            CompositeOperation::Accumulate => "accumulate",
        }
    }
}

/// One parsed transform function, kept so additive animations can combine
/// matching functions (`translateX` values add, lists concatenate for `add`).
#[derive(Debug, Clone, PartialEq)]
pub enum TransformFunction {
    Translate { x: Length, y: Length },
    Scale(f32, f32),
    Rotate(f32),
    Skew(f32, f32),
    Matrix([f32; 6]),
}

impl TransformFunction {
    pub fn to_transform(&self) -> Transform2D {
        let tr = |l: Length| -> (f32, f32) {
            match l {
                Length::Percent(p) => (0.0, p / 100.0),
                Length::Calc { px, pct } => (px, pct / 100.0),
                other => (other.resolve(0.0).unwrap_or(0.0), 0.0),
            }
        };
        match *self {
            TransformFunction::Translate { x, y } => {
                let (xx, xr) = tr(x);
                let (yy, yr) = tr(y);
                Transform2D::translate(xx, yy).multiply(&Transform2D::translate_relative(xr, yr))
            }
            TransformFunction::Scale(sx, sy) => Transform2D::scale(sx, sy),
            TransformFunction::Rotate(deg) => Transform2D::rotate(deg),
            TransformFunction::Skew(x, y) => Transform2D::skew(x, y),
            TransformFunction::Matrix(m) => Transform2D::new(m[0], m[1], m[2], m[3], m[4], m[5]),
        }
    }
}

/// Build the matrix for a transform function list (left-to-right product).
pub fn transform_functions_matrix(funcs: &[TransformFunction]) -> Option<Transform2D> {
    if funcs.is_empty() {
        return None;
    }
    let mut m = Transform2D::IDENTITY;
    for f in funcs {
        m = m.multiply(&f.to_transform());
    }
    if m.is_identity() { None } else { Some(m) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStylePosition {
    Inside,
    Outside,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableLayout {
    Auto,
    Fixed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cursor {
    /// The initial `cursor: auto`: the browser picks the cursor from context.
    Auto,
    Default,
    Pointer,
    Text,
    Move,
    NotAllowed,
    Crosshair,
    Wait,
    Help,
    Grab,
    Grabbing,
    ZoomIn,
}

/// A 2D affine transform (column-major CSS matrix).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transform2D {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
    /// Translation that depends on the element's own border box, per pixel
    /// of its width (`ew`, `fw`) and height (`eh`, `fh`): `translate(-50%)`
    /// is half the element, which only layout knows. `resolve` folds them
    /// into `e`/`f` once the box size is known.
    pub ew: f32,
    pub eh: f32,
    pub fw: f32,
    pub fh: f32,
}

impl Transform2D {
    pub const IDENTITY: Transform2D =
        Transform2D { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0, ew: 0.0, eh: 0.0, fw: 0.0, fh: 0.0 };
    pub fn new(a: f32, b: f32, c: f32, d: f32, e: f32, f: f32) -> Transform2D {
        Transform2D { a, b, c, d, e, f, ..Transform2D::IDENTITY }
    }
    pub fn translate(x: f32, y: f32) -> Transform2D {
        Transform2D::new(1.0, 0.0, 0.0, 1.0, x, y)
    }
    /// A translation by fractions of the element's own width and height.
    pub fn translate_relative(fx: f32, fy: f32) -> Transform2D {
        Transform2D { ew: fx, fh: fy, ..Transform2D::IDENTITY }
    }
    pub fn scale(x: f32, y: f32) -> Transform2D {
        Transform2D::new(x, 0.0, 0.0, y, 0.0, 0.0)
    }
    pub fn rotate(deg: f32) -> Transform2D {
        let r = deg.to_radians();
        let (s, c) = r.sin_cos();
        Transform2D::new(c, s, -s, c, 0.0, 0.0)
    }
    pub fn skew(x: f32, y: f32) -> Transform2D {
        let (tx, ty) = (x.to_radians().tan(), y.to_radians().tan());
        Transform2D::new(1.0, ty, tx, 1.0, 0.0, 0.0)
    }
    /// Matrix product `self * other` (other applies first).
    pub fn multiply(&self, o: &Transform2D) -> Transform2D {
        Transform2D {
            a: self.a * o.a + self.c * o.b,
            b: self.b * o.a + self.d * o.b,
            c: self.a * o.c + self.c * o.d,
            d: self.b * o.c + self.d * o.d,
            e: self.a * o.e + self.c * o.f + self.e,
            f: self.b * o.e + self.d * o.f + self.f,
            ew: self.a * o.ew + self.c * o.fw + self.ew,
            eh: self.a * o.eh + self.c * o.fh + self.eh,
            fw: self.b * o.ew + self.d * o.fw + self.fw,
            fh: self.b * o.eh + self.d * o.fh + self.fh,
        }
    }
    /// The concrete matrix for a box of `w` x `h` pixels.
    pub fn resolve(&self, w: f32, h: f32) -> Transform2D {
        Transform2D::new(
            self.a,
            self.b,
            self.c,
            self.d,
            self.e + self.ew * w + self.eh * h,
            self.f + self.fw * w + self.fh * h,
        )
    }
    pub fn is_size_dependent(&self) -> bool {
        self.ew != 0.0 || self.eh != 0.0 || self.fw != 0.0 || self.fh != 0.0
    }
    pub fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        (self.a * x + self.c * y + self.e, self.b * x + self.d * y + self.f)
    }
    pub fn inverse(&self) -> Option<Transform2D> {
        let det = self.a * self.d - self.b * self.c;
        if det.abs() < 1e-9 {
            return None;
        }
        let ia = self.d / det;
        let ib = -self.b / det;
        let ic = -self.c / det;
        let id = self.a / det;
        Some(Transform2D {
            a: ia,
            b: ib,
            c: ic,
            d: id,
            e: -(ia * self.e + ic * self.f),
            f: -(ib * self.e + id * self.f),
            ew: -(ia * self.ew + ic * self.fw),
            eh: -(ia * self.eh + ic * self.fh),
            fw: -(ib * self.ew + id * self.fw),
            fh: -(ib * self.eh + id * self.fh),
        })
    }
    pub fn is_identity(&self) -> bool {
        (self.a - 1.0).abs() < 1e-6
            && self.b.abs() < 1e-6
            && self.c.abs() < 1e-6
            && (self.d - 1.0).abs() < 1e-6
            && self.e.abs() < 1e-6
            && self.f.abs() < 1e-6
            && !self.is_size_dependent()
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxShadow {
    pub x: f32,
    pub y: f32,
    pub blur: f32,
    pub spread: f32,
    pub color: Color,
    pub inset: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridAutoFlow {
    Row,
    Column,
    RowDense,
    ColumnDense,
}

// `PartialEq` lets the restyle damage check compare two styles directly. It
// used to `format!("{:?}")` both sides, which allocated and formatted the whole
// (large) struct for every restyled element.
/// Where a printed page may or must break around a box. The engine keeps only
/// the two values pagination uses; `avoid`, `left` and `right` fall back to
/// `Auto`/`Page` as noted at the parse site.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BreakPage {
    Auto,
    Page,
}

impl Default for BreakPage {
    fn default() -> Self {
        BreakPage::Auto
    }
}

/// CSS `user-select`: whether the text of an element can be selected.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UserSelect {
    Auto,
    Text,
    All,
    None,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StyleExtras {
    pub background_layers: Vec<BackgroundLayer>,
    pub background_repeats: Vec<BackgroundRepeat>,
    pub background_origins: Vec<BackgroundOrigin>,
    pub background_sizes: Vec<BackgroundSize>,
    pub background_positions: Vec<(Length, Length)>,
    pub box_shadows: Vec<BoxShadow>,
    pub animation_names: Vec<String>,
    pub animation_durations: Vec<f32>,
    pub animation_delays: Vec<f32>,
    pub animation_iteration_counts: Vec<f32>,
    pub animation_directions: Vec<AnimationDirection>,
    pub animation_fill_modes: Vec<AnimationFillMode>,
    pub animation_play_states: Vec<AnimationPlayState>,
    pub animation_timings: Vec<TransitionTiming>,
    pub animation_timelines: Vec<AnimationTimelineSpec>,
    pub animation_range_starts: Vec<AnimationRangeEdge>,
    pub animation_range_ends: Vec<AnimationRangeEdge>,
    pub animation_compositions: Vec<CompositeOperation>,
    pub timeline_scope: Vec<String>,
    pub scroll_timeline_names: Vec<String>,
    pub scroll_timeline_axes: Vec<TimelineAxis>,
    pub view_timeline_names: Vec<String>,
    pub view_timeline_axes: Vec<TimelineAxis>,
    pub view_timeline_insets: Vec<(TimelineInset, TimelineInset)>,
    pub transition_properties: Vec<String>,
    pub transition_durations: Vec<f32>,
    pub transition_delays: Vec<f32>,
    pub transition_timings: Vec<TransitionTiming>,
    pub grid_columns: Vec<GridTrack>,
    pub grid_rows: Vec<GridTrack>,
    pub grid_auto_rows: Vec<GridTrack>,
    pub grid_auto_columns: Vec<GridTrack>,
    pub grid_column_lines: Vec<Vec<String>>,
    pub grid_row_lines: Vec<Vec<String>>,
    pub grid_subgrid_columns: bool,
    pub grid_subgrid_rows: bool,
    pub grid_subgrid_column_lines: Vec<Vec<String>>,
    pub grid_subgrid_row_lines: Vec<Vec<String>>,
    pub grid_areas: Vec<Vec<String>>,
    pub grid_area: Option<String>,
    pub anchor_names: Vec<String>,
    pub position_anchor: Option<String>,
    pub position_area: Option<PositionArea>,
    pub position_try_fallbacks: Vec<String>,
    pub inset_anchor: [Option<AnchorFunc>; 4],
    pub margin_anchor: [Option<AnchorFunc>; 4],
    pub width_anchor_size: Option<AnchorSizeFunc>,
    pub height_anchor_size: Option<AnchorSizeFunc>,
    pub min_width_anchor_size: Option<AnchorSizeFunc>,
    pub max_width_anchor_size: Option<AnchorSizeFunc>,
    pub min_height_anchor_size: Option<AnchorSizeFunc>,
    pub max_height_anchor_size: Option<AnchorSizeFunc>,
    pub mask_image: Option<Url>,
    pub mask_size: BackgroundSize,
    pub mask_position: (Length, Length),
    pub mask_repeat: BackgroundRepeat,
    pub font_family: String,
    pub container_name: String,
    pub content: Option<String>,
    pub transform_functions: Vec<TransformFunction>,
}

impl Default for StyleExtras {
    fn default() -> Self {
        StyleExtras {
            background_layers: Vec::new(),
            background_repeats: Vec::new(),
            background_origins: Vec::new(),
            background_sizes: Vec::new(),
            background_positions: Vec::new(),
            box_shadows: Vec::new(),
            animation_names: Vec::new(),
            animation_durations: Vec::new(),
            animation_delays: Vec::new(),
            animation_iteration_counts: Vec::new(),
            animation_directions: Vec::new(),
            animation_fill_modes: Vec::new(),
            animation_play_states: Vec::new(),
            animation_timings: Vec::new(),
            animation_timelines: Vec::new(),
            animation_range_starts: Vec::new(),
            animation_range_ends: Vec::new(),
            animation_compositions: Vec::new(),
            timeline_scope: Vec::new(),
            scroll_timeline_names: Vec::new(),
            scroll_timeline_axes: Vec::new(),
            view_timeline_names: Vec::new(),
            view_timeline_axes: Vec::new(),
            view_timeline_insets: Vec::new(),
            transition_properties: Vec::new(),
            transition_durations: Vec::new(),
            transition_delays: Vec::new(),
            transition_timings: Vec::new(),
            grid_columns: Vec::new(),
            grid_rows: Vec::new(),
            grid_auto_rows: Vec::new(),
            grid_auto_columns: Vec::new(),
            grid_column_lines: Vec::new(),
            grid_row_lines: Vec::new(),
            grid_subgrid_columns: false,
            grid_subgrid_rows: false,
            grid_subgrid_column_lines: Vec::new(),
            grid_subgrid_row_lines: Vec::new(),
            grid_areas: Vec::new(),
            grid_area: None,
            anchor_names: Vec::new(),
            position_anchor: None,
            position_area: None,
            position_try_fallbacks: Vec::new(),
            inset_anchor: [None, None, None, None],
            margin_anchor: [None, None, None, None],
            width_anchor_size: None,
            height_anchor_size: None,
            min_width_anchor_size: None,
            max_width_anchor_size: None,
            min_height_anchor_size: None,
            max_height_anchor_size: None,
            mask_image: None,
            mask_size: BackgroundSize::Auto,
            mask_position: (Length::percent(0.0), Length::percent(0.0)),
            mask_repeat: BackgroundRepeat::Repeat,
            font_family: "DejaVu Sans".into(),
            container_name: String::new(),
            content: None,
            transform_functions: Vec::new(),
        }
    }
}

impl StyleExtras {
    pub fn empty() -> Rc<Self> {
        thread_local! {
            static EMPTY: Rc<StyleExtras> = Rc::new(StyleExtras::default());
        }
        EMPTY.with(|e| e.clone())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ComputedStyle {
    // Box generation and layout.
    pub display: Display,
    /// `display: flow-root` (or `block flow-root`): a block-level box that
    /// establishes a new block formatting context even when its overflow is
    /// visible. Its outer display is still `Display::Block`.
    pub flow_root: bool,
    pub position: Position,
    pub float: Float,
    pub clear: Clear,
    pub width: Length,
    pub height: Length,
    /// Whether `width`/`height` were declared at all, as opposed to being left
    /// at their initial `auto`: bit 0 for width, bit 1 for height. An `<img>`'s
    /// `width` attribute reaches the cascade as a presentation hint, but an
    /// explicit `width: auto` in a stylesheet overrides that hint, and
    /// Chromium then derives the used width from the aspect ratio instead (a
    /// 512x323 image with `width:auto;height:auto;max-height:128px` is 202.9
    /// wide, while the same image with only `max-height` keeps its 512).
    pub size_declared: u8,
    pub min_width: Length,
    pub max_width: Length,
    pub min_height: Length,
    pub max_height: Length,
    pub margin: EdgesLength,
    pub padding: EdgesLength,
    pub border_width: EdgesLength,
    pub border_style: [BorderStyle; 4],
    pub border_color: [Color; 4],
    pub border_radius: f32,
    pub box_sizing: BoxSizing,
    /// `aspect-ratio: <width> / <height>` as a ratio, applied when one
    /// dimension is auto.
    pub aspect_ratio: Option<(f32, f32)>,
    pub top: Length,
    pub right: Length,
    pub bottom: Length,
    pub left: Length,
    pub z_index: i32,
    pub z_index_auto: bool,
    pub opacity: f32,
    pub overflow_x: Overflow,
    pub overflow_y: Overflow,
    /// `clip: rect(...)` with an empty rectangle, the `.sr-only` idiom: the box
    /// stays in the DOM and in layout but paints nothing at all.
    pub clip_hidden: bool,
    pub flex_direction: FlexDirection,
    pub flex_wrap: FlexWrap,
    pub justify_content: Align,
    pub align_items: Align,
    pub align_content: Align,
    pub align_self: Align,
    /// `justify-items`/`justify-self` place grid items inside their tracks.
    pub justify_items: Align,
    pub justify_self: Align,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: Length,
    pub order: i32,
    /// `column-count` (0 = auto) and `column-width` of a multi-column box.
    pub column_count: u32,
    pub column_width: Option<Length>,
    /// `column-gap` is still `normal` (1em between columns in multicol).
    pub column_gap_normal: bool,
    pub row_gap: Length,
    pub column_gap: Length,
    /// Sizes for rows/columns created by auto-placement.
    /// Names declared on each grid line (`[full-start] 1fr [full-end]`), one
    /// entry per line, so `lines.len() == tracks.len() + 1`.
    /// `grid-template-columns/rows: subgrid` shares the parent grid's tracks
    /// on that axis. The declared line names after `subgrid` are indexed by
    /// line within the subgrid span.
    pub grid_auto_flow: GridAutoFlow,
    pub grid_column_start: GridPlacement,
    pub grid_column_end: GridPlacement,
    pub grid_row_start: GridPlacement,
    pub grid_row_end: GridPlacement,
    /// Named areas from `grid-template-areas`; empty strings are `.` cells.
    /// The item's `grid-area` name, if it was placed by name.

    // CSS anchor positioning.
    /// `anchor()` functions on `top`, `right`, `bottom`, `left` (TRBL order).
    /// `anchor()` functions on `margin-top`, `-right`, `-bottom`, `-left`.

    // Typography.
    pub color: Color,
    pub font_size: f32,
    /// The used size is the `medium` keyword (the initial value or an
    /// inherited keyword), not an absolute length. Chromium resolves medium
    /// against a 13px fixed default for a monospace family while ordinary
    /// text gets 16px; `font-size:16px` on the parent deliberately opts out.
    pub font_size_medium: bool,
    /// `font_size` has already been resolved against the 13px fixed-pitch
    /// base, so descendants inherit 13px and must not scale it again.
    pub font_size_medium_resolved: bool,
    pub font_weight: u16,
    pub font_style: FontStyle,
    /// `appearance: none` (or `-webkit-appearance: none`): the control drops
    /// its native decorations. Only the `<select>` arrow and the room
    /// reserved for it use this so far.
    pub appearance_none: bool,
    pub container_type: ContainerType,
    /// `container-name` list, space separated. `@container name (...)` only
    /// matches an ancestor whose list contains `name`.
    /// `contain: layout | content | strict`. Such a box has no baseline of its
    /// own, so an inline-level one aligns on its bottom margin edge.
    pub contain_layout: bool,
    pub line_height: f32,
    /// Unitless `line-height` is inherited as a number and resolved against
    /// each element's own font size (CSS 2.1 §10.8.1). `None` means the
    /// declared value was a length/percentage, which inherits computed.
    pub line_height_factor: Option<f32>,
    /// Whether the computed `line-height` is the keyword `normal` (Chromium
    /// prints `normal`, not the resolved pixel value, for it).
    pub line_height_normal: bool,
    /// Whether `line-height` came from a unitless number. Blink converts that
    /// path with a floor but a length/percentage path with a round, so the
    /// distinction survives into used-value quantisation.
    pub line_height_unitless: bool,
    /// Whether `light-dark()` resolves to its dark argument. Set by
    /// `color-scheme`, inherited like the spec requires.
    pub dark_scheme: bool,
    /// `scrollbar-gutter: stable` keeps the scrollbar strip reserved.
    pub scrollbar_gutter_stable: bool,
    pub letter_spacing: f32,
    pub word_spacing: f32,
    pub text_align: TextAlign,
    /// Used for replaced content whose pixels come from the engine (video).
    pub object_fit: ObjectFit,
    pub object_position: (Length, Length),
    pub text_decoration: TextDecoration,
    pub text_decoration_color: Option<Color>,
    pub text_transform: TextTransform,
    pub text_indent: f32,
    pub white_space: WhiteSpace,
    /// CSS `user-select`; `None` excludes the element's text from selection.
    pub user_select: UserSelect,
    pub word_break: WordBreak,
    pub overflow_wrap: OverflowWrap,
    /// `break-before`/`page-break-before: page` starts a printed page here.
    pub break_before: BreakPage,
    /// `break-after`/`page-break-after: page` ends a printed page here.
    pub break_after: BreakPage,
    /// `break-inside`/`page-break-inside: avoid` keeps the box on one page.
    pub break_inside_avoid: bool,
    pub direction: Direction,
    pub vertical_align: VerticalAlign,

    // Backgrounds.
    pub background_color: Color,
    /// `mask-image`/`-webkit-mask-image`. The engine cannot rasterise masks
    /// yet, so paint code uses this only to stay quiet: an unmasked
    /// `background-color: currentcolor` icon would paint as a solid block.
    /// `mask-size`, `mask-position` and `mask-repeat` of the mask image.
    /// `background-repeat` values, one per layer in the declared list. An
    /// empty list means `repeat` for every layer.
    pub background_clip: BackgroundClip,
    /// `background-origin` values, one per layer in the declared list. An
    /// empty list means the initial `padding-box` for every layer.
    /// `background-size` values, one per layer in the declared list. An empty
    /// list means `auto` for every layer.
    /// `background-position` values, one per layer in the declared list. An
    /// empty list means `0% 0%` for every layer.
    /// Kept for style serialization and older callers; the per-layer list is
    /// what painting uses.
    pub background_position: (Length, Length),
    pub background_fixed: bool,

    // Lists, tables, misc.
    pub list_style_type: ListStyleType,
    pub list_style_position: ListStylePosition,
    pub border_collapse: bool,
    pub border_spacing: f32,
    pub table_layout: TableLayout,
    pub visibility: Visibility,
    pub cursor: Cursor,
    pub transform: Option<Transform2D>,
    /// Parsed transform function list matching `transform`, for additive
    /// composition (`composite: add/accumulate`).
    pub transform_origin: (Length, Length),
    /// `animation-name` list. Entries are names, or `none` for a list slot
    /// that runs no animation. An empty list is the initial `none`.
    /// `animation-duration` values in milliseconds; empty means `0s`.
    /// `animation-delay` values in milliseconds; empty means `0s`.
    /// `animation-iteration-count` values; `f32::INFINITY` for `infinite`.
    /// `animation-direction` list; empty means `normal`.
    /// `animation-fill-mode` list; empty means `none`.
    /// `animation-play-state` list; empty means `running`.
    /// `animation-timing-function` list; empty means `ease`.
    /// `animation-timeline` list; empty means `auto`.
    /// `animation-range-start` list; empty means `normal`.
    /// `animation-range-end` list; empty means `normal`.
    /// `animation-composition` per animation slot; empty means `replace`.
    /// `timeline-scope` custom-ident names declared on this element.
    /// `scroll-timeline-name` list; empty means `none`.
    /// `scroll-timeline-axis` list; empty means `block`.
    /// `view-timeline-name` list; empty means `none`.
    /// `view-timeline-axis` list; empty means `block`.
    /// `view-timeline-inset` list of (start, end) pairs; empty means auto.
    /// `transition-property` list; empty means the initial `all`.
    /// `transition-duration` values in milliseconds; empty means `0s`.
    /// `transition-delay` values in milliseconds; empty means `0s`.
    /// `transition-timing-function` list; empty means `ease`.
    /// Custom properties in scope. Shared with the parent until this element
    /// changes one: Wikipedia's `:root` defines ~200 variables, and an owned
    /// copy per element cost ~250 MB on a long article.
    pub custom_properties: std::rc::Rc<HashMap<String, String>>,
    pub extras: Rc<StyleExtras>,
}

impl std::ops::Deref for ComputedStyle {
    type Target = StyleExtras;
    fn deref(&self) -> &StyleExtras {
        &self.extras
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TransitionTiming {
    Ease,
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
    CubicBezier(f32, f32, f32, f32),
    Steps(u32, bool),
}

impl TransitionTiming {
    pub fn apply(&self, x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        match *self {
            TransitionTiming::Linear => x,
            TransitionTiming::Ease => cubic_bezier(0.25, 0.1, 0.25, 1.0, x),
            TransitionTiming::EaseIn => cubic_bezier(0.42, 0.0, 1.0, 1.0, x),
            TransitionTiming::EaseOut => cubic_bezier(0.0, 0.0, 0.58, 1.0, x),
            TransitionTiming::EaseInOut => cubic_bezier(0.42, 0.0, 0.58, 1.0, x),
            TransitionTiming::CubicBezier(a, b, c, d) => cubic_bezier(a, b, c, d, x),
            TransitionTiming::Steps(n, start) => {
                if n == 0 {
                    1.0
                } else if start {
                    ((x * n as f32).floor() + 1.0).clamp(0.0, n as f32) / n as f32
                } else {
                    (x * n as f32).floor().clamp(0.0, n as f32) / n as f32
                }
            }
        }
    }

    pub fn css(&self) -> String {
        match *self {
            TransitionTiming::Ease => "ease".into(),
            TransitionTiming::Linear => "linear".into(),
            TransitionTiming::EaseIn => "ease-in".into(),
            TransitionTiming::EaseOut => "ease-out".into(),
            TransitionTiming::EaseInOut => "ease-in-out".into(),
            TransitionTiming::CubicBezier(a, b, c, d) => {
                format!("cubic-bezier({a}, {b}, {c}, {d})")
            }
            TransitionTiming::Steps(n, start) => {
                if *self == TransitionTiming::Steps(1, true) {
                    "step-start".into()
                } else if *self == TransitionTiming::Steps(1, false) {
                    "step-end".into()
                } else {
                    format!("steps({n}, {})", if start { "jump-start" } else { "jump-end" })
                }
            }
        }
    }
}

fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    let cx = |t: f32| 3.0 * (1.0 - t) * (1.0 - t) * t * x1 + 3.0 * (1.0 - t) * t * t * x2 + t * t * t;
    let cy = |t: f32| 3.0 * (1.0 - t) * (1.0 - t) * t * y1 + 3.0 * (1.0 - t) * t * t * y2 + t * t * t;
    let mut lo = 0.0f32;
    let mut hi = 1.0f32;
    for _ in 0..24 {
        let mid = (lo + hi) * 0.5;
        if cx(mid) < x {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    cy((lo + hi) * 0.5).clamp(0.0, 1.0)
}

fn parse_transition_time_ms(s: &str) -> Option<f32> {
    let t = s.trim().to_ascii_lowercase();
    if let Some(n) = t.strip_suffix("ms") {
        return n.trim().parse::<f32>().ok();
    }
    if let Some(n) = t.strip_suffix('s') {
        return n.trim().parse::<f32>().ok().map(|v| v * 1000.0);
    }
    if t == "0" {
        return Some(0.0);
    }
    None
}

pub fn parse_transition_timing(s: &str) -> Option<TransitionTiming> {
    let t = s.trim().to_ascii_lowercase();
    let args = |body: &str| -> Vec<f32> {
        crate::values::split_commas(body)
            .iter()
            .filter_map(|a| a.trim().parse::<f32>().ok())
            .collect()
    };
    if t == "ease" {
        Some(TransitionTiming::Ease)
    } else if t == "linear" {
        Some(TransitionTiming::Linear)
    } else if t == "ease-in" {
        Some(TransitionTiming::EaseIn)
    } else if t == "ease-out" {
        Some(TransitionTiming::EaseOut)
    } else if t == "ease-in-out" {
        Some(TransitionTiming::EaseInOut)
    } else if t == "step-start" {
        Some(TransitionTiming::Steps(1, true))
    } else if t == "step-end" {
        Some(TransitionTiming::Steps(1, false))
    } else if let Some(body) = t.strip_prefix("cubic-bezier(").and_then(|b| b.strip_suffix(')')) {
        let a = args(body);
        if a.len() == 4 {
            Some(TransitionTiming::CubicBezier(a[0], a[1], a[2], a[3]))
        } else {
            None
        }
    } else if let Some(body) = t.strip_prefix("steps(").and_then(|b| b.strip_suffix(')')) {
        let parts: Vec<&str> = body.split(',').map(|p| p.trim()).collect();
        let n: u32 = parts.first().and_then(|p| p.parse().ok())?;
        let pos = parts.get(1).copied().unwrap_or("end");
        let start = matches!(pos, "start" | "jump-start");
        Some(TransitionTiming::Steps(n.max(1), start))
    } else {
        None
    }
}

impl ComputedStyle {
    /// The transition entry that applies to one canonical property, if any
    /// with a non-zero duration. Lists repeat cyclically as CSS specifies.
    pub fn transition_for(&self, key: &str) -> Option<(f32, f32, TransitionTiming)> {
        let default_props = ["all".to_string()];
        let props: &[String] = if self.transition_properties.is_empty() {
            &default_props
        } else {
            &self.transition_properties
        };
        let idx = props.iter().position(|p| {
            p == "all"
                || p == key
                || (key == "background-color" && p == "background")
                || (key.starts_with("margin-") && p == "margin")
                || (key.starts_with("padding-") && p == "padding")
                || (key.ends_with("-color") && p == "border-color" && key.starts_with("border-"))
                || (key.starts_with("border-") && matches!(p.as_str(), "border" | "border-width" | "border-color"))
                || (matches!(key, "top" | "right" | "bottom" | "left") && p == "inset")
        })?;
        let cyc = |len: usize| if len == 0 { 0 } else { idx % len };
        let dur = self.transition_durations.get(cyc(self.transition_durations.len())).copied().unwrap_or(0.0);
        let delay = self.transition_delays.get(cyc(self.transition_delays.len())).copied().unwrap_or(0.0);
        let timing = self.transition_timings.get(cyc(self.transition_timings.len())).copied().unwrap_or(TransitionTiming::Ease);
        if dur > 0.0 {
            Some((dur, delay.max(0.0), timing))
        } else {
            None
        }
    }
}

/// Canonical property names whose values can be interpolated, limited to
/// what the paint and layout engines already store on ComputedStyle.
pub fn changed_transition_properties(from: &ComputedStyle, to: &ComputedStyle) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |k: &str| out.push(k.to_string());
    if from.opacity != to.opacity { push("opacity"); }
    if from.transform != to.transform { push("transform"); }
    if from.color != to.color { push("color"); }
    if from.background_color != to.background_color { push("background-color"); }
    if from.border_radius != to.border_radius { push("border-radius"); }
    for (i, side) in ["top", "right", "bottom", "left"].iter().enumerate() {
        if from.border_color[i] != to.border_color[i] { push(&format!("border-{side}-color")); }
    }
    if from.width != to.width { push("width"); }
    if from.height != to.height { push("height"); }
    if from.min_width != to.min_width { push("min-width"); }
    if from.min_height != to.min_height { push("min-height"); }
    if from.max_width != to.max_width { push("max-width"); }
    if from.max_height != to.max_height { push("max-height"); }
    if from.top != to.top { push("top"); }
    if from.right != to.right { push("right"); }
    if from.bottom != to.bottom { push("bottom"); }
    if from.left != to.left { push("left"); }
    for (i, side) in ["top", "right", "bottom", "left"].iter().enumerate() {
        let a = [from.margin.top, from.margin.right, from.margin.bottom, from.margin.left][i];
        let b = [to.margin.top, to.margin.right, to.margin.bottom, to.margin.left][i];
        if a != b { push(&format!("margin-{side}")); }
        let a = [from.padding.top, from.padding.right, from.padding.bottom, from.padding.left][i];
        let b = [to.padding.top, to.padding.right, to.padding.bottom, to.padding.left][i];
        if a != b { push(&format!("padding-{side}")); }
        let a = [from.border_width.top, from.border_width.right, from.border_width.bottom, from.border_width.left][i];
        let b = [to.border_width.top, to.border_width.right, to.border_width.bottom, to.border_width.left][i];
        if a != b { push(&format!("border-{side}-width")); }
    }
    if (from.font_size - to.font_size).abs() > 1e-6 { push("font-size"); }
    if (from.letter_spacing - to.letter_spacing).abs() > 1e-6 { push("letter-spacing"); }
    out
}

fn lerp_f32(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    let ch = |x: u8, y: u8| -> u8 {
        (x as f32 + (y as f32 - x as f32) * t).clamp(0.0, 255.0).round() as u8
    };
    Color { r: ch(a.r, b.r), g: ch(a.g, b.g), b: ch(a.b, b.b), a: ch(a.a, b.a) }
}

fn lerp_length(a: Length, b: Length, t: f32) -> Length {
    use Length::*;
    if a == b {
        return b;
    }
    match (a, b) {
        (Px(x), Px(y)) => Px(lerp_f32(x, y, t)),
        (Percent(x), Percent(y)) => Percent(lerp_f32(x, y, t)),
        (Calc { px: p1, pct: q1 }, Calc { px: p2, pct: q2 }) => {
            Calc { px: lerp_f32(p1, p2, t), pct: lerp_f32(q1, q2, t) }
        }
        (Px(x), Percent(y)) => Calc { px: x * (1.0 - t), pct: y * t },
        (Percent(x), Px(y)) => Calc { px: y * t, pct: x * (1.0 - t) },
        (Calc { px: p, pct: q }, Px(y)) => Calc { px: lerp_f32(p, y, t), pct: q * (1.0 - t) },
        (Px(x), Calc { px: p, pct: q }) => Calc { px: lerp_f32(x, p, t), pct: q * t },
        (Calc { px: p, pct: q }, Percent(y)) => Calc { px: p * (1.0 - t), pct: lerp_f32(q, y, t) },
        (Percent(x), Calc { px: p, pct: q }) => Calc { px: p * t, pct: lerp_f32(x, q, t) },
        _ => b,
    }
}

fn lerp_transform(a: &Transform2D, b: &Transform2D, t: f32) -> Transform2D {
    Transform2D {
        a: lerp_f32(a.a, b.a, t),
        b: lerp_f32(a.b, b.b, t),
        c: lerp_f32(a.c, b.c, t),
        d: lerp_f32(a.d, b.d, t),
        e: lerp_f32(a.e, b.e, t),
        f: lerp_f32(a.f, b.f, t),
        ew: lerp_f32(a.ew, b.ew, t),
        eh: lerp_f32(a.eh, b.eh, t),
        fw: lerp_f32(a.fw, b.fw, t),
        fh: lerp_f32(a.fh, b.fh, t),
    }
}

/// Writes the interpolated value of `key` from `from` to `to` into `out`.
pub fn apply_interpolated_property(out: &mut ComputedStyle, key: &str, from: &ComputedStyle, to: &ComputedStyle, t: f32) {
    let t = t.clamp(0.0, 1.0);
    match key {
        "opacity" => out.opacity = lerp_f32(from.opacity, to.opacity, t).clamp(0.0, 1.0),
        "transform" => {
            out.transform = match (from.transform, to.transform) {
                (Some(a), Some(b)) => Some(lerp_transform(&a, &b, t)),
                (None, Some(b)) => Some(lerp_transform(&Transform2D::IDENTITY, &b, t)),
                (Some(a), None) => Some(lerp_transform(&a, &Transform2D::IDENTITY, t)),
                _ => to.transform,
            };
            Rc::make_mut(&mut out.extras).transform_functions = if t <= 0.0 {
                from.transform_functions.clone()
            } else if t >= 1.0 {
                to.transform_functions.clone()
            } else {
                // A later additive animation composes with this value, so
                // keep a function list whose matrix matches the interpolated
                // transform instead of either endpoint's list.
                match out.transform {
                    Some(m) => vec![TransformFunction::Matrix([m.a, m.b, m.c, m.d, m.e, m.f])],
                    None => Vec::new(),
                }
            };
        }
        "color" => out.color = lerp_color(from.color, to.color, t),
        "background-color" => out.background_color = lerp_color(from.background_color, to.background_color, t),
        "border-radius" => out.border_radius = lerp_f32(from.border_radius, to.border_radius, t),
        "width" => out.width = lerp_length(from.width, to.width, t),
        "height" => out.height = lerp_length(from.height, to.height, t),
        "min-width" => out.min_width = lerp_length(from.min_width, to.min_width, t),
        "min-height" => out.min_height = lerp_length(from.min_height, to.min_height, t),
        "max-width" => out.max_width = lerp_length(from.max_width, to.max_width, t),
        "max-height" => out.max_height = lerp_length(from.max_height, to.max_height, t),
        "top" => out.top = lerp_length(from.top, to.top, t),
        "right" => out.right = lerp_length(from.right, to.right, t),
        "bottom" => out.bottom = lerp_length(from.bottom, to.bottom, t),
        "left" => out.left = lerp_length(from.left, to.left, t),
        "font-size" => out.font_size = lerp_f32(from.font_size, to.font_size, t),
        "letter-spacing" => out.letter_spacing = lerp_f32(from.letter_spacing, to.letter_spacing, t),
        k if k.starts_with("border-") && k.ends_with("-color") => {
            let i = match k.split('-').nth(1) { Some("top") => 0, Some("right") => 1, Some("bottom") => 2, _ => 3 };
            out.border_color[i] = lerp_color(from.border_color[i], to.border_color[i], t);
        }
        k if k.starts_with("margin-") => {
            let v = match k { "margin-top" => lerp_length(from.margin.top, to.margin.top, t), "margin-right" => lerp_length(from.margin.right, to.margin.right, t), "margin-bottom" => lerp_length(from.margin.bottom, to.margin.bottom, t), _ => lerp_length(from.margin.left, to.margin.left, t) };
            match k { "margin-top" => out.margin.top = v, "margin-right" => out.margin.right = v, "margin-bottom" => out.margin.bottom = v, _ => out.margin.left = v }
        }
        k if k.starts_with("padding-") => {
            let v = match k { "padding-top" => lerp_length(from.padding.top, to.padding.top, t), "padding-right" => lerp_length(from.padding.right, to.padding.right, t), "padding-bottom" => lerp_length(from.padding.bottom, to.padding.bottom, t), _ => lerp_length(from.padding.left, to.padding.left, t) };
            match k { "padding-top" => out.padding.top = v, "padding-right" => out.padding.right = v, "padding-bottom" => out.padding.bottom = v, _ => out.padding.left = v }
        }
        k if k.starts_with("border-") && k.ends_with("-width") => {
            let v = match k { "border-top-width" => lerp_length(from.border_width.top, to.border_width.top, t), "border-right-width" => lerp_length(from.border_width.right, to.border_width.right, t), "border-bottom-width" => lerp_length(from.border_width.bottom, to.border_width.bottom, t), _ => lerp_length(from.border_width.left, to.border_width.left, t) };
            match k { "border-top-width" => out.border_width.top = v, "border-right-width" => out.border_width.right = v, "border-bottom-width" => out.border_width.bottom = v, _ => out.border_width.left = v }
        }
        _ => {}
    }
}

/// Adds two lengths for additive/accumulative animation composition.
pub fn add_lengths(a: Length, b: Length) -> Length {
    use Length::*;
    match (a, b) {
        (Px(x), Px(y)) => Px(x + y),
        (Percent(x), Percent(y)) => Percent(x + y),
        (Calc { px: p1, pct: q1 }, Calc { px: p2, pct: q2 }) => {
            Calc { px: p1 + p2, pct: q1 + q2 }
        }
        (Px(x), Percent(y)) | (Percent(y), Px(x)) => Calc { px: x, pct: y },
        (Px(x), Calc { px: p, pct: q }) | (Calc { px: p, pct: q }, Px(x)) => {
            Calc { px: x + p, pct: q }
        }
        (Percent(x), Calc { px: p, pct: q }) | (Calc { px: p, pct: q }, Percent(x)) => {
            Calc { px: p, pct: x + q }
        }
        _ => b,
    }
}

/// Premultiplied additive colour combination (CSS Color 4).
pub fn add_colors(a: Color, b: Color) -> Color {
    let aa = a.a as f32 / 255.0;
    let ba = b.a as f32 / 255.0;
    let oa = (aa + ba).min(1.0);
    if oa <= 1e-6 {
        return Color::TRANSPARENT;
    }
    let mix = |x: u8, y: u8| -> u8 {
        (((x as f32 * aa) + (y as f32 * ba)) / oa).clamp(0.0, 255.0).round() as u8
    };
    Color {
        r: mix(a.r, b.r),
        g: mix(a.g, b.g),
        b: mix(a.b, b.b),
        a: (oa * 255.0).round() as u8,
    }
}

/// Combines transform function lists: `add` concatenates (base then effect),
/// `accumulate` adds matching functions and falls back to concatenation.
pub fn combine_transform_functions(
    base: &[TransformFunction],
    effect: &[TransformFunction],
    op: CompositeOperation,
) -> Vec<TransformFunction> {
    if op == CompositeOperation::Accumulate
        && !base.is_empty()
        && base.len() == effect.len()
        && base.iter().zip(effect.iter()).all(|(a, b)| {
            matches!(
                (a, b),
                (TransformFunction::Translate { .. }, TransformFunction::Translate { .. })
                    | (TransformFunction::Scale(..), TransformFunction::Scale(..))
                    | (TransformFunction::Rotate(..), TransformFunction::Rotate(..))
                    | (TransformFunction::Skew(..), TransformFunction::Skew(..))
                    | (TransformFunction::Matrix(..), TransformFunction::Matrix(..))
            )
        })
    {
        let mut out = Vec::with_capacity(base.len());
        for (a, b) in base.iter().zip(effect.iter()) {
            out.push(match (a, b) {
                (
                    TransformFunction::Translate { x: x1, y: y1 },
                    TransformFunction::Translate { x: x2, y: y2 },
                ) => TransformFunction::Translate {
                    x: add_lengths(*x1, *x2),
                    y: add_lengths(*y1, *y2),
                },
                (TransformFunction::Scale(x1, y1), TransformFunction::Scale(x2, y2)) => {
                    TransformFunction::Scale(x1 * x2, y1 * y2)
                }
                (TransformFunction::Rotate(a1), TransformFunction::Rotate(a2)) => {
                    TransformFunction::Rotate(a1 + a2)
                }
                (TransformFunction::Skew(x1, y1), TransformFunction::Skew(x2, y2)) => {
                    TransformFunction::Skew(x1 + x2, y1 + y2)
                }
                (TransformFunction::Matrix(m1), TransformFunction::Matrix(m2)) => {
                    let t1 = Transform2D::new(m1[0], m1[1], m1[2], m1[3], m1[4], m1[5]);
                    let t2 = Transform2D::new(m2[0], m2[1], m2[2], m2[3], m2[4], m2[5]);
                    let t = t1.multiply(&t2);
                    TransformFunction::Matrix([t.a, t.b, t.c, t.d, t.e, t.f])
                }
                _ => unreachable!(),
            });
        }
        return out;
    }
    let mut out = base.to_vec();
    out.extend(effect.iter().cloned());
    out
}

/// Applies `add`/`accumulate` for one canonical property, combining the
/// underlying `base` value with the keyframe's `declared` value.
pub fn apply_composite_property(
    out: &mut ComputedStyle,
    base: &ComputedStyle,
    declared: &ComputedStyle,
    key: &str,
    op: CompositeOperation,
) {
    if op == CompositeOperation::Replace {
        return;
    }
    match key {
        "opacity" => out.opacity = (base.opacity + declared.opacity).clamp(0.0, 1.0),
        "transform" => {
            let funcs = combine_transform_functions(
                &base.transform_functions,
                &declared.transform_functions,
                op,
            );
            out.transform = transform_functions_matrix(&funcs);
            Rc::make_mut(&mut out.extras).transform_functions = funcs;
        }
        "color" => out.color = add_colors(base.color, declared.color),
        "background-color" => {
            out.background_color = add_colors(base.background_color, declared.background_color)
        }
        "border-radius" => out.border_radius += declared.border_radius,
        "font-size" => out.font_size += declared.font_size,
        "letter-spacing" => out.letter_spacing += declared.letter_spacing,
        k if k.starts_with("border-") && k.ends_with("-color") => {
            let i = match k.split('-').nth(1) {
                Some("top") => 0,
                Some("right") => 1,
                Some("bottom") => 2,
                _ => 3,
            };
            out.border_color[i] = add_colors(base.border_color[i], declared.border_color[i]);
        }
        k => {
            let base_len = match k {
                "width" => Some(base.width),
                "height" => Some(base.height),
                "min-width" => Some(base.min_width),
                "min-height" => Some(base.min_height),
                "max-width" => Some(base.max_width),
                "max-height" => Some(base.max_height),
                "top" => Some(base.top),
                "right" => Some(base.right),
                "bottom" => Some(base.bottom),
                "left" => Some(base.left),
                "margin-top" => Some(base.margin.top),
                "margin-right" => Some(base.margin.right),
                "margin-bottom" => Some(base.margin.bottom),
                "margin-left" => Some(base.margin.left),
                "padding-top" => Some(base.padding.top),
                "padding-right" => Some(base.padding.right),
                "padding-bottom" => Some(base.padding.bottom),
                "padding-left" => Some(base.padding.left),
                "border-top-width" => Some(base.border_width.top),
                "border-right-width" => Some(base.border_width.right),
                "border-bottom-width" => Some(base.border_width.bottom),
                "border-left-width" => Some(base.border_width.left),
                _ => None,
            };
            let decl_len = match k {
                "width" => Some(declared.width),
                "height" => Some(declared.height),
                "min-width" => Some(declared.min_width),
                "min-height" => Some(declared.min_height),
                "max-width" => Some(declared.max_width),
                "max-height" => Some(declared.max_height),
                "top" => Some(declared.top),
                "right" => Some(declared.right),
                "bottom" => Some(declared.bottom),
                "left" => Some(declared.left),
                "margin-top" => Some(declared.margin.top),
                "margin-right" => Some(declared.margin.right),
                "margin-bottom" => Some(declared.margin.bottom),
                "margin-left" => Some(declared.margin.left),
                "padding-top" => Some(declared.padding.top),
                "padding-right" => Some(declared.padding.right),
                "padding-bottom" => Some(declared.padding.bottom),
                "padding-left" => Some(declared.padding.left),
                "border-top-width" => Some(declared.border_width.top),
                "border-right-width" => Some(declared.border_width.right),
                "border-bottom-width" => Some(declared.border_width.bottom),
                "border-left-width" => Some(declared.border_width.left),
                _ => None,
            };
            if let (Some(a), Some(b)) = (base_len, decl_len) {
                let v = add_lengths(a, b);
                match k {
                    "width" => out.width = v,
                    "height" => out.height = v,
                    "min-width" => out.min_width = v,
                    "min-height" => out.min_height = v,
                    "max-width" => out.max_width = v,
                    "max-height" => out.max_height = v,
                    "top" => out.top = v,
                    "right" => out.right = v,
                    "bottom" => out.bottom = v,
                    "left" => out.left = v,
                    "margin-top" => out.margin.top = v,
                    "margin-right" => out.margin.right = v,
                    "margin-bottom" => out.margin.bottom = v,
                    "margin-left" => out.margin.left = v,
                    "padding-top" => out.padding.top = v,
                    "padding-right" => out.padding.right = v,
                    "padding-bottom" => out.padding.bottom = v,
                    "padding-left" => out.padding.left = v,
                    "border-top-width" => out.border_width.top = v,
                    "border-right-width" => out.border_width.right = v,
                    "border-bottom-width" => out.border_width.bottom = v,
                    "border-left-width" => out.border_width.left = v,
                    _ => {}
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct StyleCtx {
    pub font_size: f32,
    pub root_font_size: f32,
    pub viewport: Size,
    pub current_color: Color,
    pub base_url: Url,
    pub prefers_dark: bool,
    pub color_profiles: ColorProfiles,
}

impl ComputedStyle {
    /// True when `self` and `other` lay out identically: they differ at most
    /// in properties that only change pixels (colors, backgrounds, borders'
    /// colors and radii, shadows, cursor). A scroll-spy that recolors the
    /// active link then repaints instead of re-running layout for the page.
    /// Cheap fingerprint used to bucket interned computed styles. It need not
    /// be collision-free: interning always confirms candidates with `==`.
    pub fn fingerprint(&self) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325;
        let mut mix = |x: u64| { h ^= x; h = h.wrapping_mul(0x100000001b3); };
        fn len(mix: &mut dyn FnMut(u64), l: Length) {
            match l {
                Length::Auto => mix(1),
                Length::Px(v) => { mix(2); mix(v.to_bits() as u64); }
                Length::Percent(v) => { mix(3); mix(v.to_bits() as u64); }
                Length::Calc { px, pct } => { mix(4); mix(px.to_bits() as u64); mix(pct.to_bits() as u64); }
                Length::Clamped { min, max, px, pct } => { mix(5); mix(min.to_bits() as u64); mix(max.to_bits() as u64); mix(px.to_bits() as u64); mix(pct.to_bits() as u64); }
                Length::ClampPct { lo, hi, px } => { mix(6); mix(lo.to_bits() as u64); mix(hi.to_bits() as u64); mix(px.to_bits() as u64); }
                Length::MaxContent => mix(7), Length::MinContent => mix(8), Length::FitContent => mix(9),
            }
        }
        mix(self.display as u64);
        mix(self.position as u64);
        mix(self.float as u64);
        mix(self.clear as u64);
        mix(self.box_sizing as u64);
        mix(self.overflow_x as u64);
        mix(self.overflow_y as u64);
        mix(self.flex_direction as u64);
        mix(self.flex_wrap as u64);
        mix(self.justify_content as u64);
        mix(self.align_items as u64);
        mix(self.font_size.to_bits() as u64);
        mix(self.font_weight as u64);
        mix(self.opacity.to_bits() as u64);
        mix(self.z_index as u64);
        mix(self.border_radius.to_bits() as u64);
        mix(self.flex_grow.to_bits() as u64);
        mix(self.flex_shrink.to_bits() as u64);
        mix(self.order as u64);
        for l in [self.width, self.height, self.min_width, self.max_width, self.min_height, self.max_height,
                  self.top, self.right, self.bottom, self.left, self.flex_basis, self.row_gap, self.column_gap] { len(&mut mix, l); }
        for e in [self.margin, self.padding, self.border_width] {
            for l in [e.top, e.right, e.bottom, e.left] { len(&mut mix, l); }
        }
        for v in [self.border_color[0].r as u64, self.border_color[0].g as u64, self.border_color[0].b as u64, self.border_color[0].a as u64,
                  self.color.r as u64, self.color.g as u64, self.color.b as u64, self.color.a as u64] { mix(v); }
        h
    }

    pub fn same_layout(&self, other: &ComputedStyle) -> bool {
        let mut c = other.clone();
        let sx = &*self.extras;
        let ex = Rc::make_mut(&mut c.extras);
        ex.background_layers = sx.background_layers.clone();
        ex.background_repeats = sx.background_repeats.clone();
        ex.background_sizes = sx.background_sizes.clone();
        ex.background_positions = sx.background_positions.clone();
        ex.background_origins = sx.background_origins.clone();
        ex.box_shadows = sx.box_shadows.clone();
        ex.mask_image = sx.mask_image.clone();
        ex.mask_size = sx.mask_size;
        ex.mask_position = sx.mask_position;
        ex.mask_repeat = sx.mask_repeat;
        ex.transition_properties = sx.transition_properties.clone();
        ex.transition_durations = sx.transition_durations.clone();
        ex.transition_delays = sx.transition_delays.clone();
        ex.transition_timings = sx.transition_timings.clone();
        ex.animation_names = sx.animation_names.clone();
        ex.animation_durations = sx.animation_durations.clone();
        ex.animation_delays = sx.animation_delays.clone();
        ex.animation_iteration_counts = sx.animation_iteration_counts.clone();
        ex.animation_directions = sx.animation_directions.clone();
        ex.animation_fill_modes = sx.animation_fill_modes.clone();
        ex.animation_play_states = sx.animation_play_states.clone();
        ex.animation_timings = sx.animation_timings.clone();
        ex.animation_timelines = sx.animation_timelines.clone();
        ex.animation_range_starts = sx.animation_range_starts.clone();
        ex.animation_range_ends = sx.animation_range_ends.clone();
        c.color = self.color;
        c.border_color = self.border_color;
        c.border_radius = self.border_radius;
        c.background_color = self.background_color;
        c.background_position = self.background_position;
        c.background_clip = self.background_clip;
        c.cursor = self.cursor;
        c.text_decoration_color = self.text_decoration_color;
        c.custom_properties = self.custom_properties.clone();
        c == *self
    }

}

impl ComputedStyle {
    /// Sets a custom property, copying the shared map only when the value
    /// actually changes (`* { --tw-ring-offset-width: 0px }` re-declares the
    /// inherited value on every element).
    pub fn set_custom_property(&mut self, name: String, value: String) {
        if self.custom_properties.get(&name) != Some(&value) {
            std::rc::Rc::make_mut(&mut self.custom_properties).insert(name, value);
        }
    }
}

impl ComputedStyle {
    pub fn initial() -> ComputedStyle {
        ComputedStyle {
            display: Display::Inline,
            flow_root: false,
            position: Position::Static,
            float: Float::None,
            clear: Clear::None,
            width: Length::Auto,
            height: Length::Auto,
            size_declared: 0,
            min_width: Length::Auto,
            max_width: Length::Auto,
            min_height: Length::Auto,
            max_height: Length::Auto,
            margin: EdgesLength::zero(),
            padding: EdgesLength::zero(),
            border_width: EdgesLength::zero(),
            border_style: [BorderStyle::None; 4],
            border_color: [Color::BLACK; 4],
            border_radius: 0.0,
            box_sizing: BoxSizing::ContentBox,
            aspect_ratio: None,
            top: Length::Auto,
            right: Length::Auto,
            bottom: Length::Auto,
            left: Length::Auto,
            z_index: 0,
            z_index_auto: true,
            opacity: 1.0,
            overflow_x: Overflow::Visible,
            overflow_y: Overflow::Visible,
            clip_hidden: false,
            flex_direction: FlexDirection::Row,
            flex_wrap: FlexWrap::NoWrap,
            justify_content: Align::Start,
            align_items: Align::Stretch,
            align_content: Align::Stretch,
            align_self: Align::Auto,
            justify_items: Align::Stretch,
            justify_self: Align::Auto,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: Length::Auto,
            order: 0,
            column_count: 0,
            column_width: None,
            column_gap_normal: true,
            row_gap: Length::ZERO,
            column_gap: Length::ZERO,
            grid_auto_flow: GridAutoFlow::Row,
            grid_column_start: GridPlacement::Auto,
            grid_column_end: GridPlacement::Auto,
            grid_row_start: GridPlacement::Auto,
            grid_row_end: GridPlacement::Auto,
            color: Color::rgb(0, 0, 0),
            font_size: 16.0,
            font_size_medium: true,
            font_size_medium_resolved: false,
            font_weight: 400,
            font_style: FontStyle::Normal,
            appearance_none: false,
            line_height: 19.2,
            line_height_factor: Some(1.2),
            line_height_normal: true,
            line_height_unitless: false,
            dark_scheme: false,
            container_type: ContainerType::Normal,
            contain_layout: false,
            scrollbar_gutter_stable: false,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            text_align: TextAlign::Start,
            object_fit: ObjectFit::Fill,
            object_position: (Length::percent(50.0), Length::percent(50.0)),
            text_decoration: TextDecoration::None,
            text_decoration_color: None,
            text_transform: TextTransform::None,
            text_indent: 0.0,
            white_space: WhiteSpace::Normal,
            user_select: UserSelect::Auto,
            word_break: WordBreak::Normal,
            overflow_wrap: OverflowWrap::Normal,
            break_before: BreakPage::Auto,
            break_after: BreakPage::Auto,
            break_inside_avoid: false,
            direction: Direction::Ltr,
            vertical_align: VerticalAlign::Baseline,
            background_color: Color::TRANSPARENT,
            background_clip: BackgroundClip::BorderBox,
            background_position: (Length::percent(0.0), Length::percent(0.0)),
            background_fixed: false,
            list_style_type: ListStyleType::Disc,
            list_style_position: ListStylePosition::Outside,
            border_collapse: false,
            border_spacing: 0.0,
            table_layout: TableLayout::Auto,
            visibility: Visibility::Visible,
            cursor: Cursor::Auto,
            transform: None,
            transform_origin: (Length::percent(50.0), Length::percent(50.0)),
            custom_properties: std::rc::Rc::new(HashMap::new()),
            extras: StyleExtras::empty(),
        }
    }

    /// The repeat style for layer `i`. CSS lists repeat cyclically, and an
    /// empty list means the initial `repeat`.
    pub fn background_repeat_at(&self, i: usize) -> BackgroundRepeat {
        if self.background_repeats.is_empty() {
            BackgroundRepeat::Repeat
        } else {
            self.background_repeats[i % self.background_repeats.len()]
        }
    }

    /// The size for layer `i`. CSS lists repeat cyclically, and an empty list
    /// means the initial `auto`.
    /// The positioning area for layer `i`. CSS defaults it to the padding
    /// box; the border box is used for layers that explicitly ask for it.
    pub fn background_origin_at(&self, i: usize) -> BackgroundOrigin {
        if self.background_origins.is_empty() {
            BackgroundOrigin::PaddingBox
        } else {
            self.background_origins[i % self.background_origins.len()]
        }
    }

    /// The position for layer `i`. Lists repeat cyclically.
    pub fn background_position_at(&self, i: usize) -> (Length, Length) {
        if self.background_positions.is_empty() {
            (Length::percent(0.0), Length::percent(0.0))
        } else {
            self.background_positions[i % self.background_positions.len()]
        }
    }

    pub fn background_size_at(&self, i: usize) -> BackgroundSize {
        if self.background_sizes.is_empty() {
            BackgroundSize::Auto
        } else {
            self.background_sizes[i % self.background_sizes.len()]
        }
    }

    /// Builds the starting style for an element: inherited properties from
    /// the parent, everything else at its initial value.
    pub fn inherit_base(parent: &ComputedStyle) -> ComputedStyle {
        let mut s = ComputedStyle::initial();
        s.color = parent.color;
        Rc::make_mut(&mut s.extras).font_family = parent.font_family.clone();
        s.font_size = parent.font_size;
        s.font_size_medium = parent.font_size_medium;
        s.font_size_medium_resolved = parent.font_size_medium_resolved;
        s.font_weight = parent.font_weight;
        s.font_style = parent.font_style;
        s.line_height = parent.line_height;
        s.line_height_factor = parent.line_height_factor;
        s.line_height_normal = parent.line_height_normal;
        s.line_height_unitless = parent.line_height_unitless;
        s.dark_scheme = parent.dark_scheme;
        if let Some(f) = s.line_height_factor {
            s.line_height = (f * s.font_size).max(1.0);
        }
        s.letter_spacing = parent.letter_spacing;
        s.word_spacing = parent.word_spacing;
        s.text_align = parent.text_align;
        s.text_transform = parent.text_transform;
        s.text_indent = parent.text_indent;
        s.white_space = parent.white_space;
        s.user_select = parent.user_select;
        s.word_break = parent.word_break;
        s.overflow_wrap = parent.overflow_wrap;
        s.direction = parent.direction;
        s.visibility = parent.visibility;
        s.cursor = parent.cursor;
        s.list_style_type = parent.list_style_type;
        s.list_style_position = parent.list_style_position;
        s.border_collapse = parent.border_collapse;
        s.border_spacing = parent.border_spacing;
        s.custom_properties = parent.custom_properties.clone();
        s
    }

    pub fn border_edges_width(&self) -> Edges {
        let get = |i: usize| {
            if self.border_style[i].visible() {
                self.border_width.get(i)
            } else {
                0.0
            }
        };
        Edges::new(get(0), get(1), get(2), get(3))
    }

    pub fn is_visible(&self) -> bool {
        self.display != Display::None && self.visibility != Visibility::Hidden && self.opacity > 0.0
    }

    pub fn clips_children(&self) -> bool {
        self.overflow_x.clips() || self.overflow_y.clips()
    }

    pub fn font_size_px(&self) -> f32 {
        self.font_size.max(1.0)
    }

    /// Chromium's fixed-pitch default: a monospace family whose size is still
    /// the `medium` keyword computes 13px, while ordinary medium text computes
    /// 16px. An explicit length on this element or an ancestor opts out.
    pub fn resolve_medium_monospace(&mut self) {
        if !self.font_size_medium || self.font_size_medium_resolved {
            return;
        }
        // Only the generic keyword itself gets the fixed default. A family
        // list such as `plexMono, monospace` uses the downloaded face when it
        // loaded, so Chromium keeps the inherited size; testing every list
        // member made Tailwind's 14px code blocks 11.375px.
        let first = self.font_family.split(',').next().unwrap_or("").trim();
        let generic_mono = first
            .trim_matches('"')
            .trim_matches('\'')
            .eq_ignore_ascii_case("monospace");
        if !generic_mono {
            return;
        }
        // `medium` is 16px for ordinary text; a relative size was already
        // resolved against that base, so scale it to the 13px fixed base.
        self.font_size *= 13.0 / 16.0;
        self.font_size_medium_resolved = true;
        if let Some(f) = self.line_height_factor {
            self.line_height = (f * self.font_size).max(1.0);
        }
    }

    /// Applies one declaration. Returns true when the property is supported.
    /// `font-size` must be applied before other properties (handled by the
    /// cascade) so that relative units resolve correctly.
    pub fn apply(&mut self, name: &str, value: &str, ctx: &StyleCtx) -> bool {
        let v = value.trim();
        if v.is_empty() {
            return true;
        }
        // `ch` and `ex` are advances in the element's own font, not the
        // document's: a 16ch heading in a bold variable face is narrower than
        // the same 16ch in the body font.
        crate::values::set_ch_ex_override(crate::values::font_ratios_for(
            &self.font_family,
            self.font_weight,
            self.font_style != FontStyle::Normal,
            self.font_size,
        ));
        if let Some(custom) = name.strip_prefix("--") {
            // Custom properties keep `light-dark()` unresolved: the scheme is
            // decided by the element that actually uses the value.
            self.set_custom_property(format!("--{custom}"), v.to_string());
            return true;
        }
        // `light-dark()` is resolved here, before any property parses its
        // value, so colours, gradients, shadows and borders all see it.
        let resolved;
        let v = if v.contains("light-dark(") {
            resolved = resolve_light_dark(v, self.dark_scheme);
            resolved.as_str()
        } else {
            v
        };
        let len = |text: &str| parse_length(text, self.font_size, ctx.root_font_size, ctx.viewport);
        let col = |text: &str| {
            parse_color_value_with_profiles(text, self.color, &ctx.color_profiles)
        };
        let vp = ctx.viewport;
        match name {
            "display" => {
                let words: Vec<&str> = v.split_whitespace().collect();
                if let Some(d) = Display::parse_multi(&words) {
                    self.display = d;
                    self.flow_root =
                        words.iter().any(|w| w.eq_ignore_ascii_case("flow-root"));
                }
            }
            "position" => {
                if let Some(p) = Position::parse(v) {
                    self.position = p;
                }
            }
            "float" => {
                if let Some(f) = Float::parse(v) {
                    self.float = f;
                }
            }
            "clear" => {
                if let Some(c) = Clear::parse(v) {
                    self.clear = c;
                }
            }
            "aspect-ratio" => {
                let mut parts = v.split('/');
                let w = parts.next().unwrap_or("").trim().parse::<f32>().ok();
                let h = parts.next().map(|p| p.trim().parse::<f32>().ok()).unwrap_or(Some(1.0));
                self.aspect_ratio = match (w, h) {
                    (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some((w, h)),
                    _ => None,
                };
            }
            "box-sizing" => match v {
                "border-box" => self.box_sizing = BoxSizing::BorderBox,
                "content-box" => self.box_sizing = BoxSizing::ContentBox,
                _ => {}
            },
            "width" | "height" => {
                if let Some(af) = parse_anchor_size_func(v, self.font_size, ctx.root_font_size, vp) {
                    let fallback = af.fallback.unwrap_or(Length::Auto);
                    if name == "width" {
                        self.width = fallback;
                        Rc::make_mut(&mut self.extras).width_anchor_size = Some(af);
                        self.size_declared |= 1;
                    } else {
                        self.height = fallback;
                        Rc::make_mut(&mut self.extras).height_anchor_size = Some(af);
                        self.size_declared |= 2;
                    }
                } else if let Some(l) = intrinsic_size_keyword(v).or_else(|| len(v)) {
                    if name == "width" {
                        self.width = l;
                        Rc::make_mut(&mut self.extras).width_anchor_size = None;
                        self.size_declared |= 1;
                    } else {
                        self.height = l;
                        Rc::make_mut(&mut self.extras).height_anchor_size = None;
                        self.size_declared |= 2;
                    }
                }
            }
            "min-width" => {
                if let Some(af) = parse_anchor_size_func(v, self.font_size, ctx.root_font_size, vp) {
                    self.min_width = af.fallback.unwrap_or(Length::Auto);
                    Rc::make_mut(&mut self.extras).min_width_anchor_size = Some(af);
                } else {
                    if let Some(l) = intrinsic_size_keyword(v).or_else(|| len(v)) {
                        self.min_width = l;
                    }
                    Rc::make_mut(&mut self.extras).min_width_anchor_size = None;
                }
            }
            "max-width" => {
                if let Some(af) = parse_anchor_size_func(v, self.font_size, ctx.root_font_size, vp) {
                    self.max_width = af.fallback.unwrap_or(Length::Auto);
                    Rc::make_mut(&mut self.extras).max_width_anchor_size = Some(af);
                } else {
                    if v == "none" {
                        self.max_width = Length::Auto;
                    } else if let Some(l) = intrinsic_size_keyword(v).or_else(|| len(v)) {
                        self.max_width = l;
                    }
                    Rc::make_mut(&mut self.extras).max_width_anchor_size = None;
                }
            }
            "min-height" => {
                if let Some(af) = parse_anchor_size_func(v, self.font_size, ctx.root_font_size, vp) {
                    self.min_height = af.fallback.unwrap_or(Length::Auto);
                    Rc::make_mut(&mut self.extras).min_height_anchor_size = Some(af);
                } else {
                    if let Some(l) = len(v) {
                        self.min_height = l;
                    }
                    Rc::make_mut(&mut self.extras).min_height_anchor_size = None;
                }
            }
            "max-height" => {
                if let Some(af) = parse_anchor_size_func(v, self.font_size, ctx.root_font_size, vp) {
                    self.max_height = af.fallback.unwrap_or(Length::Auto);
                    Rc::make_mut(&mut self.extras).max_height_anchor_size = Some(af);
                } else {
                    if v == "none" {
                        self.max_height = Length::Auto;
                    } else if let Some(l) = len(v) {
                        self.max_height = l;
                    }
                    Rc::make_mut(&mut self.extras).max_height_anchor_size = None;
                }
            }
            "margin" => {
                let parts = split_top_level_ws(v);
                if !parts.is_empty() && parts.len() <= 4 {
                    let mut vals: Vec<(Length, Option<AnchorFunc>)> = Vec::new();
                    for p in parts.iter().copied() {
                        if p.trim().starts_with("anchor(") {
                            if let Some(f) = parse_anchor_func(p, self.font_size, ctx.root_font_size, vp) {
                                vals.push((f.fallback.unwrap_or(Length::Px(0.0)), Some(f)));
                            }
                        } else if let Some(l) = len(p) {
                            vals.push((l, None));
                        }
                    }
                    if vals.len() == parts.len() {
                        let idx = |i: usize| match vals.len() { 1 => 0, 2 => i % 2, 3 => if i == 3 { 1 } else { i }, _ => i };
                        let sides = [idx(0), idx(1), idx(2), idx(3)];
                        self.margin = EdgesLength {
                            top: vals[sides[0]].0,
                            right: vals[sides[1]].0,
                            bottom: vals[sides[2]].0,
                            left: vals[sides[3]].0,
                        };
                        for (i, s) in sides.iter().enumerate() {
                            Rc::make_mut(&mut self.extras).margin_anchor[i] = vals[*s].1.clone();
                        }
                    }
                }
            }
            "margin-top" | "margin-right" | "margin-bottom" | "margin-left" => {
                let side = match name {
                    "margin-top" => 0,
                    "margin-right" => 1,
                    "margin-bottom" => 2,
                    _ => 3,
                };
                if v.starts_with("anchor(") {
                    if let Some(f) = parse_anchor_func(v, self.font_size, ctx.root_font_size, vp) {
                        let l = f.fallback.unwrap_or(Length::Px(0.0));
                        match side { 0 => self.margin.top = l, 1 => self.margin.right = l, 2 => self.margin.bottom = l, _ => self.margin.left = l }
                        Rc::make_mut(&mut self.extras).margin_anchor[side] = Some(f);
                    }
                } else if let Some(l) = len(v) {
                    match side { 0 => self.margin.top = l, 1 => self.margin.right = l, 2 => self.margin.bottom = l, _ => self.margin.left = l }
                    Rc::make_mut(&mut self.extras).margin_anchor[side] = None;
                }
            }
            "padding" => {
                if let Some(e) = parse_four_lengths(v, self.font_size, ctx.root_font_size, vp) {
                    self.padding = e;
                }
            }
            "padding-top" | "padding-right" | "padding-bottom" | "padding-left" => {
                if let Some(l) = len(v) {
                    match name {
                        "padding-top" => self.padding.top = l,
                        "padding-right" => self.padding.right = l,
                        "padding-bottom" => self.padding.bottom = l,
                        _ => self.padding.left = l,
                    }
                }
            }
            "border-width" => {
                if let Some(e) = parse_four_lengths(v, self.font_size, ctx.root_font_size, vp) {
                    self.border_width = e;
                }
            }
            "border-style" => {
                let parts: Vec<&str> = v.split_whitespace().collect();
                if !parts.is_empty() {
                    let styles: Vec<BorderStyle> = parts.iter().filter_map(|p| BorderStyle::parse(p)).collect();
                    if !styles.is_empty() {
                        let (t, r, b, l) = match styles.len() {
                            1 => (styles[0], styles[0], styles[0], styles[0]),
                            2 => (styles[0], styles[1], styles[0], styles[1]),
                            3 => (styles[0], styles[1], styles[2], styles[1]),
                            _ => (styles[0], styles[1], styles[2], styles[3.min(styles.len() - 1)]),
                        };
                        self.border_style = [t, r, b, l];
                    }
                }
            }
            "border-color" => {
                let parts = split_top_level_ws(v);
                let colors: Vec<Color> = parts.iter().filter_map(|p| col(p)).collect();
                if !colors.is_empty() {
                    let (t, r, b, l) = match colors.len() {
                        1 => (colors[0], colors[0], colors[0], colors[0]),
                        2 => (colors[0], colors[1], colors[0], colors[1]),
                        3 => (colors[0], colors[1], colors[2], colors[1]),
                        _ => (colors[0], colors[1], colors[2], colors[colors.len() - 1]),
                    };
                    self.border_color = [t, r, b, l];
                }
            }
            "border" | "border-top" | "border-right" | "border-bottom" | "border-left" => {
                let sides: Vec<usize> = match name {
                    "border-top" => vec![0],
                    "border-right" => vec![1],
                    "border-bottom" => vec![2],
                    "border-left" => vec![3],
                    _ => vec![0, 1, 2, 3],
                };
                apply_border_shorthand(
                    self,
                    &sides,
                    v,
                    self.font_size,
                    ctx.root_font_size,
                    vp,
                    self.color,
                    &ctx.color_profiles,
                );
            }
            // Logical border sides, mapped to physical ones for the
            // horizontal-tb LTR writing mode this engine supports:
            // block-start = top, block-end = bottom, inline-start = left,
            // inline-end = right.
            "border-block" | "border-inline" | "border-block-start" | "border-block-end"
            | "border-inline-start" | "border-inline-end" => {
                let sides: Vec<usize> = match name {
                    "border-block" => vec![0, 2],
                    "border-inline" => vec![3, 1],
                    "border-block-start" => vec![0],
                    "border-block-end" => vec![2],
                    "border-inline-start" => vec![3],
                    _ => vec![1],
                };
                apply_border_shorthand(
                    self,
                    &sides,
                    v,
                    self.font_size,
                    ctx.root_font_size,
                    vp,
                    self.color,
                    &ctx.color_profiles,
                );
            }
            n if n.starts_with("border-block-") || n.starts_with("border-inline-") => {
                let Some(side) = logical_border_side(n) else {
                    return false;
                };
                if n.ends_with("-width") {
                    if let Some(l) = len(v) {
                        set_edge(&mut self.border_width, side, l);
                    }
                } else if n.ends_with("-style") {
                    if let Some(s) = BorderStyle::parse(v) {
                        self.border_style[side] = s;
                    }
                } else if n.ends_with("-color") {
                    if let Some(c) = col(v) {
                        self.border_color[side] = c;
                    }
                } else {
                    return false;
                }
            }
            "border-radius" => {
                if let Some(l) = parse_length(v.split('/').next().unwrap_or(v).trim(), self.font_size, ctx.root_font_size, vp) {
                    self.border_radius = l.resolve_or(vp.w.min(vp.h), 0.0);
                }
            }
            "inset" | "top" | "right" | "bottom" | "left" => {
                let parse_inset = |tok: &str| -> Option<(Length, Option<AnchorFunc>)> {
                    if tok.trim().starts_with("anchor(") {
                        let f = parse_anchor_func(tok, self.font_size, ctx.root_font_size, vp)?;
                        Some((f.fallback.unwrap_or(Length::Auto), Some(f)))
                    } else {
                        len(tok).map(|l| (l, None))
                    }
                };
                if name == "inset" {
                    let parts = split_top_level_ws(v);
                    if !parts.is_empty() && parts.len() <= 4 {
                        let mut vals: Vec<(Length, Option<AnchorFunc>)> = Vec::new();
                        for p in parts.iter().copied() {
                            if let Some(x) = parse_inset(p) {
                                vals.push(x);
                            }
                        }
                        if vals.len() == parts.len() {
                            let idx = |i: usize| match vals.len() { 1 => 0, 2 => i % 2, 3 => if i == 3 { 1 } else { i }, _ => i };
                            let sides = [idx(0), idx(1), idx(2), idx(3)];
                            self.top = vals[sides[0]].0;
                            self.right = vals[sides[1]].0;
                            self.bottom = vals[sides[2]].0;
                            self.left = vals[sides[3]].0;
                            for (i, s) in sides.iter().enumerate() {
                                Rc::make_mut(&mut self.extras).inset_anchor[i] = vals[*s].1.clone();
                            }
                        }
                    }
                } else {
                    let side = match name {
                        "top" => 0,
                        "right" => 1,
                        "bottom" => 2,
                        _ => 3,
                    };
                    if let Some((l, f)) = parse_inset(v) {
                        match side {
                            0 => self.top = l,
                            1 => self.right = l,
                            2 => self.bottom = l,
                            _ => self.left = l,
                        }
                        Rc::make_mut(&mut self.extras).inset_anchor[side] = f;
                    }
                }
            }
            "z-index" => {
                self.z_index_auto = v == "auto";
                self.z_index = if self.z_index_auto {
                    0
                } else {
                    v.parse::<i32>().unwrap_or(0)
                }
            }
            "opacity" => {
                self.opacity = v.parse::<f32>().map(|n| n.clamp(0.0, 1.0)).unwrap_or(1.0);
            }
            "clip" => self.clip_hidden = clip_rect_is_empty(v),
            "overflow" | "overflow-x" | "overflow-y" => {
                let parts: Vec<&str> = v.split_whitespace().collect();
                let x = parts.first().and_then(|p| Overflow::parse(p));
                let y = parts.get(1).and_then(|p| Overflow::parse(p)).or(x);
                if name != "overflow-y" {
                    if let Some(x) = x {
                        self.overflow_x = x;
                    }
                }
                if name != "overflow-x" {
                    if let Some(y) = y {
                        self.overflow_y = y;
                    }
                }
            }
            "visibility" => {
                if let Some(vis) = Visibility::parse(v) {
                    self.visibility = vis;
                }
            }
            "color" => {
                if let Some(c) = col(v) {
                    self.color = c;
                }
            }
            "background-color" => {
                if let Some(c) = col(v) {
                    self.background_color = c;
                }
            }
            "mask-image" | "-webkit-mask-image" => {
                Rc::make_mut(&mut self.extras).mask_image = if v == "none" {
                    None
                } else {
                    crate::parser::parse_url_value(v, &ctx.base_url)
                };
            }
            "mask-size" | "-webkit-mask-size" => {
                let first = split_commas(v).into_iter().next().unwrap_or_default();
                Rc::make_mut(&mut self.extras).mask_size = parse_background_size(&first, self.font_size, &ctx);
            }
            "mask-position" | "-webkit-mask-position" => {
                let first = split_commas(v).into_iter().next().unwrap_or_default();
                Rc::make_mut(&mut self.extras).mask_position = parse_background_position(&first);
            }
            "mask-repeat" | "-webkit-mask-repeat" => {
                let first = split_commas(v).into_iter().next().unwrap_or_default();
                Rc::make_mut(&mut self.extras).mask_repeat = parse_background_repeat(&first);
            }
            // `mask: url(icon.svg) no-repeat center / contain`, first layer.
            "mask" | "-webkit-mask" => {
                let first = split_commas(v).into_iter().next().unwrap_or_default();
                Rc::make_mut(&mut self.extras).mask_image = match (first.find("url("), first.find(')')) {
                    (Some(a), Some(b)) if b > a => crate::parser::parse_url_value(&first[a..=b], &ctx.base_url),
                    _ => None,
                };
                Rc::make_mut(&mut self.extras).mask_size = BackgroundSize::Auto;
                Rc::make_mut(&mut self.extras).mask_position = (Length::percent(0.0), Length::percent(0.0));
                Rc::make_mut(&mut self.extras).mask_repeat = BackgroundRepeat::Repeat;
                // Drop the url(...) and read the rest as position / size and
                // repeat keywords.
                let rest = match (first.find("url("), first.find(')')) {
                    (Some(a), Some(b)) if b > a => format!("{} {}", &first[..a], &first[b + 1..]),
                    _ => first.clone(),
                };
                let (pos_part, size_part) = match rest.split_once('/') {
                    Some((p, z)) => (p.to_string(), Some(z.to_string())),
                    None => (rest.clone(), None),
                };
                let repeats = ["repeat", "no-repeat", "repeat-x", "repeat-y", "space", "round"];
                let pos: Vec<&str> = split_top_level_ws(&pos_part)
                    .into_iter()
                    .filter(|t| !repeats.contains(t) && !t.ends_with("-box") && *t != "add" && *t != "alpha" && *t != "luminance")
                    .collect();
                if let Some(r) = pos_part.split_whitespace().find(|t| repeats.contains(t)) {
                    Rc::make_mut(&mut self.extras).mask_repeat = parse_background_repeat(r);
                }
                if !pos.is_empty() {
                    Rc::make_mut(&mut self.extras).mask_position = parse_background_position(&pos.join(" "));
                }
                if let Some(z) = size_part {
                    let z: Vec<&str> = split_top_level_ws(&z)
                        .into_iter()
                        .filter(|t| !repeats.contains(t) && !t.ends_with("-box"))
                        .collect();
                    Rc::make_mut(&mut self.extras).mask_size = parse_background_size(&z.join(" "), self.font_size, &ctx);
                }
            }
            "background-image" => {
                // The value is a comma-separated layer list preserving order;
                // the first layer paints on top. Every layer is kept, including
                // repeated images and gradients, so a pair such as
                // `url(texture.png), linear-gradient(...)` paints the texture
                // over the gradient; `none` keeps an empty layer so the other
                // per-layer lists stay aligned with it.
                Rc::make_mut(&mut self.extras).background_layers.clear();
                for layer in split_commas(v) {
                    let trimmed = layer.trim();
                    if trimmed.eq_ignore_ascii_case("none") {
                        Rc::make_mut(&mut self.extras).background_layers.push(BackgroundLayer { image: None, gradient: None, gradient_style: None });
                        continue;
                    }
                    if let Some(url) = crate::parser::parse_url_value(&layer, &ctx.base_url) {
                        Rc::make_mut(&mut self.extras).background_layers.push(BackgroundLayer { image: Some(url), gradient: None, gradient_style: None });
                        continue;
                    }
                    if let Some(g) =
                        parse_gradient_with_profiles(&layer, Some(self.color), &ctx.color_profiles)
                    {
                        let stops = g.stops.iter().map(|s| GradientStop { color: s.color, position: s.position }).collect();
                        let angle = g.angle;
                        Rc::make_mut(&mut self.extras).background_layers.push(BackgroundLayer {
                            image: None,
                            gradient: Some((angle, stops)),
                            gradient_style: Some(g),
                        });
                    } else {
                        Rc::make_mut(&mut self.extras).background_layers.push(BackgroundLayer { image: None, gradient: None, gradient_style: None });
                    }
                }
            }
            "background-repeat" => {
                let repeats: Vec<BackgroundRepeat> = split_commas(v)
                    .into_iter()
                    .map(|layer| parse_background_repeat(&layer))
                    .collect();
                if !repeats.is_empty() {
                    Rc::make_mut(&mut self.extras).background_repeats = repeats;
                }
            }
            "background-clip" => {
                self.background_clip = match v {
                    "text" => BackgroundClip::Text,
                    "padding-box" => BackgroundClip::PaddingBox,
                    "content-box" => BackgroundClip::ContentBox,
                    _ => BackgroundClip::BorderBox,
                };
            }
            "background-size" => {
                let sizes: Vec<BackgroundSize> = split_commas(v)
                    .into_iter()
                    .map(|layer| parse_background_size(&layer, self.font_size, &ctx))
                    .collect();
                if !sizes.is_empty() {
                    Rc::make_mut(&mut self.extras).background_sizes = sizes;
                }
            }
            "background-origin" => {
                let origins: Vec<BackgroundOrigin> = split_commas(v)
                    .into_iter()
                    .map(|layer| match layer.trim() {
                        "border-box" => BackgroundOrigin::BorderBox,
                        "content-box" => BackgroundOrigin::ContentBox,
                        _ => BackgroundOrigin::PaddingBox,
                    })
                    .collect();
                if !origins.is_empty() {
                    Rc::make_mut(&mut self.extras).background_origins = origins;
                }
            }
            "background-position" => {
                let positions: Vec<(Length, Length)> = split_commas(v)
                    .into_iter()
                    .map(|layer| parse_background_position(&layer))
                    .collect();
                if !positions.is_empty() {
                    self.background_position = positions[0];
                    Rc::make_mut(&mut self.extras).background_positions = positions;
                }
            }
            "background" => {
                Rc::make_mut(&mut self.extras).background_layers.clear();
                Rc::make_mut(&mut self.extras).background_repeats.clear();
                Rc::make_mut(&mut self.extras).background_sizes.clear();
                Rc::make_mut(&mut self.extras).background_origins.clear();
                Rc::make_mut(&mut self.extras).background_positions.clear();
                self.background_color = Color::TRANSPARENT;
                // A top-level comma starts the next layer, so
                // `url(icon.svg) no-repeat, linear-gradient(...)` gives each
                // layer its own repeat instead of one value for the element.
                let mut repeats = Vec::new();
                for layer in split_commas(v) {
                    let mut image = None;
                    let mut gradient = None;
                    let mut gradient_style = None;
                    let mut repeat_words = Vec::new();
                    for token in split_tokens(&layer) {
                        if let Some(c) = col(&token) {
                            self.background_color = c;
                        } else if image.is_none() && gradient.is_none() {
                            if let Some(url) = crate::parser::parse_url_value(&token, &ctx.base_url) {
                                image = Some(url);
                            } else if let Some(g) =
                                parse_gradient_with_profiles(&token, Some(self.color), &ctx.color_profiles)
                            {
                                let stops = g.stops.iter().map(|s| GradientStop { color: s.color, position: s.position }).collect();
                                gradient = Some((g.angle, stops));
                                gradient_style = Some(g);
                            }
                        }
                        if matches!(
                            token.as_str(),
                            "no-repeat" | "repeat" | "repeat-x" | "repeat-y"
                        ) {
                            repeat_words.push(token.clone());
                        }
                    }
                    let repeat = parse_background_repeat(&repeat_words.join(" "));
                    Rc::make_mut(&mut self.extras).background_layers.push(BackgroundLayer { image, gradient, gradient_style });
                    repeats.push(repeat);
                }
                Rc::make_mut(&mut self.extras).background_repeats = repeats;
            }
            "background-attachment" => self.background_fixed = v == "fixed",
            "font-size" => {
                let px = match v {
                    "xx-small" => Some(9.0),
                    "x-small" => Some(10.0),
                    "small" => Some(13.0),
                    "medium" => Some(16.0),
                    "large" => Some(18.0),
                    "x-large" => Some(24.0),
                    "xx-large" => Some(32.0),
                    "smaller" => Some(ctx.font_size / 1.2),
                    "larger" => Some(ctx.font_size * 1.2),
                    _ => None,
                };
                let size = px.or_else(|| {
                    parse_length(v, ctx.font_size, ctx.root_font_size, vp)
                        .and_then(|l| l.resolve(ctx.font_size))
                });
                if let Some(s) = size {
                    self.font_size = s.clamp(1.0, 400.0);
                    // Relative sizes keep the inherited medium base: Chromium
                    // computes `code { font-size: .9em }` as 11.7px, i.e. .9 ×
                    // the 13px fixed-pitch default, not .9 × 16px. Lengths and
                    // the other absolute keywords opt out.
                    let relative = v.ends_with('%')
                        || v.ends_with("em")
                        || v.ends_with("ex")
                        || v.ends_with("ch");
                    self.font_size_medium = if relative {
                        self.font_size_medium
                    } else {
                        matches!(
                            v,
                            "medium" | "inherit" | "unset" | "initial" | "revert" | "revert-layer"
                        )
                    };
                    if let Some(f) = self.line_height_factor {
                        self.line_height = (f * self.font_size).max(1.0);
                    }
                }
            }
            "font-family" => {
                let families: Vec<String> = split_commas(v).iter().map(|f| strip_quotes(f)).collect();
                if !families.is_empty() {
                    Rc::make_mut(&mut self.extras).font_family = families.join(", ");
                }
            }
            "font-weight" => {
                self.font_weight = match v {
                    "normal" | "400" => 400,
                    "bold" | "700" => 700,
                    "bolder" => 700,
                    "lighter" => 300,
                    other => other.parse::<u16>().unwrap_or(400).clamp(100, 900),
                };
            }
            "font-style" => {
                self.font_style = match v {
                    "italic" => FontStyle::Italic,
                    "oblique" => FontStyle::Oblique,
                    _ => FontStyle::Normal,
                };
            }
            "color-scheme" => {
                let tokens: Vec<&str> = v
                    .split_whitespace()
                    .map(|t| t.trim_matches(|c| c == '"' || c == '\''))
                    .filter(|t| !t.eq_ignore_ascii_case("only") && !t.eq_ignore_ascii_case("normal"))
                    .map(|t| {
                        if t.eq_ignore_ascii_case("dark") { "dark" }
                        else if t.eq_ignore_ascii_case("light") { "light" }
                        else { "" }
                    })
                    .filter(|t| !t.is_empty())
                    .collect();
                let has_dark = tokens.contains(&"dark");
                let has_light = tokens.contains(&"light");
                self.dark_scheme = has_dark && (!has_light || ctx.prefers_dark);
            }
            "scrollbar-gutter" => {
                self.scrollbar_gutter_stable = v.contains("stable");
            }
            "container-type" => {
                self.container_type = container_type_of(v);
            }
            "container-name" => {
                Rc::make_mut(&mut self.extras).container_name = if v.trim() == "none" { String::new() } else { v.to_string() };
            }
            "contain" => {
                self.contain_layout = v
                    .split_whitespace()
                    .any(|k| matches!(k, "layout" | "content" | "strict"));
            }
            "container" => {
                // `container: <name> [ / <type> ]? | <type>`
                let (left, right) = match v.split_once('/') {
                    Some((l, r)) => (l.trim(), Some(r.trim())),
                    None => (v.trim(), None),
                };
                let left_is_type = matches!(left, "normal" | "size" | "inline-size");
                self.container_type = container_type_of(right.unwrap_or(if left_is_type { left } else { "normal" }));
                if !left_is_type && left != "none" {
                    Rc::make_mut(&mut self.extras).container_name = left.to_string();
                }
            }
            "line-height" => {
                if v == "normal" {
                    self.line_height_factor = Some(1.2);
                    self.line_height = (self.font_size * 1.2).max(1.0);
                    self.line_height_normal = true;
                    self.line_height_unitless = false;
                } else if let Some(n) = v
                    .strip_prefix("calc(")
                    .and_then(|_| parse_calc_number(v, self.font_size, ctx.root_font_size, vp))
                {
                    // A unitless calc() is still a number, so it inherits as a
                    // factor like a plain unitless line-height.
                    self.line_height_factor = Some(n);
                    self.line_height = (n * self.font_size).max(1.0);
                    self.line_height_normal = false;
                    self.line_height_unitless = true;
                } else if let Ok(n) = v.parse::<f32>() {
                    // Unitless: keeps inheriting as a factor, not as pixels.
                    self.line_height_factor = Some(n);
                    self.line_height = (n * self.font_size).max(1.0);
                    self.line_height_normal = false;
                    self.line_height_unitless = true;
                } else if let Some(lh) = parse_length(v, self.font_size, ctx.root_font_size, vp)
                    .and_then(|l| l.resolve(self.font_size))
                {
                    self.line_height_factor = None;
                    self.line_height = lh.max(1.0);
                    self.line_height_normal = false;
                    self.line_height_unitless = false;
                }
            }
            "letter-spacing" => {
                if v == "normal" {
                    self.letter_spacing = 0.0;
                } else if let Some(l) = parse_length(v, self.font_size, ctx.root_font_size, vp) {
                    self.letter_spacing = l.resolve(self.font_size).unwrap_or(0.0);
                }
            }
            "word-spacing" => {
                if v == "normal" {
                    self.word_spacing = 0.0;
                } else if let Some(l) = parse_length(v, self.font_size, ctx.root_font_size, vp) {
                    self.word_spacing = l.resolve(self.font_size).unwrap_or(0.0);
                }
            }
            "text-align" => {
                if let Some(t) = TextAlign::parse(v) {
                    self.text_align = t;
                }
            }
            "object-fit" => {
                if let Some(f) = ObjectFit::parse(v) {
                    self.object_fit = f;
                }
            }
            "object-position" => {
                if let Some(pos) = parse_object_position(v, self.font_size, ctx.root_font_size, vp) {
                    self.object_position = pos;
                }
            }
            "text-decoration" | "text-decoration-line" => {
                self.text_decoration = if v.contains("underline") {
                    TextDecoration::Underline
                } else if v.contains("line-through") {
                    TextDecoration::LineThrough
                } else if v.contains("overline") {
                    TextDecoration::Overline
                } else {
                    TextDecoration::None
                };
            }
            "text-decoration-color" => self.text_decoration_color = col(v),
            "text-transform" => {
                self.text_transform = match v {
                    "uppercase" => TextTransform::Uppercase,
                    "lowercase" => TextTransform::Lowercase,
                    "capitalize" => TextTransform::Capitalize,
                    _ => TextTransform::None,
                }
            }
            "text-indent" => {
                if let Some(l) = len(v) {
                    self.text_indent = l.resolve(vp.w).unwrap_or(0.0);
                }
            }
            "white-space" => {
                if let Some(w) = WhiteSpace::parse(v) {
                    self.white_space = w;
                }
            }
            "user-select" | "-webkit-user-select" | "-moz-user-select" | "-ms-user-select" => {
                let low = v.trim().to_ascii_lowercase();
                self.user_select = match low.as_str() {
                    "none" => UserSelect::None,
                    "all" => UserSelect::All,
                    "text" | "contain" => UserSelect::Text,
                    _ => UserSelect::Auto,
                };
            }
            "word-break" => {
                self.word_break = match v {
                    "break-all" => WordBreak::BreakAll,
                    "keep-all" => WordBreak::KeepAll,
                    "break-word" => WordBreak::BreakWord,
                    _ => WordBreak::Normal,
                }
            }
            "overflow-wrap" | "word-wrap" => {
                self.overflow_wrap = match v {
                    "break-word" => OverflowWrap::BreakWord,
                    "anywhere" => OverflowWrap::Anywhere,
                    _ => OverflowWrap::Normal,
                }
            }
            "break-before" | "page-break-before" | "break-after" | "page-break-after" => {
                // `page`/`always` force a break, `avoid` says nothing about
                // one, and the multicolumn keywords are outside what
                // pagination understands, so they stay `Auto`.
                let page = matches!(v, "page" | "always" | "left" | "right" | "recto" | "verso");
                let value = if page { BreakPage::Page } else { BreakPage::Auto };
                if name.ends_with("before") {
                    self.break_before = value;
                } else {
                    self.break_after = value;
                }
            }
            "break-inside" | "page-break-inside" => {
                self.break_inside_avoid = v == "avoid" || v == "avoid-page";
            }
            "direction" => {
                self.direction = if v == "rtl" { Direction::Rtl } else { Direction::Ltr }
            }
            "vertical-align" => {
                self.vertical_align = match v {
                    "top" => VerticalAlign::Top,
                    "middle" => VerticalAlign::Middle,
                    "bottom" => VerticalAlign::Bottom,
                    "text-top" => VerticalAlign::TextTop,
                    "text-bottom" => VerticalAlign::TextBottom,
                    "sub" => VerticalAlign::Sub,
                    "super" => VerticalAlign::Super,
                    "baseline" => VerticalAlign::Baseline,
                    other => parse_length(other, self.font_size, ctx.root_font_size, vp)
                        .and_then(|l| l.resolve(self.font_size))
                        .map(VerticalAlign::Length)
                        .unwrap_or(VerticalAlign::Baseline),
                }
            }
            "list-style-type" => {
                if let Some(l) = ListStyleType::parse(v) {
                    self.list_style_type = l;
                }
            }
            "list-style-position" => {
                self.list_style_position = if v == "inside" {
                    ListStylePosition::Inside
                } else {
                    ListStylePosition::Outside
                }
            }
            "list-style" => {
                // The shorthand resets omitted subproperties to their initial
                // values before applying its tokens.
                self.list_style_type = ListStyleType::Disc;
                self.list_style_position = ListStylePosition::Outside;
                for token in split_tokens(v) {
                    if let Some(l) = ListStyleType::parse(&token) {
                        self.list_style_type = l;
                    } else if token == "inside" {
                        self.list_style_position = ListStylePosition::Inside;
                    } else if token == "outside" {
                        self.list_style_position = ListStylePosition::Outside;
                    }
                }
            }
            "cursor" => {
                self.cursor = match v {
                    "auto" => Cursor::Auto,
                    "default" => Cursor::Default,
                    "pointer" => Cursor::Pointer,
                    "text" => Cursor::Text,
                    "move" => Cursor::Move,
                    "not-allowed" => Cursor::NotAllowed,
                    "crosshair" => Cursor::Crosshair,
                    "wait" => Cursor::Wait,
                    "help" => Cursor::Help,
                    "grab" => Cursor::Grab,
                    "grabbing" => Cursor::Grabbing,
                    "zoom-in" => Cursor::ZoomIn,
                    _ => Cursor::Default,
                }
            }
            "border-collapse" => self.border_collapse = v == "collapse",
            "border-spacing" => {
                if let Some(l) = parse_length(split_top_level_ws(v).first().copied().unwrap_or(v), self.font_size, ctx.root_font_size, vp) {
                    self.border_spacing = l.resolve(self.font_size).unwrap_or(0.0);
                }
            }
            "table-layout" => self.table_layout = if v == "fixed" { TableLayout::Fixed } else { TableLayout::Auto },
            "flex-direction" => {
                if let Some(d) = FlexDirection::parse(v) {
                    self.flex_direction = d;
                }
            }
            "flex-wrap" => {
                if let Some(w) = FlexWrap::parse(v) {
                    self.flex_wrap = w;
                }
            }
            "flex-flow" => {
                for token in split_tokens(v) {
                    if let Some(d) = FlexDirection::parse(&token) {
                        self.flex_direction = d;
                    }
                    if let Some(w) = FlexWrap::parse(&token) {
                        self.flex_wrap = w;
                    }
                }
            }
            "justify-content" | "place-content" => {
                if let Some(a) = Align::parse(v.split_whitespace().next().unwrap_or(v)) {
                    self.justify_content = a;
                }
            }
            "align-items" | "place-items" => {
                if let Some(a) = Align::parse(v.split_whitespace().next().unwrap_or(v)) {
                    self.align_items = a;
                }
            }
            "align-self" => {
                if let Some(a) = Align::parse(v) {
                    self.align_self = a;
                }
            }
            "align-content" => {
                if let Some(a) = Align::parse(v) {
                    self.align_content = a;
                }
            }
            "flex-grow" => self.flex_grow = v.parse::<f32>().unwrap_or(0.0).max(0.0),
            "flex-shrink" => self.flex_shrink = v.parse::<f32>().unwrap_or(1.0).max(0.0),
            "flex-basis" => {
                self.flex_basis = if v == "content" {
                    Length::Auto
                } else {
                    len(v).unwrap_or(Length::Auto)
                }
            }
            "flex" => {
                parse_flex_shorthand(self, v, ctx);
            }
            "animation-name" => {
                Rc::make_mut(&mut self.extras).animation_names = split_commas(v)
                    .into_iter()
                    .map(|t| t.trim().trim_matches(|c| c == '"' || c == '\'').to_string())
                    .collect();
            }
            "animation" => {
                parse_animation_shorthand(self, v);
            }
            "order" => self.order = v.parse::<i32>().unwrap_or(0),
            "gap" | "grid-gap" => {
                let parts = split_top_level_ws(v);
                if let Some(r) = parts.first().and_then(|p| len(p)) {
                    self.row_gap = r;
                }
                if let Some(c) = parts.get(1).and_then(|p| len(p)) {
                    self.column_gap = c;
                    self.column_gap_normal = false;
                } else if let Some(r) = parts.first().and_then(|p| len(p)) {
                    self.column_gap = r;
                    self.column_gap_normal = false;
                }
            }
            "row-gap" | "grid-row-gap" => {
                if let Some(l) = len(v) {
                    self.row_gap = l;
                }
            }
            "column-gap" | "grid-column-gap" => {
                if let Some(l) = len(v) {
                    self.column_gap = l;
                    self.column_gap_normal = false;
                }
            }
            "column-count" => {
                self.column_count = v.trim().parse::<u32>().unwrap_or(0);
            }
            "column-width" => {
                self.column_width = if v.trim() == "auto" { None } else { len(v) };
            }
            "columns" => {
                self.column_count = 0;
                self.column_width = None;
                for part in split_top_level_ws(v) {
                    if let Ok(n) = part.parse::<u32>() {
                        self.column_count = n;
                    } else if part != "auto" {
                        if let Some(l) = len(part) {
                            self.column_width = Some(l);
                        }
                    }
                }
            }
            "grid-template-areas" => {
                Rc::make_mut(&mut self.extras).grid_areas = parse_grid_areas(v);
            }
            "grid-template" => {
                let (rows_part, cols_part) = match v.find('/') {
                    Some(i) => (&v[..i], Some(&v[i + 1..])),
                    None => (v, None),
                };
                Rc::make_mut(&mut self.extras).grid_areas = parse_grid_areas(rows_part);
                let rows = strip_quoted_strings(rows_part);
                if let Some(names) = parse_subgrid_value(rows.trim()) {
                    Rc::make_mut(&mut self.extras).grid_rows = Vec::new();
                    Rc::make_mut(&mut self.extras).grid_row_lines = Vec::new();
                    Rc::make_mut(&mut self.extras).grid_subgrid_rows = true;
                    Rc::make_mut(&mut self.extras).grid_subgrid_row_lines = names;
                } else if !rows.trim().is_empty() && rows.trim() != "none" {
                    Rc::make_mut(&mut self.extras).grid_rows = parse_grid_tracks(&rows, self.font_size, ctx.root_font_size, vp);
                    Rc::make_mut(&mut self.extras).grid_row_lines = parse_grid_line_names(&rows);
                    Rc::make_mut(&mut self.extras).grid_subgrid_rows = false;
                    Rc::make_mut(&mut self.extras).grid_subgrid_row_lines = Vec::new();
                } else {
                    Rc::make_mut(&mut self.extras).grid_rows = Vec::new();
                    Rc::make_mut(&mut self.extras).grid_row_lines = Vec::new();
                    Rc::make_mut(&mut self.extras).grid_subgrid_rows = false;
                    Rc::make_mut(&mut self.extras).grid_subgrid_row_lines = Vec::new();
                }
                if let Some(cols) = cols_part {
                    if let Some(names) = parse_subgrid_value(cols.trim()) {
                        Rc::make_mut(&mut self.extras).grid_columns = Vec::new();
                        Rc::make_mut(&mut self.extras).grid_column_lines = Vec::new();
                        Rc::make_mut(&mut self.extras).grid_subgrid_columns = true;
                        Rc::make_mut(&mut self.extras).grid_subgrid_column_lines = names;
                    } else {
                        Rc::make_mut(&mut self.extras).grid_columns = parse_grid_tracks(cols, self.font_size, ctx.root_font_size, vp);
                        Rc::make_mut(&mut self.extras).grid_column_lines = parse_grid_line_names(cols);
                        Rc::make_mut(&mut self.extras).grid_subgrid_columns = false;
                        Rc::make_mut(&mut self.extras).grid_subgrid_column_lines = Vec::new();
                    }
                }
            }
            "grid-area" => {
                let parts: Vec<&str> = v.split('/').map(|p| p.trim()).collect();
                if parts.len() == 1 {
                    let name = parts[0].trim_matches(|c| c == '\'' || c == '"');
                    Rc::make_mut(&mut self.extras).grid_area = if name.is_empty() || name == "auto" {
                        None
                    } else {
                        Some(name.to_string())
                    };
                } else {
                    Rc::make_mut(&mut self.extras).grid_area = None;
                    self.grid_row_start = parts.first().and_then(|p| GridPlacement::parse(p)).unwrap_or(GridPlacement::Auto);
                    self.grid_column_start = parts.get(1).and_then(|p| GridPlacement::parse(p)).unwrap_or(GridPlacement::Auto);
                    self.grid_row_end = parts.get(2).and_then(|p| GridPlacement::parse(p)).unwrap_or(GridPlacement::Auto);
                    self.grid_column_end = parts.get(3).and_then(|p| GridPlacement::parse(p)).unwrap_or(GridPlacement::Auto);
                }
            }
            "grid-template-columns" | "grid-template-rows" => {
                let subgrid = parse_subgrid_value(v);
                if name.ends_with("columns") {
                    if let Some(names) = subgrid {
                        Rc::make_mut(&mut self.extras).grid_columns = Vec::new();
                        Rc::make_mut(&mut self.extras).grid_column_lines = Vec::new();
                        Rc::make_mut(&mut self.extras).grid_subgrid_columns = true;
                        Rc::make_mut(&mut self.extras).grid_subgrid_column_lines = names;
                    } else {
                        Rc::make_mut(&mut self.extras).grid_columns = parse_grid_tracks(v, self.font_size, ctx.root_font_size, vp);
                        Rc::make_mut(&mut self.extras).grid_column_lines = parse_grid_line_names(v);
                        Rc::make_mut(&mut self.extras).grid_subgrid_columns = false;
                        Rc::make_mut(&mut self.extras).grid_subgrid_column_lines = Vec::new();
                    }
                } else if let Some(names) = subgrid {
                    Rc::make_mut(&mut self.extras).grid_rows = Vec::new();
                    Rc::make_mut(&mut self.extras).grid_row_lines = Vec::new();
                    Rc::make_mut(&mut self.extras).grid_subgrid_rows = true;
                    Rc::make_mut(&mut self.extras).grid_subgrid_row_lines = names;
                } else {
                    Rc::make_mut(&mut self.extras).grid_rows = parse_grid_tracks(v, self.font_size, ctx.root_font_size, vp);
                    Rc::make_mut(&mut self.extras).grid_row_lines = parse_grid_line_names(v);
                    Rc::make_mut(&mut self.extras).grid_subgrid_rows = false;
                    Rc::make_mut(&mut self.extras).grid_subgrid_row_lines = Vec::new();
                }
            }
            "grid-auto-rows" => {
                Rc::make_mut(&mut self.extras).grid_auto_rows = parse_grid_tracks(v, self.font_size, ctx.root_font_size, vp);
            }
            "grid-auto-columns" => {
                Rc::make_mut(&mut self.extras).grid_auto_columns = parse_grid_tracks(v, self.font_size, ctx.root_font_size, vp);
            }
            "justify-items" => {
                if let Some(a) = Align::parse(v) {
                    self.justify_items = a;
                }
            }
            "justify-self" => {
                if let Some(a) = Align::parse(v) {
                    self.justify_self = a;
                }
            }
            "grid-auto-flow" => {
                self.grid_auto_flow = match v.replace(' ', "").as_str() {
                    "column" => GridAutoFlow::Column,
                    "rowdense" => GridAutoFlow::RowDense,
                    "columndense" => GridAutoFlow::ColumnDense,
                    _ => GridAutoFlow::Row,
                }
            }
            "grid-column" | "grid-row" => {
                let parts: Vec<&str> = v.split('/').collect();
                let start = parts.first().and_then(|p| GridPlacement::parse(p)).unwrap_or(GridPlacement::Auto);
                let end = parts.get(1).and_then(|p| GridPlacement::parse(p)).unwrap_or(GridPlacement::Auto);
                if name == "grid-column" {
                    self.grid_column_start = start;
                    self.grid_column_end = end;
                } else {
                    self.grid_row_start = start;
                    self.grid_row_end = end;
                }
            }
            "grid-column-start" => self.grid_column_start = GridPlacement::parse(v).unwrap_or(GridPlacement::Auto),
            "grid-column-end" => self.grid_column_end = GridPlacement::parse(v).unwrap_or(GridPlacement::Auto),
            "grid-row-start" => self.grid_row_start = GridPlacement::parse(v).unwrap_or(GridPlacement::Auto),
            "grid-row-end" => self.grid_row_end = GridPlacement::parse(v).unwrap_or(GridPlacement::Auto),
            "content" => {
                if v == "none" || v == "normal" {
                    Rc::make_mut(&mut self.extras).content = None;
                } else {
                    // Keep the whole value: `content: "a" "b"` is two strings
                    // that render as one run, and `counter()`/`url()` have
                    // arguments that only keeping the first token loses.
                    Rc::make_mut(&mut self.extras).content = Some(decode_css_escapes(v));
                }
            }
            "transform" => {
                let funcs = parse_transform_functions(v, self.font_size, ctx.viewport);
                self.transform = transform_functions_matrix(&funcs);
                Rc::make_mut(&mut self.extras).transform_functions = funcs;
            }
            "transform-origin" => {
                let parts = split_top_level_ws(v);
                let mut origin = (Length::percent(50.0), Length::percent(50.0));
                let mut seen_y = false;
                for p in &parts {
                    let l = match *p {
                        "left" => Some(Length::percent(0.0)),
                        "right" => Some(Length::percent(100.0)),
                        "top" => Some(Length::percent(0.0)),
                        "bottom" => Some(Length::percent(100.0)),
                        "center" => Some(Length::percent(50.0)),
                        other => len(other),
                    };
                    if let Some(l) = l {
                        if !seen_y && !matches!(*p, "top" | "bottom") {
                            origin.0 = l;
                        } else {
                            origin.1 = l;
                            seen_y = true;
                        }
                    }
                }
                if parts.len() == 1 && matches!(parts[0], "top" | "bottom") {
                    origin.1 = if parts[0] == "top" { Length::percent(0.0) } else { Length::percent(100.0) };
                }
                self.transform_origin = origin;
            }
            "box-shadow" => {
                Rc::make_mut(&mut self.extras).box_shadows = parse_shadows(v, &ctx.color_profiles);
            }
            "font" => parse_font_shorthand(self, v, ctx),
            "appearance" | "-webkit-appearance" | "-moz-appearance" => {
                self.appearance_none = v.eq_ignore_ascii_case("none");
            }
            // Logical properties, mapped to their physical equivalents for the
            // horizontal-tb LTR writing mode this engine supports. Without
            // them whole layout rules vanish: MDN's desktop nav keeps all of
            // its padding in `padding-block`/`padding-inline`, so the header
            // had no padding at all and its grid landed 16px off.
            "inline-size" => {
                if let Some(l) = len(v) {
                    self.width = l;
                }
            }
            "block-size" => {
                if let Some(l) = len(v) {
                    self.height = l;
                }
            }
            "min-inline-size" => {
                if let Some(l) = len(v) {
                    self.min_width = l;
                }
            }
            "min-block-size" => {
                if let Some(l) = len(v) {
                    self.min_height = l;
                }
            }
            "max-inline-size" => {
                if v == "none" {
                    self.max_width = Length::Auto;
                } else if let Some(l) = len(v) {
                    self.max_width = l;
                }
            }
            "max-block-size" => {
                if v == "none" {
                    self.max_height = Length::Auto;
                } else if let Some(l) = len(v) {
                    self.max_height = l;
                }
            }
            "margin-inline" | "margin-block" | "padding-inline" | "padding-block"
            | "inset-inline" | "inset-block" => {
                // Logical two-axis shorthands take 1–2 values: the axis start
                // and end, not the physical top/right/bottom/left of
                // `parse_four_lengths`.
                if let Some((start, end)) =
                    parse_axis_lengths(v, self.font_size, ctx.root_font_size, vp)
                {
                    let inline = name.ends_with("inline");
                    match name {
                        n if n.starts_with("margin") => {
                            if inline {
                                self.margin.left = start;
                                self.margin.right = end;
                            } else {
                                self.margin.top = start;
                                self.margin.bottom = end;
                            }
                        }
                        n if n.starts_with("padding") => {
                            if inline {
                                self.padding.left = start;
                                self.padding.right = end;
                            } else {
                                self.padding.top = start;
                                self.padding.bottom = end;
                            }
                        }
                        _ => {
                            if inline {
                                self.left = start;
                                self.right = end;
                            } else {
                                self.top = start;
                                self.bottom = end;
                            }
                        }
                    }
                }
            }
            "margin-inline-start" | "margin-inline-end" | "margin-block-start" | "margin-block-end"
            | "padding-inline-start" | "padding-inline-end" | "padding-block-start"
            | "padding-block-end" | "inset-inline-start" | "inset-inline-end"
            | "inset-block-start" | "inset-block-end" => {
                if let Some(l) = len(v) {
                    match name {
                        n if n.starts_with("margin") => match n {
                            "margin-inline-start" => self.margin.left = l,
                            "margin-inline-end" => self.margin.right = l,
                            "margin-block-start" => self.margin.top = l,
                            _ => self.margin.bottom = l,
                        },
                        n if n.starts_with("padding") => match n {
                            "padding-inline-start" => self.padding.left = l,
                            "padding-inline-end" => self.padding.right = l,
                            "padding-block-start" => self.padding.top = l,
                            _ => self.padding.bottom = l,
                        },
                        n => match n {
                            "inset-inline-start" => self.left = l,
                            "inset-inline-end" => self.right = l,
                            "inset-block-start" => self.top = l,
                            _ => self.bottom = l,
                        },
                    }
                }
            }
            "transition-property" => {
                Rc::make_mut(&mut self.extras).transition_properties = split_commas(v)
                    .into_iter()
                    .map(|p| p.trim().to_ascii_lowercase())
                    .filter(|p| !p.is_empty())
                    .collect();
            }
            "transition-duration" => {
                let list: Vec<f32> = split_commas(v)
                    .iter()
                    .filter_map(|t| parse_transition_time_ms(t))
                    .collect();
                if !list.is_empty() {
                    Rc::make_mut(&mut self.extras).transition_durations = list;
                }
            }
            "transition-delay" => {
                let list: Vec<f32> = split_commas(v)
                    .iter()
                    .filter_map(|t| parse_transition_time_ms(t))
                    .collect();
                if !list.is_empty() {
                    Rc::make_mut(&mut self.extras).transition_delays = list;
                }
            }
            "transition-timing-function" => {
                let list: Vec<TransitionTiming> = split_commas(v)
                    .iter()
                    .filter_map(|t| parse_transition_timing(t))
                    .collect();
                if !list.is_empty() {
                    Rc::make_mut(&mut self.extras).transition_timings = list;
                }
            }
            "transition-behavior" => {}
            "transition" => {
                let mut props = Vec::new();
                let mut durs = Vec::new();
                let mut delays = Vec::new();
                let mut timings = Vec::new();
                for part in split_commas(v) {
                    let mut prop = "all".to_string();
                    let mut dur = 0.0f32;
                    let mut delay = 0.0f32;
                    let mut timing = TransitionTiming::Ease;
                    let mut seen_time = false;
                    let mut seen_prop = false;
                    for tok in crate::values::split_top_level_ws(&part) {
                        let low = tok.to_ascii_lowercase();
                        if let Some(ms) = parse_transition_time_ms(tok) {
                            if !seen_time {
                                dur = ms;
                                seen_time = true;
                            } else {
                                delay = ms;
                            }
                        } else if let Some(t) = parse_transition_timing(tok) {
                            timing = t;
                        } else if !seen_prop {
                            prop = low;
                            seen_prop = true;
                        }
                    }
                    props.push(prop);
                    durs.push(dur);
                    delays.push(delay);
                    timings.push(timing);
                }
                if !props.is_empty() {
                    Rc::make_mut(&mut self.extras).transition_properties = props;
                    Rc::make_mut(&mut self.extras).transition_durations = durs;
                    Rc::make_mut(&mut self.extras).transition_delays = delays;
                    Rc::make_mut(&mut self.extras).transition_timings = timings;
                }
            }
            "animation-duration" => {
                let list: Vec<f32> = split_commas(v)
                    .iter()
                    .filter_map(|t| parse_transition_time_ms(t))
                    .map(|ms| ms.max(0.0))
                    .collect();
                if !list.is_empty() {
                    Rc::make_mut(&mut self.extras).animation_durations = list;
                }
            }
            "animation-delay" => {
                let list: Vec<f32> = split_commas(v)
                    .iter()
                    .filter_map(|t| parse_transition_time_ms(t))
                    .collect();
                if !list.is_empty() {
                    Rc::make_mut(&mut self.extras).animation_delays = list;
                }
            }
            "animation-iteration-count" => {
                let list: Vec<f32> = split_commas(v)
                    .iter()
                    .filter_map(|t| {
                        let low = t.trim().to_ascii_lowercase();
                        if low == "infinite" {
                            Some(f32::INFINITY)
                        } else {
                            low.parse::<f32>().ok().filter(|n| *n >= 0.0)
                        }
                    })
                    .collect();
                if !list.is_empty() {
                    Rc::make_mut(&mut self.extras).animation_iteration_counts = list;
                }
            }
            "animation-direction" => {
                let list: Vec<AnimationDirection> = split_commas(v)
                    .iter()
                    .filter_map(|t| AnimationDirection::parse(t))
                    .collect();
                if !list.is_empty() {
                    Rc::make_mut(&mut self.extras).animation_directions = list;
                }
            }
            "animation-fill-mode" => {
                let list: Vec<AnimationFillMode> = split_commas(v)
                    .iter()
                    .filter_map(|t| AnimationFillMode::parse(t))
                    .collect();
                if !list.is_empty() {
                    Rc::make_mut(&mut self.extras).animation_fill_modes = list;
                }
            }
            "animation-play-state" => {
                let list: Vec<AnimationPlayState> = split_commas(v)
                    .iter()
                    .filter_map(|t| AnimationPlayState::parse(t))
                    .collect();
                if !list.is_empty() {
                    Rc::make_mut(&mut self.extras).animation_play_states = list;
                }
            }
            "animation-timing-function" => {
                let list: Vec<TransitionTiming> = split_commas(v)
                    .iter()
                    .filter_map(|t| parse_transition_timing(t))
                    .collect();
                if !list.is_empty() {
                    Rc::make_mut(&mut self.extras).animation_timings = list;
                }
            }
            "animation-timeline" => {
                let list: Vec<AnimationTimelineSpec> = split_commas(v)
                    .iter()
                    .map(|part| parse_animation_timeline(part))
                    .collect();
                if !list.is_empty() {
                    Rc::make_mut(&mut self.extras).animation_timelines = list;
                }
            }
            "animation-range-start" => {
                let list: Vec<AnimationRangeEdge> = split_commas(v)
                    .iter()
                    .map(|part| parse_range_edge(part, false))
                    .collect();
                if !list.is_empty() {
                    Rc::make_mut(&mut self.extras).animation_range_starts = list;
                }
            }
            "animation-range-end" => {
                let list: Vec<AnimationRangeEdge> = split_commas(v)
                    .iter()
                    .map(|part| parse_range_edge(part, true))
                    .collect();
                if !list.is_empty() {
                    Rc::make_mut(&mut self.extras).animation_range_ends = list;
                }
            }
            "animation-range" => {
                let (starts, ends) = parse_animation_range_shorthand(v);
                if !starts.is_empty() {
                    Rc::make_mut(&mut self.extras).animation_range_starts = starts;
                }
                if !ends.is_empty() {
                    Rc::make_mut(&mut self.extras).animation_range_ends = ends;
                }
            }
            "scroll-timeline-name" => {
                Rc::make_mut(&mut self.extras).scroll_timeline_names = parse_timeline_names(v);
            }
            "scroll-timeline-axis" => {
                let list: Vec<TimelineAxis> = split_commas(v)
                    .iter()
                    .filter_map(|t| TimelineAxis::parse(t))
                    .collect();
                if !list.is_empty() {
                    Rc::make_mut(&mut self.extras).scroll_timeline_axes = list;
                }
            }
            "scroll-timeline" => {
                let (names, axes) = parse_timeline_shorthand(v, false);
                Rc::make_mut(&mut self.extras).scroll_timeline_names = names;
                if !axes.is_empty() {
                    Rc::make_mut(&mut self.extras).scroll_timeline_axes = axes;
                }
            }
            "view-timeline-name" => {
                Rc::make_mut(&mut self.extras).view_timeline_names = parse_timeline_names(v);
            }
            "view-timeline-axis" => {
                let list: Vec<TimelineAxis> = split_commas(v)
                    .iter()
                    .filter_map(|t| TimelineAxis::parse(t))
                    .collect();
                if !list.is_empty() {
                    Rc::make_mut(&mut self.extras).view_timeline_axes = list;
                }
            }
            "view-timeline-inset" => {
                let list: Vec<(TimelineInset, TimelineInset)> = split_commas(v)
                    .iter()
                    .map(|part| parse_inset_pair(part))
                    .collect();
                if !list.is_empty() {
                    Rc::make_mut(&mut self.extras).view_timeline_insets = list;
                }
            }
            "view-timeline" => {
                let (names, axes) = parse_timeline_shorthand(v, true);
                Rc::make_mut(&mut self.extras).view_timeline_names = names;
                if !axes.is_empty() {
                    Rc::make_mut(&mut self.extras).view_timeline_axes = axes;
                }
            }
            "animation-composition" => {
                let list: Vec<CompositeOperation> = split_commas(v)
                    .iter()
                    .filter_map(|p| CompositeOperation::parse(p))
                    .collect();
                if !list.is_empty() {
                    Rc::make_mut(&mut self.extras).animation_compositions = list;
                }
            }
            "timeline-scope" => {
                Rc::make_mut(&mut self.extras).timeline_scope = parse_timeline_names(v);
            }
            "anchor-name" => {
                Rc::make_mut(&mut self.extras).anchor_names = parse_anchor_name_list(v);
            }
            "position-anchor" => {
                let low = v.trim().to_ascii_lowercase();
                Rc::make_mut(&mut self.extras).position_anchor = if low == "auto" || low == "none" {
                    None
                } else {
                    parse_anchor_name_list(v).into_iter().next()
                };
            }
            "position-area" => {
                let low = v.trim().to_ascii_lowercase();
                Rc::make_mut(&mut self.extras).position_area = if low == "none" || low == "auto" {
                    None
                } else {
                    parse_position_area(v)
                };
            }
            "position-try-fallbacks" | "position-try" => {
                Rc::make_mut(&mut self.extras).position_try_fallbacks = parse_fallback_list(v);
            }
            // Properties we knowingly ignore but do not treat as errors.
            "text-shadow" | "filter" | "backdrop-filter" | "will-change"
            | "pointer-events" | "outline" | "outline-offset"
            | "outline-color" | "outline-style" | "outline-width" | "caret-color" | "resize" | "scroll-behavior" | "touch-action"
            | "content-visibility" | "clip-path" | "isolation" | "mix-blend-mode"
            | "column-rule" | "white-space-collapse" | "text-wrap" | "text-overflow"
            | "line-clamp" | "-webkit-line-clamp" | "unicode-bidi" | "tab-size" | "hyphens"
            | "font-variant" | "font-feature-settings" | "font-stretch" | "text-rendering"
            | "-webkit-font-smoothing" | "zoom" | "translate" | "rotate" | "scale" | "offset"
            | "background-blend-mode" | "backface-visibility"
            | "perspective" | "perspective-origin" | "transform-style"
            | "place-self"
            | "scrollbar-width" | "scrollbar-color" | "accent-color" | "writing-mode"
            | "text-orientation" | "float-defer" | "shape-outside" | "shape-margin" | "contain-intrinsic-size"
            => {}
            _ => return false,
        }
        true
    }

    /// True when this style participates in CSS anchor positioning.
    pub fn has_anchor_positioning(&self) -> bool {
        !self.anchor_names.is_empty()
            || self.position_anchor.is_some()
            || self.position_area.is_some()
            || !self.position_try_fallbacks.is_empty()
            || self.inset_anchor.iter().any(Option::is_some)
            || self.margin_anchor.iter().any(Option::is_some)
            || self.width_anchor_size.is_some()
            || self.height_anchor_size.is_some()
            || self.min_width_anchor_size.is_some()
            || self.max_width_anchor_size.is_some()
            || self.min_height_anchor_size.is_some()
            || self.max_height_anchor_size.is_some()
    }

    /// Copies a single property from another style (used for `inherit`,
    /// `initial` and `unset`).
    pub fn copy_property_from(&mut self, src: &ComputedStyle, name: &str) {
        match name {
            "display" => {
                self.display = src.display;
                self.flow_root = src.flow_root;
            }
            "position" => self.position = src.position,
            "float" => self.float = src.float,
            "clear" => self.clear = src.clear,
            "width" => {
                self.width = src.width;
                Rc::make_mut(&mut self.extras).width_anchor_size = src.width_anchor_size.clone();
                self.size_declared |= src.size_declared & 1;
            }
            "height" => {
                self.height = src.height;
                Rc::make_mut(&mut self.extras).height_anchor_size = src.height_anchor_size.clone();
                self.size_declared |= src.size_declared & 2;
            }
            "min-width" => {
                self.min_width = src.min_width;
                Rc::make_mut(&mut self.extras).min_width_anchor_size = src.min_width_anchor_size.clone();
            }
            "max-width" => {
                self.max_width = src.max_width;
                Rc::make_mut(&mut self.extras).max_width_anchor_size = src.max_width_anchor_size.clone();
            }
            "min-height" => {
                self.min_height = src.min_height;
                Rc::make_mut(&mut self.extras).min_height_anchor_size = src.min_height_anchor_size.clone();
            }
            "max-height" => {
                self.max_height = src.max_height;
                Rc::make_mut(&mut self.extras).max_height_anchor_size = src.max_height_anchor_size.clone();
            }
            "margin" => self.margin = src.margin,
            "margin-top" => {
                self.margin.top = src.margin.top;
                Rc::make_mut(&mut self.extras).margin_anchor[0] = src.margin_anchor[0].clone();
            }
            "margin-right" => {
                self.margin.right = src.margin.right;
                Rc::make_mut(&mut self.extras).margin_anchor[1] = src.margin_anchor[1].clone();
            }
            "margin-bottom" => {
                self.margin.bottom = src.margin.bottom;
                Rc::make_mut(&mut self.extras).margin_anchor[2] = src.margin_anchor[2].clone();
            }
            "margin-left" => {
                self.margin.left = src.margin.left;
                Rc::make_mut(&mut self.extras).margin_anchor[3] = src.margin_anchor[3].clone();
            }
            "padding" => self.padding = src.padding,
            "padding-top" => self.padding.top = src.padding.top,
            "padding-right" => self.padding.right = src.padding.right,
            "padding-bottom" => self.padding.bottom = src.padding.bottom,
            "padding-left" => self.padding.left = src.padding.left,
            "border" => {
                self.border_width = src.border_width;
                self.border_style = src.border_style;
                self.border_color = src.border_color;
            }
            "border-width" => self.border_width = src.border_width,
            "border-style" => self.border_style = src.border_style,
            "border-color" => self.border_color = src.border_color,
            "border-radius" => self.border_radius = src.border_radius,
            "border-collapse" => self.border_collapse = src.border_collapse,
            "border-spacing" => self.border_spacing = src.border_spacing,
            "box-sizing" => self.box_sizing = src.box_sizing,
            "aspect-ratio" => self.aspect_ratio = src.aspect_ratio,
            "top" => {
                self.top = src.top;
                Rc::make_mut(&mut self.extras).inset_anchor[0] = src.inset_anchor[0].clone();
            }
            "right" => {
                self.right = src.right;
                Rc::make_mut(&mut self.extras).inset_anchor[1] = src.inset_anchor[1].clone();
            }
            "bottom" => {
                self.bottom = src.bottom;
                Rc::make_mut(&mut self.extras).inset_anchor[2] = src.inset_anchor[2].clone();
            }
            "left" => {
                self.left = src.left;
                Rc::make_mut(&mut self.extras).inset_anchor[3] = src.inset_anchor[3].clone();
            }
            "z-index" => {
                self.z_index = src.z_index;
                self.z_index_auto = src.z_index_auto;
            }
            "opacity" => self.opacity = src.opacity,
            "overflow" | "overflow-x" => self.overflow_x = src.overflow_x,
            "overflow-y" => self.overflow_y = src.overflow_y,
            "clip" => self.clip_hidden = src.clip_hidden,
            "visibility" => self.visibility = src.visibility,
            "color" => self.color = src.color,
            "background-color" => self.background_color = src.background_color,
            "mask-image" | "-webkit-mask-image" => Rc::make_mut(&mut self.extras).mask_image = src.mask_image.clone(),
            "mask-size" | "-webkit-mask-size" => Rc::make_mut(&mut self.extras).mask_size = src.mask_size,
            "mask-position" | "-webkit-mask-position" => Rc::make_mut(&mut self.extras).mask_position = src.mask_position,
            "mask-repeat" | "-webkit-mask-repeat" => Rc::make_mut(&mut self.extras).mask_repeat = src.mask_repeat,
            "background" => {
                Rc::make_mut(&mut self.extras).background_layers = src.background_layers.clone();
                Rc::make_mut(&mut self.extras).background_repeats = src.background_repeats.clone();
                Rc::make_mut(&mut self.extras).background_sizes = src.background_sizes.clone();
            }
            "background-image" => Rc::make_mut(&mut self.extras).background_layers = src.background_layers.clone(),
            "background-repeat" => Rc::make_mut(&mut self.extras).background_repeats = src.background_repeats.clone(),
            "background-size" => Rc::make_mut(&mut self.extras).background_sizes = src.background_sizes.clone(),
            // `font: inherit` is the standard control reset (`font: inherit` on
            // buttons, inputs, selects). Without the shorthand arm the copy did
            // nothing and controls kept the UA `13.33px Arial` font, so every
            // button label measured narrower than Chromium's.
            "font" => {
                Rc::make_mut(&mut self.extras).font_family = src.font_family.clone();
                self.font_size = src.font_size;
                self.font_size_medium = src.font_size_medium;
                self.font_size_medium_resolved = src.font_size_medium_resolved;
                self.font_weight = src.font_weight;
                self.font_style = src.font_style;
                self.line_height = src.line_height;
                self.line_height_factor = src.line_height_factor;
                self.line_height_normal = src.line_height_normal;
                self.line_height_unitless = src.line_height_unitless;
            }
            "font-family" => Rc::make_mut(&mut self.extras).font_family = src.font_family.clone(),
            "font-size" => {
                self.font_size = src.font_size;
                self.font_size_medium = src.font_size_medium;
                self.font_size_medium_resolved = src.font_size_medium_resolved;
            }
            "font-weight" => self.font_weight = src.font_weight,
            "font-style" => self.font_style = src.font_style,
            "container-type" => self.container_type = src.container_type,
            "container-name" => Rc::make_mut(&mut self.extras).container_name = src.container_name.clone(),
            "contain" => self.contain_layout = src.contain_layout,
            "line-height" => {
                self.line_height = src.line_height;
                self.line_height_factor = src.line_height_factor;
                self.line_height_normal = src.line_height_normal;
                self.line_height_unitless = src.line_height_unitless;
            }
            "color-scheme" => self.dark_scheme = src.dark_scheme,
            "scrollbar-gutter" => self.scrollbar_gutter_stable = src.scrollbar_gutter_stable,
            "letter-spacing" => self.letter_spacing = src.letter_spacing,
            "word-spacing" => self.word_spacing = src.word_spacing,
            "text-align" => self.text_align = src.text_align,
            "object-fit" => self.object_fit = src.object_fit,
            "object-position" => self.object_position = src.object_position,
            "text-decoration" => self.text_decoration = src.text_decoration,
            "text-decoration-color" => self.text_decoration_color = src.text_decoration_color,
            "text-transform" => self.text_transform = src.text_transform,
            "text-indent" => self.text_indent = src.text_indent,
            "white-space" => self.white_space = src.white_space,
            "user-select" | "-webkit-user-select" | "-moz-user-select" | "-ms-user-select" => {
                self.user_select = src.user_select
            }
            "word-break" => self.word_break = src.word_break,
            "overflow-wrap" => self.overflow_wrap = src.overflow_wrap,
            "break-before" | "page-break-before" => self.break_before = src.break_before,
            "break-after" | "page-break-after" => self.break_after = src.break_after,
            "break-inside" | "page-break-inside" => {
                self.break_inside_avoid = src.break_inside_avoid
            }
            "direction" => self.direction = src.direction,
            "vertical-align" => self.vertical_align = src.vertical_align,
            "list-style-type" => self.list_style_type = src.list_style_type,
            "list-style-position" => self.list_style_position = src.list_style_position,
            "flex-direction" => self.flex_direction = src.flex_direction,
            "flex-wrap" => self.flex_wrap = src.flex_wrap,
            "justify-content" => self.justify_content = src.justify_content,
            "align-items" => self.align_items = src.align_items,
            "align-self" => self.align_self = src.align_self,
            "justify-items" => self.justify_items = src.justify_items,
            "justify-self" => self.justify_self = src.justify_self,
            "align-content" => self.align_content = src.align_content,
            "flex-grow" => self.flex_grow = src.flex_grow,
            "flex-shrink" => self.flex_shrink = src.flex_shrink,
            "flex-basis" => self.flex_basis = src.flex_basis,
            "order" => self.order = src.order,
            "gap" => {
                self.row_gap = src.row_gap;
                self.column_gap = src.column_gap;
            }
            "row-gap" => self.row_gap = src.row_gap,
            "column-gap" => {
                self.column_gap = src.column_gap;
                self.column_gap_normal = src.column_gap_normal;
            }
            "column-count" => self.column_count = src.column_count,
            "column-width" => self.column_width = src.column_width,
            "grid-template-columns" => {
                Rc::make_mut(&mut self.extras).grid_columns = src.grid_columns.clone();
                Rc::make_mut(&mut self.extras).grid_column_lines = src.grid_column_lines.clone();
                Rc::make_mut(&mut self.extras).grid_subgrid_columns = src.grid_subgrid_columns;
                Rc::make_mut(&mut self.extras).grid_subgrid_column_lines = src.grid_subgrid_column_lines.clone();
            }
            "anchor-name" => Rc::make_mut(&mut self.extras).anchor_names = src.anchor_names.clone(),
            "position-anchor" => Rc::make_mut(&mut self.extras).position_anchor = src.position_anchor.clone(),
            "position-area" => Rc::make_mut(&mut self.extras).position_area = src.position_area,
            "position-try-fallbacks" | "position-try" => {
                Rc::make_mut(&mut self.extras).position_try_fallbacks = src.position_try_fallbacks.clone();
            }
            "grid-template-rows" => {
                Rc::make_mut(&mut self.extras).grid_rows = src.grid_rows.clone();
                Rc::make_mut(&mut self.extras).grid_row_lines = src.grid_row_lines.clone();
                Rc::make_mut(&mut self.extras).grid_subgrid_rows = src.grid_subgrid_rows;
                Rc::make_mut(&mut self.extras).grid_subgrid_row_lines = src.grid_subgrid_row_lines.clone();
            }
            "grid-auto-rows" => Rc::make_mut(&mut self.extras).grid_auto_rows = src.grid_auto_rows.clone(),
            "grid-auto-columns" => Rc::make_mut(&mut self.extras).grid_auto_columns = src.grid_auto_columns.clone(),
            "grid-auto-flow" => self.grid_auto_flow = src.grid_auto_flow,
            "grid-column" => {
                self.grid_column_start = src.grid_column_start.clone();
                self.grid_column_end = src.grid_column_end.clone();
            }
            "grid-row" => {
                self.grid_row_start = src.grid_row_start.clone();
                self.grid_row_end = src.grid_row_end.clone();
            }
            "table-layout" => self.table_layout = src.table_layout,
            "cursor" => self.cursor = src.cursor,
            "content" => Rc::make_mut(&mut self.extras).content = src.content.clone(),
            "transform" => {
                self.transform = src.transform;
                Rc::make_mut(&mut self.extras).transform_functions = src.transform_functions.clone();
            }
            "transform-origin" => self.transform_origin = src.transform_origin,
            "animation-name" => Rc::make_mut(&mut self.extras).animation_names = src.animation_names.clone(),
            "animation-duration" => Rc::make_mut(&mut self.extras).animation_durations = src.animation_durations.clone(),
            "animation-delay" => Rc::make_mut(&mut self.extras).animation_delays = src.animation_delays.clone(),
            "animation-iteration-count" => Rc::make_mut(&mut self.extras).animation_iteration_counts = src.animation_iteration_counts.clone(),
            "animation-direction" => Rc::make_mut(&mut self.extras).animation_directions = src.animation_directions.clone(),
            "animation-fill-mode" => Rc::make_mut(&mut self.extras).animation_fill_modes = src.animation_fill_modes.clone(),
            "animation-play-state" => Rc::make_mut(&mut self.extras).animation_play_states = src.animation_play_states.clone(),
            "animation-timing-function" => Rc::make_mut(&mut self.extras).animation_timings = src.animation_timings.clone(),
            "animation-timeline" => Rc::make_mut(&mut self.extras).animation_timelines = src.animation_timelines.clone(),
            "animation-range-start" => Rc::make_mut(&mut self.extras).animation_range_starts = src.animation_range_starts.clone(),
            "animation-range-end" => Rc::make_mut(&mut self.extras).animation_range_ends = src.animation_range_ends.clone(),
            "animation-range" => {
                Rc::make_mut(&mut self.extras).animation_range_starts = src.animation_range_starts.clone();
                Rc::make_mut(&mut self.extras).animation_range_ends = src.animation_range_ends.clone();
            }
            "animation-composition" => {
                Rc::make_mut(&mut self.extras).animation_compositions = src.animation_compositions.clone();
            }
            "timeline-scope" => Rc::make_mut(&mut self.extras).timeline_scope = src.timeline_scope.clone(),
            "scroll-timeline-name" => Rc::make_mut(&mut self.extras).scroll_timeline_names = src.scroll_timeline_names.clone(),
            "scroll-timeline-axis" => Rc::make_mut(&mut self.extras).scroll_timeline_axes = src.scroll_timeline_axes.clone(),
            "scroll-timeline" => {
                Rc::make_mut(&mut self.extras).scroll_timeline_names = src.scroll_timeline_names.clone();
                Rc::make_mut(&mut self.extras).scroll_timeline_axes = src.scroll_timeline_axes.clone();
            }
            "view-timeline-name" => Rc::make_mut(&mut self.extras).view_timeline_names = src.view_timeline_names.clone(),
            "view-timeline-axis" => Rc::make_mut(&mut self.extras).view_timeline_axes = src.view_timeline_axes.clone(),
            "view-timeline-inset" => Rc::make_mut(&mut self.extras).view_timeline_insets = src.view_timeline_insets.clone(),
            "view-timeline" => {
                Rc::make_mut(&mut self.extras).view_timeline_names = src.view_timeline_names.clone();
                Rc::make_mut(&mut self.extras).view_timeline_axes = src.view_timeline_axes.clone();
            }
            "animation" => {
                Rc::make_mut(&mut self.extras).animation_names = src.animation_names.clone();
                Rc::make_mut(&mut self.extras).animation_durations = src.animation_durations.clone();
                Rc::make_mut(&mut self.extras).animation_delays = src.animation_delays.clone();
                Rc::make_mut(&mut self.extras).animation_iteration_counts = src.animation_iteration_counts.clone();
                Rc::make_mut(&mut self.extras).animation_directions = src.animation_directions.clone();
                Rc::make_mut(&mut self.extras).animation_fill_modes = src.animation_fill_modes.clone();
                Rc::make_mut(&mut self.extras).animation_play_states = src.animation_play_states.clone();
                Rc::make_mut(&mut self.extras).animation_timings = src.animation_timings.clone();
                Rc::make_mut(&mut self.extras).animation_timelines = src.animation_timelines.clone();
                Rc::make_mut(&mut self.extras).animation_range_starts = src.animation_range_starts.clone();
                Rc::make_mut(&mut self.extras).animation_range_ends = src.animation_range_ends.clone();
            }
            "box-shadow" => Rc::make_mut(&mut self.extras).box_shadows = src.box_shadows.clone(),
            other if other.starts_with("--") => {
                if let Some(v) = src.custom_properties.get(other).cloned() {
                    self.set_custom_property(other.to_string(), v);
                }
            }
            _ => {}
        }
    }
}

/// CSS sizing keywords that defer to the box's contents during layout.
fn intrinsic_size_keyword(value: &str) -> Option<Length> {
    Some(match value.trim() {
        "max-content" => Length::MaxContent,
        "min-content" => Length::MinContent,
        "fit-content" => Length::FitContent,
        _ => return None,
    })
}

fn parse_transform_functions(value: &str, font_size: f32, viewport: Size) -> Vec<TransformFunction> {
    let v = value.trim();
    if v.eq_ignore_ascii_case("none") || v.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut rest = v;
    while let Some(open) = rest.find('(') {
        let name = rest[..open].trim().to_ascii_lowercase();
        let mut depth = 0i32;
        let mut close = None;
        for (i, ch) in rest[open..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(open + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(close) = close else { break };
        let mut args: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut d = 0i32;
        for ch in rest[open + 1..close].chars() {
            match ch {
                '(' => {
                    d += 1;
                    cur.push(ch);
                }
                ')' => {
                    d -= 1;
                    cur.push(ch);
                }
                ',' | ' ' | '\t' | '\n' if d == 0 => {
                    if !cur.trim().is_empty() {
                        args.push(cur.trim().to_string());
                    }
                    cur.clear();
                }
                _ => cur.push(ch),
            }
        }
        if !cur.trim().is_empty() {
            args.push(cur.trim().to_string());
        }
        let angle = |i: usize| -> f32 {
            args.get(i)
                .map(|s| {
                    let t = s.trim().to_ascii_lowercase();
                    if let Some(v) = t.strip_suffix("deg") {
                        v.parse::<f32>().unwrap_or(0.0)
                    } else if let Some(v) = t.strip_suffix("grad") {
                        v.parse::<f32>().unwrap_or(0.0) * 0.9
                    } else if let Some(v) = t.strip_suffix("turn") {
                        v.parse::<f32>().unwrap_or(0.0) * 360.0
                    } else if let Some(v) = t.strip_suffix("rad") {
                        v.parse::<f32>().unwrap_or(0.0) * 180.0 / std::f32::consts::PI
                    } else {
                        t.parse::<f32>().unwrap_or(0.0)
                    }
                })
                .unwrap_or(0.0)
        };
        let len_arg = |i: usize| -> Length {
            args.get(i)
                .and_then(|s| parse_length(s, font_size, font_size, viewport))
                .unwrap_or(Length::Px(0.0))
        };
        let zero = Length::Px(0.0);
        let next = match name.as_str() {
            "translate" => TransformFunction::Translate { x: len_arg(0), y: if args.len() > 1 { len_arg(1) } else { zero } },
            "translatex" => TransformFunction::Translate { x: len_arg(0), y: zero },
            "translatey" => TransformFunction::Translate { x: zero, y: len_arg(0) },
            "translate3d" => TransformFunction::Translate { x: len_arg(0), y: len_arg(1) },
            "scale" => {
                let sx = args.first().map(|s| s.parse::<f32>().unwrap_or(1.0)).unwrap_or(1.0);
                let sy = args.get(1).map(|s| s.parse::<f32>().unwrap_or(sx)).unwrap_or(sx);
                TransformFunction::Scale(sx, sy)
            }
            "scalex" => TransformFunction::Scale(args.first().map(|s| s.parse().unwrap_or(1.0)).unwrap_or(1.0), 1.0),
            "scaley" => TransformFunction::Scale(1.0, args.first().map(|s| s.parse().unwrap_or(1.0)).unwrap_or(1.0)),
            "rotate" | "rotatez" => TransformFunction::Rotate(angle(0)),
            "skew" => TransformFunction::Skew(angle(0), if args.len() > 1 { angle(1) } else { 0.0 }),
            "skewx" => TransformFunction::Skew(angle(0), 0.0),
            "skewy" => TransformFunction::Skew(0.0, angle(0)),
            "matrix" => {
                if args.len() >= 6 {
                    let p = |i: usize| args[i].parse::<f32>().unwrap_or(0.0);
                    TransformFunction::Matrix([p(0), p(1), p(2), p(3), p(4), p(5)])
                } else {
                    TransformFunction::Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0])
                }
            }
            _ => {
                rest = &rest[close + 1..];
                continue;
            }
        };
        out.push(next);
        rest = &rest[close + 1..];
    }
    out
}

fn parse_shadows(value: &str, profiles: &ColorProfiles) -> Vec<BoxShadow> {
    let mut out = Vec::new();
    if value.eq_ignore_ascii_case("none") {
        return out;
    }
    for part in split_commas(value) {
        let tokens = split_tokens(&part);
        if tokens.is_empty() {
            continue;
        }
        let mut lengths = Vec::new();
        let mut color = None;
        let mut inset = false;
        for t in &tokens {
            if t == "inset" {
                inset = true;
            } else if let Some(c) = Color::parse_with_profiles(t, profiles) {
                color = Some(c);
            } else if let Some(l) = parse_length(t, 16.0, 16.0, Size::new(1.0, 1.0)) {
                lengths.push(l.resolve(0.0).unwrap_or(0.0));
            }
        }
        if lengths.is_empty() {
            continue;
        }
        let x = lengths[0];
        let y = *lengths.get(1).unwrap_or(&0.0);
        let blur = *lengths.get(2).unwrap_or(&0.0);
        let spread = *lengths.get(3).unwrap_or(&0.0);
        out.push(BoxShadow {
            x,
            y,
            blur,
            spread,
            color: color.unwrap_or(Color::rgba(0, 0, 0, 100)),
            inset,
        });
    }
    out
}

/// Applies a `border`-family shorthand (`width || style || color`, any order)
/// to the given physical sides. Shared by the physical and logical sides so the
/// default-width bump for a bare style stays in one place.
fn apply_border_shorthand(
    style: &mut ComputedStyle,
    sides: &[usize],
    value: &str,
    font_size: f32,
    root_size: f32,
    vp: Size,
    current_color: Color,
    profiles: &ColorProfiles,
) {
    let mut width = None;
    let mut border_style = None;
    let mut color = None;
    for token in split_tokens(value) {
        if let Some(l) = parse_length(&token, font_size, root_size, vp) {
            width = Some(l);
        } else if let Some(s) = BorderStyle::parse(&token) {
            border_style = Some(s);
        } else if let Some(c) = parse_color_value_with_profiles(&token, current_color, profiles) {
            color = Some(c);
        }
    }
    for &side in sides {
        if let Some(w) = width {
            set_edge(&mut style.border_width, side, w);
        }
        if let Some(s) = border_style {
            style.border_style[side] = s;
        }
        if let Some(c) = color {
            style.border_color[side] = c;
        }
        if width.is_none() && border_style.is_some() && border_style != Some(BorderStyle::None) {
            set_edge(&mut style.border_width, side, Length::Px(3.0));
        }
    }
}

/// Physical side of a logical border longhand in horizontal-tb LTR:
/// block-start = top, block-end = bottom, inline-start = left, inline-end = right.
fn logical_border_side(name: &str) -> Option<usize> {
    if name.starts_with("border-block-start-") {
        Some(0)
    } else if name.starts_with("border-block-end-") {
        Some(2)
    } else if name.starts_with("border-inline-start-") {
        Some(3)
    } else if name.starts_with("border-inline-end-") {
        Some(1)
    } else {
        None
    }
}

fn set_edge(edges: &mut EdgesLength, side: usize, value: Length) {
    match side {
        0 => edges.top = value,
        1 => edges.right = value,
        2 => edges.bottom = value,
        _ => edges.left = value,
    }
}

impl EdgesLength {
    fn get(&self, side: usize) -> f32 {
        match side {
            0 => self.top.resolve_or(0.0, 0.0),
            1 => self.right.resolve_or(0.0, 0.0),
            2 => self.bottom.resolve_or(0.0, 0.0),
            _ => self.left.resolve_or(0.0, 0.0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimationDirection {
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

impl AnimationDirection {
    pub fn parse(s: &str) -> Option<AnimationDirection> {
        match s.trim().to_ascii_lowercase().as_str() {
            "normal" => Some(AnimationDirection::Normal),
            "reverse" => Some(AnimationDirection::Reverse),
            "alternate" => Some(AnimationDirection::Alternate),
            "alternate-reverse" => Some(AnimationDirection::AlternateReverse),
            _ => None,
        }
    }
    pub fn css(self) -> &'static str {
        match self {
            AnimationDirection::Normal => "normal",
            AnimationDirection::Reverse => "reverse",
            AnimationDirection::Alternate => "alternate",
            AnimationDirection::AlternateReverse => "alternate-reverse",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimationFillMode {
    None,
    Forwards,
    Backwards,
    Both,
}

impl AnimationFillMode {
    pub fn parse(s: &str) -> Option<AnimationFillMode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" => Some(AnimationFillMode::None),
            "forwards" => Some(AnimationFillMode::Forwards),
            "backwards" => Some(AnimationFillMode::Backwards),
            "both" => Some(AnimationFillMode::Both),
            _ => None,
        }
    }
    pub fn css(self) -> &'static str {
        match self {
            AnimationFillMode::None => "none",
            AnimationFillMode::Forwards => "forwards",
            AnimationFillMode::Backwards => "backwards",
            AnimationFillMode::Both => "both",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimationPlayState {
    Running,
    Paused,
}

impl AnimationPlayState {
    pub fn parse(s: &str) -> Option<AnimationPlayState> {
        match s.trim().to_ascii_lowercase().as_str() {
            "running" => Some(AnimationPlayState::Running),
            "paused" => Some(AnimationPlayState::Paused),
            _ => None,
        }
    }
    pub fn css(self) -> &'static str {
        match self {
            AnimationPlayState::Running => "running",
            AnimationPlayState::Paused => "paused",
        }
    }
}

/// Scroll/view timeline axis. In the engine's horizontal writing mode `block`
/// is vertical and `inline` is horizontal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimelineAxis {
    Block,
    Inline,
    X,
    Y,
}

impl TimelineAxis {
    pub fn parse(s: &str) -> Option<TimelineAxis> {
        match s.trim().to_ascii_lowercase().as_str() {
            "block" => Some(TimelineAxis::Block),
            "inline" => Some(TimelineAxis::Inline),
            "x" => Some(TimelineAxis::X),
            "y" => Some(TimelineAxis::Y),
            _ => None,
        }
    }
    pub fn css(self) -> &'static str {
        match self {
            TimelineAxis::Block => "block",
            TimelineAxis::Inline => "inline",
            TimelineAxis::X => "x",
            TimelineAxis::Y => "y",
        }
    }
}

/// A `view-timeline-inset` value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TimelineInset {
    Auto,
    Percent(f32),
    Px(f32),
}

impl TimelineInset {
    pub fn parse(s: &str) -> Option<TimelineInset> {
        let t = s.trim().to_ascii_lowercase();
        if t == "auto" {
            return Some(TimelineInset::Auto);
        }
        if let Some(n) = t.strip_suffix('%') {
            return n.trim().parse::<f32>().ok().map(|v| TimelineInset::Percent(v));
        }
        if let Some(n) = t.strip_suffix("px") {
            return n.trim().parse::<f32>().ok().map(|v| TimelineInset::Px(v));
        }
        if t == "0" {
            return Some(TimelineInset::Px(0.0));
        }
        None
    }
    pub fn css(self) -> String {
        match self {
            TimelineInset::Auto => "auto".into(),
            TimelineInset::Percent(p) => format!("{p}%"),
            TimelineInset::Px(v) => format!("{v}px"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollScroller {
    Nearest,
    Root,
    SelfElement,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AnimationTimelineSpec {
    Auto,
    None,
    Scroll { scroller: ScrollScroller, axis: TimelineAxis },
    View { axis: TimelineAxis, inset_start: TimelineInset, inset_end: TimelineInset },
    Named(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimelineRangeName {
    Cover,
    Contain,
    Entry,
    Exit,
    EntryCrossing,
    ExitCrossing,
}

impl TimelineRangeName {
    pub fn parse(s: &str) -> Option<TimelineRangeName> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cover" => Some(TimelineRangeName::Cover),
            "contain" => Some(TimelineRangeName::Contain),
            "entry" => Some(TimelineRangeName::Entry),
            "exit" => Some(TimelineRangeName::Exit),
            "entry-crossing" => Some(TimelineRangeName::EntryCrossing),
            "exit-crossing" => Some(TimelineRangeName::ExitCrossing),
            _ => None,
        }
    }
    pub fn css(self) -> &'static str {
        match self {
            TimelineRangeName::Cover => "cover",
            TimelineRangeName::Contain => "contain",
            TimelineRangeName::Entry => "entry",
            TimelineRangeName::Exit => "exit",
            TimelineRangeName::EntryCrossing => "entry-crossing",
            TimelineRangeName::ExitCrossing => "exit-crossing",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AnimationRangeEdge {
    Normal,
    Offset { name: Option<TimelineRangeName>, percent: Option<f32>, px: Option<f32> },
}

fn parse_timeline_offset(tok: &str) -> Option<(Option<f32>, Option<f32>)> {
    let t = tok.trim().to_ascii_lowercase();
    if let Some(n) = t.strip_suffix('%') {
        return n.trim().parse::<f32>().ok().map(|v| (Some(v / 100.0), None));
    }
    if let Some(n) = t.strip_suffix("px") {
        return n.trim().parse::<f32>().ok().map(|v| (None, Some(v)));
    }
    if t == "0" {
        return Some((Some(0.0), None));
    }
    None
}

pub fn parse_timeline_inset_pair_str(s: &str) -> (TimelineInset, TimelineInset) {
    parse_inset_pair(s)
}

fn parse_inset_pair(part: &str) -> (TimelineInset, TimelineInset) {
    let toks = crate::values::split_top_level_ws(part.trim());
    let a = toks.first().and_then(|t| TimelineInset::parse(t)).unwrap_or(TimelineInset::Auto);
    let b = toks.get(1).and_then(|t| TimelineInset::parse(t)).unwrap_or(a);
    (a, b)
}

fn parse_timeline_names(v: &str) -> Vec<String> {
    split_commas(v)
        .into_iter()
        .filter_map(|t| {
            let t = t.trim().trim_matches(|c| c == '"' || c == '\'');
            let low = t.to_ascii_lowercase();
            if t.is_empty() || low == "none" {
                None
            } else if t.starts_with("--") {
                Some(t.to_string())
            } else {
                None
            }
        })
        .collect()
}

fn parse_timeline_shorthand(v: &str, _view: bool) -> (Vec<String>, Vec<TimelineAxis>) {
    let mut names = Vec::new();
    let mut axes = Vec::new();
    for part in split_commas(v) {
        let toks = crate::values::split_top_level_ws(&part);
        let mut name = None;
        let mut axis = TimelineAxis::Block;
        for tok in toks {
            if let Some(a) = TimelineAxis::parse(&tok) {
                axis = a;
            } else {
                let t = tok.trim_matches(|c| c == '"' || c == '\'');
                let low = t.to_ascii_lowercase();
                if low == "none" {
                    name = None;
                } else if t.starts_with("--") {
                    name = Some(t.to_string());
                }
            }
        }
        if let Some(n) = name {
            names.push(n);
        }
        axes.push(axis);
    }
    (names, axes)
}

fn parse_animation_timeline(part: &str) -> AnimationTimelineSpec {
    let t = part.trim();
    let low = t.to_ascii_lowercase();
    if low == "auto" {
        return AnimationTimelineSpec::Auto;
    }
    if low == "none" {
        return AnimationTimelineSpec::None;
    }
    if t.starts_with("--") {
        return AnimationTimelineSpec::Named(t.to_string());
    }
    if let Some(inner) = t.strip_prefix("scroll(").and_then(|x| x.strip_suffix(')')) {
        let mut scroller = ScrollScroller::Nearest;
        let mut axis = TimelineAxis::Block;
        for tok in crate::values::split_top_level_ws(inner.trim()) {
            match tok.to_ascii_lowercase().as_str() {
                "root" => scroller = ScrollScroller::Root,
                "nearest" => scroller = ScrollScroller::Nearest,
                "self" => scroller = ScrollScroller::SelfElement,
                other => {
                    if let Some(a) = TimelineAxis::parse(other) {
                        axis = a;
                    }
                }
            }
        }
        return AnimationTimelineSpec::Scroll { scroller, axis };
    }
    if let Some(inner) = t.strip_prefix("view(").and_then(|x| x.strip_suffix(')')) {
        let toks = crate::values::split_top_level_ws(inner.trim());
        let mut axis = TimelineAxis::Block;
        let mut start = TimelineInset::Auto;
        let mut end = TimelineInset::Auto;
        let mut inset_toks: Vec<&str> = Vec::new();
        for tok in &toks {
            if let Some(a) = TimelineAxis::parse(tok) {
                axis = a;
            } else {
                inset_toks.push(*tok);
            }
        }
        if let Some(t) = inset_toks.first().and_then(|t| TimelineInset::parse(t)) {
            start = t;
        }
        if let Some(t) = inset_toks.get(1).and_then(|t| TimelineInset::parse(t)) {
            end = t;
        } else if !inset_toks.is_empty() {
            end = start;
        }
        return AnimationTimelineSpec::View { axis, inset_start: start, inset_end: end };
    }
    AnimationTimelineSpec::Auto
}

fn parse_range_edge(part: &str, _end: bool) -> AnimationRangeEdge {
    let toks = crate::values::split_top_level_ws(part.trim());
    if toks.is_empty() || toks[0].eq_ignore_ascii_case("normal") {
        return AnimationRangeEdge::Normal;
    }
    let mut name = None;
    let mut percent = None;
    let mut px = None;
    for tok in toks {
        if name.is_none() {
            if let Some(r) = TimelineRangeName::parse(&tok) {
                name = Some(r);
                continue;
            }
        }
        if let Some((p, x)) = parse_timeline_offset(&tok) {
            if percent.is_none() && px.is_none() {
                percent = p;
                px = x;
            }
        }
    }
    AnimationRangeEdge::Offset { name, percent, px }
}

fn parse_range_edges(v: &str, end: bool) -> Vec<AnimationRangeEdge> {
    split_commas(v).iter().map(|part| parse_range_edge(part, end)).collect()
}

fn parse_animation_range_shorthand(v: &str) -> (Vec<AnimationRangeEdge>, Vec<AnimationRangeEdge>) {
    let mut starts = Vec::new();
    let mut ends = Vec::new();
    for part in split_commas(v) {
        let toks = crate::values::split_top_level_ws(part.trim());
        if toks.is_empty() {
            continue;
        }
        if toks.len() == 1 && toks[0].eq_ignore_ascii_case("normal") {
            starts.push(AnimationRangeEdge::Normal);
            ends.push(AnimationRangeEdge::Normal);
            continue;
        }
        let mut edges: Vec<AnimationRangeEdge> = Vec::new();
        let mut i = 0usize;
        while i < toks.len() {
            let tok = &toks[i];
            if let Some(r) = TimelineRangeName::parse(tok) {
                let mut percent = None;
                let mut px = None;
                if i + 1 < toks.len() {
                    if let Some((p, x)) = parse_timeline_offset(&toks[i + 1]) {
                        percent = p;
                        px = x;
                        i += 1;
                    }
                }
                edges.push(AnimationRangeEdge::Offset { name: Some(r), percent, px });
            } else if let Some((p, x)) = parse_timeline_offset(tok) {
                edges.push(AnimationRangeEdge::Offset { name: None, percent: p, px: x });
            }
            i += 1;
        }
        match edges.len() {
            0 => {
                starts.push(AnimationRangeEdge::Normal);
                ends.push(AnimationRangeEdge::Normal);
            }
            1 => {
                let e = edges[0];
                starts.push(e);
                match e {
                    AnimationRangeEdge::Offset { name: Some(r), .. } => {
                        ends.push(AnimationRangeEdge::Offset { name: Some(r), percent: None, px: None });
                    }
                    _ => ends.push(AnimationRangeEdge::Normal),
                }
            }
            _ => {
                starts.push(edges[0]);
                ends.push(edges[1]);
            }
        }
    }
    (starts, ends)
}

fn parse_animation_shorthand(style: &mut ComputedStyle, value: &str) {
    // The `animation` shorthand resets the reset-only timeline and range
    // longhands to their initial values.
    Rc::make_mut(&mut style.extras).animation_timelines.clear();
    Rc::make_mut(&mut style.extras).animation_range_starts.clear();
    Rc::make_mut(&mut style.extras).animation_range_ends.clear();
    let mut names = Vec::new();
    let mut durations = Vec::new();
    let mut delays = Vec::new();
    let mut counts = Vec::new();
    let mut directions = Vec::new();
    let mut fills = Vec::new();
    let mut states = Vec::new();
    let mut timings = Vec::new();
    for part in split_commas(value) {
        let mut name: Option<String> = None;
        let mut duration = 0.0f32;
        let mut delay = 0.0f32;
        let mut seen_time = false;
        let mut count = 1.0f32;
        let mut direction = AnimationDirection::Normal;
        let mut fill = AnimationFillMode::None;
        let mut state = AnimationPlayState::Running;
        let mut timing = TransitionTiming::Ease;
        let mut seen_fill = false;
        for tok in crate::values::split_top_level_ws(&part) {
            let low = tok.to_ascii_lowercase();
            if let Some(ms) = parse_transition_time_ms(tok) {
                if !seen_time {
                    duration = ms.max(0.0);
                    seen_time = true;
                } else {
                    delay = ms;
                }
            } else if let Some(t) = parse_transition_timing(tok) {
                timing = t;
            } else if low == "infinite" {
                count = f32::INFINITY;
            } else if let Some(d) = AnimationDirection::parse(&low) {
                direction = d;
            } else if let Some(f) = AnimationFillMode::parse(&low) {
                if low == "none" && name.is_none() && !seen_fill {
                    name = Some("none".to_string());
                } else {
                    fill = f;
                    seen_fill = true;
                }
            } else if let Some(p) = AnimationPlayState::parse(&low) {
                state = p;
            } else if let Ok(n) = low.parse::<f32>() {
                if n >= 0.0 {
                    count = n;
                }
            } else if name.is_none() {
                name = Some(tok.trim_matches(|c| c == '"' || c == '\'').to_string());
            }
        }
        names.push(name.unwrap_or_else(|| "none".to_string()));
        durations.push(duration);
        delays.push(delay);
        counts.push(count);
        directions.push(direction);
        fills.push(fill);
        states.push(state);
        timings.push(timing);
    }
    if !names.is_empty() {
        Rc::make_mut(&mut style.extras).animation_names = names;
        Rc::make_mut(&mut style.extras).animation_durations = durations;
        Rc::make_mut(&mut style.extras).animation_delays = delays;
        Rc::make_mut(&mut style.extras).animation_iteration_counts = counts;
        Rc::make_mut(&mut style.extras).animation_directions = directions;
        Rc::make_mut(&mut style.extras).animation_fill_modes = fills;
        Rc::make_mut(&mut style.extras).animation_play_states = states;
        Rc::make_mut(&mut style.extras).animation_timings = timings;
    }
}


fn parse_flex_shorthand(style: &mut ComputedStyle, value: &str, ctx: &StyleCtx) {
    let tokens = split_tokens(value);
    if tokens.is_empty() {
        return;
    }
    if tokens.len() == 1 {
        let t = &tokens[0];
        if t == "none" {
            style.flex_grow = 0.0;
            style.flex_shrink = 0.0;
            style.flex_basis = Length::Auto;
            return;
        }
        if t == "auto" {
            style.flex_grow = 1.0;
            style.flex_shrink = 1.0;
            style.flex_basis = Length::Auto;
            return;
        }
        if let Ok(n) = t.parse::<f32>() {
            style.flex_grow = n;
            style.flex_shrink = 1.0;
            style.flex_basis = Length::Percent(0.0);
            return;
        }
        if let Some(l) = parse_length(t, style.font_size, ctx.root_font_size, ctx.viewport) {
            style.flex_grow = 1.0;
            style.flex_shrink = 1.0;
            style.flex_basis = l;
        }
        return;
    }
    for (i, t) in tokens.iter().enumerate() {
        if i == 0 {
            if let Ok(n) = t.parse::<f32>() {
                style.flex_grow = n;
                continue;
            }
        }
        if i == 1 {
            if let Ok(n) = t.parse::<f32>() {
                style.flex_shrink = n;
                continue;
            }
        }
        if t == "auto" {
            style.flex_basis = Length::Auto;
        } else if t == "content" {
            style.flex_basis = Length::Auto;
        } else if let Some(l) = parse_length(t, style.font_size, ctx.root_font_size, ctx.viewport) {
            style.flex_basis = l;
        }
    }
}

fn parse_font_shorthand(style: &mut ComputedStyle, value: &str, ctx: &StyleCtx) {
    // [style] [variant] [weight] [stretch] size[/line-height] family. The
    // shorthand resets every sub-property it omits, so a `font: 16px x` rule
    // inside `<b>` is regular weight again.
    let tokens = split_tokens(value);
    let mut idx = 0;
    let mut font_style = FontStyle::Normal;
    let mut weight = 400u16;
    while idx < tokens.len() {
        let t = tokens[idx].to_ascii_lowercase();
        match t.as_str() {
            "italic" | "oblique" => font_style = FontStyle::Italic,
            "normal" | "small-caps" | "ultra-condensed" | "extra-condensed" | "condensed"
            | "semi-condensed" | "semi-expanded" | "expanded" | "extra-expanded"
            | "ultra-expanded" => {}
            "bold" | "bolder" => weight = 700,
            "lighter" => weight = 300,
            _ => match t.parse::<u16>() {
                Ok(n) => weight = n,
                Err(_) => break,
            },
        }
        idx += 1;
    }
    if idx >= tokens.len() {
        return;
    }
    style.font_style = font_style;
    style.font_weight = weight;
    let size_token = &tokens[idx];
    let (size_part, line_part) = match size_token.split_once('/') {
        Some((s, l)) => (s, Some(l)),
        None => (size_token.as_str(), None),
    };
    // The longhand resolves keywords and keeps the `medium` bookkeeping that
    // decides whether a monospace family drops to the 13px fixed default; an
    // explicit `font: 16px …` on body opts its `<code>` out of that.
    style.apply("font-size", size_part, ctx);
    if let Some(lp) = line_part {
        if let Ok(n) = lp.trim().parse::<f32>() {
            style.line_height_factor = Some(n);
            style.line_height = (n * style.font_size).max(1.0);
            style.line_height_normal = false;
            style.line_height_unitless = true;
        } else if let Some(lh) = parse_length(lp.trim(), ctx.font_size, ctx.root_font_size, ctx.viewport)
            .and_then(|l| l.resolve(ctx.font_size))
        {
            style.line_height_factor = None;
            style.line_height = lh.max(1.0);
            style.line_height_normal = false;
            style.line_height_unitless = false;
        }
    } else {
        // The `font` shorthand resets `line-height` to normal when it omits one.
        style.line_height_factor = Some(1.2);
        style.line_height = (style.font_size * 1.2).max(1.0);
        style.line_height_normal = true;
        style.line_height_unitless = false;
    }
    idx += 1;
    if idx < tokens.len() {
        style.apply("font-family", &tokens[idx..].join(" "), ctx);
    }
}

/// Decodes CSS string escapes such as `\a` (newline), `\2014` (em dash) and
/// `\\`, which appear in `content` values.
/// The text a `content` value renders, as one run: quoted strings are
/// concatenated (`"a" "b"` → `ab`), `open-quote`/`close-quote` render the
/// default quotation marks, and `url()`/`counter()`/`attr()` contribute no
/// text of their own. `None` when nothing would be drawn.
pub fn content_text(value: &str) -> Option<String> {
    let mut out = String::new();
    let mut any = false;
    let mut rest = value;
    loop {
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        let first = rest.chars().next().unwrap_or(' ');
        if first == '"' || first == '\'' {
            let quote = first;
            let mut text = String::new();
            let mut escaped = false;
            let mut end = None;
            for (idx, ch) in rest.char_indices().skip(1) {
                if escaped {
                    text.push(ch);
                    escaped = false;
                    continue;
                }
                if ch == '\\' {
                    escaped = true;
                    continue;
                }
                if ch == quote {
                    end = Some(idx + ch.len_utf8());
                    break;
                }
                text.push(ch);
            }
            out.push_str(&decode_css_escapes(&text));
            any = true;
            rest = match end {
                Some(e) => &rest[e..],
                None => "",
            };
            continue;
        }
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let token = &rest[..end];
        match token {
            "open-quote" => {
                out.push('\u{201C}');
                any = true;
            }
            "close-quote" => {
                out.push('\u{201D}');
                any = true;
            }
            "no-open-quote" | "no-close-quote" => {}
            t if t.starts_with("url(")
                || t.starts_with("counter(")
                || t.starts_with("counters(")
                || t.starts_with("attr(")
                || t.starts_with("image-set(") => {}
            t => {
                out.push_str(t);
                any = true;
            }
        }
        rest = &rest[end..];
    }
    if any {
        Some(out)
    } else {
        None
    }
}

/// `content` serialized the way Chromium does it: a string run is one quoted
/// string (`"a" "b"` → `"ab"`), a keyword or function stays as written.
pub fn content_css(value: &str) -> String {
    let trimmed = value.trim();
    let starts_function = trimmed.starts_with("url(")
        || trimmed.starts_with("counter(")
        || trimmed.starts_with("counters(")
        || trimmed.starts_with("attr(")
        || trimmed.starts_with("image-set(");
    let first = trimmed.chars().next().unwrap_or(' ');
    if first == '"' || first == '\'' {
        let text = content_text(trimmed).unwrap_or_default();
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    } else if starts_function {
        trimmed.to_string()
    } else {
        trimmed.split_whitespace().next().unwrap_or("").to_string()
    }
}

fn decode_css_escapes(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let mut hex = String::new();
        while hex.len() < 6 && chars.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
            hex.push(chars.next().unwrap());
        }
        if !hex.is_empty() {
            let cp = u32::from_str_radix(&hex, 16).unwrap_or(0xFFFD);
            if let Some(ch) = char::from_u32(cp) {
                out.push(ch);
            }
            if chars.peek() == Some(&' ') {
                chars.next();
            }
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// Replaces every `light-dark(a, b)` (including nested ones) with the arm for
/// the active colour scheme, leaving the rest of the value untouched.
fn resolve_light_dark(value: &str, dark: bool) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(pos) = rest.to_ascii_lowercase().find("light-dark(") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + "light-dark(".len()..];
        let mut depth = 1i32;
        let mut end = after.len();
        for (i, ch) in after.char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = i;
                        break;
                    }
                }
                _ => {}
            }
        }
        if depth != 0 {
            out.push_str(rest);
            return out;
        }
        let args = crate::values::split_commas(&after[..end]);
        let pick = if dark {
            args.get(1).or_else(|| args.first())
        } else {
            args.first()
        };
        if let Some(pick) = pick {
            out.push_str(&resolve_light_dark(pick, dark));
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Parses `grid-template-areas` row strings into rows of cell names.
/// `.` and `...` cells become empty strings.
fn parse_grid_areas(value: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut rest = value.trim();
    while let Some(start) = rest.find(['\'', '"']) {
        let quote = rest.as_bytes()[start] as char;
        let Some(rel_end) = rest[start + 1..].find(quote) else {
            break;
        };
        let row = &rest[start + 1..start + 1 + rel_end];
        let cells = row
            .split_whitespace()
            .map(|cell| {
                if cell.chars().all(|c| c == '.') {
                    String::new()
                } else {
                    cell.to_string()
                }
            })
            .collect::<Vec<_>>();
        if !cells.is_empty() {
            rows.push(cells);
        }
        rest = &rest[start + 1 + rel_end + 1..];
    }
    rows
}

/// Removes quoted strings (area names) from a `grid-template` value.
fn strip_quoted_strings(value: &str) -> String {
    let mut out = String::new();
    let mut quote = None;
    for c in value.chars() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => {
                if c == '\'' || c == '"' {
                    quote = Some(c);
                } else {
                    out.push(c);
                }
            }
        }
    }
    out
}

pub fn parse_grid_tracks(value: &str, font_size: f32, root_size: f32, viewport: Size) -> Vec<GridTrack> {
    let mut out = Vec::new();
    let tokens = split_tokens(value);
    let mut i = 0;
    while i < tokens.len() {
        let t = &tokens[i];
        if t == "none" {
            return Vec::new();
        }
        if let Some(rest) = t.strip_prefix("repeat(") {
            let rest = rest.trim_end_matches(')');
            let mut parts = rest.splitn(2, ',');
            let count_str = parts.next().unwrap_or("1").trim();
            let track_str = parts.next().unwrap_or("1fr");
            let inner = parse_grid_tracks(track_str, font_size, root_size, viewport);
            if count_str == "auto-fill" || count_str == "auto-fit" {
                // How many repetitions fit depends on the container width;
                // layout expands this placeholder against the real content box
                // (card grids are built exactly this way), keeping the inner
                // track definitions and whether empty tracks collapse.
                out.push(GridTrack::AutoRepeat {
                    tracks: inner,
                    fit: count_str == "auto-fit",
                });
                i += 1;
                continue;
            }
            let count = count_str.parse::<usize>().unwrap_or(1).min(24);
            for _ in 0..count {
                out.extend(inner.iter().cloned());
            }
            i += 1;
            continue;
        }
        if t.starts_with('[') {
            // Named grid lines `[content-start]` are labels, not tracks. A
            // line can have several names and `split_tokens` splits inside
            // the brackets, so consume through the closing `]`; otherwise the
            // middle name becomes a stray `auto` track.
            while i < tokens.len() && !tokens[i].ends_with(']') {
                i += 1;
            }
            i += 1;
            continue;
        }
        if t.ends_with(']') {
            i += 1;
            continue;
        }
        if t.starts_with("minmax(") {
            let inner = t.trim_start_matches("minmax(").trim_end_matches(')');
            let mut parts = inner.splitn(2, ',');
            let a = parse_track(parts.next().unwrap_or("0"), font_size, root_size, viewport);
            let b = parse_track(parts.next().unwrap_or("auto"), font_size, root_size, viewport);
            let (min_px, min_pct) = match a {
                GridTrack::Px(v) => (v, 0.0),
                GridTrack::Percent(p) => (0.0, p),
                _ => (0.0, 0.0),
            };
            let explicit_min = matches!(a, GridTrack::Px(_) | GridTrack::Percent(_));
            out.push(match b {
                GridTrack::Px(v) if min_pct == 0.0 => {
                    GridTrack::MinMax(min_px, v.max(min_px))
                }
                GridTrack::Px(v) => GridTrack::MinMaxPct {
                    min_px,
                    min_pct,
                    max_px: v,
                    max_pct: 0.0,
                },
                GridTrack::Percent(p) => GridTrack::MinMaxPct {
                    min_px,
                    min_pct,
                    max_px: 0.0,
                    max_pct: p,
                },
                GridTrack::Fr(f) => {
                    if explicit_min {
                        // Keep the floor (including zero for `minmax(0, 1fr)`),
                        // its percentage basis and the flex factor.
                        GridTrack::MinMaxFlex {
                            min_px,
                            min_pct,
                            auto_min: false,
                            flex: f,
                        }
                    } else {
                        // `auto`/`min-content`/`max-content` minimum keeps the
                        // automatic minimum of a bare flexible track.
                        GridTrack::Fr(f)
                    }
                }
                GridTrack::Auto | GridTrack::MinContent | GridTrack::MaxContent => {
                    let max = match b {
                        GridTrack::Auto => TrackKeyword::Auto,
                        GridTrack::MinContent => TrackKeyword::MinContent,
                        _ => TrackKeyword::MaxContent,
                    };
                    GridTrack::MinMaxIntrinsic {
                        min_px,
                        min_pct,
                        auto_min: !explicit_min,
                        max,
                    }
                }
                GridTrack::AutoRepeat { tracks, fit } => {
                    GridTrack::AutoRepeat { tracks, fit }
                }
                GridTrack::MinMax(_, m) => GridTrack::MinMax(min_px, m.max(min_px)),
                GridTrack::MinMaxPct { .. }
                | GridTrack::MinMaxFlex { .. }
                | GridTrack::MinMaxIntrinsic { .. } => GridTrack::MinMax(min_px, min_px),
            });
        } else {
            out.push(parse_track(t, font_size, root_size, viewport));
        }
        i += 1;
    }
    out
}

/// Expand `repeat(<n>, <tracks>)` so its contents can be inspected position by
/// position. `auto-fill`/`auto-fit` become a single repetition, matching
/// `parse_grid_tracks`.
fn expand_repeat(value: &str) -> String {
    let mut out = value.to_string();
    for _ in 0..8 {
        let Some(pos) = out.find("repeat(") else { break };
        let chars: Vec<char> = out.chars().collect();
        let start = out[..pos].chars().count();
        let mut depth = 0i32;
        let mut end = None;
        for (idx, c) in chars.iter().enumerate().skip(start) {
            if *c == '(' {
                depth += 1;
            } else if *c == ')' {
                depth -= 1;
                if depth == 0 {
                    end = Some(idx);
                    break;
                }
            }
        }
        let Some(end) = end else { break };
        let inner_all: String = chars[start + "repeat(".len()..end].iter().collect();
        let mut parts = inner_all.splitn(2, ',');
        let count_str = parts.next().unwrap_or("1").trim();
        let inner = parts.next().unwrap_or("1fr").trim();
        let count = count_str.parse::<usize>().unwrap_or(1).clamp(1, 24);
        let replacement = std::iter::repeat(inner).take(count).collect::<Vec<_>>().join(" ");
        let prefix: String = chars[..start].iter().collect();
        let suffix: String = chars[end + 1..].iter().collect();
        out = format!("{prefix}{replacement}{suffix}");
    }
    out
}

/// Parse an `anchor-name`/`position-anchor` dashed-ident list.
fn parse_anchor_name_list(value: &str) -> Vec<String> {
    value
        .split(|c: char| c == ',' || c.is_whitespace())
        .map(str::trim)
        .filter(|t| t.starts_with("--") && t.len() > 2)
        .map(str::to_string)
        .collect()
}

/// Parse the fallback list of `position-try-fallbacks` or `position-try`.
fn parse_fallback_list(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in value.split(',') {
        for tok in split_top_level_ws(part.trim()) {
            let low = tok.to_ascii_lowercase();
            if matches!(low.as_str(), "normal" | "none" | "most-width" | "most-height") {
                continue;
            }
            if tok.starts_with("--") {
                out.push(tok.to_string());
            } else if matches!(
                low.as_str(),
                "flip-block" | "flip-inline" | "flip-start" | "flip-end"
            ) {
                out.push(low);
            }
        }
    }
    out
}

/// Parse `subgrid [line] [line]` and return the line-name groups declared
/// after the keyword. `None` means the value is not a subgrid template.
fn parse_subgrid_value(value: &str) -> Option<Vec<Vec<String>>> {
    let t = value.trim();
    if t.len() < 7 || !t[..7].eq_ignore_ascii_case("subgrid") {
        return None;
    }
    let rest = &t[7..];
    if rest
        .chars()
        .next()
        .is_some_and(|c| !c.is_whitespace() && c != '[')
    {
        return None;
    }
    let mut out = Vec::new();
    let mut chars = rest.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if c != '[' {
            return None;
        }
        chars.next();
        let mut body = String::new();
        while let Some(c) = chars.next() {
            if c == ']' {
                break;
            }
            body.push(c);
        }
        out.push(body.split_whitespace().map(str::to_string).collect());
    }
    Some(out)
}

/// Collect the names declared on each line of a `grid-template-*` value, so
/// items placed on named lines (`grid-column: content / extended-full-end`)
/// can be resolved. The result always has one entry per grid line.
pub fn parse_grid_line_names(value: &str) -> Vec<Vec<String>> {
    let tokens = split_tokens(&expand_repeat(value));
    let mut lines: Vec<Vec<String>> = vec![Vec::new()];
    let mut i = 0;
    while i < tokens.len() {
        let t = tokens[i].trim();
        if t.is_empty() {
            i += 1;
            continue;
        }
        if t == "none" {
            return vec![Vec::new()];
        }
        if t.starts_with('[') {
            // `[full-start]` is usually one token, but `[a b]` can be split
            // over several, so collect until the closing bracket.
            let mut body = String::new();
            loop {
                let piece = tokens[i].trim();
                let piece = if body.is_empty() { piece.trim_start_matches('[') } else { piece };
                match piece.find(']') {
                    Some(end) => {
                        body.push(' ');
                        body.push_str(&piece[..end]);
                        break;
                    }
                    None => {
                        body.push(' ');
                        body.push_str(piece);
                    }
                }
                i += 1;
                if i >= tokens.len() {
                    break;
                }
            }
            for name in body.split_whitespace() {
                if let Some(line) = lines.last_mut() {
                    line.push(name.to_string());
                }
            }
            i += 1;
            continue;
        }
        // Every other token is a track, which introduces the next line.
        lines.push(Vec::new());
        i += 1;
    }
    lines
}

/// Split a math function's arguments on top-level commas.
fn split_math_args(value: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, c) in value.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(value[start..i].trim());
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(value[start..].trim());
    out.retain(|a| !a.is_empty());
    out
}

fn parse_track(token: &str, font_size: f32, root_size: f32, viewport: Size) -> GridTrack {
    let t = token.trim();
    if t == "auto" {
        return GridTrack::Auto;
    }
    if t == "min-content" {
        return GridTrack::MinContent;
    }
    if t == "max-content" {
        return GridTrack::MaxContent;
    }
    if let Some(fr) = t.strip_suffix("fr") {
        return GridTrack::Fr(fr.trim().parse::<f32>().unwrap_or(1.0).max(0.0));
    }
    // `max()`, `min()` and `clamp()` are common in fluid grid templates, e.g.
    // MDN's `max(var(--a), calc(50vw - 720px + 1rem))` gutter. Their arguments
    // are lengths, so evaluate them up front against this viewport.
    for (name, close) in [("max(", ')'), ("min(", ')'), ("clamp(", ')')] {
        if let Some(rest) = t.strip_prefix(name).and_then(|r| r.strip_suffix(close)) {
            let args: Vec<f32> = split_math_args(rest)
                .iter()
                .map(|a| match parse_length(a, font_size, root_size, viewport) {
                    Some(Length::Px(v)) => v,
                    Some(Length::Percent(p)) => viewport.w * p / 100.0,
                    Some(Length::Calc { px, pct }) => px + viewport.w * pct / 100.0,
                    Some(Length::Clamped { min, max, px, pct }) => {
                        (px + viewport.w * pct / 100.0).min(max).max(min)
                    }
                    _ => 0.0,
                })
                .collect();
            if args.is_empty() {
                return GridTrack::Auto;
            }
            let v = match name {
                "max(" => args.iter().cloned().fold(f32::NEG_INFINITY, f32::max),
                "min(" => args.iter().cloned().fold(f32::INFINITY, f32::min),
                _ => {
                    // clamp(min, preferred, max)
                    let lo = args[0];
                    let preferred = args.get(1).copied().unwrap_or(lo);
                    let hi = args.get(2).copied().unwrap_or(preferred);
                    preferred.max(lo).min(hi)
                }
            };
            return GridTrack::Px(v.max(0.0));
        }
    }
    match parse_length(t, font_size, root_size, viewport) {
        Some(Length::Px(v)) => GridTrack::Px(v),
        Some(Length::Percent(p)) => GridTrack::Percent(p),
        Some(Length::Clamped { min, max, px, pct }) => {
            GridTrack::Px((px + viewport.w * pct / 100.0).min(max).max(min))
        }
        Some(Length::Calc { px, pct }) => {
            if px != 0.0 {
                GridTrack::Px(px)
            } else {
                GridTrack::Percent(pct)
            }
        }
        _ => GridTrack::Auto,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> StyleCtx {
        StyleCtx {
            font_size: 16.0,
            root_font_size: 16.0,
            viewport: Size::new(1000.0, 800.0),
            current_color: Color::BLACK,
            base_url: Url::parse("about:blank").unwrap(),
            prefers_dark: false,
            color_profiles: ColorProfiles::default(),
        }
    }

    #[test]
    fn contrast_color_profiles_and_cmyk_work_in_properties_and_gradients() {
        let mut s = ComputedStyle::initial();
        let mut c = ctx();
        let mut profiles = ColorProfiles::new();
        profiles.define("--brand", veyra_common::BuiltinProfile::DisplayP3);
        c.color_profiles = profiles;

        assert!(s.apply("color", "contrast-color(#767676)", &c));
        assert_eq!(s.color, Color::BLACK);
        assert!(s.apply("color", "contrast-color(#757575)", &c));
        assert_eq!(s.color, Color::WHITE);
        assert!(s.apply(
            "color",
            "color-mix(in srgb, contrast-color(black), black)",
            &c
        ));
        assert_eq!(s.color, Color::rgb(128, 128, 128));

        assert!(s.apply("background-color", "color(--brand 0.5 0.4 0.3)", &c));
        assert_eq!(s.background_color, Color::rgb(132, 101, 73));
        assert!(s.apply("border", "2px solid device-cmyk(0.2 0.4 0.6 0.1)", &c));
        assert_eq!(s.border_color[0], Color::rgb(184, 138, 92));
        assert!(s.apply(
            "background-image",
            "linear-gradient(contrast-color(black), contrast-color(white))",
            &c
        ));
        let gradient = s.background_layers[0].gradient_style.as_ref().unwrap();
        assert_eq!(gradient.stops[0].color, Color::WHITE);
        assert_eq!(gradient.stops[1].color, Color::BLACK);

        // An unknown profile leaves the earlier colour unchanged.
        let before = s.background_color;
        s.apply("background-color", "color(--unknown 0.5 0.4 0.3)", &c);
        assert_eq!(s.background_color, before);
    }

    #[test]
    fn medium_monospace_uses_chromes_fixed_default_size() {
        let mut s = ComputedStyle::inherit_base(&ComputedStyle::initial());
        Rc::make_mut(&mut s.extras).font_family = "monospace".into();
        s.resolve_medium_monospace();
        assert_eq!(s.font_size, 13.0);

        // A relative size resolves against that 13px base, and a descendant
        // inheriting the resolved face does not get scaled a second time.
        let mut t = ComputedStyle::inherit_base(&s);
        let mut c = ctx();
        c.font_size = s.font_size;
        assert!(t.apply("font-size", ".9em", &c));
        assert_eq!(t.font_size, 11.7);
        t.resolve_medium_monospace();
        assert_eq!(t.font_size, 11.7);

        // An explicit length, even the same 16px, is not the medium keyword:
        // Chromium leaves code inside a 16px parent at 16px.
        let mut s = ComputedStyle::inherit_base(&ComputedStyle::initial());
        Rc::make_mut(&mut s.extras).font_family = "monospace".into();
        assert!(s.apply("font-size", "16px", &ctx()));
        s.resolve_medium_monospace();
        assert_eq!(s.font_size, 16.0);
    }

    #[test]
    fn font_shorthand_resets_its_longhands() {
        // `body { font: 16px sans-serif }` is an explicit length, so a
        // monospace descendant stays at 16px like Chromium's.
        let c = ctx();
        let mut body = ComputedStyle::inherit_base(&ComputedStyle::initial());
        body.font_weight = 700;
        assert!(body.apply("font", "16px Segoe UI, sans-serif", &c));
        assert!(!body.font_size_medium);
        assert_eq!(body.font_weight, 400);
        assert_eq!(body.font_family, "Segoe UI, sans-serif");
        let mut code = ComputedStyle::inherit_base(&body);
        Rc::make_mut(&mut code.extras).font_family = "monospace".into();
        code.resolve_medium_monospace();
        assert_eq!(code.font_size, 16.0);
        // Keywords go through the longhand too.
        let mut s = ComputedStyle::inherit_base(&ComputedStyle::initial());
        assert!(s.apply("font", "italic bold small serif", &c));
        assert_eq!((s.font_size, s.font_weight, s.font_style), (13.0, 700, FontStyle::Italic));
    }

    #[test]
    fn keeps_a_content_run_and_serializes_it() {
        let mut s = ComputedStyle::initial();
        let c = ctx();
        assert!(s.apply("content", "\"a\" \"b\"", &c));
        assert_eq!(s.content.as_deref(), Some("\"a\" \"b\""));
        assert_eq!(s.content.as_deref().and_then(content_text).as_deref(), Some("ab"));
        assert_eq!(content_css(s.content.as_deref().unwrap()), "\"ab\"");
        assert!(s.apply("content", "open-quote", &c));
        assert_eq!(content_css("open-quote"), "open-quote");
        assert_eq!(content_text("open-quote").as_deref(), Some("\u{201C}"));
        assert!(s.apply("content", "none", &c));
        assert_eq!(s.content, None);
    }

    #[test]
    fn applies_box_and_text() {
        let mut s = ComputedStyle::initial();
        let c = ctx();
        assert!(s.apply("display", "block", &c));
        assert!(s.apply("margin", "10px 20px", &c));
        assert_eq!(s.margin.top, Length::Px(10.0));
        assert_eq!(s.margin.right, Length::Px(20.0));
        assert!(s.apply("font-size", "20px", &c));
        assert!(s.apply("line-height", "1.5", &c));
        assert_eq!(s.line_height, 30.0);
        assert_eq!(s.line_height_factor, Some(1.5));
        assert!(s.apply("color", "#ff0000", &c));
        assert_eq!(s.color, Color::rgb(255, 0, 0));
        assert!(s.apply("border", "2px solid blue", &c));
        assert_eq!(s.border_style[0], BorderStyle::Solid);
        assert_eq!(s.border_width.top, Length::Px(2.0));
        assert_eq!(s.border_color[0], Color::rgb(0, 0, 255));
        assert!(s.apply("width", "50%", &c));
        assert_eq!(s.width, Length::Percent(50.0));
    }

    #[test]
    fn content_escapes_decode() {
        let c = ctx();
        let mut s = ComputedStyle::initial();
        s.apply("content", r#""\a""#, &c);
        assert_eq!(
            s.content.as_deref().and_then(content_text).as_deref(),
            Some("\n")
        );
        s.apply("content", r#""\2014""#, &c);
        assert_eq!(
            s.content.as_deref().and_then(content_text).as_deref(),
            Some("\u{2014}")
        );
    }

    #[test]
    fn light_dark_follows_color_scheme() {
        let c = ctx();
        let mut s = ComputedStyle::initial();

        s.apply("color", "light-dark(#eee, #222)", &c);
        assert_eq!(s.color, Color::rgb(238, 238, 238));
        s.apply("color-scheme", "dark", &c);
        s.apply("color", "light-dark(#eee, #222)", &c);
        assert_eq!(s.color, Color::rgb(34, 34, 34));
        s.apply("background", "light-dark(white, rgb(0, 0, 0))", &c);
        assert_eq!(s.background_color, Color::rgb(0, 0, 0));
    }

    #[test]
    fn modern_colours_apply_to_paint_properties() {
        let c = ctx();
        let mut s = ComputedStyle::initial();
        s.apply("color", "oklch(0.7 0.1 120)", &c);
        s.apply("background-color", "color-mix(in srgb, red, blue)", &c);
        s.apply("border", "2px solid lab(50% 40 30)", &c);
        s.apply("background-image", "linear-gradient(color-mix(in oklch, red, blue), color(display-p3 0.5 0.4 0.3))", &c);
        let close = |got: Color, r: u8, g: u8, b: u8| {
            let d = |a: u8, b: u8| (a as i32 - b as i32).abs();
            assert!(d(got.r, r) <= 1 && d(got.g, g) <= 1 && d(got.b, b) <= 1,
                "{got:?} vs ({r},{g},{b})");
        };
        close(s.color, 150, 168, 94);
        close(s.background_color, 128, 0, 128);
        close(s.border_color[0], 187, 88, 70);
        let layer = &s.background_layers[0];
        let grad = layer.gradient.as_ref().expect("gradient");
        assert_eq!(grad.1.len(), 2);
        close(grad.1[0].color, 186, 0, 194);
        close(grad.1[1].color, 132, 101, 73);
        // hwb, extended color() spaces, relative syntax and gradient spaces.
        s.apply("background-color", "hwb(0 20% 40%)", &c);
        close(s.background_color, 153, 51, 51);
        s.apply("color", "hwb(210 10% 20%)", &c);
        close(s.color, 26, 115, 204);
        s.apply("color", "rgb(from red calc(r - 255) calc(g + 255) b)", &c);
        close(s.color, 0, 255, 0);
        s.apply("color", "hwb(from red h 25% 25%)", &c);
        close(s.color, 191, 64, 64);
        s.apply("background-color", "rgb(from red r g b / 0.5)", &c);
        assert_eq!(s.background_color, Color::rgba(255, 0, 0, 128));
        s.apply("background-image", "linear-gradient(90deg in oklch, red, blue)", &c);
        let g2 = s.background_layers[0].gradient_style.as_ref().expect("style");
        assert_eq!(g2.space, veyra_common::ColorSpace::Oklch);
        assert_eq!(g2.kind, GradientKind::Linear);
    }
    #[test]
    fn unitless_calc_line_height_inherits_as_factor() {
        let c = ctx();
        let mut s = ComputedStyle::initial();
        assert!(s.apply("line-height", "calc(1 + 0.6)", &c));
        assert_eq!(s.line_height_factor, Some(1.6));
        assert_eq!(s.line_height, 25.6);
        let mut child = ComputedStyle::inherit_base(&s);
        child.apply("font-size", "20px", &c);
        assert_eq!(child.line_height, 32.0);
    }

    #[test]
    fn unitless_line_height_inherits_as_factor() {
        let c = ctx();
        let mut parent = ComputedStyle::initial();
        parent.apply("line-height", "1.5", &c);
        assert_eq!(parent.line_height, 24.0);
        let mut child = ComputedStyle::inherit_base(&parent);
        assert_eq!(child.line_height, 24.0);
        child.apply("font-size", "10px", &c);
        assert_eq!(child.line_height, 15.0);
        // A length line-height inherits computed, not re-scaled.
        parent.apply("line-height", "30px", &c);
        let mut fixed = ComputedStyle::inherit_base(&parent);
        fixed.apply("font-size", "10px", &c);
        assert_eq!(fixed.line_height, 30.0);
    }

    #[test]
    fn flex_and_grid_values() {
        let mut s = ComputedStyle::initial();
        let c = ctx();
        s.apply("display", "flex", &c);
        assert_eq!(s.display, Display::Flex);
        s.apply("flex", "1 0 200px", &c);
        assert_eq!(s.flex_grow, 1.0);
        assert_eq!(s.flex_basis, Length::Px(200.0));
        s.apply("grid-template-columns", "repeat(3, 1fr)", &c);
        assert_eq!(s.grid_columns.len(), 3);
        assert_eq!(s.grid_columns[0], GridTrack::Fr(1.0));
        // A line name may hold several names; they are labels, not an extra
        // `auto` track (MDN's one-sidebar template starts with three).
        s.apply(
            "grid-template-columns",
            "[full-start sidebar-start left-sidebar-start] 240px [sidebar-end] 32px [content-start] minmax(0,496px) [content-end] 1fr",
            &c,
        );
        assert_eq!(s.grid_columns.len(), 4, "tracks: {:?}", s.grid_columns);
        assert_eq!(s.grid_columns[0], GridTrack::Px(240.0));
        s.apply("justify-content", "space-between", &c);
        assert_eq!(s.justify_content, Align::SpaceBetween);
    }

    #[test]
    fn display_flow_root_sets_bfc_flag_and_wide_keyword_copies_it() {
        let mut s = ComputedStyle::initial();
        let c = ctx();
        s.apply("display", "flow-root", &c);
        assert_eq!(s.display, Display::Block);
        assert!(s.flow_root);
        s.apply("display", "block", &c);
        assert_eq!(s.display, Display::Block);
        assert!(!s.flow_root);
        s.apply("display", "block flow-root", &c);
        assert_eq!(s.display, Display::Block);
        assert!(s.flow_root);
        s.apply("display", "inline flow-root", &c);
        assert_eq!(s.display, Display::InlineBlock);
        assert!(s.flow_root);
        let mut inherited = ComputedStyle::initial();
        inherited.copy_property_from(&s, "display");
        assert_eq!(inherited.display, Display::InlineBlock);
        assert!(inherited.flow_root);
        assert!(s.apply("display", "flow", &c));
        assert_eq!(s.display, Display::Block);
        assert!(!s.flow_root);
    }

    #[test]
    fn list_style_disclosure_values_and_shorthand_reset() {
        let mut s = ComputedStyle::initial();
        let c = ctx();
        s.apply("list-style-type", "disclosure-open", &c);
        assert_eq!(s.list_style_type, ListStyleType::DisclosureOpen);
        assert_eq!(s.list_style_type.css_name(), "disclosure-open");
        assert!(s.list_style_type.is_disclosure());
        s.apply("list-style-position", "inside", &c);
        s.apply("list-style", "none", &c);
        assert_eq!(s.list_style_type, ListStyleType::None);
        assert_eq!(s.list_style_position, ListStylePosition::Outside);
        s.apply("list-style", "square inside", &c);
        assert_eq!(s.list_style_type, ListStyleType::Square);
        assert_eq!(s.list_style_position, ListStylePosition::Inside);
        assert_eq!(ListStyleType::DisclosureClosed.css_name(), "disclosure-closed");
    }

    #[test]
    fn auto_repeat_keeps_inner_track_and_fit_flag() {
        let mut s = ComputedStyle::initial();
        let c = ctx();
        s.apply(
            "grid-template-columns",
            "repeat(auto-fit, minmax(100px, 1fr))",
            &c,
        );
        assert_eq!(
            s.grid_columns,
            vec![GridTrack::AutoRepeat {
                tracks: vec![GridTrack::MinMaxFlex {
                    min_px: 100.0,
                    min_pct: 0.0,
                    auto_min: false,
                    flex: 1.0,
                }],
                fit: true,
            }]
        );
        s.apply("grid-template-columns", "minmax(0, 1fr)", &c);
        assert_eq!(
            s.grid_columns,
            vec![GridTrack::MinMaxFlex {
                min_px: 0.0,
                min_pct: 0.0,
                auto_min: false,
                flex: 1.0,
            }]
        );
        s.apply("grid-template-columns", "minmax(100px, 2fr) minmax(150px, 25%)", &c);
        assert_eq!(
            s.grid_columns,
            vec![
                GridTrack::MinMaxFlex {
                    min_px: 100.0,
                    min_pct: 0.0,
                    auto_min: false,
                    flex: 2.0,
                },
                GridTrack::MinMaxPct {
                    min_px: 150.0,
                    min_pct: 0.0,
                    max_px: 0.0,
                    max_pct: 25.0,
                },
            ]
        );
        s.apply(
            "grid-template-columns",
            "minmax(100px, max-content) minmax(auto, min-content) minmax(20%, auto)",
            &c,
        );
        assert_eq!(
            s.grid_columns,
            vec![
                GridTrack::MinMaxIntrinsic {
                    min_px: 100.0,
                    min_pct: 0.0,
                    auto_min: false,
                    max: TrackKeyword::MaxContent,
                },
                GridTrack::MinMaxIntrinsic {
                    min_px: 0.0,
                    min_pct: 0.0,
                    auto_min: true,
                    max: TrackKeyword::MinContent,
                },
                GridTrack::MinMaxIntrinsic {
                    min_px: 0.0,
                    min_pct: 20.0,
                    auto_min: false,
                    max: TrackKeyword::Auto,
                },
            ]
        );
    }

    #[test]
    fn background_shorthand_parses_comma_separated_layers() {
        let mut c = ctx();
        c.base_url = Url::parse("https://news.ycombinator.com/news.css").unwrap();
        let mut s = ComputedStyle::initial();
        // The icon-plus-gradient pattern: one comma starts the second layer,
        // and the trailing `no-repeat` belongs to that layer.
        assert!(s.apply(
            "background",
            "url(\"triangle.svg\"), linear-gradient(transparent, transparent) no-repeat",
            &c
        ));
        assert_eq!(s.background_layers.len(), 2);
        assert_eq!(
            s.background_layers[0].image.as_ref().map(|u| u.to_string()),
            Some("https://news.ycombinator.com/triangle.svg".to_string())
        );
        assert!(s.background_layers[1].gradient.is_some());
        // The trailing `no-repeat` belongs to the gradient layer only; the
        // image layer keeps the initial `repeat`.
        assert_eq!(s.background_repeat_at(0), BackgroundRepeat::Repeat);
        assert_eq!(s.background_repeat_at(1), BackgroundRepeat::NoRepeat);
    }

    #[test]
    fn background_image_longhand_parses_layers() {
        let mut c = ctx();
        c.base_url = Url::parse("https://news.ycombinator.com/news.css").unwrap();
        let mut s = ComputedStyle::initial();
        assert!(s.apply(
            "background-image",
            "url(\"triangle.svg\"), linear-gradient(transparent, transparent)",
            &c
        ));
        assert_eq!(
            s.background_layers[0].image.as_ref().map(|u| u.to_string()),
            Some("https://news.ycombinator.com/triangle.svg".to_string())
        );
        assert!(s.background_layers[1].gradient.is_some());
        assert!(s.apply("background-image", "none", &c));
        assert_eq!(s.background_layers.len(), 1);
        assert!(s.background_layers[0].image.is_none());
        assert!(s.background_layers[0].gradient.is_none());
    }

    #[test]
    fn background_position_and_origin_take_per_layer_lists() {
        let mut c = ctx();
        c.base_url = Url::parse("https://example.test/").unwrap();
        let mut s = ComputedStyle::initial();
        assert!(s.apply(
            "background-image",
            "url(a.png), linear-gradient(#fff, #000), url(b.png)",
            &c
        ));
        // All three layers survive, including two images of the same kind.
        assert_eq!(s.background_layers.len(), 3);
        assert!(s.background_layers[0].image.is_some());
        assert!(s.background_layers[1].gradient.is_some());
        assert!(s.background_layers[2].image.is_some());
        assert!(s.apply("background-position", "10px 20px, center top, right bottom", &c));
        assert_eq!(s.background_position_at(0), (Length::Px(10.0), Length::Px(20.0)));
        assert_eq!(
            s.background_position_at(1),
            (Length::Percent(50.0), Length::Percent(0.0))
        );
        assert_eq!(
            s.background_position_at(2),
            (Length::Percent(100.0), Length::Percent(100.0))
        );
        assert!(s.apply("background-origin", "border-box, content-box", &c));
        assert_eq!(s.background_origin_at(0), BackgroundOrigin::BorderBox);
        assert_eq!(s.background_origin_at(1), BackgroundOrigin::ContentBox);
        assert_eq!(s.background_origin_at(2), BackgroundOrigin::BorderBox);
    }

    #[test]
    fn two_keyword_repeat_normalizes_like_chromium() {
        let c = ctx();
        let mut s = ComputedStyle::initial();
        for (value, expected) in [
            ("repeat no-repeat", BackgroundRepeat::RepeatX),
            ("no-repeat repeat", BackgroundRepeat::RepeatY),
            ("repeat repeat", BackgroundRepeat::Repeat),
            ("no-repeat no-repeat", BackgroundRepeat::NoRepeat),
        ] {
            assert!(s.apply("background-repeat", value, &c));
            assert_eq!(s.background_repeat_at(0), expected, "{value}");
        }
    }

    #[test]
    fn background_repeat_and_size_take_per_layer_lists() {
        let c = ctx();
        let mut s = ComputedStyle::initial();
        assert!(s.apply(
            "background-image",
            "url(https://example.test/a.svg), url(https://example.test/b.svg)",
            &c
        ));
        assert!(s.apply("background-repeat", "no-repeat, repeat-x", &c));
        assert!(s.apply("background-size", "10px, 50% 20px", &c));
        assert_eq!(s.background_repeat_at(0), BackgroundRepeat::NoRepeat);
        assert_eq!(s.background_repeat_at(1), BackgroundRepeat::RepeatX);
        assert_eq!(
            s.background_size_at(0),
            BackgroundSize::Explicit(Length::Px(10.0), Length::Auto)
        );
        assert_eq!(
            s.background_size_at(1),
            BackgroundSize::Explicit(Length::Percent(50.0), Length::Px(20.0))
        );
        // A shorter list repeats cyclically, as CSS specifies.
        assert!(s.apply("background-repeat", "no-repeat", &c));
        assert_eq!(s.background_repeat_at(1), BackgroundRepeat::NoRepeat);
    }

    #[test]
    fn border_shorthand_inherit_copies_all_three_longhands() {
        let c = ctx();
        let mut parent = ComputedStyle::initial();
        assert!(parent.apply("border", "2px solid blue", &c));
        // `border` is not inherited, so the child starts without one.
        let mut child = ComputedStyle::inherit_base(&parent);
        assert_eq!(child.border_style[0], BorderStyle::None);
        child.copy_property_from(&parent, "border");
        assert_eq!(child.border_width.top, Length::Px(2.0));
        assert_eq!(child.border_style[0], BorderStyle::Solid);
        assert_eq!(child.border_color[0], Color::rgb(0, 0, 255));
    }

    #[test]
    fn inheritance() {
        let mut parent = ComputedStyle::initial();
        parent.color = Color::rgb(10, 20, 30);
        parent.font_size = 24.0;
        parent.display = Display::Block;
        let child = ComputedStyle::inherit_base(&parent);
        assert_eq!(child.color, parent.color);
        assert_eq!(child.font_size, 24.0);
        assert_eq!(child.display, Display::Inline);
    }
}

/// One `background-repeat` list item. Chromium collapses a two-keyword
/// `repeat no-repeat` pair back to the shorthand keyword (`repeat-x`), so that
/// is all the painter needs. `space`/`round` are not implemented and fall back
/// to `repeat`.
fn background_position_length(v: &str) -> Option<Length> {
    let v = v.trim();
    if let Some(p) = v.strip_suffix('%') {
        return p.trim().parse::<f32>().ok().map(Length::percent);
    }
    v.trim_end_matches("px")
        .trim()
        .parse::<f32>()
        .ok()
        .map(Length::px)
}

/// Parses one layer of `background-position`. A lone length is the x
/// position with `center` y; a lone vertical keyword centres x; a lone
/// horizontal keyword centres y. Two values may be in either order when they
/// name different axes (`top center`, `right bottom`).
fn parse_background_position(v: &str) -> (Length, Length) {
    let parts = split_top_level_ws(v);
    let keyword = |p: &str| -> Option<(bool, Length)> {
        match p {
            "left" => Some((true, Length::percent(0.0))),
            "right" => Some((true, Length::percent(100.0))),
            "top" => Some((false, Length::percent(0.0))),
            "bottom" => Some((false, Length::percent(100.0))),
            "center" => Some((true, Length::percent(50.0))),
            _ => None,
        }
    };
    let mut x = None;
    let mut y = None;
    let mut lengths = Vec::new();
    for part in &parts {
        if *part == "center" {
            if x.is_none() {
                x = Some(Length::percent(50.0));
            } else if y.is_none() {
                y = Some(Length::percent(50.0));
            } else {
                x = Some(Length::percent(50.0));
            }
        } else if let Some((horizontal, l)) = keyword(part) {
            if horizontal {
                if x.is_none() {
                    x = Some(l);
                } else if y.is_none() {
                    y = Some(Length::percent(50.0));
                    x = Some(l);
                }
            } else if y.is_none() {
                y = Some(l);
            }
        } else if let Some(l) = background_position_length(part) {
            lengths.push(l);
        }
    }
    // Bare lengths fill x then y. If a keyword already claimed an axis, the
    // next length belongs to the other one.
    for l in lengths {
        if x.is_none() {
            x = Some(l);
        } else if y.is_none() {
            y = Some(l);
        }
    }
    (
        x.unwrap_or_else(|| Length::percent(50.0)),
        y.unwrap_or_else(|| Length::percent(50.0)),
    )
}

fn parse_background_repeat(v: &str) -> BackgroundRepeat {
    let tokens: Vec<&str> = v.split_whitespace().collect();
    let keyword = |t: &str| match t {
        "repeat" => Some(true),
        "no-repeat" => Some(false),
        _ => None,
    };
    match tokens.as_slice() {
        ["repeat-x"] => BackgroundRepeat::RepeatX,
        ["repeat-y"] => BackgroundRepeat::RepeatY,
        ["repeat"] => BackgroundRepeat::Repeat,
        ["no-repeat"] => BackgroundRepeat::NoRepeat,
        [x, y] => match (keyword(x), keyword(y)) {
            (Some(true), Some(false)) => BackgroundRepeat::RepeatX,
            (Some(false), Some(true)) => BackgroundRepeat::RepeatY,
            (Some(true), Some(true)) => BackgroundRepeat::Repeat,
            (Some(false), Some(false)) => BackgroundRepeat::NoRepeat,
            _ => BackgroundRepeat::Repeat,
        },
        _ => BackgroundRepeat::Repeat,
    }
}

/// One `background-size` list item: `cover`, `contain`, `auto`, or one or
/// two lengths.
fn parse_background_size(v: &str, font_size: f32, ctx: &StyleCtx) -> BackgroundSize {
    let len = |text: &str| parse_length(text, font_size, ctx.root_font_size, ctx.viewport);
    match v.trim() {
        "cover" => BackgroundSize::Cover,
        "contain" => BackgroundSize::Contain,
        "auto" => BackgroundSize::Auto,
        other => {
            let parts = split_top_level_ws(other);
            match (
                parts.first().and_then(|p| len(p)),
                parts.get(1).and_then(|p| len(p)),
            ) {
                (Some(a), Some(b)) => BackgroundSize::Explicit(a, b),
                (Some(a), None) => BackgroundSize::Explicit(a, Length::Auto),
                _ => BackgroundSize::Auto,
            }
        }
    }
}

/// True for `clip: rect(...)` rectangles with no visible area, which is how
/// `.sr-only`/`.visually-hidden` classes take a label out of painting.
fn clip_rect_is_empty(value: &str) -> bool {
    let v = value.trim();
    let Some(inner) = v.strip_prefix("rect(").and_then(|r| r.strip_suffix(')')) else {
        return false;
    };
    let nums: Vec<f32> = inner
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|t| !t.is_empty())
        .filter_map(|t| t.trim().trim_end_matches("px").parse::<f32>().ok())
        .collect();
    if nums.len() != 4 {
        return false;
    }
    // rect(top, right, bottom, left): empty when the edges cross.
    let (top, right, bottom, left) = (nums[0], nums[1], nums[2], nums[3]);
    right <= left || bottom <= top
}

/// Parses `object-position`: the one- and two-value forms, plus the
/// three- and four-value keyword forms (`left 10px top 20px`, `right 10%
/// bottom`, `top center`). A keyword and its offset are folded into one
/// length (`right 10px` becomes `calc(100% - 10px)`), because the computed
/// style keeps one length per axis.
fn parse_object_position(
    v: &str,
    font_size: f32,
    root_font_size: f32,
    vp: Size,
) -> Option<(Length, Length)> {
    let center = Length::percent(50.0);
    let toks: Vec<&str> = v.split_whitespace().collect();
    if toks.is_empty() || toks.len() > 4 {
        return None;
    }
    let kw_of = |t: &str| -> Option<(u8, Length)> {
        match t.to_ascii_lowercase().as_str() {
            "left" => Some((0, Length::percent(0.0))),
            "right" => Some((0, Length::percent(100.0))),
            "top" => Some((1, Length::percent(0.0))),
            "bottom" => Some((1, Length::percent(100.0))),
            "center" => Some((2, center)),
            _ => None,
        }
    };
    let parse_one = |t: &str| -> Option<Length> {
        if let Some((_, l)) = kw_of(t) {
            return Some(l);
        }
        parse_length(t, font_size, root_font_size, vp)
    };
    if toks.len() <= 2 {
        // Positional form: the first value is horizontal, the second vertical,
        // unless the first is a vertical keyword (`top left`).
        if toks.len() == 1 {
            let t = toks[0];
            if let Some((axis, l)) = kw_of(t) {
                return Some(if axis == 1 {
                    (center, l)
                } else if axis == 2 {
                    (center, center)
                } else {
                    (l, center)
                });
            }
            return Some((parse_one(t)?, center));
        }
        if let (Some((1, y)), Some((0, x))) = (kw_of(toks[0]), kw_of(toks[1])) {
            return Some((x, y));
        }
        let x = parse_one(toks[0])?;
        let y = if matches!(toks[1].to_ascii_lowercase().as_str(), "left" | "right") {
            center
        } else {
            parse_one(toks[1])?
        };
        return Some((x, y));
    }
    // Three- and four-value form: [left|right|center] [offset]? &&
    // [top|bottom|center] [offset]?.
    let mut x: Option<(f32, f32, Option<Length>)> = None; // (base %, sign, offset)
    let mut y: Option<(f32, f32, Option<Length>)> = None;
    let mut center_at: Option<usize> = None;
    let mut used = vec![false; toks.len()];
    let is_kw = |t: &str| kw_of(t).is_some();
    let mut i = 0;
    while i < toks.len() {
        let low = toks[i].to_ascii_lowercase();
        let slot = match low.as_str() {
            "left" => Some((0usize, 0.0f32, 1.0f32)),
            "right" => Some((0, 100.0, -1.0)),
            "top" => Some((1, 0.0, 1.0)),
            "bottom" => Some((1, 100.0, -1.0)),
            "center" => {
                if center_at.is_some() {
                    return None;
                }
                center_at = Some(i);
                used[i] = true;
                i += 1;
                continue;
            }
            _ => None,
        };
        let Some((axis, base, sign)) = slot else {
            // Lengths are only accepted right after `left`/`right`/`top`/`bottom`.
            return None;
        };
        used[i] = true;
        let target = if axis == 0 { &mut x } else { &mut y };
        if target.is_some() {
            return None;
        }
        let mut off = None;
        if i + 1 < toks.len() && !used[i + 1] && !is_kw(toks[i + 1]) {
            let l = parse_length(toks[i + 1], font_size, root_font_size, vp)?;
            off = Some(l);
            used[i + 1] = true;
            i += 1;
        }
        *target = Some((base, sign, off));
        i += 1;
    }
    if let Some(_) = center_at {
        if x.is_none() {
            x = Some((50.0, 1.0, None));
        } else if y.is_none() {
            y = Some((50.0, 1.0, None));
        } else {
            return None;
        }
    }
    if used.iter().any(|u| !u) {
        return None;
    }
    let resolve = |slot: Option<(f32, f32, Option<Length>)>| -> Length {
        let (base, sign, off) = slot.unwrap_or((50.0, 1.0, None));
        let Some(l) = off else {
            return Length::percent(base);
        };
        let (px, pct) = match l {
            Length::Px(p) => (p, 0.0),
            Length::Percent(p) => (0.0, p),
            Length::Calc { px, pct } => (px, pct),
            other => {
                let _ = other;
                (0.0, 0.0)
            }
        };
        let px = px * sign;
        let pct = base + pct * sign;
        if pct == 0.0 {
            Length::Px(px)
        } else if px == 0.0 {
            Length::percent(pct)
        } else {
            Length::Calc { px, pct }
        }
    };
    Some((resolve(x), resolve(y)))
}
