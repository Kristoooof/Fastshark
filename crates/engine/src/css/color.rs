//! Colours, stored as 0xAARRGGBB.

use super::syntax::{Cv, scan_until, split_commas, words};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub struct Color(pub u32);

impl Color {
    pub const TRANSPARENT: Color = Color(0);
    pub const BLACK: Color = Color(0xFF00_0000);
    pub const WHITE: Color = Color(0xFFFF_FFFF);

    pub fn rgba(r: f32, g: f32, b: f32, a: f32) -> Color {
        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
        Color(q(a) << 24 | q(r) << 16 | q(g) << 8 | q(b))
    }
    pub fn alpha(self) -> u32 {
        self.0 >> 24
    }
    pub fn channels(self) -> [f32; 4] {
        [16, 8, 0, 24].map(|s| (self.0 >> s & 255) as f32 / 255.0)
    }
    pub fn with_opacity(self, o: f32) -> Color {
        let a = (self.alpha() as f32 * o.clamp(0.0, 1.0)).round() as u32;
        Color(self.0 & 0x00FF_FFFF | a << 24)
    }
    pub fn mix(self, other: Color, t: f32) -> Color {
        // Premultiplied, so fading to `transparent` does not turn grey.
        let (a, b) = (self.channels(), other.channels());
        let alpha = a[3] + (b[3] - a[3]) * t;
        if alpha <= 0.0 {
            return Color::TRANSPARENT;
        }
        let c = |i: usize| (a[i] * a[3] * (1.0 - t) + b[i] * b[3] * t) / alpha;
        Color::rgba(c(0), c(1), c(2), alpha)
    }
}

fn hex(s: &str) -> Option<Color> {
    let v = u32::from_str_radix(s, 16).ok()?;
    let dup = |n: u32| (n & 15) * 17;
    Some(Color(match s.len() {
        3 => 0xFF00_0000 | dup(v >> 8) << 16 | dup(v >> 4) << 8 | dup(v),
        4 => dup(v) << 24 | dup(v >> 12) << 16 | dup(v >> 8) << 8 | dup(v >> 4),
        6 => 0xFF00_0000 | v,
        8 => v.rotate_right(8),
        _ => return None,
    }))
}

fn hue(h: f32, s: f32, l: f32) -> [f32; 3] {
    let f = |n: f32| {
        let k = (n + h.rem_euclid(360.0) / 30.0) % 12.0;
        l - s * l.min(1.0 - l) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0)
    };
    [f(0.0), f(8.0), f(4.0)]
}

fn oklab(l: f32, a: f32, b: f32) -> [f32; 3] {
    let cube = |v: f32| v * v * v;
    let x = cube(l + 0.396_337_78 * a + 0.215_803_76 * b);
    let y = cube(l - 0.105_561_346 * a - 0.063_854_17 * b);
    let z = cube(l - 0.089_484_18 * a - 1.291_485_5 * b);
    let gamma = |v: f32| if v <= 0.003_130_8 { 12.92 * v } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 };
    [
        gamma(4.076_741_7 * x - 3.307_711_6 * y + 0.230_969_94 * z),
        gamma(-1.268_438 * x + 2.609_757_4 * y - 0.341_319_4 * z),
        gamma(-0.004_196_086_3 * x - 0.703_418_6 * y + 1.707_614_7 * z),
    ]
}

fn function(name: &str, args: &[Cv]) -> Option<Color> {
    let args: Vec<&Cv> = words(args).into_iter().filter(|c| !matches!(c, Cv::Comma | Cv::Slash)).collect();
    // `full` is what 100% stands for in that component.
    let num = |i: usize, full: f32| match args.get(i)? {
        Cv::Number(n) => Some(*n),
        Cv::Percent(p) => Some(p / 100.0 * full),
        Cv::Ident(s) if s == "none" => Some(0.0),
        _ => None,
    };
    let angle = |i: usize| match args.get(i)? {
        Cv::Dim(n, u) => Some(match u.as_str() {
            "turn" => n * 360.0,
            "rad" => n.to_degrees(),
            "grad" => n * 0.9,
            _ => *n,
        }),
        _ => num(i, 360.0),
    };
    let alpha = if args.len() > 3 { num(3, 1.0)? } else { 1.0 };
    let pct = |i: usize| match args.get(i)? {
        Cv::Number(n) | Cv::Percent(n) => Some(n / 100.0),
        _ => num(i, 1.0),
    };
    let [r, g, b] = match name {
        "rgb" | "rgba" => [num(0, 255.0)? / 255.0, num(1, 255.0)? / 255.0, num(2, 255.0)? / 255.0],
        "hsl" | "hsla" => hue(angle(0)?, pct(1)?.clamp(0.0, 1.0), pct(2)?.clamp(0.0, 1.0)),
        "hwb" => {
            let (w, k) = (pct(1)?, pct(2)?);
            let scale = (w + k).max(1.0);
            let (w, k) = (w / scale, k / scale);
            hue(angle(0)?, 1.0, 0.5).map(|c| c * (1.0 - w - k) + w)
        }
        "oklab" => oklab(num(0, 1.0)?, num(1, 0.4)?, num(2, 0.4)?),
        "oklch" => {
            let (c, h) = (num(1, 0.4)?, angle(2)?.to_radians());
            oklab(num(0, 1.0)?, c * h.cos(), c * h.sin())
        }
        _ => return None,
    };
    Some(Color::rgba(r, g, b, alpha))
}

