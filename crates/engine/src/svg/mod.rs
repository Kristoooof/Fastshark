//! SVG: turns an `<svg>` element of the page into a standalone document that
//! can be drawn like any other image, with the page's CSS applied.

mod letters;
pub mod timed;

use crate::css::color;
use crate::css::property::Size;
use crate::css::syntax::{Cv, parse_values};
use crate::css::words::Word;
use crate::dom::{Document, NodeId};
use crate::fast::{HashMap, HashSet};
use crate::image::ImageData;
use crate::layout::Resources;
use crate::style::{ComputedStyle, StyleTree};
use crate::text::TextBackend;
use resvg::tiny_skia::{Path, PathBuilder, Transform};
use sha2::{Digest, Sha256};
use std::fmt::Write;
use std::sync::{Arc, Mutex, PoisonError, Weak};
use timed::Shown;

/// CSS properties that only matter inside SVG and are passed on as text.
/// Elements inside take these over.
const INHERITED: [&str; 18] = [
    "fill",
    "stroke",
    "stroke-width",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-opacity",
    "stroke-miterlimit",
    "fill-opacity",
    "fill-rule",
    "clip-rule",
    "marker-start",
    "marker-mid",
    "marker-end",
    "shape-rendering",
    "color-interpolation",
    "color-interpolation-filters",
];
const OWN: [&str; 14] = [
    "stop-color",
    "stop-opacity",
    "flood-color",
    "flood-opacity",
    "lighting-color",
    "mask-type",
    "cx",
    "cy",
    "r",
    "rx",
    "ry",
    "x",
    "y",
    "d",
];
/// These have other values for ordinary boxes.
const LINKS: [&str; 3] = ["clip-path", "mask", "filter"];

/// Follows the width of a line that stays the same in any size.
const STEADY: &str = "px;vector-effect:non-scaling-stroke;";

/// Those lines, for a drawing whose units are `k` pixels of the page large.
pub fn with_steady_lines(source: &str, k: f32) -> Option<String> {
    let mut parts = source.split(STEADY);
    let mut out = String::from(parts.next()?);
    let mut found = false;
    for p in parts {
        let start = out.rfind(':')? + 1;
        let width: f32 = out[start..].parse().ok()?;
        out.truncate(start);
        let _ = write!(out, "{}px;", width / k.max(1e-6));
        out.push_str(p);
        found = true;
    }
    found.then_some(out)
}

pub type Props = Vec<(&'static str, Arc<str>)>;

/// The property of this name, if this is a value for drawings.
pub fn property(name: &str, value: &str) -> Option<&'static str> {
    let is_link = || reference(value).is_some_and(|r| r.1.trim().is_empty());
    let own = INHERITED.iter().chain(&OWN).find(|p| **p == name);
    own.or_else(|| LINKS.iter().find(|p| **p == name).filter(|_| is_link())).copied()
}

pub fn is_inherited(name: &str) -> bool {
    INHERITED.contains(&name)
}

/// Whether it is written as an attribute, because the renderer does not look
/// for it anywhere else.
fn is_geometry(name: &str) -> bool {
    matches!(name, "cx" | "cy" | "r" | "rx" | "ry" | "x" | "y" | "d")
}

/// Whether an animation of it works like a rule for the style.
fn is_style(name: &str) -> bool {
    INHERITED.contains(&name)
        || OWN.contains(&name) && !is_geometry(name)
        || LINKS.contains(&name)
        || matches!(name, "opacity" | "visibility" | "color" | "mix-blend-mode")
}

/// What an attribute says about a property, also one further outside if that
/// goes for what is inside of it.
pub fn written<'a>(doc: &'a Document, id: NodeId, name: &str) -> Option<&'a str> {
    let up = std::iter::successors(Some(id), |n| doc.parent_element(*n));
    let mut up = up.take(if is_inherited(name) { 64 } else { 1 });
    up.find_map(|n| doc.attr(n, name))
}

/// The style with what an attribute says or an animation shows instead of this
/// property.
pub fn with_shown(s: Arc<ComputedStyle>, doc: &Document, shown: &Shown, id: NodeId, name: &str) -> Arc<ComputedStyle> {
    if !is_style(name) {
        return s;
    }
    let is_said = [&s.svg_own, &s.svg].iter().any(|l| l.iter().any(|l| l.iter().any(|(n, _)| *n == name)));
    let attribute = || {
        let up = std::iter::successors(Some(id), |n| doc.parent_element(*n));
        let is_drawing = up.take(64).any(|n| doc.tag(n) == Some("svg"));
        written(doc, id, name).filter(|_| is_drawing && !is_said && !LINKS.contains(&name))
    };
    let Some(v) = shown.get(id, name).or_else(attribute) else { return s };
    let mut new = ComputedStyle::clone(&s);
    match name {
        "opacity" => new.opacity = v.trim().parse().map_or(s.opacity, |o: f32| o.clamp(0.0, 1.0)),
        "visibility" => new.hidden = v.trim() != "visible",
        _ => {
            let own = property(name, v).and_then(|n| Some((n, value(n, v)?)));
            let Some(own) = own else { return s };
            let mut all = s.svg_own.as_deref().cloned().unwrap_or_default();
            all.insert(0, own);
            new.svg_own = Some(Arc::new(all));
        }
    }
    Arc::new(new)
}

