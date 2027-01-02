//! Values of `animation` and `transition`.

use super::syntax::{Cv, split_commas, words};
use super::timeline::{self, Axis, Edge, Inset, Scroller, Timeline};
use super::values::UnitContext;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Jump {
    Start,
    End,
    Both,
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Easing {
    Linear,
    Bezier([f32; 4]),
    Steps(u32, Jump),
    /// Input and output of `linear()`.
    Points(Arc<[(f32, f32)]>),
}

impl Easing {
    pub const EASE: Easing = Easing::Bezier([0.25, 0.1, 0.25, 1.0]);

    pub fn parse(v: &Cv) -> Option<Easing> {
        if let Some(k) = v.ident() {
            return Some(match k.to_ascii_lowercase().as_str() {
                "linear" => Easing::Linear,
                "ease" => Easing::EASE,
                "ease-in" => Easing::Bezier([0.42, 0.0, 1.0, 1.0]),
                "ease-out" => Easing::Bezier([0.0, 0.0, 0.58, 1.0]),
                "ease-in-out" => Easing::Bezier([0.42, 0.0, 0.58, 1.0]),
                "step-start" => Easing::Steps(1, Jump::Start),
                "step-end" => Easing::Steps(1, Jump::End),
                _ => return None,
            });
        }
        let Cv::Func(name, args) = v else { return None };
        let number = |v: &Cv| if let Cv::Number(n) = v { Some(*n) } else { None };
        match name.to_ascii_lowercase().as_str() {
            "cubic-bezier" => {
                let n: Vec<f32> = words(args).into_iter().filter_map(number).collect();
                let &[a, b, c, d] = n.as_slice() else { return None };
                ((0.0..=1.0).contains(&a) && (0.0..=1.0).contains(&c)).then_some(Easing::Bezier([a, b, c, d]))
            }
            "steps" => {
                let w = words(args);
                let n = number(w.first()?).filter(|n| *n >= 1.0)?;
                let jump = match w.iter().find_map(|c| c.ident()) {
                    None | Some("end" | "jump-end") => Jump::End,
                    Some("start" | "jump-start") => Jump::Start,
                    Some("jump-both") => Jump::Both,
                    Some("jump-none") if n >= 2.0 => Jump::None,
                    _ => return None,
                };
                Some(Easing::Steps(n.min(1e6) as u32, jump))
            }
            "linear" => {
                let mut points: Vec<(Option<f32>, f32)> = Vec::new();
                for part in split_commas(args) {
                    let w = words(part);
                    let out = w.iter().find_map(|v| number(v))?;
                    let at: Vec<f32> =
                        w.iter().filter_map(|v| if let Cv::Percent(p) = v { Some(p / 100.0) } else { None }).collect();
                    points.push((at.first().copied(), out));
                    points.extend(at.get(1).map(|a| (Some(*a), out)));
                }
                spread(points).map(|p| Easing::Points(p.into()))
            }
            _ => None,
        }
    }

    pub fn at(&self, t: f32) -> f32 {
        match self {
            Easing::Linear => t,
            Easing::Bezier([x1, y1, x2, y2]) => {
                if t <= 0.0 || t >= 1.0 {
                    return t.clamp(0.0, 1.0);
                }
                let curve = |a: f32, b: f32, s: f32| {
                    let r = 1.0 - s;
                    3.0 * r * r * s * a + 3.0 * r * s * s * b + s * s * s
                };
                let (mut low, mut high) = (0.0, 1.0);
                for _ in 0..24 {
                    let mid = (low + high) / 2.0;
                    if curve(*x1, *x2, mid) < t { low = mid } else { high = mid }
                }
                curve(*y1, *y2, (low + high) / 2.0)
            }
            Easing::Steps(n, jump) => {
                let n = *n as f32;
                let step = (t * n).floor();
                let (step, all) = match jump {
                    Jump::End => (step, n),
                    Jump::Start => (step + 1.0, n),
                    Jump::Both => (step + 1.0, n + 1.0),
                    Jump::None => (step, n - 1.0),
                };
                (step / all).clamp(0.0, 1.0)
            }
            Easing::Points(p) => {
                let i = p.iter().rposition(|(x, _)| *x <= t).unwrap_or(0);
                let (Some(a), Some(b)) = (p.get(i), p.get(i + 1).or(p.last())) else { return t };
                if b.0 <= a.0 { b.1 } else { a.1 + (b.1 - a.1) * (t - a.0) / (b.0 - a.0) }
            }
        }
    }
}

/// Gives points without a place one, evenly between their neighbours.
pub fn spread(points: Vec<(Option<f32>, f32)>) -> Option<Vec<(f32, f32)>> {
    let last = points.len().checked_sub(1)?;
    let mut out: Vec<(f32, f32)> = Vec::with_capacity(points.len());
    for (i, (at, v)) in points.iter().enumerate() {
        let before = out.last().map_or(0.0, |p| p.0);
        let at = match at {
            Some(a) => a.max(before),
            None if i == 0 => 0.0,
            None => {
                let next = points[i..].iter().position(|p| p.0.is_some()).map_or(last, |n| n + i);
                let end = points[next].0.unwrap_or(1.0).max(before);
                before + (end - before) / (next - i + 1) as f32
            }
        };
        out.push((at, *v));
    }
    Some(out)
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Direction {
    #[default]
    Normal,
    Reverse,
    Alternate,
    AlternateReverse,
}

impl Direction {
    pub fn parse(k: &str) -> Option<Direction> {
        Some(match k {
            "normal" => Direction::Normal,
            "reverse" => Direction::Reverse,
            "alternate" => Direction::Alternate,
            "alternate-reverse" => Direction::AlternateReverse,
            _ => return None,
        })
    }
}

/// What happens to the value that is there without the animation.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Compose {
    #[default]
    Replace,
    Add,
    /// Numbers are added, but lists do not become longer.
    Accumulate,
}

impl Compose {
    pub fn parse(k: &str) -> Option<Compose> {
        Some(match k {
            "replace" => Compose::Replace,
            "add" => Compose::Add,
            "accumulate" => Compose::Accumulate,
            _ => return None,
        })
    }
}

/// Whether the effect lasts before the start and after the end.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fill {
    pub before: bool,
    pub after: bool,
}

