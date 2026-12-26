//! The text in a form field that is edited: where its cursor is, what is
//! selected, and which place a point means.

use super::{Child, Fragment, FragmentKind, Layout, Scrolls};
use crate::dom::NodeId;
use crate::style::ComputedStyle;
use crate::text::{Shaped, TextBackend};
use std::ops::Range;
use std::sync::Arc;

/// What a field shows, and two places in it.
pub struct Edited {
    pub shown: String,
    pub caret: usize,
    pub anchor: usize,
}

const DOT: &str = "•";

impl Edited {
    /// Secrets are only shown as dots.
    pub fn new(text: &str, caret: usize, anchor: usize, is_secret: bool) -> Edited {
        let valid = |at: usize| if text.is_char_boundary(at) { at } else { text.len() };
        let (caret, anchor) = (valid(caret), valid(anchor));
        if !is_secret {
            return Edited { shown: text.to_string(), caret, anchor };
        }
        let dots = |at: usize| text[..at].chars().count() * DOT.len();
        Edited { shown: DOT.repeat(text.chars().count()), caret: dots(caret), anchor: dots(anchor) }
    }

    /// What a place in the text that is shown is in the text itself.
    pub fn back(text: &str, shown: usize, is_secret: bool) -> usize {
        if !is_secret {
            return shown;
        }
        text.char_indices().nth(shown / DOT.len()).map_or(text.len(), |c| c.0)
    }
}

/// A word on the screen, and the bytes of the text that it is.
struct Word {
    range: Range<usize>,
    x: f32,
    y: f32,
    h: f32,
    shaped: Arc<Shaped>,
}

/// The lines of a field.
pub struct Lines<'a> {
    text: &'a str,
    words: Vec<Word>,
    /// Where the first line begins, and how high lines are.
    origin: (f32, f32),
    high: f32,
    space: f32,
    style: Arc<ComputedStyle>,
    fonts: &'a dyn TextBackend,
}

/// The box of an element, and where its corner is on the screen.
pub fn find<'a>(l: &'a Layout, node: NodeId, scroll: f32, scrolls: &Scrolls) -> Option<(&'a Fragment, (f32, f32))> {
    type Place = (f32, f32);
    fn look<'a>(
        f: &'a Fragment,
        at: Place,
        port: Place,
        node: NodeId,
        scrolls: &Scrolls,
    ) -> Option<(&'a Fragment, Place)> {
        if f.node == node && f.is_box() {
            return Some((f, at));
        }
        let port = if f.style.scroll && f.is_box() { (at.1, at.1 + f.h) } else { port };
        f.children.iter().find_map(|c| look(&c.frag, f.place(c, at, 1.0, port, scrolls), port, node, scrolls))
    }
    let port = (0.0, l.viewport.height);
    let fixed = || l.fixed.iter().find_map(|c| look(&c.frag, (c.x, c.y), port, node, scrolls));
    look(&l.root, (super::left_of(scrolls), -scroll), port, node, scrolls).or_else(fixed)
}

