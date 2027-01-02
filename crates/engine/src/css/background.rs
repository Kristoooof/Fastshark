//! Background layers: images, gradients, size, position and repetition. Masks
//! use the same syntax and types.

use super::color::{self, Color};
use super::property::{Blend, Property};
use super::syntax::{Cv, split_commas, words};
use super::values::{Calc, Lp, UnitContext, length};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum Image {
    None,
    /// Absolute address, or relative to the document when it came from `var()`.
    Url(Arc<str>),
    Gradient(Arc<Gradient>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Shape {
    /// CSS angle in degrees; 180 points down.
    Angle(f32),
    /// Towards a corner, `(x, y)` in -1..=1; the angle depends on the box.
    Corner(f32, f32),
    Radial {
        circle: bool,
        extent: Extent,
        center: (Lp, Lp),
    },
    Conic {
        from: f32,
        center: (Lp, Lp),
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Extent {
    ClosestSide,
    FarthestSide,
    ClosestCorner,
    FarthestCorner,
    Size(Lp, Lp),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gradient {
    pub shape: Shape,
    pub repeating: bool,
    /// `None` colour means `currentcolor`, `None` position is spread evenly.
    pub stops: Vec<(Option<Color>, Option<Lp>)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Size<T = Lp> {
    Cover,
    Contain,
    /// `None` is `auto`.
    Length(Option<T>, Option<T>),
}

/// The part of a declaration that applies to [`Layers`].
#[derive(Clone, Debug, PartialEq)]
pub enum Part {
    Images(Vec<Image>),
    Sizes(Vec<Size<Calc>>),
    Positions(Vec<(Calc, Calc)>),
    PositionsX(Vec<Calc>),
    PositionsY(Vec<Calc>),
    Repeats(Vec<(bool, bool)>),
    /// How each is mixed with those below and with the colour.
    Blends(Vec<Blend>),
    Origins(Vec<Area>),
    Clips(Vec<Area>),
    Composites(Vec<Composite>),
    /// Whether each stays where it is while the page scrolls.
    Fixed(Vec<bool>),
}

/// A part of a box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Area {
    Border,
    Padding,
    Content,
}

/// What a mask does with those below it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Composite {
    Add,
    Subtract,
    Intersect,
    Exclude,
}

fn area(v: &Cv) -> Option<Area> {
    Some(match v.ident()?.to_ascii_lowercase().as_str() {
        "border-box" | "border" | "no-clip" | "fill-box" | "stroke-box" | "view-box" => Area::Border,
        "padding-box" | "padding" => Area::Padding,
        "content-box" | "content" => Area::Content,
        _ => return None,
    })
}

fn composite(v: &Cv) -> Option<Composite> {
    Some(match v.ident()?.to_ascii_lowercase().as_str() {
        "add" | "source-over" => Composite::Add,
        "subtract" | "source-out" => Composite::Subtract,
        "intersect" | "source-in" => Composite::Intersect,
        "exclude" | "xor" => Composite::Exclude,
        _ => return None,
    })
}

/// Computed background. Shorter lists repeat, as the specification asks.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Layers {
    pub images: Vec<Image>,
    sizes: Vec<Size>,
    positions: Vec<(Lp, Lp)>,
    repeats: Vec<(bool, bool)>,
    origins: Vec<Area>,
    clips: Vec<Area>,
    composites: Vec<Composite>,
    fixed: Vec<bool>,
    blends: Vec<Blend>,
    pub is_mask: bool,
}

impl Layers {
    /// Only the positions of the pictures may be different.
    pub fn is_shifted(&self, o: &Layers) -> bool {
        Layers { positions: o.positions.clone(), ..self.clone() } == *o
    }

    pub fn apply(&mut self, part: &Part, u: &UnitContext) {
        match part {
            Part::Images(v) => self.images = v.clone(),
            Part::Sizes(v) => {
                let c = |c: &Option<Calc>| c.as_ref().map(|c| c.compute(u));
                self.sizes = v
                    .iter()
                    .map(|s| match s {
                        Size::Cover => Size::Cover,
                        Size::Contain => Size::Contain,
                        Size::Length(a, b) => Size::Length(c(a), c(b)),
                    })
                    .collect();
            }
            Part::Positions(v) => self.positions = v.iter().map(|(a, b)| (a.compute(u), b.compute(u))).collect(),
            Part::PositionsX(v) => self.set_positions(v.len(), |i, p| p.0 = v[i % v.len()].compute(u)),
            Part::PositionsY(v) => self.set_positions(v.len(), |i, p| p.1 = v[i % v.len()].compute(u)),
            Part::Repeats(v) => self.repeats = v.clone(),
            Part::Blends(v) => self.blends = v.clone(),
            Part::Origins(v) => self.origins = v.clone(),
            Part::Clips(v) => self.clips = v.clone(),
            Part::Composites(v) => self.composites = v.clone(),
            Part::Fixed(v) => self.fixed = v.clone(),
        }
    }

    fn set_positions(&mut self, n: usize, set: impl Fn(usize, &mut (Lp, Lp))) {
        self.positions = (0..n.max(self.positions.len())).map(|i| self.position(i)).collect();
        self.positions.iter_mut().enumerate().for_each(|(i, p)| set(i, p));
    }

    pub fn has_image(&self) -> bool {
        self.images.iter().any(|i| *i != Image::None)
    }

    pub fn urls(&self) -> impl Iterator<Item = &Arc<str>> {
        self.images.iter().filter_map(|i| if let Image::Url(u) = i { Some(u) } else { None })
    }

    pub fn with_positions(&self, positions: Vec<(Lp, Lp)>) -> Layers {
        Layers { positions, ..self.clone() }
    }

    pub fn size(&self, i: usize) -> Size {
        pick(&self.sizes, i).unwrap_or(Size::Length(None, None))
    }
    pub fn position(&self, i: usize) -> (Lp, Lp) {
        pick(&self.positions, i).unwrap_or((Lp::ZERO, Lp::ZERO))
    }
    /// Whether anybody has said where the pictures are.
    pub fn is_placed(&self) -> bool {
        !self.positions.is_empty()
    }
    pub fn repeat(&self, i: usize) -> (bool, bool) {
        pick(&self.repeats, i).unwrap_or((true, true))
    }
    pub fn is_fixed(&self, i: usize) -> bool {
        pick(&self.fixed, i).unwrap_or(false)
    }
    pub fn origin(&self, i: usize) -> Area {
        pick(&self.origins, i).unwrap_or(if self.is_mask { Area::Border } else { Area::Padding })
    }
    pub fn clip(&self, i: usize) -> Area {
        pick(&self.clips, i).unwrap_or(Area::Border)
    }
    pub fn composite(&self, i: usize) -> Composite {
        pick(&self.composites, i).unwrap_or(Composite::Add)
    }
    pub fn blend(&self, i: usize) -> Blend {
        pick(&self.blends, i).unwrap_or(Blend::Normal)
    }
    pub fn is_blended(&self) -> bool {
        (0..self.images.len()).any(|i| self.images[i] != Image::None && self.blend(i) != Blend::Normal)
    }
    /// Whether several images only make sense together.
    pub fn is_composed(&self) -> bool {
        self.images.len() > 1 && (0..self.images.len()).any(|i| self.composite(i) != Composite::Add)
    }
}

fn pick<T: Clone>(v: &[T], i: usize) -> Option<T> {
    if v.is_empty() { None } else { Some(v[i % v.len()].clone()) }
}

/// Lengths inside gradients rarely use font units; those take the default size.
fn stop_length(v: &Cv) -> Option<Lp> {
    let u = UnitContext::new(16.0, 16.0, 0.0, 0.0);
    length(v).map(|c| c.compute(&u))
}

fn degrees(v: &Cv) -> Option<f32> {
    match v {
        Cv::Number(0.0) => Some(0.0),
        Cv::Dim(a, u) => match u.as_str() {
            "deg" => Some(*a),
            "turn" => Some(a * 360.0),
            "rad" => Some(a.to_degrees()),
            "grad" => Some(a * 0.9),
            _ => None,
        },
        _ => None,
    }
}

pub fn image(v: &Cv) -> Option<Image> {
    match v {
        Cv::Ident(k) if k.eq_ignore_ascii_case("none") => Some(Image::None),
        Cv::Url(u) if u.is_empty() => Some(Image::None),
        Cv::Url(u) => Some(Image::Url(u.as_str().into())),
        Cv::Func(n, args) if n == "image-set" || n == "-webkit-image-set" => {
            let first = split_commas(args).next()?;
            match first.first()? {
                Cv::Str(s) => Some(Image::Url(s.as_str().into())),
                c => image(c),
            }
        }
        Cv::Func(n, args) => gradient(n, args).map(|g| Image::Gradient(Arc::new(g))),
        _ => None,
    }
}

fn gradient(name: &str, args: &[Cv]) -> Option<Gradient> {
    let name = name.strip_prefix("-webkit-").unwrap_or(name);
    let (repeating, kind) = match name.strip_prefix("repeating-") {
        Some(k) => (true, k),
        None => (false, name),
    };
    let mut parts = split_commas(args).peekable();
    let first: Vec<&Cv> = words(parts.peek()?).into_iter().take_while(|c| !c.is("in")).collect();
    // `in oklch` and friends only change the interpolation slightly.
    let interpolation = words(parts.peek()?).iter().any(|c| c.is("in"));
    let has = |k: &str| first.iter().any(|c| c.is(k));
    let at = first.iter().position(|c| c.is("at"));
    let half = || (Lp::Linear { px: 0.0, pct: 50.0 }, Lp::Linear { px: 0.0, pct: 50.0 });
    let center = || match at {
        Some(i) => {
            let u = UnitContext::new(16.0, 16.0, 0.0, 0.0);
            position(&first[i + 1..]).map(|(a, b)| (a.compute(&u), b.compute(&u)))
        }
        None => Some(half()),
    };
    let mut header = interpolation || at.is_some();
    let shape = match kind {
        "linear-gradient" => {
            if let Some(a) = first.first().and_then(|c| degrees(c)) {
                header = true;
                Shape::Angle(a)
            } else if has("to") {
                header = true;
                let x = f32::from(has("right")) - f32::from(has("left"));
                let y = f32::from(has("bottom")) - f32::from(has("top"));
                match (x, y) {
                    (0.0, y) => Shape::Angle(if y < 0.0 { 0.0 } else { 180.0 }),
                    (x, 0.0) => Shape::Angle(if x < 0.0 { 270.0 } else { 90.0 }),
                    (x, y) => Shape::Corner(x, y),
                }
            } else {
                Shape::Angle(180.0)
            }
        }
        "radial-gradient" => {
            let head = &first[..at.unwrap_or(first.len())];
            let lengths: Vec<Lp> = head.iter().filter_map(|c| stop_length(c)).collect();
            let keyword = head.iter().find_map(|c| match c.ident()? {
                "closest-side" => Some(Extent::ClosestSide),
                "farthest-side" => Some(Extent::FarthestSide),
                "closest-corner" => Some(Extent::ClosestCorner),
                "farthest-corner" => Some(Extent::FarthestCorner),
                _ => None,
            });
            let is_stop = head.iter().any(|c| color::parse(c).is_some());
            header |= !is_stop;
            let circle = has("circle") || !is_stop && lengths.len() == 1;
            let extent = match (is_stop, lengths.as_slice()) {
                (false, [r]) => Extent::Size(r.clone(), r.clone()),
                (false, [a, b]) => Extent::Size(a.clone(), b.clone()),
                _ => keyword.unwrap_or(Extent::FarthestCorner),
            };
            Shape::Radial { circle, extent, center: center()? }
        }
        "conic-gradient" => {
            let from = first.iter().position(|c| c.is("from"));
            header |= from.is_some();
            let from = from.and_then(|i| degrees(first.get(i + 1)?)).unwrap_or(0.0);
            Shape::Conic { from, center: center()? }
        }
        _ => return None,
    };
    if header {
        parts.next();
    }
    let mut stops = Vec::new();
    for p in parts {
        let w = words(p);
        let Some(c) = w.iter().find_map(|c| color::parse(c)) else { continue }; // colour hints are ignored
        let conic = matches!(shape, Shape::Conic { .. });
        let mut positions = w
            .iter()
            .filter(|c| color::parse(c).is_none())
            .filter_map(|c| match degrees(c) {
                Some(d) if conic => Some(Lp::Linear { px: 0.0, pct: d / 3.6 }),
                _ => stop_length(c),
            })
            .peekable();
        if positions.peek().is_none() {
            stops.push((c, None));
        }
        stops.extend(positions.map(|p| (c, Some(p))));
    }
    if stops.len() == 1 {
        stops.push(stops[0].clone());
    }
    (!stops.is_empty()).then_some(Gradient { shape, repeating, stops })
}

/// `center`, `right 10px bottom`, `25% 75%`…
pub fn position(w: &[&Cv]) -> Option<(Calc, Calc)> {
    let pct = Calc::Pct;
    let (mut x, mut y): (Option<Calc>, Option<Calc>) = (None, None);
    let mut i = 0;
    while i < w.len() {
        let offset = w.get(i + 1).and_then(|c| length(c));
        // An offset belongs to the keyword only in the three and four value forms.
        let long = w.len() > 2;
        let from_end = |o: Calc| Calc::Sum(Box::new(vec![Calc::Pct(100.0), Calc::Mul(Box::new(o), -1.0)]));
        let mut used = false;
        let mut side = |end: bool| match &offset {
            Some(o) if long => {
                used = true;
                if end { from_end(o.clone()) } else { o.clone() }
            }
            _ => pct(if end { 100.0 } else { 0.0 }),
        };
        match w[i].ident() {
            Some("left") => x = Some(side(false)),
            Some("right") => x = Some(side(true)),
            Some("top") => y = Some(side(false)),
            Some("bottom") => y = Some(side(true)),
            Some("center") => {
                if x.is_none() && !w[i + 1..].iter().any(|c| c.is("left") || c.is("right")) {
                    x = Some(pct(50.0));
                } else {
                    y.get_or_insert(pct(50.0));
                }
            }
            Some(_) => return None,
            None => {
                let l = length(w[i])?;
                if x.is_none() { x = Some(l) } else { y = Some(l) }
            }
        }
        i += 1 + usize::from(used);
    }
    if x.is_none() && y.is_none() {
        return None;
    }
    Some((x.unwrap_or(pct(50.0)), y.unwrap_or(pct(50.0))))
}

/// The position in one direction, written as one in both.
fn one_way<'a>(w: &[&'a Cv], sides: [&str; 2]) -> Option<Vec<&'a Cv>> {
    static CENTER: std::sync::LazyLock<Cv> = std::sync::LazyLock::new(|| Cv::Ident("center".into()));
    let is_side = |c: &Cv| c.is("center") || sides.iter().any(|s| c.is(s));
    let across = sides[0] == "left";
    Some(match w {
        [a] if is_side(a) || length(a).is_some() => {
            if across {
                vec![a, &CENTER]
            } else {
                vec![&CENTER, a]
            }
        }
        [a, b] if is_side(a) && length(b).is_some() => vec![a, b, &CENTER],
        _ => return None,
    })
}

