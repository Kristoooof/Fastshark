//! The text of a laid out page: selecting, copying and searching.

use crate::css::effects;
use crate::css::property::{Display, WhiteSpace};
use crate::css::selector::Pseudo;
use crate::dom::{Document, NodeId};
use crate::layout::{Fragment, FragmentKind, Layout, Scrolls};
use crate::style::ComputedStyle;
use crate::text::{PageFonts, Shaped, TextBackend};
use std::collections::HashMap;
use std::sync::Arc;

/// One word on the screen.
#[derive(Clone)]
pub struct Word {
    pub node: NodeId,
    pub x: f32,
    pub y: f32,
    pub h: f32,
    shaped: Arc<Shaped>,
    style: Arc<ComputedStyle>,
    /// What separates it from the word before.
    gap: &'static str,
    /// The box it is in, and its number there.
    home: (usize, usize),
}

/// A part of the document that a script marks, for `::highlight(…)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Marked {
    pub how: Pseudo,
    pub from: Spot,
    pub to: Spot,
}

/// A part of a word with another look.
#[derive(Clone, Debug, PartialEq)]
pub struct Light {
    pub from: usize,
    pub to: usize,
    /// How far it goes on behind the word, up to the next one; to the left if
    /// it is below 0.
    pub more: f32,
    pub look: Arc<ComputedStyle>,
}

/// These from the lowest to the topmost: by the address of the box and the
/// number of the word in it.
pub type Lit = HashMap<(usize, usize), Vec<Light>>;

impl Word {
    pub fn text(&self) -> &str {
        &self.shaped.text
    }

