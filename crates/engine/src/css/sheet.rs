//! Style sheets: rules, media queries, cascade layers and the rule index.

use super::background::{Image, Part};
use super::color::{self, Color};
use super::frame::FramePart;
use super::motion::{Compose, Easing, Keyframe, Keyframes};
use super::property::font_width;
use super::property::{ContentPart, Declaration, Property, parse_declaration};
use super::selector::{Names, Needs, Pseudo, Reach, Selector, Sharing, Traits, nested, parse_list, split};
use super::syntax::{Cv, parse_values, scan_until, split_commas, strip_comments, words};
use super::values::{Calc, UnitContext, length};
use crate::fast::HashMap;
use crate::text::Cut;
use std::sync::Arc;
use url::Url;

#[derive(Debug)]
pub struct Rule {
    pub selectors: Vec<Selector>,
    /// Shared with all rules that say the same, which are many.
    pub declarations: Arc<[Declaration]>,
    /// Index into [`Stylesheet::media`].
    media: Option<u32>,
    /// Index into [`Stylesheet::containers`].
    container: Option<u32>,
    /// Cascade layer; unlayered rules win and use `u16::MAX`.
    pub layer: u16,
    pub has_important: bool,
}

#[derive(Debug)]
struct Media {
    query: MediaQuery,
    parent: Option<u32>,
}

/// The size of an element that rules for what is in it may ask for.
#[derive(Clone, Debug, PartialEq)]
pub struct Room {
    pub size: Viewport,
    /// Its height may be asked for as well.
    pub has_height: bool,
    pub names: Arc<[Box<str>]>,
}

/// An `@container` rule.
#[derive(Debug)]
struct Container {
    name: Option<Box<str>>,
    query: MediaQuery,
    needs_height: bool,
    parent: Option<u32>,
}

impl Container {
    fn parse(src: &str, parent: Option<u32>) -> Container {
        let src = src.trim();
        let end = src.find(|c: char| !super::syntax::is_name_char(c)).unwrap_or(src.len());
        let (name, rest) = src.split_at(end);
        // `not (…)` begins with a word as well.
        let is_name = !name.is_empty() && !name.eq_ignore_ascii_case("not") && !rest.starts_with('(');
        let (name, rest) = if is_name { (Some(name.into()), rest) } else { (None, src) };
        let rest = rest.to_ascii_lowercase().replace("inline-size", "width").replace("block-size", "height");
        let needs_height = ["height", "orientation", "aspect-ratio"].iter().any(|w| rest.contains(w));
        // Questions about styles have no answer yet.
        let query = if rest.contains("style(") { MediaQuery::Const(false) } else { MediaQuery::parse(&rest) };
        Container { name, query, needs_height, parent }
    }
}

/// What is around a rule in its sheet.
#[derive(Clone, Default)]
struct Place {
    media: Option<u32>,
    container: Option<u32>,
    layer: Option<u16>,
    layer_name: String,
    /// The selectors of the rule it is in.
    parents: Option<Vec<String>>,
    /// These are the roots of an `@scope`, which ends at such elements.
    scope: Option<String>,
}

/// The selectors of a rule in an `@scope`.
fn scoped(prelude: &str, roots: &[String], limit: &str) -> Vec<String> {
    let mut out = nested(&prelude.replace(":scope", "&"), roots);
    if !limit.is_empty() {
        let ends = roots.iter().map(|r| format!("{r} :is({limit}), {r} :is({limit}) *")).collect::<Vec<_>>().join(",");
        out.iter_mut().filter(|s| !s.contains("::")).for_each(|s| *s += &format!(":not(:where({ends}))"));
    }
    out
}

/// Parsed sheet, shared by every tab that uses the same bytes.
#[derive(Debug, Default)]
pub struct Stylesheet {
    pub rules: Vec<Rule>,
    media: Vec<Media>,
    /// Some lengths are parts of the size of a container.
    measures: bool,
    containers: Vec<Container>,
    /// `@import`ed URLs with their media query.
    pub imports: Vec<(String, MediaQuery)>,
    layers: Vec<String>,
    index: Index,
    source_len: usize,
    /// All pseudo-elements that its rules are for, see `Pseudo::bit`.
    pub parts: u32,
    /// Selectors that reach out of their tree or into another one.
    pub crossing: Vec<(u32, u16)>,
    /// Selectors with `:hover` or `:focus`, as `(rule, selector)`.
    dynamic: Vec<(u32, u16)>,
    pub fonts: Vec<FontFace>,
    pub keyframes: Vec<(Box<str>, Arc<Keyframes>)>,
    /// `@position-try` rules with their declarations.
    pub tries: Vec<(Box<str>, Declarations)>,
    pub palettes: Vec<Palette>,
    /// `@counter-style` rules: the name and what is inside.
    pub numbers: Vec<(Box<str>, Box<str>)>,
    /// Something in here moves by itself or when it changes.
    pub moves: bool,
    /// Registered custom properties.
    pub registered: Vec<Registered>,
    pub traits: Traits,
    /// Only while it is read: where addresses begin, and what was read already.
    base: Option<Url>,
    known: HashMap<Box<str>, Arc<[Declaration]>>,
}

/// Names and values as they are written.
pub type Declarations = Vec<(Box<str>, Box<str>)>;

/// An `@property` rule.
#[derive(Clone, Debug, PartialEq)]
pub struct Registered {
    pub name: Box<str>,
    pub initial: Option<Arc<str>>,
    pub inherits: bool,
}

