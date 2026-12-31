//! Computed values of what is written in several parts, under a second name,
//! or only on few elements.

use super::style::{color, four, gradient, lp, number, px};
use crate::css::anchor;
use crate::css::background::{self, Area, Composite, Image, Layers};
use crate::css::frame::{self, BorderImage};
use crate::css::grid::{Breadth, Count, Item, Line, Track, Tracks};
use crate::css::property::{Bidi, BorderStyle, LineHeight, VerticalAlign, WhiteSpace, physical};
use crate::css::shape::{Around, Clip, Reach, Shape};
use crate::css::values::Lp;
use crate::css::words::{self, Word};
use crate::style::{Columns, ComputedStyle, CounterList, Rare};

/// `get` asks for another property of the same element.
pub fn text(s: &ComputedStyle, name: &str, get: &mut dyn FnMut(&str) -> String) -> Option<String> {
    if let Some(w) = words::find(name) {
        let raw = s.words.get(w);
        return Some(match w {
            Word::EmphasisColor | Word::StrokeColor => color(s.words.color(w, s.color)),
            Word::Caret if raw == "auto" => color(s.color),
            Word::Caret => color(s.words.color(w, s.color)),
            Word::WordSpacing | Word::StrokeWidth => px(s.words.px(w)),
            _ => raw.into(),
        });
    }
    parts(s, name, get).or_else(|| logical(s, name, get)).or_else(|| layers(s, name)).or_else(|| rare(s, name))
}

/// The same values of several properties are written once.
fn alike(names: &[&str], get: &mut dyn FnMut(&str) -> String) -> String {
    let all: Vec<String> = names.iter().map(|n| get(n)).collect();
    if all.iter().all(|v| *v == all[0]) { all[0].clone() } else { all.join(" ") }
}

/// Only if all sides are the same there is a text for the shorthand.
fn border(sides: &[&str], get: &mut dyn FnMut(&str) -> String) -> String {
    let mut one = |side: &str| ["width", "style", "color"].map(|p| get(&format!("border-{side}-{p}"))).join(" ");
    let first = one(sides[0]);
    if sides.iter().all(|s| one(s) == first) { first } else { String::new() }
}