impl Fill {
    pub fn parse(k: &str) -> Option<Fill> {
        Some(match k {
            "none" | "auto" => Fill::default(),
            "forwards" => Fill { before: false, after: true },
            "backwards" => Fill { before: true, after: false },
            "both" => Fill { before: true, after: true },
            _ => return None,
        })
    }
}

/// Times are in milliseconds.
#[derive(Clone, Debug, PartialEq)]
pub struct Timing {
    pub delay: f32,
    pub end_delay: f32,
    pub duration: f32,
    pub count: f32,
    pub start: f32,
    pub direction: Direction,
    pub fill: Fill,
    pub easing: Easing,
}

impl Default for Timing {
    fn default() -> Timing {
        Timing {
            delay: 0.0,
            end_delay: 0.0,
            duration: 0.0,
            count: 1.0,
            start: 0.0,
            direction: Direction::Normal,
            fill: Fill::default(),
            easing: Easing::Linear,
        }
    }
}

/// One declaration. Lists are as long as they were written.
#[derive(Clone, Debug, PartialEq)]
pub enum MotionPart {
    Names(Vec<Box<str>>),
    Durations(Vec<f32>),
    Delays(Vec<f32>),
    Easings(Vec<Easing>),
    Counts(Vec<f32>),
    Directions(Vec<Direction>),
    Fills(Vec<Fill>),
    Paused(Vec<bool>),
    Composes(Vec<Compose>),
    /// What a transition is for.
    Properties(Vec<Box<str>>),
    ChangeDurations(Vec<f32>),
    ChangeDelays(Vec<f32>),
    ChangeEasings(Vec<Easing>),
    Timelines(Vec<Timeline>),
    /// Where they begin on the timeline, and where they end.
    Ranges(Box<[Option<Vec<Edge>>; 2]>),
    /// Names of timelines for others: by scrolling, or by being in view.
    Offered(bool, Vec<Box<str>>),
    OfferedAxes(bool, Vec<Axis>),
    OfferedInsets(Vec<Inset>),
    /// Names of timelines that all inside may use, whoever has them there.
    Scope(Vec<Box<str>>),
}