    pub fn is_selectable(&self) -> bool {
        !self.style.unselectable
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

/// A place in the document, as scripts name it: UTF-16 units in a text, or the
/// number of a child of an element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spot {
    pub node: NodeId,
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
    block: Option<&'a Fragment>,
}

fn same(a: Option<&Fragment>, b: Option<&Fragment>) -> bool {
    a.map(std::ptr::from_ref) == b.map(std::ptr::from_ref)
}

/// A block with room below it, after which an empty line follows.
fn is_paragraph(f: &Fragment) -> bool {
    f.style.margin[2].resolve(None).is_some_and(|m| m * 2.0 >= f.style.font_size)
}

impl<'a> Walk<'a> {
    fn visit(
        &mut self,
        f: &'a Fragment,
        at: (f32, f32),
        port: (f32, f32),
        block: Option<&'a Fragment>,
        m: effects::Matrix,
    ) {
        let m = match f.matrix().filter(|_| f.is_box()) {
            Some(own) => {
                let (to, back) = (effects::shift(at.0, at.1), effects::shift(-at.0, -at.1));
                effects::multiply(m, effects::multiply(to, effects::multiply(own, back)))
            }
            None => m,
        };
        if f.style.hidden {
            // Descendants may be visible again.
        } else if let FragmentKind::Text { words, .. } = &f.kind {
            for (i, (x, shaped)) in words.iter().enumerate() {
                // Where it is seen. Turned letters are only found by their corner.
                let (x, y) = effects::map(m, at.0 + x, at.1);
                let home = (std::ptr::from_ref(f) as usize, i);
                let gap = match self.out.last() {
                    None => "",
                    Some(p) => {
                        let same_line = (p.y + p.h / 2.0 - (y + f.h / 2.0)).abs() < (p.h.min(f.h) / 2.0).max(1.0);
                        // To the right of the last word, or to the left of it.
                        let apart = (x - p.x - p.shaped.width).abs().min((p.x - x - shaped.width).abs());
                        match (same_line, same(self.block, block)) {
                            (true, true) if apart < p.style.font_size * 0.12 => "",
                            (true, true) => " ",
                            (true, false) => "\t",
                            (false, true) => " ",
                            (false, false) if self.block.is_some_and(is_paragraph) => "\n\n",
                            (false, false) => "\n",
                        }
                    }
                };
                self.block = block;
                let style = f.style.clone();
                self.out.push(Word { node: f.node, x, y, h: f.h, shaped: shaped.clone(), style, gap, home });
            }
        }
        let port = if f.style.moves && f.is_box() { (at.1, at.1 + f.h) } else { port };
        for c in &f.children {
            let is_text = matches!(c.frag.kind, FragmentKind::Text { .. });
            let block = if is_text { f } else { &*c.frag };
            self.visit(&c.frag, f.place(c, at, 1.0, port, self.scrolls), port, Some(block), m);
        }
    }
}

/// Characters that are not white space.
fn solid(s: &str) -> usize {
    s.chars().filter(|c| !c.is_whitespace()).count()
}

/// The next node behind this one and all in it.
fn after(doc: &Document, n: NodeId) -> Option<NodeId> {
    doc.upwards(n).find_map(|n| doc.next(n))
}

fn deepest(doc: &Document, n: NodeId) -> NodeId {
    std::iter::successors(Some(n), |n| doc.last_child(*n)).last().unwrap_or(n)
}

/// The node before this one, in the order of the document.
fn before(doc: &Document, n: NodeId) -> Option<NodeId> {
    doc.prev(n).map(|p| deepest(doc, p)).or_else(|| doc.parent(n))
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

/// The part of a box that is in the visible area.
fn seen(b: [f32; 4], view: (f32, f32)) -> f32 {
    ((b[2].min(view.0) - b[0].max(0.0)).max(0.0) * (b[3].min(view.1) - b[1].max(0.0)).max(0.0)).round()
}

/// The largest picture or block of text in the visible area, with how much of
/// it is there and whether it is a picture.
pub fn largest(layout: &Layout, scroll: (f32, f32), scrolls: &Scrolls) -> Option<(NodeId, f32, bool)> {
    type Blocks = Vec<(NodeId, [f32; 4])>;
    struct Look<'a> {
        scrolls: &'a Scrolls,
        view: (f32, f32),
        best: Option<(NodeId, f32, bool)>,
        blocks: Blocks,
    }
    impl Look<'_> {
        fn better(&mut self, node: NodeId, area: f32, is_picture: bool) {
            // What fills everything is only a background.
            if area > self.best.map_or(0.0, |b| b.1) && area < self.view.0 * self.view.1 {
                self.best = Some((node, area, is_picture));
            }
        }

        fn visit(&mut self, f: &Fragment, at: (f32, f32), port: (f32, f32)) {
            if f.is_box() && f.style.opacity == 0.0 {
                return;
            }
            let is_block = f.is_box() && f.style.display != Display::Inline;
            if is_block {
                self.blocks.push((f.node, [f32::MAX, f32::MAX, f32::MIN, f32::MIN]));
            }
            match &f.kind {
                FragmentKind::Image(i, [x, y, w, h]) if !f.style.hidden => {
                    let (x, y) = (at.0 + x, at.1 + y);
                    // A small picture does not count more when it is stretched.
                    let own = (i.width as f32 * i.height as f32 / (w * h).max(1.0)).min(1.0);
                    self.better(f.node, (seen([x, y, x + w, y + h], self.view) * own).round(), true);
                }
                FragmentKind::Text { words, .. } if !f.style.hidden && !words.is_empty() => {
                    if let Some((_, b)) = self.blocks.last_mut() {
                        *b = [b[0].min(at.0), b[1].min(at.1), b[2].max(at.0 + f.w), b[3].max(at.1 + f.h)];
                    }
                }
                _ => {}
            }
            let port = if f.style.moves && f.is_box() { (at.1, at.1 + f.h) } else { port };
            for c in &f.children {
                self.visit(&c.frag, f.place(c, at, 1.0, port, self.scrolls), port);
            }
            if is_block && let Some((n, b)) = self.blocks.pop() {
                self.better(n, seen(b, self.view), false);
            }
        }
    }
    let view = (layout.viewport.width, layout.viewport.height);
    let mut l = Look { scrolls, view, best: None, blocks: Vec::new() };
    l.visit(&layout.root, (-scroll.0, -scroll.1), (0.0, view.1));
    for c in &layout.fixed {
        l.visit(&c.frag, (c.x, c.y), (0.0, view.1));
    }
    l.best
}