fn parts(s: &ComputedStyle, name: &str, get: &mut dyn FnMut(&str) -> String) -> Option<String> {
    const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
    let edges = |of: &str| SIDES.map(|s| of.replace('*', s));
    let mut all = |names: &[&str]| -> Vec<String> { names.iter().map(|n| get(n)).collect() };
    /// What says nothing new is left out.
    fn told(all: Vec<String>, usual: &[&str]) -> Option<String> {
        let new: Vec<String> = all.into_iter().zip(usual).filter(|(v, u)| v != *u).map(|(v, _)| v).collect();
        Some(if new.is_empty() { usual[0].into() } else { new.join(" ") })
    }
    Some(match name {
        "border" => border(&SIDES, get),
        "border-top" | "border-right" | "border-bottom" | "border-left" => border(&[&name[7..]], get),
        "border-block" => border(&["top", "bottom"], get),
        "border-inline" => border(&["left", "right"], get),
        "border-style" => four(edges("border-*-style").map(|n| get(&n))),
        "border-color" => four(edges("border-*-color").map(|n| get(&n))),
        "inset" => four(SIDES.map(&mut *get)),
        "scroll-margin" | "scroll-padding" => four(SIDES.map(|n| get(&format!("{name}-{n}")))),
        "outline" => all(&["outline-width", "outline-style", "outline-color"]).join(" "),
        "flex" => all(&["flex-grow", "flex-shrink", "flex-basis"]).join(" "),
        "flex-flow" => all(&["flex-direction", "flex-wrap"]).join(" "),
        "gap" | "grid-gap" => alike(&["row-gap", "column-gap"], get),
        "place-content" => alike(&["align-content", "justify-content"], get),
        "place-items" => match get("justify-items") {
            j if j == "legacy" => get("align-items"),
            _ => alike(&["align-items", "justify-items"], get),
        },
        "place-self" => alike(&["align-self", "justify-self"], get),
        "overflow-block" => get("overflow-y"),
        "overflow-inline" => get("overflow-x"),
        "overscroll-behavior" => alike(&["overscroll-behavior-x", "overscroll-behavior-y"], get),
        "overscroll-behavior-block" => get("overscroll-behavior-y"),
        "overscroll-behavior-inline" => get("overscroll-behavior-x"),
        "list-style" => all(&["list-style-position", "list-style-image", "list-style-type"]).join(" "),
        "columns" => return told(all(&["column-width", "column-count"]), &["auto", "auto"]),
        "column-rule" => {
            let v = all(&["column-rule-width", "column-rule-style", "column-rule-color"]);
            return told(v, &["", "none", ""]);
        }
        "container" => match (get("container-name"), get("container-type")) {
            (n, t) if t == "normal" => n,
            (n, t) => format!("{n} / {t}"),
        },
        "text-wrap" => return told(all(&["text-wrap-mode", "text-wrap-style"]), &["wrap", "auto"]),
        "text-decoration-inset" => {
            let of = |w: Word| if s.words.get(w) == "auto" { "auto".into() } else { px(s.words.px(w)) };
            let (a, b) = (of(Word::InsetStart), of(Word::InsetEnd));
            if a == b { a } else { format!("{a} {b}") }
        }
        "text-box" => match (get("text-box-trim"), get("text-box-edge")) {
            (t, e) if t == "none" && e == "auto" => "normal".into(),
            (t, e) if e == "auto" => t,
            (t, e) if t == "trim-both" => e,
            (t, e) => format!("{t} {e}"),
        },
        "text-emphasis" => all(&["text-emphasis-style", "text-emphasis-color"]).join(" "),
        "-webkit-text-stroke" => all(&["-webkit-text-stroke-width", "-webkit-text-stroke-color"]).join(" "),
        "text-decoration" => {
            let mut v = all(&["text-decoration-line", "text-decoration-thickness", "text-decoration-style"]);
            v.push(match s.line_color {
                Some(c) if c != s.color => color(c),
                _ => String::new(),
            });
            return told(v, &["none", "auto", "solid", ""]);
        }
        "font-synthesis" => {
            let on = [("weight", "weight"), ("style", "style"), ("small-caps", "small-caps")];
            let on = on.map(|(n, p)| if get(&format!("font-synthesis-{p}")) == "none" { "" } else { n });
            let on: Vec<&str> = on.into_iter().filter(|n| !n.is_empty()).collect();
            if on.is_empty() { "none".into() } else { on.join(" ") }
        }
        "font-variant" => {
            let v = all(&[
                "font-variant-ligatures",
                "font-variant-caps",
                "font-variant-alternates",
                "font-variant-numeric",
                "font-variant-east-asian",
                "font-variant-position",
            ]);
            return told(v, &["normal"; 6]);
        }
        "font" => {
            let caps = get("font-variant-caps");
            // The shorthand cannot say everything.
            let says = |c: &str| matches!(c, "normal" | "small-caps");
            if !says(&caps) || s.font_width != 100.0 {
                return Some(String::new());
            }
            let mut v = vec![get("font-style"), caps, get("font-weight")];
            v.retain(|v| v != "normal" && v != "400");
            let height =
                if s.line_height == LineHeight::Normal { String::new() } else { format!(" / {}", get("line-height")) };
            v.push(px(s.font_size) + &height);
            v.push(get("font-family"));
            v.join(" ")
        }
        "marker" => alike(&["marker-start", "marker-mid", "marker-end"], get),
        "offset" => {
            let v = all(&["offset-path", "offset-distance", "offset-rotate", "offset-anchor"]);
            let hold = if v[3] == "auto" { String::new() } else { format!(" / {}", v[3]) };
            format!("{}{hold}", v[..3].join(" "))
        }
        "grid-row" => lines(&all(&["grid-row-start", "grid-row-end"])),
        "grid-column" => lines(&all(&["grid-column-start", "grid-column-end"])),
        "grid-area" => lines(&all(&["grid-row-start", "grid-column-start", "grid-row-end", "grid-column-end"])),
        "grid-template" => {
            let v = all(&["grid-template-rows", "grid-template-columns", "grid-template-areas"]);
            match (v[2].as_str(), v[0].as_str(), v[1].as_str()) {
                ("none", "none", "none") => "none".into(),
                ("none", r, c) => format!("{r} / {c}"),
                _ => format!("{} / {}", rows_with_areas(&v[0], &v[2]), v[1]),
            }
        }
        "grid" => all(&[
            "grid-template-rows",
            "grid-template-columns",
            "grid-template-areas",
            "grid-auto-flow",
            "grid-auto-rows",
            "grid-auto-columns",
        ])
        .join(" / "),
        "border-image" => {
            let v = all(&["border-image-source", "border-image-slice", "border-image-width", "border-image-outset"]);
            if v[0] == "none" {
                return Some("none".into());
            }
            format!("{} {} / {} / {} {}", v[0], v[1], v[2], v[3], get("border-image-repeat"))
        }
        "background" => {
            let one = |i: usize, l: &Layers| {
                let head =
                    if i + 1 == l.images.len().max(1) { color(s.background_color()) + " " } else { String::new() };
                let picture = l.images.get(i).map_or("none".into(), |p| image(p, s));
                let (at, repeat, fixed) = (place(l, i), repeat(l, i), if l.is_fixed(i) { "fixed" } else { "scroll" });
                let areas = [l.origin(i), l.clip(i)].map(area).join(" ");
                format!("{head}{picture} {repeat} {fixed} {at} / {} {areas}", extent(l, i))
            };
            let l = s.layers.as_deref().cloned().unwrap_or_default();
            (0..l.images.len().max(1)).map(|i| one(i, &l)).collect::<Vec<_>>().join(", ")
        }
        "mask" | "-webkit-mask" => {
            let Some(l) = s.mask.as_deref().filter(|l| l.has_image()) else { return Some("none".into()) };
            let one = |i: usize| {
                let mut v = vec![image(&l.images[i], s)];
                let (at, big) = (place(l, i), extent(l, i));
                match (at.as_str(), big.as_str()) {
                    ("0% 0%", "auto") => {}
                    (_, "auto") => v.push(at),
                    _ => v.push(format!("{at} / {big}")),
                }
                v.push(repeat(l, i));
                match (area(l.origin(i)), area(l.clip(i))) {
                    ("border-box", "border-box") => {}
                    (a, b) if a == b => v.push(a.into()),
                    (a, b) => v.push(format!("{a} {b}")),
                }
                v.push(composite(l.composite(i)).into());
                v.retain(|v| v != "repeat" && v != "add");
                v.join(" ")
            };
            (0..l.images.len()).map(one).collect::<Vec<_>>().join(", ")
        }
        _ => return None,
    })
}