impl MotionPart {
    /// Without units that depend on the element.
    pub fn absolute(self, u: &UnitContext) -> MotionPart {
        let edges = |l: Option<Vec<Edge>>| {
            let one = |e: Edge| Edge { at: e.at.map(|c| c.absolute(u)), ..e };
            l.map(|l| l.into_iter().map(one).collect())
        };
        let inset = |i: Inset| i.map(|c| c.map(|c| c.absolute(u)));
        match self {
            MotionPart::Ranges(r) => MotionPart::Ranges(Box::new(r.map(edges))),
            MotionPart::OfferedInsets(l) => MotionPart::OfferedInsets(l.into_iter().map(inset).collect()),
            MotionPart::Timelines(l) => MotionPart::Timelines(
                l.into_iter()
                    .map(|t| if let Timeline::View(a, i) = t { Timeline::View(a, inset(i)) } else { t })
                    .collect(),
            ),
            other => other,
        }
    }
}

/// What moves an animation instead of time, and between which places.
#[derive(Clone, Debug, PartialEq)]
pub struct By {
    pub timeline: Timeline,
    pub from: Edge,
    pub to: Edge,
}

/// A timeline that an element has for others.
#[derive(Clone, Debug, PartialEq)]
pub enum Offer {
    Scroll(Axis),
    View(Axis, Inset),
}

/// Computed values. Shorter lists repeat.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Motion {
    names: Vec<Box<str>>,
    durations: Vec<f32>,
    delays: Vec<f32>,
    easings: Vec<Easing>,
    counts: Vec<f32>,
    directions: Vec<Direction>,
    fills: Vec<Fill>,
    paused: Vec<bool>,
    composes: Vec<Compose>,
    properties: Vec<Box<str>>,
    change_durations: Vec<f32>,
    change_delays: Vec<f32>,
    change_easings: Vec<Easing>,
    timelines: Vec<Timeline>,
    starts: Vec<Edge>,
    ends: Vec<Edge>,
    /// Names, those by scrolling first.
    offered: [Vec<Box<str>>; 2],
    offered_axes: [Vec<Axis>; 2],
    offered_insets: Vec<Inset>,
    scope: Vec<Box<str>>,
}

fn pick<T: Clone>(list: &[T], i: usize) -> Option<T> {
    if list.is_empty() { None } else { Some(list[i % list.len()].clone()) }
}

impl Motion {
    /// The part has no units any more, see [`MotionPart::absolute`].
    pub fn apply(&mut self, part: &MotionPart) {
        match part.clone() {
            MotionPart::Names(v) => self.names = v,
            MotionPart::Durations(v) => self.durations = v,
            MotionPart::Delays(v) => self.delays = v,
            MotionPart::Easings(v) => self.easings = v,
            MotionPart::Counts(v) => self.counts = v,
            MotionPart::Directions(v) => self.directions = v,
            MotionPart::Fills(v) => self.fills = v,
            MotionPart::Paused(v) => self.paused = v,
            MotionPart::Composes(v) => self.composes = v,
            MotionPart::Scope(v) => self.scope = v,
            MotionPart::Properties(v) => self.properties = v,
            MotionPart::ChangeDurations(v) => self.change_durations = v,
            MotionPart::ChangeDelays(v) => self.change_delays = v,
            MotionPart::ChangeEasings(v) => self.change_easings = v,
            MotionPart::Timelines(v) => self.timelines = v,
            MotionPart::Ranges(r) => {
                let [a, b] = *r;
                self.starts = a.unwrap_or_else(|| std::mem::take(&mut self.starts));
                self.ends = b.unwrap_or_else(|| std::mem::take(&mut self.ends));
            }
            MotionPart::Offered(view, v) => self.offered[usize::from(view)] = v,
            MotionPart::OfferedAxes(view, v) => self.offered_axes[usize::from(view)] = v,
            MotionPart::OfferedInsets(v) => self.offered_insets = v,
        }
    }

    /// Takes one property over from another element.
    pub fn copy_from(&mut self, name: &str, o: &Motion) {
        macro_rules! copy {
            ($($field:ident),*) => {{ $(self.$field = o.$field.clone();)* }};
        }
        match name {
            "animation-name" => copy!(names),
            "animation-duration" => copy!(durations),
            "animation-delay" => copy!(delays),
            "animation-timing-function" => copy!(easings),
            "animation-iteration-count" => copy!(counts),
            "animation-direction" => copy!(directions),
            "animation-fill-mode" => copy!(fills),
            "animation-play-state" => copy!(paused),
            "animation-composition" => copy!(composes),
            "animation-timeline" => copy!(timelines),
            "animation-range" => copy!(starts, ends),
            "transition-property" => copy!(properties),
            "transition-duration" => copy!(change_durations),
            "transition-delay" => copy!(change_delays),
            "transition-timing-function" => copy!(change_easings),
            _ => {}
        }
    }

