//! Properties that few pages use, each in one line: its name, whether it is
//! inherited, what it is without a word about it, and what it may be. Their
//! values are kept as text. Only what is drawn accordingly may be in here,
//! because pages ask for it.

use super::color::{self, Color};
use super::syntax::{Cv, parse_values};
use super::values::{Calc, UnitContext, length, number};
use std::sync::Arc;

type Check = fn(&[&Cv]) -> Option<String>;

enum Kind {
    /// One of these words.
    Of(&'static str),
    Check(Check),
    /// Kept in pixels, never less than nothing.
    Length,
    /// The same, but it may be, and `normal` is nothing.
    Distance,
    Color,
}

pub struct Def {
    pub name: &'static str,
    pub inherited: bool,
    pub initial: &'static str,
    kind: Kind,
}

macro_rules! words {
    ($($id:ident = $name:literal, $inherited:literal, $initial:literal, $kind:expr;)*) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u8)]
        pub enum Word { $($id),* }
        const ALL: &[Def] = &[$(Def { name: $name, inherited: $inherited, initial: $initial, kind: $kind }),*];
        const IDS: &[Word] = &[$(Word::$id),*];
    };
}

use Kind::{Check as Is, Color as Tint, Distance, Length as Px, Of};

words! {
    AlignLast = "text-align-last", true, "auto", Of("auto start end left right center justify");
    Kerning = "font-kerning", true, "auto", Of("auto normal none");
    Ligatures = "font-variant-ligatures", true, "normal", Is(ligatures);
    Caps = "font-variant-caps", true, "normal",
        Of("normal small-caps all-small-caps petite-caps all-petite-caps unicase titling-caps");
    Numeric = "font-variant-numeric", true, "normal", Is(numeric);
    EastAsian = "font-variant-east-asian", true, "normal", Is(east_asian);
    Raised = "font-variant-position", true, "normal", Of("normal sub super");
    Alternates = "font-variant-alternates", true, "normal", Of("normal historical-forms");
    Features = "font-feature-settings", true, "normal", Is(features);
    FakeBold = "font-synthesis-weight", true, "auto", Of("auto none");
    FakeItalic = "font-synthesis-style", true, "auto", Of("auto none");
    FakeCaps = "font-synthesis-small-caps", true, "auto", Of("auto none");
    OpticalSize = "font-optical-sizing", true, "auto", Of("auto none");
    LineBreak = "line-break", true, "auto", Of("auto loose normal strict anywhere");
    WordSpacing = "word-spacing", true, "0px", Distance;
    TabSize = "tab-size", true, "8", Is(tab_size);
    WordBreak = "word-break", true, "normal", Of("normal break-all keep-all break-word");
    HyphenCharacter = "hyphenate-character", true, "auto", Is(hyphen);
    Hyphens = "hyphens", true, "manual", Of("manual none auto");
    HyphenLimits = "hyphenate-limit-chars", true, "auto", Is(limits);
    // Two letters, if words of this language can be divided.
    Language = "-lang-", true, "", Is(|w| w.first()?.ident().map(Into::into));
    Scheme = "color-scheme", true, "normal", Is(scheme);
    ScrollGutter = "scrollbar-gutter", false, "auto", Of("auto stable");
    ContainWidth = "contain-intrinsic-width", false, "none", Px;
    ContainHeight = "contain-intrinsic-height", false, "none", Px;
    ImageTurn = "image-orientation", true, "from-image", Of("from-image");
    EmphasisStyle = "text-emphasis-style", true, "none", Is(emphasis);
    EmphasisColor = "text-emphasis-color", true, "currentcolor", Tint;
    EmphasisPlace = "text-emphasis-position", true, "over", Is(emphasis_place);
    UnderlinePlace = "text-underline-position", true, "auto", Of("auto from-font under left right");
    SkipInk = "text-decoration-skip-ink", true, "auto", Of("auto all none");
    StrokeWidth = "-webkit-text-stroke-width", true, "0px", Px;
    StrokeColor = "-webkit-text-stroke-color", true, "currentcolor", Tint;
    Secret = "-webkit-text-security", true, "none", Of("none disc circle square");
    PaintOrder = "paint-order", true, "normal", Is(paint_order);
    // For the letters of drawings.
    TextAnchor = "text-anchor", true, "start", Of("start middle end");
    Baseline = "dominant-baseline", true, "auto", Of("auto text-bottom alphabetic ideographic middle central mathematical hanging text-top text-before-edge text-after-edge");
    BaselineOwn = "alignment-baseline", false, "auto", Of("auto baseline text-bottom alphabetic ideographic middle central mathematical text-top before-edge after-edge hanging text-before-edge text-after-edge");
    BaselineShift = "baseline-shift", false, "0px", Is(shift);
    VectorEffect = "vector-effect", false, "none", Of("none non-scaling-stroke");
    TransformBox = "transform-box", false, "view-box", Of("view-box fill-box border-box content-box stroke-box");
    RubyPlace = "ruby-position", true, "over", Of("over under");
    WritingMode = "writing-mode", true, "horizontal-tb", Is(writing_mode);
    Upright = "text-orientation", true, "mixed", Of("mixed sideways");
    ShapeMargin = "shape-margin", false, "0px", Px;
    ListImage = "-list-image-", true, "none", Is(|_| None);
    ListName = "-list-name-", true, "none", Is(|_| None);
    Quotes = "quotes", true, "auto", Is(quotes);
    Caret = "caret-color", true, "auto", Is(caret);
    ImageRendering = "image-rendering", true, "auto", Of("auto crisp-edges pixelated smooth -webkit-optimize-contrast");
    CaptionSide = "caption-side", true, "top", Of("top bottom");
    EmptyCells = "empty-cells", true, "show", Of("show hide");
    TableLayout = "table-layout", false, "auto", Of("auto fixed");
    Perspective = "perspective", false, "none", Px;
    PerspectiveOrigin = "perspective-origin", false, "50% 50%", Is(place);
    TransformStyle = "transform-style", false, "flat", Of("flat preserve-3d");
    Backface = "backface-visibility", false, "visible", Of("visible hidden");
    WillChange = "will-change", false, "auto", Is(echo);
    Contain = "contain", false, "none", Is(echo);
    // Only for paper, for fingers, or a hint that nobody sees.
    Touch = "touch-action", false, "auto", Is(echo);
    TextRendering = "text-rendering", true, "auto", Of("auto optimizespeed optimizelegibility geometricprecision");
    OverflowAnchor = "overflow-anchor", false, "auto", Of("auto none");
    BreakAfter = "break-after", false, "auto", Of("auto avoid avoid-page page left right recto verso");
    PrintAdjust = "print-color-adjust", true, "economy", Of("economy exact");
    Page = "page", false, "auto", Is(echo);
    Orphans = "orphans", true, "2", Is(echo);
    Widows = "widows", true, "2", Is(echo);
    // The size of letters by that of their small ones, for instance.
    SizeAdjust = "font-size-adjust", true, "none", Is(adjust);
    // The colours of fonts that have several sets of them.
    Palette = "font-palette", true, "normal", Is(palette);
    BoxTrim = "text-box-trim", false, "none", Of("none trim-both trim-start trim-end");
    BoxEdge = "text-box-edge", true, "auto", Is(box_edge);
    // The line below a text begins and ends this much inside of it.
    InsetStart = "-decoration-inset-start", false, "0px", Distance;
    InsetEnd = "-decoration-inset-end", false, "0px", Distance;
    Autospace = "text-autospace", true, "no-autospace", Is(autospace);
    // The same, for the two parts of a ruby themselves.
    Spread = "-spread-", true, "", Is(|_| None);
    RubyAlign = "ruby-align", true, "space-around", Of("start center space-between space-around");
    Combine = "text-combine-upright", true, "none", Of("none all");
    // `font-size: math` follows the depth.
    MathDepth = "math-depth", true, "0", Is(math_depth);
    MathStyle = "math-style", true, "normal", Of("normal compact");
    MathShift = "math-shift", true, "normal", Of("normal compact");
    // The address of a picture whose shape counts, after [`SHAPE`].
    ShapeImage = "-shape-image-", false, "none", Is(|_| None);
    ShapeThreshold = "shape-image-threshold", false, "0", Is(threshold);
    // What becomes a part of its own while the page turns into another one.
    ViewName = "view-transition-name", false, "none", Is(view_name);
    ViewClass = "view-transition-class", false, "none", Is(view_class);
    Resize = "resize", false, "none", Of("none both horizontal vertical block inline");
}

