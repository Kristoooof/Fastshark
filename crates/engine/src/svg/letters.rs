//! Text in drawings. The letters become shapes, so what draws the rest needs
//! no fonts.

use crate::css::property::WhiteSpace;
use crate::css::words::Word;
use crate::dom::{Document, NodeId};
use crate::fast::HashMap;
use crate::style::{ComputedStyle, StyleTree};
use crate::text::TextBackend;
use resvg::tiny_skia::{Path, PathSegment, Point, Transform};
use std::fmt::Write;
use std::sync::Arc;

/// More are cut off. Nobody could read them.
const MOST: usize = 100_000;

/// One letter and what is said about its place.
struct Letter {
    c: char,
    node: NodeId,
    style: Arc<ComputedStyle>,
    at: [Option<f32>; 2],
    shift: [Option<f32>; 2],
    turn: Option<f32>,
    /// The line it stands on, among those of the text.
    line: Option<usize>,
}

/// A line to write on.
struct Line {
    /// Places, and how far they are from the start.
    points: Vec<(f32, Point)>,
    start: f32,
}

impl Line {
    fn new(path: &Path, start: &str) -> Line {
        let mut points: Vec<(f32, Point)> = Vec::new();
        let mut first = Point::zero();
        let mut add = |p: Point, jumps: bool| {
            let far = points.last().map_or(0.0, |(d, q)| if jumps { *d } else { d + q.distance(p) });
            points.push((far, p));
        };
        let mut from = Point::zero();
        for s in path.segments() {
            let curve = |add: &mut dyn FnMut(Point, bool), at: &dyn Fn(f32) -> Point| {
                (1..=24).for_each(|i| add(at(i as f32 / 24.0), false));
            };
            let mix = |a: Point, b: Point, t: f32| Point::from_xy(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
            from = match s {
                PathSegment::MoveTo(p) => {
                    first = p;
                    add(p, true);
                    p
                }
                PathSegment::LineTo(p) => {
                    add(p, false);
                    p
                }
                PathSegment::QuadTo(a, p) => {
                    curve(&mut add, &|t| mix(mix(from, a, t), mix(a, p, t), t));
                    p
                }
                PathSegment::CubicTo(a, b, p) => {
                    let half = |a: Point, b: Point, c: Point, t: f32| mix(mix(a, b, t), mix(b, c, t), t);
                    curve(&mut add, &|t| mix(half(from, a, b, t), half(a, b, p, t), t));
                    p
                }
                PathSegment::Close => {
                    add(first, false);
                    first
                }
            };
        }
        let long = points.last().map_or(0.0, |p| p.0);
        let start = match start.trim().strip_suffix('%') {
            Some(p) => p.parse::<f32>().unwrap_or(0.0) / 100.0 * long,
            None => length(start, 16.0, 0.0).unwrap_or(0.0),
        };
        Line { points, start }
    }

    /// The place so far from the start, and the direction there.
    fn at(&self, far: f32) -> Option<(Point, f32)> {
        let i = self.points.partition_point(|p| p.0 < far).max(1);
        let (a, b) = (self.points.get(i - 1)?, self.points.get(i)?);
        if far < 0.0 || b.0 <= a.0 {
            return None;
        }
        let t = (far - a.0) / (b.0 - a.0);
        let (dx, dy) = (b.1.x - a.1.x, b.1.y - a.1.y);
        Some((Point::from_xy(a.1.x + dx * t, a.1.y + dy * t), dy.atan2(dx).to_degrees()))
    }
}

/// `12`, `3px`, `1.5em` or `10%`, in the units of the drawing.
pub fn length(v: &str, em: f32, whole: f32) -> Option<f32> {
    let v = v.trim();
    let end = v.find(|c: char| c.is_ascii_alphabetic() && c != 'e' && c != 'E' || c == '%');
    // `1em` is no number with an exponent.
    let end = end.map(|i| if v[..i].ends_with(['e', 'E']) { i - 1 } else { i }).unwrap_or(v.len());
    let n: f32 = v[..end].parse().ok()?;
    let n = n * match &v[end..] {
        "" | "px" => 1.0,
        "em" => em,
        "ex" => em / 2.0,
        "%" => whole / 100.0,
        "pt" => 4.0 / 3.0,
        "pc" => 16.0,
        "in" => 96.0,
        "cm" => 96.0 / 2.54,
        "mm" => 96.0 / 25.4,
        _ => return None,
    };
    n.is_finite().then_some(n)
}

struct Walk<'a> {
    doc: &'a Document,
    styles: &'a StyleTree,
    letters: Vec<Letter>,
    lines: Vec<Line>,
    /// For percentages.
    size: (f32, f32),
}

