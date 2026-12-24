//! Regular expressions: a backtracking matcher with a limit on its work, so
//! that no pattern can freeze a page.

use crate::value::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub ignore_case: bool,
    pub multiline: bool,
    pub dot_all: bool,
    pub unicode: bool,
    pub sticky: bool,
    pub global: bool,
    pub indices: bool,
}

impl Options {
    pub fn parse(flags: &str) -> Option<Options> {
        let mut o = Options::default();
        for c in flags.chars() {
            let f = match c {
                'i' => &mut o.ignore_case,
                'm' => &mut o.multiline,
                's' => &mut o.dot_all,
                'u' | 'v' => &mut o.unicode,
                'y' => &mut o.sticky,
                'g' => &mut o.global,
                'd' => &mut o.indices,
                _ => return None,
            };
            if std::mem::replace(f, true) {
                return None;
            }
        }
        Some(o)
    }
}

/// A set of characters as sorted, separate ranges.
#[derive(Clone, Debug, Default, PartialEq)]
struct Class {
    ranges: Vec<(u32, u32)>,
    negated: bool,
    /// The first 128, which most text consists of.
    ascii: u128,
}

impl Class {
    fn add(&mut self, a: u32, b: u32) {
        self.ranges.push((a, b));
    }

    fn finish(&mut self) {
        self.ranges.sort_unstable();
        let mut out: Vec<(u32, u32)> = Vec::new();
        for (a, b) in self.ranges.drain(..) {
            match out.last_mut() {
                Some(l) if a <= l.1.saturating_add(1) => l.1 = l.1.max(b),
                _ => out.push((a, b)),
            }
        }
        self.ranges = out;
        self.ascii = (0..128).filter(|c| self.search(*c)).fold(0, |m, c| m | 1 << c);
    }

    fn search(&self, c: u32) -> bool {
        let i = self.ranges.partition_point(|r| r.1 < c);
        self.ranges.get(i).is_some_and(|r| r.0 <= c)
    }

    fn has(&self, c: u32) -> bool {
        if c < 128 { self.ascii >> c & 1 == 1 } else { self.search(c) }
    }