pub fn def(w: Word) -> &'static Def {
    &ALL[w as usize]
}

pub fn find(name: &str) -> Option<Word> {
    ALL.iter().position(|d| d.name == name).map(|i| IDS[i])
}

/// All of them, for `all`.
pub fn names() -> impl Iterator<Item = &'static str> {
    ALL.iter().map(|d| d.name)
}

/// Parts of fonts that `font` sets back.
const OF_FONTS: [Word; 11] = [
    Word::Palette,
    Word::SizeAdjust,
    Word::Kerning,
    Word::Ligatures,
    Word::Caps,
    Word::Numeric,
    Word::EastAsian,
    Word::Raised,
    Word::Alternates,
    Word::Features,
    Word::OpticalSize,
];

/// A value as it is written, before the size of the letters is known.
#[derive(Clone, Debug, PartialEq)]
pub enum Raw {
    Text(Arc<str>),
    Length(Calc),
    /// `None` is `currentcolor`.
    Color(Option<Color>),
}

type List = Option<Arc<Vec<(Word, Arc<str>)>>>;

/// The ones that are different from the usual, for one element.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Words {
    inherited: List,
    own: List,
}

impl Words {
    pub fn get(&self, w: Word) -> &str {
        let d = def(w);
        let list = if d.inherited { &self.inherited } else { &self.own };
        list.as_ref().and_then(|l| l.iter().find(|x| x.0 == w)).map_or(d.initial, |x| &x.1)
    }

