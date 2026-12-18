//! CSS colour parsing, conversion and interpolation.

use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Default for Color {
    fn default() -> Self {
        Color::BLACK
    }
}

impl Color {
    pub const TRANSPARENT: Color = Color { r: 0, g: 0, b: 0, a: 0 };
    pub const BLACK: Color = Color { r: 0, g: 0, b: 0, a: 255 };
    pub const WHITE: Color = Color { r: 255, g: 255, b: 255, a: 255 };

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Color { r, g, b, a: 255 }
    }
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Color { r, g, b, a }
    }
    pub fn from_f32(r: f32, g: f32, b: f32, a: f32) -> Self {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        Color { r: q(r), g: q(g), b: q(b), a: q(a) }
    }
    pub fn to_f32(self) -> [f32; 4] {
        [
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
            self.a as f32 / 255.0,
        ]
    }
    pub fn with_alpha(self, a: u8) -> Self {
        Color { a, ..self }
    }
    pub fn opaque(self) -> bool {
        self.a == 255
    }
    pub fn is_transparent(self) -> bool {
        self.a == 0
    }

    /// Source-over compositing of `self` on top of `dst`, both as straight
    /// (non-premultiplied) alpha.
    pub fn over(self, dst: Color) -> Color {
        if self.a == 0 {
            return dst;
        }
        if self.a == 255 || dst.a == 0 {
            return self;
        }
        let sa = self.a as f32 / 255.0;
        let da = dst.a as f32 / 255.0;
        let oa = sa + da * (1.0 - sa);
        if oa <= 0.0 {
            return Color::TRANSPARENT;
        }
        let mix = |s: u8, d: u8| {
            (((s as f32 * sa) + (d as f32 * da * (1.0 - sa))) / oa).round().clamp(0.0, 255.0) as u8
        };
        Color {
            r: mix(self.r, dst.r),
            g: mix(self.g, dst.g),
            b: mix(self.b, dst.b),
            a: (oa * 255.0).round() as u8,
        }
    }

    pub fn luminance(self) -> f32 {
        let f = |c: u8| {
            let c = c as f32 / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * f(self.r) + 0.7152 * f(self.g) + 0.0722 * f(self.b)
    }

    /// Perceptual contrast ratio per WCAG 2.1 (1.0 .. 21.0).
    pub fn contrast(self, other: Color) -> f32 {
        let a = self.luminance();
        let b = other.luminance();
        let (hi, lo) = if a > b { (a, b) } else { (b, a) };
        (hi + 0.05) / (lo + 0.05)
    }

    pub fn mix(self, other: Color, t: f32) -> Color {
        let t = t.clamp(0.0, 1.0);
        let f = |a: u8, b: u8| ((a as f32) * (1.0 - t) + (b as f32) * t).round() as u8;
        Color { r: f(self.r, other.r), g: f(self.g, other.g), b: f(self.b, other.b), a: f(self.a, other.a) }
    }

    pub fn lighten(self, t: f32) -> Color {
        self.mix(Color::WHITE, t)
    }
    pub fn darken(self, t: f32) -> Color {
        self.mix(Color::BLACK, t)
    }

    pub fn to_hex(self) -> String {
        if self.a == 255 {
            format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
        } else {
            format!("#{:02x}{:02x}{:02x}{:02x}", self.r, self.g, self.b, self.a)
        }
    }

    /// Parses a CSS colour. Returns `None` for invalid values; callers
    /// resolve `currentcolor` against the inherited colour.
    pub fn parse(input: &str) -> Option<Color> {
        parse_color_with(input, None, &ColorProfiles::default())
    }

    /// Parses a CSS colour, resolving `currentcolor` to the inherited colour.
    pub fn parse_with_current(input: &str, current: Color) -> Option<Color> {
        parse_color_with(input, Some(current), &ColorProfiles::default())
    }

    /// Parses a CSS colour with the stylesheet's `@color-profile` definitions.
    pub fn parse_with_profiles(input: &str, profiles: &ColorProfiles) -> Option<Color> {
        parse_color_with(input, None, profiles)
    }

    /// Parses a CSS colour with both `currentcolor` and colour profiles.
    pub fn parse_with_current_and_profiles(
        input: &str,
        current: Color,
        profiles: &ColorProfiles,
    ) -> Option<Color> {
        parse_color_with(input, Some(current), profiles)
    }

    /// Chromium's `contrast-color()` choice: black above the 0.179
    /// relative-luminance midpoint, white at or below it.
    pub fn contrast_color(self) -> Color {
        if self.relative_luminance() > 0.179 {
            Color::BLACK
        } else {
            Color::WHITE
        }
    }

    /// WCAG 2.x relative luminance with the sRGB 0.04045 transfer threshold.
    pub fn relative_luminance(self) -> f64 {
        let lin = |c: u8| {
            let c = c as f64 / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }
}

/// A CSS colour space understood by the parser and gradient engine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ColorSpace {
    Srgb,
    SrgbLinear,
    DisplayP3,
    A98Rgb,
    ProphotoRgb,
    Rec2020,
    XyzD65,
    XyzD50,
    Lab,
    Lch,
    Oklab,
    Oklch,
    Hsl,
    Hwb,
}

impl ColorSpace {
    /// Names valid inside `color()` and `color-mix(in ...)` / `in ...`.
    pub fn from_name(name: &str) -> Option<ColorSpace> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "srgb" => ColorSpace::Srgb,
            "srgb-linear" => ColorSpace::SrgbLinear,
            "display-p3" => ColorSpace::DisplayP3,
            "a98-rgb" => ColorSpace::A98Rgb,
            "prophoto-rgb" => ColorSpace::ProphotoRgb,
            "rec2020" => ColorSpace::Rec2020,
            "xyz" | "xyz-d65" => ColorSpace::XyzD65,
            "xyz-d50" => ColorSpace::XyzD50,
            "lab" => ColorSpace::Lab,
            "lch" => ColorSpace::Lch,
            "oklab" => ColorSpace::Oklab,
            "oklch" => ColorSpace::Oklch,
            "hsl" => ColorSpace::Hsl,
            "hwb" => ColorSpace::Hwb,
            _ => return None,
        })
    }

    /// Names valid as the predefined colour space of `color()`.
    pub fn from_color_function_name(name: &str) -> Option<ColorSpace> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "srgb" => ColorSpace::Srgb,
            "srgb-linear" => ColorSpace::SrgbLinear,
            "display-p3" => ColorSpace::DisplayP3,
            "a98-rgb" => ColorSpace::A98Rgb,
            "prophoto-rgb" => ColorSpace::ProphotoRgb,
            "rec2020" => ColorSpace::Rec2020,
            "xyz" | "xyz-d65" => ColorSpace::XyzD65,
            "xyz-d50" => ColorSpace::XyzD50,
            _ => return None,
        })
    }

    /// The index of the hue channel for polar spaces.
    pub fn hue_index(self) -> Option<usize> {
        match self {
            ColorSpace::Lch | ColorSpace::Oklch => Some(2),
            ColorSpace::Hsl | ColorSpace::Hwb => Some(0),
            _ => None,
        }
    }
}

/// A built-in colour profile that `@color-profile src: local(...)` and
/// `color(--name ...)` can resolve without loading an ICC file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinProfile {
    Srgb,
    DisplayP3,
    A98Rgb,
    ProphotoRgb,
    Rec2020,
    XyzD65,
    XyzD50,
}

impl BuiltinProfile {
    /// Accepts `--srgb`, `--display-p3`, ... and quoted local names.
    pub fn from_name(name: &str) -> Option<BuiltinProfile> {
        let trimmed = name.trim().trim_matches(|c| c == '"' || c == '\'');
        let lower = trimmed.to_ascii_lowercase();
        let short = lower.strip_prefix("--").unwrap_or(&lower);
        Some(match short {
            "srgb" => BuiltinProfile::Srgb,
            "display-p3" => BuiltinProfile::DisplayP3,
            "a98-rgb" => BuiltinProfile::A98Rgb,
            "prophoto-rgb" => BuiltinProfile::ProphotoRgb,
            "rec2020" => BuiltinProfile::Rec2020,
            "xyz" | "xyz-d65" => BuiltinProfile::XyzD65,
            "xyz-d50" => BuiltinProfile::XyzD50,
            _ => return None,
        })
    }

    pub fn color_space(self) -> ColorSpace {
        match self {
            BuiltinProfile::Srgb => ColorSpace::Srgb,
            BuiltinProfile::DisplayP3 => ColorSpace::DisplayP3,
            BuiltinProfile::A98Rgb => ColorSpace::A98Rgb,
            BuiltinProfile::ProphotoRgb => ColorSpace::ProphotoRgb,
            BuiltinProfile::Rec2020 => ColorSpace::Rec2020,
            BuiltinProfile::XyzD65 => ColorSpace::XyzD65,
            BuiltinProfile::XyzD50 => ColorSpace::XyzD50,
        }
    }
}

/// Colour profiles declared by `@color-profile` in the active stylesheets.
/// Cloneable and cheap to pass through the cascade: an empty map allocates
/// nothing, and adding/removing entries copies the map only if it is shared.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ColorProfiles {
    aliases: Option<Arc<HashMap<String, BuiltinProfile>>>,
}

impl ColorProfiles {
    pub fn new() -> Self {
        Self::default()
    }

    /// Declares `--name` as `profile` (last declaration wins).
    pub fn define(&mut self, name: &str, profile: BuiltinProfile) {
        let key = name.trim().to_ascii_lowercase();
        if !key.starts_with("--") {
            return;
        }
        let map = match &mut self.aliases {
            Some(map) => Arc::make_mut(map),
            None => {
                self.aliases = Some(Arc::new(HashMap::new()));
                Arc::make_mut(self.aliases.as_mut().unwrap())
            }
        };
        map.insert(key, profile);
    }

    /// Removes an alias; a later unusable `@color-profile` rule overrides an
    /// earlier usable one with the same name.
    pub fn remove(&mut self, name: &str) {
        let key = name.trim().to_ascii_lowercase();
        if let Some(map) = &mut self.aliases {
            Arc::make_mut(map).remove(&key);
        }
    }

    /// Resolves a dashed profile name: predefined built-ins win, then the
    /// `@color-profile` aliases declared in the stylesheets.
    pub fn resolve(&self, name: &str) -> Option<BuiltinProfile> {
        let key = name.trim().to_ascii_lowercase();
        if !key.starts_with("--") {
            return None;
        }
        if let Some(profile) = BuiltinProfile::from_name(&key) {
            return Some(profile);
        }
        self.aliases.as_ref().and_then(|map| map.get(&key).copied())
    }
}

/// Hue interpolation method for polar colour spaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HueInterpolation {
    Shorter,
    Longer,
    Increasing,
    Decreasing,
}

impl HueInterpolation {
    pub fn from_name(name: &str) -> Option<HueInterpolation> {
        Some(match name {
            "shorter" => HueInterpolation::Shorter,
            "longer" => HueInterpolation::Longer,
            "increasing" => HueInterpolation::Increasing,
            "decreasing" => HueInterpolation::Decreasing,
            _ => return None,
        })
    }

