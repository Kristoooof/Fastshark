//! Formulas (MathML Core): fractions, roots, scripts and brackets that grow.
//! Every part has a baseline, and how far it reaches above and below that.

use super::boxes::{BoxKind, BoxNode, Builder};
use super::inline::transform;
use super::operators::{self, Form, Manner};
use super::{Child, Ctx, Edges, Fragment, FragmentKind, Inner, Out, Pending, Space};
use crate::css::property::{Display, TextAlign};
use crate::css::syntax::parse_values;
use crate::css::values::{UnitContext, length};
use crate::css::words::Word;
use crate::dom::NodeId;
use crate::formula::Sizes;
use crate::style::ComputedStyle;
use crate::text::Shaped;
use std::sync::Arc;

pub enum Part {
    Row,
    /// Letters, numbers or words.
    Token(String),
    Sign(Arc<Sign>),
    Room {
        w: f32,
        up: f32,
        down: f32,
    },
    /// With the thickness of the line, if the page says so.
    Fraction(Option<f32>),
    Root {
        degree: bool,
    },
    /// Something at the lower and at the upper end.
    Scripts {
        below: bool,
        above: bool,
    },
    /// The same below and above it. These may be accents.
    Limits {
        below: bool,
        above: bool,
        accents: [bool; 2],
    },
    /// Pairs of scripts; those from this one on belong to the left side.
    Many(usize),
    Padded([Option<f32>; 5]),
}

pub struct Math {
    pub part: Part,
    pub children: Vec<Arc<BoxNode>>,
    /// The sign that this is, with things around it.
    pub core: Option<Arc<Sign>>,
    /// Where the letters come from.
    letters: NodeId,
}

/// An operator, as the dictionary and the page describe it.
pub struct Sign {
    text: String,
    manner: Manner,
    /// In pixels.
    left: f32,
    right: f32,
    least: Option<f32>,
    most: Option<f32>,
    lies: bool,
}

const PARTS: [&str; 27] = [
    "math",
    "mrow",
    "mstyle",
    "merror",
    "mphantom",
    "semantics",
    "maction",
    "mpadded",
    "mi",
    "mn",
    "mo",
    "ms",
    "mtext",
    "mspace",
    "mfrac",
    "msqrt",
    "mroot",
    "msub",
    "msup",
    "msubsup",
    "munder",
    "mover",
    "munderover",
    "mmultiscripts",
    "mtd",
    "none",
    "mprescripts",
];

/// Whether this has a layout of its own.
pub fn is_part(tag: Option<&str>) -> bool {
    tag.is_some_and(|t| PARTS.contains(&t))
}

fn is_row(tag: &str) -> bool {
    matches!(
        tag,
        "math" | "mrow" | "mstyle" | "merror" | "mphantom" | "mpadded" | "msqrt" | "mtd" | "semantics" | "maction"
    )
}