    /// The value if it is not the usual one.
    pub fn own_text(&self, w: Word) -> Option<&Arc<str>> {
        let list = if def(w).inherited { &self.inherited } else { &self.own };
        list.as_ref()?.iter().find(|x| x.0 == w).map(|x| &x.1)
    }

    /// Whether nothing is said that matters for text.
    pub fn is_plain(&self) -> bool {
        self.inherited.as_ref().is_none_or(|l| l.iter().all(|x| x.0 == Word::Language))
    }

    /// Whether everything is as usual.
    pub fn is_usual(&self) -> bool {
        self.inherited.is_none() && self.own.is_none()
    }

    pub fn set(&mut self, w: Word, value: &str) {
        let d = def(w);
        if self.get(w) == value {
            return;
        }
        let list = if d.inherited { &mut self.inherited } else { &mut self.own };
        let l = Arc::make_mut(list.get_or_insert_default());
        l.retain(|x| x.0 != w);
        if value != d.initial {
            l.push((w, value.into()));
            l.sort_by_key(|x| x.0 as u8);
        }
        if l.is_empty() {
            *list = None;
        }
    }

    /// `parent`: those of the element around.
    pub fn apply(&mut self, w: Word, raw: &Raw, parent: &Words, u: &UnitContext) {
        match raw {
            Raw::Text(t) if w == Word::MathDepth => {
                // Often one more than around it.
                let around: i32 = parent.get(w).parse().unwrap_or(0);
                let more = match t.strip_prefix("add ") {
                    Some(n) => around.saturating_add(n.parse().unwrap_or(0)),
                    None if &**t == "auto-add" => around + i32::from(parent.get(Word::MathStyle) == "compact"),
                    None => t.parse().unwrap_or(0),
                };
                self.set(w, &more.to_string());
            }
            Raw::Text(t) => self.set(w, t),
            Raw::Length(c) => {
                let v = c.compute(u).resolve(0.0);
                let least = if matches!(def(w).kind, Kind::Distance) { f32::MIN } else { 0.0 };
                self.set(w, &format!("{}px", v.max(least)));
            }
            Raw::Color(None) => self.set(w, "currentcolor"),
            Raw::Color(Some(c)) => self.set(w, &hex(*c)),
        }
    }

    pub fn reset_font(&mut self) {
        if self.inherited.is_some() {
            OF_FONTS.iter().for_each(|w| self.set(*w, def(*w).initial));
        }
    }

    pub fn for_child(&self) -> Words {
        Words { inherited: self.inherited.clone(), own: None }
    }

    /// Everything in here that changes the letters, for looking up fonts.
    pub fn of_fonts(&self) -> Arc<str> {
        const ALSO: [Word; 3] = [Word::FakeBold, Word::FakeItalic, Word::FakeCaps];
        static NOTHING: std::sync::OnceLock<Arc<str>> = std::sync::OnceLock::new();
        let is_meant = |w: &Word| OF_FONTS.contains(w) || ALSO.contains(w);
        let all = || self.inherited.iter().flat_map(|l| l.iter()).filter(|x| is_meant(&x.0));
        if all().next().is_none() {
            return NOTHING.get_or_init(|| "".into()).clone();
        }
        all().map(|(w, v)| format!("{}:{v};", *w as u8)).collect::<String>().into()
    }

