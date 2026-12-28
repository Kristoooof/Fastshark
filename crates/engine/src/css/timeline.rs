//! What moves an animation instead of time: how far something is scrolled, or
//! where an element is in the part of it that can be seen.

use super::syntax::{Cv, split_commas, words};
use super::values::{Calc, length};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Axis {
    #[default]
    Block,
    Inline,
    X,
    Y,
}

impl Axis {
    pub fn parse(s: &str) -> Option<Axis> {
        Some(match s {
            "block" => Axis::Block,
            "inline" => Axis::Inline,
            "x" => Axis::X,
            "y" => Axis::Y,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        ["block", "inline", "x", "y"][self as usize]
    }

    pub fn is_sideways(self) -> bool {
        matches!(self, Axis::Inline | Axis::X)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Scroller {
    #[default]
    Nearest,
    Root,
    Itself,
}

/// From the start and the end of what can be seen; nothing for `auto`.
pub type Inset = [Option<Calc>; 2];

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Timeline {
    #[default]
    Auto,
    None,
    Scroll(Scroller, Axis),
    View(Axis, Inset),
    Named(Box<str>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Cover,
    Contain,
    Entry,
    Exit,
    EntryCrossing,
    ExitCrossing,
}

const PARTS: [(&str, Part); 6] = [
    ("cover", Part::Cover),
    ("contain", Part::Contain),
    ("entry", Part::Entry),
    ("exit", Part::Exit),
    ("entry-crossing", Part::EntryCrossing),
    ("exit-crossing", Part::ExitCrossing),
];

/// Where an animation begins or ends on its timeline.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Edge {
    pub part: Option<Part>,
    pub at: Option<Calc>,
}

fn inset(l: &[&Cv]) -> Option<Inset> {
    let one = |v: &Cv| if v.is("auto") { Some(None) } else { length(v).map(Some) };
    match l {
        [] => Some([None, None]),
        [a] => Some([one(a)?, one(a)?]),
        [a, b] => Some([one(a)?, one(b)?]),
        _ => None,
    }
}

pub fn insets(v: &[Cv]) -> Option<Vec<Inset>> {
    split_commas(v).map(|p| Some(words(p)).filter(|w| !w.is_empty()).and_then(|w| inset(&w))).collect()
}

pub fn timelines(v: &[Cv]) -> Option<Vec<Timeline>> {
    split_commas(v).map(|p| if let [one] = words(p)[..] { timeline(one) } else { None }).collect()
}

fn timeline(v: &Cv) -> Option<Timeline> {
    match v {
        Cv::Ident(s) if s == "auto" => Some(Timeline::Auto),
        Cv::Ident(s) if s == "none" => Some(Timeline::None),
        Cv::Ident(s) if s.starts_with("--") => Some(Timeline::Named(s.as_str().into())),
        Cv::Func(name, args) if name == "scroll" => {
            let (mut who, mut axis) = (None, None);
            for w in words(args) {
                let k = w.ident()?;
                let known = match k {
                    "nearest" => Some(Scroller::Nearest),
                    "root" => Some(Scroller::Root),
                    "self" => Some(Scroller::Itself),
                    _ => None,
                };
                match (known, Axis::parse(k)) {
                    (Some(_), _) if who.is_none() => who = known,
                    (None, Some(a)) if axis.is_none() => axis = Some(a),
                    _ => return None,
                }
            }
            Some(Timeline::Scroll(who.unwrap_or_default(), axis.unwrap_or_default()))
        }
        Cv::Func(name, args) if name == "view" => {
            let (axes, rest): (Vec<_>, Vec<_>) =
                words(args).into_iter().partition(|w| w.ident().is_some_and(|k| Axis::parse(k).is_some()));
            let axis = match axes[..] {
                [] => Axis::Block,
                [a] => Axis::parse(a.ident()?)?,
                _ => return None,
            };
            Some(Timeline::View(axis, inset(&rest)?))
        }
        _ => None,
    }
}

/// `is_end`: a part without a number means its end.
fn edge(l: &[&Cv], is_end: bool) -> Option<Edge> {
    let part = |v: &Cv| PARTS.iter().find(|p| v.is(p.0)).map(|p| p.1);
    let usual = || Some(Calc::Pct(if is_end { 100.0 } else { 0.0 }));
    match l {
        [v] if v.is("normal") => Some(Edge::default()),
        [v] => match part(v) {
            Some(p) => Some(Edge { part: Some(p), at: usual() }),
            None => Some(Edge { part: None, at: Some(length(v)?) }),
        },
        [a, b] => Some(Edge { part: Some(part(a)?), at: Some(length(b)?) }),
        _ => None,
    }
}

pub fn edges(v: &[Cv], is_end: bool) -> Option<Vec<Edge>> {
    split_commas(v).map(|p| edge(&words(p), is_end)).collect()
}

/// The shorthand for both ends.
pub fn ranges(v: &[Cv]) -> Option<(Vec<Edge>, Vec<Edge>)> {
    let both = |p: &[Cv]| {
        let l = words(p);
        let is_part = |v: &Cv| PARTS.iter().any(|p| v.is(p.0));
        // A part takes its number along.
        let n = if l.len() > 1 && is_part(l[0]) && length(l[1]).is_some() { 2 } else { 1.min(l.len()) };
        let start = edge(&l[..n], false)?;
        let end = match (&l[n..], start.part) {
            ([], Some(p)) => Edge { part: Some(p), at: Some(Calc::Pct(100.0)) },
            ([], None) => Edge::default(),
            (rest, _) => edge(rest, true)?,
        };
        Some((start, end))
    };
    Some(split_commas(v).map(both).collect::<Option<Vec<_>>>()?.into_iter().unzip())
}

/// Sizes on the axis of a timeline, in pixels of the page.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Place {
    /// How far it is scrolled, and how far it can be.
    pub scrolled: f32,
    pub room: f32,
    /// How much can be seen at once.
    pub port: f32,
    /// Where the element begins in all that can be scrolled, and its size.
    pub start: f32,
    pub size: f32,
}

impl Place {
    /// The ends of a part, as places of the scroll bar.
    fn part(&self, p: Part, view: Option<[f32; 2]>) -> (f32, f32) {
        let Some([a, b]) = view else { return (0.0, self.room) };
        let (low, high) = (a, self.port - b);
        let (start, end) = (self.start, self.start + self.size);
        let inside = (end - high, start - low);
        let inside = (inside.0.min(inside.1), inside.0.max(inside.1));
        match p {
            Part::Cover => (start - high, end - low),
            Part::Contain => inside,
            Part::Entry => (start - high, inside.0),
            Part::Exit => (inside.1, end - low),
            Part::EntryCrossing => (start - high, end - high),
            Part::ExitCrossing => (start - low, end - low),
        }
    }

    /// Where the scroll bar is at the beginning and at the end of it all.
    pub fn ends(&self, view: Option<&Inset>) -> (f32, f32) {
        let px = |c: &Option<Calc>| c.as_ref().map_or(0.0, |c| c.eval(self.port));
        self.part(Part::Cover, view.map(|i| [px(&i[0]), px(&i[1])]))
    }

    /// How far an animation is between its two ends: below 0 before it, above 1
    /// after it. Nothing if there is nothing to scroll.
    pub fn progress(&self, view: Option<&Inset>, from: &Edge, to: &Edge) -> Option<f64> {
        if self.room <= 0.0 {
            return None;
        }
        let px = |c: &Option<Calc>, of: f32| c.as_ref().map_or(0.0, |c| c.eval(of));
        let view = view.map(|i| [px(&i[0], self.port), px(&i[1], self.port)]);
        let at = |e: &Edge, usual: f32| {
            let (a, b) = self.part(e.part.unwrap_or(Part::Cover), view);
            f64::from(a + e.at.as_ref().map_or(usual * (b - a), |c| c.eval(b - a)))
        };
        let (a, b) = (at(from, 0.0), at(to, 1.0));
        let now = f64::from(self.scrolled);
        Some(if b > a { (now - a) / (b - a) } else { f64::from(u8::from(now >= a)) * 3.0 - 1.0 })
    }
}

#[cfg(test)]
mod tests {
    use super::super::syntax::parse_values;
    use super::*;

    #[test]
    fn names() {
        let t = |s: &str| timelines(&parse_values(s));
        assert_eq!(t("auto, none, --x"), Some(vec![Timeline::Auto, Timeline::None, Timeline::Named("--x".into())]));
        assert_eq!(t("scroll()"), Some(vec![Timeline::Scroll(Scroller::Nearest, Axis::Block)]));
        assert_eq!(t("scroll(x root)"), Some(vec![Timeline::Scroll(Scroller::Root, Axis::X)]));
        assert_eq!(
            t("view(inline 10px)"),
            Some(vec![Timeline::View(Axis::Inline, [Some(Calc::Px(10.0)), Some(Calc::Px(10.0))])])
        );
        assert!(
            [t("x"), t("scroll(5px)"), t("scroll(x y)"), t("view(1px 2px 3px)"), t("view(z)")]
                .iter()
                .all(Option::is_none)
        );
    }

    #[test]
    fn places() {
        // An element of 100 pixels at 1000, seen through 400.
        let p = |scrolled| Place { scrolled, room: 2000.0, port: 400.0, start: 1000.0, size: 100.0 };
        let r = |s: &str| ranges(&parse_values(s)).map(|r| (r.0[0].clone(), r.1[0].clone())).expect("valid");
        let at = |scrolled, range: &str| {
            let (a, b) = r(range);
            p(scrolled).progress(Some(&[None, None]), &a, &b)
        };
        assert_eq!((at(600.0, "normal"), at(1100.0, "normal"), at(850.0, "normal")), (Some(0.0), Some(1.0), Some(0.5)));
        assert_eq!((at(600.0, "entry"), at(700.0, "entry"), at(650.0, "entry")), (Some(0.0), Some(1.0), Some(0.5)));
        assert_eq!((at(700.0, "contain"), at(1000.0, "contain")), (Some(0.0), Some(1.0)));
        assert_eq!(
            (at(1000.0, "exit"), at(1100.0, "exit"), at(1050.0, "exit 0% exit 50%")),
            (Some(0.0), Some(1.0), Some(1.0))
        );
        assert_eq!(at(650.0, "entry 25% cover 50%"), Some(0.1111111111111111));
        let (a, b) = r("20% 600px");
        assert_eq!(p(500.0).progress(None, &a, &b), Some(0.5));
        assert_eq!(Place::default().progress(None, &a, &b), None);
        assert!(ranges(&parse_values("entry entry entry")).is_none() && ranges(&parse_values("x")).is_none());
    }
}