/// Rewrites colours the SVG renderer does not know (`oklch()`…).
pub fn value(name: &str, raw: &str) -> Option<Arc<str>> {
    let raw = raw.trim();
    if matches!(name, "fill" | "stroke" | "stop-color" | "flood-color" | "lighting-color") {
        if let Some((id, rest)) = reference(raw) {
            // What to use if there is no such thing.
            let other = value(name, rest).filter(|v| !v.starts_with("url("));
            return Some(
                format!("url(#{id}){}{}", if other.is_some() { " " } else { "" }, other.unwrap_or_default()).into(),
            );
        }
        if raw.eq_ignore_ascii_case("none") {
            return Some("none".into());
        }
        let v = parse_values(raw);
        return match v.first()? {
            c if color::parse(c) == Some(None) => Some("currentColor".into()),
            c => match color::parse(c) {
                Some(Some(c)) => Some(css_color(c).into()),
                _ => None,
            },
        };
    }
    if name.starts_with("marker") || LINKS.contains(&name) {
        return match reference(raw) {
            Some((id, "")) => Some(format!("url(#{id})").into()),
            _ => raw.eq_ignore_ascii_case("none").then(|| "none".into()),
        };
    }
    let v = parse_values(raw);
    let one = |c: &Cv| match c {
        Cv::Dim(n, u) if u == "rem" => Some(format!("{}px", n * 16.0)),
        Cv::Dim(n, u) => Some(format!("{n}{u}")),
        Cv::Percent(p) => Some(format!("{p}%")),
        Cv::Number(n) => Some(n.to_string()),
        _ => None,
    };
    let word = |all: &[&str]| match &v[..] {
        [Cv::Ident(k)] => all.iter().find(|w| w.eq_ignore_ascii_case(k)).map(|w| (*w).into()),
        _ => None,
    };
    let number = || if let [c] = &v[..] { one(c).map(Into::into) } else { None };
    match name {
        "stroke-linecap" => word(&["butt", "round", "square"]),
        "stroke-linejoin" => word(&["miter", "round", "bevel", "arcs", "miter-clip"]),
        "fill-rule" | "clip-rule" => word(&["nonzero", "evenodd"]),
        "mask-type" => word(&["luminance", "alpha"]),
        "shape-rendering" => word(&["auto", "optimizeSpeed", "crispEdges", "geometricPrecision"]),
        "color-interpolation" | "color-interpolation-filters" => word(&["auto", "sRGB", "linearRGB"]),
        "rx" | "ry" => word(&["auto"]).or_else(number),
        "d" => match &v[..] {
            [Cv::Func(n, a)] if n == "path" => match &a[..] {
                [Cv::Str(p)] => Some(p.as_str().into()),
                _ => None,
            },
            _ => word(&["none"]),
        },
        "stroke-dasharray" => word(&["none"]).or_else(|| {
            let all: Option<Vec<String>> = v.iter().filter(|c| !matches!(c, Cv::Comma | Cv::Space)).map(one).collect();
            all.filter(|l| !l.is_empty()).map(|l| l.join(",").into())
        }),
        _ => number(),
    }
}

/// `url("#icon") red` → (`icon`, ` red`).
fn reference(raw: &str) -> Option<(&str, &str)> {
    let (inside, rest) = raw.trim_start().strip_prefix("url(")?.split_once(')')?;
    let id = inside.trim().trim_matches(['"', '\'']).trim().strip_prefix('#')?;
    Some((id, rest)).filter(|r| !r.0.is_empty())
}

fn css_color(c: color::Color) -> String {
    let [r, g, b] = [16, 8, 0].map(|s| c.0 >> s & 255);
    if c.alpha() == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("rgba({r},{g},{b},{:.3})", c.alpha() as f32 / 255.0)
    }
}

/// Inline icons, shared between all pages of a site.
#[derive(Default)]
pub struct Vectors(Mutex<HashMap<[u8; 32], Weak<ImageData>>>);

impl Vectors {
    /// `moves` tells that the next picture will be another one.
    /// `free`: it shows more of itself in a larger box, instead of a larger picture.
    pub fn get(&self, source: String, moves: bool, free: bool) -> Option<Arc<ImageData>> {
        let key = Sha256::digest(&source).into();
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(i) = all.get(&key).and_then(Weak::upgrade) {
            return Some(i);
        }
        if all.len() >= 256 && all.len().is_power_of_two() {
            all.retain(|_, i| i.strong_count() > 0);
        }
        let i = Arc::new(ImageData::new(source.into_bytes())?.hurried(moves).free(free));
        all.insert(key, Arc::downgrade(&i));
        Some(i)
    }

    pub fn memory(&self) -> usize {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.values().filter_map(Weak::upgrade).map(|i| i.memory()).sum()
    }
}