impl Walk<'_> {
    fn element(&mut self, id: NodeId, line: Option<usize>, depth: u32) {
        let Some(style) = self.styles.get(id) else { return };
        if style.display == crate::css::property::Display::None || depth > 64 {
            return;
        }
        let first = self.letters.len();
        let line = match self.doc.tag(id) {
            Some("textpath") => self.line(id).or(line),
            _ => line,
        };
        for c in self.doc.children(id) {
            match self.doc.text(c) {
                Some(t) => self.text(c, t, style, line),
                None if matches!(self.doc.tag(c), Some("tspan" | "textpath" | "a")) => self.element(c, line, depth + 1),
                None => {}
            }
        }
        let mine = &mut self.letters[first..];
        let list = |name: &str, whole: f32| -> Vec<f32> {
            let all = self.doc.attr(id, name).unwrap_or_default().split([' ', ',', '\n', '\t']);
            all.filter(|v| !v.is_empty()).map_while(|v| length(v, style.font_size, whole)).collect()
        };
        // What is said further inside counts more.
        for (axis, (at, by, whole)) in [("x", "dx", self.size.0), ("y", "dy", self.size.1)].into_iter().enumerate() {
            mine.iter_mut().zip(list(at, whole)).for_each(|(l, v)| l.at[axis] = l.at[axis].or(Some(v)));
            mine.iter_mut().zip(list(by, whole)).for_each(|(l, v)| l.shift[axis] = l.shift[axis].or(Some(v)));
        }
        let turns = list("rotate", 0.0);
        if let Some(last) = turns.last() {
            let all = turns.iter().chain(std::iter::repeat(last));
            mine.iter_mut().zip(all).for_each(|(l, v)| l.turn = l.turn.or(Some(*v)));
        }
    }

    fn line(&mut self, id: NodeId) -> Option<usize> {
        let doc = self.doc;
        let href = doc.attr(id, "href").or_else(|| doc.attr(id, "xlink:href"))?.trim().strip_prefix('#')?;
        let to = doc.descendants(Document::ROOT).find(|n| doc.attr(*n, "id") == Some(href))?;
        let path = super::outline_of(doc, to, self.styles.get(to).map(|s| &**s), self.size)?;
        let path = match doc.attr(to, "transform").and_then(super::transform_of) {
            Some(t) => path.transform(t)?,
            None => path,
        };
        self.lines.push(Line::new(&path, doc.attr(id, "startoffset").unwrap_or("0")));
        Some(self.lines.len() - 1)
    }

    fn text(&mut self, node: NodeId, t: &str, style: &Arc<ComputedStyle>, line: Option<usize>) {
        let keeps = matches!(style.white_space, WhiteSpace::Pre | WhiteSpace::PreWrap)
            || self.doc.attr(node, "xml:space") == Some("preserve");
        for c in t.chars().take(MOST.saturating_sub(self.letters.len())) {
            let c = if c.is_ascii_whitespace() { ' ' } else { c };
            let is_extra = c == ' ' && !keeps && self.letters.last().is_none_or(|l| l.c == ' ');
            if !is_extra && !crate::bidi::is_control(c) {
                let style = style.clone();
                self.letters.push(Letter { c, node, style, at: [None; 2], shift: [None; 2], turn: None, line });
            }
        }
    }
}

