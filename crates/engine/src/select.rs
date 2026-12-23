//! The text of a laid out page: selecting, copying and searching.

use crate::dom::NodeId;
use crate::layout::{Fragment, FragmentKind, Layout, Scrolls};
use crate::style::ComputedStyle;
use crate::text::{PageFonts, Shaped, TextBackend};
use std::sync::Arc;

/// One word on the screen.
pub struct Word {
    pub node: NodeId,
    pub x: f32,
    pub y: f32,
    pub h: f32,
    shaped: Arc<Shaped>,
    style: Arc<ComputedStyle>,
    /// What separates it from the word before.
    gap: &'static str,
}

impl Word {
    pub fn text(&self) -> &str {
        &self.shaped.text
    }

    fn is_rtl(&self) -> bool {
        self.shaped.text.chars().any(|c| crate::bidi::is_rtl(c) && !crate::bidi::is_control(c))
    }
}

/// A place between two characters: word number and byte offset in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Place {
    pub word: usize,
    pub offset: usize,
}

/// All visible words in document order, in coordinates of the visible area.
pub struct Text {
    pub words: Vec<Word>,
}

struct Walk<'a> {
    scrolls: &'a Scrolls,
    out: Vec<Word>,
    /// The block the last word belonged to.
    block: *const Fragment,
}

impl Walk<'_> {
    fn visit(&mut self, f: &Fragment, at: (f32, f32), port: (f32, f32), block: *const Fragment) {
        if f.style.hidden {
            // Descendants may be visible again.
        } else if let FragmentKind::Text { words, .. } = &f.kind {
            for (x, shaped) in words {
                let x = at.0 + x;
                let gap = match self.out.last() {
                    None => "",
                    Some(p) => {
                        let same_line = (p.y + p.h / 2.0 - (at.1 + f.h / 2.0)).abs() < (p.h.min(f.h) / 2.0).max(1.0);
                        // To the right of the last word, or to the left of it.
                        let apart = (x - p.x - p.shaped.width).abs().min((p.x - x - shaped.width).abs());
                        match (same_line, self.block == block) {
                            (true, true) if apart < p.style.font_size * 0.12 => "",
                            (true, true) => " ",
                            (true, false) => "\t",
                            (false, true) => " ",
                            (false, false) => "\n",
                        }
                    }
                };
                self.block = block;
                let style = f.style.clone();
                self.out.push(Word { node: f.node, x, y: at.1, h: f.h, shaped: shaped.clone(), style, gap });
            }
        }
        let port = if f.style.scroll && f.is_box() { (at.1, at.1 + f.h) } else { port };
        for c in &f.children {
            let is_text = matches!(c.frag.kind, FragmentKind::Text { .. });
            let block = if is_text { f as *const Fragment } else { &*c.frag as *const Fragment };
            self.visit(&c.frag, f.place(c, at, 1.0, port, self.scrolls), port, block);
        }
    }
}

/// Lower case without the accents of European languages, so that searching
/// for "arviz" finds "Árvíz".
fn fold(c: char, keep_accents: bool) -> char {
    let c = c.to_lowercase().next().unwrap_or(c);
    if keep_accents || c.is_ascii() {
        return c;
    }
    const TABLE: [(&str, char); 14] = [
        ("áàâäãåăą", 'a'),
        ("çćč", 'c'),
        ("ďđ", 'd'),
        ("éèêëęě", 'e'),
        ("íìîï", 'i'),
        ("łľ", 'l'),
        ("ñńň", 'n'),
        ("óòôöõőø", 'o'),
        ("řŕ", 'r'),
        ("śšşș", 's'),
        ("ťţț", 't'),
        ("úùûüűů", 'u'),
        ("ýÿ", 'y'),
        ("źżž", 'z'),
    ];
    TABLE.iter().find(|(s, _)| s.contains(c)).map_or(c, |(_, a)| *a)
}

impl Text {
    pub fn new(layout: &Layout, scroll: (f32, f32), scrolls: &Scrolls) -> Text {
        let mut w = Walk { scrolls, out: Vec::new(), block: std::ptr::null() };
        let port = (0.0, layout.viewport.height);
        w.visit(&layout.root, (-scroll.0, -scroll.1), port, std::ptr::null());
        for c in &layout.fixed {
            w.visit(&c.frag, (c.x, c.y), port, std::ptr::null());
        }
        Text { words: w.out }
    }