/// An `@font-face` rule.
#[derive(Clone, Debug, PartialEq)]
pub struct FontFace {
    /// Lower case.
    pub family: Arc<str>,
    /// As it was written, and `font-display`.
    pub name: Arc<str>,
    pub display: Arc<str>,
    pub cut: Cut,
    /// Characters the file is good for; empty means all.
    pub ranges: Vec<(u32, u32)>,
    /// Absolute addresses in order of preference.
    pub sources: Vec<String>,
}

/// One selector of a rule, with what is asked first.
#[derive(Debug)]
struct Candidate {
    rule: u32,
    selector: u16,
    pseudo: Option<Pseudo>,
    needs: Needs,
}

/// Selectors by the key of the rightmost compound.
#[derive(Debug, Default)]
struct Index {
    named: HashMap<u64, Vec<Candidate>>,
    any: Vec<Candidate>,
}

/// The environment media queries are evaluated against.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MediaQuery {
    Const(bool),
    MinWidth(f32),
    MaxWidth(f32),
    MinHeight(f32),
    MaxHeight(f32),
    Landscape(bool),
    /// Whether the user likes dark pages.
    Dark(bool),
    /// The width of the screen, or its height: from and to.
    Screen {
        tall: bool,
        from: f32,
        to: f32,
    },
    /// How many times wider than high the page is, or the screen.
    Ratio {
        screen: bool,
        from: f32,
        to: f32,
    },
    /// Device pixels for one of the page.
    Density {
        from: f32,
        to: f32,
    },
    Not(Box<MediaQuery>),
    All(Vec<MediaQuery>),
    Any(Vec<MediaQuery>),
}

impl MediaQuery {
    pub fn parse(src: &str) -> MediaQuery {
        if src.trim().is_empty() {
            return MediaQuery::Const(true);
        }
        let v = parse_values(src);
        MediaQuery::Any(split_commas(&v).map(one_query).collect())
    }

    pub fn matches(&self, v: Viewport) -> bool {
        match self {
            MediaQuery::Const(b) => *b,
            MediaQuery::MinWidth(w) => v.width >= *w,
            MediaQuery::MaxWidth(w) => v.width <= *w,
            MediaQuery::MinHeight(h) => v.height >= *h,
            MediaQuery::MaxHeight(h) => v.height <= *h,
            MediaQuery::Landscape(l) => (v.width >= v.height) == *l,
            MediaQuery::Dark(d) => super::color::prefers_dark() == *d,
            MediaQuery::Screen { tall, from, to } => {
                let (w, h) = crate::page::screen().unwrap_or((v.width, v.height + 80.0));
                (*from..=*to).contains(&if *tall { h } else { w })
            }
            MediaQuery::Ratio { screen, from, to } => {
                let known = crate::page::screen().filter(|_| *screen);
                let (w, h) = known.unwrap_or((v.width, v.height));
                w >= from * h - 0.01 && w <= to * h + 0.01
            }
            MediaQuery::Density { from, to } => {
                let d = crate::page::density();
                d >= from - 0.001 && d <= to + 0.001
            }
            MediaQuery::Not(q) => !q.matches(v),
            MediaQuery::All(q) => q.iter().all(|q| q.matches(v)),
            MediaQuery::Any(q) => q.iter().any(|q| q.matches(v)),
        }
    }
}

fn media_length(v: &Cv) -> Option<f32> {
    // Relative units in media queries refer to the initial font size.
    let u = UnitContext::new(16.0, 16.0, 0.0, 0.0);
    length(v).map(|c: Calc| c.compute(&u).resolve(0.0))
}

fn one_query(v: &[Cv]) -> MediaQuery {
    let w = words(v);
    let mut all = Vec::new();
    let mut any: Vec<MediaQuery> = Vec::new();
    let (mut negate_all, mut negate_next) = (false, false);
    for (i, c) in w.iter().enumerate() {
        let q = match c {
            Cv::Ident(k) => match k.to_ascii_lowercase().as_str() {
                "and" | "only" => continue,
                "or" => {
                    any.push(MediaQuery::All(std::mem::take(&mut all)));
                    continue;
                }
                "not" => {
                    // `not screen and …` negates everything, `not (…)` one feature.
                    if matches!(w.get(i + 1), Some(Cv::Ident(_))) {
                        negate_all = true
                    } else {
                        negate_next = true
                    }
                    continue;
                }
                "all" | "screen" => MediaQuery::Const(true),
                _ => MediaQuery::Const(false),
            },
            Cv::Paren(inner) => feature(inner),
            _ => MediaQuery::Const(false),
        };
        all.push(if std::mem::take(&mut negate_next) { MediaQuery::Not(Box::new(q)) } else { q });
    }
    let mut q = MediaQuery::All(all);
    if !any.is_empty() {
        any.push(q);
        q = MediaQuery::Any(any);
    }
    if negate_all { MediaQuery::Not(Box::new(q)) } else { q }
}