    fn invert(&self) -> Class {
        let mut out = Class::default();
        let mut next = 0;
        for (a, b) in &self.ranges {
            if *a > next {
                out.add(next, a - 1);
            }
            next = b + 1;
        }
        if next <= 0x10_FFFF {
            out.add(next, 0x10_FFFF);
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    Char(u32),
    /// Anything, or anything but line ends.
    Any(bool),
    Class(u32),
    /// Tries the first place, and later the second.
    Split(u32, u32),
    Jump(u32),
    Save(u32),
    Start,
    End,
    Boundary(bool),
    Back(u32),
    /// Forgets the groups from the first up to the second.
    Clear(u32, u32),
    /// Runs what follows; goes on at the place given.
    Look {
        ahead: bool,
        negated: bool,
        end: u32,
    },
    CounterStart(u32),
    /// Repeats the body at `body` as long as the counter allows.
    CounterNext {
        counter: u32,
        body: u32,
    },
    /// Remembers the position; `Progress` fails if it is still the same.
    Mark(u32),
    Progress(u32),
    /// The next instruction, which matches one character, many times.
    Repeat {
        min: u32,
        max: u32,
        greedy: bool,
    },
    Match,
}

#[derive(Debug)]
pub struct Program {
    ops: Vec<Op>,
    classes: Vec<Class>,
    /// Lowest and highest count and whether as many as possible, by counter.
    counters: Vec<(u32, u32, bool)>,
    /// Counters and marks.
    registers: u32,
    pub groups: u32,
    pub names: Vec<(String, u32)>,
    pub options: Options,
    /// Every match begins with this character.
    first: Option<u32>,
    /// Of the first 128 characters, those a match may begin with.
    starts: u128,
    /// Only the beginning of the text can match.
    anchored: bool,
    /// Instructions from here to the end match backwards.
    backward: Vec<bool>,
}

#[derive(Debug)]
enum Node {
    Char(u32),
    Any,
    Class(Class),
    Sequence(Vec<Node>),
    Either(Vec<Node>),
    Group(Box<Node>, Option<u32>),
    Start,
    End,
    Boundary(bool),
    Back(u32),
    NamedBack(String),
    Look { ahead: bool, negated: bool, body: Box<Node> },
    Repeat { body: Box<Node>, min: u32, max: u32, greedy: bool, groups: (u32, u32) },
}

const MANY: u32 = u32::MAX;
const MAX_DEPTH: u32 = 250;
const MAX_OPS: usize = 200_000;

struct Parser<'a> {
    src: &'a [u32],
    pos: usize,
    options: Options,
    groups: u32,
    names: Vec<(String, u32)>,
    has_names: bool,
    depth: u32,
    total_groups: u32,
}

type Result<X> = std::result::Result<X, String>;

fn is_word(c: u32) -> bool {
    matches!(c, 48..=57 | 65..=90 | 95 | 97..=122)
}

fn is_line_end(c: u32) -> bool {
    matches!(c, 10 | 13 | 0x2028 | 0x2029)
}

/// Letters that count as equal without case all give the same result.
fn fold(c: u32, unicode: bool) -> u32 {
    if c < 128 {
        return if (97..=122).contains(&c) { c - 32 } else { c };
    }
    let Some(ch) = char::from_u32(c) else { return c };
    let mut up = ch.to_uppercase();
    match (up.next(), up.next()) {
        (Some(u), None) if u as u32 >= 128 || unicode => u as u32,
        _ => c,
    }
}

fn escape_class(c: char) -> Option<Class> {
    let mut out = Class::default();
    match c.to_ascii_lowercase() {
        'd' => out.add(48, 57),
        'w' => [(48, 57), (65, 90), (95, 95), (97, 122)].iter().for_each(|r| out.add(r.0, r.1)),
        's' => [
            (9, 13),
            (32, 32),
            (0xA0, 0xA0),
            (0x1680, 0x1680),
            (0x2000, 0x200A),
            (0x2028, 0x2029),
            (0x202F, 0x202F),
            (0x205F, 0x205F),
            (0x3000, 0x3000),
            (0xFEFF, 0xFEFF),
        ]
        .iter()
        .for_each(|r| out.add(r.0, r.1)),
        _ => return None,
    }
    if c.is_ascii_uppercase() {
        out.finish();
        out = out.invert();
    }
    Some(out)
}

/// `\p{…}`, as far as the standard library knows characters.
/// Finding all characters with some property takes long, and pages use the
/// same few again and again.
fn known_property_class(name: &str) -> Option<Class> {
    type Known = std::collections::HashMap<String, Option<Class>>;
    static KNOWN: std::sync::Mutex<Option<Known>> = std::sync::Mutex::new(None);
    let Ok(mut known) = KNOWN.lock() else { return property_class(name) };
    let known = known.get_or_insert_default();
    if known.len() > 100 {
        known.clear();
    }
    known.entry(name.into()).or_insert_with(|| property_class(name)).clone()
}

fn property_class(name: &str) -> Option<Class> {
    let name = name.split_once('=').map_or(name, |p| p.1);
    let script = |ranges: &[(u32, u32)]| {
        let mut c = Class::default();
        ranges.iter().for_each(|r| c.add(r.0, r.1));
        Some(c)
    };
    match name {
        "Latin" | "Latn" => {
            return script(&[
                (65, 90),
                (97, 122),
                (0xAA, 0xAA),
                (0xBA, 0xBA),
                (0xC0, 0xD6),
                (0xD8, 0xF6),
                (0xF8, 0x2B8),
                (0x1E00, 0x1EFF),
            ]);
        }
        "Greek" | "Grek" => return script(&[(0x370, 0x3FF), (0x1F00, 0x1FFF)]),
        "Cyrillic" | "Cyrl" => return script(&[(0x400, 0x52F), (0x1C80, 0x1C88), (0x2DE0, 0x2DFF), (0xA640, 0xA69F)]),
        "Hebrew" | "Hebr" => return script(&[(0x591, 0x5F4), (0xFB1D, 0xFB4F)]),
        "Arabic" | "Arab" => {
            return script(&[(0x600, 0x6FF), (0x750, 0x77F), (0x8A0, 0x8FF), (0xFB50, 0xFDFF), (0xFE70, 0xFEFC)]);
        }
        "Han" | "Hani" => {
            return script(&[
                (0x2E80, 0x2FD5),
                (0x3005, 0x3007),
                (0x3021, 0x3029),
                (0x3400, 0x4DBF),
                (0x4E00, 0x9FFF),
                (0xF900, 0xFAFF),
                (0x20000, 0x3FFFF),
            ]);
        }
        "Hiragana" | "Hira" => return script(&[(0x3041, 0x309F)]),
        "Katakana" | "Kana" => return script(&[(0x30A1, 0x30FF), (0x31F0, 0x31FF), (0xFF66, 0xFF9D)]),
        "Hangul" | "Hang" => return script(&[(0x1100, 0x11FF), (0x3131, 0x318E), (0xAC00, 0xD7A3)]),
        "Thai" => return script(&[(0xE01, 0xE5B)]),
        "Emoji" | "Emoji_Presentation" | "Extended_Pictographic" => {
            return script(&[
                (0x231A, 0x231B),
                (0x23E9, 0x23F3),
                (0x25FD, 0x25FE),
                (0x2600, 0x27BF),
                (0x2B00, 0x2BFF),
                (0x1F000, 0x1FAFF),
            ]);
        }
        "Emoji_Modifier" => return script(&[(0x1F3FB, 0x1F3FF)]),
        "Emoji_Component" => {
            return script(&[
                (35, 35),
                (42, 42),
                (48, 57),
                (0x200D, 0x200D),
                (0x20E3, 0x20E3),
                (0xFE0F, 0xFE0F),
                (0x1F1E6, 0x1F1FF),
                (0x1F3FB, 0x1F3FF),
            ]);
        }
        "ASCII_Hex_Digit" | "AHex" => return script(&[(48, 57), (65, 70), (97, 102)]),
        "Hex_Digit" | "Hex" => {
            return script(&[(48, 57), (65, 70), (97, 102), (0xFF10, 0xFF19), (0xFF21, 0xFF26), (0xFF41, 0xFF46)]);
        }
        "Dash_Punctuation" | "Pd" | "Dash" => {
            return script(&[(45, 45), (0x58A, 0x58A), (0x2010, 0x2015), (0x301C, 0x301C), (0xFF0D, 0xFF0D)]);
        }
        "Connector_Punctuation" | "Pc" => {
            return script(&[(95, 95), (0x203F, 0x2040), (0x2054, 0x2054), (0xFF3F, 0xFF3F)]);
        }
        "Open_Punctuation" | "Ps" => {
            return script(&[(40, 40), (91, 91), (123, 123), (0x2045, 0x2045), (0x3008, 0x3008), (0x300C, 0x300C)]);
        }
        "Close_Punctuation" | "Pe" => {
            return script(&[(41, 41), (93, 93), (125, 125), (0x2046, 0x2046), (0x3009, 0x3009), (0x300D, 0x300D)]);
        }
        "Titlecase_Letter" | "Lt" => {
            return script(&[(0x1C5, 0x1C5), (0x1C8, 0x1C8), (0x1CB, 0x1CB), (0x1F2, 0x1F2), (0x1F88, 0x1F8F)]);
        }
        "Modifier_Letter" | "Lm" => {
            return script(&[(0x2B0, 0x2C1), (0x2C6, 0x2D1), (0x3005, 0x3005), (0x309D, 0x309E)]);
        }
        "Letter_Number" | "Nl" => return script(&[(0x16EE, 0x16F0), (0x2160, 0x2188), (0x3007, 0x3007)]),
        "Format" | "Cf" => {
            return script(&[(0xAD, 0xAD), (0x200B, 0x200F), (0x202A, 0x202E), (0x2060, 0x2064), (0xFEFF, 0xFEFF)]);
        }
        "Surrogate" | "Cs" => return script(&[(0xD800, 0xDFFF)]),
        "Private_Use" | "Co" => return script(&[(0xE000, 0xF8FF), (0xF0000, 0x10_FFFD)]),
        "Any" => return script(&[(0, 0x10_FFFF)]),
        "ASCII" => return script(&[(0, 127)]),
        _ => {}
    }
    let mark = |c: char| matches!(c as u32, 0x300..=0x36F | 0x483..=0x489 | 0x591..=0x5BD | 0x610..=0x61A | 0x64B..=0x65F | 0x900..=0x903 | 0x93A..=0x94F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x20D0..=0x20FF | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F);
    let punctuation = |c: char| {
        c.is_ascii_punctuation() && !"$+<=>^`|~".contains(c)
            || matches!(c as u32, 0xA1 | 0xA7 | 0xAB | 0xB6 | 0xB7 | 0xBB | 0xBF | 0x37E | 0x387 | 0x589 | 0x5BE | 0x60C | 0x61B | 0x61F | 0x2010..=0x2027 | 0x2030..=0x205E | 0x3001..=0x3003 | 0x3008..=0x3011 | 0x3014..=0x301F | 0xFF01..=0xFF0F | 0xFF1A..=0xFF20)
    };
    let symbol = |c: char| {
        "$+<=>^`|~".contains(c)
            || matches!(c as u32, 0xA2..=0xA6 | 0xA8 | 0xA9 | 0xAC | 0xAE..=0xB1 | 0xB4 | 0xB8 | 0xD7 | 0xF7 | 0x20A0..=0x20BF | 0x2100..=0x214F | 0x2190..=0x23FF | 0x2500..=0x27BF | 0x2900..=0x2BFF | 0x1F000..=0x1FAFF)
    };
    let test: &dyn Fn(char) -> bool = match name {
        "L" | "Letter" | "Alphabetic" | "Alpha" | "ID_Start" | "IDS" | "XID_Start" => {
            &|c| c.is_alphabetic() && !mark(c)
        }
        "Lu" | "Uppercase_Letter" | "Uppercase" | "Upper" => &char::is_uppercase,
        "Ll" | "Lowercase_Letter" | "Lowercase" | "Lower" => &char::is_lowercase,
        "Lo" | "Other_Letter" => &|c| c.is_alphabetic() && !c.is_uppercase() && !c.is_lowercase(),
        "LC" | "Cased_Letter" | "Cased" => &|c| c.is_uppercase() || c.is_lowercase(),
        "N" | "Number" => &char::is_numeric,
        "Nd" | "Decimal_Number" | "digit" => &|c| {
            c.is_numeric()
                && (c.is_ascii_digit()
                    || matches!(c as u32, 0x660..=0x669 | 0x6F0..=0x6F9 | 0x966..=0x96F | 0xFF10..=0xFF19))
        },
        "No" | "Other_Number" => {
            &|c| c.is_numeric() && !c.is_alphabetic() && !matches!(c as u32, 48..=57 | 0x660..=0x6F9)
        }
        "Po" | "Other_Punctuation" => &|c| punctuation(c) && !"-_()[]{}".contains(c),
        "Math_Symbol" | "Sm" | "Math" => &|c| "+<=>|~¬±×÷".contains(c) || matches!(c as u32, 0x2200..=0x22FF),
        "Modifier_Symbol" | "Sk" => &|c| "^`¨¯´¸".contains(c),
        "Other_Symbol" | "So" => &|c| symbol(c) && !"$+<=>^`|~¢£¤¥¬±×÷¨¯´¸".contains(c),
        "M" | "Mark" | "Mn" | "Nonspacing_Mark" | "Combining_Mark" => &mark,
        "P" | "Punctuation" | "punct" => &punctuation,
        "S" | "Symbol" => &symbol,
        "Sc" | "Currency_Symbol" => &|c| c == '$' || matches!(c as u32, 0xA2..=0xA5 | 0x20A0..=0x20BF),
        "Z" | "Separator" | "Zs" | "Space_Separator" => &|c| c.is_whitespace() && !c.is_control(),
        "White_Space" | "space" => &char::is_whitespace,
        "C" | "Other" | "Cc" | "Control" => &char::is_control,
        "ID_Continue" | "IDC" | "XID_Continue" => &|c| c.is_alphanumeric() || c == '_' || mark(c),
        _ => return None,
    };
    let mut out = Class::default();
    let mut start = None;
    // Nothing after the third plane has a property, except for a few marks.
    let some = (0..0x3_2400).chain(0xE_0000..0xE_0200);
    for c in some.chain(std::iter::once(0xF_0000)) {
        let hit = char::from_u32(c).is_some_and(test);
        match (hit, start) {
            (true, None) => start = Some(c),
            (false, Some(s)) => {
                out.add(s, c - 1);
                start = None;
            }
            _ => {}
        }
    }
    Some(out)
}

impl Parser<'_> {
    fn peek(&self) -> Option<char> {
        self.src.get(self.pos).map(|c| char::from_u32(*c).unwrap_or('\u{FFFD}'))
    }