    /// Animations with their name, and whether they are paused.
    pub fn animations(&self) -> impl Iterator<Item = (&str, Timing, bool)> {
        self.names.iter().enumerate().filter(|(_, n)| &***n != "none").map(|(i, n)| {
            let t = Timing {
                delay: pick(&self.delays, i).unwrap_or(0.0),
                duration: pick(&self.durations, i).unwrap_or(0.0),
                count: pick(&self.counts, i).unwrap_or(1.0),
                direction: pick(&self.directions, i).unwrap_or_default(),
                fill: pick(&self.fills, i).unwrap_or_default(),
                ..Timing::default()
            };
            (&**n, t, pick(&self.paused, i).unwrap_or(false))
        })
    }

    /// What moves that animation, if it is not time.
    pub fn by(&self, name: &str) -> Option<By> {
        let i = self.names.iter().position(|n| &**n == name)?;
        let timeline = pick(&self.timelines, i).filter(|t| *t != Timeline::Auto)?;
        let edge = |l: &[Edge]| pick(l, i).unwrap_or_default();
        Some(By { timeline, from: edge(&self.starts), to: edge(&self.ends) })
    }

    /// The timeline with this name that the element has for others.
    pub fn offer(&self, name: &str) -> Option<Offer> {
        let at = |k: usize| {
            let i = self.offered[k].iter().rposition(|n| &**n == name)?;
            Some((i, pick(&self.offered_axes[k], i).unwrap_or_default()))
        };
        let view = || at(1).map(|(i, a)| Offer::View(a, pick(&self.offered_insets, i).unwrap_or_default()));
        view().or_else(|| at(0).map(|(_, a)| Offer::Scroll(a)))
    }

    /// How a CSS animation goes from one keyframe to the next.
    pub fn easing(&self, name: &str) -> Easing {
        let i = self.names.iter().position(|n| &**n == name).unwrap_or(0);
        pick(&self.easings, i).unwrap_or(Easing::EASE)
    }

    /// What it does to the values below it.
    pub fn compose(&self, name: &str) -> Compose {
        let i = self.names.iter().position(|n| &**n == name).unwrap_or(0);
        pick(&self.composes, i).unwrap_or_default()
    }

    /// Whether timelines with this name are the same for all inside.
    pub fn is_scope(&self, name: &str) -> bool {
        self.scope.iter().any(|n| &**n == name)
    }

    pub fn has_transitions(&self) -> bool {
        self.change_durations.iter().chain(&self.change_delays).any(|d| *d > 0.0)
    }

    /// How a property changes; the last entry that names it counts.
    pub fn transition(&self, property: &str) -> Option<Timing> {
        let all: [Box<str>; 1] = ["all".into()];
        let names = if self.properties.is_empty() { &all[..] } else { &self.properties };
        let i = names.iter().rposition(|n| covers(n, property))?;
        let t = Timing {
            delay: pick(&self.change_delays, i).unwrap_or(0.0),
            duration: pick(&self.change_durations, i).unwrap_or(0.0),
            fill: Fill { before: true, after: false },
            easing: pick(&self.change_easings, i).unwrap_or(Easing::EASE),
            ..Timing::default()
        };
        (t.duration.max(0.0) + t.delay > 0.0).then_some(t)
    }

