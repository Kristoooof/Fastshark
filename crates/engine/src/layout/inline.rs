//! Inline formatting: white space, line breaking, alignment and baselines.

use super::boxes::{BoxNode, Item};
use super::{Child, Ctx, Edges, Fragment, FragmentKind, Inner, Out, Pending, Space, relative_offset};
use crate::css::property::{
    Bidi, Clear, Display, Float, LineHeight, Position, TextAlign, TextTransform, VerticalAlign, WhiteSpace,
};
use crate::css::words::{Word as Rule, unquoted};
use crate::dom::NodeId;
use crate::style::ComputedStyle;
use crate::text::{Metrics, Shaped, Shaper, is_ideographic, is_mark};
use std::borrow::Cow;
use std::sync::Arc;

enum Kind<'a> {
    Word(Arc<Shaped>),
    /// Collapsible at line ends unless `preserved`.
    Space {
        shaped: Arc<Shaped>,
        preserved: bool,
    },
    Atomic(Option<Out<'a>>, &'a BoxNode),
    Open(NodeId),
    Close,
    Break(Clear),
    OutOfFlow(&'a BoxNode),
    Float(&'a BoxNode),
}

struct Token<'a> {
    kind: Kind<'a>,
    width: f32,
    node: NodeId,
    style: &'a Arc<ComputedStyle>,
    /// A line may end in front of this token.
    break_before: bool,
    /// Bidirectional embedding level: odd runs from right to left.
    level: u8,
}

fn wraps(s: &ComputedStyle) -> bool {
    !matches!(s.white_space, WhiteSpace::NoWrap | WhiteSpace::Pre)
}

/// Punctuation that must not start a line.
fn no_line_start(c: char) -> bool {
    matches!(c, '、' | '。' | '，' | '．' | '！' | '？' | '）' | '」' | '』' | '】' | '〉' | '》' | 'ー' | '：' | '；')
}

/// A place where a word may end with a hyphen. Otherwise nobody sees it.
const SOFT_HYPHEN: char = '\u{AD}';

/// Where words may end besides the usual places.
struct Breaks {
    every: bool,
    anywhere: bool,
    keeps: bool,
    soft: bool,
    /// The language says where.
    divides: bool,
}

impl Breaks {
    fn new(s: &ComputedStyle) -> Breaks {
        if s.words.is_plain() {
            return Breaks { every: false, anywhere: false, keeps: false, soft: true, divides: false };
        }
        let anywhere = s.words.get(Rule::LineBreak) == "anywhere";
        let (rule, hyphens) = (s.words.get(Rule::WordBreak), s.words.get(Rule::Hyphens));
        Breaks {
            every: rule == "break-all" || anywhere,
            anywhere,
            keeps: rule == "keep-all",
            soft: hyphens != "none",
            divides: hyphens == "auto",
        }
    }
}

/// Splits a word at its inner break opportunities.
fn segments<'t>(word: &'t str, s: &ComputedStyle, b: &Breaks) -> Vec<&'t str> {
    // Most words have no place inside where they could end.
    if !b.every && !b.divides && word.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return vec![word];
    }
    let Breaks { every, anywhere, keeps, soft, divides } = *b;
    let syllables = if divides { syllables(word, s) } else { Vec::new() };
    let mut out = Vec::new();
    let mut start = 0;
    let mut prev: Option<char> = None;
    for (i, c) in word.char_indices() {
        if let Some(p) = prev {
            let hyphen = matches!(p, '-' | '\u{2010}' | '–' | '—' | '?')
                && c.is_alphanumeric()
                && i > start + p.len_utf8()
                && !(p == '-' && c.is_ascii_digit());
            let cjk = !keeps
                && (is_ideographic(p) || is_ideographic(c))
                && !no_line_start(c)
                && !matches!(p, '（' | '「' | '『' | '【' | '〈' | '《');
            let inner = every && !is_mark(c) && (anywhere || p.is_alphanumeric() && c.is_alphanumeric());
            if hyphen
                || cjk
                || inner
                || soft && p == SOFT_HYPHEN
                || syllables.contains(&i)
                || p == '\u{200B}'
                || matches!(p, '\u{2000}'..='\u{2006}' | '\u{2008}'..='\u{200A}')
            {
                out.push(&word[start..i]);
                start = i;
            }
        }
        prev = Some(c);
    }
    out.push(&word[start..]);
    out
}

/// Where the parts of a word may be put apart if the page wants that.
fn syllables(word: &str, s: &ComputedStyle) -> Vec<usize> {
    if s.words.get(Rule::Hyphens) != "auto" || s.words.get(Rule::WordBreak) == "break-all" {
        return Vec::new();
    }
    let code = s.words.get(Rule::Language).as_bytes().try_into().ok();
    let Some(lang) = code.and_then(hypher::Lang::from_iso) else { return Vec::new() };
    let mut limits = s.words.get(Rule::HyphenLimits).split(' ').map(|v| v.parse::<usize>().ok());
    let mut limit = |usual: usize| limits.next().flatten().unwrap_or(usual);
    let (least, before, after) = (limit(5), limit(2), limit(2));
    let mut out = Vec::new();
    let mut from = 0;
    for part in word.split_inclusive(|c: char| !c.is_alphabetic()) {
        let own = part.trim_end_matches(|c: char| !c.is_alphabetic());
        if own.len() < 200 && own.chars().count() >= least.max(2) {
            let (a, b) = lang.bounds();
            let mut at = from;
            let all = hypher::hyphenate_bounded(own, lang, a.max(before), b.max(after));
            out.extend(all.map(|p| {
                at += p.len();
                at
            }));
            // The end is no place in the word.
            out.pop();
        }
        from += part.len();
    }
    out
}

/// The letter for a variable in a formula.
fn slanted(c: char) -> char {
    let from = |first: char, to: u32| char::from_u32(to + c as u32 - first as u32).unwrap_or(c);
    match c {
        'h' => 'ℎ',
        'A'..='Z' => from('A', 0x1D434),
        'a'..='z' => from('a', 0x1D44E),
        'Α'..='Ρ' | 'Σ'..='Ω' => from('Α', 0x1D6E2),
        'α'..='ω' => from('α', 0x1D6FC),
        'ϴ' => '\u{1D6F3}',
        '∇' => '\u{1D6FB}',
        '∂' => '\u{1D715}',
        'ϵ' => '\u{1D716}',
        'ϑ' => '\u{1D717}',
        'ϰ' => '\u{1D718}',
        'ϕ' => '\u{1D719}',
        'ϱ' => '\u{1D71A}',
        'ϖ' => '\u{1D71B}',
        'ı' => '\u{1D6A4}',
        'ȷ' => '\u{1D6A5}',
        c => c,
    }
}

pub(super) fn transform(text: &str, t: TextTransform) -> Cow<'_, str> {
    match t {
        TextTransform::None => text.into(),
        TextTransform::Upper => text.to_uppercase().into(),
        TextTransform::Lower => text.to_lowercase().into(),
        TextTransform::Math => {
            let mut all = text.chars();
            match (all.next(), all.next()) {
                (Some(c), None) => slanted(c).to_string().into(),
                _ => text.into(),
            }
        }
        TextTransform::Capitalize => {
            let mut start = true;
            let mut out = String::with_capacity(text.len());
            for c in text.chars() {
                if start && c.is_alphanumeric() {
                    out.extend(c.to_uppercase());
                } else {
                    out.push(c);
                }
                start = !c.is_alphanumeric() && c != '\'' && c != '’';
            }
            out.into()
        }
    }
}

/// Space above and below the baseline that an inline box claims in its line.
fn extent(s: &ComputedStyle, m: &Metrics) -> (f32, f32) {
    let content = m.ascent + m.descent;
    let line = match s.line_height {
        LineHeight::Normal => content + m.line_gap,
        LineHeight::Factor(f) => f * s.font_size,
        LineHeight::Px(p) => p,
    };
    let above = m.ascent + ((line - content) / 2.0).floor();
    let mut both = (above, line - above);
    if !s.words.is_plain() && s.words.get(Rule::EmphasisStyle) != "none" {
        // Room for the marks, which are half as large as the letters.
        let more = ((m.ascent + m.descent) / 2.0 - (line - content)).max(0.0).ceil();
        if s.words.get(Rule::EmphasisPlace).starts_with("under") { both.1 += more } else { both.0 += more }
    }
    both
}

