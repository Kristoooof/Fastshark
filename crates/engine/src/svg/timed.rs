//! Animations that are written into a drawing (`<animate>`, `<set>`,
//! `<animateTransform>`, `<animateMotion>`). The document stays as it is; what
//! is shown instead of its attributes is in [`Shown`].

use crate::css::color;
use crate::css::motion::Easing;
use crate::css::shape::Line;
use crate::css::syntax::parse_values;
use crate::dom::{Document, NodeId};
use crate::fast::HashMap;
use std::fmt::Write;

/// The attribute that stands for the place on a way.
pub const WAY: &str = "\0way";

/// Values that are shown instead of those in the document.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shown(HashMap<NodeId, Values>);

/// Names of attributes, each with its value.
type Values = Vec<(Box<str>, Box<str>)>;

impl Shown {
    pub fn of(&self, id: NodeId) -> &[(Box<str>, Box<str>)] {
        self.0.get(&id).map_or(&[], |l| l)
    }

    pub fn get(&self, id: NodeId, name: &str) -> Option<&str> {
        self.of(id).iter().find(|(n, _)| **n == *name).map(|(_, v)| &**v)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Elements that look different in another one.
    pub fn differs(&self, other: &Shown) -> Vec<NodeId> {
        let mut all: Vec<NodeId> = self.0.keys().chain(other.0.keys()).copied().collect();
        all.retain(|n| self.of(*n) != other.of(*n));
        all
    }

    fn put(&mut self, id: NodeId, name: &str, value: String) {
        let all = self.0.entry(id).or_default();
        match all.iter_mut().find(|(n, _)| **n == *name) {
            Some(o) => o.1 = value.into(),
            None => all.push((name.into(), value.into())),
        }
    }
}

pub fn is_timed(tag: &str) -> bool {
    matches!(tag, "animate" | "set" | "animatetransform" | "animatemotion")
}

/// Steps in one go; more would keep the page from doing anything else.
const MOST_STEPS: usize = 20_000;
const MOST_TRACKS: usize = 5000;
const MOST_VALUES: usize = 2000;
const NEVER: f64 = f64::INFINITY;

/// When something begins or ends.
#[derive(Clone, Debug, PartialEq)]
enum When {
    At(f64),
    /// With the beginning or the end of another one, so much later.
    With(String, bool, f64),
    /// When another one (or this one) begins its nth round.
    Round(Option<String>, u32, f64),
    /// When this happens to an element, or to the one that is animated.
    Event(Option<String>, String, f64),
    /// Only by script.
    Script,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Restart {
    Always,
    WhenOver,
    Never,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Pace {
    Steps,
    Linear,
    Even,
    Curved,
}

#[derive(Clone, Debug, PartialEq)]
enum What {
    Value,
    /// With the name of the function.
    Transform(&'static str),
    Way {
        /// Follows the direction, turned by so much.
        follows: bool,
        turn: f32,
    },
}

/// Everything that is written about one animation.
#[derive(Clone, Debug, PartialEq)]
struct Plan {
    target: Option<NodeId>,
    name: String,
    what: What,
    begin: Vec<When>,
    end: Vec<When>,
    /// One round, and how long it goes on at most.
    round: Option<f64>,
    rounds: Option<f64>,
    whole: Option<f64>,
    least: f64,
    most: f64,
    restart: Restart,
    stays: bool,
    adds: bool,
    piles_up: bool,
    pace: Pace,
    values: Vec<String>,
    /// The first value is what is shown without it.
    from_below: bool,
    times: Vec<f64>,
    curves: Vec<Easing>,
    path: Option<String>,
    points: Vec<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    begin: f64,
    end: f64,
}

struct Track {
    node: NodeId,
    root: NodeId,
    id: Option<String>,
    plan: Plan,
    line: Option<Line>,
    /// Times at which it is to begin or to end, in order.
    begins: Vec<f64>,
    ends: Vec<f64>,
    now: Option<Span>,
    last: Option<Span>,
    /// The round that has been told.
    round: u32,
}

/// The time of one drawing.
struct Clock {
    root: NodeId,
    start: f64,
    /// Stands there.
    paused: Option<f64>,
}

impl Clock {
    fn at(&self, now: f64) -> f64 {
        self.paused.unwrap_or(now - self.start)
    }
}

/// `beginEvent`, `endEvent` or `repeatEvent`, and which round that is.
pub type Notice = (NodeId, &'static str, u32);

#[derive(Default)]
pub struct Timed {
    /// The document that was read last.
    version: Option<u64>,
    clocks: Vec<Clock>,
    tracks: Vec<Track>,
    /// Whom scripts have been asked to listen to.
    heard: Vec<(NodeId, NodeId, String)>,
    pub notices: Vec<Notice>,
}

/// `2s`, `1.5min`, `01:30`, `3`: seconds.
fn clock(text: &str) -> Option<f64> {
    let t = text.trim();
    let number = |t: &str| t.trim().parse::<f64>().ok().filter(|n| n.is_finite());
    if t.contains(':') {
        let parts: Vec<f64> = t.split(':').map(number).collect::<Option<_>>()?;
        let is_good = (2..=3).contains(&parts.len()) && parts.iter().all(|p| *p >= 0.0);
        return is_good.then(|| parts.iter().fold(0.0, |all, p| all * 60.0 + p));
    }
    for (unit, much) in [("ms", 0.001), ("min", 60.0), ("h", 3600.0), ("s", 1.0)] {
        if let Some(n) = t.strip_suffix(unit) {
            return number(n).map(|n| n * much);
        }
    }
    number(t)
}

/// `+ 2s`, `-1s`.
fn offset(text: &str) -> Option<f64> {
    let t = text.trim();
    match t.strip_prefix('-') {
        Some(t) => clock(t).map(|v| -v),
        None => clock(t.strip_prefix('+').unwrap_or(t)),
    }
}

fn when(text: &str) -> Option<When> {
    let t = text.trim();
    if t == "indefinite" {
        return Some(When::Script);
    }
    if t.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.')) {
        return offset(t).map(When::At);
    }
    // The name may have a `-` in it if there is a `\` before.
    let mut cut = t.len();
    let mut before = ' ';
    for (i, c) in t.char_indices() {
        if matches!(c, '+' | '-') && before != '\\' && offset(&t[i..]).is_some() {
            cut = i;
            break;
        }
        before = c;
    }
    let (head, late) = (t[..cut].trim(), if cut < t.len() { offset(&t[cut..])? } else { 0.0 });
    let (id, name) = match head.rsplit_once('.') {
        Some((id, name)) => (Some(id.replace('\\', "")).filter(|i| !i.is_empty()), name),
        None => (None, head),
    };
    if name.is_empty() || name.starts_with("accessKey") || name.starts_with("wallclock") {
        return None;
    }
    if let Some(n) = name.strip_prefix("repeat(") {
        return Some(When::Round(id, n.strip_suffix(')')?.trim().parse().ok()?, late));
    }
    Some(match (id, name) {
        (Some(id), "begin" | "end") => When::With(id, name == "end", late),
        (id, name) => When::Event(id, name.into(), late),
    })
}

fn list(text: Option<&str>) -> Vec<When> {
    text.map_or(Vec::new(), |t| t.split(';').take(MOST_VALUES).filter_map(when).collect())
}

/// Numbers in a text, with what is between them.
fn numbers(text: &str) -> (Vec<f64>, Vec<String>) {
    let b = text.as_bytes();
    let (mut all, mut gaps, mut gap) = (Vec::new(), Vec::new(), String::new());
    let mut i = 0;
    while i < b.len() {
        let start = i;
        let mut j = i + usize::from(matches!(b[i], b'+' | b'-'));
        let digits = |j: &mut usize| {
            let from = *j;
            while b.get(*j).is_some_and(u8::is_ascii_digit) {
                *j += 1;
            }
            *j - from
        };
        let mut n = digits(&mut j);
        if b.get(j) == Some(&b'.') {
            j += 1;
            n += digits(&mut j);
        }
        let after_word = gap.ends_with(|c: char| c.is_ascii_alphabetic() || c == '#') && gap.len() > 1;
        if n == 0 || after_word {
            let c = text[start..].chars().next().unwrap_or(' ');
            gap.push(c);
            i += c.len_utf8();
            continue;
        }
        if matches!(b.get(j), Some(b'e' | b'E')) {
            let mut k = j + 1 + usize::from(matches!(b.get(j + 1), Some(b'+' | b'-')));
            if digits(&mut k) > 0 {
                j = k;
            }
        }
        let Ok(v) = text[start..j].parse::<f64>() else { break };
        all.push(v);
        gaps.push(std::mem::take(&mut gap));
        i = j;
    }
    gaps.push(gap);
    (all, gaps)
}

fn put_number(out: &mut String, n: f64) {
    // More digits only make other pictures of the same.
    let _ = write!(out, "{}", ((n * 1e4).round() / 1e4) as f32);
}

/// Two texts of the same kind become one, number by number.
fn join(name: &str, a: &str, b: &str, f: &dyn Fn(f64, f64) -> f64) -> Option<String> {
    let mut out = String::new();
    if name == "d" {
        let (x, y) = (crate::canvas::svg_path(a), crate::canvas::svg_path(b));
        if x.len() != y.len() || x.is_empty() {
            return None;
        }
        let mut i = 0;
        while i < x.len() {
            if x[i] != y[i] {
                return None;
            }
            let n = crate::canvas::arguments(x[i] as u32);
            out.push(match n {
                2 if x[i] as u32 == crate::canvas::op::MOVE => 'M',
                2 => 'L',
                4 => 'Q',
                6 => 'C',
                _ => 'Z',
            });
            for k in i + 1..(i + 1 + n).min(x.len()) {
                put_number(&mut out, f(x[k], y[k]));
                out.push(' ');
            }
            i += 1 + n;
        }
        return Some(out);
    }
    let ((x, gx), (y, gy)) = (numbers(a), numbers(b));
    if x.len() != y.len() || x.is_empty() {
        return None;
    }
    // Where there is a zero no unit is needed.
    let bare = |g: &String| g.replace([',', ' ', '\n', '\t', '\r'], "");
    for (i, (g, h)) in gx.iter().zip(&gy).enumerate() {
        let zero = |all: &[f64]| i > 0 && all[i - 1] == 0.0;
        if bare(g) != bare(h) && !(bare(g).is_empty() && zero(&x) || bare(h).is_empty() && zero(&y)) {
            return None;
        }
    }
    for i in 0..=x.len() {
        let g = if bare(&gx[i]).is_empty() { &gy[i] } else { &gx[i] };
        // Signs may have been all there was between them.
        out.push_str(if g.is_empty() && i > 0 && i < x.len() { " " } else { g });
        if i < x.len() {
            put_number(&mut out, f(x[i], y[i]));
        }
    }
    Some(out)
}

fn paint(text: &str) -> Option<[f32; 4]> {
    let first = text.trim_start().chars().next()?;
    if first.is_ascii_digit() || matches!(first, '-' | '+' | '.') {
        return None;
    }
    Some(parse_values(text).first().and_then(color::parse).flatten()?.channels())
}

fn painted([r, g, b, a]: [f32; 4]) -> String {
    let n = |v: f32| (v * 255.0).round().clamp(0.0, 255.0);
    let a = a.clamp(0.0, 1.0);
    if a >= 1.0 {
        return format!("#{:02x}{:02x}{:02x}", n(r) as u8, n(g) as u8, n(b) as u8);
    }
    format!("rgba({},{},{},{a:.3})", n(r), n(g), n(b))
}

fn mix(name: &str, a: &str, b: &str, t: f64) -> Option<String> {
    if let (Some(a), Some(b)) = (paint(a), paint(b)) {
        return Some(painted(std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t as f32)));
    }
    join(name, a, b, &|a, b| a + (b - a) * t)
}

/// `b` so many times on top of `a`.
fn sum(name: &str, a: &str, b: &str, times: f64) -> Option<String> {
    if let (Some(a), Some(b)) = (paint(a), paint(b)) {
        let c: [f32; 4] = std::array::from_fn(|i| a[i] + b[i] * times as f32);
        return Some(painted([c[0], c[1], c[2], a[3]]));
    }
    join(name, a, b, &|a, b| a + b * times)
}

fn distance(name: &str, a: &str, b: &str) -> f64 {
    if let (Some(a), Some(b)) = (paint(a), paint(b)) {
        return (0..3).map(|i| f64::from(a[i] - b[i]).powi(2)).sum::<f64>().sqrt();
    }
    let ((a, _), (b, _)) = (numbers(a), numbers(b));
    let _ = name;
    a.iter().zip(&b).map(|(a, b)| (a - b).powi(2)).sum::<f64>().sqrt()
}

impl Plan {
    fn read(doc: &Document, id: NodeId) -> Option<Plan> {
        let tag = doc.tag(id)?;
        let get = |n: &str| doc.attr(id, n).map(str::trim).filter(|v| !v.is_empty());
        let target = match get("href").or_else(|| get("xlink:href")) {
            Some(h) => h.strip_prefix('#').and_then(|h| find(doc, h)),
            None => doc.parent_element(id),
        };
        let what = match tag {
            "animatetransform" => What::Transform(match get("type") {
                Some("scale") => "scale",
                Some("rotate") => "rotate",
                Some("skewX") => "skewX",
                Some("skewY") => "skewY",
                _ => "translate",
            }),
            "animatemotion" => {
                let r = get("rotate").unwrap_or("0");
                let (follows, turn) = match r {
                    "auto" => (true, 0.0),
                    "auto-reverse" => (true, 180.0),
                    r => (false, r.parse().ok().filter(|v: &f32| v.is_finite()).unwrap_or(0.0)),
                };
                What::Way { follows, turn }
            }
            _ => What::Value,
        };
        let name = match (&what, get("attributename")) {
            (What::Way { .. }, _) => WAY.to_string(),
            (_, Some(n)) => n.to_ascii_lowercase(),
            (What::Transform(_), None) => "transform".into(),
            _ => return None,
        };
        let is_set = tag == "set";
        let time = |n: &str| get(n).filter(|v| *v != "indefinite").and_then(clock).filter(|v| *v > 0.0);
        let floats = |n: &str| -> Vec<f64> {
            let all = get(n).unwrap_or_default().split(';').map(str::trim).filter(|v| !v.is_empty());
            all.take(MOST_VALUES).map(|v| v.parse().ok()).collect::<Option<_>>().unwrap_or_default()
        };
        let mut plan = Plan {
            target,
            pace: match get("calcmode") {
                _ if is_set => Pace::Steps,
                Some("discrete") => Pace::Steps,
                Some("paced") => Pace::Even,
                Some("spline") => Pace::Curved,
                Some("linear") => Pace::Linear,
                _ if name == WAY => Pace::Even,
                _ => Pace::Linear,
            },
            name,
            what,
            begin: if doc.attr(id, "begin").is_some() { list(get("begin")) } else { vec![When::At(0.0)] },
            end: list(get("end")),
            round: time("dur"),
            rounds: match get("repeatcount") {
                Some("indefinite") => Some(NEVER),
                Some(n) => n.parse().ok().filter(|n: &f64| *n > 0.0),
                None => None,
            },
            whole: match get("repeatdur") {
                Some("indefinite") => Some(NEVER),
                Some(n) => clock(n).filter(|n| *n > 0.0),
                None => None,
            },
            least: time("min").unwrap_or(0.0),
            most: time("max").unwrap_or(NEVER),
            restart: match get("restart") {
                Some("never") => Restart::Never,
                Some("whenNotActive") => Restart::WhenOver,
                _ => Restart::Always,
            },
            stays: get("fill") == Some("freeze"),
            adds: get("additive") == Some("sum") && !is_set,
            piles_up: get("accumulate") == Some("sum") && !is_set,
            values: Vec::new(),
            from_below: false,
            times: floats("keytimes"),
            curves: Vec::new(),
            path: None,
            points: floats("keypoints"),
        };
        let own = |n: &str| doc.attr(id, n).map(|v| v.trim().to_string());
        let (from, to, by) = (own("from"), own("to"), own("by"));
        // Changes nothing.
        let none = if matches!(plan.what, What::Transform("scale")) { 1.0 } else { 0.0 };
        plan.values = match (own("values"), from, to, by) {
            _ if is_set => own("to").into_iter().collect(),
            (Some(v), ..) => {
                let mut all: Vec<String> = v.split(';').take(MOST_VALUES).map(|v| v.trim().to_string()).collect();
                if all.last().is_some_and(String::is_empty) {
                    all.pop();
                }
                all
            }
            (None, Some(a), Some(b), _) => vec![a, b],
            (None, None, Some(b), _) if matches!(plan.what, What::Transform(_)) => {
                vec![join(&plan.name, &b, &b, &|_, _| none)?, b]
            }
            (None, None, Some(b), _) => {
                plan.from_below = true;
                vec![String::new(), b]
            }
            (None, Some(a), None, Some(by)) => {
                let b = sum(&plan.name, &a, &by, 1.0)?;
                vec![a, b]
            }
            (None, None, None, Some(by)) => {
                plan.adds = true;
                match join(&plan.name, &by, &by, &|_, _| none) {
                    Some(z) if paint(&by).is_none() => vec![z, by],
                    _ => vec!["#000".into(), by],
                }
            }
            _ => Vec::new(),
        };
        if let What::Way { .. } = plan.what {
            let mut kids = doc.children(id);
            let link = kids.find(|c| doc.tag(*c) == Some("mpath")).and_then(|m| {
                let h = doc.attr(m, "href").or_else(|| doc.attr(m, "xlink:href"))?.trim().strip_prefix('#')?;
                doc.attr(find(doc, h)?, "d")
            });
            plan.path = link.or_else(|| get("path")).map(str::to_string);
        }
        if plan.pace == Pace::Curved {
            let all = get("keysplines")?.split(';').map(str::trim).filter(|v| !v.is_empty()).take(MOST_VALUES);
            let curve = |c: &str| {
                let n: Vec<&str> = c.split([' ', ',']).filter(|v| !v.is_empty()).collect();
                Easing::parse(parse_values(&format!("cubic-bezier({})", n.join(","))).first()?)
            };
            plan.curves = all.map(curve).collect::<Option<_>>()?;
        }
        let n = if plan.points.is_empty() { plan.values.len() } else { plan.points.len() };
        let is_way = plan.path.is_some();
        // Such mistakes make all of it wrong.
        if n == 0 && !is_way
            || !plan.points.is_empty() && plan.points.len() != plan.times.len()
            || plan.pace != Pace::Even
                && !plan.times.is_empty()
                && (n > 0 && plan.times.len() != n || plan.times[0] != 0.0)
            || plan.times.windows(2).any(|w| w[1] < w[0])
            || plan.times.iter().any(|t| !(0.0..=1.0).contains(t))
            || plan.pace == Pace::Curved && n > 0 && plan.curves.len() + 1 != n
        {
            return None;
        }
        Some(plan)
    }

    /// How long it goes on if nothing else ends it.
    fn length(&self) -> f64 {
        let own = match (self.round, self.rounds, self.whole) {
            (None, _, None) => NEVER,
            (None, _, Some(w)) => w,
            (Some(d), None, None) => d,
            (Some(d), n, w) => n.map_or(NEVER, |n| n * d).min(w.unwrap_or(NEVER)),
        };
        if self.most < self.least { own } else { own.max(self.least).min(self.most) }
    }

    /// Between which values it is, and how far.
    fn place(&self, n: usize, t: f64) -> (usize, f64) {
        if n < 2 {
            return (0, 0.0);
        }
        if self.pace == Pace::Steps {
            let i = match self.times.is_empty() {
                true => (t * n as f64 + 1e-9) as usize,
                false => self.times.partition_point(|k| *k <= t + 1e-9).saturating_sub(1),
            };
            return (i.min(n - 1), 0.0);
        }
        let even: Vec<f64>;
        let times = match self.pace {
            Pace::Even => {
                let steps = self.values.windows(2).map(|w| distance(&self.name, &w[0], &w[1]));
                let sums: Vec<f64> = steps
                    .scan(0.0, |all, d| {
                        *all += d;
                        Some(*all)
                    })
                    .collect();
                let whole = sums.last().copied().filter(|w| *w > 0.0 && w.is_finite());
                let Some(whole) = whole else { return (((t * (n - 1) as f64) as usize).min(n - 2), 0.0) };
                even = std::iter::once(0.0).chain(sums.iter().map(|s| s / whole)).collect();
                &even
            }
            _ if self.times.is_empty() => {
                let at = t * (n - 1) as f64;
                let i = (at as usize).min(n - 2);
                return (i, self.eased(i, at - i as f64));
            }
            _ => &self.times,
        };
        let i = times.partition_point(|k| *k <= t).saturating_sub(1).min(n - 2);
        let long = times[i + 1] - times[i];
        let part = if long > 0.0 { ((t - times[i]) / long).clamp(0.0, 1.0) } else { 1.0 };
        (i, self.eased(i, part))
    }

    fn eased(&self, i: usize, t: f64) -> f64 {
        self.curves.get(i).map_or(t, |c| c.at(t as f32).into())
    }

    /// What it shows at a place in a round, on top of what is below.
    fn value(&self, line: Option<&Line>, below: &str, t: f64, round: u32) -> Option<String> {
        if let What::Way { follows, turn } = self.what {
            let (x, y, angle) = match line {
                Some(l) => {
                    let far = match self.points.len() {
                        0 => t,
                        n => {
                            let (i, part) = self.place(n, t);
                            let next = self.points.get(i + 1).unwrap_or(&self.points[i]);
                            self.points[i] + (next - self.points[i]) * part
                        }
                    };
                    let (p, a) = l.along(far as f32 * l.length())?;
                    (p.x, p.y, a)
                }
                None => {
                    let (i, part) = self.place(self.values.len(), t);
                    let point = |i: usize| -> Option<[f32; 2]> {
                        let n = numbers(self.values.get(i)?).0;
                        Some([*n.first()? as f32, *n.get(1).unwrap_or(&0.0) as f32])
                    };
                    let a = if self.from_below && i == 0 { [0.0; 2] } else { point(i)? };
                    let b = point(i + 1).unwrap_or(a);
                    let p: [f32; 2] = std::array::from_fn(|k| a[k] + (b[k] - a[k]) * part as f32);
                    (p[0], p[1], (b[1] - a[1]).atan2(b[0] - a[0]).to_degrees())
                }
            };
            let turn = turn + if follows { angle } else { 0.0 };
            let own = format!("translate({x} {y}) rotate({turn})");
            return Some(if self.adds { format!("{below} {own}") } else { own });
        }
        let (i, part) = self.place(self.values.len(), t);
        let first = self.values.get(i)?;
        let first = if self.from_below && i == 0 { below } else { first };
        let mut own = match self.values.get(i + 1) {
            Some(b) if part > 0.0 => match mix(&self.name, first, b, part) {
                Some(v) => v,
                None => if part < 0.5 { first } else { b }.to_string(),
            },
            _ => first.to_string(),
        };
        if self.piles_up
            && round > 0
            && !self.from_below
            && let Some(v) = sum(&self.name, &own, self.values.last()?, round.into())
        {
            own = v;
        }
        Some(match self.what {
            What::Transform(f) => {
                let own = format!("{f}({own})");
                if self.adds { format!("{below} {own}") } else { own }
            }
            _ if self.adds => sum(&self.name, below, &own, 1.0).unwrap_or(own),
            _ => own,
        })
    }
}

fn find(doc: &Document, id: &str) -> Option<NodeId> {
    doc.descendants(Document::ROOT).find(|n| doc.attr(*n, "id") == Some(id))
}

impl Track {
    fn reset(&mut self) {
        let at = |l: &[When]| {
            let mut all: Vec<f64> =
                l.iter().filter_map(|w| if let When::At(t) = w { Some(*t) } else { None }).collect();
            all.sort_by(f64::total_cmp);
            all
        };
        (self.begins, self.ends) = (at(&self.plan.begin), at(&self.plan.end));
        (self.now, self.last, self.round) = (None, None, 0);
    }

    fn put(all: &mut Vec<f64>, t: f64) {
        if t.is_finite() && all.len() < MOST_VALUES {
            let i = all.partition_point(|o| *o <= t);
            all.insert(i, t);
        }
    }

    fn end_for(&self, begin: f64) -> Option<f64> {
        let own = begin + self.plan.length();
        match self.ends.iter().find(|e| **e > begin) {
            Some(e) => Some(own.min(*e)),
            None if self.ends.is_empty()
                || self.plan.end.iter().any(|w| matches!(w, When::Event(..) | When::Script)) =>
            {
                Some(own)
            }
            // It would be over before.
            None => None,
        }
    }

    /// The round, and how much of it is over; nothing if it shows nothing.
    fn progress(&self, t: f64) -> Option<(u32, f64)> {
        let (local, is_over) = match (self.now, self.last) {
            (Some(s), _) => (t - s.begin, false),
            (None, Some(s)) if self.plan.stays => (s.end - s.begin, true),
            _ => return None,
        };
        let Some(d) = self.plan.round else { return Some((0, 0.0)) };
        let n = (local / d + 1e-9).floor();
        let rest = (local / d - n).max(0.0);
        // The end of the last round is not the beginning of another one.
        if is_over && rest < 1e-6 && n >= 1.0 { Some((n as u32 - 1, 1.0)) } else { Some((n as u32, rest)) }
    }

    /// When it will look different by itself.
    fn next(&self, t: f64) -> f64 {
        let mut next = self.begins.iter().find(|b| **b > t).copied().unwrap_or(NEVER);
        if let Some(s) = self.now {
            next = next.min(s.end);
            if let Some(d) = self.plan.round {
                let n = self.plan.values.len();
                let step = if self.plan.pace != Pace::Steps {
                    t
                } else {
                    let (local, k) = (t - s.begin, ((t - s.begin) / d + 1e-9).floor());
                    let part = local / d - k;
                    let times = (0..n).map(|i| self.plan.times.get(i).copied().unwrap_or(i as f64 / n as f64));
                    s.begin + (k + times.filter(|x| *x > part + 1e-9).fold(1.0, f64::min)) * d
                };
                next = next.min(step);
            }
        }
        next
    }
}

impl Timed {
    /// Reads the document again if it has changed. New drawings begin now.
    fn read(&mut self, doc: &Document, version: u64, now: f64) {
        if self.version.replace(version) == Some(version) {
            return;
        }
        let mut old: HashMap<NodeId, Track> = self.tracks.drain(..).map(|t| (t.node, t)).collect();
        let all = doc.descendants(Document::ROOT).filter(|n| doc.tag(*n).is_some_and(is_timed));
        for id in all.take(MOST_TRACKS) {
            let up = std::iter::successors(Some(id), |n| doc.parent_element(*n));
            let Some(root) = up.filter(|n| doc.tag(*n) == Some("svg")).last() else { continue };
            let Some(plan) = Plan::read(doc, id) else { continue };
            if !self.clocks.iter().any(|c| c.root == root) {
                self.clocks.push(Clock { root, start: now, paused: None });
            }
            let name = doc.attr(id, "id").map(str::to_string);
            if let Some(mut t) = old.remove(&id) {
                let same_time = t.plan.begin == plan.begin && t.plan.end == plan.end;
                if t.plan.path != plan.path {
                    t.line = line_of(&plan);
                }
                let had_length = t.plan.length();
                (t.plan, t.root, t.id) = (plan, root, name);
                if !same_time {
                    t.reset();
                } else if had_length != t.plan.length()
                    && let Some(s) = t.now
                {
                    t.now = t.end_for(s.begin).map(|end| Span { end, ..s });
                }
                self.tracks.push(t);
                continue;
            }
            let mut t = Track {
                node: id,
                root,
                id: name,
                line: line_of(&plan),
                plan,
                begins: Vec::new(),
                ends: Vec::new(),
                now: None,
                last: None,
                round: 0,
            };
            t.reset();
            self.tracks.push(t);
        }
        self.clocks.retain(|c| doc.is_connected(c.root));
    }

    fn time(&self, root: NodeId, now: f64) -> f64 {
        self.clocks.iter().find(|c| c.root == root).map_or(0.0, |c| c.at(now))
    }

    /// Lets everything begin and end that is due.
    fn advance(&mut self, now: f64) {
        let mut steps = 0;
        let mut news: Vec<(Option<String>, NodeId, When, f64)> = Vec::new();
        loop {
            let before = steps;
            for i in 0..self.tracks.len() {
                let t = self.time(self.tracks[i].root, now);
                let track = &mut self.tracks[i];
                let waits = track.now.is_some() || track.begins.first().is_some_and(|b| *b <= t);
                if !waits {
                    continue;
                }
                while steps < MOST_STEPS {
                    let me = (track.id.clone(), track.node);
                    let mut tell = |w: When, at: f64| news.push((me.0.clone(), me.1, w, at));
                    let Some(s) = track.now else {
                        let Some(b) = track.begins.first().copied().filter(|b| *b <= t) else { break };
                        track.begins.remove(0);
                        let is_late = track.last.is_some_and(|l| b < l.end);
                        let is_used = track.plan.restart == Restart::Never && track.last.is_some();
                        let Some(end) = track.end_for(b).filter(|_| !is_late && !is_used) else { continue };
                        (track.now, track.round) = (Some(Span { begin: b, end }), 0);
                        steps += 1;
                        tell(When::With(String::new(), false, 0.0), b);
                        self.notices.push((track.node, "beginEvent", 0));
                        continue;
                    };
                    // Something may have been added since then.
                    let again = track.begins.iter().find(|b| **b > s.begin).copied();
                    let again = again.filter(|b| track.plan.restart == Restart::Always && *b <= t && *b < s.end);
                    let end = again.unwrap_or(s.end);
                    if let Some(d) = track.plan.round {
                        let done = ((end.min(t) - s.begin) / d + 1e-9).floor();
                        let has_end = end <= t && (s.begin + done * d - end).abs() < 1e-6;
                        let round = (done as u32).saturating_sub(u32::from(has_end));
                        while track.round < round && steps < MOST_STEPS {
                            track.round += 1;
                            steps += 1;
                            tell(When::Round(None, track.round, 0.0), s.begin + f64::from(track.round) * d);
                            // Only the last one is worth a word after a long break.
                            if round - track.round < 3 {
                                self.notices.push((track.node, "repeatEvent", track.round));
                            }
                        }
                    }
                    if end > t {
                        break;
                    }
                    steps += 1;
                    (track.now, track.last) = (None, Some(Span { end, ..s }));
                    track.begins.retain(|b| *b >= end);
                    tell(When::With(String::new(), true, 0.0), end);
                    self.notices.push((track.node, "endEvent", 0));
                }
            }
            for (id, node, what, at) in news.drain(..) {
                self.happened(id.as_deref(), node, &what, at);
            }
            if steps == before || steps >= MOST_STEPS {
                break;
            }
        }
        self.notices.truncate(1000);
    }

    /// Others wait for the beginning, the end or a round of this one.
    fn happened(&mut self, id: Option<&str>, node: NodeId, what: &When, at: f64) {
        for t in &mut self.tracks {
            for (list, is_end) in [(&t.plan.begin, false), (&t.plan.end, true)] {
                for w in list {
                    let late = match (w, what) {
                        (When::With(who, a, late), When::With(_, b, _)) if a == b && id == Some(who) => *late,
                        (When::Round(who, a, late), When::Round(_, b, _)) if a == b => {
                            let is_it = if who.is_some() { who.as_deref() == id } else { t.node == node };
                            if !is_it {
                                continue;
                            }
                            *late
                        }
                        _ => continue,
                    };
                    let new = at + late;
                    if is_end {
                        Track::put(&mut t.ends, new);
                        if let Some(s) = &mut t.now
                            && new > s.begin
                        {
                            s.end = s.end.min(new);
                        }
                    } else {
                        Track::put(&mut t.begins, new);
                    }
                }
            }
        }
    }

    /// What is shown now. `base` gives the value without any animation.
    pub fn step(
        &mut self,
        doc: &Document,
        version: u64,
        now: f64,
        base: &dyn Fn(NodeId, &str) -> Option<String>,
    ) -> Shown {
        self.read(doc, version, now);
        self.advance(now);
        let mut order: Vec<(f64, usize)> = Vec::new();
        for (i, t) in self.tracks.iter().enumerate() {
            if let Some(s) = t.now.or(t.last.filter(|_| t.plan.stays)) {
                order.push((s.begin, i));
            }
        }
        // Who began later is on top.
        order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let mut shown = Shown::default();
        for (_, i) in order {
            let t = &self.tracks[i];
            let (Some(target), Some((round, part))) = (t.plan.target, t.progress(self.time(t.root, now))) else {
                continue;
            };
            let name = &*t.plan.name;
            let below = if t.plan.adds || t.plan.from_below {
                let own = || base(target, name).unwrap_or_else(|| initial(name).to_string());
                shown.get(target, name).map_or_else(own, str::to_string)
            } else {
                String::new()
            };
            if let Some(v) = t.plan.value(t.line.as_ref(), &below, part, round) {
                shown.put(target, name, v);
            }
        }
        shown
    }

    /// Whether the document is another one than was read last.
    pub fn is_old(&self, version: u64) -> bool {
        self.version != Some(version)
    }

    /// When there is something new to show, in the time of the page.
    pub fn next(&self, now: f64) -> Option<f64> {
        let all = self.tracks.iter().filter_map(|t| {
            let c = self.clocks.iter().find(|c| c.root == t.root).filter(|c| c.paused.is_none())?;
            Some(t.next(c.at(now)) + c.start)
        });
        all.min_by(f64::total_cmp).filter(|t| t.is_finite())
    }

    /// These elements are gone for good.
    pub fn forget(&mut self, gone: &[NodeId]) {
        if self.clocks.is_empty() && self.tracks.is_empty() && self.heard.is_empty() {
            return;
        }
        self.clocks.retain(|c| !gone.contains(&c.root));
        self.tracks.retain(|t| !gone.contains(&t.node));
        self.heard.retain(|(a, b, _)| !gone.contains(a) && !gone.contains(b));
        self.notices.retain(|n| !gone.contains(&n.0));
    }

    /// The drawings in which something moves.
    pub fn roots(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.tracks.iter().filter(|t| t.now.is_some()).map(|t| t.root)
    }

    /// Elements to listen to that nobody has listened to yet: the animation, whom
    /// it is about, and the name of the event.
    pub fn listen(&mut self, doc: &Document) -> Vec<(NodeId, NodeId, String)> {
        let mut new = Vec::new();
        for t in &self.tracks {
            for w in t.plan.begin.iter().chain(&t.plan.end) {
                let When::Event(id, name, _) = w else { continue };
                let Some(who) = (match id {
                    Some(id) => find(doc, id),
                    None => t.plan.target,
                }) else {
                    continue;
                };
                let one = (t.node, who, name.clone());
                if !self.heard.contains(&one) && self.heard.len() < MOST_TRACKS {
                    self.heard.push(one.clone());
                    new.push(one);
                }
            }
        }
        new
    }

    /// An element that an animation listens to has had such an event.
    pub fn event(&mut self, node: NodeId, who: NodeId, id: Option<&str>, name: &str, now: f64) {
        let Some(root) = self.tracks.iter().find(|t| t.node == node).map(|t| t.root) else { return };
        let at = self.time(root, now);
        let Some(t) = self.tracks.iter_mut().find(|t| t.node == node) else { return };
        let is_it = |w: &When| match w {
            When::Event(i, n, late)
                if n == name && (i.is_none() && t.plan.target == Some(who) || i.is_some() && i.as_deref() == id) =>
            {
                Some(at + late)
            }
            _ => None,
        };
        let (begins, ends): (Vec<f64>, Vec<f64>) =
            (t.plan.begin.iter().filter_map(is_it).collect(), t.plan.end.iter().filter_map(is_it).collect());
        // One that both begins and ends it does either.
        if t.now.is_none() || ends.is_empty() {
            begins.into_iter().for_each(|b| Track::put(&mut t.begins, b));
        }
        ends.into_iter().for_each(|e| t.end(e));
    }

    /// `beginElementAt()` and `endElementAt()`.
    pub fn order(&mut self, node: NodeId, is_end: bool, late: f64, now: f64) {
        let Some(root) = self.tracks.iter().find(|t| t.node == node).map(|t| t.root) else { return };
        let at = self.time(root, now) + late;
        let Some(t) = self.tracks.iter_mut().find(|t| t.node == node) else { return };
        if is_end { t.end(at) } else { Track::put(&mut t.begins, at) }
    }

    /// Since when it runs, or when it will.
    pub fn start_of(&self, node: NodeId) -> Option<f64> {
        let t = self.tracks.iter().find(|t| t.node == node)?;
        t.now.map(|s| s.begin).or_else(|| t.begins.first().copied())
    }

    pub fn round_of(&self, node: NodeId) -> Option<f64> {
        self.tracks.iter().find(|t| t.node == node)?.plan.round
    }

    /// Seconds since a drawing began.
    pub fn now(&self, root: NodeId, now: f64) -> f64 {
        self.time(root, now)
    }

    pub fn is_paused(&self, root: NodeId) -> bool {
        self.clocks.iter().any(|c| c.root == root && c.paused.is_some())
    }

    pub fn pause(&mut self, root: NodeId, on: bool, now: f64) {
        if !self.clocks.iter().any(|c| c.root == root) {
            self.clocks.push(Clock { root, start: now, paused: None });
        }
        let Some(c) = self.clocks.iter_mut().find(|c| c.root == root) else { return };
        match (on, c.paused) {
            (true, None) => c.paused = Some(now - c.start),
            (false, Some(at)) => (c.start, c.paused) = (now - at, None),
            _ => {}
        }
    }

    pub fn seek(&mut self, root: NodeId, to: f64, now: f64) {
        self.pause(root, self.is_paused(root), now);
        let Some(c) = self.clocks.iter_mut().find(|c| c.root == root) else { return };
        let is_back = to < c.at(now);
        c.start = now - to;
        c.paused = c.paused.map(|_| to);
        if is_back {
            self.tracks.iter_mut().filter(|t| t.root == root).for_each(Track::reset);
        }
    }
}

impl Track {
    fn end(&mut self, at: f64) {
        Track::put(&mut self.ends, at);
        if let Some(s) = &mut self.now {
            s.end = s.end.min(at.max(s.begin));
        }
    }
}

fn line_of(p: &Plan) -> Option<Line> {
    let all = crate::canvas::svg_path(p.path.as_deref()?);
    let mut shape = crate::canvas::Shape::default();
    let mut rest = &all[..];
    while let [op, args @ ..] = rest {
        let n = crate::canvas::arguments(*op as u32).min(args.len());
        shape.add(*op as u32, &args[..n], resvg::tiny_skia::Transform::identity());
        rest = &args[n..];
    }
    Some(Line::new(&shape.finish()?))
}

/// What is there if nobody says anything.
fn initial(name: &str) -> &'static str {
    match name {
        "opacity" | "fill-opacity" | "stroke-opacity" | "stop-opacity" | "flood-opacity" | "stroke-width" => "1",
        "fill" | "stop-color" | "flood-color" | "color" => "#000",
        "lighting-color" => "#fff",
        "transform" | "gradienttransform" | "patterntransform" | WAY => "",
        "width" | "height" => "100%",
        _ => "0",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::svg::{Moving, picture};
    use crate::text::NoText;

    fn at(inside: &str, times: &[f64]) -> Vec<String> {
        let doc = crate::html::parse(&format!("<svg><rect id=r x=1 fill=red>{inside}</rect><g id=g></g></svg>"));
        let r = find(&doc, "r").expect("the element");
        let mut t = Timed::default();
        let base = |id: NodeId, n: &str| doc.attr(id, n).map(str::to_string);
        let mut one = |now: &f64| {
            let s = t.step(&doc, 1, *now, &base);
            s.of(r).iter().map(|(n, v)| format!("{}={v}", n.trim_start_matches('\0'))).collect::<Vec<_>>().join(" ")
        };
        one(&0.0);
        times.iter().map(one).collect()
    }

    #[test]
    fn clock_values() {
        for (text, want) in
            [("2", 2.0), ("1.5s", 1.5), ("20ms", 0.02), ("01:30", 90.0), ("1:00:01.5", 3601.5), ("2min", 120.0)]
        {
            assert_eq!(clock(text), Some(want), "{text}");
        }
        for text in ["", "x", "1:2:3:4", "-1:2", "inf", "NaN", "1e999", "s", ":"] {
            assert_eq!(clock(text), None, "{text}");
        }
        assert_eq!(when("a.end-1.5s"), Some(When::With("a".into(), true, -1.5)));
        assert_eq!(when("a\\-b.click"), Some(When::Event(Some("a-b".into()), "click".into(), 0.0)));
        assert_eq!(when("repeat(2) + 1"), Some(When::Round(None, 2, 1.0)));
    }

    #[test]
    fn values_between() {
        assert_eq!(mix("d", "M0 0h10", "M0 0L20 4", 0.5).as_deref(), Some("M0 0 L15 2 "));
        assert_eq!(mix("x", "10px", "20px", 0.5).as_deref(), Some("15px"));
        assert_eq!(mix("x", "10px", "20%", 0.5), None);
        assert_eq!(mix("points", "0,0 -5-5", "2,2 5 5", 0.5).as_deref(), Some("1,1 0 0"));
        assert_eq!(mix("fill", "#000", "white", 0.5).as_deref(), Some("#808080"));
        assert_eq!(mix("href", "#a", "#b", 0.5), None);
        assert_eq!(sum("x", "10", "5", 3.0).as_deref(), Some("25"));
    }

    #[test]
    fn chains_and_rounds() {
        // One waits for the other, for ever.
        let chain = "<animate id=a attributename=x values='0;8' dur=1s begin='0s;b.end' />\
                     <animate id=b attributename=x values='8;0' dur=1s begin=a.end />";
        assert_eq!(at(chain, &[0.5, 1.5, 2.25, 100.5, 101.25]), ["x=4", "x=4", "x=2", "x=4", "x=6"]);
        let piles =
            "<animate attributename=x from=0 to=10 dur=1s repeatcount=3 accumulate=sum additive=sum fill=freeze />";
        assert_eq!(at(piles, &[0.5, 1.5, 9.0]), ["x=6", "x=16", "x=31"]);
        assert_eq!(
            at("<set attributename=fill to=blue begin=1s end=2s />", &[0.5, 1.0, 1.9, 2.0]),
            ["", "fill=blue", "fill=blue", ""]
        );
    }

    /// It must neither crash nor take for ever.
    #[test]
    fn nonsense() {
        let all = [
            "<animate attributename=x values='0;1' dur=0.000001s repeatcount=indefinite />",
            "<animate id=a attributename=x values='0;1' dur=1ms begin='0s;a.begin;a.end;a.begin-1s' restart=always />",
            "<animate attributename=x values=';;;' dur=1e300s keytimes='0;1;NaN' />",
            "<animate attributename=x values='1;2' keytimes='0;0' dur=1s />",
            "<animate attributename=x values='1;2;3' calcmode=spline keysplines='9 9 9 9;0 0 0 0' dur=1s />",
            "<animatetransform attributename=transform type=rotate values='1e308;-1e308' dur=1s additive=sum />",
            "<animatemotion path='M0 0' rotate=auto dur=1s /><animatemotion path='' dur=1s />",
            "<animatemotion path='M0 0L1 1' keypoints='5;-5' keytimes='0;1' calcmode=linear dur=1s />",
            "<animatemotion values='1,1;x' dur=1s /><animate attributename=d to='M' dur=1s />",
            "<animate attributename=x by='' dur=1s /><animate attributename=x from='é' to='é1' dur=1s />",
            "<animate attributename=x href='#r' begin='r.click;.;..;a.;.b;+;-;repeat(;repeat(9999999999)' dur=-1s min=5s max=1s />",
        ];
        for a in all {
            at(a, &[0.0, 0.5, 1.0, 0.2, 1e9]);
            for n in (0..a.len()).filter(|n| a.is_char_boundary(*n)) {
                at(&a[..n], &[0.0, 0.7]);
            }
        }
    }

    #[test]
    fn files_that_move() {
        let file = |inside: &str| {
            format!("<svg xmlns='http://www.w3.org/2000/svg' width='20' height='10'>{inside}</svg>").into_bytes()
        };
        let spins = file(
            "<rect width='5' height='5'><animateTransform attributeName='transform' type='rotate' to='90' dur='1s'/></rect>",
        );
        let p = picture(spins, &NoText).expect("a picture");
        let mut m: Moving = p.drawing(None).expect("it moves");
        let text = |m: &mut Moving, t| String::from_utf8(m.at(t).0).expect("text");
        assert!(text(&mut m, 0.0).contains("rotate(0)"));
        assert!(text(&mut m, 0.5).contains("rotate(45)") && m.at(0.6).1.is_some());
        assert!(!text(&mut m, 2.0).contains("rotate(") && m.at(2.1).1.is_none());
        let css = "<style>@keyframes a{to{opacity:0}}rect{animation:a 1s linear}</style><rect width='5' height='5'/>";
        let mut m = picture(file(css), &NoText).and_then(|p| p.drawing(None)).expect("it moves");
        m.at(0.0);
        assert!(text(&mut m, 0.5).contains("opacity:0.5"));
        assert!(!picture(file("<rect width='5' height='5'/>"), &NoText).expect("a picture").is_drawing());
    }
}