impl Builder<'_> {
    /// A length that an attribute gives.
    fn long(&self, id: NodeId, name: &str, s: &ComputedStyle) -> Option<f32> {
        let v = parse_values(self.doc.attr(id, name)?.trim());
        let [v] = v.as_slice() else { return None };
        let u = UnitContext::new(s.font_size, 16.0, self.viewport.width, self.viewport.height);
        let v = length(v)?.compute(&u);
        (!v.has_percent()).then(|| v.resolve(0.0)).filter(|v| v.is_finite()).map(|v| v.clamp(-1e5, 1e5))
    }

    fn is_true(&self, id: NodeId, name: &str) -> Option<bool> {
        let v = self.doc.attr(id, name)?.trim();
        [("true", true), ("false", false)].iter().find(|(k, _)| v.eq_ignore_ascii_case(k)).map(|k| k.1)
    }

    /// Those that are laid out, without the texts between them.
    fn math_children(&self, id: NodeId) -> Vec<Arc<BoxNode>> {
        let all = self.styles.flat.children(self.doc, id);
        let shown = all.filter_map(|c| Some((c, self.styles.get(c)?)));
        let shown = shown.filter(|(_, s)| s.display != Display::None && !s.is_out_of_flow());
        shown.map(|(c, s)| self.element(c, s, s.display.blockified())).collect()
    }

    /// Where a sign stands in the row that it is a part of.
    fn form(&self, id: NodeId) -> (Form, bool) {
        let said = self.doc.attr(id, "form").and_then(|f| {
            let all = [("prefix", Form::Prefix), ("infix", Form::Infix), ("postfix", Form::Postfix)];
            all.into_iter().find(|(k, _)| f.trim().eq_ignore_ascii_case(k)).map(|k| k.1)
        });
        if let Some(f) = said {
            return (f, true);
        }
        let mut at = id;
        loop {
            let Some(up) = self.doc.parent_element(at) else { return (Form::Infix, false) };
            let tag = self.doc.tag(up).unwrap_or_default();
            let mut all = self.doc.children(up).filter(|c| {
                self.doc.is_element(*c)
                    && self.styles.get(*c).is_some_and(|s| s.display != Display::None && !s.is_out_of_flow())
            });
            let (first, last) = (all.next(), all.last());
            if is_row(tag) {
                let form = match last {
                    // Alone in a row it stands where the row does.
                    None if tag != "math" && tag != "mtd" && tag != "msqrt" => {
                        at = up;
                        continue;
                    }
                    None => Form::Infix,
                    Some(_) if first == Some(at) => Form::Prefix,
                    l if l == Some(at) => Form::Postfix,
                    _ => Form::Infix,
                };
                return (form, false);
            }
            if first != Some(at) || !is_part(Some(tag)) {
                // An accent, for example.
                return (Form::Postfix, false);
            }
            at = up;
        }
    }

    fn sign(&self, id: NodeId, text: String, s: &ComputedStyle) -> Sign {
        let (form, said) = self.form(id);
        let mut m = operators::manner(&text, form, said);
        for (name, to) in [
            ("stretchy", &mut m.stretchy),
            ("symmetric", &mut m.symmetric),
            ("largeop", &mut m.large),
            ("movablelimits", &mut m.movable),
        ] {
            *to = self.is_true(id, name).unwrap_or(*to);
        }
        let side = |name: &str, usual: f32| self.long(id, name, s).unwrap_or(usual * s.font_size);
        Sign {
            left: side("lspace", m.left),
            right: side("rspace", m.right),
            least: self.long(id, "minsize", s),
            most: self.long(id, "maxsize", s),
            lies: operators::lies(&text),
            manner: m,
            text,
        }
    }

    /// The box of an element of a formula.
    pub fn math(&self, id: NodeId, style: &Arc<ComputedStyle>) -> BoxNode {
        let tag = self.doc.tag(id).unwrap_or_default();
        let is_text = matches!(tag, "mi" | "mn" | "mo" | "ms" | "mtext");
        if is_text && self.styles.flat.children(self.doc, id).any(|c| self.doc.is_element(c)) {
            // Something else than letters lies in there.
            return BoxNode::new(id, style, self.flow(id, style));
        }
        let size = |name: &str| self.long(id, name, style);
        let mut children = if is_text { Vec::new() } else { self.math_children(id) };
        let mut core = None;
        let accents = || ["accentunder", "accent"].map(|n| self.is_true(id, n) == Some(true));
        let part = match tag {
            _ if is_text => {
                let text = self.doc.children(id).filter_map(|c| self.doc.text(c)).collect::<String>();
                let text = text.split_ascii_whitespace().collect::<Vec<_>>().join(" ");
                if tag == "mo" {
                    let sign = Arc::new(self.sign(id, text, style));
                    core = Some(sign.clone());
                    Part::Sign(sign)
                } else {
                    Part::Token(transform(&text, style.text_transform).into_owned())
                }
            }
            "mspace" => Part::Room {
                w: size("width").unwrap_or(0.0).max(0.0),
                up: size("height").unwrap_or(0.0),
                down: size("depth").unwrap_or(0.0),
            },
            "mfrac" if children.len() == 2 => Part::Fraction(size("linethickness").map(|v| v.max(0.0))),
            "msqrt" => Part::Root { degree: false },
            "mroot" if children.len() == 2 => Part::Root { degree: true },
            "msub" | "msup" if children.len() == 2 => Part::Scripts { below: tag == "msub", above: tag == "msup" },
            "msubsup" if children.len() == 3 => Part::Scripts { below: true, above: true },
            "munder" | "mover" if children.len() == 2 => {
                Part::Limits { below: tag == "munder", above: tag == "mover", accents: accents() }
            }
            "munderover" if children.len() == 3 => Part::Limits { below: true, above: true, accents: accents() },
            "mmultiscripts" if !children.is_empty() => {
                let is_mark = |b: &Arc<BoxNode>| self.doc.tag(b.node) == Some("mprescripts");
                let split = children.iter().position(is_mark).unwrap_or(children.len());
                if split < children.len() {
                    children.remove(split);
                }
                Part::Many(split)
            }
            "mpadded" => Part::Padded(["width", "height", "depth", "lspace", "voffset"].map(size)),
            _ => Part::Row,
        };
        let core_of = |b: &BoxNode| if let BoxKind::Math(m) = &b.kind { m.core.clone() } else { None };
        // Others that are only room do not count.
        let is_empty = |b: &Arc<BoxNode>| matches!(self.doc.tag(b.node), Some("mspace" | "mphantom" | "mtext"));
        core = core.or_else(|| match &part {
            Part::Row | Part::Padded(_) => {
                let mut all = children.iter().filter(|b| core_of(b).is_some() || !is_empty(b));
                let one = all.next()?;
                if all.next().is_some() || matches!(tag, "math" | "mtd") { None } else { core_of(one) }
            }
            Part::Fraction(_) | Part::Scripts { .. } | Part::Limits { .. } | Part::Many(_) => {
                core_of(children.first()?)
            }
            _ => None,
        });
        let letters = self.doc.children(id).find(|c| self.doc.text(*c).is_some()).filter(|_| is_text).unwrap_or(id);
        BoxNode::new(id, style, BoxKind::Math(Math { part, children, core, letters }))
    }
}