/// `a / b / c / d` without what follows from the others.
fn lines(all: &[String]) -> String {
    let mut n = all.len();
    let follows = |i: usize| -> &str {
        // The end follows from the start, and everything from the first.
        let from = &all[if all.len() == 4 && i == 3 { 1 } else { 0 }];
        let is_name = from != "auto" && !from.starts_with("span ") && from.parse::<i32>().is_err();
        if is_name { from } else { "auto" }
    };
    while n > 1 && all[n - 1] == follows(n - 1) {
        n -= 1;
    }
    all[..n].join(" / ")
}

fn rows_with_areas(rows: &str, areas: &str) -> String {
    let rows: Vec<&str> = if rows == "none" { Vec::new() } else { rows.split(' ').collect() };
    let areas = areas.split_inclusive("\" ").map(str::trim);
    let one = |(i, a): (usize, &str)| match rows.get(i) {
        Some(r) if *r != "auto" => format!("{a} {r}"),
        _ => a.to_string(),
    };
    areas.enumerate().map(one).collect::<Vec<_>>().join(" ")
}

fn logical(s: &ComputedStyle, name: &str, get: &mut dyn FnMut(&str) -> String) -> Option<String> {
    let is_logical =
        name.contains("-inline") || name.contains("-block") || matches!(name, "inline-size" | "block-size");
    if is_logical {
        let scroll = ["scroll-margin-", "scroll-padding-"].into_iter().find_map(|p| Some((p, name.strip_prefix(p)?)));
        let turn = |n: &str| -> String {
            let (a, b) = if s.rtl { ("right", "left") } else { ("left", "right") };
            // The table is made for text from left to right.
            n.replace("left", "\u{1}").replace("right", b).replace('\u{1}', a)
        };
        if let Some((head, side)) = scroll {
            let sides: &[&str] = match side {
                "inline" => &["left", "right"],
                "block" => &["top", "bottom"],
                "inline-start" => &["left"],
                "inline-end" => &["right"],
                "block-start" => &["top"],
                _ => &["bottom"],
            };
            let names: Vec<String> = sides.iter().map(|s| format!("{head}{}", turn(s))).collect();
            return Some(alike(&names.iter().map(|n| &**n).collect::<Vec<_>>(), get));
        }
        let names: Vec<String> = physical(name).iter().map(|n| turn(n)).collect();
        return match names.len() {
            0 => None,
            // The start or end of a block as a whole.
            3 => Some(names.iter().map(|n| get(n)).collect::<Vec<_>>().join(" ")),
            _ => Some(alike(&names.iter().map(|n| &**n).collect::<Vec<_>>(), get)),
        };
    }
    let corner = match (name, s.rtl) {
        ("border-start-start-radius", false) | ("border-start-end-radius", true) => "border-top-left-radius",
        ("border-start-end-radius", false) | ("border-start-start-radius", true) => "border-top-right-radius",
        ("border-end-end-radius", false) | ("border-end-start-radius", true) => "border-bottom-right-radius",
        ("border-end-start-radius", false) | ("border-end-end-radius", true) => "border-bottom-left-radius",
        _ => return None,
    };
    Some(get(corner))
}