fn feature(v: &[Cv]) -> MediaQuery {
    let w = words(v);
    if w.iter().any(|c| matches!(c, Cv::Paren(_))) {
        return one_query(v);
    }
    let Some(colon) = w.iter().position(|c| **c == Cv::Delim(':')) else {
        if w.iter().any(|c| matches!(c, Cv::Delim('<' | '>' | '='))) {
            return range(&w);
        }
        // Boolean context.
        return MediaQuery::Const(matches!(
            w.first().and_then(|c| c.ident()),
            Some(
                "color"
                    | "width"
                    | "height"
                    | "aspect-ratio"
                    | "device-width"
                    | "device-height"
                    | "orientation"
                    | "resolution"
                    | "hover"
                    | "pointer"
                    | "any-hover"
                    | "any-pointer"
                    | "scripting"
                    | "update"
                    | "color-gamut"
                    | "dynamic-range"
                    | "display-mode"
                    | "overflow-block"
                    | "overflow-inline"
                    | "prefers-color-scheme"
            )
        ));
    };
    let name = w.first().and_then(|c| c.ident()).unwrap_or_default().to_ascii_lowercase();
    let Some(value) = w.get(colon + 1) else { return MediaQuery::Const(false) };
    let base = name.trim_start_matches("-webkit-");
    let (name, bound) = match (base.strip_prefix("min-"), base.strip_prefix("max-")) {
        (Some(n), _) => (n, 1),
        (_, Some(n)) => (n, -1),
        _ => (base, 0),
    };
    if let Some(v) = measure(name, &w[colon + 1..]) {
        let (from, to) = match bound {
            1 => (v, f32::INFINITY),
            -1 => (f32::NEG_INFINITY, v),
            _ => (v, v),
        };
        return between(name, from, to);
    }
    if bound != 0 {
        return MediaQuery::Const(false);
    }
    MediaQuery::Const(match name {
        "orientation" => return MediaQuery::Landscape(value.is("landscape")),
        "prefers-color-scheme" if value.is("dark") || value.is("light") => return MediaQuery::Dark(value.is("dark")),
        "prefers-reduced-motion" | "prefers-contrast" | "prefers-reduced-transparency" | "prefers-reduced-data" => {
            value.is("no-preference")
        }
        "forced-colors" | "inverted-colors" => value.is("none"),
        "hover" | "any-hover" => value.is("hover"),
        "pointer" | "any-pointer" => value.is("fine"),
        "scripting" => value.is("enabled"),
        "color-gamut" => value.is("srgb"),
        "dynamic-range" | "video-dynamic-range" => value.is("standard"),
        "display-mode" => value.is("browser"),
        "update" => value.is("fast"),
        "overflow-block" | "overflow-inline" => value.is("scroll"),
        "scan" => value.is("progressive"),
        _ => false,
    })
}

/// The value of a feature that can be more or less.
fn measure(name: &str, v: &[&Cv]) -> Option<f32> {
    let number = |v: &Cv| if let Cv::Number(n) = v { Some(*n) } else { None };
    let first = v.first()?;
    match name {
        "width" | "height" | "device-width" | "device-height" => media_length(first),
        "aspect-ratio" | "device-aspect-ratio" => {
            let below = if v.get(1).is_some_and(|c| **c == Cv::Slash) { number(v.get(2)?)? } else { 1.0 };
            Some(number(first)? / below)
        }
        "resolution" => match first {
            Cv::Dim(n, unit) => Some(match unit.to_ascii_lowercase().as_str() {
                "dppx" | "x" => *n,
                "dpi" => n / 96.0,
                "dpcm" => n * 2.54 / 96.0,
                _ => return None,
            }),
            Cv::Ident(i) if i.eq_ignore_ascii_case("infinite") => Some(f32::INFINITY),
            _ => None,
        },
        "device-pixel-ratio" | "color" | "color-index" | "monochrome" | "grid" => number(first),
        _ => None,
    }
}

/// Whether such a feature lies in this range, with both ends.
fn between(name: &str, from: f32, to: f32) -> MediaQuery {
    let known = |v: f32| MediaQuery::Const((from..=to).contains(&v));
    match name {
        "width" => MediaQuery::All(vec![MediaQuery::MinWidth(from), MediaQuery::MaxWidth(to)]),
        "height" => MediaQuery::All(vec![MediaQuery::MinHeight(from), MediaQuery::MaxHeight(to)]),
        "device-width" | "device-height" => {
            MediaQuery::Screen { tall: name == "device-height", from: from - 0.01, to: to + 0.01 }
        }
        "aspect-ratio" => MediaQuery::Ratio { screen: false, from, to },
        "device-aspect-ratio" => MediaQuery::Ratio { screen: true, from, to },
        "resolution" | "device-pixel-ratio" => MediaQuery::Density { from, to },
        "color" => known(8.0),
        "color-index" | "monochrome" | "grid" => known(0.0),
        _ => MediaQuery::Const(false),
    }
}

