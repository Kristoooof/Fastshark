//! Boxes in space: `perspective`, `transform-style: preserve-3d` and
//! `backface-visibility`.
//!
//! Painting only knows flat boxes, each on the one around it. So for every box
//! whose place in space also follows from those around it, the layout works out
//! how it lies on its parent as seen by the eye, and what lies in front.

use super::{Child, Fragment};
use crate::css::effects::{self, Matrix, Space, flatten, invert, multiply, multiply3, shift, shift3};
use crate::css::words::Word;
use crate::style::ComputedStyle;
use std::sync::Arc;

/// How a box lies on the one around it.
#[derive(Clone, Debug, PartialEq)]
pub struct Depth {
    /// Relative to its own corner.
    matrix: Matrix,
    /// The eye looks at its back, which is not to be seen.
    away: bool,
    /// Its place in the order, if it is not flat on the one around it.
    rank: Option<i32>,
}

/// Where the eye is, seen from the corner of a box.
pub fn eye(s: &ComputedStyle, w: f32, h: f32) -> (f32, f32) {
    let one = |t: &str, whole: f32| match t.strip_suffix('%') {
        Some(p) => p.parse::<f32>().unwrap_or(50.0) / 100.0 * whole,
        None => t.trim_end_matches("px").parse().unwrap_or(0.0),
    };
    let (x, y) = s.words.get(Word::PerspectiveOrigin).split_once(' ').unwrap_or(("50%", "50%"));
    (one(x, w), one(y, h))
}

fn perspective(s: &ComputedStyle, w: f32, h: f32) -> Option<Space> {
    if s.words.get(Word::Perspective) == "none" {
        return None;
    }
    let (x, y) = eye(s, w, h);
    let seen = effects::seen_from(s.words.px(Word::Perspective));
    Some(multiply3(&multiply3(&shift3(x, y, 0.0), &seen), &shift3(-x, -y, 0.0)))
}

fn is_one_sided(s: &ComputedStyle) -> bool {
    s.words.get(Word::Backface) == "hidden"
}

impl Fragment {
    /// Its place in the order of the painter.
    pub fn z(&self) -> i32 {
        self.depth.as_ref().and_then(|d| d.rank).unwrap_or_else(|| self.style.z())
    }

    /// How it is moved, relative to its own corner.
    pub fn matrix(&self) -> Option<Matrix> {
        match &self.depth {
            Some(d) => Some(d.matrix).filter(|m| *m != shift(0.0, 0.0)),
            None => self.style.matrix(self.w, self.h),
        }
    }

    /// Whether it cannot be seen because it shows its back.
    pub fn is_away(&self) -> bool {
        match &self.depth {
            Some(d) => d.away,
            None => {
                let s = &self.style;
                s.transform.is_some()
                    && self.is_box()
                    && is_one_sided(s)
                    && !s.is_deep()
                    && s.transform
                        .as_ref()
                        .and_then(|t| t.space(self.w, self.h))
                        .is_some_and(|m| effects::shows_back(&m))
            }
        }
    }
}

/// Puts the children of a box where they are seen, if it is one that keeps
/// them in space.
pub fn place(children: &mut [Child], s: &ComputedStyle, w: f32, h: f32) {
    let seen = perspective(s, w, h);
    let deep = s.is_deep();
    if seen.is_none() && !deep {
        return;
    }
    let own = s.transform.as_ref().filter(|_| deep).and_then(|t| t.space(w, h)).unwrap_or(effects::STILL);
    let whole = seen.map_or(own, |p| multiply3(&own, &p));
    spread(children, &whole, invert(flatten(&own)), deep);
}

/// `whole` leads from the box around to the page, and `back` from there to
/// the area of the box.
fn spread(children: &mut [Child], whole: &Space, back: Option<Matrix>, deep: bool) {
    let mut far = vec![0.0f32; children.len()];
    for (c, far) in children.iter_mut().zip(&mut far) {
        let f = c.frag.clone();
        let at = multiply3(whole, &shift3(c.x, c.y, 0.0));
        let from = back.map(|b| multiply(shift(-c.x, -c.y), b));
        if !f.is_box() {
            if !f.children.is_empty() {
                let mut kids = f.children.clone();
                spread(&mut kids, &at, from, deep);
                c.frag = Arc::new(f.with_children(kids));
            }
            continue;
        }
        let own = f.style.transform.as_ref().and_then(|t| t.space(f.w, f.h));
        let total = own.map_or(at, |m| multiply3(&at, &m));
        let keeps = f.style.is_deep();
        let away = !keeps && is_one_sided(&f.style) && effects::shows_back(&total);
        if own.is_none() && !keeps && !away && f.depth.is_none() {
            continue;
        }
        // Where the box around is only a line, nothing in it can be seen.
        let flat = flatten(&total);
        let matrix = from.map_or([0.0; 9], |b| multiply(b, flat));
        let matrix = if matrix.iter().all(|v| v.is_finite()) { matrix } else { [0.0; 9] };
        // Rounding must not make it dull.
        let near = |a: f32, b: f32| if (a - b).abs() < 1e-5 { b } else { a };
        let still = shift(0.0, 0.0);
        let matrix = effects::tidy(matrix);
        let matrix = std::array::from_fn(|i| near(matrix[i], still[i]));
        let mut new = if keeps {
            let mut kids = f.children.clone();
            let seen = perspective(&f.style, f.w, f.h).map_or(total, |p| multiply3(&total, &p));
            spread(&mut kids, &seen, invert(flat), true);
            f.with_children(kids)
        } else {
            Fragment::clone(&f)
        };
        new.depth = Some(Arc::new(Depth { matrix, away, rank: None }));
        c.frag = Arc::new(new);
        if deep {
            let (x, y) = (f.w / 2.0, f.h / 2.0);
            let of = |i: usize| total[i] * x + total[4 + i] * y + total[12 + i];
            *far = of(2) / of(3).max(1e-3);
        }
    }
    if !deep {
        return;
    }
    // What is nearer to the eye is painted later, with the box itself at 0.
    let mut order: Vec<usize> = (0..children.len()).collect();
    order.sort_by(|a, b| far[*a].total_cmp(&far[*b]));
    let is_near = |v: f32| v > 0.01;
    let behind = order.iter().filter(|i| far[**i] < -0.01).count() as i32;
    for (n, i) in order.iter().enumerate() {
        let rank = match far[*i] {
            v if v < -0.01 => n as i32 - behind,
            v if is_near(v) => n as i32 + 1,
            _ => 0,
        };
        let f = Arc::make_mut(&mut children[*i].frag);
        if let Some(d) = &mut f.depth {
            Arc::make_mut(d).rank = Some(rank);
        }
    }
}