pub fn image(i: &Image, s: &ComputedStyle) -> String {
    match i {
        Image::None => "none".into(),
        Image::Url(u) => format!("url(\"{u}\")"),
        Image::Gradient(g) => gradient(g, s.color),
    }
}

fn area(a: Area) -> &'static str {
    match a {
        Area::Border => "border-box",
        Area::Padding => "padding-box",
        Area::Content => "content-box",
    }
}

fn composite(c: Composite) -> &'static str {
    match c {
        Composite::Add => "add",
        Composite::Subtract => "subtract",
        Composite::Intersect => "intersect",
        Composite::Exclude => "exclude",
    }
}

fn place(l: &Layers, i: usize) -> String {
    if !l.is_placed() {
        return "0% 0%".into();
    }
    let (x, y) = l.position(i);
    format!("{} {}", lp(&x), lp(&y))
}

fn repeat(l: &Layers, i: usize) -> String {
    match l.repeat(i) {
        (true, true) => "repeat",
        (true, false) => "repeat-x",
        (false, true) => "repeat-y",
        (false, false) => "no-repeat",
    }
    .into()
}

fn extent(l: &Layers, i: usize) -> String {
    let one = |v: &Option<crate::css::values::Lp>| v.as_ref().map_or("auto".into(), lp);
    match l.size(i) {
        background::Size::Cover => "cover".into(),
        background::Size::Contain => "contain".into(),
        background::Size::Length(None, None) => "auto".into(),
        background::Size::Length(a, None) => one(&a),
        background::Size::Length(a, b) => format!("{} {}", one(&a), one(&b)),
    }
}

/// The lists of backgrounds and masks.
fn layers(s: &ComputedStyle, name: &str) -> Option<String> {
    let name = name.strip_prefix("-webkit-").unwrap_or(name);
    let mut nothing = Layers::default();
    let (l, name) = match name.strip_prefix("mask-") {
        Some(n) => {
            nothing.is_mask = true;
            (s.mask.as_deref(), n)
        }
        None => (s.layers.as_deref(), name.strip_prefix("background-")?),
    };
    let l = l.unwrap_or(&nothing);
    let one = |i: usize| -> Option<String> {
        Some(match name {
            "size" => extent(l, i),
            "position" => place(l, i),
            "position-x" | "position-y" if !l.is_placed() => "0%".into(),
            "position-x" => lp(&l.position(i).0),
            "position-y" => lp(&l.position(i).1),
            "repeat" => repeat(l, i),
            "origin" => area(l.origin(i)).into(),
            "clip" if s.clip_text && !l.is_mask => "text".into(),
            "clip" => area(l.clip(i)).into(),
            "image" => l.images.get(i).map_or("none".into(), |p| image(p, s)),
            "composite" => composite(l.composite(i)).into(),
            "blend-mode" => l.blend(i).text().into(),
            "attachment" => if l.is_fixed(i) { "fixed" } else { "scroll" }.into(),
            _ => return None,
        })
    };
    let all: Option<Vec<String>> = (0..l.images.len().max(1)).map(one).collect();
    Some(all?.join(", "))
}

fn breadth(b: &Breadth) -> String {
    match b {
        Breadth::Len(l) => lp(l),
        Breadth::Fr(n) => format!("{}fr", number(*n)),
        Breadth::Auto => "auto".into(),
        Breadth::MinContent => "min-content".into(),
        Breadth::MaxContent => "max-content".into(),
        Breadth::FitContent(l) => format!("fit-content({})", lp(l)),
    }
}