fn size(w: &[&Cv]) -> Option<Size<Calc>> {
    let one = |c: &Cv| if c.is("auto") { Some(None) } else { length(c).map(Some) };
    match w {
        [c] if c.is("cover") => Some(Size::Cover),
        [c] if c.is("contain") => Some(Size::Contain),
        [a] => Some(Size::Length(one(a)?, None)),
        [a, b] => Some(Size::Length(one(a)?, one(b)?)),
        _ => None,
    }
}

fn repeat(w: &[&Cv]) -> Option<(bool, bool)> {
    let one = |c: &Cv| match c.ident()? {
        "repeat" | "space" | "round" => Some(true),
        "no-repeat" => Some(false),
        _ => None,
    };
    match w {
        [c] if c.is("repeat-x") => Some((true, false)),
        [c] if c.is("repeat-y") => Some((false, true)),
        [a] => Some((one(a)?, one(a)?)),
        [a, b] => Some((one(a)?, one(b)?)),
        _ => None,
    }
}

/// `background-image`, `mask-size`… without the leading `background-`/`mask-`.
pub fn longhand(name: &str, v: &[Cv]) -> Option<Part> {
    let layers = || split_commas(v).map(words);
    Some(match name {
        // One unsupported layer must not take the others down.
        "image" => Part::Images(layers().map(|w| w.first().and_then(|c| image(c)).unwrap_or(Image::None)).collect()),
        "size" => Part::Sizes(layers().map(|w| size(&w)).collect::<Option<_>>()?),
        "position" => Part::Positions(layers().map(|w| position(&w)).collect::<Option<_>>()?),
        "position-x" => Part::PositionsX(
            layers().map(|w| Some(position(&one_way(&w, ["left", "right"])?)?.0)).collect::<Option<_>>()?,
        ),
        "position-y" => Part::PositionsY(
            layers().map(|w| Some(position(&one_way(&w, ["top", "bottom"])?)?.1)).collect::<Option<_>>()?,
        ),
        "blend-mode" => Part::Blends(layers().map(|w| Blend::parse(w.first()?.ident()?)).collect::<Option<_>>()?),
        "repeat" => Part::Repeats(layers().map(|w| repeat(&w)).collect::<Option<_>>()?),
        "origin" => Part::Origins(layers().map(|w| area(w.first()?)).collect::<Option<_>>()?),
        "clip" => Part::Clips(layers().map(|w| area(w.first()?)).collect::<Option<_>>()?),
        "attachment" => Part::Fixed(layers().map(|w| Some(w.first()?.is("fixed"))).collect::<Option<_>>()?),
        "composite" => Part::Composites(layers().map(|w| composite(w.first()?)).collect::<Option<_>>()?),
        _ => return None,
    })
}

