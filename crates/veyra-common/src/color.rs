//! CSS colour parsing and blending.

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
        parse_color_with(input, None)
    }

    /// Parses a CSS colour, resolving `currentcolor` to the inherited colour.
    pub fn parse_with_current(input: &str, current: Color) -> Option<Color> {
        parse_color_with(input, Some(current))
    }
}

fn parse_color_with(input: &str, current: Option<Color>) -> Option<Color> {
    let s = input.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    parse_float_color(&s, current).map(|c| c.to_color())
}

fn split_function(s: &str) -> Option<(&str, &str)> {
    let open = s.find('(')?;
    if !s.ends_with(')') {
        return None;
    }
    Some((s[..open].trim(), &s[open + 1..s.len() - 1]))
}

fn parse_hex(hex: &str) -> Option<Color> {
    let digits: Vec<u8> = hex
        .bytes()
        .map(|b| (b as char).to_digit(16).map(|d| d as u8))
        .collect::<Option<Vec<u8>>>()?;
    let d = &digits;
    Some(match d.len() {
        3 => Color::rgb(d[0] * 17, d[1] * 17, d[2] * 17),
        4 => Color::rgba(d[0] * 17, d[1] * 17, d[2] * 17, d[3] * 17),
        6 => Color::rgb(d[0] * 16 + d[1], d[2] * 16 + d[3], d[4] * 16 + d[5]),
        8 => Color::rgba(d[0] * 16 + d[1], d[2] * 16 + d[3], d[4] * 16 + d[5], d[6] * 16 + d[7]),
        _ => return None,
    })
}

/// A colour in a CSS colour space with floating-point channels.
#[derive(Debug, Clone, Copy, PartialEq)]
struct FloatColor {
    space: ColorSpace,
    c: [f64; 3],
    a: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColorSpace {
    Srgb,
    SrgbLinear,
    DisplayP3,
    Lab,
    Lch,
    Oklab,
    Oklch,
    Hsl,
}

impl FloatColor {
    fn from_color(color: Color) -> Self {
        FloatColor {
            space: ColorSpace::Srgb,
            c: [
                color.r as f64 / 255.0,
                color.g as f64 / 255.0,
                color.b as f64 / 255.0,
            ],
            a: color.a as f64 / 255.0,
        }
    }

    fn converted(&self, space: ColorSpace) -> Self {
        let a = self.a.clamp(0.0, 1.0);
        if self.space == space {
            return FloatColor { space, c: self.c, a };
        }
        let linear = self.to_linear_srgb();
        FloatColor {
            space,
            c: coords_from_linear_srgb(space, linear),
            a,
        }
    }

    fn to_linear_srgb(&self) -> [f64; 3] {
        match self.space {
            ColorSpace::Srgb => self.c.map(srgb_to_linear),
            ColorSpace::SrgbLinear => self.c,
            ColorSpace::DisplayP3 => {
                let lin = self.c.map(srgb_to_linear);
                let xyz = mul3(P3_TO_XYZ_D65, lin);
                mul3(XYZ_TO_LINEAR_SRGB, xyz)
            }
            ColorSpace::Lab => {
                let xyz50 = lab_to_xyz_d50(self.c);
                let xyz65 = mul3(D50_TO_D65, xyz50);
                mul3(XYZ_TO_LINEAR_SRGB, xyz65)
            }
            ColorSpace::Lch => {
                let xyz50 = lab_to_xyz_d50(lch_to_lab(self.c));
                let xyz65 = mul3(D50_TO_D65, xyz50);
                mul3(XYZ_TO_LINEAR_SRGB, xyz65)
            }
            ColorSpace::Oklab => oklab_to_linear_srgb(self.c),
            ColorSpace::Oklch => oklab_to_linear_srgb(oklch_to_oklab(self.c)),
            ColorSpace::Hsl => hsl_to_rgb_f64(self.c).map(srgb_to_linear),
        }
    }