fn track(t: &Track) -> String {
    match (&t.min, &t.max) {
        // `1fr` alone is never narrower than its contents.
        (Breadth::Auto, m @ (Breadth::Fr(_) | Breadth::FitContent(_))) => breadth(m),
        (a, b) if a == b => breadth(a),
        (a, b) => format!("minmax({}, {})", breadth(a), breadth(b)),
    }
}

fn tracks(all: &Tracks, none: &str) -> String {
    let one = |i: &Item| match i {
        Item::Track(t) => track(t),
        Item::Names(n) => format!("[{}]", n.join(" ")),
        Item::Sub => "subgrid".into(),
        Item::Repeat(n, inner) => {
            let n = match n {
                Count::Times(n) => n.to_string(),
                Count::Fill(false) => "auto-fill".into(),
                Count::Fill(true) => "auto-fit".into(),
            };
            format!("repeat({n}, {})", tracks(inner, ""))
        }
    };
    if all.is_empty() { none.into() } else { all.iter().map(one).collect::<Vec<_>>().join(" ") }
}

fn line(l: &Line) -> String {
    match l {
        Line::Auto => "auto".into(),
        Line::Number(n) => n.to_string(),
        Line::Span(n) => format!("span {n}"),
        Line::Name(n) => n.to_string(),
    }
}

fn counters(l: &Option<CounterList>) -> String {
    let one = |(n, v): &(Box<str>, i32)| format!("{n} {v}");
    l.as_ref().map_or("none".into(), |l| l.iter().map(one).collect::<Vec<_>>().join(" "))
}

fn frame(b: &BorderImage, name: &str, s: &ComputedStyle) -> Option<String> {
    let extents = |e: &[frame::Extent; 4]| {
        four([0, 1, 2, 3].map(|i| match &e[i] {
            frame::Extent::Times(n) => number(*n),
            frame::Extent::Length(l) => lp(l),
            frame::Extent::Auto => "auto".into(),
        }))
    };
    Some(match name {
        "border-image-source" => image(&b.source, s),
        "border-image-slice" => {
            let one = |(v, percent): (f32, bool)| number(v) + if percent { "%" } else { "" };
            four(b.slice.map(one)) + if b.middle { " fill" } else { "" }
        }
        "border-image-width" => extents(&b.width),
        "border-image-outset" => extents(&b.outset),
        "border-image-repeat" => {
            let one = |f: frame::Fill| match f {
                frame::Fill::Stretch => "stretch",
                frame::Fill::Repeat => "repeat",
                frame::Fill::Round => "round",
                frame::Fill::Space => "space",
            };
            let [x, y] = b.fills.map(one);
            if x == y { x.into() } else { format!("{x} {y}") }
        }
        _ => return None,
    })
}

fn columns(c: &Columns, name: &str, s: &ComputedStyle) -> Option<String> {
    Some(match name {
        "column-count" => c.count.map_or("auto".into(), |n| n.to_string()),
        "column-width" => c.width.map_or("auto".into(), px),
        "column-fill" => if c.fills { "auto" } else { "balance" }.into(),
        "column-rule-width" => px(c.rule.0),
        "column-rule-style" => c.rule.1.text().into(),
        "column-rule-color" => color(c.rule.2.unwrap_or(s.color)),
        _ => return None,
    })
}

fn scrolling(r: &Rare, name: &str) -> Option<String> {
    let side = |n: &str| ["top", "right", "bottom", "left"].iter().position(|s| *s == n);
    if let Some(i) = name.strip_prefix("scroll-margin-").and_then(side) {
        return Some(px(r.snap_margin[i]));
    }
    if let Some(i) = name.strip_prefix("scroll-padding-").and_then(side) {
        let v = lp(&r.snap_padding[i]);
        return Some(if v == "0px" { "auto".into() } else { v });
    }
    Some(match name {
        "scrollbar-width" => r.bars.text().into(),
        "overscroll-behavior-x" => if r.contained[0] { "contain" } else { "auto" }.into(),
        "overscroll-behavior-y" => if r.contained[1] { "contain" } else { "auto" }.into(),
        "scroll-snap-stop" => if r.snap_stop { "always" } else { "normal" }.into(),
        "scroll-snap-type" => r.snap.as_ref().map_or("none".into(), |t| {
            let axes = match t.axes {
                [true, true] => "both",
                [true, false] => "x",
                _ => "y",
            };
            if t.always { format!("{axes} mandatory") } else { axes.into() }
        }),
        "scroll-snap-align" => {
            let one = |a: Option<f32>| match a {
                None => "none",
                Some(0.0) => "start",
                Some(1.0) => "end",
                Some(_) => "center",
            };
            let [x, y] = r.snap_align.map(one);
            // First up and down, then sideways.
            if x == y { x.into() } else { format!("{y} {x}") }
        }
        "field-sizing" => if r.fitted { "content" } else { "fixed" }.into(),
        _ => return None,
    })
}

