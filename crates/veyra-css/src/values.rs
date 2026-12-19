//! CSS value types shared by the parser, cascade and layout.

use veyra_common::{Color, ColorProfiles, ColorSpace, ColorValue, HueInterpolation, Size};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Length {
    Auto,
    Px(f32),
    Percent(f32),
    /// A reduced `calc()` of the form `px + pct%`.
    Calc { px: f32, pct: f32 },
    /// `clamp()`/`min()`/`max()` whose preferred value is `px + pct%` and whose
    /// bounds are absolute lengths. Resolving it late keeps a percentage
    /// preferred value usable (`clamp(100px, 50%, 300px)` depends on the
    /// containing block, not on the viewport).
    Clamped { min: f32, max: f32, px: f32, pct: f32 },
    /// `clamp(lo%, vpx, hi%)`: the bounds are percentages of the containing
    /// block and the value between them is absolute, so the result depends on
    /// the basis and cannot be reduced at parse time (usagov's
    /// `width: clamp(50%, 450px, 100%)` is the case that found this).
    ClampPct { lo: f32, hi: f32, px: f32 },
    /// `max-content` / `min-content` / `fit-content`. These have no length
    /// value: layout measures the box's contents instead. Dropping them made
    /// `width: max-content` fall back to `auto`, so a dropdown sized to its
    /// menu collapsed to the width of its 44px relative parent (Wikipedia's
    /// main menu measured 82px instead of 200px).
    MaxContent,
    MinContent,
    FitContent,
}

impl Default for Length {
    fn default() -> Self {
        Length::Auto
    }
}

impl Length {
    pub const ZERO: Length = Length::Px(0.0);
    pub fn px(v: f32) -> Length {
        Length::Px(if v.is_finite() { v } else { 0.0 })
    }
    pub fn percent(v: f32) -> Length {
        Length::Percent(v)
    }
    pub fn is_auto(&self) -> bool {
        matches!(self, Length::Auto)
    }
    pub fn is_intrinsic(&self) -> bool {
        matches!(
            self,
            Length::MaxContent | Length::MinContent | Length::FitContent
        )
    }
    /// Resolves against a percentage basis. `None` for `auto`.
    pub fn resolve(&self, base: f32) -> Option<f32> {
        match *self {
            Length::Auto | Length::MaxContent | Length::MinContent | Length::FitContent => None,
            Length::Px(v) => Some(v),
            Length::Percent(p) => Some(p * base / 100.0),
            Length::Calc { px, pct } => Some(px + pct * base / 100.0),
            Length::Clamped { min, max, px, pct } => {
                Some((px + pct * base / 100.0).min(max).max(min))
            }
            Length::ClampPct { lo, hi, px } => {
                let (lo, hi) = (lo * base / 100.0, hi * base / 100.0);
                Some(px.min(hi.max(lo)).max(lo.min(hi)))
            }
        }
    }
    pub fn resolve_or(&self, base: f32, fallback: f32) -> f32 {
        self.resolve(base).unwrap_or(fallback)
    }
    pub fn is_zero(&self) -> bool {
        matches!(self, Length::Px(v) if *v == 0.0) || matches!(self, Length::Percent(v) if *v == 0.0)
    }