/// `color-mix(in srgb, red 30%, blue)`. All colour spaces are mixed in sRGB,
/// which is exact for the common case of fading to `transparent`.
fn mix(args: &[Cv]) -> Option<Color> {
    let mut parts = split_commas(args).skip(1).map(|p| {
        let w = words(p);
        let color = w.iter().find_map(|c| parse(c)).flatten()?;
        let share = w.iter().find_map(|c| if let Cv::Percent(p) = c { Some(p / 100.0) } else { None });
        Some((color, share))
    });
    let (a, pa) = parts.next()??;
    let (b, pb) = parts.next()??;
    let (pa, pb) = match (pa, pb) {
        (None, None) => (0.5, 0.5),
        (Some(p), None) => (p, 1.0 - p),
        (None, Some(p)) => (1.0 - p, p),
        (Some(p), Some(q)) => (p, q),
    };
    let sum = pa + pb;
    if sum <= 0.0 {
        return None;
    }
    // Shares below 100% in total make the result translucent.
    Some(a.mix(b, pb / sum).with_opacity(sum.min(1.0)))
}

/// `Some(None)` is `currentcolor`.
pub fn parse(v: &Cv) -> Option<Option<Color>> {
    match v {
        Cv::Hash(h) => hex(h).map(Some),
        Cv::Func(name, args) if name == "light-dark" => {
            let first: Vec<&Cv> = words(args);
            parse(first.first()?)
        }
        Cv::Func(name, args) if name == "color-mix" => mix(args).map(Some),
        Cv::Func(name, args) => function(name, args).map(Some),
        Cv::Ident(name) => {
            let name = name.to_ascii_lowercase();
            if name == "currentcolor" { Some(None) } else { named(&name).map(Some) }
        }
        _ => None,
    }
}

/// Colours of the system on light and on dark pages.
const SYSTEM: [(&str, u32, u32); 14] = [
    ("canvas", 0xFFFFFF, 0x121212),
    ("canvastext", 0x000000, 0xFFFFFF),
    ("field", 0xFFFFFF, 0x3B3B3B),
    ("fieldtext", 0x000000, 0xFFFFFF),
    ("buttonface", 0xEFEFEF, 0x6B6B6B),
    ("buttontext", 0x000000, 0xFFFFFF),
    ("buttonborder", 0x767676, 0x858585),
    ("linktext", 0x0000EE, 0x9E9EFF),
    ("visitedtext", 0x551A8B, 0xD0ADF0),
    ("activetext", 0xFF0000, 0xFF9E9E),
    ("graytext", 0x808080, 0x808080),
    ("mark", 0xFFFF00, 0xFFFF00),
    ("accentcolor", 0x0075FF, 0x99C8FF),
    ("accentcolortext", 0xFFFFFF, 0x000000),
];

fn is_part_of_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '#')
}

/// Whether a value looks different on dark pages.
pub fn depends_on_scheme(name: &str, value: &str) -> bool {
    let is_system = |w: &str| SYSTEM.iter().any(|s| s.0.eq_ignore_ascii_case(w));
    let has_color = ["color", "background", "border", "outline", "fill", "stroke", "shadow"];
    has_color.iter().any(|n| name.contains(n))
        && (value.contains("light-dark(") || value.split(|c| !is_part_of_name(c)).any(is_system))
}

/// With one of the two sides of every `light-dark()`.
pub fn one_side(value: &str, dark: bool) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(i) = rest.find("light-dark(") {
        let start = i + "light-dark(".len();
        let end = scan_until(rest, start, b")");
        let inner = &rest[start..end];
        let comma = scan_until(inner, 0, b",");
        out.push_str(&rest[..i]);
        out.push_str(&one_side(if dark { inner.get(comma + 1..).unwrap_or("") } else { &inner[..comma] }, dark));
        rest = rest.get(end + 1..).unwrap_or("");
    }
    out.push_str(rest);
    out
}