/// Number of lines at a given width; a word that does not fit counts double.
fn break_count(tokens: &[Token], width: f32, indent: f32) -> usize {
    let (mut lines, mut start, mut last_break, mut x, mut i) = (1, 0, 0, indent, 0);
    while i < tokens.len() {
        let t = &tokens[i];
        if t.break_before && i > start {
            last_break = i;
        }
        if x + t.width > width + 0.02 && t.width > 0.0 && !matches!(t.kind, Kind::Space { .. }) {
            lines += 1;
            if last_break > start {
                (start, i, x) = (last_break, last_break, 0.0);
                continue;
            }
        }
        x += t.width;
        i += 1;
        if matches!(t.kind, Kind::Break(_)) && i < tokens.len() {
            lines += 1;
            (start, last_break, x) = (i, i, 0.0);
        }
    }
    lines
}

/// Levels of a paragraph that contains right-to-left text.
struct Levels {
    /// Of every byte of the text below.
    of: Vec<u8>,
    /// Where the text of each item starts.
    starts: Vec<usize>,
}

/// Invisible marks that stand for the element's direction.
fn isolation(s: &ComputedStyle) -> (&'static str, &'static str) {
    match (s.bidi, s.rtl) {
        (Bidi::Normal, _) => ("", ""),
        (Bidi::Isolate, false) => ("\u{2066}", "\u{2069}"),
        (Bidi::Isolate, true) => ("\u{2067}", "\u{2069}"),
        (Bidi::Override, false) => ("\u{202D}", "\u{202C}"),
        (Bidi::Override, true) => ("\u{202E}", "\u{202C}"),
    }
}

/// `None` in the usual case: everything runs from left to right.
fn levels(b: &BoxNode, items: &[Item]) -> Option<Levels> {
    let needed = b.style.rtl
        || items.iter().any(|i| match i {
            Item::Text { text, .. } => crate::bidi::has_rtl(text),
            Item::Open { style, .. } => style.rtl,
            _ => false,
        });
    if !needed {
        return None;
    }
    let mut all = String::new();
    let mut starts = Vec::with_capacity(items.len());
    if b.style.bidi == Bidi::Override {
        all.push_str(isolation(&b.style).0);
    }
    for i in items {
        starts.push(all.len());
        match i {
            Item::Text { text, style, .. } => {
                let newlines = matches!(style.white_space, WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::PreLine);
                let text = transform(text, style.text_transform);
                all.push_str(&if newlines { text } else { text.replace(['\n', '\r'], " ").into() });
            }
            Item::Open { style, .. } => all.push_str(isolation(style).0),
            Item::Close { style } => all.push_str(isolation(style).1),
            Item::Atomic(_) => all.push('\u{FFFC}'),
            Item::Break(_) => all.push('\n'),
            Item::OutOfFlow(_) | Item::Float(_) => {}
        }
    }
    let of = crate::bidi::levels(&all, b.style.rtl);
    Some(Levels { of, starts })
}

/// Parts of a word that run in one direction. Punctuation between
/// right-to-left letters is separate, because each mark moves on its own.
fn pieces<'t>(text: &'t str, levels: Option<&[u8]>) -> Vec<(&'t str, u8)> {
    let Some(levels) = levels else { return vec![(text, 0)] };
    let mut out: Vec<(&str, u8)> = Vec::new();
    let (mut start, mut last) = (0, None);
    for (i, c) in text.char_indices() {
        let level = levels.get(i).copied().unwrap_or(0);
        let kind = (level, level % 2 == 0 || crate::bidi::is_letter(c));
        if let Some((l, joined)) = last
            && ((l, joined) != kind || !joined)
        {
            out.push((&text[start..i], l));
            start = i;
        }
        last = Some(kind);
    }
    out.extend(last.map(|(l, _)| (&text[start..], l)));
    out
}