    /// Whether resolving this length needs a definite containing-block size.
    /// A percentage against an indefinite block size computes to `auto`
    /// (CSS 2.1 10.5), so callers must not resolve it against 0.
    pub fn needs_block_base(&self) -> bool {
        match *self {
            Length::Percent(_) => true,
            Length::Calc { pct, .. } | Length::Clamped { pct, .. } => pct != 0.0,
            Length::ClampPct { .. } => true,
            _ => false,
        }
    }
    pub fn scale(&self, factor: f32) -> Length {
        match *self {
            Length::Auto => Length::Auto,
            Length::MaxContent => Length::MaxContent,
            Length::MinContent => Length::MinContent,
            Length::FitContent => Length::FitContent,
            Length::Px(v) => Length::Px(v * factor),
            Length::Percent(p) => Length::Percent(p),
            Length::Calc { px, pct } => Length::Calc { px: px * factor, pct },
            Length::Clamped { min, max, px, pct } => Length::Clamped {
                min: min * factor,
                max: max * factor,
                px: px * factor,
                pct,
            },
            Length::ClampPct { lo, hi, px } => Length::ClampPct { lo, hi, px: px * factor },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct EdgesLength {
    pub top: Length,
    pub right: Length,
    pub bottom: Length,
    pub left: Length,
}

impl EdgesLength {
    pub fn all(l: Length) -> Self {
        EdgesLength { top: l, right: l, bottom: l, left: l }
    }
    pub fn zero() -> Self {
        EdgesLength::all(Length::ZERO)
    }
    pub fn is_zero(&self) -> bool {
        self.top.is_zero() && self.right.is_zero() && self.bottom.is_zero() && self.left.is_zero()
    }
    pub fn horizontal(&self, base: f32) -> f32 {
        self.left.resolve_or(base, 0.0) + self.right.resolve_or(base, 0.0)
    }
    pub fn vertical(&self, base: f32) -> f32 {
        self.top.resolve_or(base, 0.0) + self.bottom.resolve_or(base, 0.0)
    }
    pub fn to_edges(&self, base: f32) -> veyra_common::Edges {
        veyra_common::Edges {
            top: self.top.resolve_or(base, 0.0),
            right: self.right.resolve_or(base, 0.0),
            bottom: self.bottom.resolve_or(base, 0.0),
            left: self.left.resolve_or(base, 0.0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    None,
    Block,
    Inline,
    InlineBlock,
    Flex,
    InlineFlex,
    Grid,
    InlineGrid,
    ListItem,
    Table,
    InlineTable,
    TableRowGroup,
    TableHeaderGroup,
    TableFooterGroup,
    TableRow,
    TableCell,
    TableColumn,
    TableColumnGroup,
    TableCaption,
    Contents,
}

impl Display {
    pub fn parse(s: &str) -> Option<Display> {
        Some(match s {
            "none" => Display::None,
            "block" | "flow-root" | "flow" => Display::Block,
            "inline" => Display::Inline,
            "inline-block" => Display::InlineBlock,
            "flex" => Display::Flex,
            "inline-flex" => Display::InlineFlex,
            "grid" => Display::Grid,
            "inline-grid" => Display::InlineGrid,
            "list-item" => Display::ListItem,
            "table" => Display::Table,
            "inline-table" => Display::InlineTable,
            "table-row-group" => Display::TableRowGroup,
            "table-header-group" => Display::TableHeaderGroup,
            "table-footer-group" => Display::TableFooterGroup,
            "table-row" => Display::TableRow,
            "table-cell" => Display::TableCell,
            "table-column" => Display::TableColumn,
            "table-column-group" => Display::TableColumnGroup,
            "table-caption" => Display::TableCaption,
            "contents" => Display::Contents,
            _ => return None,
        })
    }
    /// Multi-keyword `display: inline flex` support.
    pub fn parse_multi(words: &[&str]) -> Option<Display> {
        if words.is_empty() {
            return None;
        }
        if words.len() == 1 {
            return Display::parse(words[0]);
        }
        let outer = words[0];
        let inner = words[1];
        let inline = outer == "inline";
        match inner {
            "flex" => Some(if inline { Display::InlineFlex } else { Display::Flex }),
            "grid" => Some(if inline { Display::InlineGrid } else { Display::Grid }),
            "flow-root" | "block" | "flow" => Some(if inline {
                Display::InlineBlock
            } else {
                Display::Block
            }),
            "table" => Some(if inline { Display::InlineTable } else { Display::Table }),
            _ => Display::parse(words[0]),
        }
    }
    /// Blockification: the display a box takes when it becomes a flex or grid
    /// item. Chromium reports `flex` (not `inline-flex`) for such an item.
    pub fn blockified(self) -> Display {
        match self {
            Display::Inline => Display::Block,
            Display::InlineBlock => Display::Block,
            Display::InlineFlex => Display::Flex,
            Display::InlineGrid => Display::Grid,
            Display::InlineTable => Display::Table,
            other => other,
        }
    }

    pub fn is_block_level(&self) -> bool {
        matches!(
            self,
            Display::Block
                | Display::Flex
                | Display::Grid
                | Display::ListItem
                | Display::Table
                | Display::TableRowGroup
                | Display::TableHeaderGroup
                | Display::TableFooterGroup
                | Display::TableRow
                | Display::TableCell
                | Display::TableCaption
        )
    }
    pub fn is_inline_level(&self) -> bool {
        matches!(
            self,
            Display::Inline
                | Display::InlineBlock
                | Display::InlineFlex
                | Display::InlineGrid
                | Display::InlineTable
        )
    }
    pub fn generates_box(&self) -> bool {
        !matches!(self, Display::None | Display::Contents)
    }
    pub fn is_flex_or_grid(&self) -> bool {
        matches!(self, Display::Flex | Display::InlineFlex | Display::Grid | Display::InlineGrid)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Position {
    Static,
    Relative,
    Absolute,
    Fixed,
    Sticky,
}

impl Position {
    pub fn parse(s: &str) -> Option<Position> {
        Some(match s {
            "static" => Position::Static,
            "relative" => Position::Relative,
            "absolute" => Position::Absolute,
            "fixed" => Position::Fixed,
            "sticky" => Position::Sticky,
            _ => return None,
        })
    }
    pub fn is_out_of_flow(&self) -> bool {
        matches!(self, Position::Absolute | Position::Fixed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Float {
    None,
    Left,
    Right,
}

impl Float {
    pub fn parse(s: &str) -> Option<Float> {
        Some(match s {
            "none" => Float::None,
            "left" => Float::Left,
            "right" => Float::Right,
            "inline-start" => Float::Left,
            "inline-end" => Float::Right,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clear {
    None,
    Left,
    Right,
    Both,
}

impl Clear {
    pub fn parse(s: &str) -> Option<Clear> {
        Some(match s {
            "none" => Clear::None,
            "left" => Clear::Left,
            "right" => Clear::Right,
            "both" => Clear::Both,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Right,
    Center,
    /// `-webkit-center`: centres inline content like `center` and also centres
    /// block-level children. This is what the `<center>` element resolves to.
    WebkitCenter,
    Justify,
    Start,
    End,
}

impl TextAlign {
    pub fn parse(s: &str) -> Option<TextAlign> {
        Some(match s {
            "left" | "-webkit-left" => TextAlign::Left,
            "right" | "-webkit-right" => TextAlign::Right,
            "center" => TextAlign::Center,
            "-webkit-center" | "-moz-center" => TextAlign::WebkitCenter,
            "justify" => TextAlign::Justify,
            "start" => TextAlign::Start,
            "end" => TextAlign::End,
            _ => return None,
        })
    }
    pub fn resolve(self, rtl: bool) -> TextAlign {
        match self {
            TextAlign::Start => {
                if rtl {
                    TextAlign::Right
                } else {
                    TextAlign::Left
                }
            }
            TextAlign::End => {
                if rtl {
                    TextAlign::Left
                } else {
                    TextAlign::Right
                }
            }
            other => other,
        }
    }
}

/// How replaced content (`<video>`, `<canvas>`) fits its content box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectFit {
    Fill,
    Contain,
    Cover,
    None,
    ScaleDown,
}

impl ObjectFit {
    pub fn css(self) -> &'static str {
        match self {
            ObjectFit::Fill => "fill",
            ObjectFit::Contain => "contain",
            ObjectFit::Cover => "cover",
            ObjectFit::None => "none",
            ObjectFit::ScaleDown => "scale-down",
        }
    }

    pub fn parse(s: &str) -> Option<ObjectFit> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "fill" => ObjectFit::Fill,
            "contain" => ObjectFit::Contain,
            "cover" => ObjectFit::Cover,
            "none" => ObjectFit::None,
            "scale-down" => ObjectFit::ScaleDown,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    Nowrap,
    Pre,
    PreWrap,
    PreLine,
    BreakSpaces,
}

impl WhiteSpace {
    pub fn parse(s: &str) -> Option<WhiteSpace> {
        Some(match s {
            "normal" => WhiteSpace::Normal,
            "nowrap" => WhiteSpace::Nowrap,
            "pre" => WhiteSpace::Pre,
            "pre-wrap" => WhiteSpace::PreWrap,
            "pre-line" => WhiteSpace::PreLine,
            "break-spaces" => WhiteSpace::BreakSpaces,
            _ => return None,
        })
    }
    pub fn preserves_newlines(&self) -> bool {
        !matches!(self, WhiteSpace::Normal | WhiteSpace::Nowrap)
    }
    pub fn collapses_spaces(&self) -> bool {
        matches!(self, WhiteSpace::Normal | WhiteSpace::Nowrap | WhiteSpace::PreLine)
    }
    pub fn wraps(&self) -> bool {
        !matches!(self, WhiteSpace::Nowrap | WhiteSpace::Pre)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BorderStyle {
    None,
    Hidden,
    Solid,
    Dashed,
    Dotted,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

impl BorderStyle {
    pub fn parse(s: &str) -> Option<BorderStyle> {
        Some(match s {
            "none" => BorderStyle::None,
            "hidden" => BorderStyle::Hidden,
            "solid" => BorderStyle::Solid,
            "dashed" => BorderStyle::Dashed,
            "dotted" => BorderStyle::Dotted,
            "double" => BorderStyle::Double,
            "groove" => BorderStyle::Groove,
            "ridge" => BorderStyle::Ridge,
            "inset" => BorderStyle::Inset,
            "outset" => BorderStyle::Outset,
            _ => return None,
        })
    }
    pub fn visible(&self) -> bool {
        !matches!(self, BorderStyle::None | BorderStyle::Hidden)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overflow {
    Visible,
    Hidden,
    Scroll,
    Auto,
    Clip,
}

impl Overflow {
    pub fn parse(s: &str) -> Option<Overflow> {
        Some(match s {
            "visible" => Overflow::Visible,
            "hidden" => Overflow::Hidden,
            "scroll" => Overflow::Scroll,
            "auto" => Overflow::Auto,
            "clip" => Overflow::Clip,
            _ => return None,
        })
    }
    pub fn clips(&self) -> bool {
        !matches!(self, Overflow::Visible)
    }
    pub fn scrolls(&self) -> bool {
        matches!(self, Overflow::Scroll | Overflow::Auto)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexDirection {
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

impl FlexDirection {
    pub fn parse(s: &str) -> Option<FlexDirection> {
        Some(match s {
            "row" => FlexDirection::Row,
            "row-reverse" => FlexDirection::RowReverse,
            "column" => FlexDirection::Column,
            "column-reverse" => FlexDirection::ColumnReverse,
            _ => return None,
        })
    }
    pub fn is_row(&self) -> bool {
        matches!(self, FlexDirection::Row | FlexDirection::RowReverse)
    }
    pub fn reversed(&self) -> bool {
        matches!(self, FlexDirection::RowReverse | FlexDirection::ColumnReverse)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexWrap {
    NoWrap,
    Wrap,
    WrapReverse,
}

impl FlexWrap {
    pub fn parse(s: &str) -> Option<FlexWrap> {
        Some(match s {
            "nowrap" => FlexWrap::NoWrap,
            "wrap" => FlexWrap::Wrap,
            "wrap-reverse" => FlexWrap::WrapReverse,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Auto,
    Start,
    End,
    Center,
    Stretch,
    Baseline,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

impl Align {
    pub fn parse(s: &str) -> Option<Align> {
        Some(match s {
            "auto" => Align::Auto,
            "flex-start" | "start" | "left" => Align::Start,
            "flex-end" | "end" | "right" => Align::End,
            "center" => Align::Center,
            "stretch" | "normal" => Align::Stretch,
            "baseline" | "first baseline" => Align::Baseline,
            "space-between" => Align::SpaceBetween,
            "space-around" => Align::SpaceAround,
            "space-evenly" => Align::SpaceEvenly,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStyleType {
    Disc,
    Circle,
    Square,
    Decimal,
    DecimalLeadingZero,
    LowerAlpha,
    UpperAlpha,
    LowerRoman,
    UpperRoman,
    DisclosureClosed,
    DisclosureOpen,
    None,
}

impl ListStyleType {
    pub fn parse(s: &str) -> Option<ListStyleType> {
        Some(match s {
            "disc" => ListStyleType::Disc,
            "circle" => ListStyleType::Circle,
            "square" => ListStyleType::Square,
            "decimal" => ListStyleType::Decimal,
            "decimal-leading-zero" => ListStyleType::DecimalLeadingZero,
            "lower-alpha" | "lower-latin" => ListStyleType::LowerAlpha,
            "upper-alpha" | "upper-latin" => ListStyleType::UpperAlpha,
            "lower-roman" => ListStyleType::LowerRoman,
            "upper-roman" => ListStyleType::UpperRoman,
            "disclosure-closed" => ListStyleType::DisclosureClosed,
            "disclosure-open" => ListStyleType::DisclosureOpen,
            "none" => ListStyleType::None,
            _ => return None,
        })
    }

    pub fn marker(&self, index: usize) -> String {
        let n = index + 1;
        match self {
            ListStyleType::Disc => "•".into(),
            ListStyleType::Circle => "◦".into(),
            ListStyleType::Square => "▪".into(),
            ListStyleType::None => String::new(),
            ListStyleType::Decimal => format!("{n}."),
            ListStyleType::DecimalLeadingZero => format!("{:02}.", n),
            ListStyleType::LowerAlpha => format!("{}.", alpha(n, false)),
            ListStyleType::UpperAlpha => format!("{}.", alpha(n, true)),
            ListStyleType::LowerRoman => format!("{}.", roman(n).to_lowercase()),
            ListStyleType::UpperRoman => format!("{}.", roman(n)),
            // Disclosure markers are painted as vector triangles, not text.
            ListStyleType::DisclosureClosed | ListStyleType::DisclosureOpen => String::new(),
        }
    }

    pub fn is_disclosure(&self) -> bool {
        matches!(self, ListStyleType::DisclosureClosed | ListStyleType::DisclosureOpen)
    }

    pub fn css_name(&self) -> &'static str {
        match self {
            ListStyleType::Disc => "disc",
            ListStyleType::Circle => "circle",
            ListStyleType::Square => "square",
            ListStyleType::Decimal => "decimal",
            ListStyleType::DecimalLeadingZero => "decimal-leading-zero",
            ListStyleType::LowerAlpha => "lower-alpha",
            ListStyleType::UpperAlpha => "upper-alpha",
            ListStyleType::LowerRoman => "lower-roman",
            ListStyleType::UpperRoman => "upper-roman",
            ListStyleType::DisclosureClosed => "disclosure-closed",
            ListStyleType::DisclosureOpen => "disclosure-open",
            ListStyleType::None => "none",
        }
    }
}

fn alpha(mut n: usize, upper: bool) -> String {
    if n == 0 {
        return "0".into();
    }
    let mut out = String::new();
    while n > 0 {
        let rem = (n - 1) % 26;
        out.insert(0, (b'a' + rem as u8) as char);
        n = (n - 1) / 26;
    }
    if upper {
        out.to_ascii_uppercase()
    } else {
        out
    }
}

fn roman(mut n: usize) -> String {
    const TABLE: &[(usize, &str)] = &[
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut out = String::new();
    for (value, sym) in TABLE {
        while n >= *value {
            out.push_str(sym);
            n -= *value;
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Visible,
    Hidden,
    Collapse,
}

impl Visibility {
    pub fn parse(s: &str) -> Option<Visibility> {
        Some(match s {
            "visible" => Visibility::Visible,
            "hidden" => Visibility::Hidden,
            "collapse" => Visibility::Collapse,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoxSizing {
    ContentBox,
    BorderBox,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKeyword {
    Auto,
    MinContent,
    MaxContent,
}

#[derive(Debug, Clone, PartialEq)]
pub enum GridTrack {
    Px(f32),
    Percent(f32),
    Fr(f32),
    /// A `minmax(min, max)` track with fixed px bounds.
    MinMax(f32, f32),
    /// A `minmax(<length-percentage>, <length-percentage>)` track whose bounds
    /// keep their percentage basis until layout knows the container width.
    MinMaxPct { min_px: f32, min_pct: f32, max_px: f32, max_pct: f32 },
    /// A flexible `minmax(<length-percentage | auto>, <fr>)` track: the floor
    /// may include a percentage, and the `<fr>` factor must survive instead of
    /// collapsing to `1fr`.
    MinMaxFlex { min_px: f32, min_pct: f32, auto_min: bool, flex: f32 },
    /// A `minmax(<min>, auto|min-content|max-content)` track. Its minimum is a
    /// length/percentage floor (or the automatic content minimum when
    /// `auto_min` is set), and its maximum is an intrinsic keyword rather
    /// than a fixed size.
    MinMaxIntrinsic {
        min_px: f32,
        min_pct: f32,
        auto_min: bool,
        max: TrackKeyword,
    },
    Auto,
    MinContent,
    MaxContent,
    /// `repeat(auto-fill|auto-fit, ...)` — the repetition count depends on the
    /// container width, so it is expanded during layout. The inner track list
    /// is kept so fixed tracks, bounded maxima and flexible tracks all survive
    /// expansion instead of collapsing to one generic `1fr` column.
    AutoRepeat { tracks: Vec<GridTrack>, fit: bool },
}

impl GridTrack {
    /// Fixed minimum size in pixels, resolved against `basis` for percentage
    /// floors. Flexible and intrinsic track types have no fixed floor here.
    pub fn fixed_min(&self, basis: f32) -> f32 {
        match self {
            GridTrack::Px(v) => *v,
            GridTrack::Percent(p) => basis * p / 100.0,
            GridTrack::MinMax(min, _) => *min,
            GridTrack::MinMaxPct { min_px, min_pct, .. } => min_px + basis * min_pct / 100.0,
            GridTrack::MinMaxFlex { min_px, min_pct, .. } => min_px + basis * min_pct / 100.0,
            GridTrack::MinMaxIntrinsic { min_px, min_pct, .. } => {
                min_px + basis * min_pct / 100.0
            }
            _ => 0.0,
        }
    }

    /// Upper bound of a non-flexible track, resolved against `basis`. Returns
    /// `None` when the track can grow without a fixed limit.
    pub fn bounded_max(&self, basis: f32) -> Option<f32> {
        match self {
            GridTrack::Px(v) => Some(*v),
            GridTrack::Percent(p) => Some(basis * p / 100.0),
            GridTrack::MinMax(min, max) if max.is_finite() => Some((*max).max(*min)),
            GridTrack::MinMaxPct { min_px, min_pct, max_px, max_pct } => {
                let lo = min_px + basis * min_pct / 100.0;
                let hi = max_px + basis * max_pct / 100.0;
                Some(hi.max(lo))
            }
            _ => None,
        }
    }

    /// The intrinsic maximum keyword of a track (`auto`, `min-content` or
    /// `max-content`), either a plain keyword track or the maximum of a
    /// `minmax()` track.
    pub fn max_keyword(&self) -> Option<TrackKeyword> {
        match self {
            GridTrack::Auto => Some(TrackKeyword::Auto),
            GridTrack::MinContent => Some(TrackKeyword::MinContent),
            GridTrack::MaxContent => Some(TrackKeyword::MaxContent),
            GridTrack::MinMaxIntrinsic { max, .. } => Some(*max),
            _ => None,
        }
    }

    /// Whether a spanning item's intrinsic contribution may grow this track.
    /// Fixed tracks and tracks with a fixed maximum (`minmax(50px, 80px)`)
    /// do not receive span space; their fixed maximum is reached by the normal
    /// maximize-tracks step. Tracks with intrinsic or flexible maxima do.
    pub fn receives_span(&self) -> bool {
        match self {
            GridTrack::Px(_) => false,
            GridTrack::MinMax(_, max) if max.is_finite() => false,
            GridTrack::MinMaxPct { max_pct, .. } if *max_pct == 0.0 => false,
            _ => true,
        }
    }

    /// The flex factor of an `fr` or `minmax(..., <fr>)` track.
    pub fn flex_factor(&self) -> Option<f32> {
        match self {
            GridTrack::Fr(f) if *f > 0.0 => Some(*f),
            GridTrack::MinMaxFlex { flex, .. } if *flex > 0.0 => Some(*flex),
            GridTrack::MinMax(_, max) if !max.is_finite() => Some(1.0),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GridPlacement {
    Auto,
    Line(i32),
    Span(u16),
    /// A named grid line, with the 1-based occurrence for names that appear
    /// more than once (`grid-column: content / full`).
    Named(String, u16),
}

impl GridPlacement {
    pub fn parse(s: &str) -> Option<GridPlacement> {
        let s = s.trim();
        if s.is_empty() || s == "auto" {
            return Some(GridPlacement::Auto);
        }
        if let Some(rest) = s.strip_prefix("span") {
            // `span <name>` names the line to span until; without a name the
            // numeric span is all we can do.
            let n = rest.trim().parse::<u16>().unwrap_or(1);
            return Some(GridPlacement::Span(n.max(1)));
        }
        if let Ok(n) = s.parse::<i32>() {
            return Some(GridPlacement::Line(n));
        }
        let mut words = s.split_whitespace();
        let name = words.next()?;
        if !is_custom_ident(name) {
            return None;
        }
        let occurrence = words.next().and_then(|w| w.parse::<u16>().ok()).unwrap_or(1).max(1);
        Some(GridPlacement::Named(name.to_string(), occurrence))
    }
}

/// One side of an anchor box selected by `anchor()`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AnchorSide {
    Top,
    Bottom,
    Left,
    Right,
    Center,
    /// Percentage along the anchor's physical axis (`top`/`bottom` use
    /// height, `left`/`right` use width).
    Percent(f32),
}

impl AnchorSide {
    pub fn flip_inline(self) -> AnchorSide {
        match self {
            AnchorSide::Left => AnchorSide::Right,
            AnchorSide::Right => AnchorSide::Left,
            AnchorSide::Percent(p) => AnchorSide::Percent(100.0 - p),
            other => other,
        }
    }

    pub fn flip_block(self) -> AnchorSide {
        match self {
            AnchorSide::Top => AnchorSide::Bottom,
            AnchorSide::Bottom => AnchorSide::Top,
            AnchorSide::Percent(p) => AnchorSide::Percent(100.0 - p),
            other => other,
        }
    }
}

/// A parsed `anchor(<name>? <side>, <fallback>?)` value.
#[derive(Debug, Clone, PartialEq)]
pub struct AnchorFunc {
    /// The explicit anchor name, or `None` to use `position-anchor`.
    pub name: Option<String>,
    pub side: AnchorSide,
    /// Used only when the anchor cannot be resolved.
    pub fallback: Option<Length>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnchorSizeAxis {
    Width,
    Height,
}

/// A parsed `anchor-size(<name>? <axis>, <fallback>?)` value.
#[derive(Debug, Clone, PartialEq)]
pub struct AnchorSizeFunc {
    pub name: Option<String>,
    pub axis: AnchorSizeAxis,
    pub fallback: Option<Length>,
}

/// The 3x3 regions around an anchor used by `position-area`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PositionArea {
    TopLeft,
    Top,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl PositionArea {
    pub fn flip_inline(self) -> PositionArea {
        match self {
            PositionArea::TopLeft => PositionArea::TopRight,
            PositionArea::Left => PositionArea::Right,
            PositionArea::BottomLeft => PositionArea::BottomRight,
            PositionArea::TopRight => PositionArea::TopLeft,
            PositionArea::Right => PositionArea::Left,
            PositionArea::BottomRight => PositionArea::BottomLeft,
            other => other,
        }
    }

    pub fn flip_block(self) -> PositionArea {
        match self {
            PositionArea::TopLeft => PositionArea::BottomLeft,
            PositionArea::Top => PositionArea::Bottom,
            PositionArea::TopRight => PositionArea::BottomRight,
            PositionArea::BottomLeft => PositionArea::TopLeft,
            PositionArea::Bottom => PositionArea::Top,
            PositionArea::BottomRight => PositionArea::TopRight,
            other => other,
        }
    }
}

fn parse_anchor_side(tok: &str) -> Option<AnchorSide> {
    match tok.to_ascii_lowercase().as_str() {
        "top" => Some(AnchorSide::Top),
        "bottom" => Some(AnchorSide::Bottom),
        "left" => Some(AnchorSide::Left),
        "right" => Some(AnchorSide::Right),
        "center" => Some(AnchorSide::Center),
        other => {
            let body = other.strip_suffix('%')?;
            body.trim().parse::<f32>().ok().map(AnchorSide::Percent)
        }
    }
}

fn split_anchor_args(inner: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, ch) in inner.char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(inner[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(inner[start..].trim());
    out
}

pub fn parse_anchor_func(
    value: &str,
    font_size: f32,
    root_size: f32,
    viewport: Size,
) -> Option<AnchorFunc> {
    let t = value.trim();
    if t.len() < 8 || !t[..7].eq_ignore_ascii_case("anchor(") || !t.ends_with(')') {
        return None;
    }
    let inner = &t[7..t.len() - 1];
    let parts = split_anchor_args(inner);
    let head = parts.first()?.trim();
    if head.is_empty() {
        return None;
    }
    let mut name = None;
    let mut side = None;
    for tok in split_top_level_ws(head) {
        if tok.starts_with("--") {
            name = Some(tok.to_string());
        } else if let Some(s) = parse_anchor_side(tok) {
            side = Some(s);
        }
    }
    let side = side?;
    let fallback = parts
        .get(1)
        .and_then(|p| parse_length(p.trim(), font_size, root_size, viewport));
    Some(AnchorFunc { name, side, fallback })
}

pub fn parse_anchor_size_func(
    value: &str,
    font_size: f32,
    root_size: f32,
    viewport: Size,
) -> Option<AnchorSizeFunc> {
    let t = value.trim();
    if t.len() < 13
        || !t[..12].eq_ignore_ascii_case("anchor-size(")
        || !t.ends_with(')')
    {
        return None;
    }
    let inner = &t[12..t.len() - 1];
    let parts = split_anchor_args(inner);
    let head = parts.first()?.trim();
    let mut name = None;
    let mut axis = None;
    for tok in split_top_level_ws(head) {
        if tok.starts_with("--") {
            name = Some(tok.to_string());
            continue;
        }
        axis = match tok.to_ascii_lowercase().as_str() {
            "width" | "inline" | "max-width" => Some(AnchorSizeAxis::Width),
            "height" | "block" | "max-height" => Some(AnchorSizeAxis::Height),
            _ => axis,
        };
    }
    let axis = axis.unwrap_or(AnchorSizeAxis::Width);
    let fallback = parts
        .get(1)
        .and_then(|p| parse_length(p.trim(), font_size, root_size, viewport));
    Some(AnchorSizeFunc { name, axis, fallback })
}

/// Parse a 3x3 `position-area` region. Some spanning forms are not handled.
pub fn parse_position_area(value: &str) -> Option<PositionArea> {
    let tokens: Vec<String> = split_top_level_ws(value.trim())
        .into_iter()
        .map(str::to_ascii_lowercase)
        .collect();
    if tokens.is_empty() || tokens.len() > 2 {
        return None;
    }
    if tokens.iter().any(|t| t.starts_with("span-")) {
        return None;
    }
    let mut row = None;
    let mut col = None;
    for tok in tokens {
        match tok.as_str() {
            "top" => row = Some(-1i8),
            "bottom" => row = Some(1i8),
            "left" => col = Some(-1i8),
            "right" => col = Some(1i8),
            "center" => {
                if row.is_none() {
                    row = Some(0);
                }
            }
            _ => return None,
        }
    }
    let r = row.unwrap_or(0);
    let c = col.unwrap_or(0);
    Some(match (r, c) {
        (-1, -1) => PositionArea::TopLeft,
        (-1, 0) => PositionArea::Top,
        (-1, 1) => PositionArea::TopRight,
        (0, -1) => PositionArea::Left,
        (0, 0) => PositionArea::Center,
        (0, 1) => PositionArea::Right,
        (1, -1) => PositionArea::BottomLeft,
        (1, 0) => PositionArea::Bottom,
        _ => PositionArea::BottomRight,
    })
}

/// Whether `name` can be a named grid line (`<custom-ident>`).
fn is_custom_ident(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else { return false };
    if first.is_ascii_digit() || first == '-' && name.len() == 1 {
        return false;
    }
    if !(first.is_ascii_alphabetic() || first == '_' || first == '-') {
        return false;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return false;
    }
    !matches!(
        name,
        "auto"
            | "none"
            | "inherit"
            | "initial"
            | "unset"
            | "revert"
            | "revert-layer"
            | "span"
            | "min-content"
            | "max-content"
            | "default"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Ltr,
    Rtl,
}

/// `MediaEnv` decides which media queries apply.
#[derive(Debug, Clone)]
pub struct MediaEnv {
    pub viewport: Size,
    pub prefers_dark: bool,
    pub reduced_motion: bool,
    pub print: bool,
}

impl Default for MediaEnv {
    fn default() -> Self {
        MediaEnv {
            viewport: Size::new(1024.0, 768.0),
            prefers_dark: false,
            reduced_motion: false,
            print: false,
        }
    }
}

// `ch`/`ex` are font metrics, not fixed fractions of the em: the width of "0"
// is 0.636em in DejaVu Sans and 0.589em in Mona Sans, and a heading sized with
// `inline-size: 16ch` wraps differently for each. The engine refreshes these
// once the page's own faces are loaded.
thread_local! {
    static CH_RATIO: std::cell::Cell<f32> = const { std::cell::Cell::new(0.5) };
    static EX_RATIO: std::cell::Cell<f32> = const { std::cell::Cell::new(0.5) };
}

thread_local! {
    /// Inline and block size of the nearest query container, published by the
    /// cascade as it descends. Container units (`cqw` and friends) resolve
    /// against it instead of the viewport.
    static CQ_SIZE: std::cell::Cell<(f32, f32)> = const { std::cell::Cell::new((0.0, 0.0)) };
}

/// Sets the query container size, returning the previous value so callers can
/// restore it on the way back out of the subtree.
pub fn set_container_size(w: f32, h: f32) -> (f32, f32) {
    CQ_SIZE.with(|c| {
        let old = c.get();
        c.set((w.max(0.0), h.max(0.0)));
        old
    })
}

pub fn current_container_size() -> (f32, f32) {
    CQ_SIZE.with(|c| c.get())
}

thread_local! {
    /// Container sizes measured by the last layout pass, keyed by node, and the
    /// ones the current layout pass has produced. `cq` units need the real
    /// size, which only layout knows, so a style pass uses the previous layout's
    /// numbers and the engine restyles once when they change.
    static CQ_USED: std::cell::RefCell<std::collections::HashMap<u32, (f32, f32)>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    static CQ_RECORDED: std::cell::RefCell<std::collections::HashMap<u32, (f32, f32)>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// The size layout gave this query container last time.
pub fn container_size_for(node: u32) -> Option<(f32, f32)> {
    CQ_USED.with(|m| m.borrow().get(&node).copied())
}

pub fn record_container_size(node: u32, w: f32, h: f32) {
    CQ_RECORDED.with(|m| {
        m.borrow_mut().insert(node, (w.max(0.0), h.max(0.0)));
    });
}

pub fn begin_container_pass() {
    CQ_RECORDED.with(|m| m.borrow_mut().clear());
}

/// Adopts the sizes the last layout produced. Returns true when they differ
/// from the ones the last style pass used, i.e. when `cq` units need restyling.
pub fn commit_container_sizes() -> bool {
    let recorded = CQ_RECORDED.with(|m| std::mem::take(&mut *m.borrow_mut()));
    if recorded.is_empty() {
        return false;
    }
    CQ_USED.with(|m| {
        let mut used = m.borrow_mut();
        if *used == recorded {
            return false;
        }
        // Sizes move by fractions while text and images settle; only a
        // meaningful difference is worth another style plus layout pass.
        let moved = recorded.len() != used.len()
            || recorded.iter().any(|(node, (w, h))| match used.get(node) {
                Some((pw, ph)) => (pw - w).abs() > 0.5 || (ph - h).abs() > 0.5,
                None => true,
            });
        *used = recorded;
        moved
    })
}

fn container_size() -> (f32, f32) {
    current_container_size()
}

/// The document-wide `ch` and `ex` ratios currently installed.
pub fn font_ratios() -> (f32, f32) {
    (CH_RATIO.with(|c| c.get()), EX_RATIO.with(|c| c.get()))
}

/// Sets the em-relative advance of "0" and the x-height ratio. Returns whether
/// either value changed, so the caller can restyle when lengths depend on them.
pub fn set_font_ratios(ch: f32, ex: f32) -> bool {
    // A face may have loaded even when the document-wide ratio did not move;
    // measured per-font ratios have to be taken again.
    clear_font_ratio_cache();
    let old_ch = CH_RATIO.with(|c| c.get());
    let old_ex = EX_RATIO.with(|c| c.get());
    if (old_ch - ch).abs() < 0.0005 && (old_ex - ex).abs() < 0.0005 {
        return false;
    }
    CH_RATIO.with(|c| c.set(ch));
    EX_RATIO.with(|c| c.set(ex));
    true
}

thread_local! {
    /// Per-element `ch`/`ex` ratios (in `em`), measured from the font the element
    /// actually uses. The document-wide numbers above are only a fallback: a
    /// heading in Mona Sans at weight 800 has a different "0" advance than the
    /// body font, and `inline-size: 16ch` must follow the heading's font.
    static CH_EX: std::cell::Cell<Option<(f32, f32)>> = const { std::cell::Cell::new(None) };
    /// Measured ratios keyed by family, weight, italic and 0.1px size steps.
    static RATIO_CACHE: std::cell::RefCell<std::collections::HashMap<(String, u16, bool, u32), Option<(f32, f32)>>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
    static RATIO_SOURCE: std::cell::RefCell<Option<std::rc::Rc<dyn Fn(&str, u16, bool, f32) -> Option<(f32, f32)>>>> =
        const { std::cell::RefCell::new(None) };
}

/// Installs the font measurement hook `ch`/`ex` use. The engine passes one that
/// measures the page's own faces; without it the document-wide ratio applies.
pub fn set_font_ratio_source(
    f: Option<std::rc::Rc<dyn Fn(&str, u16, bool, f32) -> Option<(f32, f32)>>>,
) {
    RATIO_SOURCE.with(|c| *c.borrow_mut() = f);
    clear_font_ratio_cache();
}

/// Forgets measured ratios, e.g. after a web font finished loading.
pub fn clear_font_ratio_cache() {
    RATIO_CACHE.with(|c| c.borrow_mut().clear());
}

/// Sets the `ch`/`ex` ratios for the declaration currently being applied.
pub fn set_ch_ex_override(v: Option<(f32, f32)>) {
    CH_EX.with(|c| c.set(v));
}

/// Ratios for a font stack, measured by the engine's hook when there is one.
pub fn font_ratios_for(family: &str, weight: u16, italic: bool, size: f32) -> Option<(f32, f32)> {
    let source = RATIO_SOURCE.with(|c| c.borrow().clone())?;
    let key = (family.to_string(), weight, italic, (size * 10.0).round().max(1.0) as u32);
    if let Some(hit) = RATIO_CACHE.with(|c| c.borrow().get(&key).copied()) {
        return hit;
    }
    let value = source(family, weight, italic, size);
    RATIO_CACHE.with(|c| {
        c.borrow_mut().insert(key, value);
    });
    value
}

fn ch_ratio() -> f32 {
    if let Some((ch, _)) = CH_EX.with(|c| c.get()) {
        return ch;
    }
    CH_RATIO.with(|c| c.get())
}

fn ex_ratio() -> f32 {
    if let Some((_, ex)) = CH_EX.with(|c| c.get()) {
        return ex;
    }
    EX_RATIO.with(|c| c.get())
}

/// Extracts a numeric prefix (px value) from simple math expressions.
pub fn parse_length(text: &str, font_size: f32, root_size: f32, viewport: Size) -> Option<Length> {
    let s = text.trim();
    if s.is_empty() {
        return None;
    }
    let lower = s.to_ascii_lowercase();
    if lower == "auto" {
        return Some(Length::Auto);
    }
    if lower.starts_with("calc(") && lower.ends_with(')') {
        return parse_calc(&lower[5..lower.len() - 1], font_size, root_size, viewport);
    }
    // `min()`, `max()` and `clamp()` are everywhere in modern CSS (MDN's side
    // padding is `max(1rem, calc(50vw - 720px + 1rem))`). They are evaluated at
    // parse time when every argument is absolute, so `Length` stays a number.
    for name in ["max(", "min(", "clamp("] {
        if lower.starts_with(name) && lower.ends_with(')') {
            return eval_length_function(&lower, font_size, root_size, viewport);
        }
    }
    parse_single_length(&lower, font_size, root_size, viewport)
}

/// One argument of `min()`/`max()`/`clamp()`: a linear length `px + pct%`.
fn length_affine(arg: &str, font_size: f32, root_size: f32, viewport: Size) -> Option<(f32, f32)> {
    let parsed = parse_length(arg, font_size, root_size, viewport)
        .or_else(|| parse_calc(arg, font_size, root_size, viewport))?;
    match parsed {
        Length::Px(v) => Some((v, 0.0)),
        Length::Percent(p) => Some((0.0, p)),
        Length::Calc { px, pct } => Some((px, pct)),
        Length::Clamped { min, max, px, pct } => {
            if pct != 0.0 {
                return None;
            }
            Some(((px).min(max).max(min), 0.0))
        }
        Length::ClampPct { .. } => None,
        Length::Auto | Length::MaxContent | Length::MinContent | Length::FitContent => None,
    }
}

/// A linear value with absolute bounds: `clamp(min, px + pct%, max)`.
#[derive(Clone, Copy)]
struct Bounded {
    min: f32,
    max: f32,
    px: f32,
    pct: f32,
}

impl Bounded {
    fn linear(px: f32, pct: f32) -> Bounded {
        Bounded { min: f32::NEG_INFINITY, max: f32::INFINITY, px, pct }
    }

    /// `max(self, other)` for a constant `other` becomes a lower bound on the
    /// linear part; with two equal-slope linear values it is a plain max.
    fn at_least(&mut self, other: Bounded) -> Option<()> {
        if other.pct == 0.0 && self.pct != 0.0 {
            self.min = self.min.max(other.px);
        } else if self.pct == 0.0 && other.pct != 0.0 {
            let min = self.px.max(other.min);
            *self = other;
            self.min = min;
        } else if self.pct == 0.0 && other.pct == 0.0 {
            self.px = self.px.max(other.px);
        } else if self.pct == other.pct && self.px == other.px {
            self.min = self.min.max(other.min);
            self.max = self.max.min(other.max);
        } else {
            return None;
        }
        Some(())
    }

    /// `min(self, other)`: a constant `other` becomes an upper bound.
    fn at_most(&mut self, other: Bounded) -> Option<()> {
        if other.pct == 0.0 && self.pct != 0.0 {
            self.max = self.max.min(other.px);
        } else if self.pct == 0.0 && other.pct != 0.0 {
            let max = self.px.min(other.max);
            *self = other;
            self.max = max;
        } else if self.pct == 0.0 && other.pct == 0.0 {
            self.px = self.px.min(other.px);
        } else if self.pct == other.pct && self.px == other.px {
            self.min = self.min.max(other.min);
            self.max = self.max.min(other.max);
        } else {
            return None;
        }
        Some(())
    }

    fn into_length(self) -> Length {
        if self.pct == 0.0 {
            return Length::px(self.px.min(self.max).max(self.min));
        }
        let unbounded = self.min == f32::NEG_INFINITY && self.max == f32::INFINITY;
        if unbounded {
            return if self.pct == 0.0 {
                Length::px(self.px)
            } else if self.px == 0.0 {
                Length::percent(self.pct)
            } else {
                Length::Calc { px: self.px, pct: self.pct }
            };
        }
        Length::Clamped { min: self.min, max: self.max, px: self.px, pct: self.pct }
    }
}

fn eval_length_function(
    s: &str,
    font_size: f32,
    root_size: f32,
    viewport: Size,
) -> Option<Length> {
    let (name, body) = s.split_once('(')?;
    let body = body.strip_suffix(')')?;
    let mut args: Vec<(f32, f32)> = Vec::new();
    for arg in split_commas(body) {
        // CSS allows bare math inside `min()`/`max()`/`clamp()`:
        // `clamp(2.25rem, 1.5rem + 3.75vw, 3.5rem)` is valid and is how most
        // fluid type is written (GitHub's hero heading).
        args.push(length_affine(&arg, font_size, root_size, viewport)?);
    }
    let name = name.trim();
    let affine = |v: (f32, f32)| Bounded::linear(v.0, v.1);
    match name {
        "max" => {
            let mut acc = affine(*args.first()?);
            for v in &args[1..] {
                acc.at_least(affine(*v))?;
            }
            Some(acc.into_length())
        }
        "min" => {
            let mut acc = affine(*args.first()?);
            for v in &args[1..] {
                acc.at_most(affine(*v))?;
            }
            Some(acc.into_length())
        }
        "clamp" if args.len() == 3 => {
            let (lo, hi) = (affine(args[0]), affine(args[2]));
            if lo.pct != 0.0 || hi.pct != 0.0 {
                // `clamp(50%, 450px, 100%)`: percentage bounds around an
                // absolute value have to wait for the containing block.
                if args[1].1 == 0.0 && args[0].0 == 0.0 && args[2].0 == 0.0 {
                    return Some(Length::ClampPct { lo: lo.pct, hi: hi.pct, px: args[1].0 });
                }
                return None;
            }
            let mut acc = affine(args[1]);
            // clamp(MIN, VAL, MAX) = max(MIN, min(VAL, MAX))
            if acc.max.is_finite() {
                acc.max = acc.max.min(hi.px);
            } else {
                acc.max = hi.px;
            }
            if acc.min.is_finite() {
                acc.min = acc.min.max(lo.px);
            } else {
                acc.min = lo.px;
            }
            Some(acc.into_length())
        }
        _ => None,
    }
}

fn parse_single_length(s: &str, font_size: f32, root_size: f32, viewport: Size) -> Option<Length> {
    if let Some(v) = s.strip_suffix("px") {
        return v.trim().parse::<f32>().ok().map(Length::px);
    }
    if let Some(v) = s.strip_suffix('%') {
        return v.trim().parse::<f32>().ok().map(Length::percent);
    }
    if let Some(v) = s.strip_suffix("rem") {
        return v.trim().parse::<f32>().ok().map(|n| Length::px(n * root_size));
    }
    if let Some(v) = s.strip_suffix("em") {
        return v.trim().parse::<f32>().ok().map(|n| Length::px(n * font_size));
    }
    if let Some(v) = s.strip_suffix("ex") {
        return v.trim().parse::<f32>().ok().map(|n| Length::px(n * font_size * ex_ratio()));
    }
    if let Some(v) = s.strip_suffix("ch") {
        return v.trim().parse::<f32>().ok().map(|n| Length::px(n * font_size * ch_ratio()));
    }
    // Container query units: `cqw`/`cqi` are the nearest query container's
    // inline size, `cqh`/`cqb` its block size, `cqmin`/`cqmax` the smaller or
    // larger of the two. `cqmin`/`cqmax` are matched first so the shorter
    // suffixes cannot swallow them.
    for (suffix, pick) in [
        ("cqmin", 2u8),
        ("cqmax", 3u8),
        ("cqw", 0u8),
        ("cqi", 0u8),
        ("cqh", 1u8),
        ("cqb", 1u8),
    ] {
        if let Some(v) = s.strip_suffix(suffix) {
            let (w, h) = container_size();
            let base = match pick {
                0 => w,
                1 => h,
                2 => w.min(h),
                _ => w.max(h),
            };
            return v.trim().parse::<f32>().ok().map(|n| Length::px(n * base / 100.0));
        }
    }
    // Small, large and dynamic viewport units (`100dvh`, Tailwind 4's
    // `min-h-dvh`) all equal the plain viewport units in a window with no
    // retractable browser UI. Without them every such length was dropped.
    for (unit, base) in [
        ("vmin", viewport.w.min(viewport.h)),
        ("vmax", viewport.w.max(viewport.h)),
        ("vw", viewport.w),
        ("vh", viewport.h),
        ("vi", viewport.w),
        ("vb", viewport.h),
    ] {
        for prefix in ["d", "s", "l"] {
            if let Some(v) = s.strip_suffix(unit).and_then(|v| v.strip_suffix(prefix)) {
                if let Ok(n) = v.trim().parse::<f32>() {
                    return Some(Length::px(n * base / 100.0));
                }
            }
        }
    }
    if let Some(v) = s.strip_suffix("vw") {
        return v.trim().parse::<f32>().ok().map(|n| Length::px(n * viewport.w / 100.0));
    }
    if let Some(v) = s.strip_suffix("vh") {
        return v.trim().parse::<f32>().ok().map(|n| Length::px(n * viewport.h / 100.0));
    }
    if let Some(v) = s.strip_suffix("vmin") {
        return v.trim().parse::<f32>().ok().map(|n| Length::px(n * viewport.w.min(viewport.h) / 100.0));
    }
    if let Some(v) = s.strip_suffix("vmax") {
        return v.trim().parse::<f32>().ok().map(|n| Length::px(n * viewport.w.max(viewport.h) / 100.0));
    }
    if let Some(v) = s.strip_suffix("pt") {
        return v.trim().parse::<f32>().ok().map(|n| Length::px(n * 96.0 / 72.0));
    }
    if let Some(v) = s.strip_suffix("pc") {
        return v.trim().parse::<f32>().ok().map(|n| Length::px(n * 16.0));
    }
    if let Some(v) = s.strip_suffix("cm") {
        return v.trim().parse::<f32>().ok().map(|n| Length::px(n * 96.0 / 2.54));
    }
    if let Some(v) = s.strip_suffix("mm") {
        return v.trim().parse::<f32>().ok().map(|n| Length::px(n * 96.0 / 25.4));
    }
    if let Some(v) = s.strip_suffix("in") {
        return v.trim().parse::<f32>().ok().map(|n| Length::px(n * 96.0));
    }
    if s == "0" {
        return Some(Length::ZERO);
    }
    // Unitless zero is valid; other unitless numbers are not lengths.
    if let Ok(v) = s.parse::<f32>() {
        if v == 0.0 {
            return Some(Length::ZERO);
        }
    }
    None
}

/// A reduced calc value: sums of px and percentage terms plus a unitless
/// factor for expressions such as `calc(var(--spacing) * 8)`.
#[derive(Clone, Copy, Debug, Default)]
struct CalcValue {
    px: f32,
    pct: f32,
    num: f32,
}

fn calc_tokens(expr: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let flush = |current: &mut String, tokens: &mut Vec<String>| {
        if !current.trim().is_empty() {
            tokens.push(current.trim().to_string());
        }
        current.clear();
    };
    for ch in expr.chars() {
        match ch {
            '+' | '-' | '*' | '/' | '(' | ')' | ',' => {
                flush(&mut current, &mut tokens);
                tokens.push(ch.to_string());
            }
            c if c.is_whitespace() => flush(&mut current, &mut tokens),
            c => current.push(c),
        }
    }
    flush(&mut current, &mut tokens);
    tokens
}

fn calc_atom(
    token: &str,
    font_size: f32,
    root_size: f32,
    viewport: Size,
) -> Option<CalcValue> {
    if let Ok(n) = token.parse::<f32>() {
        return Some(CalcValue { num: n, ..CalcValue::default() });
    }
    let len = parse_single_length(token, font_size, root_size, viewport)?;
    match len {
        Length::Px(v) => Some(CalcValue { px: v, ..CalcValue::default() }),
        Length::Percent(p) => Some(CalcValue { pct: p, ..CalcValue::default() }),
        Length::Calc { px, pct } => Some(CalcValue { px, pct, num: 0.0 }),
        Length::Clamped { min, max, px, pct } if pct == 0.0 => {
            Some(CalcValue { px: px.min(max).max(min), ..CalcValue::default() })
        }
        _ => None,
    }
}

fn calc_primary(
    tokens: &[String],
    pos: &mut usize,
    font_size: f32,
    root_size: f32,
    viewport: Size,
) -> Option<CalcValue> {
    let token = tokens.get(*pos)?.clone();
    *pos += 1;
    // A nested `min()`/`max()`/`clamp()` is a value inside the expression:
    // GitHub's page gutter is `calc(100% - 2 * clamp(20px, calc(...), 128px))`.
    if matches!(token.as_str(), "min" | "max" | "clamp")
        && tokens.get(*pos).map(|t| t.as_str()) == Some("(")
    {
        *pos += 1;
        let mut args: Vec<(f32, f32)> = Vec::new();
        loop {
            let arg = calc_add(tokens, pos, font_size, root_size, viewport)?;
            if arg.num != 0.0 {
                return None;
            }
            args.push((arg.px, arg.pct));
            match tokens.get(*pos).map(|t| t.as_str()) {
                Some(",") => *pos += 1,
                Some(")") => {
                    *pos += 1;
                    break;
                }
                _ => return None,
            }
        }
        let mut acc = Bounded::linear(args.first().copied()?.0, args.first().copied()?.1);
        match token.as_str() {
            "max" => {
                for v in &args[1..] {
                    acc.at_least(Bounded::linear(v.0, v.1))?;
                }
            }
            "min" => {
                for v in &args[1..] {
                    acc.at_most(Bounded::linear(v.0, v.1))?;
                }
            }
            _ if args.len() == 3 => {
                let (lo, hi) = (
                    Bounded::linear(args[0].0, args[0].1),
                    Bounded::linear(args[2].0, args[2].1),
                );
                if lo.pct != 0.0 || hi.pct != 0.0 {
                    return None;
                }
                acc = Bounded::linear(args[1].0, args[1].1);
                acc.max = hi.px;
                acc.min = lo.px;
            }
            _ => return None,
        }
        // A bounded percentage term would need to stay symbolic; nested
        // bounds are only representable when the preferred value is absolute.
        if acc.pct != 0.0 {
            return None;
        }
        let v = acc.px.min(acc.max).max(acc.min);
        return Some(CalcValue { px: v, ..CalcValue::default() });
    }
    // `calc()` nested inside another calc (common inside `clamp()` arguments).
    if token == "calc" && tokens.get(*pos).map(|t| t.as_str()) == Some("(") {
        *pos += 1;
        let value = calc_add(tokens, pos, font_size, root_size, viewport)?;
        if tokens.get(*pos).map(|t| t.as_str()) != Some(")") {
            return None;
        }
        *pos += 1;
        return Some(value);
    }
    if token == "(" {
        let value = calc_add(tokens, pos, font_size, root_size, viewport)?;
        if tokens.get(*pos).map(|t| t.as_str()) != Some(")") {
            return None;
        }
        *pos += 1;
        return Some(value);
    }
    // A sign in front of a value is unary, not the binary operator the token
    // stream would suggest: `calc(-1 * var(--gap))` tokenizes as `- 1 * …`
    // and used to fail, dropping Primer's negative `margin-block` entirely.
    if token == "-" || token == "+" {
        let value = calc_primary(tokens, pos, font_size, root_size, viewport)?;
        return if token == "-" {
            Some(CalcValue { num: -value.num, px: -value.px, pct: -value.pct })
        } else {
            Some(value)
        };
    }
    calc_atom(&token, font_size, root_size, viewport)
}

fn calc_mul(
    tokens: &[String],
    pos: &mut usize,
    font_size: f32,
    root_size: f32,
    viewport: Size,
) -> Option<CalcValue> {
    let mut left = calc_primary(tokens, pos, font_size, root_size, viewport)?;
    while let Some(op) = tokens.get(*pos).map(|t| t.as_str()) {
        if op != "*" && op != "/" {
            break;
        }
        *pos += 1;
        let right = calc_primary(tokens, pos, font_size, root_size, viewport)?;
        if op == "*" {
            if left.pct != 0.0 || left.px != 0.0 {
                if right.num == 0.0 {
                    return None;
                }
                left.px *= right.num;
                left.pct *= right.num;
            } else {
                // `2 * var(--gutter)` is a scalar times a length; the scalar
                // used to be rejected, which discarded the whole expression.
                left.px = right.px * left.num;
                left.pct = right.pct * left.num;
                left.num *= right.num;
            }
        } else {
            if right.num == 0.0 {
                return None;
            }
            left.px /= right.num;
            left.pct /= right.num;
            if left.px == 0.0 && left.pct == 0.0 && left.num != 0.0 {
                left.num /= right.num;
            }
        }
    }
    Some(left)
}

fn calc_add(
    tokens: &[String],
    pos: &mut usize,
    font_size: f32,
    root_size: f32,
    viewport: Size,
) -> Option<CalcValue> {
    let mut left = calc_mul(tokens, pos, font_size, root_size, viewport)?;
    while let Some(op) = tokens.get(*pos).map(|t| t.as_str()) {
        if op != "+" && op != "-" {
            break;
        }
        *pos += 1;
        let right = calc_mul(tokens, pos, font_size, root_size, viewport)?;
        let sign = if op == "+" { 1.0 } else { -1.0 };
        left.px += sign * right.px;
        left.pct += sign * right.pct;
        left.num += sign * right.num;
    }
    Some(left)
}

/// Evaluates the arithmetic subset of `calc()` used by modern CSS frameworks,
/// including multiplication and division by unitless values.
fn parse_calc(expr: &str, font_size: f32, root_size: f32, viewport: Size) -> Option<Length> {
    let tokens = calc_tokens(expr);
    if tokens.is_empty() {
        return None;
    }
    let mut pos = 0usize;
    let value = calc_add(&tokens, &mut pos, font_size, root_size, viewport)?;
    if pos != tokens.len() || value.num != 0.0 {
        return None;
    }
    if value.pct == 0.0 {
        Some(Length::px(value.px))
    } else if value.px == 0.0 {
        Some(Length::percent(value.pct))
    } else {
        Some(Length::Calc { px: value.px, pct: value.pct })
    }
}

/// Evaluates a `calc()` that reduces to a unitless number.
///
/// `calc(1 + 0.8 / var(--font-body-scale))` is a number, not a length, so
/// `parse_calc` deliberately rejects it; `line-height` still accepts it as a
/// unitless factor.
pub fn parse_calc_number(
    expr: &str,
    font_size: f32,
    root_size: f32,
    viewport: Size,
) -> Option<f32> {
    let tokens = calc_tokens(expr);
    if tokens.is_empty() {
        return None;
    }
    let mut pos = 0usize;
    let value = calc_add(&tokens, &mut pos, font_size, root_size, viewport)?;
    if pos != tokens.len() || value.px != 0.0 || value.pct != 0.0 {
        return None;
    }
    Some(value.num)
}

/// Parses 1–4 length values using CSS's TRBL expansion.
/// Splits a value at top-level whitespace, keeping function arguments
/// together: `calc(.25rem * 6) 1px` is two parts, not four. Shorthands that
/// split with `split_whitespace` dropped every `calc()` (Tailwind 4 writes
/// `gap: calc(var(--spacing) * 6)`) and every space-separated `rgb()`.
pub fn split_top_level_ws(text: &str) -> Vec<&str> {
    let mut parts: Vec<&str> = Vec::new();
    let mut depth = 0i32;
    let mut start: Option<usize> = None;
    for (i, ch) in text.char_indices() {
        match ch {
            '(' => {
                depth += 1;
                if start.is_none() {
                    start = Some(i);
                }
            }
            ')' => depth -= 1,
            c if c.is_whitespace() && depth <= 0 => {
                if let Some(s) = start.take() {
                    parts.push(&text[s..i]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(i);
                }
            }
        }
    }
    if let Some(s) = start {
        parts.push(&text[s..]);
    }
    parts
}

pub fn parse_four_lengths(text: &str, font_size: f32, root_size: f32, viewport: Size) -> Option<EdgesLength> {
    let parts = split_top_level_ws(text);
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut vals = Vec::new();
    for p in parts {
        vals.push(parse_length(p, font_size, root_size, viewport)?);
    }
    let (top, right, bottom, left) = match vals.len() {
        1 => (vals[0], vals[0], vals[0], vals[0]),
        2 => (vals[0], vals[1], vals[0], vals[1]),
        3 => (vals[0], vals[1], vals[2], vals[1]),
        _ => (vals[0], vals[1], vals[2], vals[3]),
    };
    Some(EdgesLength { top, right, bottom, left })
}

/// Parses the 1–2 value grammar of a logical two-axis shorthand
/// (`padding-block`, `margin-inline`, `inset-block`, …).
///
/// It is *not* the physical 1–4 value grammar: the second value is the end
/// side of the same axis, so `padding-block: 10px 30px` is 10px block-start /
/// 30px block-end (Chromium), whereas `padding: 10px 30px` is 10px block /
/// 30px inline. Feeding logical shorthands through `parse_four_lengths` gave
/// 10px on both block sides and GitHub's `padding-block: 88px 60px` header
/// was 27px too tall. Three or more values make the declaration invalid.
pub fn parse_axis_lengths(
    text: &str,
    font_size: f32,
    root_size: f32,
    viewport: Size,
) -> Option<(Length, Length)> {
    let parts = split_tokens(text);
    if parts.is_empty() || parts.len() > 2 {
        return None;
    }
    let start = parse_length(&parts[0], font_size, root_size, viewport)?;
    let end = match parts.get(1) {
        Some(p) => parse_length(p, font_size, root_size, viewport)?,
        None => start,
    };
    Some((start, end))
}

/// Splits a value on top-level whitespace, keeping functions intact.
pub fn split_tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    for c in text.chars() {
        match quote {
            Some(q) => {
                current.push(c);
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' => {
                    quote = Some(c);
                    current.push(c);
                }
                '(' => {
                    depth += 1;
                    current.push(c);
                }
                ')' => {
                    depth -= 1;
                    current.push(c);
                }
                c if c.is_whitespace() && depth == 0 => {
                    if !current.is_empty() {
                        out.push(current.clone());
                        current.clear();
                    }
                }
                _ => current.push(c),
            },
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Splits on top-level commas (used by `font-family`, gradients, etc).
pub fn split_commas(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for c in text.chars() {
        match c {
            '(' => {
                depth += 1;
                current.push(c);
            }
            ')' => {
                depth -= 1;
                current.push(c);
            }
            ',' if depth == 0 => {
                out.push(current.trim().to_string());
                current.clear();
            }
            _ => current.push(c),
        }
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }
    out
}

pub fn strip_quotes(s: &str) -> String {
    let t = s.trim();
    if (t.starts_with('"') && t.ends_with('"') && t.len() >= 2)
        || (t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2)
    {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

pub fn parse_color_value(text: &str, current_color: Color) -> Option<Color> {
    Color::parse_with_current(text.trim(), current_color)
}

pub fn parse_color_value_with_profiles(
    text: &str,
    current_color: Color,
    profiles: &ColorProfiles,
) -> Option<Color> {
    Color::parse_with_current_and_profiles(text.trim(), current_color, profiles)
}

/// Basic CSS colour functions used by gradients (returns stop list).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientStop {
    pub color: Color,
    pub position: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GradientKind {
    Linear,
    Radial,
    Conic,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadialShape {
    Ellipse,
    Circle,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GradientLength {
    /// A percentage of the gradient box extent, stored as a fraction (50% = 0.5).
    Percent(f32),
    /// An absolute pixel length.
    Px(f32),
}

impl GradientLength {
    pub fn resolve(self, extent: f32) -> f32 {
        match self {
            GradientLength::Percent(p) => p * extent,
            GradientLength::Px(v) => v,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RadialSize {
    FarthestCorner,
    ClosestCorner,
    FarthestSide,
    ClosestSide,
    /// Explicit radial radii: percentage fractions of the box width/height,
    /// or absolute pixel lengths.
    Explicit(GradientLength, GradientLength),
}

/// A gradient stop keeping its source colour space so interpolation can run
/// in the requested space, with premultiplied alpha and hue paths.
#[derive(Debug, Clone, PartialEq)]
pub struct GradientPaintStop {
    pub color: Color,
    pub source: ColorValue,
    pub position: Option<f32>,
    /// A colour interpolation hint placed before this stop, as a fraction of
    /// the gradient line (50% = 0.5).
    pub hint_before: Option<f32>,
}

/// Fully parsed CSS gradient, including geometry, colour space and stops.
#[derive(Debug, Clone, PartialEq)]
pub struct GradientStyle {
    pub kind: GradientKind,
    pub repeating: bool,
    pub angle: f32,
    pub space: ColorSpace,
    pub hue: HueInterpolation,
    pub shape: RadialShape,
    pub size: RadialSize,
    /// Radial/conic centre: percentage fractions of the box (0.5, 0.5
    /// default) or absolute pixel offsets from the box origin.
    pub center: (GradientLength, GradientLength),
    pub from_deg: f32,
    pub stops: Vec<GradientPaintStop>,
}

fn parse_gradient_angle(t: &str) -> Option<f32> {
    let t = t.trim().to_ascii_lowercase();
    let (v, factor) = if let Some(v) = t.strip_suffix("deg") {
        (v.parse::<f32>().ok()?, 1.0)
    } else if let Some(v) = t.strip_suffix("grad") {
        (v.parse::<f32>().ok()?, 0.9)
    } else if let Some(v) = t.strip_suffix("turn") {
        (v.parse::<f32>().ok()?, 360.0)
    } else if let Some(v) = t.strip_suffix("rad") {
        (v.parse::<f32>().ok()?, 180.0 / std::f32::consts::PI)
    } else {
        return None;
    };
    Some(v * factor)
}

/// Parses a length accepted for radial explicit sizes and `at` positions.
fn parse_gradient_length(t: &str) -> Option<GradientLength> {
    let t = t.trim().to_ascii_lowercase();
    if t == "0" {
        return Some(GradientLength::Px(0.0));
    }
    if let Some(v) = t.strip_suffix('%') {
        return v.trim().parse::<f32>().ok().map(|v| GradientLength::Percent(v / 100.0));
    }
    if let Some(v) = t.strip_suffix("px") {
        return v.trim().parse::<f32>().ok().map(GradientLength::Px);
    }
    if t.starts_with("calc(") && t.ends_with(')') && t.contains('%') {
        let p = parse_stop_position(&t)?;
        return Some(GradientLength::Percent(p));
    }
    None
}

/// A gradient colour hint is a length-percentage (not an angle).
fn parse_hint_position(t: &str) -> Option<f32> {
    let t = t.trim().to_ascii_lowercase();
    if t.ends_with("deg") || t.ends_with("grad") || t.ends_with("turn") || t.ends_with("rad") {
        return None;
    }
    if t.ends_with("px") || t.trim().parse::<f32>().is_ok() && t != "0" {
        return None;
    }
    parse_stop_position(&t)
}

fn parse_stop_position(t: &str) -> Option<f32> {
    let t = t.trim().to_ascii_lowercase();
    if t == "0" {
        return Some(0.0);
    }
    if let Some(v) = t.strip_suffix('%') {
        return v.trim().parse::<f32>().ok().map(|v| v / 100.0);
    }
    if let Some(angle) = parse_gradient_angle(&t) {
        return Some(angle / 360.0);
    }
    if t.starts_with("calc(") && t.ends_with(')') {
        // Percentages only, e.g. calc(25% + 25%).
        let inner = t[5..t.len() - 1].trim();
        if inner.ends_with('%') || inner.contains('%') {
            let mut total = 0.0f32;
            let mut sign = 1.0f32;
            let mut ok = true;
            for part in inner.split_whitespace() {
                let part = part.trim();
                if part == "+" {
                    sign = 1.0;
                } else if part == "-" {
                    sign = -1.0;
                } else if let Some(v) = part.strip_suffix('%') {
                    if let Ok(v) = v.parse::<f32>() {
                        total += sign * v / 100.0;
                    } else {
                        ok = false;
                    }
                } else {
                    ok = false;
                }
            }
            if ok {
                return Some(total);
            }
        }
    }
    None
}

fn parse_gradient_position(tokens: &[String]) -> Option<(GradientLength, GradientLength)> {
    if tokens.is_empty() {
        return None;
    }
    let mut x = None;
    let mut y = None;
    for t in tokens {
        let t = t.to_ascii_lowercase();
        match t.as_str() {
            "left" => x = Some(GradientLength::Percent(0.0)),
            "right" => x = Some(GradientLength::Percent(1.0)),
            "top" => y = Some(GradientLength::Percent(0.0)),
            "bottom" => y = Some(GradientLength::Percent(1.0)),
            "center" => {
                if x.is_none() {
                    x = Some(GradientLength::Percent(0.5));
                } else {
                    y = Some(GradientLength::Percent(0.5));
                }
            }
            _ => {
                if let Some(p) = parse_gradient_length(&t) {
                    if x.is_none() {
                        x = Some(p);
                    } else {
                        y = Some(p);
                    }
                } else {
                    return None;
                }
            }
        }
    }
    Some((
        x.unwrap_or(GradientLength::Percent(0.5)),
        y.unwrap_or(GradientLength::Percent(0.5)),
    ))
}

/// Parses any CSS gradient function (linear, radial, conic, repeating).
pub fn parse_gradient(text: &str, current: Option<Color>) -> Option<GradientStyle> {
    parse_gradient_with_profiles(text, current, &ColorProfiles::default())
}

/// Parses a gradient with the active `@color-profile` definitions.
pub fn parse_gradient_with_profiles(
    text: &str,
    current: Option<Color>,
    profiles: &ColorProfiles,
) -> Option<GradientStyle> {
    let t = text.trim();
    let lower = t.to_ascii_lowercase();
    let functions: [(&str, GradientKind, bool); 6] = [
        ("repeating-linear-gradient(", GradientKind::Linear, true),
        ("linear-gradient(", GradientKind::Linear, false),
        ("repeating-radial-gradient(", GradientKind::Radial, true),
        ("radial-gradient(", GradientKind::Radial, false),
        ("repeating-conic-gradient(", GradientKind::Conic, true),
        ("conic-gradient(", GradientKind::Conic, false),
    ];
    let (prefix, kind, repeating) = functions
        .iter()
        .find(|(prefix, _, _)| lower.starts_with(prefix))?
        .clone();
    if !t.ends_with(')') {
        return None;
    }
    let inner = &t[prefix.len()..t.len() - 1];
    let parts = split_commas(inner);
    if parts.is_empty() {
        return None;
    }
    let current = current.unwrap_or(Color::BLACK);
    let mut style = GradientStyle {
        kind,
        repeating,
        angle: 180.0,
        space: ColorSpace::Srgb,
        hue: HueInterpolation::Shorter,
        shape: RadialShape::Ellipse,
        size: RadialSize::FarthestCorner,
        center: (GradientLength::Percent(0.5), GradientLength::Percent(0.5)),
        from_deg: 0.0,
        stops: Vec::new(),
    };
    let mut seen_stop = false;
    let mut pending_hint: Option<f32> = None;
    for part in parts {
        let tokens = split_tokens(&part);
        if tokens.is_empty() {
            continue;
        }
        if seen_stop && tokens.len() == 1 {
            if let Some(h) = parse_hint_position(&tokens[0]) {
                pending_hint = Some(h.clamp(0.0, 1.0));
                continue;
            }
        }
        if let Some(source) = ColorValue::parse_with_current_and_profiles(&tokens[0], current, profiles)
        {
            let mut positions: Vec<Option<f32>> = Vec::new();
            for tok in &tokens[1..] {
                if let Some(p) = parse_stop_position(tok) {
                    positions.push(Some(p));
                } else {
                    return None;
                }
            }
            if positions.is_empty() {
                style.stops.push(GradientPaintStop {
                    color: source.to_color(),
                    source,
                    position: None,
                    hint_before: pending_hint.take(),
                });
            } else {
                for p in positions {
                    style.stops.push(GradientPaintStop {
                        color: source.to_color(),
                        source,
                        position: p,
                        hint_before: pending_hint.take(),
                    });
                }
            }
            seen_stop = true;
            continue;
        }
        // Geometry / interpolation configuration.
        let lower_tokens: Vec<String> = tokens.iter().map(|t| t.to_ascii_lowercase()).collect();
        let mut i = 0usize;
        while i < lower_tokens.len() {
            match lower_tokens[i].as_str() {
                "in" if i + 1 < lower_tokens.len() => {
                    let space = ColorSpace::from_name(&lower_tokens[i + 1])?;
                    style.space = space;
                    i += 2;
                    if i < lower_tokens.len() {
                        if let Some(h) = HueInterpolation::from_name(&lower_tokens[i]) {
                            if i + 1 < lower_tokens.len() && lower_tokens[i + 1] == "hue" {
                                style.hue = h;
                                i += 2;
                            }
                        }
                    }
                }
                "to" => {
                    i += 1;
                    let mut angle_set = false;
                    let mut dirs = [false; 4];
                    while i < lower_tokens.len() {
                        match lower_tokens[i].as_str() {
                            "top" => dirs[0] = true,
                            "right" => dirs[1] = true,
                            "bottom" => dirs[2] = true,
                            "left" => dirs[3] = true,
                            _ => break,
                        }
                        i += 1;
                    }
                    let (v, h) = (dirs[0] as u8 as i8 - dirs[2] as u8 as i8, dirs[1] as u8 as i8 - dirs[3] as u8 as i8);
                    let angle = match (v, h) {
                        (1, 0) => 0.0,
                        (1, 1) => 45.0,
                        (0, 1) => 90.0,
                        (-1, 1) => 135.0,
                        (-1, 0) => 180.0,
                        (-1, -1) => 225.0,
                        (0, -1) => 270.0,
                        (1, -1) => 315.0,
                        _ => 180.0,
                    };
                    if !angle_set {
                        style.angle = angle;
                        angle_set = true;
                    }
                }
                "circle" => {
                    style.shape = RadialShape::Circle;
                    i += 1;
                }
                "ellipse" => {
                    style.shape = RadialShape::Ellipse;
                    i += 1;
                }
                "closest-side" | "farthest-side" | "closest-corner" | "farthest-corner" => {
                    style.size = match lower_tokens[i].as_str() {
                        "closest-side" => RadialSize::ClosestSide,
                        "farthest-side" => RadialSize::FarthestSide,
                        "closest-corner" => RadialSize::ClosestCorner,
                        _ => RadialSize::FarthestCorner,
                    };
                    i += 1;
                }
                "at" => {
                    let pos = parse_gradient_position(&tokens[i + 1..])?;
                    style.center = pos;
                    i = lower_tokens.len();
                }
                "from" if i + 1 < lower_tokens.len() => {
                    style.from_deg = parse_gradient_angle(&lower_tokens[i + 1])?;
                    i += 2;
                }
                other => {
                    if style.kind == GradientKind::Radial && !seen_stop {
                        if let Some(rx) = parse_gradient_length(other) {
                            let ry = if i + 1 < lower_tokens.len() {
                                if let Some(ry) = parse_gradient_length(&lower_tokens[i + 1]) {
                                    i += 1;
                                    ry
                                } else {
                                    rx
                                }
                            } else {
                                rx
                            };
                            style.size = RadialSize::Explicit(rx, ry);
                            i += 1;
                            continue;
                        }
                    }
                    if let Some(a) = parse_gradient_angle(other) {
                        style.angle = a;
                        i += 1;
                    } else if let Some(p) = parse_stop_position(other) {
                        // Explicit radial ellipse radii (percentages).
                        let rx = GradientLength::Percent(p);
                        let ry = if i + 1 < lower_tokens.len() {
                            if let Some(p2) = parse_stop_position(&lower_tokens[i + 1]) {
                                i += 1;
                                GradientLength::Percent(p2)
                            } else {
                                rx
                            }
                        } else {
                            rx
                        };
                        style.size = RadialSize::Explicit(rx, ry);
                        i += 1;
                    } else {
                        i += 1;
                    }
                }
            }
        }
    }
    if style.stops.is_empty() {
        return None;
    }
    Some(style)
}

/// Backwards-compatible linear-gradient parser.
pub fn parse_linear_gradient(text: &str) -> Option<(f32, Vec<GradientStop>)> {
    let g = parse_gradient(text, None)?;
    if g.kind != GradientKind::Linear {
        return None;
    }
    let stops = g
        .stops
        .iter()
        .map(|s| GradientStop { color: s.color, position: s.position })
        .collect();
    Some((g.angle, stops))
}

/// Resolves stop positions per CSS Color 4: first defaults to 0%, last to
/// 100%, intermediate unspecified stops are evenly spread, and positions are
/// clamped to be non-decreasing.
pub fn resolve_gradient_stops(stops: &[GradientPaintStop]) -> Vec<(f32, ColorValue)> {
    let n = stops.len();
    if n == 0 {
        return Vec::new();
    }
    let mut pos: Vec<f32> = stops.iter().map(|s| s.position.unwrap_or(f32::NAN)).collect();
    if pos[0].is_nan() {
        pos[0] = 0.0;
    }
    if pos[n - 1].is_nan() {
        pos[n - 1] = 1.0;
    }
    let mut i = 0;
    while i < n {
        if pos[i].is_nan() {
            let start = i - 1;
            let mut end = i;
            while end < n && pos[end].is_nan() {
                end += 1;
            }
            let p0 = pos[start];
            let p1 = pos[end];
            let count = (end - start) as f32;
            for k in start + 1..end {
                pos[k] = p0 + (p1 - p0) * ((k - start) as f32 / count);
            }
            i = end;
        } else {
            i += 1;
        }
    }
    let mut prev = f32::NEG_INFINITY;
    for p in &mut pos {
        if *p < prev {
            *p = prev;
        }
        prev = *p;
    }
    stops.iter().zip(pos).map(|(s, p)| (p, s.source)).collect()
}

/// The repeat span `(first, period)` for a gradient; period is 0 unless
/// `repeating` is set and the span is positive.
pub fn gradient_repeat_range(stops: &[GradientPaintStop], repeating: bool) -> (f32, f32) {
    let resolved = resolve_gradient_stops(stops);
    if resolved.len() < 2 || !repeating {
        return (0.0, 0.0);
    }
    let first = resolved[0].0;
    let last = resolved[resolved.len() - 1].0;
    if last > first {
        (first, last - first)
    } else {
        (0.0, 0.0)
    }
}

/// Samples a CSS gradient at coordinate `t` in the requested colour space.
pub fn sample_gradient_stops(
    stops: &[GradientPaintStop],
    t: f32,
    space: ColorSpace,
    hue: HueInterpolation,
    repeating: bool,
) -> Color {
    let resolved = resolve_gradient_stops(stops);
    if resolved.is_empty() {
        return Color::TRANSPARENT;
    }
    let mut t = t as f64;
    if repeating && resolved.len() >= 2 {
        let first = resolved[0].0 as f64;
        let last = resolved[resolved.len() - 1].0 as f64;
        let period = last - first;
        if period > 1e-6 {
            t = first + (t - first).rem_euclid(period);
        }
    }
    let t = t as f32;
    if t <= resolved[0].0 {
        return resolved[0].1.to_color();
    }
    for idx in 0..resolved.len().saturating_sub(1) {
        let (p0, c0) = resolved[idx];
        let (p1, c1) = resolved[idx + 1];
        if t >= p0 && t <= p1 {
            let span = p1 - p0;
            if span <= 1e-6 {
                return c1.to_color();
            }
            let f = if let Some(h) = stops.get(idx + 1).and_then(|s| s.hint_before) {
                let h = h.clamp(p0, p1);
                let frac = if h <= p0 + 1e-6 {
                    0.5 + 0.5 * ((t - p0) / span)
                } else if h >= p1 - 1e-6 {
                    0.5 * ((t - p0) / span)
                } else if t <= h {
                    0.5 * ((t - p0) / (h - p0))
                } else {
                    0.5 + 0.5 * ((t - h) / (p1 - h))
                };
                frac
            } else {
                (t - p0) / span
            };
            return c0.interpolate(c1, f as f64, space, hue).to_color();
        }
    }
    resolved[resolved.len() - 1].1.to_color()
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modern_gradients_parse_and_interpolate() {
        let lin = parse_gradient("linear-gradient(90deg in oklch, red, blue)", None).unwrap();
        assert_eq!(lin.kind, GradientKind::Linear);
        assert_eq!(lin.space, ColorSpace::Oklch);
        assert_eq!(lin.stops.len(), 2);
        let srgb = parse_gradient("linear-gradient(red, blue)", None).unwrap();
        let mid_srgb = sample_gradient_stops(&srgb.stops, 0.5, srgb.space, srgb.hue, false);
        let mid_oklch = sample_gradient_stops(&lin.stops, 0.5, lin.space, lin.hue, false);
        assert_eq!(mid_srgb, Color::rgb(128, 0, 128));
        assert_ne!(mid_oklch, mid_srgb);
        assert!((mid_oklch.r as i32 - 186).abs() <= 2 && mid_oklch.g <= 5 && (mid_oklch.b as i32 - 194).abs() <= 2, "{mid_oklch:?}");
        // Other requested spaces parse and produce their own midpoints.
        for space in ["srgb", "hsl", "lab", "lch", "oklab", "oklch"] {
            let g = parse_gradient(&format!("linear-gradient(in {space}, red, blue)"), None).unwrap();
            assert!(ColorSpace::from_name(space).is_some());
            assert_eq!(g.space, ColorSpace::from_name(space).unwrap());
            let _ = sample_gradient_stops(&g.stops, 0.5, g.space, g.hue, false);
        }
        // Hue interpolation methods change the midpoint for polar spaces.
        let shorter = parse_gradient("linear-gradient(in oklch shorter hue, red, blue)", None).unwrap();
        let longer = parse_gradient("linear-gradient(in oklch longer hue, red, blue)", None).unwrap();
        let inc = parse_gradient("linear-gradient(in oklch increasing hue, red, blue)", None).unwrap();
        let dec = parse_gradient("linear-gradient(in oklch decreasing hue, red, blue)", None).unwrap();
        assert_eq!(shorter.hue, HueInterpolation::Shorter);
        assert_eq!(longer.hue, HueInterpolation::Longer);
        assert_eq!(inc.hue, HueInterpolation::Increasing);
        assert_eq!(dec.hue, HueInterpolation::Decreasing);
        let ms = sample_gradient_stops(&longer.stops, 0.5, longer.space, longer.hue, false);
        assert_ne!(ms, mid_oklch);
        // Premultiplied alpha interpolation.
        let alpha = parse_gradient("linear-gradient(rgba(255, 0, 0, 1), rgba(0, 0, 255, 0))", None).unwrap();
        let mid = sample_gradient_stops(&alpha.stops, 0.5, alpha.space, alpha.hue, false);
        assert_eq!(mid, Color::rgba(255, 0, 0, 128));
        // Repeating gradients repeat the stop span.
        let rep = parse_gradient("repeating-linear-gradient(90deg, red 0%, blue 20%, red 40%)", None).unwrap();
        assert!(rep.repeating);
        let a = sample_gradient_stops(&rep.stops, 0.1, rep.space, rep.hue, true);
        let b = sample_gradient_stops(&rep.stops, 0.5, rep.space, rep.hue, true);
        assert!((a.r as i32 - b.r as i32).abs() <= 1 && (a.g as i32 - b.g as i32).abs() <= 1 && (a.b as i32 - b.b as i32).abs() <= 1);
        let (first, period) = gradient_repeat_range(&rep.stops, true);
        assert_eq!((first, period), (0.0, 0.4));
        // Unspecified stops get even spacing.
        let spaced = parse_gradient("linear-gradient(red 20%, green, blue)", None).unwrap();
        let resolved = resolve_gradient_stops(&spaced.stops);
        assert_eq!(resolved.iter().map(|(p, _)| *p).collect::<Vec<_>>(), vec![0.2, 0.6, 1.0]);
        // Radial and conic variants parse their geometry.
        let rad = parse_gradient("radial-gradient(circle closest-side at 25% 75%, red, blue)", None).unwrap();
        assert_eq!(rad.kind, GradientKind::Radial);
        assert_eq!(rad.shape, RadialShape::Circle);
        assert_eq!(rad.size, RadialSize::ClosestSide);
        assert_eq!(rad.center, (GradientLength::Percent(0.25), GradientLength::Percent(0.75)));
        let con = parse_gradient("repeating-conic-gradient(from 45deg at center, red 0deg, blue 90deg)", None).unwrap();
        assert_eq!(con.kind, GradientKind::Conic);
        assert!(con.repeating);
        assert_eq!(con.from_deg, 45.0);
        assert_eq!(con.stops.len(), 2);
    }

    #[test]
    fn gradient_hints_and_absolute_radial_geometry() {
        let hinted = parse_gradient("linear-gradient(red, 25%, blue)", None).unwrap();
        assert_eq!(hinted.stops.len(), 2);
        assert_eq!(hinted.stops[1].hint_before, Some(0.25));
        let at_hint = sample_gradient_stops(&hinted.stops, 0.25, hinted.space, hinted.hue, false);
        let at_quarter = sample_gradient_stops(&hinted.stops, 0.125, hinted.space, hinted.hue, false);
        assert_eq!(at_hint, Color::rgb(128, 0, 128), "hint is the 50% midpoint: {at_hint:?}");
        assert!((at_quarter.r as i32 - 191).abs() <= 1 && (at_quarter.b as i32 - 64).abs() <= 1, "{at_quarter:?}");
        let two = parse_gradient("linear-gradient(red, 25%, yellow, 75%, blue)", None).unwrap();
        assert_eq!(two.stops.len(), 3);
        assert_eq!(two.stops[1].hint_before, Some(0.25));
        assert_eq!(two.stops[2].hint_before, Some(0.75));
        let rad = parse_gradient("radial-gradient(50px 30px at 20px 10px, red, blue)", None).unwrap();
        assert_eq!(rad.size, RadialSize::Explicit(GradientLength::Px(50.0), GradientLength::Px(30.0)));
        assert_eq!(rad.center, (GradientLength::Px(20.0), GradientLength::Px(10.0)));
        let circle = parse_gradient("radial-gradient(circle 40px at 50% 50%, red, blue)", None).unwrap();
        assert_eq!(circle.size, RadialSize::Explicit(GradientLength::Px(40.0), GradientLength::Px(40.0)));
    }

    #[test]
    fn lengths() {
        let vp = Size::new(1000.0, 500.0);
        assert_eq!(parse_length("10px", 16.0, 16.0, vp), Some(Length::Px(10.0)));
        assert_eq!(parse_length("2em", 16.0, 16.0, vp), Some(Length::Px(32.0)));
        assert_eq!(parse_length("50%", 16.0, 16.0, vp), Some(Length::Percent(50.0)));
        assert_eq!(parse_length("10vw", 16.0, 16.0, vp), Some(Length::Px(100.0)));
        assert_eq!(
            parse_length("calc(100% - 20px)", 16.0, 16.0, vp),
            Some(Length::Calc { px: -20.0, pct: 100.0 })
        );
        assert!(parse_length("red", 16.0, 16.0, vp).is_none());
    }

    #[test]
    fn calc_supports_unary_signs() {
        // `calc(-1 * 20px)` is how Primer writes a negative gutter margin.
        assert_eq!(parse_length("calc(-1 * 20px)", 16.0, 16.0, Size::new(1280.0, 800.0)), Some(Length::px(-20.0)));
        assert_eq!(parse_length("calc(20px - -5px)", 16.0, 16.0, Size::new(1280.0, 800.0)), Some(Length::px(25.0)));
        assert_eq!(parse_length("calc(-(10px + 5px))", 16.0, 16.0, Size::new(1280.0, 800.0)), Some(Length::px(-15.0)));
    }

    #[test]
    fn calc_multiplication_and_division() {
        let vp = Size::new(1000.0, 500.0);
        assert_eq!(
            parse_length("calc(0.25rem * 8)", 16.0, 16.0, vp),
            Some(Length::Px(32.0))
        );
        assert_eq!(
            parse_length("calc(3rem * .5)", 16.0, 16.0, vp),
            Some(Length::Px(24.0))
        );
        assert_eq!(
            parse_length("calc((100% - 20px) / 2)", 16.0, 16.0, vp),
            Some(Length::Calc { px: -10.0, pct: 50.0 })
        );
        let edges = parse_four_lengths("calc(4px * 8) 2px", 16.0, 16.0, vp).unwrap();
        assert_eq!(edges.top, Length::Px(32.0));
        assert_eq!(edges.left, Length::Px(2.0));
    }

    #[test]
    fn clamp_with_percentage_bounds_resolves_late() {
        // usagov: `.welcome-box { width: clamp(50%, 450px, 100%) }` inside a
        // 974px wrapper is 487px in Chromium. The declaration used to be
        // dropped, so the flex item filled the line (751px) and the hero text
        // stayed on one line instead of two.
        let vp = Size { w: 1024.0, h: 768.0 };
        let l = parse_length("clamp(50%, 450px, 100%)", 16.0, 16.0, vp).unwrap();
        assert_eq!(l.resolve(974.0), Some(487.0));
        // Below 900px the middle value wins, above it the 50% bound does.
        assert_eq!(l.resolve(500.0), Some(450.0));
        assert_eq!(l.resolve(1200.0), Some(600.0));
        assert!(l.needs_block_base());
    }

    #[test]
    fn clamp_and_min_max_keep_percentage_terms() {
        let vp = Size::new(1280.0, 800.0);
        let l = parse_length("clamp(100px, 50%, 300px)", 16.0, 16.0, vp).unwrap();
        assert_eq!(l.resolve(1280.0), Some(300.0));
        assert_eq!(l.resolve(400.0), Some(200.0));
        assert_eq!(l.resolve(1000.0), Some(300.0));
        let l = parse_length("max(10%, 100px)", 16.0, 16.0, vp).unwrap();
        assert_eq!(l.resolve(1280.0), Some(128.0));
        assert_eq!(l.resolve(500.0), Some(100.0));
        let l = parse_length("min(10%, 100px)", 16.0, 16.0, vp).unwrap();
        assert_eq!(l.resolve(1280.0), Some(100.0));
        assert_eq!(l.resolve(500.0), Some(50.0));
    }

    #[test]
    fn calc_nests_clamp_and_scales_by_a_scalar() {
        let expr = "calc(100% - 2 * clamp(20px, calc((100vw - 768px) / 4), 128px))";
        let l = parse_length(expr, 16.0, 16.0, Size::new(1280.0, 800.0)).unwrap();
        assert_eq!(l.resolve(1280.0), Some(1024.0));
        let l = parse_length(expr, 16.0, 16.0, Size::new(1024.0, 800.0)).unwrap();
        assert_eq!(l.resolve(1024.0), Some(896.0));
        assert_eq!(
            parse_length("calc(200px + 2 * 30px)", 16.0, 16.0, Size::new(1280.0, 800.0)),
            Some(Length::Px(260.0))
        );
        // A calc that reduces to a number is not a length, but it is a valid
        // unitless line-height (Dawn's `calc(1 + 0.8 / var(--font-body-scale))`).
        let n = parse_calc_number("1 + 0.8 / 1.15", 16.0, 16.0, Size::new(1280.0, 800.0)).unwrap();
        assert!((n - 1.6956522).abs() < 0.0001, "{n}");
        assert_eq!(parse_calc_number("1px + 1", 16.0, 16.0, Size::new(1280.0, 800.0)), None);
    }

    #[test]
    fn four_values() {
        let vp = Size::new(1000.0, 500.0);
        let e = parse_four_lengths("1px 2px 3px", 16.0, 16.0, vp).unwrap();
        assert_eq!(e.top, Length::Px(1.0));
        assert_eq!(e.right, Length::Px(2.0));
        assert_eq!(e.bottom, Length::Px(3.0));
        assert_eq!(e.left, Length::Px(2.0));
        let e = parse_four_lengths("1px 2px 3px 4px", 16.0, 16.0, vp).unwrap();
        assert_eq!(e.top, Length::Px(1.0));
        assert_eq!(e.right, Length::Px(2.0));
        assert_eq!(e.bottom, Length::Px(3.0));
        assert_eq!(e.left, Length::Px(4.0));
        let e = parse_four_lengths("1px 2px", 16.0, 16.0, vp).unwrap();
        assert_eq!(e.top, Length::Px(1.0));
        assert_eq!(e.right, Length::Px(2.0));
        assert_eq!(e.bottom, Length::Px(1.0));
        assert_eq!(e.left, Length::Px(2.0));
    }

    #[test]
    fn logical_axis_shorthands_take_start_then_end() {
        let vp = Size::new(1000.0, 500.0);
        // One value is both sides.
        let (s, e) = parse_axis_lengths("10px", 16.0, 16.0, vp).unwrap();
        assert_eq!((s, e), (Length::Px(10.0), Length::Px(10.0)));
        // Two values are start and end of the same axis, not top/bottom.
        let (s, e) = parse_axis_lengths("10px 30px", 16.0, 16.0, vp).unwrap();
        assert_eq!((s, e), (Length::Px(10.0), Length::Px(30.0)));
        let (s, e) = parse_axis_lengths("0 auto", 16.0, 16.0, vp).unwrap();
        assert_eq!((s, e), (Length::Px(0.0), Length::Auto));
        // Three or four values are invalid for a logical two-axis shorthand.
        assert!(parse_axis_lengths("1px 2px 3px", 16.0, 16.0, vp).is_none());
        assert!(parse_axis_lengths("1px 2px 3px 4px", 16.0, 16.0, vp).is_none());
    }

    #[test]
    fn lists() {
        let t = split_tokens("1px solid \"Helvetica Neue\"");
        assert_eq!(t.len(), 3);
        let c = split_commas("a, rgb(1,2,3), b");
        assert_eq!(c.len(), 3);
    }

    #[test]
    fn markers() {
        assert_eq!(ListStyleType::UpperRoman.marker(3), "IV.");
        assert_eq!(ListStyleType::LowerAlpha.marker(1), "b.");
    }
}