/// `(width >= 40em)` and `(400px <= width < 700px)`.
fn range(w: &[&Cv]) -> MediaQuery {
    // Between the signs stands a name or a value.
    let mut operands: Vec<Vec<&Cv>> = vec![Vec::new()];
    let mut ops: Vec<(bool, bool)> = Vec::new(); // (less, or_equal)
    for c in w {
        match c {
            Cv::Delim('=') if operands.last().is_some_and(|o| o.is_empty()) && !ops.is_empty() => {
                ops.last_mut().into_iter().for_each(|o| o.1 = true);
            }
            Cv::Delim(d @ ('<' | '>' | '=')) => {
                ops.push((*d == '<', *d == '='));
                operands.push(Vec::new());
                if *d == '=' {
                    // The same as both.
                    return match (
                        operands[0].first().and_then(|c| c.ident()),
                        w.iter().position(|c| **c == Cv::Delim('=')),
                    ) {
                        (Some(n), Some(at)) => {
                            measure(n, &w[at + 1..]).map_or(MediaQuery::Const(false), |v| between(n, v, v))
                        }
                        _ => MediaQuery::Const(false),
                    };
                }
            }
            _ => operands.last_mut().into_iter().for_each(|o| o.push(c)),
        }
    }
    let name = |o: &[&Cv]| o.first().and_then(|c| c.ident()).map(|n| n.to_ascii_lowercase());
    let mut all = Vec::new();
    for (i, (less, eq)) in ops.iter().enumerate() {
        let (a, b) = (&operands[i], &operands[i + 1]);
        // Normalize to `feature OP value`.
        let (name, value, less) = match (name(a), name(b)) {
            (Some(n), _) => (n, b, *less),
            (_, Some(n)) => (n, a, !less),
            _ => return MediaQuery::Const(false),
        };
        let Some(v) = measure(&name, value) else { return MediaQuery::Const(false) };
        let step = if *eq { 0.0 } else { 0.01 };
        all.push(if less {
            between(&name, f32::NEG_INFINITY, v - step)
        } else {
            between(&name, v + step, f32::INFINITY)
        });
    }
    MediaQuery::All(all)
}

/// The condition of an `@supports` rule.
pub fn supports_text(condition: &str) -> bool {
    supports(condition, 0)
}

fn supports(src: &str, depth: u32) -> bool {
    let mut rest = src.trim_start();
    let mut result: Option<bool> = None;
    let (mut or, mut not) = (false, false);
    while !rest.is_empty() && depth < 32 {
        let word = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).unwrap_or(rest.len());
        let (name, after) = (rest[..word].to_ascii_lowercase(), &rest[word..]);
        if !after.starts_with('(') || matches!(&*name, "not" | "and" | "or") {
            match name.as_str() {
                "not" => not = true,
                "or" => or = true,
                "and" => or = false,
                _ => return false,
            }
            rest = after.trim_start();
            continue;
        }
        let end = scan_until(after, 1, b")");
        let inside = after[1..end].trim();
        let value = match name.as_str() {
            "" => match inside.split_once(':') {
                Some((n, v)) if !n.trim().contains([' ', '(']) => supports_declaration(n.trim(), v.trim()),
                _ => supports(inside, depth + 1),
            },
            "selector" => parse_list(inside).is_some_and(|l| l.len() == 1),
            "font-format" => matches!(inside, "woff2" | "woff" | "opentype" | "truetype"),
            "font-tech" => matches!(inside, "variations" | "features-opentype"),
            _ => false,
        };
        let value = value != std::mem::take(&mut not);
        result = Some(match result {
            None => value,
            Some(r) if or => r || value,
            Some(r) => r && value,
        });
        rest = after.get(end + 1..).unwrap_or_default().trim_start();
    }
    result.unwrap_or(false)
}

/// Whether a declaration would do something here.
pub fn supports_declaration(name: &str, value: &str) -> bool {
    /// They change nothing that could be seen with a mouse on a screen.
    const NEEDLESS: [&str; 2] = ["-webkit-tap-highlight-color", "-webkit-font-smoothing"];
    let name = name.to_ascii_lowercase();
    let value = value.rsplit_once('!').filter(|v| v.1.trim() == "important").map_or(value, |v| v.0).trim();
    if name.starts_with("--") && name.len() > 2 {
        return true;
    }
    let is_new = |c: &Cv| c.is("masonry");
    if value.is_empty() || parse_values(value).iter().any(is_new) {
        return false;
    }
    let is_wide =
        matches!(value.to_ascii_lowercase().as_str(), "inherit" | "initial" | "unset" | "revert" | "revert-layer");
    NEEDLESS.contains(&&*name)
        || is_wide && crate::script::style::is_property(&name)
        || !parse_declaration(&name, value).is_empty()
}

/// Parses the inside of `{ … }` or a `style` attribute.
pub fn parse_declarations(src: &str) -> Vec<Declaration> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < src.len() {
        let end = scan_until(src, pos, b";");
        if let Some((name, value)) = src[pos..end].split_once(':') {
            let name = name.trim();
            let mut value = value.trim();
            let mut important = false;
            if let Some(i) = value.rfind('!')
                && value[i + 1..].trim().eq_ignore_ascii_case("important")
            {
                important = true;
                value = value[..i].trim_end();
            }
            let lower;
            let name = if name.starts_with("--") {
                name
            } else {
                lower = name.to_ascii_lowercase();
                &lower
            };
            out.extend(parse_declaration(name, value).into_iter().map(|property| Declaration { property, important }));
        }
        pos = end + 1;
    }
    out.shrink_to_fit();
    out
}