/// The same value for light or for dark pages alone.
pub fn for_scheme(value: &str, dark: bool) -> String {
    let out = one_side(value, dark);
    let mut all = String::with_capacity(out.len());
    let mut from = 0;
    while from < out.len() {
        let word = out[from..].find(|c| !is_part_of_name(c)).map_or(out.len(), |i| from + i);
        match SYSTEM.iter().find(|s| s.0.eq_ignore_ascii_case(&out[from..word])) {
            Some((_, light, night)) => all.push_str(&format!("#{:06x}", if dark { night } else { light })),
            None => all.push_str(&out[from..word]),
        }
        let next = out[word..].chars().next().map_or(0, char::len_utf8);
        all.push_str(&out[word..word + next]);
        from = word + next;
    }
    all
}

/// Whether the user likes dark pages.
static DARK: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn prefer_dark(yes: bool) {
    DARK.store(yes, std::sync::atomic::Ordering::Relaxed);
}

pub fn prefers_dark() -> bool {
    DARK.load(std::sync::atomic::Ordering::Relaxed)
}

/// Whether an element with this `color-scheme` is dark.
pub fn is_dark(scheme: &str) -> bool {
    let has = |k: &str| scheme.split(' ').any(|w| w == k);
    has("dark") && (prefers_dark() || !has("light"))
}

pub fn named(name: &str) -> Option<Color> {
    if let Some(s) = SYSTEM.iter().find(|s| s.0 == name) {
        return Some(Color(0xFF00_0000 | s.1));
    }
    match name {
        "transparent" => return Some(Color::TRANSPARENT),
        "highlight" => return Some(Color(0xFF00_78D7)),
        "selecteditem" => return Some(Color(0xFF19_67D2)),
        "highlighttext" | "selecteditemtext" => return Some(Color::WHITE),
        "mark" => return Some(Color(0xFFFF_FF00)),
        "marktext" => return Some(Color::BLACK),
        "visitedtext" => return Some(Color(0xFF55_1A8B)),
        "activetext" => return Some(Color(0xFFFF_0000)),
        "accentcolor" => return Some(Color(0xFF00_75FF)),
        "accentcolortext" => return Some(Color::WHITE),
        _ => {}
    }
    let i = NAMED.binary_search_by(|(n, _)| (*n).cmp(name)).ok()?;
    Some(Color(0xFF00_0000 | NAMED[i].1))
}