impl<'a> Lines<'a> {
    /// `children` lie relative to `at`; without any text the first line
    /// begins at `origin`.
    pub fn new(
        children: &[Child],
        at: (f32, f32),
        text: &'a str,
        origin: (f32, f32),
        style: &Arc<ComputedStyle>,
        fonts: &'a dyn TextBackend,
    ) -> Lines<'a> {
        fn walk(children: &[Child], at: (f32, f32), text: &str, out: &mut Vec<Word>) {
            for c in children {
                let (x, y) = (at.0 + c.x, at.1 + c.y);
                if let FragmentKind::Text { words, .. } = &c.frag.kind {
                    for (wx, shaped) in words {
                        let from = out.last().map_or(0, |w| w.range.end);
                        let rest = &text[from..];
                        let range = match rest.find(&*shaped.text) {
                            Some(i) => from + i..from + i + shaped.text.len(),
                            // Shown in another way, but as many characters.
                            None => {
                                let start = rest.find(|c: char| !c.is_whitespace()).unwrap_or(rest.len());
                                let count = shaped.text.chars().count();
                                let end = rest[start..].char_indices().nth(count).map_or(rest.len(), |c| start + c.0);
                                from + start..from + end
                            }
                        };
                        if !range.is_empty() {
                            out.push(Word { range, x: x + wx, y, h: c.frag.h, shaped: shaped.clone() });
                        }
                    }
                }
                walk(&c.frag.children, (x, y), text, out);
            }
        }
        let mut words = Vec::new();
        if !text.is_empty() {
            walk(children, at, text, &mut words);
        }
        let m = fonts.metrics(style);
        let steps = words.windows(2).map(|w| w[1].y - w[0].y).filter(|d| *d > 0.5);
        let high = steps.fold(f32::INFINITY, f32::min);
        let high = if high.is_finite() { high } else { words.first().map_or(m.ascent + m.descent, |w| w.h) };
        let origin = words.first().map_or(origin, |w| {
            let before = text[..w.range.start].matches('\n').count() as f32;
            (origin.0, w.y - before * high)
        });
        Lines { text, words, origin, high, space: fonts.shape(" ", style).width, style: style.clone(), fonts }
    }

    fn width(&self, text: &str) -> f32 {
        if text.is_empty() { 0.0 } else { self.fonts.shape(text, &self.style).width }
    }

    fn in_word(&self, w: &Word, offset: usize) -> f32 {
        if offset >= w.range.end { w.x + w.shaped.width } else { w.x + self.width(&self.text[w.range.start..offset]) }
    }

    /// Left, top and height of the cursor at a place.
    pub fn at(&self, offset: usize) -> (f32, f32, f32) {
        let i = self.words.partition_point(|w| w.range.start <= offset);
        let word = i.checked_sub(1).map(|i| &self.words[i]);
        let high = word.map_or(self.high, |w| w.h);
        if let Some(w) = word.filter(|w| offset <= w.range.end) {
            return (self.in_word(w, offset), w.y, high);
        }
        let start = word.map_or(0, |w| w.range.end);
        let gap = &self.text[start..offset];
        let Some(last) = gap.rfind('\n') else {
            let (x, y) = word.map_or(self.origin, |w| (w.x + w.shaped.width, w.y));
            return (x + gap.chars().count() as f32 * self.space, y, high);
        };
        let lines = gap.matches('\n').count();
        let x = self.origin.0 + gap[last + 1..].chars().count() as f32 * self.space;
        let next = self.words.get(i).filter(|n| self.text[start..n.range.start].matches('\n').count() == lines);
        let top = word.map_or(self.origin.1, |w| w.y);
        (x, next.map_or(top + lines as f32 * self.high, |n| n.y), high)
    }

    pub fn is_first(&self, y: f32) -> bool {
        y <= self.at(0).1 + 0.5
    }

    pub fn is_last(&self, y: f32) -> bool {
        y >= self.at(self.text.len()).1 - 0.5
    }

    /// The place that is nearest to a point.
    pub fn place(&self, x: f32, y: f32) -> usize {
        // Lines without a word can be meant as well.
        let empty = self.text.split('\n').scan(0, |at, l| {
            let start = *at;
            *at += l.len() + 1;
            Some((start, l))
        });
        let empty = empty.filter(|(_, l)| l.trim().is_empty()).map(|(start, _)| (self.at(start).1, start));
        let far = |top: f32| (top - y).max(y - top - self.high).max(0.0);
        let hole = empty.min_by(|a, b| far(a.0).total_cmp(&far(b.0)));
        let distance = |w: &Word| far(w.y) * 1000.0 + (w.x - x).max(x - w.x - w.shaped.width).max(0.0);
        let Some(w) = self.words.iter().min_by(|a, b| distance(a).total_cmp(&distance(b))) else {
            return hole.map_or(0, |h| h.1);
        };
        if let Some((_, start)) = hole.filter(|h| far(h.0) < far(w.y)) {
            return start;
        }
        let right = w.x + w.shaped.width;
        if x > right {
            // White space at the end of a line has no word.
            let next = self.words.iter().find(|n| n.range.start >= w.range.end && n.y > w.y + 0.5);
            let gap = &self.text[w.range.end..next.map_or(self.text.len(), |n| n.range.start)];
            // The space at which a line is broken belongs to the next one.
            let broken = usize::from(next.is_some() && !gap.contains('\n'));
            let rest = gap.chars().take_while(|c| *c == ' ').count().saturating_sub(broken);
            return w.range.end + (((x - right) / self.space.max(0.1)).round() as usize).min(rest);
        }
        let inside = &self.text[w.range.clone()];
        let offsets = inside.char_indices().map(|c| w.range.start + c.0).chain([w.range.end]);
        let off = |o: &usize| (self.in_word(w, *o) - x).abs();
        offsets.min_by(|a, b| off(a).total_cmp(&off(b))).unwrap_or(w.range.end)
    }

    /// Areas behind what is selected: left, top, width and height.
    pub fn areas(&self, range: &Range<usize>) -> Vec<[f32; 4]> {
        let mut out = Vec::new();
        for (i, w) in self.words.iter().enumerate() {
            let (a, b) = (range.start.max(w.range.start), range.end.min(w.range.end));
            if range.start >= w.range.end || range.end <= w.range.start {
                continue;
            }
            let (left, mut right) = (self.in_word(w, a), self.in_word(w, b));
            if range.end > w.range.end {
                // The white space up to the next word, or the end of the line.
                right = match self.words.get(i + 1).filter(|n| (n.y - w.y).abs() < 0.5) {
                    Some(n) if n.range.start <= range.end => n.x,
                    _ => right + self.space,
                };
            }
            out.push([left, w.y, right - left, w.h]);
        }
        out
    }
}