/// How large a sign should become, if it can.
#[derive(Clone, Copy, Debug)]
enum Want {
    High { up: f32, down: f32 },
    Wide(f32),
}

/// A part that has been laid out. Its box may have a frame around it.
struct Done<'a> {
    out: Out<'a>,
    w: f32,
    up: f32,
    down: f32,
    /// How far it leans to the right at the top.
    lean: f32,
}

/// Contents that lie around a baseline at zero.
#[derive(Default)]
struct Drawn<'a> {
    children: Vec<Child>,
    pending: Vec<Pending<'a>>,
    w: f32,
    up: f32,
    down: f32,
    lean: f32,
}

impl<'a> Drawn<'a> {
    /// `y`: the baseline of it, downwards.
    fn put(&mut self, d: Done<'a>, x: f32, y: f32) {
        self.up = self.up.max(d.up - y);
        self.down = self.down.max(d.down + y);
        self.add(d, x, y);
    }

    /// The same without making room for it.
    fn add(&mut self, d: Done<'a>, x: f32, y: f32) {
        let top = y - d.up;
        self.pending.extend(d.out.pending.into_iter().map(|p| Pending { x: p.x + x, y: p.y + top, ..p }));
        self.children.push(Child { x, y: top, frag: d.out.frag });
    }

    fn empty() -> Drawn<'a> {
        Drawn { up: f32::MIN, down: f32::MIN, ..Drawn::default() }
    }

    fn settled(mut self) -> Drawn<'a> {
        if self.up == f32::MIN {
            (self.up, self.down) = (0.0, 0.0);
        }
        self
    }
}

