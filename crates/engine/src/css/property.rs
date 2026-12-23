//! Property declarations: parsing, shorthand expansion and application to a
//! [`ComputedStyle`].

use super::color::{self, Color};
use super::syntax::{Cv, parse_values, split_commas, trim, words};
use super::values::{Calc, Lp, UnitContext, length, number};
use crate::style::ComputedStyle;
use std::sync::Arc;

macro_rules! keywords {
    ($(#[$m:meta])* $name:ident { $($var:ident = $($kw:literal)|+),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name { $($var),+ }
        impl $name {
            pub fn parse(s: &str) -> Option<Self> {
                match s { $($($kw)|+ => Some(Self::$var),)+ _ => None }
            }
        }
    };
}

keywords!(Display {
    None = "none",
    Contents = "contents",
    Block = "block" | "flow-root",
    // Grid containers stack their items until grid layout exists.
    Grid = "grid",
    InlineGrid = "inline-grid",
    Inline = "inline" | "ruby",
    InlineBlock = "inline-block",
    ListItem = "list-item",
    Flex = "flex" | "-webkit-flex" | "-webkit-box" | "-ms-flexbox",
    InlineFlex = "inline-flex" | "-webkit-inline-flex" | "-webkit-inline-box",
    Table = "table",
    InlineTable = "inline-table",
    TableRowGroup = "table-row-group" | "table-header-group" | "table-footer-group",
    TableRow = "table-row",
    TableCell = "table-cell",
    TableCaption = "table-caption",
    TableColumn = "table-column" | "table-column-group",
});
keywords!(Position { Static = "static", Relative = "relative", Absolute = "absolute", Fixed = "fixed", Sticky = "sticky" | "-webkit-sticky" });
keywords!(BorderStyle { None = "none" | "hidden", Solid = "solid", Dashed = "dashed", Dotted = "dotted", Double = "double", Inset = "inset" | "groove", Outset = "outset" | "ridge" });
keywords!(TextAlign { Start = "start", End = "end", Left = "left", Right = "right", Center = "center", /* `<center>`: also moves block children. */ BlockCenter = "-webkit-center", Justify = "justify" });
keywords!(TextTransform { None = "none", Upper = "uppercase", Lower = "lowercase", Capitalize = "capitalize" });
keywords!(WhiteSpace { Normal = "normal" | "wrap", NoWrap = "nowrap", Pre = "pre", PreWrap = "pre-wrap" | "break-spaces", PreLine = "pre-line" });
keywords!(FlexDirection { Row = "row", RowReverse = "row-reverse", Column = "column", ColumnReverse = "column-reverse" });
keywords!(FlexWrap { NoWrap = "nowrap", Wrap = "wrap", WrapReverse = "wrap-reverse" });
keywords!(Align {
    Auto = "auto",
    Normal = "normal",
    Stretch = "stretch",
    Start = "flex-start" | "start" | "self-start" | "left",
    End = "flex-end" | "end" | "self-end" | "right",
    Center = "center",
    Baseline = "baseline",
    SpaceBetween = "space-between",
    SpaceAround = "space-around",
    SpaceEvenly = "space-evenly",
});
keywords!(ListStyle { None = "none", Disc = "disc", Circle = "circle", Square = "square", Decimal = "decimal" | "decimal-leading-zero", LowerAlpha = "lower-alpha" | "lower-latin", UpperAlpha = "upper-alpha" | "upper-latin", LowerRoman = "lower-roman", UpperRoman = "upper-roman" });

impl Display {
    pub fn is_inline_level(self) -> bool {
        matches!(
            self,
            Display::Inline | Display::InlineBlock | Display::InlineFlex | Display::InlineGrid | Display::InlineTable
        )
    }

    /// Display of a flex item or absolutely positioned box.
    pub fn blockified(self) -> Display {
        match self {
            Display::Inline | Display::InlineBlock => Display::Block,
            Display::InlineFlex => Display::Flex,
            Display::InlineGrid => Display::Grid,
            Display::InlineTable => Display::Table,
            Display::TableRowGroup | Display::TableRow | Display::TableCell | Display::TableCaption => Display::Block,
            d => d,
        }
    }
}

/// `width`-like values. `Auto` doubles as `none` for the `max-*` properties.
#[derive(Clone, Debug, PartialEq)]
pub enum Size<T = Lp> {
    Auto,
    Len(T),
    MinContent,
    MaxContent,
    FitContent,
}

impl<T> Size<T> {
    pub fn is_auto(&self) -> bool {
        matches!(self, Size::Auto)
    }
}

impl Size<Lp> {
    /// Length, if it is one and its percentage base is known.
    pub fn resolve(&self, base: Option<f32>) -> Option<f32> {
        match self {
            Size::Len(l) => l.resolve_opt(base),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VerticalAlign {
    Baseline,
    Sub,
    Super,
    Middle,
    Top,
    Bottom,
    Shift(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub enum LineHeight {
    Normal,
    Factor(f32),
    Px(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    /// CSS angle in degrees; 180 points down.
    pub angle: f32,
    /// Corner keywords depend on the box, `(x, y)` in -1..=1.
    pub corner: Option<(f32, f32)>,
    /// `None` colour means `currentcolor`, `None` position is spread evenly.
    pub stops: Vec<(Option<Color>, Option<f32>)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wide {
    Inherit,
    Initial,
    Unset,
}

/// Browsers default to 13px for monospace text instead of 16px.
pub const MONOSPACE_SCALE: f32 = 13.0 / 16.0;

/// One longhand declaration.
#[derive(Clone, Debug, PartialEq)]
pub enum Property {
    Display(Display),
    Position(Position),
    BorderBox(bool),
    Clip(bool),
    Hidden(bool),
    Opacity(f32),
    ZIndex(Option<i32>),
    Width(Size<Calc>),
    Height(Size<Calc>),
    MinWidth(Size<Calc>),
    MinHeight(Size<Calc>),
    MaxWidth(Size<Calc>),
    MaxHeight(Size<Calc>),
    AspectRatio(Option<f32>),
    Margin(usize, Size<Calc>),
    Padding(usize, Calc),
    Inset(usize, Size<Calc>),
    BorderWidth(usize, Calc),
    BorderStyle(usize, BorderStyle),
    BorderColor(usize, Option<Color>),
    Radius(usize, Calc),
    BorderCollapse(bool),
    BorderSpacing(Calc),
    Color(Option<Color>),
    Background(Option<Color>),
    BackgroundImage(Option<Arc<Gradient>>),
    FontFamily(Arc<str>),
    FontSize(Calc),
    FontSizeKeyword(f32),
    FontWeight(Weight),
    Italic(bool),
    LineHeight(LineHeightValue),
    LetterSpacing(Calc),
    TextAlign(TextAlign),
    TextIndent(Calc),
    Underline(bool, bool),
    TextTransform(TextTransform),
    WhiteSpace(WhiteSpace),
    VerticalAlign(VerticalAlign),
    VerticalShift(Calc),
    BreakWord(bool),
    ListStyle(ListStyle),
    FlexDirection(FlexDirection),
    FlexWrap(FlexWrap),
    Grow(f32),
    Shrink(f32),
    Basis(Size<Calc>),
    Order(i32),
    JustifyContent(Align),
    AlignItems(Align),
    AlignSelf(Align),
    AlignContent(Align),
    RowGap(Calc),
    ColumnGap(Calc),
    Content(Option<Arc<str>>),
    Wide(&'static str, Wide),
    /// Custom property `--name: value`.
    Custom(Box<str>, Arc<str>),
    /// Holds `var()`; parsed once the custom properties are known.
    Unresolved(Box<str>, Box<str>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Weight {
    Absolute(u16),
    Bolder,
    Lighter,
}

#[derive(Clone, Debug, PartialEq)]
pub enum LineHeightValue {
    Normal,
    Factor(f32),
    Len(Calc),
}

#[derive(Clone, Debug)]
pub struct Declaration {
    pub property: Property,
    pub important: bool,
}

/// Longhands grouped by shorthand; also the list of names `inherit` & co. accept.
#[rustfmt::skip]
const GROUPS: &[(&str, &[&str])] = &[
    ("margin", &["margin-top", "margin-right", "margin-bottom", "margin-left"]),
    ("padding", &["padding-top", "padding-right", "padding-bottom", "padding-left"]),
    ("inset", &["top", "right", "bottom", "left"]),
    ("border", &["border-width", "border-style", "border-color"]),
    ("background", &["background-color", "background-image"]),
    ("font", &["font-family", "font-size", "font-weight", "font-style", "line-height"]),
    ("flex", &["flex-grow", "flex-shrink", "flex-basis"]),
    ("flex-flow", &["flex-direction", "flex-wrap"]),
    ("gap", &["row-gap", "column-gap"]),
    ("list-style", &["list-style-type"]),
    ("text-decoration", &["text-decoration-line"]),
    ("overflow", &["overflow-x"]),
    ("", &["display", "position", "box-sizing", "visibility", "opacity", "z-index", "width", "height", "min-width",
           "min-height", "max-width", "max-height", "aspect-ratio", "border-radius", "border-collapse",
           "border-spacing", "color", "letter-spacing", "text-align", "text-indent", "text-transform", "white-space",
           "vertical-align", "overflow-wrap", "order", "justify-content", "align-items", "align-self",
           "align-content", "content"]),
];

fn wide(name: &str, w: Wide, out: &mut Vec<Property>) {
    if name == "all" {
        for (_, l) in GROUPS {
            out.extend(l.iter().map(|l| Property::Wide(l, w)));
        }
    }
    for (short, longs) in GROUPS {
        if *short == name {
            out.extend(longs.iter().map(|l| Property::Wide(l, w)));
        } else if let Some(l) = longs.iter().find(|l| **l == name) {
            out.push(Property::Wide(l, w));
        }
    }
}

/// Parses one declaration into longhands. Empty means unknown or invalid.
pub fn parse_declaration(name: &str, value: &str) -> Vec<Property> {
    let mut out = Vec::new();
    if name.starts_with("--") {
        out.push(Property::Custom(name.into(), value.trim().into()));
        return out;
    }
    if value.contains("var(") {
        out.push(Property::Unresolved(name.into(), value.into()));
        return out;
    }
    let v = parse_values(value);
    if let [Cv::Ident(k)] = v.as_slice() {
        let w = match k.to_ascii_lowercase().as_str() {
            "inherit" => Some(Wide::Inherit),
            "initial" => Some(Wide::Initial),
            "unset" | "revert" | "revert-layer" => Some(Wide::Unset),
            _ => None,
        };
        if let Some(w) = w {
            wide(name, w, &mut out);
            return out;
        }
    }
    if parse_into(name, &v, &mut out).is_none() {
        out.clear();
    }
    out
}

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];

fn keyword(v: &Cv) -> Option<String> {
    v.ident().map(str::to_ascii_lowercase)
}

fn size(v: &Cv) -> Option<Size<Calc>> {
    if let Some(k) = v.ident() {
        return Some(match k.to_ascii_lowercase().as_str() {
            "auto" | "none" => Size::Auto,
            "min-content" | "-webkit-min-content" | "-moz-min-content" => Size::MinContent,
            "max-content" | "-webkit-max-content" | "-moz-max-content" | "intrinsic" => Size::MaxContent,
            "fit-content" | "-webkit-fit-content" | "-moz-fit-content" => Size::FitContent,
            "-webkit-fill-available" | "stretch" | "-moz-available" => Size::Auto,
            _ => return None,
        });
    }
    match v {
        Cv::Func(n, _) if n == "fit-content" => Some(Size::FitContent),
        _ => length(v).map(Size::Len),
    }
}

/// Expands 1–4 values to top/right/bottom/left.
fn sides<T: Clone>(v: Vec<T>) -> Option<[T; 4]> {
    let g = |i: usize| v.get(i).cloned();
    let t = g(0)?;
    if v.len() > 4 {
        return None;
    }
    let r = g(1).unwrap_or_else(|| t.clone());
    let b = g(2).unwrap_or_else(|| t.clone());
    let l = g(3).unwrap_or_else(|| r.clone());
    Some([t, r, b, l])
}

fn border_width(v: &Cv) -> Option<Calc> {
    match v.ident() {
        Some("thin") => Some(Calc::Px(1.0)),
        Some("medium") => Some(Calc::Px(3.0)),
        Some("thick") => Some(Calc::Px(5.0)),
        Some(_) => None,
        None => length(v),
    }
}

fn border(w: &[&Cv], sides: std::ops::Range<usize>, out: &mut Vec<Property>) -> Option<()> {
    let (mut width, mut style, mut color) = (Calc::Px(3.0), BorderStyle::None, None);
    for c in w {
        if let Some(bw) = border_width(c) {
            width = bw;
        } else if let Some(s) = keyword(c).and_then(|k| BorderStyle::parse(&k)) {
            style = s;
        } else {
            color = color::parse(c)?;
        }
    }
    for i in sides {
        out.push(Property::BorderWidth(i, width.clone()));
        out.push(Property::BorderStyle(i, style));
        out.push(Property::BorderColor(i, color));
    }
    Some(())
}

fn gradient(args: &[Cv]) -> Option<Gradient> {
    let mut parts = split_commas(args).peekable();
    let first = words(parts.peek()?);
    let mut g = Gradient { angle: 180.0, corner: None, stops: Vec::new() };
    let mut has_direction = true;
    match first.first()? {
        Cv::Dim(a, u) => {
            g.angle = match u.as_str() {
                "deg" => *a,
                "turn" => a * 360.0,
                "rad" => a.to_degrees(),
                _ => return None,
            }
        }
        Cv::Ident(k) if k == "to" => {
            let has = |k: &str| first.iter().any(|c| c.is(k));
            let x = f32::from(has("right")) - f32::from(has("left"));
            let y = f32::from(has("bottom")) - f32::from(has("top"));
            match (x, y) {
                (0.0, y) => g.angle = if y < 0.0 { 0.0 } else { 180.0 },
                (x, 0.0) => g.angle = if x < 0.0 { 270.0 } else { 90.0 },
                c => g.corner = Some(c),
            }
        }
        Cv::Ident(k) if k == "in" => {}
        _ => has_direction = false,
    }
    if has_direction {
        parts.next();
    }
    for p in parts {
        let w = words(p);
        let c = w.iter().find_map(|c| color::parse(c));
        let Some(c) = c else { continue }; // colour hints are ignored
        let mut any = false;
        for pos in &w {
            if let Cv::Percent(p) = pos {
                g.stops.push((c, Some(p / 100.0)));
                any = true;
            }
        }
        if !any {
            g.stops.push((c, None));
        }
    }
    (g.stops.len() >= 2).then_some(g)
}

fn background(v: &[Cv], out: &mut Vec<Property>) -> Option<()> {
    let mut bg = Some(Color::TRANSPARENT);
    let mut image = None;
    for layer in split_commas(v) {
        for c in words(layer) {
            if let Some(c) = color::parse(c) {
                bg = c;
            } else if let Cv::Func(n, args) = c
                && n == "linear-gradient"
                && image.is_none()
            {
                image = gradient(args).map(Arc::new);
            }
        }
    }
    out.push(Property::Background(bg));
    out.push(Property::BackgroundImage(image));
    Some(())
}

fn family(v: &[Cv]) -> Option<Property> {
    let mut list = String::new();
    for f in split_commas(v) {
        let name = match f {
            [Cv::Str(s)] => s.clone(),
            _ => words(f).iter().map(|c| c.ident()).collect::<Option<Vec<_>>>()?.join(" "),
        };
        if name.is_empty() {
            return None;
        }
        if !list.is_empty() {
            list.push(',');
        }
        list.push_str(&name.to_lowercase());
    }
    Some(Property::FontFamily(list.into()))
}

fn font_size(v: &Cv) -> Option<Property> {
    let Some(k) = v.ident() else { return length(v).map(Property::FontSize) };
    Some(match k.to_ascii_lowercase().as_str() {
        "xx-small" => Property::FontSizeKeyword(9.0),
        "x-small" => Property::FontSizeKeyword(10.0),
        "small" => Property::FontSizeKeyword(13.0),
        "medium" => Property::FontSizeKeyword(16.0),
        "large" => Property::FontSizeKeyword(18.0),
        "x-large" => Property::FontSizeKeyword(24.0),
        "xx-large" => Property::FontSizeKeyword(32.0),
        "xxx-large" => Property::FontSizeKeyword(48.0),
        "smaller" => Property::FontSize(Calc::Unit(1.0 / 1.2, super::values::Unit::Em)),
        "larger" => Property::FontSize(Calc::Unit(1.2, super::values::Unit::Em)),
        _ => return None,
    })
}

fn font_weight(v: &Cv) -> Option<Weight> {
    match v {
        Cv::Ident(k) => Some(match k.to_ascii_lowercase().as_str() {
            "normal" => Weight::Absolute(400),
            "bold" => Weight::Absolute(700),
            "bolder" => Weight::Bolder,
            "lighter" => Weight::Lighter,
            _ => return None,
        }),
        _ => number(v).filter(|n| (1.0..=1000.0).contains(n)).map(|n| Weight::Absolute(n as u16)),
    }
}

fn line_height(v: &Cv) -> Option<LineHeightValue> {
    if v.is("normal") {
        return Some(LineHeightValue::Normal);
    }
    number(v).map(LineHeightValue::Factor).or_else(|| length(v).map(LineHeightValue::Len))
}

fn font(v: &[Cv], out: &mut Vec<Property>) -> Option<()> {
    let first_family = v.iter().position(|c| *c == Cv::Comma).unwrap_or(v.len());
    let head = &v[..first_family];
    let mut items = head.iter().enumerate().filter(|(_, c)| **c != Cv::Space);
    let (mut weight, mut italic) = (Weight::Absolute(400), false);
    let (size_at, size_prop) = loop {
        let (i, c) = items.next()?;
        if matches!(c.ident(), Some("italic" | "oblique")) {
            italic = true;
        } else if let Some(w) = font_weight(c) {
            weight = w;
        } else if let Some(s) = font_size(c) {
            break (i, s);
        } else if !matches!(c.ident(), Some("small-caps")) {
            return None;
        }
    };
    let mut rest = trim(&v[size_at + 1..]);
    let mut lh = LineHeightValue::Normal;
    if let [Cv::Slash, tail @ ..] = rest {
        let tail = trim(tail);
        lh = line_height(tail.first()?)?;
        rest = trim(&tail[1..]);
    }
    out.push(family(rest)?);
    out.push(size_prop);
    out.push(Property::FontWeight(weight));
    out.push(Property::Italic(italic));
    out.push(Property::LineHeight(lh));
    Some(())
}

fn gap(v: &Cv) -> Option<Calc> {
    if v.is("normal") { Some(Calc::Px(0.0)) } else { length(v) }
}

fn align(w: &[&Cv]) -> Option<Align> {
    // `first baseline`, `safe center`…: the last word decides.
    Align::parse(&keyword(w.last()?)?)
}

/// `inline-start-width` → left side, `width`. Text runs left to right here.
fn logical_border(rest: &str) -> Option<(&'static [usize], &str)> {
    const TABLE: [(&str, &[usize]); 6] = [
        ("inline-start", &[3]),
        ("inline-end", &[1]),
        ("block-start", &[0]),
        ("block-end", &[2]),
        ("inline", &[3, 1]),
        ("block", &[0, 2]),
    ];
    let (name, sides) = TABLE.iter().find(|(n, _)| rest.starts_with(n))?;
    let what = &rest[name.len()..];
    let what = if what.is_empty() { what } else { what.strip_prefix('-')? };
    matches!(what, "" | "width" | "style" | "color").then_some((*sides, what))
}

fn parse_into(name: &str, v: &[Cv], out: &mut Vec<Property>) -> Option<()> {
    let w = words(v);
    let first = *w.first()?;
    let kw = keyword(first);
    let k = kw.as_deref();
    let one = if w.len() == 1 { Some(first) } else { None };
    if let Some(side) = name.strip_prefix("margin-").and_then(|s| SIDES.iter().position(|x| *x == s)) {
        out.push(Property::Margin(side, size(one?)?));
        return Some(());
    }
    if let Some(side) = name.strip_prefix("padding-").and_then(|s| SIDES.iter().position(|x| *x == s)) {
        out.push(Property::Padding(side, length(one?)?));
        return Some(());
    }
    if let Some(side) = SIDES.iter().position(|x| *x == name) {
        out.push(Property::Inset(side, size(one?)?));
        return Some(());
    }
    if let Some(rest) = name.strip_prefix("border-") {
        let (side, what) = rest.split_once('-').unwrap_or((rest, ""));
        if let Some(i) = SIDES.iter().position(|x| *x == side) {
            match what {
                "" => border(&w, i..i + 1, out)?,
                "width" => out.push(Property::BorderWidth(i, border_width(one?)?)),
                "style" => out.push(Property::BorderStyle(i, BorderStyle::parse(k?)?)),
                "color" => out.push(Property::BorderColor(i, color::parse(one?)?)),
                "left-radius" | "right-radius" => {
                    let corner = match (side, what) {
                        ("top", "left-radius") => 0,
                        ("top", _) => 1,
                        ("bottom", "right-radius") => 2,
                        _ => 3,
                    };
                    out.push(Property::Radius(corner, length(first)?));
                }
                _ => return None,
            }
            return Some(());
        }
    }
    if let Some(rest) = name.strip_prefix("border-")
        && let Some((sides, what)) = logical_border(rest)
    {
        for i in sides {
            match what {
                "" => border(&w, *i..*i + 1, out)?,
                "width" => out.push(Property::BorderWidth(*i, border_width(first)?)),
                "style" => out.push(Property::BorderStyle(*i, BorderStyle::parse(k?)?)),
                _ => out.push(Property::BorderColor(*i, color::parse(first)?)),
            }
        }
        return Some(());
    }
    let p = match name {
        "border-start-start-radius" => Property::Radius(0, length(first)?),
        "border-start-end-radius" => Property::Radius(1, length(first)?),
        "border-end-end-radius" => Property::Radius(2, length(first)?),
        "border-end-start-radius" => Property::Radius(3, length(first)?),
        "inset-inline-start" => Property::Inset(3, size(one?)?),
        "inset-inline-end" => Property::Inset(1, size(one?)?),
        "inset-block-start" => Property::Inset(0, size(one?)?),
        "inset-block-end" => Property::Inset(2, size(one?)?),
        "display" => Property::Display(Display::parse(k?)?),
        "position" => Property::Position(Position::parse(k?)?),
        "box-sizing" => Property::BorderBox(k? == "border-box"),
        "overflow" | "overflow-x" | "overflow-y" => Property::Clip(w.iter().any(|c| !c.is("visible"))),
        "visibility" => Property::Hidden(k? != "visible"),
        "opacity" => Property::Opacity(match one? {
            Cv::Percent(p) => p / 100.0,
            v => number(v)?,
        }),
        "z-index" => Property::ZIndex(if k == Some("auto") { None } else { Some(number(one?)? as i32) }),
        "width" | "inline-size" => Property::Width(size(one?)?),
        "height" | "block-size" => Property::Height(size(one?)?),
        "min-width" | "min-inline-size" => Property::MinWidth(size(one?)?),
        "min-height" | "min-block-size" => Property::MinHeight(size(one?)?),
        "max-width" | "max-inline-size" => Property::MaxWidth(size(one?)?),
        "max-height" | "max-block-size" => Property::MaxHeight(size(one?)?),
        "aspect-ratio" => {
            let n: Vec<f32> = w.iter().filter_map(|c| number(c)).collect();
            Property::AspectRatio(match n.as_slice() {
                [] => None,
                [a] => Some(*a),
                [a, b, ..] if *b > 0.0 => Some(a / b),
                _ => None,
            })
        }
        "margin" | "inset" => {
            let s = sides(w.iter().map(|c| size(c)).collect::<Option<Vec<_>>>()?)?;
            for (i, s) in s.into_iter().enumerate() {
                out.push(if name == "margin" { Property::Margin(i, s) } else { Property::Inset(i, s) });
            }
            return Some(());
        }
        "margin-inline" | "margin-block" | "inset-inline" | "inset-block" => {
            let base = if name.ends_with("inline") { [3, 1] } else { [0, 2] };
            for (n, i) in base.into_iter().enumerate() {
                let s = size(w.get(n).unwrap_or(&first))?;
                out.push(if name.starts_with("margin") { Property::Margin(i, s) } else { Property::Inset(i, s) });
            }
            return Some(());
        }
        "margin-inline-start" => Property::Margin(3, size(one?)?),
        "margin-inline-end" => Property::Margin(1, size(one?)?),
        "margin-block-start" => Property::Margin(0, size(one?)?),
        "margin-block-end" => Property::Margin(2, size(one?)?),
        "padding" => {
            let s = sides(w.iter().map(|c| length(c)).collect::<Option<Vec<_>>>()?)?;
            out.extend(s.into_iter().enumerate().map(|(i, s)| Property::Padding(i, s)));
            return Some(());
        }
        "padding-inline" | "padding-block" => {
            let base = if name.ends_with("inline") { [3, 1] } else { [0, 2] };
            for (n, i) in base.into_iter().enumerate() {
                out.push(Property::Padding(i, length(w.get(n).unwrap_or(&first))?));
            }
            return Some(());
        }
        "padding-inline-start" => Property::Padding(3, length(one?)?),
        "padding-inline-end" => Property::Padding(1, length(one?)?),
        "padding-block-start" => Property::Padding(0, length(one?)?),
        "padding-block-end" => Property::Padding(2, length(one?)?),
        "border" => return border(&w, 0..4, out),
        "border-width" => {
            let s = sides(w.iter().map(|c| border_width(c)).collect::<Option<Vec<_>>>()?)?;
            out.extend(s.into_iter().enumerate().map(|(i, s)| Property::BorderWidth(i, s)));
            return Some(());
        }
        "border-style" => {
            let s = sides(w.iter().map(|c| BorderStyle::parse(&keyword(c)?)).collect::<Option<Vec<_>>>()?)?;
            out.extend(s.into_iter().enumerate().map(|(i, s)| Property::BorderStyle(i, s)));
            return Some(());
        }
        "border-color" => {
            let s = sides(w.iter().map(|c| color::parse(c)).collect::<Option<Vec<_>>>()?)?;
            out.extend(s.into_iter().enumerate().map(|(i, s)| Property::BorderColor(i, s)));
            return Some(());
        }
        "border-radius" | "-webkit-border-radius" => {
            let horizontal: Vec<&Cv> = w.iter().copied().take_while(|c| **c != Cv::Slash).collect();
            let s = sides(horizontal.into_iter().map(length).collect::<Option<Vec<_>>>()?)?;
            out.extend(s.into_iter().enumerate().map(|(i, s)| Property::Radius(i, s)));
            return Some(());
        }
        "border-collapse" => Property::BorderCollapse(k? == "collapse"),
        "border-spacing" => Property::BorderSpacing(length(first)?),
        "color" => Property::Color(color::parse(one?)?),
        "background-color" => Property::Background(color::parse(one?)?),
        "background" => return background(v, out),
        "background-image" => {
            let mut g = None;
            for c in &w {
                if let Cv::Func(n, args) = c
                    && n == "linear-gradient"
                    && g.is_none()
                {
                    g = gradient(args).map(Arc::new);
                }
            }
            Property::BackgroundImage(g)
        }
        "font" => return font(v, out),
        "font-family" => family(v)?,
        "font-size" => font_size(one?)?,
        "font-weight" => Property::FontWeight(font_weight(one?)?),
        "font-style" => Property::Italic(matches!(k?, "italic" | "oblique")),
        "line-height" => Property::LineHeight(line_height(one?)?),
        "letter-spacing" => Property::LetterSpacing(gap(one?)?),
        "text-align" => Property::TextAlign(TextAlign::parse(k?)?),
        "text-indent" => Property::TextIndent(length(first)?),
        "text-decoration" | "text-decoration-line" | "-webkit-text-decoration" => {
            Property::Underline(w.iter().any(|c| c.is("underline")), w.iter().any(|c| c.is("line-through")))
        }
        "text-transform" => Property::TextTransform(TextTransform::parse(k?)?),
        "white-space" => Property::WhiteSpace(WhiteSpace::parse(k?)?),
        "text-wrap" | "text-wrap-mode" => Property::WhiteSpace(match k? {
            "nowrap" => WhiteSpace::NoWrap,
            _ => return None,
        }),
        "vertical-align" => match k {
            Some("baseline") => Property::VerticalAlign(VerticalAlign::Baseline),
            Some("sub") => Property::VerticalAlign(VerticalAlign::Sub),
            Some("super") => Property::VerticalAlign(VerticalAlign::Super),
            Some("middle") => Property::VerticalAlign(VerticalAlign::Middle),
            Some("top" | "text-top") => Property::VerticalAlign(VerticalAlign::Top),
            Some("bottom" | "text-bottom") => Property::VerticalAlign(VerticalAlign::Bottom),
            Some(_) => return None,
            None => Property::VerticalShift(length(one?)?),
        },
        "overflow-wrap" | "word-wrap" => Property::BreakWord(k? != "normal"),
        "word-break" => Property::BreakWord(matches!(k?, "break-all" | "break-word")),
        "list-style-type" => Property::ListStyle(ListStyle::parse(k?)?),
        "list-style" => Property::ListStyle(w.iter().filter_map(|c| ListStyle::parse(&keyword(c)?)).next_back()?),
        "flex-direction" => Property::FlexDirection(FlexDirection::parse(k?)?),
        "flex-wrap" => Property::FlexWrap(FlexWrap::parse(k?)?),
        "flex-flow" => {
            for c in &w {
                let k = keyword(c)?;
                out.push(match FlexDirection::parse(&k) {
                    Some(d) => Property::FlexDirection(d),
                    None => Property::FlexWrap(FlexWrap::parse(&k)?),
                });
            }
            return Some(());
        }
        "flex-grow" => Property::Grow(number(one?)?.max(0.0)),
        "flex-shrink" => Property::Shrink(number(one?)?.max(0.0)),
        "flex-basis" => Property::Basis(if k == Some("content") { Size::MaxContent } else { size(one?)? }),
        "flex" => {
            let (mut grow, mut shrink, mut basis) = (None, 1.0, None);
            match k {
                Some("none") => (grow, shrink, basis) = (Some(0.0), 0.0, Some(Size::Auto)),
                _ => {
                    for c in &w {
                        match number(c) {
                            Some(n) if grow.is_none() => grow = Some(n),
                            Some(n) => shrink = n,
                            None => basis = Some(size(c)?),
                        }
                    }
                }
            }
            // `flex: 1` has a zero basis, `flex: auto` grows from the content size.
            let basis_value = basis.unwrap_or(Size::Len(Calc::Pct(0.0)));
            out.push(Property::Grow(grow.unwrap_or(1.0).max(0.0)));
            out.push(Property::Shrink(shrink.max(0.0)));
            out.push(Property::Basis(basis_value));
            return Some(());
        }
        "order" => Property::Order(number(one?)? as i32),
        "justify-content" => Property::JustifyContent(align(&w)?),
        "align-items" => Property::AlignItems(align(&w)?),
        "align-self" => Property::AlignSelf(align(&w)?),
        "align-content" => Property::AlignContent(align(&w)?),
        "gap" | "grid-gap" => {
            out.push(Property::RowGap(gap(first)?));
            out.push(Property::ColumnGap(gap(w.get(1).unwrap_or(&first))?));
            return Some(());
        }
        "row-gap" | "grid-row-gap" => Property::RowGap(gap(one?)?),
        "column-gap" | "grid-column-gap" => Property::ColumnGap(gap(one?)?),
        "content" => Property::Content(match k {
            Some("none" | "normal") => None,
            _ => {
                let mut s = String::new();
                for c in &w {
                    match c {
                        Cv::Str(t) => s.push_str(t),
                        Cv::Slash => break, // alternative text
                        _ => {}
                    }
                }
                Some(s.into())
            }
        }),
        _ => return None,
    };
    out.push(p);
    Some(())
}

impl Property {
    /// Properties other declarations of the same element depend on.
    pub fn is_font_size(&self) -> bool {
        matches!(
            self,
            Property::FontSize(_)
                | Property::FontSizeKeyword(_)
                | Property::FontFamily(_)
                | Property::Wide("font-size" | "font-family", _)
        )
    }

    pub fn apply(&self, s: &mut ComputedStyle, parent: &ComputedStyle, u: &UnitContext) {
        let len = |c: &Calc| c.compute(u);
        let px = |c: &Calc| c.compute(u).resolve(0.0);
        let size = |v: &Size<Calc>| match v {
            Size::Auto => Size::Auto,
            Size::Len(c) => Size::Len(c.compute(u)),
            Size::MinContent => Size::MinContent,
            Size::MaxContent => Size::MaxContent,
            Size::FitContent => Size::FitContent,
        };
        match self {
            Property::Display(v) => s.display = *v,
            Property::Position(v) => s.position = *v,
            Property::BorderBox(v) => s.border_box = *v,
            Property::Clip(v) => s.clip = *v,
            Property::Hidden(v) => s.hidden = *v,
            Property::Opacity(v) => s.opacity = v.clamp(0.0, 1.0),
            Property::ZIndex(v) => s.z_index = *v,
            Property::Width(v) => s.width = size(v),
            Property::Height(v) => s.height = size(v),
            Property::MinWidth(v) => s.min_width = size(v),
            Property::MinHeight(v) => s.min_height = size(v),
            Property::MaxWidth(v) => s.max_width = size(v),
            Property::MaxHeight(v) => s.max_height = size(v),
            Property::AspectRatio(v) => s.aspect_ratio = v.filter(|r| *r > 0.0),
            Property::Margin(i, v) => s.margin[*i] = size(v),
            Property::Padding(i, v) => s.padding[*i] = len(v),
            Property::Inset(i, v) => s.inset[*i] = size(v),
            Property::BorderWidth(i, v) => s.border_width[*i] = px(v).max(0.0),
            Property::BorderStyle(i, v) => s.border_style[*i] = *v,
            Property::BorderColor(i, v) => s.border_color[*i] = *v,
            Property::Radius(i, v) => s.radius[*i] = len(v),
            Property::BorderCollapse(v) => s.border_collapse = *v,
            Property::BorderSpacing(v) => s.border_spacing = px(v),
            Property::Color(v) => s.color = v.unwrap_or(parent.color),
            Property::Background(v) => s.background = *v,
            Property::BackgroundImage(v) => s.background_image = v.clone(),
            Property::FontFamily(v) => s.font_family = v.clone(),
            Property::FontSize(v) => {
                let u = UnitContext { em: parent.font_size, ..*u };
                s.font_size = v.compute(&u).resolve(parent.font_size).clamp(0.0, 2000.0);
                s.default_size &= v.is_relative_to_font();
            }
            Property::FontSizeKeyword(v) => {
                // As if inherited from a parent with the same kind of font.
                s.font_size = if parent.is_monospace() { v * MONOSPACE_SCALE } else { *v };
                s.default_size = true;
            }
            Property::FontWeight(v) => {
                s.font_weight = match v {
                    Weight::Absolute(w) => *w,
                    Weight::Bolder => match parent.font_weight {
                        0..350 => 400,
                        350..550 => 700,
                        w => w.max(900),
                    },
                    Weight::Lighter => match parent.font_weight {
                        0..550 => 100,
                        550..750 => 400,
                        _ => 700,
                    },
                }
            }
            Property::Italic(v) => s.italic = *v,
            Property::LineHeight(v) => {
                s.line_height = match v {
                    LineHeightValue::Normal => LineHeight::Normal,
                    LineHeightValue::Factor(f) => LineHeight::Factor(*f),
                    LineHeightValue::Len(c) => LineHeight::Px(c.compute(u).resolve(s.font_size)),
                }
            }
            Property::LetterSpacing(v) => s.letter_spacing = px(v),
            Property::TextAlign(v) => s.text_align = *v,
            Property::TextIndent(v) => s.text_indent = len(v),
            Property::Underline(under, through) => {
                (s.underline, s.line_through) = (*under, *through);
            }
            Property::TextTransform(v) => s.text_transform = *v,
            Property::WhiteSpace(v) => s.white_space = *v,
            Property::VerticalAlign(v) => s.vertical_align = *v,
            Property::VerticalShift(v) => {
                s.vertical_align = VerticalAlign::Shift(v.compute(u).resolve(s.font_size * 1.2));
            }
            Property::BreakWord(v) => s.break_word = *v,
            Property::ListStyle(v) => s.list_style = *v,
            Property::FlexDirection(v) => s.flex_direction = *v,
            Property::FlexWrap(v) => s.flex_wrap = *v,
            Property::Grow(v) => s.flex_grow = *v,
            Property::Shrink(v) => s.flex_shrink = *v,
            Property::Basis(v) => s.flex_basis = size(v),
            Property::Order(v) => s.order = *v,
            Property::JustifyContent(v) => s.justify_content = *v,
            Property::AlignItems(v) => s.align_items = *v,
            Property::AlignSelf(v) => s.align_self = *v,
            Property::AlignContent(v) => s.align_content = *v,
            Property::RowGap(v) => s.row_gap = len(v),
            Property::ColumnGap(v) => s.column_gap = len(v),
            Property::Content(v) => s.content = v.clone(),
            Property::Wide(name, w) => s.copy_from(name, *w, parent),
            Property::Custom(..) | Property::Unresolved(..) => {}
        }
    }
}
