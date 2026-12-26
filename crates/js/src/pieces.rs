//! Finds places where a long script can be cut, so that several threads can
//! read it at once.
//!
//! This looks at the text without understanding much of it, and may be wrong
//! about what is a regular expression, for example. That does no harm: a piece
//! only counts if the parser, starting in a known state, comes to the end of a
//! statement exactly at the cut, while seeing what comes after it. Then it
//! would have been in the same state there without the cut.

/// Shorter texts are not worth it.
pub const LONG: usize = 512 << 10;
const PIECE: usize = 192 << 10;

/// Something open that has to be closed again.
#[derive(PartialEq)]
enum Open {
    Bracket,
    /// `${` in a template, which goes on after the `}`.
    Template,
}

enum Step {
    Opens,
    Closes,
    /// Behind a semicolon or a closing brace.
    Ends(u8),
}

/// Tells `f` about all brackets outside of texts and comments, until it
/// returns false.
fn walk(src: &str, start: usize, mut f: impl FnMut(Step, usize) -> bool) {
    let b = src.as_bytes();
    let at = |i: usize| b.get(i).copied().unwrap_or(0);
    let mut open: Vec<Open> = Vec::new();
    // The last character that was no space, and where it was.
    let (mut last, mut last_at) = (b';', start);
    let mut i = start;
    while i < b.len() {
        let from = i;
        while IS_PLAIN[at(i) as usize] {
            i += 1;
        }
        if i > from {
            (last, last_at) = (b[i - 1], i - 1);
        }
        let Some(&c) = b.get(i) else { break };
        match c {
            b' ' | b'\n' | b'\t' | b'\r' => {
                i += 1;
                continue;
            }
            b'"' | b'\'' => i = end_of_text(b, i + 1, c),
            b'`' => {
                let (end, is_open) = end_of_template(b, i + 1);
                i = end;
                if is_open {
                    open.push(Open::Template);
                    last = b'{';
                    continue;
                }
            }
            b'/' if at(i + 1) == b'/' => {
                i = memchr::memchr(b'\n', &b[i..]).map_or(b.len(), |n| i + n);
                continue;
            }
            b'/' if at(i + 1) == b'*' => {
                i = memchr::memmem::find(&b[i + 2..], b"*/").map_or(b.len(), |n| i + n + 4);
                continue;
            }
            b'/' if starts_regex(b, last, last_at) => i = end_of_regex(b, i + 1),
            b'(' | b'[' | b'{' => {
                open.push(Open::Bracket);
                if !f(Step::Opens, i) {
                    return;
                }
                i += 1;
            }
            b')' | b']' | b'}' => match open.pop() {
                Some(Open::Template) => {
                    let (end, is_open) = end_of_template(b, i + 1);
                    i = end;
                    if is_open {
                        open.push(Open::Template);
                        last = b'{';
                        continue;
                    }
                }
                o => {
                    if !f(Step::Closes, i) {
                        return;
                    }
                    if o.is_none() {
                        return;
                    }
                    i += 1;
                }
            },
            _ => i += 1,
        }
        (last, last_at) = (c, i - 1);
        if matches!(c, b';' | b'}') && open.is_empty() && !f(Step::Ends(c), i) {
            return;
        }
    }
}

/// Where the bodies start that are worth cutting, for a long text.
pub fn large(src: &str) -> Vec<usize> {
    let (mut open, mut out) = (Vec::new(), Vec::new());
    walk(src, 0, |s, i| {
        match s {
            Step::Opens => open.push(i),
            Step::Closes => {
                if let Some(from) = open.pop()
                    && i - from > LONG
                {
                    out.push(from + 1);
                }
            }
            Step::Ends(_) => {}
        }
        true
    });
    out
}

/// Cuts in `src` from `start` to the `}` that closes what is open there, or to
/// the end of the text. The last one is where that is; all others seem to be
/// between statements.
pub fn cuts(src: &str, start: usize) -> Vec<usize> {
    let b = src.as_bytes();
    let (mut cuts, mut next) = (Vec::new(), start + PIECE);
    // How much is open, and since when anything is.
    let (mut depth, mut deep_from, mut gave_up, mut closed) = (0usize, start, false, false);
    walk(src, start, |s, i| {
        match s {
            Step::Opens => {
                if depth == 0 {
                    deep_from = i;
                } else if cuts.is_empty() && i - deep_from > LONG * 2 {
                    // One statement with nearly everything in it: better to cut there.
                    gave_up = true;
                }
                depth += 1;
            }
            Step::Closes if depth == 0 => {
                cuts.push(i);
                closed = true;
            }
            Step::Closes => depth -= 1,
            Step::Ends(c) => {
                if i >= next && begins_statement(&b[i..], c) {
                    cuts.push(i);
                    next = i + PIECE;
                }
            }
        }
        !gave_up && !closed
    });
    if gave_up {
        return Vec::new();
    }
    if !closed {
        cuts.push(b.len());
    }
    cuts
}