    fn eat(&mut self, c: char) -> bool {
        let yes = self.src.get(self.pos) == Some(&(c as u32));
        self.pos += usize::from(yes);
        yes
    }

    fn starts(&self, s: &str) -> bool {
        s.chars().enumerate().all(|(i, c)| self.src.get(self.pos + i) == Some(&(c as u32)))
    }

    fn either(&mut self) -> Result<Node> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err("too much nesting".into());
        }
        let mut all = vec![self.sequence()?];
        while self.eat('|') {
            all.push(self.sequence()?);
        }
        self.depth -= 1;
        Ok(if all.len() == 1 { all.remove(0) } else { Node::Either(all) })
    }

    fn sequence(&mut self) -> Result<Node> {
        let mut all = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let first_group = self.groups;
            let node = self.term()?;
            let groups = (first_group, self.groups);
            all.push(self.quantified(node, groups)?);
        }
        Ok(if all.len() == 1 { all.remove(0) } else { Node::Sequence(all) })
    }

    fn quantified(&mut self, body: Node, groups: (u32, u32)) -> Result<Node> {
        let start = self.pos;
        let (min, max) = match self.peek() {
            Some('*') => (0, MANY),
            Some('+') => (1, MANY),
            Some('?') => (0, 1),
            Some('{') => match self.braces() {
                Some(r) => {
                    self.pos -= 1;
                    r
                }
                None if self.options.unicode => return Err("incomplete quantifier".into()),
                None => {
                    self.pos = start;
                    return Ok(body);
                }
            },
            _ => return Ok(body),
        };
        self.pos += 1;
        if min > max {
            return Err("numbers out of order in {} quantifier".into());
        }
        if matches!(body, Node::Start | Node::End | Node::Boundary(_) | Node::Look { ahead: false, .. }) {
            return Err("nothing to repeat".into());
        }
        let greedy = !self.eat('?');
        if matches!(self.peek(), Some('*' | '+' | '?')) {
            return Err("nothing to repeat".into());
        }
        Ok(Node::Repeat { body: Box::new(body), min, max, greedy, groups })
    }

    /// `{2}`, `{2,}` or `{2,5}`; leaves the position after it.
    fn braces(&mut self) -> Option<(u32, u32)> {
        self.pos += 1;
        let min = self.number()?;
        let max = if self.eat(',') { if self.peek() == Some('}') { MANY } else { self.number()? } } else { min };
        self.eat('}').then_some((min, max))
    }

    fn number(&mut self) -> Option<u32> {
        let mut n: Option<u32> = None;
        while let Some(d) = self.peek().and_then(|c| c.to_digit(10)) {
            n = Some(n.unwrap_or(0).saturating_mul(10).saturating_add(d).min(MANY - 1));
            self.pos += 1;
        }
        n
    }

    fn term(&mut self) -> Result<Node> {
        let c = self.src[self.pos];
        let ch = self.peek().unwrap_or('\u{FFFD}');
        self.pos += 1;
        Ok(match ch {
            '^' => Node::Start,
            '$' => Node::End,
            '.' => Node::Any,
            '(' => return self.group(),
            '[' => Node::Class(self.class()?),
            '\\' => return self.escape(),
            '*' | '+' | '?' => return Err("nothing to repeat".into()),
            '{' if self.options.unicode => return Err("nothing to repeat".into()),
            '{' => {
                self.pos -= 1;
                let start = self.pos;
                if self.braces().is_some() {
                    return Err("nothing to repeat".into());
                }
                self.pos = start + 1;
                Node::Char(c)
            }
            ']' | '}' if self.options.unicode => return Err("lone bracket".into()),
            _ => Node::Char(c),
        })
    }

    fn group(&mut self) -> Result<Node> {
        let mut index = None;
        let mut look = None;
        if self.starts("?:") {
            self.pos += 2;
        } else if self.starts("?=") || self.starts("?!") {
            look = Some((true, self.starts("?!")));
            self.pos += 2;
        } else if self.starts("?<=") || self.starts("?<!") {
            look = Some((false, self.starts("?<!")));
            self.pos += 3;
        } else {
            self.groups += 1;
            index = Some(self.groups);
            if self.starts("?<") {
                self.pos += 2;
                let name = self.name()?;
                if self.names.iter().any(|n| n.0 == name) {
                    return Err("duplicate capture group name".into());
                }
                self.names.push((name, self.groups));
            } else if self.starts("?") {
                return Err("invalid group".into());
            }
        }
        let body = Box::new(self.either()?);
        if !self.eat(')') {
            return Err("unterminated group".into());
        }
        Ok(match look {
            Some((ahead, negated)) => Node::Look { ahead, negated, body },
            None => Node::Group(body, index),
        })
    }

    fn name(&mut self) -> Result<String> {
        let mut out = String::new();
        loop {
            match self.peek() {
                Some('>') if !out.is_empty() => {
                    self.pos += 1;
                    return Ok(out);
                }
                Some(c) if crate::lexer::is_name_part(c) => out.push(c),
                _ => return Err("invalid capture group name".into()),
            }
            self.pos += 1;
        }
    }

    fn escape(&mut self) -> Result<Node> {
        let Some(c) = self.peek() else { return Err("\\ at end of pattern".into()) };
        match c {
            'b' | 'B' => {
                self.pos += 1;
                return Ok(Node::Boundary(c == 'b'));
            }
            '1'..='9' => {
                let start = self.pos;
                let n = self.number().unwrap_or(0);
                if n <= self.total_groups {
                    return Ok(Node::Back(n));
                }
                if self.options.unicode {
                    return Err("invalid escape".into());
                }
                self.pos = start;
            }
            'k' if self.has_names || self.options.unicode => {
                self.pos += 1;
                if !self.eat('<') {
                    return Err("invalid named reference".into());
                }
                return Ok(Node::NamedBack(self.name()?));
            }
            _ => {}
        }
        match self.class_escape()? {
            Ok(class) => Ok(Node::Class(class)),
            Err(c) => Ok(Node::Char(c)),
        }
    }

    fn hex(&mut self, n: usize) -> Option<u32> {
        let mut v = 0;
        for i in 0..n {
            let c = char::from_u32(*self.src.get(self.pos + i)?)?;
            v = v * 16 + c.to_digit(16)?;
        }
        self.pos += n;
        Some(v)
    }

    /// An escape that stands for a set of characters or for a single one.
    fn class_escape(&mut self) -> Result<std::result::Result<Class, u32>> {
        let Some(c) = self.peek() else { return Err("\\ at end of pattern".into()) };
        let raw = self.src[self.pos];
        self.pos += 1;
        if let Some(class) = escape_class(c) {
            return Ok(Ok(class));
        }
        let unicode = self.options.unicode;
        Ok(Err(match c {
            'p' | 'P' if unicode => {
                let end = self.src[self.pos..].iter().position(|c| *c == '}' as u32);
                let Some(end) = end.filter(|_| self.peek() == Some('{')) else {
                    return Err("invalid property name".into());
                };
                let name: String =
                    self.src[self.pos + 1..self.pos + end].iter().filter_map(|c| char::from_u32(*c)).collect();
                self.pos += end + 1;
                let Some(mut class) = known_property_class(&name) else { return Err("invalid property name".into()) };
                if c == 'P' {
                    class.finish();
                    class = class.invert();
                }
                return Ok(Ok(class));
            }
            't' => 9,
            'n' => 10,
            'v' => 11,
            'f' => 12,
            'r' => 13,
            '0' if !self.peek().is_some_and(|c| c.is_ascii_digit()) => 0,
            '0'..='7' if !unicode => {
                let mut v = c as u32 - 48;
                while let Some(d) = self.peek().and_then(|c| c.to_digit(8)).filter(|d| v * 8 + d < 256) {
                    v = v * 8 + d;
                    self.pos += 1;
                }
                v
            }
            'c' => match self.peek() {
                Some(l) if l.is_ascii_alphabetic() => {
                    self.pos += 1;
                    l as u32 % 32
                }
                _ if unicode => return Err("invalid escape".into()),
                _ => {
                    self.pos -= 1;
                    92
                }
            },
            'x' => match self.hex(2) {
                Some(v) => v,
                None if unicode => return Err("invalid escape".into()),
                None => raw,
            },
            'u' => {
                if unicode && self.eat('{') {
                    let mut v = 0u32;
                    let mut any = false;
                    while let Some(d) = self.peek().and_then(|c| c.to_digit(16)) {
                        v = v.saturating_mul(16).saturating_add(d);
                        any = true;
                        self.pos += 1;
                    }
                    if !any || v > 0x10_FFFF || !self.eat('}') {
                        return Err("invalid Unicode escape".into());
                    }
                    return Ok(Err(v));
                }
                match self.hex(4) {
                    Some(a) if unicode && (0xD800..0xDC00).contains(&a) && self.starts("\\u") => {
                        let start = self.pos;
                        self.pos += 2;
                        match self.hex(4) {
                            Some(b) if (0xDC00..0xE000).contains(&b) => 0x10000 + ((a - 0xD800) << 10) + b - 0xDC00,
                            _ => {
                                self.pos = start;
                                a
                            }
                        }
                    }
                    Some(v) => v,
                    None if unicode => return Err("invalid Unicode escape".into()),
                    None => raw,
                }
            }
            c if unicode && !"^$\\.*+?()[]{}|/".contains(c) => return Err("invalid escape".into()),
            _ => raw,
        }))
    }

    fn class(&mut self) -> Result<Class> {
        let mut out = Class { negated: self.eat('^'), ..Default::default() };
        loop {
            let Some(c) = self.peek() else { return Err("unterminated character class".into()) };
            if c == ']' {
                self.pos += 1;
                break;
            }
            let from = self.class_atom()?;
            let dash = self.peek() == Some('-') && self.src.get(self.pos + 1).is_some_and(|c| *c != ']' as u32);
            if !dash {
                match from {
                    Ok(c) => out.ranges.extend(c.ranges),
                    Err(c) => out.add(c, c),
                }
                continue;
            }
            self.pos += 1;
            match (from, self.class_atom()?) {
                (Err(a), Err(b)) if a <= b => out.add(a, b),
                (Err(_), Err(_)) => return Err("range out of order in character class".into()),
                (a, b) => {
                    if self.options.unicode {
                        return Err("invalid character class".into());
                    }
                    out.add(45, 45);
                    for x in [a, b] {
                        match x {
                            Ok(c) => out.ranges.extend(c.ranges),
                            Err(c) => out.add(c, c),
                        }
                    }
                }
            }
        }
        out.finish();
        Ok(out)
    }

    fn class_atom(&mut self) -> Result<std::result::Result<Class, u32>> {
        let c = self.src[self.pos];
        self.pos += 1;
        if c != '\\' as u32 {
            return Ok(Err(c));
        }
        if self.eat('b') {
            return Ok(Err(8));
        }
        if self.eat('-') {
            return Ok(Err(45));
        }
        self.class_escape()
    }
}