    pub fn px(&self, w: Word) -> f32 {
        self.get(w).trim_end_matches("px").parse().unwrap_or(0.0)
    }

    pub fn color(&self, w: Word, own: Color) -> Color {
        parse_values(self.get(w)).first().and_then(color::parse).flatten().unwrap_or(own)
    }
}

fn hex(c: Color) -> String {
    format!("#{:06x}{:02x}", c.0 & 0xFF_FFFF, c.0 >> 24)
}

/// What the property says, and what it says for the parts if it is a short
/// form of several.
pub fn parse(name: &str, w: &[&Cv]) -> Option<Vec<(Word, Raw)>> {
    let text = |w: Word, s: &str| (w, Raw::Text(s.into()));
    if let Some(id) = find(name) {
        let raw = match &def(id).kind {
            Of(all) => {
                let [c] = w else { return None };
                let k = c.ident()?.to_ascii_lowercase();
                Raw::Text(all.split(' ').find(|a| *a == k)?.into())
            }
            Is(check) => Raw::Text(check(w)?.into()),
            Px => match w {
                [c] if c.is("thin") => Raw::Length(Calc::Px(1.0)),
                [c] if c.is("medium") => Raw::Length(Calc::Px(3.0)),
                [c] if c.is("thick") => Raw::Length(Calc::Px(5.0)),
                [c] => Raw::Length(length(c)?),
                _ => return None,
            },
            Distance => match w {
                [c] if c.is("normal") => Raw::Length(Calc::Px(0.0)),
                [c] => Raw::Length(length(c)?),
                _ => return None,
            },
            Tint => match w {
                [c] => Raw::Color(color::parse(c)?),
                _ => return None,
            },
        };
        return Some(vec![(id, raw)]);
    }
    let one = |w: &Cv, name: &str| parse(name, &[w]).and_then(|l| l.into_iter().next());
    match name {
        "font-variant" => {
            const PARTS: [(Word, &str); 6] = [
                (Word::Ligatures, "font-variant-ligatures"),
                (Word::Caps, "font-variant-caps"),
                (Word::Numeric, "font-variant-numeric"),
                (Word::EastAsian, "font-variant-east-asian"),
                (Word::Raised, "font-variant-position"),
                (Word::Alternates, "font-variant-alternates"),
            ];
            if matches!(w, [c] if c.is("normal") || c.is("none")) {
                let l = PARTS.iter().map(|p| text(p.0, "normal"));
                return Some(l.chain(w[0].is("none").then(|| text(Word::Ligatures, "none"))).collect());
            }
            let mut found: Vec<Vec<&Cv>> = vec![Vec::new(); PARTS.len()];
            for c in w {
                found[PARTS.iter().position(|p| !c.is("normal") && one(c, p.1).is_some())?].push(c);
            }
            let all = PARTS.iter().zip(found).map(|(p, l)| {
                if l.is_empty() { Some(text(p.0, "normal")) } else { parse(p.1, &l)?.into_iter().next() }
            });
            all.collect()
        }
        "text-box" => {
            if matches!(w, [c] if c.is("normal")) {
                return Some(vec![text(Word::BoxTrim, "none"), text(Word::BoxEdge, "auto")]);
            }
            let is_trim = |c: &&Cv| one(c, "text-box-trim").is_some() && !c.is("none") || c.is("none");
            let trim: Vec<&Cv> = w.iter().copied().filter(is_trim).collect();
            let edge: Vec<&Cv> = w.iter().copied().filter(|c| !is_trim(c)).collect();
            let trim = match trim[..] {
                [] => text(Word::BoxTrim, "trim-both"),
                [c] => one(c, "text-box-trim")?,
                _ => return None,
            };
            let edge =
                if edge.is_empty() { text(Word::BoxEdge, "auto") } else { text(Word::BoxEdge, &box_edge(&edge)?) };
            Some(vec![trim, edge])
        }
        "text-decoration-inset" => {
            if matches!(w, [c] if c.is("auto")) {
                return Some(vec![text(Word::InsetStart, "auto"), text(Word::InsetEnd, "auto")]);
            }
            let (a, b) = match w {
                [a] => (*a, *a),
                [a, b] => (*a, *b),
                _ => return None,
            };
            Some(vec![(Word::InsetStart, Raw::Length(length(a)?)), (Word::InsetEnd, Raw::Length(length(b)?))])
        }
        "font-synthesis" => {
            let has = |k: &str| w.iter().any(|c| c.is(k));
            let known = ["weight", "style", "small-caps", "position"];
            if !(matches!(w, [c] if c.is("none")) || w.iter().all(|c| known.iter().any(|k| c.is(k)))) {
                return None;
            }
            let of = |k: &str| if has(k) { "auto" } else { "none" };
            Some(vec![
                text(Word::FakeBold, of("weight")),
                text(Word::FakeItalic, of("style")),
                text(Word::FakeCaps, of("small-caps")),
            ])
        }
        "text-emphasis" => {
            let tint = w.iter().find_map(|c| color::parse(c).filter(|_| emphasis(&[c]).is_none()));
            let rest: Vec<&Cv> = w.iter().copied().filter(|c| emphasis(&[c]).is_some()).collect();
            if rest.len() + usize::from(tint.is_some()) != w.len() {
                return None;
            }
            let style = if rest.is_empty() { "none".into() } else { emphasis(&rest)? };
            Some(vec![text(Word::EmphasisStyle, &style), (Word::EmphasisColor, Raw::Color(tint.flatten()))])
        }
        "-webkit-text-stroke" => {
            let mut out = vec![(Word::StrokeWidth, Raw::Length(Calc::Px(0.0))), (Word::StrokeColor, Raw::Color(None))];
            for c in w {
                let (i, n) = if color::parse(c).is_some() {
                    (1, "-webkit-text-stroke-color")
                } else {
                    (0, "-webkit-text-stroke-width")
                };
                out[i] = one(c, n)?;
            }
            Some(out)
        }
        _ => None,
    }
}