    /// The value of a property the way scripts see it.
    pub fn text(&self, name: &str) -> Option<String> {
        fn list<T>(v: &[T], none: &str, f: impl Fn(&T) -> String) -> String {
            if v.is_empty() { none.into() } else { v.iter().map(f).collect::<Vec<_>>().join(", ") }
        }
        let time = |t: &f32| format!("{}s", t / 1000.0);
        let easing = |e: &Easing| match e {
            Easing::Linear => "linear".into(),
            e if *e == Easing::EASE => "ease".into(),
            Easing::Bezier([0.42, 0.0, 1.0, 1.0]) => "ease-in".into(),
            Easing::Bezier([0.0, 0.0, 0.58, 1.0]) => "ease-out".into(),
            Easing::Bezier([0.42, 0.0, 0.58, 1.0]) => "ease-in-out".into(),
            Easing::Bezier([a, b, c, d]) => format!("cubic-bezier({a}, {b}, {c}, {d})"),
            Easing::Steps(n, Jump::End) => format!("steps({n})"),
            Easing::Steps(n, Jump::Start) => format!("steps({n}, start)"),
            Easing::Steps(n, Jump::Both) => format!("steps({n}, jump-both)"),
            Easing::Steps(n, Jump::None) => format!("steps({n}, jump-none)"),
            Easing::Points(_) => "linear".into(),
        };
        let name = name.strip_prefix("-webkit-").unwrap_or(name);
        Some(match name {
            "animation-name" => list(&self.names, "none", |n| n.to_string()),
            "animation-duration" => list(&self.durations, "0s", time),
            "animation-delay" => list(&self.delays, "0s", time),
            "animation-timing-function" => list(&self.easings, "ease", easing),
            "animation-iteration-count" => {
                list(&self.counts, "1", |n| if n.is_finite() { n.to_string() } else { "infinite".into() })
            }
            "animation-play-state" => list(&self.paused, "running", |p| if *p { "paused" } else { "running" }.into()),
            "animation-composition" => list(&self.composes, "replace", |c| {
                match c {
                    Compose::Replace => "replace",
                    Compose::Add => "add",
                    Compose::Accumulate => "accumulate",
                }
                .into()
            }),
            "timeline-scope" => list(&self.scope, "none", |n| n.to_string()),
            "animation-timeline" => list(&self.timelines, "auto", |t| match t {
                Timeline::Auto => "auto".into(),
                Timeline::None => "none".into(),
                Timeline::Named(n) => n.to_string(),
                Timeline::Scroll(s, a) => {
                    let who = match s {
                        Scroller::Nearest => "",
                        Scroller::Root => "root",
                        Scroller::Itself => "self",
                    };
                    let axis = if *a == Axis::Block { "" } else { a.name() };
                    format!("scroll({})", [who, axis].join(" ").trim())
                }
                Timeline::View(a, _) => format!("view({})", if *a == Axis::Block { "" } else { a.name() }),
            }),
            "scroll-timeline-name" | "view-timeline-name" => {
                list(&self.offered[usize::from(name.starts_with('v'))], "none", |n| n.to_string())
            }
            "scroll-timeline-axis" | "view-timeline-axis" => {
                list(&self.offered_axes[usize::from(name.starts_with('v'))], "block", |a| a.name().into())
            }
            "transition-property" => list(&self.properties, "all", |n| n.to_string()),
            "transition-duration" => list(&self.change_durations, "0s", time),
            "transition-delay" => list(&self.change_delays, "0s", time),
            "transition-timing-function" => list(&self.change_easings, "ease", easing),
            "animation-direction" => list(&self.directions, "normal", |d| {
                match d {
                    Direction::Normal => "normal",
                    Direction::Reverse => "reverse",
                    Direction::Alternate => "alternate",
                    Direction::AlternateReverse => "alternate-reverse",
                }
                .into()
            }),
            "animation-fill-mode" => list(&self.fills, "none", |f| {
                match (f.before, f.after) {
                    (false, false) => "none",
                    (false, true) => "forwards",
                    (true, false) => "backwards",
                    (true, true) => "both",
                }
                .into()
            }),
            "animation" | "transition" => {
                // One line for each name, without what is as usual.
                let parts: &[(&str, &str)] = if name == "animation" {
                    &[
                        ("animation-duration", "0s"),
                        ("animation-timing-function", "ease"),
                        ("animation-delay", "0s"),
                        ("animation-iteration-count", "1"),
                        ("animation-direction", "normal"),
                        ("animation-fill-mode", "none"),
                        ("animation-play-state", "running"),
                        ("animation-name", "none"),
                    ]
                } else {
                    &[
                        ("transition-property", "all"),
                        ("transition-duration", "0s"),
                        ("transition-timing-function", "ease"),
                        ("transition-delay", "0s"),
                    ]
                };
                let split = |t: String| -> Vec<String> {
                    // Commas also lie inside of brackets.
                    let mut deep = 0;
                    let cut = |c: char| {
                        deep += i32::from(c == '(') - i32::from(c == ')');
                        c == ',' && deep == 0
                    };
                    t.split(cut).map(|v| v.trim().to_string()).collect()
                };
                let lists: Vec<Vec<String>> = parts.iter().map(|p| split(self.text(p.0).unwrap_or_default())).collect();
                let count = lists[if name == "animation" { 7 } else { 0 }].len();
                let one = |i: usize| {
                    let all: Vec<&str> = lists.iter().map(|l| &*l[i % l.len()]).collect();
                    // A delay needs the time in front of it.
                    let (time, delay) = if name == "animation" { (0, 2) } else { (1, 3) };
                    let is_told = |(n, v): &(usize, &&str)| **v != parts[*n].1 || *n == time && all[delay] != "0s";
                    let told: Vec<&str> = all.iter().enumerate().filter(is_told).map(|(_, v)| *v).collect();
                    if told.is_empty() {
                        parts[if name == "animation" { 7 } else { 0 }].1.into()
                    } else {
                        told.join(" ")
                    }
                };
                (0..count).map(one).collect::<Vec<_>>().join(", ")
            }
            _ => return None,
        })
    }
}