    pub fn interpolate(self, h1: f64, h2: f64, t: f64) -> f64 {
        let mut a = h1.rem_euclid(360.0);
        let mut b = h2.rem_euclid(360.0);
        match self {
            HueInterpolation::Shorter => {
                if b - a > 180.0 {
                    a += 360.0;
                } else if b - a < -180.0 {
                    b += 360.0;
                }
            }
            HueInterpolation::Longer => {
                if b - a > 0.0 && b - a < 180.0 {
                    a += 360.0;
                } else if b - a > -180.0 && b - a <= 0.0 {
                    b += 360.0;
                }
            }
            HueInterpolation::Increasing => {
                if b < a {
                    b += 360.0;
                }
            }
            HueInterpolation::Decreasing => {
                if a < b {
                    a += 360.0;
                }
            }
        }
        (a + (b - a) * t).rem_euclid(360.0)
    }
}

/// A colour in a CSS colour space with floating-point channels. Missing
/// channels (written `none`) are carried for interpolation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorValue {
    pub space: ColorSpace,
    pub c: [f64; 3],
    pub a: f64,
    pub missing: [bool; 3],
    /// The alpha channel was written `none` and takes the other colour's
    /// alpha during interpolation.
    pub alpha_missing: bool,
}

impl ColorValue {
    pub fn from_color(color: Color) -> Self {
        ColorValue {
            space: ColorSpace::Srgb,
            c: [
                color.r as f64 / 255.0,
                color.g as f64 / 255.0,
                color.b as f64 / 255.0,
            ],
            a: color.a as f64 / 255.0,
            missing: [false; 3],
        alpha_missing: false, }
    }

    pub fn parse(input: &str) -> Option<ColorValue> {
        parse_color_value_with(input, None, &ColorProfiles::default())
    }

    pub fn parse_with_current(input: &str, current: Color) -> Option<ColorValue> {
        parse_color_value_with(input, Some(current), &ColorProfiles::default())
    }

    pub fn parse_with_current_and_profiles(
        input: &str,
        current: Color,
        profiles: &ColorProfiles,
    ) -> Option<ColorValue> {
        parse_color_value_with(input, Some(current), profiles)
    }

    pub fn converted(self, space: ColorSpace) -> ColorValue {
        let a = self.a.clamp(0.0, 1.0);
        if self.space == space {
            return ColorValue {
                space,
                c: self.c,
                a,
                missing: self.missing,
                alpha_missing: self.alpha_missing,
            };
        }
        let xyz = self.to_xyz_d65();
        let c = coords_from_xyz_d65(space, xyz);
        let mut missing = [false; 3];
        if matches!(space, ColorSpace::Hsl) && (c[1] <= 1e-9 || c[2] <= 1e-9 || c[2] >= 1.0 - 1e-9) {
            missing[0] = true;
        } else if matches!(space, ColorSpace::Hwb) && c[1] + c[2] >= 1.0 - 1e-9 {
            missing[0] = true;
        } else if matches!(space, ColorSpace::Lch | ColorSpace::Oklch) && c[1] <= 1e-7 {
            missing[2] = true;
        }
        ColorValue { space, c, a, missing, alpha_missing: self.alpha_missing }
    }

    /// `contrast-color()` for a parsed colour: uses CIE Y (the Y of XYZ D65)
    /// before 8-bit quantisation, so exact threshold cases stay exact.
    pub fn contrast_color(self) -> Color {
        let luminance = self.to_xyz_d65()[1].clamp(0.0, 1.0);
        if luminance > 0.179 {
            Color::BLACK
        } else {
            Color::WHITE
        }
    }