/// Words from several groups, at most one of each, in the order of the groups.
fn groups(w: &[&Cv], all: &[&str]) -> Option<String> {
    let mut found = vec![None; all.len()];
    for c in w {
        let k = c.ident()?.to_ascii_lowercase();
        let i = all.iter().position(|g| g.split(' ').any(|x| x == k))?;
        if found[i].replace(k).is_some() {
            return None;
        }
    }
    let out: Vec<String> = found.into_iter().flatten().collect();
    (!out.is_empty()).then(|| out.join(" "))
}

fn alone<'k>(w: &[&Cv], all: &[&'k str]) -> Option<&'k str> {
    let [c] = w else { return None };
    all.iter().find(|k| c.is(k)).copied()
}

fn ligatures(w: &[&Cv]) -> Option<String> {
    alone(w, &["normal", "none"]).map(str::to_string).or_else(|| {
        groups(
            w,
            &[
                "common-ligatures no-common-ligatures",
                "discretionary-ligatures no-discretionary-ligatures",
                "historical-ligatures no-historical-ligatures",
                "contextual no-contextual",
            ],
        )
    })
}

fn numeric(w: &[&Cv]) -> Option<String> {
    let all = [
        "lining-nums oldstyle-nums",
        "proportional-nums tabular-nums",
        "diagonal-fractions stacked-fractions",
        "ordinal",
        "slashed-zero",
    ];
    alone(w, &["normal"]).map(str::to_string).or_else(|| groups(w, &all))
}

fn east_asian(w: &[&Cv]) -> Option<String> {
    let all = ["jis78 jis83 jis90 jis04 simplified traditional", "full-width proportional-width", "ruby"];
    alone(w, &["normal"]).map(str::to_string).or_else(|| groups(w, &all))
}

/// `"smcp" 1, "liga" off`
fn features(w: &[&Cv]) -> Option<String> {
    if alone(w, &["normal"]).is_some() {
        return Some("normal".into());
    }
    let mut out = Vec::new();
    for part in w.split(|c| **c == Cv::Comma) {
        let (Cv::Str(tag), rest) = (part.first()?, &part[1..]) else { return None };
        if tag.len() != 4 || !tag.bytes().all(|b| (0x20..0x7F).contains(&b) && b != b'"') {
            return None;
        }
        let value = match rest {
            [] => 1,
            [c] if c.is("on") => 1,
            [c] if c.is("off") => 0,
            [c] => number(c).filter(|n| *n >= 0.0 && n.fract() == 0.0)? as u16,
            _ => return None,
        };
        out.push(if value == 1 { format!("\"{tag}\"") } else { format!("\"{tag}\" {value}") });
    }
    Some(out.join(", "))
}