/// Colours for fonts that bring some themselves: `@font-palette-values`.
#[derive(Clone, Debug, PartialEq)]
pub struct Palette {
    pub name: Box<str>,
    pub families: Vec<Box<str>>,
    pub base: Base,
    /// Other colours in some places.
    pub changes: Vec<(u16, Color)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Base {
    Light,
    Dark,
    Number(u16),
}

fn palette(name: &str, body: &str) -> Option<Palette> {
    if !name.starts_with("--") {
        return None;
    }
    let mut p = Palette { name: name.into(), families: Vec::new(), base: Base::Number(0), changes: Vec::new() };
    for d in body.split(';') {
        let Some((name, value)) = d.split_once(':') else { continue };
        let v = parse_values(value);
        match name.trim().to_ascii_lowercase().as_str() {
            "font-family" => {
                let name = |part: &[Cv]| match words(part)[..] {
                    [Cv::Str(s)] => s.to_lowercase().into(),
                    ref w => w.iter().filter_map(|c| c.ident()).collect::<Vec<_>>().join(" ").to_lowercase().into(),
                };
                p.families = split_commas(&v).map(name).collect();
            }
            "base-palette" => match words(&v)[..] {
                [c] if c.is("light") => p.base = Base::Light,
                [c] if c.is("dark") => p.base = Base::Dark,
                [Cv::Number(n)] if *n >= 0.0 && n.fract() == 0.0 => p.base = Base::Number(*n as u16),
                _ => {}
            },
            "override-colors" => {
                let one = |part: &[Cv]| match words(part)[..] {
                    [Cv::Number(n), c] if *n >= 0.0 && n.fract() == 0.0 => Some((*n as u16, color::parse(c)??)),
                    _ => None,
                };
                if let Some(all) = split_commas(&v).map(one).collect() {
                    p.changes = all;
                }
            }
            _ => {}
        }
    }
    (!p.families.is_empty()).then_some(p)
}

fn font_face(body: &str) -> Option<FontFace> {
    let (family, name, display) = ("".into(), "".into(), "auto".into());
    let mut f = FontFace { family, name, display, cut: Cut::PLAIN, ranges: Vec::new(), sources: Vec::new() };
    let mut pos = 0;
    while pos < body.len() {
        let end = scan_until(body, pos, b";");
        let decl = &body[pos..end];
        pos = end + 1;
        let Some((name, value)) = decl.split_once(':') else { continue };
        let v = parse_values(value);
        match name.trim().to_ascii_lowercase().as_str() {
            "font-family" => {
                let name = match v.first()? {
                    Cv::Str(s) => s.clone(),
                    _ => words(&v).iter().filter_map(|c| c.ident()).collect::<Vec<_>>().join(" "),
                };
                f.family = name.to_lowercase().into();
                f.name = name.as_str().into();
            }
            "font-display" => f.display = value.trim().to_ascii_lowercase().into(),
            "font-weight" => {
                let one = |c: &Cv| match c {
                    Cv::Number(n) => Some(n.clamp(1.0, 1000.0) as u16),
                    c if c.is("bold") => Some(700),
                    c if c.is("normal") => Some(400),
                    _ => None,
                };
                let w: Vec<u16> = words(&v).into_iter().filter_map(one).collect();
                if let (Some(a), Some(b)) = (w.first(), w.last()) {
                    f.cut.weight = (*a.min(b), *a.max(b));
                }
            }
            "font-stretch" | "font-width" => {
                let w: Vec<f32> = words(&v).into_iter().filter_map(font_width).collect();
                if let (Some(a), Some(b)) = (w.first(), w.last()) {
                    f.cut.width = (a.min(*b), a.max(*b));
                }
            }
            "font-style" => f.cut.italic = v.first().is_some_and(|c| c.is("italic") || c.is("oblique")),
            // `U+0-FF, U+131, U+4??`; the tokenizer is no help with these.
            "unicode-range" => {
                for r in value.split(',') {
                    let Some(r) = r.trim().get(2..).filter(|_| r.trim().is_ascii()) else { continue };
                    let (a, b) = r.split_once('-').unwrap_or((r, r));
                    let hex = |s: &str, fill: &str| u32::from_str_radix(&s.replace('?', fill), 16).ok();
                    if let (Some(a), Some(b)) = (hex(a, "0"), hex(b, "F")) {
                        f.ranges.push((a, b));
                    }
                }
            }
            "src" => {
                f.sources.clear();
                for s in split_commas(&v) {
                    let format = s.iter().find_map(|c| match c {
                        Cv::Func(n, a) if n == "format" => match a.first()? {
                            Cv::Str(s) | Cv::Ident(s) => Some(s.to_ascii_lowercase()),
                            _ => None,
                        },
                        _ => None,
                    });
                    let known = format
                        .is_none_or(|f| ["woff2", "woff", "truetype", "opentype"].iter().any(|k| f.starts_with(k)));
                    if let Some(Cv::Url(u)) = s.first()
                        && known
                    {
                        f.sources.push(u.clone());
                    }
                }
            }
            _ => {}
        }
    }
    // The compact format first, whatever the order in the sheet is.
    f.sources.sort_by_key(|s| !s.contains(".woff2"));
    (!f.family.is_empty() && !f.sources.is_empty()).then_some(f)
}

/// `from { … } 50%, 60% { … }`
fn keyframes(body: &str) -> Keyframes {
    let mut out: Keyframes = Vec::new();
    let mut pos = 0;
    while pos < body.len() && out.len() < 1000 {
        let open = scan_until(body, pos, b"{}");
        if body.as_bytes().get(open) != Some(&b'{') {
            break;
        }
        let close = scan_until(body, open + 1, b"}");
        let places = body[pos..open].split(',').filter_map(|p| match p.trim() {
            p if p.eq_ignore_ascii_case("from") => Some(0.0),
            p if p.eq_ignore_ascii_case("to") => Some(1.0),
            p => p.strip_suffix('%')?.trim().parse().ok().map(|v: f32| v / 100.0).filter(|v| (0.0..=1.0).contains(v)),
        });
        let (mut easing, mut how) = (None, None);
        let mut values: Vec<(Box<str>, Box<str>)> = Vec::new();
        let inner = &body[open + 1..close];
        let mut at = 0;
        while at < inner.len() {
            let end = scan_until(inner, at, b";");
            if let Some((name, value)) = inner[at..end].split_once(':') {
                let (name, value) = (name.trim(), value.trim());
                let name = if name.starts_with("--") { name.to_string() } else { name.to_ascii_lowercase() };
                if name.ends_with("animation-timing-function") {
                    easing = parse_values(value).first().and_then(Easing::parse);
                } else if name == "animation-composition" {
                    how = Compose::parse(value);
                } else if !value.ends_with("!important") {
                    values.push((name.into(), value.into()));
                }
            }
            at = end + 1;
        }
        for at in places {
            match out.iter_mut().find(|k| k.at == at) {
                Some(k) => {
                    k.values.extend(values.iter().cloned());
                    k.easing = easing.clone().or(k.easing.take());
                    k.how = how.or(k.how);
                }
                None => out.push(Keyframe { at, easing: easing.clone(), how, values: values.clone() }),
            }
        }
        pos = close + 1;
    }
    out.sort_by(|a, b| a.at.total_cmp(&b.at));
    out
}

/// The value with whole addresses in each `url()`, if there is any.
fn with_whole_urls(value: &str, base: &Url) -> Option<String> {
    let mut out = String::new();
    let mut rest = value;
    while let Some(at) = rest.find("url(") {
        let (before, after) = rest.split_at(at + 4);
        out.push_str(before);
        let after = after.trim_start();
        let quote = after.chars().next().filter(|c| matches!(c, '"' | '\''));
        let inside = &after[quote.map_or(0, char::len_utf8)..];
        let end = inside.find(quote.unwrap_or(')')).unwrap_or(inside.len());
        let (url, tail) = (inside[..end].trim(), &inside[end..]);
        let is_whole = url.starts_with(['#', '\\']) || url.starts_with("data:") || url.is_empty();
        let new = if is_whole { None } else { base.join(url).ok() };
        out.extend(quote);
        out.push_str(new.as_ref().map_or(url, Url::as_str));
        rest = tail;
    }
    (!out.is_empty()).then(|| out + rest)
}

/// Whether units such as `cqw` are used.
fn measures(src: &str) -> bool {
    let is_unit = |at: usize| {
        let end = src.get(at + 2..).unwrap_or_default();
        let after = src[..at].ends_with(|c: char| c.is_ascii_digit() || c == '.');
        after && ["w", "h", "i", "b", "min", "max"].iter().any(|u| end.starts_with(u))
    };
    src.match_indices("cq").any(|(at, _)| is_unit(at))
}

impl Stylesheet {
    /// `base` is what relative addresses inside the sheet refer to.
    pub fn parse(src: &str, base: Option<&Url>) -> Stylesheet {
        let src = strip_comments(src.trim_start_matches('\u{feff}'));
        let mut s =
            Stylesheet { source_len: src.len(), measures: measures(&src), base: base.cloned(), ..Default::default() };
        let sharing = Sharing::new();
        s.block(&src, &Place::default(), 0);
        drop(sharing);
        s.rules.shrink_to_fit();
        if let Some(base) = s.base.take() {
            for f in s.fonts.iter_mut().flat_map(|f| &mut f.sources) {
                if let Ok(full) = base.join(f) {
                    *f = full.into();
                }
            }
        }
        s.known = HashMap::default();
        s.build_index();
        s
    }

