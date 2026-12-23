//! Right-to-left writing. The order of characters comes from the Unicode
//! bidirectional algorithm; here is what the rest of the engine needs from it.

use unicode_bidi::{BidiInfo, Level};

/// Hebrew, Arabic and other scripts written from right to left, and the
/// invisible marks that switch the direction.
pub fn is_rtl(c: char) -> bool {
    matches!(c as u32,
        0x0590..=0x08FF | 0x200F | 0x202B | 0x202E | 0x2067 | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFE
        | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF)
}

pub fn has_rtl(text: &str) -> bool {
    // All of them start with one of these bytes in UTF-8.
    text.bytes().any(|b| matches!(b, 0xD6..=0xE2 | 0xEF | 0xF0)) && text.chars().any(is_rtl)
}

/// Marks that only steer the algorithm and are never drawn.
pub fn is_control(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Letters of the script itself, as opposed to punctuation between them.
pub fn is_letter(c: char) -> bool {
    is_rtl(c) && !is_control(c) || matches!(c, '\u{200C}' | '\u{200D}' | '\u{0300}'..='\u{036F}')
}

/// Brackets point the other way in text that runs from right to left.
pub fn mirror(c: char) -> char {
    const PAIRS: [(char, char); 9] =
        [('(', ')'), ('[', ']'), ('{', '}'), ('<', '>'), ('«', '»'), ('‹', '›'), ('≤', '≥'), ('⟨', '⟩'), ('⁽', '⁾')];
    let found = PAIRS.iter().find_map(|(a, b)| if c == *a { Some(*b) } else { (c == *b).then_some(*a) });
    found.unwrap_or(c)
}

/// Direction of the first letter, for `dir=auto`.
pub fn starts_rtl(text: impl Iterator<Item = char>) -> bool {
    text.take(5000).find(|c| c.is_alphabetic()).is_some_and(is_rtl)
}

/// Embedding level of every byte; odd ones run from right to left.
pub fn levels(text: &str, rtl: bool) -> Vec<u8> {
    let base = if rtl { Level::rtl() } else { Level::ltr() };
    BidiInfo::new(text, Some(base)).levels.iter().map(|l| l.number()).collect()
}

/// Parts of a single line from left to right, with whether they are reversed.
pub fn visual_runs(text: &str) -> Vec<(std::ops::Range<usize>, bool)> {
    let info = BidiInfo::new(text, None);
    let mut out = Vec::new();
    for p in &info.paragraphs {
        let (levels, runs) = info.visual_runs(p, p.range.clone());
        out.extend(runs.into_iter().map(|r| (r.clone(), levels[r.start].is_rtl())));
    }
    out
}

/// Puts the pieces of a line into the order they are drawn in.
pub fn reorder(levels: &[u8]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..levels.len()).collect();
    let highest = levels.iter().copied().max().unwrap_or(0);
    let Some(lowest) = levels.iter().copied().filter(|l| l % 2 == 1).min() else { return order };
    for level in (lowest..=highest).rev() {
        let mut i = 0;
        while i < order.len() {
            let start = i;
            while i < order.len() && levels[order[i]] >= level {
                i += 1;
            }
            order[start..i].reverse();
            i += 1;
        }
    }
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order() {
        assert_eq!(reorder(&[0, 0, 0]), [0, 1, 2]);
        assert_eq!(reorder(&[1, 1, 1]), [2, 1, 0]);
        assert_eq!(reorder(&[0, 1, 1, 0]), [0, 2, 1, 3]);
        // A number inside right-to-left text keeps its own order.
        assert_eq!(reorder(&[1, 2, 2, 1]), [3, 1, 2, 0]);
        assert!(has_rtl("a שלום") && has_rtl("\u{200F}") && !has_rtl("árvíz 日本 — „x” 😀"));
        assert!(starts_rtl("1. שלום abc".chars()) && !starts_rtl("abc שלום".chars()));
        assert_eq!(visual_runs("ab גד"), [(0..3, false), (3..7, true)]);
    }
}