    fn to_color(&self) -> Color {
        let linear = self.to_linear_srgb();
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
}

fn coords_from_linear_srgb(space: ColorSpace, linear: [f64; 3]) -> [f64; 3] {
    match space {
        ColorSpace::Srgb => linear.map(linear_to_srgb),
        ColorSpace::SrgbLinear => linear,
        ColorSpace::DisplayP3 => {
            let xyz = mul3(LINEAR_SRGB_TO_XYZ, linear);
            let p3 = mul3(XYZ_TO_P3, xyz);
            p3.map(linear_to_srgb)
        }
        ColorSpace::Lab => {
            let xyz65 = mul3(LINEAR_SRGB_TO_XYZ, linear);
            let xyz50 = mul3(D65_TO_D50, xyz65);
            xyz_to_lab_d50(xyz50)
        }
        ColorSpace::Lch => {
            let xyz65 = mul3(LINEAR_SRGB_TO_XYZ, linear);
            let xyz50 = mul3(D65_TO_D50, xyz65);
            lab_to_lch(xyz_to_lab_d50(xyz50))
        }
        ColorSpace::Oklab => linear_srgb_to_oklab(linear),
        ColorSpace::Oklch => oklab_to_oklch(linear_srgb_to_oklab(linear)),
        ColorSpace::Hsl => {
            let rgb = linear.map(|v| linear_to_srgb(v).clamp(0.0, 1.0));
            rgb_to_hsl(rgb)
        }
    }
}

fn parse_float_color(s: &str, current: Option<Color>) -> Option<FloatColor> {
    if let Some(hex) = s.strip_prefix('#') {
        return parse_hex(hex).map(FloatColor::from_color);
    }
    if s == "currentcolor" {
        return current.map(FloatColor::from_color);
    }
    if let Some((name, args)) = split_function(s) {
        return match name {
            "color-mix" => parse_color_mix(args, current),
            "lab" | "lch" | "oklab" | "oklch" | "color" => {
                parse_modern_function(name, args)
            }
            _ => parse_legacy_function(name, args).map(FloatColor::from_color),
        };
    }
    named_color(s).map(FloatColor::from_color)
}

fn parse_legacy_function(name: &str, args: &str) -> Option<Color> {
    // Accept both the comma syntax and the modern space/slash syntax.
    let normalized = args.replace(',', " ");
    let mut parts: Vec<&str> = normalized.split([' ', '/']).filter(|p| !p.is_empty()).collect();
    let alpha = if let Some(pos) = normalized.find('/') {
        let a = parse_alpha(normalized[pos + 1..].trim())?;
        if parts.len() > 3 {
            parts.truncate(3);
        }
        a
    } else if parts.len() >= 4 {
        parse_alpha(parts.pop().unwrap())?
    } else {
        1.0
    };
    match name {
        "rgb" | "rgba" => {
            if parts.len() != 3 {
                return None;
            }
            let c = |t: &str| -> Option<u8> {
                if let Some(p) = t.strip_suffix('%') {
                    let v: f32 = p.trim().parse().ok()?;
                    Some((v.clamp(0.0, 100.0) / 100.0 * 255.0).round() as u8)
                } else {
                    let v: f32 = t.trim().parse().ok()?;
                    Some(v.clamp(0.0, 255.0).round() as u8)
                }
            };
            Some(Color::rgba(
                c(parts[0])?,
                c(parts[1])?,
                c(parts[2])?,
                (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
            ))
        }
        "hsl" | "hsla" => {
            if parts.len() != 3 {
                return None;
            }
            let h = parse_angle_deg(parts[0])? as f32;
            let sat = parts[1].trim().trim_end_matches('%').trim().parse::<f32>().ok()? / 100.0;
            let light = parts[2].trim().trim_end_matches('%').trim().parse::<f32>().ok()? / 100.0;
            let (r, g, b) = hsl_to_rgb(h, sat.clamp(0.0, 1.0), light.clamp(0.0, 1.0));
            Some(Color::from_f32(r, g, b, alpha))
        }
        _ => None,
    }
}

fn parse_modern_function(name: &str, args: &str) -> Option<FloatColor> {
    let (main, alpha_text) = split_slash(args)?;
    let a = match alpha_text {
        Some(t) => parse_alpha_f64(t)?.clamp(0.0, 1.0),
        None => 1.0,
    };
    let tokens = split_components(main);
    match name {
        "lab" | "lch" | "oklab" | "oklch" => {
            if tokens.len() != 3 {
                return None;
            }
            match name {
                "oklab" => {
                    let l = parse_num_pct(tokens[0], 1.0)?.clamp(0.0, 1.0);
                    let aa = parse_num_pct(tokens[1], 0.4)?;
                    let bb = parse_num_pct(tokens[2], 0.4)?;
                    Some(FloatColor { space: ColorSpace::Oklab, c: [l, aa, bb], a })
                }
                "oklch" => {
                    let l = parse_num_pct(tokens[0], 1.0)?.clamp(0.0, 1.0);
                    let c = parse_num_pct(tokens[1], 0.4)?.max(0.0);
                    let h = parse_angle_deg(tokens[2])?;
                    Some(FloatColor { space: ColorSpace::Oklch, c: [l, c, h], a })
                }
                "lab" => {
                    let l = parse_num_pct(tokens[0], 100.0)?.clamp(0.0, 100.0);
                    let aa = parse_num_pct(tokens[1], 125.0)?;
                    let bb = parse_num_pct(tokens[2], 125.0)?;
                    Some(FloatColor { space: ColorSpace::Lab, c: [l, aa, bb], a })
                }
                _ => {
                    let l = parse_num_pct(tokens[0], 100.0)?.clamp(0.0, 100.0);
                    let c = parse_num_pct(tokens[1], 150.0)?.max(0.0);
                    let h = parse_angle_deg(tokens[2])?;
                    Some(FloatColor { space: ColorSpace::Lch, c: [l, c, h], a })
                }
            }
        }
        "color" => {
            if tokens.len() != 4 {
                return None;
            }
            let space = match tokens[0] {
                "srgb" => ColorSpace::Srgb,
                "srgb-linear" => ColorSpace::SrgbLinear,
                "display-p3" => ColorSpace::DisplayP3,
                _ => return None,
            };
            let c = [
                parse_num_pct(tokens[1], 1.0)?,
                parse_num_pct(tokens[2], 1.0)?,
                parse_num_pct(tokens[3], 1.0)?,
            ];
            Some(FloatColor { space, c, a })
        }
        _ => None,
    }
}

fn parse_color_mix(args: &str, current: Option<Color>) -> Option<FloatColor> {
    let parts = split_top_level_commas(args);
    if parts.len() != 3 {
        return None;
    }
    let method = split_components(parts[0]);
    if method.len() < 2 || method.len() > 4 || method[0] != "in" {
        return None;
    }
    let space = match method[1] {
        "srgb" => ColorSpace::Srgb,
        "srgb-linear" => ColorSpace::SrgbLinear,
        "lab" => ColorSpace::Lab,
        "lch" => ColorSpace::Lch,
        "oklab" => ColorSpace::Oklab,
        "oklch" => ColorSpace::Oklch,
        "display-p3" => ColorSpace::DisplayP3,
        "hsl" => ColorSpace::Hsl,
        _ => return None,
    };
    let hue_mode = match method.len() {
        2 => None,
        4 if method[3] == "hue" => match method[2] {
            "shorter" | "longer" | "increasing" | "decreasing" => Some(method[2]),
            _ => return None,
        },
        _ => return None,
    };
    if hue_mode.is_some()
        && !matches!(space, ColorSpace::Lch | ColorSpace::Oklch | ColorSpace::Hsl)
    {
        return None;
    }
    let (c1, p1) = parse_mix_arg(parts[1], current)?;
    let (c2, p2) = parse_mix_arg(parts[2], current)?;
    let (p1, p2) = match (p1, p2) {
        (None, None) => (50.0, 50.0),
        (None, Some(p2)) => (100.0 - p2, p2),
        (Some(p1), None) => (p1, 100.0 - p1),
        (Some(p1), Some(p2)) => (p1, p2),
    };
    let sum = p1 + p2;
    if sum <= 0.0 {
        return Some(FloatColor { space, c: [0.0; 3], a: 0.0 });
    }
    let n1 = p1 / sum;
    let n2 = p2 / sum;
    let alpha_scale = if sum < 100.0 { sum / 100.0 } else { 1.0 };
    let c1 = c1.converted(space);
    let c2 = c2.converted(space);
    let w1 = n1 * c1.a;
    let w2 = n2 * c2.a;
    let wsum = w1 + w2;
    let mut out = [0.0; 3];
    let hue_index = match space {
        ColorSpace::Lch | ColorSpace::Oklch => Some(2),
        ColorSpace::Hsl => Some(0),
        _ => None,
    };
    if let Some(h) = hue_index {
        for i in 0..3 {
            if i == h {
                continue;
            }
            out[i] = if wsum > 0.0 {
                (c1.c[i] * w1 + c2.c[i] * w2) / wsum
            } else {
                c1.c[i] * n1 + c2.c[i] * n2
            };
        }
        out[h] = interpolate_hue(c1.c[h], c2.c[h], n2, hue_mode)?;
    } else {
        for i in 0..3 {
            out[i] = if wsum > 0.0 {
                (c1.c[i] * w1 + c2.c[i] * w2) / wsum
            } else {
                c1.c[i] * n1 + c2.c[i] * n2
            };
        }
    }
    Some(FloatColor {
        space,
        c: out,
        a: (wsum * alpha_scale).clamp(0.0, 1.0),
    })
}

fn parse_mix_arg(text: &str, current: Option<Color>) -> Option<(FloatColor, Option<f64>)> {
    let tokens = split_components(text);
    match tokens.len() {
        1 => Some((parse_float_color(tokens[0], current)?, None)),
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
            Some((parse_float_color(color_token, current)?, Some(pct.clamp(0.0, 100.0))))
        }
        _ => None,
    }
}

fn parse_pct_only(t: &str) -> Option<f64> {
    t.trim().trim_end_matches('%').trim().parse::<f64>().ok()
}

fn parse_alpha_f64(t: &str) -> Option<f64> {
    let t = t.trim();
    let v = if let Some(p) = t.strip_suffix('%') {
        p.trim().parse::<f64>().ok()? / 100.0
    } else {
        t.parse::<f64>().ok()?
    };
    v.is_finite().then_some(v)
}

fn parse_num_pct(t: &str, pct_full: f64) -> Option<f64> {
    let t = t.trim();
    if t == "none" {
        return Some(0.0);
    }
    let v = if let Some(p) = t.strip_suffix('%') {
        p.trim().parse::<f64>().ok()? / 100.0 * pct_full
    } else {
        t.parse::<f64>().ok()?
    };
    v.is_finite().then_some(v)
}

fn parse_angle_deg(t: &str) -> Option<f64> {
    let t = t.trim();
    if t == "none" {
        return Some(0.0);
    }
    let (number, factor) = if let Some(v) = t.strip_suffix("deg") {
        (v, 1.0)
    } else if let Some(v) = t.strip_suffix("grad") {
        (v, 0.9)
    } else if let Some(v) = t.strip_suffix("turn") {
        (v, 360.0)
    } else if let Some(v) = t.strip_suffix("rad") {
        (v, 180.0 / std::f64::consts::PI)
    } else {
        (t, 1.0)
    };
    let v = number.trim().parse::<f64>().ok()? * factor;
    v.is_finite().then_some(v)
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

fn parse_alpha(t: &str) -> Option<f32> {
    if let Some(p) = t.trim().strip_suffix('%') {
        p.trim().parse::<f32>().ok().map(|v| v / 100.0)
    } else {
        t.trim().parse::<f32>().ok()
    }
}

fn interpolate_hue(h1: f64, h2: f64, t: f64, mode: Option<&str>) -> Option<f64> {
    let mut a = h1.rem_euclid(360.0);
    let mut b = h2.rem_euclid(360.0);
    match mode.unwrap_or("shorter") {
        "shorter" => {
            if b - a > 180.0 {
                a += 360.0;
            } else if b - a < -180.0 {
                b += 360.0;
            }
        }
        "longer" => {
            if b - a > 0.0 && b - a < 180.0 {
                a += 360.0;
            } else if b - a > -180.0 && b - a <= 0.0 {
                b += 360.0;
            }
        }
        "increasing" => {
            if b < a {
                b += 360.0;
            }
        }
        "decreasing" => {
            if a < b {
                a += 360.0;
            }
        }
        _ => return None,
    }
    Some((a + (b - a) * t).rem_euclid(360.0))
}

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

fn lab_to_xyz_d50(lab: [f64; 3]) -> [f64; 3] {
    let [l, a, b] = lab;
    let f1 = (l + 16.0) / 116.0;
    let f0 = a / 500.0 + f1;
    let f2 = f1 - b / 200.0;
    let epsilon = 216.0 / 24389.0;
    let kappa = 24389.0 / 27.0;
    let g = |f: f64| {
        let f3 = f * f * f;
        if f3 > epsilon {
            f3
        } else {
            (116.0 * f - 16.0) / kappa
        }
    };
    [g(f0) * D50_WHITE[0], g(f1) * D50_WHITE[1], g(f2) * D50_WHITE[2]]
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
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s.clamp(0.0, 1.0);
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

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> (f32, f32, f32) {
    let h = (h.rem_euclid(360.0)) / 360.0;
    if s == 0.0 {
        return (l, l, l);
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let hue = |mut t: f32| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (hue(h + 1.0 / 3.0), hue(h), hue(h - 1.0 / 3.0))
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
    fn composites() {
        let out = Color::rgba(255, 0, 0, 128).over(Color::WHITE);
        assert!(out.r == 255 && out.g > 120 && out.g < 140);
    }
}