fn tied(r: &Rare, name: &str) -> Option<String> {
    let nothing = anchor::Tether::default();
    let t = r.tether.as_deref().unwrap_or(&nothing);
    let list = |l: &[Box<str>]| match l {
        [] => "none".to_string(),
        [one] if one.is_empty() => "all".into(),
        l => l.join(", "),
    };
    Some(match name {
        "anchor-name" => list(&t.names),
        "anchor-scope" => list(&t.scope),
        "position-visibility" => match t.shown {
            anchor::Shown::WithAnchor => "anchor-visible",
            anchor::Shown::Always => "always",
            anchor::Shown::WithRoom => "no-overflow",
        }
        .into(),
        "position-try-order" => match t.order {
            None => "normal",
            Some(false) => "most-width",
            Some(true) => "most-height",
        }
        .into(),
        "position-anchor" => match t.to.as_deref() {
            None => "normal".into(),
            Some("") => "auto".into(),
            Some(n) => n.into(),
        },
        _ => return None,
    })
}

/// A shape, and the box it refers to.
pub(super) fn clip(c: &Clip) -> String {
    let point = |(x, y): &(Lp, Lp)| format!("{} {}", lp(x), lp(y));
    let reach = |r: &Reach| match r {
        Reach::Closest => "closest-side".into(),
        Reach::Farthest => "farthest-side".into(),
        Reach::Length(l) => lp(l),
    };
    let shape = match &c.shape {
        Shape::Inset(s, r) => {
            let (sides, round) = (four(s.each_ref().map(lp)), four(r.each_ref().map(lp)));
            if round == "0px" { format!("inset({sides})") } else { format!("inset({sides} round {round})") }
        }
        Shape::Circle(Reach::Closest, c) => format!("circle(at {})", point(c)),
        Shape::Circle(r, c) => format!("circle({} at {})", reach(r), point(c)),
        Shape::Ellipse([Reach::Closest, Reach::Closest], c) => format!("ellipse(at {})", point(c)),
        Shape::Ellipse([a, b], c) => format!("ellipse({} {} at {})", reach(a), reach(b), point(c)),
        Shape::Polygon(odd, p) => {
            let all = p.iter().map(point).collect::<Vec<_>>().join(", ");
            format!("polygon({}{all})", if *odd { "evenodd, " } else { "" })
        }
        Shape::Path(odd, p, _) => format!("path({}\"{p}\")", if *odd { "evenodd, " } else { "" }),
        Shape::Whole => String::new(),
    };
    let around = match c.around {
        None => "",
        Some(Around::Margin) => "margin-box",
        Some(Around::Border) => "border-box",
        Some(Around::Padding) => "padding-box",
        Some(Around::Content) => "content-box",
    };
    [shape.as_str(), around].join(" ").trim().into()
}