/// Units or, for the `u` flag, code points.
fn characters(units: &[u16], unicode: bool) -> Vec<u32> {
    if !unicode {
        return units.iter().map(|u| u32::from(*u)).collect();
    }
    let decoded = char::decode_utf16(units.iter().copied());
    decoded.map(|r| r.map_or_else(|e| u32::from(e.unpaired_surrogate()), |c| c as u32)).collect()
}

struct Compiler {
    program: Program,
    /// Inside of a lookbehind.
    back: bool,
}

impl Compiler {
    fn emit(&mut self, op: Op) -> Result<usize> {
        if self.program.ops.len() >= MAX_OPS {
            return Err("regular expression too large".into());
        }
        self.program.ops.push(op);
        self.program.backward.push(self.back);
        Ok(self.program.ops.len() - 1)
    }

    fn here(&self) -> u32 {
        self.program.ops.len() as u32
    }

    fn class(&mut self, c: Class) -> u32 {
        let all = &mut self.program.classes;
        if let Some(i) = all.iter().position(|x| *x == c) {
            return i as u32;
        }
        all.push(c);
        all.len() as u32 - 1
    }

    /// The instruction for a node that always takes one character.
    fn single(&mut self, n: &Node) -> Option<Op> {
        let o = self.program.options;
        Some(match n {
            Node::Char(c) if o.ignore_case => Op::Char(fold(*c, o.unicode)),
            Node::Char(c) => Op::Char(*c),
            Node::Any => Op::Any(o.dot_all),
            Node::Class(c) => {
                let mut c = c.clone();
                c.finish();
                if o.ignore_case {
                    // All spellings of what is in the set.
                    let extra: Vec<u32> = c
                        .ranges
                        .iter()
                        .flat_map(|(a, b)| *a..=(*b).min(a + 3000))
                        .filter_map(char::from_u32)
                        .flat_map(|c| [c.to_lowercase().next(), c.to_uppercase().next()])
                        .flatten()
                        .map(|c| c as u32)
                        .collect();
                    extra.into_iter().for_each(|x| c.add(x, x));
                    c.finish();
                }
                Op::Class(self.class(c))
            }
            _ => return None,
        })
    }