    fn layer(&mut self, name: &str) -> u16 {
        let i = self.layers.iter().position(|l| l == name).unwrap_or_else(|| {
            self.layers.push(name.to_string());
            self.layers.len() - 1
        });
        i.min(u16::MAX as usize - 1) as u16
    }

    /// Rules one after the other.
    fn block(&mut self, src: &str, place: &Place, depth: u32) {
        if depth > 16 {
            return;
        }
        let mut pos = 0;
        while pos < src.len() {
            let end = scan_until(src, pos, b"{;}");
            let prelude = src[pos..end].trim();
            // `<!--` and `-->` may wrap old inline sheets.
            let prelude = prelude.trim_start_matches("<!--").trim_start_matches("-->").trim();
            if src.as_bytes().get(end) != Some(&b'{') {
                self.statement(prelude, place.media);
                pos = end + 1;
                continue;
            }
            let close = scan_until(src, end + 1, b"}");
            let body = &src[end + 1..close];
            pos = close + 1;
            match prelude.strip_prefix('@') {
                Some(at) => self.at_rule(at, body, place, depth),
                None => self.style_rule(prelude, body, place, depth),
            }
        }
    }

    /// What is inside of a rule: declarations for the elements it is about,
    /// and more rules.
    fn inside(&mut self, src: &str, place: &Place, depth: u32) {
        let Some(parents) = &place.parents else { return self.block(src, place, depth) };
        if depth > 16 {
            return;
        }
        if !src.contains('{') {
            return self.rule(parents, src, place);
        }
        let (mut pos, mut own) = (0, 0);
        while pos < src.len() {
            let end = scan_until(src, pos, b"{;}");
            let prelude = src[pos..end].trim();
            // Values of custom properties may have braces.
            if src.as_bytes().get(end) != Some(&b'{') || prelude.starts_with("--") && prelude.contains(':') {
                pos = scan_until(src, pos, b";") + 1;
                continue;
            }
            // In the order in which they are written.
            self.rule(parents, &src[own..pos.min(src.len())], place);
            let close = scan_until(src, end + 1, b"}");
            let body = &src[end + 1..close];
            match prelude.strip_prefix('@') {
                Some(at) => self.at_rule(at, body, place, depth),
                None => {
                    let selectors = match &place.scope {
                        Some(limit) => scoped(prelude, parents, limit),
                        None => nested(prelude, parents),
                    };
                    let place = Place { parents: Some(selectors), scope: None, ..place.clone() };
                    self.inside(body, &place, depth + 1);
                }
            }
            pos = close + 1;
            own = pos;
        }
        self.rule(parents, src.get(own..).unwrap_or_default(), place);
    }