    /// Horizontal position of a place.
    fn x(&self, p: Place, fonts: &PageFonts) -> f32 {
        let w = &self.words[p.word];
        let text = &w.shaped.text;
        if w.is_rtl() {
            let before = text.get(..p.offset).unwrap_or(text);
            let before = if before.is_empty() { 0.0 } else { fonts.shape(before, &w.style).width };
            return w.x + w.shaped.width - before;
        }
        match p.offset {
            0 => w.x,
            o if o >= text.len() => w.x + w.shaped.width,
            o => w.x + fonts.shape(text.get(..o).unwrap_or_default(), &w.style).width,
        }
    }

    /// The place closest to a point.
    pub fn at(&self, x: f32, y: f32, fonts: &PageFonts) -> Option<Place> {
        let distance = |w: &Word| {
            let dy = (w.y - y).max(y - w.y - w.h).max(0.0);
            let dx = (w.x - x).max(x - w.x - w.shaped.width).max(0.0);
            // Being on the right line counts more than being close sideways.
            (dy * 1000.0 + dx, dx)
        };
        let (word, w) = self.words.iter().enumerate().min_by(|a, b| distance(a.1).0.total_cmp(&distance(b.1).0))?;
        let offsets = w.shaped.text.char_indices().map(|(i, _)| i).chain([w.shaped.text.len()]);
        let near = |o: &usize| (self.x(Place { word, offset: *o }, fonts) - x).abs();
        let offset = offsets.min_by(|a, b| near(a).total_cmp(&near(b)))?;
        Some(Place { word, offset })
    }

    pub fn all(&self) -> Option<(Place, Place)> {
        let word = self.words.len().checked_sub(1)?;
        Some((Place::default(), Place { word, offset: self.words[word].shaped.text.len() }))
    }

    /// The word around a place, without punctuation.
    pub fn word_around(&self, p: Place) -> (Place, Place) {
        let text = &self.words[p.word].shaped.text;
        let part = |c: char| c.is_alphanumeric() || c == '_';
        let start =
            text[..p.offset].char_indices().rev().take_while(|(_, c)| part(*c)).last().map_or(p.offset, |(i, _)| i);
        let end = text[p.offset..].char_indices().find(|(_, c)| !part(*c)).map_or(text.len(), |(i, _)| p.offset + i);
        (Place { offset: start, ..p }, Place { offset: end, ..p })
    }

    /// The paragraph around a place.
    pub fn block_around(&self, p: Place) -> (Place, Place) {
        let start = (0..=p.word).rev().find(|i| *i == 0 || self.words[*i].gap == "\n").unwrap_or(0);
        let next = (p.word + 1..self.words.len()).find(|i| self.words[*i].gap == "\n").unwrap_or(self.words.len());
        (Place { word: start, offset: 0 }, Place { word: next - 1, offset: self.words[next - 1].shaped.text.len() })
    }

    /// Rectangles `(x, y, w, h)` covering a range, one per word and gap.
    pub fn rects(&self, from: Place, to: Place, fonts: &PageFonts) -> Vec<[f32; 4]> {
        let mut out: Vec<[f32; 4]> = Vec::new();
        for (i, w) in self.words.iter().enumerate().take(to.word + 1).skip(from.word) {
            let start = if i == from.word { from.offset } else { 0 };
            let end = if i == to.word { to.offset } else { w.shaped.text.len() };
            let (a, b) =
                (self.x(Place { word: i, offset: start }, fonts), self.x(Place { word: i, offset: end }, fonts));
            let (a, b) = (a.min(b), a.max(b));
            // Spaces between the words of a line are part of the selection.
            let limit = w.style.font_size * 1.5;
            let near = |l: &[f32; 4]| (a - l[0] - l[2]).abs() < limit || (l[0] - b).abs() < limit;
            if let Some(last) = out.last_mut().filter(|l| i > from.word && w.gap != "\n" && l[1] == w.y && near(l)) {
                let right = b.max(last[0] + last[2]);
                last[0] = last[0].min(a);
                last[2] = right - last[0];
                last[3] = last[3].max(w.h);
            } else if b > a {
                out.push([a, w.y, b - a, w.h]);
            }
        }
        out
    }