/// How far the letters are below the line they are written on.
fn sink(s: &ComputedStyle, m: &crate::text::Metrics) -> f32 {
    let on = match s.words.get(Word::BaselineOwn) {
        "auto" | "baseline" => s.words.get(Word::Baseline),
        k => k,
    };
    let on = match on {
        "middle" => m.x_height / 2.0,
        "central" => (m.ascent - m.descent) / 2.0,
        "hanging" => m.ascent * 0.8,
        "mathematical" => m.ascent / 2.0,
        "text-before-edge" | "text-top" | "before-edge" => m.ascent,
        "text-after-edge" | "text-bottom" | "after-edge" | "ideographic" => -m.descent,
        _ => 0.0,
    };
    let up = match s.words.get(Word::BaselineShift) {
        "sub" => -(m.ascent + m.descent) / 5.0,
        "super" => (m.ascent + m.descent) / 3.0,
        v => length(v, s.font_size, m.ascent + m.descent).unwrap_or(0.0),
    };
    on - up
}

/// A letter whose place in its part of the text is known.
struct Placed {
    node: NodeId,
    path: Option<Path>,
    x: f32,
    y: f32,
    width: f32,
    turn: f32,
    line: Option<usize>,
}

/// Ends a part of the text that hangs together.
fn settle(part: &mut [Placed], anchor: &str, rtl: bool, from: f32, to: f32) {
    let by = match (anchor, rtl) {
        ("middle", _) => (from - to) / 2.0,
        ("end", false) | ("start", true) => from - to,
        _ => return,
    };
    part.iter_mut().for_each(|p| p.x += by);
}

pub fn write(path: &Path, out: &mut String) {
    let n = |v: f32| (v * 1000.0).round() / 1000.0;
    for s in path.segments() {
        let _ = match s {
            PathSegment::MoveTo(p) => write!(out, "M{} {}", n(p.x), n(p.y)),
            PathSegment::LineTo(p) => write!(out, "L{} {}", n(p.x), n(p.y)),
            PathSegment::QuadTo(a, p) => write!(out, "Q{} {} {} {}", n(a.x), n(a.y), n(p.x), n(p.y)),
            PathSegment::CubicTo(a, b, p) => {
                write!(out, "C{} {} {} {} {} {}", n(a.x), n(a.y), n(b.x), n(b.y), n(p.x), n(p.y))
            }
            PathSegment::Close => write!(out, "Z"),
        };
    }
}