    /// Clips to the sRGB gamut (the display gamut of the rasteriser).
    pub fn to_color(self) -> Color {
        if matches!(self.space, ColorSpace::Srgb | ColorSpace::Hsl | ColorSpace::Hwb) {
            let rgb = match self.space {
                ColorSpace::Srgb => self.c,
                ColorSpace::Hsl => hsl_to_rgb_f64(self.c),
                _ => hwb_to_rgb_f64(self.c),
            };
            return Color {
                r: (rgb[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                g: (rgb[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                b: (rgb[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                a: (self.a.clamp(0.0, 1.0) * 255.0).round() as u8,
            };
        }
        let xyz = self.to_xyz_d65();
        let linear = mul3(XYZ_TO_LINEAR_SRGB, xyz);
        let mut rgb = [0u8; 3];
        for (i, v) in linear.iter().enumerate() {
            rgb[i] = (linear_to_srgb(*v).clamp(0.0, 1.0) * 255.0).round() as u8;
        }
        Color {
            r: rgb[0],
            g: rgb[1],
            b: rgb[2],
            a: (self.a.clamp(0.0, 1.0) * 255.0).round() as u8,
        }
    }

    /// CSS Color 4 interpolation: convert both to `space`, handle missing
    /// components, premultiply non-hue channels by alpha, and interpolate
    /// hue with `hue`.
    pub fn interpolate(self, other: ColorValue, t: f64, space: ColorSpace, hue: HueInterpolation) -> ColorValue {
        let t = t.clamp(0.0, 1.0);
        let mut a = self.converted(space);
        let mut b = other.converted(space);
        let mut missing = [false; 3];
        let hue_idx = space.hue_index();
        for i in 0..3 {
            if Some(i) == hue_idx {
                match (a.missing[i], b.missing[i]) {
                    (true, true) => {
                        missing[i] = true;
                        a.c[i] = 0.0;
                        b.c[i] = 0.0;
                    }
                    (true, false) => a.c[i] = b.c[i],
                    (false, true) => b.c[i] = a.c[i],
                    (false, false) => {}
                }
            } else {
                match (a.missing[i], b.missing[i]) {
                    (true, true) => {
                        missing[i] = true;
                        a.c[i] = 0.0;
                        b.c[i] = 0.0;
                    }
                    (true, false) => a.c[i] = b.c[i],
                    (false, true) => b.c[i] = a.c[i],
                    (false, false) => {}
                }
            }
        }
        let mut aa = a.a.clamp(0.0, 1.0);
        let mut ba = b.a.clamp(0.0, 1.0);
        let (ao, alpha_missing) = match (a.alpha_missing, b.alpha_missing) {
            (true, true) => (0.0, true),
            (true, false) => {
                aa = ba;
                (ba, false)
            }
            (false, true) => {
                ba = aa;
                (aa, false)
            }
            (false, false) => (aa * (1.0 - t) + ba * t, false),
        };
        let mut out = [0.0; 3];
        for i in 0..3 {
            if Some(i) == hue_idx {
                out[i] = if missing[i] {
                    0.0
                } else {
                    hue.interpolate(a.c[i], b.c[i], t)
                };
            } else {
                let p = a.c[i] * aa * (1.0 - t) + b.c[i] * ba * t;
                out[i] = if ao > 1e-12 { p / ao } else { 0.0 };
            }
        }
        ColorValue {
            space,
            c: out,
            a: ao.clamp(0.0, 1.0),
            missing,
            alpha_missing,
        }
    }

    fn to_xyz_d65(self) -> [f64; 3] {
        match self.space {
            ColorSpace::Srgb => mul3(LINEAR_SRGB_TO_XYZ, self.c.map(srgb_to_linear)),
            ColorSpace::SrgbLinear => mul3(LINEAR_SRGB_TO_XYZ, self.c),
            ColorSpace::DisplayP3 => mul3(P3_TO_XYZ_D65, self.c.map(srgb_to_linear)),
            ColorSpace::A98Rgb => mul3(A98_TO_XYZ_D65, self.c.map(a98_to_linear)),
            ColorSpace::ProphotoRgb => {
                let xyz50 = mul3(PROPHOTO_TO_XYZ_D50, self.c.map(prophoto_to_linear));
                mul3(D50_TO_D65, xyz50)
            }
            ColorSpace::Rec2020 => mul3(REC2020_TO_XYZ_D65, self.c.map(rec2020_to_linear)),
            ColorSpace::XyzD65 => self.c,
            ColorSpace::XyzD50 => mul3(D50_TO_D65, self.c),
            ColorSpace::Lab => mul3(D50_TO_D65, lab_to_xyz_d50(self.c)),
            ColorSpace::Lch => mul3(D50_TO_D65, lab_to_xyz_d50(lch_to_lab(self.c))),
            ColorSpace::Oklab => mul3(LINEAR_SRGB_TO_XYZ, oklab_to_linear_srgb(self.c)),
            ColorSpace::Oklch => mul3(LINEAR_SRGB_TO_XYZ, oklab_to_linear_srgb(oklch_to_oklab(self.c))),
            ColorSpace::Hsl => mul3(LINEAR_SRGB_TO_XYZ, hsl_to_rgb_f64(self.c).map(srgb_to_linear)),
            ColorSpace::Hwb => mul3(LINEAR_SRGB_TO_XYZ, hwb_to_rgb_f64(self.c).map(srgb_to_linear)),
        }
    }
}

fn parse_color_with(input: &str, current: Option<Color>, profiles: &ColorProfiles) -> Option<Color> {
    parse_color_value_with(input, current, profiles).map(|c| c.to_color())
}

fn parse_color_value_with(
    input: &str,
    current: Option<Color>,
    profiles: &ColorProfiles,
) -> Option<ColorValue> {
    let s = input.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    parse_float_color(&s, current, profiles)
}

fn coords_from_xyz_d65(space: ColorSpace, xyz: [f64; 3]) -> [f64; 3] {
    match space {
        ColorSpace::Srgb => mul3(XYZ_TO_LINEAR_SRGB, xyz).map(linear_to_srgb),
        ColorSpace::SrgbLinear => mul3(XYZ_TO_LINEAR_SRGB, xyz),
        ColorSpace::DisplayP3 => mul3(XYZ_TO_P3, xyz).map(linear_to_srgb),
        ColorSpace::A98Rgb => mul3(XYZ_TO_A98, xyz).map(linear_to_a98),
        ColorSpace::ProphotoRgb => {
            let xyz50 = mul3(D65_TO_D50, xyz);
            mul3(XYZ_TO_PROPHOTO_D50, xyz50).map(linear_to_prophoto)
        }
        ColorSpace::Rec2020 => mul3(XYZ_TO_REC2020, xyz).map(linear_to_rec2020),
        ColorSpace::XyzD65 => xyz,
        ColorSpace::XyzD50 => mul3(D65_TO_D50, xyz),
        ColorSpace::Lab => xyz_to_lab_d50(mul3(D65_TO_D50, xyz)),
        ColorSpace::Lch => lab_to_lch(xyz_to_lab_d50(mul3(D65_TO_D50, xyz))),
        ColorSpace::Oklab => linear_srgb_to_oklab(mul3(XYZ_TO_LINEAR_SRGB, xyz)),
        ColorSpace::Oklch => oklab_to_oklch(linear_srgb_to_oklab(mul3(XYZ_TO_LINEAR_SRGB, xyz))),
        ColorSpace::Hsl => {
            let rgb = mul3(XYZ_TO_LINEAR_SRGB, xyz).map(|v| linear_to_srgb(v).clamp(0.0, 1.0));
            rgb_to_hsl(rgb)
        }
        ColorSpace::Hwb => {
            let rgb = mul3(XYZ_TO_LINEAR_SRGB, xyz).map(|v| linear_to_srgb(v).clamp(0.0, 1.0));
            rgb_to_hwb(rgb)
        }
    }
}

fn parse_hex(hex: &str) -> Option<ColorValue> {
    let digits: Vec<u8> = hex
        .bytes()
        .map(|b| (b as char).to_digit(16).map(|d| d as u8))
        .collect::<Option<Vec<u8>>>()?;
    let d = &digits;
    let (r, g, b, a) = match d.len() {
        3 => (d[0] * 17, d[1] * 17, d[2] * 17, 255),
        4 => (d[0] * 17, d[1] * 17, d[2] * 17, d[3] * 17),
        6 => (d[0] * 16 + d[1], d[2] * 16 + d[3], d[4] * 16 + d[5], 255),
        8 => (d[0] * 16 + d[1], d[2] * 16 + d[3], d[4] * 16 + d[5], d[6] * 16 + d[7]),
        _ => return None,
    };
    Some(ColorValue::from_color(Color::rgba(r, g, b, a)))
}

fn parse_float_color(s: &str, current: Option<Color>, profiles: &ColorProfiles) -> Option<ColorValue> {
    if let Some(hex) = s.strip_prefix('#') {
        return parse_hex(hex);
    }
    if s == "currentcolor" {
        return current.map(ColorValue::from_color);
    }
    if let Some((name, args)) = split_function(s) {
        let args = args.trim();
        if is_color_function(name)
            && args.starts_with("from")
            && args[4..].starts_with(char::is_whitespace)
        {
            return parse_relative_color(name, args, current, profiles);
        }
        return match name {
            "color-mix" => parse_color_mix(args, current, profiles),
            "lab" | "lch" | "oklab" | "oklch" | "color" => {
                parse_modern_function(name, args, profiles)
            }
            "contrast-color" => {
                if args.is_empty() {
                    return None;
                }
                let color = parse_float_color(args, current, profiles)?;
                Some(ColorValue::from_color(color.contrast_color()))
            }
            "device-cmyk" => parse_device_cmyk(args, profiles),
            "rgb" | "rgba" | "hsl" | "hsla" | "hwb" => parse_legacy_float(name, args),
            _ => None,
        };
    }
    named_color(s).map(ColorValue::from_color)
}

fn is_color_function(name: &str) -> bool {
    matches!(
        name,
        "rgb" | "rgba" | "hsl" | "hsla" | "hwb" | "lab" | "lch" | "oklab" | "oklch" | "color"
    )
}

fn parse_legacy_float(name: &str, args: &str) -> Option<ColorValue> {
    let (main, alpha_text) = split_slash(args)?;
    let tokens: Vec<&str> = if main.contains(',') {
        if name == "hwb" {
            return None;
        }
        main.split(',').map(|t| t.trim()).collect()
    } else {
        split_components(main)
    };
    if tokens.iter().any(|t| t.is_empty()) {
        return None;
    }
    let (a, mut alpha_missing) = match alpha_text {
        Some(t) => parse_alpha_token(t)?,
        None => (1.0, false),
    };
    let (channels, alpha) = if alpha_text.is_none() && tokens.len() == 4 {
        let (a, m) = parse_alpha_token(tokens[3])?;
        alpha_missing = m;
        (&tokens[..3], a)
    } else {
        (&tokens[..], a)
    };
    if channels.len() != 3 {
        return None;
    }
    let empty: [(&str, f64); 0] = [];
    let mut missing = [false; 3];
    match name {
        "rgb" | "rgba" => {
            let mut out = [0.0; 3];
            for i in 0..3 {
                let (v, m) = parse_channel_token(channels[i], &empty, 255.0, false)?;
                missing[i] = m;
                out[i] = v.clamp(0.0, 255.0) / 255.0;
            }
            Some(ColorValue { space: ColorSpace::Srgb, c: out, a: alpha.clamp(0.0, 1.0), missing, alpha_missing })
        }
        "hsl" | "hsla" => {
            let (h, mh) = parse_channel_token(channels[0], &empty, 360.0, true)?;
            let (s, ms) = parse_channel_token(channels[1], &empty, 100.0, false)?;
            let (l, ml) = parse_channel_token(channels[2], &empty, 100.0, false)?;
            missing = [mh, ms, ml];
            Some(ColorValue {
                space: ColorSpace::Hsl,
                c: [h, s.clamp(0.0, 100.0) / 100.0, l.clamp(0.0, 100.0) / 100.0],
                a: alpha.clamp(0.0, 1.0),
                missing,
                alpha_missing,
            })
        }
        "hwb" => {
            let (h, mh) = parse_channel_token(channels[0], &empty, 360.0, true)?;
            let (w, mw) = parse_channel_token(channels[1], &empty, 100.0, false)?;
            let (b, mb) = parse_channel_token(channels[2], &empty, 100.0, false)?;
            missing = [mh, mw, mb];
            Some(ColorValue {
                space: ColorSpace::Hwb,
                c: [h, w.clamp(0.0, 100.0) / 100.0, b.clamp(0.0, 100.0) / 100.0],
                a: alpha.clamp(0.0, 1.0),
                missing,
                alpha_missing,
            })
        }
        _ => None,
    }
}

fn parse_modern_function(
    name: &str,
    args: &str,
    profiles: &ColorProfiles,
) -> Option<ColorValue> {
    let (main, alpha_text) = split_slash(args)?;
    let (a, alpha_missing) = match alpha_text {
        Some(t) => parse_alpha_token(t)?,
        None => (1.0, false),
    };
    let tokens = split_components(main);
    let empty: [(&str, f64); 0] = [];
    let mut missing = [false; 3];
    match name {
        "lab" | "lch" | "oklab" | "oklch" => {
            if tokens.len() != 3 {
                return None;
            }
            let (l, ml) = parse_channel_token(tokens[0], &empty, if matches!(name, "oklab" | "oklch") { 1.0 } else { 100.0 }, false)?;
            let second_pct = match name {
                "lab" => 125.0,
                "lch" => 150.0,
                "oklab" | "oklch" => 0.4,
                _ => 0.4,
            };
            let (second, m2) = parse_channel_token(tokens[1], &empty, second_pct, false)?;
            let (third, m3) = if matches!(name, "lch" | "oklch") {
                parse_channel_token(tokens[2], &empty, 360.0, true)?
            } else {
                parse_channel_token(tokens[2], &empty, second_pct, false)?
            };
            missing = [ml, m2, m3];
            let (space, c) = match name {
                "oklab" => (ColorSpace::Oklab, [l.clamp(0.0, 1.0), second, third]),
                "oklch" => (ColorSpace::Oklch, [l.clamp(0.0, 1.0), second.max(0.0), third]),
                "lab" => (ColorSpace::Lab, [l.clamp(0.0, 100.0), second, third]),
                _ => (ColorSpace::Lch, [l.clamp(0.0, 100.0), second.max(0.0), third]),
            };
            Some(ColorValue { space, c, a: a.clamp(0.0, 1.0), missing, alpha_missing })
        }
        "color" => {
            match tokens.len() {
                4 => {
                    let space = profiles
                        .resolve(tokens[0])
                        .map(BuiltinProfile::color_space)
                        .or_else(|| ColorSpace::from_color_function_name(tokens[0]))?;
                    let mut c = [0.0; 3];
                    for i in 0..3 {
                        let (v, m) = parse_channel_token(tokens[i + 1], &empty, 1.0, false)?;
                        c[i] = v;
                        missing[i] = m;
                    }
                    Some(ColorValue { space, c, a: a.clamp(0.0, 1.0), missing, alpha_missing })
                }
                5 => {
                    // `color(--profile c m y k)`: four CMYK components through
                    // the named profile.
                    let profile = profiles.resolve(tokens[0])?;
                    let mut coords = [0.0; 4];
                    for i in 0..4 {
                        let (v, m) = parse_channel_token(tokens[i + 1], &empty, 1.0, false)?;
                        missing[i.min(2)] = missing[i.min(2)] || m;
                        coords[i] = v.clamp(0.0, 1.0);
                    }
                    let rgb = cmyk_to_rgb(coords);
                    Some(ColorValue {
                        space: profile.color_space(),
                        c: rgb,
                        a: a.clamp(0.0, 1.0),
                        missing,
                        alpha_missing,
                    })
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn parse_relative_color(
    name: &str,
    args: &str,
    current: Option<Color>,
    profiles: &ColorProfiles,
) -> Option<ColorValue> {
    let (main, alpha_text) = split_slash(args)?;
    let tokens = split_components(main);
    if tokens.len() < 5 || tokens[0] != "from" {
        return None;
    }
    let origin = parse_float_color(tokens[1], current, profiles)?;
    let origin_a = origin.a.clamp(0.0, 1.0);
    if name == "color" {
        if tokens.len() != 6 {
            return None;
        }
        let space = profiles
            .resolve(tokens[2])
            .map(BuiltinProfile::color_space)
            .or_else(|| ColorSpace::from_color_function_name(tokens[2]))?;
        let src = origin.converted(space);
        let names = if matches!(space, ColorSpace::XyzD65 | ColorSpace::XyzD50) {
            ["x", "y", "z"]
        } else {
            ["r", "g", "b"]
        };
        let kws = [
            (names[0], src.c[0]),
            (names[1], src.c[1]),
            (names[2], src.c[2]),
            ("alpha", origin_a),
        ];
        let (vals, missing, a, alpha_missing) = eval_relative_channels(&tokens[3..6], &kws, &src.missing, [1.0; 3], [false; 3], alpha_text, origin_a, origin.alpha_missing)?;
        return Some(ColorValue { space, c: vals, a, missing, alpha_missing });
    }
    if tokens.len() != 5 {
        return None;
    }
    let ch = &tokens[2..5];
    match name {
        "rgb" | "rgba" => {
            let src = origin.converted(ColorSpace::Srgb);
            let kws = [
                ("r", src.c[0] * 255.0),
                ("g", src.c[1] * 255.0),
                ("b", src.c[2] * 255.0),
                ("alpha", origin_a),
            ];
            let (mut vals, missing, a, alpha_missing) = eval_relative_channels(ch, &kws, &src.missing, [255.0; 3], [false; 3], alpha_text, origin_a, origin.alpha_missing)?;
            for v in &mut vals {
                *v = v.clamp(0.0, 255.0) / 255.0;
            }
            Some(ColorValue { space: ColorSpace::Srgb, c: vals, a, missing, alpha_missing })
        }
        "hsl" | "hsla" => {
            let src = origin.converted(ColorSpace::Hsl);
            let kws = [
                ("h", src.c[0]),
                ("s", src.c[1] * 100.0),
                ("l", src.c[2] * 100.0),
                ("alpha", origin_a),
            ];
            let (mut vals, missing, a, alpha_missing) = eval_relative_channels(ch, &kws, &src.missing, [360.0, 100.0, 100.0], [true, false, false], alpha_text, origin_a, origin.alpha_missing)?;
            vals[1] = vals[1].clamp(0.0, 100.0) / 100.0;
            vals[2] = vals[2].clamp(0.0, 100.0) / 100.0;
            Some(ColorValue { space: ColorSpace::Hsl, c: vals, a, missing, alpha_missing })
        }
        "hwb" => {
            let src = origin.converted(ColorSpace::Hwb);
            let kws = [
                ("h", src.c[0]),
                ("w", src.c[1] * 100.0),
                ("b", src.c[2] * 100.0),
                ("alpha", origin_a),
            ];
            let (mut vals, missing, a, alpha_missing) = eval_relative_channels(ch, &kws, &src.missing, [360.0, 100.0, 100.0], [true, false, false], alpha_text, origin_a, origin.alpha_missing)?;
            vals[1] = vals[1].clamp(0.0, 100.0) / 100.0;
            vals[2] = vals[2].clamp(0.0, 100.0) / 100.0;
            Some(ColorValue { space: ColorSpace::Hwb, c: vals, a, missing, alpha_missing })
        }
        "lab" => {
            let src = origin.converted(ColorSpace::Lab);
            let kws = [("l", src.c[0]), ("a", src.c[1]), ("b", src.c[2]), ("alpha", origin_a)];
            let (mut vals, missing, a, alpha_missing) = eval_relative_channels(ch, &kws, &src.missing, [100.0, 125.0, 125.0], [false; 3], alpha_text, origin_a, origin.alpha_missing)?;
            vals[0] = vals[0].clamp(0.0, 100.0);
            Some(ColorValue { space: ColorSpace::Lab, c: vals, a, missing, alpha_missing })
        }
        "lch" => {
            let src = origin.converted(ColorSpace::Lch);
            let kws = [("l", src.c[0]), ("c", src.c[1]), ("h", src.c[2]), ("alpha", origin_a)];
            let (mut vals, missing, a, alpha_missing) = eval_relative_channels(ch, &kws, &src.missing, [100.0, 150.0, 360.0], [false, false, true], alpha_text, origin_a, origin.alpha_missing)?;
            vals[0] = vals[0].clamp(0.0, 100.0);
            vals[1] = vals[1].max(0.0);
            Some(ColorValue { space: ColorSpace::Lch, c: vals, a, missing, alpha_missing })
        }
        "oklab" => {
            let src = origin.converted(ColorSpace::Oklab);
            let kws = [("l", src.c[0]), ("a", src.c[1]), ("b", src.c[2]), ("alpha", origin_a)];
            let (mut vals, missing, a, alpha_missing) = eval_relative_channels(ch, &kws, &src.missing, [1.0, 0.4, 0.4], [false; 3], alpha_text, origin_a, origin.alpha_missing)?;
            vals[0] = vals[0].clamp(0.0, 1.0);
            Some(ColorValue { space: ColorSpace::Oklab, c: vals, a, missing, alpha_missing })
        }
        "oklch" => {
            let src = origin.converted(ColorSpace::Oklch);
            let kws = [("l", src.c[0]), ("c", src.c[1]), ("h", src.c[2]), ("alpha", origin_a)];
            let (mut vals, missing, a, alpha_missing) = eval_relative_channels(ch, &kws, &src.missing, [1.0, 0.4, 360.0], [false, false, true], alpha_text, origin_a, origin.alpha_missing)?;
            vals[0] = vals[0].clamp(0.0, 1.0);
            vals[1] = vals[1].max(0.0);
            Some(ColorValue { space: ColorSpace::Oklch, c: vals, a, missing, alpha_missing })
        }
        _ => None,
    }
}

fn eval_relative_channels(
    ch: &[&str],
    kws: &[(&str, f64)],
    src_missing: &[bool; 3],
    pct: [f64; 3],
    angle_ok: [bool; 3],
    alpha_text: Option<&str>,
    origin_a: f64,
    origin_alpha_missing: bool,
) -> Option<([f64; 3], [bool; 3], f64, bool)> {
    let mut vals = [0.0; 3];
    let mut missing = [false; 3];
    for i in 0..3 {
        let t = ch[i].trim();
        if t == "none" {
            missing[i] = true;
            continue;
        }
        // A bare channel keyword of a missing origin channel stays missing.
        if let Some(k) = kws[..3].iter().position(|(n, _)| *n == t) {
            if src_missing[k] {
                missing[i] = true;
                continue;
            }
        }
        vals[i] = eval_math_expr(t, kws, pct[i], angle_ok[i])?;
    }
    let (a, alpha_missing) = match alpha_text {
        Some(t) if t.trim() == "none" => (0.0, true),
        Some(t) => {
            let mut all_kws = kws.to_vec();
            // eval_math_expr accepts a slice; alpha and channel keywords are
            // already available from the origin colour.
            let _ = &mut all_kws;
            (eval_math_expr(t.trim(), kws, 1.0, false)?, false)
        }
        None => (origin_a, origin_alpha_missing),
    };
    if !a.is_finite() || vals.iter().any(|v| !v.is_finite()) {
        return None;
    }
    Some((vals, missing, a.clamp(0.0, 1.0), alpha_missing))
}

fn parse_alpha_token(t: &str) -> Option<(f64, bool)> {
    let t = t.trim();
    if t == "none" {
        return Some((0.0, true));
    }
    let empty: [(&str, f64); 0] = [];
    Some((eval_math_expr(t, &empty, 1.0, false)?, false))
}

fn parse_channel_token(t: &str, kws: &[(&str, f64)], pct_full: f64, angle_ok: bool) -> Option<(f64, bool)> {
    let t = t.trim();
    if t == "none" {
        return Some((0.0, true));
    }
    Some((eval_math_expr(t, kws, pct_full, angle_ok)?, false))
}

fn parse_color_mix(args: &str, current: Option<Color>, profiles: &ColorProfiles) -> Option<ColorValue> {
    let parts = split_top_level_commas(args);
    if parts.len() != 3 {
        return None;
    }
    let method = split_components(parts[0]);
    if method.len() < 2 || method.len() > 4 || method[0] != "in" {
        return None;
    }
    let space = ColorSpace::from_name(method[1])?;
    let hue_mode = match method.len() {
        2 => HueInterpolation::Shorter,
        4 if method[3] == "hue" => HueInterpolation::from_name(method[2])?,
        _ => return None,
    };
    if method.len() == 4 && space.hue_index().is_none() {
        return None;
    }
    if method.len() == 2 && false {
        return None;
    }
    let (c1, p1) = parse_mix_arg(parts[1], current, profiles)?;
    let (c2, p2) = parse_mix_arg(parts[2], current, profiles)?;
    let (p1, p2) = match (p1, p2) {
        (None, None) => (50.0, 50.0),
        (None, Some(p2)) => (100.0 - p2, p2),
        (Some(p1), None) => (p1, 100.0 - p1),
        (Some(p1), Some(p2)) => (p1, p2),
    };
    let sum = p1 + p2;
    if sum <= 0.0 {
        return Some(ColorValue {
            space,
            c: [0.0; 3],
            a: 0.0,
            missing: [false; 3],
        alpha_missing: false, });
    }
    let n1 = p1 / sum;
    let n2 = p2 / sum;
    let alpha_scale = if sum < 100.0 { sum / 100.0 } else { 1.0 };
    let out = c1.interpolate(c2, n2, space, hue_mode);
    let _ = n1;
    Some(ColorValue {
        space,
        c: out.c,
        a: (out.a * alpha_scale).clamp(0.0, 1.0),
        missing: out.missing,
        alpha_missing: out.alpha_missing,
    })
}

fn parse_mix_arg(
    text: &str,
    current: Option<Color>,
    profiles: &ColorProfiles,
) -> Option<(ColorValue, Option<f64>)> {
    let tokens = split_components(text);
    match tokens.len() {
        1 => Some((parse_float_color(tokens[0], current, profiles)?, None)),
        2 => {
            let (color_token, pct_token) = if tokens[1].ends_with('%') {
                (tokens[0], Some(tokens[1]))
            } else if tokens[0].ends_with('%') {
                (tokens[1], Some(tokens[0]))
            } else {
                return None;
            };
            let pct = parse_pct_only(pct_token?)?;
            if !pct.is_finite() {
                return None;
            }
            Some((parse_float_color(color_token, current, profiles)?, Some(pct.clamp(0.0, 100.0))))
        }
        _ => None,
    }
}

/// The documented naive CMYK -> sRGB fallback, also used when a CMYK value
/// names a built-in profile: components are clamped to 0..1 and
/// `R=(1-C)(1-K)`, `G=(1-M)(1-K)`, `B=(1-Y)(1-K)` in encoded sRGB.
fn cmyk_to_rgb(cmyk: [f64; 4]) -> [f64; 3] {
    let [c, m, y, k] = cmyk.map(|v| v.clamp(0.0, 1.0));
    let k = 1.0 - k;
    [(1.0 - c) * k, (1.0 - m) * k, (1.0 - y) * k]
}

fn parse_device_cmyk(args: &str, profiles: &ColorProfiles) -> Option<ColorValue> {
    let (main, alpha_text) = split_slash(args)?;
    let (a, alpha_missing) = match alpha_text {
        Some(t) => parse_alpha_token(t)?,
        None => (1.0, false),
    };
    let tokens = split_components(main);
    if tokens.len() != 4 {
        return None;
    }
    let empty: [(&str, f64); 0] = [];
    let mut coords = [0.0; 4];
    for (i, token) in tokens.iter().enumerate() {
        let (v, _) = parse_channel_token(token, &empty, 1.0, false)?;
        coords[i] = v.clamp(0.0, 1.0);
    }
    let profile = profiles.resolve("--device-cmyk");
    let space = profile.map(BuiltinProfile::color_space).unwrap_or(ColorSpace::Srgb);
    Some(ColorValue {
        space,
        c: cmyk_to_rgb(coords),
        a: a.clamp(0.0, 1.0),
        missing: [false; 3],
        alpha_missing,
    })
}

fn parse_pct_only(t: &str) -> Option<f64> {
    t.trim().trim_end_matches('%').trim().parse::<f64>().ok()
}

// ---- Relative-channel math expressions -----------------------------------

#[derive(Debug, Clone, PartialEq)]
enum ExprTok {
    Num(f64, Option<String>),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    LParen,
    RParen,
    Comma,
}

fn tokenize_expr(s: &str) -> Option<Vec<ExprTok>> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match b {
            b'+' => {
                out.push(ExprTok::Plus);
                i += 1;
            }
            b'-' => {
                out.push(ExprTok::Minus);
                i += 1;
            }
            b'*' => {
                out.push(ExprTok::Star);
                i += 1;
            }
            b'/' => {
                out.push(ExprTok::Slash);
                i += 1;
            }
            b'(' => {
                out.push(ExprTok::LParen);
                i += 1;
            }
            b')' => {
                out.push(ExprTok::RParen);
                i += 1;
            }
            b',' => {
                out.push(ExprTok::Comma);
                i += 1;
            }
            b'0'..=b'9' | b'.' => {
                let start = i;
                let mut seen_dot = false;
                while i < bytes.len() {
                    let c = bytes[i];
                    if c.is_ascii_digit() {
                        i += 1;
                    } else if c == b'.' && !seen_dot {
                        seen_dot = true;
                        i += 1;
                    } else {
                        break;
                    }
                }
                if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
                    let save = i;
                    i += 1;
                    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
                        i += 1;
                    }
                    let exp_start = i;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    if i == exp_start {
                        i = save;
                    }
                }
                let num: f64 = s[start..i].parse().ok()?;
                let unit_start = i;
                if i < bytes.len() && bytes[i] == b'%' {
                    i += 1;
                } else {
                    while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                        i += 1;
                    }
                }
                let unit = if i > unit_start {
                    Some(s[unit_start..i].to_ascii_lowercase())
                } else {
                    None
                };
                out.push(ExprTok::Num(num, unit));
            }
            b'a'..=b'z' | b'A'..=b'Z' => {
                let start = i;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
                    i += 1;
                }
                out.push(ExprTok::Ident(s[start..i].to_ascii_lowercase()));
            }
            _ => return None,
        }
    }
    Some(out)
}

fn angle_to_deg(v: f64, unit: &str) -> Option<f64> {
    Some(match unit {
        "deg" => v,
        "grad" => v * 0.9,
        "turn" => v * 360.0,
        "rad" => v * 180.0 / std::f64::consts::PI,
        _ => return None,
    })
}

fn eval_math_expr(text: &str, kws: &[(&str, f64)], pct_full: f64, angle_ok: bool) -> Option<f64> {
    let toks = tokenize_expr(text)?;
    if toks.is_empty() {
        return None;
    }
    let mut p = ExprParser {
        toks: &toks,
        pos: 0,
        kws,
        pct_full,
        angle_ok,
    };
    let v = p.expr()?;
    if p.pos != p.toks.len() || !v.is_finite() {
        return None;
    }
    Some(v)
}

struct ExprParser<'a> {
    toks: &'a [ExprTok],
    pos: usize,
    kws: &'a [(&'a str, f64)],
    pct_full: f64,
    angle_ok: bool,
}

impl ExprParser<'_> {
    fn peek(&self) -> Option<&ExprTok> {
        self.toks.get(self.pos)
    }
    fn next(&mut self) -> Option<ExprTok> {
        let t = self.toks.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }
    fn expr(&mut self) -> Option<f64> {
        let mut v = self.term()?;
        loop {
            match self.peek() {
                Some(ExprTok::Plus) => {
                    self.pos += 1;
                    v += self.term()?;
                }
                Some(ExprTok::Minus) => {
                    self.pos += 1;
                    v -= self.term()?;
                }
                _ => break,
            }
        }
        Some(v)
    }
    fn term(&mut self) -> Option<f64> {
        let mut v = self.unary()?;
        loop {
            match self.peek() {
                Some(ExprTok::Star) => {
                    self.pos += 1;
                    v *= self.unary()?;
                }
                Some(ExprTok::Slash) => {
                    self.pos += 1;
                    let d = self.unary()?;
                    if d == 0.0 {
                        return None;
                    }
                    v /= d;
                }
                _ => break,
            }
        }
        Some(v)
    }
    fn unary(&mut self) -> Option<f64> {
        match self.peek() {
            Some(ExprTok::Plus) => {
                self.pos += 1;
                self.unary()
            }
            Some(ExprTok::Minus) => {
                self.pos += 1;
                Some(-self.unary()?)
            }
            _ => self.primary(),
        }
    }
    fn primary(&mut self) -> Option<f64> {
        match self.next()? {
            ExprTok::Num(v, unit) => match unit {
                None => Some(v),
                Some(u) if u == "%" => Some(v / 100.0 * self.pct_full),
                Some(u) if self.angle_ok => angle_to_deg(v, &u),
                Some(_) => None,
            },
            ExprTok::LParen => {
                let v = self.expr()?;
                self.expect_rparen()?;
                Some(v)
            }
            ExprTok::Ident(name) => match name.as_str() {
                "calc" => {
                    self.expect_lparen()?;
                    let v = self.expr()?;
                    if matches!(self.peek(), Some(ExprTok::Comma)) {
                        return None;
                    }
                    self.expect_rparen()?;
                    Some(v)
                }
                "min" | "max" => {
                    self.expect_lparen()?;
                    let mut vals = vec![self.expr()?];
                    while matches!(self.peek(), Some(ExprTok::Comma)) {
                        self.pos += 1;
                        vals.push(self.expr()?);
                    }
                    self.expect_rparen()?;
                    Some(if name == "min" {
                        vals.into_iter().fold(f64::INFINITY, f64::min)
                    } else {
                        vals.into_iter().fold(f64::NEG_INFINITY, f64::max)
                    })
                }
                "clamp" => {
                    self.expect_lparen()?;
                    let lo = self.expr()?;
                    if !matches!(self.peek(), Some(ExprTok::Comma)) {
                        return None;
                    }
                    self.pos += 1;
                    let v = self.expr()?;
                    if !matches!(self.peek(), Some(ExprTok::Comma)) {
                        return None;
                    }
                    self.pos += 1;
                    let hi = self.expr()?;
                    self.expect_rparen()?;
                    Some(v.max(lo).min(hi))
                }
                "abs" => {
                    self.expect_lparen()?;
                    let v = self.expr()?;
                    self.expect_rparen()?;
                    Some(v.abs())
                }
                "pi" => Some(std::f64::consts::PI),
                "e" => Some(std::f64::consts::E),
                _ => self
                    .kws
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, v)| *v),
            },
            _ => None,
        }
    }
    fn expect_lparen(&mut self) -> Option<()> {
        if matches!(self.next()?, ExprTok::LParen) {
            Some(())
        } else {
            None
        }
    }
    fn expect_rparen(&mut self) -> Option<()> {
        if matches!(self.next()?, ExprTok::RParen) {
            Some(())
        } else {
            None
        }
    }
}