/// The HTML parser lower-cases names, SVG is case-sensitive.
fn tag_name(t: &str) -> &str {
    const MIXED: [&str; 36] = [
        "linearGradient",
        "radialGradient",
        "clipPath",
        "foreignObject",
        "textPath",
        "animateMotion",
        "animateTransform",
        "feBlend",
        "feColorMatrix",
        "feComponentTransfer",
        "feComposite",
        "feConvolveMatrix",
        "feDiffuseLighting",
        "feDisplacementMap",
        "feDistantLight",
        "feDropShadow",
        "feFlood",
        "feFuncA",
        "feFuncB",
        "feFuncG",
        "feFuncR",
        "feGaussianBlur",
        "feImage",
        "feMerge",
        "feMergeNode",
        "feMorphology",
        "feOffset",
        "fePointLight",
        "feSpecularLighting",
        "feSpotLight",
        "feTile",
        "feTurbulence",
        "glyphRef",
        "altGlyph",
        "altGlyphDef",
        "altGlyphItem",
    ];
    MIXED.iter().find(|m| m.eq_ignore_ascii_case(t)).copied().unwrap_or(t)
}

fn attr_name(a: &str) -> &str {
    const MIXED: [&str; 38] = [
        "viewBox",
        "preserveAspectRatio",
        "gradientUnits",
        "gradientTransform",
        "spreadMethod",
        "patternUnits",
        "patternContentUnits",
        "patternTransform",
        "clipPathUnits",
        "maskUnits",
        "maskContentUnits",
        "markerWidth",
        "markerHeight",
        "markerUnits",
        "refX",
        "refY",
        "filterUnits",
        "primitiveUnits",
        "stdDeviation",
        "baseFrequency",
        "numOctaves",
        "stitchTiles",
        "tableValues",
        "kernelMatrix",
        "kernelUnitLength",
        "edgeMode",
        "surfaceScale",
        "specularConstant",
        "specularExponent",
        "diffuseConstant",
        "limitingConeAngle",
        "pointsAtX",
        "pointsAtY",
        "pointsAtZ",
        "xChannelSelector",
        "yChannelSelector",
        "pathLength",
        "startOffset",
    ];
    MIXED.iter().find(|m| m.eq_ignore_ascii_case(a)).copied().unwrap_or(a)
}

fn escape(s: &str, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '"' => out.push_str("&quot;"),
            c if c.is_control() && !c.is_whitespace() => {}
            c => out.push(c),
        }
    }
}

struct Writer<'a> {
    styles: &'a StyleTree,
    resources: &'a Resources<'a>,
    out: String,
    /// Names already present, and names some `<use>` still needs. The file is
    /// empty for the page itself.
    ids: HashSet<(String, String)>,
    wanted: Vec<(String, String)>,
    text: &'a dyn TextBackend,
    /// Letters as shapes, for the texts that have been written so far.
    shapes: HashMap<NodeId, String>,
    /// The part of the drawing that is shown, for percentages.
    view: (f32, f32),
    shown: Arc<Shown>,
    /// The letters of all texts, if they have been turned into shapes before.
    fixed: Option<&'a HashMap<NodeId, String>>,
}

/// The shape of an element, in its own units.
fn outline_of(doc: &Document, shown: &Shown, id: NodeId, s: Option<&ComputedStyle>, view: (f32, f32)) -> Option<Path> {
    let own = |n: &str| s.and_then(|s| s.svg_own.as_ref()?.iter().find(|p| p.0 == n)).map(|p| p.1.clone());
    let get = |n: &str| match shown.get(id, n) {
        Some(v) => Some(v.into()),
        None => own(n).or_else(|| doc.attr(id, n).map(Into::into)),
    };
    let whole = |n: &str| match n {
        "x" | "cx" | "width" | "rx" | "x1" | "x2" => view.0,
        "r" => ((view.0 * view.0 + view.1 * view.1) / 2.0).sqrt(),
        _ => view.1,
    };
    let num = |n: &str| get(n).and_then(|v| letters::length(&v, 16.0, whole(n)));
    let at = |n: &str| num(n).unwrap_or(0.0);
    let side = |n: &str, css: Option<&Size>| match css {
        Some(Size::Len(l)) if shown.get(id, n).is_none() => l.resolve(whole(n)),
        _ => at(n),
    };
    let mut b = PathBuilder::new();
    match doc.tag(id)? {
        "path" => {
            let mut shape = crate::canvas::Shape::default();
            let all = crate::canvas::svg_path(&get("d")?);
            let mut rest = &all[..];
            while let [op, args @ ..] = rest {
                let n = crate::canvas::arguments(*op as u32).min(args.len());
                shape.add(*op as u32, &args[..n], Transform::identity());
                rest = &args[n..];
            }
            return shape.finish();
        }
        "rect" | "image" | "foreignobject" | "svg" | "use" => {
            let (w, h) = (side("width", s.map(|s| &s.width)), side("height", s.map(|s| &s.height)));
            b.push_rect(resvg::tiny_skia::Rect::from_xywh(at("x"), at("y"), w, h)?);
        }
        tag @ ("circle" | "ellipse") => {
            let (rx, ry) = if tag == "circle" { (at("r"), at("r")) } else { (at("rx"), at("ry")) };
            b.push_oval(resvg::tiny_skia::Rect::from_ltrb(at("cx") - rx, at("cy") - ry, at("cx") + rx, at("cy") + ry)?);
        }
        "line" => {
            b.move_to(at("x1"), at("y1"));
            b.line_to(at("x2"), at("y2"));
        }
        tag @ ("polyline" | "polygon") => {
            let all: Vec<f32> =
                svgtypes::NumberListParser::from(&*get("points")?).map_while(|n| n.ok().map(|n| n as f32)).collect();
            for (i, p) in all.as_chunks::<2>().0.iter().enumerate() {
                if i == 0 { b.move_to(p[0], p[1]) } else { b.line_to(p[0], p[1]) }
            }
            if tag == "polygon" {
                b.close();
            }
        }
        _ => return None,
    }
    b.finish()
}