/// `none`, or which size of the letters and how large it shall be.
fn adjust(w: &[&Cv]) -> Option<String> {
    let (what, v) = match w {
        [c] if c.is("none") => return Some("none".into()),
        [v] => ("", v),
        [m, v] => (*["ex-height", "cap-height", "ch-width", "ic-width", "ic-height"].iter().find(|k| m.is(k))?, v),
        _ => return None,
    };
    let what = if what.is_empty() || what == "ex-height" { String::new() } else { format!("{what} ") };
    if v.is("from-font") {
        return Some(what + "from-font");
    }
    let n = number(v).filter(|n| *n >= 0.0)?;
    Some(format!("{what}{n}"))
}

fn palette(w: &[&Cv]) -> Option<String> {
    let [Cv::Ident(name)] = w else { return None };
    let known = ["normal", "light", "dark"].into_iter().find(|k| name.eq_ignore_ascii_case(k));
    known.map(str::to_string).or_else(|| name.starts_with("--").then(|| name.clone()))
}

fn box_edge(w: &[&Cv]) -> Option<String> {
    let word = |c: &Cv, all: &[&str]| all.iter().find(|k| c.is(k)).map(|k| k.to_string());
    match w {
        [c] if c.is("auto") => Some("auto".into()),
        [c] => word(c, &["text"]),
        [a, b] => {
            let (a, b) = (word(a, &["text", "cap", "ex"])?, word(b, &["text", "alphabetic"])?);
            Some(if a == "text" && b == "text" { a } else { format!("{a} {b}") })
        }
        _ => None,
    }
}

fn autospace(w: &[&Cv]) -> Option<String> {
    alone(w, &["normal", "no-autospace"]).map(str::to_string)
}

/// Whether a text stands as one letter among others from top to bottom.
pub fn is_combined(w: &Words) -> bool {
    w.get(Word::Combine) == "all" && w.get(Word::WritingMode).starts_with("vertical")
}

/// In front of the address of a picture that is there for its shape. The page
/// may only know that if the site of the picture agrees, so it is not the same
/// as one that is only shown.
pub const SHAPE: &str = "shape:";

fn math_depth(w: &[&Cv]) -> Option<String> {
    let whole = |c: &Cv| number(c).filter(|n| n.fract() == 0.0 && n.abs() < 1e6).map(|n| n as i32);
    match w {
        [c] if c.is("auto-add") => Some("auto-add".into()),
        [Cv::Func(name, args)] if name.eq_ignore_ascii_case("add") => {
            let args: Vec<&Cv> = args.iter().filter(|c| !matches!(c, Cv::Space)).collect();
            let [n] = args[..] else { return None };
            whole(n).map(|n| format!("add {n}"))
        }
        [c] => whole(c).map(|n| n.to_string()),
        _ => None,
    }
}

fn threshold(w: &[&Cv]) -> Option<String> {
    let [c] = w else { return None };
    number(c)
        .or_else(|| if let Cv::Percent(p) = c { Some(p / 100.0) } else { None })
        .map(|n| n.clamp(0.0, 1.0).to_string())
}

fn emphasis(w: &[&Cv]) -> Option<String> {
    match w {
        [c] if c.is("none") => Some("none".into()),
        [Cv::Str(s)] => Some(format!("\"{}\"", s.replace('"', "\\\""))),
        _ => {
            let k = groups(w, &["filled open", "dot circle double-circle triangle sesame"])?;
            Some(match k.strip_prefix("filled ").unwrap_or(&k) {
                "filled" => "circle".into(),
                "open" => "open circle".into(),
                k => k.into(),
            })
        }
    }
}

fn emphasis_place(w: &[&Cv]) -> Option<String> {
    let k = groups(w, &["over under", "right left"])?;
    (k.starts_with("over") || k.starts_with("under")).then(|| k.strip_suffix(" right").unwrap_or(&k).into())
}