/// Whether a property, maybe a shorthand, sets the given longhand.
pub fn covers(name: &str, long: &str) -> bool {
    let name = name.strip_prefix("-webkit-").unwrap_or(name);
    if name == long || name == "all" {
        return true;
    }
    match name {
        "inset" => matches!(long, "top" | "right" | "bottom" | "left"),
        "inset-inline" => matches!(long, "right" | "left"),
        "inset-block" => matches!(long, "top" | "bottom"),
        "inset-inline-start" => long == "left",
        "inset-inline-end" => long == "right",
        "border-color" | "border-width" | "border-radius" => {
            let end = &name[6..];
            long.starts_with("border-") && long.ends_with(end)
        }
        "border" => long.starts_with("border-") && !long.ends_with("-radius"),
        "font" => matches!(long, "font-size" | "font-weight" | "line-height"),
        "gap" => matches!(long, "row-gap" | "column-gap"),
        "margin-inline" | "padding-inline" | "margin-block" | "padding-block" => {
            let (kind, axis) = name.split_once('-').unwrap_or((name, ""));
            let sides = if axis == "inline" { ["-left", "-right"] } else { ["-top", "-bottom"] };
            long.strip_prefix(kind).is_some_and(|s| sides.contains(&s))
        }
        "margin-inline-start" => long == "margin-left",
        "margin-inline-end" => long == "margin-right",
        "padding-inline-start" => long == "padding-left",
        "padding-inline-end" => long == "padding-right",
        "inline-size" => long == "width",
        "block-size" => long == "height",
        "margin" | "padding" | "background" | "flex" | "border-top" | "border-right" | "border-bottom"
        | "border-left" => long.strip_prefix(name).is_some_and(|r| r.starts_with('-')) && !long.ends_with("-radius"),
        _ => false,
    }
}

fn time(v: &Cv) -> Option<f32> {
    match v {
        Cv::Dim(n, u) if u.eq_ignore_ascii_case("s") => Some(n * 1000.0),
        Cv::Dim(n, u) if u.eq_ignore_ascii_case("ms") => Some(*n),
        // Not allowed, but harmless and often written.
        Cv::Number(0.0) => Some(0.0),
        _ => None,
    }
    .filter(|t| t.is_finite())
}

fn count(v: &Cv) -> Option<f32> {
    match v {
        Cv::Number(n) if *n >= 0.0 => Some(*n),
        c if c.is("infinite") => Some(f32::INFINITY),
        _ => None,
    }
}

fn name(v: &Cv) -> Option<Box<str>> {
    match v {
        Cv::Ident(s) | Cv::Str(s) => Some(s.as_str().into()),
        _ => None,
    }
}

fn paused(v: &Cv) -> Option<bool> {
    match v.ident()? {
        "running" => Some(false),
        "paused" => Some(true),
        _ => None,
    }
}