/// Elements around uniform text belong to it, those around mixed text to the
/// surrounding direction. Swaps the edges where the end is on the left.
fn edge_levels(tokens: &mut [Token], base: u8, width: f32) {
    let mut open: Vec<(usize, Option<u8>)> = Vec::new();
    for i in 0..tokens.len() {
        match tokens[i].kind {
            Kind::Open(_) => open.push((i, None)),
            Kind::Close => {
                let Some((start, level)) = open.pop() else { continue };
                let level = level.unwrap_or(base);
                (tokens[start].level, tokens[i].level) = (level, level);
                if level % 2 == 1 {
                    let e = Edges::new(tokens[i].style, width);
                    tokens[start].width = e.margin[1] + e.border[1] + e.padding[1];
                    tokens[i].width = e.margin[3] + e.left();
                }
                if let Some((_, outer)) = open.last_mut() {
                    *outer = Some(outer.map_or(level, |o| o.min(level)));
                }
            }
            Kind::Word(_) | Kind::Space { .. } | Kind::Atomic(..) => {
                let level = tokens[i].level;
                if let Some((_, outer)) = open.last_mut() {
                    *outer = Some(outer.map_or(level, |o| o.min(level)));
                }
            }
            _ => tokens[i].level = base,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WordKind {
    Word,
    /// Collapsible at line ends.
    Space,
    PreservedSpace,
    Break,
}

struct Word {
    /// Everything but breaks has it.
    shaped: Option<Arc<Shaped>>,
    width: f32,
    kind: WordKind,
    break_before: bool,
    level: u8,
}

/// A text as words, which stay the same however wide the lines are.
pub struct Words {
    fonts: u64,
    from: (bool, bool),
    to: (bool, bool),
    all: Vec<Word>,
}

fn split(shape: &mut Shaper, text: &str, style: &ComputedStyle, levels: Option<&[u8]>, base: u8, out: &mut Words) {
    let text = transform(text, style.text_transform);
    let is_plain = style.words.is_plain();
    let text = match if is_plain { "none" } else { style.words.get(Rule::Secret) } {
        "none" => text,
        kind => {
            let signs = [("disc", '•'), ("circle", '◦'), ("square", '■')];
            let sign = signs.iter().find(|k| k.0 == kind).map_or('•', |k| k.1);
            text.chars().map(|c| if c == '\n' { c } else { sign }).collect()
        }
    };
    let preserve = matches!(style.white_space, WhiteSpace::Pre | WhiteSpace::PreWrap);
    let newlines = preserve || style.white_space == WhiteSpace::PreLine;
    let wrap = wraps(style);
    let mut space = shape(" ");
    let spacing = if is_plain { 0.0 } else { style.words.px(Rule::WordSpacing) };
    if spacing != 0.0 {
        space = Arc::new(Shaped {
            text: space.text.clone(),
            glyphs: space.glyphs.clone(),
            width: space.width + spacing,
            ..*space
        });
    }
    // Tabs end at the next of these places, counted in spaces.
    let tab = style.words.get(Rule::TabSize);
    let tab = match tab.strip_suffix("px") {
        _ if is_plain => 8.0,
        Some(px) => (px.parse().unwrap_or(0.0) / space.width.max(0.1)).round(),
        None => tab.parse::<f32>().unwrap_or(8.0),
    }
    .clamp(0.0, 1000.0) as usize;
    let (mut after_space, mut opportunity) = out.from;
    let level_at = |i: usize| levels.map_or(0, |l| l.get(i).copied().unwrap_or(base));
    let is_space = |c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0C');
    // Fonts may tighten the space after a word, as in "1.2, 1.3".
    let mut kerned: Option<f32> = None;
    let breaks = Breaks::new(style);
    if !is_plain && crate::css::words::is_combined(&style.words) {
        let text = text.trim_matches(is_space);
        if !text.is_empty() {
            let shaped = Some(shape(text));
            let width = style.font_size;
            out.all.push(Word { kind: WordKind::Word, shaped, width, break_before: wrap, level: base });
            (out.to.0, out.to.1) = (false, wrap);
        }
        return;
    }
    let airy = !is_plain && style.words.get(Rule::Autospace) == "normal";
    let mut rest = &*text;
    while let Some(c) = rest.chars().next() {
        let at = text.len() - rest.len();
        if c == '\n' && newlines {
            out.all.push(Word { kind: WordKind::Break, shaped: None, width: 0.0, break_before: false, level: base });
            (after_space, opportunity) = (true, false);
            rest = &rest[1..];
        } else if is_space(c) {
            if preserve {
                let line = text[..at].rfind('\n').map_or(0, |i| i + 1);
                let column =
                    |t: &str| t.chars().fold(0, |x, c| if c == '\t' { x + tab - x % tab.max(1) } else { x + 1 });
                let n = if c == '\t' { tab - column(&text[line..at]) % tab.max(1) } else { 1 };
                for _ in 0..n {
                    out.all.push(Word {
                        kind: WordKind::PreservedSpace,
                        shaped: Some(space.clone()),
                        width: space.width,
                        break_before: false,
                        level: level_at(at),
                    });
                }
                rest = &rest[1..];
                after_space = false;
            } else {
                let end = rest.find(|c: char| !is_space(c) || c == '\n' && newlines).unwrap_or(rest.len());
                rest = &rest[end..];
                if !after_space {
                    let width = kerned.take().unwrap_or(space.width);
                    out.all.push(Word {
                        kind: WordKind::Space,
                        shaped: Some(space.clone()),
                        width,
                        break_before: false,
                        level: level_at(at),
                    });
                }
                after_space = true;
            }
            opportunity |= wrap;
        } else {
            let end = rest.find(is_space).unwrap_or(rest.len());
            let mut next = at;
            let mut before: Option<char> = None;
            for (i, whole) in segments(&rest[..end], style, &breaks).into_iter().enumerate() {
                let seg = whole.trim_matches('\u{200B}');
                let seg_at = next + (whole.len() - whole.trim_start_matches('\u{200B}').len());
                next += whole.len();
                let brk = opportunity || i > 0 && wrap;
                opportunity = false;
                if seg.is_empty() {
                    opportunity = wrap;
                    continue;
                }
                let parts = pieces(seg, levels.map(|l| &l[seg_at.min(l.len())..]));
                for (part, (seg, level)) in parts.into_iter().enumerate() {
                    let brk = brk && part == 0;
                    let shaped = shape_piece(shape, seg, level);
                    let width = shaped.width;
                    // A little room between letters of two kinds.
                    if let Some(b) = before.filter(|_| airy)
                        && let Some(f) = seg.chars().next()
                        && (is_ideograph(b) && f.is_alphanumeric() && !is_ideograph(f)
                            || is_ideograph(f) && b.is_alphanumeric() && !is_ideograph(b))
                        && let Some(w) = out.all.last_mut()
                    {
                        w.width += style.font_size / 8.0;
                    }
                    before = seg.chars().next_back();
                    out.all.push(Word { shaped: Some(shaped), width, kind: WordKind::Word, break_before: brk, level });
                }
            }
            if rest[..end].ends_with('\u{200B}') {
                opportunity = wrap;
            }
            after_space = false;
            if let Some(last) = rest[..end].chars().next_back().filter(|_| end < rest.len())
                && !last.is_alphanumeric()
            {
                let one = last.to_string();
                let pair = shape(&format!("{one} ")).width;
                kerned = Some(pair - shape(&one).width + spacing);
            } else {
                kerned = None;
            }
            rest = &rest[end..];
        }
    }
    out.to = (after_space, opportunity);
}

/// Single marks in right-to-left text show their mirror image.
fn shape_piece(shape: &mut Shaper, text: &str, level: u8) -> Arc<Shaped> {
    let mut chars = text.chars();
    if level % 2 == 1
        && let (Some(c), None) = (chars.next(), chars.next())
        && crate::bidi::mirror(c) != c
    {
        let s = shape(crate::bidi::mirror(c).encode_utf8(&mut [0; 4]));
        return Arc::new(Shaped { text: text.into(), glyphs: s.glyphs.clone(), ..*s });
    }
    shape(text)
}

impl<'a> Ctx<'a> {
    fn tokenize(
        &self,
        b: &'a BoxNode,
        items: &'a [Item],
        width: f32,
        height: Option<f32>,
        measure: bool,
    ) -> Vec<Token<'a>> {
        let mut out: Vec<Token<'a>> = Vec::new();
        // Whether a collapsible space would follow another one (or a line start).
        let mut after_space = true;
        let mut opportunity = false;
        // Whether the innermost open element allows breaks around inline blocks.
        let mut wrapping = vec![wraps(&b.style)];
        let levels = levels(b, items);
        let base = u8::from(b.style.rtl);
        for (index, item) in items.iter().enumerate() {
            // Levels of the bytes from the start of this item.
            let levels = levels.as_ref().map(|l| &l.of[l.starts[index].min(l.of.len())..]);
            let level_at = |i: usize| levels.map_or(0, |l| l.get(i).copied().unwrap_or(base));
            match item {
                Item::Text { text, node, style, words } => {
                    let from = (after_space, opportunity);
                    let fonts = self.text.fonts();
                    let new;
                    let words = match levels {
                        None => {
                            let w = words.get_or_init(|| self.words(text, style, fonts, from, None, base));
                            if w.fonts == fonts && w.from == from {
                                w
                            } else {
                                new = self.words(text, style, fonts, from, None, base);
                                &new
                            }
                        }
                        l => {
                            new = self.words(text, style, fonts, from, l, base);
                            &new
                        }
                    };
                    (after_space, opportunity) = words.to;
                    let may = style.break_word || style.words.get(Rule::WordBreak) == "break-word";
                    let breaks = may && wraps(style) && !measure;
                    let mut push = |kind, width, break_before, level| {
                        out.push(Token { kind, width, node: *node, style, break_before, level });
                    };
                    for w in &words.all {
                        let kind = match (&w.shaped, w.kind) {
                            (Some(s), WordKind::Word) if breaks && w.width > width => {
                                let mut buf = [0; 4];
                                for (n, c) in s.text.chars().enumerate() {
                                    let g = self.text.shape(c.encode_utf8(&mut buf), style);
                                    push(Kind::Word(g.clone()), g.width, w.break_before || n > 0, w.level);
                                }
                                continue;
                            }
                            (Some(s), WordKind::Word) => Kind::Word(s.clone()),
                            (Some(s), k) => Kind::Space { shaped: s.clone(), preserved: k == WordKind::PreservedSpace },
                            (None, _) => Kind::Break(Clear::None),
                        };
                        push(kind, w.width, w.break_before, w.level);
                    }
                }
                Item::Open { node, style } => {
                    let e = Edges::new(style, width);
                    let w = e.margin[3] + e.left();
                    out.push(Token {
                        kind: Kind::Open(*node),
                        width: w,
                        node: *node,
                        style,
                        break_before: opportunity,
                        level: 0,
                    });
                    // The break happens in front of the opening edge.
                    opportunity = false;
                    wrapping.push(wraps(style));
                }
                Item::Close { style } => {
                    let e = Edges::new(style, width);
                    let w = e.margin[1] + e.border[1] + e.padding[1];
                    out.push(Token {
                        kind: Kind::Close,
                        width: w,
                        node: NodeId(0),
                        style,
                        break_before: false,
                        level: 0,
                    });
                    wrapping.pop();
                }
                Item::Atomic(b) => {
                    let wrap = wrapping.last().copied().unwrap_or(true);
                    let style = &b.style;
                    let (o, w) = if measure {
                        (None, 0.0)
                    } else {
                        let o = self.layout(b, Space { shrink: true, ..Space::new(width, height) });
                        let w = o.frag.w + Edges::new(style, width).margin_h();
                        (Some(o), w)
                    };
                    out.push(Token {
                        kind: Kind::Atomic(o, b),
                        width: w,
                        node: b.node,
                        style,
                        break_before: wrap,
                        level: level_at(0),
                    });
                    after_space = false;
                    opportunity = wrap;
                }
                Item::OutOfFlow(b) => out.push(Token {
                    kind: Kind::OutOfFlow(b),
                    width: 0.0,
                    node: b.node,
                    style: &b.style,
                    break_before: false,
                    level: base,
                }),
                Item::Float(b) => out.push(Token {
                    kind: Kind::Float(b),
                    width: 0.0,
                    node: b.node,
                    style: &b.style,
                    break_before: false,
                    level: base,
                }),
                Item::Break(clear) => {
                    let style = ComputedStyle::initial();
                    out.push(Token {
                        kind: Kind::Break(*clear),
                        width: 0.0,
                        node: NodeId(0),
                        style,
                        break_before: false,
                        level: 0,
                    });
                    (after_space, opportunity) = (true, false);
                }
            }
        }
        if levels.is_some() {
            edge_levels(&mut out, base, width);
        }
        out
    }

    /// A word that may be divided behind this token, with its hyphen, and how
    /// much longer that is.
    fn hyphenated(&self, t: &Token<'a>, next: Option<&Token<'a>>) -> Option<(Arc<Shaped>, f32)> {
        let Kind::Word(w) = &t.kind else { return None };
        let head = match w.text.strip_suffix(SOFT_HYPHEN) {
            Some(h) => h,
            None if t.style.words.get(Rule::Hyphens) == "auto" => {
                let Some(Kind::Word(n)) = next.filter(|n| n.break_before).map(|n| &n.kind) else { return None };
                let is_letter = |c: Option<char>| c.is_some_and(char::is_alphabetic);
                let is_inside = is_letter(w.text.chars().next_back()) && is_letter(n.text.chars().next());
                // Some scripts have no words to divide.
                let has_words = !w.text.chars().next_back().is_some_and(is_ideographic);
                if !is_inside || !has_words || t.style.words.get(Rule::WordBreak) == "break-all" {
                    return None;
                }
                &w.text
            }
            None => return None,
        };
        let own = unquoted(t.style.words.get(Rule::HyphenCharacter));
        let word = self.text.shape(&format!("{head}{}", own.as_deref().unwrap_or("-")), t.style);
        let more = word.width - w.width;
        Some((word, more))
    }

    /// Splits a text into words. `from` and the result's `to` say whether a
    /// space or the start of a line comes before, and whether a line may end
    /// there.
    fn words(
        &self,
        text: &str,
        style: &ComputedStyle,
        fonts: u64,
        from: (bool, bool),
        levels: Option<&[u8]>,
        base: u8,
    ) -> Words {
        let mut out = Words { fonts, from, to: from, all: Vec::new() };
        self.text.shape_many(style, &mut |shape| split(shape, text, style, levels, base, &mut out));
        out.all.shrink_to_fit();
        out
    }

    pub(super) fn inline_intrinsic(&self, b: &'a BoxNode, items: &'a [Item]) -> (f32, f32) {
        let (mut min, mut max) = (0.0f32, 0.0f32);
        let (mut unit, mut line, mut trailing) = (0.0f32, 0.0f32, 0.0f32);
        // The part of `unit` that disappears at the end of a line.
        let mut hanging = 0.0f32;
        let can_wrap = wraps(&b.style);
        let mut tokens = self.tokenize(b, items, f32::INFINITY, None, true);
        if let Some(f) = &b.first_line {
            // Only as far as that line goes for sure.
            let mut own = self.tokenize(b, &f.items, f32::INFINITY, None, true);
            if own.len() == tokens.len() {
                let end = own.iter().position(|t| matches!(t.kind, Kind::Break(_))).map_or(own.len(), |i| i + 1);
                own.truncate(end);
                tokens.splice(..end, own);
            }
        }
        for t in tokens {
            let (lo, hi) = match &t.kind {
                Kind::Atomic(_, b) => self.intrinsic(b),
                Kind::Float(b) => {
                    let (lo, hi) = self.intrinsic(b);
                    min = min.max(lo);
                    (0.0, hi)
                }
                Kind::Break(_) => {
                    max = max.max(line - trailing);
                    min = min.max(unit - hanging);
                    (unit, line, trailing, hanging) = (0.0, 0.0, 0.0, 0.0);
                    continue;
                }
                // Percentages in edges have no base while measuring.
                Kind::Open(_) => {
                    let e = Edges::new(t.style, 0.0);
                    let w = e.margin[3] + e.left();
                    (w, w)
                }
                Kind::Close => {
                    let e = Edges::new(t.style, 0.0);
                    let w = e.margin[1] + e.border[1] + e.padding[1];
                    (w, w)
                }
                _ => (t.width, t.width),
            };
            if t.break_before && can_wrap {
                min = min.max(unit - hanging);
                (unit, hanging) = (0.0, 0.0);
            }
            if let Kind::Space { preserved, .. } = t.kind {
                trailing = if preserved { 0.0 } else { hi };
                line += hi;
                if !wraps(t.style) {
                    unit += lo;
                    hanging = if preserved { 0.0 } else { lo };
                }
                continue;
            }
            unit += lo;
            line += hi;
            if hi > 0.0 {
                (trailing, hanging) = (0.0, 0.0);
            }
        }
        max = max.max(line - trailing);
        min = min.max(unit - hanging);
        // Rounded up so that the text fits when laid out in exactly this width.
        ((min * 64.0).ceil() / 64.0, (max * 64.0).ceil() / 64.0)
    }

    pub(super) fn inline(
        &self,
        b: &'a BoxNode,
        items: &'a [Item],
        width: f32,
        height: Option<f32>,
        (ox, oy): (f32, f32),
    ) -> Inner<'a> {
        let mut tokens = self.tokenize(b, items, width, height, false);
        // The first line may look different; what comes after it does not.
        let mut others = None;
        let (mut look, mut open) = (None, Vec::new());
        if let Some(f) = &b.first_line {
            let own = self.tokenize(b, &f.items, width, height, false);
            if own.len() == tokens.len() {
                others = Some(std::mem::replace(&mut tokens, own));
                look = Some(&f.style);
                open.push((b.node, &f.under));
            }
        }
        let mut r = Inner::default();
        let indent = b.style.text_indent.resolve(width);
        // Balanced text breaks as if the box were just wide enough for the same
        // number of lines.
        let mut balanced = f32::INFINITY;
        if b.style.balance && self.floats.borrow().is_empty() {
            let lines = break_count(&tokens, width, indent);
            if (2..=6).contains(&lines) {
                let (mut lo, mut hi) = (0.0, width);
                while hi - lo > 1.0 {
                    let mid = (lo + hi) / 2.0;
                    if break_count(&tokens, mid, indent) > lines { lo = mid } else { hi = mid }
                }
                balanced = hi;
            }
        }
        let (above, below) = extent(&b.style, &self.text.metrics(&b.style));
        let strut = above + below;
        // Free range at a height, relative to this box.
        let band = |y: f32| {
            let floats = self.floats.borrow();
            if floats.is_empty() {
                return (0.0, width);
            }
            let (l, r) = floats.text_band(oy + y, strut, ox, ox + width);
            (l - ox, (r - l).max(0.0))
        };
        let float = |f: &'a BoxNode, y: f32, r: &mut Inner<'a>| {
            let e = Edges::new(&f.style, width);
            let out = self.layout(f, Space { shrink: true, ..Space::new(width, height) });
            let y = y.max(self.floats.borrow().bottom(f.style.clear) - oy);
            let (w, h) = (out.frag.w + e.margin_h(), out.frag.h + e.margin_v());
            let left = f.style.float == Float::Left;
            let shape = super::float::outside(self.images, f, out.frag.w, out.frag.h, &e);
            let (fx, fy) = self.floats.borrow_mut().place(left, oy + y, (w, h), ox, ox + width, shape);
            let (dx, dy) = relative_offset(&f.style, width, height);
            let (x, y) = (fx - ox + e.margin[3] + dx, fy - oy + e.margin[0] + dy);
            r.pending.extend(out.pending.iter().map(|p| Pending { x: p.x + x, y: p.y + y, ..*p }));
            r.children.push(Child { x, y, frag: out.frag });
        };
        let mut lines = LineBuilder {
            ctx: self,
            b,
            left: 0.0,
            width,
            full: width,
            height,
            cut: false,
            look,
            open,
            y: 0.0,
            out: &mut r,
        };
        (lines.left, lines.width) = band(0.0);
        let mut deferred: Vec<&'a BoxNode> = Vec::new();
        let (mut start, mut last_break, mut x) = (0, 0, indent);
        let mut line_count = 0u16;
        // Whether anything visible is on the current line, and floats already placed.
        let mut filled = false;
        let mut floats_done = 0;
        let mut i = 0;
        while i < tokens.len() {
            let t = &tokens[i];
            if let Kind::Float(f) = t.kind {
                i += 1;
                if i <= floats_done {
                    continue; // seen before the line was broken
                }
                floats_done = i;
                let need = self.intrinsic(f).1.min(width);
                if !filled || x + need <= lines.width {
                    float(f, lines.y, lines.out);
                    (lines.left, lines.width) = band(lines.y);
                } else {
                    deferred.push(f);
                }
                continue;
            }
            if t.break_before && i > start {
                // A word may only end here if its hyphen fits as well.
                let hyphen = i.checked_sub(1).and_then(|p| self.hyphenated(&tokens[p], tokens.get(i)));
                let fits = hyphen.is_none_or(|(_, w)| x + w <= lines.width.min(balanced) + 0.02);
                if fits || last_break <= start {
                    last_break = i;
                }
            }
            // Closing tags after a trailing space must not start a new line either.
            let hangs = matches!(t.kind, Kind::Space { .. }) || t.width <= 0.0;
            let limit = lines.width.min(balanced) + 0.02;
            let end = if x + t.width > limit && !hangs && last_break > start && filled {
                last_break
            } else if x + t.width > limit && !hangs && !filled && lines.width + 0.01 < width {
                // The gap beside the floats is too narrow: go below them.
                let next = self.floats.borrow().next_edge(oy + lines.y);
                if let Some(n) = next {
                    lines.y = n - oy;
                    lines.out.height = lines.y;
                    (lines.left, lines.width) = band(lines.y);
                    continue;
                }
                0
            } else {
                0
            };
            let mut finish = None;
            if end > 0 {
                finish = Some((end, false));
            } else {
                x += t.width;
                filled |= t.width > 0.0 && !hangs;
                i += 1;
                if matches!(t.kind, Kind::Break(_)) {
                    finish = Some((i, true));
                }
            }
            if let Some((end, last)) = finish {
                line_count += 1;
                // `line-clamp`: this is the last line, and there is more text.
                let more = tokens[end..].iter().any(|t| matches!(t.kind, Kind::Word(_) | Kind::Atomic(..)));
                if b.style.line_clamp == Some(line_count) && more {
                    lines.cut = true;
                    lines.finish(&mut tokens[start..end], if start == 0 { indent } else { 0.0 }, true);
                    start = tokens.len();
                    break;
                }
                if !last && let Some((word, more)) = self.hyphenated(&tokens[end - 1], tokens.get(end)) {
                    let t = &mut tokens[end - 1];
                    (t.width, t.kind) = (t.width + more, Kind::Word(word));
                }
                lines.finish(&mut tokens[start..end], if start == 0 { indent } else { 0.0 }, last);
                if let Kind::Break(clear) = tokens[end - 1].kind {
                    lines.y = lines.y.max(self.floats.borrow().bottom(clear) - oy);
                    lines.out.height = lines.y;
                }
                for f in deferred.drain(..) {
                    float(f, lines.y, lines.out);
                }
                (lines.left, lines.width) = band(lines.y);
                (start, i, last_break, x, filled) = (end, end, end, 0.0, false);
                lines.look = None;
                if let Some(o) = others.take() {
                    tokens = o;
                    // Those that are open look like that as well.
                    lines.open = open_at(&tokens[..end]);
                }
            }
        }
        if start < tokens.len() {
            lines.finish(&mut tokens[start..], if start == 0 { indent } else { 0.0 }, true);
        }
        for f in deferred {
            float(f, lines.y, lines.out);
        }
        r.through = r.height == 0.0;
        r
    }
}

/// Inline elements that have begun but not ended in there.
fn open_at<'a>(tokens: &[Token<'a>]) -> Vec<(NodeId, &'a Arc<ComputedStyle>)> {
    let mut open = Vec::new();
    for t in tokens {
        match t.kind {
            Kind::Open(n) => open.push((n, t.style)),
            Kind::Close => drop(open.pop()),
            _ => {}
        }
    }
    open
}

