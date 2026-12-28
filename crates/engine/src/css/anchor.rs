//! Boxes that are placed next to another one: `anchor-name`, `anchor()`,
//! `position-area` and what to try if there is no room.

use super::property::{Align, Size};
use super::syntax::{Cv, split_commas, words};
use super::values::{Calc, Lp};
use crate::style::ComputedStyle;
use std::sync::Arc;

/// Which edge of the anchor, whatever side the property is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Edge {
    Top,
    Right,
    Bottom,
    Left,
    /// From the start, 0 to 1.
    Part(f32),
    /// The same side as that of the property, or the other one.
    Inside,
    Outside,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum What {
    Edge(Edge),
    /// Its width, its height, or what the property is about.
    Size(Option<bool>),
}

/// `anchor()` or `anchor-size()`.
#[derive(Clone, Debug, PartialEq)]
pub struct Anchor {
    pub name: Option<Box<str>>,
    pub what: What,
    /// What holds if there is no such anchor.
    pub or: Option<Calc>,
}

/// The first and the last of three tracks: before, along and after the anchor.
pub type Tracks = (u8, u8);

/// What else to try. The three ways to turn it over: up and down, sideways,
/// and along the diagonal.
#[derive(Clone, Debug, PartialEq)]
pub enum Try {
    Rule(Option<Box<str>>, [bool; 3]),
    Area([Tracks; 2]),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shown {
    #[default]
    WithAnchor,
    Always,
    WithRoom,
}

/// How a box is tied to others.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tether {
    pub names: Vec<Box<str>>,
    /// Names that nobody outside sees. An empty one stands for all.
    pub scope: Vec<Box<str>>,
    /// The anchor without another name. An empty one is what opened a popover,
    /// as is nothing if there is an area.
    pub to: Option<Box<str>>,
    /// Sideways, and up and down.
    pub area: Option<[Tracks; 2]>,
    pub tries: Vec<Try>,
    /// Takes the one with the most room, by width or by height.
    pub order: Option<bool>,
    pub shown: Shown,
    /// What the element looks like with each of `tries`.
    pub options: Vec<Arc<ComputedStyle>>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TetherPart {
    Names(Vec<Box<str>>),
    Scope(Vec<Box<str>>),
    To(Option<Box<str>>),
    Area(Option<[Tracks; 2]>),
    Tries(Vec<Try>),
    Order(Option<bool>),
    Shown(Shown),
}

impl Tether {
    pub fn apply(&mut self, part: &TetherPart) {
        match part.clone() {
            TetherPart::Names(v) => self.names = v,
            TetherPart::Scope(v) => self.scope = v,
            TetherPart::To(v) => self.to = v,
            TetherPart::Area(v) => self.area = v,
            TetherPart::Tries(v) => self.tries = v,
            TetherPart::Order(v) => self.order = v,
            TetherPart::Shown(v) => self.shown = v,
        }
    }
}

fn dashed(v: &Cv) -> Option<Box<str>> {
    v.ident().filter(|k| k.starts_with("--")).map(Into::into)
}

/// The function, whatever it is used for.
pub fn function(name: &str, args: &[Cv], sum: &dyn Fn(&[Cv]) -> Option<Calc>) -> Option<Calc> {
    let mut parts = split_commas(args);
    let mut w = words(parts.next()?);
    let or = match parts.next() {
        Some(p) => Some(sum(p)?),
        None => None,
    };
    if parts.next().is_some() {
        return None;
    }
    let at = w.iter().position(|v| dashed(v).is_some());
    let own = at.and_then(|i| dashed(w.remove(i)));
    let what = if name == "anchor" {
        let [side] = w[..] else { return None };
        What::Edge(match side {
            Cv::Percent(p) => Edge::Part(p / 100.0),
            v => match v.ident()? {
                "top" => Edge::Top,
                "right" => Edge::Right,
                "bottom" => Edge::Bottom,
                "left" => Edge::Left,
                "start" | "self-start" => Edge::Part(0.0),
                "end" | "self-end" => Edge::Part(1.0),
                "center" => Edge::Part(0.5),
                "inside" => Edge::Inside,
                "outside" => Edge::Outside,
                _ => return None,
            },
        })
    } else {
        What::Size(match w[..] {
            [] => None,
            [v] => match v.ident()? {
                "width" | "inline" | "self-inline" => Some(false),
                "height" | "block" | "self-block" => Some(true),
                _ => return None,
            },
            _ => return None,
        })
    };
    Some(Calc::Anchor(Arc::new(Anchor { name: own, what, or })))
}

/// Sideways and up and down, or either if the word does not say which.
fn tracks(k: &str) -> Option<([Option<Tracks>; 2], bool)> {
    let k = k.strip_prefix("self-").unwrap_or(k);
    let (spans, k) = k.strip_prefix("span-").map_or((false, k), |k| (true, k.strip_prefix("self-").unwrap_or(k)));
    let start = if spans { (0, 1) } else { (0, 0) };
    let end = if spans { (1, 2) } else { (2, 2) };
    let x = |t| Some(([Some(t), None], false));
    let y = |t| Some(([None, Some(t)], false));
    match k {
        "left" | "x-start" | "inline-start" | "x-self-start" | "self-inline-start" => x(start),
        "right" | "x-end" | "inline-end" | "x-self-end" | "self-inline-end" => x(end),
        "top" | "y-start" | "block-start" | "y-self-start" | "self-block-start" => y(start),
        "bottom" | "y-end" | "block-end" | "y-self-end" | "self-block-end" => y(end),
        "start" => Some(([Some(start); 2], true)),
        "end" => Some(([Some(end); 2], true)),
        "center" if !spans => Some(([Some((1, 1)); 2], true)),
        "all" if spans => Some(([Some((0, 2)); 2], true)),
        _ => None,
    }
}

fn area(w: &[&Cv]) -> Option<[Tracks; 2]> {
    const ALL: Tracks = (0, 2);
    match w {
        [a] => match tracks(a.ident()?)? {
            ([Some(x), Some(y)], _) => Some([x, y]),
            ([x, y], _) => Some([x.unwrap_or(ALL), y.unwrap_or(ALL)]),
        },
        [a, b] => {
            let (one, two) = (tracks(a.ident()?)?, tracks(b.ident()?)?);
            match (one.1, two.1) {
                // Up and down comes first then.
                (true, true) => Some([two.0[0]?, one.0[1]?]),
                (false, true) => Some([one.0[0].or(two.0[0])?, one.0[1].or(two.0[1])?]),
                (true, false) => Some([two.0[0].or(one.0[0])?, two.0[1].or(one.0[1])?]),
                (false, false) => {
                    let alike = one.0[0].is_some() == two.0[0].is_some();
                    if alike { None } else { Some([one.0[0].or(two.0[0])?, one.0[1].or(two.0[1])?]) }
                }
            }
        }
        _ => None,
    }
}

fn tries(v: &[Cv]) -> Option<Vec<Try>> {
    if let [one] = words(v)[..]
        && one.is("none")
    {
        return Some(Vec::new());
    }
    let one = |p: &[Cv]| {
        let w = words(p);
        if let Some(a) = area(&w) {
            return Some(Try::Area(a));
        }
        let (mut name, mut flips) = (None, [false; 3]);
        for v in &w {
            let flip = ["flip-block", "flip-inline", "flip-start"].iter().position(|f| v.is(f));
            match (flip, dashed(v)) {
                (Some(i), _) if !flips[i] => flips[i] = true,
                (None, Some(n)) if name.is_none() => name = Some(n),
                _ => return None,
            }
        }
        (!w.is_empty()).then_some(Try::Rule(name, flips))
    };
    split_commas(v).map(one).collect()
}

fn order(v: &Cv) -> Option<Option<bool>> {
    match v.ident()? {
        "normal" => Some(None),
        "most-width" | "most-inline-size" => Some(Some(false)),
        "most-height" | "most-block-size" => Some(Some(true)),
        _ => None,
    }
}

pub fn parse(property: &str, v: &[Cv]) -> Option<Vec<TetherPart>> {
    use TetherPart as P;
    let w = words(v);
    let one = if let [one] = w[..] { one.ident() } else { None };
    let name = |p: &[Cv]| if let [n] = words(p)[..] { dashed(n) } else { None };
    let names = || split_commas(v).map(name).collect::<Option<Vec<_>>>();
    Some(vec![match property {
        "anchor-name" => P::Names(if one == Some("none") { Vec::new() } else { names()? }),
        "anchor-scope" => P::Scope(match one {
            Some("none") => Vec::new(),
            Some("all") => vec!["".into()],
            _ => names()?,
        }),
        "position-anchor" => match one? {
            "normal" | "none" => P::To(None),
            "auto" => P::To(Some("".into())),
            _ => P::To(Some(dashed(w[0])?)),
        },
        "position-area" | "inset-area" => P::Area(if one == Some("none") { None } else { Some(area(&w)?) }),
        "position-try-fallbacks" | "position-try-options" => P::Tries(tries(v)?),
        "position-try-order" => P::Order(order(w.first().filter(|_| w.len() == 1)?)?),
        "position-try" => {
            let by = w.first().and_then(|k| order(k));
            let rest = if by.is_some() { v.iter().position(|c| c.ident().is_some())? + 1 } else { 0 };
            return Some(vec![P::Order(by.flatten()), P::Tries(tries(&v[rest..])?)]);
        }
        "position-visibility" => P::Shown(match one? {
            "always" => Shown::Always,
            "anchors-visible" => Shown::WithAnchor,
            "no-overflow" => Shown::WithRoom,
            _ => return None,
        }),
        _ => return None,
    }])
}

// ---- Turning a box over ----

fn turn_calc(c: &Calc, how: usize) -> Calc {
    let one = |a: &Anchor| {
        let what = match (a.what, how) {
            (What::Edge(e), 0) => What::Edge(match e {
                Edge::Top => Edge::Bottom,
                Edge::Bottom => Edge::Top,
                Edge::Part(p) => Edge::Part(1.0 - p),
                e => e,
            }),
            (What::Edge(e), 1) => What::Edge(match e {
                Edge::Left => Edge::Right,
                Edge::Right => Edge::Left,
                Edge::Part(p) => Edge::Part(1.0 - p),
                e => e,
            }),
            (What::Edge(e), _) => What::Edge(match e {
                Edge::Left => Edge::Top,
                Edge::Top => Edge::Left,
                Edge::Right => Edge::Bottom,
                Edge::Bottom => Edge::Right,
                e => e,
            }),
            (What::Size(s), 2) => What::Size(s.map(|s| !s)),
            (what, _) => what,
        };
        Some(Calc::Anchor(Arc::new(Anchor { what, ..a.clone() })))
    };
    c.with_anchors(&one).unwrap_or_else(|| c.clone())
}

fn turn_size(s: &mut Size, how: usize) {
    if let Size::Len(Lp::Calc(c)) = s
        && c.has_anchors()
    {
        *s = Size::Len(Lp::Calc(Arc::new(turn_calc(c, how))));
    }
}

fn turn_align(a: &mut Align) {
    *a = match *a {
        Align::Start => Align::End,
        Align::End => Align::Start,
        a => a,
    };
}

/// Turns the place of a box over: 0 up and down, 1 sideways, 2 along the
/// diagonal.
fn turn(s: &mut ComputedStyle, how: usize) {
    let mirror = |t: Tracks| (2 - t.1, 2 - t.0);
    match how {
        0 => {
            s.inset.swap(0, 2);
            s.margin.swap(0, 2);
            turn_align(&mut s.align_self);
        }
        1 => {
            s.inset.swap(1, 3);
            s.margin.swap(1, 3);
            turn_align(&mut s.justify_self);
        }
        _ => {
            for sides in [&mut s.inset, &mut s.margin] {
                sides.swap(0, 3);
                sides.swap(1, 2);
            }
            std::mem::swap(&mut s.width, &mut s.height);
            std::mem::swap(&mut s.min_width, &mut s.min_height);
            std::mem::swap(&mut s.max_width, &mut s.max_height);
            std::mem::swap(&mut s.align_self, &mut s.justify_self);
        }
    }
    let (min, max) = ([&mut s.min_width, &mut s.min_height], [&mut s.max_width, &mut s.max_height]);
    let sizes = [&mut s.width, &mut s.height].into_iter().chain(min).chain(max);
    s.inset.iter_mut().chain(&mut s.margin).chain(sizes).for_each(|v| turn_size(v, how));
    if let Some(t) = tether_mut(s)
        && let Some(a) = &mut t.area
    {
        match how {
            0 => a[1] = mirror(a[1]),
            1 => a[0] = mirror(a[0]),
            _ => a.swap(0, 1),
        }
    }
}

fn tether_mut(s: &mut ComputedStyle) -> Option<&mut Tether> {
    let r = Arc::make_mut(s.rare.as_mut()?);
    r.tether.as_mut().map(Arc::make_mut)
}

/// The style with everything it can try instead. `rule` puts the declarations
/// of a `@position-try` rule on top, if there is one.
pub fn with_options(s: Arc<ComputedStyle>, rule: &dyn Fn(&str, &mut ComputedStyle) -> bool) -> Arc<ComputedStyle> {
    let Some(t) = s.tether().filter(|t| !t.tries.is_empty()) else { return s };
    let one = |t: &Try| {
        let mut new = ComputedStyle::clone(&s);
        match t {
            Try::Area(a) => {
                new.inset = [const { Size::Auto }; 4];
                (new.align_self, new.justify_self) = (Align::Auto, Align::Auto);
                tether_mut(&mut new)?.area = Some(*a);
            }
            Try::Rule(name, flips) => {
                if let Some(n) = name
                    && !rule(n, &mut new)
                {
                    return None;
                }
                (0..3).filter(|i| flips[*i]).for_each(|i| turn(&mut new, i));
            }
        }
        // Those do not try anything else.
        let t = tether_mut(&mut new)?;
        (t.tries, t.options) = (Vec::new(), Vec::new());
        Some(Arc::new(new))
    };
    let options: Vec<_> = t.tries.iter().filter_map(one).collect();
    let mut new = ComputedStyle::clone(&s);
    if let Some(t) = tether_mut(&mut new) {
        t.options = options;
    }
    Arc::new(new)
}

/// What a `@position-try` rule may say.
pub fn may_try(property: &str) -> bool {
    let p = property.strip_prefix("min-").or(property.strip_prefix("max-")).unwrap_or(property);
    matches!(p, "top" | "right" | "bottom" | "left" | "width" | "height" | "inline-size" | "block-size")
        || matches!(p, "align-self" | "justify-self" | "place-self" | "position-anchor" | "position-area")
        || p.starts_with("inset")
        || p.starts_with("margin")
}

/// Whether a value asks for an edge, which only places may do.
pub fn has_edges(v: &[Cv]) -> bool {
    v.iter().any(|c| match c {
        Cv::Func(name, args) => name == "anchor" || has_edges(args),
        Cv::Paren(inner) => has_edges(inner),
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::super::syntax::parse_values;
    use super::*;

    #[test]
    fn areas() {
        let a = |s: &str| area(&words(&parse_values(s)));
        assert_eq!(a("top"), Some([(0, 2), (0, 0)]));
        assert_eq!(a("center"), Some([(1, 1), (1, 1)]));
        assert_eq!(a("bottom span-right"), Some([(1, 2), (2, 2)]));
        assert_eq!(a("span-right bottom"), a("bottom span-right"));
        assert_eq!(a("start end"), Some([(2, 2), (0, 0)]));
        assert_eq!(a("left center"), Some([(0, 0), (1, 1)]));
        assert_eq!(a("block-end span-inline-start"), Some([(0, 1), (2, 2)]));
        assert!([a("top bottom"), a("x"), a("span-center"), a("top left right")].iter().all(Option::is_none));
    }

    #[test]
    fn options() {
        let t = |s: &str| tries(&parse_values(s));
        assert_eq!(t("none"), Some(Vec::new()));
        assert_eq!(
            t("flip-block, --a flip-inline, top"),
            Some(vec![
                Try::Rule(None, [true, false, false]),
                Try::Rule(Some("--a".into()), [false, true, false]),
                Try::Area([(0, 2), (0, 0)])
            ])
        );
        assert!([t("flip-block flip-block"), t("x"), t("--a --b"), t("a,")].iter().all(Option::is_none));
    }
}