    fn node(&mut self, n: &Node) -> Result<()> {
        if let Some(op) = self.single(n) {
            return self.emit(op).map(drop);
        }
        match n {
            Node::Sequence(all) => {
                if self.back {
                    all.iter().rev().try_for_each(|n| self.node(n))?;
                } else {
                    all.iter().try_for_each(|n| self.node(n))?;
                }
            }
            Node::Either(all) => {
                let mut ends = Vec::new();
                for (i, n) in all.iter().enumerate() {
                    if i + 1 == all.len() {
                        self.node(n)?;
                        break;
                    }
                    let split = self.emit(Op::Split(0, 0))?;
                    self.node(n)?;
                    ends.push(self.emit(Op::Jump(0))?);
                    self.program.ops[split] = Op::Split(split as u32 + 1, self.here());
                }
                let here = self.here();
                ends.into_iter().for_each(|e| self.program.ops[e] = Op::Jump(here));
            }
            Node::Group(body, index) => {
                let Some(i) = index else { return self.node(body) };
                let (first, last) = if self.back { (1, 0) } else { (0, 1) };
                self.emit(Op::Save(i * 2 + first))?;
                self.node(body)?;
                self.emit(Op::Save(i * 2 + last))?;
            }
            Node::Start => drop(self.emit(Op::Start)?),
            Node::End => drop(self.emit(Op::End)?),
            Node::Boundary(b) => drop(self.emit(Op::Boundary(*b))?),
            Node::Back(n) => drop(self.emit(Op::Back(*n))?),
            Node::NamedBack(name) => {
                let Some(i) = self.program.names.iter().find(|n| n.0 == *name).map(|n| n.1) else {
                    return Err("invalid named capture referenced".into());
                };
                self.emit(Op::Back(i))?;
            }
            Node::Look { ahead, negated, body } => {
                let look = self.emit(Op::Match)?;
                let outer = std::mem::replace(&mut self.back, !ahead);
                self.node(body)?;
                self.emit(Op::Match)?;
                self.back = outer;
                self.program.ops[look] = Op::Look { ahead: *ahead, negated: *negated, end: self.here() };
            }
            Node::Repeat { body, min, max, greedy, groups } => self.repeat(body, *min, *max, *greedy, *groups)?,
            Node::Char(_) | Node::Any | Node::Class(_) => {}
        }
        Ok(())
    }

    fn repeat(&mut self, body: &Node, min: u32, max: u32, greedy: bool, groups: (u32, u32)) -> Result<()> {
        if max == 0 {
            return Ok(());
        }
        if let Some(op) = self.single(body) {
            self.emit(Op::Repeat { min, max, greedy })?;
            self.emit(op)?;
            return Ok(());
        }
        let clear = |s: &mut Self| -> Result<()> {
            if groups.1 > groups.0 {
                s.emit(Op::Clear(groups.0 + 1, groups.1 + 1))?;
            }
            Ok(())
        };
        let fork = |a: u32, b: u32| if greedy { Op::Split(a, b) } else { Op::Split(b, a) };
        match (min, max) {
            (0, 1) => {
                let split = self.emit(Op::Jump(0))?;
                clear(self)?;
                self.node(body)?;
                self.program.ops[split] = fork(split as u32 + 1, self.here());
            }
            (0 | 1, MANY) => {
                if min == 1 {
                    // Once for certain, then like `*`.
                    clear(self)?;
                    self.node(body)?;
                }
                let mark = self.register();
                let split = self.emit(Op::Jump(0))?;
                self.emit(Op::Mark(mark))?;
                clear(self)?;
                self.node(body)?;
                // A round that matched nothing would repeat forever.
                self.emit(Op::Progress(mark))?;
                self.emit(Op::Jump(split as u32))?;
                self.program.ops[split] = fork(split as u32 + 1, self.here());
            }
            _ => {
                let counter = self.register();
                let mark = self.register();
                let c = &mut self.program.counters;
                if c.len() <= counter as usize {
                    c.resize(counter as usize + 1, (0, 0, true));
                }
                c[counter as usize] = (min, max, greedy);
                self.emit(Op::CounterStart(counter))?;
                let jump = self.emit(Op::Jump(0))?;
                let start = self.here();
                self.emit(Op::Mark(mark))?;
                clear(self)?;
                self.node(body)?;
                let here = self.here();
                self.program.ops[jump] = Op::Jump(here);
                self.emit(Op::CounterNext { counter, body: start })?;
            }
        }
        Ok(())
    }

    fn register(&mut self) -> u32 {
        self.program.registers += 1;
        self.program.registers - 1
    }
}