fn transform_of(text: &str) -> Option<Transform> {
    let t: svgtypes::Transform = text.parse().ok()?;
    let [a, b, c, d, e, f] = [t.a, t.b, t.c, t.d, t.e, t.f].map(|v| v as f32);
    Some(Transform::from_row(a, b, c, d, e, f))
}

/// Where nodes are copied from. Sprite files carry no page styles.
#[derive(Clone, Copy)]
struct Source<'a> {
    doc: &'a Document,
    file: &'a str,
}

/// Markup of a standalone SVG document. `size` replaces its own dimensions.
pub fn serialize(
    doc: &Document,
    styles: &StyleTree,
    resources: &Resources,
    text: &dyn TextBackend,
    id: NodeId,
    size: (f32, f32),
) -> String {
    write_all(doc, styles, resources, text, None, id, size)
}

fn write_all(
    doc: &Document,
    styles: &StyleTree,
    resources: &Resources,
    text: &dyn TextBackend,
    fixed: Option<&HashMap<NodeId, String>>,
    id: NodeId,
    size: (f32, f32),
) -> String {
    let mut w = Writer {
        styles,
        resources,
        out: String::new(),
        ids: HashSet::default(),
        wanted: Vec::new(),
        text,
        shapes: HashMap::default(),
        view: view_of(doc, &resources.state.shown, id).map_or(size, |v| (v[2], v[3])),
        shown: resources.state.shown.clone(),
        fixed,
    };
    let page = Source { doc, file: "" };
    let _ = write!(
        w.out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{}\" height=\"{}\"",
        size.0, size.1
    );
    w.attributes(page, id, true);
    w.out.push('>');
    doc.children(id).for_each(|c| w.node(page, c, 0));
    // Icons often point to a sprite sheet elsewhere in the page.
    let mut rounds = 0;
    while let Some((file, name)) = w.wanted.pop() {
        rounds += 1;
        if rounds > 200 || !w.ids.insert((file.clone(), name.clone())) {
            continue;
        }
        let source = match resources.sprites.get(&*file) {
            _ if file.is_empty() => page,
            Some(d) => Source { doc: d, file: &file },
            None => continue,
        };
        let target = source.doc.descendants(Document::ROOT).find(|n| source.doc.attr(*n, "id") == Some(&name));
        if let Some(t) = target {
            w.out.push_str("<defs>");
            w.node(source, t, 0);
            w.out.push_str("</defs>");
        }
    }
    w.out.push_str("</svg>");
    w.out
}

/// `sprite.svg#icon` → (`sprite.svg`, `icon`).
pub fn split_reference(href: &str) -> Option<(&str, &str)> {
    href.trim().split_once('#').filter(|(_, id)| !id.is_empty())
}

/// The numbers of `viewBox`, if they mean something.
pub fn view_of(doc: &Document, shown: &Shown, id: NodeId) -> Option<[f32; 4]> {
    let all = shown
        .get(id, "viewbox")
        .or_else(|| doc.attr(id, "viewbox"))?
        .split([' ', ',', '\n', '\t'])
        .filter(|v| !v.is_empty());
    let all: Vec<f32> = all.map_while(|v| v.parse().ok()).collect();
    <[f32; 4]>::try_from(all).ok().filter(|v| v[2] > 0.0 && v[3] > 0.0)
}

/// A file with a drawing, its letters turned into shapes.
pub fn with_letters(file: Vec<u8>, text: &dyn TextBackend) -> Vec<u8> {
    let has_text = || file.windows(5).any(|w| w == b"<text");
    let Some(size) = has_text().then(|| crate::image::svg_size(&file)).flatten() else { return file };
    let doc = crate::html::parse(&String::from_utf8_lossy(&file));
    let Some(id) = doc.find("svg") else { return file };
    let styles = doc.descendants(id).filter(|n| doc.tag(*n) == Some("style"));
    let css: String = styles.flat_map(|n| doc.children(n)).filter_map(|n| doc.text(n)).collect();
    let v = crate::Viewport { width: size.0, height: size.1 };
    let sheets = [Arc::new(crate::css::sheet::Stylesheet::parse(&css, None))];
    let styles = crate::style::compute(&doc, &sheets, v, &Default::default());
    serialize(&doc, &styles, &Resources::default(), text, id, size).into_bytes()
}

/// Whether something in a file moves.
fn is_moving(file: &[u8]) -> bool {
    let has = |what: &[u8]| file.windows(what.len()).any(|w| w == what);
    has(b"<animate") || has(b"<set") || has(b"@keyframes") || has(b"@-webkit-keyframes")
}