    pub fn copy(&self, from: Place, to: Place) -> String {
        let mut out = String::new();
        for (i, w) in self.words.iter().enumerate().take(to.word + 1).skip(from.word) {
            if i > from.word {
                out.push_str(w.gap);
            }
            let a = if i == from.word { from.offset } else { 0 };
            let b = if i == to.word { to.offset } else { w.shaped.text.len() };
            out.push_str(w.shaped.text.get(a..b).unwrap_or_default());
        }
        out.replace('\u{A0}', " ")
    }

    /// Every occurrence of `query`. Accents only matter if the query has some.
    pub fn find(&self, query: &str) -> Vec<(Place, Place)> {
        let accents = !query.is_ascii();
        let fold = |c: char| if c.is_whitespace() { ' ' } else { fold(c, accents) };
        let needle: Vec<char> = query.trim().chars().map(fold).collect();
        if needle.is_empty() {
            return Vec::new();
        }
        let mut text: Vec<(char, Place)> = Vec::new();
        for (word, w) in self.words.iter().enumerate() {
            if !w.gap.is_empty() {
                text.push((' ', Place { word, offset: 0 }));
            }
            text.extend(w.shaped.text.char_indices().map(|(offset, c)| (fold(c), Place { word, offset })));
        }
        let mut out = Vec::new();
        let mut i = 0;
        while i + needle.len() <= text.len() {
            if text[i..].iter().zip(&needle).all(|(t, n)| t.0 == *n) {
                let last = text[i + needle.len() - 1].1;
                let size = self.words[last.word].shaped.text[last.offset..].chars().next().map_or(0, char::len_utf8);
                out.push((text[i].1, Place { offset: last.offset + size, ..last }));
                i += needle.len();
            } else {
                i += 1;
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::css::sheet::Viewport;
    use crate::layout::{Resources, layout};
    use crate::text::FontContext;
    use crate::{html, style};

    #[test]
    fn selecting_and_searching() {
        let doc = html::parse("<p>Árvíztűrő <b>tükör</b>fúrógép, és még egy árvíz.</p><p>Második&nbsp;sor</p>");
        let v = Viewport { width: 2000.0, height: 300.0 };
        let styles = style::compute(&doc, &[], v, &Default::default());
        let context = FontContext::new();
        let fonts = PageFonts { context: &context, set: None };
        let l = layout(&doc, &styles, &Resources::default(), v, &fonts);
        let t = Text::new(&l, (0.0, 0.0), &Scrolls::new());
        let (a, b) = t.all().expect("text");
        assert_eq!(t.copy(a, b), "Árvíztűrő tükörfúrógép, és még egy árvíz.\nMásodik sor");
        let found = |q: &str| t.find(q).iter().map(|(a, b)| t.copy(*a, *b)).collect::<Vec<_>>();
        assert_eq!(found("arviz"), ["Árvíz", "árvíz"]);
        assert_eq!(found("KÖRFÚ"), ["körfú"]);
        assert_eq!(found("még  egy").len() + found("még egy").len(), 1);
        assert_eq!(found("korfú"), Vec::<String>::new());
        assert!(found("  ").is_empty());
        // Clicking into the middle of a word and extending to all of it.
        let w = &t.words[1];
        let p = t.at(w.x + w.shaped.width / 2.0, w.y + 3.0, &fonts).expect("place");
        assert_eq!((p.word, p.offset > 0), (1, true));
        let (from, to) = t.word_around(p);
        assert_eq!(t.copy(from, to), "tükör");
        let (from, to) = t.block_around(b);
        assert_eq!(t.copy(from, to), "Második sor");
        let r = t.rects(a, Place { word: 1, offset: 1 }, &fonts);
        assert!(r.len() == 1 && r[0][0] == t.words[0].x && r[0][2] > t.words[0].shaped.width);
    }
}