/// The `background` or `mask` shorthand; resets everything it does not mention.
pub fn shorthand(v: &[Cv], mask: bool, out: &mut Vec<Property>) -> Option<()> {
    let mut color = Some(Color::TRANSPARENT);
    let (mut images, mut sizes, mut positions, mut repeats) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut origins, mut clips, mut composites, mut fixed) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for layer in split_commas(v) {
        let (mut areas, mut how) = (Vec::new(), Composite::Add);
        let mut img = Image::None;
        let mut pos: Vec<&Cv> = Vec::new();
        let mut siz: Vec<&Cv> = Vec::new();
        let mut rep: Vec<&Cv> = Vec::new();
        let mut after_slash = false;
        for c in words(layer) {
            let keyword = c.ident().unwrap_or_default();
            if *c == Cv::Slash {
                after_slash = true;
            } else if let Some(i) = image(c) {
                img = i;
            } else if repeat(&[c]).is_some() {
                rep.push(c);
            } else if let Some(a) = area(c) {
                areas.push(a);
            } else if let Some(c) = composite(c).filter(|_| mask) {
                how = c;
            } else if after_slash && (length(c).is_some() || matches!(keyword, "auto" | "cover" | "contain")) {
                siz.push(c);
            } else if length(c).is_some() || matches!(keyword, "left" | "right" | "top" | "bottom" | "center") {
                pos.push(c);
            } else if let Some(c) = color::parse(c) {
                color = c;
            }
        }
        origins.push(areas.first().copied().unwrap_or(if mask { Area::Border } else { Area::Padding }));
        clips.push(areas.last().copied().unwrap_or(Area::Border));
        composites.push(how);
        fixed.push(words(layer).iter().any(|c| c.is("fixed")));
        images.push(img);
        sizes.push(if siz.is_empty() { Size::Length(None, None) } else { size(&siz)? });
        positions.push(if pos.is_empty() { (Calc::Pct(0.0), Calc::Pct(0.0)) } else { position(&pos)? });
        repeats.push(if rep.is_empty() { (true, true) } else { repeat(&rep)? });
    }
    if !mask {
        out.extend([Property::Background(color), Property::ClipText(false)]);
    }
    let parts = [Part::Images(images), Part::Sizes(sizes), Part::Positions(positions), Part::Repeats(repeats)];
    for p in parts.into_iter().chain([
        Part::Origins(origins),
        Part::Clips(clips),
        Part::Composites(composites),
        Part::Fixed(fixed),
        Part::Blends(Vec::new()),
    ]) {
        out.push(Property::Layers { mask, part: p });
    }
    Some(())
}