/// `property` without a prefix.
pub fn parse(property: &str, v: &[Cv]) -> Option<Vec<MotionPart>> {
    fn each<T>(v: &[Cv], f: impl Fn(&Cv) -> Option<T>) -> Option<Vec<T>> {
        split_commas(v).map(|p| if let [one] = words(p)[..] { f(one) } else { None }).collect()
    }
    use MotionPart as P;
    let dashed = |v: &Cv| name(v).filter(|n| n.starts_with("--") || &**n == "none");
    let axis = |v: &Cv| Axis::parse(v.ident()?);
    let is_view = property.starts_with("view-");
    let one = match property {
        "animation-timeline" => P::Timelines(timeline::timelines(v)?),
        "animation-range-start" => P::Ranges(Box::new([Some(timeline::edges(v, false)?), None])),
        "animation-range-end" => P::Ranges(Box::new([None, Some(timeline::edges(v, true)?)])),
        "animation-range" => {
            let (a, b) = timeline::ranges(v)?;
            P::Ranges(Box::new([Some(a), Some(b)]))
        }
        "scroll-timeline-name" | "view-timeline-name" => P::Offered(is_view, each(v, dashed)?),
        "scroll-timeline-axis" | "view-timeline-axis" => P::OfferedAxes(is_view, each(v, axis)?),
        "view-timeline-inset" => P::OfferedInsets(timeline::insets(v)?),
        "scroll-timeline" | "view-timeline" => {
            let (mut names, mut axes, mut insets) = (vec![], vec![], vec![]);
            for part in split_commas(v) {
                let l = words(part);
                names.push(dashed(l.first()?)?);
                let (own, rest) = match l.get(1).and_then(|w| axis(w)) {
                    Some(a) => (a, &l[2..]),
                    None => (Axis::Block, &l[1..]),
                };
                axes.push(own);
                if !rest.is_empty() && !is_view {
                    return None;
                }
                let rest: Vec<Cv> = rest.iter().flat_map(|c| [(*c).clone(), Cv::Space]).collect();
                insets.push(if rest.is_empty() { Inset::default() } else { timeline::insets(&rest)?.pop()? });
            }
            let mut all = vec![P::Offered(is_view, names), P::OfferedAxes(is_view, axes)];
            all.extend(is_view.then_some(P::OfferedInsets(insets)));
            return Some(all);
        }
        "animation-name" => P::Names(each(v, name)?),
        "animation-duration" => P::Durations(each(v, |v| if v.is("auto") { Some(0.0) } else { time(v) })?),
        "animation-delay" => P::Delays(each(v, time)?),
        "animation-timing-function" => P::Easings(each(v, Easing::parse)?),
        "animation-iteration-count" => P::Counts(each(v, count)?),
        "animation-direction" => P::Directions(each(v, |v| Direction::parse(v.ident()?))?),
        "animation-fill-mode" => P::Fills(each(v, |v| Fill::parse(v.ident()?))?),
        "animation-play-state" => P::Paused(each(v, paused)?),
        "animation-composition" => P::Composes(each(v, |v| Compose::parse(v.ident()?))?),
        "timeline-scope" => {
            let all = each(v, |v| name(v).filter(|n| n.starts_with("--") || &**n == "none"))?;
            if all.len() > 1 && all.iter().any(|n| &**n == "none") {
                return None;
            }
            P::Scope(all)
        }
        "transition-property" => P::Properties(each(v, name)?.into_iter().map(|n| n.to_lowercase().into()).collect()),
        "transition-duration" => P::ChangeDurations(each(v, time)?),
        "transition-delay" => P::ChangeDelays(each(v, time)?),
        "transition-timing-function" => P::ChangeEasings(each(v, Easing::parse)?),
        "transition" => {
            let (mut names, mut long, mut wait, mut how) = (vec![], vec![], vec![], vec![]);
            for part in split_commas(v) {
                let (mut n, mut t, mut e) = (None, Vec::new(), None);
                for w in words(part) {
                    if let Some(x) = time(w) {
                        t.push(x);
                    } else if let Some(x) = Easing::parse(w).filter(|_| e.is_none()) {
                        e = Some(x);
                    } else if !matches!(w.ident(), Some("normal" | "allow-discrete")) {
                        n = Some(name(w)?.to_lowercase().into());
                    }
                }
                names.push(n.unwrap_or_else(|| "all".into()));
                long.push(t.first().copied().unwrap_or(0.0));
                wait.push(t.get(1).copied().unwrap_or(0.0));
                how.push(e.unwrap_or(Easing::EASE));
            }
            return Some(vec![
                P::Properties(names),
                P::ChangeDurations(long),
                P::ChangeDelays(wait),
                P::ChangeEasings(how),
            ]);
        }
        "animation" => {
            let (mut names, mut long, mut wait, mut how) = (vec![], vec![], vec![], vec![]);
            let (mut counts, mut ways, mut fills, mut stops) = (vec![], vec![], vec![], vec![]);
            for part in split_commas(v) {
                let (mut n, mut t, mut e, mut c, mut d, mut f, mut p) = (None, vec![], None, None, None, None, None);
                for w in words(part) {
                    let k = w.ident().unwrap_or_default();
                    if let Some(x) = time(w).filter(|_| t.len() < 2 && !matches!(w, Cv::Number(_))) {
                        t.push(x);
                    } else if let Some(x) = Easing::parse(w).filter(|_| e.is_none()) {
                        e = Some(x);
                    } else if let Some(x) = count(w).filter(|_| c.is_none()) {
                        c = Some(x);
                    } else if let Some(x) = Direction::parse(k).filter(|_| d.is_none()) {
                        d = Some(x);
                    } else if let Some(x) = Fill::parse(k).filter(|_| f.is_none() && k != "auto") {
                        f = Some(x);
                    } else if let Some(x) = paused(w).filter(|_| p.is_none()) {
                        p = Some(x);
                    } else {
                        n = Some(name(w)?);
                    }
                }
                names.push(n.unwrap_or_else(|| "none".into()));
                long.push(t.first().copied().unwrap_or(0.0));
                wait.push(t.get(1).copied().unwrap_or(0.0));
                how.push(e.unwrap_or(Easing::EASE));
                counts.push(c.unwrap_or(1.0));
                ways.push(d.unwrap_or_default());
                fills.push(f.unwrap_or_default());
                stops.push(p.unwrap_or(false));
            }
            return Some(vec![
                P::Names(names),
                P::Durations(long),
                P::Delays(wait),
                P::Easings(how),
                P::Counts(counts),
                P::Directions(ways),
                P::Fills(fills),
                P::Paused(stops),
                P::Composes(Vec::new()),
                P::Timelines(Vec::new()),
                P::Ranges(Box::new([Some(Vec::new()), Some(Vec::new())])),
            ]);
        }
        _ => return None,
    };
    Some(vec![one])
}