impl Program {
    pub fn compile(source: &[u16], options: Options) -> Result<Program> {
        let src = characters(source, options.unicode);
        let (total_groups, has_names) = count_groups(&src);
        let mut p =
            Parser { src: &src, pos: 0, options, groups: 0, names: Vec::new(), has_names, depth: 0, total_groups };
        let node = p.either()?;
        if p.pos < src.len() {
            return Err("unmatched )".into());
        }
        let (groups, names) = (p.groups + 1, p.names);
        let program = Program {
            ops: Vec::new(),
            classes: Vec::new(),
            counters: Vec::new(),
            registers: 0,
            groups,
            names,
            options,
            first: None,
            starts: u128::MAX,
            anchored: false,
            backward: Vec::new(),
        };
        let mut c = Compiler { program, back: false };
        c.node(&node)?;
        c.emit(Op::Match)?;
        let mut program = c.program;
        if !options.ignore_case {
            let skip = program.ops.iter().take_while(|o| matches!(o, Op::Save(_))).count();
            if let Op::Char(c) = program.ops[skip] {
                program.first = Some(c);
            }
        }
        program.find_starts();
        Ok(program)
    }

    fn find_starts(&mut self) {
        let skip = self.ops.iter().take_while(|o| matches!(o, Op::Save(_))).count();
        self.anchored = self.ops[skip] == Op::Start && !self.options.multiline && !self.options.sticky;
        let (mut todo, mut seen, mut set) = (vec![0u32], vec![false; self.ops.len()], 0u128);
        while let Some(pc) = todo.pop() {
            if std::mem::replace(&mut seen[pc as usize], true) {
                continue;
            }
            let op = self.ops[pc as usize];
            match op {
                Op::Char(_) | Op::Class(_) => set |= self.ascii_of(op),
                Op::Repeat { min, .. } => {
                    set |= self.ascii_of(self.ops[pc as usize + 1]);
                    if min == 0 {
                        todo.push(pc + 2);
                    }
                }
                Op::Split(a, b) => todo.extend([a, b]),
                Op::Jump(t) => todo.push(t),
                // They take no characters, and at worst allow too much here.
                Op::Look { end, .. } => todo.push(end),
                Op::Save(_) | Op::Start | Op::Boundary(_) | Op::Clear(..) | Op::CounterStart(_) | Op::Mark(_) => {
                    todo.push(pc + 1);
                }
                _ => return,
            }
        }
        self.starts = set;
    }

    /// Which of the first 128 characters an instruction accepts.
    fn ascii_of(&self, op: Op) -> u128 {
        let m = Matcher { p: self, text: &[], saved: Vec::new(), registers: Vec::new(), trail: Vec::new(), steps: 0 };
        (0..128).filter(|c| m.accepts(op, *c)).fold(0, |s, c| s | 1 << c)
    }

    /// Looks for a match at or after `from`. The error means it took too long.
    pub fn exec(&self, text: &[u16], from: usize) -> std::result::Result<Option<Vec<Option<usize>>>, TooLong> {
        let mut m = Matcher {
            p: self,
            text,
            saved: vec![None; self.groups as usize * 2],
            registers: vec![0; self.registers as usize],
            trail: Vec::new(),
            steps: 0,
        };
        let mut at = from;
        while at <= text.len() {
            if let Some(f) = self.first.filter(|f| *f < 0xD800 && !self.options.sticky) {
                match text[at..].iter().position(|u| u32::from(*u) == f) {
                    Some(i) => at += i,
                    None => return Ok(None),
                }
            } else if self.starts != u128::MAX && !self.options.sticky {
                let may = |u: &u16| *u >= 128 || self.starts >> *u & 1 == 1;
                match text[at..].iter().position(may) {
                    Some(i) => at += i,
                    None => return Ok(None),
                }
            }
            if self.anchored && at > 0 {
                return Ok(None);
            }
            m.saved.fill(None);
            m.trail.clear();
            if let Some(end) = m.run(0, at)? {
                m.saved[0] = Some(at);
                m.saved[1] = Some(end);
                return Ok(Some(m.saved));
            }
            if self.options.sticky {
                return Ok(None);
            }
            at += if self.options.unicode { m.next(at).map_or(1, |n| n.1) } else { 1 };
        }
        Ok(None)
    }
}

/// Number of groups, and whether some have names. References may come first.
fn count_groups(src: &[u32]) -> (u32, bool) {
    let (mut n, mut names, mut class, mut i) = (0, false, false, 0);
    let at = |i: usize| src.get(i).and_then(|c| char::from_u32(*c)).unwrap_or('\0');
    while i < src.len() {
        match at(i) {
            '\\' => i += 1,
            '[' => class = true,
            ']' => class = false,
            '(' if !class => {
                let named = at(i + 1) == '?' && at(i + 2) == '<' && !matches!(at(i + 3), '=' | '!');
                names |= named;
                n += u32::from(at(i + 1) != '?' || named);
            }
            _ => {}
        }
        i += 1;
    }
    (n, names)
}

/// The pattern needs far too many steps for this text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLong;

/// What to do when the current attempt fails.
enum Undo {
    /// Try this instead.
    Branch(u32, usize),
    /// The same for every position between the two, from the far one.
    Range {
        pc: u32,
        near: usize,
        far: usize,
        back: bool,
    },
    /// One more character first, up to this many.
    Lazy {
        pc: u32,
        at: usize,
        left: u32,
    },
    Saved(u32, Option<usize>),
    Register(u32, usize),
}

struct Matcher<'a> {
    p: &'a Program,
    text: &'a [u16],
    saved: Vec<Option<usize>>,
    registers: Vec<usize>,
    trail: Vec<Undo>,
    steps: u32,
}

/// Around a second of work.
const MAX_STEPS: u32 = 60_000_000;
const MAX_TRAIL: usize = 8_000_000;