struct LineBuilder<'c, 'a> {
    ctx: &'c Ctx<'a>,
    b: &'a BoxNode,
    /// Range of the current line, narrowed by floats.
    left: f32,
    width: f32,
    /// Width of the whole box, for percentages.
    full: f32,
    height: Option<f32>,
    /// The line has to end in an ellipsis.
    cut: bool,
    /// The style of this line, if it has its own.
    look: Option<&'a Arc<ComputedStyle>>,
    /// Inline elements that continue from the previous line.
    open: Vec<(NodeId, &'a Arc<ComputedStyle>)>,
    y: f32,
    out: &'c mut Inner<'a>,
}

/// An inline element while its line is being placed.
struct Span<'a> {
    node: NodeId,
    style: &'a Arc<ComputedStyle>,
    x: f32,
    /// Where its box goes in paint order: below its contents.
    slot: usize,
    starts_here: bool,
    shift: f32,
    /// Right edge, where it does not follow from the order of the text.
    end: f32,
    /// The innermost one that holds what it contains, itself or around it.
    holder: Option<usize>,
}

impl Span<'_> {
    fn own_holder(&self) -> Option<usize> {
        self.holder.filter(|_| self.style.is_lifted())
    }
}

/// An inline element whose box holds what is in it, in one line.
struct Holder<'a> {
    style: &'a Arc<ComputedStyle>,
    /// The next one around it.
    around: Option<usize>,
    /// Its own place, and the first one after its contents.
    slots: (usize, usize),
}