fn split_function(s: &str) -> Option<(&str, &str)> {
    let open = s.find('(')?;
    if !s.ends_with(')') {
        return None;
    }
    Some((s[..open].trim(), &s[open + 1..s.len() - 1]))
}

fn split_slash(args: &str) -> Option<(&str, Option<&str>)> {
    let bytes = args.as_bytes();
    let mut depth = 0i32;
    let mut slash = None;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth -= 1,
            b'/' if depth == 0 => {
                if slash.is_some() {
                    return None;
                }
                slash = Some(i);
            }
            _ => {}
        }
    }
    match slash {
        Some(i) => Some((&args[..i], Some(&args[i + 1..]))),
        None => Some((args, None)),
    }
}

fn split_components(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start: Option<usize> = None;
    for (i, c) in s.char_indices() {
        match c {
            '(' => {
                if start.is_none() {
                    start = Some(i);
                }
                depth += 1;
            }
            ')' => {
                depth -= 1;
            }
            c if c.is_whitespace() && depth == 0 => {
                if let Some(st) = start.take() {
                    out.push(&s[st..i]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(i);
                }
            }
        }
    }
    if let Some(st) = start {
        out.push(&s[st..]);
    }
    out
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0usize;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(s[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(s[start..].trim());
    out
}

// ---- Colour space conversion constants -----------------------------------

fn mul3(m: [[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    [
        m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
        m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
        m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
    ]
}

const LINEAR_SRGB_TO_XYZ: [[f64; 3]; 3] = [
    [0.41239079926595934, 0.357584339383878, 0.1804807884018343],
    [0.21263900587151027, 0.715168678767756, 0.07219231536073371],
    [0.01933081871559182, 0.11919477979462598, 0.9505321522496607],
];
const XYZ_TO_LINEAR_SRGB: [[f64; 3]; 3] = [
    [3.2409699419045226, -1.537383177570094, -0.4986107602930034],
    [-0.9692436362808796, 1.8759675015077202, 0.04155505740717559],
    [0.05563007969699366, -0.20397695888897652, 1.0569715142428786],
];
const P3_TO_XYZ_D65: [[f64; 3]; 3] = [
    [0.4865709486482162, 0.26566769316909306, 0.1982172852343625],
    [0.2289745640697488, 0.6917385218365064, 0.079286914093745],
    [0.0, 0.04511338185890264, 1.043944368900976],
];
const XYZ_TO_P3: [[f64; 3]; 3] = [
    [2.493496911941425, -0.9313836179191239, -0.40271078445071684],
    [-0.8294889695615747, 1.7626640603183463, 0.023624685841943577],
    [0.03584583024378447, -0.07617238926804182, 0.9568845240076872],
];
const A98_TO_XYZ_D65: [[f64; 3]; 3] = [
    [0.5766690429101305, 0.1855582379065463, 0.1882286462349947],
    [0.29734497525053605, 0.6273635662554661, 0.07529145849399788],
    [0.02703136138641234, 0.07068885253582723, 0.9913375368376388],
];
const XYZ_TO_A98: [[f64; 3]; 3] = [
    [2.0415879038107465, -0.5650069742788596, -0.3447313507783296],
    [-0.9692436362808795, 1.8759675015077202, 0.04155505740717559],
    [0.01344428063203114, -0.11836239223101837, 1.0151749943912054],
];
const PROPHOTO_TO_XYZ_D50: [[f64; 3]; 3] = [
    [0.7977604896723026, 0.1351858371757403, 0.0313493495815248],
    [0.2880711282292934, 0.7118432178101014, 0.00008565396060525903],
    [0.0, 0.0, 0.8251046025104602],
];
const XYZ_TO_PROPHOTO_D50: [[f64; 3]; 3] = [
    [1.345798973102828, -0.2555801000799754, -0.051106285067534],
    [-0.5446224939028346, 1.508232741313278, 0.0205360323914797],
    [0.0, 0.0, 1.2119675456389452],
];
const REC2020_TO_XYZ_D65: [[f64; 3]; 3] = [
    [0.636958048301291, 0.1446169035862084, 0.1688809751641721],
    [0.262700212011267, 0.677998071518871, 0.05930171646986195],
    [0.0, 0.02807269304908744, 1.060985057710791],
];
const XYZ_TO_REC2020: [[f64; 3]; 3] = [
    [1.7166511879712687, -0.3556707837763925, -0.25336628137366],
    [-0.666684351832489, 1.6164812366349388, 0.01576854581391114],
    [0.01763985744531079, -0.04277061325780852, 0.9421031212354739],
];
const D50_WHITE: [f64; 3] = [0.9642956764295677, 1.0, 0.8251046025104602];
const D50_TO_D65: [[f64; 3]; 3] = [
    [0.9554734527042182, -0.023098536874261423, 0.0632593086610217],
    [-0.028369706963208136, 1.0099954580058226, 0.021041398966943008],
    [0.012314001688319899, -0.020507696433477912, 1.3303659366080753],
];
const D65_TO_D50: [[f64; 3]; 3] = [
    [1.0479298208405488, 0.022946793341019088, -0.05019222954313557],
    [0.029627815688159344, 0.990434484573249, -0.01707382502938514],
    [-0.009243058152591178, 0.015055144896577895, 0.7518742899580008],
];

fn srgb_to_linear(c: f64) -> f64 {
    let sign = if c < 0.0 { -1.0 } else { 1.0 };
    let a = c.abs();
    sign * if a <= 0.04045 {
        a / 12.92
    } else {
        ((a + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f64) -> f64 {
    let sign = if c < 0.0 { -1.0 } else { 1.0 };
    let a = c.abs();
    sign * if a <= 0.0031308 {
        a * 12.92
    } else {
        1.055 * a.powf(1.0 / 2.4) - 0.055
    }
}

fn a98_to_linear(c: f64) -> f64 {
    let sign = if c < 0.0 { -1.0 } else { 1.0 };
    sign * c.abs().powf(563.0 / 256.0)
}

fn linear_to_a98(c: f64) -> f64 {
    let sign = if c < 0.0 { -1.0 } else { 1.0 };
    sign * c.abs().powf(256.0 / 563.0)
}

fn prophoto_to_linear(c: f64) -> f64 {
    let sign = if c < 0.0 { -1.0 } else { 1.0 };
    let a = c.abs();
    if a <= 16.0 / 512.0 {
        a / 16.0
    } else {
        sign * a.powf(1.8)
    }
}

fn linear_to_prophoto(c: f64) -> f64 {
    let sign = if c < 0.0 { -1.0 } else { 1.0 };
    let a = c.abs();
    if a >= 1.0 / 512.0 {
        sign * a.powf(1.0 / 1.8)
    } else {
        c * 16.0
    }
}

fn rec2020_to_linear(c: f64) -> f64 {
    const ALPHA: f64 = 1.09929682680944;
    const BETA: f64 = 0.018053968510807;
    let sign = if c < 0.0 { -1.0 } else { 1.0 };
    let a = c.abs();
    if a < BETA * 4.5 {
        c / 4.5
    } else {
        sign * ((a + ALPHA - 1.0) / ALPHA).powf(1.0 / 0.45)
    }
}

fn linear_to_rec2020(c: f64) -> f64 {
    const ALPHA: f64 = 1.09929682680944;
    const BETA: f64 = 0.018053968510807;
    let sign = if c < 0.0 { -1.0 } else { 1.0 };
    let a = c.abs();
    if a > BETA {
        sign * (ALPHA * a.powf(0.45) - (ALPHA - 1.0))
    } else {
        c * 4.5
    }
}

fn lab_to_xyz_d50(lab: [f64; 3]) -> [f64; 3] {
    let [l, a, b] = lab;
    let f1 = (l + 16.0) / 116.0;
    let f0 = a / 500.0 + f1;
    let f2 = f1 - b / 200.0;
    let kappa = 24389.0 / 27.0;
    let epsilon = 216.0 / 24389.0;
    let finv = |t: f64| {
        let t3 = t * t * t;
        if t3 > epsilon {
            t3
        } else {
            (116.0 * t - 16.0) / kappa
        }
    };
    [
        finv(f0) * D50_WHITE[0],
        if l > kappa * epsilon {
            let t = (l + 16.0) / 116.0;
            t * t * t
        } else {
            l / kappa
        },
        finv(f2) * D50_WHITE[2],
    ]
}

fn xyz_to_lab_d50(xyz: [f64; 3]) -> [f64; 3] {
    let epsilon = 216.0 / 24389.0;
    let kappa = 24389.0 / 27.0;
    let f = |t: f64| {
        if t > epsilon {
            t.cbrt()
        } else {
            (kappa * t + 16.0) / 116.0
        }
    };
    let fx = f(xyz[0] / D50_WHITE[0]);
    let fy = f(xyz[1] / D50_WHITE[1]);
    let fz = f(xyz[2] / D50_WHITE[2]);
    [116.0 * fy - 16.0, 500.0 * (fx - fy), 200.0 * (fy - fz)]
}

fn lch_to_lab(lch: [f64; 3]) -> [f64; 3] {
    let [l, c, h] = lch;
    let rad = h.to_radians();
    [l, c * rad.cos(), c * rad.sin()]
}

fn lab_to_lch(lab: [f64; 3]) -> [f64; 3] {
    let [l, a, b] = lab;
    let c = (a * a + b * b).sqrt();
    let h = b.atan2(a).to_degrees().rem_euclid(360.0);
    [l, c, h]
}

fn linear_srgb_to_oklab(linear: [f64; 3]) -> [f64; 3] {
    let [r, g, b] = linear;
    let l = 0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b;
    let m = 0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b;
    let s = 0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b;
    let l_ = l.cbrt();
    let m_ = m.cbrt();
    let s_ = s.cbrt();
    [
        0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_,
        1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_,
        0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_,
    ]
}

fn oklab_to_linear_srgb(oklab: [f64; 3]) -> [f64; 3] {
    let [l, a, b] = oklab;
    let l_ = l + 0.3963377774 * a + 0.2158037573 * b;
    let m_ = l - 0.1055613458 * a - 0.0638541728 * b;
    let s_ = l - 0.0894841775 * a - 1.2914855480 * b;
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    [
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s,
    ]
}

fn oklch_to_oklab(oklch: [f64; 3]) -> [f64; 3] {
    let [l, c, h] = oklch;
    let rad = h.to_radians();
    [l, c * rad.cos(), c * rad.sin()]
}

fn oklab_to_oklch(oklab: [f64; 3]) -> [f64; 3] {
    let [l, a, b] = oklab;
    let c = (a * a + b * b).sqrt();
    let h = b.atan2(a).to_degrees().rem_euclid(360.0);
    [l, c, h]
}

fn hsl_to_rgb_f64(hsl: [f64; 3]) -> [f64; 3] {
    let [h, s, l] = hsl;
    let h = h.rem_euclid(360.0) / 60.0;
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - (h.rem_euclid(2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match h.floor() as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [r + m, g + m, b + m]
}

fn rgb_to_hsl(rgb: [f64; 3]) -> [f64; 3] {
    let [r, g, b] = rgb;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let d = max - min;
    if d <= 1e-12 {
        return [0.0, 0.0, l];
    }
    let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
    let h = if max == r {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    [h.rem_euclid(360.0), s, l]
}

fn hwb_to_rgb_f64(hwb: [f64; 3]) -> [f64; 3] {
    let [h, mut w, mut b] = hwb;
    w = w.clamp(0.0, 1.0);
    b = b.clamp(0.0, 1.0);
    if w + b >= 1.0 {
        let gray = if w + b > 0.0 { w / (w + b) } else { 0.0 };
        return [gray, gray, gray];
    }
    let rgb = hsl_to_rgb_f64([h, 1.0, 0.5]);
    rgb.map(|v| v * (1.0 - w - b) + w)
}

fn rgb_to_hwb(rgb: [f64; 3]) -> [f64; 3] {
    let hsl = rgb_to_hsl(rgb);
    let max = rgb[0].max(rgb[1]).max(rgb[2]);
    let min = rgb[0].min(rgb[1]).min(rgb[2]);
    [hsl[0], min.clamp(0.0, 1.0), (1.0 - max).clamp(0.0, 1.0)]
}

fn named_color(s: &str) -> Option<Color> {
    let c = match s {
        "transparent" => Color::TRANSPARENT,
        "black" => Color::rgb(0, 0, 0),
        "white" => Color::rgb(255, 255, 255),
        "silver" => Color::rgb(192, 192, 192),
        "gray" | "grey" => Color::rgb(128, 128, 128),
        "maroon" => Color::rgb(128, 0, 0),
        "red" => Color::rgb(255, 0, 0),
        "purple" => Color::rgb(128, 0, 128),
        "fuchsia" | "magenta" => Color::rgb(255, 0, 255),
        "green" => Color::rgb(0, 128, 0),
        "lime" => Color::rgb(0, 255, 0),
        "olive" => Color::rgb(128, 128, 0),
        "yellow" => Color::rgb(255, 255, 0),
        "navy" => Color::rgb(0, 0, 128),
        "blue" => Color::rgb(0, 0, 255),
        "teal" => Color::rgb(0, 128, 128),
        "aqua" | "cyan" => Color::rgb(0, 255, 255),
        "orange" => Color::rgb(255, 165, 0),
        "aliceblue" => Color::rgb(240, 248, 255),
        "antiquewhite" => Color::rgb(250, 235, 215),
        "aquamarine" => Color::rgb(127, 255, 212),
        "azure" => Color::rgb(240, 255, 255),
        "beige" => Color::rgb(245, 245, 220),
        "bisque" => Color::rgb(255, 228, 196),
        "blanchedalmond" => Color::rgb(255, 235, 205),
        "blueviolet" => Color::rgb(138, 43, 226),
        "brown" => Color::rgb(165, 42, 42),
        "burlywood" => Color::rgb(222, 184, 135),
        "cadetblue" => Color::rgb(95, 158, 160),
        "chartreuse" => Color::rgb(127, 255, 0),
        "chocolate" => Color::rgb(210, 105, 30),
        "coral" => Color::rgb(255, 127, 80),
        "cornflowerblue" => Color::rgb(100, 149, 237),
        "cornsilk" => Color::rgb(255, 248, 220),
        "crimson" => Color::rgb(220, 20, 60),
        "darkblue" => Color::rgb(0, 0, 139),
        "darkcyan" => Color::rgb(0, 139, 139),
        "darkgoldenrod" => Color::rgb(184, 134, 11),
        "darkgray" | "darkgrey" => Color::rgb(169, 169, 169),
        "darkgreen" => Color::rgb(0, 100, 0),
        "darkkhaki" => Color::rgb(189, 183, 107),
        "darkmagenta" => Color::rgb(139, 0, 139),
        "darkolivegreen" => Color::rgb(85, 107, 47),
        "darkorange" => Color::rgb(255, 140, 0),
        "darkorchid" => Color::rgb(153, 50, 204),
        "darkred" => Color::rgb(139, 0, 0),
        "darksalmon" => Color::rgb(233, 150, 122),
        "darkseagreen" => Color::rgb(143, 188, 143),
        "darkslateblue" => Color::rgb(72, 61, 139),
        "darkslategray" | "darkslategrey" => Color::rgb(47, 79, 79),
        "darkturquoise" => Color::rgb(0, 206, 209),
        "darkviolet" => Color::rgb(148, 0, 211),
        "deeppink" => Color::rgb(255, 20, 147),
        "deepskyblue" => Color::rgb(0, 191, 255),
        "dimgray" | "dimgrey" => Color::rgb(105, 105, 105),
        "dodgerblue" => Color::rgb(30, 144, 255),
        "firebrick" => Color::rgb(178, 34, 34),
        "floralwhite" => Color::rgb(255, 250, 240),
        "forestgreen" => Color::rgb(34, 139, 34),
        "gainsboro" => Color::rgb(220, 220, 220),
        "ghostwhite" => Color::rgb(248, 248, 255),
        "gold" => Color::rgb(255, 215, 0),
        "goldenrod" => Color::rgb(218, 165, 32),
        "greenyellow" => Color::rgb(173, 255, 47),
        "honeydew" => Color::rgb(240, 255, 240),
        "hotpink" => Color::rgb(255, 105, 180),
        "indianred" => Color::rgb(205, 92, 92),
        "indigo" => Color::rgb(75, 0, 130),
        "ivory" => Color::rgb(255, 255, 240),
        "khaki" => Color::rgb(240, 230, 140),
        "lavender" => Color::rgb(230, 230, 250),
        "lavenderblush" => Color::rgb(255, 240, 245),
        "lawngreen" => Color::rgb(124, 252, 0),
        "lemonchiffon" => Color::rgb(255, 250, 205),
        "lightblue" => Color::rgb(173, 216, 230),
        "lightcoral" => Color::rgb(240, 128, 128),
        "lightcyan" => Color::rgb(224, 255, 255),
        "lightgoldenrodyellow" => Color::rgb(250, 250, 210),
        "lightgray" | "lightgrey" => Color::rgb(211, 211, 211),
        "lightgreen" => Color::rgb(144, 238, 144),
        "lightpink" => Color::rgb(255, 182, 193),
        "lightsalmon" => Color::rgb(255, 160, 122),
        "lightseagreen" => Color::rgb(32, 178, 170),
        "lightskyblue" => Color::rgb(135, 206, 250),
        "lightslategray" | "lightslategrey" => Color::rgb(119, 136, 153),
        "lightsteelblue" => Color::rgb(176, 196, 222),
        "lightyellow" => Color::rgb(255, 255, 224),
        "limegreen" => Color::rgb(50, 205, 50),
        "linen" => Color::rgb(250, 240, 230),
        "mediumaquamarine" => Color::rgb(102, 205, 170),
        "mediumblue" => Color::rgb(0, 0, 205),
        "mediumorchid" => Color::rgb(186, 85, 211),
        "mediumpurple" => Color::rgb(147, 112, 219),
        "mediumseagreen" => Color::rgb(60, 179, 113),
        "mediumslateblue" => Color::rgb(123, 104, 238),
        "mediumspringgreen" => Color::rgb(0, 250, 154),
        "mediumturquoise" => Color::rgb(72, 209, 204),
        "mediumvioletred" => Color::rgb(199, 21, 133),
        "midnightblue" => Color::rgb(25, 25, 112),
        "mintcream" => Color::rgb(245, 255, 250),
        "mistyrose" => Color::rgb(255, 228, 225),
        "moccasin" => Color::rgb(255, 228, 181),
        "navajowhite" => Color::rgb(255, 222, 173),
        "oldlace" => Color::rgb(253, 245, 230),
        "olivedrab" => Color::rgb(107, 142, 35),
        "orangered" => Color::rgb(255, 69, 0),
        "orchid" => Color::rgb(218, 112, 214),
        "palegoldenrod" => Color::rgb(238, 232, 170),
        "palegreen" => Color::rgb(152, 251, 152),
        "paleturquoise" => Color::rgb(175, 238, 238),
        "palevioletred" => Color::rgb(219, 112, 147),
        "papayawhip" => Color::rgb(255, 239, 213),
        "peachpuff" => Color::rgb(255, 218, 185),
        "peru" => Color::rgb(205, 133, 63),
        "pink" => Color::rgb(255, 192, 203),
        "plum" => Color::rgb(221, 160, 221),
        "powderblue" => Color::rgb(176, 224, 230),
        "rosybrown" => Color::rgb(188, 143, 143),
        "royalblue" => Color::rgb(65, 105, 225),
        "saddlebrown" => Color::rgb(139, 69, 19),
        "salmon" => Color::rgb(250, 128, 114),
        "sandybrown" => Color::rgb(244, 164, 96),
        "seagreen" => Color::rgb(46, 139, 87),
        "seashell" => Color::rgb(255, 245, 238),
        "sienna" => Color::rgb(160, 82, 45),
        "skyblue" => Color::rgb(135, 206, 235),
        "slateblue" => Color::rgb(106, 90, 205),
        "slategray" | "slategrey" => Color::rgb(112, 128, 144),
        "snow" => Color::rgb(255, 250, 250),
        "springgreen" => Color::rgb(0, 255, 127),
        "steelblue" => Color::rgb(70, 130, 180),
        "tan" => Color::rgb(210, 180, 140),
        "thistle" => Color::rgb(216, 191, 216),
        "tomato" => Color::rgb(255, 99, 71),
        "turquoise" => Color::rgb(64, 224, 208),
        "violet" => Color::rgb(238, 130, 238),
        "wheat" => Color::rgb(245, 222, 179),
        "whitesmoke" => Color::rgb(245, 245, 245),
        "yellowgreen" => Color::rgb(154, 205, 50),
        "rebeccapurple" => Color::rgb(102, 51, 153),
        _ => return None,
    };
    Some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_colours() {
        assert_eq!(Color::parse("#fff"), Some(Color::WHITE));
        assert_eq!(Color::parse("#00000080"), Some(Color::rgba(0, 0, 0, 128)));
        assert_eq!(Color::parse("rgb(1, 2, 3)"), Some(Color::rgb(1, 2, 3)));
        assert_eq!(Color::parse("rgba(1,2,3,0.5)"), Some(Color::rgba(1, 2, 3, 128)));
        assert_eq!(Color::parse("rgb(100% 0% 0%)"), Some(Color::rgb(255, 0, 0)));
        assert_eq!(Color::parse("hsl(0, 100%, 50%)"), Some(Color::rgb(255, 0, 0)));
        assert_eq!(Color::parse("rebeccapurple"), Some(Color::rgb(102, 51, 153)));
        assert!(Color::parse("currentcolor").is_none());
    }

    #[test]
    fn parses_modern_colour_spaces() {
        let near = |css: &str, r: u8, g: u8, b: u8| {
            let c = Color::parse(css).unwrap_or_else(|| panic!("failed: {css}"));
            let d = |a: u8, b: u8| (a as i32 - b as i32).abs();
            assert!(d(c.r, r) <= 1 && d(c.g, g) <= 1 && d(c.b, b) <= 1,
                "{css} -> {:?}, expected ({r},{g},{b})", c);
        };
        near("oklch(0.7 0.1 120)", 150, 168, 94);
        near("oklab(0.7 -0.1 0.1)", 119, 178, 83);
        near("lab(50% 40 30)", 187, 88, 70);
        near("lch(50% 40 30)", 178, 93, 87);
        near("color(srgb 1 0 0)", 255, 0, 0);
        near("color(srgb-linear 0.2 0.4 0.6)", 124, 170, 203);
        near("color(display-p3 0.5 0.4 0.3)", 132, 101, 73);
        near("oklch(70% 25% 0.333333turn)", 150, 168, 94);
        assert_eq!(Color::parse("oklch(0.7 0.1 120 / 50%)").unwrap().a, 128);
    }

    #[test]
    fn mixes_colours_in_supported_spaces() {
        let near = |css: &str, r: u8, g: u8, b: u8, a: u8| {
            let c = Color::parse(css).unwrap_or_else(|| panic!("failed: {css}"));
            let d = |x: u8, y: u8| (x as i32 - y as i32).abs();
            assert!(
                d(c.r, r) <= 2 && d(c.g, g) <= 2 && d(c.b, b) <= 2 && d(c.a, a) <= 2,
                "{css} -> {:?}, expected ({r},{g},{b},{a})",
                c
            );
        };
        near("color-mix(in srgb, red, blue)", 128, 0, 128, 255);
        near("color-mix(in srgb, red 30%, blue)", 77, 0, 179, 255);
        near("color-mix(in srgb, red 20%, blue 20%)", 128, 0, 128, 102);
        near("color-mix(in oklch, red, blue)", 186, 0, 194, 255);
        near("color-mix(in oklab, red, blue)", 140, 83, 162, 255);
        near("color-mix(in lab, red, blue)", 193, 0, 136, 255);
        near("color-mix(in lch, red, blue)", 245, 0, 134, 255);
        near("color-mix(in oklch longer hue, red, blue)", 0, 147, 0, 255);
        near("color-mix(in hsl, red, blue)", 255, 0, 255, 255);
        near("color-mix(in hsl longer hue, red, blue)", 0, 255, 0, 255);
        near("color-mix(in display-p3, red, blue)", 128, 10, 145, 255);
        assert_eq!(
            Color::parse_with_current("color-mix(in srgb, currentcolor 25%, white)", Color::BLACK),
            Some(Color::rgb(191, 191, 191))
        );
    }

    #[test]
    fn rejects_invalid_modern_colours() {
        assert!(Color::parse("oklch(50% 0.1)").is_none());
        assert!(Color::parse("color-mix(in srgb, red)").is_none());
        assert!(Color::parse("color(unknown 1 0 0)").is_none());
        assert!(Color::parse("lab(50%, 40, 30)").is_none());
        assert!(Color::parse("oklch(0.5 0.1 40 / nope)").is_none());
    }

    #[test]
    fn modern_spaces_convert_to_reference_srgb() {
        let near = |css: &str, r: u8, g: u8, b: u8, tol: i32| {
            let c = Color::parse(css).unwrap_or_else(|| panic!("failed: {css}"));
            let d = |a: u8, b: u8| (a as i32 - b as i32).abs();
            assert!(d(c.r, r) <= tol && d(c.g, g) <= tol && d(c.b, b) <= tol,
                "{css} -> {:?}, expected ({r},{g},{b}) tol {tol}", c);
        };
        // hwb: hue with whiteness/blackness normalised against the pure hue.
        near("hwb(0 0% 0%)", 255, 0, 0, 0);
        near("hwb(120 0% 0%)", 0, 255, 0, 0);
        near("hwb(0 20% 40%)", 153, 51, 51, 1);
        near("hwb(0 50% 50%)", 128, 128, 128, 1);
        // Predefined RGB spaces through their transfer functions and XYZ D65.
        near("color(srgb-linear 0.5 0.5 0.5)", 188, 188, 188, 1);
        near("color(display-p3 1 0 0)", 255, 0, 0, 0);
        near("color(display-p3 0.5 0.5 0.5)", 128, 128, 128, 1);
        near("color(a98-rgb 0.5 0.5 0.5)", 128, 128, 128, 1);
        near("color(prophoto-rgb 0.5 0.5 0.5)", 146, 146, 146, 2);
        near("color(rec2020 0.5 0.5 0.5)", 138, 138, 138, 2);
        near("color(rec2020 1 0 0)", 255, 0, 0, 0);
        // XYZ D65 / D50 reference white and the xyz-d65 alias.
        near("color(xyz 0.950455927 1 1.08905775)", 255, 255, 255, 1);
        near("color(xyz-d65 0.950455927 1 1.08905775)", 255, 255, 255, 1);
        near("color(xyz-d50 0.964295676 1 0.825104603)", 255, 255, 255, 1);
        near("color(xyz-d50 0.2 0.3 0.4)", Color::parse("color(xyz-d50 0.2 0.3 0.4)").unwrap().r, Color::parse("color(xyz-d50 0.2 0.3 0.4)").unwrap().g, Color::parse("color(xyz-d50 0.2 0.3 0.4)").unwrap().b, 0);
        // Lab/LCH and OKLab/OKLCH round-trip through their polar forms.
        near("lab(100% 0 0)", 255, 255, 255, 1);
        near("oklab(1 0 0)", 255, 255, 255, 1);
        near("lch(54.2917% 106.839 40.858)", 255, 0, 0, 2);
        near("oklch(62.7955% 0.257683 29.2339)", 255, 0, 0, 2);
        near("lab(50% 40 30)", 187, 88, 70, 1);
        near("lch(50% 40 30)", 178, 93, 87, 1);
        near("oklch(0.7 0.1 120)", 150, 168, 94, 1);
        // Alpha channel on modern functions.
        assert_eq!(Color::parse("color(display-p3 1 0 0 / 25%)").unwrap().a, 64);
        assert_eq!(Color::parse("hwb(0 0% 0% / 0.5)").unwrap().a, 128);
        assert_eq!(Color::parse("lab(50% 40 30 / none)").unwrap().a, 0);
    }

    #[test]
    fn relative_colours_resolve_channels_calc_and_none() {
        let eq = |css: &str, r: u8, g: u8, b: u8, a: u8| {
            let c = Color::parse(css).unwrap_or_else(|| panic!("failed: {css}"));
            assert_eq!(c, Color::rgba(r, g, b, a), "{css} -> {c:?}");
        };
        eq("rgb(from red r g b)", 255, 0, 0, 255);
        eq("rgb(from red b g r)", 0, 0, 255, 255);
        eq("rgb(from red calc(r - 255) calc(g + 255) b)", 0, 255, 0, 255);
        eq("rgb(from red calc(50%) g b / 50%)", 128, 0, 0, 128);
        eq("rgb(from rgba(255, 0, 0, 0.5) r g b)", 255, 0, 0, 128);
        eq("rgb(from red r g b / none)", 255, 0, 0, 0);
        eq("hsl(from red calc(h + 120) s l)", 0, 255, 0, 255);
        eq("hsl(from #808080 calc(h + 120) s calc(l + 10%))", 154, 154, 154, 255);
        eq("hwb(from hwb(0 0% 0%) h calc(w + 50%) b)", 255, 128, 128, 255);
        let near_css = |css: &str, reference: &str| {
            let a = ColorValue::parse(css).unwrap_or_else(|| panic!("failed: {css}"));
            let b = ColorValue::parse(reference).unwrap();
            assert!((a.c[0] - b.c[0]).abs() < 0.03 && (a.c[1] - b.c[1]).abs() < 0.03 && (a.c[2] - b.c[2]).abs() < 0.03 || a.to_color() == b.to_color(),
                "{css} {a:?} vs {reference} {b:?}");
            a.to_color() == b.to_color() || {
                let (ca, cb) = (a.to_color(), b.to_color());
                (ca.r as i32 - cb.r as i32).abs() <= 2 && (ca.g as i32 - cb.g as i32).abs() <= 2 && (ca.b as i32 - cb.b as i32).abs() <= 2
            }
        };
        near_css("oklch(from red l c calc(h + 180))", "oklch(0.627955 0.257683 209.2339)");
        near_css("oklab(from red l a b)", "oklab(0.627955 0.224863 0.125846)");
        near_css("lab(from red l a b)", "lab(54.2917 80.8125 69.8916)");
        near_css("lch(from red l c h)", "lch(54.2917 106.839 40.858)");
        near_css("color(from red display-p3 r g b)", "color(display-p3 0.9175 0.2003 0.1386)");
        near_css("color(from red srgb-linear r g b)", "color(srgb-linear 1 0 0)");
        let missing = ColorValue::parse("oklch(from oklch(none 0.2 40) l c h)").unwrap();
        assert!(missing.missing[0]);
        assert!(Color::parse("rgb(from red r g)").is_none());
        assert!(Color::parse("oklch(from red l c h /)").is_none());
    }

    #[test]
    fn interpolation_handles_missing_hue_and_premultiplied_alpha() {
        let interp = |css_space: &str, hue: &str| {
            let h = HueInterpolation::from_name(hue).unwrap();
            let spacing = ColorSpace::from_name(css_space).unwrap();
            let a = ColorValue::parse("red").unwrap();
            let b = ColorValue::parse("blue").unwrap();
            a.interpolate(b, 0.5, spacing, h).to_color()
        };
        let shorter = interp("oklch", "shorter");
        let longer = interp("oklch", "longer");
        assert_ne!(shorter, longer);
        let a = ColorValue::parse("rgba(255, 0, 0, 1)").unwrap();
        let b = ColorValue::parse("rgba(0, 0, 255, 0)").unwrap();
        let mid = a.interpolate(b, 0.5, ColorSpace::Srgb, HueInterpolation::Shorter).to_color();
        assert_eq!(mid, Color::rgba(255, 0, 0, 128));
        // Missing channels take the other colour's value before interpolation.
        let x = ColorValue::parse("oklch(none 0.2 40)").unwrap();
        let y = ColorValue::parse("oklch(0.8 0.1 300)").unwrap();
        let m = x.interpolate(y, 0.5, ColorSpace::Oklch, HueInterpolation::Shorter);
        assert!((m.c[0] - 0.8).abs() < 1e-6);
        assert!((m.c[1] - 0.15).abs() < 1e-6);
        // A `none` alpha in relative colour syntax adopts the other colour's
        // alpha instead of fading from transparent.
        let none_a = ColorValue::parse("rgb(from red r g b / none)").unwrap();
        assert!(none_a.alpha_missing);
        assert_eq!(none_a.to_color(), Color::rgba(255, 0, 0, 0));
        let blue_half = ColorValue::parse("rgba(0, 0, 255, 0.5)").unwrap();
        let m = none_a.interpolate(blue_half, 0.25, ColorSpace::Srgb, HueInterpolation::Shorter).to_color();
        assert_eq!(m.a, 128, "missing alpha keeps the other alpha: {m:?}");
        assert!((m.r as i32 - 191).abs() <= 1 && m.g == 0 && (m.b as i32 - 64).abs() <= 1, "{m:?}");
        // Two missing alphas stay missing.
        let m2 = none_a.interpolate(none_a, 0.5, ColorSpace::Srgb, HueInterpolation::Shorter);
        assert!(m2.alpha_missing);
        assert_eq!(m2.to_color().a, 0);
    }

    #[test]
    fn contrast_color_picks_black_or_white_at_the_threshold() {
        let c = |css: &str| Color::parse(css).unwrap_or_else(|| panic!("failed: {css}"));
        for dark in ["black", "#000", "#123456", "navy", "blue", "#757575", "transparent"] {
            assert_eq!(c(&format!("contrast-color({dark})")), Color::WHITE, "{dark}");
        }
        for light in ["white", "#fff", "#f0f0f0", "#767676", "#808080", "yellow"] {
            assert_eq!(c(&format!("contrast-color({light})")), Color::BLACK, "{light}");
        }
        // Exact WCAG luminance midpoint 0.179, before 8-bit quantisation.
        assert_eq!(c("contrast-color(color(srgb-linear 0.178 0.178 0.178))"), Color::WHITE);
        assert_eq!(c("contrast-color(color(srgb-linear 0.180 0.180 0.180))"), Color::BLACK);
        // Resolves to a plain opaque colour, including inside color-mix().
        assert_eq!(c("contrast-color(transparent)").a, 255);
        assert_eq!(
            c("color-mix(in srgb, contrast-color(black), contrast-color(white))"),
            Color::rgb(128, 128, 128)
        );
        assert_eq!(
            c("color-mix(in srgb, contrast-color(#fff) 25%, white)"),
            Color::rgb(191, 191, 191)
        );
    }

    #[test]
    fn builtin_profiles_convert_to_reference_srgb() {
        let near = |css: &str, r: u8, g: u8, b: u8| {
            let c = Color::parse(css).unwrap_or_else(|| panic!("failed: {css}"));
            let d = |a: u8, b: u8| (a as i32 - b as i32).abs();
            assert!(
                d(c.r, r) <= 1 && d(c.g, g) <= 1 && d(c.b, b) <= 1,
                "{css} -> {c:?}, expected ({r},{g},{b})"
            );
        };
        near("color(--srgb 0.5 0.4 0.3)", 128, 102, 77);
        near("color(--display-p3 0.5 0.4 0.3)", 132, 101, 73);
        near("color(--a98-rgb 0.5 0.4 0.3)", 137, 102, 74);
        near("color(--prophoto-rgb 0.5 0.4 0.3)", 171, 115, 90);
        near("color(--rec2020 0.5 0.4 0.3)", 154, 112, 87);
        near("color(--xyz 0.5 0.4 0.3)", 238, 144, 140);
        near("color(--xyz-d65 0.5 0.4 0.3)", 238, 144, 140);
        near("color(--xyz-d50 0.5 0.4 0.3)", 228, 146, 163);
        // A @color-profile alias resolves to the same built-in conversion.
        let mut profiles = ColorProfiles::new();
        assert_eq!(BuiltinProfile::from_name("--display-p3"), Some(BuiltinProfile::DisplayP3));
        profiles.define("--brand", BuiltinProfile::DisplayP3);
        let alias = Color::parse_with_profiles("color(--brand 0.5 0.4 0.3)", &profiles).unwrap();
        assert_eq!(alias, Color::parse("color(--display-p3 0.5 0.4 0.3)").unwrap());
        let p3 = Color::parse_with_profiles("color(--brand 0.5 0.4 0.3)", &profiles).unwrap();
        assert!(
            (p3.r as i32 - 132).abs() <= 1
                && (p3.g as i32 - 101).abs() <= 1
                && (p3.b as i32 - 73).abs() <= 1,
            "alias -> {p3:?}"
        );
    }

    #[test]
    fn device_cmyk_uses_declared_profile_or_naive_fallback() {
        let eq = |css: &str, r: u8, g: u8, b: u8, a: u8| {
            let c = Color::parse(css).unwrap_or_else(|| panic!("failed: {css}"));
            assert_eq!(c, Color::rgba(r, g, b, a), "{css} -> {c:?}");
        };
        eq("device-cmyk(0 0 0 0)", 255, 255, 255, 255);
        eq("device-cmyk(1 0 0 0)", 0, 255, 255, 255);
        eq("device-cmyk(0 1 0 0)", 255, 0, 255, 255);
        eq("device-cmyk(0 0 1 0)", 255, 255, 0, 255);
        eq("device-cmyk(0 0 0 1)", 0, 0, 0, 255);
        eq("device-cmyk(0.2 0.4 0.6 0.1)", 184, 138, 92, 255);
        eq("device-cmyk(0 0 1 0 / 50%)", 255, 255, 0, 128);
        // `color(--profile c m y k)` uses the same CMYK formula through the
        // named built-in profile.
        eq("color(--srgb 0.2 0.4 0.6 0.1)", 184, 138, 92, 255);
        let mut profiles = ColorProfiles::new();
        profiles.define("--device-cmyk", BuiltinProfile::DisplayP3);
        let c = Color::parse_with_profiles("device-cmyk(0.2 0.4 0.6 0.1)", &profiles).unwrap();
        assert!(
            (c.r as i32 - 192).abs() <= 1
                && (c.g as i32 - 135).abs() <= 1
                && (c.b as i32 - 84).abs() <= 1,
            "declared --device-cmyk P3 -> {c:?}"
        );
        let c = Color::parse_with_profiles("color(--device-cmyk 0.2 0.4 0.6 0.1)", &profiles).unwrap();
        assert_eq!(c, Color::rgba(192, 135, 84, 255));
    }

    #[test]
    fn unknown_profiles_are_invalid_and_fall_back() {
        assert!(Color::parse("color(--nope 1 0 0)").is_none());
        assert!(Color::parse("color(--nope 0 0 0 0)").is_none());
        let mut profiles = ColorProfiles::new();
        profiles.define("--brand", BuiltinProfile::DisplayP3);
        assert!(Color::parse_with_profiles("color(--missing 0.5 0.4 0.3)", &profiles).is_none());
        profiles.remove("--brand");
        assert!(Color::parse_with_profiles("color(--brand 0.5 0.4 0.3)", &profiles).is_none());
        // An unusable profile rule does not disable the naive device-cmyk
        // fallback.
        let c = Color::parse_with_profiles("device-cmyk(0 1 0 0)", &profiles).unwrap();
        assert_eq!(c, Color::rgb(255, 0, 255));
    }

    #[test]
    fn composites() {
        let out = Color::rgba(255, 0, 0, 128).over(Color::WHITE);
        assert!(out.r == 255 && out.g > 120 && out.g < 140);
    }
}