fn paint_order(w: &[&Cv]) -> Option<String> {
    if alone(w, &["normal"]).is_some() {
        return Some("normal".into());
    }
    let mut all: Vec<String> = w.iter().map(|c| c.ident().map(str::to_ascii_lowercase)).collect::<Option<_>>()?;
    for (i, k) in all.iter().enumerate() {
        if !["fill", "stroke", "markers"].contains(&&**k) || all[..i].contains(k) {
            return None;
        }
    }
    // What follows from the rest is not said.
    let rest = |l: &[String]| ["fill", "stroke", "markers"].iter().find(|k| !l.iter().any(|x| x == *k)).copied();
    while all.len() > 1 && rest(&all[..all.len() - 1]) == all.last().map(|s| &**s) {
        all.pop();
    }
    Some(all.join(" "))
}

fn place(w: &[&Cv]) -> Option<String> {
    let one = |c: &Calc| match c {
        Calc::Px(v) => Some(format!("{v}px")),
        Calc::Pct(v) => Some(format!("{v}%")),
        _ => None,
    };
    let (x, y) = super::background::position(w)?;
    Some(format!("{} {}", one(&x)?, one(&y)?))
}

fn shift(w: &[&Cv]) -> Option<String> {
    match w {
        [c] if c.is("sub") || c.is("super") => alone(w, &["sub", "super"]).map(Into::into),
        [Cv::Percent(p)] => Some(format!("{p}%")),
        [Cv::Dim(n, u)] if matches!(u.as_str(), "px" | "em" | "ex" | "pt") => Some(format!("{n}{u}")),
        [c] => number(c).map(|n| format!("{n}px")),
        _ => None,
    }
}

fn limits(w: &[&Cv]) -> Option<String> {
    let one = |c: &&Cv| match c {
        c if c.is("auto") => Some("auto".into()),
        c => number(c).filter(|n| *n >= 1.0 && n.fract() == 0.0).map(|n| n.to_string()),
    };
    let all: Vec<String> = w.iter().map(one).collect::<Option<_>>()?;
    (1..=3).contains(&all.len()).then(|| all.join(" "))
}

fn scheme(w: &[&Cv]) -> Option<String> {
    let all: Vec<String> = w.iter().map(|c| c.ident().map(str::to_ascii_lowercase)).collect::<Option<_>>()?;
    let is_word = |k: &String| !matches!(k.as_str(), "initial" | "inherit" | "none" | "auto");
    (!all.is_empty() && all.iter().all(is_word) && (all.len() == 1 || !all.contains(&"normal".into())))
        .then(|| all.join(" "))
}

fn writing_mode(w: &[&Cv]) -> Option<String> {
    let k = alone(
        w,
        &[
            "horizontal-tb",
            "vertical-rl",
            "vertical-lr",
            "sideways-rl",
            "sideways-lr",
            "lr",
            "lr-tb",
            "rl",
            "rl-tb",
            "tb",
            "tb-rl",
        ],
    )?;
    Some(
        match k {
            "lr" | "lr-tb" | "rl" | "rl-tb" => "horizontal-tb",
            "tb" | "tb-rl" => "vertical-rl",
            k => k,
        }
        .into(),
    )
}

fn echo(w: &[&Cv]) -> Option<String> {
    let one = |c: &&Cv| match c {
        Cv::Ident(k) if k.starts_with("--") => Some(k.clone()),
        Cv::Ident(k) => Some(k.to_ascii_lowercase()),
        Cv::Comma => Some(",".into()),
        Cv::Number(n) if *n >= 1.0 => Some(n.to_string()),
        _ => None,
    };
    let all: Option<Vec<String>> = w.iter().map(one).collect();
    all.map(|l| l.join(" ").replace(" ,", ",")).filter(|t| !t.is_empty())
}

fn view_name(w: &[&Cv]) -> Option<String> {
    let [Cv::Ident(name)] = w else { return None };
    let known = ["none", "auto", "match-element"].into_iter().find(|k| name.eq_ignore_ascii_case(k));
    Some(known.map_or_else(|| name.clone(), str::to_string))
}

fn view_class(w: &[&Cv]) -> Option<String> {
    let names: Option<Vec<&str>> = w.iter().map(|c| if let Cv::Ident(n) = c { Some(&**n) } else { None }).collect();
    let names =
        names.filter(|l| !l.is_empty() && (l.len() == 1 || !l.iter().any(|n| n.eq_ignore_ascii_case("none"))))?;
    Some(if names[0].eq_ignore_ascii_case("none") { "none".into() } else { names.join(" ") })
}