/// Whether a statement seems to begin here, after a semicolon or brace.
fn begins_statement(rest: &[u8], after: u8) -> bool {
    let rest = rest.trim_ascii_start();
    let goes_on: [&[u8]; 6] = [b"else", b"while", b"catch", b"finally", b"in", b"of"];
    let is_word = rest.first().is_some_and(|c| c.is_ascii_alphabetic() || matches!(c, b'_' | b'$'));
    !goes_on.iter().any(|w| rest.starts_with(w)) && (after == b';' || is_word)
}

/// Characters of names, numbers and operators, which do not matter here.
const IS_PLAIN: [bool; 256] = {
    let mut all = [false; 256];
    let mut i = 1;
    while i < 256 {
        let c = i as u8;
        all[i] = !matches!(
            c,
            b' ' | b'\n' | b'\t' | b'\r' | b'"' | b'\'' | b'`' | b'/' | b'(' | b')' | b'[' | b']' | b'{' | b'}' | b';'
        );
        i += 1;
    }
    all
};

fn end_of_text(b: &[u8], mut i: usize, quote: u8) -> usize {
    while i < b.len() && b[i] != quote {
        i += if b[i] == b'\\' { 2 } else { 1 };
    }
    (i + 1).min(b.len())
}

/// The place after the closing quote, or after `${`.
fn end_of_template(b: &[u8], mut i: usize) -> (usize, bool) {
    while i < b.len() {
        match b[i] {
            b'`' => return (i + 1, false),
            b'$' if b.get(i + 1) == Some(&b'{') => return (i + 2, true),
            b'\\' => i += 2,
            _ => i += 1,
        }
    }
    (b.len(), false)
}

fn end_of_regex(b: &[u8], mut i: usize) -> usize {
    let mut in_class = false;
    while i < b.len() && b[i] != b'\n' {
        match b[i] {
            b'\\' => i += 1,
            b'[' => in_class = true,
            b']' => in_class = false,
            b'/' if !in_class => return i + 1,
            _ => {}
        }
        i += 1;
    }
    i.min(b.len())
}

/// Guesses from what stands before a `/` whether it starts a regular
/// expression.
fn starts_regex(b: &[u8], last: u8, last_at: usize) -> bool {
    if last.is_ascii_alphanumeric() || last == b'_' || last == b'$' {
        let is_part = |c: &u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$');
        let end = (last_at + 1).min(b.len());
        let start = b[..end].iter().rposition(|c| !is_part(c)).map_or(0, |n| n + 1);
        return matches!(
            &b[start..end],
            b"return" | b"typeof" | b"case" | b"in" | b"of" | b"delete" | b"void" | b"else"
        );
    }
    !matches!(last, b')' | b']' | b'}' | b'"' | b'\'' | b'`') && last < 0x80
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_lazily;

    fn long(statement: impl Fn(usize) -> String) -> String {
        let mut s = String::from("var start = 1;\n");
        let mut i = 0;
        while s.len() < LONG * 2 {
            s += &statement(i);
            i += 1;
        }
        s
    }

    /// Reads it at once and in pieces, which must give the same.
    fn compare(src: &str) {
        let same = |a: &str| format!("{:?}", parse_lazily(a, false, 100));
        // Too short pieces are never cut.
        let whole = crate::parser::parse_whole(src, 100);
        assert!(same(src) == format!("{whole:?}"));
    }

    #[test]
    fn pieces_give_the_same() {
        compare(&long(|i| {
            format!("function f{i}(a) {{ return a / {i} / 2 }} x{i} = `a${{f{i}(`b;`)}};`; y = /[/;]}}/g;\n")
        }));
        let inner = long(|i| format!("a.b{i} = function() {{ if (x) y = {i}; return /}}/ }};\n"));
        compare(&format!("(function(a) {{ 'use strict'; {inner} }})(this);"));
        compare(&long(|i| {
            format!("try{{a={i}}}catch(e){{}}\nif(b){{c()}}else{{d()}}\ne={{}}\nf=function(){{}}\n(g)\n")
        }));
        // Wrong guesses and mistakes.
        compare(&long(|i| format!("a{i} = (b) /1; c = d /2;\n")));
        compare(&long(|i| format!("if (a) /;}}{i}/.test(b); z = 1;\n")));
        compare(&(long(|i| format!("q({i});")) + "}"));
        compare(&format!("{}(", long(|i| format!("q({i});"))));
        compare(&long(|i| format!("`;{i}")));
    }

    #[test]
    fn any_text_ends() {
        for t in ["`${", "'\\", "/", "/[", "}", "`\\", "a/*", "//", "\u{e9}/\\", "((`${`${"] {
            cuts(t, 0);
            cuts(&t.repeat(50), 0);
        }
    }
}