impl Matcher<'_> {
    /// The character at a position and its length.
    fn next(&self, at: usize) -> Option<(u32, usize)> {
        let a = u32::from(*self.text.get(at)?);
        if self.p.options.unicode
            && (0xD800..0xDC00).contains(&a)
            && let Some(b) = self.text.get(at + 1).map(|b| u32::from(*b)).filter(|b| (0xDC00..0xE000).contains(b))
        {
            return Some((0x10000 + ((a - 0xD800) << 10) + b - 0xDC00, 2));
        }
        Some((a, 1))
    }

    /// The character that ends at a position.
    fn before(&self, at: usize) -> Option<(u32, usize)> {
        let b = u32::from(*self.text.get(at.checked_sub(1)?)?);
        if self.p.options.unicode
            && (0xDC00..0xE000).contains(&b)
            && at >= 2
            && let Some((c, 2)) = self.next(at - 2)
        {
            return Some((c, 2));
        }
        Some((b, 1))
    }

    fn accepts(&self, op: Op, c: u32) -> bool {
        let o = self.p.options;
        match op {
            Op::Char(x) => c == x || o.ignore_case && fold(c, o.unicode) == x,
            Op::Any(all) => all || !is_line_end(c),
            Op::Class(i) => {
                let class = &self.p.classes[i as usize];
                let hit = class.has(c) || o.ignore_case && c >= 128 && class.has(fold(c, o.unicode));
                hit != class.negated
            }
            _ => false,
        }
    }

    /// Position after one character that `op` accepts.
    fn one(&self, op: Op, at: usize, back: bool) -> Option<usize> {
        let (c, n) = if back { self.before(at)? } else { self.next(at)? };
        self.accepts(op, c).then(|| if back { at - n } else { at + n })
    }

    fn save(&mut self, i: u32, v: Option<usize>) {
        self.trail.push(Undo::Saved(i, self.saved[i as usize]));
        self.saved[i as usize] = v;
    }

    fn set_register(&mut self, i: u32, v: usize) {
        self.trail.push(Undo::Register(i, self.registers[i as usize]));
        self.registers[i as usize] = v;
    }

    /// Runs from `pc` at a position; gives the position after the match.
    fn run(&mut self, pc: u32, at: usize) -> std::result::Result<Option<usize>, TooLong> {
        let bottom = self.trail.len();
        let (mut pc, mut at) = (pc, at);
        loop {
            self.steps += 1;
            if self.steps > MAX_STEPS || self.trail.len() > MAX_TRAIL {
                return Err(TooLong);
            }
            let op = self.p.ops[pc as usize];
            let back = self.p.backward[pc as usize];
            pc += 1;
            let ok = match op {
                Op::Match => return Ok(Some(at)),
                Op::Char(_) | Op::Any(_) | Op::Class(_) => match self.one(op, at, back) {
                    Some(n) => {
                        at = n;
                        true
                    }
                    None => false,
                },
                Op::Split(a, b) => {
                    self.trail.push(Undo::Branch(b, at));
                    pc = a;
                    true
                }
                Op::Jump(t) => {
                    pc = t;
                    true
                }
                Op::Save(i) => {
                    self.save(i, Some(at));
                    true
                }
                Op::Start => at == 0 || self.p.options.multiline && is_line_end(u32::from(self.text[at - 1])),
                Op::End => at == self.text.len() || self.p.options.multiline && is_line_end(u32::from(self.text[at])),
                Op::Boundary(want) => {
                    let word =
                        |i: Option<usize>| i.and_then(|i| self.text.get(i)).is_some_and(|c| is_word(u32::from(*c)));
                    (word(at.checked_sub(1)) != word(Some(at))) == want
                }
                Op::Back(n) => {
                    let n = n as usize * 2;
                    match (self.saved[n], self.saved[n + 1]) {
                        (Some(a), Some(b)) => match self.same(a, b, at, back) {
                            Some(n) => {
                                at = n;
                                true
                            }
                            None => false,
                        },
                        _ => true,
                    }
                }
                Op::Clear(a, b) => {
                    for i in a * 2..b * 2 {
                        if self.saved[i as usize].is_some() {
                            self.save(i, None);
                        }
                    }
                    true
                }
                Op::Look { negated, end, .. } => {
                    let height = self.trail.len();
                    let hit = self.run(pc, at)?.is_some();
                    if negated || !hit {
                        self.undo_to(height);
                    } else {
                        // What was found stays, but there is no second try.
                        let mut i = height;
                        while i < self.trail.len() {
                            if matches!(self.trail[i], Undo::Saved(..) | Undo::Register(..)) {
                                i += 1;
                            } else {
                                self.trail.remove(i);
                            }
                        }
                    }
                    pc = end;
                    hit != negated
                }
                Op::CounterStart(c) => {
                    self.set_register(c, 0);
                    true
                }
                Op::CounterNext { counter, body } => {
                    let done = self.registers[counter as usize] as u32;
                    let (min, max, greedy) = self.p.counters[counter as usize];
                    let mark = self.registers[counter as usize + 1];
                    // Empty rounds beyond the minimum lead nowhere.
                    let stuck = done > min && mark == at + 1;
                    if done < min {
                        self.set_register(counter, done as usize + 1);
                        pc = body;
                        true
                    } else if stuck {
                        false
                    } else if done >= max {
                        true
                    } else if greedy {
                        self.trail.push(Undo::Branch(pc, at));
                        self.set_register(counter, done as usize + 1);
                        pc = body;
                        true
                    } else {
                        // Later maybe once more: a branch that counts.
                        self.trail.push(Undo::Lazy { pc: pc - 1, at, left: MANY });
                        true
                    }
                }
                Op::Mark(m) => {
                    self.set_register(m, at + 1);
                    true
                }
                Op::Progress(m) => self.registers[m as usize] != at + 1,
                Op::Repeat { min, max, greedy } => {
                    let single = self.p.ops[pc as usize];
                    let next = pc + 1;
                    let mut n = 0;
                    let mut ok = true;
                    while n < min {
                        match self.one(single, at, back) {
                            Some(a) => at = a,
                            None => {
                                ok = false;
                                break;
                            }
                        }
                        n += 1;
                    }
                    self.steps += n;
                    if ok && greedy {
                        let near = at;
                        while n < max {
                            let Some(a) = self.one(single, at, back) else { break };
                            at = a;
                            n += 1;
                        }
                        self.steps += n / 8;
                        if at != near {
                            self.trail.push(Undo::Range { pc: next, near, far: at, back });
                        }
                    } else if ok && n < max {
                        self.trail.push(Undo::Lazy { pc: pc - 1, at, left: max - n });
                    }
                    pc = next;
                    ok
                }
            };
            if ok {
                continue;
            }
            // Back to the last choice.
            loop {
                if self.trail.len() <= bottom {
                    return Ok(None);
                }
                self.steps += 1;
                match self.trail.pop() {
                    Some(Undo::Branch(p, a)) => {
                        (pc, at) = (p, a);
                        break;
                    }
                    Some(Undo::Saved(i, v)) => self.saved[i as usize] = v,
                    Some(Undo::Register(i, v)) => self.registers[i as usize] = v,
                    Some(Undo::Range { pc: p, near, far, back }) => {
                        // One character less than last time.
                        let step = if back { self.next(far) } else { self.before(far) }.map_or(1, |c| c.1);
                        let a = if back { far + step } else { far - step };
                        if a != near {
                            self.trail.push(Undo::Range { pc: p, near, far: a, back });
                        }
                        (pc, at) = (p, a);
                        break;
                    }
                    Some(Undo::Lazy { pc: p, at: a, left }) => {
                        if let Op::CounterNext { counter, body } = self.p.ops[p as usize] {
                            let done = self.registers[counter as usize];
                            self.set_register(counter, done + 1);
                            (pc, at) = (body, a);
                            break;
                        }
                        let back = self.p.backward[p as usize];
                        if let Some(a) = self.one(self.p.ops[p as usize + 1], a, back) {
                            if left > 1 {
                                self.trail.push(Undo::Lazy { pc: p, at: a, left: left - 1 });
                            }
                            (pc, at) = (p + 2, a);
                            break;
                        }
                    }
                    None => return Ok(None),
                }
            }
        }
    }

    fn undo_to(&mut self, height: usize) {
        while self.trail.len() > height {
            match self.trail.pop() {
                Some(Undo::Saved(i, v)) => self.saved[i as usize] = v,
                Some(Undo::Register(i, v)) => self.registers[i as usize] = v,
                _ => {}
            }
        }
    }

    /// Whether the text from `a` to `b` comes again at `at`.
    fn same(&self, a: usize, b: usize, at: usize, back: bool) -> Option<usize> {
        let n = b - a;
        let start = if back { at.checked_sub(n)? } else { at };
        let other = self.text.get(start..start + n)?;
        let o = self.p.options;
        let eq =
            |x: u16, y: u16| x == y || o.ignore_case && fold(u32::from(x), o.unicode) == fold(u32::from(y), o.unicode);
        let equal = self.text[a..b].iter().zip(other).all(|(x, y)| eq(*x, *y));
        equal.then_some(if back { start } else { at + n })
    }
}