/// A box out of the flow that waits in an inline element: which one, in front
/// of which place, and its number among all.
struct Held {
    holder: usize,
    slot: usize,
    i: usize,
}

/// Text collected until the style changes.
struct Run<'a> {
    node: NodeId,
    style: &'a Arc<ComputedStyle>,
    x: f32,
    shift: f32,
    words: Vec<(f32, Arc<Shaped>)>,
    end: f32,
}

impl<'a> LineBuilder<'_, 'a> {
    /// Vertical offset of a box relative to its parent's baseline.
    fn shift(&self, s: &ComputedStyle, parent: &ComputedStyle) -> f32 {
        match s.vertical_align {
            VerticalAlign::Sub => (parent.font_size / 5.0 + 1.0).floor(),
            VerticalAlign::Super => -(parent.font_size / 3.0 + 1.0).floor(),
            VerticalAlign::Shift(v) => -v,
            _ => 0.0,
        }
    }

    /// Cuts the word in front of the end of the line, so that as much of it as
    /// possible stays.
    fn cut_word(&self, t: &mut Token<'a>, room: f32, at_least_one: bool) -> bool {
        let Kind::Word(word) = &t.kind else { return false };
        // Marks belong to the character in front of them.
        let ends: Vec<usize> = word.text.char_indices().filter(|c| c.0 > 0 && !is_mark(c.1)).map(|c| c.0).collect();
        let shape = |n: usize| self.ctx.text.shape(&word.text[..ends[n]], t.style);
        let n = ends.iter().enumerate().collect::<Vec<_>>().partition_point(|(n, _)| shape(*n).width <= room + 0.02);
        let n = if at_least_one && !ends.is_empty() { n.max(1) } else { n };
        if n == 0 {
            return false;
        }
        let head = shape(n - 1);
        (t.width, t.kind) = (head.width, Kind::Word(head));
        true
    }

    /// After which tokens a line may become longer.
    fn gaps(&self, tokens: &[Token<'a>], visible: &dyn Fn(usize, &Token) -> bool) -> Vec<bool> {
        let mut out = vec![false; tokens.len()];
        // The word before, if nothing but edges of boxes lies between.
        let mut before: Option<(usize, bool)> = None;
        for (i, t) in tokens.iter().enumerate().filter(|(i, t)| visible(*i, t)) {
            match &t.kind {
                Kind::Space { .. } => {
                    out[i] = true;
                    before = None;
                }
                Kind::Word(w) => {
                    let first = w.text.chars().next().is_some_and(is_ideograph);
                    if let Some((k, last)) = before
                        && (first || last)
                    {
                        out[k] = true;
                    }
                    before = Some((i, w.text.chars().next_back().is_some_and(is_ideograph)));
                }
                Kind::Open(_) | Kind::Close => {}
                _ => before = None,
            }
        }
        out
    }

    fn finish(&mut self, tokens: &mut [Token<'a>], indent: f32, last: bool) {
        let (is_first, is_last) = (self.out.first_baseline.is_none(), last);
        // Spaces at either end of a line disappear.
        let solid = |t: &Token| match &t.kind {
            Kind::Space { preserved, .. } => *preserved,
            Kind::Word(_) | Kind::Atomic(..) | Kind::Break(_) => true,
            _ => false,
        };
        let first = tokens.iter().position(solid);
        let last_solid = tokens.iter().rposition(|t| solid(t) && !matches!(t.kind, Kind::Break(_)));
        let shown = |i: usize, t: &Token| {
            !matches!(t.kind, Kind::Space { preserved: false, .. })
                || first.is_some_and(|f| i > f) && last_solid.is_some_and(|l| i < l)
        };
        let full: f32 = tokens.iter().enumerate().filter(|(i, t)| shown(*i, t)).map(|(_, t)| t.width).sum();
        // First token that gives way to an ellipsis.
        let (mut keep, mut cut) = (tokens.len(), None);
        let style = &self.b.style;
        let ellipsis = (self.cut || style.ellipsis && style.clip && full + indent > self.width + 0.5)
            .then(|| self.ctx.text.shape("…", style));
        if let Some(e) = &ellipsis {
            let mut x = indent + e.width;
            keep = 0;
            for (i, t) in tokens.iter().enumerate() {
                let before = x;
                x += if shown(i, t) { t.width } else { 0.0 };
                if x > self.width + 0.02 {
                    cut = Some((i, self.width - before));
                    break;
                }
                keep = i + 1;
            }
        }
        if let Some((i, room)) = cut
            && self.cut_word(&mut tokens[i], room, Some(i) == first)
        {
            keep = i + 1;
        }
        let tokens = &*tokens;
        let visible = |i: usize, t: &Token| {
            shown(i, t) && (i < keep || matches!(t.kind, Kind::Open(_) | Kind::Close | Kind::OutOfFlow(_)))
        };
        let edges: f32 =
            tokens.iter().filter(|t| matches!(t.kind, Kind::Open(_) | Kind::Close)).map(|t| t.width.abs()).sum();
        // A line without any content takes no room.
        let empty = first.is_none() && edges == 0.0;
        let used: f32 = tokens.iter().enumerate().filter(|(i, t)| visible(*i, t)).map(|(_, t)| t.width).sum();
        let room = self.width - used - indent;
        let free = room.max(0.0);
        let rtl = self.b.style.rtl;
        // The last line may lie somewhere else.
        let (align, last) = match self.b.style.words.get(Rule::AlignLast) {
            "auto" => (self.b.style.text_align, last),
            _ if !last => (self.b.style.text_align, last),
            k => (TextAlign::parse(k).unwrap_or(TextAlign::Start), false),
        };
        let mut stretch = 0.0;
        // Places where the line may become longer: spaces, and those between
        // characters that stand for themselves.
        let spread = self.b.style.words.get(Rule::Spread);
        let is_wide = align == TextAlign::Justify && !last || !spread.is_empty() && free > 0.0;
        let gaps: Vec<bool> = if is_wide { self.gaps(tokens, &visible) } else { Vec::new() };
        let gap_after = |i: usize| gaps.get(i).copied().unwrap_or(false);
        let count = gaps.iter().filter(|g| **g).count() as f32;
        let mut x = self.left
            + if rtl { 0.0 } else { indent }
            + match align {
                _ if !spread.is_empty() => match spread {
                    "start" => 0.0,
                    "space-between" if count > 0.0 => {
                        stretch = free / count;
                        0.0
                    }
                    "space-around" => {
                        // Not further from the ends than one letter is wide.
                        let edge = (free / (count + 1.0) / 2.0).min(if count > 0.0 { style.font_size } else { free });
                        stretch = if count > 0.0 { (free - 2.0 * edge) / count } else { 0.0 };
                        edge
                    }
                    _ => free / 2.0,
                },
                TextAlign::Center | TextAlign::BlockCenter => free / 2.0,
                TextAlign::End if rtl => 0.0,
                TextAlign::Right | TextAlign::End => free,
                TextAlign::Justify if !last => {
                    if count > 0.0 {
                        stretch = free / count;
                    }
                    if rtl && count == 0.0 { room } else { 0.0 }
                }
                // Too much text sticks out on the left.
                TextAlign::Start | TextAlign::Justify if rtl => room,
                _ => 0.0,
            };
        // Where each piece goes when the order on the screen is a different one.
        let line_start = x;
        let places = tokens.iter().any(|t| t.level > 0).then(|| {
            let shown: Vec<usize> = (0..tokens.len()).filter(|i| visible(*i, &tokens[*i])).collect();
            let mut levels: Vec<u8> = shown.iter().map(|i| tokens[*i].level).collect();
            let is_space = |i: &usize| matches!(tokens[*i].kind, Kind::Space { .. } | Kind::Break(_));
            let trailing = shown.iter().rev().take_while(|i| is_space(i)).count();
            let solid = levels.len() - trailing;
            levels[solid..].fill(u8::from(rtl));
            let mut places = vec![0.0; tokens.len()];
            let mut x = line_start;
            for i in crate::bidi::reorder(&levels) {
                let t = &tokens[shown[i]];
                places[shown[i]] = x;
                x += t.width + if gap_after(shown[i]) { stretch } else { 0.0 };
            }
            places
        });

        // The strut: every line is at least as tall as the block's own font.
        let block = self.look.unwrap_or(&self.b.style);
        let base = self.ctx.text.metrics(block);
        // Only not in pages from before the standards, unless it has text.
        let old = self.ctx.doc.quirks && !tokens.iter().any(|t| matches!(t.kind, Kind::Break(_)));
        let (mut above, mut below) = if empty || old { (0.0, 0.0) } else { extent(block, &base) };
        // Boxes aligned to the line edges only grow the finished line.
        let mut edge_height = 0.0f32;

        let mut placed: Vec<Option<(Child, Place)>> = Vec::new();
        // What left the boxes in this line.
        let mut nested: Vec<(usize, &[Pending<'a>], Option<usize>)> = Vec::new();
        let mut spans: Vec<Span<'a>> = Vec::new();
        let mut run: Option<Run<'a>> = None;
        let mut blocks: Vec<(usize, bool)> = Vec::new();
        let mut holders: Vec<Holder<'a>> = Vec::new();
        let mut held: Vec<Held> = Vec::new();
        // The holders from the inside out.
        let mut closed: Vec<usize> = Vec::new();
        for (node, style) in std::mem::take(&mut self.open) {
            let parent = spans.last().map_or(block, |s| s.style);
            let shift = spans.last().map_or(0.0, |s| s.shift) + self.shift(style, parent);
            let (x, end) = if places.is_some() { (f32::INFINITY, f32::NEG_INFINITY) } else { (x, x) };
            let holder = hold(&mut holders, style, spans.last(), placed.len());
            spans.push(Span { node, style, x, slot: placed.len(), starts_here: false, shift, end, holder });
            placed.push(None);
        }
        let mut end_of_text = None;
        // Below: what the size of the letters says.
        let em = block.font_size / (base.ascent + base.descent).max(0.01);
        let small = (base.ascent * em, base.descent * em);
        let mut notes = (0.0f32, small.1);
        for (i, t) in tokens.iter().enumerate() {
            if i == keep {
                end_of_text = Some(x);
            }
            if !visible(i, t) {
                continue;
            }
            let shift = spans.last().map_or(0.0, |s| s.shift);
            if let Some(p) = &places {
                x = p[i];
                if !matches!(t.kind, Kind::Close | Kind::OutOfFlow(_) | Kind::Break(_)) {
                    let end = x + t.width;
                    spans.iter_mut().for_each(|s| (s.x, s.end) = (s.x.min(x), s.end.max(end)));
                }
            }
            match &t.kind {
                Kind::Word(s) | Kind::Space { shaped: s, .. } => {
                    let is_space = matches!(t.kind, Kind::Space { .. });
                    let advance = t.width + if gap_after(i) { stretch } else { 0.0 };
                    let same = run.as_ref().is_some_and(|r| r.node == t.node && Arc::ptr_eq(r.style, t.style));
                    // In right-to-left text the next word is the one to the left.
                    let before = places.is_some() && run.as_ref().is_some_and(|r| (x + advance - r.x).abs() < 0.01);
                    let after = places.is_none() || run.as_ref().is_some_and(|r| (x - r.end).abs() < 0.01);
                    if !same || !before && !after {
                        self.flush(&mut run, &mut placed);
                        run = Some(Run { node: t.node, style: t.style, x, shift, words: Vec::new(), end: x });
                        let (a, d) = extent(t.style, &self.ctx.text.metrics(t.style));
                        above = above.max(a - shift);
                        below = below.max(d + shift);
                    }
                    if let Some((a, d)) = s.tall.filter(|_| matches!(t.style.line_height, LineHeight::Normal)) {
                        above = above.max(a - shift);
                        below = below.max(d + shift);
                    }
                    if let Some(r) = &mut run {
                        if same && before && !after {
                            r.words.iter_mut().for_each(|w| w.0 += r.x - x);
                            r.x = x;
                        }
                        if !is_space {
                            r.words.push((x - r.x, s.clone()));
                        }
                        x += advance;
                        r.end = r.end.max(x);
                    }
                }
                Kind::Atomic(Some(o), _) => {
                    self.flush(&mut run, &mut placed);
                    let e = Edges::new(t.style, self.full);
                    let h = o.frag.h + e.margin_v();
                    let parent = spans.last().map_or(block, |s| s.style);
                    if matches!(t.style.words.get(Rule::Spread), "over" | "under") {
                        notes = (notes.0.max(o.notes.0), notes.1.max(o.notes.1));
                    }
                    let ascent = match o.last_baseline.filter(|_| {
                        !t.style.clip
                            || matches!(t.style.display, Display::InlineFlex | Display::InlineGrid)
                            || !matches!(o.frag.kind, FragmentKind::Box)
                            || self.is_control(t)
                    }) {
                        Some(b) => b + e.margin[0],
                        None => h,
                    };
                    let place = match t.style.vertical_align {
                        VerticalAlign::Top => Place::Top,
                        VerticalAlign::Bottom => Place::Bottom,
                        VerticalAlign::TextTop => Place::Baseline(shift - self.ctx.text.metrics(parent).ascent),
                        VerticalAlign::TextBottom => Place::Baseline(shift + self.ctx.text.metrics(parent).descent - h),
                        VerticalAlign::Middle => {
                            let m = self.ctx.text.metrics(parent);
                            Place::Baseline(shift - m.x_height / 2.0 - h / 2.0)
                        }
                        _ => Place::Baseline(shift + self.shift(t.style, parent) - ascent),
                    };
                    match place {
                        Place::Baseline(top) => {
                            above = above.max(-top);
                            below = below.max(top + h);
                        }
                        _ => edge_height = edge_height.max(h),
                    }
                    let place = match place {
                        Place::Baseline(top) => Place::Baseline(top + e.margin[0]),
                        p => p,
                    };
                    let (dx, dy) = relative_offset(t.style, self.full, self.height);
                    let cx = x + e.margin[3] + dx;
                    let c = Child {
                        x: cx,
                        y: dy + if matches!(place, Place::Top) { e.margin[0] } else { 0.0 },
                        frag: o.frag.clone(),
                    };
                    let c = if matches!(place, Place::Bottom) { Child { y: dy - e.margin[2], ..c } } else { c };
                    if !o.pending.is_empty() {
                        nested.push((placed.len(), &o.pending[..], spans.last().and_then(|s| s.holder)));
                    }
                    placed.push(Some((c, place)));
                    x += t.width;
                }
                Kind::Open(node) => {
                    self.flush(&mut run, &mut placed);
                    let parent = spans.last().map_or(block, |s| s.style);
                    let shift = shift + self.shift(t.style, parent);
                    let e = Edges::new(t.style, self.full);
                    let sx = if t.level % 2 == 1 { x } else { x + e.margin[3] };
                    let end = if t.level % 2 == 1 { x + t.width - e.margin[1] } else { x + t.width };
                    let holder = hold(&mut holders, t.style, spans.last(), placed.len());
                    spans.push(Span {
                        node: *node,
                        style: t.style,
                        x: sx,
                        slot: placed.len(),
                        starts_here: true,
                        shift,
                        end,
                        holder,
                    });
                    placed.push(None);
                    x += t.width;
                    if !empty && (!old || t.width != 0.0) {
                        let (a, d) = extent(t.style, &self.ctx.text.metrics(t.style));
                        above = above.max(a - shift);
                        below = below.max(d + shift);
                    }
                }
                Kind::Close => {
                    self.flush(&mut run, &mut placed);
                    let e = Edges::new(t.style, self.full);
                    if let Some(mut s) = spans.pop() {
                        inset(&mut placed, s.slot, s.style, (s.starts_here, true));
                        let end = if places.is_none() {
                            x + e.border[1] + e.padding[1]
                        } else if t.level % 2 == 1 {
                            s.x = s.x.min(x + e.margin[3]);
                            s.end
                        } else {
                            s.end.max(x + e.border[1] + e.padding[1])
                        };
                        self.span_box(&s, end, true, &mut placed);
                        if let Some(h) = s.own_holder() {
                            holders[h].slots.1 = placed.len();
                            closed.push(h);
                        }
                        if places.is_some() {
                            let end = x + t.width;
                            spans.iter_mut().for_each(|o| (o.x, o.end) = (o.x.min(x), o.end.max(end)));
                        }
                    }
                    x += t.width;
                }
                Kind::OutOfFlow(b) => {
                    if let Some(holder) = spans.last().and_then(|s| s.holder) {
                        held.push(Held { holder, slot: placed.len(), i: self.out.pending.len() });
                    }
                    if b.style.in_line {
                        self.out.pending.push(Pending { b, x, y: self.y, fade: 1.0, over: None });
                    } else {
                        // As a block it would begin a line of its own.
                        let below = run.is_some() || placed.iter().any(Option::is_some);
                        blocks.push((self.out.pending.len(), below));
                        self.out.pending.push(Pending { b, x: 0.0, y: self.y, fade: 1.0, over: None });
                    }
                }
                Kind::Break(_) | Kind::Atomic(None, _) | Kind::Float(_) => {}
            }
        }
        self.flush(&mut run, &mut placed);
        if let Some(e) = ellipsis {
            let x = match places {
                Some(_) if rtl => line_start - e.width,
                Some(_) => line_start + used,
                None => end_of_text.unwrap_or(x),
            };
            let end = x + e.width;
            run = Some(Run { node: self.b.node, style: &self.b.style, x, shift: 0.0, words: vec![(0.0, e)], end });
            self.flush(&mut run, &mut placed);
        }
        for s in spans.iter().filter(|s| s.starts_here) {
            inset(&mut placed, s.slot, s.style, (true, false));
        }
        inset(&mut placed, 0, &self.b.style, (is_first, is_last));
        for s in spans.iter().rev() {
            self.span_box(s, if places.is_some() { s.end } else { x }, false, &mut placed);
            if let Some(h) = s.own_holder() {
                holders[h].slots.1 = placed.len();
                closed.push(h);
            }
        }
        self.open = spans.iter().map(|s| (s.node, s.style)).collect();

        // Notes keep away from the line before, and from the one below.
        if let Some(last) = self.out.last_baseline.filter(|_| notes.0 > 0.0 || self.out.notes.1 > small.1) {
            let top = if notes.0 > 0.0 { notes.0 } else { small.0 };
            self.y = self.y.max(last + self.out.notes.1 + top - above);
        }
        let height = (above + below).max(edge_height);
        for (i, _) in blocks.into_iter().filter(|b| b.1) {
            self.out.pending[i].y += height;
        }
        let mut done: Vec<Option<Child>> = Vec::with_capacity(placed.len());
        for (i, p) in placed.into_iter().enumerate() {
            let Some((mut c, place)) = p else {
                done.push(None);
                continue;
            };
            c.y += self.y
                + match place {
                    Place::Baseline(top) => above + top,
                    Place::Top => 0.0,
                    Place::Bottom => height - c.frag.h,
                };
            for (_, all, holder) in nested.iter().filter(|n| n.0 == i) {
                let first = self.out.pending.len();
                let own = holder.iter().flat_map(|h| (0..all.len()).map(|k| (*h, first + k)));
                held.extend(own.map(|(holder, i_)| Held { holder, slot: i, i: i_ }));
                self.out.pending.extend(all.iter().map(|p| Pending { x: p.x + c.x, y: p.y + c.y, ..*p }));
            }
            done.push(Some(c));
        }
        self.fill(&holders, &closed, held, &mut done);
        self.out.children.extend(done.into_iter().flatten());
        if !empty {
            let baseline = self.y + above;
            if self.out.first_baseline.is_none() {
                self.out.notes.0 = notes.0;
            }
            self.out.notes.1 = notes.1;
            self.out.first_baseline.get_or_insert(baseline);
            self.out.last_baseline = Some(baseline);
        }
        self.y += height;
        self.out.height = self.y;
    }

    /// Text fields clip their contents but still align to their text.
    fn is_control(&self, t: &Token) -> bool {
        matches!(&t.kind, Kind::Atomic(_, b) if b.center_content)
    }

    fn flush(&self, run: &mut Option<Run<'a>>, placed: &mut Vec<Option<(Child, Place)>>) {
        let Some(r) = run.take() else { return };
        let m = self.ctx.text.metrics(r.style);
        let kind = FragmentKind::Text { words: r.words.into(), baseline: m.ascent };
        let f = Fragment::new(r.node, r.style, r.end - r.x, m.ascent + m.descent, kind, Vec::new());
        let c = Child { x: r.x, y: 0.0, frag: Arc::new(f) };
        placed.push(Some((c, Place::Baseline(r.shift - m.ascent))));
    }

    /// Puts what is in some inline elements of a line into their boxes, with the
    /// boxes out of the flow that refer to them.
    fn fill(&mut self, holders: &[Holder<'a>], closed: &[usize], mut held: Vec<Held>, done: &mut [Option<Child>]) {
        let mut gone = Vec::new();
        for n in closed {
            let h = &holders[*n];
            let s = h.style;
            let Some(own) = done[h.slots.0].take() else { continue };
            let (dx, dy) = relative_offset(s, self.full, self.height);
            let (b, f) = (s.borders(), &own.frag);
            // The corner to which boxes in it refer.
            let corner = (own.x + b[3], own.y + b[0]);
            let size = (f.w - b[1] - b[3], f.h - b[0] - b[2]);
            let mut inside: Vec<(usize, Child)> = Vec::new();
            for (i, c) in done.iter_mut().enumerate().take(h.slots.1).skip(h.slots.0) {
                let c = c.take().map(|c| Child { x: c.x - own.x, y: c.y - own.y, ..c });
                inside.extend(c.map(|c| (i, c)));
            }
            let (mine, others): (Vec<Held>, Vec<Held>) = held.into_iter().partition(|p| p.holder == *n);
            held = others;
            let mut leaks = false;
            let mut leaves = |p: &mut Pending<'a>| {
                (p.x, p.y) = (p.x + dx, p.y + dy);
                if super::is_context(s) {
                    leaks = true;
                    (p.fade, p.over) = (p.fade * s.opacity, Some(s.z()));
                }
            };
            for Held { slot, i, .. } in mine {
                let p = self.out.pending[i];
                let refers = match p.b.style.position {
                    Position::Fixed => s.contains_fixed() && s.transform.is_none(),
                    _ => s.contains_absolute(),
                };
                if !refers {
                    leaves(&mut self.out.pending[i]);
                    held.extend(h.around.map(|holder| Held { holder, slot, i }));
                    continue;
                }
                gone.push(i);
                let p = Pending { x: p.x - corner.0, y: p.y - corner.1, ..p };
                let (mut c, nested) = if super::anchor::is_tied(&p.b.style) {
                    let near: Vec<Child> = inside.iter().map(|c| c.1.clone()).collect();
                    let at = (-b[3], -b[0]);
                    let near = super::anchor::Near { boxes: &near, at, port: (f32::MIN, f32::MAX), moves: false };
                    self.ctx.place_tied(p, size.0, size.1, &[near])
                } else {
                    self.ctx.place_out_of_flow(p, size.0, size.1)
                };
                (c.x, c.y) = (c.x + b[3], c.y + b[0]);
                for n in nested {
                    let mut n = Pending { x: n.x + corner.0, y: n.y + corner.1, ..n };
                    leaves(&mut n);
                    held.extend(h.around.map(|holder| Held { holder, slot, i: self.out.pending.len() }));
                    self.out.pending.push(n);
                }
                // In front of what comes after it, which may lie above.
                let at = inside.iter().position(|c| c.0 >= slot).unwrap_or(inside.len());
                inside.insert(at, (slot.saturating_sub(1), c));
            }
            let all = inside.into_iter().map(|c| c.1).collect();
            let made = Fragment::new(f.node, &f.style, f.w, f.h, FragmentKind::Box, all);
            let frag = Arc::new(Fragment { leaks, ..made });
            done[h.slots.0] = Some(Child { x: own.x + dx, y: own.y + dy, frag });
        }
        let mut i = 0;
        self.out.pending.retain(|_| (!gone.contains(&i), i += 1).0);
    }

    /// Background and border of an inline element, if it has any.
    fn span_box(&self, s: &Span<'a>, end: f32, ends_here: bool, placed: &mut [Option<(Child, Place)>]) {
        let e = Edges::new(s.style, self.full);
        let paints = s.style.background_color().alpha() > 0
            || s.style.layers.as_ref().is_some_and(|l| l.has_image())
            || e.border.iter().any(|b| *b > 0.0);
        let holds = s.own_holder().is_some();
        if !holds && (!paints || end <= s.x) {
            return;
        }
        // Without a letter it is at the edge of the line.
        let (x, end) = if s.x.is_finite() { (s.x, end.max(s.x)) } else { (self.left, self.left) };
        let m = self.ctx.text.metrics(s.style);
        let mut style = s.style.clone();
        if style.transform.is_some() || style.clip || style.scroll || style.moves {
            style = Arc::new(style.in_text());
        }
        if !(s.starts_here && ends_here) {
            // Broken over several lines: no border on the cut sides.
            let mut cut = ComputedStyle::clone(&style);
            let (start, end) = if s.style.rtl { (1, 3) } else { (3, 1) };
            if !s.starts_here {
                cut.border_width[start] = 0.0;
            }
            if !ends_here {
                cut.border_width[end] = 0.0;
            }
            style = Arc::new(cut);
        }
        let h = m.ascent + m.descent + e.vertical();
        let f = Fragment::new(s.node, &style, end - x, h, FragmentKind::Box, Vec::new());
        let top = s.shift - m.ascent - e.top();
        placed[s.slot] = Some((Child { x, y: 0.0, frag: Arc::new(f) }, Place::Baseline(top)));
    }
}

/// Characters that stand for themselves, as in Chinese and Japanese.
fn is_ideograph(c: char) -> bool {
    matches!(c, '\u{3040}'..='\u{30FF}' | '\u{31C0}'..='\u{31FF}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}'
        | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3FFFF}' | '\u{3005}'..='\u{3007}')
}

/// The innermost holder in an inline element that begins. `slot`: its own place.
fn hold<'a>(
    all: &mut Vec<Holder<'a>>,
    style: &'a Arc<ComputedStyle>,
    around: Option<&Span<'a>>,
    slot: usize,
) -> Option<usize> {
    let around = around.and_then(|s| s.holder);
    if !style.is_lifted() {
        return around;
    }
    all.push(Holder { style, around, slots: (slot, slot) });
    Some(all.len() - 1)
}

/// Lets the line below a text begin and end inside of it, or outside. `from`:
/// where its element begins. `ends`: whether those two are here.
fn inset(placed: &mut [Option<(Child, Place)>], from: usize, s: &ComputedStyle, ends: (bool, bool)) {
    let of = |w: Rule| if s.words.get(w) == "auto" { AUTO_INSET } else { s.words.px(w) };
    let (a, b) = (of(Rule::InsetStart), of(Rule::InsetEnd));
    if a == 0.0 && b == 0.0 {
        return;
    }
    let is_text =
        |p: &Option<(Child, Place)>| p.as_ref().is_some_and(|p| matches!(p.0.frag.kind, FragmentKind::Text { .. }));
    let part = &mut placed[from..];
    let (first, last) = (part.iter().position(is_text), part.iter().rposition(is_text));
    for (at, side, v) in [(first.filter(|_| ends.0), 0, a), (last.filter(|_| ends.1), 1, b)] {
        if let Some(Some((c, _))) = at.map(|i| &mut part[i])
            && let Some(f) = Arc::get_mut(&mut c.frag)
        {
            f.gap.get_or_insert_default()[side] = v;
        }
    }
}

/// So that the lines of two neighbours do not touch.
const AUTO_INSET: f32 = 1.0;

#[derive(Clone, Copy)]
enum Place {
    /// Offset of the top edge from the baseline.
    Baseline(f32),
    Top,
    Bottom,
}