impl Text {
    pub fn new(layout: &Layout, scroll: (f32, f32), scrolls: &Scrolls) -> Text {
        let mut w = Walk { scrolls, out: Vec::new(), block: None };
        let port = (0.0, layout.viewport.height);
        w.visit(&layout.root, (-scroll.0, -scroll.1), port, None, effects::shift(0.0, 0.0));
        for c in &layout.fixed {
            w.visit(&c.frag, (c.x, c.y), port, None, effects::shift(0.0, 0.0));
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

    /// The same, but only among the words that belong to certain nodes.
    pub fn at_in(&self, x: f32, y: f32, fonts: &PageFonts, belongs: impl Fn(NodeId) -> bool) -> Option<Place> {
        let own: Vec<usize> = (0..self.words.len()).filter(|i| belongs(self.words[*i].node)).collect();
        let few = Text { words: own.iter().map(|i| self.words[*i].clone()).collect() };
        few.at(x, y, fonts).map(|p| Place { word: own[p.word], ..p })
    }

    pub fn all(&self) -> Option<(Place, Place)> {
        let word = self.words.len().checked_sub(1)?;
        Some((Place::default(), Place { word, offset: self.words[word].shaped.text.len() }))
    }

    /// The parts of words that are marked. `styles` says how elements look there.
    pub fn lit(
        &self,
        doc: &Document,
        marked: &[Marked],
        styles: impl FnOnce(&[(NodeId, Pseudo)]) -> crate::fast::HashMap<(NodeId, Pseudo), Arc<ComputedStyle>>,
    ) -> Lit {
        let mut parts = Vec::new();
        for m in marked {
            let (Some(a), Some(b)) = (self.place(m.from, doc, false), self.place(m.to, doc, true)) else { continue };
            for word in a.word..=b.word.min(self.words.len() - 1) {
                let w = &self.words[word];
                let from = if word == a.word { a.offset } else { 0 };
                let to = if word == b.word { b.offset } else { w.text().len() };
                let Some(of) = doc.parent(w.node).filter(|_| from < to) else { continue };
                let next =
                    self.words.get(word + 1).filter(|n| word < b.word && n.gap == " " && (n.y - w.y).abs() < w.h / 2.0);
                let more = next.map_or(0.0, |n| {
                    let (right, left) = (n.x - w.x - w.shaped.width, n.x + n.shaped.width - w.x);
                    if right >= 0.0 { right } else { left.min(0.0) }
                });
                parts.push((w.home, (from, to, more), (of, m.how)));
            }
        }
        let wanted: Vec<_> = parts.iter().map(|p| p.2).collect();
        let styles = styles(&wanted);
        let mut out = Lit::new();
        for (home, (from, to, more), key) in parts {
            if let Some(s) = styles.get(&key) {
                out.entry(home).or_default().push(Light { from, to, more, look: s.clone() });
            }
        }
        out
    }

    /// The words of a text of the document.
    fn of(&self, node: NodeId) -> impl DoubleEndedIterator<Item = (usize, &Word)> {
        self.words.iter().enumerate().filter(move |(_, w)| w.node == node)
    }

    /// Follows the characters of a text on the screen: for each, how many
    /// UTF-16 units come before it, and the place behind it; spaces have none.
    fn trace(&self, node: NodeId, raw: &str) -> Vec<(usize, char, Option<Place>)> {
        let mut words = self.of(node).peekable();
        let (mut at, mut units) = (None::<(usize, &str, usize)>, 0);
        let mut out = Vec::with_capacity(raw.len());
        for c in raw.chars() {
            let mut place = None;
            if !matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0C') {
                if at.is_none_or(|(_, text, o)| o >= text.len())
                    && let Some((i, w)) = words.next()
                {
                    at = Some((i, w.text(), 0));
                }
                if let Some((word, text, o)) = &mut at
                    && let Some(n) = text.get(*o..).and_then(|t| t.chars().next())
                    // These may be left out.
                    && (c != '\u{200B}' || n == c)
                {
                    *o += n.len_utf8();
                    place = Some(Place { word: *word, offset: *o });
                }
            }
            out.push((units, c, place));
            units += c.len_utf16();
        }
        out
    }

    /// Where the cursor is between two characters of a text: a rectangle
    /// without a width, and how many lines further down, if there is nothing
    /// that shows it.
    pub fn caret_in(&self, node: NodeId, raw: &str, offset: usize, fonts: &PageFonts) -> Option<([f32; 4], usize)> {
        let all = self.trace(node, raw);
        let split = all.iter().position(|t| t.0 >= offset).unwrap_or(all.len());
        let (before, rest) = all.split_at(split);
        let last = before.iter().rposition(|t| t.2.is_some());
        let gap = &before[last.map_or(0, |i| i + 1)..];
        // Right before a character it is where that one begins.
        let next = rest.first().and_then(|t| t.2).filter(|p| {
            !gap.is_empty() || last.is_none() || {
                let own = self.words[p.word].text();
                own.chars().next().is_some_and(|c| c.len_utf8() == p.offset)
                    && last
                        .and_then(|i| before[i].2)
                        .is_some_and(|l| (self.words[l.word].y - self.words[p.word].y).abs() > 1.0)
            }
        });
        if let Some(p) = next {
            return Some((self.caret(Place { offset: 0, ..p }, fonts), 0));
        }
        let coming = rest.iter().find_map(|t| t.2).map(|p| Place { offset: 0, ..p });
        let p = last.and_then(|i| before[i].2).or(coming)?;
        let w = &self.words[p.word];
        let mut c = self.caret(p, fonts);
        let keeps = matches!(w.style.white_space, WhiteSpace::Pre | WhiteSpace::PreWrap);
        if last.is_none() && !keeps {
            return Some((c, 0));
        }
        let lines = if keeps { gap.iter().filter(|t| t.1 == '\n').count() } else { 0 };
        let spaces = gap.iter().rev().take_while(|t| t.1 != '\n').count();
        let one = fonts.shape(" ", &w.style).width;
        if last.is_none() {
            // Before the first word, which has them before it.
            let all = rest.iter().take_while(|t| t.2.is_none()).count();
            c[0] -= all as f32 * one;
        } else if keeps {
            c[0] += if lines > 0 { 0.0 } else { spaces as f32 * one };
        } else if let Some(n) = coming.map(|n| &self.words[n.word]).filter(|n| spaces > 0 && (n.y - w.y).abs() < 1.0) {
            c[0] = c[0].max(n.x.min(c[0] + one));
        }
        Some((c, lines))
    }

    /// What a place is in the document. White space there does not all have
    /// a place on the screen, so the other characters are counted.
    pub fn spot(&self, p: Place, doc: &Document) -> Spot {
        let w = &self.words[p.word.min(self.words.len() - 1)];
        let Some(raw) = doc.text(w.node) else {
            // Something that a stylesheet has put there.
            let parent = doc.parent(w.node).unwrap_or(Document::ROOT);
            let at = doc.children(parent).position(|c| c == w.node).unwrap_or(0);
            return Spot { node: parent, offset: at + usize::from(p.offset > 0) };
        };
        let all = self.trace(w.node, raw);
        let exact = if p.offset == 0 {
            let first = |q: Place| q.word == p.word;
            all.iter().find(|t| t.2.is_some_and(first)).map(|t| t.0)
        } else {
            all.iter().find(|t| t.2 == Some(p)).map(|t| t.0 + t.1.len_utf16())
        };
        if let Some(offset) = exact {
            return Spot { node: w.node, offset };
        }
        let before: usize = self.of(w.node).take_while(|(i, _)| *i < p.word).map(|(_, w)| solid(w.text())).sum();
        let inside = solid(w.text().get(..p.offset).unwrap_or_default());
        // The end of a word lies right behind it, its start right before it.
        let count = before + inside;
        let mut seen = 0;
        let mut at = 0;
        for c in raw.chars() {
            let is_solid = !c.is_whitespace();
            if seen == count && (is_solid || inside > 0) {
                break;
            }
            seen += usize::from(is_solid);
            at += c.len_utf16();
        }
        Spot { node: w.node, offset: at }
    }

    /// Where something in the document is on the screen. `end`: it is the end
    /// of something, so what follows does not belong to it.
    pub fn place(&self, s: Spot, doc: &Document, end: bool) -> Option<Place> {
        if let Some(raw) = doc.text(s.node)
            && let Some(p) = self.in_text(s.node, raw, s.offset, end)
        {
            return Some(p);
        }
        let (mut first, mut last) = (HashMap::new(), HashMap::new());
        for (i, w) in self.words.iter().enumerate() {
            first.entry(w.node).or_insert(i);
            last.insert(w.node, i);
        }
        let child = |n: usize| doc.children(s.node).nth(n);
        if end {
            // The last word before.
            let mut at = match s.offset.checked_sub(1).and_then(child) {
                Some(c) => Some(deepest(doc, c)),
                None => before(doc, s.node),
            };
            while let Some(n) = at {
                if let Some(i) = last.get(&n) {
                    return Some(Place { word: *i, offset: self.words[*i].text().len() });
                }
                at = before(doc, n);
            }
        } else {
            let mut at = child(s.offset).filter(|_| doc.text(s.node).is_none()).or_else(|| after(doc, s.node));
            while let Some(n) = at {
                if let Some(i) = first.get(&n) {
                    return Some(Place { word: *i, offset: 0 });
                }
                at = doc.first_child(n).or_else(|| after(doc, n));
            }
        }
        None
    }

    fn in_text(&self, node: NodeId, raw: &str, offset: usize, end: bool) -> Option<Place> {
        let (mut units, mut count, mut after_space) = (0, 0, true);
        for c in raw.chars() {
            if units >= offset {
                break;
            }
            units += c.len_utf16();
            after_space = c.is_whitespace();
            count += usize::from(!after_space);
        }
        let mut left = count;
        let mut found = None;
        for (word, w) in self.of(node) {
            let n = solid(w.text());
            // Between two words it is the end of one or the start of the next.
            if left < n || left == n && (end || !after_space) {
                let mut chars = w.text().char_indices();
                let mut seen = 0;
                let at = chars.find(|(_, c)| {
                    let here = seen == left && (!c.is_whitespace() || end || left > 0);
                    seen += usize::from(!c.is_whitespace());
                    here
                });
                return Some(Place { word, offset: at.map_or(w.text().len(), |a| a.0) });
            }
            left -= n;
            found = Some(Place { word, offset: w.text().len() });
        }
        found.filter(|_| end)
    }

    /// Where the cursor would be: a rectangle without a width.
    pub fn caret(&self, p: Place, fonts: &PageFonts) -> [f32; 4] {
        let w = &self.words[p.word];
        [self.x(p, fonts), w.y, 0.0, w.h]
    }

    /// One character, word, line and so on further.
    pub fn step(&self, p: Place, forwards: bool, unit: &str) -> Place {
        let end = |word: usize| Place { word, offset: self.words[word].text().len() };
        let start = |word: usize| Place { word, offset: 0 };
        let last = self.words.len() - 1;
        let same_line = |i: usize| (self.words[i].y - self.words[p.word].y).abs() < 1.0;
        match (unit, forwards) {
            ("word", true) if p == end(p.word) => end((p.word + 1).min(last)),
            ("word", true) => end(p.word),
            ("word", false) if p.offset == 0 => start(p.word.saturating_sub(1)),
            ("word", false) => start(p.word),
            ("lineboundary", true) => end((p.word..=last).take_while(|i| same_line(*i)).last().unwrap_or(p.word)),
            ("lineboundary", false) => start((0..=p.word).rev().take_while(|i| same_line(*i)).last().unwrap_or(p.word)),
            ("paragraph" | "paragraphboundary" | "sentence" | "sentenceboundary", true) => self.block_around(p).1,
            ("paragraph" | "paragraphboundary" | "sentence" | "sentenceboundary", false) => self.block_around(p).0,
            ("documentboundary", true) => end(last),
            ("documentboundary", false) => start(0),
            ("line", true) => match (p.word..=last).find(|i| !same_line(*i)) {
                Some(i) => start(i),
                None => end(last),
            },
            ("line", false) => (0..p.word).rev().find(|i| !same_line(*i)).map_or(start(0), start),
            (_, true) => match self.words[p.word].text()[p.offset..].chars().next() {
                Some(c) => Place { offset: p.offset + c.len_utf8(), ..p },
                None if p.word == last => p,
                None if self.words[p.word + 1].gap.is_empty() => self.step(start(p.word + 1), true, unit),
                None => start(p.word + 1),
            },
            (_, false) => match self.words[p.word].text()[..p.offset].chars().next_back() {
                Some(c) => Place { offset: p.offset - c.len_utf8(), ..p },
                None if p.word == 0 => p,
                None if self.words[p.word].gap.is_empty() => self.step(end(p.word - 1), false, unit),
                None => end(p.word - 1),
            },
        }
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
        let start = (0..=p.word).rev().find(|i| *i == 0 || self.words[*i].gap.starts_with('\n')).unwrap_or(0);
        let next =
            (p.word + 1..self.words.len()).find(|i| self.words[*i].gap.starts_with('\n')).unwrap_or(self.words.len());
        (Place { word: start, offset: 0 }, Place { word: next - 1, offset: self.words[next - 1].shaped.text.len() })
    }

    /// Rectangles `(x, y, w, h)` covering a range, one per word and gap.
    pub fn rects(&self, from: Place, to: Place, fonts: &PageFonts) -> Vec<[f32; 4]> {
        let mut out: Vec<[f32; 4]> = Vec::new();
        for (i, w) in self.words.iter().enumerate().take(to.word + 1).skip(from.word).filter(|(_, w)| w.is_selectable())
        {
            let start = if i == from.word { from.offset } else { 0 };
            let end = if i == to.word { to.offset } else { w.shaped.text.len() };
            let (a, b) =
                (self.x(Place { word: i, offset: start }, fonts), self.x(Place { word: i, offset: end }, fonts));
            let (a, b) = (a.min(b), a.max(b));
            // Spaces between the words of a line are part of the selection.
            let limit = w.style.font_size * 1.5;
            let near = |l: &[f32; 4]| (a - l[0] - l[2]).abs() < limit || (l[0] - b).abs() < limit;
            if let Some(last) =
                out.last_mut().filter(|l| i > from.word && !w.gap.starts_with('\n') && l[1] == w.y && near(l))
            {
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
        for (i, w) in self.words.iter().enumerate().take(to.word + 1).skip(from.word).filter(|(_, w)| w.is_selectable())
        {
            if i > from.word && !out.is_empty() {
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
        let t = Text::new(&l, (0.0, 0.0), &Scrolls::default());
        let (a, b) = t.all().expect("text");
        assert_eq!(t.copy(a, b), "Árvíztűrő tükörfúrógép, és még egy árvíz.\n\nMásodik sor");
        let found = |q: &str| t.find(q).iter().map(|(a, b)| t.copy(*a, *b)).collect::<Vec<_>>();
        assert_eq!(found("arviz"), ["Árvíz", "árvíz"]);
        assert_eq!(found("KÖRFÚ"), ["körfú"]);
        assert_eq!(found("még  egy").len() + found("még egy").len(), 1);
        assert_eq!(found("korfú"), Vec::<String>::new());
        assert!(found("  ").is_empty());
        // Places in the document: every one of them comes back.
        for (word, w) in t.words.iter().enumerate() {
            for (offset, end) in [(0, false), (w.text().len(), true)] {
                let s = t.spot(Place { word, offset }, &doc);
                assert_eq!(t.place(s, &doc, end), Some(Place { word, offset }), "{:?} {s:?}", w.text());
            }
        }
        let p2 = doc.descendants(Document::ROOT).filter(|n| doc.tag(*n) == Some("p")).nth(1).expect("p");
        let (from, to) = (Spot { node: p2, offset: 0 }, Spot { node: p2, offset: 1 });
        let (from, to) = (t.place(from, &doc, false).expect("start"), t.place(to, &doc, true).expect("end"));
        assert_eq!(t.copy(from, to), "Második sor");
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