/// Compiled patterns by source and flags; pages use the same ones again.
#[derive(Default)]
pub struct Cache {
    all: HashMap<(crate::value::Str, crate::value::Str), std::rc::Rc<Program>>,
}

impl Cache {
    pub fn get(&mut self, source: &crate::value::Str, flags: &crate::value::Str) -> Result<std::rc::Rc<Program>> {
        let key = (source.clone(), flags.clone());
        if let Some(p) = self.all.get(&key) {
            return Ok(p.clone());
        }
        let options = Options::parse(&flags.to_text()).ok_or("invalid flags")?;
        let p = std::rc::Rc::new(Program::compile(&source.to_units(), options)?);
        if self.all.len() > 500 {
            self.all.clear();
        }
        self.all.insert(key, p.clone());
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(pattern: &str, flags: &str, text: &str) -> Option<Vec<String>> {
        let units = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let p = Program::compile(&units(pattern), Options::parse(flags).expect("flags")).expect(pattern);
        let t = units(text);
        let m = p.exec(&t, 0).expect("in time")?;
        let part = |c: &[Option<usize>]| match (c[0], c[1]) {
            (Some(a), Some(b)) => String::from_utf16_lossy(&t[a..b]),
            _ => "-".into(),
        };
        Some(m.chunks(2).map(part).collect())
    }

    fn check(pattern: &str, flags: &str, text: &str, want: &[&str]) {
        let got = find(pattern, flags, text);
        if want.is_empty() {
            assert_eq!(got, None, "/{pattern}/{flags} in {text:?}");
        } else {
            assert_eq!(
                got.as_deref(),
                Some(&want.iter().map(|s| s.to_string()).collect::<Vec<_>>()[..]),
                "/{pattern}/{flags} in {text:?}"
            );
        }
    }

    #[test]
    fn matching() {
        check("a(b|c)*d", "", "xabcbd", &["abcbd", "b"]);
        check("(a+)(a*)", "", "aaa", &["aaa", "aaa", ""]);
        check("(a+?)(a*)", "", "aaa", &["aaa", "a", "aa"]);
        check("^\\d{3}-\\d{4}$", "", "555-1234", &["555-1234"]);
        check("(z)((a+)?(b+)?(c))*", "", "zaacbbbcac", &["zaacbbbcac", "z", "ac", "a", "-", "c"]);
        check("(?:a|ab)(?:c|bcd)(d*)", "", "abcd", &["abcd", ""]);
        check("(a*)*", "", "b", &["", "-"]);
        check("(?=(a+))a*b\\1", "", "baaabac", &["aba", "a"]);
        check("(.*?)a(?!(a+)b\\2c)\\2(.*)", "", "baaabaac", &["baaabaac", "ba", "-", "abaac"]);
        check("(?<=\\$)\\d+(?:\\.\\d+)?", "", "cost $10.50", &["10.50"]);
        check("(?<!\\$)\\b\\d+", "", "$10 20", &["20"]);
        check("(?<=(\\d+)(\\d+))$", "", "1053", &["", "1", "053"]);
        check("(?<year>\\d{4})-(?<month>\\d\\d)", "", "on 2024-05", &["2024-05", "2024", "05"]);
        check("(?<q>['\"]).*?\\k<q>", "", "say \"it's\" now", &["\"it's\"", "\""]);
        check("[^\\]a-c]+", "", "abc]xyz", &["xyz"]);
        check("HELLO árvíz", "i", "Hello ÁRVÍZ", &["Hello ÁRVÍZ"]);
        check("[a-z]+", "i", "123ABC", &["ABC"]);
        check("^b$", "m", "a\nb\nc", &["b"]);
        check("a.c", "", "a\nc", &[]);
        check("a.c", "s", "a\nc", &["a\nc"]);
        check("^.$", "u", "😀", &["😀"]);
        check("^.$", "", "😀", &[]);
        check("\\p{Lu}\\p{Ll}+", "u", "az Állat", &["Állat"]);
        check("\\u{1F600}|\\u0041", "u", "xA", &["A"]);
        check("(?:ab){2,3}", "", "abababab", &["ababab"]);
        check("(?:ab){2,3}?", "", "abababab", &["abab"]);
        check("(?:a|b){2}c", "", "abac", &["bac"]);
        check("x*", "", "aaa", &[""]);
        check("a{,3}|\\]|{", "", "a{,3}", &["a{,3}"]);
        check("[\\d-x]+", "", "1-x", &["1-x"]);
        check("(\\2a)(\\1)", "", "aaa", &["aa", "a", "a"]);
        check("\\bfoo\\b", "", "a foo.", &["foo"]);
        check("(?:(a)|b)*", "", "ab", &["ab", "-"]);
    }

    #[test]
    fn invalid_patterns() {
        for (p, f) in [
            ("(", ""),
            (")", ""),
            ("[", ""),
            ("a**", ""),
            ("*", ""),
            ("[b-a]", ""),
            ("a{2,1}", ""),
            ("\\", ""),
            ("(?<a>.)(?<a>.)", ""),
            ("\\u{110000}", "u"),
            ("\\-", "u"),
            ("(?<a", ""),
        ] {
            assert!(
                Program::compile(&p.encode_utf16().collect::<Vec<_>>(), Options::parse(f).expect("flags")).is_err(),
                "{p}"
            );
        }
        assert!(Options::parse("gg").is_none() && Options::parse("x").is_none());
    }

    #[test]
    fn hostile_patterns() {
        let start = std::time::Instant::now();
        let units = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
        let run = |p: &str, t: &str| Program::compile(&units(p), Options::default()).map(|p| p.exec(&units(t), 0));
        assert_eq!(run("(a+)+$", &("a".repeat(40) + "b")), Ok(Err(TooLong)));
        assert_eq!(run("(.*)*x", &"a".repeat(40)), Ok(Err(TooLong)));
        assert!(run(&"(".repeat(10_000), "").is_err());
        assert!(run(&"(?:".repeat(240), "").is_err());
        assert!(run("((a{1,1000}){1,1000}){1,1000}", "aaa").is_ok());
        let long = "a".repeat(1_000_000);
        assert!(run(".*b", &long[..3000]).is_ok_and(|r| r == Ok(None)));
        assert!(run("a*$", &long).is_ok_and(|r| r.is_ok_and(|m| m.is_some())));
        assert!(start.elapsed().as_secs() < 30);
    }
}