/// What an element looks like at some point of an animation. Values are kept
/// as text, because variables may have other values for each element.
#[derive(Clone, Debug, PartialEq)]
pub struct Keyframe {
    pub at: f32,
    pub easing: Option<Easing>,
    /// If it says so itself.
    pub how: Option<Compose>,
    pub values: Vec<(Box<str>, Box<str>)>,
}

pub type Keyframes = Vec<Keyframe>;

#[cfg(test)]
mod tests {
    use super::super::syntax::parse_values;
    use super::*;

    #[test]
    fn shorthands() {
        let mut m = Motion::default();
        for p in parse("animation", &parse_values("spin 1.5s linear infinite, 2s 1s none")).expect("valid") {
            m.apply(&p);
        }
        let all: Vec<_> = m.animations().collect();
        assert_eq!((all.len(), all[0].0, all[0].1.duration, all[0].1.count), (1, "spin", 1500.0, f32::INFINITY));
        for p in parse("transition", &parse_values("opacity .3s, border-color 1s 2s linear")).expect("valid") {
            m.apply(&p);
        }
        assert_eq!(m.transition("opacity").map(|t| t.duration), Some(300.0));
        assert_eq!(m.transition("border-top-color").map(|t| (t.delay, t.easing)), Some((2000.0, Easing::Linear)));
        assert_eq!(m.transition("width"), None);
    }

    #[test]
    fn easings() {
        let e = |s: &str| Easing::parse(&parse_values(s)[0]);
        let ease = e("ease").expect("known");
        assert!((ease.at(0.5) - 0.8024).abs() < 1e-3);
        assert_eq!(e("steps(4)").map(|e| e.at(0.3)), Some(0.25));
        assert_eq!(e("linear(0, 0.5 20%, 1)").map(|e| (e.at(0.1), e.at(0.6))), Some((0.25, 0.75)));
        assert_eq!((e("cubic-bezier(2,0,0,1)"), e("steps(0)"), e("linear()")), (None, None, None));
    }
}