/// Sorted by name.
#[rustfmt::skip]
static NAMED: &[(&str, u32)] = &[
    ("aliceblue", 0xF0F8FF),
    ("antiquewhite", 0xFAEBD7),
    ("aqua", 0x00FFFF),
    ("aquamarine", 0x7FFFD4),
    ("azure", 0xF0FFFF),
    ("beige", 0xF5F5DC),
    ("bisque", 0xFFE4C4),
    ("black", 0x000000),
    ("blanchedalmond", 0xFFEBCD),
    ("blue", 0x0000FF),
    ("blueviolet", 0x8A2BE2),
    ("brown", 0xA52A2A),
    ("burlywood", 0xDEB887),
    ("cadetblue", 0x5F9EA0),
    ("chartreuse", 0x7FFF00),
    ("chocolate", 0xD2691E),
    ("coral", 0xFF7F50),
    ("cornflowerblue", 0x6495ED),
    ("cornsilk", 0xFFF8DC),
    ("crimson", 0xDC143C),
    ("cyan", 0x00FFFF),
    ("darkblue", 0x00008B),
    ("darkcyan", 0x008B8B),
    ("darkgoldenrod", 0xB8860B),
    ("darkgray", 0xA9A9A9),
    ("darkgreen", 0x006400),
    ("darkgrey", 0xA9A9A9),
    ("darkkhaki", 0xBDB76B),
    ("darkmagenta", 0x8B008B),
    ("darkolivegreen", 0x556B2F),
    ("darkorange", 0xFF8C00),
    ("darkorchid", 0x9932CC),
    ("darkred", 0x8B0000),
    ("darksalmon", 0xE9967A),
    ("darkseagreen", 0x8FBC8F),
    ("darkslateblue", 0x483D8B),
    ("darkslategray", 0x2F4F4F),
    ("darkslategrey", 0x2F4F4F),
    ("darkturquoise", 0x00CED1),
    ("darkviolet", 0x9400D3),
    ("deeppink", 0xFF1493),
    ("deepskyblue", 0x00BFFF),
    ("dimgray", 0x696969),
    ("dimgrey", 0x696969),
    ("dodgerblue", 0x1E90FF),
    ("firebrick", 0xB22222),
    ("floralwhite", 0xFFFAF0),
    ("forestgreen", 0x228B22),
    ("fuchsia", 0xFF00FF),
    ("gainsboro", 0xDCDCDC),
    ("ghostwhite", 0xF8F8FF),
    ("gold", 0xFFD700),
    ("goldenrod", 0xDAA520),
    ("gray", 0x808080),
    ("green", 0x008000),
    ("greenyellow", 0xADFF2F),
    ("grey", 0x808080),
    ("honeydew", 0xF0FFF0),
    ("hotpink", 0xFF69B4),
    ("indianred", 0xCD5C5C),
    ("indigo", 0x4B0082),
    ("ivory", 0xFFFFF0),
    ("khaki", 0xF0E68C),
    ("lavender", 0xE6E6FA),
    ("lavenderblush", 0xFFF0F5),
    ("lawngreen", 0x7CFC00),
    ("lemonchiffon", 0xFFFACD),
    ("lightblue", 0xADD8E6),
    ("lightcoral", 0xF08080),
    ("lightcyan", 0xE0FFFF),
    ("lightgoldenrodyellow", 0xFAFAD2),
    ("lightgray", 0xD3D3D3),
    ("lightgreen", 0x90EE90),
    ("lightgrey", 0xD3D3D3),
    ("lightpink", 0xFFB6C1),
    ("lightsalmon", 0xFFA07A),
    ("lightseagreen", 0x20B2AA),
    ("lightskyblue", 0x87CEFA),
    ("lightslategray", 0x778899),
    ("lightslategrey", 0x778899),
    ("lightsteelblue", 0xB0C4DE),
    ("lightyellow", 0xFFFFE0),
    ("lime", 0x00FF00),
    ("limegreen", 0x32CD32),
    ("linen", 0xFAF0E6),
    ("magenta", 0xFF00FF),
    ("maroon", 0x800000),
    ("mediumaquamarine", 0x66CDAA),
    ("mediumblue", 0x0000CD),
    ("mediumorchid", 0xBA55D3),
    ("mediumpurple", 0x9370DB),
    ("mediumseagreen", 0x3CB371),
    ("mediumslateblue", 0x7B68EE),
    ("mediumspringgreen", 0x00FA9A),
    ("mediumturquoise", 0x48D1CC),
    ("mediumvioletred", 0xC71585),
    ("midnightblue", 0x191970),
    ("mintcream", 0xF5FFFA),
    ("mistyrose", 0xFFE4E1),
    ("moccasin", 0xFFE4B5),
    ("navajowhite", 0xFFDEAD),
    ("navy", 0x000080),
    ("oldlace", 0xFDF5E6),
    ("olive", 0x808000),
    ("olivedrab", 0x6B8E23),
    ("orange", 0xFFA500),
    ("orangered", 0xFF4500),
    ("orchid", 0xDA70D6),
    ("palegoldenrod", 0xEEE8AA),
    ("palegreen", 0x98FB98),
    ("paleturquoise", 0xAFEEEE),
    ("palevioletred", 0xDB7093),
    ("papayawhip", 0xFFEFD5),
    ("peachpuff", 0xFFDAB9),
    ("peru", 0xCD853F),
    ("pink", 0xFFC0CB),
    ("plum", 0xDDA0DD),
    ("powderblue", 0xB0E0E6),
    ("purple", 0x800080),
    ("rebeccapurple", 0x663399),
    ("red", 0xFF0000),
    ("rosybrown", 0xBC8F8F),
    ("royalblue", 0x4169E1),
    ("saddlebrown", 0x8B4513),
    ("salmon", 0xFA8072),
    ("sandybrown", 0xF4A460),
    ("seagreen", 0x2E8B57),
    ("seashell", 0xFFF5EE),
    ("sienna", 0xA0522D),
    ("silver", 0xC0C0C0),
    ("skyblue", 0x87CEEB),
    ("slateblue", 0x6A5ACD),
    ("slategray", 0x708090),
    ("slategrey", 0x708090),
    ("snow", 0xFFFAFA),
    ("springgreen", 0x00FF7F),
    ("steelblue", 0x4682B4),
    ("tan", 0xD2B48C),
    ("teal", 0x008080),
    ("thistle", 0xD8BFD8),
    ("tomato", 0xFF6347),
    ("turquoise", 0x40E0D0),
    ("violet", 0xEE82EE),
    ("wheat", 0xF5DEB3),
    ("white", 0xFFFFFF),
    ("whitesmoke", 0xF5F5F5),
    ("yellow", 0xFFFF00),
    ("yellowgreen", 0x9ACD32),
];