/// A file with a picture; drawings may move.
pub fn picture(file: Vec<u8>, text: &dyn TextBackend) -> Option<ImageData> {
    let moving = is_moving(&file).then(|| Moving::new(&file, text)).flatten();
    let data = ImageData::new(with_letters(file, text))?;
    Some(match moving {
        Some(m) => data.moving(m),
        None => data,
    })
}

/// A drawing of its own that moves.
pub struct Moving {
    doc: Document,
    sheets: [Arc<crate::css::sheet::Stylesheet>; 1],
    styles: StyleTree,
    animator: crate::motion::Animator,
    timed: timed::Timed,
    letters: HashMap<NodeId, String>,
    id: NodeId,
    size: (f32, f32),
    state: Arc<crate::state::State>,
    /// When it was seen first.
    pub began: Option<std::time::Instant>,
}

impl Moving {
    fn new(file: &[u8], text: &dyn TextBackend) -> Option<Moving> {
        let size = crate::image::svg_size(file)?;
        let doc = crate::html::parse(&String::from_utf8_lossy(file));
        let id = doc.find("svg")?;
        let styles = doc.descendants(id).filter(|n| doc.tag(*n) == Some("style"));
        let css: String = styles.flat_map(|n| doc.children(n)).filter_map(|n| doc.text(n)).collect();
        let sheets = [Arc::new(crate::css::sheet::Stylesheet::parse(&css, None))];
        let state = Arc::default();
        let mut animator = crate::motion::Animator::default();
        let styles = Self::styles(&doc, &sheets, size, &state, &mut animator);
        let texts = doc.descendants(id).filter(|n| doc.tag(*n) == Some("text"));
        let view = view_of(&doc, &Shown::default(), id).map_or(size, |v| (v[2], v[3]));
        let letters = texts.flat_map(|n| letters::shapes(&doc, &Shown::default(), &styles, text, n, view)).collect();
        Some(Moving { sheets, styles, animator, timed: Default::default(), letters, id, size, state, began: None, doc })
    }

    fn styles(
        doc: &Document,
        sheets: &[Arc<crate::css::sheet::Stylesheet>],
        size: (f32, f32),
        state: &crate::state::State,
        animator: &mut crate::motion::Animator,
    ) -> StyleTree {
        let v = crate::Viewport { width: size.0, height: size.1 };
        let scopes = crate::style::Scopes { document: sheets.to_vec(), shadows: Default::default() };
        crate::style::compute_again(doc, &scopes, v, state, None, Some(animator)).0
    }

    /// The picture at a time in seconds, and when there is another one.
    pub fn at(&mut self, now: f64) -> (Vec<u8>, Option<f64>) {
        let moved = self.animator.tick(now * 1000.0);
        if !moved.is_empty() {
            match self.styles.advance(&self.doc, &mut self.animator, &moved) {
                Some(all) => all.into_iter().for_each(|c| self.styles.exchange(c.key, c.new)),
                None => {
                    self.styles = Self::styles(&self.doc, &self.sheets, self.size, &self.state, &mut self.animator);
                }
            }
        }
        self.animator.take_notices();
        let base = |id: NodeId, name: &str| written(&self.doc, id, name).map(str::to_string);
        let shown = self.timed.step(&self.doc, 1, now, &base);
        self.timed.notices.clear();
        Arc::make_mut(&mut self.state).shown = Arc::new(shown);
        let resources = Resources { state: self.state.clone(), ..Default::default() };
        let text = &crate::text::NoText;
        let file = write_all(&self.doc, &self.styles, &resources, text, Some(&self.letters), self.id, self.size);
        let next = self.animator.next().map(|t| t / 1000.0).into_iter().chain(self.timed.next(now));
        (file.into_bytes(), next.min_by(f64::total_cmp))
    }
}

/// A place for ordinary boxes in a drawing.
pub struct Island {
    pub node: NodeId,
    /// Its width and height in the units there.
    pub size: (f32, f32),
    /// From those units to the ones of the whole drawing, of this size.
    pub place: Transform,
    pub view: (f32, f32),
}

/// All `<foreignObject>`s that can be seen.
pub fn islands(doc: &Document, shown: &Arc<Shown>, styles: &StyleTree, id: NodeId, size: (f32, f32)) -> Vec<Island> {
    if !doc.descendants(id).any(|n| doc.tag(n) == Some("foreignobject")) {
        return Vec::new();
    }
    let view = view_of(doc, shown, id).unwrap_or([0.0, 0.0, size.0, size.1]);
    let resources = Resources::default();
    let text = &crate::text::NoText;
    let w = Writer {
        styles,
        resources: &resources,
        out: String::new(),
        ids: HashSet::default(),
        wanted: Vec::new(),
        text,
        shapes: HashMap::default(),
        view: (view[2], view[3]),
        shown: shown.clone(),
        fixed: None,
    };
    let mut out = Vec::new();
    let mut open = vec![(id, Transform::from_translate(-view[0], -view[1]), 0)];
    while let Some((n, t, depth)) = open.pop() {
        for c in doc.children(n).filter(|c| doc.is_element(*c)) {
            let Some(s) = styles.get(c).filter(|s| s.display != crate::css::property::Display::None) else { continue };
            let own = w.moved(doc, c, Some(s));
            let t = own.map_or(t, |o| t.pre_concat(o));
            match doc.tag(c).unwrap_or_default() {
                "foreignobject" => {
                    let Some(r) = outline_of(doc, shown, c, Some(s), w.view).map(|p| p.bounds()) else { continue };
                    let place = t.pre_translate(r.x(), r.y());
                    out.push(Island { node: c, size: (r.width(), r.height()), place, view: w.view });
                }
                "g" | "a" | "switch" if depth < 64 => open.push((c, t, depth + 1)),
                _ => {}
            }
        }
    }
    out
}