impl<'a> Ctx<'a> {
    /// A whole formula, in a box of this width if it stands alone.
    pub(super) fn formula(&self, b: &'a BoxNode, m: &'a Math, width: f32) -> Inner<'a> {
        let d = self.drawn(b, m, None);
        let room = (width - d.w).max(0.0);
        let x = match (b.style.display, b.style.text_align) {
            (Display::BlockMath, _) | (Display::TableCell, TextAlign::Center) => room / 2.0,
            (Display::TableCell, TextAlign::Right | TextAlign::End) => room,
            _ => 0.0,
        };
        let lift = |c: Child| Child { x: c.x + x, y: c.y + d.up, ..c };
        Inner {
            height: (d.up + d.down).max(0.0),
            first_baseline: Some(d.up),
            last_baseline: Some(d.up),
            pending: d.pending.into_iter().map(|p| Pending { x: p.x + x, y: p.y + d.up, ..p }).collect(),
            children: d.children.into_iter().map(lift).collect(),
            ..Inner::default()
        }
    }

    pub(super) fn formula_width(&self, b: &'a BoxNode, m: &'a Math) -> f32 {
        self.drawn(b, m, None).w
    }

    fn sizes(&self, b: &BoxNode) -> Sizes {
        self.text.formula(&b.style)
    }

    /// One part with its frame.
    fn part(&self, b: &'a BoxNode, want: Option<Want>) -> Done<'a> {
        let BoxKind::Math(m) = &b.kind else {
            let out = self.layout(b, Space { shrink: true, ..Space::new(self.high * 4.0, None) });
            let (w, h) = (out.frag.w, out.frag.h);
            // Tables lie around the axis.
            let up = match b.kind {
                BoxKind::Table(_) => h / 2.0 + self.sizes(b).axis,
                _ => out.first_baseline.unwrap_or(h),
            };
            return Done { out, w, up, down: h - up, lean: 0.0 };
        };
        // Whatever grows is asked for once more; without this that would double
        // the work with each step inwards.
        let key = (b as *const BoxNode as usize, [u32::MAX, u32::MAX - 1, 0, 0, 0]);
        if want.is_none()
            && let Some(o) = self.outs.borrow().get(&key)
        {
            let up = o.first_baseline.unwrap_or(0.0);
            return Done { w: o.frag.w, up, down: o.frag.h - up, lean: o.notes.0, out: o.clone() };
        }
        let e = Edges::new(&b.style, 0.0);
        let d = self.drawn(b, m, want);
        let (w, up, down) = (d.w + e.horizontal(), d.up + e.top(), d.down + e.border[2] + e.padding[2]);
        let (x, y) = (e.left(), up);
        let children = d.children.into_iter().map(|c| Child { x: c.x + x, y: c.y + y, ..c }).collect();
        let frag = Fragment::new(b.node, &b.style, w, (up + down).max(0.0), FragmentKind::Box, children);
        let out = Out {
            frag: Arc::new(frag),
            top: Default::default(),
            bottom: Default::default(),
            through: false,
            first_baseline: Some(up),
            last_baseline: Some(up),
            notes: (d.lean, 0.0),
            pending: d.pending.into_iter().map(|p| Pending { x: p.x + x, y: p.y + y, ..p }).collect(),
        };
        if want.is_none() {
            self.outs.borrow_mut().insert(key, out.clone());
        }
        Done { out, w, up, down, lean: d.lean }
    }

    fn drawn(&self, b: &'a BoxNode, m: &'a Math, want: Option<Want>) -> Drawn<'a> {
        let z = self.sizes(b);
        let is_wide = b.style.words.get(Word::MathStyle) == "normal";
        let is_cramped = b.style.words.get(Word::MathShift) == "compact";
        let all = &m.children;
        let mut d = match &m.part {
            Part::Row => self.line(b, all, want, b.style.rtl, m.core.is_none()),
            Part::Token(text) => {
                let s = self.text.shape(text, &b.style);
                self.letters(b, s)
            }
            Part::Sign(sign) => self.sign(b, sign, want, &z, is_wide),
            Part::Room { w, up, down } => Drawn { w: *w, up: *up, down: *down, ..Drawn::default() },
            Part::Fraction(line) => self.fraction(b, all, *line, want, &z, is_wide),
            Part::Root { degree } => self.root(b, all, *degree, &z, is_wide),
            Part::Scripts { below, above } => {
                let pair = [below.then_some(1), above.then_some(if *below { 2 } else { 1 })];
                self.scripts(all, &[pair], &[], want, &z, is_cramped)
            }
            Part::Many(split) => {
                let pairs = |from: usize, to: usize| {
                    let filled = |i: usize| (i < to).then_some(i);
                    (from..to).step_by(2).map(|i| [filled(i), filled(i + 1)]).collect::<Vec<_>>()
                };
                let split = (*split).min(all.len());
                self.scripts(all, &pairs(1, split.max(1)), &pairs(split.max(1), all.len()), want, &z, is_cramped)
            }
            Part::Limits { below, above, accents } => {
                let pair = [below.then_some(1), above.then_some(if *below { 2 } else { 1 })];
                if !is_wide && m.core.as_ref().is_some_and(|c| c.manner.movable) {
                    self.scripts(all, &[pair], &[], want, &z, is_cramped)
                } else {
                    self.above_and_below(all, pair, *accents, want, &z)
                }
            }
            Part::Padded([w, up, down, x, y]) => {
                let mut d = self.line(b, all, want, b.style.rtl, m.core.is_none());
                let (x, y) = (x.unwrap_or(0.0), y.unwrap_or(0.0));
                d.children.iter_mut().for_each(|c| (c.x, c.y) = (c.x + x, c.y - y));
                (d.w, d.up) = (w.unwrap_or(d.w).max(0.0), up.unwrap_or(d.up));
                d.down = down.unwrap_or(d.down);
                d
            }
        };
        if b.style.rtl && !matches!(m.part, Part::Row | Part::Padded(_)) {
            d.children.iter_mut().for_each(|c| c.x = d.w - c.x - c.frag.w);
        }
        d
    }

    /// Letters, only as high as they really are.
    fn letters(&self, b: &'a BoxNode, s: Arc<Shaped>) -> Drawn<'a> {
        let (up, down) = self.text.ink(&s);
        let (up, down) = (up.ceil(), down.ceil());
        let (w, lean) = (s.width, self.text.lean(&s));
        let children = vec![self.text_at(b, s, 0.0, up, down)];
        Drawn { children, w, up, down, lean, ..Drawn::default() }
    }

    fn text_at(&self, b: &'a BoxNode, s: Arc<Shaped>, x: f32, up: f32, down: f32) -> Child {
        let w = s.width;
        let kind = FragmentKind::Text { words: vec![(0.0, s)].into(), baseline: up };
        let node = if let BoxKind::Math(m) = &b.kind { m.letters } else { b.node };
        Child { x, y: -up, frag: Arc::new(Fragment::new(node, &b.style, w, (up + down).max(0.0), kind, Vec::new())) }
    }

    fn sign(&self, b: &'a BoxNode, sign: &Sign, want: Option<Want>, z: &Sizes, is_wide: bool) -> Drawn<'a> {
        let mut only = sign.text.chars();
        let c = only.next().filter(|_| only.next().is_none());
        // The page may say how large it is.
        let limited = |size: f32| size.min(sign.most.unwrap_or(f32::INFINITY)).max(sign.least.unwrap_or(0.0));
        let grown = |size: f32, upright: bool| self.text.grown(c?, &b.style, size, upright);
        match want {
            Some(Want::High { up, down }) if sign.manner.stretchy && !sign.lies => {
                let (mut up, mut down) = (up, down);
                if sign.manner.symmetric {
                    let half = (up - z.axis).max(down + z.axis);
                    (up, down) = (half + z.axis, half - z.axis);
                }
                let size = limited(up + down);
                let k = if up + down > 0.0 { size / (up + down) } else { 1.0 };
                (up, down) = (up * k, down * k);
                let plain = self.text.shape(&sign.text, &b.style);
                let (a, e) = self.text.ink(&plain);
                if a + e < size
                    && let Some(s) = grown(size, true)
                {
                    let (top, bottom) = self.text.ink(&s);
                    // In the middle of the room there is.
                    let shift = (up - down - top + bottom) / 2.0;
                    return self.shifted(b, s, shift, (top, bottom));
                }
            }
            Some(Want::Wide(w)) if sign.manner.stretchy && sign.lies => {
                if let Some(s) = grown(limited(w), false) {
                    return self.letters(b, s);
                }
            }
            _ => {}
        }
        if sign.manner.large
            && is_wide
            && z.large > 0.0
            && let Some(s) = grown(z.large, true)
        {
            let (top, bottom) = self.text.ink(&s);
            let lean = self.text.lean(&s);
            let d = self.shifted(b, s, z.axis - (top - bottom) / 2.0, (top, bottom));
            return Drawn { lean, ..d };
        }
        self.letters(b, self.text.shape(&sign.text, &b.style))
    }

    /// A sign that has been moved up from its baseline.
    fn shifted(&self, b: &'a BoxNode, s: Arc<Shaped>, by: f32, (top, bottom): (f32, f32)) -> Drawn<'a> {
        let (w, up, down) = (s.width, top + by, bottom - by);
        let mut c = self.text_at(b, s, 0.0, top, bottom);
        c.y -= by;
        Drawn { children: vec![c], w, up, down, ..Drawn::default() }
    }

    /// Parts one after the other. `spaced`: signs in there have room around.
    fn line(&self, b: &'a BoxNode, all: &'a [Arc<BoxNode>], want: Option<Want>, rtl: bool, spaced: bool) -> Drawn<'a> {
        let _ = b;
        let core = |b: &'a BoxNode| if let BoxKind::Math(m) = &b.kind { m.core.as_deref() } else { None };
        let grows = |b: &'a BoxNode| core(b).is_some_and(|c| c.manner.stretchy && !c.lies);
        let mut done: Vec<Option<Done<'a>>> = all.iter().map(|b| (!grows(b)).then(|| self.part(b, None))).collect();
        let want = want.or_else(|| {
            let of = |d: &Done| (d.up, d.down);
            let mut sizes: Vec<(f32, f32)> = done.iter().flatten().map(of).collect();
            if sizes.is_empty() {
                sizes = all.iter().map(|b| of(&self.part(b, None))).collect();
            }
            let most = |f: fn(&(f32, f32)) -> f32| sizes.iter().map(f).fold(f32::MIN, f32::max);
            (!sizes.is_empty()).then(|| Want::High { up: most(|s| s.0), down: most(|s| s.1) })
        });
        let mut out = Drawn::empty();
        let mut x = 0.0;
        for (b, d) in all.iter().zip(&mut done) {
            let d = d.take().unwrap_or_else(|| self.part(b, want));
            let room = core(b).filter(|_| spaced).map_or((0.0, 0.0), |c| (c.left, c.right));
            x += if rtl { room.1 } else { room.0 };
            let w = d.w;
            out.lean = d.lean;
            out.put(d, x, 0.0);
            x += w + if rtl { room.0 } else { room.1 };
        }
        out.w = x.max(0.0);
        if rtl {
            out.children.iter_mut().for_each(|c| c.x = out.w - c.x - c.frag.w);
        }
        out.settled()
    }

    /// A line of the colour of the letters.
    fn bar(&self, b: &'a BoxNode, x: f32, y: f32, w: f32, h: f32) -> Child {
        let mut s = b.style.child();
        (s.display, s.background) = (Display::Block, Some(b.style.color));
        Child { x, y, frag: Arc::new(Fragment::new(b.node, &Arc::new(s), w, h, FragmentKind::Box, Vec::new())) }
    }

    fn fraction(
        &self,
        b: &'a BoxNode,
        all: &'a [Arc<BoxNode>],
        line: Option<f32>,
        want: Option<Want>,
        z: &Sizes,
        is_wide: bool,
    ) -> Drawn<'a> {
        let (top, bottom) = (self.part(&all[0], want), self.part(&all[1], None));
        let rule = line.unwrap_or(z.rule);
        let of = |wide: f32, usual: f32| if is_wide { wide } else { usual };
        let (mut rise, mut fall);
        if rule > 0.0 {
            rise = of(z.top_shift_wide, z.top_shift);
            fall = of(z.bottom_shift_wide, z.bottom_shift);
            rise = rise.max(of(z.top_gap_wide, z.top_gap) + top.down + rule / 2.0 + z.axis);
            fall = fall.max(of(z.bottom_gap_wide, z.bottom_gap) + bottom.up + rule / 2.0 - z.axis);
        } else {
            rise = of(z.stack_top_wide, z.stack_top);
            fall = of(z.stack_bottom_wide, z.stack_bottom);
            let gap = fall - bottom.up + rise - top.down;
            let more = (of(z.stack_gap_wide, z.stack_gap) - gap).max(0.0) / 2.0;
            (rise, fall) = (rise + more, fall + more);
        }
        let w = top.w.max(bottom.w);
        let mut out = Drawn::empty();
        let places = [(w - top.w) / 2.0, (w - bottom.w) / 2.0];
        out.put(top, places[0], -rise);
        out.put(bottom, places[1], fall);
        if rule > 0.0 {
            out.children.push(self.bar(b, 0.0, -z.axis - rule / 2.0, w, rule));
        }
        out.w = w;
        out
    }

    fn root(&self, b: &'a BoxNode, all: &'a [Arc<BoxNode>], degree: bool, z: &Sizes, is_wide: bool) -> Drawn<'a> {
        let inside = if degree { &all[..1] } else { all };
        let base = self.line(b, inside, None, b.style.rtl, true);
        let rule = z.root_rule;
        let mut gap = if is_wide { z.root_gap_wide } else { z.root_gap };
        let high = base.up + base.down;
        let wanted = high + gap + rule;
        let sign = self.text.grown('√', &b.style, wanted, true).unwrap_or_else(|| self.text.shape("√", &b.style));
        let (top, bottom) = self.text.ink(&sign);
        let size = top + bottom;
        if size > wanted {
            gap = (gap + size - rule - high) / 2.0;
        }
        let over = base.up + gap + rule;
        let mut out = Drawn { up: over + z.root_extra, down: base.down.max(size - over), ..Drawn::default() };
        let mut x = 0.0;
        if degree {
            let small = self.part(&all[1], None);
            let (before, after) = (z.root_before.max(0.0), z.root_after.max(-small.w));
            // Its lower end is raised by a part of the height of the root.
            let y = size - over - z.raise * size - small.down;
            x = (before + small.w + after).max(0.0);
            out.put(small, before, y);
        }
        let w = sign.width;
        let mut c = self.text_at(b, sign, x, top, bottom);
        // The upper end of the sign is where the line is.
        c.y = -over;
        out.children.push(c);
        x += w;
        out.children.push(self.bar(b, x, -over, base.w, rule));
        out.children.extend(base.children.into_iter().map(|c| Child { x: c.x + x, ..c }));
        out.pending.extend(base.pending.into_iter().map(|p| Pending { x: p.x + x, ..p }));
        out.w = x + base.w;
        out
    }

    /// `after` and `before`: numbers of what is below and above.
    fn scripts(
        &self,
        all: &'a [Arc<BoxNode>],
        after: &[[Option<usize>; 2]],
        before: &[[Option<usize>; 2]],
        want: Option<Want>,
        z: &Sizes,
        is_cramped: bool,
    ) -> Drawn<'a> {
        let base = self.part(&all[0], want);
        let is_large = matches!(&all[0].kind, BoxKind::Math(m) if m.core.as_ref().is_some_and(|c| c.manner.large));
        // Large signs keep what is above away from their upper end, and let
        // what is below nearer to them.
        let lean = base.lean;
        let (mut fall, mut rise) = (0.0f32, 0.0f32);
        let part = |i: Option<usize>| i.and_then(|i| all.get(i)).map(|b| self.part(b, None));
        let pairs = |l: &[[Option<usize>; 2]]| l.iter().map(|p| p.map(part)).collect::<Vec<_>>();
        let (after, before) = (pairs(after), pairs(before));
        for [below, above] in after.iter().chain(&before) {
            if let Some(s) = below {
                fall = fall.max(z.sub_shift).max(base.down + z.sub_drop).max(s.up - z.sub_top);
            }
            if let Some(s) = above {
                let least = if is_cramped { z.sup_cramped } else { z.sup_shift };
                rise = rise.max(least).max(base.up - z.sup_drop).max(s.down + z.sup_bottom);
            }
            if let (Some(low), Some(high)) = (below, above) {
                let gap = (fall - low.up) + (rise - high.down);
                if gap < z.script_gap {
                    let more = z.script_gap - gap;
                    let up = (z.sup_most - (rise - high.down)).clamp(0.0, more);
                    (rise, fall) = (rise + up, fall + more - up);
                }
            }
        }
        let mut out = Drawn::empty();
        let mut x = 0.0;
        let wide = |d: &Option<Done>| d.as_ref().map_or(0.0, |d| d.w);
        for [below, above] in before {
            let w = wide(&below).max(wide(&above));
            x += z.after_script;
            for (d, y) in [(below, fall), (above, -rise)] {
                if let Some(d) = d {
                    let at = x + w - d.w;
                    out.put(d, at, y);
                }
            }
            x += w;
        }
        let w = base.w;
        out.put(base, x, 0.0);
        x += w;
        for (i, [below, above]) in after.into_iter().enumerate() {
            let (low, high) = match i {
                0 if is_large => (-lean, 0.0),
                _ => (0.0, 0.0),
            };
            let w = (wide(&below) + low).max(wide(&above) + high).max(0.0);
            for (d, dx, y) in [(below, low, fall), (above, high, -rise)] {
                if let Some(d) = d {
                    out.put(d, x + dx, y);
                }
            }
            x += w + z.after_script;
        }
        out.w = x;
        out
    }

    fn above_and_below(
        &self,
        all: &'a [Arc<BoxNode>],
        pair: [Option<usize>; 2],
        accents: [bool; 2],
        want: Option<Want>,
        z: &Sizes,
    ) -> Drawn<'a> {
        let core = |i: usize| if let BoxKind::Math(m) = &all[i].kind { m.core.as_deref() } else { None };
        let grows = |i: usize| core(i).is_some_and(|c| c.manner.stretchy && c.lies);
        // Braces and arrows become as wide as the widest of the others.
        let own: Vec<f32> = (0..all.len()).filter(|i| !grows(*i)).map(|i| self.part(&all[i], None).w).collect();
        let own = if own.is_empty() { all.iter().map(|b| self.part(b, None).w).collect() } else { own };
        let widest = own.into_iter().fold(0.0, f32::max);
        let part =
            |i: usize| self.part(&all[i], if grows(i) { Some(Want::Wide(widest)) } else { want.filter(|_| i == 0) });
        let base = part(0);
        let is_large = core(0).is_some_and(|c| c.manner.large);
        let is_long = grows(0);
        let lean = if is_large { base.lean / 2.0 } else { 0.0 };
        let [below, above] = pair.map(|i| i.map(part));
        let w = [Some(&base), below.as_ref(), above.as_ref()].into_iter().flatten().map(|d| d.w).fold(0.0, f32::max);
        let middle = w / 2.0;
        let mut out = Drawn { up: base.up, down: base.down, w, ..Drawn::default() };
        if let Some(d) = above {
            // From the top of the base to its baseline.
            let rise = if is_large {
                (z.upper_gap + d.down).max(z.upper_rise)
            } else if is_long {
                (z.stretch_above + d.down).max(z.stretch_top)
            } else if accents[1] {
                d.down + (z.accent - base.up).max(0.0)
            } else {
                d.down + z.over_gap
            };
            let extra = if is_large || is_long { 0.0 } else { z.over_extra };
            let y = -base.up - rise;
            out.up = d.up - y + extra;
            let x = middle - d.w / 2.0 + lean;
            out.add(d, x, y);
        }
        if let Some(d) = below {
            let fall = if is_large {
                (z.lower_gap + d.up).max(z.lower_drop)
            } else if is_long {
                (z.stretch_below + d.up).max(z.stretch_bottom)
            } else if accents[0] {
                d.up
            } else {
                d.up + z.under_gap
            };
            let extra = if is_large || is_long { 0.0 } else { z.under_extra };
            let y = base.down + fall;
            out.down = d.down + y + extra;
            let x = middle - d.w / 2.0 - lean;
            out.add(d, x, y);
        }
        let x = middle - base.w / 2.0;
        out.add(base, x, 0.0);
        out
    }
}