fn quotes(w: &[&Cv]) -> Option<String> {
    if let Some(k) = alone(w, &["auto", "none"]) {
        return Some(k.into());
    }
    let text = |c: &&Cv| if let Cv::Str(s) = c { Some(format!("\"{}\"", s.replace('"', "\\\""))) } else { None };
    let all = w.iter().map(text).collect::<Option<Vec<_>>>()?;
    (!all.is_empty() && all.len() % 2 == 0).then(|| all.join(" "))
}

fn tab_size(w: &[&Cv]) -> Option<String> {
    let [c] = w else { return None };
    match number(c) {
        Some(n) => (n >= 0.0).then(|| n.to_string()),
        None => match length(c)? {
            Calc::Px(p) if p >= 0.0 => Some(format!("{p}px")),
            _ => None,
        },
    }
}

fn hyphen(w: &[&Cv]) -> Option<String> {
    match w {
        [c] if c.is("auto") => Some("auto".into()),
        [Cv::Str(s)] => Some(format!("\"{}\"", s.replace('"', "\\\""))),
        _ => None,
    }
}

/// The text of a value that is a string.
pub fn unquoted(value: &str) -> Option<String> {
    let inner = value.strip_prefix('"')?.strip_suffix('"')?;
    Some(inner.replace("\\\"", "\""))
}

fn caret(w: &[&Cv]) -> Option<String> {
    let [c] = w else { return None };
    if c.is("auto") { Some("auto".into()) } else { Some(color::parse(c)?.map_or("currentcolor".into(), hex)) }
}

#[cfg(test)]
mod tests {
    use super::super::syntax::words as solid;
    use super::*;

    #[test]
    fn values() {
        let of = |name: &str, v: &str| {
            let v = parse_values(v);
            let all = parse(name, &solid(&v))?;
            let one = |(w, r): (Word, Raw)| match r {
                Raw::Text(t) => format!("{}:{t}", def(w).name.rsplit('-').next().unwrap_or_default()),
                r => format!("{r:?}"),
            };
            Some(all.into_iter().map(one).collect::<Vec<_>>().join(";"))
        };
        assert_eq!(of("text-align-last", "CENTER").as_deref(), Some("last:center"));
        assert_eq!(of("text-align-last", "middle"), None);
        assert_eq!(
            of("font-feature-settings", "\"smcp\", 'liga' off, 'ss01' 3").as_deref(),
            Some("settings:\"smcp\", \"liga\" 0, \"ss01\" 3")
        );
        assert_eq!((of("font-feature-settings", "smcp"), of("font-feature-settings", "'abc' 1")), (None, None));
        assert_eq!(
            of("font-variant-numeric", "slashed-zero tabular-nums").as_deref(),
            Some("numeric:tabular-nums slashed-zero")
        );
        assert_eq!(of("font-variant-numeric", "tabular-nums proportional-nums"), None);
        let v = of("font-variant", "small-caps tabular-nums").expect("known");
        assert!(v.contains("caps:small-caps") && v.contains("numeric:tabular-nums") && v.contains("ligatures:normal"));
        assert_eq!(of("text-emphasis", "filled dot red").as_deref().map(|s| s.starts_with("style:dot;")), Some(true));
        assert_eq!(
            (of("paint-order", "stroke fill").as_deref(), of("paint-order", "stroke stroke")),
            (Some("order:stroke"), None)
        );
        assert_eq!(of("paint-order", "markers stroke").as_deref(), Some("order:markers stroke"));
        assert_eq!(of("quotes", "'«' '»' '‹' '›'").as_deref(), Some("quotes:\"«\" \"»\" \"‹\" \"›\""));
        assert_eq!(of("quotes", "'«'"), None);
    }

    #[test]
    fn lists() {
        let mut w = Words::default();
        w.set(Word::Quotes, "none");
        w.set(Word::Resize, "both");
        assert_eq!((w.get(Word::Quotes), w.get(Word::Resize), w.get(Word::Caret)), ("none", "both", "auto"));
        let c = w.for_child();
        assert_eq!((c.get(Word::Quotes), c.get(Word::Resize)), ("none", "none"));
        w.set(Word::Quotes, "auto");
        w.set(Word::Resize, "none");
        assert!(w.is_usual() && IDS.iter().enumerate().all(|(i, w)| *w as usize == i));
    }
}