impl Writer<'_> {
    /// How an element is moved, whoever says so.
    fn moved(&self, doc: &Document, id: NodeId, s: Option<&ComputedStyle>) -> Option<Transform> {
        let attribute = || self.shown.get(id, "transform").or_else(|| doc.attr(id, "transform")).and_then(transform_of);
        let own = s.and_then(|s| self.transform(doc, id, s)).or_else(attribute);
        match self.shown.get(id, timed::WAY).and_then(transform_of) {
            Some(way) => Some(own.map_or(way, |o| way.pre_concat(o))),
            None => own,
        }
    }

    /// What CSS says about how it is moved.
    fn transform(&self, doc: &Document, id: NodeId, s: &ComputedStyle) -> Option<Transform> {
        let t = s.transform.as_ref()?;
        // Without a word about it, everything turns around the corner.
        let [x, y, w, h] = match s.words.get(Word::TransformBox) {
            "view-box" => [0.0, 0.0, self.view.0, self.view.1],
            _ => self.bounds(doc, id, 0)?,
        };
        let m = t.own_space(w, h);
        let (ox, oy) = if t.has_origin() { (t.origin().0.resolve(w), t.origin().1.resolve(h)) } else { (0.0, 0.0) };
        let m = Transform::from_row(m[0], m[1], m[4], m[5], m[12], m[13]);
        Some(m.pre_translate(-x - ox, -y - oy).post_translate(x + ox, y + oy))
    }

    /// Left, top, width and height of what an element draws.
    fn bounds(&self, doc: &Document, id: NodeId, depth: u32) -> Option<[f32; 4]> {
        let s = self.styles.get(id).map(|s| &**s);
        let r = match outline_of(doc, &self.shown, id, s, self.view) {
            Some(p) => p.bounds(),
            None if depth < 32 => {
                let mut all: Option<resvg::tiny_skia::Rect> = None;
                for c in doc.children(id).filter(|c| doc.is_element(*c)) {
                    let Some([x, y, w, h]) = self.bounds(doc, c, depth + 1) else { continue };
                    let r = resvg::tiny_skia::Rect::from_xywh(x, y, w, h)?;
                    let t = self.moved(doc, c, self.styles.get(c).map(|s| &**s));
                    let r = t.map_or(Some(r), |t| r.transform(t))?;
                    all = Some(all.map_or(r, |a| {
                        let (l, t) = (a.left().min(r.left()), a.top().min(r.top()));
                        let (x, y) = (a.right().max(r.right()), a.bottom().max(r.bottom()));
                        resvg::tiny_skia::Rect::from_ltrb(l, t, x, y).unwrap_or(a)
                    }));
                }
                all?
            }
            None => return None,
        };
        Some([r.x(), r.y(), r.width(), r.height()])
    }

    fn attributes(&mut self, from: Source, id: NodeId, root: bool) {
        let doc = from.doc;
        let style = self.styles.get(id).filter(|_| from.file.is_empty()).cloned();
        let tag = doc.tag(id).unwrap_or_default();
        let is_text = matches!(tag, "text" | "tspan" | "textpath");
        let own: &[(&str, Arc<str>)] = style.as_ref().and_then(|s| s.svg_own.as_deref()).map_or(&[], |l| l);
        let is_said = |n: &str| (is_geometry(n) || LINKS.contains(&n)) && own.iter().any(|o| o.0 == n);
        let shown = self.shown.clone();
        let shown = if from.file.is_empty() { shown.of(id) } else { &[] };
        let is_shown = |n: &str| shown.iter().any(|(s, _)| **s == *n);
        let transform = if is_shown(timed::WAY) && !root {
            self.moved(doc, id, style.as_deref())
        } else {
            style.as_ref().filter(|_| !root).and_then(|s| self.transform(doc, id, s))
        };
        let box_size = style.as_ref().filter(|_| matches!(tag, "rect" | "image" | "foreignobject"));
        let sides = [("width", box_size.map(|s| &s.width)), ("height", box_size.map(|s| &s.height))];
        let sides = sides.map(|(n, l)| match l {
            Some(Size::Len(l)) if !is_shown(n) => {
                Some((n, l.resolve(if n == "width" { self.view.0 } else { self.view.1 })))
            }
            _ => None,
        });
        let fixed = doc.attrs(id).filter(|(n, _)| !is_shown(n));
        let moving = shown.iter().filter(|(n, _)| **n != *timed::WAY).map(|(n, v)| (&**n, &**v));
        for (n, v) in fixed.chain(moving) {
            let plain = n.starts_with(|c: char| c.is_ascii_alphabetic())
                && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
            let skip = matches!(n, "class" | "xmlns" | "color")
                || n == "style" && from.file.is_empty()
                || root && matches!(n, "width" | "height" | "x" | "y")
                || n.starts_with("data-")
                || n.starts_with("aria-")
                || n.starts_with("on")
                || is_said(n) && !is_shown(n)
                || n == "transform" && transform.is_some()
                || sides.iter().flatten().any(|s| s.0 == n)
                || is_text
                    && (n.starts_with("font")
                        || matches!(n, "x" | "y" | "dx" | "dy" | "rotate" | "href" | "xlink:href"));
            if skip || !(plain || n == "xlink:href") {
                continue;
            }
            let mut value = v.to_string();
            if v.contains("var(") {
                match style.as_ref().and_then(|s| s.resolve_vars(v)) {
                    Some(v) => value = v,
                    None => continue,
                }
            }
            if n == "id" {
                self.ids.insert((from.file.to_string(), v.to_string()));
            }
            if matches!(n, "href" | "xlink:href") {
                match doc.tag(id) {
                    Some("image") => {
                        // The drawing is self-contained, so the pixels go in.
                        match self.resources.images.get(v) {
                            Some(data) => value = data.data_url(),
                            None if v.trim_start().starts_with("data:") => {}
                            None => continue,
                        }
                    }
                    _ => {
                        if let Some((file, name)) = split_reference(v) {
                            let file = if file.is_empty() { from.file } else { file };
                            self.wanted.push((file.to_string(), name.to_string()));
                            value = format!("#{name}");
                        }
                    }
                }
            }
            if let Some((name, _)) = reference(&value) {
                self.wanted.push((from.file.to_string(), name.to_string()));
            }
            let _ = write!(self.out, " {}=\"", attr_name(n));
            escape(&value, &mut self.out);
            self.out.push('"');
        }
        if let Some(m) = transform {
            let [a, b, c, d, e, f] = [m.sx, m.ky, m.kx, m.sy, m.tx, m.ty];
            let _ = write!(self.out, " transform=\"matrix({a} {b} {c} {d} {e} {f})\"");
        }
        for (n, v) in sides.into_iter().flatten() {
            let _ = write!(self.out, " {n}=\"{v}\"");
        }
        for (n, v) in own.iter().filter(|o| is_geometry(o.0) && !is_text && !root && !is_shown(o.0)) {
            let _ = write!(self.out, " {n}=\"");
            escape(v, &mut self.out);
            self.out.push('"');
        }
        let Some(s) = style else { return };
        let mut css = String::new();
        if root && let Some(inherited) = &s.svg {
            for (n, v) in inherited.iter().filter(|(n, _)| doc.attr(id, n).is_none()) {
                let _ = write!(css, "{n}:{v};");
            }
        }
        for (n, v) in s.svg_own.iter().flat_map(|p| p.iter()).filter(|p| !is_geometry(p.0)) {
            let _ = write!(css, "{n}:{v};");
        }
        if let Some(l) = s.filter.as_ref().filter(|_| !root) {
            let all: Vec<String> = l.iter().map(|f| crate::script::style::filter(f, s.color)).collect();
            let _ = write!(css, "filter:{};", all.join(" "));
        }
        let order = s.words.get(Word::PaintOrder);
        if order != "normal" {
            let _ = write!(css, "paint-order:{order};");
        }
        if !root && s.blend != crate::css::property::Blend::Normal {
            let _ = write!(css, "mix-blend-mode:{};", s.blend.text());
        }
        let used = s.svg_own.iter().flat_map(|p| p.iter()).chain(s.svg.iter().filter(|_| root).flat_map(|p| p.iter()));
        for (name, _) in used.filter_map(|(_, v)| reference(v)) {
            self.wanted.push((String::new(), name.to_string()));
        }
        if !root && s.opacity < 1.0 {
            let _ = write!(css, "opacity:{};", s.opacity);
        }
        if s.hidden {
            css.push_str("visibility:hidden;");
        }
        let _ = write!(self.out, " color=\"{}\"", css_color(s.color));
        if doc.attr(id, "vector-effect").unwrap_or(s.words.get(Word::VectorEffect)) == "non-scaling-stroke" {
            // How large the drawing is only turns out when it is painted.
            let find = |l: &Option<Arc<Props>>| Some(l.as_ref()?.iter().find(|p| p.0 == "stroke-width")?.1.to_string());
            let width = find(&s.svg_own).or_else(|| find(&s.svg));
            let width = width.or_else(|| doc.attr(id, "stroke-width").map(Into::into));
            let width = width.and_then(|v| letters::length(&v, 16.0, 0.0)).unwrap_or(1.0);
            let _ = write!(css, "stroke-width:{width}{STEADY}");
        }
        // It counts more than all styles.
        for (n, v) in shown.iter().filter(|(n, _)| is_style(n)) {
            let _ = write!(css, "{n}:{};", v.replace([';', '{', '}'], ""));
        }
        if !css.is_empty() {
            self.out.push_str(" style=\"");
            escape(&css, &mut self.out);
            self.out.push('"');
        }
    }

    fn node(&mut self, from: Source, id: NodeId, depth: u32) {
        let Some(tag) = from.doc.tag(id) else {
            if let Some(d) = self.shapes.remove(&id).filter(|_| from.file.is_empty()) {
                let _ = write!(self.out, "<path d=\"{d}\"/>");
            } else if let Some(t) = from.doc.text(id).filter(|t| t.trim() != "") {
                escape(t, &mut self.out);
            }
            return;
        };
        let style = self.styles.get(id).filter(|_| from.file.is_empty());
        let shown = if from.file.is_empty() { self.shown.get(id, "display") } else { None };
        let hidden = match shown {
            Some(d) => d.trim() == "none",
            None => style.is_some_and(|s| s.display == crate::css::property::Display::None),
        };
        let shape = tag.bytes().all(|b| b.is_ascii_alphanumeric());
        // `<symbol>` content counts as hidden in HTML terms, but is used by reference.
        let skip =
            matches!(tag, "style" | "script" | "title" | "desc" | "metadata" | "foreignobject") || timed::is_timed(tag);
        if depth > 64 || !shape || skip || hidden && !matches!(tag, "symbol" | "defs") {
            return;
        }
        let name = match tag {
            "text" | "tspan" | "textpath" if from.file.is_empty() => "g",
            t => tag_name(t),
        };
        if tag == "text"
            && let Some(l) = self.fixed
        {
            let own = from.doc.descendants(id).filter_map(|n| Some((n, l.get(&n)?.clone())));
            self.shapes.extend(own);
        } else if tag == "text" && from.file.is_empty() {
            self.shapes.extend(letters::shapes(from.doc, &self.shown, self.styles, self.text, id, self.view));
        }
        let _ = write!(self.out, "<{name}");
        self.attributes(from, id, false);
        self.out.push('>');
        // Whoever can show ordinary boxes needs no other choice.
        let has_island = tag == "switch" && from.doc.children(id).any(|c| from.doc.tag(c) == Some("foreignobject"));
        if !has_island {
            from.doc.children(id).for_each(|c| self.node(from, c, depth + 1));
        }
        let _ = write!(self.out, "</{name}>");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::sheet::{Stylesheet, Viewport};
    use crate::{html, style};

    fn convert(src: &str, css: &str) -> String {
        let doc = html::parse(src);
        let v = Viewport { width: 100.0, height: 100.0 };
        let styles = style::compute(&doc, &[Arc::new(Stylesheet::parse(css, None))], v, &Default::default());
        let sprite = Arc::new(html::parse("<svg><symbol id=far><path d='M7 7'/></symbol></svg>"));
        let resources =
            Resources { sprites: Arc::new(HashMap::from_iter([("s.svg".into(), sprite)])), ..Default::default() };
        let text = crate::text::FontContext::new();
        serialize(&doc, &styles, &resources, &text, doc.find("svg").expect("svg"), (24.0, 24.0))
    }

    #[test]
    fn page_styles_reach_the_drawing() {
        let s = convert(
            "<div><svg viewbox='0 0 24 24' @click='x' data-a=1><lineargradient id=g gradientunits=userSpaceOnUse /><path class=p d='M0 0' fill=red /></svg></div>",
            "div{color:#00ff00;stroke:currentColor} .p{fill:oklch(0 0 0)}",
        );
        assert!(s.contains("viewBox=\"0 0 24 24\"") && s.contains("<linearGradient id=\"g\" gradientUnits="), "{s}");
        assert!(s.contains("color=\"#00ff00\" style=\"stroke:currentColor;\""), "{s}");
        assert!(s.contains("fill=\"red\" color=\"#00ff00\" style=\"fill:#000000;\""), "{s}");
        assert!(!s.contains("@click") && !s.contains("data-a"));
        assert!(ImageData::new(s.into_bytes()).is_some());
    }

    #[test]
    fn sprites_are_embedded() {
        let s = convert("<svg><use href='#i' /></svg><svg hidden><symbol id=i><path d='M1 1'/></symbol></svg>", "");
        assert!(s.contains("<defs><symbol id=\"i\"") && s.contains("d=\"M1 1\""), "{s}");
        let s = convert("<svg><use href='s.svg#far' /></svg>", "");
        assert!(s.contains("href=\"#far\"") && s.contains("d=\"M7 7\""), "{s}");
        let s = convert("<svg><path fill='var(--x,#abc)' /></svg>", "");
        assert!(s.contains("fill=\"#abc\""), "{s}");
        // Colours of another drawing, and one that is used if there are none.
        let s = convert(
            "<svg><path class=a /><path fill='url(#g) red' /></svg><svg><linearGradient id=h x1=3 /><linearGradient id=g href='#h' /></svg>",
            ".a{fill:url(\"#g\") red}",
        );
        assert!(s.contains("style=\"fill:url(#g) #ff0000;\"") && s.contains("fill=\"url(#g) red\""), "{s}");
        assert!(s.contains("<defs><linearGradient id=\"g\"") && s.contains("<linearGradient id=\"h\""), "{s}");
    }
}