/// What only pictures made of lines have, as it was written.
fn drawing(s: &ComputedStyle, name: &str) -> Option<String> {
    let usual = match name {
        "fill" | "stop-color" => "rgb(0, 0, 0)",
        "stroke" | "stroke-dasharray" => "none",
        "stroke-width" => "1px",
        "stroke-linecap" => "butt",
        "stroke-linejoin" => "miter",
        "stroke-dashoffset" => "0px",
        "stroke-miterlimit" => "4",
        "stroke-opacity" | "fill-opacity" | "stop-opacity" => "1",
        "fill-rule" | "clip-rule" => "nonzero",
        "flood-color" => "rgb(0, 0, 0)",
        "lighting-color" => "rgb(255, 255, 255)",
        "flood-opacity" => "1",
        "marker-start" | "marker-mid" | "marker-end" => "none",
        "shape-rendering" => "auto",
        "color-interpolation" => "srgb",
        "color-interpolation-filters" => "linearrgb",
        "mask-type" => "luminance",
        "cx" | "cy" | "r" | "x" | "y" => "0px",
        "rx" | "ry" => "auto",
        "d" => "none",
        _ => return None,
    };
    let find = |l: &Option<std::sync::Arc<crate::svg::Props>>| {
        l.as_ref().and_then(|l| l.iter().find(|p| p.0 == name)).map(|p| p.1.to_string())
    };
    let raw = find(&s.svg_own).or_else(|| find(&s.svg)).unwrap_or_else(|| usual.into());
    if raw.eq_ignore_ascii_case("currentcolor") {
        return Some(color(s.color));
    }
    let v = crate::css::syntax::parse_values(&raw);
    if let ([one], "fill" | "stroke" | "stop-color" | "flood-color" | "lighting-color") = (&v[..], name)
        && let Some(c) = crate::css::color::parse(one)
    {
        return Some(color(c.unwrap_or(s.color)));
    }
    if name == "stroke-dasharray" && raw != "none" {
        let one = |n: &str| if n.parse::<f32>().is_ok() { format!("{n}px") } else { n.to_string() };
        return Some(raw.split(',').map(one).collect::<Vec<_>>().join(", "));
    }
    let is_length = matches!(name, "stroke-width" | "stroke-dashoffset" | "cx" | "cy" | "r" | "x" | "y" | "rx" | "ry")
        && raw.parse::<f32>().is_ok();
    Some(if is_length { raw + "px" } else { raw })
}