    fn at_rule(&mut self, at: &str, body: &str, place: &Place, depth: u32) {
        let split = at.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).unwrap_or(at.len());
        let (name, args) = at.split_at(split);
        match name.to_ascii_lowercase().as_str() {
            "media" => {
                self.media.push(Media { query: MediaQuery::parse(args), parent: place.media });
                let media = Some(self.media.len() as u32 - 1);
                self.inside(body, &Place { media, ..place.clone() }, depth + 1);
            }
            "container" => {
                self.containers.push(Container::parse(args, place.container));
                let container = Some(self.containers.len() as u32 - 1);
                self.inside(body, &Place { container, ..place.clone() }, depth + 1);
            }
            "supports" => {
                if supports_text(args) {
                    self.inside(body, place, depth + 1);
                }
            }
            "scope" => {
                let args = args.trim();
                let list = |s: &str| {
                    let s = s.trim().strip_prefix('(')?;
                    let end = scan_until(s, 0, b")");
                    Some((s[..end].trim().to_string(), s.get(end + 1..).unwrap_or_default().trim().to_string()))
                };
                let (roots, rest) = list(args).unwrap_or_default();
                if roots.is_empty() || place.parents.is_some() {
                    return self.inside(body, place, depth + 1);
                }
                let limit = rest.strip_prefix("to").and_then(list).unwrap_or_default().0;
                // They do not make a selector stronger.
                let parents = Some(vec![format!(":where({roots})")]);
                self.inside(body, &Place { parents, scope: Some(limit), ..place.clone() }, depth + 1);
            }
            "layer" => {
                let args = args.trim();
                let mut full = if args.is_empty() { format!("#{}", self.layers.len()) } else { args.to_string() };
                if !place.layer_name.is_empty() {
                    full = format!("{}.{full}", place.layer_name);
                }
                let layer = Some(self.layer(&full));
                self.inside(body, &Place { layer, layer_name: full, ..place.clone() }, depth + 1);
            }
            "property" => {
                let field = |name: &str| {
                    let of = |d: &str| {
                        d.split_once(':').filter(|(n, _)| n.trim() == name).map(|(_, v)| v.trim().to_string())
                    };
                    body.split(';').find_map(of)
                };
                self.registered.push(Registered {
                    name: args.trim().into(),
                    initial: field("initial-value").map(Into::into),
                    inherits: field("inherits").as_deref() != Some("false"),
                });
            }
            "font-face" => self.fonts.extend(font_face(body)),
            "position-try" => {
                let one = |d: &str| {
                    let (name, value) = d.split_once(':')?;
                    let (name, value) = (name.trim().to_ascii_lowercase(), value.trim());
                    let is_good = super::anchor::may_try(&name) && !value.ends_with("!important");
                    is_good.then(|| (name.into(), value.into()))
                };
                self.tries.push((args.trim().into(), body.split(';').filter_map(one).collect()));
            }
            "font-palette-values" => self.palettes.extend(palette(args.trim(), body)),
            "counter-style" => self.numbers.push((args.trim().into(), body.trim().into())),
            "keyframes" | "-webkit-keyframes" => {
                let name = args.trim().trim_matches(['"', '\'']);
                self.keyframes.push((name.into(), Arc::new(keyframes(body))));
            }
            _ => {}
        }
    }

    /// What is between the brackets of a rule.
    fn block_of(&mut self, body: &str) -> Arc<[Declaration]> {
        let body = body.trim();
        if let Some(d) = self.known.get(body) {
            return d.clone();
        }
        let mut all = parse_declarations(body);
        if let Some(base) = &self.base {
            Self::resolve_urls(&mut all, base);
        }
        let all: Arc<[Declaration]> = all.into();
        self.known.insert(body.into(), all.clone());
        all
    }

    fn resolve_urls(all: &mut [Declaration], base: &Url) {
        for d in all {
            // Nobody will know later where these came from.
            if let Property::Custom(_, v) = &mut d.property
                && let Some(new) = with_whole_urls(v, base)
            {
                *v = new.into();
            }
            if let Property::Unresolved(_, v) = &mut d.property
                && let Some(new) = with_whole_urls(v, base)
            {
                *v = new.into();
            }
            let images = match &mut d.property {
                Property::Layers { part: Part::Images(images), .. } => &mut images[..],
                Property::Frame(p) => match &mut **p {
                    FramePart::Source(image) => std::slice::from_mut(image),
                    _ => &mut [],
                },
                _ => &mut [],
            };
            for i in images {
                if let Image::Url(u) = i
                    && !u.starts_with("data:")
                    && let Ok(full) = base.join(u)
                {
                    *i = Image::Url(full.as_str().into());
                }
            }
        }
    }