/// The shapes of a `<text>`, for each piece of text in it.
pub fn shapes(
    doc: &Document,
    styles: &StyleTree,
    text: &dyn TextBackend,
    id: NodeId,
    size: (f32, f32),
) -> HashMap<NodeId, String> {
    let mut w = Walk { doc, styles, letters: Vec::new(), lines: Vec::new(), size };
    w.element(id, None, 0);
    if w.letters.last().is_some_and(|l| l.c == ' ') {
        w.letters.pop();
    }
    let letters = &w.letters;
    let mut placed: Vec<Placed> = Vec::new();
    let (mut x, mut y) = (0.0f32, 0.0f32);
    // Where the part of the text begins that is moved as a whole.
    let (mut first, mut from, mut anchor) = (0, 0.0, None::<(&str, bool)>);
    let mut i = 0;
    while i < letters.len() {
        let l = &letters[i];
        let begins = l.at != [None; 2] || i > 0 && l.line != letters[i - 1].line;
        if begins || i == 0 {
            if let Some((a, rtl)) = anchor {
                settle(&mut placed[first..], a, rtl, from, x);
            }
            if l.line.is_some() && l.at[0].is_none() {
                (x, y) = (0.0, 0.0);
            }
            (x, y) = (l.at[0].unwrap_or(x), l.at[1].unwrap_or(y));
            (first, from) = (placed.len(), x);
            anchor = Some((l.style.words.get(Word::TextAnchor), l.style.rtl));
        }
        (x, y) = (x + l.shift[0].unwrap_or(0.0), y + l.shift[1].unwrap_or(0.0));
        let alone = |l: &Letter| l.at != [None; 2] || l.shift != [None; 2] || l.turn.is_some();
        let more = letters[i + 1..].iter().take_while(|o| o.node == l.node && !alone(o) && l.turn.is_none()).count();
        let run: String = letters[i..=i + more].iter().map(|l| l.c).collect();
        i += more + 1;
        let s = &l.style;
        let shaped = text.shape(&run, s);
        let m = text.metrics(s);
        let base = y + sink(s, &m);
        for (n, g) in shaped.glyphs.iter().enumerate() {
            let end = shaped.glyphs.get(n + 1).map_or(shaped.width, |g| g.x);
            placed.push(Placed {
                node: l.node,
                path: text.outline(g.font, g.id, shaped.size),
                x: x + g.x,
                y: base - g.y,
                width: end - g.x,
                turn: l.turn.unwrap_or(0.0),
                line: l.line,
            });
        }
        let thick = (s.font_size / 14.0).max(0.01);
        let lines = [
            (s.underline_color, m.underline_offset),
            (s.overline_color, -m.ascent),
            (s.strike_color, -m.x_height / 2.0),
        ];
        for (_, at) in lines.into_iter().filter(|l| l.0.is_some()) {
            let r = resvg::tiny_skia::Rect::from_xywh(0.0, 0.0, shaped.width, thick);
            let path = r.map(resvg::tiny_skia::PathBuilder::from_rect);
            let (node, width) = (l.node, shaped.width);
            placed.push(Placed { node, path, x, y: base + at, width, turn: 0.0, line: l.line });
        }
        x += shaped.width;
    }
    if let Some((a, rtl)) = anchor {
        // Only a text in one piece can be stretched.
        if first == 0 {
            x += stretch(doc, id, &mut placed);
        }
        settle(&mut placed[first..], a, rtl, from, x);
    }
    let mut out: HashMap<NodeId, String> = HashMap::default();
    for p in placed {
        let Some(path) = p.path else { continue };
        let t = match p.line {
            None if p.turn == 0.0 => Transform::from_translate(p.x, p.y),
            None => Transform::from_translate(p.x, p.y).pre_concat(Transform::from_rotate(p.turn)),
            Some(l) => {
                let l = &w.lines[l];
                let Some((at, turn)) = l.at(l.start + p.x + p.width / 2.0) else { continue };
                Transform::from_translate(at.x, at.y)
                    .pre_concat(Transform::from_rotate(turn))
                    .pre_translate(-p.width / 2.0, p.y)
                    .pre_concat(Transform::from_rotate(p.turn))
            }
        };
        if let Some(path) = path.transform(t) {
            write(&path, out.entry(p.node).or_default());
        }
    }
    out
}

/// `textLength`: the letters move until the text is as long as it says.
/// Returns by how much it has become longer.
fn stretch(doc: &Document, id: NodeId, all: &mut [Placed]) -> f32 {
    let Some(want) = doc.attr(id, "textlength").and_then(|v| length(v, 16.0, 0.0)).filter(|v| *v > 0.0) else {
        return 0.0;
    };
    let low = all.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
    let high = all.iter().map(|p| p.x + p.width).fold(f32::NEG_INFINITY, f32::max);
    if all.len() < 2 || high <= low {
        return 0.0;
    }
    if doc.attr(id, "lengthadjust").is_some_and(|v| v.eq_ignore_ascii_case("spacingAndGlyphs")) {
        let k = want / (high - low);
        for p in all {
            p.x = low + (p.x - low) * k;
            p.path = p.path.take().and_then(|o| o.transform(Transform::from_scale(k, 1.0)));
        }
        return want - (high - low);
    }
    let each = (want - (high - low)) / (all.len() - 1) as f32;
    all.iter_mut().enumerate().for_each(|(i, p)| p.x += each * i as f32);
    want - (high - low)
}