fn rare(s: &ComputedStyle, name: &str) -> Option<String> {
    if let Some(t) = drawing(s, name) {
        return Some(t);
    }
    if name.starts_with("border-image-") {
        return frame(s.frame.as_deref().unwrap_or(&BorderImage::default()), name, s);
    }
    if name.starts_with("column-") && name != "column-gap" && name != "column-span" {
        let nothing = Columns { rule: (3.0, BorderStyle::None, None), ..Columns::default() };
        return columns(s.columns.as_deref().unwrap_or(&nothing), name, s);
    }
    let nothing = Rare::default();
    let few = s.rare.as_deref().unwrap_or(&nothing);
    if let Some(t) = scrolling(few, name).or_else(|| tied(few, name)) {
        return Some(t);
    }
    let grid = s.grid.as_deref();
    let side = |i: usize| s.grid_place.as_ref().map_or("auto".into(), |p| line(&p[i]));
    Some(match name {
        "clip-path" => clip(s.clip_path.as_deref()?),
        "shape-outside" => match s.words.own_text(Word::ShapeImage) {
            Some(u) => format!("url(\"{}\")", u.strip_prefix(words::SHAPE).unwrap_or(u)),
            None => s.shape.as_deref().map_or("none".into(), clip),
        },
        n if n.starts_with("offset-") => {
            let t = s.transform.as_deref().cloned().unwrap_or_default();
            return t.road_text(n);
        }
        "zoom" => number(s.zoom),
        "color-scheme" => s.words.get(Word::Scheme).into(),
        "contain-intrinsic-size" => alike(&["contain-intrinsic-width", "contain-intrinsic-height"], &mut |n| {
            words::find(n).map(|w| s.words.get(w).to_string()).unwrap_or_default()
        }),
        "column-span" => if s.spans_columns { "all" } else { "none" }.into(),
        "break-before" => if s.starts_column { "column" } else { "auto" }.into(),
        "page-break-before" => return rare(s, "break-before"),
        "page-break-after" => match s.words.get(Word::BreakAfter) {
            "page" => "always".into(),
            v => v.into(),
        },
        "clip" => "auto".into(),
        "contain-intrinsic-inline-size" => s.words.get(Word::ContainWidth).into(),
        "contain-intrinsic-block-size" => s.words.get(Word::ContainHeight).into(),
        "break-inside" | "page-break-inside" => if s.unbroken { "avoid" } else { "auto" }.into(),
        "appearance" | "-webkit-appearance" => if s.plain { "none" } else { "auto" }.into(),
        "aspect-ratio" => s.aspect_ratio.map_or("auto".into(), |r| {
            format!("{}{} / {}", if r.natural { "auto " } else { "" }, number(r.w), number(r.h))
        }),
        "accent-color" => s.accent.map_or("auto".into(), color),
        "-webkit-text-fill-color" => color(s.letters.unwrap_or(s.color)),
        "border-spacing" => match s.border_spacing {
            [x, y] if x == y => px(x),
            [x, y] => format!("{} {}", px(x), px(y)),
        },
        "content-visibility" => if s.hide_content { "hidden" } else { "visible" }.into(),
        "counter-reset" => counters(&s.counter_reset),
        "counter-increment" => counters(&s.counter_increment),
        "counter-set" => counters(&s.counter_set),
        "grid-template-columns" => tracks(grid.map_or(&Vec::new(), |g| &g.columns), "none"),
        "grid-template-rows" => tracks(grid.map_or(&Vec::new(), |g| &g.rows), "none"),
        "grid-auto-columns" => tracks(grid.map_or(&Vec::new(), |g| &g.auto_columns), "auto"),
        "grid-auto-rows" => tracks(grid.map_or(&Vec::new(), |g| &g.auto_rows), "auto"),
        "grid-template-areas" => {
            let row = |r: &Vec<Option<std::sync::Arc<str>>>| {
                let cells: Vec<&str> = r.iter().map(|c| c.as_deref().unwrap_or(".")).collect();
                format!("\"{}\"", cells.join(" "))
            };
            match grid.filter(|g| !g.areas.is_empty()) {
                Some(g) => g.areas.iter().map(row).collect::<Vec<_>>().join(" "),
                None => "none".into(),
            }
        }
        "grid-auto-flow" => match grid.map_or((false, false), |g| (g.flow_column, g.dense)) {
            (false, false) => "row",
            (false, true) => "dense",
            (true, false) => "column",
            (true, true) => "column dense",
        }
        .into(),
        "grid-column-start" => side(0),
        "grid-column-end" => side(1),
        "grid-row-start" => side(2),
        "grid-row-end" => side(3),
        "isolation" => if s.contexts & 1 != 0 { "isolate" } else { "auto" }.into(),
        "list-style-position" => if s.list_inside { "inside" } else { "outside" }.into(),
        "list-style-image" => match s.words.get(Word::ListImage) {
            "none" => "none".into(),
            u => format!("url(\"{u}\")"),
        },
        "object-position" => format!("{} {}", lp(&s.object_position.0), lp(&s.object_position.1)),
        "overflow-wrap" | "word-wrap" => if s.break_word { "break-word" } else { "normal" }.into(),
        "text-overflow" => if s.ellipsis { "ellipsis" } else { "clip" }.into(),
        "-webkit-line-clamp" => s.line_clamp.map_or("none".into(), |n| n.to_string()),
        "text-decoration-color" => color(s.line_color.unwrap_or(s.color)),
        "text-decoration-style" => s.line_look.text().into(),
        "text-decoration-thickness" => s.line_width.map_or("auto".into(), px),
        "text-underline-offset" => s.underline_offset.map_or("auto".into(), px),
        "text-wrap-mode" => {
            if matches!(s.white_space, WhiteSpace::NoWrap | WhiteSpace::Pre) { "nowrap" } else { "wrap" }.into()
        }
        "text-wrap-style" => if s.balance { "balance" } else { "auto" }.into(),
        "white-space-collapse" => match s.white_space {
            WhiteSpace::Normal | WhiteSpace::NoWrap => "collapse",
            WhiteSpace::PreLine => "preserve-breaks",
            WhiteSpace::Pre | WhiteSpace::PreWrap => "preserve",
        }
        .into(),
        "unicode-bidi" => match s.bidi {
            Bidi::Normal => "normal",
            Bidi::Isolate => "isolate",
            Bidi::Override => "bidi-override",
        }
        .into(),
        "vertical-align" => match s.vertical_align {
            VerticalAlign::Baseline => "baseline".into(),
            VerticalAlign::Sub => "sub".into(),
            VerticalAlign::Super => "super".into(),
            VerticalAlign::Middle => "middle".into(),
            VerticalAlign::Top => "top".into(),
            VerticalAlign::Bottom => "bottom".into(),
            VerticalAlign::TextTop => "text-top".into(),
            VerticalAlign::TextBottom => "text-bottom".into(),
            VerticalAlign::Shift(v) => px(v),
        },
        "scrollbar-color" => {
            s.bar_colors.map_or("auto".into(), |(thumb, groove)| format!("{} {}", color(thumb), color(groove)))
        }
        _ => return None,
    })
}