    fn statement(&mut self, s: &str, media: Option<u32>) {
        if let Some(names) = s.strip_prefix("@layer") {
            for n in names.split(',') {
                self.layer(n.trim());
            }
        } else if let Some(rest) = s.strip_prefix("@import") {
            let v = parse_values(rest);
            let url = match v.first() {
                Some(Cv::Url(u) | Cv::Str(u)) => u.clone(),
                _ => return,
            };
            let tail = &rest[scan_until(rest.trim_start(), 1, b" ").min(rest.len())..];
            let query = if tail.trim_start().starts_with(['(', 's', 'a', 'p', 'n', 'o']) {
                MediaQuery::parse(tail)
            } else {
                MediaQuery::Const(true)
            };
            if media.is_none() {
                self.imports.push((url, query));
            }
        }
    }

    fn style_rule(&mut self, prelude: &str, body: &str, place: &Place, depth: u32) {
        if body.contains('{') {
            // Rules in it mean the elements of this one.
            let place = Place { parents: Some(split(prelude)), ..place.clone() };
            return self.inside(body, &place, depth + 1);
        }
        if let Some(selectors) = parse_list(prelude) {
            self.declare(selectors, body, place);
        }
    }

    /// Declarations for the elements of these selectors.
    fn rule(&mut self, selectors: &[String], body: &str, place: &Place) {
        if !body.trim().is_empty()
            && let Some(selectors) = parse_list(&selectors.join(","))
        {
            self.declare(selectors, body, place);
        }
    }

    fn declare(&mut self, selectors: Vec<Selector>, body: &str, place: &Place) {
        let declarations = self.block_of(body);
        if declarations.is_empty() {
            return;
        }
        self.moves |= declarations.iter().any(|d| matches!(d.property, Property::Motion(_)));
        for d in declarations.iter() {
            if let Property::Content(Some(parts)) = &d.property {
                for p in parts.iter() {
                    if let ContentPart::Attr(a) = p {
                        self.traits.shows(a);
                    }
                }
            }
        }
        let has_important = declarations.iter().any(|d| d.important);
        let (media, container, layer) = (place.media, place.container, place.layer.unwrap_or(u16::MAX));
        self.rules.push(Rule { selectors, declarations, media, container, layer, has_important });
    }

    fn build_index(&mut self) {
        for (r, rule) in self.rules.iter().enumerate() {
            for (i, sel) in rule.selectors.iter().enumerate() {
                let entry = (r as u32, i as u16);
                sel.traits(&mut self.traits);
                self.parts |= sel.pseudo.map_or(0, Pseudo::bit);
                if sel.is_dynamic() {
                    self.dynamic.push(entry);
                }
                if !matches!(sel.reach, Reach::Own) {
                    self.crossing.push(entry);
                    continue;
                }
                if sel.pseudo == Some(Pseudo::Other) {
                    continue;
                }
                let (rule, selector) = entry;
                let c = Candidate { rule, selector, pseudo: sel.pseudo, needs: sel.needs };
                match sel.key() {
                    Some(k) => self.index.named.entry(k).or_default().push(c),
                    None => self.index.any.push(c),
                }
            }
        }
        self.index.named.values_mut().for_each(Vec::shrink_to_fit);
        self.index.named.shrink_to_fit();
    }

    pub fn dynamic_selectors(&self) -> impl Iterator<Item = &Selector> {
        self.dynamic.iter().map(|(r, s)| &self.rules[*r as usize].selectors[*s as usize])
    }

    pub fn applies(&self, rule: &Rule, v: Viewport) -> bool {
        let mut m = rule.media;
        while let Some(i) = m {
            let media = &self.media[i as usize];
            if !media.query.matches(v) {
                return false;
            }
            m = media.parent;
        }
        true
    }

    /// Whether rules in here depend on the size of elements.
    pub fn has_containers(&self) -> bool {
        !self.containers.is_empty() || self.measures
    }

    /// Whether the elements around fit, given from the inside out.
    pub fn is_contained<'r>(&self, rule: &Rule, rooms: impl Iterator<Item = &'r Room> + Clone) -> bool {
        let mut c = rule.container;
        while let Some(i) = c {
            let own = &self.containers[i as usize];
            let is_meant = |r: &&Room| {
                own.name.as_ref().is_none_or(|n| r.names.contains(n)) && (r.has_height || !own.needs_height)
            };
            if !rooms.clone().find(is_meant).is_some_and(|r| own.query.matches(r.size)) {
                return false;
            }
            c = own.parent;
        }
        true
    }

    /// Calls `f` with every rule and selector that could match the element with
    /// these names, or one of its pseudo-elements.
    pub fn candidates(&self, keys: &[u64], own: &Names, above: &Names, mut f: impl FnMut(u32, u16, Option<Pseudo>)) {
        let lists = keys.iter().filter_map(|k| self.index.named.get(k));
        for c in lists.chain([&self.index.any]).flatten() {
            if c.needs.met(own, above) {
                f(c.rule, c.selector, c.pseudo);
            }
        }
    }

    /// Rough heap size, for the memory page.
    pub fn memory(&self) -> usize {
        let rules: usize = self
            .rules
            .iter()
            .map(|r| {
                size_of::<Rule>()
                    + r.declarations.len() * size_of::<Declaration>()
                    + r.selectors.len() * (size_of::<Selector>() + 48)
                    + r.declarations
                        .iter()
                        .map(|d| match &d.property {
                            Property::Custom(a, b) => a.len() + b.len(),
                            Property::Unresolved(a, b) => a.len() + b.len(),
                            _ => 0,
                        })
                        .sum::<usize>()
            })
            .sum();
        rules + self.source_len / 4
    }
}
